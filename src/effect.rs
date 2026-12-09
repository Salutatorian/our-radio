use rodio::Source;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Above this the low-pass is skipped, so the radio is clean inside the car.
const OPEN: f32 = 16_000.0;
/// The script loop runs every frame; quiet from it for this long means the
/// game stopped running scripts (paused), so the radio stops too.
const STALL_MS: u64 = 300;

/// What the script thread wants the car speaker to sound like. The audio
/// thread glides toward these values so changes never click.
pub struct Controls {
    gain: AtomicU32,
    cutoff: AtomicU32,
    pan: AtomicU32,
    outside: AtomicU32,
    start: Instant,
    alive_ms: AtomicU64,
    paused: AtomicBool,
}

impl Controls {
    pub fn new() -> Arc<Self> {
        let controls = Controls {
            gain: AtomicU32::new(0),
            cutoff: AtomicU32::new(0),
            pan: AtomicU32::new(0),
            outside: AtomicU32::new(0),
            start: Instant::now(),
            alive_ms: AtomicU64::new(0),
            paused: AtomicBool::new(false),
        };
        controls.inside();
        Arc::new(controls)
    }

    /// Called every script frame, with whether the game is paused.
    pub fn alive(&self, paused: bool) {
        self.alive_ms.store(self.start.elapsed().as_millis() as u64, Ordering::Relaxed);
        self.paused.store(paused, Ordering::Relaxed);
    }

    fn held(&self) -> bool {
        let quiet = (self.start.elapsed().as_millis() as u64).saturating_sub(self.alive_ms.load(Ordering::Relaxed));
        self.paused.load(Ordering::Relaxed) || quiet > STALL_MS
    }

    pub fn inside(&self) {
        self.set(1.0, 20_000.0, 0.0, 0.0);
    }

    /// `pan` is -1 when the car is to the left of the camera, 1 to the right.
    pub fn set(&self, gain: f32, cutoff: f32, pan: f32, outside: f32) {
        self.gain.store(gain.to_bits(), Ordering::Relaxed);
        self.cutoff.store(cutoff.to_bits(), Ordering::Relaxed);
        self.pan.store(pan.to_bits(), Ordering::Relaxed);
        self.outside.store(outside.to_bits(), Ordering::Relaxed);
    }

    fn get(&self) -> [f32; 4] {
        [&self.gain, &self.cutoff, &self.pan, &self.outside]
            .map(|v| f32::from_bits(v.load(Ordering::Relaxed)))
    }
}

/// Plays a song as if it came out of the car: quieter with distance, muffled
/// through the body when you are outside, and placed toward the car.
pub struct CarSpeaker<S> {
    inner: S,
    controls: Arc<Controls>,
    now: [f32; 4],
    target: [f32; 4],
    low: [[f32; 2]; 2],
    pending: Option<f32>,
    frames: u32,
    checks: u32,
    holding: bool,
}

impl<S> CarSpeaker<S> {
    pub fn new(inner: S, controls: Arc<Controls>) -> Self {
        let now = controls.get();
        CarSpeaker {
            inner,
            controls,
            now,
            target: now,
            low: [[0.0; 2]; 2],
            pending: None,
            frames: 0,
            checks: 0,
            holding: false,
        }
    }
}

impl<S: Source<Item = f32>> CarSpeaker<S> {
    fn glide(&mut self) {
        if self.frames % 64 == 0 {
            self.target = self.controls.get();
        }
        self.frames = self.frames.wrapping_add(1);
        let rate = self.inner.sample_rate().max(1) as f32;
        let k = 1.0 - (-1.0 / (0.08 * rate)).exp();
        for (now, target) in self.now.iter_mut().zip(self.target) {
            *now += (target - *now) * k;
        }
    }

    fn muffle(&mut self, channel: usize, x: f32) -> f32 {
        let cutoff = self.now[1];
        let state = &mut self.low[channel];
        if cutoff >= OPEN {
            *state = [x, x];
            return x;
        }
        let rate = self.inner.sample_rate().max(1) as f32;
        let a = 1.0 - (-std::f32::consts::TAU * cutoff / rate).exp();
        state[0] += (x - state[0]) * a;
        state[1] += (state[0] - state[1]) * a;
        state[1]
    }
}

impl<S: Source<Item = f32>> Iterator for CarSpeaker<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if let Some(right) = self.pending.take() {
            return Some(right);
        }
        let stereo = self.inner.channels() == 2;
        if self.checks % 64 == 0 {
            self.holding = self.controls.held();
        }
        self.checks = self.checks.wrapping_add(1);
        // Silence in whole frames, without reading the song, so it picks up
        // where it stopped and the channels stay in order.
        if self.holding {
            if stereo {
                self.pending = Some(0.0);
            }
            return Some(0.0);
        }
        let left = self.inner.next()?;
        self.glide();
        let [gain, _, pan, outside] = self.now;
        if !stereo {
            return Some(self.muffle(0, left) * gain);
        }
        let right = self.inner.next().unwrap_or(left);
        // Outside, the car is one point in the world, so the mix folds to
        // mono and leans toward the ear facing the car.
        let mid = (left + right) * 0.5;
        let left = left + (mid - left) * outside;
        let right = right + (mid - right) * outside;
        let pan = pan * outside;
        let left_gain = 1.0 - pan.max(0.0) * 0.7;
        let right_gain = 1.0 + pan.min(0.0) * 0.7;
        let left = self.muffle(0, left) * gain * left_gain;
        self.pending = Some(self.muffle(1, right) * gain * right_gain);
        Some(left)
    }
}

impl<S: Source<Item = f32>> Source for CarSpeaker<S> {
    fn current_frame_len(&self) -> Option<usize> {
        self.inner.current_frame_len().map(|n| n + self.pending.is_some() as usize)
    }

    fn channels(&self) -> u16 {
        self.inner.channels()
    }

    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}
