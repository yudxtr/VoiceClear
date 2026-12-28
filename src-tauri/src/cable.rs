//! Sets up VB-CABLE, the virtual mic: downloads it from its maker, opens its own setup, restarts
//! the PC and checks that sound gets through.
//!
//! Its licence does not allow other installers to include it, so nothing is bundled and nothing
//! is installed silently: the user sees and confirms VB-Audio's own setup.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use anyhow::{bail, ensure, Context, Result};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use voiceclear_engine::cable::{self, Check};

use crate::{startup, windows, App};

const PAGE: &str = "https://vb-audio.com/Cable/";
const FILES: &str = "https://download.vb-audio.com/Download_CABLE/";
/// The newest package when this was written, in case the page cannot be read.
const KNOWN_PACK: u32 = 46;
const SETUP: &str = "VBCABLE_Setup_x64.exe";
/// Windows starts the app with this after a restart that the user asked for here.
pub const ARGUMENT: &str = "--cable";

#[derive(Serialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Stage {
    #[default]
    Idle,
    Downloading,
    /// VB-Audio's setup window is open.
    Setup,
}

#[derive(Default)]
pub struct Cable {
    stage: Mutex<Stage>,
    error: Mutex<Option<String>>,
    /// Installed since the app started.
    just_installed: AtomicBool,
    after_restart: AtomicBool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    stage: Stage,
    error: Option<String>,
    installed: bool,
    /// Installed from here, and not yet found working.
    just_installed: bool,
    /// Installed, but Windows has not restarted since.
    restart_due: bool,
    /// The user restarted the PC from here, so go on with the check. Only told once.
    after_restart: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn status(app: &AppHandle) -> Status {
    let c = app.state::<Cable>();
    let installed = windows::cable_installed();
    let since_start = windows::cable_installed_at().zip(windows::started_at()).is_some_and(|(i, s)| i > s);
    let (stage, error) = (*lock(&c.stage), lock(&c.error).clone());
    Status {
        stage,
        error,
        installed,
        just_installed: c.just_installed.load(Relaxed),
        restart_due: installed && since_start,
        after_restart: c.after_restart.load(Relaxed),
    }
}

fn change(app: &AppHandle, stage: Stage, error: Option<String>) {
    let c = app.state::<Cable>();
    *lock(&c.stage) = stage;
    *lock(&c.error) = error;
    let _ = app.emit("cable", status(app));
}

/// Windows started the app again after the restart.
pub fn continue_setup(app: &AppHandle) {
    app.state::<Cable>().after_restart.store(true, Relaxed);
    let _ = app.emit("cable", status(app));
}

#[tauri::command]
pub fn get_cable(app: AppHandle) -> Status {
    let status = status(&app);
    app.state::<Cable>().after_restart.store(false, Relaxed);
    status
}

#[tauri::command]
pub async fn check_cable(app: AppHandle) -> Result<Check, String> {
    let result = tauri::async_runtime::spawn_blocking(cable::check).await.map_err(|e| e.to_string())?;
    if result == Check::Working {
        app.state::<Cable>().just_installed.store(false, Relaxed);
    }
    Ok(result)
}

/// Returns when VB-Audio's setup has closed.
#[tauri::command]
pub async fn install_cable(app: AppHandle) {
    {
        let c = app.state::<Cable>();
        let mut stage = lock(&c.stage);
        if *stage != Stage::Idle {
            return;
        }
        *stage = Stage::Downloading;
    }
    change(&app, Stage::Downloading, None);
    let error = match install(&app).await {
        Ok(()) => None,
        Err(e) => {
            log::warn!("could not install VB-CABLE: {e:#}");
            Some(e.to_string())
        }
    };
    change(&app, Stage::Idle, error);
}

async fn install(app: &AppHandle) -> Result<()> {
    let zip = download().await.context("Could not download VB-CABLE. Check your internet connection, then try again")?;
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let dir = Folder::new().context("Could not unpack VB-CABLE")?;
        let setup = unpack(&zip, &dir.0).context("Could not unpack VB-CABLE")?;
        windows::check_signature(&setup, "burel")
            .context("The download is not signed by VB-Audio, so it was not opened")?;
        change(&app, Stage::Setup, None);
        let before = windows::cable_installed_at();
        let window = app.get_webview_window("main").and_then(|w| w.hwnd().ok()).map_or(0, |h| h.0 as isize);
        if !windows::run_as_admin(&setup, window).context("Windows could not open the VB-CABLE setup")? {
            bail!("Windows needs your permission to install VB-CABLE, so nothing was installed");
        }
        ensure!(windows::cable_installed(), "The setup closed without installing. Click Install Driver in its window");
        // Opening the setup again and closing it changes nothing.
        if before.is_none() || before != windows::cable_installed_at() {
            app.state::<Cable>().just_installed.store(true, Relaxed);
        }
        Ok(())
    })
    .await?
}

