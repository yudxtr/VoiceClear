//! A phone's browser as the microphone.
//!
//! The QR code holds everything the phone needs, so no server takes part: this PC's addresses on
//! the network, the fingerprint of its certificate and a secret. The phone connects straight to
//! this PC with WebRTC, checks the certificate, and proves that it knows the secret.

use anyhow::{Context, Result};
use base64::prelude::{Engine as _, BASE64_URL_SAFE_NO_PAD as URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use str0m::channel::{ChannelConfig, ChannelId, Reliability};
use str0m::config::{DtlsCert, Fingerprint};
use str0m::ice::{IceCreds, StunMessage};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc};
use tauri::{AppHandle, Manager};
use voiceclear_engine::phone::{PhoneInput, PHONE};

use crate::tray::lock;
use crate::App;

const PAGE: &str = "https://yudxtr.github.io/VoiceClear/phone.html";
/// The most samples in one packet, 20 ms.
const LONGEST: usize = 960;
/// A phone that went quiet for this long is gone.
const GONE: Duration = Duration::from_secs(6);
/// The window asks for the code more often than this while it shows it.
const SHOWN: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Phone {
    /// Made when the user first adds a phone.
    pairing: Mutex<Option<Pairing>>,
    /// When the window last asked for the code. It keeps asking while it shows it.
    asked: Mutex<Option<Instant>>,
    problem: Mutex<Option<String>>,
}

/// What a phone needs to connect. Kept, so a phone only has to scan the code once.
#[derive(Serialize, Deserialize, Clone, PartialEq)]
struct Pairing {
    certificate: Vec<u8>,
    private_key: Vec<u8>,
    name: String,
    secret: String,
    port: u16,
}

impl Pairing {
    fn new() -> Result<Self> {
        let cert = str0m::crypto::from_feature_flags()
            .dtls_provider
            .generate_certificate()
            .context("Windows could not make a certificate")?;
        Ok(Self {
            certificate: cert.certificate,
            private_key: cert.private_key,
            name: random(8)?,
            secret: random(24)?,
            port: free_port()?,
        })
    }

    /// The one from last time, or a new one.
    fn load(file: &Path) -> Result<Self> {
        if let Some(p) = std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
            return Ok(p);
        }
        let p = Self::new()?;
        p.save(file)?;
        Ok(p)
    }

    fn save(&self, file: &Path) -> Result<()> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(file, serde_json::to_vec(self)?).context("Could not save the code for your phone")
    }

    /// The link in the QR code. The part after "#" stays on the phone; browsers never send it.
    fn link(&self, addresses: &[Ipv4Addr]) -> String {
        let print = URL_SAFE_NO_PAD.encode(Sha256::digest(&self.certificate));
        let at = addresses.iter().map(ToString::to_string).collect::<Vec<_>>().join(",");
        format!("{PAGE}#1/{at}/{}/{print}/{}/{}", self.port, self.name, self.secret)
    }
}

/// Chosen by Windows, and kept from then on.
fn free_port() -> Result<u16> {
    Ok(UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?.local_addr()?.port())
}

fn random(length: usize) -> Result<String> {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789ab";
    let mut bytes = vec![0u8; length];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no random numbers: {e}"))?;
    Ok(bytes.iter().map(|b| LETTERS[(b % 64) as usize] as char).collect())
}

/// This PC's addresses that a phone on the same network could reach, best first.
fn addresses() -> Vec<Ipv4Addr> {
    let mut found: Vec<(bool, Ipv4Addr)> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.ip() {
            IpAddr::V4(ip) if ip.is_private() => Some((is_virtual(&i.name), ip)),
            _ => None,
        })
        .collect();
    found.sort_by_key(|(virtual_one, ip)| (*virtual_one, ip.octets()[0] != 192));
    // A short code is easier to scan, so leave those out that are unlikely to work.
    if found.first().is_some_and(|(virtual_one, _)| !virtual_one) {
        found.retain(|(virtual_one, _)| !virtual_one);
    }
    found.into_iter().map(|(_, ip)| ip).take(3).collect()
}

