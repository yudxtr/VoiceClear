"use strict";
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);
/** Touches the page only when something changed; this runs many times a second. */
const setText = (el, text) => { if (el.textContent !== text) el.textContent = text; };

let settings;
let devices = { inputs: [], outputs: [], defaultInput: null, defaultOutput: null };
let levels = null;
let band = 3;

// ---------------------------------------------------------------- settings

const get = (path) => path.split(".").reduce((o, k) => o[k], settings);
function put(path, value) {
  const keys = path.split(".");
  const last = keys.pop();
  keys.reduce((o, k) => o[k], settings)[last] = value;
}

let sending = false;
let again = false;
/** Sends the newest settings to the engine, one request at a time. */
async function push() {
  if (sending) { again = true; return; }
  sending = true;
  try {
    do { again = false; await invoke("set_settings", { settings }); } while (again);
  } finally { sending = false; }
}

function change(path, value) {
  put(path, value);
  if (/^(noise|lowCut|gate|depth|eq|deEsser|compressor|effect)/.test(path)) markCustom();
  render();
  push();
}

// ---------------------------------------------------------------- presets

const PRESET_KEYS = ["noise", "lowCut", "gate", "depth", "eq", "deEsser", "compressor", "effect"];
const readMine = () => { try { return JSON.parse(localStorage.getItem("presets")) || {}; } catch { return {}; } };
let builtIn = [];
let mine = readMine();
let current = localStorage.getItem("preset") ?? "Natural";
const isBuiltIn = (name) => builtIn.some((p) => p.name === name);

function drawPresets() {
  const groups = new Map();
  const add = (group, name, about) => {
    const b = document.createElement("button");
    const title = document.createElement("b");
    title.textContent = name;
    b.append(title);
    if (about) { const s = document.createElement("small"); s.textContent = about; b.append(s); }
    b.dataset.preset = name;
    b.setAttribute("aria-pressed", name === current);
    b.onclick = () => usePreset(name);
    if (!groups.has(group)) groups.set(group, []);
    groups.get(group).push(b);
  };
  for (const name of Object.keys(mine)) add("Yours", name, mine[name].about ?? "");
  for (const p of builtIn) add(p.group, p.name, p.about);
  $("presets").replaceChildren(...[...groups].map(([group, buttons]) => {
    const row = document.createElement("div");
    row.className = "presetRow";
    const label = document.createElement("span");
    label.textContent = group;
    const list = document.createElement("div");
    list.append(...buttons);
    row.append(label, list);
    return row;
  }));
  $("deletePreset").hidden = !Object.hasOwn(mine, current);
}
function setCurrent(name) { current = name; localStorage.setItem("preset", name); drawPresets(); }
function markCustom() { if (current) setCurrent(""); }

function usePreset(name) {
  const p = Object.hasOwn(mine, name) ? mine[name] : builtIn.find((b) => b.name === name)?.settings;
  if (!p) return;
  // Presets saved by an older version lack newer filters; take those from Natural.
  for (const k of PRESET_KEYS) settings[k] = structuredClone(p[k] ?? builtIn[0].settings[k]);
  setCurrent(name);
  document.querySelector(`#presets [data-preset="${CSS.escape(name)}"]`)?.focus();
  render(); push();
}
$("savePreset").onclick = () => {
  $("presetName").value = Object.hasOwn(mine, current) ? current : "";
  $("nameDialog").returnValue = "";
  $("nameDialog").showModal();
};
$("nameDialog").onclose = () => {
  const name = $("presetName").value.trim();
  if ($("nameDialog").returnValue !== "save" || !name) return;
  const key = isBuiltIn(name) ? `${name} (mine)` : name;
  mine[key] = structuredClone(Object.fromEntries(PRESET_KEYS.map((k) => [k, settings[k]])));
  localStorage.setItem("presets", JSON.stringify(mine));
  setCurrent(key);
};
$("deletePreset").onclick = () => {
  delete mine[current];
  localStorage.setItem("presets", JSON.stringify(mine));
  setCurrent("");
};

// ---------------------------------------------------------------- controls

