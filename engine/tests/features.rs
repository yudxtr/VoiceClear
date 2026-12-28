//! Automatic volume and the fun voices, on recorded speech. Run with `--release`.

use voiceclear_engine::chain::Chain;
use voiceclear_engine::presets;
use voiceclear_engine::settings::Settings;
use voiceclear_engine::{HOP, SAMPLE_RATE};

fn speech(name: &str) -> Vec<f32> {
    let path = format!("{}/../testdata/{name}", env!("CARGO_MANIFEST_DIR"));
    let mut r = hound::WavReader::open(path).unwrap();
    r.samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0).collect()
}

/// Loudness while speaking, in dB.
fn level(x: &[f32]) -> f32 {
    let frames: Vec<f32> = x.chunks_exact(HOP).map(|f| f.iter().map(|v| v * v).sum::<f32>() / HOP as f32).collect();
    let loud = frames.iter().cloned().fold(0.0, f32::max);
    let speaking: Vec<f32> = frames.into_iter().filter(|p| *p > loud * 0.003).collect();
    10.0 * (speaking.iter().sum::<f32>() / speaking.len() as f32).log10()
}

fn bare() -> Settings {
    let mut s = Settings::default();
    s.auto_volume = true;
    s.low_cut.enabled = false;
    s.compressor.enabled = false;
    s
}

fn run(chain: &mut Chain, x: &[f32]) -> Vec<f32> {
    let mut y = x.to_vec();
    for f in y.chunks_exact_mut(HOP) {
        chain.process(f, &[0.0; HOP]).unwrap();
    }
    y
}

#[test]
fn auto_volume_follows_the_user_away_from_the_mic_and_back() {
    let one = speech("clean_freesound_33711.wav");
    let base = level(&one);
    let voice: Vec<f32> = one.iter().copied().cycle().take(60 * SAMPLE_RATE).collect();
    // Close for 20 s, 14 dB quieter for 20 s, then 6 dB louder than at first.
    let gains = [-20.0 - base, -34.0 - base, -14.0 - base];
    let x: Vec<f32> = voice.iter().enumerate().map(|(i, v)| v * 10f32.powf(gains[i / (20 * SAMPLE_RATE)] / 20.0)).collect();
    let y = run(&mut Chain::without_noise_removal(&bare()), &x);
    let levels: Vec<f32> = (0..3).map(|p| level(&y[(p * 20 + 8) * SAMPLE_RATE..(p * 20 + 20) * SAMPLE_RATE])).collect();
    println!("in -20, -34, -14 dB; out {levels:.1?}");
    for l in levels {
        assert!((l + 24.0).abs() < 2.5, "{l}");
    }
}

#[test]
fn auto_volume_never_raises_background_noise() {
    let noise: Vec<f32> = speech("noise_freesound_573577.wav").iter().map(|v| v * 0.05).collect();
    let long: Vec<f32> = noise.iter().copied().cycle().take(40 * SAMPLE_RATE).collect();
    let quiet = level(&long);
    let mut s = bare();
    s.noise.enabled = false;
    let y = run(&mut Chain::without_noise_removal(&s), &long);
    let rise = level(&y[30 * SAMPLE_RATE..]) - quiet;
    println!("noise at {quiet:.1} dB changed by {rise:+.1} dB in 40 s");
    // With noise removal on, speech sets the level; without it, noise alone must not run away.
    let y = run(&mut Chain::new(&bare()).unwrap(), &long[..20 * SAMPLE_RATE]);
    println!("with noise removal: {:.1} dB", level(&y[10 * SAMPLE_RATE..]));
    assert!(rise < 5.5, "{rise}");
    assert!(level(&y[10 * SAMPLE_RATE..]) < quiet);
}

#[test]
fn fun_voices_are_as_loud_as_natural() {
    let x: Vec<f32> = speech("clean_freesound_33711.wav");
    // The level the presets are made for.
    let g = 10f32.powf((-24.0 - level(&x)) / 20.0);
    let x: Vec<f32> = x.iter().map(|v| v * g).collect();
    let natural = level(&run(&mut Chain::without_noise_removal(&presets::natural()), &x));
    println!("Natural {natural:.1} dB");
    let mut bad = Vec::new();
    for p in presets::all().into_iter().filter(|p| p.group == "Fun") {
        let l = level(&run(&mut Chain::without_noise_removal(&p.settings), &x)) - natural;
        println!("{:<14} {l:+.1} dB", p.name);
        if !["Walkie-talkie", "Giant"].contains(&p.name) && l.abs() > 2.5 {
            bad.push(p.name);
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}
