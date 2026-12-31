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
    assert!(rise < 5.5, "{rise}");
    // With noise removal on, only a voice sets the level. The recording opens with a second that
    // the model is sure is a voice, so leave that out.
    let noise = &speech("noise_freesound_573577.wav")[SAMPLE_RATE * 13 / 10..];
    for loudness in [1.0, 0.05] {
        let long: Vec<f32> = noise.iter().map(|v| v * loudness).cycle().take(20 * SAMPLE_RATE).collect();
        let y = run(&mut Chain::new(&bare()).unwrap(), &long);
        let (before, after) = (level(&long[10 * SAMPLE_RATE..]), level(&y[10 * SAMPLE_RATE..]));
        println!("with noise removal: {before:.1} dB -> {after:.1} dB");
        assert!(after < before - 10.0, "{before} -> {after}");
    }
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

/// A very quiet microphone: the voice has to survive noise removal and then become louder.
#[test]
fn auto_volume_raises_a_quiet_voice_after_noise_removal() {
    let one = speech("noisy_snr0.wav");
    let gain = 10f32.powf((-40.0 - level(&one)) / 20.0);
    let x: Vec<f32> = one.iter().map(|v| v * gain).cycle().take(30 * SAMPLE_RATE).collect();
    let y = run(&mut Chain::new(&bare()).unwrap(), &x);
    let after = level(&y[20 * SAMPLE_RATE..]);
    println!("noisy speech at -40 dB came out at {after:.1} dB");
    assert!((after + 24.0).abs() < 3.0, "{after}");
}

/// How much of the time the tray icon would be lit, when it stays lit for half a second.
fn lit(s: &Settings, x: &[f32], sounds: &[f32]) -> f32 {
    let mut chain = Chain::new(s).unwrap();
    let (mut since, mut on, mut all) = (50, 0, 0);
    for (i, f) in x.chunks_exact(HOP).enumerate() {
        let sound = &sounds[i * HOP % (sounds.len() - HOP)..][..HOP];
        since = if chain.process(&mut f.to_vec(), sound).unwrap().voice { 0 } else { since + 1 };
        // The first second is the model settling in.
        if i >= 100 {
            (on, all) = (on + (since < 50) as usize, all + 1);
        }
    }
    on as f32 / all as f32
}

#[test]
fn the_icon_lights_up_for_a_voice_only() {
    let none = vec![0.0; HOP * 2];
    let one = speech("clean_freesound_33711.wav");
    let long = |x: &[f32], gain: f32| -> Vec<f32> { x.iter().map(|v| v * gain).cycle().take(8 * SAMPLE_RATE).collect() };
    let mut s = Settings::default();
    for db in [0.0, -20.0, -30.0f32] {
        let share = lit(&s, &long(&one, 10f32.powf(db / 20.0)), &none);
        println!("voice {db} dB ({:.0} dB loud): lit {share:.2}", level(&one) + db);
        assert!(share > 0.8, "{db} dB: {share}");
    }
    let noise = speech("noise_freesound_573577.wav");
    let share = lit(&s, &long(&noise, 1.0), &none);
    println!("noise: lit {share:.2}");
    assert!(share == 0.0, "{share}");
    // Sounds are not a voice, and a muted voice is not heard.
    assert_eq!(lit(&s, &vec![0.0; 4 * SAMPLE_RATE], &one), 0.0);
    s.muted = true;
    assert_eq!(lit(&s, &long(&one, 1.0), &one), 0.0);
}
