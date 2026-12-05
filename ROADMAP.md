# Roadmap

Status key: ✅ done · 🟡 partly done · ⬜ not started · ⛔ blocked

All features in SPEC.md stay on this roadmap, including:
- Voicemeeter Potato feature parity;
- a Patchd-quality interface and extensive customisation;
- independent per-app effects, VST3 hosting and advanced routing;
- recording, network audio (VBAN) and hardware integration (MIDI, ESP32 macro pad, Aqua Glass).

None was dropped because of USB/IP latency. Each route instead uses the fastest transport that works (DRIVER.md, "Hybrid transport"). What the current architecture can't do is listed in DRIVER.md, "What the current architecture can't do".

## Phase 1: Core engine and UI foundation (done, 2026-11-27; optional polish left)

| Item | Status | Notes |
|---|---|---|
| Project architecture | ✅ | 6 crates; see ARCHITECTURE.md |
| Driver feasibility and signing research | ✅ | DRIVER.md |
| Enumerate devices | ✅ | `--list-devices`, Audio page |
| Enumerate app sessions | ✅ | Apps page with Windows per-app volume and mute |
| Microphone capture | ✅ | Event-driven WASAPI, per-channel selection. Verified with the user speaking (peaks −17 to −22 dBFS) |
| Physical playback | ✅ | Main clock device plus drift-corrected secondary devices; Standard or Low output queue |
| Mixer channels: volume, gain, mute, solo, balance, meters | ✅ | Verified live with a test tone |
| EQ, compressor, noise gate | ✅ | Verified live and by unit tests |
| UI framework selected and validated | ✅ | Slint, software renderer (measured) |
| Design system | ✅ | `ui/theme.slint`, DESIGN.md |
| Polished native mixer | ✅ | Mixer, inspector (EQ, Dynamics, Routing), Apps, Audio, Diagnostics, Settings; per-channel menu; double-click rename. Drag-to-reorder still to come (menu Move left/right works) |
| UI separated from audio | ✅ | Separate processes; UI-kill test passed |
| System tray + background mode | ✅ | Open mixer, mute outputs, mute mics, restart audio, start with Windows (opt-in), exit |
| Benchmarks: CPU, RAM, GPU, latency | ✅ | One-way latency of every route measured silently on the user's headphones and Scarlett microphone (`--measure-routes`, PERFORMANCE.md) |

Remaining Phase 1 work:
1. Done: microphone verified with the user speaking (2026-11-27).
2. Optional polish: drag-to-reorder strips, light-theme review.

## Phase 2: Routing and application processing (done, 2026-11-28)

All five steps are built and tested (TESTING.md). Sidechain and surround routing come with Phases 5 and 6.

| Item | Status | Notes |
|---|---|---|
| Audio routing graph | 🟡 | Strips → buses (level, delay, pre/post-fader, channel mode: stereo, mono, left, right, swap), buses → buses (submixes, processed in dependency order), mix-minus buses, per-bus output delay and mono. **Feedback loops are refused**, including loops through Windows via the virtual cables. Unit-tested and verified live (TESTING.md). Still to come: sidechain (Phase 5), surround (Phase 6) |
| Independent application processing | ✅ | Per-app strips (process loopback of the app and its children, wherever it plays; tracked across app restarts; verified live), or an app with its own cable (faster: 20 ms vs 55 ms) |
| Multiple physical outputs | ✅ | Secondary devices drift-corrected (Phase 1) |
| Independent submixes, mix-minus | ✅ | Bus → bus sends; mix-minus = every strip except the excluded ones, including strips added later. Verified live |
| Clock synchronisation | ✅ | Clock bridges for physical devices and cables |
| Sample-rate conversion | ✅ | Our own 64-tap sinc resampler in the clock bridges: virtual cables (48 kHz) work at any engine rate (44.1, 48, 96 kHz tested; error below −70 dB, 0.67 ms, 0.2 % of a core). Physical devices at another rate still use Windows' converter, which is good quality; ours can replace it later if needed |
| Persistent configurations | ✅ | Atomic save + backup |
| Background engine | ✅ | Tray, autostart opt-in |
| Prevent duplicate application playback | ✅ | An app plays into a cable (silent sink) and Tidepool processes it, either per cable or per app. Tidepool can move an app to a cable itself ("Plays to" on the Apps page, with permission; verified by the user with Firefox). Muting the app instead doesn't work: Windows applies the mute before the loopback (measured) |
| Identify features that need virtual endpoints | ✅ | DRIVER.md: anything that feeds apps (Discord/OBS mic), per-app processing without duplicates |
| Partial stream rebuilds | ✅ | Unchanged streams keep running; the new mixer is swapped in on the audio thread between blocks. Verified live: 0 ms of dropouts on a running stream while strips and buses were added and removed. Only engine-setting or clock-device changes restart everything |

