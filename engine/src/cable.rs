//! Checks that VB-CABLE works: plays a faint hiss into it and listens for that hiss at the other end.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use realfft::RealFftPlanner;
use serde::Serialize;

use crate::engine::{is_input, is_output, open_input, open_playback};
use crate::resample::Resampler;

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", tag = "result", content = "message")]
pub enum Check {
    Working,
    /// Windows does not list both ends of the cable.
    Missing,
    /// Both ends open, but the sound does not arrive.
    Silent,
    /// Windows does not let apps use microphones.
    Blocked,
    Failed(String),
}

/// The end that VoiceClear plays into. Windows calls it "CABLE Input" or "Speakers".
fn is_playback(name: &str) -> bool {
    name.starts_with("CABLE Input") || (name.contains("(VB-Audio Virtual Cable)") && !name.starts_with("CABLE In 16"))
}

/// The end that other apps use as a microphone.
fn is_microphone(name: &str) -> bool {
    name.starts_with("CABLE Output") || name.contains("(VB-Audio Virtual Cable)")
}

/// Takes up to six seconds, but only if the cable does not work.
pub fn check() -> Check {
    let mut last = Check::Silent;
    // A call or a device that is still waking up can spoil one try.
    for _ in 0..3 {
        last = match listen() {
            Ok(Check::Silent) => Check::Silent,
            Ok(sure) => return sure,
            Err(e) => {
                let text = format!("{e:#}");
                // "Access denied", as Windows and Rust write it.
                if text.contains("0x80070005") || text.contains("-2147024891") {
                    return Check::Blocked;
                }
                Check::Failed(text)
            }
        };
    }
    last
}

/// One second of hiss, too faint to disturb a call. It is different from any other sound, so it
/// is recognised even below a voice.
fn hiss(rate: u32) -> Vec<f32> {
    let mut rng = 0x9E37_79B9u32;
    (0..rate)
        .map(|_| {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            (rng as f32 / u32::MAX as f32 - 0.5) * 0.05
        })
        .collect()
}

fn listen() -> Result<Check> {
    let host = cpal::default_host();
    let (mut playback, mut microphone) = (None, None);
    for d in host.devices()? {
        let Ok(name) = d.name() else { continue };
        if playback.is_none() && is_playback(&name) && is_output(&d) {
            playback = Some(d);
        } else if microphone.is_none() && is_microphone(&name) && is_input(&d) {
            microphone = Some(d);
        }
    }
    let (Some(playback), Some(microphone)) = (playback, microphone) else { return Ok(Check::Missing) };

    let fault = Arc::new(Mutex::new(None));
    let config = microphone.default_input_config()?;
    let (ear, mut capture) = open_input(&microphone, config, "CABLE Output", None, None, &fault)?;
    let (mouth, mut tx, flow, rate) = open_playback(&playback, &fault)?;
    ear.play()?;
    mouth.play()?;

    let probe = hiss(rate);
    let (mut sent, mut heard) = (0, Vec::new());
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(1900) {
        while sent < probe.len() && tx.push(probe[sent]).is_ok() {
            sent += 1;
        }
        // Give the other end a moment to start listening.
        if sent > 0 && start.elapsed() > Duration::from_millis(250) {
            flow.flowing.store(true, Relaxed);
        }
        while let Ok(v) = capture.samples.pop() {
            heard.push(v);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if capture.rate != rate {
        let mut same_rate = Vec::new();
        Resampler::new(capture.rate, rate).process(&heard, &mut same_rate);
        heard = same_rate;
    }
    // Any other sound stays below 0.03.
    Ok(if likeness(&probe, &heard) > 0.05 { Check::Working } else { Check::Silent })
}

/// How well `probe` matches the best place in `heard`, 0..=1.
fn likeness(probe: &[f32], heard: &[f32]) -> f32 {
    if probe.is_empty() || heard.len() < probe.len() {
        return 0.0;
    }
    let n = (probe.len() + heard.len()).next_power_of_two();
    let mut planner = RealFftPlanner::<f32>::new();
    let (forward, back) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
    let spectrum = |x: &[f32]| {
        let mut padded = x.to_vec();
        padded.resize(n, 0.0);
        let mut out = forward.make_output_vec();
        forward.process(&mut padded, &mut out).expect("sizes match");
        out
    };
    let mut product: Vec<_> = spectrum(heard).iter().zip(spectrum(probe)).map(|(h, p)| h * p.conj()).collect();
    // The first and last are real for real sound, apart from rounding.
    for end in [0, n / 2] {
        product[end].im = 0.0;
    }
    let mut match_at = back.make_output_vec();
    back.process(&mut product, &mut match_at).expect("sizes match");

    let energy = |x: &[f32]| x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>();
    let own = energy(probe);
    let mut around = energy(&heard[..probe.len()]);
    let mut best = 0.0f64;
    for lag in 0..=heard.len() - probe.len() {
        if around > 1e-9 {
            best = best.max((match_at[lag] as f64 / n as f64).abs() / (own * around).sqrt());
        }
        if let Some(next) = heard.get(lag + probe.len()) {
            around += (*next as f64).powi(2) - (heard[lag] as f64).powi(2);
        }
    }
    best as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_hiss_under_a_loud_voice_only_if_it_is_there() {
        let probe = hiss(48_000);
        let file = format!("{}/../testdata/clean_freesound_33711.wav", env!("CARGO_MANIFEST_DIR"));
        let voice: Vec<f32> = hound::WavReader::open(file).unwrap().samples::<i16>()
            .skip(70_000).take(90_000).map(|s| s.unwrap() as f32 / 32768.0).collect();
        let loudest = voice.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let voice: Vec<f32> = voice.iter().map(|v| v / loudest * 0.7).collect();
        let mut both = voice.clone();
        both[17_123..].iter_mut().zip(&probe).for_each(|(v, p)| *v += p);
        let (with, without) = (likeness(&probe, &both), likeness(&probe, &voice));
        println!("with the hiss {with:.3}, without {without:.3}");
        assert!(with > 0.05 && without < 0.03);
        assert_eq!(likeness(&probe, &vec![0.0; 90_000]), 0.0);
        assert_eq!(likeness(&probe, &[]), 0.0);

        // Quieter, as if the cable's volume were turned down, and with nothing else playing.
        let mut quiet = vec![0.0; 90_000];
        quiet[900..].iter_mut().zip(&probe).for_each(|(v, p)| *v = p * 0.01);
        assert!(likeness(&probe, &quiet) > 0.9);
    }

    #[test]
    fn knows_both_ends_by_name() {
        assert!(is_playback("CABLE Input (VB-Audio Virtual Cable)") && is_playback("Speakers (VB-Audio Virtual Cable)"));
        assert!(!is_playback("CABLE In 16ch (VB-Audio Virtual Cable)") && !is_playback("Speakers (Realtek(R) Audio)"));
        assert!(is_microphone("CABLE Output (VB-Audio Virtual Cable)") && !is_microphone("Microphone Array"));
    }

    /// Needs VB-CABLE: `cargo test -p voiceclear-engine -- --ignored real_cable`
    #[test]
    #[ignore]
    fn real_cable_works() {
        let start = Instant::now();
        assert_eq!(check(), Check::Working);
        println!("took {:.1} s", start.elapsed().as_secs_f32());
    }
}
