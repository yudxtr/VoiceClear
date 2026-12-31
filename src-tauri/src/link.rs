//! Adds soundboard sounds from a link, for example to a YouTube video.
//!
//! yt-dlp does the downloading. The user's own copy is used if there is one; otherwise the user can
//! get it here, together with Deno, which yt-dlp needs for YouTube.

use std::io::{BufRead, BufReader, Read};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use anyhow::{bail, ensure, Context, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager, Url};
use voiceclear_engine::settings::Sound;
use voiceclear_engine::sounds;

use crate::{windows, App};

const YT_DLP: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/";
const DENO: &str = "https://github.com/denoland/deno/releases/latest/download/deno-x86_64-pc-windows-msvc.zip";
/// What the soundboard can read, best first. Nothing needs converting, so FFmpeg is not needed.
const FORMATS: &str = "ba[ext=m4a]/ba[ext=mp3]/ba[acodec=vorbis][ext=ogg]/b[ext=mp3]/b[ext=m4a]/b[ext=ogg]/b[ext=wav]/b[ext=flac]/b[ext=mp4][height<=?480]/b[ext=mp4]";

#[derive(Serialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Stage {
    #[default]
    Idle,
    /// Getting yt-dlp or Deno.
    Installing,
    /// Getting a sound.
    Adding,
}

#[derive(Default)]
struct Work {
    stage: Stage,
    /// Share that has arrived, 0..=1, once it is known.
    progress: Option<f32>,
    install_error: Option<String>,
}

