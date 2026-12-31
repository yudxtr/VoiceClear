"use strict";
const $ = (id) => document.getElementById(id);
const KEEP = "voiceclear-pc";

/** What the QR code says: where the PC is, its certificate and the secret. */
function read(code) {
  const [version, ips, port, print, name, secret] = code.split("/");
  const ok = version === "1" && ips?.split(",").every((ip) => /^\d{1,3}(\.\d{1,3}){3}$/.test(ip)) && +port > 0 && +port < 65536
    && /^[\w-]{43}$/.test(print) && /^\w{4,32}$/.test(name) && /^\w{22,64}$/.test(secret);
  return ok ? { ips: ips.split(","), port: +port, print, name, secret } : null;
}

let pc = null;
const load = () => {
  const code = location.hash.slice(1);
  try {
    if (read(code)) localStorage.setItem(KEEP, code);
    pc = read(code) ?? read(localStorage.getItem(KEEP) ?? "");
  } catch { pc = read(code); }
};

let mic = null; // { stream, context, node }
let link = null; // the present connection
let wanted = false, muted = false, pcMuted = false, live = false, retry = 0, tries = 0, awake = null;
let heard = 0, silent = 0; // when the last sound came, and for how long the phone held the microphone back while the page was away

function show(title, text) { if ($("title").textContent !== title) $("title").textContent = title; $("text").textContent = text; }
function render() {
  $("mic").className = !wanted ? "" : muted ? "muted" : live ? "on" : "";
  $("mic").setAttribute("aria-label", !wanted ? "Connect" : muted ? "Turn the microphone on" : "Mute");
  $("stop").hidden = $("dark").hidden = !wanted;
  $("tip").hidden = !wanted || silent < 2000;
  if (!wanted) return;
  if (!live) show("Connecting…", tries < 2 ? "Looking for your PC." : "Cannot reach your PC. Check that both are on the same Wi-Fi, that VoiceClear is open and uses your phone as the microphone, and that Windows Firewall lets it through. A VPN can also block it.");
  else if (muted) show("Muted on this phone", "Tap the button to talk again.");
  else if (pcMuted) show("Muted on your PC", "Turn the microphone on in VoiceClear.");
  else show("Your PC hears you", "Tap the button to mute. You can use other apps or turn the screen off if your phone allows it. If it does not, use Dark screen.");
}

/** What the PC would answer, made from the QR code, so no server has to pass it on. */
function answer() {
  const print = [...atob(pc.print.replace(/-/g, "+").replace(/_/g, "/"))].map((c) => c.charCodeAt(0).toString(16).padStart(2, "0")).join(":").toUpperCase();
  return ["v=0", "o=- 1 1 IN IP4 127.0.0.1", "s=-", "t=0 0", "a=group:BUNDLE 0", "a=ice-lite",
    "m=application 9 UDP/DTLS/SCTP webrtc-datachannel", "c=IN IP4 0.0.0.0", "a=mid:0",
    `a=ice-ufrag:${pc.name}`, `a=ice-pwd:${pc.secret}`, `a=fingerprint:sha-256 ${print}`, "a=setup:passive",
    "a=sctp-port:5000", "a=max-message-size:65536",
    ...pc.ips.map((ip, i) => `a=candidate:${i + 1} 1 udp ${2130706431 - i * 256} ${ip} ${pc.port} typ host`),
    "a=end-of-candidates", ""].join("\r\n");
}

function drop() {
  clearTimeout(retry);
  const old = link;
  link = null; live = false;
  if (old) { clearTimeout(old.watch); old.peer.close(); }
}

/** Connects, and tries again whenever the PC falls silent. */
async function connect() {
  drop();
  if (!wanted) return;
  render();
  const peer = new RTCPeerConnection({ iceServers: [] });
  const me = (link = { peer, watch: 0, sound: null, talk: null });
  const again = () => { if (link === me) { tries++; drop(); render(); retry = setTimeout(connect, 500); } };
  const alive = (ms) => { clearTimeout(me.watch); me.watch = setTimeout(again, ms); };
  me.talk = peer.createDataChannel("talk", { negotiated: true, id: 0 });
  me.sound = peer.createDataChannel("sound", { negotiated: true, id: 1, ordered: false, maxRetransmits: 0 });
  me.talk.onopen = () => me.talk.send(pc.secret);
  me.talk.onmessage = (e) => {
    if (link !== me) return;
    if (e.data === "replaced") return end("Another phone took over", "Tap to use this phone again.");
    if (e.data === "stopped") return again();
    live = true; tries = 0; pcMuted = e.data === "muted";
    alive(4000); render();
  };
  // Long enough to answer a question from the browser about the local network.
  alive(tries ? 6000 : 12000);
  try {
    await peer.setLocalDescription(await peer.createOffer());
    if (link === me) await peer.setRemoteDescription({ type: "answer", sdp: answer() });
  } catch (e) { console.error(e); again(); }
}

