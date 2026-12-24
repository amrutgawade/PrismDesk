//! Crash-safe "hybrid" MP4 muxer.
//!
//! While recording, the file is a valid *fragmented* MP4: samples are flushed
//! roughly once a second as `moof`+`mdat` pairs, so a crash, power cut or full
//! disk costs at most the last second. When recording finishes normally we
//! append a conventional `moov` with full sample tables and overwrite a
//! 16-byte `free` placeholder near the start with a 64-bit `mdat` header that
//! swallows all the fragments. The result is an ordinary MP4 that every editor
//! and player seeks instantly — with no remux pass over the data.
//!
//! ```text
//! recording: ftyp free moov(mvex) [moof mdat] [moof mdat] ...
//! finished:  ftyp mdat{ ....................................... } moov
//! ```

use std::io::{self, Seek, SeekFrom, Write};

use crate::nal::VideoConfig;
use crate::Codec;

pub const VIDEO_TIMESCALE: u32 = 90_000;
pub const AUDIO_RATE: u32 = 48_000;
/// PCM frames per AAC-LC packet.
pub const AAC_FRAME: u32 = 1024;
const MOVIE_TIMESCALE: u32 = 1000;
/// Flush a fragment once it spans this long (90 kHz ticks)...
const FRAGMENT_TICKS: u64 = VIDEO_TIMESCALE as u64;
/// ...or holds this many bytes, whichever comes first.
const FRAGMENT_BYTES: usize = 8 << 20;

const VIDEO_ID: u32 = 1;
const AUDIO_ID: u32 = 2;

struct Sample {
    size: u32,
    duration: u32,
    key: bool,
}

#[derive(Default)]
struct Track {
    samples: Vec<Sample>,
    /// (absolute file offset, samples in chunk)
    chunks: Vec<(u64, u32)>,
    duration: u64,
    // The open fragment: samples[frag_start..] and their bytes.
    frag_start: usize,
    frag_time: u64,
    frag_data: Vec<u8>,
}

impl Track {
    fn push(&mut self, data: &[u8], duration: u32, key: bool) {
        self.samples.push(Sample { size: data.len() as u32, duration, key });
        self.frag_data.extend_from_slice(data);
        self.duration += u64::from(duration);
    }

    fn open_samples(&self) -> &[Sample] {
        &self.samples[self.frag_start..]
    }
}

pub struct Muxer<W: Write + Seek> {
    w: W,
    pos: u64,
    placeholder: u64,
    config: VideoConfig,
    video: Track,
    audio: Option<Track>,
    /// Held back until the next frame reveals its duration.
    pending: Option<(Vec<u8>, u64, bool)>,
    sequence: u32,
}

impl<W: Write + Seek> Muxer<W> {
    pub fn new(mut w: W, config: VideoConfig, with_audio: bool) -> io::Result<Self> {
        let mut head = Vec::new();
        atom(&mut head, b"ftyp", |b| {
            b.extend_from_slice(b"isom");
            b.extend_from_slice(&512u32.to_be_bytes());
            b.extend_from_slice(b"isomiso6mp41");
        });
        let placeholder = head.len() as u64;
        atom(&mut head, b"free", |b| b.extend_from_slice(&[0; 8]));
        let audio = with_audio.then(Track::default);
        moov(&mut head, &config, &Track::default(), audio.as_ref(), true);
        w.write_all(&head)?;
        w.flush()?;
        Ok(Self {
            w,
            pos: head.len() as u64,
            placeholder,
            config,
            video: Track::default(),
            audio,
            pending: None,
            sequence: 0,
        })
    }

    pub fn config(&self) -> &VideoConfig {
        &self.config
    }

    /// Number of video frames accepted so far.
    pub fn frames(&self) -> usize {
        self.video.samples.len() + usize::from(self.pending.is_some())
    }

    /// Add one Annex-B video access unit at `time_us` since the first frame.
    pub fn video(&mut self, annexb: &[u8], time_us: u64, key: bool) -> io::Result<()> {
        let data = crate::nal::to_length_prefixed(annexb);
        if data.is_empty() {
            return Ok(());
        }
        let time = time_us * u64::from(VIDEO_TIMESCALE) / 1_000_000;
        self.commit_pending(time)?;
        self.pending = Some((data, time, key));
        Ok(())
    }

