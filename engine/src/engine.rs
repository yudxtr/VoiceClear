//! Live audio: moves sound between Windows devices and the voice chain.
//!
//! Threads:
//! - device callbacks (owned by cpal) only copy samples to and from lock-free queues
//! - "voiceclear-dsp" runs the chain, one 10 ms frame at a time. It outlives device changes,
//!   because loading the noise-removal model takes seconds
//! - "voiceclear-engine" opens devices, and reopens them when something changes or fails

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, FromSample, SampleFormat, SizedSample, Stream, StreamInstant, SupportedStreamConfig};
use cpal::{InputCallbackInfo, StreamConfig};
use realfft::RealFftPlanner;
use rtrb::{Consumer, Producer, RingBuffer};
use serde::Serialize;

use crate::chain::{Chain, FrameStats};
use crate::dsp::{db_to_gain, gain_to_db};
use crate::echo::{Aligner, EchoCanceller, Stamp};
use crate::phone::{keep_going, PhoneInput, PHONE};
use crate::resample::Resampler;
use crate::settings::Settings;
use crate::{HOP, SAMPLE_RATE};

const FFT: usize = 2048;
pub const SPECTRUM_BINS: usize = 96;
/// Longest recording for tuning, comparing and saving.
const CLIP: usize = 120 * SAMPLE_RATE;

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", tag = "state", content = "message")]
pub enum Status {
    /// Switched off by the user.
    Off,
    /// No virtual cable selected yet.
    NeedsOutput,
    Starting,
    Running,
    /// Something is wrong; the engine keeps retrying.
    Error(String),
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub status: Status,
    pub input_db: f32,
    pub output_db: f32,
    pub noise_cut_db: f32,
    pub compression_db: f32,
    pub gate_open: bool,
    /// What the automatic volume adds, in dB.
    pub auto_volume_db: f32,
    /// How much echo is being taken away, in dB.
    pub echo_cut_db: f32,
    /// Why echo removal is not working, if it is on but cannot.
    pub echo_problem: Option<String>,
    /// Share of real time the DSP thread is busy, 0..=1.
    pub load: f32,
    pub latency_ms: f32,
    pub dropouts: u32,
    /// Output spectrum in dB, log-spaced from 20 Hz to 20 kHz.
    pub spectrum: Vec<f32>,
    pub muted: bool,
    pub talking: bool,
    pub recording: bool,
    /// Length of the recorded clip.
    pub clip_seconds: f32,
    /// Playback position of the clip in seconds, while it plays.
    pub preview: Option<f32>,
    /// Ids of the soundboard sounds playing now.
    pub playing: Vec<String>,
    /// Whether a phone is connected.
    pub phone: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Devices {
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    pub default_input: Option<String>,
    pub default_output: Option<String>,
}

#[derive(Default)]
struct AtomicF32(AtomicU32);
impl AtomicF32 {
    fn set(&self, v: f32) {
        self.0.store(v.to_bits(), Relaxed);
    }
    fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Relaxed))
    }
    /// Keeps the highest value until the UI collects it.
    fn raise(&self, v: f32) {
        // For values >= 0, comparing the raw bits orders floats correctly.
        self.0.fetch_max(v.max(0.0).to_bits(), Relaxed);
    }
    fn take(&self) -> f32 {
        f32::from_bits(self.0.swap(0, Relaxed))
    }
}

#[derive(Default)]
struct Meters {
    input: AtomicF32,
    output: AtomicF32,
    noise_cut: AtomicF32,
    compression: AtomicF32,
    gate_open: AtomicBool,
    auto_volume: AtomicF32,
    echo_cut: AtomicF32,
    load: AtomicF32,
    latency_ms: AtomicF32,
    dropouts: AtomicU32,
    /// A voice went out since the last look.
    voice: AtomicBool,
}

/// The recorded clip and the soundboard.
#[derive(Default)]
struct Studio {
    talking: AtomicBool,
    recording: AtomicBool,
    clip: Mutex<Vec<f32>>,
    previewing: AtomicBool,
    /// Play the clip as the microphone heard it instead of with the filters.
    original: AtomicBool,
    preview_at: AtomicUsize,
    /// Set by the first preview; headphones then stay open, as opening them interrupts the voice.
    wants_headphones: AtomicBool,
    playing: Mutex<Vec<Playing>>,
}

struct Playing {
    id: String,
    samples: Vec<i16>,
    at: usize,
    stopping: bool,
}

/// Adds up the next frame of all playing sounds and forgets the finished ones.
fn mix_sounds(playing: &mut Vec<Playing>, volumes: &HashMap<String, f32>, out: &mut [f32]) {
    out.fill(0.0);
    let len = out.len();
    playing.retain_mut(|p| {
        let gain = volumes.get(&p.id).copied().unwrap_or(1.0);
        for (i, (o, v)) in out.iter_mut().zip(&p.samples[p.at..]).enumerate() {
            // A stopped sound fades over its last frame, so it does not click.
            let fade = if p.stopping { 1.0 - i as f32 / len as f32 } else { 1.0 };
            *o += *v as f32 / 32767.0 * gain * fade;
        }
        p.at += len;
        !p.stopping && p.at < p.samples.len()
    });
}

