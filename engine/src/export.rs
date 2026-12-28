//! Turns a recorded clip into a sound file.

use anyhow::Result;

use crate::chain::Chain;
use crate::settings::{EffectKind, Settings};
use crate::{HOP, SAMPLE_RATE};

/// The chain needs a few seconds to get used to a microphone, so it hears the start twice.
const LEARN: usize = 10 * SAMPLE_RATE;
/// How late the noise removal answers.
const DELAY: usize = 3 * HOP;

/// The clip as others would hear it with these settings, also while the user is muted.
pub fn voice(s: &Settings, clip: &[f32]) -> Result<Vec<f32>> {
    let clean = s.noise.enabled;
    let mut chain = if clean { Chain::new(s)? } else { Chain::without_noise_removal(s) };
    chain.set_previewing(true);
    let learn = clip.len().min(LEARN) / HOP * HOP;
    let delay = if clean { DELAY } else { 0 };
    // Rooms keep sounding for a moment after the last word.
    let ring = matches!(s.effect.kind, EffectKind::Hall | EffectKind::Stadium);
    let len = clip.len() + if ring { SAMPLE_RATE * 3 / 2 } else { 0 };
    let mut y = [&clip[..learn], clip].concat();
    y.resize((learn + delay + len).next_multiple_of(HOP), 0.0);
    for (i, f) in y.chunks_exact_mut(HOP).enumerate() {
        if i * HOP == learn + delay {
            chain.clear_effect();
        }
        chain.process(f, &[0.0; HOP])?;
    }
    y.drain(..learn + delay);
    y.truncate(len);
    // The clip starts and ends in the middle of a sound, which would click.
    let edge = (SAMPLE_RATE / 200).min(len / 2);
    for i in 0..edge {
        let gain = i as f32 / edge as f32;
        y[i] *= gain;
        y[len - 1 - i] *= gain;
    }
    Ok(y)
}

/// A WAV file, 16-bit mono at 48 kHz.
pub fn wav(samples: &[f32]) -> Vec<u8> {
    let bytes = samples.len() as u32 * 2;
    let rate = SAMPLE_RATE as u32;
    let mut out = Vec::with_capacity(44 + bytes as usize);
    out.extend(b"RIFF");
    out.extend((36 + bytes).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    // Plain samples, one channel.
    out.extend([1, 0, 1, 0]);
    out.extend(rate.to_le_bytes());
    out.extend((rate * 2).to_le_bytes());
    out.extend([2, 0, 16, 0]);
    out.extend(b"data");
    out.extend(bytes.to_le_bytes());
    for v in samples {
        out.extend(((v.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes());
    }
    out
}