const EFFECTS = { none: "None", deep: "Lower pitch", high: "Higher pitch", robot: "Robot", radio: "Walkie-talkie", hall: "Hall" };
for (const [kind, label] of Object.entries(EFFECTS)) {
  const b = document.createElement("button");
  b.textContent = label;
  b.dataset.kind = kind;
  b.setAttribute("role", "radio");
  b.onclick = () => change("effect.kind", kind);
  $("effects").append(b);
}
$("effects").onkeydown = (e) => {
  const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
  if (!step) return;
  e.preventDefault();
  const all = [...$("effects").children];
  const next = all[(all.indexOf(document.activeElement) + step + all.length) % all.length];
  next.click(); next.focus();
};

for (const el of document.querySelectorAll("[data-path]")) {
  el.addEventListener("input", () => change(el.dataset.path, el.type === "checkbox" ? el.checked : +el.value));
}
$("mute").onclick = () => change("muted", !settings.muted);
$("input").onchange = (e) => change("inputDevice", e.target.value);
$("output").onchange = (e) => change("outputDevice", e.target.value);
$("monitor").onchange = (e) => change("monitor.device", e.target.value || null);

function render() {
  for (const el of document.querySelectorAll("[data-path]")) {
    const v = get(el.dataset.path);
    if (el.type === "checkbox") { el.checked = v; continue; }
    el.value = v;
    el.style.setProperty("--p", `${(100 * (v - el.min)) / (el.max - el.min)}%`);
    const text = Math.round(v * 10) / 10;
    el.parentElement.querySelector("output").textContent = ("signed" in el.dataset && v > 0 ? "+" : "") + text + el.dataset.unit;
  }
  for (const el of document.querySelectorAll("[data-module]")) el.classList.toggle("dim", !get(el.dataset.module));
  $("mute").setAttribute("aria-pressed", settings.muted);
  $("mute").textContent = settings.muted ? "Muted" : "Mute";
  for (const b of $("effects").children) {
    const on = b.dataset.kind === settings.effect.kind;
    b.setAttribute("aria-checked", on);
    b.tabIndex = on ? 0 : -1;
  }
  $("effectAmount").hidden = settings.effect.kind === "none";
  renderKeys();
  renderBand();
  renderNotice();
  drawCurve();
}

// ---------------------------------------------------------------- devices

const VIRTUAL = /CABLE|VB-Audio|Voicemeeter|Sonar|Virtual/i;
// Windows names the cable's playback side "CABLE Input" or "Speakers", depending on the PC.
const CABLE_IN = /^(CABLE Input|(?!CABLE In 16).*\(VB-Audio Virtual Cable\))/i;

function fill(select, names, value, extra) {
  const options = names.map((n) => new Option(n, n));
  if (extra) options.unshift(new Option(extra, ""));
  if (value && !names.includes(value)) options.unshift(new Option(`${value} (not connected)`, value));
  select.replaceChildren(...options);
  select.value = value ?? "";
}

async function refreshDevices() {
  try { devices = await invoke("list_devices"); } catch (e) { console.error(e); return; }
  let picked = false;
  if (!settings.inputDevice) {
    // Never listen to a virtual cable by default: it would loop back into itself.
    const real = devices.inputs.filter((n) => !VIRTUAL.test(n));
    settings.inputDevice = real.includes(devices.defaultInput) ? devices.defaultInput : real[0] ?? null;
    picked = !!settings.inputDevice;
  }
  if (!settings.outputDevice) {
    settings.outputDevice = devices.outputs.find((n) => CABLE_IN.test(n)) ?? null;
    picked ||= !!settings.outputDevice;
  }
  // Leave a list alone while the user has it open.
  if (document.activeElement !== $("input")) fill($("input"), devices.inputs, settings.inputDevice, settings.inputDevice ? "" : "Choose a microphone");
  if (document.activeElement !== $("output")) fill($("output"), devices.outputs, settings.outputDevice, settings.outputDevice ? "" : "Choose an output");
  if (document.activeElement !== $("monitor")) fill($("monitor"), devices.outputs, settings.monitor.device, "Windows default");
  if (picked) push();
  render();
}

/** The microphone name other apps see for a given output. */
function micNameFor(output) {
  if (CABLE_IN.test(output)) return devices.inputs.find((n) => /^CABLE Output/i.test(n)) ?? "CABLE Output";
  if (/Sonar - Microphone/i.test(output)) return output;
  return null;
}

