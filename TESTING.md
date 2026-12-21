# Testing

## Automated

`cargo test --workspace`: 297 tests in the release build (and two documentation examples), all passing as of 2026-12-11 (run in the debug build); the debug build runs one fewer (the full-size mixer benchmark runs only in release), plus two real-time engine tests that are skipped by default (`cargo test --release -p tidepool-engine -- --ignored`; see Phase 2, step 5 and Phase 3 multichannel cables).

| Crate | Tests | Covers |
|---|---|---|
| dsp | 51 | Built-in effects, ducking, sidechain compression and noise suppression (Phase 5, below). Biquad responses (peak, shelves, Butterworth LPF −3 dB), measured gain of a processed sine vs the analytic response, stability with extreme parameters, EQ band summing and bypass, compressor static curve and level, gate open/close, limiter ceiling, meters (sine RMS = peak/√2, clip), smoother ramps, resampler delay and ratio, drift controller closed loop at ±60–100 ppm with bad starting fill. **Sinc resampler**: 48→44.1 kHz and 48→96 kHz within −70 dB of the ideal output, 23 kHz removed (below −60 dB) when going to 44.1 kHz, DC exact, CPU cost |
| proto | 56 | The pipe: whether an engine has its pipe open, seen without connecting to it (Phase 8, step 3). The summary of the mix: channels, macro buttons and their lights, the JSON (Phase 7, step 7). Other apps: what full control, its own channel, watch only and blocked each allow (window-only commands, a sidechain key on another channel, what an input hears), approving and forgetting by program file in any case, not part of a profile's setup, the JSON; pipe names for a test instance (Phase 7, step 7). MIDI: messages read and written, control names, fader values and encoder steps (both kinds), what each control does and shows, the checks and the mapping commands (no duplicates, names trimmed), the JSON (Phase 7, step 6). Hold buttons, waits and level triggers: what lights a toggle, the checks (wait lengths, thresholds, no restarting from a level), the JSON (Phase 7, step 5). Profiles: app and device rules, names, a setup leaves out what profiles share and switching keeps it, an import gets free ids and finds cables by name (Phase 7, step 4). VBAN packets, addresses and streams (Phase 6, step 7). Surround layouts, route matrices and downmix (Phase 6, step 5). Channel maps (Phase 6, step 3). Macro buttons: keys and hotkey rules, toggles that follow the mix, checks, commands (Phase 6, step 2). Effect chains, every effect type's parameters, sidechain keys, presets (Phase 5, below); recorder settings and file names (Phase 6). Reducer determinism, clamping, route cleanup when a bus is removed, bus reordering, JSON round trips, stable wire format, line framing. Cables: add/remove/rename rules and fallback of strips and buses that used a removed cable. Route delay clamped and needing a route. Older configs loading with safe defaults (keep-defaults on, permission not given). Capacity: 64 buses and 128 strips at most, trimmed on load. Routing graph: bus-send and cable feedback loops refused, mix-minus membership, bus processing order. Cable formats: UAC1 stays 48 kHz stereo, UAC2 formats validated, format change gives a new USB serial, channel picks fall back when a cable shrinks, old configs load as 48 kHz stereo |
| rnnoise | 2 | Output bit-identical to `nnnoiseless` on the same input (voice probability too); the state can move to the audio thread |
| engine | 64 | A VBAN stream kept through engine rebuilds; a stopped recording's file sizes (Phase 8, step 4). A profile switch fades out, swaps and fades in with no step bigger than the ramp allows (Phase 7, step 4). VBAN over the loopback address (Phase 6, step 7). Surround buses in the mixer, 6-channel delay lines, surround buses to devices (Phase 6, step 5). Exclusive-mode sample conversion (Phase 6, step 4). Output channel maps and input channel sums (Phase 6, step 3). Plugin links and a plugin effect in a chain (Phase 5, step 7). Effect chains, every effect type stable at 44.1/48/96 kHz, sidechain keys and ducking in the mixer (Phase 5, below); recording (Phase 6). Clock bridge: 120 s simulated at 50 ppm (no underruns or overruns); dead producer gives silence; **varying consumer blocks with 10 ms producer packets give no underruns** (regression test, stability run 1); **a producer with 30 ms delivery gaps settles after 7 underruns, then none** (adaptive margin, stability run 2); **rate-converting bridges** (48 kHz cable into a 44.1 kHz engine at +40 ppm, a 96 kHz engine into a 48 kHz cable at −30 ppm: no underruns or overruns, 120 s each). Meter atomics. Mixer: unrouted strips are silent but metered, fader level, monotonic click-free mute ramp, solo, bus limiter, **route delay shifts one route by exactly 480 frames and leaves the others alone**, submixes, pre-fader sends, channel modes, mix-minus, bus mono and delay. Mixer swap (partial rebuilds). Cable port: strips take their channels from an 8-channel cable, buses fill their own pairs, unfed channels silent. Delay lines: exact delay, pass-through, click-free delay change. Channel mapping. Low-latency period choice. Mixer capacity: 32 × 16 and 128 × 64 with every effect on, in real time. (+2, real time: the whole engine with two cables at 44.1, 48 and 96 kHz; multichannel cables at their own rates) |
| setup | 18 | The installer and uninstaller (Phase 8, step 6), end to end in test installs: install, update (a file dropped, the others new, a desktop shortcut and autostart taken back) and remove, leaving only what Tidepool didn't install and keeping settings unless asked; another copy's autostart left alone; a failed update (writing, or part way through swapping) leaves the old version; with no record, only Tidepool's own programs are removed. Packed files come back the same, damage is refused, only plain file names are packed. Cables recognised by vendor and serial; the record of defaults leaves cables out; only defaults on a cable go back, to a device still present. A Run value is this copy's only if it starts a program in its folder. SHA-256 of known input; an unsigned file has no signer; the usbip-win2 installer kept from its install is the pinned file, signed by its publisher; a different file is refused before its signature is read. Two more run only when asked (`-- --ignored`): downloading and checking the pinned usbip-win2 installer, and reading this PC's sound settings |
| ui | 42 | Matrix rows keep their cells' model when the matrix refreshes, so the second click of a double-click reaches the same cell (Phase 8, step 8). The session window: it agrees to Windows ending the session and, once it ends, stops the engine from being started again (Phase 8, step 6). Patchbay level labels: none covers a box or another label, and a cable with every spot taken gets none (Phase 8, step 5). Window lists: a list that keeps its length is updated in place and keeps its identity (so an unchanged list isn't rebuilt), another length gives a new list; a strip's unchanged route buttons compare equal (Phase 8, step 2). Patchbay cable pictures: only tiles a cable crosses are drawn, at the window's scale (256 or 384 pixels for 100 or 150 %), with the cable's colour; a changed cable drops only the tiles it crosses; tiles follow the view, out-of-view ones are freed, and closing the patchbay frees them all (Phase 8, step 2). Meters: a steady channel's readings, which differ in their last digits every frame, give the window the same data, so it doesn't redraw; a real change shows; a silent channel settles (Phase 8, step 1). Other apps: names ("Aqua Glass · AquaGlass.exe"), the channel list, an app's own channel (the input that plays it), the answers (Phase 7, step 7). MIDI card: what each kind of control can do, the controllers line, control names (Phase 7, step 6). Macro editor: waits, restarting, output devices (the Windows default, then playback devices that aren't cables), a changed device undone by going back to the one the output had, the opposites keeping waits between them, slider steps and durations (Phase 7, step 5). Profiles: the layout that goes with a profile, lists, notes; "Switch to a profile" in the macro editor (Phase 7, step 4). Optional features (Phase 7, step 3). Appearance, modes and layouts (Phase 7, steps 1 and 2). VBAN ports and notes. ASIO notes and channel choices (Phase 6, step 6). Channel choices on the Audio page. Macro actions from the editor's choices and back, toggle opposites, hotkey capture keys. Plugin texts and parameter rows. Parameter scale round trips, meter scale, sidechain key choices, effect notes, preset menus and import, the Record page, effect curves and live readings, drag targets. Routing page: cell states (route with level and badges, mix-minus auto and excluded, loop refusals with the reducer's reason), short level text, patchbay layout (submix columns, outputs on the right, every cable left to right), cable hit-testing, drop targets, a 48 × 24 mix built in 21 ms. Patchbay boxes moved by hand keep their place and their cables follow; each cable's drawing box holds its whole curve; patchbay positions survive a preferences round trip (junk values clamped or dropped) |
| usbip | 18 | USB/IP wire format (device records, CMD_SUBMIT/RET_SUBMIT/RET_UNLINK layouts, size limits), UAC1 descriptors (consistent lengths, 174-byte config), control requests (descriptors, stall on device qualifier, SET_INTERFACE), bit-exact 24-bit PCM, localhost-only bind, live server: device list, import, ep0, stall, 10 ms paced OUT URB, bit-exact loopback, unlink returns -ECONNRESET. **UAC2 formats**: every rate × channel count fits one packet of at most 1024 bytes with consistent descriptors (channel count, speaker layout, packet size, interval); clock reports the cable rate; live server: 7.1 at 96 kHz in 125 µs packets, bit-exact over 8 channels; 44.1 kHz sends exactly 4410 frames per 100 ms (44 or 45 per packet) |
| asio | 2 (+1 with `--features asio`) | All nine sample formats to floats and back (clipping, NaN, interleaving, 24 in 32 right-aligned); the host driving the built-in test driver for 40 buffer switches, inputs copied to outputs, every sample checked by the driver; a second driver refused. With the feature, in the engine crate: the test driver as the engine's clock, a strip on its inputs and a bus on its outputs, every sample back exactly; a driver that isn't installed reported |
| asio-virtual | 2 | The prototype virtual ASIO driver: through its class factory (in the test binary, and loaded from the built DLL file with `LoadLibrary`), created with its class id as the interface; refuses to start without Tidepool's channel; then, driven by a stand-in for Tidepool (a block every 4 ms) and a host copying inputs to outputs, every sample comes back exactly one buffer later. Nothing is registered |
| client | 1 (+1 example) | The mirror: ignores changes before the state, applies them in order, falls out of step on a gap or a command that doesn't apply, catches up with the state; channels by name in any case; what the app may do. The documentation example compiles (Phase 7, step 7) |
| plugipc | 4 | The plugin audio channel between two ends: rings wrap, prefill delay, all-or-nothing push and pull, output reset; base64 (RFC 4648 vectors); message round trips |
| plughost | 10 | The VST3 host with the test plugin: processing, parameters, latency, state round trip, its window at its own size (hidden). As a separate process: scanning (including a bad file), the audio round trip delayed by exactly the prefill, parameters and latency messages, state restored in a second host, a crash and a hang isolated, bad requests, the window opening and closing, a real VST3 bundle loaded from disk |
| engined | 27 | Windows ending the session: the tray window answers the query, waits for the engine on the end, and reads the reason from the flags; the guard's window agrees and ends it (Phase 8, step 6). Failures (Phase 8, step 3): a cable's connection noticed as ended only after it was seen up, and attached again three times a minute, then once a minute; the guard (which exit codes are crashes, three restarts a minute, the data folder from the engine's arguments); a client whose queue is full is marked to be sent the whole state again; a change is saved at once after a quiet second, later ones at most once a second; each save keeps the one before as the backup; an unreadable config is kept aside and the backup loaded, and both unreadable give a new mix and keep both files; the plugin manager notices a hang within 4 s while it checks several times a block. The window recognised by its program file next to the engine, in any case (Phase 7, step 7). MIDI: a controller's input finds its output by name; Windows' list never includes a synthesizer as an output (Phase 7, step 6). Macro sequences run up to each wait; level triggers held while over the threshold and let go after their release time; levels read from meter frames; a hotkey let go at the next look (Phase 7, step 5). Profiles and backups on disk (newest first, 20 kept, nothing outside the folder); automatic switching on, back, and not back after a switch by hand; running programs listed (Phase 7, step 4). What optional parts cost (Phase 7, step 3). Macro hotkeys on the tray thread (registered, a taken combination reported, a press delivered). The plugin manager with real host processes: load, exact delay of an impulse, a parameter, state saved and not restarted for, crash and hang each restarted with the saved state, removal; a missing plugin stays stopped until restarted by hand; scanning with problems listed and the list cached |

## Live checks on the dev machine (2026-11-26)

| Check | Result |
|---|---|
| Device enumeration | 2 outputs, 2 inputs, correct formats and defaults |
| Streams open at low latency | Headphones 240 frames / 5.0 ms; Scarlett mic 336 frames / 7.0 ms |
| Mic capture | Packets arrive (no silent flags), but both mics delivered digital zero. Windows mic privacy is allowed, so the likely cause is no signal (mic unplugged or gain at zero; Index headset off). **Retest with the user speaking: `tidepool-engine --probe-input`** |
| Test tone −20 dB → A2 | A2 meter −20.0 dB; A1 (not routed) silent |
| Fader −6 | −26.0 ✔ |
| Route level −3 | −29.0 ✔ |
| EQ +6 dB peak at 1 kHz | −23.0 ✔ |
| Compressor −30 dB, 4:1 | −34.2 (static curve gives −35; the difference is detector ballistics) ✔ |
| Mute / bus fader −10 | silent / −44.2 ✔ |
| Kill the window process | Engine kept running: 0 glitches, 0 underruns |
| Engine shutdown while the window is open | Window's watchdog relaunched the engine with the saved config |
| Window minimised | Meter stream stops; window CPU ≈ 0 |
| Config persistence | Saved on change and on shutdown; reloaded on restart |
| Version skew (old window, new engine) | Found a bug: an unreadable message caused a reconnect loop. **Fixed**: unreadable messages are skipped; protocol mismatch shows in the status bar |
| Rename, recolour, move strip to front, rename bus (via API) | Window updated; meters stayed with their strip after the reorder (matched by id) |
| Channel menu | Renders correctly (screenshot with `--dev-menu`): colour swatches, Rename, Move left/right with edges greyed out, two-step Remove |
| Tray icon | Created without errors. A click posted to the tray window opened the mixer when it was closed, and raised it (no second window) when it was open |
| Deliberate shutdown with the window open | Engine sent `shutting_down`; the engine and window both exited, with no restart |
| Release engine CLI | Output still reaches the terminal with the Windows subsystem (attaches to the parent console) |
| Not exercised | Tray menu clicks (they need real mouse input); start-with-Windows (would change the registry); latency measurement (plays sound) |

## Acceptance tests (spec §24): plan and status (Phase 8, step 8)

Written 2026-12-11; the user approved starting with the silent tests, which passed the same day (part 1, below). Each test is in one of five groups:

- **Done:** shown in earlier phases (the section named).
- **Silent:** Claude runs it alone, on a scratch engine (`TIDEPOOL_INSTANCE=test`, its own data folder, port 3250) with test tones, outputs with no device and no cables, and clicks posted only to its own test window. Nothing is heard, and no Windows setting changes.
- **With the user:** on the user's own Tidepool and apps, with the user at the PC. It uses the cables and routing already set up (Desktop Audio for the game, Browser, Aqua Glass, and the Microphone cable Discord records from), so no new devices appear in Windows. The user hears their own apps as usual; Tidepool plays no test sounds.
- **Needs something not here:** hardware this PC doesn't have, or something to install first (the user decides).
- **Skipped:** optional tests the user chose not to run before the release (2026-12-11). What they would have shown is listed as untried in GUIDE.md (Limitations) and in the release notes.

| # | Test (spec §24) | Shown so far | Still to do | Group |
|---|---|---|---|---|
| 1 | EQ on Aqua Glass without affecting Discord or games | The user's setup already does it: Aqua Glass plays into its own cable, and its input has a graphic EQ | Change the Aqua Glass EQ while a game and Discord play; the user hears only Aqua Glass change, and the other inputs' levels stay put | With the user |
| 2 | Microphone noise gate, compressor and EQ without affecting other audio | Test tones (Phase 1); the user's voice through the Microphone input (2026-11-27). **Silent part passed** (part 1, below): only the "microphone" changed (−20 → −24.9 dB through gate, EQ and compressor); every other pitch in every file exactly at its set level | With the user: their voice through *Voice: clean*, heard back by them in Discord's own input test | With the user |
| 3 | Processed microphone to Discord through a selectable virtual recording device | Discord recorded from the Chat cable (2026-11-27, confirmed by the user) | Confirm once more with the microphone's effect chain on | With the user |
| 4 | Games, music, Discord and microphone routed independently | Per-app strips, cables, the routing graph (Phase 2). **Silent part passed** (part 1): each of three outputs held exactly the pitches routed to it, at the set levels, and nothing else (below −136 dB) | With the user: their real apps, each on its own input | With the user |
| 5 | Separate headphone, speaker and broadcast mixes | Mixer tests. **Passed silently** (part 1): three outputs named Headphones, Speakers and Broadcast, three different mixes, each recorded and checked | Real speakers need a speaker output (see #9) | Done (silent) |
| 6 | Microphone and game as separate OBS sources | Cables carry any mix (Phase 3) | Two outputs into two cables, two OBS *Audio Input Capture* sources, each showing only its own audio. Needs OBS, and two cables: the user's Microphone cable and one more (a new Windows device; Tidepool switches the default back) | With the user (if OBS is installed) |
| 7 | Music left out of the broadcast mix, still heard on headphones | Mixer tests. **Silent part passed** (part 1): the music pitch at −20.0 dB in Headphones and Speakers, none in Broadcast (−137 dB) | With the user: music routed to A1 only, Discord's input test hears none of it | With the user |
| 8 | One app to several destinations at independent volumes | Per-route levels (Phase 1). **Passed silently** (part 1): one tone routed at 0, −6 and −20 dB measured −20.0, −26.0 and −40.0 dB | — | Done (silent) |
| 9 | Several hardware outputs at once without accumulating drift | Drift correction in simulation (±100 ppm, 120 s); bridges between the cables' timer and the headphones' clock held 0 underruns in normal use over 30 minutes (stability run 3) | A one-hour run with a second real output: silence played to the Scarlett's output beside the headphones, the bridge's fill and correction logged each minute. The Scarlett's playback side has to be at 48 kHz first (Windows Sound settings or Focusrite Control), as its recording side is | Skipped |
| 10 | Audio continues with the interface closed | Phase 1, Phase 8 step 3 | — | Done |
| 11 | All mixer settings restored after restarting Windows | Saving and loading (Phase 1); a damaged file (Phase 8 step 3) | Across one of the user's nightly shutdowns: the saved mix noted before (file only), then compared after the user starts Tidepool the next day; the log shows each cable and device back with no warnings, and the user checks the window | With the user |
| 12 | Recovers safely from disconnected audio devices | The user's microphone unplugged twice, sleep and wake (Phase 8 step 3) | — | Done |
| 13 | Several independent tracks recorded at once | Recorder tests and a simulated restart (Phase 6). **Silent part passed** (part 1): seven tracks at once, the same length to the frame, each holding only what it should, sample-aligned (every pitch's phase the same in every file to 0.01 sample) | With the user: their microphone and an app recorded, played back by them | With the user |
| 14 | Supported VST3 effects load and process | Tidepool's own test plugin, crash and hang included (Phase 5) | A real third-party plugin: there are none on this PC. The user installs a free VST3 effect of their choice; it's scanned, loaded and run on silence or a test tone into an output with no device | Skipped |
| 15 | Mixer control through MIDI and a local API | API: the macro pad and Aqua Glass example clients (Phase 7); MIDI: unit tests and the engine's messages | MIDI with a real controller, or a virtual MIDI port (loopMIDI, an install) plus a program that sends from it | Skipped |
| 16 | Routing configured through the mixer, the matrix and the patchbay | **Passed silently** (part 1): a connection made in each view and checked in the engine; removed by double-click in the matrix and the patchbay; a submix made and removed in the matrix. **Found and fixed:** double-click to remove never worked in the matrix | — | Done (silent) |
| 17 | Audio engine restarted without losing settings | Phase 1, Phase 8 step 3 | — | Done |
| 18 | Low-resource background operation | 0.4 % of one core, 11.7 MB (PERFORMANCE.md) | — | Done |
| 19 | Real CPU, memory, GPU and latency benchmarks | PERFORMANCE.md | — | Done |
| 20 | Works without Voicemeeter or Equalizer APO | **Passed silently** (part 1): the programs import only Windows' own DLLs and the C runtime; the running engine, guard and window load nothing from either; Windows lists no Voicemeeter or VB-Audio device on this PC. Whether Equalizer APO is installed here wasn't checked (outside the project folder) | — | Done (silent) |
| 21 | Smooth interface interactions during normal operation | 2.5 ms per fader move or click, every drag move drawn (Phase 8 step 2) | — | Done |
| 22 | Graphical rendering can't interfere with audio | Separate processes; window frozen 20 s and hung 60 s with no audio effect (Phase 8 step 3) | — | Done |
| 23 | Closing the interface releases its graphical resources | Phase 1, PERFORMANCE.md | — | Done |
| 24 | Real resource savings with optional features off | 46 % less CPU, 45 % less memory (Phase 8 step 1) | — | Done |
| 25 | Audio carries on through an interface crash | Phase 1, Phase 8 step 3 | — | Done |
| 26 | Visually consistent, polished interface | The design review (Phase 8 step 5) | The user's own verdict after using it | With the user |
| 27 | Gaming performance with and without the engine | Not measured | A game with a built-in benchmark, run three times with Tidepool (the user's usual setup) and three times without; average frame rate and 1 % lows compared, Tidepool's CPU logged meanwhile. The game's own benchmark result is enough; a frame-time tool (PresentMon) would be an install | With the user |

**Order:**
1. ✅ **Silent, Claude alone:** #2, #4, #5, #7, #8 and #13 in one recording check (tones in, every output recorded, each file checked for which pitches it holds and how loud), then #16 and #20. Done (part 1).
2. ✅ **Release preparation that needs no decision:** Slint's attribution in the setup window (an About screen) and the "Made with Slint" badge in README.md; the release notes (CHANGELOG.md); programs built without paths from the builder's user profile (part 2).
3. **With the user, about 30 minutes:** #1, #2, #3, #4, #7 and #13 with their apps; #26 afterwards.
4. **With the user, when convenient:** #11 across a nightly shutdown; #27 with a game; #6 if OBS is installed.
5. **Skipped** (the user's choice, 2026-12-11): #9 (silent, after setting the Scarlett to 48 kHz), #14 (a plugin install), #15 (a controller or loopMIDI), an overnight soak (leaving the PC on).

**Release (decided by the user, 2026-12-11):** v0.1.0 published the same day as a GitHub pre-release, before the tests with the user (they asked to publish it then), with `tidepool-setup-0.1.0.exe` and its SHA-256; unsigned (code signing costs money and needs identity checks), with the SmartScreen note in the release notes, GUIDE.md and TROUBLESHOOTING.md. v0.1.1 (the icon) followed on 2026-12-21 at the user's request, also an unsigned pre-release.

## Hybrid virtual devices in the engine (2026-11-26)

All silent: cables reach no speakers, and nothing was routed to the headphones.

| Check | Result |
|---|---|
| Add two cables ("Tidepool Game", "Tidepool Chat") through the API | Both attached in ~20 ms; endpoints found by name; status shows both sides |
| Windows switches defaults on first attach | Yes: both defaults went to "Tidepool Chat" |
| Tidepool's A1 (follows the Windows default) | **Stayed on Headphones**: loop protection works |
| Permission flow | Engine asked (banner in the window it opened). **The user clicked Allow**, and all four defaults (normal + communications, both directions) were restored to Headphones / Scarlett microphone |
| Reattach the same cables after an engine restart | Windows did **not** switch defaults again (no DefaultChanged events) |
| Audio page | Cable list, model/tap choices, keep-defaults switch and permission choice render correctly (screenshot) |
| Signal path: tone → Game cable → loopback tap → strip → bus A2 → Chat cable → recorder | −60 dBFS sine arrived at −63.4 dBFS RMS (theory −63.0), **0 ms of dropouts, 0 discontinuities in 22 s** |
| App → Tidepool → app latency (game cable → mixer → chat cable) | 63.1 ms (6/6 clicks, ±1.5 ms) |
| Route delay 100 ms on that route | 163.2 ms: **+100.0 ms** |
| Engine cost with both cables streaming | 0.20% total CPU, 17.7 MB WS / 5.3 MB private, 16 threads |
| Pacer timing | ≤ 3 ms late per 5 s window, 1000 packets/s per streaming side |

### Stability run 1 (30 min planned, stopped at 6 min): found a priority bug
Low output mode, both cables streaming through the mixer, Scarlett capturing.
- First 3½ minutes: 17 ms of dropouts, all in the first minute (5 bridge underruns from the varying block sizes of the Low output queue; fixed, regression test added), then clean. Output glitches: 0.
- At 3½–4½ minutes I was compiling (all 16 cores busy). The pacer was up to **27 ms late**, the recorder lost **1.4 s** of audio with 4 discontinuities, and the bridges logged 107 more underruns.
- **Cause:** the USB/IP reader, pacer and writer threads ran at normal priority, while the engine's own audio threads use MMCSS "Pro Audio". **Fixed:** all three now register with MMCSS Pro Audio (high). The test helpers do too, like well-behaved audio apps.

### Stability run 2 (stopped at 4 min): found an under-sized bridge
Same setup, with the MMCSS fix.
- Pacer lateness ≤ 3 ms throughout, headphone output glitches 0.
- But about **one bridge underrun per minute even with no load**: 12, 4 and 7 ms dropouts at 50, 80 and 150 s.
- The headphones were clean, which pointed at a bridge whose producer is irregular. The loopback tap's 10 ms packets follow the cable's USB timing and can bunch up, so one packet + one block + 2 ms isn't always enough.
- **Fixed:**
  - Bridges remember the largest packet and block across re-primes.
  - An **adaptive jitter margin** adds 2 ms of cushion per underrun (up to +20 ms), so each bridge settles at the smallest cushion its source needs. Unit test: a producer with 30 ms gaps settles after 7 underruns, with none after.
  - Each stream's underruns, overruns and current cushion (`bridge_ms`) are now in the engine status.

### Stability run 3: 30 minutes, completed (2026-11-27, 00:03–00:34)
Setup:
- Low output queue; both cables streaming through the mixer (−60 dBFS tone: test app → Game cable → loopback tap → strip → A2 → Chat cable → test recorder).
- Scarlett mic capturing; headphones as the clock.
- Every bridge and pacer counter logged each minute.
- Two stress phases with all 16 cores busy at normal priority. The planned one ran at minute 12. An unplanned one at minute 4 came from a leftover script of run 2 that had survived being stopped.

| | Result |
|---|---|
| **Normal operation (27½ of 30 minutes)** | **0 ms of dropouts, 0 discontinuities, 0 underruns on every bridge** |
| Headphone output (Low queue), whole run including stress | **0 glitches** |
| Microphone bridge, cable-recording bridge (Tidepool → apps), whole run including stress | **0 underruns** |
| USB/IP pacer, whole run including stress | ≤ 4 ms late (MMCSS fix holds) |
| Memory | flat: 18.4 MB working set, 5.1 MB private, 16 threads, from minute 1 to minute 30 |
| Engine CPU | 0.1–0.5% of total |
| Under full-CPU stress | **Playback into the cable fails inside Windows:** 1.3 s of dropouts in the first stress and 26.3 s in the second. Windows stopped delivering the Game cable's playback data (27,000 packets missing against the other direction), the loopback-tap bridge underran 315 times (adaptive cushion 17 → 37 ms, capped), and the test recorder saw 766 Windows-flagged discontinuities |
| Recovery | Automatic and immediate when the load ended: both directions back at exactly 1000 packets/s, 0 dropouts, no restart |

Interpretation: Tidepool's own threads met their deadlines throughout, even under full load. Saturating every core at normal priority stalls the virtual USB path inside Windows (usbip-win2 + usbaudio), which isn't real-time scheduled the way a hardware USB controller is. Physical devices are unaffected. Comparison of mitigations below.

## Virtual-device transport (2026-11-26)

| Check | Result |
|---|---|
| Transport self-test, 25 s, 1-packet URBs ×3 | 997 packets/s each way, median 4.55 ms, 0 mismatches in 1,196,447 frames |
| Multi-packet URBs (4×2, 10×3) | Bit-exact after switching to per-packet pacing (the first version failed: about 2,500–4,000 mismatches per 5 s) |
| Real Windows driver path | Done (below) |
| Latency on the Scarlett's speaker output | Not needed: the user listens on the onboard headphones, which were measured instead (PERFORMANCE.md). The Scarlett's output stays at 44.1 kHz, so it rejects 48 kHz shared streams (0x88890008); that's explained in TROUBLESHOOTING.md |
| usbip-win2 with Secure Boot + HVCI | Drivers load; virtual controller OK |
| Attach Tidepool cable over 127.0.0.1 | Speakers/Microphone (Tidepool Virtual Cable 1) endpoints appear, 2 ch 48 kHz; no admin needed |
| Round-trip latency through cable (silent test) | 143 ms → **67–74 ms** after fixing a loopback backlog bug; consistent ±2 ms; 6/6 clicks every run |
| Two cables, cross-talk | 0/6 clicks leaked either way; −140 dB |
| Server cost while streaming both ways | 0.093% of total CPU, 5.6 MB RAM |
| Default devices | Windows switches defaults to a newly attached cable; detaching restores them. In the engine, the guard restores them right away once the user allows it (above) |
| UAC2 cable (`--uac2`) | Binds to usbaudio2.sys on first attach; only the MS OS string descriptor stalled; 6/6 clicks; 78–85 ms round trip |
| Engine periods on the cable endpoint | default = min = max = 480 frames (10 ms); headphones: min 128 |

### Transport comparison under stress (2026-11-27)
Three silent 5½-minute runs, identical except for the cable settings: 1 minute normal, then 16 busy loops on all cores for exactly 90 s, then recovery. Same signal path as the stability runs.

| usbip-win2 receive mode | Tidepool hears the cable via | Dropouts (all in the stress window) | Windows-flagged discontinuities | Tap-bridge underruns | Playback packets during stress |
|---|---|---|---|---|---|
| zero-copy (usbip-win2 default) | loopback tap | 4,710 ms | 331 | 128 | ~970/s (deficit) |
| zero-copy | USB stream | 2,901 ms | 141 | 82 | ~980/s |
| **low-latency** | loopback tap | **9 ms** | **0** | 2 | **~1,010/s (none missing)** |

All three: 0 ms of dropouts outside the stress window, 0 output glitches, mic and cable-recording bridges 0 underruns, pacer ≤ 3 ms late. The cushion shrank back after the stress as designed (tap: 37 → 34 ms in 3 min for zero-copy, 19 → 17 ms for low-latency).

**Result:** usbip-win2's low-latency receive mode makes the virtual USB path robust under full CPU load, at no latency cost (DRIVER.md). It's now Tidepool's default (`virtual_devices.usbip_receive`, API `set_usbip_receive`), together with the loopback tap.

## With the user's real apps (2026-11-27)
Final configuration: Low output queue, low-latency receive mode, loopback taps. Routing: Game cable → Game strip → A1 (headphones); Microphone → B1 Chat → Chat cable.

| Check | Result |
|---|---|
| Microphone end to end (the user speaking) | ✅ Speech peaks −17 to −22 dBFS on the Microphone strip, identical on B1 Chat; A1 silent (mic not routed to the headphones). Between phrases the input is exact digital silence (−140 dB), not a noise floor, which suggests a gate upstream (driver or Windows enhancement) |
| Firefox → Speakers (Tidepool Game) (set in Windows' volume mixer) | ✅ Plays on the headphones through Tidepool (Game strip −10 to −17 dB → A1). 0 output glitches; 1–2 tap-bridge underruns at stream start |
| Discord input = Microphone (Tidepool Chat) | ✅ The user confirmed it works; the Chat cable's recording side streams with 0 underruns |
| Sleep / wake with both apps running | ✅ Streams stopped when the PC slept. On wake, the engine rebuilt by itself within 2 s. Both cables stayed attached (the localhost connection survived), every bridge was at 0 underruns after wake, and Firefox and Discord resumed without anyone touching them. Windows defaults unchanged |
| Found: a bus feeding a cable nobody records counted "overruns" (34,000 while Discord wasn't using it) | Harmless, but misleading. **Fixed**: a full ring counts as an overrun only while its consumer is pulling |

## Phase 2, step 1: routing graph (2026-11-27)
Unit tests: proto (submix ordering and loop refusal, feedback through a cable refused, including via a submix; mix-minus inclusion/exclusion and cleanup; route options and bus settings; cable rename gives a new USB serial) and engine (submix at send level, pre-fader send ignores the fader but not mute, all five channel modes, mix-minus bus, bus mono + output delay with the meter before the delay).

Live, in the running engine, silent (a temporary test-tone strip and two device-less buses, removed afterwards):

| Check | Result |
|---|---|
| Submix: tone → Test Sub → Test Main at −6 dB | Test Sub −20.0 dB, Test Main **−26.0 dB** |
| Pre-fader route with the strip fader off | Still −20.0 dB on the bus |
| Mix-minus bus excluding mic, game and music | Exactly the tone, −20.0 dB |
| Route a cable strip to a bus playing into the same cable | **Refused**: "feedback loop: "music/browser" hears Aquaglass/Browser, and its audio reaches "Test Main", which plays into Aquaglass/Browser" |
| Bus A → B → A | **Refused**: "these bus sends would form a loop" |
| Inspector → Routing (strip and bus) | Renders correctly (screenshots): Pre/Post, channel mode, level and delay per route; send-to-bus list, mix-minus switch with per-strip chips, sync delay, mono |

Found while doing it: a cable the user had renamed kept its old name in Windows, so Tidepool couldn't match its endpoints by name and fell back to the slower USB tap. **Fixed:**
- Cables are now matched by USB serial number, read through the endpoint's USB function and its parent device.
- Renaming a cable gives it a new serial, so Windows shows the new name. Apps then pick the renamed cable once.

Verified: the user's "Aquaglass/Browser" cable reappeared under that name. Windows briefly made it the default, and the guard restored the defaults within milliseconds, without asking again, because permission had been granted.

## Phase 2, steps 2–3: per-app strips and app devices (2026-11-27)
Per-app strip, live and silent. The stand-in "app" is a copy of Tidepool's program named `tp-probe-app.exe`, playing a −40 dBFS tone into the Chat cable's playback side, which nothing taps:

| Step | Result |
|---|---|
| Strip on app `tp-probe-app`, app not running | "App tp-probe-app (not running)", silent |
| App starts | Picked up automatically (pid shown), strip level **−40.0 dB** |
| App exits | Back to "not running", silent |
| App starts again (new pid) | Picked up again, −40.0 dB |
| App strip for `tidepool-engine` | **Refused**: "Tidepool can't capture itself (that would loop its output back in)" |

App devices ("Plays to" on the Apps page):
- The Apps page lists each app's current device; screenshot verified.
- Tidepool's own streams are hidden from the list.
- Changing an app's device goes through `IAudioPolicyConfigFactory` (the interface Windows' App volume and device preferences page uses), and only after the user allows it in a new, separate permission prompt.
- **Verified by the user with Firefox**: they allowed the permission prompt, and Firefox moved to Speakers (Aquaglass/Browser) without restarting (engine log: "app 3392 now uses Speakers (Aquaglass/Browser)").

## Phase 2, step 4: partial rebuilds (2026-11-27)
- Unit test: a mixer swap moves a running input into the rebuilt mixer and keeps it flowing, while the new mixer's routing (an added strip, a new route) takes over immediately (0.25 + 0.125 = 0.375). The old mixer comes back to the control side to be freed.
- Live: a −60 dBFS tone strip fed a temporary bus playing into the Game cable's recording side, and a recorder listened for 52 s while a strip was added and removed and a bus was added and removed. Result: **0 ms of dropouts, 0 discontinuities**. The engine log shows four "updated audio streams (unchanged ones kept running)" and no full restart.
- The user's streams during the test: 0 output glitches, mic bridge 0 underruns.

## Phase 2, step 5: sample-rate conversion (2026-11-28)
Virtual cables are 48 kHz devices. Before this step the engine had to run at 48 kHz to use them; now cable strips and buses work at any engine rate, converted by Tidepool's own resampler in the clock bridge (64-tap windowed sinc, Kaiser window).

| Check | Result |
|---|---|
| Resampler accuracy (unit tests) | 48→44.1 kHz and 48→96 kHz: error below −70 dB against the ideal signal. 23 kHz going to 44.1 kHz (has no place there): removed to below −60 dB. DC passes exactly |
| Rate-converting bridges (simulated clocks, 120 s each) | 48 kHz USB cable packets into a 44.1 kHz engine at +40 ppm: 0 underruns, 0 overruns, residual −71.9 dB. 96 kHz engine into a 48 kHz cable at −30 ppm: 0 / 0, residual −81.3 dB |
| Whole engine, real time (silent: two cable ports driven in-process, no Windows device opened) | 1 kHz played into cable "Game" → strip → bus → cable "Chat", 8 s per rate. 44.1, 48 and 96 kHz all: both streams OK, **0 underruns**, full level out, every 5 ms window clean (worst −62 to −67 dB, median −74 to −78 dB), pitch within 41–82 ppm (under 0.15 cents). 48 kHz (no conversion) measures the same, so conversion adds no audible error. Run twice, same result |
| CPU cost | 0.21–0.25 % of one core per converted stereo stream (60 s of audio in 127–148 ms) |
| Latency added | 32 input frames (0.67 ms at 48 kHz), only on bridges whose two rates differ; same-rate bridges keep the cubic interpolator |
| User's setup after the change | Restarted at 48 kHz: microphone, both cable taps, headphones (clock) and the Chat cable all OK; default devices unchanged |

The endpoint-loopback tap of a cable now opens at the cable's own 48 kHz (no Windows resampling) whatever the engine rate. Not yet tried on the real cables at 44.1 or 96 kHz: that means restarting the user's audio at another rate, so it waits for their OK.

## Phase 3: multichannel and high-rate cables (2026-11-28)
UAC2 cables now take 2, 4, 6 or 8 channels at 44.1–192 kHz. UAC1 stays 48 kHz stereo.

| Check | Result |
|---|---|
| Packet sizes | Every UAC2 format fits one packet of at most 1024 bytes. Stereo up to 96 kHz and 4 channels at 44.1 or 48 kHz keep 1 ms packets (as measured before); the others (6 or 8 channels, 4 channels above 48 kHz, stereo above 96 kHz) use 125 µs packets (bInterval 1), like real high-speed interfaces |
| USB/IP server, live over TCP (no Windows) | 7.1 at 96 kHz: 80 microframes take 10 ms of bus time, 11–13 frames per microframe, 8-channel loopback bit-exact. 44.1 kHz: exactly 4410 frames per 100 packets, each 44 or 45 |
| Cable port | 8-channel cable: a strip on channels 7-8 and one on Auto (1-2) each get their own pair; buses on 1-2 and 5-6 land on their pairs; unfed channels are exactly silent |
| Whole engine, real time (silent, in-process) | Engine 48 kHz. Cable "In" 6 ch at 44.1 kHz, 125 µs packets: its channels 5-6 reach a strip. Cable "Out" 8 ch at 96 kHz: that strip's bus fills channels 3-4 (full level, channel 6's inverted signal on channel 4 exactly), a −20 dB test tone's bus fills 7-8. Channels 1-2 and 5-6 exactly silent. 0 underruns on all three streams; worst 5 ms window −56 to −62 dB (ch 3-4, two resampling steps) and −70 to −86 dB (ch 7-8) |
| Your existing cables after the update | Loaded unchanged as 48 kHz stereo; restarted with mic, both taps, headphones and the Chat cable OK |

### On Windows, with a temporary test cable (2026-11-28, user's OK)
A UAC2 cable "Tidepool Test 71" was attached, tested silently (−40/−60 dBFS, nothing routed to the headphones) and removed. Windows made it a default device on attach; Tidepool switched the defaults back within a second each time.

| Check | Result |
|---|---|
| Windows accepts the device | Speakers side: 8 ch at 96 kHz on the first try (usbaudio2, 125 µs packets) |
| Recording side as a microphone (first descriptor) | Device format 8 ch / 96 kHz, but Windows' default capture processing gave apps **stereo 48 kHz** (the mic effects only output stereo). Discrete channels instead of 7.1 positions didn't change that. **Fix: the recording side is a line input** ("Line (name)"): apps then get all 8 channels at 96 kHz in shared mode |
| Playback side → strip (channels 5-6 of the 7.1 cable, via Windows loopback, converted to the 48 kHz engine) | Tone on channel 5: strip left at exactly −40.0 dB, right silent. Channel 6: right only. Channel 1: nothing. 0 underruns |
| Bus → recording side (bus on channels 7-8, recorded like an app) | ch 7 and ch 8 at −63.0 dBFS RMS (the −60 dBFS-peak tone), ch 1–6 exactly silent; 20 s, **0 ms of dropouts, 0 discontinuities**; 0 underruns/overruns |
| Same device, new format | Windows keeps its cached format: the endpoint still showed 8 ch / 96 kHz after a switch to stereo, and opening it failed (0x88890008). So each format needs its own device |
| New device, same name | Windows numbered it: "2- Tidepool Test 71", "3- …", "4- …", even with the old device fully removed first. It remembers names of hidden devices |
| Fix: each format has its own serial and name | 6 ch 44.1 kHz → "Speakers/Line (Tidepool Test 71 6ch 44.1k)"; 8 ch 96 kHz → "… 8ch 96k", no numbering. Back to 6 ch 44.1 kHz: Windows reused the first device, **same endpoint IDs** (apps keep their choice), right format, streams open |
| After removing it | No test endpoints left; defaults still Headphones and the Scarlett microphone; the user's streams OK throughout |

The user's own cables are UAC1 (48 kHz stereo): their serials, names and "Microphone (name)" endpoints are unchanged by all of this.

## Phase 4: routing matrix and patchbay (2026-11-28)

| Check | Result |
|---|---|
| Matrix logic (unit tests) | A route shows its level and badges ("-6 dB", "20 ms"); a mix-minus bus shows the mic as "auto" and an excluded input as excluded; after A1 → A2, the A2 → A1 cell is refused with the reducer's loop message; a bus can't feed itself |
| Patchbay logic (unit tests) | A submix bus sits a column left of the bus it feeds; outputs on the right; every cable runs left to right; clicking 3 px from a cable selects it, empty space selects nothing; output cables aren't selectable; drop targets are buses and outputs, not inputs |
| Build cost | 48 inputs × 24 buses (16 of them cables, with loop checks): 77 nodes, 199 cables, 1,728 cells in 20.7 ms. Rebuilt only while the Routing page is open |
| Rendering (screenshots of a second window on the user's real config) | Matrix: Microphone → A1 Main and B1 Chat, Game and music/browser → A1 Main, the submix grid with its impossible diagonal; selected cell outlined, editor bar with level, delay, pre/post, channels, Disconnect. Patchbay: 3 inputs, 2 buses, 6 outputs (the two in use highlighted), selected cable in white |
| Idle cost, patchbay open | 0.31 % of one core, 26.2 MB (same as the other pages) |
| Interaction | Not clicked in the live window: every click would change the user's real routing. Click, drag and drop map onto the same reducer commands as the mixer and inspector, which are unit-tested; the user can try it on the Routing page |
| Mixer capacity (engine benchmark, every effect on) | 32 strips × 16 buses: 4.3 % of one core. 128 × 64 (the new maximum): 17.4 % |

### Phase 4 polish, tested live (2026-11-29)
A second window (from `target/diag`) received posted mouse and key messages: only moves, scrolling and keys that change nothing in the mix. Connections were never clicked in a window showing the user's real mix. A display-only demo mode (`--dev-demo-mix 48x24`: the window ignores the engine's config and sends no commands) gave large mixes to scroll.

| Check | Result |
|---|---|
| Drag a patchbay box | "Game" moved exactly 200 px down; its cable followed during the drag (11 moves, the pointer grab held while the box list updated in place); position saved to `ui.json` ([24, 284], on the 4 px grid); "Reset layout" appeared |
| Reset layout | Box back in its automatic place, saved positions emptied, button hidden. The user's routing unchanged throughout |
| Keyboard | Click on a connected cell (selection only) → Down, Down, Right moved the focus outline to Browser → B1 Chat; Escape closed the editor; nothing connected or removed |
| Fixed headers (48 × 24 demo) | Scrolled down and right: bus names stayed on top and input names on the left, aligned with the cells |
| Rendering cost | See PERFORMANCE.md. Found and fixed: the page rebuilt on every status update (7 % of a core idle at 48 × 24, now 0.31 %), and canvas-sized cable paths made scrolling cost a whole core (now 40 % at 48 × 24, 10 % at 16 × 8) |

## Phase 5, step 1: effect chains (2026-11-29)

| Check | Result |
|---|---|
| Model (unit tests) | New strips: gate, EQ, compressor, all off; buses: EQ. Add (starts on), move, duplicate (new id, same parameters), mix clamped to 0–1, enable, bypass, remove; wrong-type replace and unknown parameter refused; the old gate/EQ/compressor commands edit the first effect of their type and add one if missing; at most 16 per chain; effect edits never reopen streams. Every parameter of every type: defaults in range, values clamped to the maximum. Wire format: `{"id":7,"enabled":true,"type":"compressor","threshold_db":-18.0,...}`, missing `enabled`/`mix` default to on/1 |
| Migration (unit test) | A config from before chains: the gate (on, −40 dB), EQ (on, 90 Hz high-pass) and compressor (off, 4:1) become chain entries with their settings; new ids clash with nothing; the old fields aren't written back; saved and loaded again, identical |
| Migration of the user's real config (on a copy, before an engine with chains loads it) | All four strips (Microphone, Game, Browser, Music) and both buses migrate: every on/off state, gate threshold, compressor ratio and EQ band (frequency, gain, including the Browser strip's EQ) carried over; everything else unchanged. `TIDEPOOL_TEST_CONFIG=<copy> cargo test -p tidepool-proto -- --ignored migrates_a_real_config` |
| Audio (unit tests) | Order matters (EQ then compressor vs compressor then EQ give different levels, as expected); bypass and disabled effects leave audio untouched and disabled effects stop processing; 50 % wet blends halfway; switching off fades out, no jump; a message for a moved effect is ignored; a rebuilt chain keeps a compressor's state (still reducing after the change, unlike a fresh one) |
| Mixer (unit test) | A chain sent through the allocation queue doubles the level as configured (+6 dB EQ); the old chain comes back through the trash queue with its kept effects moved out |
| Chain overhead | 128 × (gate, EQ, compressor) for 2 s of audio: chain 258–269 ms, the same processors called directly 260–262 ms: no measurable overhead |
| Effects tab (screenshots, demo window) | Chain rows with switch, name, summary, move up/down, duplicate and remove icons; Bypass; "+ Add effect"; the selected compressor's editor: Mix, Threshold, Ratio, Knee, Attack, Release, Makeup. Found and fixed: the panel's filler took half the height from the tab's scroll area; symbol glyphs missing from the font were replaced by line icons |

## Phase 5, step 2: remaining built-in effects (2026-11-29)

Each effect is tested on its own, with sines or impulses whose output can be measured (`crates/dsp`, 15 new tests), then all 18 types together through the real chain (`crates/engine`).

| Effect | What the test checks |
|---|---|
| Filter | 12 dB/octave high-pass at 200 Hz: below −20 dB two octaves down, flat (±0.2 dB) at 2 kHz; 24 dB/octave: below −44 dB; the 4th-order Butterworth is −3.01 dB at its cutoff (±0.05); a notch removes its frequency (below −30 dB) |
| Graphic EQ | +6 dB at 1 kHz measures 6 dB (±0.3) while 63 Hz stays flat; a flat EQ has no active bands, so it costs nothing |
| Stereo width | 0 % gives mono; 200 % doubles the side signal (exact values) |
| Phase / alignment | The right channel is inverted and the left delayed by exactly 48 frames (1 ms), sample-exact |
| Expander | Static curve: 10 dB under the threshold at 2:1 gives 10 dB more cut, limited by the range; a −50 dB tone comes out at −60 dB (±1) once settled |
| Limiter | Bursts up to +6 dBFS with single-sample spikes never exceed a −6 dB ceiling. Quiet audio comes out unchanged, exactly 72 frames (1.5 ms) later. A loud sine stays clean: 3rd harmonic below −40 dB, so the limiter rides the gain and doesn't clip |
| De-esser | A loud 8 kHz tone is turned down 8–13 dB (range 12 dB); 300 Hz and a quiet 8 kHz tone change less than 0.3 dB |
| Multi-band compressor | With ratio 1 the three bands sum back flat (±0.2 dB) at 60 Hz–9 kHz, including at both crossovers; a loud 80 Hz tone is compressed by over 10 dB while a 6 kHz tone is untouched (±0.3 dB) |
| Auto gain | −32 dB and −10 dB inputs both end at the −20 dB target (±0.5); −40 dB is lifted only by the 12 dB maximum; silence holds the gain |
| Loudness | The meter reads a −20 dBFS 1 kHz stereo sine at −17 LUFS (±0.7, as BS.1770 predicts); the normaliser brings it to −23 LUFS (±0.7) |
| Bass enhancer | A 60 Hz tone gains 2nd and 3rd harmonics and keeps its fundamental; a 2 kHz tone is untouched |
| Exciter | A 3 kHz tone gains a 9 kHz harmonic; a 200 Hz tone is untouched |
| Delay | First echo at exactly 100 ms, the second at half level (50 % feedback), nothing in between; ping-pong puts the first echo on the left only and the second on the right only |
| Reverb | A large room's tail at 1 s carries over 10 × the energy of a small room's, and it still dies away (under 20 % by 2.8 s); always finite |
| Pitch shift | +12 semitones turns 440 Hz into a tone where 880 Hz is over 4 × stronger than 440 Hz; at 0 semitones steady input passes at unity, delayed by half a grain (1200 frames) |
| All types, through the chain | Noise, a loud sine burst (+3.5 dBFS), silence and quiet noise at 44.1, 48 and 96 kHz, with every parameter at its minimum, default and maximum: always finite and never runaway (peak under 64). Costs in PERFORMANCE.md |
| Parameters (proto) | Every type round-trips through JSON and has a summary and unique parameter keys; every default is in range and every key clamps to its maximum; unknown keys (`g11` too) are refused; filter type set by index; the limiter and pitch shift report their delay (72 and 1200 frames at 48 kHz), the reverb none |
| Editor (ui) | Every slider of every type maps to its range and back (minimum and maximum exact) |
| Effects tab (screenshots, demo window: `--dev-demo-mix 4x2 --dev-select strip:5 --dev-tab 3 --dev-fx N`) | A chain of gate, EQ, compressor, filter, de-esser, multi-band compressor, limiter and reverb, with readable summaries ("High-pass 80 Hz", "above 6.0 kHz, up to 10 dB", "splits at 200 Hz and 2500 Hz", "room 60 % · 25 % wet"); the multi-band and reverb editors with their sliders and units |

## Phase 5, step 3: sidechain compression and ducking (2026-11-29)

| Check | Result |
|---|---|
| Ducker (dsp) | A key at −20 dBFS turns a steady signal down by 12 dB: about 7.6 dB after one 20 ms attack time, 12 dB (±0.01) after 200 ms, held while the key lasts. After the key stops it stays down for the 300 ms hold, is coming back after 1 s, and is within 0.2 dB of unity after 4 s. A key below the threshold, or no key, leaves the signal bit-exact. Losing the key while ducked comes back smoothly, with no jump |
| Sidechain compressor (dsp) | A −40 dB input keyed by a −8 dB signal (12 dB over a −20 dB threshold at 4:1) comes out 9 dB down (±0.5); a loud input with a silent key is untouched, bit-exact |
| Key taps (engine) | A tap returns exactly the last N frames for blocks of 5 to 2048 frames, across the ring's wrap; silence before anything was written; only key sources get a tap; a missing tap reads as silence; config ids map to mixer slots |
| Keyed effects in a chain (engine) | Ducker and compressor keyed through the bank: a silent key leaves −26 dBFS untouched, a loud key turns it down by more than half; the same effect without a key ignores the bank |
| Mixer, end to end (engine) | Music listed before the microphone and ducked under it: the microphone is processed first, so the music is already 12 dB down within the first 480-frame block. Muting the microphone brings the music back up; pulling the microphone's fader down to −60 dB doesn't (the key is before the fader) |
| Key set while running (engine) | What the engine sends for `SetEffectKey`: a tap through the allocation queue, then the ducker's settings with its key. The music ducks; when the key is removed, the music comes back and the tap returns through the trash queue to be freed off the audio thread |
| Model (proto) | Keys to another strip or a bus accepted; to itself, to a missing strip, or on an effect type without a key input refused; not a stream change. Wire format `"key":{"kind":"strip","id":N}`, left out when there's none; duplicates keep the key. Key order puts the microphone before the music even when the music is listed first; a key cycle still lists every strip once. Removing the key strip clears the keys; loading drops keys to missing strips, to itself and on types without a key input |
| Editor (ui) | Key choices: None, the other strips, the buses (never the effect's own strip). The note under the picker asks for a key when ducking has none, names the key when it has one, and says when a key reacts one block late (a strip keyed by a bus) |
| Effects tab (screenshot, demo window: `--dev-demo-mix 4x2 --dev-select strip:9 --dev-tab 3 --dev-fx 3`) | The second input's chain ends with Ducking, its row reading "key Microphone · down 12 dB…"; the editor shows Key (sidechain): Microphone with "Turned down while Microphone is above the threshold.", then Mix, Key above, Turn down by, Attack, Hold, Release |

## Phase 5, step 4: noise suppression (2026-11-29)

| Check | Result |
|---|---|
| RNNoise port (rnnoise) | 300 frames of a voiced tone in bursts over broadband noise through `crates/rnnoise` and through the published `nnnoiseless`: largest output difference 0 on the 16-bit scale, same voice probabilities |
| Framing (dsp) | Blocks of 240, 336, 480, 512 and 960 frames into 480- and 256-frame hops: a pass-through comes out exactly `hop − gcd(block, hop)` frames late (240, 432, 0…), with no gaps. Blocks that change size (480, 240, 100, 700, 2000) add delay once and stay continuous |
| Latency (dsp) | With no reduction, both modes are a pure delay: an impulse comes out at exactly the reported `latency_frames()`, unchanged in level, for blocks of 240, 480 and 336 frames; never more than the stated maximum |
| Steady noise (dsp) | Hiss at about −40 dBFS with a 20 dB limit: down 15–21 dB once learned. A −20 dBFS 1 kHz tone in it keeps its level within 1 dB |
| Voice (dsp) | Steady noise alone: with a 12 dB limit, down 9–13 dB (the limit holds); with 30 dB, RNNoise takes white noise down about 22 dB by itself. Voice probability for noise stays below 0.5. Off 48 kHz, Voice runs as Steady |
| Robustness (dsp) | Switching mode back and forth every 50 blocks with loud noise: always finite and bounded |
| Through the chain (engine) | Every parameter at its minimum, default and maximum, at 44.1, 48 and 96 kHz: finite, no runaway (the all-types test) |
| Editor (ui) | Notes: Voice at 48 kHz says it works on the mono mix and adds up to 20 ms; at 44.1 kHz it says it runs as Steady noise; the limiter's note says 1.5 ms; effects without delay get no note |
| Effects tab (screenshot, demo window: `--dev-demo-mix 4x2 --dev-select strip:17 --dev-tab 3 --dev-fx 3`) | Input 3's chain ends with Noise suppression ("Voice, up to 30 dB"); the editor shows the note, Mix, Type: Voice, Most reduction 30.0 dB |

## Phase 5, step 5: presets (2026-11-29)

| Check | Result |
|---|---|
| Factory presets (proto) | Every parameter key they set exists and every value is already in range; keys unique; spot checks (the heavy compressor is 6:1, the telephone EQ has 3 active bands, flat has none) |
| Reducer (proto) | Save an effect preset, change the effect, load it back: the settings return and the effect stays off as it was; saving under the same name updates it. Refused commands (a compressor preset on a gate, an unknown factory key, a blank name, a missing strip, a missing preset, an empty import) leave the config exactly as it was, id counter included. A factory chain replaces the chain with new ids and switches bypass off. The ducking chain connects to the strip called Microphone and never to its own strip. A saved chain keeps its key by name; renames refuse clashes; adding one effect from a factory reverb gives it the preset's 30 % mix. Exported and imported twice into another mix: names become "Under mic (2)" etc., and the key connects to that mix's Microphone. A hand-edited config: an out-of-range ratio clamped (500 to 20), an empty name named, an id clashing with a strip given a new one. Configs from before presets load with none |
| File format (proto) | Round trip; `"tidepool_presets": 1`; newer versions refused ("made by a newer Tidepool"); other JSON and non-JSON refused with a readable message; names trimmed, at most 64 characters, " (N)" for clashes |
| Window (ui) | Menus list the user's presets first ("Yours: Mine"), then factory ones; the compressor menu has the three factory compressor presets; a type with no presets has none (the menu is hidden). Import is checked on a copy first and reports "Imported 1 effect preset and 1 chain preset from mine.json."; Settings → Presets lists chains ("Chain · 3 effects") and effect presets by type |
| Effects tab (demo window, clicks posted to that window only) | "Load a chain preset…" lists "Yours: My voice chain" then the six factory chains. Picking "Voice: clean" asks "Replace this chain with "Voice: clean"? Its 8 effects and their settings are replaced." with Cancel/Replace; Cancel clears it. "Save chain…" opens a name field filled with "Microphone chain", selected. The selected compressor shows "Load a preset…" and "Save preset…" |
| Settings → Presets (demo window) | Import… and Export…, "1 effect preset and 1 chain preset of your own…", rows "My voice chain · Chain · 8 effects" and "My squash · Compressor" with Delete. The Windows file dialogs themselves weren't opened in testing (they need clicks on the desktop's dialog) |

## Phase 6, step 1: multitrack recording (2026-11-30)

| Check | Result |
|---|---|
| WAV files (engine) | 24-bit PCM: 44-byte header, sizes and bytes per second right, half scale = 4194304, overs clamped to full scale, NaN written as silence. 32-bit float: format 3, 18-byte fmt, `fact` chunk with the frame count, overs kept. The header is correct when rewritten mid-recording |
| Taps (engine) | Three tracks over four blocks: each gets exactly its frames; a track whose strip isn't in the mixer records silence; a full ring counts what it lost |
| Mixer, end to end (engine) | A strip recorded before its −20 dB fader (0.25 in, 0.25 recorded), the bus as heard (0.025), a muted strip and a missing one as silence, all exactly 4800 frames after 10 blocks. After a rebuild that puts a new strip in front, the recording moves to the new mixer and follows the microphone into its new slot, and the other tracks keep pace. Stopping hands the taps back through the trash queue |
| Recording to disk (engine; files under `target/test-recordings`) | Two tracks with the same name become "Mic_ 1.wav" and "Mic_ 1 (2).wav" (a colon cleaned out). 50 blocks, then a simulated engine restart (`reattach`), then 50 more: exactly one second recorded, the file holds 48 000 × 6 bytes, the audio after the gap comes from the new taps, and the status notes "1 short gap". A second recording with the same name gets "Take (2)"; no tracks is refused. An engine that never comes back: the writer finishes the files after 10 s with "stopped: the audio engine stopped" |
| Settings (proto) | Tracks that no longer exist dropped, duplicates removed, a blank folder means the default; file names cleaned (forbidden characters, trailing dots, reserved names like CON) |
| Record page (ui) | Times ("4:05", "1:02:03"), sizes ("41.2 MB"), every strip and bus listed with its switch and, while recording, its file's size; toggling adds or removes a track; the line under the time ("2 tracks · 3.0 MB", "Last recording: 1:05, 2 files in …") |
| Record page (screenshot, demo window `--dev-demo-mix 4x2 --dev-page 6`) | Start recording, 0:00, folder with Open folder / Change…, format, the inputs and outputs with Microphone and A1 Main switched on |
| Live recording | Not run yet: it would record the user's real audio, so it waits for the user's OK |

## Phase 5, step 6: live editors and latency compensation (2026-12-02)

| Check | Result |
|---|---|
| Per-effect readings (engine) | Two readings in one frame give the deepest reduction (−6 dB), the loudest level (−20 dB) and the latest state; an effect that's off reports nothing; peaks reset when read, states stay; an automatic gain (−4.5 dB) comes through |
| Through a chain (engine) | A −6 dBFS sine: the gate reports open, the compressor reports reduction and its detector at −6 dB (±0.5), the switched-off limiter reports nothing and adds no delay |
| Partial mix of a delaying effect (engine) | A limiter (1.5 ms lookahead) at 50 % mix: an impulse comes out once, whole, exactly 72 frames later, and nothing at its original time. Before this step the dry half came out at once: two half impulses, a comb filter. Found while testing: the dry line has to start at the effect's own delay, not glide to it |
| Keeping inputs in sync (engine) | Microphone delayed 720 frames by noise suppression, another input routed to the same aligned bus: the other input is delayed 720 frames, the microphone 0; a bus without the option, or an input not routed there, gets none |
| Curves (ui) | Compressor 3:1 above −18 dB: unity well below, 2 dB out per 6 dB in above the knee; gate: down by its range below the threshold; limiter: flat at the ceiling. Graphic EQ +6 dB at 1 kHz reads +6 there and is flat at 40 Hz; the default filter is −3 dB at its 80 Hz corner and flat above |
| Readings and dragging (ui) | −6 dB reduction fills a fifth of the 30 dB bar; the level dot sits at −12 dB = 80 % across; gate "Open"; auto gain "Gain +4.2 dB"; "This chain adds 15.0 ms of delay right now."; a dragged row lands where it's dropped, clamped to the chain |
| Editor (screenshots of demo windows, scrolled with wheel messages posted to that window) | Compressor: reduction bar and its transfer curve; filter: its 80 Hz high-pass response; bus Routing tab: "Keep inputs in sync" with its explanation. Found and fixed: the curves filled only a centred square of their graph (Slint paths keep a 1:1 aspect unless told to fill). The Equalizer tab's curve had the same problem. After the fix the compressor curve spans the whole graph (x 1042–1322 of 1040–1323, measured on the screenshot) |
| Debug builds | Found that the full-size mixer benchmark failed in an unoptimised build (216 % of a core); it now runs in release builds only. Everything else passes in both |

## Phase 5, step 7: VST3 hosting (2026-12-03)

No VST3 plugins are installed on the dev machine (neither standard folder exists), so everything runs against **Tidepool Test Gain**, a small VST3 plugin built in the project (`crates/vst3test`): gain, a real delay it reports as latency, a plain window of its own, and two switches that crash or hang it on purpose. The host links it in as `builtin:test-gain`; it's also built as a real `.vst3` DLL.

| Check | Result |
|---|---|
| Loading (host) | The test plugin's effect is listed and its controller class isn't; its four parameters come with the plugin's own value text ("1.00", "0 samples"); latency 0, then 48 samples after setting 0.01; a second instance restored from the saved state has the same gain and latency, and its controller shows the processor's values |
| Audio round trip (host process) | Twenty 256-frame blocks through shared memory: the output is the input exactly 512 frames (the prefill) later, sample for sample. Half gain applies to blocks processed after the change |
| Parameters with no audio | Found while testing: with no audio flowing, a changed parameter reached the plugin's controller but not its processor, so the saved state still had the old value and a restart lost it. The host now passes edits to the processor with a zero-length `process` call when idle (as VST3 hosts do), and the state has them |
| Crash and hang (host process) | "Crash" on: the host process ends (abnormal exit) and the test, holding the engine's end of the channel, carries on; "Hang" on: the heartbeat stops while the process stays up |
| Plugin window | Opens at the plugin's size (320 × 180 client area), comes forward when opened again, closes, and closes with the process. Tests keep it hidden (`TIDEPOOL_EDITOR_HIDDEN`), so nothing appears on screen |
| A real `.vst3` from disk | The test plugin's DLL packaged as a bundle (`Tidepool Test.vst3\Contents\x86_64-win\Tidepool Test.vst3`): scanned, loaded and run like any installed plugin. Fake `.vst3` files are reported as "couldn't load" |
| Engine link | Output stays aligned through a stall (the host skipped three blocks; its one block of slack covered the first, two went out unprocessed, then exact again); a restart swaps in a new channel at a block boundary and frees the old one; a chain with a plugin that isn't running passes an impulse through delayed by exactly the effect's latency |
| Plugin manager (engine service, real processes) | Starts the plugin and runs it: an impulse comes back after exactly 2 × 480 + 64 frames, with no late blocks. A parameter edit shows the plugin's text ("0.50"); the state is saved a second later, and storing it doesn't restart the plugin. A crash is noticed and the plugin restarted with the saved gain; a hang is noticed within 2 s while audio flows and restarted; removing the effect ends its process. A missing plugin reports "couldn't load" once and isn't retried until restarted by hand |
| Window (screenshots of a demo window) | Found and fixed: menus longer than ten entries spilled past their frame and the extra entries couldn't be reached, so "Add effect" (now 21 entries, the last "VST3 plugin…") couldn't reach its bottom half. The list now scrolls inside its frame. A plugin effect's editor shows its name, "Running · adds 21.3 ms", "Open plugin window", Mix and its parameters (slider, slider, switch) |

## Phase 6, step 2: macro buttons (2026-12-03)

| Check | Result |
|---|---|
| Toggles follow the mix (proto) | "Mute mic" (on: mute the microphone; off: unmute) is off; muting the microphone on its own strip lights it, and a press then unmutes. A push button never lights. "Start recording" is on while recording. With two actions, lit only once both hold |
| Rules (proto) | Hotkeys: Ctrl+Alt+M is fine; M, Shift+M and F5 alone are refused (they'd stop typing those keys everywhere); F13 and Pause alone are fine; unknown keys refused. A button can't hold macro commands or permission changes; names 1–32 characters, at most 32 actions a list, colour `#RRGGBB`. Two buttons can't share a hotkey. Add, move, remove; ids stay unique after a reload |
| Editor (ui) | "Mute an input: Microphone" reads "Mute Microphone" and its opposite "Unmute Microphone"; a route, an output level, a bypass (outputs listed after inputs), a chain preset; nothing picked gives no action; a toggle's off list is the opposites, last first, without the level (no opposite); a removed strip shows "(removed)"; an API-made action shows its command name. Key capture: letters, F13, Pause, Shift+1 → 1; Shift alone waits for the real key |
| Hotkeys (engine service) | On the tray's thread with no tray icon: Ctrl+Alt+Shift+F24 registers; the same combination a second time is reported as taken; a WM_HOTKEY posted to that hidden window (no keys sent anywhere) comes back as the button's press; clearing unregisters |
| Page (screenshots of a demo window) | Four buttons: colours, "Music to stream" lit (its route is on), hotkey labels (Ctrl+Alt+M, F13), toggle/push; the editor with name, colour, toggle, hotkey ("Press the keys…" while capturing), actions and the add-action form |
| Not yet tried live | Pressing a button against the running engine: that engine is the previous build until it's next restarted |

## Phase 6, step 3: channel remapping (2026-12-03)

| Check | Result |
|---|---|
| Inputs (engine) | 4-channel frames: inputs 1 and 2 mixed to mono come out as their sum on both sides; input 3 on the left with 1+4 on the right, exactly; one channel and pairs as before |
| Outputs (engine) | Into a 4-channel device: the pair 3/4 gets left and right and 1/2 stay silent; a pair past the end uses the last two; left to 1 and 3, right to 2 and 3: channel 3 gets the mono mix; stereo and mono devices unchanged |
| Model (proto) | Wire format `{"mode":"mix","left":3,"right":3}` and `{"mode":"pair","first":2}`; an output without `channels` (every config so far) loads as channels 1-2 and is saved without it; no channels picked, or a pair past 32 channels, is refused; a cable only offers channels it has |
| Audio page (ui) | A 4-channel input lists Auto, inputs 1–4, pairs 1/2 and 3/4, "1+2 mixed", "3+4 mixed", "Custom…"; anything else shows as Custom. Outputs: nothing to choose on stereo devices; a 6-channel device lists 1/2, 3/4, 5/6 and Custom. Screenshot of a demo window: the Microphone on the Scarlett (4 inputs) as "Mono · 1+2 mixed", with its grid of L/R switches |
| Found and fixed | A multichannel device whose own rate differs from the engine's was opened as stereo through Windows' conversion, so its channels 3 and up were unreachable (they fell back to channel 2). Device errors when opening showed a bare code ("0x88890008") on the Audio page instead of the plain explanation already written for it |

## Phase 6, step 4: WASAPI exclusive mode (2026-12-03)

| Check | Result |
|---|---|
| Sample conversion (engine) | 16-bit: 0, full scale, −full scale, half (16384), an over-range sample clipped, NaN silent; packed 24-bit and 24 in 32 (the value at the top of the container, low byte zero); 32-bit full scale; float passes through. Format blocks: 24-bit stereo at 48 kHz is 6 bytes a frame, 288,000 bytes a second; 24 in 32, 8 channels: 32-byte frames with 24 valid bits |
| Negotiation on the real devices (queries only, nothing opened) | `tidepool-engine --probe-exclusive`: Headphones (High Definition Audio Device): 32-bit stereo at 44.1, 48 and 96 kHz, periods 10 ms default, 2.67 ms shortest. Scarlett Solo 4th Gen: 24-bit stereo at the same rates, 3 ms shortest |
| Audio page (screenshot of a demo window) | "Exclusive" switch on the output that plays into a device; none on outputs with no device |
| Not yet run on a device | Opening a device exclusively takes it from every other app, so the live test waits for the user's OK |

## Phase 6, step 5: surround buses (2026-12-03)

| Check | Result |
|---|---|
| Matrices (proto) | Every layout × position keeps each side's power at 1 (centre and LFE at most 1, "all around" between 0.7 and 1); nothing lands past the layout's channels. Front on 5.1 is L and R only; the centre gets half of each side (a mono source at its own level); side falls back to rear on 5.1 and is the sides on 7.1; centre on quad is the phantom centre; a stereo bus ignores positions. 5.1 to stereo: L = L + 0.707 C + 0.707 rear L, LFE left out; stereo into 7.1 lands on the front; 7.1 into 5.1 folds the sides into the front |
| Mixer (engine) | A strip at [0.5, 0.25] into a 5.1 bus: front gives exactly [0.5, 0.25, 0, 0, 0, 0]; centre [0, 0, 0.375, 0, 0, 0]; LFE channel 4; rear channels 5-6; front and rear 0.707 each. A send from that bus (centre) to a stereo bus arrives as the downmix (0.265 each side), and the 5.1 bus's own meter reads the same downmix. Fader −6 dB and a 1 ms output delay apply to all six channels (silent for 47 frames, then exact levels); a route 12 dB too hot is clamped on every channel. Channel pairs out of and back into 6-channel frames. The existing stereo tests, including the full-size real-time benchmark, unchanged |
| Devices (engine) | A 5.1 bus into an 8-channel device: its six channels, the last two silent; into a stereo device: the downmix |
| Window (screenshots of a demo window) | A1 set to 5.1: its Routing tab shows "Channels: 5.1 surround" with the explanation, and Mono is gone. The microphone's route to A1 has "Speakers: Centre"; its routes to the stereo buses have no speaker choice |
| Not yet heard | No surround speakers on the dev machine |

## Phase 6, step 6: ASIO, an optional GPLv3 module (2026-12-03)

`cargo test -p tidepool-engine --features asio --release` adds the engine test below; everything else runs in the normal suite.

| Check | Result |
|---|---|
| Sample formats (asio) | 16-bit, packed 24-bit, 32-bit, float, double and 16/18/20/24 valid bits in 32: 0, ±0.5, 0.999, −1 come back within one step of the format; over-range clips to full scale; NaN becomes silence; stride and offset address one channel of an interleaved buffer; 0.5 as 24 in 32 is 4,194,304 (right-aligned) |
| Host and driver (asio) | The built-in test driver (2 in, 2 out, 32-bit, 48 kHz, 128 frames) reports its name, channels, buffer sizes, rate and channel names; a second driver can't start beside it. 40 buffer switches with the inputs copied to the outputs: the driver found every output sample equal to the input it gave one switch earlier |
| Engine on the test driver (engine, `--features asio`) | A config with no Windows devices at all: a strip on the driver's inputs, A1 on its outputs. 60 buffer switches later: status "running", inputs "In 1"/"In 2", 128 frames, "32-bit", and every sample came back through the mixer exactly. A driver name that isn't installed: "isn't installed" in the status. The test lists only the built-in driver, so the PC's installed ASIO drivers aren't read |
| Builds | The default build and `tidepool-engined --features asio` both build; the default build doesn't contain the module |
| Not yet run on a real interface | The Scarlett's Focusrite ASIO driver takes the device over while it runs, so that test waits for the user's OK |

## Phase 6, step 7: network audio, VBAN (2026-12-03)

Every test uses the loopback address (127.0.0.1): nothing goes out on the network, and no Windows Firewall prompt appears.

| Check | Result |
|---|---|
| Packets (proto) | 128 stereo frames at 48 kHz in 16-bit, 24-bit and float: header fields back as sent, payload within the 1436-byte limit, samples back within one step. Float fits 179 frames a packet, 16-bit 256. A rate without a VBAN index isn't sent. Refused: a short packet, a text packet, a compressed codec, less audio than the header says, a wrong magic. A hand-made mono packet plays on both sides |
| Addresses and streams (proto) | 192.168.x, 10.x, 127.0.0.1 and 169.254.x are accepted, 8.8.8.8 and names aren't; stream names 1–16 characters. Off by default; a strip and a bus can only use streams that exist; a loopback stream heard by a strip whose audio reaches the bus sending it is refused as a feedback loop; removing a stream leaves its strip and bus with none |
| Threads (engine) | A sender and a receiver on the loopback address: 50 packets sent and received, none lost, and the level arrives in the strip's bridge |
| Through the engine (engine) | A 1 kHz tone at −12 dB on one strip, into a bus sent as VBAN to this PC, received by a second strip: with VBAN off, the strip's status says so and nothing is opened; with it on, the second strip's meter reads the tone's level (within 0.02), and both streams report OK. No audio device is opened |
| Audio page (screenshot of a demo window) | The Network audio card: off, with its explanation; forms for incoming (name, from, port) and outgoing (name, to, port, format) streams |
| Not yet tried | With another device or Voicemeeter on the network (it'll show Windows Firewall's question the first time Tidepool listens on the network) |

## Phase 6, step 8: virtual ASIO feasibility (2026-12-03)

| Check | Result |
|---|---|
| Is a kernel driver needed? | No: an ASIO driver is a user-mode COM DLL that the DAW loads (DRIVER.md, "Virtual ASIO and inserts") |
| The prototype DLL in a host (asio-virtual) | Through `DllGetClassObject` and the class factory, created with its class id as the interface (as ASIO hosts ask): name "Tidepool Virtual ASIO", 2 in and 2 out ("From Tidepool L"...), float samples, 256 frames at 48 kHz. Without Tidepool's shared-memory channel, `init` fails with "Tidepool isn't running, or its virtual ASIO device is off". With it, 40 blocks from a stand-in for Tidepool: the first block back is silence, then each block is exactly the one sent before it. Another class id is refused (CLASS_E_CLASSNOTAVAILABLE) |
| The built DLL file | Loaded with `LoadLibrary`; `DllGetClassObject` and `DllRegisterServer` are exported; the same round trip passes through the loaded DLL |
| Not done | Registering it (`regsvr32`: admin rights, writes HKCR and HKLM), opening it from a real DAW, the engine side |

## Phase 7, step 1: appearance (2026-12-03)

| Check | Result |
|---|---|
| Colours (unit tests) | `#3DDBB5`, `3ddbb5`, `#fa0` parse; `#12345` and `teal` don't. Every swatch is readable as is in the dark theme; in the light theme each is darkened to at least 3:1 against white, and not much more. Navy, black and white end up usable on both themes. Text on the accent: dark ink on seafoam, white on a dark blue |
| Settings file (unit tests) | Every setting round-trips through ui.json (stored to two decimals); a file from before Phase 7 (only `dark` and `accent`) loads as Light with its accent; junk values are ignored or snapped to the nearest choice, and a font that isn't on the list falls back to the system font |
| Fonts (unit test) | DirectWrite finds Arial and not a made-up family |
| Screenshots (demo windows, own settings folder) | Settings page in dark; light theme on the mixer, routing matrix, inspector and Settings (Large text, Compact, Square corners, Bahnschrift); Windows' accent (green on the dev machine) at 125 % scale: the window opened at exactly 125 % of its usual size |
| Reopen window (clicks posted to the demo window only) | Picking 110 % shows "The window uses 100 % until it's reopened" and a Reopen window button; pressing it closed the window and a new one opened on Settings with the same arguments, at 110 % (1513 × 942 instead of 1376 × 859) |
| Demo windows never start an engine | With no engine running (after a Windows restart), every demo window showed "Engine unavailable: not running (this window doesn't start it)" and no engine process appeared |
| Not tested | Following Windows when its light/dark setting changes (that would mean changing a Windows setting); the code path is winit's ThemeChanged event |

## Phase 7, step 2: interface modes and layouts (2026-12-04)

| Check | Result |
|---|---|
| Settings file (unit tests) | Mode, performance, strip width, sidebar labels and pages, inspector width and height, the channel choices and a window per mode round-trip through ui.json; a file from before step 2 loads the defaults; junk (an unknown mode, a 500 px strip, hiding the mixer or Settings, a 5 px inspector, a window too small or for an unknown mode) is ignored or clamped |
| Channel choices (unit tests) | Compact mode shows every channel until one is switched off, and new ones show; minimal mode starts with every input and the first output, then shows exactly what was picked; deleted channels drop out of both |
| Sidebar (unit test) | Pages switched off leave the sidebar in its usual order; the mixer and Settings can't be switched off |
| Screenshots (demo windows, own settings folder) | Compact, vertical (with the inspector underneath, on its Equalizer and Routing tabs, which scroll) and minimal modes; standard mode with narrow strips, no sidebar labels, three pages hidden and performance mode (no meters); the inspector at 460 px |
| Dragging (mouse messages posted to the demo window only) | Dragging the first input's name down 202 px in vertical mode (row pitch 96 px) moved it two places; dragging the inspector's top edge up 127 px made it 547 px tall, and ui.json saved that |
| Window per mode (WM_CLOSE posted to the demo window) | Closing saved the vertical window (680 × 1000) and the minimal one (400 × 374: exactly its seven rows) under their own modes |
| Minimal and performance modes ask for no meters | The window asks the engine for a meter rate of 0, as when it is minimized (read in the code, not measured) |
| Not tested | Switching modes while the window is open (each screenshot opened its mode from ui.json); the top-bar menu and Settings → Interface both call `set_mode`, which saves the old mode's window first |

## Phase 7, step 3: optional features (2026-12-04)

| Check | Result |
|---|---|
| Config (unit test) | A config from before step 3 loads with every part on; switches round-trip; `api_clients` parses as the command's feature name |
| Costs (unit tests) | A named thread spinning for 300 ms is found by its name and measured at more than a third of a core; the test runner isn't taken for Tidepool's window; pipe threads (`tp-client7-r`) map to their client |
| VST3 off (unit test, with Tidepool's test plugin) | Switching it off stopped the plugin's process and its effect passed audio through; switching it on started the plugin again |
| Window (unit test) | Each switch maps to its command (network audio to `set_vban_enabled`); cost lines read "Off: none of it runs.", "Measuring…", "Now: 2.3 % CPU · 2 processes, 85 MB · 2 threads · 2 plugins running" |
| Silent scratch engine (no inputs or outputs, own data folder) | `get_costs` answered for all six parts. With recording off, `start_recording` was refused; with diagnostics off, `get_stats`; with VST3 off, `scan_plugins`. Switching other apps off from a script disconnected that script with the reason, and the next script was turned away at connect (engine log: "turned away an app") |
| Window on that engine (clicks posted to it only) | It connected while other apps were off (recognised by its program file). The Record and Diagnostics pages left the sidebar while those were off and Record came back when switched on. Switching VST3, recording and other apps back on from the card worked |
| A part at work | Two VBAN streams to and from this PC (127.0.0.1) and a silent bus sending one: the card showed the sender's thread at 0.07 % CPU; with a script subscribed to meters, "Other apps" showed its 2 pipe threads and "1 app connected" |
| Not tested | Hotkeys off with a real hotkey set (the code path registers an empty list); a plugin's memory figure with a real plugin |

## Phase 7, step 4: profiles (2026-12-04)

| Check | Result |
|---|---|
| Unit tests | See the table above: rules, ids on import, files and backups, automatic switching, the fade at a switch, the window's layout per profile, the macro action |
| Silent scratch engine (no devices, own data folder) | It made its daily backup at start. Saving "Music", editing (route, fader −6 dB), saving "Streaming" and editing that (renamed the input, −12 dB): each profile's file followed its own edits. Switching back gave "Mic A" at −6 dB, through the partial rebuild ("unchanged ones kept running"). Export, then import: "Streaming 2". A rule "Tidepool-Engine.exe" on Streaming switched to it within 2 s with the status "Tidepool-Engine.exe is running"; when the rule no longer matched it went back to Music; after a switch by hand it stayed. The watcher measured 0.0006 % CPU. A profile hotkey (Ctrl+Alt+Shift+F24) registered without an error, and its press (WM_HOTKEY posted to that engine's tray window only) switched profiles. A macro button with "Switch to a profile" switched. Deleting made a backup first; restoring it brought the profile back and made one of how things were. Bad requests were refused: a backup name with a path, an unknown profile, a name already used (any case), a file that isn't a profile, a macro that renames a profile |
| Another sample rate | A profile at 44.1 kHz and one at 48 kHz: each switch restarted every stream (fade out, stop, start faded in) and the engine ran at the profile's rate |
| Window on that engine (clicks posted to it only) | The top bar showed the active profile. "Switch to" on Music (saved in compact mode) turned the window into compact mode with Music's mix; picking Streaming from the top-bar menu brought standard mode back. Leaving Music stored the compact window's size in Music's file. The Edit panel (name, apps, devices, hotkey, export, delete) and the delete question (answered No: nothing deleted); the backup list; the Features row "Automatic profiles"; the macro editor showing `Switch to the profile "Streaming"` |
| Fixed while testing | The backup list was empty when the window opened straight onto Settings (now asked for on connecting); backup reasons ended with a stray full stop; with every rule removed while switched in, the watcher kept its last pick, so a new rule for the same profile wouldn't have switched (it now starts afresh when nothing is watched: unit test) |
| Not tested | Typing into the apps and devices fields (the commands they send are tested); a device rule with a device really plugged in (the device list is matched the same way as apps, tested in the unit test); a switch heard on real outputs (the fade is measured in the unit test); a profile with VST3 plugins (their processes start and stop as with any change) |

## Phase 7, step 5: automation (2026-12-04)

| Check | Result |
|---|---|
| Unit tests | See the table above: sequences and waits, level triggers, what lights a toggle, the checks, the editor's actions and opposites, a hotkey let go |
| Silent scratch engine (no devices, own data folder; a test-tone input routed nowhere and an output with no device) | A push button "mute the output, wait 1.5 s, unmute it": muted at once with the status `running`, unmuted 1.5 s later; pressed twice, the second press stopped the rest (it stayed muted). A hold button (unmute the input while held): `press_macro` down unmuted it and lit it, up muted it again; held by an app that then disconnected: let go (muted). A click (`run_macro`) on a hold button ran both lists. With the hotkey Ctrl+Alt+Shift+F24, a press posted to that engine's tray window held it and the tray let go 19 ms later (no key was really down). A level trigger (hold, input over −30 dB, let go after 300 ms) on the muted tone input: held at −20 dB (it ducked the output), let go after the tone went to −50 dB, held again at −20 dB, let go when Level triggers was switched off and held when it was switched on again; it cost 0.0001 % CPU. "Restart the audio engine" restarted every stream. Refused: restarting from a button a level presses, a wait of 0 ms, a threshold over 0 dB, an unknown button |
| Window on that engine (clicks posted to it only) | Tiles show Push, Hold and Held (lit while the level holds it); a click on the hold tile sent down and up (two runs in the engine's log). The editor: the kind of button (Push, Toggle, Hold, with what each does), "When let go: …" and "Pressed again: …" under the actions, waits and a device change described, switching a sequence from toggle to hold keeping its opposites, and the level section with the threshold, the level now as a bar against it, and the release time |
| Fixed while testing | The level bar had its own width, so its threshold mark didn't line up with the slider (it now spans the same width, with the level in the slider's label); the opposites read "then Wait 1.5 s" (verbs are now lower case inside the sentence: unit test) |
| Not tested | A level trigger on a real microphone; changing a real output's device from a macro (the command is the one the Audio page sends); a hotkey held down by hand (Windows' key state is read with GetAsyncKeyState; only a posted press was tried) |

## Phase 7, step 6: MIDI (2026-12-05)

This PC has no MIDI controller (`tidepool-engine --list-midi`: "no MIDI controllers"), so nothing was played on real hardware.

| Check | Result |
|---|---|
| Unit tests | See the table above: reading and writing messages, the fader scale both ways, encoder steps, what a control does (a button acts once per press, a macro control is held while held), feedback values, the mapping commands; outputs matched to inputs by name; Windows' own synthesizer never listed |
| Silent scratch engine (no devices, own data folder) | `list_midi`: no inputs or outputs. `midi_learn` on and off: `midi` events with `learning` true, then false. Mappings for a controller that isn't plugged in: a fader (CC 7) and a macro button (note 36) added; a second mapping on CC 7 refused ("CC 7, channel 1 on Test Controller already does something: remove that first"). `get_costs`: "0 controllers open for 2 mapped controls; looking for controllers every 2 s". MIDI switched off: learning refused ("MIDI is switched off (Settings → Features)"), the cost line "switched off" |
| Window on that engine (clicks posted to it only) | Settings → MIDI listed "No MIDI controllers found", each mapping ("Test Controller · Note C2 (36), channel 10 → Press \"Talk\""), a mode menu on faders only; Learn turned into Cancel with the hint, and Cancel back; Remove removed it; "Endless encoder" saved `"mode":"relative"` and was still shown when the window was reopened. The Features card has the MIDI switch and its cost |
| Fixed while testing | The action column started wherever each row's free space put it (now every row's action starts at the same place); a mapping whose controller name had extra spaces could be added twice (names are now trimmed before the check: unit test) |
| Not tested | Any real controller: messages arriving, learning, lights and motor faders, a controller unplugged and plugged back in, one that another app has open |

## Phase 7, step 7, part 1: other apps asked about once (2026-12-05)

The user's Tidepool was running throughout, so the test engine ran beside it with `TIDEPOOL_INSTANCE=test` (a pipe of its own) and a scratch data folder with no cables and another USB/IP port (3250); every click went to the test window only.

| Check | Result |
|---|---|
| Unit tests | See the table above: what each level allows, approving and forgetting, the window's answers |
| A new app (`tidepool-engine --send`, now saying hello as "Tidepool command line") | `access: null`, then "Tidepool is asking its user whether this app may use it…" for `get_state` and a fader. The engine opened its window, which asked "Tidepool command line (tidepool-engine.exe) wants to use Tidepool" with the program file |
| Watch only (answered in the question) | `get_state` answered; a fader and `run_macro` refused ("this app may only watch…") |
| Its own channel (Settings → Other apps) | Limited to the test-tone input: its fader, route and EQ applied; the output's fader and its source refused ("…only change its own channels (Tone; …)"). Switched to the output in the channel menu: the output's fader applied, the input's refused |
| Full control | Faders, `get_costs` worked; `set_api_access`, `set_defaults_permission` and `set_profile_ui` refused ("only Tidepool's own window can do that") |
| Blocked | A new connection turned away at once. Blocked while connected (`--monitor 20`): disconnected at once ("the user blocked this app") |
| Forget | The next connection was asked about again; "Full control" in the question saved it with the name it gave |
| Fixed while testing | The card said "No app has asked yet" while one was asking; the Profiles card didn't say app access is shared |
| Not tested | A real macro pad or Aqua Glass (part 2); a program the engine can't read the path of (refused, by code) |

## Phase 7, step 7, part 2: client library, macro pad and Aqua Glass (2026-12-05)

Again beside the user's running Tidepool: a test engine with `TIDEPOOL_INSTANCE=test` and the scratch data folder (a test-tone input and an output with no device, both muted); clicks went to the test window only.

| Check | Result |
|---|---|
| Unit tests | See the table above: the summary, the mirror |
| `get_summary` (the approved command line) | Inputs, outputs, three macro buttons ("Voice" lit: its level trigger held it), no profiles, not recording |
| The `summary` example (a new program) | Asked about first ("Tidepool example (summary) (summary.exe) wants to use Tidepool"), answered "Watch only". Run again while the command line set the input to −6 dB and back: three summaries (at start, −6.0 dB, 0.0 dB) and nothing between; levels twice a second (the tone at −20.0 dB, the silent output at −140) |
| The `own_channel` example | Asked about, answered "Full control": `-12 tone` found the input by name in its mirror and set it to −12 dB with its EQ on; `-12 Drums`: "No input or output is named \"Drums\"". Set to "Its own channel" in Settings: `-9` took its channel from `access` and set it |
| Fixed while testing | App names read "Tidepool example (summary) (summary.exe)" (now "name · file") |
| Not tested | The user's own macro pad companion and Aqua Glass (they use the same requests); an ESP32 itself (it talks to its companion, not to Tidepool) |

## Phase 8, step 1: profiling (2026-12-05)

Beside the user's running Tidepool, which was only read from (performance counters). Workloads ran in a test instance (`TIDEPOOL_INSTANCE=test`, its own data folder, USB/IP port 3250) whose outputs have no device; test windows came from `target\diag` and were sent window messages only after checking their path. Figures are in PERFORMANCE.md.

| Check | Result |
|---|---|
| Unit test | See the table above: steady meters give the window the same data |
| A copy of the user's config with today's code (`migrates_a_real_config`, ignored by default) | Loads and sanitizes; every strip keeps its effects |
| The user's Tidepool rebuilt and restarted on today's build (their request) | Config backed up first (`config.before-phase7-build.json`); config, 5 cables and audio back at 48 kHz, no warnings in the log. The running binaries were renamed aside so the build could finish while it played (CLAUDE.md) |
| Heavy silent mix built through the command line | 24 channels added, then 130 commands (effects, routes, limiters) all applied |
| Window in each mode, a fresh engine each time | First attempt measured standard mode five times: the engine keeps the layout the last window sent and hands it to the next one (Phase 7, step 4), which overrode the test's ui.json. Restarting the test engine before each window fixed the method; this is expected behaviour, not a bug |
| Frames drawn | Slint's own counter (`SLINT_DEBUG_PERFORMANCE`): 29 frames a second while any meter moves, none otherwise; flat out (`refresh_full_speed`, which repaints everything) for the cost of a full repaint at 2 × 1, 8 × 4, 16 × 8 and 32 × 16 (demo windows) |
| Which meters cost what | Outputs muted: 0.4 %; one moving output: 4.9 % with its limiter on, 4.1 % with it off, then 3.9 % with the Limit chip fix. A moving input cost 1.4 %, but a screenshot showed why: the 9 outputs squeeze the inputs into a sliver, so that meter was mostly out of view |
| Screenshot with every meter moving | Meters draw as before (RMS bar, peak, hold line); Limit chips lit normally |
| Optional parts at work, then off | The test plugin found by a scan and added to two inputs (two plugin processes), a 4-track recording into the scratch folder, VBAN out and back in on 127.0.0.1 port 6990 (the user's engine has VBAN off), a level trigger. Switched off by `set_feature`: both plugin processes ended, recording stopped |
| Leaks across on/off cycles | Three cycles: memory back to 10.9–11.2 MB private and 279 handles each time |
| Not measured | Audio latency again (`--measure-latency` plays test signals: it waits for the user's OK); real VST3 plugins (none installed) |

## Phase 8, step 2: rendering (2026-12-07)

Patchbay cables drawn once into picture tiles (PERFORMANCE.md). Demo windows (`--dev-demo-mix`, no engine) for measuring and looking; then a test window against a scratch engine (`TIDEPOOL_INSTANCE=test`, tone inputs, every output without a device, so silent). Window messages went only to test windows from `target\diag`, after checking their path.

| Check | Result |
|---|---|
| Unit tests | See the table above (4 new) |
| Scrolling cost, 10 wheel steps a second | 16 × 8: 12.5 % → 2.3 % of one core; 48 × 24: 43 % → 5.2 %. Idle 0.33 % and 0.42 % |
| Look (demo 16 × 8 and 48 × 24) | Cables crisp, same colours as before (faint for outputs and automatic sends), level labels on top, boxes above the cables |
| Select a cable | Drawn on top in white; the connection editor opens |
| Move a box | Its cables follow; the rest stay as they were |
| Scroll right, down, then back left | Cables everywhere they should be; the bottom-right corner, where no cable runs, is empty |
| Matrix and back, another page and back | The cables come back when the patchbay opens again (that closing frees the tiles is covered by the unit test) |
| Drag a cable (button held, captured mid-drag) | The drag line runs from the port to the pointer, above the cables |
| Live, scratch engine | Dragging In2 onto Out2 made the route. **Found:** the selected cable stopped short of both ports. Slint shrinks a path to keep its stroke inside the path's box, and a flat cable's box is 8 px tall, so the whole line was drawn at 62 % of its length (the old cables had the same flaw at 75 %). Fixed with `fit: preserve`: port to port. A drag released on empty space made nothing; Disconnect removed the route (checked in the config) |
| Not checked | Scales above 100 % on screen (this display runs at 100 %; the unit test draws at 150 %) |

## Phase 8, step 2, part 2: responsiveness (2026-12-07)

A test window from `target\diag` against a scratch engine (`TIDEPOOL_INSTANCE=test`, 32 test-tone inputs, 4 outputs with no device, so silent). Mouse messages went only to that window, after checking its path; the probe reads pixels from the window's own drawing. The before and after figures are in performance mode (no meters), as the earlier run was; the meters-on row is after switching it off.

| Check | Result |
|---|---|
| Unit tests | Workspace passes; 2 new in the window |
| Fader move to the window's pixels | 3.3–3.9 ms median (was 10.2 ms); with a strip selected 3.2 ms |
| Mute click | 4.0–4.9 ms median (was 10.8 ms); with a strip selected 4.0 ms |
| Continuous drag, 200 moves | Every move drawn, 2.7 ms median, 16–17 % of one core (cycle counter) |
| Meters on (one moving, the rest steady) | Fader 3.8 ms median (90th percentile 8.2 ms), mute 4.7 ms; continuous drag 3.0 ms at 22.7 % of one core; 6.2 % with only the meter moving |
| Route button In2 → Out2 (a bus with no device) on, then off | The button lit in Out2's colour, then went dark again (in-place update of the strip's route list) |
| Routing page: matrix, patchbay, drag a box, Reset layout | All as before: the box followed the pointer and kept its cables; Reset layout put it back |
| Timing switch (`TIDEPOOL_DEV_TIMING=1`) | Printed refresh parts and timestamps; with it on a fader move took about 6 ms, so measurements are taken with it off |
| Not checked | Audio timing with sound (audible); worked out from the measured parts in PERFORMANCE.md |

## Phase 8, step 2, part 3: meter frames (2026-12-07)

The same test window and scratch engine (every output without a device, so silent), standard mode with meters on. Test windows were kept behind other windows (they still draw there); messages went only to them, after checking their path.

| Check | Result |
|---|---|
| Unit tests | Window (39) pass; no new tests (the change is in the window's layout files) |
| One moving meter, cycle counter over 15 s | 5.6 % of one core → 3.0 % |
| Eight moving meters | 9.5 % → 6.7 % (median of five runs, 6.2–7.3 %) |
| In front or behind other windows | The clip-only build measured both ways: no difference beyond the spread between runs |
| Fader move, mute click, continuous drag (meters on) | 2.4 ms, 2.5 ms, 1.9 ms at 14.1–14.8 % of one core (were 3.8 ms, 4.7 ms, 3.0 ms at 22.7 %) |
| Look: standard mode, dark and light themes | Cards, meters, faders and route chips as before; nothing cut off at a card's edge |
| Look: thumb shadows, light theme, side by side with the old blur | Five layers look like the blur; a two-layer version showed a hard rim and was dropped |
| Look: compact and vertical modes, light theme | Shadows soft and whole (the horizontal faders' too); cards clip nothing that shows |
| Not checked | Scales above 100 % on screen (this display runs at 100 %) |

## Phase 8, step 3: failure tests (2026-12-07)

A scratch engine (`TIDEPOOL_INSTANCE=test`, its own data folder, every output without a device, so silent) and test windows from `target\diag`, kept behind other windows. Faults were made from outside, only to processes started for the test, after checking their path: a window suspended (or only its UI thread), processes ended, the test plugin's Crash and Hang switches, an output set to a device id that doesn't exist, a config file cut in half.

| Check | Result |
|---|---|
| Unit tests | Workspace passes; 11 new: 10 in the engine service (3 for the guard, 2 for cables attached again) and 1 for the pipe. The plugin manager's hang test now checks several times a block, and fails with the old rule |
| Window frozen 20 s (whole process suspended), an output muted through the API meanwhile | Audio carried on: 2118 blocks, 0 glitches, 0 underruns, engine memory steady. **Found:** after waking, the window still showed the output unmuted. Meter frames had filled the window's queue in the engine (256 messages) within seconds, so the change was dropped, and a window only notices a gap when the next change arrives. **Fixed:** a client whose queue overflows is marked, and the engine sends it the whole state again (every 0.5 s until it fits), with the window's open questions. Retested: the change shown within 4 s of waking, after 20 s and after 60 s (5970 blocks, 0 glitches) |
| The window's UI thread hung 60 s (the rest of the process running) | **Found:** the window queued meter frames for its UI thread without limit: private memory 13.6 → 22.9 MB in 60 s (back to 13.4 MB after). **Fixed:** a meter frame is dropped while three are already waiting (each one replaces the last). Retested: 13.2 → 13.1 MB; the change made during the hang shown after it; 4 % of one core for the 5 s it took to catch up |
| Window killed | The engine carried on: 96 blocks a second over 11 s, 0 glitches, 0 underruns |
| Engine killed with the window open, changes made 2 s and 0.2 s before | The window started a new engine after 0.4 s, answering after 1.4 s. **Found:** the change from 0.2 s before was lost: a change was saved 1 s after it. **Fixed:** a change is saved at once when nothing was saved in the last second, otherwise a second after the last save; each save is flushed to disk before it replaces the file. Retested: both changes kept, the config on disk valid right after the kill |
| Engine killed with no window open | **Found:** nothing started it again (15 s later, no Tidepool process): the window was the only watchdog, and the tray lives in the engine. **Fixed:** the engine starts a guard beside it (`--guard`) that starts it again after a crash. Simulated crashes (the engine ended with an access violation's exit code, 0xC0000005, which is all the guard sees of a crash): back after 2.1–2.2 s and answering after 3.2 s, with the same data folder, three times; the fourth was left alone, and the log says so and to open Tidepool. With a test window open, the window started it again after 0.3 s, the guard stepped aside (logged), and the new engine came with a guard of its own. Not restarted: the API's `shutdown` (engine and guard gone at once) and `Stop-Process` (exit code −1); `taskkill /F` leaves exit code 1, which isn't restarted either |
| Plugin crash (the test plugin's Crash switch), three times | Each noticed 0.3 s after the switch and restarted with its saved state (Crash off). After the third, stopped with "it crashed (stopped after 3 tries; audio passes through)": its process gone, the input's level unchanged (−23.0 dB). Audio meanwhile: 0 glitches, 0 underruns. Restart by hand worked; removing it left no plugin process |
| Plugin hang (the Hang switch: 3 s per block) | **Found:** noticed only after 15–24 s instead of 2 s. The check runs after every message the engine handles, often twice within one block, and took a check with no new block for "no audio to process", which reset its timer. **Fixed:** audio counts as stopped only after 250 ms with no block. Also, a plugin that took long to load could be taken for hung at once: its timer now starts when it has loaded. Retested: noticed 2.0 s after the switch, restarted with Hang off |
| An output set to a device that isn't there (the bus that clocks the engine) | Tried 4 times, about 2 s apart, then waited for Windows to report a device change; it never fell back to another device. The engine ran on its timer meanwhile (97 blocks a second, 0 glitches) at 1.5 % of one core. The window showed "1 device issue" and "Missing device". Set back to no device: every output OK. Diagnostics shows Windows' own error text ("Element not found. (0x80070490)") |
| Config cut in half (34,593 of 69,186 characters) | **Found earlier (step 1, by reading the code):** the backup was loaded but only the log said so, and if the backup was unreadable too, the next save overwrote both. **Fixed:** an unreadable file is kept aside as "config unreadable (date and time).json", never overwritten, and the window says once what happened (from the backup, or a new mix pointing to Settings → Profiles → Backups). Live: the backup loaded, the file kept aside, the message shown; after closing, config.json valid and the backup unchanged |
| **With the user**, on their Tidepool (rebuilt with the fixes above): their microphone's USB device unplugged for 6 s, then again for 21 s | Read from the engine's log only. Each time the Microphone input failed at once ("the device was unplugged or disabled"), Windows changed its default recording device, and the input was tried again when Windows reported it, then 3 times 2 s apart; after that nothing until the device came back. Plugged back in: open again 0.55 s after Windows reported it. Outputs, cables and other inputs kept running throughout (partial rebuilds only, no restart, no other warnings) |
| **With the user:** sleep for about 40 s, then wake | Windows sent 13 device notices going to sleep and 34 waking; no stream failed, no restart, the cables stayed attached, no warnings. Afterwards the engine was at work (1.3 % of one core), and the user confirmed that sound through Tidepool and the microphone were fine |
| **With the user** (their OK): their engine ended with an access violation's exit code while their window was open, to move it to a new build | The window started the new engine after 0.54 s; config, 4 cables and 48 kHz back, no warnings. The guard logged the crash, saw the window's engine 2 s later and stepped aside; the new engine brought its own guard |
| **With the user** (their OK): their Music cable detached outside Tidepool (`usbip detach --port 4`) | **Found by reading the code first:** a cable whose connection ended without Tidepool detaching it was never noticed (still shown as attached) and never attached again until the engine restarted. **Fixed:** the engine watches each cable's connection and attaches it again 2 s after it ends (three times a minute, then once a minute). Live: noticed 34 ms after the detach, attached again on the same hub port 2 s later, and the Music input listening on it reopened 3.3 s after the detach; nothing else interrupted |
| Not checked | Task Manager's End task (what exit code it leaves); fallback devices (spec) aren't implemented yet; a hung engine (not exited) isn't restarted |

## Phase 8, step 4: stress and prolonged operation (2026-12-08)

A scratch engine (`TIDEPOOL_INSTANCE=test`, its own data folder, USB/IP port 3250) with a stress mix: 49 inputs (48 test tones, a quarter of them at 10–17 Hz, and one VBAN input) and 16 outputs. Every output but one has no device; that one sends a VBAN stream to 127.0.0.1, which the VBAN input receives (nothing leaves the PC, nothing is audible). About four routes per input, bus sends, the output limiters on, and 234 effects of 16 of the 20 built-in types, with noise suppression, reverb, delay, pitch shift, multiband, de-esser, ducking, AGC and loudness on inputs, multiband and reverb on outputs. Two test plugins run in their own processes. There are four record tracks and two profiles; the second has no VBAN input or output, so switching to it and back stops the VBAN receiver and starts it again. A test window from `target\diag` stayed open behind other windows. Commands came from `tidepool-engine --send`, one connection at a time. Readings came from performance counters (cycle-based CPU) and the engine's `get_stats` and `get_state`. The user's Tidepool ran throughout and was only read from (performance counters).

| Check | Result |
|---|---|
| Unit tests | 273 pass. Two were extended (no new ones): the VBAN engine test now rebuilds the engine twice while the stream runs (with the old code it fails at the first rebuild), and the recorder test checks the file sizes once a recording has stopped |
| **Found:** a VBAN input lost on every second rebuild | A 2-minute trial run left the VBAN input showing "couldn't listen on UDP port 6990: Only one usage of each socket address…". Every engine rebuild (any structural change: an input or effect added, a route switched) stopped the receiver and bound a new socket at once, while the old thread still held the port until its read timed out (0.2 s). So the bind failed, and the next rebuild, with no receiver to stop, worked again. **Fixed:** a receiver now outlives rebuilds and takes the new routes, keeping its socket. Retested: the input stayed OK through 12 rebuilds and two profile switches in a second trial, then through all of run A |
| **Found:** a stopped recording reported 0 bytes per file | After `stop_recording` the status listed every file with 0 bytes while 1.45 MB were on disk: finishing a file dropped its size. The window shows sizes only while recording, so only other apps saw it. **Fixed**, and checked live: 1,497,258 bytes per file after the stop |
| A: 30 minutes of heavy use | 95,398 commands (53 a second: faders, pans, mutes, gains, routes, effect mix and on/off), all applied but one: a route that would have fed the VBAN stream back into itself, refused as it should be. Also 160 structural changes (an input added with routes and a reverb while the oldest such input went; a limiter added or removed; an input moved; a bus send switched), 29 plugin restarts (removed and added again), 14 profile switches, 29 recordings of 30 s (4 tracks, deleted after), and the window closed and opened twice. Audio: no output glitches. Brief underruns on the VBAN input (the only input that goes through a clock bridge) were seen in 12 of the 58 samples; the engine's count starts again at each rebuild, so that is a lower bound (see B). DSP load 11–15 % of the real-time budget; the longest block 3.3 ms (blocks are about 12 ms). Engine: 25–38 MB private (moving by up to 12 MB between samples, the same range from minute 13 on), 288–304 handles, 10–14 threads, 15 % of one core. Window: 17–21 MB, 220–228 handles, 14 GDI and 19–20 USER objects, 13 % of one core. The guard (1.3 MB, 124 handles) and the plugin processes (2.8 MB together) didn't change |
| B: hours of light use in the background (planned 4 hours; Windows was shut down from the Start menu after 2 h 7 min) | A batch of 5 commands every 4 s or so, a structural change every 5 minutes (25), a plugin restart every 15 minutes (8), a profile switch every 30 minutes (4), four recordings of 30 s, the window closed and opened every hour (twice); a sample every minute (121). No growth: for every reading the last quarter's average was at or below the first quarter's. Engine 30.3–33.3 MB private (33.0 first quarter, 32.3 last), 45–50 MB working set, 288–299 handles (298 → 290), 10–12 threads, 14 % of one core. Window 16.8–20.2 MB private (19.4 → 18.1), 220–229 handles, 14 GDI and 19–20 USER objects throughout, 7 % of one core. Guard 1.3 MB and 124 handles at every sample; the two plugin processes 2.7–2.9 MB together, their count never off. Audio: no output glitches; DSP load 11–14 %, the longest block 2.2–3.3 ms; the VBAN input underran at least 10 times (about 5 an hour), never more than 3 in one sample |
| VBAN input underruns, both runs | Only the VBAN input, never an output. This engine has no device and runs from a timer, so its blocks vary in size, and the input's audio is the engine's own output from an earlier block. With a device as the clock, or a sender on another PC, it may behave differently (not tested) |
| Block rate of an engine with no device | 84 blocks a second, not 100. It wakes from a 10 ms sleep, which Windows rounds up (to about 12 ms), and processes every frame that has come due, so audio keeps time in fewer, larger blocks |
| The user's Tidepool, meanwhile | Read through performance counters only, at every sample of both runs (2 h 37 min): 9.1–9.3 MB private, 22.9–23.0 MB working set, 432 handles and 25 threads. Its log has nothing after the cable test (step 3), not even Windows ending it at 03:43 |
| Found: Windows shutting down isn't handled | The engine has no handler for the session ending, so Windows simply ends it: nothing is logged, a running recording isn't finished (its WAV header is rewritten every second, so only the last second or two is lost), and cables aren't detached (they vanish with the session). Changes were already saved as they were made. The guard logged nothing and started nothing. Fixed in step 6, part 1 (below) |
| Not checked | A run of more than 2 h 7 min; VBAN with a device clock or from another PC under load |

## Phase 8, step 5: visual design review (2026-12-09)

Screenshots of demo windows (`--dev-demo-mix`, which never edits an engine) with their own scratch data folders, kept behind other windows and captured by process id, compared against DESIGN.md. A generated 6 × 3 mix (one input with an 8-effect chain) and a 16 × 9 mix, at 1360 × 820 unless a mode sets its own size.

| Check | Result |
|---|---|
| Every page, dark and light | Mixer; the inspector's Equalizer, Dynamics, Effects and Routing tabs for an input and an output; routing matrix with its editor bar; patchbay; Apps, Audio, Diagnostics, Settings, Record and Macros |
| Every mode, dark and light | Compact (1100 × 560), vertical with the inspector under the rows (760 × 1300), minimal (420 × 400), performance mode, and the 16 × 9 mix in standard mode |
| The look settings at their extremes | Larger text with Spacious density (every page, compact and minimal); Small text with Compact density and Square corners (light); 150 % interface scale; wide strips with an orange accent (light) |
| **Found:** scroll bars drawn over the content | Slint's fluent style draws its 14 px bars over the edge of what scrolls: across the inputs' mute and solo buttons, through the inspector's Bypass and Save chain buttons, over card edges on every page and in vertical mode. **Fixed:** the bar sits beside the content, in the page's margin or the inspector's padding (`PageScroll`); the mixers' sideways bars sit in the margin under the cards (measured on the screenshots: the cards' top and bottom edges are where they were); the matrix and long dropdown lists leave room at their end |
| **Found:** many outputs squeezed the inputs | Outputs took all the width they wanted: 9 outputs at 1360 px left the inputs one partly visible strip; with 3 outputs and the inspector open, 3.4 inputs showed. **Fixed:** when inputs and outputs don't both fit, the inputs keep 60 % of the width (all they need, if less) and both sides scroll: 16 × 9 now shows 5½ inputs and 4 outputs, and with 3 outputs and the inspector open, nearly 4 inputs and nearly 3 outputs. Compact mode the same. The inputs' + tile was hidden off the end with 6 inputs; it is now reached by scrolling, with the bar visible below |
| **Found:** patchbay labels hid the cable ends | Level labels sat at the same point of every cable, so where cables meet they piled up and their backgrounds blanked out the cables' last few pixels. **Fixed:** each label takes the first free spot along its cable (nearest its end first) that covers no box and no other label; a cable with none free has no label (the matrix and the editor bar show every level). A new unit test checks the demo mix |
| **Found:** an empty "Streams" heading | With no devices open the Diagnostics page showed the heading and nothing under it. Now a line says no devices are open and where to choose them |
| **Found:** at Larger text, two things didn't fit | The sidebar's "Diagnostics" label was cut off at the sidebar's edge (labels now grow to 10 px at most, and elide in wider fonts), and the Diagnostics tiles' last line spilled below the tiles (the tiles now grow with the text size and density; 76 px at the defaults, as before) |
| Left as is | The patchbay's automatic layout puts chained buses in one row, so some cables pass under boxes (boxes can be moved by hand). The light theme's scroll bar is faint until hovered (Slint's style). Strip names elide in compact mode at Larger text ("Micro…") |
| Unit tests | 274 in the release build (one new: patchbay labels); the debug run passes all 273 it runs |

## Phase 8, step 6, part 1: Windows ending the session (2026-12-10)

Step 4 found that Windows shutting down simply ended the engine. The engine now closes itself when the session ends (ARCHITECTURE.md, "Windows ending the session"). Tested on a silent scratch engine (`TIDEPOOL_INSTANCE=test`, its own data folder, one input from a test tone, one output with no device), recording both to a scratchpad folder. Windows' own shutdown wasn't used: the user's Tidepool wasn't running, and the messages and the Restart Manager reach the engine the same way.

| Check | Result |
|---|---|
| An installer closing Tidepool: the Restart Manager (`RmRegisterResources` with the engine's process, `RmShutdown` without forcing) while recording | `RmShutdown` succeeded after 237 ms. The log: "an installer or update asked Tidepool to close: closing", "recording finished (stopped: an installer or update closed Tidepool)", "closed for the session end in 205 ms", "engine stopped". Exit code 0; the guard ended too and started nothing (no Tidepool processes 4 s later). Both WAV files complete: their headers' sizes match the files (10.6 MB each) |
| Windows shutting down: `WM_QUERYENDSESSION` then `WM_ENDSESSION` sent to the engine's tray window while recording | The query answered 1 (yes). `WM_ENDSESSION` returned after 214 ms, once the engine had closed ("Windows is shutting down or restarting: closing", the recording "stopped: Windows was shutting down", closed in 210 ms). Exit code 0, no restart, both WAV files complete |
| Unit tests | The query answered yes; an ending that was called off sends nothing; an installer's close sends the reason and waits until the engine says it has closed (tested at 300 ms); the reason read from the message's flags (shutdown, signing out, an installer, a forced shutdown) |
| Not tested live | Cables detached on a session end (no cable is made on a scratch engine; it is the same step as Exit, which on the user's Tidepool logs each cable it detaches); signing out; a real Windows shutdown with the user's Tidepool running |
| Unit tests, all | 276 in the release build (two new); the debug run passes all 275 it runs |

## Phase 8, step 6, part 2: installers can close Tidepool (2026-12-10)

An installer (or an update) closes running programs through Windows' Restart Manager. Tested on a silent scratch engine and a test window from `target\diag` (its own data folder, minimised or behind other windows), with the Restart Manager given the programs' files, as installers usually do, or their processes.

| Check | Result |
|---|---|
| **Found:** the engine's files given to the Restart Manager | It found the engine and its guard, and closed neither: `RmShutdown` failed with 351 at once. The guard had no window, so the Restart Manager couldn't ask it to close, and then it closes nothing. **Fixed:** the guard has a hidden window too; it agrees, and ends once the session ends (and never restarts the engine then). Now both close in 136 ms, the guard after the engine ("guard: closing, as Windows ends the session or an installer asked") |
| **Found:** the window and the engine together | The engine closed, but the window (the build before this fix) started it again 0.3 s later, and the Restart Manager waited 30 s for the window and gave up (351). The window learns of a deliberate exit on its UI thread, and that thread never saw it: Slint's window can't see the session messages, and winit's hidden helper window (which carries everything sent to the UI thread) had most likely been closed by the Restart Manager. Closing that helper window by hand (by mistake, in a later test) froze the UI thread the same way. **Fixed:** the connection thread notes the engine's `shutting_down` itself, and the window process has a hidden session window of its own that quits the window when the session ends, and ends the process 2 s later if the UI thread didn't. Now the window, the engine and the guard all close in 206 ms. With winit's helper window closed first (UI thread stuck), the process still ended, after 2.2 s |
| **Found:** files catch other programs | Given `tidepool.exe` right after it had run, the Restart Manager also listed a Windows service that had the file open ("Inventory and Compatibility Appraisal service", a critical process) and then did nothing at all (350). So Tidepool's setup gives it Tidepool's processes (found by their program path), not its files |
| The window closed by its close button (`WM_CLOSE` to Tidepool's window, not winit's) | The window process ends within 2 s; the engine and its guard keep running and close through the Restart Manager as above |
| Processes given to the Restart Manager | The engine alone: 134–137 ms, exit code 0; the guard ends after it |
| Unit tests, all | 278 in the release build (two new: the guard's window, the window's session window); the debug run passes all 277 it runs |

## Phase 8, step 6, part 3: the installer and uninstaller (2026-12-10)

`tools/package.ps1 -TargetDir target\diag` built the release programs and packed them, with the three licence files, into `tidepool-setup-0.1.0.exe` (26.5 MB; the setup program alone is 11.2 MB, the programs 42 MB unpacked). Everything below ran as test installs (`--test-root` in the scratchpad: the registry in a file there, Windows' sound settings neither read nor changed), so nothing was installed on this PC. Engines started from a test install used the silent scratch config (`TIDEPOOL_INSTANCE=test`, no device on the output).

| Check | Result |
|---|---|
| Install, quietly | Exit code 0 in 1.2 s. The programs, the licences, the uninstaller (the setup program without the packed files, 11.2 MB) and `setup.json` in `Programs\Tidepool`; a Start menu shortcut to `tidepool.exe`; the uninstall entry (name, version, icon, location, uninstall and quiet uninstall commands, size, no modify or repair); no Run value |
| Update while the installed window, engine and guard ran | Exit code 0 in 1.0 s. The Restart Manager closed all three (engine log: "an installer or update asked Tidepool to close", closed in 108 ms; the guard after it); the engine's exit code 0; then the files were replaced |
| Remove, from the installed uninstaller, quietly, with its engine running | Exit code 0: the engine closed (exit code 0), the files, shortcut and uninstall entry removed, and 2 s after the uninstaller exited, it and the folder were gone too. Settings kept |
| The window: install, then Close | Clicks posted to the setup window only. Install showed each step, then "Tidepool is installed."; Close ended it with exit code 0. The files were in place |
| The window: remove, then Close | "Removed Tidepool's shortcuts", "Removed Tidepool's program files", "Tidepool has been removed."; after Close the uninstaller removed itself and the folder |
| Every page, screenshots | Install choices, the usbip-win2 page (what it is, what installing it does, a restore point button), the steps and the end, the uninstaller's choices (`--dev-page` with sample contents for the pages a test install doesn't reach). Tidepool's colours, type and buttons |
| usbip-win2's download (run when asked, `-- --ignored`) | Downloaded from GitHub into a new folder; its SHA-256 is the pinned one and it's signed by Cloudyne Systems (Scheibling Consulting AB). Not run: usbip-win2 is installed on this PC already, and the setup shows that instead of offering it |
| This PC's sound settings (run when asked, read only) | 4 devices, none a cable (Tidepool wasn't running); the four defaults would be recorded |
| Found: the RNNoise notice wasn't packed | The README says its BSD notice must ship with the programs; the package now includes it (`LICENSE-rnnoise`) |
| Not tested yet | A real install on this PC (the real registry, Start menu and Settings → Apps; recording and putting back real default devices; real cables during removal); running usbip-win2's installer or uninstaller from the setup; SmartScreen on a downloaded installer; Windows ending the session with an installed Tidepool |
| Unit tests, all | 296 in the release build (18 new in the setup); the debug run passes all 295 it runs |

## Phase 8, step 6, part 4: a real install (2026-12-11)

The user ran the setup built in part 3 (`tidepool-setup-0.1.0.exe`, unchanged since) on this PC and clicked through it; the results were checked between steps by reading the folders, the shortcut, the registry and the engine's log. Before starting, the settings folder (`%APPDATA%\Tidepool`) turned out to exist already: a starting mix from a two-minute engine run weeks before, with nothing routed and no cables, so the installed copy would stay silent.

| Check | Result |
|---|---|
| Install from the setup window (no desktop shortcut, *Start with Windows* off) | The three programs, the uninstaller, the three licences and `setup.json` in `Programs\Tidepool`; a Start menu shortcut to `tidepool.exe` (working folder the install folder); the Settings → Apps entry with the version, the size (52,398 KB), an uninstall and a quiet uninstall command, and Modify and Repair hidden; no desktop shortcut and no *Start with Windows* entry, as chosen |
| What the install recorded | The four default devices (playback and recording, normal and for calls: the headphones and the USB interface's microphone); usbip-win2 not installed by it |
| The installed Tidepool, opened from the Start menu for about a minute, then *Exit Tidepool* | Started from the install folder with its guard, loaded the existing mix (the old file kept as `config.json.bak`, the mix saved in the current format), 48 kHz, made its first daily backup. An app that connects to Tidepool (Aqua Glass) was asked about, as the installed copy keeps its own list of allowed apps. Stopped cleanly on Exit; no Tidepool process left, the guard included |
| Remove from Settings → Apps, settings kept | The install folder gone (the uninstaller included, after it exited), the Start menu shortcut and the Settings → Apps entry gone; the settings folder kept, as chosen |
| Default devices after removal | Unchanged (none had been on a cable): the same four, 0 Tidepool cables |
| Found | The part 3 notes gave the uninstaller as 12.3 MB; it's 11.2 MB (corrected above) |
| Not tried for real | usbip-win2 installed or removed by the setup (installed here already, so the setup skipped it); removal while cables are in use or defaults are on a cable; SmartScreen on a downloaded copy (a copy built here has no download mark, so no warning) |

## Phase 8, step 7: the user documentation (2026-12-11)

Documentation only; no code changed, so no tests were run. GUIDE.md and the reworked TROUBLESHOOTING.md were checked against the code rather than from memory:

| Check | Result |
|---|---|
| Every page, tab, button, menu item and message the guide quotes | Found in the interface's files (`crates/ui/ui/*.slint`, the window's source lists, the tray menu, the setup window) with the same wording: for example the cable status *Connected · Speakers and Microphone ready*, *Key (sidechain)*, the macro action *Connect an input to an output*, *Back up now* and *Restore…* |
| The starting layout the guide describes | Matches `MixerConfig::default_layout` (Microphone and Input 2; A1 Main on the default device, A2 with none; nothing routed) |
| Figures in the limitations | From PERFORMANCE.md (latencies, background CPU and memory) and FEATURES.md (what hasn't been tried on real hardware) |
| Found while checking | Four statements in the first draft were wrong and were corrected before committing: *Low* output latency is already the default; a surround output skips its effect chain (it doesn't run it in stereo); the uninstaller also sends running apps on a cable back to the default device; VBAN hasn't been tried with Voicemeeter itself |
| Not done | Screenshots in the guide; a read-through by someone new to Tidepool |

## Phase 8, step 8, part 1: silent acceptance tests (2026-12-11)

A scratch engine (`TIDEPOOL_INSTANCE=test`, its own data folder, port 3250) with no devices and no cables, and a test window from `target\diag` kept behind other windows. Clicks and drags were posted only to that window, found by its window class after checking its path, and never dropped near the patchbay's device column (which lists the PC's real playback devices). Nothing was heard and no Windows setting changed.

**The recording check (#2, #4, #5, #7, #8, #13).** Four test tones stand in for a game (300 Hz), music (500 Hz), Discord (700 Hz) and a microphone (1100 Hz; gate, EQ +6 dB at 1100 Hz and a 4:1 compressor at −30 dB switched on), all at −20 dBFS. Three outputs with no device: Headphones (game, music, Discord, all at 0 dB), Speakers (game at −6 dB, music at 0 dB) and Broadcast (game at −20 dB, Discord and the microphone at 0 dB; no music). All four inputs and all three outputs were recorded at once (9.25 s, 24-bit), then each file was measured over one second in its middle: each pitch's level (over a whole number of cycles, so the pitches can't leak into each other), its phase, and what's left.

| File | 300 Hz (game) | 500 Hz (music) | 700 Hz (Discord) | 1100 Hz (mic) | Everything else |
|---|---|---|---|---|---|
| Game, Music, Discord | its own pitch at −20.0 dB, the others below −134 dB | | | | below −85 dB |
| Mic | below −129 dB | | | −24.9 dB (after its effects) | −88 dB |
| Headphones | −20.0 | −20.0 | −20.0 | none (−139) | −85 dB |
| Speakers | −26.0 | −20.0 | none (−143) | none (−152) | −94 dB |
| Broadcast | −40.0 | **none (−137)** | −20.0 | −24.9 | −83 dB |

- **#4, #5:** each output holds exactly what's routed to it, at the set level to 0.1 dB, and nothing else.
- **#7:** the music is in Headphones and Speakers but not in Broadcast.
- **#8:** one input to three outputs at 0, −6 and −20 dB measures −20.0, −26.0 and −40.0 dB.
- **#2:** the microphone's effects changed the microphone only (−20 → −24.9 dB); the other pitches beside it in Broadcast are exact.
- **#13:** seven tracks recorded at once, each 444,207 frames long. Every pitch has the same phase in every file it's in, to 0.01 sample, so the tracks are sample-aligned.
- "Everything else" is the compressor's own distortion and the 24-bit floor, at least 63 dB under the tones.

**Routing in the three views (#16).**

| View | Done in the window | In the engine |
|---|---|---|
| Mixer | Clicked the Mic input's *Head* button | Mic → Headphones added |
| Matrix | Clicked the empty Music → Broadcast cell | Route added (0 dB) |
| Matrix | Double-clicked that cell | **Found:** nothing happened, with two clicks as Windows delivers them. Each refresh gave every row a new list of cells, so Slint built every cell again; the first click selects (a refresh), so the second landed on a new cell, which Slint counts as a first click. Double-click to remove had never worked in the matrix. **Fixed:** a row keeps its cells' list, updated in place (unit test). Afterwards the double-click removed the route |
| Matrix | Clicked Headphones → Speakers (a submix), then double-clicked it | Send added, then removed |
| Patchbay | Dragged from Discord's port onto the Speakers box | Discord → Speakers added; every output still without a device |
| Patchbay | Double-clicked that cable (a spot no other cable passes within 3 px) | Route removed (this worked before the fix: the patchbay's double-click belongs to the whole canvas) |

**No Voicemeeter or Equalizer APO (#20).** The four programs import only Windows' own DLLs and the C runtime (`dumpbin /dependents`). The running engine, its guard and the window loaded 49, 29 and 41 modules, none from Voicemeeter, VB-Audio or Equalizer APO. Windows lists four audio endpoints on this PC, none of them Voicemeeter's or VB-Audio's. Whether Equalizer APO is installed wasn't checked, because that means looking outside the project folder.

| Check | Result |
|---|---|
| Unit tests | 297 in the release build (1 new in the window); the debug run passes all 296 it runs |
| Scratch engine log | No warnings or errors; stopped cleanly |

## Phase 8, step 8, part 2: release preparation (2026-12-11)

The user chose to skip the optional tests (#9 several real outputs, #14 a third-party VST3 plugin, #15 MIDI hardware, an overnight soak); GUIDE.md (Limitations) and the release notes list what they would have shown as untried.

| Check | Result |
|---|---|
| Slint's attribution in the setup | The setup's first page (install or uninstall) and its last page have an **About** button; it shows the version, the licences and Slint's About panel, and **Back** returns. Tried on a test install of the packed setup, `target\diag` and the final build: About and Back only, nothing installed (the test folder stayed empty). The panel's SVG logo brings Slint's SVG renderer into the setup program: 11.2 → 14.1 MB, the whole setup 26.5 → 29.4 MB |
| "Made with Slint" badge | At the top of README.md and at the end of the release notes (Slint's other way to give the attribution: on the page the programs are downloaded from); the image is Slint's own, linked from its repository |
| **Found and fixed:** the user name in the programs | A release build named the Windows user about 711 times in the window, 65 in the engine, 7 in the plugin host and 710 in the setup: dependencies' source paths under Cargo's folder in the user profile, kept for panic messages. `tools\package.ps1` now maps the user profile, Cargo's folder and the project folder to neutral names (`--remap-path-prefix`, given through `CARGO_ENCODED_RUSTFLAGS` because the project path has a space), and refuses to pack a program that still contains the profile's path (it refused the earlier build, as it should). Cargo's own `trim-paths` isn't stable in Cargo 1.100 |
| The final build (`target\release`) | `tidepool-setup-0.1.0.exe`, 29.4 MB, SHA-256 `9cc2424097349f0329314a3ecbfc1eed0a634117e83fd762192012a30c88555e`. Neither the four programs nor the packed setup contain the user name, `Users\` or the project path; the only match for the name's letters is the public repository's address |
| The final engine on the silent scratch mix | Started as the test instance (no device on any output, no cables), with its guard: every level as in part 1 (the processed "microphone" −24.9 dB), 2.1 % of one core, 18.8 MB; stopped cleanly with no warnings or errors in the log |
| Unit tests | 298 pass in the debug run (296 and 2 documentation tests), 7 ignored as before |

## Phase 8, step 8, part 4: an icon, and the user's install (2026-12-11)

Version 0.1.1 (published 2026-12-21 as a GitHub pre-release, this same file): Tidepool's own icon, and two options for quiet installs. Built with `tools\package.ps1 -TargetDir target\diag`: `tidepool-setup-0.1.1.exe`, 29.6 MB, SHA-256 `89153779511dcf152ddcb885f8927eb3ee138850a9baa06a0c6508ced1c51e94`.

| Check | Result |
|---|---|
| The icon (`tools\make-icon.ps1`) | Drawn at 16, 20, 24, 32, 40, 48, 64 and 256 px and checked on a dark and a light background, enlarged. First try: the two waves ran together at 16–20 px, and the highlight left a hard line at 48 and 64 px; fixed (the lower wave sits a little lower at small sizes; the highlight fades out) |
| In the programs | The window, the engine, the plugin host, the setup and the packed setup all show it in Explorer (their associated icon). Debug builds of the window and engine still showed Windows' default only because `cargo test` hadn't relinked them since Dec 5 |
| The setup's window | Title-bar icon, and the logo in place of the "T" on its header (a test install of the packed setup; nothing installed) |
| Tidepool's window | Title-bar icon; both its small and large (taskbar) icons set (`WM_GETICON`). The engine's tray window was created, which needs the icon loaded from the engine's resources. A test instance on the silent scratch mix; stopped cleanly |
| Unit tests | 298 pass (debug run), 7 ignored |
| **The user's install** (they asked for it, with their settings, *Start with Windows*, and started) | Before: the defaults were Headphones and the Scarlett's microphone, no cables. The old settings from the earlier test install (a plain mix) were moved aside to `%APPDATA%\Tidepool (old test install settings)`, and `.devdata`'s mix, its backup copy, `ui.json` and its three daily backups copied to `%APPDATA%\Tidepool`. `tidepool-setup-0.1.1.exe --quiet --autostart`: exit code 0; the programs and licences, the uninstaller and `setup.json` (the four defaults recorded) in `%LOCALAPPDATA%\Programs\Tidepool`; a Start menu shortcut; the Settings → Apps entry (0.1.1, its icon from `tidepool.exe`); the *Start with Windows* entry (`tidepool-engine.exe --background`); no desktop shortcut |
| Started as Windows will at sign-in | The engine and its guard from the install folder; the four cables (Desktop Audio, Microphone, Browser, Aqua Glass) attached within 70 ms; a daily backup made; no warnings or errors. The defaults stayed Headphones and the Scarlett's microphone (12 endpoints, 8 of them the cables' sides). The engine asked about Aqua Glass: it now runs from an installed copy, not the folder in Downloads the settings knew, so the window opened for it; the user allowed it (a second Aqua Glass entry with full access is in the settings) |