    /// Add one raw AAC-LC packet (1024 frames); packets are contiguous from 0.
    pub fn audio(&mut self, aac: &[u8]) {
        if let Some(a) = &mut self.audio {
            a.push(aac, AAC_FRAME, true);
        }
    }

    fn commit_pending(&mut self, until: u64) -> io::Result<()> {
        let Some((data, _, key)) = self.pending.take() else { return Ok(()) };
        // Durations derive from the running total rather than raw deltas so
        // rounding can never make the track drift from the wall clock. Frames
        // sharing a timestamp get one tick each, taken back from the next.
        let duration = until.saturating_sub(self.video.duration).clamp(1, u64::from(u32::MAX));
        self.video.push(&data, duration as u32, key);
        let span = self.video.duration - self.video.frag_time;
        let bytes = self.video.frag_data.len();
        if span >= FRAGMENT_TICKS || bytes >= FRAGMENT_BYTES {
            self.flush_fragment()?;
        }
        Ok(())
    }

    fn flush_fragment(&mut self) -> io::Result<()> {
        let mut tracks: Vec<(u32, &mut Track)> = vec![(VIDEO_ID, &mut self.video)];
        if let Some(a) = &mut self.audio {
            tracks.push((AUDIO_ID, a));
        }
        tracks.retain(|(_, t)| !t.open_samples().is_empty());
        if tracks.is_empty() {
            return Ok(());
        }
        self.sequence += 1;

        // `trun.data_offset` counts from the start of the moof, whose length we
        // only know once it is built. It is a fixed-width field, so build twice.
        let build = |tracks: &[(u32, &mut Track)], moof_len: usize| {
            let mut out = Vec::new();
            atom(&mut out, b"moof", |b| {
                full(b, b"mfhd", 0, 0, |b| b.extend_from_slice(&self.sequence.to_be_bytes()));
                let mut offset = moof_len + 8;
                for (id, t) in tracks {
                    traf(b, *id, t, offset as i32);
                    offset += t.frag_data.len();
                }
            });
            out
        };
        let len = build(&tracks, 0).len();
        let mut out = build(&tracks, len);
        debug_assert_eq!(out.len(), len);

        let payload: usize = tracks.iter().map(|(_, t)| t.frag_data.len()).sum();
        out.extend_from_slice(&(payload as u32 + 8).to_be_bytes());
        out.extend_from_slice(b"mdat");
        for (_, t) in &mut tracks {
            t.chunks.push((self.pos + out.len() as u64, t.open_samples().len() as u32));
            out.append(&mut t.frag_data);
            t.frag_start = t.samples.len();
            t.frag_time = t.duration;
        }
        self.w.write_all(&out)?;
        self.w.flush()?;
        self.pos += out.len() as u64;
        Ok(())
    }

    /// Finalize into a standard MP4. `end_us` is when recording stopped, so the
    /// last frame of a static screen is held for the right time. Returns the
    /// writer and the number of video frames.
    pub fn finish(mut self, end_us: u64) -> io::Result<(W, usize)> {
        let end = end_us * u64::from(VIDEO_TIMESCALE) / 1_000_000;
        // At least one 60 Hz tick, even if we were stopped on the frame itself.
        let last = self.pending.as_ref().map_or(0, |p| p.1);
        self.commit_pending(end.max(last + u64::from(VIDEO_TIMESCALE) / 60))?;
        self.flush_fragment()?;

        let audio = self.audio.take().filter(|a| !a.samples.is_empty());
        let mut tail = Vec::new();
        moov(&mut tail, &self.config, &self.video, audio.as_ref(), false);
        self.w.write_all(&tail)?;
        self.w.flush()?;

        // Only now, with the index safely on disk, hide the fragments.
        self.w.seek(SeekFrom::Start(self.placeholder))?;
        let mut hdr = [0u8; 16];
        hdr[..4].copy_from_slice(&1u32.to_be_bytes()); // size=1: 64-bit size follows
        hdr[4..8].copy_from_slice(b"mdat");
        hdr[8..].copy_from_slice(&(self.pos - self.placeholder).to_be_bytes());
        self.w.write_all(&hdr)?;
        self.w.flush()?;
        Ok((self.w, self.video.samples.len()))
    }
}

// ------------------------------------------------------------------- atoms

fn atom(out: &mut Vec<u8>, kind: &[u8; 4], body: impl FnOnce(&mut Vec<u8>)) {
    let start = out.len();
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(kind);
    body(out);
    let size = (out.len() - start) as u32;
    out[start..start + 4].copy_from_slice(&size.to_be_bytes());
}