function renderNotice() {
  const box = $("notice");
  const act = $("noticeAction");
  const state = levels?.status.state;
  let kind = "", text = "", button = "", page = "";
  if (!settings.outputDevice) {
    if (devices.outputs.some((n) => CABLE_IN.test(n))) text = "Choose a virtual mic output to start.";
    else { text = "VB-CABLE is not installed yet. It adds the virtual mic that Discord and other apps can use. Install it, restart your PC, then open VoiceClear again."; button = "Get VB-CABLE"; page = "cable"; }
  } else if (state === "error") {
    kind = "bad"; text = `${levels.status.message}. Trying again automatically.`;
  } else if (settings.inputDevice && micNameFor(settings.outputDevice) === settings.inputDevice) {
    kind = "bad"; text = "Your microphone is set to the virtual mic itself, so it only hears its own output. Pick your real microphone.";
  } else if (!VIRTUAL.test(settings.outputDevice)) {
    kind = "bad"; text = "This output is a real speaker, so other apps cannot use it as a mic. Choose the one marked “VB-Audio Virtual Cable” instead.";
  } else if (devices.defaultOutput === settings.outputDevice) {
    text = "Windows is playing all PC sound into the virtual mic, so you cannot hear it but people in your calls can. In sound settings, set Output to your speakers or headphones.";
    button = "Open sound settings"; page = "sound";
  } else {
    const mic = micNameFor(settings.outputDevice);
    if (mic) { kind = "good"; text = `In Discord, open Voice & Video settings and set Input Device to “${mic}”. Turn off Discord's own noise suppression.`; }
  }
  box.hidden = !text;
  box.className = `notice ${kind}`;
  box.querySelector("p").textContent = text;
  act.hidden = !button;
  act.textContent = button;
  act.dataset.page = page;
}
$("noticeAction").onclick = () => invoke("open_help", { page: $("noticeAction").dataset.page }).catch(console.error);

// ---------------------------------------------------------------- equalizer

const RANGE = 18;
const canvas = $("curve");
const ctx = canvas.getContext("2d");
const xOf = (f, w) => (Math.log10(f / 20) / 3) * w;
const fOf = (x, w) => 20 * 10 ** ((3 * x) / w);
const yOf = (db, h) => h / 2 - (db / RANGE) * (h / 2 - 12);
const dbOf = (y, h) => ((h / 2 - y) / (h / 2 - 12)) * RANGE;
const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));

/** Same filter maths as the engine, so the curve shows what you hear. */
function response(b, f) {
  const w0 = (2 * Math.PI * b.freq) / 48000, c = Math.cos(w0), al = Math.sin(w0) / (2 * b.q);
  const A = 10 ** (b.gainDb / 40), s = 2 * Math.sqrt(A) * al;
  let n, d;
  if (b.kind === "peak") { n = [1 + al * A, -2 * c, 1 - al * A]; d = [1 + al / A, -2 * c, 1 - al / A]; }
  else {
    const k = b.kind === "lowShelf" ? 1 : -1;
    n = [A * (A + 1 - k * (A - 1) * c + s), k * 2 * A * (A - 1 - k * (A + 1) * c), A * (A + 1 - k * (A - 1) * c - s)];
    d = [A + 1 + k * (A - 1) * c + s, -k * 2 * (A - 1 + k * (A + 1) * c), A + 1 + k * (A - 1) * c - s];
  }
  const w = (2 * Math.PI * f) / 48000;
  const mag = ([a0, a1, a2]) => Math.hypot(a0 + a1 * Math.cos(w) + a2 * Math.cos(2 * w), a1 * Math.sin(w) + a2 * Math.sin(2 * w));
  return 20 * Math.log10(mag(n) / mag(d));
}