fn client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder().https_only(true).user_agent("VoiceClear").timeout(Duration::from_secs(120)).build()
}

/// The number of the newest package that VB-Audio's page links to.
fn newest_pack(page: &str) -> Option<u32> {
    page.split("VBCABLE_Driver_Pack")
        .skip(1)
        .filter_map(|rest| rest.split_once(".zip")?.0.parse().ok())
        .max()
}

async fn find_pack(client: &reqwest::Client) -> Result<u32> {
    let page = client.get(PAGE).send().await?.error_for_status()?.text().await?;
    newest_pack(&page).context("the page has no download")
}

async fn download() -> Result<Vec<u8>> {
    let client = client()?;
    let newest = find_pack(&client).await.unwrap_or_else(|e| {
        log::warn!("could not look for the newest VB-CABLE: {e:#}");
        KNOWN_PACK
    });
    let mut answer = client.get(format!("{FILES}VBCABLE_Driver_Pack{newest}.zip")).send().await?.error_for_status()?;
    let mut zip = Vec::new();
    while let Some(part) = answer.chunk().await? {
        zip.extend_from_slice(&part);
        ensure!(zip.len() < 50_000_000, "the download is far too big");
    }
    Ok(zip)
}

/// A new folder of our own that is deleted afterwards.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Result<Self> {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("voiceclear-cable-{}", now.as_micros()));
        std::fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Returns the setup program.
fn unpack(zip: &[u8], dir: &Path) -> Result<PathBuf> {
    let file = dir.join("pack.zip");
    std::fs::write(&file, zip)?;
    // Part of Windows since 2018.
    let done = windows::hidden(&mut Command::new(windows::system_program("tar.exe")))
        .arg("-xf")
        .arg(&file)
        .arg("-C")
        .arg(dir)
        .status()?;
    ensure!(done.success(), "the package is damaged");
    let setup = dir.join(SETUP);
    ensure!(setup.is_file(), "the package has no {SETUP}");
    Ok(setup)
}

/// Restarts Windows, and opens the app on its settings page afterwards. Programs with unsaved
/// work can still stop the restart, because it is not forced.
#[tauri::command]
pub fn restart_pc(app: AppHandle) -> Result<(), String> {
    app.state::<App>().save();
    if let Err(e) = startup::open_once(&app.package_info().name, ARGUMENT) {
        log::warn!("the app will not open by itself after the restart: {e:#}");
    }
    let done = windows::hidden(&mut Command::new(windows::system_program("shutdown.exe"))).args(["/r", "/t", "0"]).status();
    match done {
        Ok(s) if s.success() => Ok(()),
        _ => Err("Windows did not restart. Restart it from the Start menu".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_newest_package() {
        let page = r#"<a href="https://x/VBCABLE_Driver_Pack43.zip">old</a> <a href="https://x/VBCABLE_Driver_Pack46.zip">
            VBCABLE_Driver_Pack46.zip</a> VBCABLE_Driver_Pack999.exe VBCABLE_Driver_Pack../../evil.zip"#;
        assert_eq!(newest_pack(page), Some(46));
        assert_eq!(newest_pack("nothing here"), None);
    }

    /// Needs the internet: `cargo test -p voiceclear -- --ignored newest_package_online`
    #[test]
    #[ignore]
    fn newest_package_online() {
        let found = tauri::async_runtime::block_on(async { find_pack(&client().unwrap()).await }).unwrap();
        println!("newest package: {found}");
        assert!(found >= KNOWN_PACK);
    }

    /// Needs VB-Audio's package in `vb-cable/`, which is not part of the project.
    #[test]
    #[ignore]
    fn opens_only_what_vb_audio_signed() {
        let dir = Folder::new().unwrap();
        let zip = std::fs::read("../vb-cable/VBCABLE_Driver_Pack45.zip").unwrap();
        let setup = unpack(&zip, &dir.0).unwrap();
        windows::check_signature(&setup, "burel").unwrap();
        assert!(windows::check_signature(&setup, "someone else").is_err());

        let mut bytes = std::fs::read(&setup).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 1;
        let changed = dir.0.join("changed.exe");
        std::fs::write(&changed, bytes).unwrap();
        assert!(windows::check_signature(&changed, "burel").is_err());
        assert!(windows::check_signature(&std::env::current_exe().unwrap(), "burel").is_err());

        assert!(unpack(b"not a zip", &dir.0).is_err());
        let path = dir.0.clone();
        drop(dir);
        assert!(!path.exists());
    }
}
