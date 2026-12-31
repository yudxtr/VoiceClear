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

// ---------------------------------------------------------------- themes

const THEMES = [
  ["studio", "Studio", "Graphite and mint"], ["midnight", "Midnight", "Navy and sky blue"],
  ["nebula", "Nebula", "Violet with a pink glow"], ["sunset", "Sunset", "Plum and warm orange"],
  ["volt", "Volt", "Pure black and lime"], ["redjo", "RED-JO", "Black with a red glow"],
  ["daylight", "Daylight", "Light and green"], ["cloud", "Cloud", "Light and indigo"],
];
let themeNow = document.documentElement.dataset.theme;
/** The theme's colours, for what is drawn on a canvas. */
let ink;
function readInk() {
  const css = getComputedStyle(document.documentElement);
  ink = Object.fromEntries(["voice", "text", "soft", "line", "well", "hot"].map((k) => {
    const c = css.getPropertyValue(`--${k}`).trim();
    return [k, c.length === 4 ? c.replace(/\w/g, "$&$&") : c];
  }));
}
readInk();
function showTheme(name) {
  document.documentElement.dataset.theme = themeNow = name;
  readInk();
  drawCurve();
  drawSign();
}
/** Opens the new theme as a circle that grows from its card. */
function pickTheme(name, card) {
  if (name === themeNow) return;
  themeNow = name;
  const box = card.getBoundingClientRect(), x = box.x + box.width / 2, y = box.y + box.height / 2;
  if (calm) showTheme(name);
  else document.startViewTransition(() => showTheme(themeNow)).ready.then(() => document.documentElement.animate(
    { clipPath: [`circle(0px at ${x}px ${y}px)`, `circle(${Math.hypot(Math.max(x, innerWidth - x), Math.max(y, innerHeight - y))}px at ${x}px ${y}px)`] },
    { duration: 520, easing: "cubic-bezier(.4,0,.2,1)", pseudoElement: "::view-transition-new(root)" },
  )).catch(() => {}); // Another theme was picked before this one had opened.
  change("theme", name);
}
$("themes").append(...THEMES.map(([id, name, about]) => {
  const card = document.createElement("label");
  card.className = "theme"; card.dataset.theme = id;
  card.innerHTML = `<input type="radio" name="theme" value="${id}"><span class="view" aria-hidden="true"><svg viewBox="0 0 200 60"><path d="M10 24v12M25 15v30M40 6v48M55 19v22M70 26v8M85 12v36M100 3v54M115 17v26M130 9v42M145 22v16M160 13v34M175 20v20M190 26v8"/></svg><span class="bit"><i></i><i></i><i></i><i></i></span></span><b>${name}</b><small>${about}</small><svg class="tick" viewBox="0 0 24 24" aria-hidden="true"><path d="M5 12.500l5 5 9-10"/></svg>`;
  card.firstChild.onchange = () => pickTheme(id, card);
  return card;
}));

// ---------------------------------------------------------------- presets

const VOICE = ["noise", "lowCut", "gate", "depth", "eq", "deEsser", "compressor", "effect"];
const voiceOf = (s) => structuredClone(Object.fromEntries(VOICE.map((k) => [k, s[k]])));
let builtIn = [];
const isBuiltIn = (name) => builtIn.some((p) => p.name === name);
const saved = (name) => settings.presets.find((p) => p.name === name);
/** Adds one of the user's own presets, or replaces it. */
function keep(name, about, voice) {
  const old = saved(name);
  if (old) Object.assign(old, { about, voice }); else settings.presets.push({ name, about, voice });
}

/** Until 0.4.0 the user's presets lived in the browser, where hotkeys could not reach them. */
async function moveOldPresets() {
  const old = localStorage.getItem("presets");
  const chosen = localStorage.getItem("preset");
  if (old === null && chosen === null) return;
  try {
    for (const [name, p] of Object.entries(JSON.parse(old) ?? {})) if (!saved(name) && !isBuiltIn(name)) {
      const { about = "", ...voice } = p;
      settings.presets.push({ name, about, voice });
    }
  } catch (e) { console.error(e); }
  if (chosen !== null) settings.preset = chosen;
  await push();
  // The app fills in what older presets lack.
  settings = await invoke("get_settings");
  if (old !== null) localStorage.setItem("presetsBefore1.0", old);
  localStorage.removeItem("presets");
  localStorage.removeItem("preset");
}

function drawPresets() {
  const groups = new Map();
  const add = (group, name, about) => {
    const b = document.createElement("button");
    const title = document.createElement("b");
    title.textContent = name;
    b.append(title);
    const key = settings.presetKeys.find((k) => k.preset === name)?.key;
    if (key) { const k = document.createElement("kbd"); k.textContent = key.label; b.append(k); }
    if (about) { const s = document.createElement("small"); s.textContent = about; b.append(s); }
    b.dataset.preset = name;
    b.setAttribute("aria-pressed", name === settings.preset);
    b.onclick = () => usePreset(name);
    if (!groups.has(group)) groups.set(group, []);
    groups.get(group).push(b);
  };
  for (const p of settings.presets) add("Yours", p.name, p.about);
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
  $("deletePreset").hidden = !saved(settings.preset);
  $("sharePreset").disabled = !settings.preset;
  drawAppVoices();
}
function setCurrent(name) { settings.preset = name; presetNote(""); drawPresets(); }
function markCustom() { if (settings.preset) setCurrent(""); }
function presetNote(text, bad = false) {
  $("presetText").hidden = !text;
  $("presetText").textContent = text;
  $("presetText").classList.toggle("bad", bad);
}

function usePreset(name) {
  const voice = saved(name)?.voice ?? builtIn.find((b) => b.name === name)?.settings;
  if (!voice) return;
  Object.assign(settings, voiceOf(voice));
  setCurrent(name);
  document.querySelector(`#presets [data-preset="${CSS.escape(name)}"]`)?.focus();
  render(); push();
}
$("savePreset").onclick = () => {
  $("presetName").value = saved(settings.preset) ? settings.preset : "";
  $("nameDialog").returnValue = "";
  $("nameDialog").showModal();
};
$("nameDialog").onclose = () => {
  const name = $("presetName").value.trim();
  if ($("nameDialog").returnValue !== "save" || !name) return;
  const key = isBuiltIn(name) ? `${name} (mine)` : name;
  keep(key, saved(key)?.about ?? "", voiceOf(settings));
  setCurrent(key); render(); push();
};
$("deletePreset").onclick = () => {
  const gone = settings.preset;
  settings.presets = settings.presets.filter((p) => p.name !== gone);
  settings.presetKeys = settings.presetKeys.filter((k) => k.preset !== gone);
  settings.appVoices = settings.appVoices.filter((v) => v.preset !== gone);
  setCurrent(""); render(); push();
};
$("sharePreset").onclick = async () => {
  try {
    const file = await invoke("export_preset", { name: settings.preset });
    if (file) presetNote(`Saved as ${file}. Send it to a friend, who can add it with Import.`);
  } catch (e) { presetNote(String(e), true); }
};
$("importPreset").onclick = () => $("presetFile").click();
$("presetFile").onchange = async (e) => { await importPresets([...e.target.files]); e.target.value = ""; };
async function importPresets(files) {
  for (const file of files) {
    try {
      if (file.size > 1e5) throw "This is not a VoiceClear preset";
      const p = await invoke("import_preset", { text: await file.text() });
      settings.presets.push(p);
      usePreset(p.name);
      presetNote(`Added “${p.name}” to your presets.`);
      // So a second file with the same name is seen as taken.
      await push();
    } catch (e) { presetNote(`${file.name}: ${e}`, true); }
  }
}

// ---------------------------------------------------------------- a voice for each app