#[derive(Default)]
pub struct Links {
    work: Mutex<Work>,
    running: Mutex<Option<windows::Job>>,
    cancelled: AtomicBool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    stage: Stage,
    progress: Option<f32>,
    install_error: Option<String>,
    yt_dlp: bool,
    deno: bool,
    /// yt-dlp was installed from here, so it is updated from here too.
    ours: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where programs that were installed from here are.
fn folder(app: &AppHandle) -> Result<PathBuf> {
    Ok(app.path().app_local_data_dir()?.join("tools"))
}

/// A program installed from here, or else the user's own.
fn find(app: &AppHandle, name: &str) -> Option<PathBuf> {
    let ours = folder(app).ok()?.join(name);
    if ours.is_file() {
        return Some(ours);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let local = std::env::var_os("LOCALAPPDATA").map(|d| Path::new(&d).join(r"Microsoft\WinGet\Links"));
    // Only full paths, so never something that lies in the folder the app was started in.
    std::env::split_paths(&path).chain(local).filter(|d| d.is_absolute()).map(|d| d.join(name)).find(|f| f.is_file())
}

fn status(app: &AppHandle) -> Status {
    let yt_dlp = find(app, "yt-dlp.exe");
    let links = app.state::<Links>();
    let work = lock(&links.work);
    Status {
        stage: work.stage,
        progress: work.progress,
        install_error: work.install_error.clone(),
        ours: yt_dlp.as_ref().zip(folder(app).ok()).is_some_and(|(f, d)| f.starts_with(d)),
        yt_dlp: yt_dlp.is_some(),
        deno: find(app, "deno.exe").is_some(),
    }
}

fn change(app: &AppHandle, f: impl FnOnce(&mut Work)) {
    f(&mut lock(&app.state::<Links>().work));
    let _ = app.emit("links", status(app));
}

/// Tells the window about the progress, but not more often than it can be seen.
fn progress(app: &AppHandle, share: f32) {
    let before = lock(&app.state::<Links>().work).progress.unwrap_or(-1.0);
    if (share - before).abs() >= 0.01 {
        change(app, |w| w.progress = Some(share.clamp(0.0, 1.0)));
    }
}

/// Only one thing at a time.
fn begin(app: &AppHandle, stage: Stage) -> bool {
    {
        let links = app.state::<Links>();
        let mut work = lock(&links.work);
        if work.stage != Stage::Idle {
            return false;
        }
        *work = Work { stage, ..Work::default() };
        links.cancelled.store(false, Relaxed);
    }
    change(app, |_| {});
    true
}

#[tauri::command]
pub async fn get_links(app: AppHandle) -> Status {
    status(&app)
}

/// Stops the download that is running, if any.
#[tauri::command]
pub fn cancel_link(app: AppHandle) {
    let links = app.state::<Links>();
    links.cancelled.store(true, Relaxed);
    // Ends yt-dlp and everything it started.
    lock(&links.running).take();
}

// ---------------------------------------------------------------- yt-dlp and Deno

/// Gets what is missing. If nothing is, it gets the newest yt-dlp.
#[tauri::command]
pub async fn install_links(app: AppHandle) {
    if !begin(&app, Stage::Installing) {
        return;
    }
    let error = install(&app).await.err().map(|e| {
        log::warn!("could not install yt-dlp: {e:#}");
        e.to_string()
    });
    change(&app, |w| *w = Work { install_error: error, ..Work::default() });
}

async fn install(app: &AppHandle) -> Result<()> {
    let now = status(app);
    let (get_yt_dlp, get_deno) = (!now.yt_dlp || now.deno, !now.deno);
    let dir = folder(app)?;
    std::fs::create_dir_all(&dir).context("Could not make a folder for yt-dlp")?;
    let client = reqwest::Client::builder()
        .https_only(true)
        .user_agent("VoiceClear")
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(30))
        .build()?;
    // Roughly what each one weighs, for one progress bar.
    let (a, b) = (if get_yt_dlp { 0.35 } else { 0.0 }, if get_deno { 0.65 } else { 0.0 });
    let all: f32 = a + b;

    if get_yt_dlp {
        const FAILED: &str = "Could not download yt-dlp. Check your internet connection, then try again";
        let sums = client.get(format!("{YT_DLP}SHA2-256SUMS")).send().await.context(FAILED)?.error_for_status().context(FAILED)?;
        let sums = sums.text().await.context(FAILED)?;
        let file = download(app, &client, &format!("{YT_DLP}yt-dlp.exe"), 0.0, a / all).await.context(FAILED)?;
        check(&file, sum_for(&sums, "yt-dlp.exe")).context("The yt-dlp download was damaged. Try again")?;
        put(&dir, "yt-dlp.exe", &file).context("Could not save yt-dlp. Check that your disk is not full")?;
    }
    if get_deno {
        const FAILED: &str = "Could not download Deno. Check your internet connection, then try again";
        let sum = client.get(format!("{DENO}.sha256sum")).send().await.context(FAILED)?.error_for_status().context(FAILED)?;
        let sum = sum.text().await.context(FAILED)?;
        let zip = download(app, &client, DENO, a / all, b / all).await.context(FAILED)?;
        check(&zip, sum_for(&sum, "")).context("The Deno download was damaged. Try again")?;
        let to = dir.clone();
        tauri::async_runtime::spawn_blocking(move || unpack_deno(&zip, &to))
            .await?
            .context("Could not save Deno. Check that your disk is not full")?;
    }
    Ok(())
}

async fn download(app: &AppHandle, client: &reqwest::Client, url: &str, from: f32, share: f32) -> Result<Vec<u8>> {
    let mut answer = client.get(url).send().await?.error_for_status()?;
    let size = answer.content_length();
    let mut file = Vec::new();
    while let Some(part) = answer.chunk().await? {
        file.extend_from_slice(&part);
        ensure!(file.len() < 200_000_000, "the download is far too big");
        if let Some(size) = size {
            progress(app, from + share * (file.len() as f32 / size.max(1) as f32).min(1.0));
        }
    }
    Ok(file)
}

/// The SHA-256 of a file in a list of them, or the only one there.
fn sum_for<'a>(list: &'a str, name: &str) -> Option<&'a str> {
    list.lines()
        .filter(|l| name.is_empty() || l.split_whitespace().last().map(|n| n.trim_start_matches('*')) == Some(name))
        .flat_map(str::split_whitespace)
        .find(|w| w.len() == 64 && w.chars().all(|c| c.is_ascii_hexdigit()))
}

