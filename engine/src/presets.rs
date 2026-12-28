//! Built-in presets. They live next to the engine so tests can measure what they do to speech.

use serde::Serialize;

use crate::settings::*;

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Preset {
    pub name: &'static str,
    pub group: &'static str,
    pub about: &'static str,
    /// Only the sound-shaping parts are applied; devices and levels stay as they are.
    pub settings: Settings,
}

type Point = (f32, f32, f32);

/// Seven bands as (Hz, dB, Q). The first is a low shelf, the last a high shelf.
fn eq(points: [Point; 7]) -> Eq {
    let bands = points
        .iter()
        .enumerate()
        .map(|(i, &(freq, gain_db, q))| Band {
            kind: match i {
                0 => BandKind::LowShelf,
                6 => BandKind::HighShelf,
                _ => BandKind::Peak,
            },
            freq,
            gain_db,
            q,
        })
        .collect();
    Eq { enabled: true, bands }
}

fn comp(threshold_db: f32, ratio: f32, makeup_db: f32) -> Compressor {
    Compressor { enabled: true, threshold_db, ratio, attack_ms: 10.0, release_ms: 170.0, makeup_db }
}

fn sound(noise: f32, low_cut: f32, depth: f32, eq: Eq, de_ess: f32, compressor: Compressor) -> Settings {
    Settings {
        noise: Noise { enabled: true, strength: noise },
        low_cut: LowCut { enabled: true, freq: low_cut },
        depth: Depth { enabled: depth > 0.0, amount: if depth > 0.0 { depth } else { 50.0 } },
        eq,
        de_esser: DeEsser { enabled: de_ess > 0.0, amount: if de_ess > 0.0 { de_ess } else { 50.0 } },
        compressor,
        ..Settings::default()
    }
}

fn gated(mut s: Settings, threshold_db: f32) -> Settings {
    s.gate = Gate { enabled: true, threshold_db, release_ms: 180.0 };
    s
}

fn with_effect(mut s: Settings, kind: EffectKind, amount: f32) -> Settings {
    s.effect = Effect { kind, amount };
    s
}

/// Your voice, just cleaner. Also what the app starts with.
pub fn natural() -> Settings {
    sound(85.0, 80.0, 0.0, Eq::default(), 0.0, comp(-24.0, 3.0, 5.0))
}