/// An atom with the version + 24-bit flags header.
fn full(out: &mut Vec<u8>, kind: &[u8; 4], version: u8, flags: u32, body: impl FnOnce(&mut Vec<u8>)) {
    atom(out, kind, |b| {
        b.extend_from_slice(&(u32::from(version) << 24 | flags).to_be_bytes());
        body(b);
    });
}

fn u16s(b: &mut Vec<u8>, vals: &[u16]) {
    vals.iter().for_each(|v| b.extend_from_slice(&v.to_be_bytes()));
}

fn u32s(b: &mut Vec<u8>, vals: &[u32]) {
    vals.iter().for_each(|v| b.extend_from_slice(&v.to_be_bytes()));
}

const MATRIX: [u32; 9] = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000];

fn moov(out: &mut Vec<u8>, cfg: &VideoConfig, video: &Track, audio: Option<&Track>, fragmented: bool) {
    let ms = |t: &Track, scale: u32| t.duration * u64::from(MOVIE_TIMESCALE) / u64::from(scale);
    let total = ms(video, VIDEO_TIMESCALE).max(audio.map_or(0, |a| ms(a, AUDIO_RATE)));
    atom(out, b"moov", |b| {
        full(b, b"mvhd", 0, 0, |b| {
            u32s(b, &[0, 0, MOVIE_TIMESCALE, total as u32, 0x10000]);
            u16s(b, &[0x0100, 0]);
            u32s(b, &[0, 0]);
            u32s(b, &MATRIX);
            u32s(b, &[0; 6]);
            u32s(b, &[3]); // next track id
        });
        trak(b, VIDEO_ID, video, ms(video, VIDEO_TIMESCALE), VIDEO_TIMESCALE, Some(cfg));
        if let Some(a) = audio {
            trak(b, AUDIO_ID, a, ms(a, AUDIO_RATE), AUDIO_RATE, None);
        }
        if fragmented {
            atom(b, b"mvex", |b| {
                for id in std::iter::once(VIDEO_ID).chain(audio.map(|_| AUDIO_ID)) {
                    full(b, b"trex", 0, 0, |b| u32s(b, &[id, 1, 0, 0, 0]));
                }
            });
        }
    });
}

/// `video` is the video config, or None for the AAC track.
fn trak(b: &mut Vec<u8>, id: u32, t: &Track, dur_ms: u64, scale: u32, video: Option<&VideoConfig>) {
    atom(b, b"trak", |b| {
        full(b, b"tkhd", 0, 3, |b| {
            u32s(b, &[0, 0, id, 0, dur_ms as u32, 0, 0]);
            u16s(b, &[0, 0, if video.is_some() { 0 } else { 0x0100 }, 0]);
            u32s(b, &MATRIX);
            let (w, h) = video.map_or((0, 0), |c| (c.width, c.height));
            u32s(b, &[w << 16, h << 16]);
        });
        atom(b, b"mdia", |b| {
            full(b, b"mdhd", 1, 0, |b| {
                b.extend_from_slice(&[0; 16]);
                u32s(b, &[scale]);
                b.extend_from_slice(&t.duration.to_be_bytes());
                u16s(b, &[0x55c4, 0]); // "und"
            });
            full(b, b"hdlr", 0, 0, |b| {
                u32s(b, &[0]);
                b.extend_from_slice(if video.is_some() { b"vide" } else { b"soun" });
                u32s(b, &[0; 3]);
                b.extend_from_slice(b"PrismDesk\0");
            });
            atom(b, b"minf", |b| {
                if video.is_some() {
                    full(b, b"vmhd", 0, 1, |b| u16s(b, &[0; 4]));
                } else {
                    full(b, b"smhd", 0, 0, |b| u16s(b, &[0; 2]));
                }
                atom(b, b"dinf", |b| {
                    full(b, b"dref", 0, 0, |b| {
                        u32s(b, &[1]);
                        full(b, b"url ", 0, 1, |_| {});
                    });
                });
                stbl(b, t, video);
            });
        });
    });
}

