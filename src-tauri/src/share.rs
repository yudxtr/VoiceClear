//! Files the user saves: presets for sending a voice to a friend, and recorded clips.

use std::path::PathBuf;
use std::ptr::null;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State, WebviewWindow};
use voiceclear_engine::settings::SavedPreset;
use voiceclear_engine::{export, presets, SAMPLE_RATE};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Controls::Dialogs::{
    CommDlgExtendedError, GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY,
    OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OPENFILENAMEW,
};

use crate::App;

const KIND: &str = "voiceclear-preset";
pub const EXTENSION: &str = "voiceclear";

#[derive(Serialize, Deserialize)]
struct File {
    #[serde(rename = "type")]
    kind: String,
    version: u32,
    preset: SavedPreset,
}

fn write(preset: SavedPreset) -> serde_json::Result<String> {
    serde_json::to_string_pretty(&File { kind: KIND.into(), version: 1, preset })
}

fn read(text: &str) -> Result<SavedPreset, String> {
    let text = text.trim_start_matches('\u{FEFF}');
    // Look at the kind first, so a wrong file and a newer file get different answers.
    let any: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
    if any["type"] != KIND {
        return Err("This is not a VoiceClear preset".into());
    }
    match serde_json::from_value::<File>(any) {
        Ok(f) if f.version == 1 => Ok(presets::clean(f.preset)),
        _ => Err("This preset needs a newer VoiceClear, or the file is damaged".into()),
    }
}