pub fn all() -> Vec<Preset> {
    let flat = || Eq::default();
    let p = |group, name, about, settings| Preset { name, group, about, settings };
    vec![
        p("Voice", "Natural", "Your voice, just cleaner",
            natural()),
        p("Voice", "Deep voice", "More chest, same pitch",
            sound(90.0, 60.0, 80.0, eq([
                (110.0, 3.5, 0.7), (180.0, 2.5, 0.9), (450.0, -4.0, 1.0), (1000.0, -2.5, 0.9),
                (3000.0, 1.5, 0.9), (6500.0, -1.5, 1.0), (10000.0, -2.0, 0.7),
            ]), 45.0, comp(-28.0, 4.0, 8.5))),
        p("Voice", "Deep & smooth", "Dark, soft late-night tone",
            sound(90.0, 55.0, 100.0, eq([
                (110.0, 4.0, 0.7), (190.0, 3.0, 0.9), (430.0, -3.5, 1.0), (1100.0, -3.0, 0.8),
                (3200.0, -0.5, 1.0), (6000.0, -3.0, 0.9), (9000.0, -4.0, 0.7),
            ]), 55.0, comp(-28.0, 4.0, 8.5))),
        p("Voice", "Radio host", "Big, bright and close",
            sound(92.0, 65.0, 55.0, eq([
                (110.0, 3.0, 0.7), (200.0, 1.0, 1.0), (380.0, -4.0, 1.0), (900.0, 0.0, 1.0),
                (3500.0, 3.5, 0.9), (6000.0, 1.0, 1.0), (11000.0, 2.5, 0.7),
            ]), 60.0, comp(-32.0, 5.0, 12.0))),
        p("Voice", "Podcast", "Balanced and easy to follow",
            sound(88.0, 75.0, 30.0, eq([
                (110.0, 1.5, 0.7), (250.0, 0.0, 1.0), (400.0, -2.5, 1.0), (1000.0, 0.0, 1.0),
                (3200.0, 2.5, 0.9), (5500.0, 1.0, 1.0), (10000.0, 1.5, 0.7),
            ]), 45.0, comp(-28.0, 3.5, 8.5))),
        p("Voice", "Warm", "Fuller and gentler",
            sound(85.0, 70.0, 45.0, eq([
                (120.0, 2.0, 0.7), (250.0, 1.5, 0.9), (500.0, -1.5, 1.0), (1000.0, 0.0, 1.0),
                (2500.0, 0.5, 1.0), (5000.0, -1.0, 0.9), (9000.0, -2.0, 0.7),
            ]), 35.0, comp(-26.0, 3.0, 6.5))),
        p("Voice", "Crisp & clear", "Every word cuts through a game",
            sound(92.0, 100.0, 0.0, eq([
                (100.0, -2.0, 0.7), (220.0, -2.0, 1.0), (450.0, -1.5, 1.0), (1000.0, 0.0, 1.0),
                (2500.0, 3.0, 1.0), (5000.0, 2.5, 1.0), (10000.0, 1.0, 0.7),
            ]), 40.0, comp(-26.0, 3.5, 7.5))),
        p("Voice", "Laptop mic fix", "Less thin and boxy",
            sound(92.0, 70.0, 60.0, eq([
                (120.0, 3.0, 0.7), (250.0, 1.0, 0.9), (600.0, -3.0, 1.0), (1500.0, -1.5, 1.0),
                (3500.0, 1.5, 0.9), (6500.0, 0.0, 1.0), (10000.0, 2.0, 0.7),
            ]), 40.0, comp(-28.0, 3.5, 8.5))),
        p("Situation", "Noisy room", "Strongest clean-up",
            gated(sound(100.0, 120.0, 0.0, eq([
                (100.0, -3.0, 0.7), (220.0, -1.0, 1.0), (450.0, 0.0, 1.0), (1000.0, 0.0, 1.0),
                (2500.0, 2.5, 1.0), (5000.0, 1.5, 1.0), (10000.0, 0.0, 0.7),
            ]), 0.0, comp(-22.0, 3.0, 5.0)), -46.0)),
        p("Situation", "Less boomy", "For mics very close to you",
            sound(85.0, 130.0, 0.0, eq([
                (100.0, -6.0, 0.7), (220.0, -4.0, 1.0), (450.0, -1.0, 1.0), (1000.0, 0.0, 1.0),
                (2500.0, 1.0, 1.0), (5000.0, 1.0, 1.0), (10000.0, 0.0, 0.7),
            ]), 0.0, comp(-24.0, 3.0, 5.0))),
        p("Fun", "Walkie-talkie", "Narrow and crunchy",
            with_effect(gated(sound(100.0, 100.0, 0.0, flat(), 0.0, comp(-30.0, 6.0, 8.0)), -44.0), EffectKind::Radio, 60.0)),
        p("Fun", "Giant", "Pitch shifted far down",
            with_effect(sound(95.0, 60.0, 0.0, flat(), 0.0, comp(-26.0, 4.0, 6.0)), EffectKind::Deep, 60.0)),
        p("Fun", "Monster", "Two growling voices at once",
            with_effect(sound(95.0, 60.0, 0.0, flat(), 0.0, comp(-26.0, 4.0, 4.0)), EffectKind::Monster, 60.0)),
        p("Fun", "Child", "Small and high",
            with_effect(sound(95.0, 100.0, 0.0, flat(), 30.0, comp(-26.0, 4.0, 8.5)), EffectKind::Child, 55.0)),
        p("Fun", "Alien", "Metallic and wobbly",
            with_effect(sound(95.0, 90.0, 0.0, flat(), 0.0, comp(-26.0, 4.0, 11.5)), EffectKind::Alien, 60.0)),
        p("Fun", "Telephone", "An old phone line",
            with_effect(sound(95.0, 100.0, 0.0, flat(), 0.0, comp(-28.0, 5.0, 3.0)), EffectKind::Telephone, 50.0)),
        p("Fun", "Stadium", "Announcing to a huge crowd",
            with_effect(sound(95.0, 90.0, 0.0, flat(), 0.0, comp(-28.0, 4.0, 10.0)), EffectKind::Stadium, 60.0)),
    ]
}

/// The voice of a built-in or saved preset.
pub fn find(s: &Settings, name: &str) -> Option<Voice> {
    let saved = s.presets.iter().find(|p| p.name == name).map(|p| p.voice.clone());
    saved.or_else(|| all().into_iter().find(|p| p.name == name).map(|p| p.settings.voice()))
}