let apps = [];
/** The app whose voice is on right now, if the user has not picked another since. */
const appNow = () => settings.beforeApp && settings.beforeApp.preset === settings.preset ? settings.appVoices.find((v) => v.app === settings.beforeApp.app) : null;
function drawAppVoices() {
  // Leave a list alone while the user has it open.
  if ($("appVoices").contains(document.activeElement) && document.activeElement.matches("select")) return showAppNow();
  $("appVoices").replaceChildren(...settings.appVoices.map((v) => {
    const row = document.createElement("div");
    row.className = "appVoice"; row.dataset.app = v.app;
    const name = document.createElement("b");
    name.textContent = v.name; name.title = v.app;
    const lamp = document.createElement("span");
    lamp.className = "badge good"; lamp.textContent = "On now";
    const pick = document.createElement("select");
    pick.setAttribute("aria-label", `Voice for ${v.name}`);
    const groups = new Map();
    for (const p of [...settings.presets.map((p) => ({ group: "Yours", name: p.name })), ...builtIn]) {
      if (!groups.has(p.group)) { const g = document.createElement("optgroup"); g.label = p.group; groups.set(p.group, g); }
      groups.get(p.group).append(new Option(p.name, p.name));
    }
    pick.append(...groups.values());
    pick.value = v.preset;
    // The settings may have been replaced since this row was made.
    pick.onchange = () => { const now = settings.appVoices.find((o) => o.app === v.app); if (now) now.preset = pick.value; push(); };
    const x = document.createElement("button");
    x.className = "quiet x"; x.textContent = "×";
    x.setAttribute("aria-label", `Remove ${v.name}`);
    x.onclick = () => { settings.appVoices = settings.appVoices.filter((o) => o.app !== v.app); drawAppVoices(); push(); };
    row.append(name, lamp, pick, x);
    return row;
  }));
  showAppNow();
  drawApps();
}
function showAppNow() {
  const now = appNow();
  for (const row of $("appVoices").children) row.querySelector(".badge").hidden = row.dataset.app !== now?.app;
  setText($("appVoiceText"), settings.appVoices.length
    ? "The voice changes when the app starts using a microphone, and goes back to yours when it stops."
    : "For example, Radio host in OBS and Podcast in Zoom. The voice changes when the app starts using a microphone, and goes back to yours when it stops.");
}
function drawApps() {
  if (document.activeElement === $("addApp")) return;
  const free = apps.filter((a) => !settings.appVoices.some((v) => v.app === a.app));
  const none = new Option("Not listed? Open the app first", "-");
  none.disabled = true;
  $("addApp").replaceChildren(new Option("Add an app…", ""), ...free.map((a) => new Option(a.name, a.app)), none);
}
async function refreshApps() {
  try { apps = await invoke("list_apps"); } catch (e) { return console.error(e); }
  drawApps();
}
$("addApp").onpointerenter = refreshApps;
$("addApp").onchange = () => {
  const a = apps.find((a) => a.app === $("addApp").value);
  $("addApp").blur();
  if (a) { settings.appVoices.push({ ...a, preset: settings.preset || "Natural" }); push(); }
  drawAppVoices();
  if (a) $("appVoices").lastElementChild.querySelector("select").focus();
};

// ---------------------------------------------------------------- controls

const EFFECTS = { none: "None", deep: "Lower pitch", high: "Higher pitch", robot: "Robot", radio: "Walkie-talkie", hall: "Hall", alien: "Alien", child: "Child", monster: "Monster", telephone: "Telephone", stadium: "Stadium" };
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
$("echoDevice").onchange = (e) => change("echo.device", e.target.value || null);
$("signShow").onchange = (e) => change("indicator.show", e.target.value);
$("signCorner").onchange = (e) => change("indicator.corner", e.target.value);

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
  const micLabel = settings.muted ? "Unmute microphone" : "Mute microphone";
  $("mute").setAttribute("aria-label", micLabel);
  $("mute").title = micLabel + (settings.muteKey ? ` (${settings.muteKey.label})` : "");
  for (const b of $("effects").children) {
    const on = b.dataset.kind === settings.effect.kind;
    b.setAttribute("aria-checked", on);
    b.tabIndex = on ? 0 : -1;
  }
  if (settings.theme !== themeNow) showTheme(settings.theme);
  for (const c of $("themes").children) c.firstChild.checked = c.dataset.theme === themeNow;
  $("effectAmount").hidden = settings.effect.kind === "none";
  $("signShow").value = settings.indicator.show;
  $("signCorner").value = settings.indicator.corner;
  $("signCornerRow").hidden = settings.indicator.show === "never";
  $("echoDevice").disabled = !settings.echo.enabled;
  const chosen = saved(settings.preset) ?? builtIn.find((p) => p.name === settings.preset);
  setText($("voiceName"), chosen?.name ?? "Your own mix");
  const app = appNow();
  setText($("voiceAbout"), app ? `On while ${app.name} uses a microphone` : chosen ? chosen.about : "Filters you set yourself");
  showAppNow();
  renderRun();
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
  const options = names.map((n) => new Option(n === PHONE ? phoneName() : n, n));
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
  if (document.activeElement !== $("input")) fillInputs();
  if (document.activeElement !== $("output")) fill($("output"), devices.outputs, settings.outputDevice, settings.outputDevice ? "" : "Choose an output");
  if (document.activeElement !== $("monitor")) fill($("monitor"), devices.outputs, settings.monitor.device, "Windows default");
  if (document.activeElement !== $("echoDevice")) fill($("echoDevice"), devices.outputs.filter((n) => n !== settings.outputDevice), settings.echo.device, "Windows default");
  if (picked) push();
  render();
  renderCable();
}

// ---------------------------------------------------------------- phone

/** The same name as in the engine. What the user calls the phone is only shown. */
const PHONE = "My phone";
const phoneName = () => settings.phoneName ?? PHONE;
const usesPhone = () => settings.inputDevice === PHONE;
let shownPhone = "";
function renderPhone() {
  const on = !!levels?.phone;
  const key = `${usesPhone()} ${on}`;
  if (key === shownPhone) return;
  shownPhone = key;
  $("phoneRow").hidden = !usesPhone();
  $("phoneAdd").classList.toggle("on", usesPhone());
  setText($("phoneState"), on ? "Connected" : "Waiting for your phone");
  $("phoneState").className = `badge ${on ? "good" : "warm"}`;
  if ($("phoneDialog").open) drawPhone();
}
function fillInputs() {
  const phone = settings.phoneName || usesPhone() ? [PHONE] : [];
  fill($("input"), [...devices.inputs, ...phone], settings.inputDevice, settings.inputDevice ? "" : "Choose a microphone");
}
/** Puts the phone in the microphone list under the name in the box. */
function namePhone() {
  settings.phoneName = $("phoneName").value.trim() || PHONE;
  fillInputs();
  push();
}
/** Asks again while the window is open, because this PC's address can change. The app listens for a phone as long as it is asked. */
let phoneTimer = 0, phoneLink = "";
async function drawPhone() {
  clearTimeout(phoneTimer);
  let code;
  try { code = await invoke("get_phone"); } catch (e) { code = { problem: `${e}`, link: "" }; }
  if (!$("phoneDialog").open) return;
  // The user opened this to use the phone, so it becomes the microphone as soon as it is there.
  if (code.connected && !usesPhone()) {
    settings.inputDevice = PHONE;
    namePhone();
    render();
  }
  $("phoneRemove").hidden = !settings.phoneName && !usesPhone();
  if (code.link !== phoneLink) {
    phoneLink = code.link;
    // Two squares of white around it help cameras find it.
    $("phoneCode").setAttribute("viewBox", `-2 -2 ${code.size + 4} ${code.size + 4}`);
    const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
    path.setAttribute("d", code.path ?? "");
    $("phoneCode").replaceChildren(path);
  }
  setText($("phoneText"), code.problem ? `${code.problem.replace(/\.$/, "")}.` : code.connected ? `Connected. ${phoneName()} is the microphone now.`
    : code.link ? "Waiting for your phone. If it scanned a code before, just open the page on it again." : "Making the code…");
  $("phoneText").classList.toggle("bad", !!code.problem);
  phoneTimer = setTimeout(drawPhone, code.link ? 1500 : 200);
}
$("phoneAdd").onclick = () => {
  phoneLink = "";
  $("phoneCode").replaceChildren();
  $("phoneName").value = settings.phoneName && settings.phoneName !== PHONE ? settings.phoneName : "";
  $("phoneDialog").showModal();
  $("phoneClose").focus();
  drawPhone();
};
// Before the phone is there, the name waits in the box.
$("phoneName").onchange = () => { if (settings.phoneName || usesPhone()) { namePhone(); drawPhone(); } };
$("phoneName").onkeydown = (e) => { if (e.key === "Enter") e.target.blur(); };
$("phoneRemove").onclick = async () => {
  $("phoneDialog").close();
  settings.phoneName = null;
  if (usesPhone()) settings.inputDevice = null;
  push();
  // The removed phone must not come back with the old code.
  invoke("new_phone_code").catch(console.error);
  await refreshDevices();
};
$("phoneClose").onclick = () => $("phoneDialog").close();
$("phoneDialog").onclose = () => clearTimeout(phoneTimer);
$("phoneNew").onclick = () => invoke("new_phone_code").then(drawPhone).catch((e) => { setText($("phoneText"), `${e}`); $("phoneText").classList.add("bad"); });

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
  setText($("useText"), `In Discord, Zoom, a game or any other app, choose “${micNameFor(settings.outputDevice ?? "") ?? "CABLE Output"}” as the microphone, and turn off its own noise suppression.`);
  if (!settings.outputDevice) {
    if (devices.outputs.some((n) => CABLE_IN.test(n))) text = "Choose a virtual mic output to start.";
    else if (cable?.installed) { text = "Restart your PC to finish installing VB-CABLE, the virtual mic for your other apps."; button = "Open settings"; page = "setup"; }
    else { text = "VB-CABLE is not installed yet. It is free and adds the virtual mic that your calls, games and other apps can use."; button = "Set it up"; page = "setup"; }
  } else if (state === "error") {
    kind = "bad"; text = `${levels.status.message}. Trying again automatically.`;
  } else if (settings.inputDevice && micNameFor(settings.outputDevice) === settings.inputDevice) {
    kind = "bad"; text = "Your microphone is set to the virtual mic itself, so it only hears its own output. Pick your real microphone.";
  } else if (!VIRTUAL.test(settings.outputDevice)) {
    kind = "bad"; text = "This output is a real speaker, so other apps cannot use it as a mic. Choose the one marked “VB-Audio Virtual Cable” instead.";
  } else if (devices.defaultOutput === settings.outputDevice) {
    text = "Windows is playing all PC sound into the virtual mic, so you cannot hear it but people in your calls can. In sound settings, set Output to your speakers or headphones.";
    button = "Open sound settings"; page = "sound";
  }
  // The settings page has the setup itself.
  box.hidden = !text || (page === "setup" && !$("pageSettings").hidden);
  box.className = `notice ${kind}`;
  box.querySelector("p").textContent = text;
  act.hidden = !button;
  act.textContent = button;
  act.dataset.page = page;
}
$("noticeAction").onclick = () => {
  const { page } = $("noticeAction").dataset;
  if (page === "setup") { openPage(4); tabs[4].focus({ preventScroll: true }); }
  else invoke("open_help", { page }).catch(console.error);
};

