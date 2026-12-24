//! Recording: takes the phone's compressed video as-is (no re-encode), encodes
//! audio to AAC, and muxes both on a thread of its own so a slow disk can never
//! stall the picture.
//!
//! A new file part begins whenever one MP4 track can't continue: the phone
//! rotated (new frame size) or the connection dropped and came back.

use std::fs::File;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::Instant;

use pd_media::mp4::{Muxer, AUDIO_RATE};
use pd_media::nal::VideoConfig;
use pd_media::Codec;

use crate::aac::AacEncoder;
use crate::log;

const BYTES_PER_FRAME: usize = 4; // s16 stereo
/// Audio timestamps wobble by a few ms; only bigger holes are real.
const GAP_FRAMES: i64 = AUDIO_RATE as i64 / 25;

pub enum Input {
    Config(Codec, Vec<u8>),
    Video {
        data: Vec<u8>,
        pts_us: u64,
        key: bool,
    },
    Audio {
        pcm: Vec<u8>,
        pts_us: u64,
    },
    /// The stream dropped; close this part and wait for the next.
    Break,
}

#[derive(Debug)]
pub enum Event {
    /// The first keyframe is in: we are really recording now.
    Started(Instant),
    Saved(PathBuf),
    Failed(String),
}

/// Handle to a recording in progress. Dropping it finishes the file.
pub struct Recorder {
    tx: Option<Sender<Input>>,
    thread: Option<JoinHandle<()>>,
}

impl Recorder {
    /// `path` names each new part. `config` is the stream's current parameter
    /// sets; the first keyframe after this starts the file.
    pub fn start(
        config: Option<(Codec, Vec<u8>)>,
        with_audio: bool,
        path: impl Fn() -> std::io::Result<PathBuf> + Send + 'static,
        notify: impl Fn(Event) + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        if let Some((codec, data)) = config {
            let _ = tx.send(Input::Config(codec, data));
        }
        let thread = std::thread::Builder::new()
            .name("recorder".into())
            .spawn(move || run(&rx, with_audio, &path, &notify))
            .ok();
        Self { tx: Some(tx), thread }
    }

