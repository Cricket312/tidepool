# Performance

All figures were measured on 2026-11-26 on the development machine (Ryzen 7 7800X3D, 16 logical cores, base 4.2 GHz; RX 7800 XT; 32 GB; Windows 11 Home 26200), using a **release** build.

Method (`tools/measure.ps1`, 15–20 s windows):
- **CPU:** read from per-process CPU **cycle** counters (`QueryProcessCycleTime`). Windows' tick-based CPU time is also shown, but it's unreliable for threads that wake every 5 ms and run for microseconds. Converting cycles at the base clock slightly overstates time at boost clocks.
- **RAM:** working set and private bytes.
- **GPU:** Windows "GPU Engine" 3D utilisation counters for the process.
- **DSP time:** measured inside the engine around each mixer call (`tidepool-engine --stats`).

Workload for these numbers:
- Scarlett Solo mic captured at a 7 ms period.
- A test-tone strip through EQ and compressor into bus A2.
- Main output on the headphones at a 5 ms period.
- 2 strips, 2 buses, 1 capture and 1 render stream.

| Scenario | Engine CPU | Engine RAM | Window CPU | Window RAM | GPU |
|---|---|---|---|---|---|
| Engine only (window closed) | 0.025% of total (0.40% of one core) | 11.7 MB WS / 2.6 MB private | n/a | n/a | 0% |
| Window open, mixer page, 30 Hz meters, software renderer | 0.03% total | 11.9 MB | 0.16–0.24% total (2.6–3.8% of one core) | 25.8 MB WS / 8.4 MB private | 0% |
| Window minimised | 0.026% total | 11.9 MB | 0.001% total | 25.8 MB | 0% |
| Window open, **OpenGL** renderer (femtovg), for comparison | 0.03% total | 11.9 MB | 0.27% total | **231.8 MB WS / 386 MB private** | 0.41% |

DSP: **12 µs average per 5 ms block (0.25% of the real-time budget on one core)**, 92 µs worst case over the window. Zero input underruns, zero output glitches.

## Against the targets

| Target | Result |
|---|---|
| Background engine RAM 20–50 MB | **11.7 MB** ✅ |
| Compact interface + engine 35–70 MB | **~38 MB** (window 25.8 + engine 11.9) ✅ |
| Idle CPU < 0.5% | Engine 0.025% while actively processing ✅ |
| Basic mixing CPU < 2% | 0.03% engine + ~0.2% window ✅ |
| Added routing latency < 5–10 ms | Physical paths: mic → headphones ≥ 30 ms one way (Standard), ≥ 25 ms (Low). Through virtual cables: +21 ms for game audio, +54 ms for mic to Discord. ❌ Not met through cables (DRIVER.md explains why) |
| Minimal GPU use | 0% with the software renderer ✅ |
| No rendering when minimised | ✅ Meters unsubscribed; CPU ≈ 0 |

## One-way latency per route (2026-11-26)

Measured silently on the user's actual setup: **Headphones (High Definition Audio Device, onboard, 48 kHz)** for playback and the **Scarlett Solo 4th Gen microphone** for recording. The Scarlett's speaker output and its rate are untouched. Tool: `tidepool-engine --measure-routes --uac2`; two runs agreed within 0.5 ms.

Methods:
- **Playback**: write silence exactly like the engine, then ask Windows (`IAudioClock::GetPosition` + QPC) when each written frame reaches the device's presentation point. This includes WASAPI's queue, the audio engine and the driver-reported delay, but not DAC filter delay (typically < 1 ms).
- **Recording**: the packet's driver timestamp, cross-checked against the device position clock. **The Scarlett's driver timestamps the end of each packet, not its start (both methods read −3.4 ms), so the microphone figure is a lower bound: half a packet.** An exact figure needs a loopback through the Scarlett's own output (needs the user's OK and its speaker side at 48 kHz). That's optional and not done.
- **Cables**: a helper thread plays clicks into a probe cable like a game would (default 10 ms shared stream) and times their arrival at each Tidepool tap. For the recording side, the probe sends −60 dBFS clicks and a helper records the cable like Discord would.
- **Bridges**: average wait = half a producer packet + one consumer block + 2 ms, from the measured stream periods.

