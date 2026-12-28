//! Saving a clip as a file. Run with `--release`.

use voiceclear_engine::chain::Chain;
use voiceclear_engine::settings::EffectKind;
use voiceclear_engine::{export, presets, sounds, HOP, SAMPLE_RATE};

fn clip(name: &str) -> Vec<f32> {
    let mut r = hound::WavReader::open(format!("{}/../testdata/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    r.samples::<i16>().take(6 * SAMPLE_RATE + 123).map(|s| s.unwrap() as f32 / 32768.0).collect()
}

fn db(x: &[f32]) -> f32 {
    10.0 * (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).max(1e-12).log10()
}

/// How far `y` is from `x`, relative to `x`, in dB.
fn difference(x: &[f32], y: &[f32]) -> f32 {
    db(&x.iter().zip(y).map(|(a, b)| a - b).collect::<Vec<_>>()) - db(x)
}

/// "Play with filters" repeats the clip through the live chain; the file must sound the same.
#[test]
fn the_file_sounds_like_the_preview() {
    let x = clip("noisy_snr0.wav");
    let whole = x.len() / HOP * HOP;
    for name in ["Natural", "Radio host"] {
        let mut s = presets::all().into_iter().find(|p| p.name == name).unwrap().settings;
        s.output_gain_db = -3.0;
        let mut live = Chain::new(&s).unwrap();
        live.set_previewing(true);
        let mut heard = Vec::new();
        for _ in 0..3 {
            heard = x[..whole].to_vec();
            for f in heard.chunks_exact_mut(HOP) {
                live.process(f, &[0.0; HOP]).unwrap();
            }
        }
        // Being muted must not make a silent file.
        s.muted = true;
        let y = export::voice(&s, &x).unwrap();
        assert_eq!(y.len(), x.len());
        // The preview is 30 ms late, and the file is not.
        let (heard, y) = (&heard[3 * HOP + SAMPLE_RATE / 2..], &y[SAMPLE_RATE / 2..whole - 3 * HOP]);
        let d = difference(heard, y);
        println!("{name}: preview {:.1} dB, file {:.1} dB, difference {d:.1} dB", db(heard), db(y));
        assert!(d < -20.0 && db(y) > -40.0, "{name}: {d}");
    }
}

#[test]
fn the_start_is_clean_and_a_hall_rings_out() {
    let x = clip("clean_freesound_33711.wav");
    let mut s = presets::natural();
    s.effect.kind = EffectKind::Hall;
    s.effect.amount = 80.0;
    // Silence first: nothing from getting used to the clip may be heard there.
    let quiet = [vec![0.0; SAMPLE_RATE], x.clone()].concat();
    let y = export::voice(&s, &quiet).unwrap();
    assert!(db(&y[..SAMPLE_RATE * 9 / 10]) < -60.0, "{}", db(&y[..SAMPLE_RATE * 9 / 10]));
    assert_eq!(y.len(), quiet.len() + SAMPLE_RATE * 3 / 2);
    assert!(y[0] == 0.0 && y[y.len() - 1] == 0.0);
    let tail = &y[quiet.len()..];
    assert!(db(&tail[..4800]) > db(&tail[tail.len() - 4800..]) + 15.0);
    // Without noise removal there is no delay to take out, and short clips work too.
    s.noise.enabled = false;
    s.effect.kind = EffectKind::None;
    assert_eq!(export::voice(&s, &x[..100]).unwrap().len(), 100);
}

#[test]
fn other_programs_can_read_the_file() {
    let x: Vec<f32> = (0..SAMPLE_RATE).map(|i| (i as f32 * 0.05).sin() * 1.2).collect();
    let file = std::env::temp_dir().join(format!("voiceclear-export-{}.wav", std::process::id()));
    std::fs::write(&file, export::wav(&x)).unwrap();
    let mut r = hound::WavReader::open(&file).unwrap();
    let spec = r.spec();
    assert_eq!((spec.channels, spec.sample_rate, spec.bits_per_sample), (1, 48_000, 16));
    let back: Vec<i16> = r.samples::<i16>().map(|s| s.unwrap()).collect();
    assert_eq!(back.len(), x.len());
    assert!(back.iter().zip(&x).all(|(b, a)| (*b as f32 / 32767.0 - a.clamp(-1.0, 1.0)).abs() < 1e-4));
    let played = sounds::load(&file).map(|s| s.len());
    std::fs::remove_file(&file).unwrap();
    assert!(played.unwrap() >= SAMPLE_RATE);
}
