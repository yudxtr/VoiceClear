//! Echo removal: takes the sound of the user's own speakers back out of the microphone.
//!
//! Two steps, both on 10 ms frames:
//! 1. An adaptive filter learns how the room carries sound from the speakers to the microphone
//!    and subtracts its prediction (a partitioned frequency-domain Kalman filter). It learns
//!    slower while the user talks, so their voice does not confuse it.
//! 2. What the filter cannot predict, such as the distortion of small speakers, is turned down
//!    per band wherever it is louder than the user.
//!
//! [`Aligner`] keeps the two sound cards in step, as each runs on its own clock.

use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

use crate::resample::Resampler;
use crate::{HOP, SAMPLE_RATE};

const N: usize = 2 * HOP;
const BINS: usize = HOP + 1;
/// Length of the learned echo: 250 ms, enough for a room and most Bluetooth speakers.
const PARTS: usize = 25;
/// How far the room is trusted to stay the same from one frame to the next.
const STEADY: f32 = 0.9995;
/// Band edges in FFT bins (50 Hz each), narrow for low sounds like the ear.
const BANDS: [usize; 25] = [
    0, 3, 5, 7, 9, 11, 14, 17, 21, 25, 30, 36, 43, 52, 63, 76, 92, 111, 134, 162, 196, 237, 287, 361, BINS,
];
/// The most a band is turned down.
const FLOOR: f32 = 0.01;

struct Fft {
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    time: Vec<f32>,
    scratch: Vec<Complex32>,
}

impl Fft {
    fn new() -> Self {
        let mut p = RealFftPlanner::<f32>::new();
        let (forward, inverse) = (p.plan_fft_forward(N), p.plan_fft_inverse(N));
        let scratch = vec![Complex32::default(); forward.get_scratch_len().max(inverse.get_scratch_len())];
        Self { forward, inverse, time: vec![0.0; N], scratch }
    }

    /// Transforms `self.time`, which is overwritten.
    fn forward(&mut self, out: &mut [Complex32]) {
        // Sizes are fixed above, so this cannot fail.
        let _ = self.forward.process_with_scratch(&mut self.time, out, &mut self.scratch);
    }

    /// Transforms back into `self.time`; `x` is overwritten.
    fn inverse(&mut self, x: &mut [Complex32]) {
        x[0].im = 0.0;
        x[BINS - 1].im = 0.0;
        let _ = self.inverse.process_with_scratch(x, &mut self.time, &mut self.scratch);
        self.time.iter_mut().for_each(|v| *v /= N as f32);
    }
}

fn energy(x: &[f32]) -> f32 {
    x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32
}

fn bands(spectrum: &[Complex32]) -> [f32; BANDS.len() - 1] {
    std::array::from_fn(|b| spectrum[BANDS[b]..BANDS[b + 1]].iter().map(|c| c.norm_sqr()).sum())
}

pub struct EchoCanceller {
    fft: Fft,
    /// Spectra of the last frames the speakers played; `newest` is the latest one.
    played: Vec<Complex32>,
    newest: usize,
    last_far: [f32; HOP],
    /// The learned path from speakers to microphone, and how unsure we are about it.
    path: Vec<Complex32>,
    unsure: Vec<f32>,
    /// Smoothed spectrum of what remains after subtracting.
    rest: Vec<f32>,
    tidy: usize,
    spectrum: Vec<Complex32>,
    work: Vec<Complex32>,
    /// Smoothed energies: microphone, after subtracting, speakers.
    heard: f32,
    left: f32,
    far: f32,
    /// Share of the prediction that is subtracted; drops when subtracting makes things worse.
    trust: f32,
    // Second step.
    window: Vec<f32>,
    last_rest: [f32; HOP],
    last_echo: [f32; HOP],
    overlap: [f32; HOP],
    leak: [f32; BANDS.len() - 1],
    tail: [f32; BANDS.len() - 1],
    power: [f32; BANDS.len() - 1],
    gain: [f32; BANDS.len() - 1],
    cut_db: f32,
}

impl Default for EchoCanceller {
    fn default() -> Self {
        Self::new()
    }
}