async function openMic() {
  const stream = await navigator.mediaDevices.getUserMedia({
    // VoiceClear on the PC does all of this, and better on the original sound.
    audio: { echoCancellation: false, noiseSuppression: false, autoGainControl: false, channelCount: 1, sampleRate: 48000 },
  });
  const context = new AudioContext({ sampleRate: 48000, latencyHint: "interactive" });
  mic = { stream, context };
  await context.audioWorklet.addModule("phone-mic.js");
  const node = new AudioWorkletNode(context, "mic", { numberOfOutputs: 1, channelCount: 1, channelCountMode: "explicit" });
  const track = stream.getAudioTracks()[0];
  heard = Date.now();
  node.port.onmessage = ({ data: { data, peak } }) => {
    const now = Date.now();
    if (now - heard > 1000 || (track.muted && document.hidden)) silent += now - heard;
    heard = now;
    $("mic").style.setProperty("--level", muted ? 0 : Math.min(1, peak * 2).toFixed(2));
    const to = link?.sound;
    // When the network is stuck, old sound is worth nothing.
    if (live && to?.readyState === "open" && to.bufferedAmount < 8000) to.send(data);
  };
  context.createMediaStreamSource(stream).connect(node);
  // Without an output some browsers stop the node.
  node.connect(context.destination);
  await context.resume();
  // Some phones stop these while the page is away. `back` puts right what this cannot.
  context.onstatechange = () => { if (mic?.context === context && context.state !== "running") context.resume().catch(() => {}); };
  track.onended = () => { if (!document.hidden) end("The microphone was stopped", "Tap to connect again."); };
}

async function stayAwake() {
  try { if (wanted && !document.hidden) awake = await navigator.wakeLock?.request("screen"); } catch { /* A low battery can forbid it. */ }
}

async function begin() {
  wanted = true; muted = false; tries = 0; silent = 0;
  render();
  show("Allow the microphone", "Your browser is asking to use it.");
  try { await openMic(); } catch (e) {
    console.error(e);
    return e.name === "NotAllowedError" ? end("The microphone is blocked", "Allow the microphone for this page in your browser's settings, then tap again.")
      : end("The microphone did not start", "Close other apps that use it, then tap again.");
  }
  if (!wanted) return closeMic();
  stayAwake();
  connect();
}

/** The page is in front again: starts whatever the phone stopped meanwhile. */
async function back() {
  if (!wanted || !mic) return;
  stayAwake();
  const now = mic;
  now.context.resume().catch(() => {});
  // Time for the microphone to come back by itself.
  await new Promise((done) => setTimeout(done, 700));
  if (!wanted || mic !== now || document.hidden) return;
  if (now.stream.getAudioTracks()[0].readyState === "ended" || now.context.state !== "running" || Date.now() - heard > 600) {
    silent += Date.now() - heard;
    closeMic();
    try { await openMic(); } catch (e) { console.error(e); return end("The microphone was stopped", "Tap to connect again."); }
    if (!wanted) return closeMic();
    mic.stream.getAudioTracks().forEach((t) => (t.enabled = !muted));
  }
  render();
}

/** A black page. It uses little battery, and phones do not pause a page that is in front. */
function dark(on) {
  if ($("night").hidden !== on) return;
  $("night").hidden = !on;
  $("page").inert = on;
  if (on) { $("night").focus(); $("night").requestFullscreen?.().catch(() => {}); }
  else if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
}

function closeMic() {
  if (mic) mic.context.onstatechange = null;
  mic?.stream.getTracks().forEach((t) => { t.onended = null; t.stop(); });
  mic?.context.close().catch(() => {});
  mic = null;
}

function end(title = "Disconnected", text = "Tap to connect again.") {
  wanted = false;
  dark(false);
  try { link?.talk.send("bye"); } catch { /* It was not open. */ }
  const old = link;
  link = null; live = false;
  clearTimeout(retry); clearTimeout(old?.watch);
  // The goodbye needs a moment to leave.
  setTimeout(() => old?.peer.close(), 200);
  closeMic();
  awake?.release().catch(() => {}); awake = null;
  $("mic").style.setProperty("--level", 0);
  render(); show(title, text);
}

$("mic").onclick = () => {
  if (!pc) return;
  if (!wanted) return begin();
  if (!mic) return;
  muted = !muted;
  mic.stream.getAudioTracks().forEach((t) => (t.enabled = !muted));
  render();
};
$("stop").onclick = () => end();
$("dark").onclick = () => dark(true);
$("night").ondblclick = () => dark(false);
$("night").onkeydown = (e) => { if (["Enter", " ", "Escape"].includes(e.key)) { e.preventDefault(); dark(false); } };
document.addEventListener("fullscreenchange", () => { if (!document.fullscreenElement) dark(false); });
document.addEventListener("visibilitychange", () => { if (!document.hidden) back(); });

function start() {
  load();
  $("mic").disabled = !pc;
  if (!pc) show("Scan the code first", "In VoiceClear on your PC, press the phone button beside the microphone list and scan the code with this phone's camera.");
}
addEventListener("hashchange", () => { if (wanted) end(); start(); show("Tap to connect", "This is a new code."); });
if (!window.isSecureContext || !navigator.mediaDevices || !window.RTCPeerConnection || !window.AudioWorkletNode) {
  $("mic").disabled = true;
  show("This browser cannot do it", "Open this page in Chrome, Edge, Firefox or Safari.");
} else start();