function drawCurve() {
  const dpr = window.devicePixelRatio || 1;
  const w = canvas.clientWidth, h = canvas.clientHeight;
  if (!w || !settings) return;
  if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
    canvas.width = Math.round(w * dpr); canvas.height = Math.round(h * dpr);
  }
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);
  ctx.font = "11px Segoe UI";
  ctx.lineWidth = 1;

  if (levels) {
    const s = levels.spectrum;
    ctx.beginPath();
    ctx.moveTo(0, h);
    s.forEach((db, i) => ctx.lineTo(((i + 0.5) / s.length) * w, h - clamp((db + 85) / 80, 0, 1) * h));
    ctx.lineTo(w, h);
    ctx.fillStyle = "#6fd6b226";
    ctx.fill();
  }
  ctx.fillStyle = "#77828b";
  ctx.strokeStyle = "#242a2f";
  for (const f of [50, 100, 200, 500, 1000, 2000, 5000, 10000]) {
    const x = Math.round(xOf(f, w)) + 0.5;
    ctx.beginPath(); ctx.moveTo(x, 0); ctx.lineTo(x, h); ctx.stroke();
    ctx.fillText(f < 1000 ? f : `${f / 1000}k`, x + 4, h - 5);
  }
  for (const db of [-12, -6, 0, 6, 12]) {
    const y = Math.round(yOf(db, h)) + 0.5;
    ctx.strokeStyle = db ? "#242a2f" : "#3b434a";
    ctx.beginPath(); ctx.moveTo(0, y); ctx.lineTo(w, y); ctx.stroke();
    ctx.fillText(db > 0 ? `+${db}` : db, 4, y - 3);
  }

  const bands = settings.eq.bands;
  ctx.beginPath();
  for (let x = 0; x <= w; x += 2) {
    const f = fOf(x, w);
    const y = yOf(bands.reduce((t, b) => t + response(b, f), 0), h);
    x ? ctx.lineTo(x, y) : ctx.moveTo(x, y);
  }
  ctx.strokeStyle = settings.eq.enabled ? "#6fd6b2" : "#66717a";
  ctx.lineWidth = 2;
  ctx.stroke();

  bands.forEach((b, i) => {
    ctx.beginPath();
    ctx.arc(xOf(b.freq, w), yOf(b.gainDb, h), i === band ? 9 : 7, 0, 7);
    ctx.fillStyle = i === band ? "#e8ebed" : "#15181b";
    ctx.fill();
    ctx.strokeStyle = settings.eq.enabled ? "#6fd6b2" : "#66717a";
    ctx.stroke();
    ctx.fillStyle = i === band ? "#15181b" : "#e8ebed";
    ctx.textAlign = "center";
    ctx.fillText(i + 1, xOf(b.freq, w), yOf(b.gainDb, h) + 4);
    ctx.textAlign = "start";
  });
}

function nearest(e) {
  const w = canvas.clientWidth, h = canvas.clientHeight;
  let best = -1, dist = 24;
  settings.eq.bands.forEach((b, i) => {
    const d = Math.hypot(xOf(b.freq, w) - e.offsetX, yOf(b.gainDb, h) - e.offsetY);
    if (d < dist) { dist = d; best = i; }
  });
  return best;
}
let dragging = false;
canvas.onpointerdown = (e) => {
  const i = nearest(e);
  if (i < 0) return;
  band = i; dragging = true;
  canvas.setPointerCapture(e.pointerId);
  render();
};
canvas.onpointermove = (e) => {
  if (!dragging) { canvas.style.cursor = nearest(e) >= 0 ? "grab" : "default"; return; }
  const b = settings.eq.bands[band];
  b.freq = Math.round(clamp(fOf(e.offsetX, canvas.clientWidth), 20, 20000));
  b.gainDb = Math.round(clamp(dbOf(e.offsetY, canvas.clientHeight), -RANGE, RANGE) * 2) / 2;
  markCustom(); render(); push();
};
canvas.onpointerup = canvas.onpointercancel = () => { dragging = false; };
canvas.ondblclick = (e) => {
  const i = nearest(e);
  if (i >= 0) { settings.eq.bands[i].gainDb = 0; markCustom(); render(); push(); }
};
canvas.addEventListener("wheel", (e) => {
  const i = nearest(e);
  if (i < 0) return;
  e.preventDefault();
  band = i;
  const b = settings.eq.bands[i];
  b.q = Math.round(clamp(b.q * (e.deltaY < 0 ? 1.12 : 0.89), 0.3, 8) * 100) / 100;
  markCustom(); render(); push();
}, { passive: false });
$("flat").onclick = () => { settings.eq.bands.forEach((b) => { b.gainDb = 0; }); markCustom(); render(); push(); };