struct Shared {
    phone: Arc<PhoneInput>,
    studio: Studio,
    settings: Mutex<Settings>,
    version: AtomicU64,
    changed: Condvar,
    quit: AtomicBool,
    status: Mutex<Status>,
    echo_problem: Mutex<Option<String>>,
    meters: Meters,
    recent: Mutex<Vec<f32>>,
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Engine {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(settings: Settings) -> Self {
        let shared = Arc::new(Shared {
            phone: Arc::default(),
            studio: Studio::default(),
            settings: Mutex::new(settings),
            version: AtomicU64::new(1),
            changed: Condvar::new(),
            quit: AtomicBool::new(false),
            status: Mutex::new(Status::Starting),
            echo_problem: Mutex::new(None),
            meters: Meters::default(),
            recent: Mutex::new(vec![0.0; FFT]),
        });
        let s = shared.clone();
        let thread = thread::Builder::new()
            .name("voiceclear-engine".into())
            .spawn(move || supervise(&s))
            .expect("could not start the engine thread");
        Self { shared, thread: Some(thread) }
    }

    pub fn settings(&self) -> Settings {
        lock(&self.shared.settings).clone()
    }

    /// Where the sound of a phone goes in.
    pub fn phone(&self) -> &Arc<PhoneInput> {
        &self.shared.phone
    }

    pub fn update(&self, settings: Settings) {
        *lock(&self.shared.settings) = settings;
        self.shared.version.fetch_add(1, Relaxed);
        self.shared.changed.notify_all();
    }

    /// Goes up with every settings change.
    pub fn version(&self) -> u64 {
        self.shared.version.load(Relaxed)
    }

    pub fn set_talking(&self, talking: bool) {
        self.shared.studio.talking.store(talking, Relaxed);
    }

    fn require_running(&self) -> Result<()> {
        if self.status() != Status::Running {
            bail!("Turn VoiceClear on first, and check that your microphone works");
        }
        Ok(())
    }

    /// Starts keeping what the microphone hears. Stops by itself after two minutes.
    pub fn start_recording(&self) -> Result<()> {
        self.require_running()?;
        self.stop_preview();
        let studio = &self.shared.studio;
        let mut clip = lock(&studio.clip);
        clip.clear();
        clip.reserve(CLIP);
        studio.recording.store(true, Relaxed);
        Ok(())
    }

    pub fn stop_recording(&self) {
        self.shared.studio.recording.store(false, Relaxed);
    }

    /// The recorded clip, 48 kHz mono, before any processing.
    pub fn clip(&self) -> Vec<f32> {
        lock(&self.shared.studio.clip).clone()
    }

    /// Ends recording and playback and frees the clip, for when the window closes.
    pub fn forget_clip(&self) {
        self.stop_recording();
        self.stop_preview();
        *lock(&self.shared.studio.clip) = Vec::new();
    }

    /// Repeats the recorded clip in the headphones. Others hear silence meanwhile.
    pub fn start_preview(&self, original: bool) -> Result<()> {
        self.require_running()?;
        let studio = &self.shared.studio;
        if studio.recording.load(Relaxed) || lock(&studio.clip).len() < SAMPLE_RATE / 2 {
            bail!("Record your voice first");
        }
        let s = self.settings();
        let headphones = match s.monitor.device {
            Some(n) => Some(n),
            None => cpal::default_host().default_output_device().and_then(|d| d.name().ok()),
        };
        if headphones.is_none() || headphones == s.output_device {
            bail!("Choose your headphones under \"Hear yourself\" first");
        }
        studio.original.store(original, Relaxed);
        if !studio.previewing.load(Relaxed) {
            studio.preview_at.store(0, Relaxed);
            studio.previewing.store(true, Relaxed);
            studio.wants_headphones.store(true, Relaxed);
            self.shared.changed.notify_all();
        }
        Ok(())
    }

    pub fn stop_preview(&self) {
        self.shared.studio.previewing.store(false, Relaxed);
    }

    /// Plays a sound, 48 kHz mono. `read` is only called when the sound is not playing yet;
    /// otherwise the sound stops.
    pub fn toggle_sound(&self, id: &str, read: impl FnOnce() -> Result<Vec<i16>>) -> Result<()> {
        self.require_running()?;
        let stop = |playing: &mut Vec<Playing>| {
            playing.iter_mut().find(|p| p.id == id).map(|p| p.stopping = true).is_some()
        };
        if stop(&mut lock(&self.shared.studio.playing)) {
            return Ok(());
        }
        // Reading can take a moment, so the audio thread must not wait for it.
        let samples = read()?;
        let mut playing = lock(&self.shared.studio.playing);
        if !stop(&mut playing) {
            playing.push(Playing { id: id.into(), samples, at: 0, stopping: false });
        }
        Ok(())
    }

    pub fn remove_sound(&self, id: &str) {
        lock(&self.shared.studio.playing).retain(|p| p.id != id);
    }

    pub fn stop_sounds(&self) {
        lock(&self.shared.studio.playing).iter_mut().for_each(|p| p.stopping = true);
    }

    pub fn status(&self) -> Status {
        lock(&self.shared.status).clone()
    }

    /// Whether others heard a voice since the last call.
    pub fn take_voice(&self) -> bool {
        self.shared.meters.voice.swap(false, Relaxed)
    }

    /// Current levels for the UI. Peaks are reset by each call.
    pub fn snapshot(&self) -> Snapshot {
        let m = &self.shared.meters;
        let status = self.status();
        let live = status == Status::Running;
        let db = |v: f32| if live { gain_to_db(v).max(-90.0) } else { -90.0 };
        let studio = &self.shared.studio;
        let recent = if live { lock(&self.shared.recent).clone() } else { vec![0.0; FFT] };
        Snapshot {
            input_db: db(m.input.take()),
            output_db: db(m.output.take()),
            noise_cut_db: if live { m.noise_cut.get() } else { 0.0 },
            compression_db: if live { m.compression.get() } else { 0.0 },
            gate_open: live && m.gate_open.load(Relaxed),
            auto_volume_db: if live { m.auto_volume.get() } else { 0.0 },
            echo_cut_db: if live { m.echo_cut.get() } else { 0.0 },
            echo_problem: if live { lock(&self.shared.echo_problem).clone() } else { None },
            load: if live { m.load.get() } else { 0.0 },
            latency_ms: if live { m.latency_ms.get() } else { 0.0 },
            dropouts: m.dropouts.load(Relaxed),
            spectrum: spectrum(&recent),
            muted: lock(&self.shared.settings).muted,
            talking: studio.talking.load(Relaxed),
            recording: studio.recording.load(Relaxed),
            clip_seconds: lock(&studio.clip).len() as f32 / SAMPLE_RATE as f32,
            preview: studio
                .previewing
                .load(Relaxed)
                .then(|| studio.preview_at.load(Relaxed) as f32 / SAMPLE_RATE as f32),
            playing: if live { lock(&studio.playing).iter().map(|p| p.id.clone()).collect() } else { Vec::new() },
            phone: self.shared.phone.connected(),
            status,
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shared.quit.store(true, Relaxed);
        self.shared.changed.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn spectrum(recent: &[f32]) -> Vec<f32> {
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FFT);
    let mut x: Vec<f32> = recent
        .iter()
        .enumerate()
        .map(|(i, v)| v * (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / FFT as f32).cos()))
        .collect();
    let mut y = fft.make_output_vec();
    if fft.process(&mut x, &mut y).is_err() {
        return vec![-90.0; SPECTRUM_BINS];
    }
    let hz_per_bin = SAMPLE_RATE as f32 / FFT as f32;
    let edge = |i: usize| 20.0 * 1000f32.powf(i as f32 / SPECTRUM_BINS as f32) / hz_per_bin;
    (0..SPECTRUM_BINS)
        .map(|i| {
            let lo = edge(i) as usize;
            let hi = (edge(i + 1).ceil() as usize).clamp(lo + 1, y.len());
            let p = y[lo..hi].iter().map(|c| c.norm_sqr()).fold(0.0, f32::max);
            // A full-scale sine reads 0 dB.
            gain_to_db(p.sqrt() * 4.0 / FFT as f32).max(-90.0)
        })
        .collect()
}

// cpal's own `input_devices()` and `output_devices()` probe every format of every device,
// which can take seconds. Asking for the default format answers the same question in
// milliseconds: it only succeeds in the direction a device supports.
pub(crate) fn is_input(d: &Device) -> bool {
    d.default_input_config().is_ok()
}

pub(crate) fn is_output(d: &Device) -> bool {
    d.default_output_config().is_ok()
}

pub fn list_devices() -> Result<Devices> {
    let host = cpal::default_host();
    let (mut inputs, mut outputs) = (Vec::new(), Vec::new());
    for d in host.devices()? {
        let Ok(name) = d.name() else { continue };
        if is_input(&d) {
            inputs.push(name);
        } else if is_output(&d) {
            outputs.push(name);
        }
    }
    Ok(Devices {
        inputs,
        outputs,
        default_input: host.default_input_device().and_then(|d| d.name().ok()),
        default_output: host.default_output_device().and_then(|d| d.name().ok()),
    })
}

// ------------------------------------------------------------ supervision

/// The settings that require devices to be reopened when they change.
type DeviceKey = (bool, Option<String>, Option<String>, bool, Option<Option<String>>, Option<Option<String>>);

fn device_key(s: &Settings, studio: &Studio) -> DeviceKey {
    (
        s.enabled,
        s.input_device.clone(),
        s.output_device.clone(),
        s.monitor.enabled,
        needs_headphones(s, studio).then(|| s.monitor.device.clone()),
        s.echo.enabled.then(|| s.echo.device.clone()),
    )
}

fn needs_headphones(s: &Settings, studio: &Studio) -> bool {
    s.monitor.enabled || studio.wants_headphones.load(Relaxed) || (s.hear_sounds && !s.sounds.is_empty())
}

fn default_output_name() -> Option<String> {
    cpal::default_host().default_output_device().and_then(|d| d.name().ok())
}

fn supervise(shared: &Arc<Shared>) {
    let set_status = |s: Status| *lock(&shared.status) = s;
    let mut worker: Option<Worker> = None;
    while !shared.quit.load(Relaxed) {
        let settings = lock(&shared.settings).clone();
        let key = device_key(&settings, &shared.studio);
        let mut failed = false;
        let mut session = None;

        shared.studio.recording.store(false, Relaxed);
        if !settings.enabled {
            set_status(Status::Off);
        } else if settings.output_device.is_none() {
            set_status(Status::NeedsOutput);
        } else {
            if !matches!(*lock(&shared.status), Status::Error(_)) {
                set_status(Status::Starting);
            }
            if worker.as_ref().is_some_and(|w| w.thread.is_finished()) {
                worker = None;
            }
            let opened = match &worker {
                Some(w) => Session::open(w, &settings, shared),
                None => Worker::start(shared).and_then(|w| Session::open(worker.insert(w), &settings, shared)),
            };
            match opened {
                Ok(s) => {
                    *lock(&shared.echo_problem) = s.echo_problem.clone();
                    session = Some(s);
                    set_status(Status::Running);
                }
                Err(e) => {
                    log::warn!("could not start audio: {e:#}");
                    set_status(Status::Error(format!("{e:#}")));
                    failed = true;
                }
            }
        }

        let opened = Instant::now();
        // Echo removal has to listen to the speakers in use, so follow Windows when they change.
        let follow = (session.is_some() && settings.echo.enabled && settings.echo.device.is_none())
            .then(default_output_name);
        let mut looked = Instant::now();
        loop {
            let guard = lock(&shared.settings);
            let (guard, _) = shared
                .changed
                .wait_timeout(guard, Duration::from_millis(200))
                .unwrap_or_else(|e| e.into_inner());
            if shared.quit.load(Relaxed) || device_key(&guard, &shared.studio) != key {
                break;
            }
            drop(guard);
            if let Some(why) = session.as_ref().and_then(Session::failure) {
                log::warn!("audio stopped: {why}");
                drop(session.take());
                set_status(Status::Error(why));
                failed = true;
            }
            if let Some(name) = follow.as_ref().filter(|_| looked.elapsed() > Duration::from_secs(3)) {
                looked = Instant::now();
                if default_output_name() != *name {
                    break;
                }
            }
            if failed && opened.elapsed() > Duration::from_secs(2) {
                break;
            }
        }
    }
}

// ------------------------------------------------------------ DSP thread

struct Job {
    io: Io,
    stop: Arc<AtomicBool>,
    fault: Arc<Mutex<Option<String>>>,
}

/// The thread that owns the voice chain. It ends when the `Worker` is dropped.
struct Worker {
    jobs: Sender<Job>,
    thread: JoinHandle<()>,
}

impl Worker {
    /// Returns once the noise-removal model is loaded.
    fn start(shared: &Arc<Shared>) -> Result<Self> {
        let (jobs, inbox) = channel::<Job>();
        let (ready, loaded) = channel::<Result<()>>();
        let shared = shared.clone();
        let thread = thread::Builder::new().name("voiceclear-dsp".into()).spawn(move || {
            // The model has to be created on the thread that uses it.
            let settings = lock(&shared.settings).clone();
            let mut chain = match Chain::new(&settings) {
                Ok(c) => c,
                Err(e) => {
                    let _ = ready.send(Err(e));
                    return;
                }
            };
            let _ = ready.send(Ok(()));
            raise_priority();
            while let Ok(job) = inbox.recv() {
                if let Err(e) = run_dsp(&shared, &job.stop, &mut chain, job.io) {
                    *lock(&job.fault) = Some(format!("Audio processing failed: {e:#}"));
                }
            }
        })?;
        loaded.recv().context("Noise removal could not start")??;
        Ok(Self { jobs, thread })
    }
}

// ------------------------------------------------------------ one session

struct Session {
    /// Dropping a stream closes its device.
    _streams: Vec<Stream>,
    stop: Arc<AtomicBool>,
    fault: Arc<Mutex<Option<String>>>,
    dsp: Thread,
    echo_problem: Option<String>,
    /// Only while the phone is the microphone.
    phone: Option<Arc<PhoneInput>>,
}

fn find(host: &cpal::Host, usable: fn(&Device) -> bool, name: &str, role: &str) -> Result<Device> {
    // Some drivers give their input and output the same name, so check the direction too.
    host.devices()?
        .find(|d| d.name().is_ok_and(|n| n == name) && usable(d))
        .ok_or_else(|| anyhow!("{role} \"{name}\" is not connected"))
}

/// Headphones that are only used for sounds and previews must never stop the voice itself.
fn optional<T>(r: Result<T>, required: bool) -> Result<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) if required => Err(e),
        Err(e) => {
            log::warn!("continuing without headphones: {e:#}");
            Ok(None)
        }
    }
}

