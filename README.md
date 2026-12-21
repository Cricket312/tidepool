# <img src="assets/tidepool.png" alt="" width="36"> Tidepool

A lightweight Windows audio mixer and routing engine: a native replacement for Voicemeeter and Equalizer APO, with a Patchd-inspired interface. Rust audio engine, Slint interface, no accounts or telemetry; no network access unless you switch on network audio (VBAN, local network only).

<a href="https://slint.dev"><img src="https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png" alt="Made with Slint" height="48"></a>

> **Status (2026-12-21): version 0.1.1 is out as a pre-release ([download](https://github.com/Cricket312/tidepool/releases)). Phases 1–7 are done; Phase 8 (optimisation, installer, release) is in progress: steps 1–7 of 8 (profiling; rendering and responsiveness; failure tests; stress and long running; a visual design review; the installer; user documentation) are done. Every resource target is met (PERFORMANCE.md); meters no longer redraw when nothing changed and a moving meter costs about half what it did, scrolling the patchbay of a large mix costs about a tenth of what it did, and a fader move or a click shows in about 2.5 ms (meters on) instead of 10–11. Failure tests (a frozen or killed window, a crashed engine, crashing and hanging plugins, missing and unplugged devices, sleep and wake, a damaged config, a detached cable) never stopped the audio beyond what failed; the seven problems they showed are fixed (TESTING.md), among them an engine that crashed while the window was closed staying down (a small guard process now starts it again) and a detached cable staying gone. A 49 × 16 stress mix under heavy use for 30 minutes, then in the background for over two hours, had no output glitches and showed no growth in memory, handles or threads; it found a VBAN input that stopped on every second change to the mix (fixed). The design review went through every page in both themes and every mode: many outputs no longer squeeze the inputs into a sliver (both sides scroll), scroll bars no longer cover buttons, and patchbay labels no longer hide the cable ends. Step 6 added an installer and uninstaller (below), installed and removed on a real PC: per user, usbip-win2 only if asked and after checking the download, and the uninstaller puts back default devices left on a Tidepool cable. Tidepool also closes cleanly when Windows shuts down or an installer asks it to (a recording is finished, cables detached, the reason logged). Step 7 added a user guide ([GUIDE.md](GUIDE.md)) with step-by-step recipes and an honest list of limitations, and sorted the troubleshooting by topic. Step 8 (acceptance tests and release) is under way: the silent acceptance tests passed (independent mixes measured from multitrack recordings, routing in all three views, no Voicemeeter or Equalizer APO), and one found that double-click to remove a connection never worked in the routing matrix (fixed). Version 0.1.0 was published as a pre-release (the setup's About screen with Slint's attribution, release notes in CHANGELOG.md, programs built without the builder's user-profile paths); 0.1.1 (published 2026-12-21) adds Tidepool's own icon, and is installed on the development PC with its everyday mix; the acceptance tests with the user come next. Phase 7 (customisation and integrations) brought appearance settings (themes, accent, text size, density, corners, scale, fonts), interface modes (compact, vertical, minimal and performance modes, drag to reorder, a window layout per mode), optional features (switch off plugins, network audio, recording, hotkeys, other apps, diagnostics, automatic profiles, level triggers or MIDI, with each one's measured cost), profiles (whole setups switched by hand, hotkey, macro button or the API, or on their own while an app runs or a device is plugged in; export, import and daily backups; switching without clicks), automation (hold buttons for push-to-talk, sequences with waits, buttons pressed by a level, changing an output's device, restarting the engine), MIDI controllers (learn a control; faders, knobs, encoders and buttons; lights and motor faders follow the mix) and integrations (other apps are asked about once; a Rust client library; what the macro pad and Aqua Glass need).** Phase 5 finished with VST3 plugin hosting; Phase 6 added multitrack recording, macro buttons, channel remapping, exclusive mode, surround buses, optional ASIO support, VBAN network audio, and a virtual ASIO prototype that showed it needs no kernel driver. A real engine runs today: device capture and playback, a mixer with strips and buses, effect chains with 20 built-in effects (including sidechain compression, ducking and noise suppression) and **VST3 plugins** (each in its own process, so a crashing plugin can't take the mix down), presets, multitrack recording, real meters, per-route latency compensation, per-app processing, submixes and mix-minus, **virtual audio cables** (USB/IP, no custom driver, Secure Boot stays on), a routing matrix and patchbay, and a local API. ASIO is an optional module (below). Early, unreleased software: no release yet (the installer can be built, below). See [FEATURES.md](FEATURES.md) for exact status and [ROADMAP.md](ROADMAP.md) for the plan.

## Phases

| Phase | What | Status |
|---|---|---|
| 1 | Core engine and UI foundation | ✅ Done |
| 2 | Routing and per-app processing | ✅ Done |
| 3 | Virtual audio cables (USB/IP) | ✅ Done (app trials continue) |
| 4 | Routing matrix and visual patchbay | ✅ Done |
| 5 | Advanced effects and VST3 | ✅ Done: chains, 20 built-in effects, sidechain and ducking, noise suppression, presets, live editors, latency compensation, VST3 hosting |
| 6 | Voicemeeter feature parity | ✅ Done: multitrack recording, macro buttons, channel remapping, WASAPI exclusive, surround buses, ASIO (optional module), VBAN, virtual ASIO (feasibility prototype) |
| 7 | Customisation and integrations (themes, profiles, MIDI, macro pad) | ✅ Done: appearance, interface modes, optional features, profiles, automation, MIDI, integrations (app access, client library, macro pad, Aqua Glass) |
| 8 | Optimisation, installer, release | 🟡 **In progress**, 7 of 8 steps: profiling, rendering and responsiveness, failure tests, stress and long running, the design review, the installer and uninstaller, and the user guide done; v0.1.1 published as a pre-release (0.1.0 before it); the acceptance tests with the user remain |

## What works now

- Input strips fed by any Windows recording device, with per-channel selection (e.g. mono from input 1 of a Scarlett), gain, phase invert, mono, balance, fader, mute, solo.
- An effect chain on every strip and bus (Inspector → Effects): add, reorder, duplicate, switch off, set wet/dry, or bypass the whole chain to compare. 20 built-in effects: parametric and graphic EQ, filter, noise gate, noise suppression (RNNoise for a microphone, or spectral for steady noise), expander, compressor, ducking, multi-band compressor, limiter, de-esser, auto gain, loudness normaliser, stereo width, phase/alignment, bass enhancer, exciter, delay, reverb and pitch shift. New strips start with gate → EQ → compressor, switched off. A compressor or ducking effect can be keyed by another strip or bus, e.g. music that ducks under the microphone. Effect and chain presets: 25 factory effect presets and 6 factory chains (e.g. "Voice: clean"), your own saved with the mix, imported and exported as files (Settings → Presets).
- **VST3 plugins** in any chain (Effects → "+ Add effect" → "VST3 plugin…"; the first time, it scans your plugin folders): each runs in its own process, so if one crashes or hangs the mix carries on and it's restarted. Its own window opens from the editor, its parameters are also sliders there, and its settings are saved with the mix.
- Output buses on any Windows playback device: fader, mute, an effect chain, and a safety limiter (on by default).
- **Multitrack recording** (Record page): any inputs and outputs, one sample-aligned WAV file per track.
- **Macro buttons** (Macros page): one press mutes, routes, sets levels, changes an output's device, bypasses effects, loads a chain, switches profile or starts recording, one after another with waits between if you like. Toggles light while their actions are in effect; hold buttons work as push-to-talk; a button can press itself while a level is over a threshold; global hotkeys work with the window closed.
- **MIDI controllers** (Settings → MIDI): pick what a fader, knob, encoder or button should do, press Learn and move it. Levels, pans, mutes and macro buttons; the controller's lights and motor faders follow the mix.
- **Surround outputs**: any output can be quad, 5.1 or 7.1, and each input picks its speakers (front, centre, subwoofer, rear...). Inputs and outputs can also use any channels of a multichannel device (Audio page), and an output can open its device in exclusive mode for lower latency.
- **Network audio (VBAN)**, off until you switch it on: receive and send streams on your local network (Voicemeeter, phones, other PCs).
- Any strip to any number of buses, each route with its own level.
- Several output devices at once, each drift-corrected against the main one.
- Peak, RMS, peak-hold and clip meters, plus compressor gain reduction and gate state.
- Each route can be delayed 0–500 ms to line up sources that arrive by different paths (Inspector → Routing).
- **Routing page:** every connection in one place, as a matrix (inputs × buses, buses × buses for submixes) or a patchbay (drag cables from inputs to buses, between buses, and from buses to outputs). Click a connection to set its level, delay, pre/post and channels. Feedback loops are refused with an explanation.
- **Virtual cables** (up to 8): each one appears in Windows as "Speakers (name)" for apps to play into and "Microphone (name)" for apps to record from ("Line (name)" for USB Audio 2.0 cables, which can also have 4, 6 or 8 channels and run at 44.1 to 192 kHz). Use one as a strip's input to hear and process apps (e.g. a game), or as a bus's output to feed apps (e.g. Discord's microphone). They need [usbip-win2](DRIVER.md), a Microsoft-signed driver; Tidepool's own part is user-mode code only.
- Tidepool keeps your default devices when a cable connects. Windows would switch them to the cable, and Tidepool switches them back once you allow it.
- Windows per-app volume and mute (Apps page).
- Other apps (a macro pad, Aqua Glass, scripts) are asked about once: full control, only their own channel, watch only, or blocked (Settings → Other apps). Rust apps can use the client library in `crates/client`; [API.md](API.md) has what the macro pad and Aqua Glass need.
- The audio engine runs as its own background process. Closing, minimising or crashing the window never interrupts audio, and the window restarts the engine if the engine dies.
- Settings are saved automatically, written crash-safely, with a last-known-good backup.

## Getting started

Install Tidepool with its setup (below), open it from the Start menu, and read the **[user guide](GUIDE.md)**: how inputs, outputs and routes work, step-by-step recipes (your microphone to Discord, EQ for one app, a stream mix for OBS, push-to-talk, recording), running in the background, uninstalling, and what Tidepool can't do yet ([limitations](GUIDE.md#limitations)). If something goes wrong: [TROUBLESHOOTING.md](TROUBLESHOOTING.md).

## Install

Download **tidepool-setup-0.1.1.exe** from the [Releases page](https://github.com/Cricket312/tidepool/releases) (0.1.1 is a pre-release; its notes give the file's SHA-256 and the known limitations) and run it. It installs Tidepool for the current user (`%LOCALAPPDATA%\Programs\Tidepool`, a Start menu shortcut, an entry in Settings → Apps) without administrator rights, and closes a running Tidepool first. Virtual cables need the usbip-win2 driver: the installer offers it, explains what installing it does, and runs its official installer only after checking that the download is exactly the reviewed release and signed by its publisher. The uninstaller (Settings → Apps) removes what was installed and puts back the default devices that were a Tidepool cable; your settings stay unless you choose to delete them, and recordings always stay. The programs aren't code-signed yet, so Windows SmartScreen may warn about a downloaded installer ("More info" → "Run anyway"). Details: [ARCHITECTURE.md](ARCHITECTURE.md#installer-and-uninstaller).

To build the setup yourself instead (it needs the tools listed under [Build](#build)):

```
powershell -ExecutionPolicy Bypass -File tools\package.ps1
```

This builds the release programs and `target\release\package\tidepool-setup-<version>.exe`, a single installer.

## For developers

### Build

Requirements: Windows 11 x64, Rust (stable, MSVC), Visual Studio 2022 Build Tools (C++ workload, Windows SDK).

```
cargo build --release
```

Outputs `target/release/tidepool.exe` (window), `target/release/tidepool-engine.exe` (engine), `target/release/tidepool-plugin.exe` (VST3 plugin host) and `target/release/tidepool-setup.exe` (the setup program, without the programs packed in; `tools\package.ps1` makes the installer).

### Run from the build

```
target\release\tidepool.exe
```

The window starts the engine if it isn't running. Settings live in `%APPDATA%\Tidepool`, the same folder an installed copy uses. For development, keep data inside the project instead:

```
target\release\tidepool.exe --data-dir "C:\dev\voicemeeter thing\.devdata"
```

Only one engine runs per Windows account, so exit an installed copy (tray → **Exit Tidepool**) before running one from the build, and the other way round. Using Tidepool (the window, the tray, everyday tasks) is in [GUIDE.md](GUIDE.md).

### Engine command line (testing and scripting)

```
tidepool-engine --list-devices              audio endpoints with IDs
tidepool-engine --list-sessions             apps currently using audio
tidepool-engine --probe-input [DEVICE_ID]   capture 2 s and report per-channel levels
tidepool-engine --monitor [SECONDS]         status and live meters of the running engine
tidepool-engine --stats [SECONDS]           average CPU / DSP load over a window
tidepool-engine --send JSON [JSON...]       send API requests, print replies
tidepool-engine --measure-latency OUT IN CH --yes
                                            round-trip latency through a loopback (plays quiet clicks)
tidepool-engine --measure-routes [--uac2]   one-way latency of every route, silently
tidepool-engine --play-into CABLE_ID SECONDS [DB] [CHANNEL]
                                            quiet tone into a Tidepool cable (refuses real devices)
tidepool-engine --record-from CABLE_ID SECONDS
                                            record a Tidepool cable; reports level and dropouts
```

### Developer flags for the window

`--dev-page N`, `--dev-select strip:ID|bus:ID`, `--dev-tab N` open a page or selection on launch (used for scripted screenshots). `--renderer femtovg` switches to GPU rendering.

### Repository layout

| Path | What it is |
|---|---|
| `crates/dsp` | Allocation-free DSP: the 20 built-in effects (EQ, dynamics, ducking, noise suppression, level, tone, colour, time-based), meters, drift and sinc resamplers |
| `crates/proto` | Shared mixer model + reducer, effect and chain presets (factory and the file format), IPC messages, named-pipe transport, which apps may do what |
| `crates/client` | `tidepool-client`: a Rust library for other apps (connect, requests, events, a mirror of the mix), with examples |
| `crates/rnnoise` | RNNoise noise suppression (BSD-3-Clause), from `nnnoiseless`, with FFTs planned up front for real-time use |
| `crates/engine` | Real-time engine: WASAPI streams, loopback taps, clock bridges, mixer, route delays, cable ports, control side |
| `crates/engined` | `tidepool-engine.exe`: background process, config, local API server, virtual cable manager, default-device guard |
| `crates/usbip` | USB/IP 1.1.1 server emulating USB Audio Class 1/2 devices (virtual cables); `tidepool-usbip-poc` test tool |
| `crates/plugipc` | What the engine and the plugin host share: the shared-memory audio channel and the control messages |
| `crates/plughost` | `tidepool-plugin.exe`: runs one VST3 plugin per process (scanning, processing, its window) |
| `crates/vst3test` | A small VST3 plugin for tests (gain, latency, a window, switches that crash or hang it) |
| `crates/asio` | Optional ASIO driver support (GPLv3, only with `--features asio`), with a built-in test driver |
| `crates/asio-virtual` | Prototype "Tidepool Virtual ASIO" driver DLL for DAWs (GPLv3, part of the ASIO module; not installed) |
| `crates/ui` | `tidepool.exe`: Slint interface (`ui/*.slint`) |
| `crates/setup` | `tidepool-setup.exe`: the installer and uninstaller |
| `tools/` | `measure.ps1` (resource measurement), `capture-window.ps1` (screenshot of one window), `package.ps1` (builds the installer) |

## Documentation

**For users:** [GUIDE](GUIDE.md) · [TROUBLESHOOTING](TROUBLESHOOTING.md) · [FEATURES](FEATURES.md) · [CHANGELOG](CHANGELOG.md) (release notes). **Technical:** [ARCHITECTURE](ARCHITECTURE.md) · [ROADMAP](ROADMAP.md) · [PERFORMANCE](PERFORMANCE.md) · [DRIVER](DRIVER.md) · [API](API.md) · [TESTING](TESTING.md) · [DESIGN](DESIGN.md)

## Licensing

Tidepool's own code: MIT OR Apache-2.0, at your option ([LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE)). The interface and the setup use [Slint](https://slint.dev) under its royalty-free licence, which requires attribution: the badge at the top of this page and on each release, and Slint's About panel in Settings → About and in the setup's **About** screen. Other dependencies: `windows` (MIT/Apache-2.0), `rtrb` (MIT/Apache-2.0), `serde`/`serde_json` (MIT/Apache-2.0), `realfft`/`rustfft` (MIT/Apache-2.0), `vst3` (VST3 bindings, MIT/Apache-2.0). VST is a registered trademark of Steinberg Media Technologies GmbH.

**Optional ASIO module:** `crates/asio` and `crates/asio-virtual` (the prototype virtual ASIO driver) are licensed under the GNU GPL version 3 only ([crates/asio/LICENSE](crates/asio/LICENSE)). Tidepool's programs don't include them by default; `cargo build --release -p tidepool-engined --features asio` includes it, and a build that does is distributed under the GPLv3 as a whole. It uses no Steinberg SDK files. ASIO is a trademark and software of Steinberg Media Technologies GmbH. `crates/rnnoise` is RNNoise (© Xiph.Org Foundation, Jean-Marc Valin, Mozilla, Mark Borgerding) in the Rust port `nnnoiseless` (© Joe Neeman), under the BSD 3-Clause licence: its notice is in `crates/rnnoise/LICENSE` and on Settings → About, and must ship with any binary release.