$("bandPick").onchange = (e) => { band = +e.target.value; render(); };
for (const [id, key] of [["bandFreq", "freq"], ["bandGain", "gainDb"], ["bandQ", "q"]]) {
  $(id).onchange = (e) => {
    const v = parseFloat(e.target.value);
    if (Number.isFinite(v)) settings.eq.bands[band][key] = clamp(v, +e.target.min, +e.target.max);
    markCustom(); render(); push();
  };
}
function renderBand() {
  const bands = settings.eq.bands;
  band = clamp(band, 0, bands.length - 1);
  if ($("bandPick").length !== bands.length) $("bandPick").replaceChildren(...bands.map((_, i) => new Option(i + 1, i)));
  $("bandPick").value = band;
  const b = bands[band];
  $("bandFreq").value = Math.round(b.freq);
  $("bandGain").value = b.gainDb;
  $("bandQ").value = Math.round(b.q * 100) / 100;
}
new ResizeObserver(drawCurve).observe(canvas);

// ---------------------------------------------------------------- tune and compare

const TUNE_SECONDS = 10;
const READ = "Read this aloud in your normal voice, or say anything in your own language: “Yesterday I packed a big box of old photos, some good shoes and a few sharp pencils. My friends were waiting outside, so we took the bus to the beach and talked all the way there.”";
let studio = "idle"; // idle, recording, tuning (recording for it), measuring
let original = false;
let studioError = "";

async function startClip(mode) {
  studioError = "";
  $("notes").hidden = true;
  try { await invoke("start_recording"); studio = mode; levels = await invoke("get_levels"); }
  catch (e) { studioError = String(e); }
  renderStudio();
}
$("record").onclick = async () => {
  if (studio === "idle") return startClip("recording");
  studio = "idle";
  await invoke("stop_recording");
  renderStudio();
};
$("tune").onclick = () => startClip("tuning");

async function measure() {
  studio = "measuring";
  renderStudio();
  try {
    const t = await invoke("tune_voice");
    const about = ["Tuned to you and your mic", "The same, with more chest"];
    t.presets.forEach((p, i) => {
      mine[p.name] = { ...structuredClone(Object.fromEntries(PRESET_KEYS.map((k) => [k, p.settings[k]]))), about: about[i] };
    });
    localStorage.setItem("presets", JSON.stringify(mine));
    settings.inputGainDb = t.inputGainDb;
    usePreset(t.presets[0].name);
    $("notes").replaceChildren(...[...t.notes, "Saved as “My voice” and “My voice, deeper” in your presets. Play the clip to compare them."].map((n) => {
      const li = document.createElement("li"); li.textContent = n; return li;
    }));
    $("notes").hidden = false;
  } catch (e) { studioError = String(e); }
  studio = "idle";
  renderStudio();
}

async function play(asOriginal) {
  studioError = "";
  try {
    if (levels?.preview != null && original === asOriginal) await invoke("stop_preview");
    else { await invoke("start_preview", { original: asOriginal }); original = asOriginal; }
    levels = await invoke("get_levels");
  } catch (e) { studioError = String(e); }
  renderStudio();
}
$("playFiltered").onclick = () => play(false);
$("playOriginal").onclick = () => play(true);
// A preview replaces the live mic, so never leave one running unseen.
document.addEventListener("visibilitychange", () => { if (document.hidden) invoke("stop_preview"); });

function renderStudio() {
  const running = levels?.status.state === "running";
  const clip = levels?.clipSeconds ?? 0;
  const playing = levels?.preview != null;
  if ((studio === "recording" || studio === "tuning") && !levels?.recording) {
    // Reached the maximum length, or the microphone stopped.
    if (studio === "tuning") studioError = "The recording was interrupted. Try again.";
    studio = "idle";
  }
  if (studio === "tuning" && clip >= TUNE_SECONDS) { measure(); return; }

  let text = "Records you for 10 seconds, then builds presets that fit your voice and your mic. People in a call can hear you while you record.";
  if (!running) text = "Turn VoiceClear on to record your voice.";
  else if (studio === "tuning") text = READ;
  else if (studio === "recording") text = `Recording, ${clip.toFixed(0)} of 30 seconds. Speak as you would in a call.`;
  else if (studio === "measuring") text = "Measuring your voice. This takes a few seconds.";
  else if (playing) text = "Playing your clip in your headphones. Try other presets and filters while it repeats. Your live mic is paused until you stop.";
  else if (clip >= 0.5) text = "Your clip is ready. Play it, then switch presets to compare them on your own voice.";
  setText($("studioText"), studioError ? studioError.replace(/[^.]$/, "$&.") : text);
  $("studioText").classList.toggle("bad", !!studioError);

  const busy = studio !== "idle";
  $("tune").disabled = !running || busy;
  $("record").disabled = !running || studio === "tuning" || studio === "measuring";
  setText($("record"), studio === "recording" ? "Stop recording" : clip >= 0.5 ? "Record again" : "Record a clip");
  $("record").classList.toggle("on", studio === "recording");
  for (const [id, mode] of [["playFiltered", false], ["playOriginal", true]]) {
    $(id).disabled = !running || busy || clip < 0.5;
    $(id).setAttribute("aria-pressed", playing && original === mode);
  }
  const share = studio === "tuning" ? clip / TUNE_SECONDS : studio === "recording" ? clip / 30 : playing ? levels.preview / clip : 0;
  $("studioBar").hidden = !share;
  $("studioBar").classList.toggle("rec", busy);
  $("studioBar").firstElementChild.style.transform = `scaleX(${clamp(share, 0, 1)})`;
}

