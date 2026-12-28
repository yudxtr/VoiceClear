//! Checks on real devices that echo removal hears the speakers in time with the microphone.
//!
//!     cargo run --release -p voiceclear-engine --example echo_probe
//!
//! Plays noise far below what anyone can hear (-90 dB) to the default speakers, with a pause in
//! the middle, and keeps the virtual mic muted. "Spare" must stay above zero while it plays: it
//! is how much speaker sound had already arrived when a microphone frame needed it.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;

use anyhow::{Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use voiceclear_engine::engine::{list_devices, Engine, Status};
use voiceclear_engine::settings::Settings;

struct Print;
impl log::Log for Print {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.target().starts_with("voiceclear")
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            println!("  {}", r.args());
        }
    }
    fn flush(&self) {}
}

fn main() -> Result<()> {
    let _ = log::set_logger(&Print);
    log::set_max_level(log::LevelFilter::Debug);
    let devices = list_devices()?;
    let find = |v: &[String], part: &str| v.iter().find(|n| n.contains(part)).cloned();
    let mut s = Settings {
        input_device: devices.inputs.iter().find(|n| !n.contains("CABLE")).cloned(),
        output_device: find(&devices.outputs, "CABLE Input"),
        muted: true,
        ..Default::default()
    };
    s.echo.enabled = true;
    println!("{:?} with speakers {:?}", s.input_device, devices.default_output);

    let speakers = cpal::default_host().default_output_device().context("speakers")?;
    let config = speakers.default_output_config()?;
    let mut seed = 1u32;
    let stream = speakers.build_output_stream(
        &config.config(),
        move |out: &mut [f32], _: &_| {
            for v in out {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                *v = (seed as f32 / u32::MAX as f32 - 0.5) * 6e-5;
            }
        },
        |e| eprintln!("speakers: {e}"),
        None,
    )?;
    stream.play()?;

    let engine = Engine::start(s.clone());
    while engine.status() == Status::Starting {
        sleep(Duration::from_millis(50));
    }
    println!("{:?}", engine.status());
    sleep(Duration::from_secs(6));
    println!("paused");
    drop(stream);
    sleep(Duration::from_secs(4));
    let e = engine.snapshot();
    println!("load {:.1}%, delay {:.0} ms, dropouts {}, problem {:?}", e.load * 100.0, e.latency_ms, e.dropouts, e.echo_problem);

    s.echo.device = s.output_device.clone();
    engine.update(s);
    let done = Arc::new(AtomicBool::new(false));
    for _ in 0..40 {
        if engine.snapshot().echo_problem.is_some() {
            done.store(true, Relaxed);
            break;
        }
        sleep(Duration::from_millis(50));
    }
    let e = engine.snapshot();
    println!("listening to the virtual mic: {:?}, {:?}", e.status, e.echo_problem);
    assert!(done.load(Relaxed));
    Ok(())
}
