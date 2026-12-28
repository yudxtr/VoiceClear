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

/// A delay line that echoes, flanges or repeats.
struct Delay {
    buf: Vec<f32>,
    write: usize,
}

impl Delay {
    fn new(len: usize) -> Self {
        Self { buf: vec![0.0; len.max(1)], write: 0 }
    }
    /// The sound `delay` samples ago; fractions are allowed.
    fn read(&self, delay: f32) -> f32 {
        let n = self.buf.len();
        let whole = delay as usize;
        let frac = delay - whole as f32;
        let i = self.write + n - 1 - whole;
        self.buf[i % n] * (1.0 - frac) + self.buf[(i + n - 1) % n] * frac
    }
    fn push(&mut self, x: f32) {
        self.buf[self.write] = x;
        self.write = (self.write + 1) % self.buf.len();
    }
}

pub struct VoiceEffect {
    kind: EffectKind,
    amount: f32,
    pitch: PitchShifter,
    second: PitchShifter,
    /// Tone filters of the newer voices.
    tone: [Biquad; 4],
    delay: Delay,
    slow: f32,
    held: (f32, u32),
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
            second: PitchShifter::new(),
            tone: [Biquad::new(Coefs::high_pass(20.0, 0.7)); 4],
            delay: Delay::new(0),
            slow: 0.0,
            held: (0.0, 0),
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
            let tone = |hp1, hp2, lp1, lp2| {
                [
                    Biquad::new(Coefs::high_pass(hp1, 0.54)),
                    Biquad::new(Coefs::high_pass(hp2, 1.31)),
                    Biquad::new(Coefs::low_pass(lp1, 0.54)),
                    Biquad::new(Coefs::low_pass(lp2, 1.31)),
                ]
            };
            match s.kind {
                EffectKind::Alien => self.delay = Delay::new(512),
                EffectKind::Child => self.tone[0] = Biquad::new(Coefs::high_pass(230.0, 0.6)),
                EffectKind::Monster => self.tone = tone(45.0, 45.0, 4200.0, 4200.0),
                EffectKind::Telephone => self.tone = tone(320.0, 320.0, 3300.0, 3300.0),
                EffectKind::Stadium => {
                    self.tone = tone(180.0, 180.0, 3600.0, 3600.0);
                    self.delay = Delay::new(SAMPLE_RATE * 3 / 5);
                }
                _ => {}
            }
        }
        self.amount = (s.amount / 100.0).clamp(0.0, 1.0);
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        let a = self.amount;
        const TAU: f32 = std::f32::consts::TAU;
        match self.kind {
            EffectKind::Alien => {
                // Raised pitch, a metallic ring and a slow sweep through itself.
                let ratio = 2f32.powf(4.0 * a / 12.0);
                for s in buf {
                    self.osc = (self.osc + 140.0 / FS).fract();
                    self.slow = (self.slow + 0.7 / FS).fract();
                    let x = self.pitch.tick(*s, ratio);
                    let ring = x * (1.0 - 0.6 * a) + x * (TAU * self.osc).sin() * 0.9 * a;
                    let swept = self.delay.read(40.0 + 190.0 * (0.5 + 0.5 * (TAU * self.slow).sin()));
                    self.delay.push(ring + swept * 0.55 * a);
                    *s = ring * (1.0 - 0.2 * a) + swept * 0.7 * a;
                }
            }
            EffectKind::Child => {
                let ratio = 2f32.powf((2.0 + 7.0 * a) / 12.0);
                buf.iter_mut().for_each(|s| *s = self.tone[0].tick(self.pitch.tick(*s, ratio)) * 1.15);
            }
            EffectKind::Monster => {
                // Two low voices, one trembling, pushed until they growl.
                let (low, lower) = (2f32.powf(-(2.0 + 5.0 * a) / 12.0), 2f32.powf(-(5.0 + 7.0 * a) / 12.0));
                let [hp1, hp2, lp1, lp2] = &mut self.tone;
                for s in buf {
                    self.osc = (self.osc + 31.0 / FS).fract();
                    let tremble = 1.0 - 0.6 * a * (0.5 + 0.5 * (TAU * self.osc).sin());
                    let x = self.pitch.tick(*s, low) + self.second.tick(*s, lower) * 0.9 * tremble;
                    let x = hp2.tick(hp1.tick(x));
                    let drive = 1.0 + 5.0 * a;
                    *s = lp2.tick(lp1.tick((x * drive).tanh() / drive.powf(0.75)));
                }
            }
            EffectKind::Telephone => {
                // A phone line carries 8000 samples a second and little else.
                let drive = 1.0 + 5.0 * a;
                let [hp1, hp2, lp1, lp2] = &mut self.tone;
                for s in buf {
                    let x = (hp2.tick(hp1.tick(*s)) * drive).tanh() / drive.sqrt();
                    if self.held.1 == 0 {
                        self.held = (x, 6);
                    }
                    self.held.1 -= 1;
                    *s = lp2.tick(lp1.tick(x + (self.held.0 - x) * a)) * 1.3;
                }
            }
            EffectKind::Stadium => {
                // The loudspeakers around the stands arrive one after another.
                let [hp1, hp2, lp1, lp2] = &mut self.tone;
                for s in buf {
                    let far = self.delay.read(7_900.0) + 0.75 * self.delay.read(14_600.0) + 0.55 * self.delay.read(23_500.0);
                    let far = hp2.tick(hp1.tick(lp2.tick(lp1.tick(far))));
                    self.delay.push(*s + far * 0.22);
                    let x = (*s + far) * 0.2;
                    let mut wet: f32 = self.combs.iter_mut().map(|c| c.tick(x, 0.88)).sum();
                    for d in &mut self.diffusers {
                        wet = d.tick(wet);
                    }
                    *s = *s * (1.0 - 0.25 * a) + (far * 0.45 + wet * 0.45) * a;
                }
            }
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
        for (kind, amount, semis) in [(EffectKind::Deep, 50.0, -4.0f32), (EffectKind::High, 50.0, 5.0), (EffectKind::Child, 50.0, 5.5)] {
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
        for kind in [None, Deep, High, Robot, Radio, Hall, Alien, Child, Monster, Telephone, Stadium] {
            let mut fx = VoiceEffect::new();
            fx.configure(&Effect { kind, amount: 100.0 });
            for freq in [80.0, 200.0, 300.0, 1000.0, 3000.0] {
                let mut x = tone(freq);
                fx.process(&mut x);
                assert!(x.iter().all(|v| v.is_finite() && v.abs() < 2.0), "{kind:?}");
            }
        }
    }
}