// ---------------------------------------------------------------- hotkeys

const KEYS = { 8: "Backspace", 9: "Tab", 13: "Enter", 16: "Shift", 17: "Ctrl", 18: "Alt", 19: "Pause", 20: "Caps Lock", 32: "Space", 33: "Page Up", 34: "Page Down", 35: "End", 36: "Home", 37: "Left", 38: "Up", 39: "Right", 40: "Down", 45: "Insert", 46: "Delete", 106: "Num *", 107: "Num +", 109: "Num -", 110: "Num .", 111: "Num /", 144: "Num Lock", 145: "Scroll Lock", 186: ";", 187: "=", 188: ",", 189: "-", 190: ".", 191: "/", 192: "`", 219: "[", 220: "\\", 221: "]", 222: "'" };
const MOUSE = { 1: [4, "Middle mouse"], 3: [5, "Mouse 4"], 4: [6, "Mouse 5"] };
let choosing = null;

function keyName(e) {
  const k = e.keyCode;
  if ((k >= 48 && k <= 57) || (k >= 65 && k <= 90)) return String.fromCharCode(k);
  if (k >= 96 && k <= 105) return `Num ${k - 96}`;
  if (k >= 112 && k <= 135) return `F${k - 111}`;
  return KEYS[k] ?? e.key;
}
function chooseKey(button, done) {
  if (choosing) { finishKey(null); return; }
  choosing = { button, done, lone: 0 };
  button.textContent = "Press a key…";
  button.classList.add("wait");
  invoke("choosing_key", { on: true });
}
function finishKey(key) {
  const { done } = choosing;
  choosing = null;
  invoke("choosing_key", { on: false });
  if (key) {
    // One key does one thing: take it away from whatever used it before.
    const same = (k) => k && k.code === key.code && k.ctrl === key.ctrl && k.alt === key.alt && k.shift === key.shift;
    if (same(settings.muteKey)) settings.muteKey = null;
    if (same(settings.talkKey)) { settings.talkKey = null; settings.pushToTalk = false; }
    for (const s of settings.sounds) if (same(s.key)) s.key = null;
    done(key);
    push();
  }
  render(); drawSounds();
}
window.addEventListener("keydown", (e) => {
  if (!choosing) return;
  e.preventDefault(); e.stopImmediatePropagation();
  if (e.key === "Escape") return finishKey(null);
  if (!e.keyCode || e.keyCode === 229 || e.repeat) return;
  if ([16, 17, 18].includes(e.keyCode)) { choosing.lone = e.keyCode; return; }
  finishKey({ code: e.keyCode, ctrl: e.ctrlKey, alt: e.altKey, shift: e.shiftKey, label: (e.ctrlKey ? "Ctrl + " : "") + (e.altKey ? "Alt + " : "") + (e.shiftKey ? "Shift + " : "") + keyName(e) });
}, true);
window.addEventListener("keyup", (e) => {
  if (!choosing || choosing.lone !== e.keyCode) return;
  e.preventDefault();
  finishKey({ code: e.keyCode, ctrl: false, alt: false, shift: false, label: KEYS[e.keyCode] });
}, true);
window.addEventListener("mousedown", (e) => {
  if (MOUSE[e.button]) e.preventDefault();
  if (!choosing) return;
  if (MOUSE[e.button]) finishKey({ code: MOUSE[e.button][0], ctrl: false, alt: false, shift: false, label: MOUSE[e.button][1] });
  else if (e.target !== choosing.button) finishKey(null);
}, true);
// Side buttons would otherwise go back a page.
window.addEventListener("mouseup", (e) => { if (e.button > 2) e.preventDefault(); }, true);
window.addEventListener("blur", () => { if (choosing) finishKey(null); });

