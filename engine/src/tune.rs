//! "Tune to my voice": measures a recording and builds presets that fit the speaker and mic.

use anyhow::{bail, Result};
use realfft::RealFftPlanner;
use serde::Serialize;

use crate::chain::Chain;
use crate::denoise::Denoiser;
use crate::dsp::{Biquad, Coefs};
use crate::settings::*;
use crate::{HOP, SAMPLE_RATE};

const N: usize = 4096;
/// Enough speech for a stable average; longer recordings only take more time.
const MAX_SECONDS: usize = 12;
/// Speech level the filters are designed around, and the level presets should come out at.
const INPUT_LEVEL_DB: f32 = -24.0;
const OUTPUT_LEVEL_DB: f32 = -21.0;

/// Average speech spectrum across many speakers and languages, in dB per third octave
/// (Byrne et al., 1994). Only the shape matters here.
const SPEECH: [(f32, f32); 21] = [
    (100.0, 54.4), (125.0, 57.7), (160.0, 56.8), (200.0, 60.2), (250.0, 60.3), (315.0, 59.0),
    (400.0, 62.1), (500.0, 62.1), (630.0, 60.5), (800.0, 56.8), (1000.0, 53.7), (1250.0, 53.0),
    (1600.0, 52.0), (2000.0, 48.7), (2500.0, 48.1), (3150.0, 46.8), (4000.0, 45.6), (5000.0, 44.5),
    (6300.0, 44.3), (8000.0, 43.7), (10000.0, 43.4),
];

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TunedPreset {
    pub name: &'static str,
    pub settings: Settings,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Tuned {
    pub presets: Vec<TunedPreset>,
    pub input_gain_db: f32,
    pub pitch_hz: Option<f32>,
    /// What was found, in plain words.
    pub notes: Vec<String>,
}

/// How recorded speech looks on average.
#[derive(Clone, Debug)]
pub struct Profile {
    pub level_db: f32,
    pub noise_db: f32,
    pub pitch_hz: Option<f32>,
    pub speech_seconds: f32,
    /// Third-octave levels at the frequencies of [`SPEECH`].
    pub bands: [f32; 21],
    /// How much of the sharpest moments is "s" sound, 0..=1.
    pub sibilance: f32,
    /// Difference between loud and quiet speech.
    pub swing_db: f32,
}

fn power(x: &[f32]) -> f32 {
    x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32
}

fn to_db(p: f32) -> f32 {
    10.0 * p.max(1e-10).log10()
}

fn percentile(v: &mut [f32], p: f32) -> f32 {
    v.sort_by(f32::total_cmp);
    v.get(((v.len() as f32 - 1.0) * p) as usize).copied().unwrap_or(0.0)
}

fn denoised(raw: &[f32]) -> Result<Vec<f32>> {
    let mut d = Denoiser::new()?;
    d.set_strength(100.0);
    let mut x = raw.to_vec();
    // Room to flush the model's 30 ms delay, which is removed again below.
    x.resize(raw.len().div_ceil(HOP) * HOP + 3 * HOP, 0.0);
    for f in x.chunks_exact_mut(HOP) {
        d.process(f, true)?;
    }
    x.drain(..3 * HOP);
    x.truncate(raw.len());
    Ok(x)
}

/// `raw` is what the microphone heard, `clean` the same recording without noise.
pub fn profile(raw: &[f32], clean: &[f32]) -> Result<Profile> {
    // The model needs a moment to settle.
    let skip = (SAMPLE_RATE / 10).min(clean.len());
    let (raw, clean) = (&raw[skip..], &clean[skip..]);
    let starts: Vec<usize> = (0..clean.len().saturating_sub(N)).step_by(N / 2).collect();
    let levels: Vec<f32> = starts.iter().map(|&s| to_db(power(&clean[s..s + N]))).collect();
    let loud = percentile(&mut levels.clone(), 0.95);
    if levels.is_empty() || loud < -62.0 {
        bail!("I could not hear you. Check that the right microphone is selected, then record again");
    }
    let speaking = |l: f32| l > loud - 22.0;
    let speech_seconds =
        levels.iter().filter(|l| speaking(**l)).count() as f32 * (N / 2) as f32 / SAMPLE_RATE as f32;
    if speech_seconds < 2.5 {
        bail!("I only heard {speech_seconds:.0} seconds of speech. Record again and keep talking for about 10 seconds");
    }

    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(N);
    let mut out = fft.make_output_vec();
    let mut spectrum = vec![0.0f32; out.len()];
    let (mut speech, mut quiet, mut sharp, mut active) = (0.0, Vec::new(), Vec::new(), Vec::new());
    let hz = SAMPLE_RATE as f32 / N as f32;
    for (&s, &level) in starts.iter().zip(&levels) {
        if !speaking(level) {
            quiet.push(to_db(power(&raw[s..s + N])));
            continue;
        }
        active.push(level);
        speech += power(&clean[s..s + N]);
        let mut w: Vec<f32> = clean[s..s + N]
            .iter()
            .enumerate()
            .map(|(i, v)| v * (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos()))
            .collect();
        fft.process(&mut w, &mut out)?;
        let (mut hiss, mut all) = (0.0, 1e-12);
        for (k, c) in out.iter().enumerate() {
            let p = c.norm_sqr();
            spectrum[k] += p;
            all += p;
            if k as f32 * hz > 5000.0 {
                hiss += p;
            }
        }
        sharp.push(hiss / all);
    }
    let mut bands = [0.0; 21];
    let sixth = 2f32.powf(1.0 / 6.0);
    for (b, (centre, _)) in bands.iter_mut().zip(SPEECH) {
        let lo = (centre / sixth / hz).round() as usize;
        let hi = ((centre * sixth / hz).round() as usize).max(lo + 1);
        *b = to_db(spectrum[lo..hi].iter().sum::<f32>() / active.len() as f32);
    }
    Ok(Profile {
        level_db: to_db(speech / active.len() as f32),
        noise_db: percentile(&mut quiet, 0.5).min(if quiet.is_empty() { -90.0 } else { 0.0 }),
        pitch_hz: pitch(clean),
        speech_seconds,
        bands,
        sibilance: percentile(&mut sharp, 0.95),
        swing_db: percentile(&mut active.clone(), 0.9) - percentile(&mut active, 0.2),
    })
}

/// Typical pitch of the voice, from autocorrelation of voiced moments.
pub fn pitch(x: &[f32]) -> Option<f32> {
    const RATE: usize = SAMPLE_RATE / 4;
    let mut lp = [Biquad::new(Coefs::low_pass(900.0, 0.54)), Biquad::new(Coefs::low_pass(900.0, 1.31))];
    let low: Vec<f32> = x.iter().map(|v| lp.iter_mut().fold(*v, |v, f| f.tick(v))).collect();
    let y: Vec<f32> = low.into_iter().step_by(4).collect();
    let (short, long) = (RATE / 400, RATE / 65);
    let mut found = Vec::new();
    for w in y.windows(1024 + long).step_by(600) {
        let a = &w[..1024];
        let ea: f32 = a.iter().map(|v| v * v).sum();
        if ea < 1e-3 {
            continue;
        }
        let r: Vec<f32> = (short..=long)
            .map(|lag| {
                let b = &w[lag..lag + 1024];
                let eb: f32 = b.iter().map(|v| v * v).sum();
                a.iter().zip(b).map(|(p, q)| p * q).sum::<f32>() / (ea * eb).sqrt().max(1e-9)
            })
            .collect();
        let best = r.iter().copied().fold(0.0, f32::max);
        if best < 0.6 {
            continue;
        }
        // The first strong peak is the pitch; later ones are its multiples.
        let first = (1..r.len() - 1).find(|&i| r[i] > 0.97 * best && r[i] >= r[i - 1] && r[i] >= r[i + 1]);
        if let Some(i) = first {
            found.push(RATE as f32 / (i + short) as f32);
        }
    }
    (found.len() >= 8).then(|| percentile(&mut found, 0.5))
}

const EQ_POINTS: [(BandKind, f32, f32); 7] = [
    (BandKind::LowShelf, 110.0, 0.7),
    (BandKind::Peak, 220.0, 0.9),
    (BandKind::Peak, 450.0, 0.9),
    (BandKind::Peak, 1000.0, 0.9),
    (BandKind::Peak, 2500.0, 0.9),
    (BandKind::Peak, 5000.0, 0.9),
    (BandKind::HighShelf, 9000.0, 0.7),
];

/// Finds band gains whose combined curve comes closest to `wanted` (weighted least squares).
fn fit_eq(wanted: &[f32; 21], weight: &[f32; 21]) -> [f32; 7] {
    let mut m = [[0.0f32; 8]; 7];
    let shape = |b: usize, f: f32| {
        let (kind, freq, q) = EQ_POINTS[b];
        // Around a few dB the response is nearly proportional to the gain.
        Coefs::band(&Band { kind, freq, gain_db: 4.0, q }).response_db(f) / 4.0
    };
    for (i, (f, _)) in SPEECH.iter().enumerate() {
        for a in 0..7 {
            for b in 0..7 {
                m[a][b] += weight[i] * shape(a, *f) * shape(b, *f);
            }
            m[a][7] += weight[i] * shape(a, *f) * wanted[i];
        }
    }
    for (a, row) in m.iter_mut().enumerate() {
        // Prefer small gains when several solutions are about as good.
        row[a] += 0.4;
    }
    for a in 0..7 {
        let pivot = m[a][a];
        m[a].iter_mut().for_each(|v| *v /= pivot);
        let row = m[a];
        for (b, other) in m.iter_mut().enumerate() {
            if b != a {
                let k = other[a];
                other.iter_mut().zip(row).for_each(|(v, r)| *v -= k * r);
            }
        }
    }
    std::array::from_fn(|a| m[a][7])
}

fn eq(gains: [f32; 7]) -> Eq {
    let bands = EQ_POINTS
        .iter()
        .zip(gains)
        .map(|(&(kind, freq, q), g)| Band { kind, freq, q, gain_db: (g.clamp(-9.0, 7.0) * 2.0).round() / 2.0 })
        .collect();
    Eq { enabled: true, bands }
}

/// Sets the compressor's boost so the preset comes out at the usual loudness.
fn match_loudness(s: &mut Settings, clean: &[f32], gain_db: f32) -> Result<()> {
    for _ in 0..2 {
        let mut trial = s.clone();
        trial.noise.enabled = false;
        trial.gate.enabled = false;
        trial.input_gain_db = gain_db;
        let mut chain = Chain::without_noise_removal(&trial);
        let mut y = clean.to_vec();
        for f in y.chunks_exact_mut(HOP) {
            chain.process(f, &[0.0; HOP])?;
        }
        let mut levels: Vec<f32> = y.chunks_exact(N).map(|b| to_db(power(b))).collect();
        let loud = percentile(&mut levels.clone(), 0.9);
        levels.retain(|l| *l > loud - 22.0);
        let mean = levels.iter().map(|l| 10f32.powf(l / 10.0)).sum::<f32>() / levels.len().max(1) as f32;
        let makeup = s.compressor.makeup_db + OUTPUT_LEVEL_DB - to_db(mean);
        s.compressor.makeup_db = (makeup.clamp(0.0, 18.0) * 2.0).round() / 2.0;
    }
    Ok(())
}

pub fn tune(recording: &[f32]) -> Result<Tuned> {
    let raw = &recording[..recording.len().min(MAX_SECONDS * SAMPLE_RATE)];
    let clipped = raw.iter().filter(|v| v.abs() > 0.985).count() > 20;
    let clean = denoised(raw)?;
    let p = profile(raw, &clean)?;
    let mut notes = Vec::new();

    if let Some(hz) = p.pitch_hz {
        let kind = if hz < 110.0 { "a low voice" } else if hz < 165.0 { "a mid-low voice" } else { "a higher voice" };
        notes.push(format!("Your pitch is around {hz:.0} Hz, {kind}."));
    }
    let input_gain_db = ((INPUT_LEVEL_DB - p.level_db).clamp(-15.0, 20.0) * 2.0).round() / 2.0;
    if clipped {
        notes.push("Your mic is distorting. Lower its volume in Windows sound settings, then tune again.".into());
    } else if input_gain_db >= 4.0 {
        notes.push(format!("Your mic is quiet, so I raised the input by {input_gain_db:.0} dB."));
    } else if input_gain_db <= -4.0 {
        notes.push(format!("Your mic is loud, so I lowered the input by {:.0} dB.", -input_gain_db));
    }

    let snr = p.level_db - p.noise_db;
    let strength = if snr > 40.0 { 80.0 } else if snr > 25.0 { 90.0 } else { 100.0 };
    if snr < 25.0 {
        notes.push("There is a lot of background noise, so noise removal is at full strength.".into());
    }

    // Where the voice differs from natural, well-recorded speech.
    let lowest = p.pitch_hz.unwrap_or(110.0) * 0.9;
    let weight: [f32; 21] = std::array::from_fn(|i| {
        let f = SPEECH[i].0;
        if f < lowest { 0.0 } else if f > 7000.0 { 0.5 } else { 1.0 }
    });
    let mid = |v: &dyn Fn(usize) -> f32| {
        let r = 4..17; // 250 Hz to 4 kHz
        r.clone().map(v).sum::<f32>() / r.len() as f32
    };
    let offset = mid(&|i| SPEECH[i].1 - p.bands[i]);
    let polish = |f: f32| match f {
        f if (300.0..=520.0).contains(&f) => -1.5,
        f if (2400.0..=4100.0).contains(&f) => 1.5,
        f if f > 7000.0 => 1.0,
        _ => 0.0,
    };
    let mut wanted: [f32; 21] = std::array::from_fn(|i| {
        ((SPEECH[i].1 - p.bands[i] - offset) * 0.7 + polish(SPEECH[i].0)).clamp(-9.0, 9.0)
    });

    // Missing bass is rebuilt by the depth filter; boosting it would mostly raise rumble.
    let low: Vec<usize> = (0..21).filter(|&i| SPEECH[i].0 >= lowest && SPEECH[i].0 <= 260.0).collect();
    let missing = low.iter().map(|&i| wanted[i]).sum::<f32>() / low.len().max(1) as f32;
    let depth = if missing > 1.0 { (15.0 + missing * 8.0).min(75.0).round() } else { 0.0 };
    if depth > 0.0 {
        low.iter().for_each(|&i| wanted[i] *= 0.45);
    }
    if missing > 3.0 {
        notes.push("Your mic misses the low part of your voice, so I rebuilt it.".into());
    } else if missing < -3.0 {
        notes.push("Your voice sounded boomy, so I reduced the bass.".into());
    }
    let gains = fit_eq(&wanted, &weight);
    if gains[4] > 2.5 {
        notes.push("Your voice sounded muffled, so I added clarity.".into());
    }

    let de_ess = if p.sibilance > 0.12 { (30.0 + p.sibilance * 60.0).min(80.0).round() } else { 0.0 };
    if p.sibilance > 0.35 {
        notes.push("Your \"s\" sounds are sharp, so I softened them.".into());
    }
    let ratio = (2.0 + p.swing_db * 0.12).clamp(2.5, 5.0);
    let base = p.pitch_hz.unwrap_or(120.0);

    let build = |gains: [f32; 7], depth: f32, low_cut: f32| -> Result<Settings> {
        let mut s = Settings {
            noise: Noise { enabled: true, strength },
            low_cut: LowCut { enabled: true, freq: (low_cut / 5.0).round() * 5.0 },
            depth: Depth { enabled: depth > 0.0, amount: if depth > 0.0 { depth } else { 50.0 } },
            eq: eq(gains),
            de_esser: DeEsser { enabled: de_ess > 0.0, amount: if de_ess > 0.0 { de_ess } else { 50.0 } },
            compressor: Compressor {
                enabled: true,
                threshold_db: -28.0,
                ratio: (ratio * 2.0).round() / 2.0,
                attack_ms: 10.0,
                release_ms: 170.0,
                makeup_db: 5.0,
            },
            ..Settings::default()
        };
        match_loudness(&mut s, &clean, input_gain_db)?;
        Ok(s)
    };
    let deeper = [3.0, 2.0, -2.5, -2.0, 0.0, -1.5, -2.5];
    Ok(Tuned {
        presets: vec![
            TunedPreset { name: "My voice", settings: build(gains, depth, (base * 0.65).clamp(55.0, 110.0))? },
            TunedPreset {
                name: "My voice, deeper",
                settings: build(
                    std::array::from_fn(|i| gains[i] + deeper[i]),
                    (depth + 35.0).clamp(75.0, 100.0),
                    (base * 0.55).clamp(50.0, 90.0),
                )?,
            },
        ],
        input_gain_db,
        pitch_hz: p.pitch_hz,
        notes,
    })
}

/// How far a voice is from natural speech, in dB. Used to check that tuning helps.
pub fn distance_from_natural(p: &Profile) -> f32 {
    let d: Vec<f32> = (0..21).filter(|&i| SPEECH[i].0 >= p.pitch_hz.unwrap_or(110.0) * 0.9)
        .map(|i| SPEECH[i].1 - p.bands[i]).collect();
    let mean = d.iter().sum::<f32>() / d.len() as f32;
    (d.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / d.len() as f32).sqrt()
}

/// Applies a preset to an already clean recording.
pub fn render(s: &Settings, input_gain_db: f32, clean: &[f32]) -> Result<Vec<f32>> {
    let mut s = s.clone();
    s.input_gain_db = input_gain_db;
    let mut chain = Chain::without_noise_removal(&s);
    let mut y = clean.to_vec();
    for f in y.chunks_exact_mut(HOP) {
        chain.process(f, &[0.0; HOP])?;
    }
    Ok(y)
}