/// Networks between this PC and its virtual machines or VPN. Phones are rarely on those.
fn is_virtual(name: &str) -> bool {
    let name = name.to_lowercase();
    ["vethernet", "virtual", "vmware", "wsl", "tun", "tap", "vpn", "throne", "wireguard", "tailscale", "zerotier"]
        .iter()
        .any(|w| name.contains(w))
}

fn file(app: &AppHandle) -> Result<PathBuf> {
    Ok(app.path().app_config_dir()?.join("phone.json"))
}

/// Listens on the network only while the phone is the microphone or the window shows the code.
pub fn watch(app: &AppHandle) {
    let engine = &app.state::<App>().engine;
    let state = app.state::<Phone>();
    let mut follow = Follow::default();
    let mut wanted = || follow.check(app) || lock(&state.asked).is_some_and(|at| at.elapsed() < SHOWN);
    loop {
        std::thread::sleep(Duration::from_millis(250));
        if !wanted() {
            continue;
        }
        let served = file(app).and_then(|file| {
            let mut pairing = Pairing::load(&file)?;
            let socket = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, pairing.port)) {
                Ok(s) => s,
                Err(e) => {
                    // Another program took the port. The phone has to scan a new code then.
                    log::warn!("port {} is not free: {e}", pairing.port);
                    pairing.port = free_port()?;
                    pairing.save(&file)?;
                    UdpSocket::bind((Ipv4Addr::UNSPECIFIED, pairing.port))?
                }
            };
            *lock(&state.pairing) = Some(pairing.clone());
            *lock(&state.problem) = None;
            let muted = || engine.settings().muted;
            let mut go_on = || wanted() && lock(&state.pairing).as_ref() == Some(&pairing);
            serve(&pairing, &socket, engine.phone(), &muted, &mut go_on)
        });
        engine.phone().set_connected(false);
        if let Err(e) = served {
            log::warn!("could not listen for a phone: {e:#}");
            *lock(&state.problem) = Some(format!("{e:#}"));
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}

/// Whether the phone is the microphone, looked up only when the settings changed.
#[derive(Default)]
struct Follow {
    version: u64,
    wanted: bool,
}

impl Follow {
    fn check(&mut self, app: &AppHandle) -> bool {
        let engine = &app.state::<App>().engine;
        let version = engine.version();
        if version != self.version {
            self.version = version;
            self.wanted = engine.settings().input_device.as_deref() == Some(PHONE);
        }
        self.wanted
    }
}

#[derive(Serialize)]
pub struct Code {
    connected: bool,
    link: String,
    /// The QR code: its width in squares, and an SVG path of the dark ones.
    size: usize,
    path: String,
    problem: Option<String>,
}

/// The code to scan, for the window.
#[tauri::command(async)]
pub fn get_phone(app: AppHandle) -> Result<Code, String> {
    let state = app.state::<Phone>();
    *lock(&state.asked) = Some(Instant::now());
    let connected = app.state::<App>().engine.phone().connected();
    let mut problem = lock(&state.problem).clone();
    let addresses = addresses();
    if addresses.is_empty() {
        problem = Some("This PC is not on a network. Connect it to the same Wi-Fi or router as your phone".into());
    }
    let link = match &*lock(&state.pairing) {
        Some(p) if problem.is_none() => p.link(&addresses),
        _ => return Ok(Code { connected, link: String::new(), size: 0, path: String::new(), problem }),
    };
    let (size, path) = draw(&link).map_err(|e| format!("{e:#}"))?;
    Ok(Code { connected, link, size, path, problem })
}

/// Makes a new code, so phones with the old one cannot connect any more.
#[tauri::command(async)]
pub fn new_phone_code(app: AppHandle) -> Result<(), String> {
    let make = || {
        let pairing = Pairing::new()?;
        pairing.save(&file(&app)?)?;
        // `watch` sees this and starts over with the new one.
        *lock(&app.state::<Phone>().pairing) = Some(pairing);
        anyhow::Ok(())
    };
    make().map_err(|e| format!("{e:#}"))
}

fn draw(link: &str) -> Result<(usize, String)> {
    let code = qrcode::QrCode::with_error_correction_level(link, qrcode::EcLevel::L)?;
    let size = code.width();
    let mut path = String::new();
    for (i, color) in code.to_colors().into_iter().enumerate() {
        if color == qrcode::Color::Dark {
            path += &format!("M{} {}h1v1h-1z", i % size, i / size);
        }
    }
    Ok((size, path))
}

