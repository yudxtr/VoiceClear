//! A voice for each app: which preset to use while other apps listen to a microphone.

use crate::presets;
use crate::settings::{BeforeApp, Settings};

/// How often an app has to be missing before it counts as gone. Apps close their microphone for
/// a moment when a device changes.
const GONE: u32 = 3;

/// The apps that listen now, in the order they started.
#[derive(Default)]
pub struct Listeners(Vec<(String, u32)>);

impl Listeners {
    /// Call this about once a second with the apps that Windows reports.
    pub fn update(&mut self, now: &[String]) {
        for (app, missed) in &mut self.0 {
            *missed = if now.contains(app) { 0 } else { *missed + 1 };
        }
        self.0.retain(|(_, missed)| *missed < GONE);
        for app in now {
            if !self.0.iter().any(|(a, _)| a == app) {
                self.0.push((app.clone(), 0));
            }
        }
    }

    /// The preset for the app that started last, of those the user chose one for.
    fn wanted(&self, s: &Settings) -> Option<(String, String)> {
        self.0.iter().rev().find_map(|(app, _)| {
            let rule = s.app_voices.iter().find(|v| v.app == *app)?;
            presets::find(s, &rule.preset)?;
            Some((app.clone(), rule.preset.clone()))
        })
    }

    /// Switches to the voice of the app that listens, or back to the user's own voice. Returns
    /// whether anything changed. A voice the user picks meanwhile is left alone.
    pub fn follow(&self, s: &mut Settings) -> bool {
        let want = self.wanted(s);
        if want == s.before_app.as_ref().map(|b| (b.app.clone(), b.preset.clone())) {
            return false;
        }
        let own = match s.before_app.take() {
            Some(b) if b.preset == s.preset => {
                // The preset may have been deleted since, but its sound is still the user's.
                let known = presets::find(s, &b.old_preset).is_some();
                (if known { b.old_preset } else { String::new() }, b.old_voice)
            }
            _ => (s.preset.clone(), s.voice()),
        };
        match want.and_then(|(app, preset)| Some((presets::find(s, &preset)?, app, preset))) {
            Some((voice, app, preset)) => {
                s.set_voice(voice);
                s.preset = preset.clone();
                s.before_app = Some(BeforeApp { app, preset, old_preset: own.0, old_voice: own.1 });
            }
            None => {
                s.preset = own.0;
                s.set_voice(own.1);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{AppVoice, SavedPreset};

    fn rules(all: &[(&str, &str)]) -> Settings {
        let app_voices = all.iter().map(|(a, p)| AppVoice { app: a.to_string(), name: a.to_string(), preset: p.to_string() }).collect();
        Settings { app_voices, ..Settings::default() }
    }

    /// One look at which apps listen.
    fn see(l: &mut Listeners, s: &mut Settings, now: &[&str]) -> String {
        l.update(&now.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        l.follow(s);
        if let Some(b) = s.before_app.as_ref().filter(|b| b.preset == s.preset) {
            assert_eq!(s.voice(), presets::find(s, &b.preset).unwrap());
        }
        s.preset.clone()
    }

    #[test]
    fn an_app_brings_its_voice_and_takes_it_away() {
        let (mut l, mut s) = (Listeners::default(), rules(&[("obs", "Radio host"), ("zoom", "Podcast")]));
        let own = s.clone();
        assert_eq!(see(&mut l, &mut s, &["other"]), "Natural");
        assert_eq!(see(&mut l, &mut s, &["other", "obs"]), "Radio host");
        // The one that started last wins, and the first gets its voice back.
        assert_eq!(see(&mut l, &mut s, &["zoom", "obs"]), "Podcast");
        // A short break is not the end of a call.
        assert_eq!(see(&mut l, &mut s, &["obs"]), "Podcast");
        assert_eq!(see(&mut l, &mut s, &["zoom", "obs"]), "Podcast");
        for _ in 0..3 {
            see(&mut l, &mut s, &["obs"]);
        }
        assert_eq!(s.preset, "Radio host");
        for _ in 0..3 {
            see(&mut l, &mut s, &[]);
        }
        assert_eq!(s, own);
    }

    #[test]
    fn a_voice_without_a_name_comes_back_too() {
        let (mut l, mut s) = (Listeners::default(), rules(&[("obs", "Radio host")]));
        s.preset.clear();
        s.noise.strength = 33.0;
        let own = s.clone();
        see(&mut l, &mut s, &["obs"]);
        assert_ne!(s.noise.strength, 33.0);
        // VoiceClear closes meanwhile, and the app is gone when it starts again.
        let mut l = Listeners::default();
        see(&mut l, &mut s, &[]);
        assert_eq!(s, own);
    }

    #[test]
    fn what_the_user_picks_meanwhile_stays() {
        let (mut l, mut s) = (Listeners::default(), rules(&[("obs", "Radio host"), ("zoom", "Podcast")]));
        see(&mut l, &mut s, &["obs"]);
        s.set_voice(presets::find(&s, "Warm").unwrap());
        s.preset = "Warm".into();
        assert_eq!(see(&mut l, &mut s, &["obs"]), "Warm");
        // The next app still gets its voice, and "Warm" is now what to go back to.
        assert_eq!(see(&mut l, &mut s, &["obs", "zoom"]), "Podcast");
        for _ in 0..3 {
            see(&mut l, &mut s, &[]);
        }
        assert_eq!((s.preset.as_str(), s.before_app.is_none()), ("Warm", true));
    }

    #[test]
    fn changing_the_list_works_at_once() {
        let (mut l, mut s) = (Listeners::default(), rules(&[]));
        assert_eq!(see(&mut l, &mut s, &["obs"]), "Natural");
        s.app_voices = rules(&[("obs", "Giant")]).app_voices;
        assert_eq!(see(&mut l, &mut s, &["obs"]), "Giant");
        s.app_voices[0].preset = "Warm".into();
        assert_eq!(see(&mut l, &mut s, &["obs"]), "Warm");
        // A preset that is gone counts as no choice.
        s.app_voices[0].preset = "Gone".into();
        assert_eq!(see(&mut l, &mut s, &["obs"]), "Natural");
        s.app_voices[0].preset = "Warm".into();
        see(&mut l, &mut s, &["obs"]);
        s.app_voices.clear();
        assert_eq!(see(&mut l, &mut s, &["obs"]), "Natural");
        assert!(s.before_app.is_none());
    }

    #[test]
    fn going_back_to_a_preset_that_was_deleted() {
        let (mut l, mut s) = (Listeners::default(), rules(&[("obs", "Radio host")]));
        let mut mine = SavedPreset { name: "Mine".into(), ..Default::default() };
        mine.voice.noise.strength = 10.0;
        s.set_voice(mine.voice.clone());
        s.presets.push(mine);
        s.preset = "Mine".into();
        see(&mut l, &mut s, &["obs"]);
        s.presets.clear();
        for _ in 0..3 {
            see(&mut l, &mut s, &[]);
        }
        assert_eq!((s.preset.as_str(), s.noise.strength), ("", 10.0));
    }
}
