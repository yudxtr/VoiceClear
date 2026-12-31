#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backup;
mod cable;
mod indicator;
mod link;
mod listeners;
mod phone;
mod share;
mod startup;
mod tray;
mod update;
mod windows;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use tauri::ipc::{InvokeBody, Request, Response};
use indicator::Sign;
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, RunEvent, State};
use tauri::window::Color;
use tauri::{Theme, WebviewWindow, WebviewWindowBuilder, Window, WindowEvent};
use tauri_plugin_opener::OpenerExt;
use voiceclear_engine::engine::{self, Devices, Engine, Snapshot};
use voiceclear_engine::hotkeys::{self, Action, Hotkeys};
use voiceclear_engine::phone::{LONGEST_NAME, PHONE};
use voiceclear_engine::presets::{self, Preset};
use voiceclear_engine::settings::{Settings, ShowIndicator, Sound, Voice};
use voiceclear_engine::sounds;
use voiceclear_engine::tune::{self, Tuned};

pub struct App {
    pub engine: Engine,
    /// The preset and filters from before a preset key was pressed.
    before_key: Mutex<Option<(String, Voice)>>,
    file: PathBuf,
    saved: Mutex<Settings>,
    /// The user is choosing a hotkey, so hotkeys must not act.
    choosing_key: AtomicBool,
    /// Where the window was when it closed.
    place: Mutex<Option<Place>>,
    /// A window is being created, so a second quick click must not create another.
    opening: AtomicBool,
}

struct Place {
    at: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    maximized: bool,
}

impl App {
    fn sound_file(&self, id: &str) -> Result<PathBuf, String> {
        // Ids are file names made by `add_sound`; never let one point anywhere else.
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '.') || id.starts_with('.') {
            return Err("unknown sound".into());
        }
        Ok(self.sounds_folder().join(id))
    }

    fn sounds_folder(&self) -> PathBuf {
        self.file.with_file_name("sounds")
    }

    /// Writes the settings if they changed since the last write.
    pub fn save(&self) {
        let now = self.engine.settings();
        let mut saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        if *saved == now {
            return;
        }
        match write_settings(&self.file, &now) {
            Ok(()) => *saved = now,
            Err(e) => log::warn!("could not save settings: {e:#}"),
        }
    }
}

fn write_settings(file: &Path, s: &Settings) -> anyhow::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Replace in one step, so a crash never leaves a half-written file.
    let tmp = file.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(s)?)?;
    std::fs::rename(&tmp, file)?;
    Ok(())
}

fn read_settings(file: &Path) -> Settings {
    let Ok(bytes) = std::fs::read(file) else { return Settings::default() };
    serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        log::warn!("settings file is damaged, using defaults: {e}");
        let _ = std::fs::rename(file, file.with_extension("damaged.json"));
        Settings::default()
    })
}

#[tauri::command]
fn get_settings(app: State<App>) -> Settings {
    app.engine.settings()
}

#[tauri::command]
fn get_presets() -> Vec<Preset> {
    presets::all()
}

#[tauri::command]
fn set_settings(window: WebviewWindow, app: State<App>, settings: Settings) {
    let now = app.engine.settings();
    if settings.theme != now.theme {
        show_look(&window, &settings.theme);
    }
    app.engine.update(accept(settings, &now));
}

fn show_look(window: &WebviewWindow, theme: &str) {
    let look = Look::of(theme);
    let _ = window.set_theme(Some(look.title_bar()));
    let _ = window.set_background_color(Some(look.background));
}

/// What Windows needs to know about a theme. The rest of its colours are in style.css.
struct Look {
    name: &'static str,
    light: bool,
    /// Shown until the page has loaded.
    background: Color,
}