| Segment | One way, median |
|---|---|
| Headphones, Tidepool engine stream (5 ms period), **Standard** queue | 16.0 ms |
| Headphones, **Low** output queue (1 period + 1–2 ms) | 11.0 ms |
| Headphones, typical app stream (10 ms period, what a game uses) | 27.0 ms |
| Microphone, engine stream (7 ms period) | ≥ 3.5 ms (lower bound, see above) |
| App → Tidepool via **endpoint loopback** (default) | **20.0 ms** (UAC1 and UAC2) |
| App → Tidepool via USB/IP playback | 33.7 ms (UAC1), 43.5 ms (UAC2) |
| App → Tidepool via process loopback | 55 ms |
| Tidepool → app via USB/IP recording | 39–40 ms (UAC1 and UAC2) |
| usbip-win2 `--receive-mode low-latency` vs default | no measurable difference |

| Route | Total one way (Standard / Low) | Compared with | Added |
|---|---|---|---|
| **Microphone monitoring** (Scarlett → Tidepool → headphones, all WASAPI) | ≥ 30.0 / ≥ 25.0 ms | n/a | n/a |
| **Game audio** (game → cable → Tidepool → headphones) | 47.8 / 42.8 ms | game straight to headphones: 27.0 ms | +20.8 / +15.8 ms |
| **Discord incoming voices** (Discord → cable → Tidepool → headphones) | same path as game audio: 47.8 / 42.8 ms | Discord straight to headphones: 27.0 ms | +20.8 / +15.8 ms |
| **Microphone to Discord** (Scarlett → Tidepool → cable → Discord) | 59.6 ms | Discord reading the Scarlett directly: ≥ 5 ms | +54.6 ms |
| **App to app through Tidepool** (game cable → mixer → chat cable), measured end to end | **63 ms** | PoC raw cable loop: 67–74 ms | n/a |

Not included: each app's own processing (Discord's voice pipeline and network jitter buffer, a game's own audio buffering beyond its WASAPI stream).

