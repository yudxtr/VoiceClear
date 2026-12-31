//! The tray icon and its menu: the most used presets, the strength of the noise removal and the
//! microphone, without opening the window.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tauri::image::Image;
use tauri::menu::{CheckMenuItem, IsMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, Wry};
use voiceclear_engine::phone::PHONE;
use voiceclear_engine::engine;
use voiceclear_engine::presets;
use voiceclear_engine::settings::Settings;
use windows_sys::w;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetGUIThreadInfo, RegisterWindowMessageW, SendMessageW, GUITHREADINFO, GUI_INMENUMODE, GUI_POPUPMENUMODE,
};

use crate::indicator::line;
use crate::{show_window, toggle_mute, update, use_preset, App};

const ID: &str = "main";
/// How many of the most used presets the menu shows.
const TOP: usize = 5;
/// A preset counts as used once it has stayed on this long, so trying a few does not count.
const TRIED: Duration = Duration::from_secs(5);
/// And once more each time it has been running this long.
const KEPT: Duration = Duration::from_secs(10 * 60);

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Tray {
    /// The connected microphones, as last seen.
    inputs: Mutex<Vec<String>>,
    /// What the menu shows now.
    shown: Mutex<Option<Content>>,
    /// Something other than the settings changed, so the menu may need to be made again.
    stale: AtomicBool,
    listing: AtomicBool,
}

/// Everything the menu shows. The menu is only made again when this changes.
#[derive(Clone, Debug, PartialEq)]
struct Content {
    update: Option<String>,
    muted: bool,
    preset: String,
    top: Vec<String>,
    all: Vec<Vec<String>>,
    /// Percent; 0 is off.
    noise: u32,
    input: Option<String>,
    inputs: Vec<String>,
    /// What the user calls their phone, if they added one.
    phone: Option<String>,
}

impl Content {
    fn new(s: &Settings, uses: &BTreeMap<String, u32>, inputs: &[String], update: Option<String>) -> Self {
        let mut all = vec![s.presets.iter().map(|p| p.name.clone()).collect::<Vec<_>>()];
        let mut group = "";
        for p in presets::all() {
            if p.group != group {
                group = p.group;
                all.push(Vec::new());
            }
            if let Some(names) = all.last_mut() {
                names.push(p.name.to_string());
            }
        }
        all.retain(|names| !names.is_empty());

        let mut top: Vec<String> = all.concat();
        top.sort_by_key(|name| Reverse(uses.get(name).copied().unwrap_or(0)));
        let chosen = top.iter().skip(TOP).find(|name| **name == s.preset).cloned();
        top.truncate(TOP);
        top.extend(chosen);

        // Hearing its own output would make VoiceClear feed itself.
        let own = |name: &str| name.starts_with("CABLE Output") || name.contains("VB-Audio");
        let mut inputs: Vec<String> =
            inputs.iter().filter(|n| !own(n) || s.input_device.as_ref() == Some(n)).cloned().collect();
        let in_use = s.input_device.as_deref() == Some(PHONE);
        let phone = s.phone_name.clone().or_else(|| in_use.then(|| PHONE.into()));
        if phone.is_some() {
            inputs.push(PHONE.into());
        }
        let noise = if s.noise.enabled { s.noise.strength.round() as u32 } else { 0 };
        Self { update, muted: s.muted, preset: s.preset.clone(), top, all, noise, input: s.input_device.clone(), inputs, phone }
    }

    /// The strengths to choose from, including the present one.
    fn strengths(&self) -> Vec<u32> {
        let mut all: Vec<u32> = (1..=10).map(|n| n * 10).collect();
        if self.noise > 0 && !all.contains(&self.noise) {
            all.push(self.noise);
        }
        all.sort_by_key(|n| Reverse(*n));
        all
    }