/// Presets come from other people's files, so nothing in them is trusted: every number is
/// brought into the range that the app's own controls allow.
pub fn clean(p: SavedPreset) -> SavedPreset {
    fn to(v: &mut f32, lo: f32, hi: f32) {
        *v = if v.is_finite() { v.clamp(lo, hi) } else { lo };
    }
    let words = |s: &str, most: usize| -> String {
        // Also drops the invisible characters that reverse text, so a name shows as it is.
        let shown: String = s
            .chars()
            .map(|c| if c.is_whitespace() { ' ' } else { c })
            .filter(|c| !c.is_control() && !matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}'))
            .collect();
        shown.trim().chars().take(most).collect::<String>().trim().to_string()
    };
    let mut v = p.voice;
    to(&mut v.noise.strength, 0.0, 100.0);
    to(&mut v.low_cut.freq, 40.0, 250.0);
    to(&mut v.gate.threshold_db, -80.0, -10.0);
    to(&mut v.gate.release_ms, 40.0, 800.0);
    to(&mut v.depth.amount, 0.0, 100.0);
    to(&mut v.de_esser.amount, 0.0, 100.0);
    to(&mut v.effect.amount, 0.0, 100.0);
    to(&mut v.compressor.threshold_db, -50.0, 0.0);
    to(&mut v.compressor.ratio, 1.0, 12.0);
    to(&mut v.compressor.attack_ms, 1.0, 100.0);
    to(&mut v.compressor.release_ms, 20.0, 1000.0);
    to(&mut v.compressor.makeup_db, 0.0, 18.0);
    v.eq.bands.truncate(12);
    if v.eq.bands.is_empty() {
        v.eq.bands = Eq::default().bands;
    }
    for b in &mut v.eq.bands {
        to(&mut b.freq, 20.0, 20_000.0);
        to(&mut b.gain_db, -18.0, 18.0);
        to(&mut b.q, 0.3, 8.0);
    }
    let name = words(&p.name, 40);
    SavedPreset { name: if name.is_empty() { "Shared preset".into() } else { name }, about: words(&p.about, 60), voice: v }
}

/// `name`, or `name (2)` and so on if that name is taken.
pub fn free_name(s: &Settings, name: &str) -> String {
    let taken = |n: &str| find(s, n).is_some();
    if !taken(name) {
        return name.into();
    }
    (2..).map(|i| format!("{name} ({i})")).find(|n| !taken(n)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_presets_cannot_carry_nonsense() {
        let mut p = SavedPreset { name: "  a\u{202E}b\nc\u{0007}  ".into(), about: "x".repeat(500), voice: Voice::default() };
        p.voice.compressor.ratio = f32::NAN;
        p.voice.compressor.makeup_db = 900.0;
        p.voice.low_cut.freq = f32::INFINITY;
        p.voice.eq.bands = vec![Band { kind: BandKind::Peak, freq: -5.0, gain_db: 1e30, q: 0.0 }; 5000];
        let c = clean(p);
        assert_eq!((c.name.as_str(), c.about.len()), ("ab c", 60));
        assert_eq!((c.voice.compressor.ratio, c.voice.compressor.makeup_db, c.voice.low_cut.freq), (1.0, 18.0, 40.0));
        assert_eq!(c.voice.eq.bands.len(), 12);
        assert_eq!(c.voice.eq.bands[0], Band { kind: BandKind::Peak, freq: 20.0, gain_db: 18.0, q: 0.3 });
        assert_eq!(clean(SavedPreset { name: " \u{200B} ".into(), ..Default::default() }).name, "Shared preset");
    }

    #[test]
    fn built_in_and_tuned_presets_survive_sharing() {
        for p in all() {
            let voice = p.settings.voice();
            let saved = SavedPreset { name: p.name.into(), about: p.about.into(), voice };
            assert_eq!(clean(saved.clone()), saved);
        }
    }

    #[test]
    fn names_never_replace_a_preset() {
        let mut s = Settings::default();
        assert_eq!(free_name(&s, "Mine"), "Mine");
        assert_eq!(free_name(&s, "Giant"), "Giant (2)");
        s.presets.push(SavedPreset { name: "Giant (2)".into(), ..Default::default() });
        assert_eq!(free_name(&s, "Giant"), "Giant (3)");
        assert!(find(&s, "Giant (2)").is_some() && find(&s, "nothing").is_none());
    }
}
