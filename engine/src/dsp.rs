//! Building blocks for the voice chain. All of them run at [`SAMPLE_RATE`], mono.

use std::collections::VecDeque;

use crate::settings::{Band, BandKind};
use crate::SAMPLE_RATE;

const FS: f64 = SAMPLE_RATE as f64;

pub fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

pub fn gain_to_db(gain: f32) -> f32 {
    20.0 * gain.max(1e-6).log10()
}

/// One-pole smoothing coefficient that covers ~63% of a step in `ms`.
fn time_coef(ms: f32) -> f32 {
    (-1.0 / (ms.max(0.01) * 0.001 * SAMPLE_RATE as f32)).exp()
}

// ---------------------------------------------------------------- Biquad

#[derive(Clone, Copy, Debug)]
pub struct Coefs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Coefs {
    fn normalised(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        Self { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
    }

    fn prewarp(freq: f32, q: f32) -> (f64, f64) {
        let w = std::f64::consts::TAU * (freq as f64).clamp(10.0, FS * 0.45) / FS;
        (w.cos(), w.sin() / (2.0 * (q as f64).clamp(0.1, 18.0)))
    }

    pub fn high_pass(freq: f32, q: f32) -> Self {
        let (c, a) = Self::prewarp(freq, q);
        Self::normalised((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0, 1.0 + a, -2.0 * c, 1.0 - a)
    }

    pub fn low_pass(freq: f32, q: f32) -> Self {
        let (c, a) = Self::prewarp(freq, q);
        Self::normalised((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + a, -2.0 * c, 1.0 - a)
    }

    /// Gain of this filter at one frequency, in dB.
    pub fn response_db(&self, freq: f32) -> f32 {
        let w = std::f64::consts::TAU * freq as f64 / FS;
        let mag = |a: f64, b: f64, c: f64| {
            (a + b * w.cos() + c * (2.0 * w).cos()).hypot(b * w.sin() + c * (2.0 * w).sin())
        };
        (20.0 * (mag(self.b0, self.b1, self.b2) / mag(1.0, self.a1, self.a2)).log10()) as f32
    }

    pub fn band(b: &Band) -> Self {
        let (c, alpha) = Self::prewarp(b.freq, b.q);
        let a = 10f64.powf(b.gain_db.clamp(-24.0, 24.0) as f64 / 40.0);
        let s = 2.0 * a.sqrt() * alpha;
        match b.kind {
            BandKind::Peak => Self::normalised(
                1.0 + alpha * a,
                -2.0 * c,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * c,
                1.0 - alpha / a,
            ),
            BandKind::LowShelf => Self::normalised(
                a * ((a + 1.0) - (a - 1.0) * c + s),
                2.0 * a * ((a - 1.0) - (a + 1.0) * c),
                a * ((a + 1.0) - (a - 1.0) * c - s),
                (a + 1.0) + (a - 1.0) * c + s,
                -2.0 * ((a - 1.0) + (a + 1.0) * c),
                (a + 1.0) + (a - 1.0) * c - s,
            ),
            BandKind::HighShelf => Self::normalised(
                a * ((a + 1.0) + (a - 1.0) * c + s),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
                a * ((a + 1.0) + (a - 1.0) * c - s),
                (a + 1.0) - (a - 1.0) * c + s,
                2.0 * ((a - 1.0) - (a + 1.0) * c),
                (a + 1.0) - (a - 1.0) * c - s,
            ),
        }
    }
}

/// Transposed direct form II. Coefficients can change without resetting state.
#[derive(Clone, Copy, Debug)]
pub struct Biquad {
    c: Coefs,
    z1: f64,
    z2: f64,
}

impl Biquad {
    pub fn new(c: Coefs) -> Self {
        Self { c, z1: 0.0, z2: 0.0 }
    }

    pub fn set(&mut self, c: Coefs) {
        self.c = c;
    }

    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        let x = x as f64;
        let y = self.c.b0 * x + self.z1;
        self.z1 = self.c.b1 * x - self.c.a1 * y + self.z2;
        self.z2 = self.c.b2 * x - self.c.a2 * y;
        y as f32
    }
}

// ---------------------------------------------------------------- Equaliser

#[derive(Default)]
pub struct Equaliser {
    filters: Vec<Biquad>,
}

impl Equaliser {
    pub fn configure(&mut self, bands: &[Band]) {
        for (i, b) in bands.iter().enumerate() {
            let c = Coefs::band(b);
            match self.filters.get_mut(i) {
                Some(f) => f.set(c),
                None => self.filters.push(Biquad::new(c)),
            }
        }
        self.filters.truncate(bands.len());
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        for f in &mut self.filters {
            for s in buf.iter_mut() {
                *s = f.tick(*s);
            }
        }
    }
}

// ---------------------------------------------------------------- Noise gate

/// Silences the microphone while nobody is speaking.
pub struct NoiseGate {
    open_at: f32,
    close_at: f32,
    attack: f32,
    release: f32,
    env_release: f32,
    env: f32,
    gain: f32,
    hold: usize,
    open: bool,
}

impl NoiseGate {
    const HOLD: usize = SAMPLE_RATE * 120 / 1000;
    /// The gate closes this far below its opening level so it does not chatter.
    const HYSTERESIS_DB: f32 = 5.0;

    pub fn new() -> Self {
        let mut g = Self {
            open_at: 0.0,
            close_at: 0.0,
            attack: time_coef(1.5),
            release: 0.0,
            env_release: time_coef(15.0),
            env: 0.0,
            gain: 0.0,
            hold: 0,
            open: false,
        };
        g.configure(-48.0, 180.0);
        g
    }

    pub fn configure(&mut self, threshold_db: f32, release_ms: f32) {
        self.open_at = db_to_gain(threshold_db);
        self.close_at = db_to_gain(threshold_db - Self::HYSTERESIS_DB);
        self.release = time_coef(release_ms / 3.0);
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            self.env = s.abs().max(self.env * self.env_release);
            if self.env >= self.open_at {
                self.open = true;
                self.hold = Self::HOLD;
            } else if self.env < self.close_at {
                if self.hold > 0 {
                    self.hold -= 1;
                } else {
                    self.open = false;
                }
            }
            let (target, k) = if self.open { (1.0, self.attack) } else { (0.0, self.release) };
            self.gain = target + (self.gain - target) * k;
            *s *= self.gain;
        }
    }
}

impl Default for NoiseGate {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------- Compressor

/// Feed-forward compressor with a soft knee: evens out quiet and loud speech.
pub struct Compressor {
    threshold: f32,
    slope: f32,
    attack: f32,
    release: f32,
    makeup: f32,
    env: f32,
    env_release: f32,
    gr_db: f32,
}

impl Compressor {
    const KNEE_DB: f32 = 8.0;

