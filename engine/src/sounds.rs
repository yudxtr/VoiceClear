//! Loads soundboard files (MP3, WAV, OGG, FLAC, M4A).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::CODEC_TYPE_NULL;
use symphonia::core::errors::Error;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::probe::Hint;

use crate::resample::Resampler;
use crate::SAMPLE_RATE;

pub const EXTENSIONS: [&str; 6] = ["mp3", "wav", "ogg", "flac", "m4a", "aac"];
pub const MAX_SECONDS: usize = 600;

/// Where the ready-to-play copy of a sound lives: 48 kHz mono, 16-bit, no header.
pub fn ready_file(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".pcm");
    name.into()
}

/// The samples from one time to another, in seconds, or to the end. Only that part is read, and its
/// edges are softened so it does not click.
pub fn open_part(path: &Path, start: f32, end: Option<f32>) -> Result<Vec<i16>> {
    let all = length(path)?;
    let at = |s: f32| ((s.max(0.0) as f64 * SAMPLE_RATE as f64).round() as usize).min(all);
    let (from, to) = (at(start), end.map_or(all, at));
    // A sound that was replaced by a shorter one could end up with nothing to play.
    let (from, to) = if to < from + SAMPLE_RATE / 100 { (0, all) } else { (from, to) };
    let mut x = read(path, from, to)?;
    let len = x.len();
    let fade = (SAMPLE_RATE / 200).min(len / 2);
    for i in 0..fade {
        let gain = i as f32 / fade as f32;
        if from > 0 {
            x[i] = (x[i] as f32 * gain) as i16;
        }
        if to < all {
            x[len - 1 - i] = (x[len - 1 - i] as f32 * gain) as i16;
        }
    }
    Ok(x)
}

/// How many samples a sound has. Makes the ready-to-play copy if there is none.
pub fn length(path: &Path) -> Result<usize> {
    let size = || std::fs::metadata(ready_file(path)).map_or(0, |m| m.len() as usize / 2);
    if size() == 0 {
        open(path)?;
    }
    let len = size();
    if len == 0 {
        bail!("The sound could not be stored. Check that your disk is not full");
    }
    Ok(len)
}

/// Reads some samples of the ready-to-play copy.
pub fn read(path: &Path, from: usize, to: usize) -> Result<Vec<i16>> {
    let mut file = File::open(ready_file(path))?;
    file.seek(SeekFrom::Start(from as u64 * 2))?;
    let mut bytes = Vec::with_capacity(to.saturating_sub(from) * 2);
    file.take(to.saturating_sub(from) as u64 * 2).read_to_end(&mut bytes)?;
    Ok(bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect())
}

/// The loudest sample, 0..=1, in each of `count` equal parts between two samples, to draw them.
pub fn shape(path: &Path, from: usize, to: usize, count: usize) -> Result<Vec<f32>> {
    let to = to.min(length(path)?);
    let len = to.saturating_sub(from);
    let count = count.clamp(1, 4000).min(len);
    (0..count)
        .map(|i| {
            let part = read(path, from + i * len / count, from + (i + 1) * len / count)?;
            Ok(part.iter().fold(0u16, |m, v| m.max(v.unsigned_abs())) as f32 / 32768.0)
        })
        .collect()
}

/// Reads a sound for playing. The first time, it is decoded and a ready-to-play copy is stored
/// next to it, so sounds start at once without being kept in memory.
pub fn open(path: &Path) -> Result<Vec<i16>> {
    let ready = ready_file(path);
    if let Ok(bytes) = std::fs::read(&ready) {
        if !bytes.is_empty() {
            return Ok(bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect());
        }
    }
    let samples: Vec<i16> = load(path)?.into_iter().map(|v| (v * 32767.0).round() as i16).collect();
    let bytes: Vec<u8> = samples.iter().flat_map(|v| v.to_le_bytes()).collect();
    // Renamed into place, so a crash never leaves half a sound.
    let tmp = ready.with_extension("tmp");
    if let Err(e) = std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, &ready)) {
        log::warn!("could not store a ready-to-play sound: {e}");
    }
    Ok(samples)
}

/// Decodes a file to 48 kHz mono at a consistent loudness.
pub fn load(path: &Path) -> Result<Vec<f32>> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut hint = Hint::new();
    if let Some(e) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(e);
    }
    let file = File::open(path).with_context(|| format!("Could not open {name}"))?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut format = symphonia::default::get_probe()
        .format(&hint, stream, &Default::default(), &Default::default())
        .with_context(|| format!("{name} is not a sound file I can play"))?
        .format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .with_context(|| format!("{name} has no sound in it"))?;
    let id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &Default::default())
        .with_context(|| format!("{name} uses a format I cannot play"))?;

    let mut out: Vec<f32> = Vec::new();
    let mut resampler: Option<(u32, Resampler)> = None;
    let mut mono = Vec::new();
    while out.len() < MAX_SECONDS * SAMPLE_RATE {
        let packet = match format.next_packet() {
            Ok(p) => p,
            // The end of the file is reported as an I/O error.
            Err(_) => break,
        };
        if packet.track_id() != id {
            continue;
        }
        let audio = match decoder.decode(&packet) {
            Ok(a) => a,
            Err(Error::DecodeError(_)) => continue,
            Err(e) => bail!("Could not read {name}: {e}"),
        };
        let spec = *audio.spec();
        let mut samples = SampleBuffer::<f32>::new(audio.capacity() as u64, spec);
        samples.copy_interleaved_ref(audio);
        let ch = spec.channels.count().max(1);
        mono.clear();
        mono.extend(samples.samples().chunks_exact(ch).map(|f| f.iter().sum::<f32>() / ch as f32));
        if resampler.as_ref().map(|r| r.0) != Some(spec.rate) {
            resampler = Some((spec.rate, Resampler::new(spec.rate, SAMPLE_RATE as u32)));
        }
        if let Some((_, r)) = &mut resampler {
            r.process(&mono, &mut out);
        }
    }
    if let Some((rate, r)) = &mut resampler {
        r.process(&vec![0.0; *rate as usize / 50], &mut out);
    }
    if out.len() < SAMPLE_RATE / 50 {
        bail!("{name} is empty or damaged");
    }
    level(&mut out);
    Ok(out)
}

/// Downloads vary wildly in loudness, so bring every sound to about the level of speech.
fn level(x: &mut [f32]) {
    let mut blocks: Vec<f32> = x.chunks(4800).map(|b| b.iter().map(|v| v * v).sum::<f32>() / b.len() as f32).collect();
    blocks.sort_by(f32::total_cmp);
    let loud = blocks[(blocks.len() - 1) * 9 / 10].sqrt();
    if loud > 1e-4 {
        let peak = x.iter().filter(|v| v.is_finite()).fold(0.0f32, |m, v| m.max(v.abs()));
        // Never so loud that the peaks are cut off.
        let gain = (0.14 / loud).min(4.0).min(1.0 / peak);
        x.iter_mut().for_each(|v| *v = if v.is_finite() { *v * gain } else { 0.0 });
    }
}
