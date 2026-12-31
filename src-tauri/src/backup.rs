//! Backup and restore: the settings, presets, hotkeys and sounds in one file.
//!
//! The file is a first line, the length of a JSON head, the head, and then the bytes of every
//! sound in the order of the head's list. Sounds can be large, so they are copied piece by piece.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use voiceclear_engine::settings::{BeforeApp, Key, SavedPreset, Settings};
use voiceclear_engine::{presets, sounds};

use crate::{share, App};

const FIRST_LINE: &[u8] = b"VoiceClear backup 1\n";
const EXTENSION: &str = "vcbackup";
const HEAD_LIMIT: u32 = 32 << 20;

/// The backup the user picked and has not yet agreed to restore.
#[derive(Default)]
pub struct Picked(Mutex<Option<PathBuf>>);

#[derive(Serialize, Deserialize)]
struct Head {
    /// Seconds since 1970.
    made: u64,
    settings: Settings,
    /// The size of each sound in `settings.sounds`.
    sizes: Vec<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    file: String,
    sounds: usize,
    /// Sounds on the soundboard whose files are gone.
    missing: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct About {
    file: String,
    made: u64,
    sounds: usize,
    presets: usize,
}

/// Writes a backup and returns how many sounds were missing.
fn write(path: &Path, mut settings: Settings, folder: &Path, made: u64) -> Result<usize> {
    // An app's voice is only on for now; the backup gets the user's own.
    if let Some(b) = settings.before_app.take() {
        settings.preset = b.old_preset;
        settings.set_voice(b.old_voice);
    }
    let all = settings.sounds.len();
    let mut files = Vec::new();
    settings.sounds.retain(|s| {
        let file = File::open(folder.join(&s.id)).ok().filter(|_| is_id(&s.id));
        let size = file.as_ref().and_then(|f| f.metadata().ok()).map(|m| m.len());
        file.zip(size).map(|f| files.push(f)).is_some()
    });
    let missing = all - files.len();
    let head = serde_json::to_vec(&Head { made, settings, sizes: files.iter().map(|f| f.1).collect() })?;

    // Renamed into place, so an older backup is only replaced by a complete one.
    let mut unfinished = path.as_os_str().to_owned();
    unfinished.push(".tmp");
    let unfinished = Leftover(vec![unfinished.into()]);
    let mut out = BufWriter::new(File::create(&unfinished.0[0])?);
    out.write_all(FIRST_LINE)?;
    out.write_all(&(head.len() as u32).to_le_bytes())?;
    out.write_all(&head)?;
    for (file, size) in files {
        ensure!(io::copy(&mut file.take(size), &mut out)? == size, "a sound changed while it was being saved");
    }
    out.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    std::fs::rename(&unfinished.0[0], path)?;
    Ok(missing)
}

/// Files that are deleted if something goes wrong before they are renamed.
struct Leftover(Vec<PathBuf>);
impl Drop for Leftover {
    fn drop(&mut self) {
        for f in &self.0 {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// Sound ids become file names, and a backup may come from anywhere.
fn is_id(id: &str) -> bool {
    id.split_once('.').is_some_and(|(name, ext)| {
        !name.is_empty() && name.len() < 40 && name.chars().all(|c| c.is_ascii_digit()) && sounds::EXTENSIONS.contains(&ext)
    })
}

/// Reads and checks everything but the sounds themselves.
fn open(path: &Path) -> Result<(Head, BufReader<File>)> {
    let file = File::open(path).context("The file could not be opened")?;
    let total = file.metadata()?.len();
    let mut file = BufReader::new(file);
    let mut start = [0; FIRST_LINE.len() + 4];
    if file.read_exact(&mut start).is_err() || !start.starts_with(b"VoiceClear backup ") {
        bail!("This is not a VoiceClear backup");
    }
    ensure!(start.starts_with(FIRST_LINE), "This backup needs a newer VoiceClear");
    let len = u32::from_le_bytes([start[start.len() - 4], start[start.len() - 3], start[start.len() - 2], start[start.len() - 1]]);
    let damaged = "This backup is damaged or incomplete";
    ensure!(len <= HEAD_LIMIT, damaged);
    let mut head = Vec::new();
    (&mut file).take(len as u64).read_to_end(&mut head)?;
    ensure!(head.len() == len as usize, damaged);
    let head: Head = serde_json::from_slice(&head).context("This backup needs a newer VoiceClear, or it is damaged")?;
    let ids: HashSet<_> = head.settings.sounds.iter().map(|s| &s.id).collect();
    let sounds = head.sizes.iter().try_fold(0u64, |sum, n| sum.checked_add(*n));
    ensure!(
        ids.len() == head.settings.sounds.len()
            && ids.iter().all(|id| is_id(id))
            && head.sizes.len() == ids.len()
            && sounds.and_then(|n| n.checked_add(start.len() as u64 + len as u64)) == Some(total),
        damaged
    );
    Ok((head, file))
}

/// Puts the sounds of a backup into the sounds folder. Nothing there changes unless all of them
/// can be read.
fn unpack(path: &Path, folder: &Path) -> Result<Settings> {
    let (head, mut file) = open(path)?;
    std::fs::create_dir_all(folder)?;
    let mut new = Leftover(Vec::new());
    for (sound, size) in head.settings.sounds.iter().zip(&head.sizes) {
        // The extension stays last, because it says how to read the sound.
        let part = folder.join(format!("new-{}", sound.id));
        new.0.extend([part.clone(), sounds::ready_file(&part)]);
        let mut out = File::create(&part)?;
        ensure!(io::copy(&mut (&mut file).take(*size), &mut out)? == *size, "This backup is incomplete");
        drop(out);
        sounds::open(&part).with_context(|| format!("The sound \"{}\" in this backup is damaged", sound.name))?;
    }
    for sound in &head.settings.sounds {
        let (part, to) = (folder.join(format!("new-{}", sound.id)), folder.join(&sound.id));
        std::fs::rename(&part, &to)?;
        // Without it, the ready-to-play copy is made again the first time the sound plays.
        let ready = sounds::ready_file(&to);
        if std::fs::rename(sounds::ready_file(&part), &ready).is_err() {
            let _ = std::fs::remove_file(ready);
        }
    }
    Ok(head.settings)
}

/// The settings to use after a restore. Devices belong to this PC, so those stay, and so do
/// sounds and presets that the backup does not have.
fn merge(old: Settings, now: &Settings) -> Settings {
    let mut s = old;
    let within = |v: f32, lo: f32, hi: f32| if v.is_finite() { v.clamp(lo, hi) } else { 0.0 };
    s.input_gain_db = within(s.input_gain_db, -20.0, 20.0);
    s.output_gain_db = within(s.output_gain_db, -20.0, 20.0);
    s.sounds_volume_db = within(s.sounds_volume_db, -30.0, 6.0);
    s.monitor = now.monitor.clone();
    s.echo.device = now.echo.device.clone();
    s.input_device = now.input_device.clone();
    s.phone_name = now.phone_name.clone();
    s.output_device = now.output_device.clone();
    (s.enabled, s.muted) = (now.enabled, now.muted);

    s.set_voice(presets::clean(SavedPreset { voice: s.voice(), ..SavedPreset::default() }).voice);
    s.presets = std::mem::take(&mut s.presets).into_iter().map(presets::clean).collect();
    for sound in &mut s.sounds {
        sound.name = sound.name.chars().filter(|c| !c.is_control()).take(60).collect();
        sound.volume_db = within(sound.volume_db, -30.0, 6.0);
    }

    let same = |a: &Key, b: &Key| (a.code, a.ctrl, a.alt, a.shift) == (b.code, b.ctrl, b.alt, b.shift);
    let mut used: Vec<Key> = [&s.mute_key, &s.talk_key, &s.stop_key].into_iter().flatten().cloned().collect();
    used.extend(s.sounds.iter().filter_map(|s| s.key.clone()));
    used.extend(s.preset_keys.iter().map(|p| p.key.clone()));
    for sound in &now.sounds {
        if !s.sounds.iter().any(|o| o.id == sound.id) {
            let mut sound = sound.clone();
            // One key does one thing, and the backup's keys win.
            sound.key = sound.key.filter(|k| !used.iter().any(|u| same(u, k)));
            s.sounds.push(sound);
        }
    }
    for preset in &now.presets {
        if !s.presets.iter().any(|o| o.name == preset.name) {
            s.presets.push(preset.clone());
        }
    }
    s.push_to_talk &= s.talk_key.is_some();

    // An app's voice stays on until that app stops listening. After it comes the restored voice.
    s.before_app = now.before_app.as_ref().map(|b| BeforeApp { old_preset: s.preset.clone(), old_voice: s.voice(), ..b.clone() });
    if s.before_app.is_some() {
        s.preset = now.preset.clone();
        s.set_voice(now.voice());
    }
    s
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn owner(window: &WebviewWindow) -> isize {
    window.hwnd().map_or(0, |h| h.0 as isize)
}

/// Saves everything in one file. Returns nothing if the user cancelled.
#[tauri::command]
pub async fn save_backup(app: AppHandle, window: WebviewWindow) -> Result<Option<Saved>, String> {
    let owner = owner(&window);
    tauri::async_runtime::spawn_blocking(move || {
        let Some(path) = share::ask_where(owner, "Save a backup", "VoiceClear backup", EXTENSION, "VoiceClear.vcbackup")? else { return Ok(None) };
        let state = app.state::<App>();
        let settings = state.engine.settings();
        let made = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs();
        let all = settings.sounds.len();
        let missing = write(&path, settings, &state.sounds_folder(), made).map_err(|e| format!("Could not save the backup: {e:#}"))?;
        Ok(Some(Saved { file: name_of(&path), sounds: all - missing, missing }))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Lets the user pick a backup and says what is in it. Changes nothing yet.
#[tauri::command]
pub async fn pick_backup(app: AppHandle, window: WebviewWindow) -> Result<Option<About>, String> {
    let owner = owner(&window);
    tauri::async_runtime::spawn_blocking(move || {
        let Some(path) = share::ask_which(owner, "Restore a backup", "VoiceClear backup", EXTENSION)? else { return Ok(None) };
        let (head, _) = open(&path).map_err(|e| e.to_string())?;
        let about = About { file: name_of(&path), made: head.made, sounds: head.sizes.len(), presets: head.settings.presets.len() };
        *app.state::<Picked>().0.lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
        Ok(Some(about))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Restores the backup that was picked.
#[tauri::command]
pub async fn restore_backup(app: AppHandle, window: WebviewWindow, picked: State<'_, Picked>) -> Result<(), String> {
    let path = picked.0.lock().unwrap_or_else(|e| e.into_inner()).take().ok_or("Choose a backup first")?;
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<App>();
        let restored = unpack(&path, &state.sounds_folder()).map_err(|e| e.to_string())?;
        state.engine.stop_sounds();
        let settings = merge(restored, &state.engine.settings());
        *state.before_key.lock().unwrap_or_else(|e| e.into_inner()) = None;
        crate::show_look(&window, &settings.theme);
        state.engine.update(settings.clone());
        state.save();
        let _ = app.emit("settings", settings);
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use voiceclear_engine::settings::{PresetKey, Sound};
    use voiceclear_engine::{export, SAMPLE_RATE};

    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Self {
            let f = std::env::temp_dir().join(format!("voiceclear-backup-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&f);
            std::fs::create_dir_all(&f).unwrap();
            Folder(f)
        }
        fn files(&self) -> Vec<String> {
            let mut all: Vec<_> = std::fs::read_dir(&self.0).unwrap().map(|f| name_of(&f.unwrap().path())).collect();
            all.sort();
            all
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn key(code: u16) -> Key {
        Key { code, label: format!("{code}"), ..Key::default() }
    }

    fn sound(folder: &Folder, id: &str, seconds: usize) -> Sound {
        let wave: Vec<f32> = (0..seconds * SAMPLE_RATE).map(|i| (i as f32 * 0.05).sin() * 0.4).collect();
        std::fs::write(folder.0.join(id), export::wav(&wave)).unwrap();
        Sound { id: id.into(), name: format!("Sound {id}"), key: Some(key(id.as_bytes()[0] as u16)), start: 0.5, ..Sound::default() }
    }

    #[test]
    fn a_backup_brings_everything_back_and_loses_nothing() {
        let (old_pc, new_pc) = (Folder::new("old"), Folder::new("new"));
        let file = old_pc.0.join("a.vcbackup");
        let saved = |name: &str, about: &str| SavedPreset { name: name.into(), about: about.into(), ..SavedPreset::default() };
        let mut old = Settings {
            theme: "volt".into(),
            stop_key: Some(key(120)),
            input_device: Some("Old mic".into()),
            presets: vec![saved("Mine", "old")],
            preset_keys: vec![PresetKey { preset: "Mine".into(), key: key(121) }],
            sounds: vec![sound(&old_pc, "1.wav", 2), sound(&old_pc, "2.wav", 1), Sound { id: "3.wav".into(), ..Sound::default() }],
            ..Settings::default()
        };
        old.noise.strength = 42.0;
        assert_eq!(write(&file, old.clone(), &old_pc.0, 7).unwrap(), 1);
        assert_eq!(old_pc.files(), ["1.wav", "2.wav", "a.vcbackup"]);
        assert_eq!(open(&file).unwrap().0.made, 7);

        let mut kept = sound(&new_pc, "9.wav", 1);
        kept.key = Some(key(120));
        let now = Settings {
            input_device: Some("New mic".into()),
            muted: true,
            presets: vec![saved("Mine", "new"), saved("Other", "")],
            sounds: vec![kept],
            ..Settings::default()
        };
        let s = merge(unpack(&file, &new_pc.0).unwrap(), &now);
        assert_eq!(new_pc.files(), ["1.wav", "1.wav.pcm", "2.wav", "2.wav.pcm", "9.wav"]);
        assert_eq!(std::fs::read(new_pc.0.join("1.wav")).unwrap(), std::fs::read(old_pc.0.join("1.wav")).unwrap());
        assert_eq!(s.sounds[..2], old.sounds[..2]);
        assert_eq!((s.sounds.len(), &s.sounds[2].id[..], &s.sounds[2].key), (3, "9.wav", &None));
        assert_eq!((&s.theme[..], s.noise.strength, &s.stop_key, &s.preset_keys), ("volt", 42.0, &old.stop_key, &old.preset_keys));
        assert_eq!((s.input_device.as_deref(), s.muted), (Some("New mic"), true));
        let about: Vec<_> = s.presets.iter().map(|p| (&p.name[..], &p.about[..])).collect();
        assert_eq!(about, [("Mine", "old"), ("Other", "")]);
    }

    #[test]
    fn an_apps_voice_is_neither_saved_nor_ended() {
        let folder = Folder::new("app");
        let file = folder.0.join("a.vcbackup");
        let mut s = Settings { preset: "Radio host".into(), ..Settings::default() };
        s.before_app = Some(BeforeApp { app: "a.exe".into(), preset: "Radio host".into(), old_preset: "Warm".into(), ..BeforeApp::default() });
        write(&file, s.clone(), &folder.0, 0).unwrap();
        let back = open(&file).unwrap().0.settings;
        assert_eq!((&back.preset[..], back.before_app.is_none()), ("Warm", true));
        let merged = merge(Settings { preset: "Podcast".into(), ..back }, &s);
        assert_eq!((&merged.preset[..], &merged.before_app.unwrap().old_preset[..]), ("Radio host", "Podcast"));
    }

    #[test]
    fn wrong_damaged_and_hostile_files_change_nothing() {
        let folder = Folder::new("bad");
        let file = folder.0.join("a.vcbackup");
        let s = Settings { sounds: vec![sound(&folder, "1.wav", 1), sound(&folder, "2.wav", 1)], ..Settings::default() };
        write(&file, s, &folder.0, 0).unwrap();
        let good = std::fs::read(&file).unwrap();
        let target = Folder::new("bad-target");
        let refuse = |bytes: &[u8], why: &str| {
            std::fs::write(&file, bytes).unwrap();
            let e = unpack(&file, &target.0).unwrap_err().to_string();
            assert!(e.contains(why), "{e}");
            assert!(target.files().is_empty());
        };
        refuse(b"", "not a VoiceClear backup");
        refuse(b"RIFF, a sound file that is long enough", "not a VoiceClear backup");
        refuse(b"VoiceClear backup 2\n1234", "newer");
        refuse(&good[..good.len() - 1], "damaged");
        refuse(&good[..100], "damaged");
        refuse(&[&good[..], b"x"].concat(), "damaged");
        let at = good.windows(4).rposition(|w| w == b"RIFF").unwrap();
        let mut broken = good.clone();
        broken[at..at + 2000].fill(0);
        refuse(&broken, "Sound 2.wav");
        // Same length, so only the name is wrong.
        for id in ["..\\\\.wav", "../1.wav", "C:1.wav", "1.exe", "1.wav.exe", "2.wav"] {
            let text = String::from_utf8_lossy(&good[24..]).split("RIFF").next().unwrap().replacen("\"1.wav\"", &format!("\"{id}\""), 1);
            let sounds = good.windows(4).position(|w| w == b"RIFF").unwrap();
            refuse(&[FIRST_LINE, &(text.len() as u32).to_le_bytes(), text.as_bytes(), &good[sounds..]].concat(), "damaged");
        }
    }
}
