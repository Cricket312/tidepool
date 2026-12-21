# Features and status

Status values: Not started · In development · Experimental · Implemented · Tested · Production-ready · Blocked.
"Tested" means unit tests plus a live check on the dev machine (details in TESTING.md).

## Engine
| Feature | Status | Notes |
|---|---|---|
| WASAPI shared mode, event-driven, float32 | Tested | |
| Low-latency periods (IAudioClient3, ~5 ms) | Tested | Headphones 240 frames; Scarlett input 336 frames |
| Format conversion through Windows (rate/channels) | Implemented | Used for the 44.1 kHz Scarlett output |
| MMCSS "Pro Audio" scheduling | Implemented | |
| Multiple simultaneous output devices with drift correction | Implemented | Bridge simulated at ±100 ppm; not yet run on two real devices at once |
| Input channel selection | Tested | Audio page: auto, one channel, a pair, two channels mixed to mono, or "Custom…": any channels summed into left and right (a grid of L/R switches per device channel). Unit-tested mapping; the grid checked on screen |
| Output channel selection | Tested | Audio page, for devices with more than two channels: which pair a bus plays into (e.g. an interface's second headphone output on 3/4), or "Custom…": left and right to any channels (both to one channel gives the mono mix). Several buses can share one device on different channels. Unit-tested mapping |
| All of a device's channels when Windows converts its rate | Implemented | A multichannel device whose own rate differs from the engine's now opens with all its channels (it used to be cut to stereo, so channels 3 and up couldn't be picked) |
| Device plug/unplug and default-change recovery | Tested | A missing device is tried 3 more times, 2 s apart, then again when Windows reports a device change; the engine keeps running meanwhile (on a timer if it was the clock), and never falls back to another device. Tested by unplugging the microphone's USB device (back 0.55 s after it was plugged in; nothing else interrupted) and with a device id that isn't there. Sleep and wake: nothing failed; sound and the microphone fine afterwards |
| Crash-safe config with backup | Tested | A change is saved at once if nothing was saved in the last second, otherwise a second after the last save, and on shutdown; each save is flushed to disk, then replaces the file, and the one before becomes the backup. An unreadable file is kept aside, never overwritten; the backup (or a new mix) is loaded, and the window says so once. Tested by ending the engine 0.2 s after a change and by cutting the file in half |
| Engine restart without losing settings | Tested | `restart_audio` request and watchdog restart. A window that stops reading (frozen or busy) is sent the whole state again when it can take it; audio carries on meanwhile |
| Test tone source | Tested | Diagnostic input |
| Round-trip latency tool | Tested | `--measure-latency OUT IN CH --yes`. Plays quiet clicks, so it isn't run on real devices without the user's OK; it's silent cable to cable |
| One-way route latency tool (silent) | Tested | `--measure-routes [--uac2]`: headphones, microphone and every cable path (PERFORMANCE.md) |
| Output latency: Low (default) / Standard queue | Tested | Low = 1 period + 2 ms queued: headphones 16.0 → 11.0 ms. 0 output glitches in the 30-minute stability run, including full-CPU stress (TESTING.md) |
| WASAPI exclusive mode for outputs | Implemented | Audio page: "Exclusive" on a bus that plays into a device. Tidepool then has the device alone (other apps can't play through it meanwhile) at its shortest period (about 3 ms on the dev machine's devices) in the first format it accepts at the engine rate (float, 32-, 24- or 16-bit). Format negotiation tested against the real devices with queries only (`tidepool-engine --probe-exclusive`); not yet run on a device, which waits for the user's OK |
| ASIO | Implemented (optional module) | Only in builds made with `--features asio` (the module is GPLv3, so such a build is GPLv3). Audio page → ASIO driver: the driver runs the engine (lowest latency, its buffer size to choose), strips and outputs can use its channels. Tested with a built-in test driver through the whole engine; not yet with a real interface |
| Per-app strips | Tested | Strip source "App": process loopback of one app and its children, wherever it plays, tracked across app restarts (verified live). 55 ms in; Tidepool refuses to capture itself. Apps page → + Strip |
| App device choice ("Plays to") | Tested | Apps page dropdown, through Windows' own per-app device setting, with permission. Verified by the user with Firefox |
| Virtual cables (USB/IP + Windows USB Audio driver) | Tested | Up to 8 cables, UAC1 (default) or UAC2. Each is "Speakers (name)" + "Microphone (name)" in Windows ("Line (name)" for UAC2). Strips hear apps through the endpoint-loopback tap (20 ms) or the USB stream (34 ms); buses feed apps through USB/IP (39 ms). Verified live, including 0 dropouts through game cable → mixer → chat cable. Secure Boot + HVCI on. A cable detached outside Tidepool is attached again 2 s later (tested on the user's Music cable with `usbip detach`: its input back 3.3 s after). See DRIVER.md |
| Multichannel and high-rate cables (UAC2) | Tested | 2, 4, 6 or 8 channels (stereo, quad, 5.1, 7.1) at 44.1–192 kHz; Audio page rate and channel menus on UAC2 cables. Strip sources and bus outputs list each channel pair ("Cable · Tracks · ch 3-4"), so one 8-channel cable can carry four separate stereo mixes (e.g. tracks for a recorder). Windows shows them as "Speakers (name 8ch 96k)" and "Line (name 8ch 96k)" (48 kHz stereo keeps the plain name). Verified live on Windows: 7.1 at 96 kHz, every channel exact, 0 dropouts |
| Keep my default devices | Tested | On by default. Asks permission once, then switches Windows' defaults back right after a cable attaches (never later). Verified live with the user's Allow |
| Loop protection | Tested | Tidepool never follows a Windows default onto its own cable; cable endpoints aren't offered as physical devices |
| Sample-rate conversion for cables | Tested | Cables are 48 kHz; the engine can run at 44.1, 48 or 96 kHz and Tidepool converts in between (64-tap sinc, error below −70 dB, +0.67 ms, 0.2 % of a core). Unit-tested and with the whole engine in real time (TESTING.md, Phase 2 step 5) |
| Plain-language device errors | Tested | e.g. explains the Scarlett's playback/recording sample-rate mismatch |

## Mixer
| Feature | Status | Notes |
|---|---|---|
| Input strips: gain, fader, balance, mute, solo, mono, phase | Tested | |
| Unlimited strips and buses | Implemented | Bounded only by resources |
| Per-route levels | Tested | |
| Per-route delay (latency compensation, 0–500 ms) | Tested | Unit-tested; live: 100 ms set → +100.0 ms measured. Inspector → Routing tab |
| Peak / RMS / hold / clip meters | Tested | |
| Bus fader, mute, EQ | Tested | |
| Safety limiter per bus | Tested | On by default |
| Click-free gain ramps | Tested | 15 ms linear |
| Rename / recolour / remove / reorder | Tested | API tested live; UI menu and double-click rename implemented (menu rendering verified by screenshot; clicks not exercised by automation). Remove asks for a second click |
| Meters follow strips after reordering | Tested | Matched by id, not position |
| Pre/post-fader sends, channel modes per route (stereo/mono/left/right/swap) | Tested | Unit-tested; Inspector → Routing |
| Submixes (bus → bus sends), mix-minus buses, per-bus output delay and mono | Tested | Unit-tested; processed in dependency order; Inspector → Routing on a bus |
| Surround buses (quad, 5.1, 7.1) | Tested (offline) | Inspector → Routing → Channels on an output; each input's route to it picks its speakers (front, centre, subwoofer, rear, side, front and rear, all around). Into a multichannel device, or a multichannel cable (e.g. for OBS). Sends to stereo buses fold down. Meters and recordings show the stereo downmix; effects run on stereo outputs only. Tested in the mixer with measured channel levels; not yet heard on surround speakers |
| Feedback-loop prevention | Tested | The reducer refuses sends that would loop, including through a virtual cable; the window shows why |
| Routing matrix (Routing page) | Tested | Inputs × buses and buses × buses; click to connect, double-click to remove; headers stay in view while scrolling; keyboard (arrows, Enter/Space, Delete, Escape); shows level, pre, delay, channel mode, mix-minus automatic and excluded inputs; loop cells explain why. Logic unit-tested; rendering verified by screenshot. Connecting and removing (double-click) routes and submixes tested in a window on a silent scratch engine (Phase 8, step 8); double-click to remove didn't work before then (fixed) |
| Visual patchbay (Routing page) | Tested | Inputs → buses (submix columns) → outputs; drag to connect, including a bus onto an output to choose where it plays; click a cable to edit it, double-click to remove; drag boxes to arrange them (kept in the window's preferences; Reset layout). Layout, hit-testing and drop targets unit-tested; rendering verified by screenshot. Connecting by drag and removing by double-click tested in a window on a silent scratch engine (Phase 8, step 8) |
| Mixer capacity | Tested | Up to 128 input strips and 64 buses; the full size with every effect on uses 17.4 % of one core |
| Channel groups, linked faders | Not started | |

## Effects
| Feature | Status | Notes |
|---|---|---|
| Parametric EQ, 8 filter types, up to 12 bands | Tested | RBJ biquads, f64 state |
| Interactive EQ graph | Implemented | Drag points, scroll for Q |
| Noise gate (threshold, hysteresis, range, attack, hold, release) | Tested | |
| Compressor (soft knee, makeup, gain-reduction meter) | Tested | |
| Effect chains on every strip and bus | Tested | Add, remove, reorder, duplicate, on/off, wet/dry per effect, bypass for the whole chain (compare processed and unprocessed). Inspector → Effects tab with an editor generated from each effect's parameters. Kept effects keep their state when the chain changes; disabled effects cost nothing. Old configs are converted with their settings |
| Graphic EQ (10 octave bands, 31.5 Hz–16 kHz, ±12 dB) | Tested | Flat bands cost nothing |
| Filter: high-pass, low-pass, band-pass, notch | Tested | 12 dB/octave, or 24 dB/octave (4th-order Butterworth) |
| Expander (threshold, ratio, range, attack, release) | Tested | Gentler than a gate: quiet sound is turned down by the ratio |
| Multi-band compressor (3 bands) | Tested | Crossovers sum flat; each band has its own threshold, ratio and gain |
| Limiter with lookahead | Tested | Never exceeds the ceiling, without clipping; the lookahead (0–5 ms) adds that much delay |
| De-esser | Tested | Turns loud highs down above the set frequency; quiet highs and low content untouched |
| Auto gain (AGC) | Tested | Rides the level towards a target; holds during silence |
| Loudness normaliser | Tested | Short-term loudness in LUFS (ITU-R BS.1770 K-weighting) |
| Stereo width | Tested | 0 % mono to 200 % wide |
| Phase / alignment | Tested | Invert or delay each channel (up to 20 ms) |
| Bass enhancer, exciter | Tested | Add harmonics to the bass, or to the highs |
| Delay | Tested | Up to 2 s, feedback with a high cut, ping-pong; 30 % wet by default |
| Reverb | Tested | Room size, damping, width, pre-delay; 25 % wet by default |
| Pitch shift | Tested | ±12 semitones. Adds half the grain size as delay (25 ms by default) |
| Latency compensation | Tested | A partial Mix on an effect that delays is aligned (no comb filtering); each chain shows the delay it adds; a bus option "Keep inputs in sync" delays faster inputs to match the slowest, following effects switched on and off |
| Sidechain compression | Tested | A compressor's Key (Inspector → Effects): another strip or bus drives it instead of its own level |
| Ducking | Tested | Turns its strip down while its key (e.g. the microphone) is active: threshold, amount, attack, hold, release. The gain-reduction meter shows the cut. Muting the key strip stops the ducking; its fader doesn't matter |
| Noise suppression | Tested | Inspector → Effects → Noise suppression. Voice (RNNoise) for a microphone, at 48 kHz, on the mono mix; Steady noise for hiss, hum and fans (stereo, any rate). Most reduction 0–60 dB. Adds 10–20 ms of delay depending on the engine period (Voice), about 10 ms (Steady) |
| Effect and chain presets | Tested | Effects tab: load or save a preset for the selected effect or the whole chain (replacing a chain asks first). 25 factory effect presets (EQ, gate, noise suppression, compressor, ducking, limiter, de-esser, reverb, delay, loudness, width) and 6 factory chains. Your own are saved with your mix |
| Preset import and export | Tested | Settings → Presets: a JSON file with any number of presets; names that clash get " (2)". Sidechain keys travel by strip name |
| Live effect editors | Tested | Gain-reduction meter, detector level, gate and voice lamps, automatic gain; transfer curves with the live level (compressor, expander, gate, limiter); frequency response of every EQ and filter; drag a chain row to reorder |
| VST3 plugins | Tested (with a test plugin) | Effects tab → "+ Add effect" → "VST3 plugin…" lists the effects found by scanning. Each plugin runs in its own process: if it crashes or stops responding (noticed within 0.3 s and 2 s), the mix carries on (that effect passes audio through and is restarted, up to three times a minute). Adds two engine periods plus 64 frames of delay (11 ms at a 5 ms period), which latency compensation knows about. Its settings are saved with your mix |
| Plugin window and parameters | Tested (with a test plugin) | "Open plugin window" opens the plugin's own interface; its parameters (up to 128) are also sliders in the editor, with the plugin's own value text. Presets and Mix work as for built-in effects |
| Plugin scanning | Tested | Settings → VST3 plugins: scans `C:\Program Files\Common Files\VST3`, your user VST3 folder and folders you add. Each file is loaded in a separate process with a 20 s limit; files that fail are listed with the reason |

## Recording
| Feature | Status | Notes |
|---|---|---|
| Multitrack recording | Tested | Record page: switch on any inputs and outputs. One stereo WAV per track (24-bit or 32-bit float) in a new folder per recording, named by date and time (default Music\Tidepool Recordings, or a folder of your choice). All tracks sample-aligned: a muted or silent input records silence, it doesn't fall behind |
| What a track hears | Tested | Inputs after their effects and mute, before the fader (fader moves don't change the recording); outputs as you hear them |
| Keeps going | Tested | Through mixer changes (add or remove strips mid-recording) and audio restarts at the same sample rate (a short gap, noted); ends cleanly if the sample rate changes, the disk is nearly full, or Tidepool closes |
| Crash-safe files | Tested | Headers rewritten every second; files split before 4 GB ("Name (part 2).wav") |
| Recording indicator | Implemented | "REC 1:23" chip in the top bar while recording; lost audio (a disk that can't keep up) is reported |

## Interface
| Feature | Status | Notes |
|---|---|---|
| Mixer view, inspector, Apps, Audio, Diagnostics, Settings | Implemented | |
| Virtual cable management (Audio page) | Implemented | Add, rename, model, tap, remove, status; keep-defaults switch and permission choice. Rendering verified by screenshot |
| Permission banner | Tested | Shown when the engine needs consent to change a Windows setting; the user's Allow was received and acted on |
| Appearance (Settings) | Tested | Theme: dark, light or match Windows (follows it when it changes). Accent: six swatches, Windows' accent colour, or any #rrggbb; adjusted just enough to stay readable on each theme (3:1 against the surfaces it's drawn on), and text on it is dark or white, whichever reads better. Text size, density (spacing), corner rounding, font (Windows' own fonts, only those installed), animations on or off, meter refresh rate: all apply at once. Interface scale (80–150 %, on top of Windows' display scaling) applies when the window opens; "Reopen window" does that without touching audio. Saved in ui.json, never in the mix. Light theme reviewed (screenshots) |
| Meters pause while minimised | Tested | Window CPU ≈ 0 when minimised |
| Engine watchdog in the window | Tested | Starts a new engine 0.4 s after it ends unexpectedly |
| Engine guard | Tested (simulated crashes) | A small second `tidepool-engine.exe` process (1.4 MB, no CPU while it waits) starts the engine again after a crash while the window is closed: back in about 2 s, with the same settings. At most three times a minute. A deliberate exit, or the engine ended from outside (e.g. `taskkill /F`), isn't restarted. With the window open the window restarts it first and the guard steps aside |
| System tray (engine) | Tested | Icon drawn in code. Tested: click opens the mixer, or raises it if already open. Menu items (mute outputs/mics, restart, exit) share the command path with the API; not clicked by automation |
| Start with Windows | Implemented | Opt-in from the tray (HKCU Run key). Not exercised in testing, to avoid changing the registry |
| Deliberate exit closes the window | Tested | Engine broadcasts `shutting_down`; the window closes instead of restarting it |
| Profiles (Settings → Profiles, the top bar) | Tested | Whole setups saved under a name: inputs, outputs, routing, effects, devices, macro buttons, recording, network audio, optional features and the window's layout. Switch by hand, with a hotkey, a macro button or the API, or on their own while an app runs or a device is plugged in (and back afterwards). The active profile follows every change. Export, import, and backups (daily, before deleting or restoring, by hand; 20 kept). Switching fades out and in, so nothing clicks. Cables, permissions, presets and plugin folders are shared by all profiles |
| Optional features (Settings → Features) | Tested | Switch off VST3 plugins, network audio, recording, hotkeys, other apps using the local API, diagnostics, automatic profiles, level triggers or MIDI. What's off doesn't start at all; each shows what it costs now (CPU, threads, plugin processes and memory), measured by the engine. Other apps are recognised by their program file, not by what they call themselves |
| Interface modes and layouts | Tested | Mode menu in the top bar: standard, compact (narrow strips, mixer only), vertical (rows for a portrait window, inspector underneath) and minimal (chosen faders and mutes in a small window, no meters). Performance mode turns off animations and meters, and the engine stops sending meter data. Strip width, sidebar labels, which pages the sidebar shows, which channels compact and minimal modes show (Settings → Interface). Drag strips and buses by their name to reorder them; resize the inspector by its edge. Each mode remembers its own window size and place. Saved in ui.json, never in the mix |

## Integration
| Feature | Status | Notes |
|---|---|---|
| Local API (named pipe, JSON lines) | Tested | API.md |
| Access control (owner-only DACL, no remote clients) | Implemented | |
| Other apps asked about once (Settings → Other apps) | Tested | By program file: full control, its own channel (an input's or output's controls, effects and routes), watch only, or blocked. The question appears in the window (opened for it once); answers can be changed or forgotten; approving apps and Windows permissions stay with the window |
| Macro buttons | Tested | Macros page: push, toggle and hold buttons that run several actions (mute, routes, levels, output devices, bypass, chain presets, recording, profiles, restarting the audio engine), one after another with waits between. Toggle buttons light while their actions are in effect and undo them when pressed again; hold buttons undo theirs when let go (push-to-talk). Tested on a silent scratch engine: a sequence (its wait, and a second press stopping the rest), a hold button held and let go through the API, let go when the app disconnected, held by its hotkey and by the mouse, the restart action, and definitions that are refused; the editor checked on screen |
| Level triggers | Tested | A macro button presses itself while an input's level (after its effects, before its fader and mute) or an output's is over a threshold, and is let go once the level has stayed under it for a chosen time. The editor shows the level live against the threshold. Tested with a test tone on a silent scratch engine: held over −30 dB (with the input muted), let go 300 ms after the tone dropped to −50 dB, let go when the feature was switched off and held again when it was switched on. It cost 0.0001 % CPU. Not yet tried with a real microphone |
| Global hotkeys for macros | Tested | Registered by the engine (they work with the window closed). Tested: registration, a combination that's taken is reported, a press runs the button. A hold button stays held while the key is down (Windows reports no release for hotkeys, so the tray looks at the key every 20 ms while one is down; tested with a posted press, which was let go at the next look). A key you type (letters, digits, F1–F12...) needs Ctrl, Alt or Win |
| Network audio (VBAN) | Tested (on this PC) | Audio page → Network audio: off until switched on. Receive streams from other PCs, phones or Voicemeeter on your local network as inputs; send outputs as streams (16-bit, 24-bit or float). Private addresses only. Tested on the loopback address; not yet with another device |
| Virtual ASIO for DAWs (and inserts) | Prototype | "Tidepool Virtual ASIO", a driver DLL a DAW could open to exchange audio with Tidepool, clocked by Tidepool. Proved to work without a kernel driver (tested by loading the DLL and running it like a DAW); not installed, and not yet wired into the mixer (DRIVER.md) |
| MIDI controllers (Settings → MIDI) | Implemented (no controller to test with) | Learn a control (move it after picking what it does); levels of inputs and outputs, pans, mutes, macro buttons (held while held). Faders and knobs, or endless encoders; control change, notes and the pitch wheel. Feedback (lights, motor faders, encoder rings) to the controller's own output, never to a synthesizer. Opened only while mapped; found again when plugged back in. Checked with the engine's messages and the window; this PC has no MIDI controller |
| Macro pad and Aqua Glass support (API.md) | Tested (with example clients) | A summary of names and states sent when it changes, meters, and the commands the macro pad needs (`press_macro` for keys); Aqua Glass limited to its own channel. The user's own companion program and Aqua Glass haven't connected yet |
| Rust client library (`crates/client`) | Tested | Connect with a name, requests and commands, events on a thread of their own, a mirror of the mix that finds channels by name; examples `summary` and `own_channel` |
| Installer and uninstaller (`crates/setup`) | Tested (installed and removed on this PC) | Published in releases 0.1.0 and 0.1.1 (as `tidepool-setup-0.1.1.exe`). One `tidepool-setup.exe`, per user (no administrator prompt for Tidepool itself), built with `tools\package.ps1`. Asks first: a desktop shortcut, *Start with Windows*, and virtual cables, which download usbip-win2 and run its installer only if its SHA-256 and signature match (Windows asks for administrator rights). Closes a running Tidepool the way Windows does at shutdown; an update swaps the files and puts the old ones back if it fails. The uninstaller sets back sound defaults left on a Tidepool cable, removes only the files it installed, keeps your settings unless asked, and can remove usbip-win2. Not code-signed yet; usbip-win2 installed by the setup and removal with cables in use are tested only in parts |
