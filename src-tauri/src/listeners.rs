//! Which apps are using a microphone, for giving each its own voice.
//!
//! Windows' audio system is asked, once a second and only if the user chose a voice for an app.
//! Nothing about it is kept or sent.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use voiceclear_engine::app_voices::Listeners;
use windows::core::Interface;
use windows::Win32::Media::Audio::{
    eCapture, AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator,
    DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED};
use windows_sys::Win32::Foundation::{CloseHandle, BOOL, HWND, INVALID_HANDLE_VALUE, LPARAM};
use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindow, GetWindowLongW, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible, GWL_EXSTYLE,
    GW_OWNER, WS_EX_TOOLWINDOW,
};

use crate::windows::wide;
use crate::App;

/// The browser inside other apps. It listens on behalf of the app that started it.
const WEBVIEW: &str = "msedgewebview2.exe";
/// Parts of Windows with a window of their own. Nobody calls with these.
const WINDOWS: [&str; 7] = [
    "explorer.exe", "applicationframehost.exe", "textinputhost.exe", "systemsettings.exe", "svchost.exe", "taskmgr.exe",
    "shellexperiencehost.exe",
];

struct Com(bool);
impl Com {
    fn start() -> Self {
        // Fails if this thread uses COM in another way already, which works just as well.
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() }
        }
    }
}

/// The processes that have a microphone, or have it open right now with `only_active`.
fn recording(only_active: bool) -> windows::core::Result<Vec<u32>> {
    let mut found = Vec::new();
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = all.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        for d in 0..devices.GetCount()? {
            // A device can disappear at any moment; the others still count.
            let sessions = devices
                .Item(d)
                .and_then(|d| d.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None))
                .and_then(|m| m.GetSessionEnumerator());
            let Ok(sessions) = sessions else { continue };
            for i in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(s) = sessions.GetSession(i) else { continue };
                if only_active && s.GetState().map_or(true, |state| state != AudioSessionStateActive) {
                    continue;
                }
                if let Ok(pid) = s.cast::<IAudioSessionControl2>().and_then(|s| s.GetProcessId()) {
                    if pid != 0 && !found.contains(&pid) {
                        found.push(pid);
                    }
                }
            }
        }
    }
    Ok(found)
}

/// The file a process was started from.
fn program(pid: u32) -> Option<PathBuf> {
    let mut name = [0u16; 1024];
    let mut len = name.len() as u32;
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let ok = QueryFullProcessImageNameW(process, 0, name.as_mut_ptr(), &mut len);
        CloseHandle(process);
        (ok != 0).then(|| PathBuf::from(String::from_utf16_lossy(&name[..len as usize])))
    }
}

fn id_of(program: &Path) -> String {
    program.file_name().unwrap_or_default().to_string_lossy().to_lowercase()
}

/// The parent of every process.
fn parents() -> HashMap<u32, u32> {
    let mut all = HashMap::new();
    unsafe {
        let list = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if list == INVALID_HANDLE_VALUE {
            return all;
        }
        let mut p: PROCESSENTRY32W = std::mem::zeroed();
        p.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(list, &mut p);
        while more != 0 {
            all.insert(p.th32ProcessID, p.th32ParentProcessID);
            more = Process32NextW(list, &mut p);
        }
        CloseHandle(list);
    }
    all
}

/// The app that a process belongs to.
fn app_of(pid: u32, program: impl Fn(u32) -> Option<PathBuf>, parents: impl FnOnce() -> HashMap<u32, u32>) -> Option<PathBuf> {
    let mut file = program(pid)?;
    if id_of(&file) == WEBVIEW {
        let parents = parents();
        let mut at = pid;
        for _ in 0..8 {
            at = *parents.get(&at)?;
            file = program(at)?;
            if id_of(&file) != WEBVIEW {
                return Some(file);
            }
        }
        return None;
    }
    Some(file)
}

/// The apps behind some processes, without VoiceClear itself.
fn apps(pids: Vec<u32>) -> Vec<PathBuf> {
    let own = std::env::current_exe().map(|p| id_of(&p)).unwrap_or_default();
    let mut found: Vec<PathBuf> = Vec::new();
    for pid in pids {
        let Some(file) = app_of(pid, program, parents) else { continue };
        let id = id_of(&file);
        if id != own && id != "voiceclear.exe" && !found.iter().any(|f| id_of(f) == id) {
            found.push(file);
        }
    }
    found
}

/// The processes with a normal window, in front first.
fn with_windows() -> Vec<u32> {
    unsafe extern "system" fn each(window: HWND, found: LPARAM) -> BOOL {
        let found = &mut *(found as *mut Vec<u32>);
        let tool = GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0;
        if IsWindowVisible(window) != 0 && !tool && GetWindow(window, GW_OWNER).is_null() && GetWindowTextLengthW(window) > 0 {
            let mut pid = 0;
            GetWindowThreadProcessId(window, &mut pid);
            if pid != 0 && !found.contains(&pid) {
                found.push(pid);
            }
        }
        1
    }
    let mut found: Vec<u32> = Vec::new();
    unsafe { EnumWindows(Some(each), &raw mut found as LPARAM) };
    found
}