impl Session {
    fn open(worker: &Worker, s: &Settings, shared: &Shared) -> Result<Self> {
        let host = cpal::default_host();
        let fault = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));

        let input = match s.input_device.as_deref() {
            Some(PHONE) => None,
            Some(n) => Some(find(&host, is_input, n, "Microphone")?),
            None => Some(host.default_input_device().context("No microphone found")?),
        };
        let out_name = s.output_device.as_deref().context("No output selected")?;
        let output = find(&host, is_output, out_name, "Output")?;
        let monitor = if needs_headphones(s, &shared.studio) {
            let found = match &s.monitor.device {
                Some(n) => find(&host, is_output, n, "Listen-back device"),
                None => host.default_output_device().context("No headphones found"),
            }
            .and_then(|d| match d.name() {
                Ok(n) if n == out_name => {
                    Err(anyhow!("Listen-back and output are both set to \"{n}\". Pick your headphones for listen-back"))
                }
                _ => Ok(d),
            });
            optional(found, s.monitor.enabled)?
        } else {
            None
        };
        let dsp = worker.thread.thread().clone();
        let mut session = Self { _streams: Vec::new(), stop, fault, dsp, echo_problem: None, phone: None };

        let (stream, mut sink) = open_output(&output, &session.fault)
            .with_context(|| format!("Could not open output \"{out_name}\""))?;
        session._streams.push(stream);
        let monitor = match monitor {
            Some(d) => {
                let opened = open_output(&d, &session.fault).context("Could not open listen-back device");
                optional(opened, s.monitor.enabled)?.map(|(stream, sink)| {
                    session._streams.push(stream);
                    sink
                })
            }
            None => None,
        };
        // Echo removal must never stop the voice itself either.
        let clock = Clock::default();
        let speakers = s.echo.enabled.then(|| {
            if input.is_none() {
                bail!("Echo removal needs a microphone on this PC, so it is off while you use your phone");
            }
            open_speakers(&host, s, out_name, &clock, &session.fault)
        });
        let speakers = match speakers {
            Some(Ok((stream, capture))) => {
                session._streams.push(stream);
                Some(capture)
            }
            Some(Err(e)) => {
                log::warn!("continuing without echo removal: {e:#}");
                session.echo_problem = Some(format!("{e:#}"));
                None
            }
            None => None,
        };
        let mic = if let Some(input) = input {
            let config = input.default_input_config().context("Could not open microphone")?;
            let stamped = speakers.is_some().then_some(&clock);
            let (stream, mic) =
                open_input(&input, config, "Microphone", Some(session.dsp.clone()), stamped, &session.fault)
                    .context("Could not open microphone")?;
            session._streams.push(stream);
            mic
        } else {
            let phone = shared.phone.clone();
            let mic = phone.open(session.dsp.clone());
            session.phone = Some(phone.clone());
            let stop = session.stop.clone();
            thread::Builder::new().name("voiceclear-phone-pace".into()).spawn(move || keep_going(phone, stop))?;
            sink.expect_uneven_arrival();
            mic
        };

        let io = Io { mic, speakers, output: sink, monitor };
        let job = Job { io, stop: session.stop.clone(), fault: session.fault.clone() };
        worker.jobs.send(job).ok().context("The audio thread stopped")?;
        for s in &session._streams {
            s.play()?;
        }
        Ok(session)
    }

    fn failure(&self) -> Option<String> {
        lock(&self.fault).clone()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        self._streams.clear();
        if let Some(phone) = &self.phone {
            phone.close();
        }
        self.dsp.unpark();
    }
}