impl EchoCanceller {
    pub fn new() -> Self {
        const B: usize = BANDS.len() - 1;
        Self {
            fft: Fft::new(),
            played: vec![Complex32::default(); PARTS * BINS],
            newest: 0,
            last_far: [0.0; HOP],
            path: vec![Complex32::default(); PARTS * BINS],
            unsure: vec![1.0; PARTS * BINS],
            rest: vec![0.0; BINS],
            tidy: 0,
            spectrum: vec![Complex32::default(); BINS],
            work: vec![Complex32::default(); BINS],
            heard: 0.0,
            left: 0.0,
            far: 0.0,
            trust: 1.0,
            window: (0..N).map(|i| (std::f32::consts::PI * i as f32 / N as f32).sin()).collect(),
            last_rest: [0.0; HOP],
            last_echo: [0.0; HOP],
            overlap: [0.0; HOP],
            leak: [1.0; B],
            tail: [0.0; B],
            power: [0.0; B],
            gain: [1.0; B],
            cut_db: 0.0,
        }
    }

    /// How much is being taken away right now, in dB.
    pub fn cut_db(&self) -> f32 {
        self.cut_db
    }

    /// Forgets the room, for when the speakers and microphone have shifted against each other.
    pub fn relearn(&mut self) {
        self.unsure.fill(1.0);
        self.leak.fill(1.0);
    }

    /// Cleans one frame of [`HOP`] samples in place, 10 ms late. `far` is what the speakers
    /// played at about the same time.
    pub fn process(&mut self, mic: &mut [f32], far: &[f32]) {
        let before = energy(mic);
        let mut echo = [0.0f32; HOP];
        self.subtract(mic, far, &mut echo);
        self.turn_down(mic, &echo);
        let cut = if self.far > 1e-8 && before > 1e-8 {
            (10.0 * (before / energy(mic).max(1e-10)).log10()).clamp(0.0, 60.0)
        } else {
            0.0
        };
        self.cut_db += (cut - self.cut_db) * 0.1;
    }

    fn subtract(&mut self, mic: &mut [f32], far: &[f32], echo: &mut [f32; HOP]) {
        self.far += (energy(far) - self.far) * 0.1;
        self.newest = (self.newest + PARTS - 1) % PARTS;
        self.fft.time[..HOP].copy_from_slice(&self.last_far);
        self.fft.time[HOP..].copy_from_slice(far);
        self.last_far.copy_from_slice(far);
        let at = self.newest * BINS;
        self.fft.forward(&mut self.played[at..at + BINS]);

        self.spectrum.fill(Complex32::default());
        for p in 0..PARTS {
            let x = &self.played[(self.newest + p) % PARTS * BINS..][..BINS];
            let h = &self.path[p * BINS..][..BINS];
            for ((y, x), h) in self.spectrum.iter_mut().zip(x).zip(h) {
                *y += x * h;
            }
        }
        self.fft.inverse(&mut self.spectrum);
        echo.copy_from_slice(&self.fft.time[HOP..]);

        let mut rest = [0.0f32; HOP];
        for i in 0..HOP {
            rest[i] = mic[i] - echo[i];
        }
        let (d, e) = (energy(mic), energy(&rest));
        self.heard += (d - self.heard) * 0.1;
        self.left += (e - self.left) * 0.1;

        // Without anything playing there is nothing to learn.
        if self.far > 1e-9 {
            self.learn(&rest);
        }
        let worse = self.left > self.heard * 1.05;
        if self.left > self.heard * 8.0 && self.left > 1e-7 {
            self.path.fill(Complex32::default());
            self.relearn();
            self.left = self.heard;
        }
        let goal = if worse { 0.0 } else { 1.0 };
        let step = (goal - self.trust).clamp(-0.2, 0.05) / HOP as f32;
        for i in 0..HOP {
            self.trust += step;
            mic[i] -= echo[i] * self.trust;
        }
    }