/// Takes in phones while `go_on`.
fn serve(
    pairing: &Pairing,
    socket: &UdpSocket,
    listener: &PhoneInput,
    muted: &dyn Fn() -> bool,
    go_on: &mut dyn FnMut() -> bool,
) -> Result<()> {
    let hmac = str0m::crypto::from_feature_flags().sha1_hmac_provider;
    let mut phone: Option<Connection> = None;
    let mut turned_away = String::new();
    let mut buf = [0u8; 2048];
    while go_on() {
        let mut wait = Duration::from_millis(200);
        if let Some(p) = &mut phone {
            match p.run(socket, listener, muted) {
                Ok(Some(next)) => wait = wait.min(next.saturating_duration_since(Instant::now())),
                gone => {
                    if let Err(e) = gone {
                        log::warn!("the phone's connection ended: {e:#}");
                    }
                    phone = None;
                    listener.set_connected(false);
                }
            }
        }
        socket.set_read_timeout(Some(wait.max(Duration::from_millis(1))))?;
        // Windows reports here when an earlier answer could not be delivered. That is no reason to stop.
        let Ok((n, from)) = socket.recv_from(&mut buf) else {
            if let Some(p) = &mut phone {
                p.tick();
            }
            continue;
        };
        let data = &buf[..n];
        if let Some(caller) = caller(pairing, data, |key, parts| hmac.sha1_hmac(key, parts)) {
            let known = phone.as_ref().is_some_and(|p| p.name == caller);
            if !known && caller != turned_away {
                if let Some(mut old) = phone.take() {
                    old.say("replaced");
                    let _ = old.run(socket, listener, muted);
                    turned_away = std::mem::take(&mut old.name);
                    listener.set_connected(false);
                }
                phone = Some(Connection::new(pairing, caller)?);
            }
        }
        if let Some(p) = &mut phone {
            p.receive(from, data);
        }
    }
    if let Some(mut p) = phone {
        p.say("stopped");
        let _ = p.run(socket, listener, muted);
    }
    Ok(())
}

/// The name of the phone that sent this, if it is asking to connect and knows the secret.
fn caller(pairing: &Pairing, data: &[u8], hmac: impl Fn(&[u8], &[&[u8]]) -> [u8; 20]) -> Option<String> {
    // The first byte tells these requests from everything else on the connection.
    if *data.first()? > 3 {
        return None;
    }
    let message = StunMessage::parse(data).ok()?;
    if !message.is_binding_request() {
        return None;
    }
    let (ours, theirs) = message.split_username()?;
    (ours == pairing.name && theirs.len() <= 256 && message.verify(pairing.secret.as_bytes(), hmac))
        .then(|| theirs.to_string())
}

/// One phone that is connecting or connected.
struct Connection {
    rtc: Rtc,
    name: String,
    secret: String,
    here: SocketAddr,
    talk: ChannelId,
    sound: ChannelId,
    /// The phone proved over the encrypted connection that it scanned the code.
    trusted: bool,
    heard: Instant,
    said: Instant,
}

impl Connection {
    fn new(pairing: &Pairing, name: String) -> Result<Self> {
        let cert = DtlsCert { certificate: pairing.certificate.clone(), private_key: pairing.private_key.clone() };
        let ours = IceCreds { ufrag: pairing.name.clone(), pass: pairing.secret.clone() };
        let mut rtc = Rtc::builder()
            .set_ice_lite(true)
            .set_dtls_cert(cert)
            .set_local_ice_credentials(ours)
            // The phone's certificate is new each time. It shows the secret instead, see `trusted`.
            .set_fingerprint_verification(false)
            .build(Instant::now());
        // Only a label: Windows picks the real address for each answer, also after a network change.
        let here = SocketAddr::from((Ipv4Addr::new(10, 0, 0, 1), pairing.port));
        rtc.add_local_candidate(Candidate::host(here, "udp")?);
        let mut api = rtc.direct_api();
        api.set_ice_controlling(false);
        // An ICE-lite side only answers, so it never needs the phone's password.
        api.set_remote_ice_credentials(IceCreds { ufrag: name.clone(), pass: String::new() });
        // Something has to be set, although it is not compared.
        api.set_remote_fingerprint(Fingerprint { hash_func: "sha-256".into(), bytes: vec![0; 32] });
        api.start_dtls(false)?;
        api.start_sctp(false);
        let talk = api.create_data_channel(ChannelConfig { negotiated: Some(0), label: "talk".into(), ..Default::default() });
        let sound = api.create_data_channel(ChannelConfig {
            negotiated: Some(1),
            label: "sound".into(),
            ordered: false,
            reliability: Reliability::MaxRetransmits { retransmits: 0 },
            ..Default::default()
        });
        let now = Instant::now();
        Ok(Self { rtc, name, secret: pairing.secret.clone(), here, talk, sound, trusted: false, heard: now, said: now })
    }