    pub fn new() -> Self {
        Self {
            threshold: 0.0,
            slope: 0.0,
            attack: 0.0,
            release: 0.0,
            makeup: 1.0,
            env: 0.0,
            env_release: time_coef(10.0),
            gr_db: 0.0,
        }
    }

    pub fn configure(&mut self, s: &crate::settings::Compressor) {
        self.threshold = s.threshold_db;
        self.slope = 1.0 - 1.0 / s.ratio.max(1.0);
        self.attack = time_coef(s.attack_ms);
        self.release = time_coef(s.release_ms);
        self.makeup = db_to_gain(s.makeup_db);
    }

    /// Current gain reduction in dB, as a positive number.
    pub fn reduction_db(&self) -> f32 {
        self.gr_db
    }

    fn static_reduction(&self, level_db: f32) -> f32 {
        let over = level_db - self.threshold;
        let half = Self::KNEE_DB / 2.0;
        if over <= -half {
            0.0
        } else if over >= half {
            over * self.slope
        } else {
            let t = over + half;
            self.slope * t * t / (2.0 * Self::KNEE_DB)
        }
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            self.env = s.abs().max(self.env * self.env_release);
            let target = self.static_reduction(gain_to_db(self.env));
            let k = if target > self.gr_db { self.attack } else { self.release };
            self.gr_db = target + (self.gr_db - target) * k;
            *s *= db_to_gain(-self.gr_db) * self.makeup;
        }
    }
}

impl Default for Compressor {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------- Voice depth

/// Makes a voice sound deeper while keeping its pitch.
///
/// A shelf lifts the bass the microphone did capture. Small microphones capture very little,
/// so the rest is rebuilt: rectifying the lower voice band recreates the speaker's own
/// fundamental, because neighbouring harmonics are always one fundamental apart.
pub struct VoiceDepth {
    shelf: Biquad,
    band: [Biquad; 2],
    rebuilt: [Biquad; 4],
    amount: f32,
}

impl VoiceDepth {
    pub fn new() -> Self {
        Self {
            shelf: Biquad::new(Coefs::high_pass(20.0, 0.7)),
            band: [
                Biquad::new(Coefs::high_pass(180.0, 0.7)),
                Biquad::new(Coefs::low_pass(1000.0, 0.7)),
            ],
            rebuilt: [
                Biquad::new(Coefs::high_pass(70.0, 0.7)),
                Biquad::new(Coefs::high_pass(70.0, 0.7)),
                Biquad::new(Coefs::low_pass(210.0, 0.54)),
                Biquad::new(Coefs::low_pass(210.0, 1.31)),
            ],
            amount: 0.0,
        }
    }