    fn menu(&self, app: &AppHandle) -> tauri::Result<Menu<Wry>> {
        let line = || PredefinedMenuItem::separator(app);
        let item = |id: &str, text: &str| MenuItem::with_id(app, id, text, true, None::<&str>);
        let title = |text: &str| MenuItem::new(app, text, false, None::<&str>);
        let check = |id: String, text: &str, on: bool| CheckMenuItem::with_id(app, id, text, true, on, None::<&str>);
        let preset = |name: &String| check(format!("preset:{name}"), &label(name), *name == self.preset);

        let menu = Menu::new(app)?;
        if let Some(version) = &self.update {
            menu.append_items(&[&item("open", &format!("Update to VoiceClear {version}…"))?, &line()?])?;
        }
        menu.append_items(&[
            &item("open", "Open VoiceClear")?,
            &check("mute".into(), "Mute microphone", self.muted)?,
            &line()?,
            &title("Most used voices")?,
        ])?;
        for name in &self.top {
            menu.append(&preset(name)?)?;
        }
        let voices = Submenu::new(app, "All voices", true)?;
        for (i, names) in self.all.iter().enumerate() {
            if i > 0 {
                voices.append(&line()?)?;
            }
            for name in names {
                voices.append(&preset(name)?)?;
            }
        }

        let now = if self.noise > 0 { format!("{}%", self.noise) } else { "off".into() };
        let noise = Submenu::new(app, format!("AI noise removal: {now}"), true)?;
        for n in self.strengths() {
            noise.append(&check(format!("noise:{n}"), &format!("{n}%"), n == self.noise)?)?;
        }
        noise.append_items(&[&line()?, &check("noise:0".into(), "Off", self.noise == 0)?])?;

        let mic = Submenu::new(app, "Microphone", true)?;
        for name in &self.inputs {
            let text = self.phone.as_ref().filter(|_| name == PHONE).unwrap_or(name);
            mic.append(&check(format!("mic:{name}"), &label(text), self.input.as_ref() == Some(name))?)?;
        }
        if let Some(name) = self.input.as_ref().filter(|name| !self.inputs.contains(name)) {
            let gone = format!("{} (not connected)", label(name));
            mic.append(&CheckMenuItem::new(app, gone, false, true, None::<&str>)?)?;
        }

        let rest: [&dyn IsMenuItem<Wry>; 6] = [&voices, &line()?, &noise, &mic, &line()?, &item("quit", "Quit")?];
        menu.append_items(&rest)?;
        Ok(menu)
    }
}

/// Windows underlines the letter after a single "&" instead of showing the sign.
fn label(name: &str) -> String {
    let short: String = if name.chars().count() > 60 { name.chars().take(59).chain(['…']).collect() } else { name.into() };
    short.replace('&', "&&")
}

pub fn build(app: &tauri::App) -> tauri::Result<()> {
    app.manage(Tray {
        inputs: Mutex::default(),
        shown: Mutex::new(None),
        stale: AtomicBool::new(true),
        listing: AtomicBool::new(false),
    });
    let mut tray = TrayIconBuilder::with_id(ID)
        .tooltip("VoiceClear, crafted by RED-JO")
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| chosen(app, e.id.as_ref()))
        .on_tray_icon_event(|tray, e| match e {
            TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } => {
                show_window(tray.app_handle());
            }
            // The pointer arrives before the click, so a microphone plugged in since is listed in time.
            TrayIconEvent::Enter { .. } => list_inputs(tray.app_handle()),
            _ => {}
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    list_inputs(app.handle());
    Ok(())
}

fn list_inputs(app: &AppHandle) {
    if app.state::<Tray>().listing.swap(true, Relaxed) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let tray = app.state::<Tray>();
        match engine::list_devices() {
            Ok(devices) => {
                *lock(&tray.inputs) = devices.inputs;
                tray.stale.store(true, Relaxed);
            }
            Err(e) => log::warn!("could not list the microphones: {e:#}"),
        }
        tray.listing.store(false, Relaxed);
    });
}