    fn receive(&mut self, source: SocketAddr, data: &[u8]) {
        let Ok(contents) = data.try_into() else { return };
        let now = Instant::now();
        let input = Input::Receive(now, Receive { proto: Protocol::Udp, source, destination: self.here, contents });
        if self.rtc.accepts(&input) {
            self.heard = now;
            if let Err(e) = self.rtc.handle_input(input) {
                log::debug!("ignoring a packet: {e}");
            }
        }
    }

    fn tick(&mut self) {
        let _ = self.rtc.handle_input(Input::Timeout(Instant::now()));
    }

    fn say(&mut self, text: &str) {
        if let Some(mut c) = self.rtc.channel(self.talk) {
            let _ = c.write(false, text.as_bytes());
        }
    }

    /// Sends what is due and handles what arrived. Returns when to call again, or `None` when the
    /// phone is gone.
    fn run(&mut self, socket: &UdpSocket, listener: &PhoneInput, muted: &dyn Fn() -> bool) -> Result<Option<Instant>> {
        if self.heard.elapsed() > GONE || !self.rtc.is_alive() {
            return Ok(None);
        }
        if self.trusted && self.said.elapsed() > Duration::from_millis(500) {
            // The phone notices by this that the connection works.
            self.said = Instant::now();
            self.say(if muted() { "muted" } else { "on" });
        }
        self.tick();
        loop {
            match self.rtc.poll_output()? {
                Output::Timeout(at) => return Ok(Some(at)),
                Output::Transmit(t) => {
                    let _ = socket.send_to(&t.contents, t.destination);
                }
                Output::Event(Event::ChannelData(d)) if d.id == self.talk => {
                    if !self.trusted && d.data == self.secret.as_bytes() {
                        self.trusted = true;
                        listener.set_connected(true);
                    } else if d.data == b"bye" {
                        return Ok(None);
                    }
                }
                Output::Event(Event::ChannelData(d)) if d.id == self.sound && self.trusted => {
                    if let Some((number, samples)) = read(&d.data) {
                        listener.packet(number, &samples);
                    }
                }
                Output::Event(_) => {}
            }
        }
    }
}

