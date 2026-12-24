//! Adaptive jitter buffer: turns bursty 48 kHz stereo packets into a steady
//! stream at the output device's rate.
//!
//! The phone's clock and the sound card's clock never agree exactly, so a plain
//! FIFO slowly drains (clicks) or grows (lag). Instead we resample by a hair —
//! at most 0.5 %, far below audible — to hold the buffer at its target depth.
//! The target starts low for latency and grows only if this link proves jittery.

use std::collections::VecDeque;

pub const SRC_RATE: f64 = 48_000.0;
const MIN_TARGET: f64 = 2_400.0; // 50 ms
const MAX_TARGET: f64 = 7_200.0; // 150 ms
const MAX_STRETCH: f64 = 0.005;
/// Fade over this many output frames when starting or stopping, to avoid clicks.
const FADE: f32 = 1.0 / 256.0;

pub struct Jitter {
    queue: VecDeque<[f32; 2]>,
    /// Source frames consumed per output frame, before drift correction.
    step: f64,
    /// Fractional read position between queue[1] and queue[2].
    frac: f64,
    target: f64,
    /// Smoothed depth; raw depth saws up and down by a packet.
    level: f64,
    playing: bool,
    gain: f32,
    last: [f32; 2],
}

impl Jitter {
    pub fn new(out_rate: f64) -> Self {
        Self {
            queue: VecDeque::with_capacity(SRC_RATE as usize / 2),
            step: SRC_RATE / out_rate,
            frac: 0.0,
            target: MIN_TARGET,
            level: 0.0,
            playing: false,
            gain: 0.0,
            last: [0.0; 2],
        }
    }

    pub fn push_s16(&mut self, bytes: &[u8]) {
        self.queue.extend(bytes.as_chunks::<4>().0.iter().map(|f| {
            [i16::from_le_bytes([f[0], f[1]]), i16::from_le_bytes([f[2], f[3]])]
                .map(|s| f32::from(s) / 32768.0)
        }));
        // A stall followed by a burst: jump back to live instead of lagging.
        let cap = (self.target * 3.0) as usize;
        if self.queue.len() > cap {
            self.queue.drain(..self.queue.len() - self.target as usize);
            self.level = self.target;
        }
    }

    /// Fill `out` (interleaved, `channels` wide).
    pub fn pull(&mut self, out: &mut [f32], channels: usize, muted: bool) {
        if !self.playing && self.queue.len() as f64 >= self.target {
            self.playing = true;
            self.level = self.queue.len() as f64;
        }
        self.level += (self.queue.len() as f64 - self.level) * 0.02;
        let error = (self.level - self.target) / self.target;
        let step = self.step * (1.0 + (error * 0.02).clamp(-MAX_STRETCH, MAX_STRETCH));

        for frame in out.chunks_exact_mut(channels) {
            if self.playing && self.queue.len() < 4 {
                self.playing = false; // underrun: re-prime a little deeper
                self.target = (self.target * 1.25).min(MAX_TARGET);
            }
            if self.playing {
                self.last = self.interpolate();
                self.frac += step;
                while self.frac >= 1.0 && !self.queue.is_empty() {
                    self.queue.pop_front();
                    self.frac -= 1.0;
                }
            }
            let goal = if self.playing && !muted { 1.0 } else { 0.0 };
            self.gain += (goal - self.gain).clamp(-FADE, FADE);
            let [l, r] = self.last.map(|s| s * self.gain);
            match frame {
                [mono] => *mono = (l + r) * 0.5,
                [a, b, rest @ ..] => {
                    (*a, *b) = (l, r);
                    rest.fill(0.0);
                }
                [] => {}
            }
        }
    }

