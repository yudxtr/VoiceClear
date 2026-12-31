//! Voice tuning, soundboard files, push-to-talk. Run with `--release`.

use std::path::PathBuf;

use voiceclear_engine::chain::Chain;
use voiceclear_engine::dsp::{Biquad, Coefs};
use voiceclear_engine::resample::Resampler;
use voiceclear_engine::settings::Settings;
use voiceclear_engine::{sounds, tune, HOP, SAMPLE_RATE};

fn path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../testdata").join(name)
}

fn speech() -> Vec<f32> {
    let mut r = hound::WavReader::open(path("clean_freesound_33711.wav")).unwrap();
    r.samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0).collect()
}

/// Tunes to a recording and returns the distance from natural speech before and after.
fn improvement(x: &[f32]) -> (f32, f32, tune::Tuned) {
    let t = tune::tune(x).unwrap();
    let clean = &x[..x.len().min(10 * SAMPLE_RATE)];
    let before = tune::distance_from_natural(&tune::profile(clean, clean).unwrap());
    let y = tune::render(&t.presets[0].settings, t.input_gain_db, clean).unwrap();
    let after = tune::profile(&y, &y).unwrap();
    println!("distance {before:.1} -> {:.1} dB, level {:.1} dB, input {} dB, {:?}", tune::distance_from_natural(&after), after.level_db, t.input_gain_db, t.notes);
    println!("  profile {:.1?}", tune::profile(clean, clean).unwrap().bands);
    for p in &t.presets {
        let s = &p.settings;
        println!("  {}: eq {:?}, depth {:?}, makeup {}", p.name, s.eq.bands.iter().map(|b| b.gain_db).collect::<Vec<_>>(), s.depth, s.compressor.makeup_db);
    }
    assert!((after.level_db + 21.0).abs() < 2.0, "level {}", after.level_db);
    (before, tune::distance_from_natural(&after), t)
}

#[test]
fn tuning_repairs_a_thin_muffled_quiet_mic() {
    let (mut hp, mut lp) = (Biquad::new(Coefs::high_pass(300.0, 0.7)), Biquad::new(Coefs::low_pass(2500.0, 0.6)));
    let x: Vec<f32> = speech().iter().map(|v| 0.25 * lp.tick(hp.tick(*v))).collect();
    let (before, after, t) = improvement(&x);
    assert!(after < before - 2.0, "{before:.1} -> {after:.1}");
    let s = &t.presets[0].settings;
    assert!(s.eq.bands[5].gain_db > 2.0 && t.input_gain_db > 5.0, "{s:?}");
}

#[test]
fn tuning_rebuilds_the_bass_of_a_low_voice() {
    // The test speaker slowed down has the pitch of a low voice.
    let mut low = Vec::new();
    Resampler::new(48_000, 86_400).process(&speech(), &mut low);
    let mut hp = Biquad::new(Coefs::high_pass(280.0, 0.7));
    low.iter_mut().for_each(|v| *v = hp.tick(*v));
    let (before, after, t) = improvement(&low);
    let (hz, true_hz) = (t.pitch_hz.expect("pitch"), tune::pitch(&speech()[..12 * 48_000 * 10 / 18]).unwrap() / 1.8);
    assert!((hz / true_hz - 1.0).abs() < 0.12, "{hz} instead of {true_hz}");
    assert!(after < before, "{before:.1} -> {after:.1}");
    // Level of 125 to 200 Hz against 500 Hz to 2 kHz.
    let bass = |x: &[f32]| {
        let b = tune::profile(x, x).unwrap().bands;
        b[1..4].iter().sum::<f32>() / 3.0 - b[7..14].iter().sum::<f32>() / 7.0
    };
    let clip = &low[..10 * SAMPLE_RATE];
    let fuller = |i: usize| bass(&tune::render(&t.presets[i].settings, t.input_gain_db, clip).unwrap()) - bass(clip);
    println!("bass +{:.1} dB, deeper +{:.1} dB", fuller(0), fuller(1));
    assert!(fuller(0) > 2.0 && fuller(1) > fuller(0) + 2.0);
}

#[test]
fn tuning_leaves_a_good_recording_mostly_alone() {
    let (before, after, t) = improvement(&speech());
    assert!(after < before + 1.0, "{before:.1} -> {after:.1}");
    let hz = t.pitch_hz.expect("pitch");
    assert!((80.0..260.0).contains(&hz), "{hz}");
    let deep = &t.presets[1].settings;
    assert!(deep.depth.amount > t.presets[0].settings.depth.amount || !t.presets[0].settings.depth.enabled);
}

#[test]
fn tuning_explains_unusable_recordings() {
    let silent = tune::tune(&vec![0.0; 5 * SAMPLE_RATE]).unwrap_err().to_string();
    assert!(silent.contains("could not hear"), "{silent}");
    let mut short = speech()[SAMPLE_RATE..3 * SAMPLE_RATE].to_vec();
    short.resize(SAMPLE_RATE * 8, 0.0);
    let short = tune::tune(&short).unwrap_err().to_string();
    assert!(short.contains("seconds of speech"), "{short}");
}