fn check(file: &[u8], sum: Option<&str>) -> Result<()> {
    let sum = sum.context("there is no checksum")?;
    let is: String = Sha256::digest(file).iter().map(|b| format!("{b:02x}")).collect();
    ensure!(is.eq_ignore_ascii_case(sum), "the checksum is {is}, not {sum}");
    Ok(())
}

/// Renamed into place, so half a program is never run.
fn put(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let tmp = dir.join(format!("{name}.new"));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, dir.join(name))?;
    Ok(())
}

fn unpack_deno(zip: &[u8], dir: &Path) -> Result<()> {
    let own = Folder::new()?;
    let file = own.0.join("deno.zip");
    std::fs::write(&file, zip)?;
    let done = windows::hidden(&mut Command::new(windows::system_program("tar.exe")))
        .arg("-xf")
        .arg(&file)
        .arg("-C")
        .arg(&own.0)
        .arg("deno.exe")
        .status()?;
    ensure!(done.success(), "the package is damaged");
    put(dir, "deno.exe", &std::fs::read(own.0.join("deno.exe"))?)
}

// ---------------------------------------------------------------- sounds

/// Puts the sound behind a link on the soundboard. Without a name it gets the title.
#[tauri::command]
pub async fn add_link(app: AppHandle, link: String, name: String) -> Result<Sound, String> {
    let link = address(&link).ok_or("This is not a link. Copy it from your browser's address bar")?;
    if !begin(&app, Stage::Adding) {
        return Err("Wait until the other download has finished".into());
    }
    let handle = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || add(&handle, &link, &name)).await;
    lock(&app.state::<Links>().running).take();
    change(&app, |w| *w = Work::default());
    let result = result.map_err(|e| e.to_string())?;
    if app.state::<Links>().cancelled.load(Relaxed) && result.is_err() {
        // The user knows, so there is nothing to tell.
        return Err(String::new());
    }
    result.map_err(|e| {
        log::warn!("could not add a link: {e:#}");
        e.to_string()
    })
}

/// A web address, also when it was typed without `https://`.
fn address(text: &str) -> Option<String> {
    let text = text.trim();
    let url = if text.contains("://") { Url::parse(text) } else { Url::parse(&format!("https://{text}")) }.ok()?;
    let host = url.host_str()?;
    let known = matches!(url.scheme(), "http" | "https") && (host.contains('.') || host == "localhost");
    (known && !text.contains(char::is_whitespace)).then(|| url.to_string())
}

fn add(app: &AppHandle, link: &str, name: &str) -> Result<Sound> {
    let own = Folder::new().context("Could not make a folder for the download")?;
    let title = fetch(app, link, &own.0)?;
    let file = std::fs::read_dir(&own.0)?
        .flatten()
        .map(|e| e.path())
        .find(|f| f.file_stem().is_some_and(|s| s == "sound"))
        .context(TOO_LONG)?;
    let ext = file.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    ensure!(ext == "mp4" || sounds::EXTENSIONS.contains(&ext.as_str()), NO_FORMAT);

    let state = app.state::<App>();
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    let id = format!("{}.{ext}", now.as_micros());
    let to = state.sound_file(&id).map_err(anyhow::Error::msg)?;
    let keep = || -> Result<()> {
        std::fs::create_dir_all(to.parent().unwrap_or(&to))?;
        // The temporary folder can be on another disk, where renaming does not work.
        std::fs::copy(&file, &to)?;
        sounds::open(&to)?;
        Ok(())
    };
    let kept = keep();
    if kept.is_err() || app.state::<Links>().cancelled.load(Relaxed) {
        let _ = std::fs::remove_file(sounds::ready_file(&to));
        let _ = std::fs::remove_file(&to);
        kept.context("The download could not be read as sound")?;
        bail!("cancelled");
    }

    let name = [name.trim(), title.trim(), "Sound from a link"].into_iter().find(|n| !n.is_empty()).unwrap_or_default();
    let sound = Sound { id, name: name.chars().take(60).collect::<String>().trim().into(), ..Sound::default() };
    // Done here and not in the window, because that may have been closed meanwhile.
    let mut settings = state.engine.settings();
    settings.sounds.push(sound.clone());
    state.engine.update(settings.clone());
    let _ = app.emit("settings", settings);
    Ok(sound)
}