struct Io {
    mic: Capture,
    /// What the speakers play, for echo removal.
    speakers: Option<Capture>,
    output: Sink,
    monitor: Option<Sink>,
}

fn on_error(fault: &Arc<Mutex<Option<String>>>, what: &'static str) -> impl FnMut(cpal::StreamError) + Send {
    let fault = fault.clone();
    move |e| {
        let text = match e {
            cpal::StreamError::DeviceNotAvailable => format!("{what} was disconnected"),
            e => format!("{what}: {e}"),
        };
        *lock(&fault) = Some(text);
    }
}

/// Sound arriving from a device.
pub(crate) struct Capture {
    pub(crate) samples: Consumer<f32>,
    /// When each group of samples was recorded and how long it is. Only filled if a [`Clock`]
    /// was given, and always after the samples themselves.
    pub(crate) stamps: Consumer<(Stamp, usize)>,
    pub(crate) rate: u32,
}

/// Seconds since the first stamp of a session, on the clock that all devices share.
#[derive(Clone, Default)]
pub(crate) struct Clock(Arc<OnceLock<StreamInstant>>);

impl Clock {
    fn seconds(&self, t: StreamInstant) -> f64 {
        let base = self.0.get_or_init(|| t);
        match t.duration_since(base) {
            Some(d) => d.as_secs_f64(),
            None => -base.duration_since(&t).unwrap_or_default().as_secs_f64(),
        }
    }
}

