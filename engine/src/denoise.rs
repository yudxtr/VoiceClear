//! AI noise removal with DeepFilterNet3, running locally on the CPU.

use anyhow::{ensure, Result};
use df::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::{ArrayView2, ArrayViewMut2};

use crate::HOP;

/// Frames the model needs before its output reflects current input.
const WARM_UP: usize = 5;
/// Frames between a sound going into the model and coming out.
const DELAY: usize = 3;
/// Below this energy (-69 dB) there is nothing to hear.
const SILENCE: f32 = 1.2e-7;
/// Frames of silence before the model rests on a quiet microphone, so soft sounds between words
/// are kept.
const REST: usize = 100;

/// The model takes speech below about -50 dB for noise and removes it, and many laptop
/// microphones are that quiet. So it hears a quiet microphone 23 dB louder, and its answer is
/// turned down again by the same amount. A normal microphone is left exactly as it is.
///
/// The gain only ever has these two values, and changes in a pause: the model needs a second to
/// get used to a new level, and would damage the voice meanwhile.
struct Boost {
    quiet: bool,
    /// Frames that show the microphone is loud, and frames of quiet speech, seen lately.
    loud: u32,
    faint: u32,
    /// Frames since the last sound that the model hears well as it is.
    since_clear: u32,
    /// Loudness of the steady background, in dB.
    floor: f32,
    /// Gain at the start and end of the frames that are inside the model, newest first.
    ramps: [(f32, f32); DELAY + 1],
}

impl Boost {
    const GAIN: f32 = 14.0;
    /// Speech this loud, or a steady background this loud, comes from a normal microphone.
    const LOUD: f32 = -27.0;
    const LOUD_FLOOR: f32 = -40.0;
    const CLEAR: f32 = -38.0;

    fn new() -> Self {
        // Every voice survives with the gain, so start with it.
        let ramps = [(Self::GAIN, Self::GAIN); DELAY + 1];
        Self { quiet: true, loud: 0, faint: 0, since_clear: 0, floor: 0.0, ramps }
    }

    /// Chooses the gain for the next frame, whose loudness in dB is `now`.
    fn choose(&mut self, now: f32) {
        self.floor = now.min(self.floor + 0.02).max(-90.0);
        self.since_clear += 1;
        if now > Self::CLEAR {
            (self.faint, self.since_clear) = (0, 0);
        }
        if self.quiet {
            if now > Self::LOUD || self.floor > Self::LOUD_FLOOR {
                self.loud += 1;
            }
            if self.loud >= 30 && now < self.floor + 6.0 {
                (self.quiet, self.faint) = (false, 0);
            }
        } else if self.since_clear > 300 && now > -66.0 && now > self.floor + 12.0 {
            // Three seconds without a clear sound, but someone is speaking.
            self.faint += 1;
            if self.faint >= 30 {
                (self.quiet, self.loud) = (true, 0);
            }
        }
    }

    fn raise(&mut self, frame: &mut [f32], now: f32) {
        self.choose(now);
        self.ramps.rotate_right(1);
        self.ramps[0] = (self.ramps[1].1, if self.quiet { Self::GAIN } else { 1.0 });
        let ramp = self.ramps[0];
        frame.iter_mut().enumerate().for_each(|(i, v)| *v *= Self::at(ramp, i));
    }

    fn undo(&self, frame: &mut [f32]) {
        let ramp = self.ramps[DELAY];
        frame.iter_mut().enumerate().for_each(|(i, v)| *v /= Self::at(ramp, i));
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
    resting_frames: usize,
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
            resting_frames: 0,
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
        self.boost.raise(&mut self.feed, 10.0 * self.powers[0].max(1e-10).log10());
        self.silent_frames = if self.powers[0] < SILENCE { self.silent_frames + 1 } else { 0 };
        let rest = if self.boost.quiet { REST } else { 0 };
        // The model stops by itself on digital silence.
        if self.silent_frames > rest || energy(&self.feed) < SILENCE {
            self.resting_frames += 1;
            // The model rests on digital silence, which saves most of the work in a quiet room. It
            // would replay the frames it still holds once sound returns, so first flush it with
            // inaudible noise.
            self.feed.fill(0.0);
            if self.resting_frames <= WARM_UP {
                for v in &mut self.feed {
                    self.rng ^= self.rng << 13;
                    self.rng ^= self.rng >> 17;
                    self.rng ^= self.rng << 5;
                    *v = (self.rng as f32 / u32::MAX as f32 - 0.5) * 1.4e-3;
                }
            }
        } else {
            self.resting_frames = 0;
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