/// The user chose something in the menu.
fn chosen(app: &AppHandle, id: &str) {
    match id.split_once(':') {
        Some(("preset", name)) => use_preset(app, name),
        Some(("noise", n)) => {
            if let Ok(n) = n.parse() {
                change(app, |s| set_noise(s, n));
            }
        }
        Some(("mic", name)) => change(app, |s| s.input_device = Some(name.into())),
        _ => match id {
            "open" => show_window(app),
            "mute" => toggle_mute(app),
            "quit" => app.exit(0),
            _ => {}
        },
    }
    // Windows moves the check mark by itself, also when nothing changed, so make the menu again.
    let tray = app.state::<Tray>();
    *lock(&tray.shown) = None;
    tray.stale.store(true, Relaxed);
}

/// As in the window, changing a filter by hand means the voice is no longer the preset.
fn set_noise(s: &mut Settings, percent: u32) {
    let before = s.noise.clone();
    s.noise.enabled = percent > 0;
    if percent > 0 {
        s.noise.strength = percent.min(100) as f32;
    }
    if s.noise != before {
        s.preset.clear();
    }
}

fn change(app: &AppHandle, f: impl FnOnce(&mut Settings)) {
    let state = app.state::<App>();
    let before = state.engine.settings();
    let mut s = before.clone();
    f(&mut s);
    if s != before {
        state.engine.update(s.clone());
        let _ = app.emit("settings", s);
    }
}

/// Counts how much each preset is used. Kept on this PC only.
struct Uses {
    counts: BTreeMap<String, u32>,
    preset: String,
    since: Instant,
    counted: bool,
}

impl Uses {
    fn new(counts: BTreeMap<String, u32>, preset: &str, now: Instant) -> Self {
        // The preset from last time was not chosen again just because the app started.
        Self { counts, preset: preset.into(), since: now, counted: true }
    }

    /// Returns whether a count went up.
    fn tick(&mut self, preset: &str, running: bool, now: Instant) -> bool {
        if preset != self.preset {
            (self.preset, self.since, self.counted) = (preset.into(), now, false);
        }
        if self.counted && !running {
            self.since = now;
        }
        let enough = if self.counted { KEPT } else { TRIED };
        if preset.is_empty() || now.duration_since(self.since) < enough {
            return false;
        }
        (self.since, self.counted) = (now, true);
        let count = self.counts.entry(preset.into()).or_default();
        *count = count.saturating_add(1);
        true
    }
}

/// What the icon shows, like the one of a call app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    Quiet,
    Talking,
    Muted,
}

/// The icon stays lit this long, so it does not flicker between words.
const LIT: Duration = Duration::from_millis(500);

/// Changes the icon. The pictures are drawn when needed and take no memory in between.
fn set_look(app: &AppHandle, look: Look) -> bool {
    let (Some(icon), Some(usual)) = (app.tray_by_id(ID), app.default_window_icon()) else { return false };
    let size = usual.width().min(64);
    let image = match look {
        Look::Quiet => usual.clone(),
        _ => Image::new_owned(draw(look, size as usize), size, size),
    };
    icon.set_icon(Some(image)).is_ok()
}

/// The app's icon, lit up or crossed out, as rows of RGBA pixels.
fn draw(look: Look, size: usize) -> Vec<u8> {
    let (tile, bars) = match look {
        Look::Talking => ([111.0, 214.0, 178.0], [13.0, 33.0, 25.0]),
        _ => ([29.0, 33.0, 37.0], [154.0, 165.0, 174.0]),
    };
    const RED: [f32; 3] = [240.0, 112.0, 95.0];
    // Measured in the units of the icon's drawing, which is 256 wide.
    let unit = 256.0 / size as f32;
    let cover = |distance: f32| (0.5 - distance / unit).clamp(0.0, 1.0);
    let mut out = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        for x in 0..size {
            let p = ((x as f32 + 0.5) * unit, (y as f32 + 0.5) * unit);
            let corner = |v: f32| ((v - 128.0).abs() - 70.0).max(0.0);
            let inside = cover(corner(p.0).hypot(corner(p.1)) - 58.0);
            let bar = [(52.0, 103.0, 154.0), (90.0, 67.0, 190.0), (128.0, 44.0, 212.0), (167.0, 83.0, 174.0), (205.0, 110.0, 146.0)]
                .map(|(x, top, bottom)| line(p, (x, top), (x, bottom)) - 11.5);
            let mut mark = cover(bar.into_iter().fold(f32::MAX, f32::min));
            let slash = if look == Look::Muted { line(p, (52.0, 52.0), (204.0, 204.0)) } else { f32::MAX };
            let red = cover(slash - 15.0);
            mark *= 1.0 - cover(slash - 30.0);
            out.extend((0..3).map(|c| {
                let v = tile[c] + (bars[c] - tile[c]) * mark;
                (v + (RED[c] - v) * red).round() as u8
            }));
            out.push((inside * 255.0).round() as u8);
        }
    }
    out
}