fn stbl(b: &mut Vec<u8>, t: &Track, video: Option<&VideoConfig>) {
    atom(b, b"stbl", |b| {
        full(b, b"stsd", 0, 0, |b| {
            u32s(b, &[1]);
            match video {
                Some(c) => video_entry(b, c),
                None => audio_entry(b),
            }
        });
        full(b, b"stts", 0, 0, |b| {
            counted(b, runs(t.samples.iter().map(|s| s.duration)));
        });
        if video.is_some() && t.samples.iter().any(|s| !s.key) {
            full(b, b"stss", 0, 0, |b| {
                let keys: Vec<u32> =
                    (1u32..).zip(&t.samples).filter(|(_, s)| s.key).map(|(i, _)| i).collect();
                u32s(b, &[keys.len() as u32]);
                u32s(b, &keys);
            });
        }
        full(b, b"stsc", 0, 0, |b| {
            // Run-length by "samples per chunk": only emit when it changes.
            let mut rows: Vec<[u32; 3]> = Vec::new();
            for (i, (_, n)) in (1u32..).zip(&t.chunks) {
                if rows.last().map(|r| r[1]) != Some(*n) {
                    rows.push([i, *n, 1]);
                }
            }
            u32s(b, &[rows.len() as u32]);
            rows.iter().for_each(|r| u32s(b, r));
        });
        full(b, b"stsz", 0, 0, |b| {
            u32s(b, &[0, t.samples.len() as u32]);
            t.samples.iter().for_each(|s| u32s(b, &[s.size]));
        });
        full(b, b"co64", 0, 0, |b| {
            u32s(b, &[t.chunks.len() as u32]);
            t.chunks.iter().for_each(|(o, _)| b.extend_from_slice(&o.to_be_bytes()));
        });
    });
}

fn runs(it: impl Iterator<Item = u32>) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for v in it {
        match out.last_mut() {
            Some((n, last)) if *last == v => *n += 1,
            _ => out.push((1, v)),
        }
    }
    out
}

fn counted(b: &mut Vec<u8>, rows: Vec<(u32, u32)>) {
    u32s(b, &[rows.len() as u32]);
    rows.iter().for_each(|(n, v)| u32s(b, &[*n, *v]));
}

fn video_entry(b: &mut Vec<u8>, c: &VideoConfig) {
    let (entry, record) = match c.codec {
        Codec::H264 => (b"avc1", b"avcC"),
        Codec::H265 => (b"hvc1", b"hvcC"),
    };
    atom(b, entry, |b| {
        b.extend_from_slice(&[0; 6]);
        u16s(b, &[1]);
        b.extend_from_slice(&[0; 16]);
        u16s(b, &[c.width as u16, c.height as u16]);
        u32s(b, &[0x0048_0000, 0x0048_0000, 0]);
        u16s(b, &[1]);
        b.extend_from_slice(&[0; 32]); // compressor name
        u16s(b, &[24, 0xffff]);
        atom(b, record, |b| b.extend_from_slice(&c.record));
    });
}

fn audio_entry(b: &mut Vec<u8>) {
    atom(b, b"mp4a", |b| {
        b.extend_from_slice(&[0; 6]);
        u16s(b, &[1]);
        u32s(b, &[0, 0]);
        u16s(b, &[2, 16, 0, 0]);
        u32s(b, &[AUDIO_RATE << 16]);
        full(b, b"esds", 0, 0, |b| {
            // ES_Descriptor > DecoderConfig(AAC) > AudioSpecificConfig(LC, 48k, 2ch)
            b.extend_from_slice(&[0x03, 25, 0, 0, 0]);
            b.extend_from_slice(&[0x04, 17, 0x40, 0x15, 0, 0, 0]);
            u32s(b, &[0, 0]);
            b.extend_from_slice(&[0x05, 2, 0x11, 0x90, 0x06, 1, 0x02]);
        });
    });
}

