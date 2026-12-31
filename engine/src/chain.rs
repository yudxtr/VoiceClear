//! The complete voice chain, independent of any audio device.

use anyhow::Result;

use crate::denoise::Denoiser;
use crate::dsp::{db_to_gain, AutoVolume, Biquad, Coefs, Compressor, DeEsser, Equaliser, Limiter, NoiseGate, VoiceDepth};
use crate::effects::VoiceEffect;
use crate::settings::Settings;
use crate::HOP;

#[derive(Clone, Copy, Debug, Default)]
pub struct FrameStats {
    pub input_peak: f32,
    pub output_peak: f32,
    /// How much the noise remover is taking away right now, in dB.
    pub noise_cut_db: f32,
    pub compression_db: f32,
    pub gate_open: bool,
    /// What the automatic volume adds right now, in dB.
    pub auto_volume_db: f32,
    /// Others hear a voice in this frame: not only noise or a sound, and not muted.
    pub voice: bool,
}

/// Frames in a row that make a voice. Bursts of noise that slip through are shorter.
const VOICE: usize = 5;

/// Gain that glides to its new value across one frame, so changes never click.
struct SmoothGain {
    now: f32,
    target: f32,
}

impl SmoothGain {
    fn apply(&mut self, buf: &mut [f32]) {
        let step = (self.target - self.now) / buf.len() as f32;
        for s in buf {
            self.now += step;
            *s *= self.now;
        }
        self.now = self.target;
    }
}

pub struct Chain {
    s: Settings,
    talking: bool,
    previewing: bool,
    /// Absent when a recording has already been cleaned.
    denoiser: Option<Denoiser>,
    input_gain: SmoothGain,
    output_gain: SmoothGain,
    low_cut: [Biquad; 2],
    auto_volume: AutoVolume,
    gate: NoiseGate,
    depth: VoiceDepth,
    eq: Equaliser,
    de_esser: DeEsser,
    compressor: Compressor,
    effect: VoiceEffect,
    limiter: Limiter,
    energy_in: f32,
    energy_out: f32,
    voice_frames: usize,
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0, |m, v| m.max(v.abs()))
}

fn energy(x: &[f32]) -> f32 {
    x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32
}

impl Chain {
    pub fn new(settings: &Settings) -> Result<Self> {
        let denoiser = Denoiser::new()?;
        let mut c = Self::without_noise_removal(settings);
        c.denoiser = Some(denoiser);
        c.configure(settings);
        Ok(c)
    }

    pub fn without_noise_removal(settings: &Settings) -> Self {
        let hp = Biquad::new(Coefs::high_pass(80.0, 0.7));
        let mut c = Self {
            s: settings.clone(),
            talking: false,
            previewing: false,
            denoiser: None,
            input_gain: SmoothGain { now: 0.0, target: 0.0 },
            output_gain: SmoothGain { now: 0.0, target: 0.0 },
            low_cut: [hp, hp],
            auto_volume: AutoVolume::new(),
            gate: NoiseGate::new(),
            depth: VoiceDepth::new(),
            eq: Equaliser::default(),
            de_esser: DeEsser::new(),
            compressor: Compressor::new(),
            effect: VoiceEffect::new(),
            limiter: Limiter::new(-1.0),
            energy_in: 0.0,
            energy_out: 0.0,
            voice_frames: 0,
        };
        c.configure(settings);
        c
    }

    /// Whether the push-to-talk key is held.
    pub fn set_talking(&mut self, talking: bool) {
        if talking != self.talking {
            self.talking = talking;
            self.set_output_gain();
        }
    }

    /// While the user listens to a recording, mute and push-to-talk do not apply to it.
    pub fn set_previewing(&mut self, previewing: bool) {
        if previewing != self.previewing {
            self.previewing = previewing;
            self.set_output_gain();
        }
    }

    fn set_output_gain(&mut self) {
        let silent = !self.previewing && (self.s.muted || (self.s.push_to_talk && !self.talking));
        self.output_gain.target =
            if silent { 0.0 } else { db_to_gain(self.s.output_gain_db.clamp(-30.0, 30.0)) };
    }

