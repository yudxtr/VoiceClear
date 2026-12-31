use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub enabled: bool,
    pub muted: bool,
    /// The mic stays silent unless the talk key is held.
    pub push_to_talk: bool,
    pub mute_key: Option<Key>,
    pub talk_key: Option<Key>,
    /// Stops all soundboard sounds.
    pub stop_key: Option<Key>,
    /// Play soundboard sounds in the user's headphones too.
    pub hear_sounds: bool,
    pub sounds_volume_db: f32,
    pub sounds: Vec<Sound>,
    /// Name of the chosen preset. Empty after the user changed a filter by hand.
    pub preset: String,
    /// Presets the user saved, tuned or received.
    pub presets: Vec<SavedPreset>,
    pub preset_keys: Vec<PresetKey>,
    pub app_voices: Vec<AppVoice>,
    /// Set while an app's voice is on. Only the app itself changes this, not the window.
    pub before_app: Option<BeforeApp>,
    pub indicator: Indicator,
    pub check_updates: bool,
    /// Colours of the window.
    pub theme: String,
    /// Opens the window when Windows starts the app, instead of staying in the tray.
    pub show_at_startup: bool,
    pub echo: Echo,
    /// Keeps speech equally loud when the user moves.
    pub auto_volume: bool,
    pub input_device: Option<String>,
    /// What the user calls the phone they added as a microphone. Nothing if there is none.
    pub phone_name: Option<String>,
    pub output_device: Option<String>,
    pub input_gain_db: f32,
    pub output_gain_db: f32,
    pub monitor: Monitor,
    pub noise: Noise,
    pub low_cut: LowCut,
    pub gate: Gate,
    pub depth: Depth,
    pub eq: Eq,
    pub de_esser: DeEsser,
    pub compressor: Compressor,
    pub effect: Effect,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            muted: false,
            push_to_talk: false,
            mute_key: None,
            talk_key: None,
            stop_key: None,
            hear_sounds: true,
            sounds_volume_db: 0.0,
            sounds: Vec::new(),
            preset: "Natural".into(),
            presets: Vec::new(),
            preset_keys: Vec::new(),
            app_voices: Vec::new(),
            before_app: None,
            indicator: Indicator::default(),
            check_updates: true,
            theme: "studio".into(),
            show_at_startup: true,
            echo: Echo::default(),
            auto_volume: false,
            input_device: None,
            phone_name: None,
            output_device: None,
            input_gain_db: 0.0,
            output_gain_db: 0.0,
            monitor: Monitor::default(),
            noise: Noise::default(),
            low_cut: LowCut::default(),
            gate: Gate::default(),
            depth: Depth::default(),
            eq: Eq::default(),
            de_esser: DeEsser::default(),
            compressor: Compressor::default(),
            effect: Effect::default(),
        }
    }
}