const LOOKS: [Look; 8] = [
    Look { name: "studio", light: false, background: Color(0x10, 0x13, 0x15, 255) },
    Look { name: "midnight", light: false, background: Color(0x0a, 0x0f, 0x1e, 255) },
    Look { name: "nebula", light: false, background: Color(0x11, 0x0c, 0x1c, 255) },
    Look { name: "sunset", light: false, background: Color(0x1a, 0x10, 0x13, 255) },
    Look { name: "volt", light: false, background: Color(0, 0, 0, 255) },
    Look { name: "redjo", light: false, background: Color(0x0d, 0x09, 0x09, 255) },
    Look { name: "daylight", light: true, background: Color(0xf1, 0xf4, 0xf2, 255) },
    Look { name: "cloud", light: true, background: Color(0xee, 0xf0, 0xfa, 255) },
];

impl Look {
    fn of(name: &str) -> &'static Look {
        LOOKS.iter().find(|l| l.name == name).unwrap_or(&LOOKS[0])
    }

    fn title_bar(&self) -> Theme {
        if self.light { Theme::Light } else { Theme::Dark }
    }
}

/// Checks the settings from the window against those in use.
fn accept(mut settings: Settings, now: &Settings) -> Settings {
    // Without a key there would be no way to talk.
    settings.push_to_talk &= settings.talk_key.is_some();
    settings.phone_name = settings.phone_name.map(|name| {
        let name: String = name.trim().chars().filter(|c| !c.is_control()).take(LONGEST_NAME).collect();
        if name.is_empty() { PHONE.into() } else { name }
    });
    // The window may not have heard yet that an app started or stopped listening. Its voice is
    // then an old one, which must not come back.
    let by = |s: &Settings| s.before_app.as_ref().map(|b| (b.app.clone(), b.preset.clone()));
    if by(&settings) != by(now) {
        settings.preset = now.preset.clone();
        settings.set_voice(now.voice());
    }
    settings.before_app = now.before_app.clone();
    settings
}

#[tauri::command]
fn get_levels(app: State<App>) -> Snapshot {
    app.engine.snapshot()
}

fn text(e: anyhow::Error) -> String {
    format!("{e:#}")
}

#[tauri::command]
fn start_recording(app: State<App>) -> Result<(), String> {
    app.engine.start_recording().map_err(text)
}

#[tauri::command]
fn stop_recording(app: State<App>) {
    app.engine.stop_recording();
}

#[tauri::command]
async fn start_preview(app: State<'_, App>, original: bool) -> Result<(), String> {
    app.engine.start_preview(original).map_err(text)
}

#[tauri::command]
fn stop_preview(app: State<App>) {
    app.engine.stop_preview();
}

#[tauri::command]
async fn tune_voice(app: State<'_, App>) -> Result<Tuned, String> {
    app.engine.stop_recording();
    let clip = app.engine.clip();
    tauri::async_runtime::spawn_blocking(move || tune::tune(&clip))
        .await
        .map_err(|e| e.to_string())?
        .map_err(text)
}

/// Receives a sound file's bytes, with its name in a header.
#[tauri::command]
async fn add_sound(app: AppHandle, request: Request<'_>) -> Result<Sound, String> {
    let InvokeBody::Raw(bytes) = request.body() else { return Err("no file received".into()) };
    let header = |name: &str| request.headers().get(name).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let ext = header("extension").to_ascii_lowercase();
    if !sounds::EXTENSIONS.contains(&ext.as_str()) {
        return Err(format!("Use one of these file types: {}", sounds::EXTENSIONS.join(", ")));
    }
    let bytes = bytes.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<App>();
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
        let id = format!("{}.{ext}", now.as_micros());
        let file = state.sound_file(&id)?;
        let write = || -> anyhow::Result<()> {
            std::fs::create_dir_all(file.parent().unwrap_or(&file))?;
            std::fs::write(&file, bytes)?;
            sounds::open(&file)?;
            Ok(())
        };
        if let Err(e) = write() {
            let _ = std::fs::remove_file(&file);
            log::warn!("could not add a sound: {e:#}");
            return Err("This file could not be read as sound".to_string());
        }
        Ok(Sound { id, ..Sound::default() })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Deletes the app's own copy; the file the user added it from is untouched.
#[tauri::command]
fn remove_sound(app: State<App>, id: &str) -> Result<(), String> {
    let file = app.sound_file(id)?;
    app.engine.remove_sound(id);
    for f in [sounds::ready_file(&file), file] {
        match std::fs::remove_file(f) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
            _ => {}
        }
    }
    Ok(())
}