    pub fn configure(&mut self, amount: f32) {
        self.amount = (amount / 100.0).clamp(0.0, 1.0);
        self.shelf.set(Coefs::band(&Band {
            kind: BandKind::LowShelf,
            freq: 170.0,
            gain_db: 8.0 * self.amount,
            q: 0.7,
        }));
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            let voiced = self.band.iter_mut().fold(*s, |v, f| f.tick(v)).abs();
            let rebuilt = self.rebuilt.iter_mut().fold(voiced, |v, f| f.tick(v));
            *s = self.shelf.tick(*s) + rebuilt * 2.2 * self.amount;
        }
    }
}

impl Default for VoiceDepth {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------- De-esser

/// Turns down only the harsh "s" band, and only while it dominates.
pub struct DeEsser {
    /// Linkwitz-Riley crossover: both halves stay in phase, so they add up flat.
    low: [Biquad; 2],
    high: [Biquad; 2],
    amount: f32,
    env_hi: f32,
    env_all: f32,
    env_k: f32,
    gain: f32,
    attack: f32,
    release: f32,
}

impl DeEsser {
    pub fn new() -> Self {
        Self {
            low: [Biquad::new(Coefs::low_pass(5200.0, 0.7071)); 2],
            high: [Biquad::new(Coefs::high_pass(5200.0, 0.7071)); 2],
            amount: 0.5,
            env_hi: 0.0,
            env_all: 0.0,
            env_k: time_coef(6.0),
            gain: 1.0,
            attack: time_coef(1.0),
            release: time_coef(40.0),
        }
    }

    pub fn configure(&mut self, amount: f32) {
        self.amount = (amount / 100.0).clamp(0.0, 1.0);
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        let max_cut = db_to_gain(-15.0 * self.amount);
        for s in buf {
            let hi = self.high.iter_mut().fold(*s, |v, f| f.tick(v));
            let lo = self.low.iter_mut().fold(*s, |v, f| f.tick(v));
            self.env_hi = hi * hi + (self.env_hi - hi * hi) * self.env_k;
            self.env_all = *s * *s + (self.env_all - *s * *s) * self.env_k;
            // Share of the energy that is sibilance; voiced speech sits well under 0.25.
            let share = if self.env_all > 1e-7 { self.env_hi / self.env_all } else { 0.0 };
            let t = ((share - 0.25) / 0.35).clamp(0.0, 1.0);
            let target = 1.0 + (max_cut - 1.0) * t;
            let k = if target < self.gain { self.attack } else { self.release };
            self.gain = target + (self.gain - target) * k;
            *s = lo + hi * self.gain;
        }
    }
}

impl Default for DeEsser {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------- Limiter

/// Look-ahead limiter. The output never exceeds the ceiling, so other people
/// never hear clipping no matter how the filters above are set.
pub struct Limiter {
    ceiling: f32,
    release: f32,
    delay: VecDeque<f32>,
    /// Sliding-window minimum of the required gain, as (sample index, gain).
    window: VecDeque<(u64, f32)>,
    env: f32,
    average: VecDeque<f32>,
    sum: f64,
    n: u64,
}

impl Limiter {
    pub const LOOKAHEAD: usize = 72;

