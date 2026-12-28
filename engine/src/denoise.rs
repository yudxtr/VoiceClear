//! AI noise removal with DeepFilterNet3, running locally on the CPU.

use anyhow::{ensure, Result};
use df::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::{ArrayView2, ArrayViewMut2};

use crate::dsp::db_to_gain;
use crate::HOP;

/// Frames the model needs before its output reflects current input.
const WARM_UP: usize = 5;
/// Frames between a sound going into the model and coming out.
const DELAY: usize = 3;
/// Below this energy (-69 dB) there is nothing to hear.
const SILENCE: f32 = 1.2e-7;
/// Frames of silence before the model rests, long enough for pauses in quiet speech.
const REST: usize = 100;

/// The model takes speech below about -50 dB for noise and removes it, and many laptop
/// microphones are that quiet. This finds the gain that brings any microphone to a level the
/// model knows. The same gain is taken off again afterwards, so the user's volume stays as it was.
struct Boost {
    /// Loudness of the loudest sound lately, in dB.
    level: f32,
    /// Frames since that sound.
    age: u32,
    gain_db: f32,
    /// Gain at the start and end of the frames that are inside the model, newest first.
    ramps: [(f32, f32); DELAY + 1],
}

impl Boost {
    const TARGET: f32 = -26.0;
    const MOST: f32 = 45.0;
    /// Frames to keep the gain still after a loud sound, so it does not move between words.
    const HOLD: u32 = 50;

    fn new() -> Self {
        // Ready for a quiet microphone from the first word; a loud one lowers it at once.
        Self { level: -100.0, age: 0, gain_db: 0.0, ramps: [(1.0, 1.0); DELAY + 1] }
    }

    fn raise(&mut self, frame: &mut [f32]) {
        let now = 10.0 * energy(frame).max(1e-10).log10();
        self.age += 1;
        if now >= self.level {
            (self.level, self.age) = (now, 0);
        } else if self.age > Self::HOLD {
            self.level = now.max(self.level - 0.2);
        }
        let wanted = (Self::TARGET - self.level).clamp(0.0, Self::MOST);
        self.gain_db += (wanted - self.gain_db).max(-4.0);
        self.ramps.rotate_right(1);
        self.ramps[0] = (self.ramps[1].1, db_to_gain(self.gain_db));
        let ramp = self.ramps[0];
        for (i, v) in frame.iter_mut().enumerate() {
            *v *= Self::at(ramp, i);
        }
    }

    fn undo(&self, frame: &mut [f32]) {
        let ramp = self.ramps[DELAY];
        for (i, v) in frame.iter_mut().enumerate() {
            *v /= Self::at(ramp, i);
        }
    }

    fn at((from, to): (f32, f32), i: usize) -> f32 {
        from + (to - from) * (i + 1) as f32 / HOP as f32
    }
}

fn energy(x: &[f32]) -> f32 {
    x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Off,
    /// Model is running but its output is not used yet.
    Warming(usize),
    On,
}

pub struct Denoiser {
    model: DfTract,
    boost: Boost,
    mode: Mode,
    wet: Vec<f32>,
    feed: Vec<f32>,
    silent_frames: usize,
    rng: u32,
    /// How far the model thinks speech stands above the noise, in dB, -15..=35.
    speech_db: f32,
    /// Energy of the frames that are inside the model, newest first.
    powers: [f32; DELAY + 1],
}

impl Denoiser {
    pub fn new() -> Result<Self> {
        // The library's default thresholds skip processing stages while speech is loud and
        // clear, which makes the voice jump in level. These are the values its own tool uses.
        let params = RuntimeParams::default_with_ch(1).with_thresholds(-15.0, 35.0, 35.0);
        let model = DfTract::new(DfParams::default(), &params)?;
        ensure!(model.hop_size == HOP && model.sr == crate::SAMPLE_RATE, "unexpected model format");
        Ok(Self {
            model,
            boost: Boost::new(),
            mode: Mode::Off,
            wet: vec![0.0; HOP],
            feed: vec![0.0; HOP],
            silent_frames: 0,
            rng: 0x2545_F491,
            speech_db: -15.0,
            powers: [0.0; DELAY + 1],
        })
    }

    /// `strength` 0..=100 sets how far noise may be turned down (6 dB up to unlimited).
    pub fn set_strength(&mut self, strength: f32) {
        let s = strength.clamp(0.0, 100.0);
        self.model.set_atten_lim(if s >= 99.5 { 100.0 } else { 6.0 + s * 0.6 });
    }

    /// Whether the last cleaned frame is surely a voice. Bursts of noise that slip through lose
    /// more of their energy than speech does, and the model is less sure of them.
    pub fn heard_speech(&self) -> bool {
        self.speech_db > 5.0 && self.powers[DELAY] < energy(&self.wet) * 2.5
    }

    fn run_model(&mut self, input: &[f32]) -> Result<()> {
        self.powers.rotate_right(1);
        self.powers[0] = energy(input);
        self.feed.copy_from_slice(input);
        self.boost.raise(&mut self.feed);
        self.silent_frames = if self.powers[0] < SILENCE { self.silent_frames + 1 } else { 0 };
        if self.silent_frames > REST {
            // The model rests on digital silence, which saves most of the work in a quiet room. It
            // would replay the frames it still holds once sound returns, so first flush it with
            // inaudible noise.
            self.feed.fill(0.0);
            if self.silent_frames <= REST + WARM_UP {
                for v in &mut self.feed {
                    self.rng ^= self.rng << 13;
                    self.rng ^= self.rng >> 17;
                    self.rng ^= self.rng << 5;
                    *v = (self.rng as f32 / u32::MAX as f32 - 0.5) * 1.4e-3;
                }
            }
        }
        let x = ArrayView2::from_shape((1, HOP), &self.feed)?;
        let y = ArrayViewMut2::from_shape((1, HOP), &mut self.wet)?;
        self.speech_db = self.model.process(x, y)?;
        self.boost.undo(&mut self.wet);
        Ok(())
    }

    /// Cleans one frame in place. Switching on or off cross-fades over 10 ms.
    pub fn process(&mut self, frame: &mut [f32], enabled: bool) -> Result<()> {
        debug_assert_eq!(frame.len(), HOP);
        if self.mode == Mode::Off && !enabled {
            return Ok(());
        }
        self.run_model(frame)?;
        let ramp = |i: usize| i as f32 / HOP as f32;
        self.mode = match (self.mode, enabled) {
            (Mode::On, true) => {
                frame.copy_from_slice(&self.wet);
                Mode::On
            }
            (Mode::On, false) => {
                for (i, (d, w)) in frame.iter_mut().zip(&self.wet).enumerate() {
                    *d = w + (*d - w) * ramp(i);
                }
                Mode::Off
            }
            (Mode::Warming(0), true) => {
                for (i, (d, w)) in frame.iter_mut().zip(&self.wet).enumerate() {
                    *d += (w - *d) * ramp(i);
                }
                Mode::On
            }
            (Mode::Warming(n), true) => Mode::Warming(n - 1),
            (Mode::Off, true) => Mode::Warming(WARM_UP - 1),
            (_, false) => Mode::Off,
        };
        Ok(())
    }
}
