//! Runs the real model on a real noisy recording and compares it with the clean original.
//! Run with `--release`; the model is slow without optimisation.

use std::path::PathBuf;
use std::time::Instant;

use voiceclear_engine::chain::Chain;
use voiceclear_engine::settings::Settings;
use voiceclear_engine::{HOP, SAMPLE_RATE};

fn path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../testdata").join(name)
}

fn load(name: &str) -> Vec<f32> {
    let mut r = hound::WavReader::open(path(name)).unwrap();
    r.samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0).collect()
}

fn noise_only() -> Settings {
    let mut s = Settings::default();
    s.noise.strength = 100.0;
    s.low_cut.enabled = false;
    s.eq.enabled = false;
    s.compressor.enabled = false;
    s
}

fn run(s: &Settings, x: &[f32]) -> Vec<f32> {
    let mut chain = Chain::new(s).unwrap();
    let mut out = x.to_vec();
    for f in out.chunks_exact_mut(HOP) {
        chain.process(f, &[0.0; HOP]).unwrap();
    }
    out
}

/// Scale-invariant signal-to-distortion ratio in dB, best over plausible delays.
fn si_sdr(reference: &[f32], estimate: &[f32]) -> (f64, usize) {
    let range = SAMPLE_RATE / 2..reference.len() - SAMPLE_RATE / 2;
    let r = &reference[range.clone()];
    let rr: f64 = r.iter().map(|v| (*v as f64).powi(2)).sum();
    (0..3000)
        .map(|d| {
            let e = &estimate[range.start + d..range.end + d];
            let (mut re, mut ee) = (0.0f64, 0.0f64);
            for (a, b) in r.iter().zip(e) {
                re += *a as f64 * *b as f64;
                ee += (*b as f64).powi(2);
            }
            let target = re * re / rr;
            (10.0 * (target / (ee - target).max(1e-12)).log10(), d)
        })
        .fold((f64::MIN, 0), |a, b| if b.0 > a.0 { b } else { a })
}

#[test]
fn removes_noise_and_keeps_the_voice() {
    let clean = load("clean_freesound_33711.wav");
    let noisy = load("noisy_snr0.wav");
    let started = Instant::now();
    let out = run(&noise_only(), &noisy);
    let load = started.elapsed().as_secs_f64() / (noisy.len() as f64 / SAMPLE_RATE as f64);
    let (before, _) = si_sdr(&clean, &noisy);
    let (after, delay) = si_sdr(&clean, &out);
    println!(
        "SI-SDR {before:.1} dB -> {after:.1} dB, delay {:.1} ms, load {:.0}% of real time",
        delay as f64 / 48.0,
        load * 100.0
    );
    // The model's authors report 20.0 dB for this recording.
    assert!(after > 19.0, "{before:.1} -> {after:.1}");
    assert!(delay < SAMPLE_RATE / 20);
}

#[test]
fn removes_noise_without_speech() {
    let noise = load("noise_freesound_573577.wav");
    let out = run(&noise_only(), &noise);
    let level = |x: &[f32]| {
        let x = &x[SAMPLE_RATE..];
        10.0 * (x.iter().map(|v| (v * v) as f64).sum::<f64>() / x.len() as f64).max(1e-12).log10()
    };
    println!("noise {:.1} dB -> {:.1} dB", level(&noise), level(&out));
    assert!(level(&out) < level(&noise) - 20.0);
}

#[test]
fn leftover_audio_is_not_replayed_after_silence() {
    let clean = load("clean_freesound_33711.wav");
    let s = noise_only();
    let mut chain = Chain::new(&s).unwrap();
    let talk = |chain: &mut Chain, n: usize| {
        for f in clean.chunks_exact(HOP).take(n) {
            chain.process(&mut f.to_vec(), &[0.0; HOP]).unwrap();
        }
    };
    talk(&mut chain, 200);
    for _ in 0..500 {
        chain.process(&mut [0.0; HOP], &[0.0; HOP]).unwrap();
    }
    // Very quiet sound: loud enough to wake the model, too quiet to be the old speech.
    let mut peak = 0.0f32;
    for n in 0..6 {
        let mut f: Vec<f32> = (0..HOP).map(|i| 6e-4 * ((i + n * HOP) as f32 * 0.7).sin()).collect();
        chain.process(&mut f, &[0.0; HOP]).unwrap();
        peak = f.iter().fold(peak, |m, v| m.max(v.abs()));
    }
    assert!(peak < 3e-3, "old audio came back at {peak}");
}

#[test]
fn full_chain_is_safe_while_settings_change() {
    use voiceclear_engine::settings::EffectKind::*;
    let noisy = load("noisy_snr0.wav");
    let mut s = Settings::default();
    let mut chain = Chain::new(&s).unwrap();
    for (i, f) in noisy.chunks_exact(HOP).take(900).enumerate() {
        if i % 30 == 0 {
            let n = i / 30;
            s.noise.enabled = n % 3 != 0;
            s.noise.strength = (n * 17 % 101) as f32;
            s.gate.enabled = n % 2 == 0;
            s.de_esser.enabled = n % 2 == 1;
            s.input_gain_db = (n % 5) as f32 * 6.0;
            s.effect.kind = [None, Deep, High, Robot, Radio, Hall][n % 6];
            for (k, b) in s.eq.bands.iter_mut().enumerate() {
                b.gain_db = ((n + k) % 7) as f32 * 4.0 - 12.0;
            }
            chain.configure(&s);
        }
        let mut f = f.to_vec();
        chain.process(&mut f, &[0.0; HOP]).unwrap();
        assert!(f.iter().all(|v| v.is_finite() && v.abs() <= 0.8914), "frame {i}");
    }
}
