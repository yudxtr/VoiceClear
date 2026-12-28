//! Echo removal in a simulated room. Run with `--release`.

use voiceclear_engine::dsp::{Biquad, Coefs};
use voiceclear_engine::echo::EchoCanceller;
use voiceclear_engine::resample::Resampler;
use voiceclear_engine::{HOP, SAMPLE_RATE};

fn speech() -> Vec<f32> {
    let path = format!("{}/../testdata/clean_freesound_33711.wav", env!("CARGO_MANIFEST_DIR"));
    let mut r = hound::WavReader::open(path).unwrap();
    r.samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0).collect()
}

/// Someone else: the same speaker with a lower voice, saying something different at any moment.
fn caller(seconds: usize) -> Vec<f32> {
    let mut x = Vec::new();
    Resampler::new(48_000, 60_000).process(&speech(), &mut x);
    x.iter().copied().cycle().skip(3 * SAMPLE_RATE).take(seconds * SAMPLE_RATE).collect()
}

struct Room {
    /// Delay from the speakers to the microphone.
    delay_ms: f32,
    /// Echo level compared with what the speakers play.
    level: f32,
    /// How hard the small speakers distort.
    distort: f32,
}

/// What the microphone hears of `far`: delay, reverberation, speaker colour and distortion.
fn echo(far: &[f32], room: &Room) -> Vec<f32> {
    let mut seed = 1u32;
    let mut noise = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as f32 / u32::MAX as f32 * 2.0 - 1.0
    };
    let start = (room.delay_ms * 48.0) as usize;
    // Sparse reflections that fade by 60 dB over 250 ms.
    let taps: Vec<(usize, f32)> = std::iter::once((start, 1.0))
        .chain((0..260).map(|i| {
            let t = (i * 41 + 60) as f32 / 48_000.0;
            (start + i * 41 + 60, 0.35 * noise() * 10f32.powf(-3.0 * t / 0.25))
        }))
        .collect();
    let (mut hp, mut lp) = (Biquad::new(Coefs::high_pass(250.0, 0.7)), Biquad::new(Coefs::low_pass(9000.0, 0.7)));
    let speaker: Vec<f32> = far
        .iter()
        .map(|v| {
            let v = lp.tick(hp.tick(*v));
            if room.distort > 0.0 { (v * room.distort).tanh() / room.distort } else { v }
        })
        .collect();
    (0..far.len())
        .map(|i| room.level * taps.iter().filter(|t| t.0 <= i).map(|(d, g)| speaker[i - d] * g).sum::<f32>())
        .collect()
}

fn run(c: &mut EchoCanceller, mic: &[f32], far: &[f32]) -> Vec<f32> {
    let mut out = Vec::with_capacity(mic.len());
    for (m, f) in mic.chunks_exact(HOP).zip(far.chunks_exact(HOP)) {
        let mut m = m.to_vec();
        c.process(&mut m, f);
        out.extend(m);
    }
    out
}

fn db(x: &[f32]) -> f32 {
    10.0 * (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).max(1e-12).log10()
}

/// How well `y` still is `x`, as signal against everything that differs, in dB.
fn faithful(x: &[f32], y: &[f32]) -> f32 {
    let g = x.iter().zip(y).map(|(a, b)| a * b).sum::<f32>() / x.iter().map(|a| a * a).sum::<f32>();
    let diff: Vec<f32> = x.iter().zip(y).map(|(a, b)| b - a * g).collect();
    let kept: Vec<f32> = x.iter().map(|a| a * g).collect();
    db(&kept) - db(&diff)
}

#[test]
fn removes_the_caller_and_keeps_the_user() {
    let far = caller(24);
    for (name, room) in [
        ("good speakers", Room { delay_ms: 28.0, level: 0.3, distort: 0.0 }),
        ("laptop", Room { delay_ms: 45.0, level: 0.6, distort: 3.0 }),
        ("bluetooth", Room { delay_ms: 150.0, level: 0.3, distort: 1.0 }),
    ] {
        let echo = echo(&far, &room);
        // The user is quiet for 12 seconds, then talks over the caller.
        let talk = 12 * SAMPLE_RATE;
        let voice: Vec<f32> = speech().iter().copied().cycle().take(far.len()).collect();
        let mic: Vec<f32> = (0..far.len()).map(|i| echo[i] + if i >= talk { voice[i] } else { 0.0 }).collect();
        let mut c = EchoCanceller::new();
        let out = run(&mut c, &mic, &far);

        let sec = |x: &[f32], a: f32, b: f32| db(&x[(a * 48_000.0) as usize..(b * 48_000.0) as usize]);
        let first = sec(&echo, 1.0, 3.0) - sec(&out, 1.0, 3.0);
        let settled = sec(&echo, 6.0, 12.0) - sec(&out, 6.0, 12.0);
        // Compare with the user's voice alone, allowing for the 10 ms delay.
        let from = talk + SAMPLE_RATE;
        let (clean, dirty, cleaned) = (&voice[from..], &mic[from..], &out[from + HOP..]);
        let n = cleaned.len();
        let (was, now) = (faithful(&clean[..n], &dirty[..n]), faithful(&clean[..n], cleaned));
        let level = db(cleaned) - db(&clean[..n]);
        println!("{name}: echo down {first:.1} dB after 1 s, {settled:.1} dB later; voice clarity {was:.1} -> {now:.1} dB, level {level:+.1} dB");
        assert!(first > 15.0 && settled > 30.0, "{name}");
        assert!(now > was + 3.0 && now > 7.0, "{name}");
        assert!(level.abs() < 2.0, "{name}");
    }
}

#[test]
fn learns_again_when_the_room_changes() {
    let far = caller(24);
    let half = far.len() / 2;
    let mut mic = echo(&far, &Room { delay_ms: 30.0, level: 0.4, distort: 1.0 });
    let moved = echo(&far, &Room { delay_ms: 70.0, level: 0.3, distort: 1.0 });
    mic[half..].copy_from_slice(&moved[half..]);
    let out = run(&mut EchoCanceller::new(), &mic, &far);
    let end = 20 * SAMPLE_RATE;
    let cut = db(&mic[end..]) - db(&out[end..]);
    println!("8 s after the change: {cut:.1} dB");
    assert!(cut > 25.0);
}

#[test]
fn music_playing_that_the_mic_cannot_hear_leaves_the_voice_alone() {
    // Headphones: the speakers play, the microphone hears only the user.
    let voice = speech();
    let far = caller(voice.len() / SAMPLE_RATE + 1);
    let out = run(&mut EchoCanceller::new(), &voice, &far);
    let q = faithful(&voice[SAMPLE_RATE..out.len() - HOP], &out[SAMPLE_RATE + HOP..]);
    let level = db(&out[SAMPLE_RATE..]) - db(&voice[SAMPLE_RATE..]);
    println!("clarity {q:.1} dB, level {level:+.2} dB");
    assert!(q > 12.0 && level.abs() < 1.0);
}

/// Takes well under the 10 ms that each frame lasts.
#[test]
fn is_fast_enough() {
    let far = caller(10);
    let mic = echo(&far[..SAMPLE_RATE * 10], &Room { delay_ms: 30.0, level: 0.3, distort: 0.0 });
    let t = std::time::Instant::now();
    run(&mut EchoCanceller::new(), &mic, &far);
    let ms = t.elapsed().as_secs_f32() * 1000.0 / 1000.0;
    println!("{ms:.2} ms per frame");
    if !cfg!(debug_assertions) {
        assert!(ms < 2.0);
    }
}