function keySlot(slot, key, what, set) {
  const pick = document.createElement("button");
  pick.textContent = key ? key.label : "Set key";
  pick.setAttribute("aria-label", key ? `${what} key: ${key.label}. Change` : `Set a key for ${what}`);
  pick.onclick = () => chooseKey(pick, set);
  slot.replaceChildren(pick);
  if (key) {
    const x = document.createElement("button");
    x.className = "quiet x"; x.textContent = "×";
    x.setAttribute("aria-label", `Remove the ${what} key`);
    x.onclick = () => { set(null); render(); drawSounds(); push(); };
    slot.append(x);
  }
}
let shownKeys = "";
function renderKeys() {
  $("ptt").checked = settings.pushToTalk;
  const now = JSON.stringify([settings.muteKey, settings.talkKey]);
  if (choosing || now === shownKeys) return;
  shownKeys = now;
  keySlot($("muteKey"), settings.muteKey, "mute", (k) => { settings.muteKey = k; });
  keySlot($("talkKey"), settings.talkKey, "talk", (k) => { settings.talkKey = k; if (!k) settings.pushToTalk = false; });
}
$("ptt").onchange = () => {
  if ($("ptt").checked && !settings.talkKey) {
    $("ptt").checked = false;
    shownKeys = "";
    chooseKey($("talkKey").firstElementChild, (k) => { settings.talkKey = k; settings.pushToTalk = true; });
  } else change("pushToTalk", $("ptt").checked);
};
$("startup").onchange = async () => {
  try { await invoke("set_startup", { on: $("startup").checked }); }
  catch (e) { $("startupText").textContent = String(e); $("startupText").classList.add("bad"); }
  $("startup").checked = await invoke("get_startup");
};

// ---------------------------------------------------------------- soundboard

const SOUND_TYPES = /\.(mp3|wav|ogg|flac|m4a|aac)$/i;
let boardError = "";

function drawSounds() {
  if (choosing) return;
  $("sounds").replaceChildren(...settings.sounds.map((s) => {
    const row = document.createElement("div");
    row.className = "sound";
    const b = document.createElement("button");
    b.textContent = s.name; b.title = s.name; b.dataset.sound = s.id;
    b.setAttribute("aria-pressed", "false");
    b.onclick = async () => {
      boardError = "";
      try { await invoke("toggle_sound", { id: s.id }); } catch (e) { boardError = String(e); }
      renderBoard();
    };
    const key = document.createElement("span");
    key.className = "keySlot";
    keySlot(key, s.key, s.name, (k) => { s.key = k; });
    const volume = document.createElement("input");
    Object.assign(volume, { type: "range", min: -30, max: 6, step: 1, value: s.volumeDb });
    volume.setAttribute("aria-label", `${s.name} volume`);
    const paint = () => volume.style.setProperty("--p", `${(100 * (volume.value - volume.min)) / (volume.max - volume.min)}%`);
    paint();
    volume.oninput = () => { s.volumeDb = +volume.value; paint(); push(); };
    const x = document.createElement("button");
    x.className = "quiet x"; x.textContent = "×";
    x.setAttribute("aria-label", `Remove ${s.name}`);
    x.onclick = async () => {
      settings.sounds = settings.sounds.filter((o) => o.id !== s.id);
      drawSounds(); push();
      try { await invoke("remove_sound", { id: s.id }); } catch (e) { console.error(e); }
    };
    row.append(b, key, volume, x);
    return row;
  }));
  renderBoard();
}
function renderBoard() {
  setText($("boardText"), boardError || (settings.sounds.length
    ? "Press a sound again to stop it. Sounds still play while your mic is muted."
    : "Add MP3, WAV, OGG, FLAC or M4A files, or drop them here. They play into your virtual mic."));
  $("boardText").classList.toggle("bad", !!boardError);
  const on = levels?.playing ?? [];
  $("stopSounds").hidden = !on.length;
  for (const b of $("sounds").querySelectorAll("[data-sound]")) b.setAttribute("aria-pressed", on.includes(b.dataset.sound));
}
async function addFiles(files) {
  boardError = "";
  for (const file of files) {
    const type = file.name.match(SOUND_TYPES);
    if (!type) { boardError = `${file.name} is not a sound file I can use.`; continue; }
    if (file.size > 50e6) { boardError = `${file.name} is too big. Use files under 50 MB.`; continue; }
    $("boardText").textContent = `Adding ${file.name}…`;
    try {
      const s = await invoke("add_sound", new Uint8Array(await file.arrayBuffer()), { headers: { extension: type[1] } });
      settings.sounds.push({ ...s, name: file.name.replace(SOUND_TYPES, "").slice(0, 60) });
      push();
    } catch (e) { boardError = `${file.name}: ${e}`; }
  }
  drawSounds();
}
$("addSound").onclick = () => $("soundFiles").click();
$("soundFiles").onchange = async (e) => { await addFiles([...e.target.files]); e.target.value = ""; };
$("stopSounds").onclick = () => invoke("stop_sounds");
// Without this, dropping a file beside the card would open it in place of the app.
window.addEventListener("dragover", (e) => { e.preventDefault(); $("board").classList.toggle("drop", $("board").contains(e.target)); });
window.addEventListener("dragleave", () => $("board").classList.remove("drop"));
window.addEventListener("drop", (e) => {
  e.preventDefault();
  $("board").classList.remove("drop");
  if ($("board").contains(e.target)) addFiles([...e.dataTransfer.files]);
});