fn traf(b: &mut Vec<u8>, id: u32, t: &Track, data_offset: i32) {
    atom(b, b"traf", |b| {
        full(b, b"tfhd", 0, 0x02_0000, |b| u32s(b, &[id])); // default-base-is-moof
        full(b, b"tfdt", 1, 0, |b| b.extend_from_slice(&t.frag_time.to_be_bytes()));
        full(b, b"trun", 0, 0x701, |b| {
            let samples = t.open_samples();
            u32s(b, &[samples.len() as u32]);
            b.extend_from_slice(&data_offset.to_be_bytes());
            for s in samples {
                u32s(b, &[s.duration, s.size, if s.key { 0x0200_0000 } else { 0x0101_0000 }]);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn config() -> VideoConfig {
        VideoConfig { codec: Codec::H264, width: 728, height: 1600, record: vec![1, 2, 3] }
    }

    /// Top-level (type, offset, size) list, checking sizes tile the file.
    fn top(data: &[u8]) -> Vec<(String, usize, usize)> {
        let (mut at, mut out) = (0, Vec::new());
        while at < data.len() {
            let mut size = u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
            if size == 1 {
                size = u64::from_be_bytes(data[at + 8..at + 16].try_into().unwrap()) as usize;
            }
            out.push((String::from_utf8_lossy(&data[at + 4..at + 8]).into(), at, size));
            at += size;
        }
        assert_eq!(at, data.len(), "atoms must tile the file exactly");
        out
    }

    fn feed(m: &mut Muxer<Cursor<Vec<u8>>>, frames: u64) {
        for i in 0..frames {
            m.video(&[0, 0, 1, 0x65, i as u8, 7], i * 16_667, i % 60 == 0).unwrap();
            m.audio(&[0x21, i as u8]);
        }
    }

    #[test]
    fn unfinished_file_is_a_valid_fragmented_mp4() {
        let mut m = Muxer::new(Cursor::new(Vec::new()), config(), true).unwrap();
        feed(&mut m, 200);
        let data = m.w.get_ref().clone(); // as if the process died here
        let kinds: Vec<String> = top(&data).into_iter().map(|t| t.0).collect();
        assert_eq!(kinds, ["ftyp", "free", "moov", "moof", "mdat", "moof", "mdat", "moof", "mdat"]);
    }

    #[test]
    fn finished_file_is_a_plain_mp4() {
        let mut m = Muxer::new(Cursor::new(Vec::new()), config(), true).unwrap();
        feed(&mut m, 200);
        let (w, frames) = m.finish(200 * 16_667).unwrap();
        assert_eq!(frames, 200);
        let data = w.into_inner();
        let t = top(&data);
        assert_eq!(t.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), ["ftyp", "mdat", "moov"]);
        let moov = &data[t[2].1..];
        assert!(!moov.windows(4).any(|w| w == b"mvex"), "no fragments advertised");
    }

    #[test]
    fn chunk_offsets_point_at_the_samples() {
        let mut m = Muxer::new(Cursor::new(Vec::new()), config(), false).unwrap();
        feed(&mut m, 130);
        m.commit_pending(130 * 1500).unwrap();
        m.flush_fragment().unwrap();
        let chunks = m.video.chunks.clone();
        let data = m.w.get_ref();
        let mut n = 0u8;
        for (at, count) in chunks {
            for k in 0..count as usize {
                let s = &data[at as usize + k * 7..][..7];
                assert_eq!(s, [0, 0, 0, 3, 0x65, n, 7]);
                n = n.wrapping_add(1);
            }
        }
        assert_eq!(n, 130);
    }

    #[test]
    fn durations_never_drift() {
        let mut m = Muxer::new(Cursor::new(Vec::new()), config(), false).unwrap();
        // 7001 us does not divide the 90 kHz clock; naive per-frame rounding
        // would lose ~10 ticks per 100 frames.
        for i in 0..1000u64 {
            m.video(&[0, 0, 1, 0x41, 1], i * 7001, i == 0).unwrap();
        }
        m.commit_pending(1000 * 7001 * 9 / 100).unwrap();
        assert_eq!(m.video.duration, 1000 * 7001 * 9 / 100);
    }

    #[test]
    fn last_frame_is_held_until_the_stop() {
        let mut m = Muxer::new(Cursor::new(Vec::new()), config(), false).unwrap();
        m.video(&[0, 0, 1, 0x65, 1], 0, true).unwrap();
        m.commit_pending(5 * 90_000).unwrap();
        assert_eq!(m.video.samples[0].duration, 5 * 90_000);
    }

    #[test]
    fn repeated_timestamps_do_not_shift_later_frames() {
        let mut m = Muxer::new(Cursor::new(Vec::new()), config(), false).unwrap();
        for t in [0, 16_000, 16_000, 16_000, 32_000] {
            m.video(&[0, 0, 1, 0x41, 1], t, t == 0).unwrap();
        }
        m.commit_pending(48 * 90).unwrap();
        let d: Vec<u32> = m.video.samples.iter().map(|s| s.duration).collect();
        assert_eq!(d, [1440, 1, 1, 1438, 1440]);
    }
}