/// Listens to what an output device plays.
fn open_speakers(
    host: &cpal::Host,
    s: &Settings,
    virtual_mic: &str,
    clock: &Clock,
    fault: &Arc<Mutex<Option<String>>>,
) -> Result<(Stream, Capture)> {
    let device = match &s.echo.device {
        Some(n) => find(host, is_output, n, "Speakers")?,
        None => host.default_output_device().context("No speakers found")?,
    };
    if device.name()? == virtual_mic {
        // It would hear the user's own voice there, and take that away.
        bail!("These speakers are the virtual mic itself. Pick the speakers you listen with");
    }
    // Windows records an output device when it is opened for input.
    let config = device.default_output_config()?;
    open_input(&device, config, "Speakers", None, Some(clock), fault).context("Could not listen to the speakers")
}

pub(crate) fn open_input(
    device: &Device,
    config: SupportedStreamConfig,
    what: &'static str,
    wake: Option<Thread>,
    clock: Option<&Clock>,
    fault: &Arc<Mutex<Option<String>>>,
) -> Result<(Stream, Capture)> {
    let rate = config.sample_rate().0;
    let (tx, samples) = RingBuffer::new(rate as usize / 2);
    let (stamp_tx, stamps) = RingBuffer::new(if clock.is_some() { 256 } else { 1 });
    let mut stamper = clock.cloned().map(|clock| (clock, stamp_tx));
    let mut index = 0u64;
    let stamp = move |info: &InputCallbackInfo, delivered: usize| {
        if let Some((clock, tx)) = &mut stamper {
            let _ = tx.push((Stamp { index, at: clock.seconds(info.timestamp().capture) }, delivered));
        }
        index += delivered as u64;
    };

    fn build<T: SizedSample>(
        device: &Device,
        config: &StreamConfig,
        mut tx: Producer<f32>,
        wake: Option<Thread>,
        mut stamp: impl FnMut(&InputCallbackInfo, usize) + Send + 'static,
        err: impl FnMut(cpal::StreamError) + Send + 'static,
    ) -> Result<Stream>
    where
        f32: FromSample<T>,
    {
        let ch = config.channels.max(1) as usize;
        Ok(device.build_input_stream(
            config,
            move |data: &[T], info: &InputCallbackInfo| {
                let room = tx.slots();
                for frame in data.chunks_exact(ch) {
                    let sum: f32 = frame.iter().map(|s| s.to_sample::<f32>()).sum();
                    // A full queue means the DSP thread stalled; dropping is all we can do.
                    let _ = tx.push(sum / ch as f32);
                }
                stamp(info, (data.len() / ch).min(room));
                if let Some(t) = &wake {
                    t.unpark();
                }
            },
            err,
            None,
        )?)
    }

    let cfg = config.config();
    let err = on_error(fault, what);
    let stream = match config.sample_format() {
        SampleFormat::F32 => build::<f32>(device, &cfg, tx, wake, stamp, err),
        SampleFormat::I16 => build::<i16>(device, &cfg, tx, wake, stamp, err),
        SampleFormat::I32 => build::<i32>(device, &cfg, tx, wake, stamp, err),
        SampleFormat::U8 => build::<u8>(device, &cfg, tx, wake, stamp, err),
        f => bail!("unsupported sample format {f}"),
    }?;
    Ok((stream, Capture { samples, stamps, rate }))
}