Ways to cut further, all on the roadmap:
- Low output queue: now the default (0 glitches in the 30-minute run, including full-CPU stress).
- WASAPI exclusive mode on the headphones (likely −8 to −10 ms; other apps then can't use the device directly).
- ASIO on the Scarlett for the microphone side.
- A signed WaveRT driver (Plan B) to remove the ~20 / ~39 ms cable costs.

Per-route **latency compensation** is in place (0–500 ms per strip → bus) to line up sources that arrive by different paths. Measured: setting 100 ms added 100.0 ms (63.1 → 163.2 ms).

## Findings
- **OpenGL driver memory dominates GPU-rendered windows.** The femtovg/OpenGL renderer cost ~230 MB on this AMD system, almost all of it driver heaps. Slint's software renderer looks the same in screenshots, repaints only changed regions, used less CPU, and needs no GPU at all. It is now the default.
- **The CPU counters disagree.** Tick-based process CPU under- and over-reports bursty audio threads by up to 10×. Use cycle counters.
- **Engine threads** sit at about 9 with no clients connected: control, IPC accept, event forwarder, clock, one per capture stream, one per secondary output, plus Windows' COM/audio worker threads.

Not yet measured: 60 FPS interaction smoothness (no frame counter yet), large mixers (50+ strips), 4K windows, gaming impact (acceptance test 27).

## Virtual cables: cost (2026-11-26)

| Measure | Result |
|---|---|
| Engine with 2 cables attached and streaming, loopback tap + keep-alive, Scarlett mic capture, headphones clock | **0.20% of total CPU (3.1% of one core), 17.7 MB working set / 5.3 MB private**, 16 threads |
| Same engine without cables (Phase 1) | 0.025% / 11.7 MB |
| Pacer timing (1 ms packets) | worst 2–3 ms late per 5 s window; 1000 packets/s per streaming side |
| Proof-of-concept server alone, both directions | 0.093% of total (1.5% of one core) / 5.6 MB |
| PoC raw cable round trip (no mixer, no tap) | 67–74 ms UAC1, 78–85 ms UAC2 |
| Sample-rate conversion per cable stream, only when the engine is not at 48 kHz (2026-11-28) | 0.21–0.25 % of one core, +0.67 ms (unit benchmark: 60 s of stereo audio in 127–148 ms) |

## Mixer capacity and the Routing page (2026-11-28)

| Measure | Result |
|---|---|
| DSP, 32 strips × 16 buses, every effect on (gate, EQ, compressor per strip; EQ and limiter per bus), 4 routes per strip, 8 submixes | 4.3 % of one core |
| DSP, 128 strips × 64 buses (the maximum), same | 17.4 % of one core |
| Routing page rebuild, 48 × 24 mix (77 nodes, 199 cables, 1,728 cells) | 20.7–24 ms, only while the page is open and only when the config or device list changes |
| Window idle with the patchbay open | 0.31 % of one core at the user's mix, 16 × 8 and 48 × 24 (26–31 MB) |
| Window idle with the matrix open | 0.16 % of one core at 16 × 8 and 48 × 24 (29–40 MB) |
| Scrolling the patchbay (10 wheel steps a second) | 16 × 8: 10 % of one core; 48 × 24: 40 % (96 % before each cable was drawn in its own box). Since Phase 8 the cables are drawn as pictures: 2.3 % and 5.2 % (below) |
| Scrolling the matrix (same) | 48 × 24: 2.7 % of one core |

Most of the cable cost is the per-millisecond packet pacing (one thread per attached cable, plus a writer) and the loopback tap with its keep-alive stream. Candidates for reducing it: a high-resolution waitable timer instead of the condition-variable pacer, and coalesced socket writes.

## Effect chains (2026-11-29)

| Measure | Result |
|---|---|
| Chain against the same processors called directly: 128 × (gate, EQ, compressor), 2 s of audio | 258–269 ms vs 260–262 ms: no measurable overhead |
| Full mixer benchmark (every effect on), after the change | 32 × 16: 5.0–5.2 % of one core (was 4.3 %); 128 × 64: 20.7–21.0 % (was 17.4 %). The chain A/B above shows no overhead from the chain itself, and an unchanged small benchmark (sinc resampler) matched the previous day, so the difference isn't explained yet. This benchmark's larger working set makes it more sensitive to other activity on the PC; to recheck on a quiet machine |

## Built-in effects (2026-11-29)

Cost of one effect at its default settings, on one stereo strip at 48 kHz, through the real chain (2 s of noise, a loud sine burst, silence and quiet noise; release build; `every_effect_type_is_stable_and_cheap` in `crates/engine/src/fx.rs`):

| Effect | % of one core |
|---|---|
| Parametric EQ (defaults: no bands active, skipped) | 0.000 |
| Graphic EQ (defaults: flat, skipped) | 0.001 |
| Phase / alignment | 0.001 |
| Stereo width | 0.003 |
| Filter | 0.013 |
| Noise gate | 0.013 |
| Auto gain | 0.017 |
| Delay | 0.021 |
| De-esser | 0.036 |
| Loudness normaliser | 0.044 |
| Limiter | 0.051 |
| Pitch shift | 0.058 |
| Exciter | 0.069 |
| Expander | 0.077 |
| Compressor | 0.078 |
| Bass enhancer | 0.078 |
| Reverb | 0.154 |
| Multi-band compressor | 0.332 |

Single runs while the PC was busy with other work, so treat them as upper bounds. Even the most expensive effect is about a third of a percent of one core. A strip with a gate, EQ, compressor, de-esser, limiter and reverb stays under 0.5 %. The multi-band compressor costs most: it runs three compressors and six 4th-order Linkwitz-Riley filters (two of them make the all-pass that keeps the bands in phase). With an active band set, a graphic EQ costs about as much as a parametric EQ with the same number of bands (one biquad each).

## Sidechain keys and ducking (2026-11-29)

| Measure | Result |
|---|---|
| Ducking with a key, 48 kHz (`keyed_effects_follow_their_key`) | 0.015 % of one core, including reading the key |
| Compressor with a key | 0.13 % of one core (0.08 % without a key; the extra is mostly the per-sample gain computation on a key that is always over the threshold) |
| Ducking without a key | 0.000 %: once its gain is back at unity it skips the block |
| Key tap per key source | One copy of the block into a ring (2048 frames, 16 KB); strips and buses that aren't keys have no tap |

## Noise suppression (2026-11-29)

| Measure | Result |
|---|---|
| Voice (RNNoise), 48 kHz, 10 ms blocks | 0.42 % of one core (one network for both channels: it works on the mono mix) |
| Steady noise, 48 kHz | 0.09 % of one core (four 512-point FFTs per 5.3 ms hop) |
| Through the chain at defaults (Voice) | 0.39 % of one core |
| Added delay, Voice | 10 ms frame + buffering: 15 ms at a 5 ms engine period, 10 ms at 10 ms, at most 20 ms |
| Added delay, Steady | About 10 ms (5.3 ms of frame overlap + buffering, at most 10.6 ms) |
| Memory (estimated from its buffers, not measured) | About 130 KB per effect: both modes are allocated up front, so switching never allocates. RNNoise's state about 40 KB, the spectral suppressor about 25 KB, the two re-framing rings about 60 KB. The network weights stay in the program image (not copied) |

## Recording (2026-11-30)

| Measure | Result |
|---|---|
| Audio thread | One copy of each track's block into its ring per block (a strip's or bus's 2 × block samples); nothing when not recording |
| Memory | 3 s ring per track: 1.15 MB per track at 48 kHz, 2.3 MB at 96 kHz; plus a 256 KB write buffer per file |
| Disk | 24-bit stereo at 48 kHz: 288 KB/s per track (1 GB per hour); 32-bit float: 384 KB/s |

## Live effect readings and latency compensation (2026-12-02)

| Measure | Result |
|---|---|
| Per-effect readings, audio thread | A few atomic stores per active effect per block (compressor, gate, expander, limiter, ducker also track one max per sample) |
| Dry delay lines | Only in effects that can delay: up to 5 ms (limiter), 50 ms (pitch shift), 20 ms (phase), 43 ms (noise suppression) of stereo audio each, always running (a copy per block) |
| Alignment | Twice a second on the control side; nothing on the audio thread unless a delay changes |

## VST3 plugins (2026-12-03)

| Measure | Result |
|---|---|
| Audio thread, per plugin effect | Two copies of the block (into and out of shared memory) and one event signal per block; it never waits for the plugin |
| Delay | Two engine periods plus 64 frames: 11.3 ms at a 5 ms period, 21.3 ms at 10 ms, plus the plugin's own. Compensated like any effect's delay |
| Memory, engine side | About 450 KB per plugin effect for its dry delay line (up to 1 s of plugin latency plus the hand-over), and about 140 KB of shared memory for the two rings |
| Plugin processes | One per plugin effect; its CPU and memory are the plugin's own plus a small host. Tidepool's test plugin (a gain): 0.4 % of one core and 7.8 MB per process (Phase 8 profiling). Real plugins add their own cost; none are installed on the dev machine |

## Phase 8 profiling (2026-12-05)

Release build of today's code (Phases 1–7), same machine and method (`tools/measure.ps1`, which now takes `-Ids` to pick processes when two Tidepools run). Controlled workloads ran in a separate test instance (`TIDEPOOL_INSTANCE=test`, its own data folder) whose outputs have no device, so nothing was audible, beside the everyday Tidepool, which was only read from (performance counters).

**Everyday setup** (the dev machine's own mix: microphone, 5 virtual cables, app inputs; window open on the mixer):

| Process | CPU | RAM | GPU | Threads |
|---|---|---|---|---|
| Engine | 0.24 % of total (3.8 % of one core) | 22.3 MB working set / 8.3 MB private | 0 % | 27 |
| Window | 0.30 % of total (4.7 % of one core) | 28.7 MB / 9.1 MB | 0 % | 7 |

The cables account for most of the engine's share (two cost 3.1 % of one core in Phase 1).

**Heavy mix**: 16 tone inputs, each with gate, EQ and compressor (two also with voice noise suppression), 8 outputs with EQ and limiter, 64 routes, no output devices.

| Measure | Result |
|---|---|
| Engine | 0.18 % of total (2.9 % of one core), 23 MB working set / 8.7 MB private |
| DSP per block | 299 µs average, 705 µs worst (2.8 % of the real-time budget); no underruns or glitches |
| With the window open, minimised or closed | The engine's share doesn't change (2.7–3.0 % of one core): meter frames are cheap to make |

**Window by mode**, same mix, 30 Hz meters. "Before" is the build at the start of Phase 8 with steady tones; "after" is with the two fixes below. "Every meter moving" uses 10–17 Hz tones, whose peaks change every frame as music's do.

| Mode | Before | After, steady tones | After, every meter moving | RAM |
|---|---|---|---|---|
| Standard | 7.2 % of one core | 0.4 % with the outputs muted; 7.9 % with all 8 outputs moving (each sums four tones, which beat), measured before the Limit chip fix | 8.7 % | 31 MB |
| Compact | 3.8 % | 3.9 % | 4.9 % | 26 MB |
| Vertical | 5.0 % | 1.3 % | 5.3 % | 30 MB |
| Minimal, performance mode, minimised | ≈ 0 % | ≈ 0 % | ≈ 0 % | 24–31 MB |

Findings and fixes:
- **Meters redrew when nothing changed.** Every meter frame rewrote every meter row, and the readings differ in their last digits every time, so each frame redrew all meters even for silent or steady channels. Meter positions are now rounded to 1/1024 of the meter (finer than a pixel) and a row is set only when it changed. A silent channel now costs nothing to draw.
- **The output's Limit chip was re-evaluated on every meter frame.** Its colour (orange while limiting) was read from the meter, and the chip animates its colour, so every frame re-evaluated it. "Limiting" is now a flag of its own, set only when it changes. One moving output meter: 4.9 % → 3.9 % of one core.
- **Still to do (step 2):** a frame where many meters move repaints most of the mixer: the changed areas merge into one band across the window. A full repaint of the window costs 1.5 ms at 2 × 1 channels, 2.75 ms at 16 × 8 and 3.7 ms at 32 × 16, measured with Slint drawing flat out. And one visible moving meter costs about 3.5 % of one core (1.2 ms a frame) although it repaints only a 16-pixel-wide strip: most of a frame's cost doesn't depend on what changed. *Done in step 2: see "Meter frames" under Phase 8: rendering.*
- In standard mode at 1360 px wide, the 9 outputs of this mix squeeze the inputs into a sliver (one input partly visible), so most input meters were out of view in these runs; a moving input meter there cost about 1 %. The layout itself is for the design review (step 5).
- In performance and minimal modes, and minimised, the window asks for no meters and costs ≈ 0 %.

**Optional parts at work, then switched off** (spec §24 #24). The heavy mix plus Tidepool's test VST3 plugin on two inputs (two plugin processes), a 4-track recording, a VBAN stream out to 127.0.0.1 and back in, and a level trigger:

| | CPU (one core) | RAM (working set) | Threads | Processes |
|---|---|---|---|---|
| At work | 5.8 % (engine 5.0 %, plugins 0.4 % each) | 46.6 MB (engine 31.0, plugins 7.8 each) | 14 + 3 + 3 | 3 |
| Switched off (Settings → Features) | 3.1 % | 25.5 MB | 6–8 | 1 |

Switching them off cut CPU by 46 % and memory by 45 %. Three on/off cycles returned to the same memory each time (10.9–11.2 MB private, 279 handles), so nothing leaks.

**Against the targets:**

| Target | Result |
|---|---|
| Background engine RAM 20–50 MB | 20–23 MB (heavy mix), 31 MB with plugins, VBAN and recording at work ✅ |
| Compact interface + engine 35–70 MB | 26 + 20 = 46 MB ✅ |
| Idle CPU < 0.5 % | Everyday engine 0.24 % of total ✅ |
| Basic mixing CPU < 2 % | Heavy mix 0.18 % engine + 0.54 % window (every meter moving) = 0.72 % of total ✅ |
| Minimal GPU use | 0 % in every case ✅ |
| No rendering when minimised | ≈ 0 % ✅ |

## Phase 8: rendering (2026-12-07)

**Patchbay cables drawn once, as pictures.** Each cable used to be a drawn item of its own, and the renderer drew every one again on each frame, so a frame cost grew with the cables, not with what changed. The cables are now drawn by the window's own code (tiny-skia, already built in through Slint's SVG support) into 256-pixel square tiles at the window's scale, only for the part of the canvas on screen; scrolling just moves the pictures. A tile is drawn again only when a cable crossing it changes (moving a box redraws that box's cables only), tiles out of view are freed, and closing the patchbay (other page, the matrix, compact or minimal mode) frees them all. The selected cable and the one being dragged stay drawn items, each in a box of its own size (the dragged one was canvas-sized: one full-canvas redraw per mouse move).

Same method as Phase 4 (a display-only `--dev-demo-mix` window, 10 wheel steps posted per second, a 1360 × 820 window at 100 % scale):

| Mix | Scrolling, before | Scrolling, after | Idle | RAM |
|---|---|---|---|---|
| 16 × 8 | 12.5 % of one core | 2.3 % | 0.33 % | 31 MB working set / 13 MB private |
| 48 × 24 | 43 % (about 40 ms a frame: visibly choppy) | 5.2 % | 0.42 % | 34 MB / 16 MB |

A tile is 256 KB at 100 % scale (576 KB at 150 %), and only tiles with a cable in them are kept: at most a window's worth. Keeping a ring of tiles around the view for scrolling back saved little (1.9 % and 4.4 % while scrolling) for about 1 MB more, so tiles out of view are dropped.

Found on the way: a flat cable (between boxes at the same height) was drawn about a quarter shorter than it is, centred between the ports, because Slint shrinks a path to keep its stroke inside the path's box, and a flat cable's box is only a few pixels tall. The tiles draw cables exactly; the selected and dragged cables now use `fit: preserve`.

**Time from a click or a fader move to the screen.** A test window against a scratch engine (`TIDEPOOL_INSTANCE=test`: 32 test-tone inputs, 4 outputs with no device, so silent). A probe posts mouse messages to that window only and watches one pixel of the window's own drawing (the fader's thumb, the mute button) until it changes: 30–40 tries 300 ms apart, after 10 warm-up moves, and 200 moves 10 ms apart for a continuous drag. Same window size and scale as above. The before and after runs were in performance mode (no meters); the last rows have meters on, with one moving (a 10 Hz tone) and the rest steady.