    fn learn(&mut self, rest: &[f32; HOP]) {
        self.fft.time[..HOP].fill(0.0);
        self.fft.time[HOP..].copy_from_slice(rest);
        self.fft.forward(&mut self.spectrum);
        for (r, e) in self.rest.iter_mut().zip(&self.spectrum) {
            let now = e.norm_sqr();
            // Rise at once, so the first syllable of the user already slows the learning.
            *r = if now > *r { now } else { *r * 0.8 + now * 0.2 };
        }
        // Expected size of the error in each bin: our own uncertainty plus everything else.
        let mut total: [f32; BINS] = std::array::from_fn(|k| self.rest[k] * 2.0 + 1e-6);
        for p in 0..PARTS {
            let x = &self.played[(self.newest + p) % PARTS * BINS..][..BINS];
            let u = &self.unsure[p * BINS..][..BINS];
            for ((t, x), u) in total.iter_mut().zip(x).zip(u) {
                *t += u * x.norm_sqr();
            }
        }
        for p in 0..PARTS {
            let x = &self.played[(self.newest + p) % PARTS * BINS..][..BINS];
            let h = &mut self.path[p * BINS..][..BINS];
            let u = &mut self.unsure[p * BINS..][..BINS];
            for k in 0..BINS {
                let step = u[k] / total[k];
                h[k] += x[k].conj() * self.spectrum[k] * step;
                let sure = (1.0 - 0.5 * step * x[k].norm_sqr()).max(0.0);
                u[k] = STEADY * STEADY * sure * u[k] + (1.0 - STEADY * STEADY) * h[k].norm_sqr() + 1e-9;
            }
        }
        // A partition may only describe its own 10 ms. Correcting a few of them each time is enough.
        for _ in 0..5 {
            self.tidy = (self.tidy + 1) % PARTS;
            let h = &mut self.path[self.tidy * BINS..][..BINS];
            self.work.copy_from_slice(h);
            self.fft.inverse(&mut self.work);
            self.fft.time[HOP..].fill(0.0);
            self.fft.forward(h);
        }
    }

    fn turn_down(&mut self, rest: &mut [f32], echo: &[f32; HOP]) {
        fn windowed(fft: &mut Fft, window: &[f32], last: &mut [f32; HOP], now: &[f32], out: &mut [Complex32]) {
            for i in 0..HOP {
                fft.time[i] = last[i] * window[i];
                fft.time[HOP + i] = now[i] * window[HOP + i];
            }
            last.copy_from_slice(now);
            fft.forward(out);
        }
        windowed(&mut self.fft, &self.window, &mut self.last_echo, echo, &mut self.work);
        windowed(&mut self.fft, &self.window, &mut self.last_rest, rest, &mut self.spectrum);
        let (y, e) = (bands(&self.work), bands(&self.spectrum));
        let all: f32 = y.iter().sum();
        for b in 0..self.gain.len() {
            self.power[b] += (e[b] - self.power[b]) * 0.5;
            // Distortion puts echo into bands where the prediction has none.
            let echo = y[b] + all * 2e-3;
            self.tail[b] = echo.max(self.tail[b] * 0.75);
            let mut goal = 1.0;
            if self.tail[b] > 1e-6 {
                // Share of the echo that gets past the filter. It can only be seen while the
                // user is quiet, so follow it down quickly and up slowly.
                let ratio = (self.power[b] / self.tail[b]).min(4.0);
                let speed = if ratio < self.leak[b] { 0.1 } else { 0.002 };
                self.leak[b] += (ratio - self.leak[b]) * speed;
                goal = (1.0 - 3.0 * self.leak[b] * self.tail[b] / e[b].max(1e-9)).clamp(FLOOR, 1.0);
            }
            let speed = if goal < self.gain[b] { 0.7 } else { 0.35 };
            self.gain[b] += (goal - self.gain[b]) * speed;
        }
        let mut b = 0;
        for (k, c) in self.spectrum.iter_mut().enumerate() {
            while k >= BANDS[b + 1] {
                b += 1;
            }
            // Glide between band centres, so neighbouring bands do not make steps.
            let (from, to) = (BANDS[b] as f32, BANDS[b + 1] as f32);
            let t = (k as f32 + 0.5 - from) / (to - from) - 0.5;
            let next = if t < 0.0 { b.saturating_sub(1) } else { (b + 1).min(self.gain.len() - 1) };
            *c *= self.gain[b] + (self.gain[next] - self.gain[b]) * t.abs();
        }
        self.fft.inverse(&mut self.spectrum);
        for i in 0..HOP {
            rest[i] = self.overlap[i] + self.fft.time[i] * self.window[i];
            self.overlap[i] = self.fft.time[HOP + i] * self.window[HOP + i];
        }
    }
}

/// When a group of samples was recorded, in seconds.
#[derive(Clone, Copy, Debug)]
pub struct Stamp {
    /// Samples delivered before this group.
    pub index: u64,
    pub at: f64,
}

/// Turns sample numbers of one device into time, evening out jitter in the stamps.
struct Timeline {
    rate: f64,
    start: Option<f64>,
}