/// A packet is its number and then 16-bit samples at 48 kHz.
fn read(data: &[u8]) -> Option<(u32, Vec<f32>)> {
    let (number, sound) = data.split_first_chunk::<4>()?;
    if sound.is_empty() || sound.len() % 2 != 0 || sound.len() / 2 > LONGEST {
        return None;
    }
    let samples = sound.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect();
    Some((u32::from_le_bytes(*number), samples))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

    /// Does what the page on the phone does. Returns the last thing the PC said.
    fn call(pairing: &Pairing, secret: &str, print: &[u8], input: &PhoneInput, until: impl Fn(bool, &str) -> bool) -> String {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let here = socket.local_addr().unwrap();
        let pc = SocketAddr::from((Ipv4Addr::LOCALHOST, pairing.port));
        let mut rtc = Rtc::builder().build(Instant::now());
        rtc.add_local_candidate(Candidate::host(here, "udp").unwrap());
        rtc.add_remote_candidate(Candidate::host(pc, "udp").unwrap());
        let mut api = rtc.direct_api();
        api.set_ice_controlling(true);
        api.set_remote_ice_credentials(IceCreds { ufrag: pairing.name.clone(), pass: secret.into() });
        api.set_remote_fingerprint(Fingerprint { hash_func: "sha-256".into(), bytes: print.into() });
        api.start_dtls(true).unwrap();
        api.start_sctp(true);
        let talk = api.create_data_channel(ChannelConfig { negotiated: Some(0), ..Default::default() });
        let (mut said, mut buf) = (String::new(), [0u8; 2048]);
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(3) && !until(input.connected(), &said) {
            let at = loop {
                match rtc.poll_output() {
                    Ok(Output::Timeout(at)) => break at,
                    Ok(Output::Transmit(t)) => drop(socket.send_to(&t.contents, t.destination)),
                    Ok(Output::Event(Event::ChannelOpen(..))) => {
                        rtc.channel(talk).unwrap().write(false, secret.as_bytes()).unwrap();
                    }
                    Ok(Output::Event(Event::ChannelData(d))) => said = String::from_utf8(d.data).unwrap(),
                    Ok(_) => {}
                    Err(e) => return format!("{e}"),
                }
            };
            let wait = at.saturating_duration_since(Instant::now()).clamp(Duration::from_millis(1), Duration::from_millis(50));
            socket.set_read_timeout(Some(wait)).unwrap();
            let now = Instant::now();
            let _ = match socket.recv_from(&mut buf) {
                Ok((n, source)) => rtc.handle_input(Input::Receive(
                    now,
                    Receive { proto: Protocol::Udp, source, destination: here, contents: buf[..n].try_into().unwrap() },
                )),
                Err(_) => rtc.handle_input(Input::Timeout(now)),
            };
        }
        said
    }

    #[test]
    fn only_a_phone_with_the_code_gets_in() {
        let pairing = Pairing::new().unwrap();
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, pairing.port)).unwrap();
        let print = Sha256::digest(&pairing.certificate).to_vec();
        let (input, stop) = (PhoneInput::default(), AtomicBool::new(false));
        std::thread::scope(|s| {
            s.spawn(|| serve(&pairing, &socket, &input, &|| true, &mut || !stop.load(Relaxed)).unwrap());
            let wrong = "x".repeat(32);
            assert_eq!(call(&pairing, &wrong, &print, &input, |on, _| on), "");
            assert!(!input.connected());
            // A phone must notice when it talks to another PC.
            assert!(call(&pairing, &pairing.secret, &[1; 32], &input, |on, _| on).contains("fingerprint"));
            assert!(!input.connected());
            assert_eq!(call(&pairing, &pairing.secret, &print, &input, |_, said| !said.is_empty()), "muted");
            assert!(input.connected());
            // A second phone takes over, and the first one is told.
            let first = s.spawn(|| call(&pairing, &pairing.secret, &print, &input, |_, said| said == "replaced"));
            std::thread::sleep(Duration::from_millis(700));
            assert_eq!(call(&pairing, &pairing.secret, &print, &input, |_, said| !said.is_empty()), "muted");
            assert_eq!(first.join().unwrap(), "replaced");
            stop.store(true, Relaxed);
        });
    }

    #[test]
    fn packets_and_codes() {
        assert_eq!(read(&[1, 0, 0, 0, 0, 0x40, 0, 0x80]), Some((1, vec![0.5, -1.0])));
        assert_eq!(read(&[1, 0, 0, 0]), None);
        assert_eq!(read(&[1, 0, 0, 0, 5]), None);
        assert_eq!(read(&[0; 4 + 2 * LONGEST + 2]), None);
        let p = Pairing::new().unwrap();
        let link = p.link(&[Ipv4Addr::new(192, 168, 1, 11), Ipv4Addr::new(10, 0, 0, 7)]);
        assert!(link.starts_with(&format!("{PAGE}#1/192.168.1.11,10.0.0.7/{}/", p.port)));
        assert_eq!(link.split('/').next_back(), Some(p.secret.as_str()));
        let (size, path) = draw(&link).unwrap();
        assert!((40..54).contains(&size) && path.starts_with("M0 0h1v1h-1z"), "{size}");
        assert!(is_virtual("vEthernet (WSL)") && is_virtual("throne-tun") && !is_virtual("Wi-Fi"));
    }
}