/// Plays or stops a sound. Reads it from disk, so call this off the main thread.
fn play_or_stop(app: &AppHandle, id: &str) -> Result<(), String> {
    let state = app.state::<App>();
    let file = state.sound_file(id)?;
    let part = state.engine.settings().sounds.iter().find(|s| s.id == id).map(|s| (s.start, s.end));
    let (start, end) = part.unwrap_or_default();
    state.engine.toggle_sound(id, || sounds::open_part(&file, start, end)).map_err(text)
}

/// The length of a sound in samples, and the shape of a part of it, for the trim window.
#[tauri::command]
async fn sound_shape(app: AppHandle, id: String, from: usize, to: Option<usize>, count: usize) -> Result<(usize, Vec<f32>), String> {
    let file = app.state::<App>().sound_file(&id)?;
    let read = move || Ok((sounds::length(&file)?, sounds::shape(&file, from, to.unwrap_or(usize::MAX), count)?));
    tauri::async_runtime::spawn_blocking(read)
        .await
        .map_err(|e| e.to_string())?
        .map_err(text)
}

/// Some of a sound's samples, 48 kHz mono, 16-bit. The trim window plays them itself, so that
/// people in a call do not hear it.
#[tauri::command]
async fn sound_part(app: AppHandle, id: String, from: usize, to: usize) -> Result<Response, String> {
    let file = app.state::<App>().sound_file(&id)?;
    let to = to.min(from.saturating_add(10 * voiceclear_engine::SAMPLE_RATE));
    let part = tauri::async_runtime::spawn_blocking(move || sounds::read(&file, from, to)).await;
    let part = part.map_err(|e| e.to_string())?.map_err(text)?;
    Ok(Response::new(part.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()))
}