## Phase 3: Virtual audio devices via USB/IP (done, 2026-11-28; app trials with the user continue)

Decided 2026-11-26 (user): adopt USB/IP with a hybrid architecture, i.e. the fastest transport per route, UAC1 by default and UAC2 optional. No custom kernel driver. See DRIVER.md.

Everything is built and verified. Still open, and needing the user: trying OBS, a game and Aqua Glass through the cables (Firefox and Discord already work).

| Step | Status |
|---|---|
| Research usbip-win2 and Virtual-Cables; record findings | ✅ |
| Verify and install usbip-win2 with permission (hash, signature, Defender, restore point) | ✅ |
| Signed driver loads with Secure Boot + HVCI | ✅ |
| USB/IP server + UAC1 and UAC2 devices in Rust | ✅ 14 tests; runtime export/unexport |
| Cables in the engine: strips (apps → Tidepool), buses (Tidepool → apps) | ✅ Verified live: tone through game cable → mixer → chat cable, 0 dropouts |
| Hybrid playback tap (endpoint loopback + keep-alive) | ✅ 20 ms vs 34 ms via USB |
| Attach/detach management, retries, endpoint discovery | ✅ `CableManager` |
| Keep the user's default devices (on by default, asks permission first) | ✅ Verified live: asked, user allowed, all four defaults restored |
| Loop protection (Tidepool never follows a default onto its own cable) | ✅ Verified live |
| Per-route latency compensation | ✅ 0–500 ms; 100 ms set → +100.0 ms measured |
| One-way latency: game audio, mic monitoring, Discord routing | ✅ PERFORMANCE.md |
| 30-minute stability run | ✅ 0 dropouts in normal operation. Under full-CPU stress the Windows USB/IP path stalled (zero-copy); low-latency receive mode (now the default) cut that to 9 ms |
| Sleep/wake with cables attached | ✅ Recovered by itself within 2 s; cables stayed attached |
| Discord, OBS, game and music app compatibility | 🟡 Firefox (playing into a cable) and Discord (recording from one) verified by the user; OBS, games and Aqua Glass still to try |
| Cable management UI | ✅ Audio page: add, rename, model, tap, remove; permission banner |
| Multichannel / high-rate cables (UAC2) | ✅ 2, 4, 6 or 8 channels at 44.1–192 kHz (125 µs packets when 1 ms would exceed 1024 bytes); strips pick a channel pair, buses fill one pair each; Audio page rate and channel menus. Verified on Windows with a temporary 7.1 / 96 kHz cable: every channel reaches apps and Tidepool, exact levels, 0 dropouts in 20 s (TESTING.md) |
| Plan B (signed WaveRT driver, VM) | Kept, not active |

## Phase 4: Routing matrix and visual patchbay (done, 2026-11-29)

A **Routing** page (sidebar, after Mixer) with two views over the same `MixerConfig` and reducer as the mixer's bus buttons and the inspector: no separate routing systems.

