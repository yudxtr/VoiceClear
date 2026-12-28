//! Windowed-sinc resampler whose ratio can be nudged while it runs.
//!
//! Microphones and virtual cables run on different clocks, so even "48 kHz to
//! 48 kHz" drifts by a few samples per second. The engine corrects that by
//! adjusting the ratio by a fraction of a percent, which is inaudible.

const PHASES: usize = 256;
const BASE_TAPS: usize = 48;

pub struct Resampler {
    /// Input samples consumed per output sample.
    nominal: f64,
    step: f64,
    pos: f64,
    taps: usize,
    table: Vec<f32>,
    buf: Vec<f32>,
}

fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..40 {
        term *= (x / (2.0 * k as f64)).powi(2);
        sum += term;
    }
    sum
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        let nominal = from as f64 / to as f64;
        let shrink = nominal.max(1.0);
        let taps = ((BASE_TAPS as f64 * shrink / 2.0).ceil() as usize) * 2;
        let cutoff = 0.91 / shrink;
        let half = taps as f64 / 2.0;
        let mut table = Vec::with_capacity((PHASES + 1) * taps);
        for p in 0..=PHASES {
            let frac = p as f64 / PHASES as f64;
            let row: Vec<f64> = (0..taps)
                .map(|i| {
                    let t = i as f64 - (half - 1.0) - frac;
                    let a = std::f64::consts::PI * t * cutoff;
                    let sinc = if a.abs() < 1e-9 { 1.0 } else { a.sin() / a };
                    let w = 1.0 - (t / half).powi(2);
                    sinc * if w > 0.0 { bessel_i0(7.0 * w.sqrt()) } else { 0.0 }
                })
                .collect();
            let sum: f64 = row.iter().sum();
            table.extend(row.iter().map(|v| (v / sum) as f32));
        }
        Self { nominal, step: nominal, pos: 0.0, taps, table, buf: vec![0.0; taps] }
    }

    /// Speeds consumption up (`> 1`) or down (`< 1`) relative to the nominal ratio.
    pub fn set_speed(&mut self, speed: f64) {
        self.step = self.nominal * speed;
    }

    /// Appends the resampled `input` to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.buf.extend_from_slice(input);
        loop {
            let i = self.pos as usize;
            if i + self.taps > self.buf.len() {
                break;
            }
            let p = (self.pos - i as f64) * PHASES as f64;
            let row = p as usize;
            let mix = (p - row as f64) as f32;
            let a = &self.table[row * self.taps..][..self.taps];
            let b = &self.table[(row + 1) * self.taps..][..self.taps];
            let x = &self.buf[i..][..self.taps];
            let (mut ya, mut yb) = (0.0f32, 0.0f32);
            for ((x, a), b) in x.iter().zip(a).zip(b) {
                ya += x * a;
                yb += x * b;
            }
            out.push(ya + (yb - ya) * mix);
            self.pos += self.step;
        }
        let used = (self.pos as usize).min(self.buf.len());
        self.buf.drain(..used);
        self.pos -= used as f64;
    }

    /// The signal at any `position` between samples, read through `sample`.
    pub fn at(&self, position: f64, sample: impl Fn(i64) -> f32) -> f32 {
        let whole = position.floor();
        let p = (position - whole) * PHASES as f64;
        let row = p as usize;
        let mix = (p - row as f64) as f32;
        let a = &self.table[row * self.taps..][..self.taps];
        let b = &self.table[(row + 1) * self.taps..][..self.taps];
        let first = whole as i64 - (self.taps as i64 / 2 - 1);
        let (mut ya, mut yb) = (0.0f32, 0.0f32);
        for (i, (a, b)) in a.iter().zip(b).enumerate() {
            let x = sample(first + i as i64);
            ya += x * a;
            yb += x * b;
        }
        ya + (yb - ya) * mix
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Resamples a tone in uneven chunks, then checks it against an ideal sine fit.
    fn error_db(from: u32, to: u32, freq: f64, speed: f64) -> f64 {
        let mut r = Resampler::new(from, to);
        r.set_speed(speed);
        let x: Vec<f32> = (0..from as usize)
            .map(|i| (std::f64::consts::TAU * freq * i as f64 / from as f64).sin() as f32)
            .collect();
        let mut y = Vec::new();
        for c in x.chunks(441) {
            r.process(c, &mut y);
        }
        let expect = to as f64 / speed;
        assert!((y.len() as f64 - expect).abs() < 100.0, "{} vs {expect}", y.len());
        let w = std::f64::consts::TAU * freq * speed / to as f64;
        let y = &y[2000..y.len() - 2000];
        let (mut ss, mut cc, mut sc, mut ys, mut yc) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for (i, v) in y.iter().enumerate() {
            let (s, c) = (w * i as f64).sin_cos();
            ss += s * s;
            cc += c * c;
            sc += s * c;
            ys += *v as f64 * s;
            yc += *v as f64 * c;
        }
        let det = ss * cc - sc * sc;
        let (a, b) = ((ys * cc - yc * sc) / det, (yc * ss - ys * sc) / det);
        let amp = (a * a + b * b).sqrt();
        assert!((amp - 1.0).abs() < 0.02, "amplitude {amp}");
        let err: f64 = y
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let (s, c) = (w * i as f64).sin_cos();
                (*v as f64 - a * s - b * c).powi(2)
            })
            .sum::<f64>()
            / y.len() as f64;
        10.0 * (err / 0.5).log10()
    }

    #[test]
    fn tones_survive_rate_conversion() {
        for (from, to) in [(44_100, 48_000), (48_000, 44_100), (96_000, 48_000), (16_000, 48_000), (48_000, 48_000)] {
            let e = error_db(from, to, 1000.0, 1.0);
            assert!(e < -70.0, "{from}->{to}: {e:.1} dB");
        }
    }

    #[test]
    fn drift_correction_stays_clean() {
        assert!(error_db(48_000, 48_000, 3000.0, 1.002) < -65.0);
        assert!(error_db(48_000, 48_000, 3000.0, 0.998) < -65.0);
    }
}