#[tauri::command]
async fn toggle_sound(app: AppHandle, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || play_or_stop(&app, &id)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn stop_sounds(app: State<App>) {
    app.engine.stop_sounds();
}

#[tauri::command]
fn choosing_key(app: State<App>, on: bool) {
    app.choosing_key.store(on, Relaxed);
}

#[tauri::command]
fn get_startup(app: AppHandle) -> bool {
    startup::is_on(&app.package_info().name)
}

#[tauri::command]
fn set_startup(app: AppHandle, on: bool) -> Result<(), String> {
    startup::set(&app.package_info().name, on).map_err(text)
}

fn toggle_mute(app: &AppHandle) {
    let state = app.state::<App>();
    let mut s = state.engine.settings();
    s.muted = !s.muted;
    let muted = s.muted;
    state.engine.update(s);
    let _ = app.emit("muted", muted);
}

/// A preset key chooses its preset; pressing it again goes back to the voice from before.
fn choose_preset(app: &AppHandle, name: &str) {
    let state = app.state::<App>();
    let mut s = state.engine.settings();
    let mut before = state.before_key.lock().unwrap_or_else(|e| e.into_inner());
    if s.preset == name {
        let Some((name, voice)) = before.take() else { return };
        s.preset = name;
        s.set_voice(voice);
    } else {
        let Some(voice) = presets::find(&s, name) else { return };
        *before = Some((std::mem::replace(&mut s.preset, name.into()), s.voice()));
        s.set_voice(voice);
    }
    state.engine.update(s.clone());
    let _ = app.emit("settings", s);
}

/// Chooses a preset, and leaves it alone if it is on already.
fn use_preset(app: &AppHandle, name: &str) {
    if app.state::<App>().engine.settings().preset != name {
        choose_preset(app, name);
    }
}

/// What the sign on the screen should show.
fn wanted_sign(s: &Settings, talking: bool) -> Option<(Sign, voiceclear_engine::settings::Corner)> {
    let sign = match (s.muted, s.push_to_talk && !talking) {
        (true, _) => Sign::Muted,
        (false, true) => Sign::Waiting,
        (false, false) => Sign::Live,
    };
    let show = match s.indicator.show {
        ShowIndicator::Never => false,
        ShowIndicator::Muted => sign == Sign::Muted,
        ShowIndicator::Always => true,
    };
    (s.enabled && show).then_some((sign, s.indicator.corner))
}

fn watch_hotkeys(app: &AppHandle) {
    let state = app.state::<App>();
    let mut keys = Hotkeys::default();
    let mut version = 0;
    let mut settings = state.engine.settings();
    let mut talking = false;
    let (mut sign, mut refreshed) = (None, Instant::now());
    loop {
        std::thread::sleep(Duration::from_millis(10));
        let want = wanted_sign(&settings, talking);
        // Now and then, so it stays above windows that opened since.
        if want != sign || (sign.is_some() && refreshed.elapsed() > Duration::from_secs(2)) {
            (sign, refreshed) = (want, Instant::now());
            let _ = app.run_on_main_thread(move || indicator::show(want));
        }
        if state.choosing_key.load(Relaxed) {
            keys.rearm();
            continue;
        }
        let now = state.engine.version();
        if now != version {
            version = now;
            settings = state.engine.settings();
            keys.configure(&settings);
        }
        for action in keys.poll(hotkeys::is_down, Instant::now()) {
            match action {
                Action::ToggleMute => toggle_mute(app),
                Action::StopSounds => state.engine.stop_sounds(),
                Action::Talk(on) => {
                    talking = on;
                    state.engine.set_talking(on);
                }
                Action::Preset(name) => choose_preset(app, &name),
                Action::Sound(id) => {
                    let app = app.clone();
                    std::thread::spawn(move || {
                        if let Err(e) = play_or_stop(&app, &id) {
                            log::warn!("could not play a sound: {e}");
                        }
                    });
                }
            }
        }
    }
}

#[tauri::command]
async fn list_devices() -> Result<Devices, String> {
    tauri::async_runtime::spawn_blocking(engine::list_devices)
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn open_help(app: AppHandle, page: &str) -> Result<(), String> {
    let url = match page {
        "cable" => "https://www.vb-cable.com",
        "sound" => "ms-settings:sound",
        "micPrivacy" => "ms-settings:privacy-microphone",
        "website" => "https://yudxtr.github.io/VoiceClear/",
        _ => return Err("unknown page".into()),
    };
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

/// Shows the window, creating it if it is closed.
fn show_window(app: &AppHandle) {
    fn show(w: &WebviewWindow) {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
    if app.state::<App>().opening.swap(true, Relaxed) {
        return;
    }
    let app = app.clone();
    // Creating a window inside an event handler would lock up on Windows.
    std::thread::spawn(move || {
        if let Some(w) = app.get_webview_window("main") {
            show(&w);
        } else if let Some(config) = app.config().app.windows.first() {
            let look = Look::of(&app.state::<App>().engine.settings().theme);
            let window = WebviewWindowBuilder::from_config(&app, config).and_then(|b| {
                b.theme(Some(look.title_bar()))
                    .background_color(look.background)
                    .initialization_script(format!("window.THEME = '{}'", look.name))
                    .build()
            });
            match window {
                Ok(w) => {
                    restore_place(&app, &w);
                    show(&w);
                }
                Err(e) => log::warn!("could not open the window: {e}"),
            }
        }
        app.state::<App>().opening.store(false, Relaxed);
    });
}

fn restore_place(app: &AppHandle, w: &WebviewWindow) {
    let state = app.state::<App>();
    let place = state.place.lock().unwrap_or_else(|e| e.into_inner());
    let Some(p) = &*place else { return };
    // The screen it was on may have been unplugged.
    let on_screen = w.available_monitors().unwrap_or_default().iter().any(|m| {
        let (x, y) = (p.at.x + 60 - m.position().x, p.at.y + 10 - m.position().y);
        x >= 0 && y >= 0 && x < m.size().width as i32 && y < m.size().height as i32
    });
    if p.maximized {
        let _ = w.maximize();
    } else if on_screen {
        let _ = w.set_size(p.size);
        let _ = w.set_position(p.at);
    }
}

/// The window is closing. The microphone keeps working from the tray, and closing the window
/// for real, instead of hiding it, frees the browser that draws it.
fn window_closing(window: &Window) {
    let state = window.state::<App>();
    state.engine.forget_clip();
    state.choosing_key.store(false, Relaxed);
    if window.is_minimized().unwrap_or(false) {
        return;
    }
    if let (Ok(at), Ok(size)) = (window.outer_position(), window.inner_size()) {
        let maximized = window.is_maximized().unwrap_or(false);
        *state.place.lock().unwrap_or_else(|e| e.into_inner()) = Some(Place { at, size, maximized });
    }
}

fn main() {
    env_logger::Builder::new().filter_level(log::LevelFilter::Warn).init();

    tauri::Builder::default()
        // Two copies would both talk into the same virtual cable.
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if args.iter().any(|a| a == cable::ARGUMENT) {
                cable::continue_setup(app);
            }
            show_window(app);
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(update::Updates::default())
        .manage(cable::Cable::default())
        .manage(link::Links::default())
        .manage(backup::Picked::default())
        .manage(phone::Phone::default())
        .setup(|app| {
            let file = app.path().app_config_dir()?.join("settings.json");
            let first_run = !file.exists();
            let settings = read_settings(&file);
            if first_run && !cfg!(debug_assertions) {
                // Ready after the next restart too. Only once, so switching it off is respected.
                match write_settings(&file, &settings) {
                    Ok(()) => {
                        let _ = startup::set(&app.package_info().name, true);
                    }
                    Err(e) => log::warn!("could not save settings: {e:#}"),
                }
            }
            if std::env::args().any(|a| a == cable::ARGUMENT) {
                cable::continue_setup(app.handle());
            }
            let in_tray = std::env::args().any(|a| a == "--tray") && !settings.show_at_startup;
            app.manage(App {
                engine: Engine::start(settings.clone()),
                before_key: Mutex::new(None),
                file,
                saved: Mutex::new(settings),
                choosing_key: AtomicBool::new(false),
                place: Mutex::new(None),
                opening: AtomicBool::new(false),
            });
            tray::build(app)?;
            if !in_tray {
                show_window(app.handle());
            }
            let handle = app.handle().clone();
            std::thread::spawn(move || watch_hotkeys(&handle));

            let handle = app.handle().clone();
            std::thread::spawn(move || update::watch(&handle));

            let handle = app.handle().clone();
            std::thread::spawn(move || tray::watch(&handle));

            let handle = app.handle().clone();
            std::thread::spawn(move || tray::add_again(&handle));

            let handle = app.handle().clone();
            std::thread::spawn(move || listeners::watch(&handle));

            let handle = app.handle().clone();
            std::thread::spawn(move || phone::watch(&handle));

            // Dragging a slider changes settings many times a second, so save on a timer.
            let handle = app.handle().clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_secs(1));
                handle.state::<App>().save();
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { .. } = event {
                window_closing(window);
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            get_presets,
            set_settings,
            get_levels,
            list_devices,
            open_help,
            start_recording,
            stop_recording,
            start_preview,
            stop_preview,
            tune_voice,
            add_sound,
            link::add_link,
            link::cancel_link,
            link::get_links,
            link::install_links,
            remove_sound,
            sound_shape,
            sound_part,
            toggle_sound,
            stop_sounds,
            choosing_key,
            get_startup,
            set_startup,
            share::export_preset,
            share::import_preset,
            share::save_clip,
            backup::save_backup,
            backup::pick_backup,
            backup::restore_backup,
            listeners::list_apps,
            phone::get_phone,
            phone::new_phone_code,
            cable::get_cable,
            cable::install_cable,
            cable::check_cable,
            cable::restart_pc,
            update::get_update,
            update::check_update,
            update::install_update
        ])
        .build(tauri::generate_context!())
        .expect("could not start VoiceClear")
        .run(|app, event| match event {
            // Closing the last window is not quitting; only the tray menu quits.
            RunEvent::ExitRequested { code: None, api, .. } => api.prevent_exit(),
            RunEvent::Exit => app.state::<App>().save(),
            _ => {}
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_is_complete() {
        let (css, js) = (include_str!("../../ui/style.css"), include_str!("../../ui/app.js"));
        for Look { name, light, background: Color(r, g, b, _) } in &LOOKS {
            let rules: String = css.split("\n[data-theme=").chain(css.split("\n:root, [data-theme="))
                .filter(|r| r.starts_with(&format!("{name}]"))).map(|r| r.split('}').next().unwrap()).collect();
            let short = if r == g && g == b && r % 17 == 0 { format!("--bg: #{:x}{:x}{:x};", r / 17, g / 17, b / 17) } else { String::new() };
            assert!(rules.contains(&format!("--bg: #{r:02x}{g:02x}{b:02x};")) || !short.is_empty() && rules.contains(&short), "{name}");
            assert_eq!(*light, name == &"daylight" || name == &"cloud");
            assert!(js.contains(&format!("[\"{name}\", ")), "{name} is not offered");
        }
        assert_eq!(js.split("const THEMES = [").nth(1).unwrap().split("];").next().unwrap().matches("[\"").count(), LOOKS.len());
        assert_eq!(Look::of("gone").name, "studio");
    }

    #[test]
    fn the_sign_shows_what_others_hear() {
        let mut s = Settings::default();
        let sign = |s: &Settings, talking| wanted_sign(s, talking).map(|(sign, _)| sign);
        assert_eq!(sign(&s, false), None);
        s.muted = true;
        assert_eq!(sign(&s, true), Some(Sign::Muted));
        s.indicator.show = ShowIndicator::Always;
        s.muted = false;
        assert_eq!(sign(&s, false), Some(Sign::Live));
        s.push_to_talk = true;
        assert_eq!((sign(&s, false), sign(&s, true)), (Some(Sign::Waiting), Some(Sign::Live)));
        s.enabled = false;
        assert_eq!(sign(&s, true), None);
    }

    #[test]
    fn a_window_that_is_behind_cannot_bring_back_an_apps_voice() {
        use voiceclear_engine::settings::{AppVoice, BeforeApp};
        let mut during = Settings { preset: "Radio host".into(), muted: true, ..Settings::default() };
        during.set_voice(presets::find(&during, "Radio host").unwrap());
        during.app_voices = vec![AppVoice { app: "a.exe".into(), name: "A".into(), preset: "Radio host".into() }];
        during.before_app = Some(BeforeApp { app: "a.exe".into(), preset: "Radio host".into(), ..Default::default() });
        let after = Settings::default();
        // The app is gone, but the window still sends its voice along with another change.
        let s = accept(during.clone(), &after);
        assert_eq!((s.preset.as_str(), s.voice(), s.before_app), ("Natural", after.voice(), None));
        assert!(s.muted && s.app_voices.len() == 1);
        // The app just started, and the window does not know.
        assert_eq!(accept(after, &during).preset, "Radio host");
        // Normally the window decides.
        let picked = Settings { preset: "Warm".into(), ..during.clone() };
        assert_eq!(accept(picked.clone(), &during), picked);
        assert!(!accept(Settings { push_to_talk: true, ..Settings::default() }, &Settings::default()).push_to_talk);
    }

    /// Settings written by version 0.4.0, before any of the 1.0.0 features existed.
    #[test]
    fn older_settings_still_load() {
        let old = r#"{"enabled":true,"muted":false,"pushToTalk":true,"muteKey":{"code":120,"ctrl":false,"alt":false,"shift":false,"label":"F9"},"inputDevice":"Mic","noise":{"enabled":true,"strength":60.0},"effect":{"kind":"hall","amount":20.0}}"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert_eq!((s.noise.strength, s.input_device.as_deref()), (60.0, Some("Mic")));
        assert!(!s.echo.enabled && !s.auto_volume && s.check_updates && s.show_at_startup && s.presets.is_empty());
        let again: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(again, s);
    }
}