impl Timeline {
    /// Returns how far the stamp was off, in seconds, if that is too much to be jitter.
    fn stamp(&mut self, index: f64, at: f64) -> Option<f64> {
        let now = at - index / self.rate;
        match &mut self.start {
            Some(s) if (now - *s).abs() < 0.015 => {
                *s += (now - *s) * 0.02;
                None
            }
            s => {
                let off = s.map_or(0.0, |s| now - s);
                *s = Some(now);
                Some(off)
            }
        }
    }
}

/// Finds, for every microphone frame, what the speakers played at that moment.
pub struct Aligner {
    mic: Timeline,
    far: Timeline,
    /// The last second of speaker sound at the speakers' own rate, and the number of its end.
    heard: Vec<f32>,
    end: i64,
    /// Samples the far timeline is ahead of the device's own count, because of silent gaps.
    skipped: i64,
    received: u64,
    position: Option<f64>,
    /// Reads this many seconds before the microphone frame. Grows on PCs that deliver speaker
    /// sound too late to be read in time.
    lead: f64,
    reader: Resampler,
}

impl Aligner {
    pub fn new(mic_rate: u32, far_rate: u32) -> Self {
        Self {
            mic: Timeline { rate: mic_rate as f64, start: None },
            far: Timeline { rate: far_rate as f64, start: None },
            heard: vec![0.0; far_rate as usize],
            end: 0,
            skipped: 0,
            received: 0,
            position: None,
            lead: 0.0,
            reader: Resampler::new(far_rate, SAMPLE_RATE as u32),
        }
    }

    pub fn mic_stamp(&mut self, s: Stamp) {
        self.mic.stamp(s.index as f64, s.at);
    }

    /// Adds sound from the speakers. Windows sends nothing at all while nothing plays; the
    /// stamps show how long that was, and the gap is filled with silence.
    pub fn far(&mut self, stamp: Stamp, samples: &[f32]) {
        let index = stamp.index as i64 + self.skipped;
        if let Some(off) = self.far.stamp(index as f64, stamp.at) {
            let gap = (off * self.far.rate).round() as i64;
            if gap > 0 {
                self.skipped += gap;
                self.far.start = Some(stamp.at - (index + gap) as f64 / self.far.rate);
                if gap >= self.heard.len() as i64 {
                    self.heard.fill(0.0);
                } else {
                    (0..gap).for_each(|_| self.push(0.0));
                }
                self.end = self.received as i64 + self.skipped;
            }
        } else if let Some(late) = self.position.map(|p| (p - self.end as f64) / self.far.rate).filter(|l| *l > 0.0) {
            self.lead = (self.lead + late + 0.005).min(0.05);
        }
        for v in samples {
            self.push(*v);
        }
        self.received += samples.len() as u64;
    }

    fn push(&mut self, v: f32) {
        let n = self.heard.len() as i64;
        self.heard[(self.end.rem_euclid(n)) as usize] = v;
        self.end += 1;
    }

    /// Writes the speaker sound that belongs to the microphone frame starting at 48 kHz sample
    /// `index`. Returns true if the two had to jump against each other.
    pub fn read(&mut self, index: u64, out: &mut [f32]) -> bool {
        let (Some(mic), Some(far)) = (self.mic.start, self.far.start) else {
            out.fill(0.0);
            return false;
        };
        let at = mic + index as f64 / SAMPLE_RATE as f64 - self.lead;
        let wanted = (at - far) * self.far.rate;
        let step = self.far.rate / SAMPLE_RATE as f64;
        let len = out.len() as f64;
        let (from, step, jumped) = match self.position {
            Some(p) if (wanted - p).abs() < self.far.rate * 0.003 => {
                (p, step * (1.0 + ((wanted - p) / (len * step) * 0.02).clamp(-0.001, 0.001)), false)
            }
            p => (wanted, step, p.is_some()),
        };
        let n = self.heard.len() as i64;
        let (first, end) = (self.end - n, self.end);
        let heard = &self.heard;
        for (i, o) in out.iter_mut().enumerate() {
            *o = self.reader.at(from + i as f64 * step, |i| {
                if i >= first && i < end { heard[i.rem_euclid(n) as usize] } else { 0.0 }
            });
        }
        self.position = Some(from + len * step);
        jumped
    }