| Item | Status | Notes |
|---|---|---|
| Routing matrix | ✅ | Inputs × buses and buses × buses (submixes). Click to connect, double-click to remove. Bus names stay on top and input names on the left while the cells scroll. Keyboard: arrows move, Enter or Space connects or selects, Delete removes, Escape closes the editor. Cells show level, pre-fader, delay and channel mode; mix-minus columns show automatic sends ("auto") and excluded inputs. Cells that would make a feedback loop are marked and explain why |
| Visual patchbay | ✅ | Inputs → bus columns (a submix sits left of the bus it feeds, so every cable runs left to right) → outputs. Drag a box to move it (saved with the window's preferences, not the mix; "Reset layout" restores the automatic one). Drag from a port to connect an input to a bus or a bus to a bus, or drag a bus to an output to choose where it plays. Click a cable to edit it, double-click to remove it. Automatic mix-minus sends are drawn faint |
| Independent connection volumes | ✅ | One editor for the selected connection, shared by both views: level, delay, pre/post-fader, channel mode (routes); level (sends) |
| Submixes and aux sends; advanced channel routing | ✅ | Built in Phase 2 (sends, pre/post, stereo/mono/left/right/swap, mix-minus); now editable from both views |
| Synchronisation delays | ✅ | Per-route delay (0–500 ms) and per-bus output delay (Phase 2) |
| Expand mixer capacity | ✅ | Explicit limits: 128 input strips, 64 buses (the engine's maximum), refused with a clear message. DSP with every effect on: 32 × 16 uses 4.3 % of one core; 128 × 64 uses 17.4 % |
| Patchbay rendering performance | ✅ | Measured with generated mixes (display-only `--dev-demo-mix`). Idle with the page open: 0.16–0.31 % of one core at any size. Scrolling the patchbay: 10 % of one core for 16 × 8, 40 % for a 48 × 24 stress mix (was 96 % before each cable got its own drawing box); the matrix: 2.7 % at 48 × 24. Rebuilds only on config or device changes (status updates used to trigger them: 7 % idle). Pre-rendering the cable layer could cut the scrolling cost further (Phase 8) |
| Polish | ✅ | Hand-placed patchbay boxes, fixed matrix headers, keyboard control of the matrix: all tested live in a second window (moves and keys only; nothing that changes routing) |

## Phase 5: Advanced effects and VST3 (done, 2026-11-29 to 2026-12-03)

Order (the spec puts stable built-in effects before plugin hosting):

| Step | Status | Notes |
|---|---|---|
| 1. Effect chains | ✅ | Every strip and bus has an ordered chain: add, remove, move, duplicate, on/off, wet/dry per effect, bypass for the whole chain (compare processed and unprocessed). Parameters addressed by key, with ranges, for generic editors, the API, and later MIDI/automation. Old configs become chains with their settings (checked on a copy of the user's config before first use). On the audio thread a structural change swaps in a new chain that adopts the kept effects with their state; disabled effects cost nothing; the chain itself adds no measurable cost. Inspector Effects tab with a generic editor |
| 2. Remaining built-in effects | ✅ | 18 effect types: parametric and graphic (10-band) EQ, filter (high/low/band-pass, notch; 12 or 24 dB/octave), noise gate, expander, compressor, 3-band compressor, lookahead limiter, de-esser, auto gain, loudness normaliser (LUFS), stereo width, phase/alignment, bass enhancer, exciter, delay (ping-pong), reverb, pitch shift. Each one is tested for what it should do, and every type runs stably at 44.1/48/96 kHz with its parameters at minimum, default and maximum. The most expensive (3-band compressor) uses 0.33 % of one core. The limiter, pitch shift and phase delay add latency; it is reported but not yet compensated (step 6) |
| 3. Sidechain compression, automatic ducking | ✅ | A compressor can be keyed by another strip or bus (sidechain). A new Ducking effect turns its strip down by a set amount while its key is active, with a hold that bridges the pauses between words (e.g. music under the microphone). The key is picked in the effect's editor and taken after the key strip's effects and mute, before its fader. Strips used as keys are processed first, so strip-to-strip ducking reacts in the same block; a key from an output bus follows one block (a few ms) later. Keys carry only level, never audio, so they can't make feedback loops. Cost: ducking 0.015 % of one core, a keyed compressor 0.13 % |
| 4. Noise suppression | ✅ | A Noise suppression effect with two types. **Voice**: RNNoise (Xiph.Org's neural network, the one OBS offers), for a microphone: it removes keyboard, fan and room noise between and under words. It runs at 48 kHz on the mono mix and adds 10 ms plus buffering (15 ms at a 5 ms period, 10 ms at 10 ms, at most 20 ms). Its Rust port (`nnnoiseless`) is included in the project as `crates/rnnoise` with its FFTs planned up front: as published it plans and allocates on first use on the audio thread. The output is bit-identical to the original. **Steady noise**: Tidepool's own spectral suppressor for hiss, hum and fans, in stereo at any rate (and what Voice falls back to away from 48 kHz). "Most reduction" limits the cut. Cost: Voice 0.4 % of one core, Steady 0.09 % |
| 5. Presets | ✅ | Effect presets (one effect's settings) and chain presets (a whole chain), from the Effects tab: "Load a preset…"/"Save preset…" on the selected effect, "Load a chain preset…"/"Save chain…" for the chain; replacing a chain asks first. 25 factory effect presets and 6 factory chains (Voice: clean, broadcast, noisy room; Duck under the microphone; Even out loudness; Night mode). The user's presets are saved in the config, so they reach every client and the API. Keys are kept by strip name, so "Duck under the microphone" connects to whichever strip is called Microphone. Settings → Presets lists, deletes, imports and exports them (JSON, Windows' own file dialogs). Imports are checked and clamped; a refused command changes nothing |
| 6. Polished interactive editors, latency compensation | ✅ | The effect editor shows live readings from the engine: a gain-reduction meter for every dynamics effect, the detector level, the gate open/closed and "voice heard" lamps, the gain auto gain and loudness apply. Compressor, expander, gate and limiter get their transfer curve with the live level on it; every EQ and filter gets its frequency response. Chain rows reorder by dragging. Latency: a partial Mix on an effect that delays (limiter, pitch shift, phase, noise suppression) now blends with the unprocessed signal delayed just as much, so it no longer sounds hollow (comb filtering); the chain shows how much delay it adds; and a bus can "keep inputs in sync" (routes from faster inputs wait for the slowest, from the delays measured live). Found and fixed: Slint paths keep a 1:1 aspect by default, so the Equalizer tab's curve was squeezed into a square in the middle of its graph |
| 7. VST3 hosting | ✅ | VST3 effects in any chain ("+ Add effect" → "VST3 plugin…"). Each plugin runs in a process of its own (`tidepool-plugin`), so a plugin that crashes or hangs takes only that process with it: the effect passes audio through, is restarted up to three times a minute, then waits for "Restart". Audio goes through shared memory: the audio thread hands each block over and takes back the block processed a fixed time earlier (two engine periods plus 64 frames: 11 ms at a 5 ms period), so it never waits; the delay is reported to latency compensation, and while a plugin isn't running or is late its input comes out delayed by the same amount, so timing never jumps. Scanning (standard VST3 folders plus your own) loads each file in a separate process too, with a time limit; files that fail are listed with the reason. The plugin's state is saved with the mix (a second after an edit) and restored on start and after a crash. Its own window opens from the editor; its parameters (up to 128) also appear as sliders. Tested with a test plugin built in the project (gain, latency, and switches that crash or hang it on purpose); no VST3 plugins are installed on the dev machine yet |

## Phase 6: Voicemeeter feature parity (done, 2026-11-30 to 2026-12-03)

Order: things that need nothing from outside first; ASIO (Steinberg's SDK licence) and VBAN (Tidepool's first network use) wait for the user's decisions.

| Step | Status | Notes |
|---|---|---|
| 1. Multitrack recording | ✅ | Record page: any strips and buses as tracks, one stereo WAV per track (24-bit or 32-bit float) in a new dated folder (default Music\Tidepool Recordings), all sample-aligned. Strips are taken after their effects and mute, before the fader; buses as heard. Survives mixer rebuilds (adding or removing strips mid-recording) and full engine restarts at the same sample rate (a short gap; a changed rate ends it). Headers rewritten every second so a crash leaves playable files; split before WAV's 4 GB limit; stops when the disk is nearly full. "REC" chip in the top bar; `start_recording`/`stop_recording` in the API |
| 2. Macro buttons | ✅ | Macros page: buttons that run several actions at once (mute or unmute inputs and outputs, connect or disconnect routes, set levels, bypass effects, load a chain preset, start or stop recording; through the API, any mixer command). A toggle button stays lit while its actions are in effect, also when they were made elsewhere (mute the microphone on its strip and "Mute mic" lights), and pressing it again undoes them. Global hotkeys (registered by the engine, so they work with the window closed); a key that's typed needs Ctrl, Alt or Win, and a combination another app already has is reported on the button. `run_macro` in the API for the ESP32 macro pad (Phase 7) |
| 3. Channel remapping | ✅ | Inputs: a channel, a pair, two mixed to mono, or any channels summed into left and right ("Custom…": a grid of L/R switches per device channel). Outputs on devices with more than two channels: any pair, or left and right to any channels; buses can share a device on different channels. Also fixed: a multichannel device whose own rate differs from the engine's was opened as stereo (Windows' conversion), so its channels 3 and up couldn't be used; it now keeps all its channels. And device errors now read in plain words on the Audio page instead of a bare code |
| 4. WASAPI exclusive mode for outputs | ✅ | "Exclusive" per output bus (Audio page; `set_bus_exclusive`). The engine asks the device which format it takes exclusively at the engine rate (float32, then 32-, 24-in-32-, 24- and 16-bit; all its channels, then stereo), opens it event-driven at its shortest period (at least 3 ms, realigned if the driver wants), and converts samples on the way out; the main output can be exclusive too. The status shows "exclusive, 24-bit". `tidepool-engine --probe-exclusive` answers the same question without opening anything: on the dev machine the headphones take 32-bit and the Scarlett 24-bit at 44.1, 48 and 96 kHz, shortest periods 2.67 and 3 ms. Also fixed: the message for "exclusive mode isn't allowed for this device" said the audio service wasn't running. **Not yet run on a real device: that takes the device away from other apps, so it waits for the user's OK** |
| 5. Multichannel and surround buses | ✅ | A bus can be stereo, quad, 5.1 or 7.1 (Inspector → Routing → Channels; `set_bus_layout`). Each route into a surround bus picks its speakers: front, centre, subwoofer (LFE), rear, side, front and rear, or all around (`set_route_position`), sharing the power between them; a mono source sent to the centre arrives at its own level. Fader, mute, limiter (one per channel pair), output delay and the final clamp cover every channel. Sends between buses of different layouts convert (same speakers straight across; a stereo bus gets the ITU-style downmix; speakers the destination lacks fold into its front). Meters, sidechain keys and recordings of a surround bus use its stereo downmix. Output: the main device gets every channel in Windows' speaker order (folded to stereo if it has fewer channels); a secondary device or a cable gets one stereo bridge per channel pair, all fed and read alike so they stay sample-aligned, and a cable needs enough channels from the chosen first one. Effects (stereo) don't run on surround buses, and the Effects tab says so. The mixer's stereo path is unchanged (the full-size benchmark still passes). Not yet heard on surround speakers: the dev machine has none |
| 6. ASIO for physical devices | ✅ | An optional module (`crates/asio`, GPLv3, the user's choice): only in builds made with `--features asio`, so default builds stay MIT/Apache. It talks to ASIO drivers through their published COM interface (no SDK files): lists the installed drivers, loads one, sets its rate and buffer size, creates double buffers for its channels and starts it. The chosen driver becomes the engine's clock: at each buffer switch the callback only signals an event, and the clock thread converts the inputs (16-, 24-, 32-bit, 18/20/24 in 32, float, double), runs the mixer for that buffer and writes the outputs before the next switch, with no buffering between the driver and the mixer. Strips can take its inputs and buses play into its outputs (pairs, sums, any channels); Windows devices run beside it through the usual drift-corrected bridges. Audio page: "ASIO driver" and its buffer size; builds without the module say so. Tested with a built-in test driver ("Tidepool Test ASIO") through the whole engine: every sample came back exactly. **Not yet run with the Scarlett's Focusrite driver: ASIO takes the device over, so that waits for the user's OK** |
| 7. Network audio, VBAN | ✅ | VBAN (VB-Audio's open protocol, which Voicemeeter and many apps speak), as the user decided: off unless switched on (Audio page), local network only. Incoming streams (name, sender address, port; 6980 by default) become strip sources; outgoing streams (name, destination, port, 16-bit, 24-bit or float) are bus outputs. Only private, link-local or loopback IPv4 addresses are accepted, and packets from anyone but a stream's sender are dropped; a port whose streams all come from this PC listens on the loopback address only. Received audio goes through the usual drift-corrected bridge; a bus feeds a ring that a sender thread turns into packets (as many frames as fit, ≤ 256). Statuses: receiving, waiting, nothing for N s, a sender at another rate (named), lost packets from the frame counter. A loopback stream heard by a strip that reaches the bus sending it is refused as a feedback loop. Tested on the loopback address only (nothing sent to the network): a tone through a bus, out as VBAN, back in, at its exact level. Not yet tried with another device or Voicemeeter on the network |
| 8. Virtual ASIO / inserts | ✅ (feasibility) | Feasible without a kernel driver: an ASIO driver is a user-mode COM DLL that the DAW loads, so none of Plan B (signing, test mode) is needed. Proved with a prototype driver DLL, "Tidepool Virtual ASIO" (`crates/asio-virtual`, GPLv3): a host loaded the built DLL, created the driver through its class factory and ran it at Tidepool's clock through shared memory; every sample came back exactly one buffer later. Still to do for a usable version (DRIVER.md): the engine side (a strip source and bus output), registration by an installer (admin rights, not done here), a 32-bit build for 32-bit DAWs, inserts, several DAWs at once |


## Phase 7: Customisation and integrations (started 2026-12-03)

Order: the interface first (nothing outside Tidepool), then what the engine runs, then integrations with other software and hardware.

| Step | Status | Notes |
|---|---|---|
| 1. Appearance | ✅ | Settings → Appearance: theme (dark, light, or match Windows, following it when it changes), accent (six swatches, Windows' accent colour, or any #rrggbb, adjusted just enough to stay readable on the theme, with dark or white text on it, whichever reads better), text size, density, corner rounding, font (Windows' own fonts, only those installed), animations, meter refresh rate: all apply at once, from one set of design tokens. Interface scale (80–150 % on top of Windows' scaling) applies when the window opens; "Reopen window" does it without touching audio (the engine is a separate process). Light theme reviewed and fixed: warning, error and OK colours get darker shades that read on white. Also: a demo window (`--dev-demo-mix`, or `--no-engine`) never starts the engine |
| 2. Interface modes and layouts | ✅ | A mode menu in the top bar (also Settings → Interface): standard; compact (narrow strips with fader, meter and mute only, no sidebar or inspector); vertical (inputs and outputs as rows for a portrait window, the inspector under them with a height of its own); minimal (chosen faders and mutes in a small window exactly as tall as its rows, with no meters requested from the engine). Performance mode: no animations, meters or meter stream. Strip widths (narrow, normal, wide), sidebar labels on or off, which pages the sidebar shows (the mixer and Settings always stay), which channels compact and minimal modes show. Drag a strip or bus by its name to reorder it (in standard and vertical modes; a marker shows where it lands). The inspector is resized by its edge. Each mode keeps its own window size and place. All saved in ui.json; switching never touches audio. A demo window now applies its own changes on screen, so these can be tested by clicking it
| 3. Optional features | ✅ | Settings → Features: VST3 plugins, network audio, recording, macro hotkeys, other apps (the local API) and diagnostics, each with a switch and what it costs now, measured by the engine from that part's own threads and processes (CPU since the last look, threads, plugin processes and their memory, what's running). What's off doesn't start: no plugin processes (plugin effects pass audio through) and no scanning; recording can't start (and can't be switched off mid-recording); no hotkeys are registered; other apps are turned away at the pipe, recognised by their program file, and those connected are disconnected; no statistics are gathered. The Record and Diagnostics pages leave the sidebar while theirs is off. Saved in the engine's config, so profiles (step 4) will carry it. MIDI and automatic profiles get their switches when they're built (steps 4 and 6) |
| 4. Profiles | ✅ | Settings → Profiles and a menu in the top bar. A profile is a whole setup: inputs, outputs, routing, effects, devices, macro buttons, recording, network audio, optional features and the window's layout (mode, sidebar, inspector, channels shown, window places, patchbay). Cables, permissions, presets and plugin folders are shared by all profiles. The active profile follows every change. Switch by hand (the card or the top bar), with a profile's own hotkey, with a macro button ("Switch to a profile") or through the API (`load_profile`); or on their own while an app runs or a device is plugged in, going back to the profile before when that ends unless the user switched meanwhile (a new switch in Settings → Features: Automatic profiles). Export and import (an imported profile gets new ids where this PC's cables or presets use them, and finds this PC's cables by name). Backups of every profile and the setup: one a day, one before a profile is deleted or a backup restored, and by hand; the newest 20 are kept. Switching fades the output to silence (15 ms), swaps the mixer and fades it back in, also when the new profile needs other streams or another sample rate. Refused while recording (automatic switches wait for the recording to end) |
| 5. Automation | ✅ | Macro buttons have a kind: push, toggle or hold. A hold button runs its actions while held down and their opposites when let go (push-to-talk); it can be held with the mouse, its hotkey, a level or an app (`press_macro`), and it's let go when the last of them lets go or that app disconnects. Sequences: a "Wait" action (100 ms to 10 minutes in the editor) between actions; pressing the button again while it waits stops the rest. Level triggers: a button presses itself while an input's or output's level is over a threshold, and is let go once the level has stayed under it for a chosen time; the editor shows the level live against the threshold; a new switch in Settings → Features: Level triggers. New actions: change an output's device (a toggle or hold button goes back to the device the output had) and restart the audio engine; switching profile came with step 4. The opposites of a toggle or hold button keep the waits between them |
| 6. MIDI | ⬜ | MIDI controllers: learn a control, faders, knobs and encoders (relative), buttons for mutes and macros, LED feedback |
| 7. Integrations | ⬜ | Local API access control (apps are approved once, and can be limited to their own channel), a Rust client library, the ESP32 macro pad's needs (names, states, meters, profile switching) and Aqua Glass controlling its own channel; documented in API.md |

## Phase 8: Optimisation, installer, release (not started)
- CPU, RAM and GPU profiling.
- Patchbay: pre-render the cable layer so scrolling a very large mix costs less (now 10 % of one core for 16 × 8, 40 % for 48 × 24 while scrolling).
- Stress tests and prolonged operation.
- Device reconnection and sleep/wake.
- Plugin failure and UI crash tests.
- Safe installer and uninstaller. It includes usbip-win2 only with consent and after signature verification, the same way it was installed here.
- User documentation.