/// Lets the user hear their own processed voice.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Monitor {
    pub enabled: bool,
    pub device: Option<String>,
    pub volume_db: f32,
}
impl Default for Monitor {
    fn default() -> Self {
        Self { enabled: false, device: None, volume_db: -6.0 }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Noise {
    pub enabled: bool,
    /// 0..=100. 100 removes everything the model classifies as noise.
    pub strength: f32,
}
impl Default for Noise {
    fn default() -> Self {
        Self { enabled: true, strength: 85.0 }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct LowCut {
    pub enabled: bool,
    pub freq: f32,
}
impl Default for LowCut {
    fn default() -> Self {
        Self { enabled: true, freq: 80.0 }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Gate {
    pub enabled: bool,
    pub threshold_db: f32,
    pub release_ms: f32,
}
impl Default for Gate {
    fn default() -> Self {
        Self { enabled: false, threshold_db: -48.0, release_ms: 180.0 }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum BandKind {
    LowShelf,
    Peak,
    HighShelf,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Band {
    pub kind: BandKind,
    pub freq: f32,
    pub gain_db: f32,
    pub q: f32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Eq {
    pub enabled: bool,
    pub bands: Vec<Band>,
}
impl Default for Eq {
    fn default() -> Self {
        let band = |kind, freq, q| Band { kind, freq, gain_db: 0.0, q };
        Self {
            enabled: true,
            bands: vec![
                band(BandKind::LowShelf, 100.0, 0.7),
                band(BandKind::Peak, 220.0, 1.0),
                band(BandKind::Peak, 450.0, 1.0),
                band(BandKind::Peak, 1000.0, 1.0),
                band(BandKind::Peak, 2500.0, 1.0),
                band(BandKind::Peak, 5000.0, 1.0),
                band(BandKind::HighShelf, 10000.0, 0.7),
            ],
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct DeEsser {
    pub enabled: bool,
    /// 0..=100
    pub amount: f32,
}
impl Default for DeEsser {
    fn default() -> Self {
        Self { enabled: false, amount: 50.0 }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Compressor {
    pub enabled: bool,
    pub threshold_db: f32,
    pub ratio: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub makeup_db: f32,
}
impl Default for Compressor {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold_db: -24.0,
            ratio: 3.0,
            attack_ms: 8.0,
            release_ms: 160.0,
            makeup_db: 5.0,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum EffectKind {
    None,
    Deep,
    High,
    Robot,
    Radio,
    Hall,
    Alien,
    Child,
    Monster,
    Telephone,
    Stadium,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Effect {
    pub kind: EffectKind,
    /// 0..=100
    pub amount: f32,
}
impl Default for Effect {
    fn default() -> Self {
        Self { kind: EffectKind::None, amount: 50.0 }
    }
}

/// Adds chest and body to the voice without changing its pitch.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Depth {
    pub enabled: bool,
    /// 0..=100
    pub amount: f32,
}
impl Default for Depth {
    fn default() -> Self {
        Self { enabled: false, amount: 50.0 }
    }
}

/// Takes the sound of the user's speakers out of the microphone.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Echo {
    pub enabled: bool,
    /// The speakers to listen to; none means the Windows default.
    pub device: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ShowIndicator {
    Never,
    #[default]
    Muted,
    Always,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Corner {
    TopLeft,
    #[default]
    TopRight,
    BottomLeft,
    BottomRight,
}

/// The small sign on the screen that shows whether the microphone is live.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Indicator {
    pub show: ShowIndicator,
    pub corner: Corner,
}

/// The part of the settings that a preset changes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Voice {
    pub noise: Noise,
    pub low_cut: LowCut,
    pub gate: Gate,
    pub depth: Depth,
    pub eq: Eq,
    pub de_esser: DeEsser,
    pub compressor: Compressor,
    pub effect: Effect,
}
impl Default for Voice {
    /// Presets saved by an older version lack newer filters; they come from "Natural".
    fn default() -> Self {
        crate::presets::natural().voice()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct SavedPreset {
    pub name: String,
    pub about: String,
    pub voice: Voice,
}

/// Choosing a preset with a key.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct PresetKey {
    pub preset: String,
    pub key: Key,
}

/// The preset to use while another app listens to a microphone.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct AppVoice {
    /// The app's file name in lower case, such as "obs64.exe".
    pub app: String,
    pub name: String,
    pub preset: String,
}

/// The app that chose the present voice, and the voice to go back to after it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct BeforeApp {
    pub app: String,
    pub preset: String,
    pub old_preset: String,
    pub old_voice: Voice,
}

impl Settings {
    pub fn voice(&self) -> Voice {
        Voice {
            noise: self.noise.clone(),
            low_cut: self.low_cut.clone(),
            gate: self.gate.clone(),
            depth: self.depth.clone(),
            eq: self.eq.clone(),
            de_esser: self.de_esser.clone(),
            compressor: self.compressor.clone(),
            effect: self.effect.clone(),
        }
    }

    pub fn set_voice(&mut self, v: Voice) {
        self.noise = v.noise;
        self.low_cut = v.low_cut;
        self.gate = v.gate;
        self.depth = v.depth;
        self.eq = v.eq;
        self.de_esser = v.de_esser;
        self.compressor = v.compressor;
        self.effect = v.effect;
    }
}

/// A key or mouse button, optionally with modifiers.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Key {
    /// Windows virtual-key code.
    pub code: u16,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub label: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Sound {
    /// Also the file name inside the app's sounds folder.
    pub id: String,
    pub name: String,
    pub volume_db: f32,
    pub key: Option<Key>,
    /// The part to play, in seconds. The file keeps the whole sound, so this can be changed later.
    pub start: f32,
    pub end: Option<f32>,
}