    pub fn sender(&self) -> Sender<Input> {
        self.tx.clone().expect("recorder is running")
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Part {
    mux: Muxer<File>,
    path: PathBuf,
    start_us: u64,
    last_us: u64,
    /// When `last_us` arrived, to know how long the final frame stayed up.
    last_at: Instant,
    aac: Option<AacEncoder>,
    /// PCM frames handed to the encoder so far.
    audio_frames: i64,
}

fn run(
    rx: &Receiver<Input>,
    with_audio: bool,
    path: &dyn Fn() -> std::io::Result<PathBuf>,
    notify: &dyn Fn(Event),
) {
    let mut config: Option<VideoConfig> = None;
    let mut part: Option<Part> = None;
    let close = |part: &mut Option<Part>| {
        if let Some(p) = part.take() {
            notify(p.finish());
        }
    };
    for input in rx {
        let step = match input {
            Input::Config(codec, data) => {
                let new = VideoConfig::parse(codec, &data);
                if new.is_none() {
                    log!("[rec] unreadable codec config ({} bytes)", data.len());
                }
                // A mere encoder restart repeats the same config: carry on.
                if part.is_some() && new != config {
                    close(&mut part);
                }
                config = new;
                Ok(())
            }
            Input::Break => {
                close(&mut part);
                Ok(())
            }
            Input::Video { data, pts_us, key } => match (&mut part, &config) {
                (Some(p), _) => p.video(&data, pts_us, key),
                (None, Some(c)) if key => {
                    Part::open(c.clone(), with_audio, path, pts_us).and_then(|mut p| {
                        p.video(&data, pts_us, true)?;
                        part = Some(p);
                        notify(Event::Started(Instant::now()));
                        Ok(())
                    })
                }
                _ => Ok(()), // waiting for a keyframe
            },
            Input::Audio { pcm, pts_us } => {
                if let Some(p) = &mut part {
                    p.audio(pcm, pts_us);
                }
                Ok(())
            }
        };
        if let Err(e) = step {
            log!("[rec] {e}");
            // What's on disk stays playable; say so rather than lose it.
            notify(Event::Failed(match e.kind() {
                std::io::ErrorKind::StorageFull => "Recording stopped: the disk is full.".into(),
                _ => format!("Recording stopped: {e}"),
            }));
            return;
        }
    }
    close(&mut part);
}

impl Part {
    fn open(
        config: VideoConfig,
        with_audio: bool,
        path: &dyn Fn() -> std::io::Result<PathBuf>,
        start_us: u64,
    ) -> std::io::Result<Self> {
        let path = path()?;
        let aac = with_audio
            .then(|| AacEncoder::new(160_000).map_err(|e| log!("[rec] no AAC encoder: {e}")).ok())
            .flatten();
        let mux = Muxer::new(File::create(&path)?, config, aac.is_some())?;
        log!("[rec] {}", path.display());
        Ok(Self { mux, path, start_us, last_us: start_us, last_at: Instant::now(), aac, audio_frames: 0 })
    }

    fn video(&mut self, data: &[u8], pts_us: u64, key: bool) -> std::io::Result<()> {
        // Never let time run backwards, whatever the encoder does.
        let pts = pts_us.max(self.last_us);
        self.mux.video(data, pts - self.start_us, key)?;
        (self.last_us, self.last_at) = (pts, Instant::now());
        Ok(())
    }

    /// Place a PCM chunk at its timestamp relative to the first video frame:
    /// trim what came before, fill real gaps with silence.
    fn audio(&mut self, pcm: Vec<u8>, pts_us: u64) {
        if self.aac.is_none() {
            return;
        }
        let at = (pts_us as i64 - self.start_us as i64) * i64::from(AUDIO_RATE) / 1_000_000;
        let (silence, skip) = align(at, self.audio_frames, (pcm.len() / BYTES_PER_FRAME) as i64);
        if silence > 0 {
            self.encode(&vec![0; silence as usize * BYTES_PER_FRAME]);
        }
        self.encode(&pcm[skip as usize * BYTES_PER_FRAME..]);
    }

    fn encode(&mut self, pcm: &[u8]) {
        let Some(aac) = &mut self.aac else { return };
        if pcm.is_empty() {
            return;
        }
        self.audio_frames += (pcm.len() / BYTES_PER_FRAME) as i64;
        let mut packets = Vec::new();
        aac.encode(pcm, &mut packets);
        packets.iter().for_each(|p| self.mux.audio(p));
    }

    fn finish(self) -> Event {
        // Hold the last frame until now: a still screen sends nothing new.
        let end = self.last_us - self.start_us + self.last_at.elapsed().as_micros() as u64;
        match self.mux.finish(end) {
            Ok((_, frames)) => {
                log!("[rec] saved {frames} frames, {:.1}s", end as f64 / 1e6);
                Event::Saved(self.path)
            }
            Err(e) => Event::Failed(format!("Couldn't finish the recording: {e}")),
        }
    }
}

/// Where a chunk of `len` frames starting at `at` goes when `written` frames
/// are already down: (silent frames to insert, leading frames to drop).
fn align(at: i64, written: i64, len: i64) -> (i64, i64) {
    let gap = at - written;
    if written == 0 {
        // First audio: line it up exactly with the first video frame.
        (gap.max(0), (-gap).clamp(0, len))
    } else if gap > GAP_FRAMES {
        (gap, 0)
    } else if gap < -GAP_FRAMES {
        (0, (-gap).min(len))
    } else {
        (0, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_lines_up_with_video() {
        assert_eq!(align(-500, 0, 1024), (0, 500), "trim what predates the video");
        assert_eq!(align(-5000, 0, 1024), (0, 1024), "drop a chunk entirely before it");
        assert_eq!(align(300, 0, 1024), (300, 0), "pad a late start");
        assert_eq!(align(48_100, 48_000, 1024), (0, 0), "ignore jitter");
        assert_eq!(align(96_000, 48_000, 1024), (48_000, 0), "fill a one-second hole");
        assert_eq!(align(40_000, 48_000, 1024), (0, 1024), "drop a replayed chunk");
    }

    /// End to end with real H.264: rotation splits the file, both parts finish.
    #[test]
    fn a_new_frame_size_starts_a_new_part() {
        const CONFIG: &[u8] = include_bytes!("../../pd-media/testdata/h264-728x1600.config");
        let dir = std::env::temp_dir().join(format!("pd-rec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (d, n) = (dir.clone(), std::cell::Cell::new(0));
        let (etx, erx) = mpsc::channel();
        let rec = Recorder::start(
            None,
            false,
            move || {
                n.set(n.get() + 1);
                Ok(d.join(format!("{}.mp4", n.get())))
            },
            move |e| etx.send(e).unwrap(),
        );
        let tx = rec.sender();
        let frame = |pts_us, key| Input::Video { data: vec![0, 0, 1, 0x65, 1, 2], pts_us, key };
        // Same stream with a different PPS id is a "new" config.
        let mut other = CONFIG.to_vec();
        *other.last_mut().unwrap() ^= 0x10;
        for input in [
            frame(1, true), // no config yet: ignored
            Input::Config(Codec::H264, CONFIG.into()),
            frame(10_000_000, false), // not a keyframe: ignored
            frame(10_016_000, true),
            Input::Config(Codec::H264, CONFIG.into()), // encoder restart: same part
            frame(10_032_000, true),
            frame(9_000_000, false), // clock went backwards: tolerated
            Input::Config(Codec::H264, other),
            frame(10_100_000, true),
            Input::Break,
            frame(20_000_000, true), // reconnected
        ] {
            tx.send(input).unwrap();
        }
        drop(tx);
        drop(rec);
        let events: Vec<String> = erx
            .iter()
            .map(|e| match e {
                Event::Started(_) => "start".into(),
                Event::Saved(p) => p.file_name().unwrap().to_string_lossy().into_owned(),
                Event::Failed(e) => e,
            })
            .collect();
        assert_eq!(events, ["start", "1.mp4", "start", "2.mp4", "start", "3.mp4"]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