const TOO_LONG: &str = "This is a live stream, or longer than 10 minutes. Choose something shorter";
const NO_FORMAT: &str = "This link has no sound that VoiceClear can play";

/// Runs yt-dlp. The file is called `sound`, with the ending of its type. Returns the title.
fn fetch(app: &AppHandle, link: &str, dir: &Path) -> Result<String> {
    let program = find(app, "yt-dlp.exe").context("Adding from a link needs yt-dlp. Install it in Settings")?;
    let mut c = Command::new(program);
    windows::hidden(&mut c)
        .current_dir(dir)
        // The user's own yt-dlp settings could change what comes out.
        .args(["--ignore-config", "--no-playlist", "--playlist-items", "1", "--no-simulate", "--progress", "--newline"])
        .args(["--color", "never", "--fixup", "never", "--no-mtime", "--socket-timeout", "20", "--retries", "3"])
        .args(["--max-filesize", "150M", "--match-filters", &format!("!is_live & duration <=? {}", sounds::MAX_SECONDS)])
        .args(["--format", FORMATS, "--output", "sound.%(ext)s"])
        .args(["--print", "before_dl:title %(title)j", "--progress-template", "download:progress %(progress._percent_str)s"]);
    if let Some(deno) = find(app, "deno.exe") {
        c.arg("--js-runtimes").arg(format!("deno:{}", deno.display()));
    }
    // After `--`, so a link is never taken for an option.
    c.arg("--").arg(link).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().context("Windows could not start yt-dlp. Install it again in Settings")?;
    {
        let links = app.state::<Links>();
        // yt-dlp starts further programs; they all end when this is dropped.
        *lock(&links.running) = Some(windows::Job::holding(child.as_raw_handle())?);
        if links.cancelled.load(Relaxed) {
            lock(&links.running).take();
        }
    }
    let errors = child.stderr.take().map(|mut e| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = e.read_to_end(&mut bytes);
            String::from_utf8_lossy(&bytes).into_owned()
        })
    });
    let mut title = String::new();
    let mut lines = BufReader::new(child.stdout.take().context("no output")?);
    let mut line = Vec::new();
    while lines.read_until(b'\n', &mut line)? > 0 {
        let text = String::from_utf8_lossy(&line);
        if let Some(t) = text.strip_prefix("title ") {
            title = serde_json::from_str(t.trim()).unwrap_or_default();
        } else if let Some(p) = text.strip_prefix("progress ") {
            if let Ok(p) = p.trim().trim_end_matches('%').parse::<f32>() {
                progress(app, p / 100.0);
            }
        }
        line.clear();
    }
    let done = child.wait()?;
    let errors = errors.and_then(|e| e.join().ok()).unwrap_or_default();
    if !done.success() {
        log::warn!("yt-dlp: {errors}");
        bail!(explain(&errors));
    }
    Ok(title)
}