/// Keeps the menu and the icon up to date for as long as the app runs.
pub fn watch(app: &AppHandle) {
    let (state, tray) = (app.state::<App>(), app.state::<Tray>());
    let file: PathBuf = state.file.with_file_name("uses.json");
    let counts = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut settings = state.engine.settings();
    let mut uses = Uses::new(counts, &settings.preset, Instant::now());
    let (mut version, mut newest) = (0, None);
    let (mut shown, mut heard) = (Look::Quiet, None);
    loop {
        let (v, u) = (state.engine.version(), update::newest(app));
        let mut look = tray.stale.swap(false, Relaxed) || u != newest;
        newest = u;
        if v != version {
            version = v;
            settings = state.engine.settings();
            look = true;
        }
        if uses.tick(&settings.preset, settings.enabled, Instant::now()) {
            look = true;
            let write = serde_json::to_vec(&uses.counts).map_err(anyhow::Error::from);
            if let Err(e) = write.and_then(|b| Ok(std::fs::write(&file, b)?)) {
                log::warn!("could not save which presets are used: {e:#}");
            }
        }
        if look {
            let content = Content::new(&settings, &uses.counts, &lock(&tray.inputs), newest.clone());
            if lock(&tray.shown).as_ref() != Some(&content) {
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || show(&handle, content));
            }
        }
        if state.engine.take_voice() {
            heard = Some(Instant::now());
        }
        let want = match heard {
            _ if settings.muted => Look::Muted,
            Some(at) if at.elapsed() < LIT => Look::Talking,
            _ => Look::Quiet,
        };
        // If the taskbar is not ready, this tries again.
        if want != shown && set_look(app, want) {
            shown = want;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Puts a new menu on the icon, unless the user has the old one open; then it waits.
fn show(app: &AppHandle, content: Content) {
    let tray = app.state::<Tray>();
    if menu_is_open() {
        tray.stale.store(true, Relaxed);
        return;
    }
    let made = content.menu(app).and_then(|menu| match app.tray_by_id(ID) {
        Some(icon) => icon.set_menu(Some(menu)),
        None => Ok(()),
    });
    match made {
        Ok(()) => *lock(&tray.shown) = Some(content),
        Err(e) => log::warn!("could not make the tray menu: {e}"),
    }
}

/// Adds the icon again a few times after the start. When the app starts with Windows, the taskbar, or
/// a program that replaces it, may not be ready for the first time and never show the icon.
pub fn add_again(app: &AppHandle) {
    for wait in [5, 15, 40] {
        std::thread::sleep(Duration::from_secs(wait));
        let Some(icon) = app.tray_by_id(ID) else { return };
        let done = icon.with_inner_tray_icon(|icon| {
            if !menu_is_open() {
                // What Windows sends when the taskbar has started again. The icon answers by adding itself.
                unsafe { SendMessageW(icon.window_handle() as _, RegisterWindowMessageW(w!("TaskbarCreated")), 0, 0) };
            }
        });
        if let Err(e) = done {
            log::warn!("could not add the tray icon again: {e}");
        }
    }
}

/// Call this on the main thread, which is the one that shows the menu.
fn menu_is_open() -> bool {
    let mut info = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..unsafe { std::mem::zeroed() } };
    let known = unsafe { GetGUIThreadInfo(GetCurrentThreadId(), &mut info) };
    known != 0 && info.flags & (GUI_INMENUMODE | GUI_POPUPMENUMODE) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts(all: &[(&str, u32)]) -> BTreeMap<String, u32> {
        all.iter().map(|(name, n)| (name.to_string(), *n)).collect()
    }

    #[test]
    fn the_most_used_presets_come_first() {
        let mut s = Settings::default();
        let top = |s: &Settings, uses: &[(&str, u32)]| Content::new(s, &counts(uses), &[], None).top;
        assert_eq!(top(&s, &[])[0], "Natural");
        assert_eq!(top(&s, &[]).len(), TOP);
        // A deleted preset is not offered, however much it was used.
        assert_eq!(top(&s, &[("Monster", 3), ("Warm", 9), ("Gone", 99)])[..2], ["Warm", "Monster"]);
        // The chosen one is always there.
        s.preset = "Stadium".into();
        let all = top(&s, &[("Warm", 9)]);
        assert_eq!((all.len(), all[5].as_str()), (TOP + 1, "Stadium"));
    }

    #[test]
    fn the_icons_are_valid_pictures_and_differ() {
        for size in [16, 32, 64] {
            let (lit, muted) = (draw(Look::Talking, size), draw(Look::Muted, size));
            assert_eq!((lit.len(), lit[3]), (size * size * 4, 0), "corners are see-through");
            assert_eq!(muted.len(), lit.len());
            // Beside the bars the lit icon is green, and the other one dark.
            let side = (size / 2 * size + size / 32 + 1) * 4;
            assert!(lit[side + 1] > 150 && muted[side + 1] < 60);
            if let Ok(folder) = std::env::var("ICONS") {
                std::fs::write(format!("{folder}/lit{size}.rgba"), &lit).unwrap();
                std::fs::write(format!("{folder}/muted{size}.rgba"), &muted).unwrap();
            }
        }
    }

    #[test]
    fn trying_a_preset_does_not_count_but_keeping_it_does() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut uses = Uses::new(BTreeMap::new(), "Natural", start);
        assert!(!uses.tick("Natural", true, at(60)));
        assert!(!uses.tick("Giant", true, at(61)));
        assert!(!uses.tick("Warm", true, at(63)));
        assert!(uses.tick("Warm", true, at(69)));
        assert!(!uses.tick("Warm", true, at(80)));
        assert!(uses.tick("Warm", true, at(700)));
        // Time while VoiceClear is off does not count, nor does a voice without a name.
        assert!(!uses.tick("Warm", false, at(5000)) && !uses.tick("Warm", true, at(5001)));
        assert!(!uses.tick("", true, at(5002)) && !uses.tick("", true, at(9000)));
        assert_eq!(uses.counts, counts(&[("Warm", 2)]));
    }

    #[test]
    fn noise_and_microphones() {
        let mut s = Settings::default();
        let inputs = ["Mic".to_string(), "CABLE Output (VB-Audio Virtual Cable)".to_string()];
        let c = Content::new(&s, &BTreeMap::new(), &inputs, None);
        assert_eq!((c.noise, c.strengths()[..3].to_vec(), c.inputs), (85, vec![100, 90, 85], vec!["Mic".to_string()]));
        // The phone is only there once it was added.
        s.phone_name = Some("Galaxy".into());
        let c = Content::new(&s, &BTreeMap::new(), &inputs, None);
        assert_eq!((c.inputs, c.phone.as_deref()), (vec!["Mic".to_string(), PHONE.into()], Some("Galaxy")));
        s.phone_name = None;
        s.input_device = Some(PHONE.into());
        assert_eq!(Content::new(&s, &BTreeMap::new(), &inputs, None).phone.as_deref(), Some(PHONE));
        set_noise(&mut s, 85);
        assert_eq!(s.preset, "Natural");
        set_noise(&mut s, 0);
        assert_eq!((s.noise.enabled, s.noise.strength, s.preset.as_str()), (false, 85.0, ""));
        set_noise(&mut s, 70);
        assert_eq!((s.noise.enabled, s.noise.strength), (true, 70.0));
        assert_eq!(label("Deep & smooth"), "Deep && smooth");
    }
}
