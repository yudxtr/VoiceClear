//! Prints a hash of the exact output of every preset, to show that a change left the sound alone.
//! `fingerprint <noisy.wav> [sound files to time...]`

use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

use voiceclear_engine::{chain::Chain, presets, sounds, HOP, SAMPLE_RATE};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut r = hound::WavReader::open(&args[0]).unwrap();
    let x: Vec<f32> = r.samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0).collect();
    for p in presets::all() {
        let mut chain = Chain::new(&p.settings).unwrap();
        let mut hash = DefaultHasher::new();
        for f in x[..4 * SAMPLE_RATE].chunks_exact(HOP) {
            let mut f = f.to_vec();
            chain.process(&mut f, &[0.0; HOP]).unwrap();
            f.iter().for_each(|v| v.to_bits().hash(&mut hash));
        }
        println!("{:<16} {:016x}", p.name, hash.finish());
    }
    for a in &args[1..] {
        let t = Instant::now();
        let n = sounds::load(a.as_ref()).unwrap().len();
        println!("loaded {:.1} s in {:.0} ms", n as f32 / SAMPLE_RATE as f32, t.elapsed().as_secs_f32() * 1000.0);
    }
}