/// Echo removal for one session.
struct EchoRemoval {
    speakers: Capture,
    aligner: Aligner,
    canceller: EchoCanceller,
    scratch: Vec<f32>,
    /// Frames since the last debug message.
    quiet: u32,
}

impl EchoRemoval {
    fn new(speakers: Capture, mic_rate: u32) -> Self {
        let aligner = Aligner::new(mic_rate, speakers.rate);
        let scratch = Vec::with_capacity(speakers.rate as usize / 2);
        Self { speakers, aligner, canceller: EchoCanceller::new(), scratch, quiet: 0 }
    }

    /// Collects everything both devices delivered since the last call.
    fn collect(&mut self, mic: &mut Consumer<(Stamp, usize)>) {
        while let Ok((s, _)) = mic.pop() {
            self.aligner.mic_stamp(s);
        }
        while let Ok((stamp, len)) = self.speakers.stamps.pop() {
            self.scratch.clear();
            self.scratch.extend((0..len).map_while(|_| self.speakers.samples.pop().ok()));
            self.aligner.far(stamp, &self.scratch);
        }
    }

    /// `index` counts the 48 kHz microphone samples before this frame.
    fn process(&mut self, index: u64, frame: &mut [f32; HOP]) {
        let mut far = [0.0f32; HOP];
        if self.aligner.read(index, &mut far) {
            self.canceller.relearn();
        }
        self.canceller.process(frame, &far);
        self.quiet += 1;
        if self.quiet == 100 {
            self.quiet = 0;
            log::debug!("echo: {:.1} ms spare, cut {:.1} dB", self.aligner.spare() * 1000.0, self.canceller.cut_db());
        }
    }
}

/// State shared between a [`Sink`] and its device callback.
#[derive(Default)]
pub(crate) struct Playback {
    /// False until enough audio is queued, and again after running dry.
    pub(crate) flowing: AtomicBool,
    ran_dry: AtomicU32,
}

fn open_output(device: &Device, fault: &Arc<Mutex<Option<String>>>) -> Result<(Stream, Sink)> {
    let (stream, tx, playback, rate) = open_playback(device, fault)?;
    Ok((stream, Sink::new(tx, playback, rate)))
}

/// Opens a device that plays what is queued, at the sample rate it returns.
pub(crate) fn open_playback(
    device: &Device,
    fault: &Arc<Mutex<Option<String>>>,
) -> Result<(Stream, Producer<f32>, Arc<Playback>, u32)> {
    let config = device.default_output_config()?;
    let rate = config.sample_rate().0;
    let (tx, rx) = RingBuffer::new(rate as usize / 2);
    let playback = Arc::new(Playback::default());

    fn build<T: SizedSample + FromSample<f32>>(
        device: &Device,
        config: &StreamConfig,
        mut rx: Consumer<f32>,
        playback: Arc<Playback>,
        err: impl FnMut(cpal::StreamError) + Send + 'static,
    ) -> Result<Stream> {
        let ch = config.channels.max(1) as usize;
        Ok(device.build_output_stream(
            config,
            move |data: &mut [T], _: &_| {
                let mut flowing = playback.flowing.load(Relaxed);
                for frame in data.chunks_exact_mut(ch) {
                    let v = if flowing {
                        rx.pop().unwrap_or_else(|_| {
                            flowing = false;
                            playback.flowing.store(false, Relaxed);
                            playback.ran_dry.fetch_add(1, Relaxed);
                            0.0
                        })
                    } else {
                        0.0
                    };
                    // Front left and right only; surround channels stay silent.
                    for (i, s) in frame.iter_mut().enumerate() {
                        *s = T::from_sample(if i < 2 { v } else { 0.0 });
                    }
                }
            },
            err,
            None,
        )?)
    }

    let cfg = config.config();
    let err = on_error(fault, "Output device");
    let p = playback.clone();
    let stream = match config.sample_format() {
        SampleFormat::F32 => build::<f32>(device, &cfg, rx, p, err),
        SampleFormat::I16 => build::<i16>(device, &cfg, rx, p, err),
        SampleFormat::I32 => build::<i32>(device, &cfg, rx, p, err),
        SampleFormat::U8 => build::<u8>(device, &cfg, rx, p, err),
        f => bail!("unsupported sample format {f}"),
    }?;
    Ok((stream, tx, playback, rate))
}

/// Feeds one output device and keeps its queue at a steady length.
struct Sink {
    tx: Producer<f32>,
    playback: Arc<Playback>,
    resampler: Resampler,
    scratch: Vec<f32>,
    rate: f32,
    /// Queue length to aim for, in samples. Grows a little after each dropout.
    target: f32,
    /// How far the target may grow, and how much more than the target may be queued.
    most: f32,
    spare: f32,
    level: f32,
    seen_dry: u32,
}

impl Sink {
    fn new(tx: Producer<f32>, playback: Arc<Playback>, rate: u32) -> Self {
        let target = rate as f32 * 0.025;
        Self {
            tx,
            playback,
            resampler: Resampler::new(SAMPLE_RATE as u32, rate),
            scratch: Vec::with_capacity(HOP * 5),
            rate: rate as f32,
            target,
            most: rate as f32 * 0.06,
            spare: rate as f32 * 0.03,
            level: target,
            seen_dry: 0,
        }
    }

    /// Wi-Fi delivers sound in bursts, so keep more of it ready.
    fn expect_uneven_arrival(&mut self) {
        self.target = self.rate * 0.06;
        self.level = self.target;
        self.most = self.rate * 0.15;
        self.spare = self.rate * 0.06;
    }

    fn queued(&self) -> usize {
        self.tx.buffer().capacity() - self.tx.slots()
    }

    fn latency_ms(&self) -> f32 {
        self.level / self.rate * 1000.0
    }