// ---------------------------------------------------------------- VB-CABLE

const CABLE_OUT = /^CABLE Output|\(VB-Audio Virtual Cable\)/i;
const cableListed = () => devices.outputs.some((n) => CABLE_IN.test(n)) && devices.inputs.some((n) => CABLE_OUT.test(n));
/** What the setup says, and the last check: null, "busy" or its result. */
let cable = null, cableCheck = null, restartError = "", cableOpen = false;
const CHECKS = {
  working: () => "It works. Sound went in and came out the other end.",
  missing: () => "Windows does not show the cable. Restart your PC, then check again.",
  silent: () => "No sound came through. Restart your PC and check again. If that does not help, make sure “CABLE Output” is not muted in Windows' sound settings, or install VB-CABLE again.",
  blocked: () => "Windows blocks apps from using microphones. Allow it for desktop apps, then check again.",
  failed: (m) => `The cable could not be opened: ${m}. Restart your PC, then check again.`,
};

function renderCable() {
  if (!cable) return;
  const listed = cableListed(), result = cableCheck?.result;
  // A driver can stay behind after VB-CABLE is removed, so being listed counts for more.
  const installed = listed || cable.installed, busy = cable.stage !== "idle", checking = cableCheck === "busy";
  const works = listed && result === "working", bad = !!result && !works;
  const now = busy || !installed ? 0 : works ? 3 : !listed || cable.justInstalled || (bad && result !== "blocked") ? 1 : 2;
  [...$("cableSteps").children].forEach((li, i) => {
    li.className = i < now ? "done" : i === now ? "now" : "";
    li.querySelector("button").classList.toggle("main", i === now && !busy);
  });
  // While nothing needs to be done, a few words above are enough.
  const fine = !busy && now >= 2 && !bad;
  $("cableCard").hidden = fine && !cableOpen;
  $("cableShort").hidden = !fine || cableOpen;
  $("cableHide").hidden = !fine;
  $("checkShort").disabled = checking;
  const [lamp, kind] = busy ? ["Installing", "warm"] : !installed ? ["Not installed", "bad"] : checking ? ["Checking", "warm"]
    : works ? ["Working", "good"] : bad && listed ? ["Not working", "bad"] : now === 1 ? ["Restart needed", "warm"] : ["Installed", ""];
  for (const l of [$("cableLamp"), $("shortLamp")]) { setText(l, lamp); l.className = `badge ${kind}`; }

  setText($("installText"), cable.stage === "downloading" ? "Downloading it from VB-Audio…"
    : cable.stage === "setup" ? "VB-Audio's setup is opening. Allow it in Windows, click “Install Driver” there, then close it."
    : cable.error ? `${cable.error}.` : installed ? "VB-CABLE is installed." : "Downloads it from VB-Audio (1.3 MB) and opens its setup. In there, click “Install Driver”.");
  $("installText").classList.toggle("bad", !busy && !!cable.error);
  $("installCable").disabled = busy;
  setText($("installCable"), busy ? "Installing…" : installed ? "Install again" : cable.error ? "Try again" : "Install VB-CABLE");
  $("installCable").classList.toggle("quiet", installed && !busy);

  setText($("restartText"), restartError ? `${restartError}.` : now === 1 ? (cable.justInstalled || cable.restartDue ? "Windows needs a restart to finish. VoiceClear opens again by itself." : listed ? "A restart often fixes this. VoiceClear opens again by itself." : "Windows does not show the cable. Restart your PC, or install it again.") : now > 1 ? "Not needed right now." : "Windows finishes the installation.");
  $("restartText").classList.toggle("bad", !!restartError);
  $("restartPc").hidden = now !== 1;

  setText($("checkText"), checking ? "Listening…" : result ? CHECKS[result](cableCheck.message) : "Plays a faint hiss into the cable for a second and listens for it. People in a call may hear it.");
  $("checkText").classList.toggle("bad", bad && !checking);
  $("checkCable").disabled = busy || checking || !installed;
  setText($("checkCable"), result === "blocked" ? "Open privacy settings" : result ? "Check again" : "Check it now");
}
async function refreshCable() {
  try { showCable(await invoke("get_cable")); } catch (e) { console.error(e); }
}
function showCable(c) {
  // An answer from before an installation says nothing about the new one.
  if (cable && cable.stage !== c.stage && c.stage === "downloading") cableCheck = null;
  const closed = cable?.stage === "setup" && c.stage === "idle";
  cable = c;
  renderCable();
  renderNotice();
  if (closed) refreshDevices();
  if (c.afterRestart) continueSetup();
}
async function checkCable() {
  cableCheck = "busy"; renderCable();
  try { cableCheck = await invoke("check_cable"); } catch (e) { cableCheck = { result: "failed", message: `${e}` }; }
  renderCable();
  await refreshDevices();
  await refreshCable();
}
/** The PC restarted for VB-CABLE. Windows may need a moment to list the new device. */
async function continueSetup() {
  cableOpen = true;
  openPage(4);
  for (let i = 0; i < 20 && !cableListed(); i++) { await new Promise((r) => setTimeout(r, 1000)); await refreshDevices(); }
  await checkCable();
}
$("installCable").onclick = () => invoke("install_cable").catch(console.error);
$("checkCable").onclick = () => {
  if (cableCheck?.result !== "blocked") return checkCable();
  invoke("open_help", { page: "micPrivacy" }).catch(console.error);
  cableCheck = null; renderCable();
};
$("restartPc").onclick = () => { $("restartDialog").returnValue = ""; $("restartDialog").showModal(); };
$("restartDialog").onclose = async () => {
  if ($("restartDialog").returnValue !== "restart") return;
  try { await invoke("restart_pc"); } catch (e) { restartError = `${e}`; renderCable(); }
};
$("checkShort").onclick = checkCable;
$("cableDetails").onclick = () => { cableOpen = true; renderCable(); renderLinks(); $("cableHide").focus(); };
$("cableHide").onclick = () => { cableOpen = false; renderCable(); renderLinks(); $("cableDetails").focus(); };
$("cableSite").onclick = () => invoke("open_help", { page: "cable" }).catch(console.error);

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
    ctx.fillStyle = ink.voice + "26";
    ctx.fill();
  }
  ctx.fillStyle = ink.soft;
  ctx.strokeStyle = ink.line;
  for (const f of [50, 100, 200, 500, 1000, 2000, 5000, 10000]) {
    const x = Math.round(xOf(f, w)) + 0.5;
    ctx.beginPath(); ctx.moveTo(x, 0); ctx.lineTo(x, h); ctx.stroke();
    ctx.fillText(f < 1000 ? f : `${f / 1000}k`, x + 4, h - 5);
  }
  for (const db of [-12, -6, 0, 6, 12]) {
    const y = Math.round(yOf(db, h)) + 0.5;
    ctx.strokeStyle = db ? ink.line : ink.soft + "66";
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
  ctx.strokeStyle = settings.eq.enabled ? ink.voice : ink.soft + "99";
  ctx.lineWidth = 2;
  ctx.stroke();

  bands.forEach((b, i) => {
    ctx.beginPath();
    ctx.arc(xOf(b.freq, w), yOf(b.gainDb, h), i === band ? 9 : 7, 0, 7);
    ctx.fillStyle = i === band ? ink.text : ink.well;
    ctx.fill();
    ctx.strokeStyle = settings.eq.enabled ? ink.voice : ink.soft + "99";
    ctx.stroke();
    ctx.fillStyle = i === band ? ink.well : ink.text;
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

const TUNE_SECONDS = 10, CLIP_SECONDS = 120;
const minutes = (s) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`;
const READ = "Read this aloud in your normal voice, or say anything in your own language: “Yesterday I packed a big box of old photos, some good shoes and a few sharp pencils. My friends were waiting outside, so we took the bus to the beach and talked all the way there.”";
let studio = "idle"; // idle, recording, tuning (recording for it), measuring, saving
let original = false;
let studioError = "", savedAs = "";
let clipFrom = 0; // when recording was asked for, until it has been seen running

async function startClip(mode) {
  studioError = savedAs = "";
  $("notes").hidden = true;
  try { await invoke("start_recording"); clipFrom = Date.now(); studio = mode; levels = await invoke("get_levels"); }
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
      keep(p.name, about[i], voiceOf(p.settings));
    });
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

$("saveClip").onclick = async () => {
  studioError = savedAs = "";
  studio = "saving";
  renderStudio();
  try { savedAs = await invoke("save_clip") ?? ""; } catch (e) { studioError = String(e); }
  studio = "idle";
  renderStudio();
};

async function play(asOriginal) {
  studioError = savedAs = "";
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
  if (levels?.recording) clipFrom = 0;
  // Levels that were asked for just before the recording began do not show it yet.
  if ((studio === "recording" || studio === "tuning") && !levels?.recording && Date.now() - clipFrom > 1000) {
    // Reached the maximum length, or the microphone stopped.
    if (studio === "tuning") studioError = "The recording was interrupted. Try again.";
    studio = "idle";
  }
  if (studio === "tuning" && clip >= TUNE_SECONDS) { measure(); return; }

  let text = "Records you for 10 seconds, then builds presets that fit your voice and your mic. People in a call can hear you while you record.";
  if (!running) text = "Press Run to record your voice.";
  else if (studio === "tuning") text = READ;
  else if (studio === "recording") text = `Recording, ${minutes(clip)} of ${minutes(CLIP_SECONDS)}. Speak as you would in a call.`;
  else if (studio === "saving") text = "Choose where to save it. Then wait a moment: a long clip can take half a minute.";
  else if (studio === "measuring") text = "Measuring your voice. This takes a few seconds.";
  else if (playing) text = "Playing your clip in your headphones. Try other presets and filters while it repeats. Your live mic is paused until you stop.";
  else if (savedAs) text = `Saved as ${savedAs}.`;
  else if (clip >= 0.5) text = "Your clip is ready. Play it and switch presets to compare them, or save it as a sound file with the filters you have on.";
  setText($("studioText"), studioError ? studioError.replace(/[^.]$/, "$&.") : text);
  $("studioText").classList.toggle("bad", !!studioError);

  const busy = studio !== "idle";
  $("tune").disabled = !running || busy;
  $("saveClip").disabled = busy || clip < 0.5;
  $("record").disabled = !running || (busy && studio !== "recording");
  setText($("record"), studio === "recording" ? "Stop recording" : clip >= 0.5 ? "Record again" : "Record a clip");
  $("record").classList.toggle("on", studio === "recording");
  for (const [id, mode] of [["playFiltered", false], ["playOriginal", true]]) {
    $(id).disabled = !running || busy || clip < 0.5;
    $(id).setAttribute("aria-pressed", playing && original === mode);
  }
  const share = studio === "tuning" ? clip / TUNE_SECONDS : studio === "recording" ? clip / CLIP_SECONDS : playing ? levels.preview / clip : 0;
  $("studioBar").hidden = !share;
  $("studioBar").classList.toggle("rec", studio === "recording" || studio === "tuning");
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
    if (same(settings.stopKey)) settings.stopKey = null;
    if (same(settings.talkKey)) { settings.talkKey = null; settings.pushToTalk = false; }
    for (const s of settings.sounds) if (same(s.key)) s.key = null;
    settings.presetKeys = settings.presetKeys.filter((p) => !same(p.key));
    done(key);
    push();
  }
  render(); drawSounds(); drawPresets();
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
    x.onclick = () => { set(null); render(); drawSounds(); drawPresets(); push(); };
    slot.append(x);
  }
}
let shownKeys = "";
function renderKeys() {
  $("ptt").checked = settings.pushToTalk;
  const now = JSON.stringify([settings.muteKey, settings.stopKey, settings.talkKey, settings.preset, settings.presetKeys]);
  if (choosing || now === shownKeys) return;
  shownKeys = now;
  keySlot($("muteKey"), settings.muteKey, "mute", (k) => { settings.muteKey = k; });
  keySlot($("stopKey"), settings.stopKey, "stop all sounds", (k) => { settings.stopKey = k; });
  setText($("stopSounds"), "Stop all" + (settings.stopKey ? ` (${settings.stopKey.label})` : ""));
  keySlot($("talkKey"), settings.talkKey, "talk", (k) => { settings.talkKey = k; if (!k) settings.pushToTalk = false; });
  const name = settings.preset;
  $("presetKey").hidden = !name;
  $("presetKeyText").textContent = name ? `A key for “${name}” switches to it from anywhere. Press it again to go back.` : "Choose a preset to share it or give it a key.";
  if (name) keySlot($("presetKey"), settings.presetKeys.find((p) => p.preset === name)?.key, name, (key) => {
    settings.presetKeys = settings.presetKeys.filter((p) => p.preset !== name);
    if (key) settings.presetKeys.push({ preset: name, key });
  });
}
$("ptt").onchange = () => {
  if ($("ptt").checked && !settings.talkKey) {
    $("ptt").checked = false;
    shownKeys = "";
    chooseKey($("talkKey").firstElementChild, (k) => { settings.talkKey = k; settings.pushToTalk = true; });
  } else change("pushToTalk", $("ptt").checked);
};

// ---------------------------------------------------------------- backup

const count = (n, what) => `${n || "no"} ${what}${n === 1 ? "" : "s"}`;
async function backup(work) {
  const say = (text, bad = false) => { $("backupText").textContent = text; $("backupText").classList.toggle("bad", bad); };
  $("saveBackup").disabled = $("pickBackup").disabled = true;
  try { await work(say); } catch (e) { say(String(e), true); }
  $("saveBackup").disabled = $("pickBackup").disabled = false;
}
$("saveBackup").onclick = () => backup(async (say) => {
  await push();
  const b = await invoke("save_backup");
  if (b) say(`Saved ${b.file} with ${count(b.sounds, "sound")}.` + (b.missing ? ` Left out ${count(b.missing, "sound")} whose file is gone.` : ""));
});
$("pickBackup").onclick = () => backup(async (say) => {
  const b = await invoke("pick_backup");
  if (!b) return;
  const made = new Date(b.made * 1000).toLocaleString([], { dateStyle: "long", timeStyle: "short" });
  $("restoreAbout").textContent = `${b.file}, saved on ${made}, with ${count(b.sounds, "sound")} and ${count(b.presets, "preset")} of your own.`;
  const box = $("restoreDialog");
  box.returnValue = "";
  box.showModal();
  await new Promise((done) => { box.onclose = done; });
  if (box.returnValue !== "restore") return;
  say("Restoring…");
  await invoke("restore_backup");
  say(`Restored ${b.file}.`);
});
$("startup").onchange = async () => {
  $("startupText").classList.remove("bad");
  try { await invoke("set_startup", { on: $("startup").checked }); }
  catch (e) { $("startupText").textContent = String(e); $("startupText").classList.add("bad"); }
  await showStartup();
};
async function showStartup() {
  $("startup").checked = await invoke("get_startup");
  $("showAtStartup").hidden = !$("startup").checked;
  if (!$("startupText").classList.contains("bad")) $("startupText").textContent = $("startup").checked ? "Without the window, it waits in the tray near the clock." : "VoiceClear opens by itself after you turn on your PC.";
}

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
    const trim = document.createElement("button");
    const trimmed = s.start > 0 || s.end !== null;
    trim.className = "quiet trim"; trim.dataset.trim = s.id;
    trim.innerHTML = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M8.5 8.5L20 19M8.5 15.5L20 5M6 9.2a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM6 20.8a3 3 0 1 0 0-6 3 3 0 0 0 0 6z"/></svg>';
    trim.classList.toggle("on", trimmed);
    trim.title = trimmed ? "Trimmed. Click to change it" : "Trim";
    trim.setAttribute("aria-label", `${trimmed ? "Change the trim of" : "Trim"} ${s.name}`);
    trim.onclick = () => openTrim(s.id);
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
    row.append(b, trim, key, volume, x);
    return row;
  }));
  renderBoard();
}
function renderBoard() {
  setText($("boardText"), boardError || (settings.sounds.length
    ? "Press a sound again to stop it. Sounds still play while your mic is muted."
    : "Add MP3, WAV, OGG, FLAC or M4A files, drop them here, or paste a link. They play into your virtual mic."));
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

// ---------------------------------------------------------------- sounds from links

/** What yt-dlp is doing, and what the last link came to: { text, bad }. */
let links = null, linkResult = null, linkTimer = 0;

function renderLinks() {
  if (!links) return;
  const adding = links.stage === "adding", installing = links.stage === "installing", ready = links.ytDlp && links.deno;
  const percent = links.progress === null ? "" : ` ${Math.round(links.progress * 100)}%`;

  $("addLink").disabled = links.stage !== "idle" || !links.ytDlp;
  $("link").disabled = $("linkName").disabled = adding;
  const text = adding ? (links.progress === null ? "Looking at the link…" : links.progress < 1 ? `Downloading…${percent}` : "Getting it ready to play…")
    : installing ? `Installing yt-dlp…${percent}`
    : !links.ytDlp ? "Adding from a link needs yt-dlp, a free download."
    : linkResult?.text || (links.deno ? "" : "YouTube links also need Deno, a free download.");
  setText($("linkText"), text);
  $("linkText").classList.toggle("bad", !adding && !installing && links.ytDlp && !!linkResult?.bad);
  $("linkStatus").hidden = !text;
  $("linkSetup").hidden = installing || adding || ready;
  setText($("linkSetup"), links.ytDlp ? "Set up Deno" : "Set up yt-dlp");
  $("linkCancel").hidden = !adding;

  // Like VB-CABLE, it only takes up room while there is something to do.
  $("toolCard").hidden = ready && !installing && !links.installError && !cableOpen;
  const [lamp, kind] = installing ? ["Installing", "warm"] : ready ? ["Installed", "good"] : links.ytDlp ? ["Deno is missing", "warm"] : ["Not installed", ""];
  setText($("toolLamp"), lamp); $("toolLamp").className = `badge ${kind}`;
  const size = !links.ytDlp && !links.deno ? "68 MB" : links.deno ? "24 MB" : "44 MB";
  setText($("toolText"), installing ? `Downloading…${percent}` : links.installError ? `${links.installError}.`
    : ready ? (links.ours ? "Adds soundboard sounds from links. If links stop working, update it: websites change often." : "Adds soundboard sounds from links. VoiceClear uses the copy that is already on your PC.")
    : links.ytDlp ? `yt-dlp is on your PC. For YouTube it also needs Deno, which is free (${size}).`
    : `Adds soundboard sounds from links, for example from YouTube. Downloads yt-dlp${links.deno ? "" : " and Deno, which it needs for YouTube,"} from their official pages (${size}). Both are free and open source.`.replace("Both are", links.deno ? "It is" : "Both are"));
  $("toolText").classList.toggle("bad", !installing && !!links.installError);
  $("toolBar").hidden = !installing;
  $("toolBar").firstElementChild.style.transform = `scaleX(${links.progress ?? 0})`;
  $("toolInstall").disabled = links.stage !== "idle";
  $("toolInstall").hidden = ready && !links.ours;
  $("toolInstall").classList.toggle("quiet", ready);
  setText($("toolInstall"), installing ? "Installing…" : links.installError ? "Try again" : ready ? "Update" : links.ytDlp ? "Install Deno" : "Install");
}
async function refreshLinks() {
  try { links = await invoke("get_links"); renderLinks(); } catch (e) { console.error(e); }
}
$("linkForm").onsubmit = async (e) => {
  e.preventDefault();
  if ($("addLink").disabled) return;
  clearTimeout(linkTimer);
  linkResult = null;
  if (!$("link").value.trim()) { $("link").focus(); return; }
  try {
    const s = await invoke("add_link", { link: $("link").value, name: $("linkName").value });
    // The app has put it on the soundboard already. This is for a change made here at the same moment.
    if (!settings.sounds.some((o) => o.id === s.id)) { settings.sounds.push(s); drawSounds(); push(); }
    $("link").value = $("linkName").value = "";
    linkResult = { text: `Added “${s.name}”.` };
    linkTimer = setTimeout(() => { linkResult = null; renderLinks(); }, 6000);
    await refreshLinks();
    $("link").focus({ preventScroll: true });
    // Not over another page or window that the user went to meanwhile.
    if (!$("pageSoundboard").hidden && !document.querySelector("dialog[open]")) await openTrim(s.id);
    return;
  } catch (e) { linkResult = e ? { text: `${e}.`, bad: true } : null; }
  await refreshLinks();
  $("link").focus({ preventScroll: true });
};

// ---------------------------------------------------------------- trimming a sound

const RATE = 48000, SHORTEST = RATE / 10;
/** The sound being trimmed. All places are in samples; `view` is the part that is drawn. */
let trim = null;

const clock = (n) => { const t = Math.round((n / RATE) * 10); return `${Math.floor(t / 600)}:${String(Math.floor(t / 10) % 60).padStart(2, "0")}.${t % 10}`; };
/** Reads "1:23.4" or "83.4". */
function readClock(text) {
  const m = text.trim().replace(",", ".").match(/^(?:(\d+):)?(\d+(?:\.\d*)?)$/);
  return m && !(m[1] && m[2] >= 60) ? Math.round(((+m[1] || 0) * 60 + +m[2]) * RATE) : null;
}

async function openTrim(id) {
  const s = settings.sounds.find((o) => o.id === id);
  if (!s) return;
  let length;
  try { [length] = await invoke("sound_shape", { id, from: 0, to: 0, count: 1 }); } catch (e) { boardError = `${e}.`; renderBoard(); return; }
  const from = clamp(Math.round(s.start * RATE), 0, length), to = s.end === null ? length : clamp(Math.round(s.end * RATE), 0, length);
  trim = { id, length, from, to: to - from < 480 ? length : to, view: [0, length], shape: [], stop: null };
  setText($("trimTitle"), `Trim “${s.name}”`);
  $("trimDialog").showModal();
  $("trimPlay").focus();
  await zoomTrim(0, length);
}
async function zoomTrim(from, to) {
  const t = trim;
  t.view = [from, to];
  drawTrim();
  const [, shape] = await invoke("sound_shape", { id: t.id, from, to, count: Math.max(1, Math.floor($("trimCanvas").clientWidth / 3)) });
  if (trim !== t || t.view[0] !== from || t.view[1] !== to) return;
  t.shape = shape;
  drawTrim();
}
const trimAt = (n) => (n - trim.view[0]) / (trim.view[1] - trim.view[0]);
function drawTrim() {
  const { from, to, length, view, shape } = trim;
  const c = $("trimCanvas"), dpr = window.devicePixelRatio || 1, w = c.clientWidth, h = c.clientHeight, pen = c.getContext("2d");
  c.width = Math.round(w * dpr); c.height = Math.round(h * dpr);
  pen.scale(dpr, dpr);
  const top = Math.max(.05, ...shape), step = w / shape.length;
  shape.forEach((v, i) => {
    const at = view[0] + ((i + .5) / shape.length) * (view[1] - view[0]), tall = Math.max(2, (v / top) * (h - 14));
    pen.fillStyle = at >= from && at <= to ? ink.voice : ink.soft + "55";
    pen.fillRect(i * step, (h - tall) / 2, Math.max(1, step - 1), tall);
  });
  for (const [el, n, low, high] of [[$("trimStart"), from, 0, to - SHORTEST], [$("trimEnd"), to, from + SHORTEST, length]]) {
    const x = trimAt(n);
    // While zoomed in, a handle can lie outside of what is shown.
    el.hidden = x < -.0001 || x > 1.0001;
    el.style.left = `${100 * x}%`;
    el.setAttribute("aria-valuemin", Math.round(low / RATE)); el.setAttribute("aria-valuemax", Math.round(high / RATE));
    el.setAttribute("aria-valuenow", (n / RATE).toFixed(1)); el.setAttribute("aria-valuetext", clock(n));
  }
  if (document.activeElement !== $("trimFrom")) $("trimFrom").value = clock(from);
  if (document.activeElement !== $("trimTo")) $("trimTo").value = clock(to);
  setText($("trimLength"), `Plays ${clock(to - from)} of ${clock(length)}`);
  const zoomed = view[0] > 0 || view[1] < length;
  setText($("trimZoom"), zoomed ? "Zoom out" : "Zoom in");
  $("trimZoom").disabled = !zoomed && to - from > length * .6;
  $("trimAll").disabled = from === 0 && to === length;
}
/** Moves one end, and keeps at least a tenth of a second between them. */
function moveTrim(end, n) {
  stopTrim();
  if (end) trim.to = Math.round(clamp(n, Math.min(trim.length, trim.from + SHORTEST), trim.length));
  else trim.from = Math.round(clamp(n, 0, Math.max(0, trim.to - SHORTEST)));
  drawTrim();
}

$("trimWave").onpointerdown = (e) => {
  if (e.button) return;
  e.preventDefault();
  const box = $("trimCanvas").getBoundingClientRect();
  const at = (x) => trim.view[0] + clamp((x - box.left) / box.width, 0, 1) * (trim.view[1] - trim.view[0]);
  const n = at(e.clientX);
  const end = e.target === $("trimEnd") || (e.target !== $("trimStart") && Math.abs(n - trim.to) < Math.abs(n - trim.from));
  const handle = $(end ? "trimEnd" : "trimStart");
  // Grabbed beside its middle, a handle must not jump.
  const off = e.target === handle ? (end ? trim.to : trim.from) - n : 0;
  if (!off) moveTrim(end, n);
  handle.focus();
  $("trimWave").setPointerCapture(e.pointerId);
  $("trimWave").onpointermove = (m) => moveTrim(end, at(m.clientX) + off);
  $("trimWave").onpointerup = $("trimWave").onpointercancel = () => { $("trimWave").onpointermove = null; };
};
for (const [id, end] of [["trimStart", 0], ["trimEnd", 1]]) $(id).onkeydown = (e) => {
  const by = { ArrowLeft: -.1, ArrowDown: -.1, ArrowRight: .1, ArrowUp: .1, PageDown: -5, PageUp: 5 }[e.key];
  const now = end ? trim.to : trim.from;
  if (by) moveTrim(end, now + by * (e.shiftKey ? 10 : 1) * RATE);
  else if (e.key === "Home") moveTrim(end, 0);
  else if (e.key === "End") moveTrim(end, trim.length);
  else return;
  e.preventDefault();
};
for (const [id, end] of [["trimFrom", 0], ["trimTo", 1]]) {
  $(id).onchange = () => {
    const n = readClock($(id).value);
    if (n !== null) {
      // A start typed after the end is meant as a new place, so the other end makes room.
      if (end ? n < trim.from + SHORTEST : n > trim.to - SHORTEST) end ? trim.from = 0 : trim.to = trim.length;
      moveTrim(end, n);
    }
    $(id).value = clock(end ? trim.to : trim.from);
  };
  $(id).onkeydown = (e) => { if (e.key === "Enter") $(id).onchange(); };
}
$("trimZoom").onclick = () => {
  const { from, to, length, view } = trim, room = Math.max(RATE / 2, (to - from) * .25);
  if (view[0] > 0 || view[1] < length) zoomTrim(0, length).catch(console.error);
  else zoomTrim(Math.max(0, Math.round(from - room)), Math.min(length, Math.round(to + room))).catch(console.error);
};
$("trimAll").onclick = () => { stopTrim(); trim.from = 0; trim.to = trim.length; $("trimPlay").focus(); zoomTrim(0, trim.length).catch(console.error); };

function stopTrim() { trim?.stop?.(); }
/** Plays the chosen part here in the window, not into the virtual mic. Only a few seconds are loaded at a time. */
async function playTrim() {
  const t = trim, { from, to } = t, sound = settings.sounds.find((o) => o.id === t.id);
  const audio = new AudioContext({ sampleRate: RATE }), gain = audio.createGain();
  gain.gain.value = Math.min(1.5, 10 ** (((sound?.volumeDb ?? 0) + settings.soundsVolumeDb) / 20));
  gain.connect(audio.destination);
  let on = true, frame = 0;
  t.stop = () => {
    if (!on) return;
    on = false; t.stop = null;
    cancelAnimationFrame(frame);
    audio.close();
    $("trimHead").hidden = true;
    setText($("trimPlay"), "Play");
  };
  setText($("trimPlay"), "Stop");
  try {
    let at = 0, began = 0;
    const head = () => {
      if (!on) return;
      const x = trimAt(from + (audio.currentTime - began) * RATE);
      $("trimHead").hidden = !began || x < 0 || x > 1;
      $("trimHead").style.left = `${100 * x}%`;
      frame = requestAnimationFrame(head);
    };
    for (let n = from; n < to && on; n += 5 * RATE) {
      const part = new Int16Array(await invoke("sound_part", { id: t.id, from: n, to: Math.min(to, n + 5 * RATE) }));
      if (!on) return;
      const buffer = audio.createBuffer(1, part.length, RATE), data = buffer.getChannelData(0);
      for (let i = 0; i < part.length; i++) data[i] = part[i] / 32768;
      const source = audio.createBufferSource();
      source.buffer = buffer; source.connect(gain);
      if (!began) { began = at = audio.currentTime + .05; head(); }
      source.start(at);
      at += buffer.duration;
      while (on && audio.currentTime < at - (n + 5 * RATE < to ? 2.5 : 0)) await new Promise((r) => setTimeout(r, 40));
    }
  } catch (e) { console.error(e); }
  if (on) t.stop();
}
$("trimPlay").onclick = () => (trim.stop ? stopTrim() : playTrim());
$("trimCancel").onclick = () => $("trimDialog").close();
$("trimDialog").onclose = () => {
  const id = trim?.id;
  stopTrim(); trim = null;
  $("sounds").querySelector(`[data-trim="${id}"]`)?.focus({ preventScroll: true });
};
$("trimSave").onclick = () => {
  const s = settings.sounds.find((o) => o.id === trim.id);
  if (s) {
    s.start = trim.from / RATE;
    s.end = trim.to < trim.length ? trim.to / RATE : null;
    push(); drawSounds();
  }
  $("trimDialog").close();
};
new ResizeObserver(() => trim && zoomTrim(...trim.view).catch(console.error)).observe($("trimWave"));
$("linkCancel").onclick = () => invoke("cancel_link").catch(console.error);
$("linkSetup").onclick = () => { openPage(4); $("toolCard").scrollIntoView({ block: "center" }); $("toolInstall").focus({ preventScroll: true }); };
$("toolInstall").onclick = () => invoke("install_links").catch(console.error);
// Without this, dropping a file beside the cards would open it in place of the app.
const DROPS = [["board", addFiles], ["presetCard", importPresets]];
const showDrop = (over) => DROPS.forEach(([id]) => $(id).classList.toggle("drop", $(id).contains(over)));
window.addEventListener("dragover", (e) => { e.preventDefault(); showDrop(e.target); });
window.addEventListener("dragleave", () => showDrop(null));
window.addEventListener("drop", (e) => {
  e.preventDefault();
  showDrop(null);
  for (const [id, add] of DROPS) if ($(id).contains(e.target)) add([...e.dataTransfer.files]);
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
      const key = JSON.stringify([levels.status, ptt && [settings.talkKey.label, levels.talking], levels.recording, levels.preview != null, settings.muted, usesPhone() && !levels.phone]);
      if (key !== shownStatus) {
        shownStatus = key;
        const [text, cls] = STATUS[levels.status.state];
        // Both keep going on other pages, so say so where it is always seen.
        const clip = levels.preview != null ? "Playing your clip" : levels.recording ? "Recording" : "";
        const silent = !ptt && settings.muted && levels.status.state === "running";
        const alone = levels.status.state === "running" && usesPhone() && !levels.phone;
        $("status").className = clip || alone ? "waiting" : silent ? "error" : cls;
        $("status").lastElementChild.textContent = clip || (alone ? "Waiting for your phone" : ptt ? (levels.talking ? "Talking" : `Hold ${settings.talkKey.label} to talk`) : silent ? "Muted" : text);
        renderNotice();
        renderRun();
      }
      renderPhone();
      meter("inMeter", levels.inputDb);
      meter("outMeter", levels.outputDb);
      moveRun();
      setText($("cut"), `${Math.round(levels.noiseCutDb) > 0 ? "−" : ""}${Math.round(levels.noiseCutDb)} dB`);
      const open = settings.gate.enabled && levels.gateOpen;
      $("gateLamp").hidden = !settings.gate.enabled;
      setText($("gateLamp"), open ? "Open" : "Closed");
      $("gateLamp").classList.toggle("on", open);
      $("reduction").hidden = !settings.compressor.enabled;
      setText($("reduction"), `${levels.compressionDb >= 0.5 ? "−" : ""}${levels.compressionDb.toFixed(0)} dB`);
      $("echoLamp").hidden = !settings.echo.enabled;
      setText($("echoLamp"), `${levels.echoCutDb >= 0.5 ? "−" : ""}${levels.echoCutDb.toFixed(0)} dB`);
      const echoBad = settings.echo.enabled && levels.echoProblem;
      setText($("echoText"), echoBad ? `${levels.echoProblem}.` : "Stops others hearing themselves when you use speakers. Not needed with headphones. Adds 10 ms of delay.");
      $("echoText").classList.toggle("bad", !!echoBad);
      $("autoLamp").hidden = !settings.autoVolume;
      setText($("autoLamp"), `${levels.autoVolumeDb >= 0.5 ? "+" : levels.autoVolumeDb <= -0.5 ? "−" : ""}${Math.abs(levels.autoVolumeDb).toFixed(0)} dB`);
      setText($("health"), levels.status.state === "running"
        ? `Estimated delay ${levels.latencyMs.toFixed(0)} ms · Processing load ${(levels.load * 100).toFixed(0)}% · Dropouts ${levels.dropouts}` : "");
      renderStudio();
      renderBoard();
      drawCurve();
    } catch (e) { console.error(e); }
  }
  setTimeout(tick, 50);
}

// ---------------------------------------------------------------- updates

let later = false, updateFound = false;
/** The features are the bullet points of the release notes. */
const bullets = (notes) => notes.split(/\r?\n/).map((l) => l.match(/^\s*[-*+]\s+(.+)/)?.[1]).filter(Boolean).map((l) => l.replace(/\*\*|__|`/g, "")).slice(0, 10);
function renderUpdate(u) {
  setText($("appVersion"), `VoiceClear ${u.current}`);
  // The same button installs what it found, so nobody has to look for another one.
  updateFound = !!u.version;
  $("checkUpdate").disabled = u.checking || u.progress !== null;
  $("checkUpdate").classList.toggle("main", updateFound);
  setText($("checkUpdate"), u.version ? `Update to ${u.version}` : "Check for updates");
  setText($("versionText"), u.checking ? "Looking for updates…" : u.progress !== null ? (u.progress < 1 ? `Downloading, ${Math.round(u.progress * 100)}%. The app restarts by itself.` : "Installing. The app restarts in a moment.") : u.version && !u.error ? `Version ${u.version} is out. It installs in a few seconds and restarts the app.` : u.error ? `${u.error}.` : u.checked ? "This is the newest version." : "");
  $("update").hidden = !u.version || (later && u.progress === null);
  if (!u.version) return;
  $("updateTitle").textContent = `VoiceClear ${u.version} is ready`;
  $("updateNotes").replaceChildren(...bullets(u.notes).map((t) => { const li = document.createElement("li"); li.textContent = t; return li; }));
  const busy = u.progress !== null;
  setText($("updateText"), busy ? (u.progress < 1 ? "Downloading. The app restarts by itself when it is done." : "Installing. The app restarts in a moment.") : u.error ? `${u.error}.` : "Installs in a few seconds and restarts the app. Your voice pauses meanwhile, so finish your call first.");
  $("updateText").classList.toggle("bad", !busy && !!u.error);
  $("updateNow").disabled = busy;
  $("updateLater").hidden = busy;
  $("updateBar").hidden = !busy;
  $("updateBar").firstElementChild.style.transform = `scaleX(${u.progress ?? 0})`;
}
$("checkUpdate").onclick = () => { later = false; invoke(updateFound ? "install_update" : "check_update").catch(console.error); };
$("updateNow").onclick = () => invoke("install_update").catch(console.error);
$("updateLater").onclick = () => { later = true; $("update").hidden = true; };
$("website").onclick = () => invoke("open_help", { page: "website" }).catch(console.error);

// ---------------------------------------------------------------- signature

// A voice wave whose bars form the name. Bars near the pointer speak up. Draws only while it moves.
const sign = $("sign"), pen = sign.getContext("2d");
const calm = matchMedia("(prefers-reduced-motion: reduce)").matches;
let columns = [], signW = 0, signH = 0, formed = calm ? 1 : 0, forming = false;
let signDue = false, near = 0, hovering = false, pointer = 0, signRaf = 0, signLast = 0;

function layoutSign() {
  const w = sign.clientWidth, dpr = window.devicePixelRatio || 1;
  if (!w || w === signW) return;
  signW = w;
  const probe = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
  const face = (px) => `900 ${px}px "Segoe UI Black", "Segoe UI", system-ui, sans-serif`;
  probe.font = face(100);
  const m = probe.measureText("RED-JO"), size = (100 * w) / (m.actualBoundingBoxLeft + m.actualBoundingBoxRight);
  const up = (m.actualBoundingBoxAscent * size) / 100, down = (m.actualBoundingBoxDescent * size) / 100;
  const room = Math.round(up * .09);
  signH = Math.ceil(up + down + room * 2);
  sign.style.height = `${signH}px`;
  sign.width = Math.round(w * dpr); sign.height = Math.round(signH * dpr);
  probe.canvas.width = w; probe.canvas.height = signH;
  probe.font = face(size);
  probe.fillText("RED-JO", (m.actualBoundingBoxLeft * size) / 100, room + up);
  const pixels = probe.getImageData(0, 0, w, signH).data;
  const count = Math.round(w / Math.min(7.5, Math.max(4.2, w / 150)));
  columns = Array.from({ length: count }, (_, c) => {
    const x = Math.min(w - 1, Math.floor(((c + .5) * w) / count)), parts = [];
    for (let y = 0, from = -1; y <= signH; y++) {
      const ink = y < signH && pixels[(y * w + x) * 4 + 3] > 127;
      if (ink && from < 0) from = y;
      if (!ink && from >= 0) { if (y - from > 2) parts.push([from, y]); from = -1; }
    }
    return { parts, wave: signH * (.03 + .4 * Math.abs(Math.sin(c * .37) * Math.sin(c * .083 + .6)) * (.6 + .4 * Math.abs(Math.sin(c * 7.3)))) };
  });
  drawSign();
}
function drawSign() {
  const dpr = window.devicePixelRatio || 1, step = signW / columns.length, thick = step * .66, mid = signH / 2;
  pen.setTransform(dpr, 0, 0, dpr, 0, 0);
  pen.clearRect(0, 0, signW, signH);
  pen.fillStyle = ink.hot;
  pen.beginPath();
  columns.forEach(({ parts, wave }, c) => {
    const t = clamp(formed * 1.7 - (c / columns.length) * .7, 0, 1), ease = 1 - (1 - t) ** 4;
    const half = wave * (forming ? 1 + .35 * (1 - t) * Math.sin(signLast / 50 + c * 2.3) : 1);
    const loud = near * Math.exp(-((((c + .5) * step - pointer) / (signW * .055)) ** 2)) * signH * .08 * (.5 + .5 * Math.sin(signLast / 55 + c * 1.9));
    const bar = (top, bottom) => { if (bottom - top > .8) pen.roundRect(c * step + (step - thick) / 2, top, thick, bottom - top, Math.min(thick, bottom - top) / 2); };
    if (!parts.length) bar(mid - half * (1 - ease), mid + half * (1 - ease));
    for (const [top, bottom] of parts) bar(mid - half + (top - mid + half) * ease - loud, mid + half + (bottom - mid - half) * ease + loud);
  });
  pen.fill();
}
function wakeSign() {
  if (!signRaf) { signLast = performance.now(); signRaf = requestAnimationFrame(moveSign); }
}
function moveSign(now) {
  const dt = Math.min(.05, Math.max(0, now - signLast) / 1000), goal = hovering ? 1 : 0;
  signLast = now;
  if (forming) { formed = Math.min(1, formed + dt / 1.8); if (formed === 1) forming = false; }
  near = Math.abs(goal - near) < .01 ? goal : near + (goal - near) * (1 - Math.exp(-dt / .12));
  drawSign();
  signRaf = forming || near > 0 || hovering ? requestAnimationFrame(moveSign) : 0;
}
new ResizeObserver(layoutSign).observe(sign);
if (!calm) {
  sign.onpointermove = (e) => { pointer = e.offsetX; hovering = true; wakeSign(); };
  sign.onpointerleave = sign.onpointercancel = () => { hovering = false; };
  // On a small window the signature is further down, so wait until it can be seen.
  new IntersectionObserver((entries) => {
    if (signDue && entries.some((e) => e.isIntersecting)) { signDue = false; forming = true; wakeSign(); }
  }, { threshold: .6 }).observe(sign);
}
/** Forms the name again from the wave. */
function replaySign() {
  if (calm) return;
  signDue = true; forming = false; formed = 0;
  if (columns.length) drawSign();
}

// ---------------------------------------------------------------- pages and the floating bar

const tabs = [...$("tabs").children], pageOf = (t) => $(t.getAttribute("aria-controls"));
const lit = document.createElement("div");
lit.className = "lit"; lit.setAttribute("aria-hidden", "true");
lit.append(...tabs.map((t) => { const s = document.createElement("span"); s.innerHTML = t.innerHTML; return s; }));
$("tabs").append(lit);

let shownTab = -1;
const spot = (t) => [t.offsetLeft, t.offsetWidth];
const cutTo = (x, w) => `inset(0px ${lit.offsetWidth - x - w}px 0px ${x}px round 14px)`;
/** Where the green is right now, also halfway through a move. */
function litNow() {
  const v = getComputedStyle(lit).clipPath.match(/-?[\d.]+px/g)?.map(parseFloat) ?? [];
  return v.length < 4 ? spot(tabs[shownTab]) : [v[3], lit.offsetWidth - v[1] - v[3]];
}
function openPage(to) {
  if (to === 4) openPart(0);
  if (to === shownTab) return;
  const from = shownTab, dir = Math.sign(to - from), tab = tabs[to], page = pageOf(tab);
  const [x0, w0] = from < 0 ? [0, 0] : litNow();
  shownTab = to;
  tabs.forEach((t, i) => {
    t.setAttribute("aria-selected", i === to);
    t.tabIndex = i === to ? 0 : -1;
    pageOf(t).hidden = i !== to;
  });
  window.scrollTo(0, 0);
  lit.getAnimations().forEach((a) => a.cancel());
  const [x1, w1] = spot(tab);
  lit.style.clipPath = cutTo(x1, w1);
  if (page.id === "pageVoices" && settings) refreshApps();
  if (page.id === "pageSettings") { replaySign(); if (cable) refreshCable(); }
  if (settings) renderNotice();
  if (from < 0 || calm) return;

  // The green stretches towards the new tab, then lets go of the old one.
  const start = dir > 0 ? x0 + (x1 - x0) * .35 : Math.min(x0, x1);
  const end = dir > 0 ? Math.max(x0 + w0, x1 + w1) : x0 + w0 + (x1 - x0) * .35;
  const past = to > 0 && to < tabs.length - 1 ? dir * 5 : 0;
  lit.animate([
    { clipPath: cutTo(x0, w0), easing: "cubic-bezier(.5,0,.8,.4)" },
    { clipPath: cutTo(start, end - start), offset: .42, easing: "cubic-bezier(.2,.9,.3,1)" },
    { clipPath: cutTo(x1 + past, w1), offset: .76, easing: "ease-out" },
    { clipPath: cutTo(x1, w1) },
  ], { duration: 460 });
  for (const e of [tab, lit.children[to]]) {
    e.querySelector("path").animate([{ strokeDasharray: "1 1", strokeDashoffset: 1 }, { strokeDasharray: "1 1", strokeDashoffset: 0 }], { duration: 520, easing: "ease-out" });
    if (page.id === "pageSettings") e.querySelector("svg").animate([{ rotate: "-90deg" }, { rotate: "0deg" }], { duration: 620, easing: "cubic-bezier(.2,.9,.3,1)" });
  }
  slideIn(page, dir);
}
function slideIn(page, dir) {
  if (calm) return;
  const inside = (c) => c.matches(".two, .path, .page:not([hidden]), #themes") ? [...c.children].flatMap(inside) : [c];
  [...page.children].flatMap(inside).forEach((c, i) => c.animate([{ opacity: 0, translate: `${dir * 34}px 10px`, scale: .985 }, { opacity: 1, translate: "0 0", scale: 1 }],
    { duration: 380, delay: Math.min(i, 7) * 38, easing: "cubic-bezier(.16,1,.3,1)", fill: "backwards" }));
}
tabs.forEach((t, i) => {
  t.onclick = () => openPage(i);
  t.onkeydown = (e) => {
    const next = { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: tabs.length - 1 }[e.key];
    if (next === undefined) return;
    e.preventDefault();
    const n = (next + tabs.length) % tabs.length;
    openPage(n); tabs[n].focus();
  };
});
// The two parts of the settings.
const parts = [...$("parts").children];
function openPart(to) {
  if (parts[to].getAttribute("aria-selected") === "true") return;
  parts.forEach((p, i) => {
    p.setAttribute("aria-selected", i === to);
    p.tabIndex = i === to ? 0 : -1;
    pageOf(p).hidden = i !== to;
  });
  slideIn(pageOf(parts[to]), to ? 1 : -1);
}
parts.forEach((p, i) => {
  p.onclick = () => openPart(i);
  p.onkeydown = (e) => { if (/^Arrow(Left|Right)$/.test(e.key)) { e.preventDefault(); openPart(1 - i); parts[1 - i].focus(); } };
});
new ResizeObserver(() => { if (shownTab >= 0) lit.style.clipPath = cutTo(...spot(tabs[shownTab])); }).observe($("tabs"));
$("changeVoice").onclick = () => { openPage(1); tabs[1].focus(); };

// ---------------------------------------------------------------- the Run button

const RUN = { off: ["off", "Run"], running: ["on", "Running"], starting: ["starting", "Starting"], needsOutput: ["waiting", "Waiting"], error: ["waiting", "Waiting"] };
const runBars = [...$("run").querySelectorAll(".live i")];
function renderRun() {
  // Until the engine has caught up with a press, show what was asked for.
  const state = levels?.status.state ?? "starting";
  const [cls, text] = RUN[!settings.enabled ? "off" : state === "off" ? "starting" : state];
  const run = $("run");
  if (!run.classList.contains(cls)) run.className = cls;
  run.setAttribute("aria-pressed", settings.enabled);
  setText($("runText"), settings.enabled && run.matches(":hover") ? "Stop" : text);
}
$("run").onpointerenter = $("run").onpointerleave = renderRun;
$("run").onclick = () => {
  change("enabled", !settings.enabled);
  if (!calm) $("run").querySelector(".ring").animate([{ opacity: .9, scale: 1 }, { opacity: 0, scale: "1.25 1.7" }], { duration: 520, easing: "ease-out" });
};
/** The bars on the button follow the voice that others hear. */
function moveRun() {
  if (!$("run").classList.contains("on")) return;
  const loud = clamp((levels.outputDb + 55) / 45, 0, 1), t = performance.now() / 90;
  runBars.forEach((b, i) => { b.style.transform = `scaleY(${(.18 + .82 * loud * (.55 + .45 * Math.sin(t + i * 1.9))).toFixed(2)})`; });
}

openPage(0);
if (!calm) $("dock").animate([{ translate: "-50% 90px", opacity: 0 }, { translate: "-50% -6px", opacity: 1, offset: .7 }, { translate: "-50% 0", opacity: 1 }],
  { duration: 700, delay: 150, easing: "cubic-bezier(.2,.8,.3,1)", fill: "backwards" });

(async () => {
  builtIn = await invoke("get_presets");
  // Listen first, so no change is missed while the window opens.
  let missed;
  await listen("muted", (e) => { missed = true; if (settings) { settings.muted = e.payload; render(); } });
  // A preset key was pressed, an app started or stopped listening, or something was chosen in the tray menu.
  await listen("settings", (e) => {
    missed = true;
    if (!settings) return;
    if (choosing) finishKey(null);
    settings = e.payload; drawPresets(); render(); drawSounds(); refreshDevices();
  });
  let first;
  do { missed = false; first = await invoke("get_settings"); } while (missed);
  settings = first;
  await moveOldPresets();
  if (settings.preset && !isBuiltIn(settings.preset) && !saved(settings.preset)) settings.preset = "";
  drawPresets();
  render();
  drawSounds();
  renderStudio();
  await showStartup();
  await refreshDevices();

  // Asking for it, instead of using the message, makes sure a restart is only acted on once.
  await listen("cable", (e) => e.payload.afterRestart ? refreshCable() : showCable(e.payload));
  await listen("links", (e) => { links = e.payload; renderLinks(); });
  await refreshLinks();
  await listen("update", (e) => renderUpdate(e.payload));
  await invoke("get_update");
  await refreshCable();
  window.addEventListener("focus", () => { refreshDevices(); refreshLinks(); });
  setInterval(() => { if (!document.hidden) refreshDevices(); }, 4000);
  tick();
})();