    pub fn new(ceiling_db: f32) -> Self {
        Self {
            ceiling: db_to_gain(ceiling_db),
            release: time_coef(60.0),
            delay: VecDeque::from(vec![0.0; Self::LOOKAHEAD - 1]),
            window: VecDeque::with_capacity(Self::LOOKAHEAD + 1),
            env: 1.0,
            average: VecDeque::from(vec![1.0; Self::LOOKAHEAD]),
            sum: Self::LOOKAHEAD as f64,
            n: 0,
        }
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            let x = if s.is_finite() { *s } else { 0.0 };
            let need = (self.ceiling / x.abs().max(1e-9)).min(1.0);
            while self.window.back().is_some_and(|&(_, g)| g >= need) {
                self.window.pop_back();
            }
            self.window.push_back((self.n, need));
            while self.window.front().is_some_and(|&(i, _)| i + Self::LOOKAHEAD as u64 <= self.n) {
                self.window.pop_front();
            }
            self.n += 1;
            let min = self.window.front().map_or(1.0, |&(_, g)| g);
            self.env = min.min(1.0 + (self.env - 1.0) * self.release);

            self.average.push_back(self.env);
            let old = self.average.pop_front().unwrap_or(1.0);
            self.sum += self.env as f64 - old as f64;
            let gain = (self.sum / Self::LOOKAHEAD as f64) as f32;

            self.delay.push_back(x);
            let delayed = self.delay.pop_front().unwrap_or(0.0);
            *s = (delayed * gain).clamp(-self.ceiling, self.ceiling);
        }
    }
}

// ---------------------------------------------------------------- Automatic volume

/// Slowly brings speech to the same loudness, however far away the user sits. Only speech moves
/// it: in silence it holds still, so the background never swells up between sentences.
pub struct AutoVolume {
    /// Typical loudness of the speech heard lately, in dB.
    speech: f32,
    /// Loudness of the steady background, in dB.
    floor: f32,
    gain_db: f32,
    gain: f32,
}

impl AutoVolume {
    /// The speech level that the presets are made for, and that tuning aims for.
    const TARGET: f32 = -24.0;
    const MOST: f32 = 18.0;
    /// Without noise removal, noise can pass for speech, so it may not be raised as far.
    const MOST_NOISY: f32 = 5.0;
    const LEAST: f32 = -12.0;

    pub fn new() -> Self {
        Self { speech: Self::TARGET, floor: -60.0, gain_db: 0.0, gain: 1.0 }
    }

    pub fn gain_db(&self) -> f32 {
        self.gain_db
    }

    /// Expects one 10 ms frame at a time. `clean` means noise has been removed from it, and
    /// `speech` that it may be a voice; anything else leaves the volume alone.
    pub fn process(&mut self, buf: &mut [f32], clean: bool, speech: bool) {
        let most = if clean { Self::MOST } else { Self::MOST_NOISY };
        let now = 10.0 * (buf.iter().map(|v| v * v).sum::<f32>() / buf.len() as f32).max(1e-10).log10();
        // The background is the quietest it has been lately; it may creep up by 2 dB a second.
        self.floor = now.min(self.floor + 0.02).max(-90.0);
        if speech && now > -62.0 && now > self.floor + 10.0 {
            if now > self.speech - 20.0 {
                // Average the energy, as loud syllables decide how loud someone seems.
                let (a, b) = (10f32.powf(self.speech / 10.0), 10f32.powf(now / 10.0));
                self.speech = 10.0 * (a + (b - a) * 0.012).log10();
            } else {
                // Much quieter than before: the user may have moved away, so look there.
                self.speech -= 0.06;
            }
            let wanted = (Self::TARGET - self.speech).clamp(Self::LEAST, most);
            self.gain_db += (wanted - self.gain_db).clamp(-0.2, 0.08);
        }
        let step = (db_to_gain(self.gain_db) - self.gain) / buf.len() as f32;
        for v in buf {
            self.gain += step;
            *v *= self.gain;
        }
    }
}

impl Default for AutoVolume {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Compressor as CompSettings;

    fn sine(freq: f32, amp: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (std::f32::consts::TAU * freq * i as f32 / SAMPLE_RATE as f32).sin())
            .collect()
    }

    fn rms_db(x: &[f32]) -> f32 {
        10.0 * (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).max(1e-12).log10()
    }

    /// Level change of a steady tone after filters settle.
    fn response(freq: f32, amp: f32, mut f: impl FnMut(&mut [f32])) -> f32 {
        let x = sine(freq, amp, SAMPLE_RATE);
        let mut y = x.clone();
        f(&mut y);
        let half = SAMPLE_RATE / 2;
        rms_db(&y[half..]) - rms_db(&x[half..])
    }

    #[test]
    fn eq_boosts_only_its_band() {
        let band = Band { kind: BandKind::Peak, freq: 1000.0, gain_db: 9.0, q: 2.0 };
        let run = |freq| {
            let mut eq = Equaliser::default();
            eq.configure(&[band]);
            response(freq, 0.1, |b| eq.process(b))
        };
        assert!((run(1000.0) - 9.0).abs() < 0.1);
        assert!(run(100.0).abs() < 0.2);
        assert!(run(12000.0).abs() < 0.2);
    }