/// A file name that Windows accepts.
fn file_name(name: &str, extension: &str) -> String {
    let name: String = name.chars().map(|c| if c.is_control() || r#"\/:*?"<>|"#.contains(c) { '-' } else { c }).collect();
    let name = name.trim().trim_end_matches('.');
    format!("{}.{extension}", if name.is_empty() { "preset" } else { name })
}

/// The Windows "Save as" dialog. Returns `None` if the user cancels.
pub fn ask_where(owner: isize, title: &str, kind: &str, extension: &str, suggestion: &str) -> Result<Option<PathBuf>, String> {
    ask(owner, title, kind, extension, suggestion, true)
}

/// The Windows "Open" dialog. Returns `None` if the user cancels.
pub fn ask_which(owner: isize, title: &str, kind: &str, extension: &str) -> Result<Option<PathBuf>, String> {
    ask(owner, title, kind, extension, "", false)
}

fn ask(owner: isize, title: &str, kind: &str, extension: &str, suggestion: &str, save: bool) -> Result<Option<PathBuf>, String> {
    let wide = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    let mut path = vec![0u16; 4096];
    let suggestion = wide(suggestion);
    path[..suggestion.len()].copy_from_slice(&suggestion);
    let filter = wide(&format!("{kind}\0*.{extension}\0\0"));
    let (title, extension) = (wide(&format!("{title}\0")), wide(&format!("{extension}\0")));
    let mut ask: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ask.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    ask.hwndOwner = owner as HWND;
    ask.lpstrFilter = filter.as_ptr();
    ask.lpstrFile = path.as_mut_ptr();
    ask.nMaxFile = path.len() as u32;
    ask.lpstrInitialDir = null();
    ask.lpstrTitle = title.as_ptr();
    ask.lpstrDefExt = extension.as_ptr();
    ask.Flags = OFN_EXPLORER | OFN_HIDEREADONLY | OFN_NOCHANGEDIR | if save { OFN_OVERWRITEPROMPT } else { OFN_FILEMUSTEXIST };
    if unsafe { if save { GetSaveFileNameW(&mut ask) } else { GetOpenFileNameW(&mut ask) } } == 0 {
        return match unsafe { CommDlgExtendedError() } {
            0 => Ok(None),
            e => Err(format!("Windows could not open the file dialog (error {e})")),
        };
    }
    let end = path.iter().position(|c| *c == 0).unwrap_or(path.len());
    Ok(Some(PathBuf::from(String::from_utf16_lossy(&path[..end]))))
}

/// Saves a preset as a file. Returns the file's name, or nothing if the user cancelled.
#[tauri::command]
pub async fn export_preset(app: AppHandle, window: WebviewWindow, name: String) -> Result<Option<String>, String> {
    let settings = app.state::<App>().engine.settings();
    let voice = presets::find(&settings, &name).ok_or("Choose a preset first")?;
    let about = settings.presets.iter().find(|p| p.name == name).map(|p| p.about.clone());
    let about = about.or_else(|| presets::all().iter().find(|p| p.name == name).map(|p| p.about.into()));
    let text = write(SavedPreset { name: name.clone(), about: about.unwrap_or_default(), voice }).map_err(|e| e.to_string())?;
    let owner = window.hwnd().map_or(0, |h| h.0 as isize);
    tauri::async_runtime::spawn_blocking(move || {
        let suggestion = file_name(&name, EXTENSION);
        let Some(path) = ask_where(owner, "Share preset", "VoiceClear preset", EXTENSION, &suggestion)? else { return Ok(None) };
        std::fs::write(&path, text).map_err(|e| format!("Could not save the file: {e}"))?;
        Ok(path.file_name().map(|n| n.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Saves the recorded clip as others would hear it with the present filters. Returns the file's
/// name, or nothing if the user cancelled.
#[tauri::command]
pub async fn save_clip(app: AppHandle, window: WebviewWindow) -> Result<Option<String>, String> {
    let engine = &app.state::<App>().engine;
    let (settings, clip) = (engine.settings(), engine.clip());
    if clip.len() < SAMPLE_RATE / 2 {
        return Err("Record your voice first".into());
    }
    let owner = window.hwnd().map_or(0, |h| h.0 as isize);
    tauri::async_runtime::spawn_blocking(move || {
        let name = if settings.preset.is_empty() { "Recording".into() } else { format!("Recording, {}", settings.preset) };
        let Some(path) = ask_where(owner, "Save recording", "Sound file", "wav", &file_name(&name, "wav"))? else { return Ok(None) };
        let voice = export::voice(&settings, &clip).map_err(|e| format!("Could not make the file: {e:#}"))?;
        std::fs::write(&path, export::wav(&voice)).map_err(|e| format!("Could not save the file: {e}"))?;
        Ok(path.file_name().map(|n| n.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Checks a preset file someone sent. The window adds the result to the user's presets.
#[tauri::command]
pub fn import_preset(app: State<App>, text: &str) -> Result<SavedPreset, String> {
    let mut preset = read(text)?;
    preset.name = presets::free_name(&app.engine.settings(), &preset.name);
    Ok(preset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_preset_survives_the_trip_through_a_file() {
        for p in presets::all() {
            let sent = SavedPreset { name: p.name.into(), about: p.about.into(), voice: p.settings.voice() };
            assert_eq!(read(&write(sent.clone()).unwrap()), Ok(sent));
        }
    }

    #[test]
    fn wrong_and_hostile_files_are_refused_or_tamed() {
        for text in ["", "hello", "[]", "{}", "null", r#"{"type":"other"}"#, r#"{"noise":{}}"#] {
            assert!(read(text).unwrap_err().contains("not a VoiceClear preset"), "{text}");
        }
        let with = |preset: &str, v: u32| read(&format!(r#"{{"type":"voiceclear-preset","version":{v},"preset":{preset}}}"#));
        assert!(with(r#"{"name":"x","voice":{"effect":{"kind":"fromTheFuture"}}}"#, 1).unwrap_err().contains("newer"));
        assert!(with(r#"{"name":"x"}"#, 2).unwrap_err().contains("newer"));
        assert!(with(r#"{"name":"x","voice":{"compressor":{"makeupDb":"loud"}}}"#, 1).is_err());
        let p = with(r#"{"name":"<b>x</b>","voice":{"compressor":{"makeupDb":1e39},"eq":{"bands":[]}},"extra":1}"#, 1).unwrap();
        assert_eq!((p.voice.compressor.makeup_db <= 18.0, p.voice.eq.bands.len()), (true, 7));
        // Missing filters come from "Natural".
        assert_eq!(with(r#"{"name":"x"}"#, 1).unwrap().voice, presets::natural().voice());
        assert!(read(&format!("\u{FEFF}{}", write(SavedPreset::default()).unwrap())).is_ok());
    }

    #[test]
    fn file_names_are_ones_windows_accepts() {
        assert_eq!(file_name("Deep & smooth", EXTENSION), "Deep & smooth.voiceclear");
        assert_eq!(file_name(r#"a/b\c:"d"?."#, EXTENSION), "a-b-c--d--.voiceclear");
        assert_eq!(file_name("..", EXTENSION), "preset.voiceclear");
        assert_eq!(file_name("Recording, a/b", "wav"), "Recording, a-b.wav");
    }
}