// ---------------------------------------------------------------- live levels

const STATUS = { off: ["Off", ""], needsOutput: ["Needs a virtual mic", "waiting"], starting: ["Starting", "waiting"], running: ["Running", "running"], error: ["Not running", "error"] };
let shownStatus = "";
const held = { inMeter: -90, outMeter: -90 };

function meter(id, db) {
  held[id] = Math.max(db, held[id] - 2.25);
  $(id).firstElementChild.style.transform = `scaleX(${1 - clamp((held[id] + 60) / 60, 0, 1)})`;
}

async function tick() {
  if (!document.hidden) {
    try {
      levels = await invoke("get_levels");
      const ptt = levels.status.state === "running" && settings.pushToTalk && settings.talkKey;
      const key = JSON.stringify([levels.status, ptt && [settings.talkKey.label, levels.talking]]);
      if (key !== shownStatus) {
        shownStatus = key;
        const [text, cls] = STATUS[levels.status.state];
        $("status").className = cls;
        $("status").lastElementChild.textContent = ptt ? (levels.talking ? "Talking" : `Hold ${settings.talkKey.label} to talk`) : text;
        renderNotice();
      }
      meter("inMeter", levels.inputDb);
      meter("outMeter", levels.outputDb);
      setText($("cut"), `${Math.round(levels.noiseCutDb) > 0 ? "−" : ""}${Math.round(levels.noiseCutDb)} dB`);
      const open = settings.gate.enabled && levels.gateOpen;
      $("gateLamp").hidden = !settings.gate.enabled;
      setText($("gateLamp"), open ? "Open" : "Closed");
      $("gateLamp").classList.toggle("on", open);
      $("reduction").hidden = !settings.compressor.enabled;
      setText($("reduction"), `${levels.compressionDb >= 0.5 ? "−" : ""}${levels.compressionDb.toFixed(0)} dB`);
      setText($("health"), levels.status.state === "running"
        ? `Estimated delay ${levels.latencyMs.toFixed(0)} ms · Processing load ${(levels.load * 100).toFixed(0)}% · Dropouts ${levels.dropouts}` : "");
      renderStudio();
      renderBoard();
      drawCurve();
    } catch (e) { console.error(e); }
  }
  setTimeout(tick, 50);
}

(async () => {
  [settings, builtIn] = await Promise.all([invoke("get_settings"), invoke("get_presets")]);
  if (!isBuiltIn(current) && !Object.hasOwn(mine, current)) current = "";
  drawPresets();
  render();
  drawSounds();
  renderStudio();
  $("startup").checked = await invoke("get_startup");
  await refreshDevices();
  await listen("muted", (e) => { settings.muted = e.payload; render(); });
  window.addEventListener("focus", refreshDevices);
  setInterval(() => { if (!document.hidden) refreshDevices(); }, 4000);
  tick();
})();