    /// Queues one frame. Returns how many dropouts happened since the last call.
    fn push(&mut self, frame: &[f32]) -> u32 {
        let dry = self.playback.ran_dry.load(Relaxed);
        let dropouts = dry.wrapping_sub(self.seen_dry);
        if dropouts > 0 {
            self.seen_dry = dry;
            self.target = (self.target + self.rate * 0.005).min(self.most);
            self.level = self.target;
        }

        self.scratch.clear();
        self.resampler.process(frame, &mut self.scratch);
        let queued = self.queued() as f32;
        if queued < self.target + self.spare {
            for v in &self.scratch {
                let _ = self.tx.push(*v);
            }
        } else {
            // Too far behind, for example while devices start or after sleep: skip ahead.
            self.level = queued;
        }

        let queued = self.queued() as f32;
        if self.playback.flowing.load(Relaxed) {
            self.level += (queued - self.level) * 0.02;
            let error = (self.level - self.target) / self.target;
            self.resampler.set_speed(1.0 + (error as f64 * 0.004).clamp(-0.004, 0.004));
        } else if queued >= self.target {
            self.level = queued;
            self.playback.flowing.store(true, Relaxed);
        }
        dropouts
    }
}

/// Asks Windows to schedule this thread like other professional audio software.
fn raise_priority() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::AvSetMmThreadCharacteristicsW;
        let task: Vec<u16> = "Pro Audio\0".encode_utf16().collect();
        let mut index = 0;
        if AvSetMmThreadCharacteristicsW(task.as_ptr(), &mut index).is_null() {
            log::warn!("could not raise audio thread priority");
        }
    }
}

fn run_dsp(shared: &Shared, stop: &AtomicBool, chain: &mut Chain, mut io: Io) -> Result<()> {
    let opened = Instant::now();
    let mut version = 0;
    let mut monitor_gain = 1.0;
    let (mut hear_voice, mut hear_sounds) = (false, false);
    let mut volumes = HashMap::new();
    let (mut raw_frame, mut sounds) = ([0.0f32; HOP], [0.0f32; HOP]);
    // Share of the original recording in the headphones, faded when the user switches.
    let mut original = 0.0f32;
    // Frames to stay silent after a preview, until it has left the filters.
    let mut settle = 0;
    let studio = &shared.studio;
    let mut echo = io.speakers.take().map(|s| EchoRemoval::new(s, io.mic.rate));
    // 48 kHz microphone samples handled so far.
    let mut index = 0u64;
    let mut resampler = Resampler::new(io.mic.rate, SAMPLE_RATE as u32);
    let mut raw = Vec::with_capacity(io.mic.rate as usize / 2);
    let mut pending: Vec<f32> = Vec::with_capacity(SAMPLE_RATE);
    let mut frame = [0.0f32; HOP];
    let meters = &shared.meters;
    let max_backlog = SAMPLE_RATE / 5;

    while !stop.load(Relaxed) {
        raw.clear();
        while let Ok(v) = io.mic.samples.pop() {
            raw.push(v);
        }
        resampler.process(&raw, &mut pending);
        if pending.len() < HOP {
            thread::park_timeout(Duration::from_millis(20));
            continue;
        }
        if pending.len() > max_backlog {
            // Never let delay build up in a live conversation.
            index += (pending.len() - HOP * 2) as u64;
            pending.drain(..pending.len() - HOP * 2);
            if opened.elapsed() > Duration::from_secs(1) {
                meters.dropouts.fetch_add(1, Relaxed);
            }
        }

        let now = shared.version.load(Relaxed);
        if now != version {
            if let Ok(s) = shared.settings.try_lock() {
                version = now;
                monitor_gain = db_to_gain(s.monitor.volume_db.clamp(-60.0, 12.0));
                hear_voice = s.monitor.enabled;
                hear_sounds = s.hear_sounds;
                volumes.clear();
                volumes.extend(s.sounds.iter().map(|x| {
                    (x.id.clone(), db_to_gain((x.volume_db + s.sounds_volume_db).clamp(-60.0, 12.0)))
                }));
                chain.configure(&s);
            }
        }

        if let Some(e) = &mut echo {
            e.collect(&mut io.mic.stamps);
        }
        let mut used = 0;
        while pending.len() - used >= HOP {
            let started = Instant::now();
            frame.copy_from_slice(&pending[used..used + HOP]);
            used += HOP;
            if let Some(e) = &mut echo {
                e.process(index, &mut frame);
                meters.echo_cut.set(e.canceller.cut_db());
            }
            index += HOP as u64;
            if studio.recording.load(Relaxed) {
                let mut clip = lock(&studio.clip);
                clip.extend_from_slice(&frame);
                if clip.len() >= CLIP {
                    studio.recording.store(false, Relaxed);
                }
            }
            let previewing = studio.previewing.load(Relaxed);
            if previewing {
                next_clip_frame(studio, &mut frame);
                settle = 30;
            }
            raw_frame.copy_from_slice(&frame);
            mix_sounds(&mut lock(&studio.playing), &volumes, &mut sounds);
            chain.set_talking(studio.talking.load(Relaxed));
            chain.set_previewing(previewing);
            let stats = chain.process(&mut frame, if previewing { &[0.0; HOP] } else { &sounds })?;
            if stats.voice && settle == 0 {
                meters.voice.store(true, Relaxed);
            }
            let lost = if settle > 0 {
                settle -= 1;
                io.output.push(&sounds.map(|v| v.clamp(-0.89, 0.89)))
            } else {
                io.output.push(&frame)
            };
            // Devices stutter while they start up; that is not worth reporting.
            if opened.elapsed() > Duration::from_secs(1) {
                meters.dropouts.fetch_add(lost, Relaxed);
            }
            publish(shared, &stats, &frame);
            if let Some(m) = &mut io.monitor {
                if previewing {
                    let goal = if studio.original.load(Relaxed) { 1.0 } else { 0.0 };
                    for (v, r) in frame.iter_mut().zip(&raw_frame) {
                        original += (goal - original) * 0.005;
                        *v += (r - *v) * original;
                    }
                } else if !hear_voice {
                    frame = if hear_sounds { sounds } else { [0.0; HOP] };
                }
                frame.iter_mut().for_each(|v| *v *= monitor_gain);
                m.push(&frame);
            }
            let load = started.elapsed().as_secs_f32() * SAMPLE_RATE as f32 / HOP as f32;
            meters.load.set(meters.load.get() * 0.95 + load * 0.05);
        }
        pending.drain(..used);
        // Capture period + frame + model look-ahead + output queue.
        let model = if lock_enabled(shared) { 30.0 } else { 0.0 };
        let model = if echo.is_some() { model + 10.0 } else { model };
        meters.latency_ms.set(10.0 + 10.0 + model + io.output.latency_ms());
    }
    Ok(())
}

