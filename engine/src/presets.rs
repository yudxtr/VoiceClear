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

pub fn all() -> Vec<Preset> {
    let flat = || Eq::default();
    let p = |group, name, about, settings| Preset { name, group, about, settings };
    vec![
        p("Voice", "Natural", "Your voice, just cleaner",
            sound(85.0, 80.0, 0.0, flat(), 0.0, comp(-24.0, 3.0, 5.0))),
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
    ]
}