/// Says in plain words what went wrong, from what yt-dlp wrote.
fn explain(errors: &str) -> String {
    let error = errors.lines().rev().find_map(|l| l.strip_prefix("ERROR: ")).unwrap_or_default();
    let has = |words: &[&str]| words.iter().any(|w| error.contains(w));
    if has(&["not a bot"]) {
        return "YouTube asks for proof that you are not a robot, so it blocked this download. If you use a VPN, turn it off and try again".into();
    }
    if has(&["Requested format is not available", "No video formats", "Unsupported URL", "no video in this", "No media found"]) {
        return NO_FORMAT.into();
    }
    if has(&["DRM"]) {
        return "This sound is copy-protected, so it cannot be added".into();
    }
    if has(&["Private video", "unavailable", "not available", "has been removed", "HTTP Error 404", "HTTP Error 410"]) {
        return "This link is private, blocked in your country or no longer there".into();
    }
    if has(&["Sign in", "log in", "login", "members-only", "cookies"]) {
        return "This link only works when you are signed in, so it cannot be added".into();
    }
    if has(&["getaddrinfo", "timed out", "Connection", "connection", "resolve host", "SSL"]) {
        return "The website could not be reached. Check the link and your internet connection".into();
    }
    "This link did not work. Websites change often, so update yt-dlp in Settings and try again".into()
}

/// A new folder of our own that is deleted afterwards.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Result<Self> {
        const NAME: &str = "voiceclear-link-";
        // Only one is needed at a time, so any other was left when the app ended in the middle.
        for old in std::fs::read_dir(std::env::temp_dir())?.flatten() {
            if old.file_name().to_string_lossy().starts_with(NAME) {
                let _ = std::fs::remove_dir_all(old.path());
            }
        }
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("{NAME}{}", now.as_micros()));
        std::fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        // A program that was just ended can hold its files for a moment.
        for _ in 0..20 {
            if std::fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_addresses_are_links() {
        for (text, link) in [
            ("https://music.youtube.com/watch?v=abc&list=x", Some("https://music.youtube.com/watch?v=abc&list=x")),
            ("  youtu.be/abc \n", Some("https://youtu.be/abc")),
            ("http://localhost:8000/a.mp3", Some("http://localhost:8000/a.mp3")),
            ("", None),
            ("hello", None),
            ("hello world.mp3", None),
            ("--exec calc.exe", None),
            ("file:///C:/Windows/win.ini", None),
            (r"C:\Windows\win.ini", None),
            ("javascript:alert(1)", None),
        ] {
            assert_eq!(address(text).as_deref(), link, "{text}");
        }
        // Harmless after `--`, but it must not start with a dash either.
        assert!(address("--exec=calc.exe").is_none_or(|a| a.starts_with("https://")));
    }

    #[test]
    fn a_changed_download_is_refused() {
        let file = b"program";
        let sum: String = Sha256::digest(file).iter().map(|b| format!("{b:02x}")).collect();
        let list = format!("{}  yt-dlp\n{sum}  yt-dlp.exe\n{}  yt-dlp_x86.exe\n", "a".repeat(64), "b".repeat(64));
        assert!(check(file, sum_for(&list, "yt-dlp.exe")).is_ok());
        assert!(check(b"other", sum_for(&list, "yt-dlp.exe")).is_err());
        assert!(check(file, sum_for(&list, "missing.exe")).is_err());
        // Deno's list looks different, and writes it in capitals.
        let deno = format!("\r\nAlgorithm : SHA256\r\nHash      : {}\r\nPath      : C:\\a\\deno.zip\r\n", sum.to_uppercase());
        assert!(check(file, sum_for(&deno, "")).is_ok());
    }

    #[test]
    fn errors_are_explained() {
        for (error, says) in [
            ("WARNING: x\nERROR: [youtube] a: Sign in to confirm you're not a bot. Use --cookies", "robot"),
            ("ERROR: Unsupported URL: https://example.com/", "no sound"),
            ("ERROR: [youtube] a: Video unavailable", "no longer there"),
            ("ERROR: [generic] Unable to download webpage: [Errno 11001] getaddrinfo failed", "could not be reached"),
            ("something new", "update yt-dlp"),
        ] {
            assert!(explain(error).contains(says), "{error}: {}", explain(error));
        }
    }
}
