# Project rules for Claude

## Folder lock
- Work only inside `C:\dev\voicemeeter thing`. Don't read, edit, search or run commands that touch the user's files anywhere else on the PC. If something outside seems necessary, ask first.
- Allowed exceptions: the session scratchpad for temp files; running installed dev tools from their normal locations (Rust/cargo/rustup, Visual Studio 2022 Build Tools, Windows SDK, later the WDK); Rust's download cache in `%USERPROFILE%\.cargo`.
- Ask before every install (winget, rustup components, VS components, drivers, VMs). Show the exact command first.
- Never install drivers, change system audio settings, or change boot/security settings (test signing, Secure Boot) without explicit permission.

## Project
An advanced, lightweight Windows audio mixer, routing engine and virtual audio device system (Rust core, C/C++ only where Windows requires it). The full spec is in `SPEC.md`. Read `ROADMAP.md` and `FEATURES.md` for current status before starting work, and keep those docs (plus ARCHITECTURE, PERFORMANCE, DRIVER, API, TESTING, TROUBLESHOOTING, DESIGN) up to date as work lands.

## Working on the code
- Run the app and engine with `--data-dir "C:\dev\voicemeeter thing\.devdata"` during development. Without it they write to `%APPDATA%\Tidepool`, which is outside the folder lock.
- Build: `cargo build --release`. Tests: `cargo test --workspace`. Rust isn't on PATH in fresh shells: prefix `$HOME/.cargo/bin` (bash) or `$env:USERPROFILE\.cargo\bin` (PowerShell).
- A running `tidepool-engine.exe` or `tidepool.exe` locks its binary. Stop the engine with `tidepool-engine --send '{"op":"shutdown"}'` before rebuilding.
- Verify UI changes with `tools/capture-window.ps1` (captures only Tidepool's window) plus the `--dev-page` (0 Mixer, 1 Routing, 2 Apps, 3 Audio, 4 Diagnostics, 5 Settings, 6 Record) / `--dev-select` / `--dev-tab` / `--dev-menu` / `--dev-connection KIND:FROM:TO` / `--dev-patchbay` / `--dev-demo-mix SxB` (generated mix: ignores the engine's config and never sends it commands; its own changes apply only on screen, so it is safe to click; its first input, strip 5, has an 8-effect chain, the second, strip 9, ducks under it, the third has noise suppression (with 6x3 the inputs are strips 5, 9, 19, 23, 27, 31 and the outputs buses 1, 3, 17), two presets are saved, and the first input and A1 are record tracks) / `--dev-fx N` (with `--dev-select`: open the chain's Nth effect, from 0) flags. A second window from `target/diag` can be captured by `-ProcessId`; never click in it, since it edits the user's real routing. Never send synthetic input to the user's desktop; posting messages to Tidepool's own windows (e.g. the tray window) is fine. A `--dev-demo-mix` window (or one started with `--no-engine`) never starts the engine; any other window started while no engine runs starts one with its `--data-dir`, so check for a running engine first. Give a demo window its own `--data-dir` (a scratchpad folder) when testing window preferences, so the user's `ui.json` isn't changed. `--page N` opens a page (as `--dev-page`; 7 is Macros). If Settings → Features → Other apps is off, the engine turns away every client but `tidepool.exe` from its own folder, including `tidepool-engine --send/--monitor/--stats` and pipe scripts.
- Never run `--measure-latency` or anything else audible without asking the user first.
- Measure with `tools/measure.ps1` (needs `-ExecutionPolicy Bypass`, which applies to that run only). Report cycle-based CPU, not tick-based.
- Audio-thread code must not allocate, lock, log or do I/O (see ARCHITECTURE.md).
- Never route a microphone to speakers or play audible test tones without asking. Test routing on a bus with no device (silent).
- Virtual cables live in the engine (USB/IP server on 127.0.0.1:3240, `CableManager`). The dev config (`.devdata`) has "Tidepool Game" (id 5) and "Tidepool Chat" (id 6). Stopping the engine with `--send '{"op":"shutdown"}'` detaches them. If the engine is killed, cables disappear when the TCP connection drops; `"C:\Program Files\USBip\usbip.exe" port` shows leftovers and `detach --all` clears them.
- **Windows makes a cable the default device on its first attach.** The user granted Tidepool permission to switch defaults back (`defaults_permission: granted` in `.devdata`). Never grant it on the user's behalf, and never use `--set-default` without their explicit OK.
- Silent test helpers (refuse non-Tidepool endpoints, open the cable at its own rate and channel count): `--play-into <cable speaker id> SECONDS [DB] [CHANNEL]` and `--record-from <cable mic id> SECONDS` (dropout counter, per-channel levels). `--measure-routes [--uac2]` measures every route silently, with clicks into cables only and −60 dBFS toward apps. `--measure-latency` between two *cable* endpoints is silent too.
- During stability runs, don't compile or run other heavy jobs unless that's the planned stress phase: it skews the results.
- usbip-win2 0.9.8.1 is installed (user-approved; restore point "Before usbip-win2 (Tidepool)" exists).
- Done with the user (2026-11-27): mic check, Firefox → Tidepool Game, Discord ← Tidepool Chat, sleep/wake. Still open: OBS, games and Aqua Glass through cables. The user set Firefox's output to "Speakers (Tidepool Game)" and Discord's input to "Microphone (Tidepool Chat)"; remind them to change these back if the cables are removed. The Scarlett speaker-rate change is **not** needed (they listen on the onboard headphones).

## VM for driver testing
When work reaches the point of testing the virtual audio driver, tell the user to get ready to install a VM (the PC runs Windows 11 Home, so no Hyper-V or Windows Sandbox). Don't install one yourself.
