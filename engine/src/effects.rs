//! Optional character effects, applied after the voice has been cleaned.

use crate::dsp::{Biquad, Coefs};
use crate::settings::{Effect, EffectKind};
use crate::SAMPLE_RATE;

const FS: f32 = SAMPLE_RATE as f32;

/// Pitch shifter: two read heads sweep through a short delay line and
/// cross-fade so that the jump of one head is hidden by the other.
struct PitchShifter {
    buf: Vec<f32>,
    write: usize,
    phase: f32,
}

impl PitchShifter {
    const WINDOW: f32 = 1920.0; // 40 ms

    fn new() -> Self {
        Self { buf: vec![0.0; 4096], write: 0, phase: 0.0 }
    }

    fn read(&self, delay: f32) -> f32 {
        let n = self.buf.len();
        let whole = delay.floor();
        let frac = delay - whole;
        let i = self.write + n - whole as usize;
        self.buf[i % n] * (1.0 - frac) + self.buf[(i + n - 1) % n] * frac
    }

    fn tick(&mut self, x: f32, ratio: f32) -> f32 {
        self.write = (self.write + 1) % self.buf.len();
        self.buf[self.write] = x;
        self.phase = (self.phase + (1.0 - ratio) / Self::WINDOW).rem_euclid(1.0);
        let other = (self.phase + 0.5).fract();
        let w = (std::f32::consts::PI * self.phase).sin().powi(2);
        self.read(self.phase * Self::WINDOW) * w + self.read(other * Self::WINDOW) * (1.0 - w)
    }
}

struct Comb {
    buf: Vec<f32>,
    i: usize,
    damp: f32,
}

impl Comb {
    fn new(len: usize) -> Self {
        Self { buf: vec![0.0; len], i: 0, damp: 0.0 }
    }
    fn tick(&mut self, x: f32, feedback: f32) -> f32 {
        let y = self.buf[self.i];
        self.damp = y * 0.65 + self.damp * 0.35;
        self.buf[self.i] = x + self.damp * feedback;
        self.i = (self.i + 1) % self.buf.len();
        y
    }
}

struct AllPass {
    buf: Vec<f32>,
    i: usize,
}

impl AllPass {
    fn new(len: usize) -> Self {
        Self { buf: vec![0.0; len], i: 0 }
    }
    fn tick(&mut self, x: f32) -> f32 {
        let d = self.buf[self.i];
        let y = d - 0.5 * x;
        self.buf[self.i] = x + 0.5 * y;
        self.i = (self.i + 1) % self.buf.len();
        y
    }
}

pub struct VoiceEffect {
    kind: EffectKind,
    amount: f32,
    pitch: PitchShifter,
    osc: f32,
    radio: [Biquad; 4],
    combs: [Comb; 4],
    diffusers: [AllPass; 2],
}

impl VoiceEffect {
    pub fn new() -> Self {
        Self {
            kind: EffectKind::None,
            amount: 0.0,
            pitch: PitchShifter::new(),
            osc: 0.0,
            radio: [
                Biquad::new(Coefs::high_pass(420.0, 0.54)),
                Biquad::new(Coefs::high_pass(420.0, 1.31)),
                Biquad::new(Coefs::low_pass(3000.0, 0.54)),
                Biquad::new(Coefs::low_pass(3000.0, 1.31)),
            ],
            combs: [Comb::new(1687), Comb::new(1601), Comb::new(2053), Comb::new(2251)],
            diffusers: [AllPass::new(347), AllPass::new(113)],
        }
    }

    pub fn configure(&mut self, s: &Effect) {
        if s.kind != self.kind {
            // Start clean, so nothing from the last time it was used comes back.
            *self = Self::new();
            self.kind = s.kind;
        }
        self.amount = (s.amount / 100.0).clamp(0.0, 1.0);
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        let a = self.amount;
        match self.kind {
            EffectKind::None => {}
            EffectKind::Deep => {
                let ratio = 2f32.powf(-(1.0 + 6.0 * a) / 12.0);
                buf.iter_mut().for_each(|s| *s = self.pitch.tick(*s, ratio));
            }
            EffectKind::High => {
                let ratio = 2f32.powf((1.0 + 8.0 * a) / 12.0);
                buf.iter_mut().for_each(|s| *s = self.pitch.tick(*s, ratio));
            }
            EffectKind::Robot => {
                let step = 55.0 / FS;
                for s in buf {
                    self.osc = (self.osc + step).fract();
                    let carrier = (std::f32::consts::TAU * self.osc).sin();
                    *s = *s * (1.0 - a) + *s * carrier * 1.4 * a;
                }
            }
            EffectKind::Radio => {
                let drive = 1.0 + 9.0 * a;
                let level = 1.0 / drive.sqrt();
                let [hp1, hp2, lp1, lp2] = &mut self.radio;
                for s in buf {
                    let x = hp2.tick(hp1.tick(*s));
                    let x = (x * drive).tanh() * level;
                    *s = lp2.tick(lp1.tick(x));
                }
            }
            EffectKind::Hall => {
                for s in buf {
                    let x = *s * 0.25;
                    let mut wet: f32 = self.combs.iter_mut().map(|c| c.tick(x, 0.82)).sum();
                    for d in &mut self.diffusers {
                        wet = d.tick(wet);
                    }
                    *s = *s * (1.0 - 0.3 * a) + wet * 0.7 * a;
                }
            }
        }
    }
}

impl Default for VoiceEffect {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f32) -> Vec<f32> {
        (0..SAMPLE_RATE)
            .map(|i| 0.3 * (std::f32::consts::TAU * freq * i as f32 / FS).sin())
            .collect()
    }

    /// Energy at one frequency (Goertzel), over the settled half of the signal.
    fn energy_at(x: &[f32], freq: f32) -> f32 {
        let x = &x[x.len() / 2..];
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, v) in x.iter().enumerate() {
            let p = std::f64::consts::TAU * freq as f64 * i as f64 / FS as f64;
            re += *v as f64 * p.cos();
            im += *v as f64 * p.sin();
        }
        ((re * re + im * im).sqrt() / x.len() as f64) as f32
    }

    #[test]
    fn pitch_effects_move_the_pitch() {
        for (kind, amount, semis) in [(EffectKind::Deep, 50.0, -4.0f32), (EffectKind::High, 50.0, 5.0)] {
            let mut fx = VoiceEffect::new();
            fx.configure(&Effect { kind, amount });
            let mut x = tone(440.0);
            fx.process(&mut x);
            let wanted = 440.0 * 2f32.powf(semis / 12.0);
            // The cross-fade spreads the tone into sidebands, so search nearby.
            let near = |f: f32| {
                (-30..=30).map(|d| energy_at(&x, f + d as f32)).fold(0.0f32, f32::max)
            };
            assert!(near(wanted) > 4.0 * energy_at(&x, 440.0), "{kind:?}");
        }
    }

    #[test]
    fn every_effect_stays_finite_and_bounded() {
        use EffectKind::*;
        for kind in [None, Deep, High, Robot, Radio, Hall] {
            let mut fx = VoiceEffect::new();
            fx.configure(&Effect { kind, amount: 100.0 });
            for _ in 0..5 {
                let mut x = tone(200.0);
                fx.process(&mut x);
                assert!(x.iter().all(|v| v.is_finite() && v.abs() < 2.0), "{kind:?}");
            }
        }
    }
}