/// The name an app gives itself, such as "OBS Studio" for obs64.exe.
fn name_of(program: &Path) -> String {
    let described = unsafe { description(program) }.unwrap_or_default();
    let words: String = described.chars().filter(|c| !c.is_control()).collect();
    let short: String = words.trim().chars().take(50).collect();
    if short.is_empty() {
        program.file_stem().unwrap_or_default().to_string_lossy().into_owned()
    } else {
        short
    }
}

unsafe fn description(program: &Path) -> Option<String> {
    let file = wide(program);
    let size = GetFileVersionInfoSizeW(file.as_ptr(), std::ptr::null_mut());
    if size == 0 {
        return None;
    }
    let mut data = vec![0u8; size as usize];
    if GetFileVersionInfoW(file.as_ptr(), 0, size, data.as_mut_ptr().cast()) == 0 {
        return None;
    }
    let read = |what: &str| {
        let (mut at, mut len) = (std::ptr::null_mut::<c_void>(), 0u32);
        let found = VerQueryValueW(data.as_ptr().cast(), wide(what).as_ptr(), &mut at, &mut len) != 0;
        (found && !at.is_null() && len > 0).then_some((at, len as usize))
    };
    let (languages, bytes) = read(r"\VarFileInfo\Translation")?;
    if bytes < 4 {
        return None;
    }
    let language = std::slice::from_raw_parts(languages.cast::<u16>(), 2);
    let (text, len) = read(&format!(r"\StringFileInfo\{:04x}{:04x}\FileDescription", language[0], language[1]))?;
    let text = String::from_utf16_lossy(std::slice::from_raw_parts(text.cast::<u16>(), len));
    Some(text.trim_end_matches('\0').to_string())
}

#[derive(Serialize, Debug)]
pub struct Listed {
    app: String,
    name: String,
}

/// The apps to choose from: those that use a microphone first, then those with a window.
fn choices() -> Vec<Listed> {
    let _com = Com::start();
    let mut pids = recording(false).unwrap_or_default();
    pids.extend(with_windows());
    apps(pids)
        .iter()
        .map(|file| Listed { app: id_of(file), name: name_of(file) })
        .filter(|a| !WINDOWS.contains(&a.app.as_str()))
        .collect()
}

#[tauri::command]
pub async fn list_apps() -> Result<Vec<Listed>, String> {
    tauri::async_runtime::spawn_blocking(choices).await.map_err(|e| e.to_string())
}

/// Changes the voice when an app starts or stops listening, for as long as VoiceClear runs.
pub fn watch(app: &AppHandle) {
    let _com = Com::start();
    let state = app.state::<App>();
    let mut listeners = Listeners::default();
    let mut warned = false;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let s = state.engine.settings();
        if s.app_voices.is_empty() {
            listeners = Listeners::default();
            if s.before_app.is_none() {
                continue;
            }
        } else {
            match recording(true) {
                Ok(pids) => listeners.update(&apps(pids).iter().map(|f| id_of(f)).collect::<Vec<_>>()),
                Err(e) => {
                    if !std::mem::replace(&mut warned, true) {
                        log::warn!("could not see which apps use a microphone: {e}");
                    }
                    continue;
                }
            }
        }
        // Looked up again, as the user may have changed something meanwhile.
        let mut s = state.engine.settings();
        if listeners.follow(&mut s) {
            // A preset key must not go back to a voice from before this.
            *state.before_key.lock().unwrap_or_else(|e| e.into_inner()) = None;
            state.engine.update(s.clone());
            let _ = app.emit("settings", s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_browser_inside_an_app_counts_as_the_app() {
        let program = |pid| match pid {
            1 => Some(PathBuf::from(r"C:\Apps\Teams\ms-teams.exe")),
            2 | 3 | 5 => Some(PathBuf::from(r"C:\Edge\msedgewebview2.exe")),
            4 => Some(PathBuf::from(r"C:\OBS\OBS64.exe")),
            _ => None,
        };
        let parents = || HashMap::from([(3, 2), (2, 1), (5, 5), (4, 1)]);
        let app = |pid| app_of(pid, program, parents).map(|p| id_of(&p));
        assert_eq!(app(3).as_deref(), Some("ms-teams.exe"));
        assert_eq!(app(4).as_deref(), Some("obs64.exe"));
        // A parent that is gone, or circles, must not hang or guess.
        assert_eq!((app(5), app(9)), (None, None));
    }

    #[test]
    fn reads_real_programs() {
        let explorer = Path::new(&std::env::var("SystemRoot").unwrap()).join("explorer.exe");
        assert!(name_of(&explorer).len() > 3 && name_of(&explorer) != "explorer", "{}", name_of(&explorer));
        assert_eq!(name_of(Path::new(r"C:\nothing\My App.exe")), "My App");
        let own = program(std::process::id()).unwrap();
        assert_eq!(id_of(&own), id_of(&std::env::current_exe().unwrap()));
        assert!(parents().contains_key(&std::process::id()));
        for c in choices() {
            assert!(!c.name.is_empty() && c.app.ends_with(".exe") && c.app != "voiceclear.exe", "{c:?}");
        }
    }
}