| | Before | After |
|---|---|---|
| Fader move to the window's pixels (median, 90th percentile) | 10.2 ms, 11.3 ms | 3.3–3.9 ms, 4.5 ms |
| Mute click (shown once the engine confirms it) | 10.8 ms, 11.4 ms | 4.0–4.9 ms, 5.5 ms |
| Same two with a strip selected (inspector open) | | 3.2 ms and 4.0 ms |
| Continuous drag | | 2.7 ms; every move drawn (about 65 a second); 16–17 % of one core (cycle counter) |
| Drawing the frame after a move (median, timing switch on) | 6.2 ms | 2.5 ms |
| Meters on: fader move, mute click | | 3.8 ms (90th percentile 8.2 ms), 4.7 ms (5.5 ms) |
| Meters on: continuous drag | | 3.0 ms, 22.7 % of one core (6.2 % with only the meter moving) |
| Meters on, after the meter fixes below: fader move, mute click | | 2.4 ms, 2.5 ms |
| Meters on, after the meter fixes below: continuous drag | | 1.9 ms, 14.1–14.8 % of one core |

Cause: every fader move sends a command, and the engine's reply makes the window refresh everything that shows the mix. The window built each list (strips, the sidebar, the inspector's bands and controls, compact-mode lists and others) as a new list every time, even when nothing in it had changed, and Slint compares lists by identity, so each move rebuilt and redrew all 32 strips with their route buttons. Now a list that keeps its length is updated in place, row by row, so only rows that changed are touched (`reuse_model` in the window's `main.rs`), and each strip keeps its route-button list. With the timing switch on, the first three moves after the window opened took 30–38 ms, then 5–7 ms; the cause wasn't looked into (the other runs start after the warm-up).

After the window has drawn, Windows' compositor shows the frame at the screen's next refresh (up to 16.7 ms later at 60 Hz) plus the display's own lag. That part isn't measured here and is the same for every app.

**To the audio.** The window → engine → window round trip takes about 0.5 ms (timing switch on). The engine hands the change to the audio thread, which applies it at the start of its next block (up to 5 ms with the engine's 5 ms period). The block then goes through the output queue: 11 ms to the headphones with the Low queue, 16 ms with Standard (table above). So a fader move starts to be heard about 11–16 ms after the move (Low queue), and the gain then glides to its new level over 15 ms so the move doesn't click. Not measured with sound (that would be audible); composed from the measured parts.

`TIDEPOOL_DEV_TIMING=1` makes the window print how long each config refresh takes, part by part, and timestamps for pointer input, fader callbacks, engine replies and the start and end of each frame (microseconds since 1970, to line up with outside tools). Its writes slow the window down: with it on, a fader move took about 6 ms instead of 3.3 ms. So latency and CPU are measured with it off, and it is used to see where the time goes.

**Meter frames.** A frame in which one meter moves repaints only that meter's 16-pixel strip, yet it cost about 1.2 ms (3.5 % of one core at 30 frames a second). Slint walks every item in the window to find what changed, then walks them all again to draw, however small the change; it skips an item's children only when the item clips and its clip lies out of view or outside the changed area. The strip and bus cards (and compact cards and vertical-mode rows) now clip, so a meter frame walks the visible cards and draws only the one whose meter moved, and strips scrolled out of view cost nothing. When many meters move, Slint merges the changed areas (it keeps at most three rectangles) into one band across the mixer and repaints it whole, and in that band each fader thumb's blurred drop shadow was computed again on every frame. The thumbs' shadows are now five faint layers, each 1 px wider: plain fills with a blur's falloff, which look the same side by side in both themes.

Same test window and scratch engine as above, standard mode, meters on, cycle counter over 15 s. One meter: one input on a 10 Hz tone, the rest steady. Eight meters: every input on a 10–17.5 Hz tone and three of them also routed to outputs, so the eight meters in view (five inputs, three outputs) change every frame.

| Build | One meter moving | Eight meters moving |
|---|---|---|
| Before (after part 2) | 5.6 % of one core | 9.5 % |
| Cards clip | 3.6 %; 3.3 % behind other windows | 7.7 %; 8.6 % and 6.7 % behind other windows |
| Cards clip, layered thumb shadows (now) | 2.9–3.0 % (three runs) | 6.2–7.3 % (five runs, median 6.7 %) |
| For comparison: no thumb shadow at all | 2.8 % | 6.0 % |

The first two builds were measured with the window in front, the last ones with it behind other windows, where it still draws (a minimised window draws nothing). The clip build measured both ways shows no difference beyond the spread between runs, which is about ±1 point with eight meters moving. So clipping cards is most of the gain: one moving meter costs about 45 % less (5.6 → 3.0 %) and eight about 30 % less (9.5 → 6.7 %). The layered shadows save roughly 0.3–1 point of that, and cost about as much as no shadow at all. With meters on, a fader move or a click now shows in 2.4–2.5 ms, and a continuous drag costs 14–15 % of one core instead of 22.7 % (table above): both share their frames with the meters.

## Engine guard (2026-12-07)

A second `tidepool-engine.exe` (`--guard`) waits on the engine's process handle and does nothing else until the engine ends (ARCHITECTURE.md). Measured beside the scratch engine:

| Measure | Result |
|---|---|
| CPU | 0.00–0.02 s in all (starting up); nothing while it waits |
| Memory | 1.4 MB private, 7.9 MB working set (mostly the program file, shared with the engine) |
| Threads, handles | 4 (Windows' own worker threads), 124 |

With its hidden window for Windows ending the session (Phase 8, step 6, 2026-12-10): 1.55 MB private, 5 threads, 134 handles.

## Stress and long running (2026-12-08)

The stress mix of Phase 8, step 4 (TESTING.md): 49 inputs, 16 outputs, about four routes per input, 234 effects, two test plugins, a VBAN stream sent and received on this PC, a test window open behind other windows. Scratch engine from the release build with debug information (`target\diag`); CPU from cycle counts, as a share of one core.

**A: 30 minutes of heavy use** (53 commands a second, a structural change every 10 s, a plugin restart a minute, a profile switch every 2 minutes, a 30 s recording every minute):

| Process | CPU (one core) | Private memory | Handles | Threads | Other |
|---|---|---|---|---|---|
| Engine | 12.6–17.6 % (average 15.3 %) | 25.4–37.8 MB, level from minute 13 | 288–304 | 10–14 | DSP load 11–15 %, longest block 2.0–3.3 ms, no output glitches |
| Window | 11.3–14.4 % (average 12.8 %) | 17.4–20.6 MB | 220–228 | 4–10 | 14 GDI, 19–20 USER objects |
| Guard | | 1.3 MB | 124 | | |
| Two plugin processes | | 2.7–2.9 MB together | | | |

Engine memory moves by up to 12 MB from one sample to the next (a running recording adds about 2 MB on average), and its range stayed the same from minute 13 to the end.

**B: 2 h 7 min of light use in the background** (a few commands every 4 s, a structural change every 5 minutes, a plugin restart every 15, a profile switch and a recording every 30, the window reopened hourly; planned for 4 hours, cut short when Windows was shut down). Averages of the first and last quarter show growth; there was none:

| Process | CPU (one core) | Private memory | Handles | Threads | Other |
|---|---|---|---|---|---|
| Engine | 12.7–15.8 % (average 14.0 %) | 30.3–33.3 MB (33.0 → 32.3) | 288–299 (298 → 290) | 10–12 | DSP load 11–14 %, longest block 2.2–3.3 ms, no output glitches |
| Window | 6.3–8.6 % (average 7.2 %) | 16.8–20.2 MB (19.4 → 18.1) | 220–229 (220 → 221) | 4–10 | 14 GDI, 19–20 USER objects throughout |
| Guard | | 1.3 MB | 124 | | |
| Two plugin processes | | 2.7–2.9 MB together | | | |

The user's own Tidepool, running beside both runs (2 h 37 min, read only): 9.1–9.3 MB private, 432 handles and 25 threads at every sample.