    /// How much speaker sound is available beyond the frame that was read last, in seconds.
    pub fn spare(&self) -> f64 {
        self.position.map_or(0.0, |p| (self.end as f64 - p) / self.far.rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two sound cards with their own clocks, jittery stamps and a pause in the playback.
    #[test]
    fn aligner_keeps_two_clocks_together_across_silence() {
        for (far_rate, drift) in [(48_000u32, 1.0001), (44_100, 0.9999)] {
            let sound = |t: f64| (std::f64::consts::TAU * 700.0 * t).sin() as f32 * 0.5;
            let mut a = Aligner::new(48_000, far_rate);
            let true_rate = far_rate as f64 * drift;
            let packet = far_rate as usize / 100;
            let (mut sent, mut out) = (0u64, [0.0f32; HOP]);
            let (mut worst, mut jumps) = (0.0f32, 0);
            let (mut low, mut high) = (f64::MAX, f64::MIN);
            let mut clock = 0u64;
            for frame in 0..6000u64 {
                let jitter = ((frame * 7919) % 100) as f64 * 2e-6;
                let mic_at = 5.0 + frame as f64 * 0.01;
                a.mic_stamp(Stamp { index: frame * HOP as u64, at: mic_at + jitter });
                // The speakers' packets, sent only while something plays.
                while 4.9 + (clock + packet as u64) as f64 / true_rate <= mic_at + 0.01 {
                    let start = 4.9 + clock as f64 / true_rate;
                    if !(20.0..24.0).contains(&start) {
                        let x: Vec<f32> = (0..packet).map(|i| sound(start + i as f64 / true_rate)).collect();
                        a.far(Stamp { index: sent, at: start - jitter }, &x);
                        sent += packet as u64;
                    }
                    clock += packet as u64;
                }
                jumps += a.read(frame * HOP as u64, &mut out) as u32;
                let start = mic_at - a.lead;
                // Skip the first seconds and the edges of the pause.
                if frame > 500 && frame % 8 == 0 && !(19.9..26.0).contains(&start) {
                    // The jitter and drift leave a small steady offset, which the filter learns.
                    let off = |shift: f64| (0..HOP).map(|i| (out[i] - sound(start + shift + i as f64 / 48_000.0)).abs()).fold(0.0, f32::max);
                    let best = (-50..=50).map(|o| o as f64 * 1e-5).min_by(|a, b| off(*a).total_cmp(&off(*b))).unwrap();
                    worst = worst.max(off(best));
                    (low, high) = (low.min(best), high.max(best));
                }
            }
            assert!(worst < 0.03, "{far_rate} Hz: off by {worst}");
            assert!(high - low < 1e-4 && high.abs() < 4.5e-4 && low.abs() < 4.5e-4, "{far_rate} Hz: offset {low} to {high}");
            assert!(jumps <= 2, "{jumps} jumps");
        }
    }

    #[test]
    fn aligner_waits_for_speakers_that_report_late() {
        let mut a = Aligner::new(48_000, 48_000);
        let (mut out, mut jumps) = ([0.0f32; HOP], 0);
        for f in 0..500u64 {
            a.mic_stamp(Stamp { index: f * 480, at: f as f64 * 0.01 });
            // Each packet arrives 20 ms after the microphone frame of the same moment.
            if f >= 2 {
                let at = (f - 2) as f64 * 0.01;
                a.far(Stamp { index: (f - 2) * 480, at }, &[at as f32; HOP]);
            }
            jumps += a.read(f * 480, &mut out) as u32;
            if f > 20 {
                let heard = f as f32 * 0.01 - out[100];
                assert!(a.spare() >= 0.0 && (0.0..0.06).contains(&heard), "{f}: {heard}, {}", a.spare());
            }
        }
        assert!(jumps < 4, "{jumps}");
    }

    #[test]
    fn nothing_playing_leaves_the_voice_untouched() {
        let mut c = EchoCanceller::new();
        let voice: Vec<f32> = (0..HOP * 100).map(|i| 0.3 * (i as f32 * 0.05).sin() * (i as f32 * 0.0007).sin()).collect();
        let mut out = Vec::new();
        for f in voice.chunks_exact(HOP) {
            let mut f = f.to_vec();
            c.process(&mut f, &[0.0; HOP]);
            out.extend(f);
        }
        let worst = (HOP..out.len()).map(|i| (out[i] - voice[i - HOP]).abs()).fold(0.0f32, f32::max);
        assert!(worst < 1e-4, "{worst}");
    }
}
