//! AI noise removal with DeepFilterNet3, running locally on the CPU.

use anyhow::{ensure, Result};
use df::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::{ArrayView2, ArrayViewMut2};

use crate::HOP;

/// Frames the model needs before its output reflects current input.
const WARM_UP: usize = 5;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Off,
    /// Model is running but its output is not used yet.
    Warming(usize),
    On,
}

pub struct Denoiser {
    model: DfTract,
    mode: Mode,
    wet: Vec<f32>,
    feed: Vec<f32>,
    silent_frames: usize,
    rng: u32,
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
            mode: Mode::Off,
            wet: vec![0.0; HOP],
            feed: vec![0.0; HOP],
            silent_frames: 0,
            rng: 0x2545_F491,
        })
    }

    /// `strength` 0..=100 sets how far noise may be turned down (6 dB up to unlimited).
    pub fn set_strength(&mut self, strength: f32) {
        let s = strength.clamp(0.0, 100.0);
        self.model.set_atten_lim(if s >= 99.5 { 100.0 } else { 6.0 + s * 0.6 });
    }

    fn run_model(&mut self, input: &[f32]) -> Result<()> {
        self.feed.copy_from_slice(input);
        let power = input.iter().map(|v| v * v).sum::<f32>() / HOP as f32;
        if power < 1.2e-7 {
            // The model stops advancing on digital silence and would replay the
            // frames it still holds once sound returns. Flush it with inaudible noise.
            self.silent_frames += 1;
            if self.silent_frames <= WARM_UP {
                for v in &mut self.feed {
                    self.rng ^= self.rng << 13;
                    self.rng ^= self.rng >> 17;
                    self.rng ^= self.rng << 5;
                    *v = (self.rng as f32 / u32::MAX as f32 - 0.5) * 1.4e-3;
                }
            }
        } else {
            self.silent_frames = 0;
        }
        let x = ArrayView2::from_shape((1, HOP), &self.feed)?;
        let y = ArrayViewMut2::from_shape((1, HOP), &mut self.wet)?;
        self.model.process(x, y)?;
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
