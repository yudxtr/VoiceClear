//! Runs the real model on a real noisy recording and compares it with the clean original.
//! Run with `--release`; the model is slow without optimisation.

use std::path::PathBuf;
use std::time::Instant;

use voiceclear_engine::chain::Chain;
use voiceclear_engine::denoise::Denoiser;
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
    for (frames, gain) in [(170, 0.0), (200, 0.0), (300, 0.0), (170, -30.0), (300, -30.0)] {
        let mut chain = Chain::new(&noise_only()).unwrap();
        for f in clean.chunks_exact(HOP).take(frames) {
            chain.process(&mut scaled(f, gain), &[0.0; HOP]).unwrap();
        }
        for n in 0..500 {
            let mut f = [0.0; HOP];
            chain.process(&mut f, &[0.0; HOP]).unwrap();
            // The last word may end, but nothing may come back later.
            assert!(n < 6 || f.iter().all(|v| v.abs() < 1e-3), "old audio came back after {n} frames");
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

/// Loudness while speaking, in dB.
fn speaking(x: &[f32]) -> f32 {
    let mut p: Vec<f32> = x.chunks_exact(HOP).map(|f| f.iter().map(|v| v * v).sum::<f32>() / HOP as f32).collect();
    p.sort_by(|a, b| b.total_cmp(a));
    p.truncate(p.len() * 3 / 10);
    10.0 * (p.iter().sum::<f32>() / p.len() as f32).max(1e-12).log10()
}

fn scaled(x: &[f32], db: f32) -> Vec<f32> {
    x.iter().map(|v| v * 10f32.powf(db / 20.0)).collect()
}

/// Laptop microphones can be so quiet that the model alone takes the voice for noise.
#[test]
fn keeps_the_voice_of_a_quiet_microphone() {
    let (clean, noisy) = (load("clean_freesound_33711.wav"), load("noisy_snr0.wav"));
    // The last is a voice at about -60 dB in noise as loud as itself.
    for (gain, least) in [(0.0, 18.0), (-15.0, 18.0), (-30.0, 18.0), (-40.0, 15.0)] {
        let quiet = scaled(&clean, gain);
        let change = speaking(&run(&noise_only(), &quiet)) - speaking(&quiet);
        let (after, delay) = si_sdr(&clean, &run(&noise_only(), &scaled(&noisy, gain)));
        println!("{gain} dB: voice changes by {change:.1} dB, SI-SDR with noise {after:.1} dB, delay {delay}");
        assert!(change.abs() < 1.5, "{gain}: {change}");
        assert!(after > least, "{gain}: {after}");
    }
}

#[test]
fn quiet_noise_is_still_removed() {
    let noise = scaled(&load("noise_freesound_573577.wav"), -35.0);
    let change = speaking(&run(&noise_only(), &noise)[SAMPLE_RATE..]) - speaking(&noise[SAMPLE_RATE..]);
    println!("quiet noise changes by {change:.1} dB");
    assert!(change < -20.0);
}

#[test]
fn follows_a_voice_that_turns_quiet_or_loud() {
    let clean = load("clean_freesound_33711.wav");
    let gains = [0.0, -35.0, 0.0];
    let x: Vec<f32> = gains.iter().flat_map(|g| scaled(&clean, *g)).collect();
    let y = run(&noise_only(), &x);
    for (i, (a, b)) in x.chunks(clean.len()).zip(y.chunks(clean.len())).enumerate() {
        // It takes a few seconds to notice that a loud voice became this quiet.
        let change = speaking(&b[5 * SAMPLE_RATE..]) - speaking(&a[5 * SAMPLE_RATE..]);
        println!("part {i}: {change:.1} dB");
        assert!(change.abs() < 2.0, "part {i}: {change}");
    }
}

#[test]
fn a_broken_block_does_not_take_the_voice_away() {
    let clean = load("clean_freesound_33711.wav");
    for bad in [f32::NAN, f32::INFINITY, 1e30, -1e18, 1000.0] {
        let mut chain = Chain::new(&noise_only()).unwrap();
        chain.process(&mut [bad; HOP], &[0.0; HOP]).unwrap();
        let mut out = clean.clone();
        for f in out.chunks_exact_mut(HOP) {
            chain.process(f, &[0.0; HOP]).unwrap();
        }
        let change = speaking(&out) - speaking(&clean);
        println!("after {bad}: {change:.1} dB");
        assert!(change.abs() < 1.5, "{bad}: {change}");
    }
}

#[test]
fn rests_in_a_quiet_room_and_wakes_for_a_quiet_voice() {
    let room = scaled(&load("noise_freesound_573577.wav")[SAMPLE_RATE * 2..], -55.0);
    let voice = scaled(&load("clean_freesound_33711.wav"), -30.0);
    let mut chain = Chain::new(&noise_only()).unwrap();
    let mut go = |x: &[f32]| {
        let (mut y, started) = (x.to_vec(), Instant::now());
        for f in y.chunks_exact_mut(HOP) {
            chain.process(f, &[0.0; HOP]).unwrap();
        }
        (y, started.elapsed().as_secs_f32() * SAMPLE_RATE as f32 / x.len() as f32)
    };
    let long: Vec<f32> = room.iter().copied().cycle().take(10 * SAMPLE_RATE).collect();
    go(&long[..2 * SAMPLE_RATE]);
    let (still, resting) = go(&long);
    let (heard, working) = go(&voice);
    let change = speaking(&heard) - speaking(&voice);
    println!("load {:.1}% resting, {:.1}% working; voice after it {change:.1} dB", resting * 100.0, working * 100.0);
    assert!(still.iter().all(|v| v.abs() < 1e-6));
    assert!(resting < working * 0.2);
    assert!(change.abs() < 1.5, "{change}");
}

/// Sentences with pauses between them, in a noisy room. A quiet microphone has to sound like a
/// normal one, also in the first words after a pause.
#[test]
fn a_quiet_microphone_sounds_like_a_normal_one() {
    let (clean, noise) = (load("clean_freesound_33711.wav"), load("noise_freesound_573577.wav"));
    // The first second of the noise sounds like a voice, and the speech starts after 1.36 s.
    let noise = &noise[SAMPLE_RATE * 13 / 10..];
    let sentence = &clean[SAMPLE_RATE * 136 / 100 / HOP * HOP..][..4 * SAMPLE_RATE];
    let mut voice = vec![0.0; 2 * SAMPLE_RATE];
    let mut starts = Vec::new();
    for pause in [3, 1, 2] {
        starts.push(voice.len() + 3 * HOP);
        voice.extend(sentence);
        voice.resize(voice.len() + pause * SAMPLE_RATE, 0.0);
    }
    let mic: Vec<f32> = voice.iter().zip(noise.iter().cycle()).map(|(v, n)| v + n * 0.1).collect();
    let hear = |gain: f32| {
        let mut d = Denoiser::new().unwrap();
        d.set_strength(85.0);
        let mut y = scaled(&mic, gain);
        y.chunks_exact_mut(HOP).for_each(|f| d.process(f, true).unwrap());
        scaled(&y, -gain)
    };
    let normal = hear(0.0);
    for gain in [-15.0, -25.0, -30.0] {
        let quiet = hear(gain);
        for at in &starts[1..] {
            let (a, b) = (&normal[*at..][..SAMPLE_RATE * 3 / 10], &quiet[*at..][..SAMPLE_RATE * 3 / 10]);
            let error: f32 = a.iter().zip(b).map(|(a, b)| (a - b).powi(2)).sum();
            let same = 10.0 * (a.iter().map(|v| v * v).sum::<f32>() / error).log10();
            println!("{gain} dB: differs by {:.0} dB below the voice", same);
            assert!(same > 30.0, "{gain}: {same}");
        }
    }
}
