# VoiceClear

**Crafted by RED-JO**

VoiceClear is a free Windows app that cleans up your microphone with AI noise removal, adds
voice filters, and sends the result to a virtual mic for Zoom, Teams, Discord, OBS, games
or any other app.

**[Visit the website](https://yudxtr.github.io/VoiceClear/)** to hear it before and after, or
[download it](../../releases/latest).

Everything runs on your PC. Your voice is never uploaded, and only saved to disk when you save a
recording yourself.

![The Home page of VoiceClear, with the Deep voice preset in use](docs/screenshot.png)

## Features

- **AI noise removal** for keyboards, fans, traffic and other background sound
- **Echo removal** for calls through speakers, so others do not hear themselves
- **Automatic volume** that keeps you equally loud when you lean back or turn your head
- **17 presets**, including Deep voice, Radio host, Podcast, Laptop mic fix and Monster. Save your
  own and share them as files
- **Tune to my voice**: read aloud for 10 seconds and get presets made for your voice and mic
- **Your phone as the microphone**: scan a QR code and your phone's browser sends its mic to your PC.
  No app to install, and nothing leaves your own network
- **Record and compare**: hear presets on a recording of yourself before others do
- **Save recordings** of up to two minutes, with your filters, as WAV files
- **A voice for each app**: for example Radio host in OBS and Podcast in Zoom. The voice changes
  when the app starts using a microphone, and goes back when it stops
- **Filters**: 7-band equalizer, voice depth, compressor, de-esser, noise gate and low cut
- **Voice effects**: lower or higher pitch, robot, walkie-talkie, hall, alien, child, monster,
  telephone and stadium
- **Soundboard** for MP3, WAV, OGG, FLAC and M4A files, or for sounds from a link, with
  [yt-dlp](https://github.com/yt-dlp/yt-dlp). Trim any sound to the
  part you want
- **Hotkeys** for mute, push-to-talk, each sound, stopping all sounds and each preset, which also
  work inside games
- **Backup** of your settings, presets, hotkeys and sounds in one file, for a new PC
- **Mute sign**: a small sign on the screen shows when you are muted
- **Live tray icon**: the icon near the clock lights up while others hear your voice, and is crossed
  out while you are muted
- **Starts with Windows** with your last settings, with the window open or just in the tray
- **Quick changes from the tray**: right-click the icon near the clock for your most used voices,
  the AI noise removal strength, your microphone and mute
- **Updates in one click**, only accepted when signed by the maker
- **Light in the tray**: about 20 MB of RAM with the window closed

## Install

1. Download the VoiceClear setup file from [Releases](../../releases/latest) and run it.
   It is not code-signed, so Windows may show a warning.
2. Open **Settings > Dependencies** and click **Install VB-CABLE**, the free driver that provides
   the virtual mic. VoiceClear downloads it from [VB-Audio](https://vb-audio.com/Cable/) and opens
   its setup: click **Install Driver** there. Then click **Restart PC**. VoiceClear opens again
   afterwards and checks that the cable works.
3. VoiceClear picks your microphone and the cable by itself. Windows may call the
   cable **CABLE Input** or **Speakers (VB-Audio Virtual Cable)**.
4. In Zoom, Teams, Discord or any other app, open the audio settings and pick **CABLE Output** as
   the microphone. If the app has its own noise suppression, turn it off, so your voice is not
   processed twice.

Closing the window keeps your mic running in the system tray. To stop it, choose **Quit** from the
tray icon's menu.

## Good to know

- If you cannot hear your PC after installing VB-CABLE, set Windows' sound output back to your
  headphones or speakers.
- To add sounds from links, install yt-dlp under Settings, or let VoiceClear use the copy you already
  have. Sounds can last up to 10 minutes. Only add what you are allowed to use. YouTube often
  blocks downloads through a VPN.
- Hotkeys do not work while a program running as administrator is in front, unless VoiceClear
  also runs as administrator.
- People in a call can hear you while you record or tune. While a clip plays back, your live mic
  is paused.
- VoiceClear looks for new versions on GitHub after it starts and every six hours. You can turn
  this off in Settings. Your voice and settings are never sent.
- The mute sign cannot appear over games in exclusive full screen. Borderless mode shows it.
- Use headphones with **Hear yourself**, or your speakers will feed back.
- To use your phone as the microphone, connect it to the same Wi-Fi or router as your PC, then press
  the phone button beside the microphone list. If Windows asks about the network, allow VoiceClear.
  A VPN or a guest network can block it.
- Some phones pause the microphone when the browser is minimized or the screen is off. Set the
  browser's battery use to **Unrestricted**, or press **Dark screen** on the page: the screen goes black
  and the microphone stays on.
- Anyone who has your phone code can connect while on your network. Make a new code to shut them out.
- If two apps with their own voice use a microphone at once, the one that started last wins. A
  voice you pick by hand meanwhile stays.
- VoiceClear asks Windows once a second which apps use a microphone, only if you chose a voice for
  an app. This stays on your PC.

## How it works

```
microphone > echo removal > level > low cut > AI noise removal > automatic volume
           > noise gate > voice depth > equalizer > de-esser > compressor > voice effect
           > level > limiter > virtual mic
```

Sound passes through in 10 ms steps. On the test recording, noise removal improves the
signal-to-distortion ratio (SI-SDR) from 6.6 dB to 20.0 dB.

| Folder | Contents |
|---|---|
| `engine/` | Audio devices, filters, noise and echo removal, tuning, sounds, hotkeys and the cable check |
| `src-tauri/` | The Tauri app: window, tray icon, settings, startup, updates, mute sign and VB-CABLE setup |
| `ui/` | The interface, in plain HTML, CSS and JavaScript |
| `vendor/DeepFilterNet/` | The noise removal library and its model |
| `testdata/` | Recordings used by the tests |

## Build it yourself

You need [Rust](https://rustup.rs) and the Visual Studio C++ Build Tools. Node.js is not needed.

```
cargo install tauri-cli --version "^2" --locked
cargo tauri build
```

Run the tests. Keep `--release`, because the AI model is very slow without it:

```
cargo test --release -p voiceclear-engine
cargo test --release -p voiceclear
```

To check that a change leaves the sound alone, compare the output of this command before and after:

```
cargo run --release -p voiceclear-engine --example fingerprint -- testdata/noisy_snr0.wav
```

Every change is also [built and tested on GitHub](../../actions), from the code in this repository.

## Code signing policy

VoiceClear is not code-signed yet. The plan is to use free code signing provided by
[SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org).
Their approval is still needed, and until then Windows may warn about the setup file.

- Committers, reviewers and approvers: [RED-JO](https://github.com/yudxtr)
- Every release is approved by hand, and built from the code in this repository

### Privacy

VoiceClear does not send your voice, recordings or settings to anyone. It only uses the internet to:

- look for new versions on GitHub, which you can turn off in Settings
- download VB-CABLE, yt-dlp or Deno when you click to install them
- fetch a sound from a link that you paste

## Credits

- Noise removal: [DeepFilterNet3](https://github.com/Rikorose/DeepFilterNet) by Hendrik Schröter
  (MIT or Apache 2.0)
- App framework: [Tauri](https://tauri.app) (MIT or Apache 2.0)
- Sound file decoding: [Symphonia](https://github.com/pdeljanov/Symphonia) (MPL 2.0)
- Virtual mic: [VB-CABLE](https://www.vb-cable.com) by VB-Audio, not included here. VB-CABLE is a
  donationware, all participations are welcome
- Sounds from links: [yt-dlp](https://github.com/yt-dlp/yt-dlp) (Unlicense) and
  [Deno](https://deno.com) (MIT), not included here

## License

VoiceClear is released under the [MIT License](LICENSE). The code in `vendor/` and the recordings in
`testdata/` keep their own licenses. One of those recordings is for non-commercial use only; see
[testdata/README.md](testdata/README.md). The recordings are not part of the app.
