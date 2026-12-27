//! Runs a recording through presets and saves the results, for demos and listening tests.
//! `render <in.wav> <out folder> <start second> <seconds> <preset>...`
//!
//! Input must be 48 kHz mono, 16-bit. Also writes `input.wav`, the untouched part of the recording.

use voiceclear_engine::{chain::Chain, presets, HOP, SAMPLE_RATE};

fn save(path: &std::path::Path, x: &[f32]) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE as u32,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    for v in x {
        w.write_sample((v.clamp(-1.0, 1.0) * 32767.0) as i16).unwrap();
    }
    w.finalize().unwrap();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = std::path::Path::new(&args[1]);
    let seconds = |s: &str| (s.parse::<f32>().unwrap() * SAMPLE_RATE as f32) as usize;
    let (start, len) = (seconds(&args[2]), seconds(&args[3]));
    let mut r = hound::WavReader::open(&args[0]).unwrap();
    let mut x: Vec<f32> = r.samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0).collect();
    let end = (start + len).min(x.len());
    save(&out.join("input.wav"), &x[start..end]);
    // The model answers three frames late; run past the end and cut the delay off, so files line up.
    let delay = 3 * HOP;
    x.resize(x.len().div_ceil(HOP) * HOP + delay, 0.0);
    for p in presets::all().iter().filter(|p| args[4..].iter().any(|a| a == p.name)) {
        let mut chain = Chain::new(&p.settings).unwrap();
        let mut y = x.clone();
        for f in y.chunks_exact_mut(HOP) {
            chain.process(f, &[0.0; HOP]).unwrap();
        }
        let name = p.name.to_lowercase().replace(' ', "-");
        save(&out.join(format!("{name}.wav")), &y[start + delay..end + delay]);
        println!("{name}");
    }
}