    #[test]
    fn shelves_reach_their_gain_at_the_ends() {
        let run = |kind, corner, freq| {
            let mut eq = Equaliser::default();
            eq.configure(&[Band { kind, freq: corner, gain_db: -6.0, q: 0.7 }]);
            response(freq, 0.1, |b| eq.process(b))
        };
        assert!((run(BandKind::LowShelf, 300.0, 40.0) + 6.0).abs() < 0.3);
        assert!(run(BandKind::LowShelf, 300.0, 5000.0).abs() < 0.1);
        assert!((run(BandKind::HighShelf, 3000.0, 15000.0) + 6.0).abs() < 0.3);
        assert!(run(BandKind::HighShelf, 3000.0, 100.0).abs() < 0.1);
    }

    #[test]
    fn gate_mutes_quiet_and_passes_loud() {
        let mut g = NoiseGate::new();
        g.configure(-40.0, 150.0);
        assert!(response(300.0, db_to_gain(-60.0), |b| g.process(b)) < -50.0);
        let mut g = NoiseGate::new();
        g.configure(-40.0, 150.0);
        assert!(response(300.0, db_to_gain(-20.0), |b| g.process(b)).abs() < 0.05);
    }

    #[test]
    fn compressor_follows_its_ratio() {
        let s = CompSettings {
            enabled: true,
            threshold_db: -30.0,
            ratio: 4.0,
            attack_ms: 5.0,
            release_ms: 200.0,
            makeup_db: 0.0,
        };
        let mut c = Compressor::new();
        c.configure(&s);
        // 20 dB over the threshold at 4:1 leaves 5 dB over, a 15 dB reduction.
        let change = response(1000.0, db_to_gain(-10.0), |b| c.process(b));
        assert!((change + 15.0).abs() < 1.0, "{change}");
        let mut c = Compressor::new();
        c.configure(&s);
        assert!(response(1000.0, db_to_gain(-50.0), |b| c.process(b)).abs() < 0.05);
    }

    #[test]
    fn de_esser_cuts_hiss_but_not_voice() {
        let mut d = DeEsser::new();
        d.configure(100.0);
        assert!(response(8000.0, 0.2, |b| d.process(b)) < -8.0);
        let mut d = DeEsser::new();
        d.configure(100.0);
        assert!(response(300.0, 0.2, |b| d.process(b)).abs() < 0.1);
    }

    /// A 110 Hz voice through a microphone that lost its fundamental gets it back, in tune.
    #[test]
    fn depth_rebuilds_the_missing_fundamental() {
        let mut x: Vec<f32> = (0..SAMPLE_RATE)
            .map(|i| {
                let t = std::f32::consts::TAU * 110.0 * i as f32 / SAMPLE_RATE as f32;
                (2..9).map(|h| (t * h as f32).cos()).sum::<f32>() * 0.03
            })
            .collect();
        let tone = |x: &[f32], f: f32| {
            let x = &x[SAMPLE_RATE / 2..];
            let (mut a, mut b) = (0.0f32, 0.0f32);
            for (i, v) in x.iter().enumerate() {
                let p = std::f32::consts::TAU * f * i as f32 / SAMPLE_RATE as f32;
                a += v * p.cos();
                b += v * p.sin();
            }
            2.0 * a.hypot(b) / x.len() as f32
        };
        assert!(tone(&x, 110.0) < 1e-3);
        let mut d = VoiceDepth::new();
        d.configure(100.0);
        d.process(&mut x);
        assert!(tone(&x, 110.0) > 0.02, "{}", tone(&x, 110.0));
        assert!(tone(&x, 87.0) < 2e-3, "added a note that is not in the voice");
    }

    #[test]
    fn limiter_never_exceeds_ceiling() {
        let mut l = Limiter::new(-1.0);
        let ceiling = db_to_gain(-1.0) + 1e-6;
        let mut x = sine(220.0, 4.0, SAMPLE_RATE);
        x[1000] = 50.0;
        x[2000] = f32::NAN;
        x[3000] = f32::INFINITY;
        l.process(&mut x);
        assert!(x.iter().all(|v| v.is_finite() && v.abs() <= ceiling));
        let mut l = Limiter::new(-1.0);
        assert!(response(440.0, 0.3, |b| l.process(b)).abs() < 0.01);
    }
}