    /// 4-point Catmull-Rom between queue[1] and queue[2].
    fn interpolate(&self) -> [f32; 2] {
        let t = self.frac as f32;
        std::array::from_fn(|c| {
            let [a, b, d, e] = std::array::from_fn(|i| self.queue[i][c]);
            b + 0.5 * t * (d - a + t * (2.0 * a - 5.0 * b + 4.0 * d - e + t * (3.0 * (b - d) + e - a)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(start: usize, frames: usize) -> Vec<u8> {
        (start..start + frames)
            .flat_map(|i| {
                let s = ((i as f64 * 440.0 / SRC_RATE * std::f64::consts::TAU).sin() * 16000.0) as i16;
                [s.to_le_bytes(), s.to_le_bytes()].concat()
            })
            .collect()
    }

    /// Run `secs` of audio with the phone's clock off by `drift`; returns
    /// (final depth in frames, longest silent run after start-up).
    fn simulate(out_rate: f64, drift: f64, secs: usize) -> (usize, usize) {
        let mut j = Jitter::new(out_rate);
        let block = out_rate as usize / 100;
        let (mut sent, mut owed) = (0usize, 0.0);
        let (mut silent, mut worst) = (0, 0);
        for tick in 0..secs * 100 {
            owed += SRC_RATE / 100.0 * (1.0 + drift);
            while owed >= 1024.0 {
                j.push_s16(&tone(sent, 1024));
                sent += 1024;
                owed -= 1024.0;
            }
            let mut out = vec![0.0; block * 2];
            j.pull(&mut out, 2, false);
            if tick > 20 {
                for f in out.as_chunks::<2>().0 {
                    silent = if f[0] == 0.0 { silent + 1 } else { 0 };
                    worst = worst.max(silent);
                }
            }
        }
        (j.queue.len(), worst)
    }

    fn holds_latency(rate: f64) {
        for drift in [-0.001, 0.0, 0.001] {
            let (depth, worst) = simulate(rate, drift, 60);
            assert!(depth < 4_800, "{rate} Hz, drift {drift}: {depth} frames queued");
            assert!(worst < 4, "{rate} Hz, drift {drift}: gap of {worst} frames");
        }
    }

    #[test]
    fn holds_latency_under_drift_44k() {
        holds_latency(44_100.0);
    }

    #[test]
    fn holds_latency_under_drift_48k() {
        holds_latency(48_000.0);
    }

    #[test]
    fn holds_latency_under_drift_96k() {
        holds_latency(96_000.0);
    }

    #[test]
    fn burst_after_a_stall_snaps_back_to_live() {
        let mut j = Jitter::new(48_000.0);
        for _ in 0..100 {
            j.push_s16(&tone(0, 1024)); // over 2 s arriving at once
        }
        assert!(j.queue.len() as f64 <= MIN_TARGET * 3.0);
    }

    #[test]
    fn silent_until_primed_and_when_muted() {
        let mut j = Jitter::new(48_000.0);
        let mut out = [1.0f32; 64];
        j.pull(&mut out, 2, false);
        assert!(out.iter().all(|s| *s == 0.0));
        j.push_s16(&tone(0, 4800));
        let mut out = [1.0f32; 960];
        j.pull(&mut out, 2, true);
        assert!(out.iter().all(|s| *s == 0.0));
    }

    #[test]
    fn underrun_deepens_the_buffer() {
        let mut j = Jitter::new(48_000.0);
        j.push_s16(&tone(0, 3000));
        j.pull(&mut [0.0; 9600], 2, false);
        assert!(j.target > MIN_TARGET && !j.playing);
    }

    #[test]
    fn mono_and_surround_layouts() {
        let mut j = Jitter::new(48_000.0);
        j.push_s16(&tone(0, 4800));
        let mut mono = [9.0f32; 100];
        j.pull(&mut mono, 1, false);
        assert!(mono.iter().all(|s| s.abs() <= 1.0));
        let mut six = [9.0f32; 600];
        j.pull(&mut six, 6, false);
        assert!(six.as_chunks::<6>().0.iter().all(|f| f[2..] == [0.0; 4]));
    }
}
