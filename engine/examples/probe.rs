//! Checks the real signal path: microphone -> engine -> virtual cable -> what other apps record.
//!
//!     cargo run --release -p voiceclear-engine --example probe            # list devices
//!     cargo run --release -p voiceclear-engine --example probe -- <mic> <output> <recorder> [play-into]
//!
//! Device arguments match any part of a name. With `play-into`, recordings from `testdata`
//! are played into that device, so a second virtual cable can stand in for a microphone.
//! Audio is only held in memory; nothing is saved.

use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::Duration;

use anyhow::{Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use voiceclear_engine::engine::{list_devices, Engine, Status};
use voiceclear_engine::settings::Settings;

fn pick(names: &[String], part: &str) -> Result<String> {
    let part = part.to_lowercase();
    names.iter().find(|n| n.to_lowercase().contains(&part)).cloned().with_context(|| format!("no device matches {part}"))
}

fn wav(name: &str) -> Vec<f32> {
    let path = format!("{}/../testdata/{name}", env!("CARGO_MANIFEST_DIR"));
    let mut r = hound::WavReader::open(path).unwrap();
    r.samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0).collect()
}

fn db(x: &[f32]) -> f32 {
    10.0 * (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).max(1e-10).log10()
}

type Tape = Arc<Mutex<Vec<f32>>>;

/// Records for `secs` and returns only what arrived in that time.
fn listen(tape: &Tape, secs: f32) -> Vec<f32> {
    tape.lock().unwrap().clear();
    sleep(Duration::from_secs_f32(secs));
    std::mem::take(&mut *tape.lock().unwrap())
}

/// Longest run of exact zeros. Real audio has none; a dropout shows up as one.
fn longest_gap(x: &[f32]) -> usize {
    x.split(|v| *v != 0.0).map(<[f32]>::len).max().unwrap_or(0)
}

fn main() -> Result<()> {
    let devices = list_devices()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 3 {
        println!("{devices:#?}");
        return Ok(());
    }
    let host = cpal::default_host();
    let recorder_name = pick(&devices.inputs, &args[2])?;
    let recorder = host.input_devices()?.find(|d| d.name().is_ok_and(|n| n == recorder_name)).context("recorder")?;
    let config = recorder.default_input_config()?;
    let ch = config.channels() as usize;
    println!("recorder: {recorder_name} {config:?}");
    let tape = Tape::default();
    let t = tape.clone();
    let recording = recorder.build_input_stream(
        &config.config(),
        move |d: &[f32], _: &_| t.lock().unwrap().extend(d.chunks_exact(ch).map(|f| f[0])),
        |e| eprintln!("recorder: {e}"),
        None,
    )?;
    recording.play()?;

    let mut s = Settings {
        input_device: Some(pick(&devices.inputs, &args[0])?),
        output_device: Some(pick(&devices.outputs, &args[1])?),
        ..Default::default()
    };
    // Only noise removal, so the numbers are easy to read.
    s.noise.strength = 100.0;
    s.low_cut.enabled = false;
    s.compressor.enabled = false;
    if args.len() < 4 {
        // A quiet room barely exercises the model; make it loud enough to matter.
        s.input_gain_db = 20.0;
    }
    println!("engine: {:?} -> {:?}", s.input_device, s.output_device);
    let engine = Engine::start(s.clone());
    for _ in 0..100 {
        if engine.status() != Status::Starting {
            break;
        }
        sleep(Duration::from_millis(50));
    }
    println!("status: {:?}", engine.status());

    let next: Arc<Mutex<(Vec<f32>, usize)>> = Arc::default();
    let _playing = match args.get(3) {
        Some(part) => {
            let name = pick(&devices.outputs, part)?;
            let d = host.output_devices()?.find(|d| d.name().is_ok_and(|n| n == name)).context("player")?;
            let c = d.default_output_config()?;
            println!("player: {name} {c:?}");
            assert_eq!(c.sample_rate().0, 48_000, "test recordings are 48 kHz");
            let (n, pch) = (next.clone(), c.channels() as usize);
            let stream = d.build_output_stream(
                &c.config(),
                move |out: &mut [f32], _: &_| {
                    let mut g = n.lock().unwrap();
                    for f in out.chunks_exact_mut(pch) {
                        let v = if g.0.is_empty() { 0.0 } else { g.0[g.1 % g.0.len()] };
                        g.1 += 1;
                        f.fill(v);
                    }
                },
                |e| eprintln!("player: {e}"),
                None,
            )?;
            stream.play()?;
            Some(stream)
        }
        None => None,
    };

    let sources: &[(&str, &str)] = if args.len() > 3 {
        &[("speech", "clean_freesound_33711.wav"), ("noise", "noise_freesound_573577.wav")]
    } else {
        &[("room", "")]
    };
    for (label, file) in sources {
        if !file.is_empty() {
            *next.lock().unwrap() = (wav(file), 0);
        }
        for on in [false, true] {
            s.noise.enabled = on;
            engine.update(s.clone());
            sleep(Duration::from_millis(1200));
            let x = listen(&tape, 5.0);
            println!(
                "{label:<7} noise removal {:<3}: {:>6.1} dB at the virtual mic, longest gap {} samples",
                if on { "on" } else { "off" },
                db(&x),
                longest_gap(&x)
            );
        }
    }
    let e = engine.snapshot();
    println!("load {:.0}%, delay {:.0} ms, dropouts {}, {:?}", e.load * 100.0, e.latency_ms, e.dropouts, e.status);
    Ok(())
}