#[test]
fn pitch_is_found_across_the_vocal_range() {
    for hz in [85.0f32, 120.0, 180.0, 240.0] {
        let x: Vec<f32> = (0..2 * SAMPLE_RATE)
            .map(|i| {
                let t = std::f32::consts::TAU * hz * i as f32 / SAMPLE_RATE as f32;
                (1..12).map(|h| (t * h as f32).sin() / h as f32).sum::<f32>() * 0.1
            })
            .collect();
        let got = tune::pitch(&x).unwrap();
        assert!((got / hz - 1.0).abs() < 0.03, "{hz} -> {got}");
    }
}

#[test]
fn sound_files_load_at_the_right_speed_and_level() {
    let dir = std::env::temp_dir().join(format!("voiceclear-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("tone.wav");
    let spec = hound::WavSpec { channels: 2, sample_rate: 44_100, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(&file, spec).unwrap();
    for i in 0..44_100 {
        let v = (std::f32::consts::TAU * 440.0 * i as f32 / 44_100.0).sin() * 1500.0;
        w.write_sample(v as i16).unwrap();
        w.write_sample(v as i16).unwrap();
    }
    w.finalize().unwrap();
    let x = sounds::load(&file).unwrap();
    let first = sounds::open(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    let again = sounds::open(&file).unwrap();
    std::fs::write(dir.join("bad.mp3"), b"this is not audio at all").unwrap();
    let bad = sounds::load(&dir.join("bad.mp3"));
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(bad.is_err());
    assert!(first == again && first.len() == x.len(), "the ready-to-play copy differs");
    assert!(first.iter().zip(&x).all(|(a, b)| (*a as f32 / 32767.0 - b).abs() < 2e-5));
    assert!((x.len() as f32 / SAMPLE_RATE as f32 - 1.02).abs() < 0.03, "{}", x.len());
    let crossings = x[4800..43_200].windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
    assert!((350..=354).contains(&crossings), "{crossings}");
    let rms = (x[4800..43_200].iter().map(|v| v * v).sum::<f32>() / 38_400.0).sqrt();
    assert!((rms - 0.13).abs() < 0.03, "{rms}");
}

#[test]
fn push_to_talk_silences_the_voice_but_not_sounds() {
    let mut s = Settings { push_to_talk: true, ..Settings::default() };
    s.noise.enabled = false;
    let mut chain = Chain::without_noise_removal(&s);
    let x = speech();
    let mut level = |talking: bool, extra: f32| {
        chain.set_talking(talking);
        let mut last = 0.0;
        for (i, f) in x[SAMPLE_RATE..3 * SAMPLE_RATE].chunks_exact(HOP).enumerate() {
            let mut f = f.to_vec();
            chain.process(&mut f, &[extra; HOP]).unwrap();
            if i > 5 {
                last = f.iter().fold(last, |m: f32, v| m.max(v.abs()));
            }
        }
        last
    };
    assert!(level(false, 0.0) < 1e-6);
    assert!(level(true, 0.0) > 0.05);
    assert!(level(false, 0.0) < 1e-6);
    assert!((level(false, 0.2) - 0.2).abs() < 0.01);
}

#[test]
fn a_trimmed_sound_plays_only_that_part() {
    let dir = std::env::temp_dir().join(format!("voiceclear-trim-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("ramp.wav");
    let spec = hound::WavSpec { channels: 1, sample_rate: 48000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(&file, spec).unwrap();
    // Three seconds: quiet, loud, quiet.
    for i in 0..144_000 {
        let loud = if (48_000..96_000).contains(&i) { 8000.0 } else { 800.0 };
        w.write_sample((loud * (i as f32 * 0.05).sin()) as i16).unwrap();
    }
    w.finalize().unwrap();

    let all = sounds::open(&file).unwrap();
    assert_eq!(sounds::length(&file).unwrap(), all.len());
    assert_eq!(sounds::open_part(&file, 0.0, None).unwrap(), all);

    let part = sounds::open_part(&file, 1.0, Some(1.5)).unwrap();
    assert_eq!(part.len(), 24_000);
    assert_eq!(part[240..23_760], all[48_240..71_760], "the middle is untouched");
    assert_eq!((part[0], part[23_999]), (0, 0), "the edges are silent");

    // Past the end, the wrong way round or nonsense: never silence, never a crash.
    assert_eq!(sounds::open_part(&file, 2.0, Some(99.0)).unwrap().len(), all.len() - 96_000);
    for (a, b) in [(50.0, None), (2.0, Some(1.0)), (f32::NAN, Some(f32::NAN)), (1.0, Some(1.0))] {
        assert_eq!(sounds::open_part(&file, a, b).unwrap(), all, "{a} to {b:?}");
    }

    assert_eq!(sounds::shape(&file, 0, usize::MAX, 30).unwrap(), sounds::shape(&file, 0, all.len(), 30).unwrap());
    assert!(sounds::shape(&file, 48_000, 96_000, 10).unwrap().iter().all(|v| *v > 0.1));
    assert!(sounds::shape(&file, 999_999, 5, 10).unwrap().is_empty());
    let shape = sounds::shape(&file, 0, all.len(), 30).unwrap();
    assert_eq!(shape.len(), 30);
    assert!(shape[15] > 8.0 * shape[5] && shape[15] > 8.0 * shape[25], "{shape:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}
