//! Measures what each built-in preset does to recorded speech. Run with `--release`.

use realfft::RealFftPlanner;
use voiceclear_engine::chain::Chain;
use voiceclear_engine::presets;
use voiceclear_engine::settings::Settings;
use voiceclear_engine::{HOP, SAMPLE_RATE};

const EDGES: [f32; 8] = [60.0, 120.0, 250.0, 500.0, 1000.0, 2000.0, 5000.0, 12000.0];

/// Speech from the test recording. `thin` imitates a laptop mic that picks up little bass.
fn speech(thin: bool) -> Vec<f32> {
    let path = format!("{}/../testdata/clean_freesound_33711.wav", env!("CARGO_MANIFEST_DIR"));
    let mut r = hound::WavReader::open(path).unwrap();
    let mut x: Vec<f32> = r.samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0).collect();
    x.truncate(SAMPLE_RATE * 8);
    if thin {
        use voiceclear_engine::dsp::{Biquad, Coefs};
        let mut f = Biquad::new(Coefs::high_pass(280.0, 0.7));
        x.iter_mut().for_each(|v| *v = f.tick(*v));
    }
    let mut s = Settings::default();
    s.noise.strength = 100.0;
    s.low_cut.enabled = false;
    s.compressor.enabled = false;
    let mut chain = Chain::new(&s).unwrap();
    for f in x.chunks_exact_mut(HOP) {
        chain.process(f, &[0.0; HOP]).unwrap();
    }
    x
}

struct Heard {
    /// Average level while speaking, in dB.
    level: f32,
    peak: f32,
    /// Level of each band between `EDGES`, in dB.
    bands: [f32; 7],
}

fn measure(x: &[f32]) -> Heard {
    const N: usize = 4096;
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(N);
    let mut bands = [0.0f32; 7];
    let (mut power, mut count) = (0.0f32, 0);
    let mut out = fft.make_output_vec();
    for b in x[SAMPLE_RATE / 2..].chunks_exact(N) {
        let e = b.iter().map(|v| v * v).sum::<f32>() / N as f32;
        if e < 1e-5 {
            continue;
        }
        power += e;
        count += 1;
        let mut w: Vec<f32> = b.iter().enumerate()
            .map(|(i, v)| v * (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos())).collect();
        fft.process(&mut w, &mut out).unwrap();
        for (k, c) in out.iter().enumerate() {
            let f = k as f32 * SAMPLE_RATE as f32 / N as f32;
            if let Some(i) = EDGES.windows(2).position(|e| f >= e[0] && f < e[1]) {
                bands[i] += c.norm_sqr();
            }
        }
    }
    let db = |p: f32| 10.0 * (p / count.max(1) as f32).max(1e-9).log10();
    Heard { level: db(power), peak: x.iter().fold(0.0, |m, v| m.max(v.abs())), bands: bands.map(db) }
}

fn hear(name: &str, x: &[f32]) -> Heard {
    let p = presets::all().into_iter().find(|p| p.name == name).unwrap();
    // `x` has been through noise removal once already; repeating it for every preset is slow.
    let mut chain = Chain::without_noise_removal(&p.settings);
    let mut y = x.to_vec();
    for f in y.chunks_exact_mut(HOP) {
        chain.process(f, &[0.0; HOP]).unwrap();
    }
    measure(&y)
}

/// Bass (60-250 Hz) compared with the middle of the voice (500-2000 Hz).
fn fullness(h: &Heard) -> f32 {
    h.bands[0].max(h.bands[1]) - h.bands[3].max(h.bands[4])
}

fn check(thin: bool) {
    let x = speech(thin);
    println!("{} mic      level  peak | 60-120 -250 -500 -1k -2k -5k -12k | fullness", if thin { "thin" } else { "full" });
    let mut results = Vec::new();
    for p in presets::all() {
        let h = hear(p.name, &x);
        println!("{:<15} {:6.1} {:5.2} | {} | {:5.1}", p.name, h.level, h.peak,
            h.bands.map(|b| format!("{b:5.0}")).join(" "), fullness(&h));
        results.push((p, h));
    }
    let of = |n: &str| &results.iter().find(|(p, _)| p.name == n).unwrap().1;
    let natural = of("Natural");
    for n in ["Deep voice", "Deep & smooth"] {
        let gain = fullness(of(n)) - fullness(natural);
        assert!(gain > 6.0, "{n} is only {gain:.1} dB fuller");
    }
    for (p, h) in &results {
        assert!(h.peak <= 0.8914, "{} is too loud", p.name);
        if p.group == "Voice" {
            // Presets should sound different, not just louder.
            assert!((h.level - natural.level).abs() < 2.5, "{}: {:.1} vs {:.1} dB", p.name, h.level, natural.level);
        }
    }
}

#[test]
fn presets_on_a_full_microphone() {
    check(false);
}

#[test]
fn presets_on_a_thin_microphone() {
    check(true);
}