/// Reads the next frame of the clip, starting over at the end.
fn next_clip_frame(studio: &Studio, frame: &mut [f32]) {
    let clip = lock(&studio.clip);
    let at = studio.preview_at.load(Relaxed);
    let at = if at + frame.len() > clip.len() { 0 } else { at };
    match clip.get(at..at + frame.len()) {
        Some(part) => frame.copy_from_slice(part),
        None => frame.fill(0.0),
    }
    studio.preview_at.store(at + frame.len(), Relaxed);
}

fn lock_enabled(shared: &Shared) -> bool {
    shared.settings.try_lock().map_or(true, |s| s.noise.enabled)
}

fn publish(shared: &Shared, stats: &FrameStats, frame: &[f32]) {
    let m = &shared.meters;
    m.input.raise(stats.input_peak);
    m.output.raise(stats.output_peak);
    m.noise_cut.set(stats.noise_cut_db);
    m.compression.set(stats.compression_db);
    m.auto_volume.set(stats.auto_volume_db);
    m.gate_open.store(stats.gate_open, Relaxed);
    // The UI may hold this briefly; skipping one frame of a picture is harmless.
    if let Ok(mut r) = shared.recent.try_lock() {
        r.copy_within(frame.len().., 0);
        let at = r.len() - frame.len();
        r[at..].copy_from_slice(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_mix_stop_smoothly_and_finish() {
        let sound = |id: &str, len| Playing { id: id.into(), samples: vec![16384; len], at: 0, stopping: false };
        let mut playing = vec![sound("a", HOP * 2 + 100), sound("b", HOP * 50)];
        let volumes = HashMap::from([("b".to_string(), 0.5)]);
        let mut out = [9.0; HOP];
        mix_sounds(&mut playing, &volumes, &mut out);
        assert!(out.iter().all(|v| (v - 0.75).abs() < 1e-4));
        playing[1].stopping = true;
        mix_sounds(&mut playing, &volumes, &mut out);
        assert!((out[0] - 0.75).abs() < 0.01 && (out[HOP - 1] - 0.5).abs() < 0.01);
        assert_eq!(playing.len(), 1);
        mix_sounds(&mut playing, &volumes, &mut out);
        assert!((out[99] - 0.5).abs() < 1e-4 && out[100] == 0.0 && playing.is_empty());
    }

    #[test]
    fn the_clip_repeats_and_an_empty_one_is_silent() {
        let studio = Studio::default();
        let mut f = [1.0; HOP];
        next_clip_frame(&studio, &mut f);
        assert_eq!(f, [0.0; HOP]);
        studio.preview_at.store(0, Relaxed);
        *lock(&studio.clip) = (0..HOP * 2 + 7).map(|i| i as f32).collect();
        let starts: Vec<f32> = (0..3).map(|_| { next_clip_frame(&studio, &mut f); f[0] }).collect();
        assert_eq!(starts, [0.0, HOP as f32, 0.0]);
    }
    #[test]
    fn spectrum_puts_a_tone_in_the_right_place() {
        let x: Vec<f32> = (0..FFT)
            .map(|i| (std::f32::consts::TAU * 1000.0 * i as f32 / SAMPLE_RATE as f32).sin())
            .collect();
        let s = spectrum(&x);
        let top = (0..s.len()).max_by(|a, b| s[*a].total_cmp(&s[*b])).unwrap();
        let freq = 20.0 * 1000f32.powf((top as f32 + 0.5) / SPECTRUM_BINS as f32);
        assert!((900.0..1100.0).contains(&freq), "{freq}");
        assert!(s[top].abs() < 2.0, "{}", s[top]);
    }

    /// Simulates an output device whose clock is 0.05% fast or slow for two minutes.
    #[test]
    fn sink_absorbs_clock_drift_without_dropouts() {
        for drift in [0.9995, 1.0005] {
            let (tx, mut rx) = RingBuffer::new(24_000);
            let playback = Arc::new(Playback::default());
            let mut sink = Sink::new(tx, playback.clone(), 48_000);
            let mut owed = 0.0f64;
            let mut lost = 0;
            for _ in 0..12_000 {
                lost += sink.push(&[0.1; HOP]);
                owed += HOP as f64 * drift;
                while owed >= 480.0 {
                    owed -= 480.0;
                    for _ in 0..480 {
                        if playback.flowing.load(Relaxed) && rx.pop().is_err() {
                            playback.flowing.store(false, Relaxed);
                            playback.ran_dry.fetch_add(1, Relaxed);
                        }
                    }
                }
            }
            assert_eq!(lost, 0, "drift {drift}");
            assert!(sink.latency_ms() < 45.0, "{}", sink.latency_ms());
        }
    }
}
