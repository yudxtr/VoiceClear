//! VoiceClear audio engine.
//!
//! microphone -> 48 kHz mono -> [`chain::Chain`] -> virtual cable (+ optional monitor)

pub mod app_voices;
pub mod cable;
pub mod chain;
pub mod denoise;
pub mod dsp;
pub mod echo;
pub mod effects;
pub mod engine;
pub mod export;
pub mod hotkeys;
pub mod phone;
pub mod presets;
pub mod resample;
pub mod settings;
pub mod sounds;
pub mod tune;

/// Internal processing rate. DeepFilterNet3 only supports 48 kHz.
pub const SAMPLE_RATE: usize = 48_000;
/// Samples handled at a time (10 ms), fixed by the noise-removal model.
pub const HOP: usize = 480;
