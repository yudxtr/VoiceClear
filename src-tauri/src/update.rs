//! Updates: looks for a newer release on GitHub and installs it when the user agrees.
//!
//! An update is only accepted if it is signed with the key that belongs to the public key in
//! `tauri.conf.json`, so nobody else can publish one, not even with access to the downloads.

use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::App;

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// The running version.
    current: String,
    /// The newer version, once one was found.
    version: Option<String>,
    notes: String,
    checking: bool,
    /// Whether GitHub has answered since the app started.
    checked: bool,
    /// Share of the download that has arrived, 0..=1, while it runs.
    progress: Option<f32>,
    error: Option<String>,
}

#[derive(Default)]
pub struct Updates {
    status: Mutex<Status>,
    found: Mutex<Option<Update>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn change(app: &AppHandle, f: impl FnOnce(&mut Status)) -> Status {
    let status = {
        let updates = app.state::<Updates>();
        let mut s = lock(&updates.status);
        f(&mut s);
        s.current = app.package_info().version.to_string();
        s.clone()
    };
    let _ = app.emit("update", &status);
    status
}

async fn look(app: &AppHandle) -> Result<Status, tauri_plugin_updater::Error> {
    // By default the update restarts the app with the arguments of this run, and "--tray" would
    // leave the user looking for the window. Restart it without any.
    let handle = app.clone();
    let updater = app
        .updater_builder()
        .timeout(Duration::from_secs(300))
        .restart_after_install(false)
        .installer_arg("/R")
        .on_before_exit(move || handle.state::<App>().save())
        .build()?;
    let found = updater.check().await?;
    let news = found.as_ref().map(|u| (u.version.clone(), u.body.clone().unwrap_or_default()));
    *lock(&app.state::<Updates>().found) = found;
    Ok(change(app, |s| {
        s.checked = true;
        (s.version, s.notes) = match news {
            Some((version, notes)) => (Some(version), notes),
            None => (None, String::new()),
        };
    }))
}

#[tauri::command]
pub fn get_update(app: AppHandle) -> Status {
    change(&app, |_| {})
}

/// Looks for an update now. `asked` means the user pressed the button, so failing is news.
pub async fn check(app: &AppHandle, asked: bool) -> Status {
    {
        let updates = app.state::<Updates>();
        let s = lock(&updates.status);
        if s.checking || s.progress.is_some() {
            return s.clone();
        }
    }
    change(app, |s| (s.checking, s.error) = (true, None));
    let result = look(app).await;
    change(app, |s| {
        s.checking = false;
        if let Err(e) = result {
            log::warn!("could not look for updates: {e}");
            if asked {
                s.error = Some("Could not reach GitHub. Check your internet connection, then try again".into());
            }
        }
    })
}

#[tauri::command]
pub async fn check_update(app: AppHandle) -> Status {
    check(&app, true).await
}

/// Downloads the update, checks its signature, and starts the installer, which closes the app
/// and opens the new version. Only returns if something went wrong.
#[tauri::command]
pub async fn install_update(app: AppHandle, updates: State<'_, Updates>) -> Result<(), String> {
    let Some(update) = lock(&updates.found).clone() else { return Err("There is no update to install".into()) };
    {
        let mut s = lock(&updates.status);
        if s.progress.is_some() {
            return Ok(());
        }
        (s.progress, s.error) = (Some(0.0), None);
    }
    change(&app, |_| {});
    let (mut done, mut told) = (0usize, 0.0f32);
    let bytes = update
        .download(
            |part, total| {
                done += part;
                let share = total.map_or(0.0, |t| done as f32 / t.max(1) as f32).min(1.0);
                if share - told >= 0.01 {
                    told = share;
                    change(&app, |s| s.progress = Some(share));
                }
            },
            || {},
        )
        .await;
    let result = bytes.and_then(|b| update.install(b));
    if let Err(e) = result {
        log::warn!("could not install the update: {e}");
        change(&app, |s| {
            s.progress = None;
            s.error = Some("The update did not install. Try again, or download it from the website".into());
        });
    }
    Ok(())
}

/// Looks shortly after the start, then every six hours, unless the user turned it off.
pub fn watch(app: &AppHandle, found: impl Fn(&AppHandle, &str)) {
    std::thread::sleep(Duration::from_secs(20));
    let mut told = String::new();
    loop {
        if app.state::<App>().engine.settings().check_updates {
            let status = tauri::async_runtime::block_on(check(app, false));
            if let Some(v) = status.version.filter(|v| *v != told) {
                found(app, &v);
                told = v;
            }
        }
        std::thread::sleep(Duration::from_secs(6 * 60 * 60));
    }
}