    pub fn configure(&mut self, s: &Settings) {
        if s.auto_volume != self.s.auto_volume {
            self.auto_volume = AutoVolume::new();
        }
        self.s = s.clone();
        self.input_gain.target = db_to_gain(s.input_gain_db.clamp(-30.0, 30.0));
        self.set_output_gain();
        if let Some(d) = &mut self.denoiser {
            d.set_strength(s.noise.strength);
        }
        // Two stages with these Q values form a 24 dB/octave Butterworth filter.
        self.low_cut[0].set(Coefs::high_pass(s.low_cut.freq, 0.541));
        self.low_cut[1].set(Coefs::high_pass(s.low_cut.freq, 1.307));
        self.gate.configure(s.gate.threshold_db, s.gate.release_ms);
        self.depth.configure(s.depth.amount);
        self.eq.configure(&s.eq.bands);
        self.de_esser.configure(s.de_esser.amount);
        self.compressor.configure(&s.compressor);
        self.effect.configure(&s.effect);
    }

    /// Ends the echo of what was said before.
    pub fn clear_effect(&mut self) {
        self.effect = VoiceEffect::new();
        self.effect.configure(&self.s.effect);
    }

    /// Processes exactly [`HOP`] samples in place. `sounds` joins after the voice filters, and is
    /// heard even while the microphone is muted.
    pub fn process(&mut self, buf: &mut [f32], sounds: &[f32]) -> Result<FrameStats> {
        assert_eq!(buf.len(), HOP);
        // One bad sample from a driver would otherwise poison every filter's state.
        buf.iter_mut().for_each(|v| *v = if v.is_finite() { v.clamp(-4.0, 4.0) } else { 0.0 });

        self.input_gain.apply(buf);
        let mut stats = FrameStats { input_peak: peak(buf), gate_open: true, ..Default::default() };

        if self.s.low_cut.enabled {
            for f in &mut self.low_cut {
                buf.iter_mut().for_each(|v| *v = f.tick(*v));
            }
        }

        self.energy_in += (energy(buf) - self.energy_in) * 0.1;
        if let Some(d) = &mut self.denoiser {
            d.process(buf, self.s.noise.enabled)?;
        }
        self.energy_out += (energy(buf) - self.energy_out) * 0.1;
        if self.s.noise.enabled && self.energy_in > 1e-8 {
            let cut = 10.0 * (self.energy_in / self.energy_out.max(1e-10)).log10();
            stats.noise_cut_db = cut.clamp(0.0, 60.0);
        }

        // Before everything that reacts to loudness, so distance does not change the sound.
        let clean = self.s.noise.enabled;
        let speech = !clean || self.denoiser.as_ref().map_or(true, Denoiser::heard_speech);
        if self.s.auto_volume {
            self.auto_volume.process(buf, clean, speech);
            stats.auto_volume_db = self.auto_volume.gain_db();
        }
        if self.s.gate.enabled {
            self.gate.process(buf);
            stats.gate_open = self.gate.is_open();
        }
        if self.s.depth.enabled {
            self.depth.process(buf);
        }
        if self.s.eq.enabled {
            self.eq.process(buf);
        }
        if self.s.de_esser.enabled {
            self.de_esser.process(buf);
        }
        if self.s.compressor.enabled {
            self.compressor.process(buf);
            stats.compression_db = self.compressor.reduction_db();
        }
        self.effect.process(buf);
        self.output_gain.apply(buf);
        // Without noise removal only the loudness can tell, so it has to be higher.
        let voice = speech && peak(buf) > if clean { 0.003 } else { 0.01 };
        self.voice_frames = if voice { self.voice_frames + 1 } else { 0 };
        stats.voice = self.voice_frames >= VOICE;
        buf.iter_mut().zip(sounds).for_each(|(v, s)| *v += s);
        self.limiter.process(buf);
        stats.output_peak = peak(buf);
        Ok(stats)
    }
}
