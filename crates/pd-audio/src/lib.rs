//! PrismDesk audio: plays the phone's raw PCM through the default Windows
//! output (WASAPI shared mode via cpal).
//!
//! scrcpy runs with `audio_codec=raw`, so the audio socket carries 48 kHz
//! stereo s16le with nothing to decode. Video has priority: audio follows its
//! own clock through an adaptive [`jitter`] buffer and never gates a frame.

mod jitter;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SizedSample};
use jitter::Jitter;

struct Shared {
    jitter: Mutex<Jitter>,
    muted: AtomicBool,
    broken: AtomicBool,
}

/// Audio output that survives unplugged headphones and default-device changes.
///
/// The cpal stream isn't `Send`, so a supervisor thread owns it and rebuilds it
/// whenever the endpoint fails or the user picks another output in Windows.
pub struct Player {
    shared: Arc<Shared>,
    _alive: mpsc::Sender<()>,
}

impl Player {
    pub fn new() -> Player {
        let shared = Arc::new(Shared {
            jitter: Mutex::new(Jitter::new(jitter::SRC_RATE)),
            muted: AtomicBool::new(false),
            broken: AtomicBool::new(true),
        });
        let (alive, dropped) = mpsc::channel();
        let s = shared.clone();
        std::thread::Builder::new().name("audio-out".into()).spawn(move || supervise(&s, &dropped)).ok();
        Player { shared, _alive: alive }
    }

    /// Queue one s16le stereo chunk. Safe to call from any thread.
    pub fn push(&self, pcm: &[u8]) {
        if !self.shared.broken.load(Ordering::Relaxed) {
            self.shared.jitter.lock().unwrap().push_s16(pcm);
        }
    }

    pub fn set_muted(&self, muted: bool) {
        self.shared.muted.store(muted, Ordering::Relaxed);
    }
}

impl Default for Player {
    fn default() -> Self {
        Self::new()
    }
}

fn supervise(shared: &Arc<Shared>, dropped: &mpsc::Receiver<()>) {
    let host = cpal::default_host();
    let mut current: Option<(cpal::Stream, String)> = None;
    loop {
        let name = host.default_output_device().and_then(|d| d.name().ok());
        let stale = shared.broken.load(Ordering::Relaxed) || current.as_ref().map(|c| &c.1) != name.as_ref();
        if stale {
            current = None; // release the old endpoint first
            if let (Some(device), Some(name)) = (host.default_output_device(), name) {
                shared.broken.store(false, Ordering::Relaxed);
                match open(&device, shared) {
                    Ok(stream) => current = Some((stream, name)),
                    Err(e) => {
                        eprintln!("[audio] {name}: {e}");
                        shared.broken.store(true, Ordering::Relaxed);
                    }
                }
            }
        }
        // Wakes immediately when the Player is dropped.
        if dropped.recv_timeout(Duration::from_secs(1)) == Err(mpsc::RecvTimeoutError::Disconnected) {
            return;
        }
    }
}

fn open(device: &cpal::Device, shared: &Arc<Shared>) -> Result<cpal::Stream, String> {
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let config: cpal::StreamConfig = supported.config();
    *shared.jitter.lock().unwrap() = Jitter::new(f64::from(config.sample_rate.0));
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(device, &config, shared),
        SampleFormat::I16 => build::<i16>(device, &config, shared),
        SampleFormat::I32 => build::<i32>(device, &config, shared),
        SampleFormat::U16 => build::<u16>(device, &config, shared),
        other => return Err(format!("unsupported sample format {other:?}")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    println!("[audio] {} Hz, {} ch, {:?}", config.sample_rate.0, config.channels, supported.sample_format());
    Ok(stream)
}

fn build<T: SizedSample + cpal::FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    shared: &Arc<Shared>,
) -> Result<cpal::Stream, cpal::BuildStreamError> {
    let channels = usize::from(config.channels);
    let (s, failed) = (shared.clone(), shared.clone());
    let mut mix = Vec::new();
    device.build_output_stream(
        config,
        move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
            mix.resize(out.len(), 0.0f32);
            s.jitter.lock().unwrap().pull(&mut mix, channels, s.muted.load(Ordering::Relaxed));
            for (o, m) in out.iter_mut().zip(&mix) {
                *o = T::from_sample(*m);
            }
        },
        move |e| {
            eprintln!("[audio] {e}");
            failed.broken.store(true, Ordering::Relaxed);
        },
        None,
    )
}
