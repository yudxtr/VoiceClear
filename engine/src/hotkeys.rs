//! Global hotkeys for mute, push-to-talk, sounds and presets.
//!
//! Asks Windows whether the chosen keys are down, about 100 times a second. Nothing is hooked
//! or blocked, no other key is ever looked at, and games keep receiving every key.

use std::time::{Duration, Instant};

use crate::settings::{Key, Settings};

/// Keeps the mic open a little after the talk key is released, so word endings survive.
const TALK_TAIL: Duration = Duration::from_millis(250);

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    ToggleMute,
    StopSounds,
    Talk(bool),
    Sound(String),
    Preset(String),
}

struct Binding {
    key: Key,
    action: Action,
    /// Whether the key was down last time. Starts true, so the key press that sets a hotkey
    /// does not also trigger it.
    down: bool,
    blocked: bool,
}

#[derive(Default)]
pub struct Hotkeys {
    bindings: Vec<Binding>,
    talking: bool,
    talk_until: Option<Instant>,
}

const SHIFT: u16 = 0x10;
const CTRL: u16 = 0x11;
const ALT: u16 = 0x12;

impl Hotkeys {
    pub fn configure(&mut self, s: &Settings) {
        let mut wanted = Vec::new();
        wanted.extend(s.mute_key.clone().map(|k| (k, Action::ToggleMute)));
        wanted.extend(s.stop_key.clone().map(|k| (k, Action::StopSounds)));
        if s.push_to_talk {
            wanted.extend(s.talk_key.clone().map(|k| (k, Action::Talk(true))));
        }
        for sound in &s.sounds {
            wanted.extend(sound.key.clone().map(|k| (k, Action::Sound(sound.id.clone()))));
        }
        wanted.extend(s.preset_keys.iter().map(|p| (p.key.clone(), Action::Preset(p.preset.clone()))));
        let same = wanted.len() == self.bindings.len()
            && wanted.iter().zip(&self.bindings).all(|((k, a), b)| *k == b.key && *a == b.action);
        if !same {
            self.bindings = wanted
                .into_iter()
                .map(|(key, action)| Binding { key, action, down: true, blocked: true })
                .collect();
        }
    }

    /// Ignores keys that are down right now until they are released.
    pub fn rearm(&mut self) {
        for b in &mut self.bindings {
            (b.down, b.blocked) = (true, true);
        }
    }

    /// Compares the keyboard with last time and returns what to do.
    pub fn poll(&mut self, is_down: impl Fn(u16) -> bool, now: Instant) -> Vec<Action> {
        let held = |k: &Key| {
            is_down(k.code)
                && (!k.ctrl || is_down(CTRL))
                && (!k.alt || is_down(ALT))
                && (!k.shift || is_down(SHIFT))
        };
        let modifiers = |k: &Key| k.ctrl as u8 + k.alt as u8 + k.shift as u8;
        let down: Vec<bool> = self.bindings.iter().map(|b| held(&b.key)).collect();
        let mut out = Vec::new();
        let mut talk = false;
        for i in 0..self.bindings.len() {
            // With both "1" and "Ctrl+1" set, Ctrl+1 must only trigger the second.
            let key = &self.bindings[i].key;
            let outranked = (0..down.len()).any(|j| {
                let other = &self.bindings[j].key;
                down[j] && other.code == key.code && modifiers(other) > modifiers(key)
            });
            let b = &mut self.bindings[i];
            let pressed = down[i] && !b.down;
            if !down[i] {
                b.blocked = false;
            }
            b.down = down[i];
            match b.action {
                Action::Talk(_) => talk |= down[i] && !b.blocked,
                _ if pressed && !outranked => out.push(b.action.clone()),
                _ => {}
            }
        }
        if talk {
            self.talk_until = Some(now + TALK_TAIL);
        }
        let talking = self.talk_until.is_some_and(|t| now < t);
        if talking != self.talking {
            self.talking = talking;
            out.push(Action::Talk(talking));
        }
        out
    }
}

#[cfg(windows)]
pub fn is_down(code: u16) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    unsafe { GetAsyncKeyState(code as i32) < 0 }
}

#[cfg(not(windows))]
pub fn is_down(_: u16) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{PresetKey, Sound};

    fn key(code: u16, ctrl: bool) -> Option<Key> {
        Some(Key { code, ctrl, ..Key::default() })
    }

    #[test]
    fn keys_trigger_once_per_press_and_talk_while_held() {
        let s = Settings {
            mute_key: key(0x78, false),
            stop_key: key(0x77, false),
            push_to_talk: true,
            talk_key: key(5, false),
            sounds: vec![
                Sound { id: "a".into(), key: key(0x31, false), ..Sound::default() },
                Sound { id: "b".into(), key: key(0x31, true), ..Sound::default() },
            ],
            preset_keys: vec![PresetKey { preset: "Monster".into(), key: key(0x79, false).unwrap() }],
            ..Settings::default()
        };
        let mut h = Hotkeys::default();
        h.configure(&s);
        let start = Instant::now();
        let mut at = |ms: u64, keys: &[u16]| {
            h.configure(&s);
            h.poll(|k| keys.contains(&k), start + Duration::from_millis(ms))
        };
        // Still down from being chosen: nothing happens until it is released.
        assert_eq!(at(0, &[0x78, 5]), vec![]);
        assert_eq!(at(10, &[]), vec![]);
        assert_eq!(at(20, &[0x78]), vec![Action::ToggleMute]);
        assert_eq!(at(30, &[0x78]), vec![]);
        assert_eq!(at(40, &[]), vec![]);
        assert_eq!(at(50, &[0x31]), vec![Action::Sound("a".into())]);
        assert_eq!(at(60, &[CTRL]), vec![]);
        assert_eq!(at(70, &[CTRL, 0x31]), vec![Action::Sound("b".into())]);
        assert_eq!(at(72, &[0x79]), vec![Action::Preset("Monster".into())]);
        assert_eq!(at(74, &[0x79]), vec![]);
        assert_eq!(at(76, &[0x77]), vec![Action::StopSounds]);
        assert_eq!(at(78, &[0x77]), vec![]);
        // Holding another key, such as Shift to sprint, does not get in the way of talking.
        assert_eq!(at(80, &[5, SHIFT]), vec![Action::Talk(true)]);
        assert_eq!(at(900, &[5]), vec![]);
        assert_eq!(at(1000, &[]), vec![]);
        assert_eq!(at(1200, &[]), vec![Action::Talk(false)]);
    }

    #[test]
    fn turning_push_to_talk_off_releases_the_talk_key() {
        let mut s = Settings { push_to_talk: true, talk_key: key(5, false), ..Settings::default() };
        let mut h = Hotkeys::default();
        let start = Instant::now();
        h.configure(&s);
        h.poll(|_| false, start);
        assert_eq!(h.poll(|k| k == 5, start), vec![Action::Talk(true)]);
        s.push_to_talk = false;
        h.configure(&s);
        assert_eq!(h.poll(|k| k == 5, start + TALK_TAIL), vec![Action::Talk(false)]);
    }
}
