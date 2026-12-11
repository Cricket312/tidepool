# Architecture

## Processes

```
 tidepool.exe (window)            tidepool-engine.exe (engine, always running)
 ─────────────────────            ──────────────────────────────────────────
 Slint UI, software renderer      control thread ── owns MixerConfig (source of truth)
 mirrors MixerConfig        ◄──►  IPC server (named pipe, owner-only DACL)
 never touches audio              audio threads (MMCSS "Pro Audio"):
                                    clock thread  ── main output device, runs the mixer
 Macro pad companion, Aqua  ◄──►    capture threads ── one per input strip
 Glass, scripts (same API)          secondary output threads ── one per extra device

                                  tidepool-engine.exe --guard (waits on the engine;
                                  starts it again after a crash)
```

**Why two processes:** the spec requires that closing, freezing or crashing the interface never interrupts audio. A separate process is the only guarantee. Killing the window was tested and audio continued with zero glitches. Closing the window also frees all of its memory, because the process exits. Both processes are measured and reported in [PERFORMANCE.md](PERFORMANCE.md), so splitting them hides no resource use.

**Watchdog:** if the window loses its connection unexpectedly, it relaunches the engine (at most once every 5 s; 0.4 s after the engine was killed, in the Phase 8 failure tests).

**Guard** (`engined/src/guard.rs`): the window is often closed, and the tray lives in the engine, so the engine also starts a guard as it starts: the same program with `--guard <engine pid> <the engine's arguments>`. It opens the engine's process and waits on it, doing nothing else but keep a hidden window for Windows ending the session (below): 1.6 MB private, no CPU. When the engine ends, its exit code decides. A crash is a panic (101) or a Windows exception (0xC0000000 and up, except Ctrl+C's 0xC000013A). Anything else ends the guard too: a deliberate exit (0), another engine already running (3), or the engine ended from outside (`taskkill /F` leaves 1, `Stop-Process` −1). After a crash it waits 2 s, so a window's restart goes first, and steps aside if an engine's pipe exists by then (`Pipe::exists`, which doesn't connect, so the engine never sees it as an app). Otherwise it starts the engine with the same arguments plus `--guarded`, so that one starts no guard of its own, and goes on watching it. At most three restarts a minute; then it gives up and logs it. It writes to the engine's log without rotating it. A hung engine isn't detected (it hasn't exited).

A deliberate exit (tray "Exit", Settings "Stop engine and quit", or the API `shutdown`) broadcasts `shutting_down` first, and the window then closes instead of restarting the engine.

**Windows ending the session** (shutdown, restart, signing out, or an installer closing Tidepool through the Restart Manager): the tray's hidden window is a top-level window, so Windows asks it too. `WM_QUERYENDSESSION` is always answered yes (Tidepool never holds a shutdown up). `WM_ENDSESSION` says what is happening (`ENDSESSION_CLOSEAPP` for the Restart Manager, `ENDSESSION_LOGOFF` for signing out); Windows may end the process as soon as the tray thread returns from it, so the thread sends the reason to the control loop and waits, at most 4 s, until the engine has closed. The engine goes through the same steps as Exit: `shutting_down` to windows, the recording finished (its note says why), plugin states saved, devices closed, cables detached, the config saved. It logs the reason and how long that took, then lets the tray thread return. It exits with code 0, so the guard starts nothing. The guard and the window process each have a hidden top-level window of their own for the same messages: the Restart Manager closes nothing while one of the processes it was given has no window it can ask (it took the guard for such a process), and Slint's window can't see the messages. Both agree; once the session ends, the guard ends without restarting anything, and the window process quits (or ends 2 s later if its UI thread is stuck). The window's connection thread notes the engine's `shutting_down` itself, so a busy UI thread can't let the engine be started again. A window whose engine went away doesn't start another while Windows is shutting down (`SM_SHUTTINGDOWN`); the guard checks the same before a restart. Installers should give the Restart Manager Tidepool's processes rather than its files: a file can be open in a Windows service too, and then the Restart Manager does nothing.

**Tray and background mode:** the engine owns the tray icon. It runs on its own thread with a hidden window and a Win32 message loop, which is the only way to receive tray clicks. Menu choices are sent to the control loop as messages, so they go through the same command path as API clients. "Open mixer" raises a connected window (`activate` event) or launches `tidepool.exe`. Release builds of the engine use the Windows subsystem, so starting at login shows no console; the command-line modes attach to the parent console instead.

**Icon:** `tools/make-icon.ps1` draws Tidepool's icon (the window's logo, two waves on a seafoam tile) at every size Windows uses, 16 to 256 px, with relatively thicker strokes at the small sizes, and writes `assets/tidepool.ico`, `assets/tidepool.res` (an icon resource, ID 1) and `assets/tidepool.png`. The four programs' build scripts link the `.res` in, so Explorer, shortcuts, Settings → Apps and the taskbar show it. The tray loads it from the engine at the tray's size; the window and the setup set their title-bar and taskbar icons from it through winit (`crates/ui/src/window_icon.rs`, shared by both) at the sizes for the window's DPI, again when the DPI changes, because winit's windows have none.

## Engine threads and real-time rules

The **clock thread** waits on the main output device's WASAPI event. On each wakeup it:
1. drains parameter messages from a lock-free SPSC queue (`rtrb`),
2. pulls every input through its clock bridge,
3. runs the mixer,
4. writes the main output and pushes other buses into their bridges.

All audio threads register with MMCSS "Pro Audio" at high priority, including the virtual cables' USB/IP reader, pacer and writer threads. At normal priority, a full-CPU compile stalled those for 27 ms in the first stability run.

Rules for this thread and the capture and secondary output threads: no heap allocation, no locks, no file, network or console I/O, no logging. Buffers are sized when the mixer is built on the control thread. Errors leave the loop and are reported through a channel. Meters and statistics are atomics the control side reads.

If no main device works, the clock thread falls back to a 10 ms timer so inputs stay metered until a rebuild succeeds.

## Signal flow

```
strip:  input → gain → phase/mono → effect chain → [meter]
        → pre-fader sends (× mute/solo)
        → fader × balance × mute/solo → post-fader sends
send:   channel mode (stereo/mono/L/R/swap) → delay → level → bus
        (mix-minus buses also get every non-excluded strip, post-fader, at unity)
bus:    Σ → fader/mute → effect chain → submix sends to later buses → safety limiter → mono fold
        → clamp ±1 / NaN guard → [meter] → output delay → device
        (buses run in dependency order; the reducer refuses loops, including through cables)
```

All gain changes ramp linearly over 15 ms, so faders, mutes and routes never click. Disabled effects cost nothing: the processing call is skipped, and an EQ whose bands are all flat is skipped too.

## Clock bridging (drift compensation)

Every device has its own crystal, so two "48 kHz" devices drift apart by tens of ppm. Each bridge between threads is a ring buffer plus a 4-point cubic resampler running at a ratio within ±0.5% of 1.0. A PI controller steers the ratio to hold the buffer at its target fill.

Lesson learned (see `crates/dsp/src/resample.rs`): the raw ring-buffer fill jumps by a whole capture packet whenever one lands. Sampling that at the output block rate aliases into slow beat patterns that the controller chased; at 60 ppm there was a full-packet jump every ~83 s. The fix was to timestamp each write and use the **time-interpolated** fill, as JACK-style bridges do. Simulated at ±100 ppm, it holds the fill within one packet, with ratio wobble below 5×10⁻⁴.

Target fill = largest producer packet + largest consumer block + margin. The margin starts at 2 ms, the minimum safe latency for regular devices. Two refinements came from stability runs:
- Packet and block sizes can vary (the Low output queue writes one period ± jitter), so the target tracks the largest seen, including across re-primes.
- Some producers are irregular: a loopback tap's 10 ms packets follow the cable's USB timing and can bunch up. Each underrun grows that bridge's margin by 2 ms, up to +20 ms, so it settles at the smallest cushion its source needs. Each clean minute shrinks it by 1 ms again, so a burst of load (a game loading, a compile) doesn't keep the latency up for good.

Each stream reports its underruns, overruns and current cushion (`bridge_ms`, including the resampler's delay) in the engine status.

### Sample-rate conversion

- **Virtual cables** are 48 kHz devices. Their bridges have different rates on the two ends (48 kHz cable, engine at 44.1/48/96 kHz...), and convert with Tidepool's own resampler, `crates/dsp/src/sinc.rs`: 64-tap windowed sinc (Kaiser, β = 8), 128 tabulated phases with linear interpolation between them, cutoff at 0.9 × the lower Nyquist frequency. The bridge's ratio is then the nominal ratio × the drift correction, and the PI controller works in consumer frames so its loop behaves the same at any ratio. Fill and target are in producer frames; the consumer block counts as block × ratio. Measured: error below −70 dB, 0.67 ms of added delay, 0.2 % of a core per stereo stream. The cable's loopback tap also opens at 48 kHz, so Windows doesn't resample it first.
- **Bridges with the same rate on both ends** keep the cheap cubic interpolator: it only corrects drift (±0.5 %), where its error is far below audibility, and adds only 1–2 frames of delay.
- **Physical devices** whose mix format isn't float32 at the engine rate still use Windows' shared-mode converter (`AUTOCONVERTPCM | SRC_DEFAULT_QUALITY`). Example: the Scarlett Solo's 44.1 kHz output against a 48 kHz engine. Its quality is good; ours could replace it later (opening the device at its own rate and converting in the bridge).

## WASAPI stream strategy

1. Mix format is float32 at the engine rate: use it natively. With `low_latency` on, ask IAudioClient3 for a period near 5 ms, aligned to the device's fundamental period.
2. Otherwise: request float32 at the engine rate and let Windows convert, at the default period of about 10 ms. A device with more than two channels keeps all of them (falling back to stereo if Windows won't convert that layout), so any of its channels can be picked.

Channels: an input strip turns the device's frames into stereo by its `InputChannels` (one channel, a pair, or bit masks summed per side; `map_to_stereo`); a bus writes its stereo into the device's channels by its `OutputChannels` (the first pair, any pair, or bit masks per side, a channel in both getting the mono mix; `stereo_to_device_map`), with every other channel silent. Two buses on different channels of one device are two shared-mode streams, which Windows mixes, so they don't disturb each other.

Event-driven shared mode throughout. An output bus can ask for exclusive mode instead (`BusConfig::exclusive`): `open_exclusive` asks the device which format it takes at the engine rate (`IsFormatSupported` in exclusive mode: float32, 32-bit, 24 in 32, packed 24, 16-bit; all channels, then stereo), opens it event-driven at its shortest period (at least 3 ms; when the driver reports `AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED`, at the period that fits its buffer), and the render loops mix into a float buffer and convert it into the device's format (`write_samples`, clipped). In exclusive event mode the device takes a whole buffer every period, so an empty buffer there isn't counted as a glitch. ASIO is planned.

## Control side and state sync

`MixerConfig` (in `tidepool-proto`) is the single model. Every change is a `Command` applied by one deterministic reducer, `MixerConfig::apply`. The engine applies it, increments `rev`, and broadcasts `Applied { rev, command }`. Every client applies the same command to its own copy. A gap in `rev` makes a client re-fetch full state.

**Slow clients.** Each client has a bounded queue (256 messages) drained by its own writer thread; the control loop never waits on it. A message that doesn't fit is dropped and the client is marked. The loop then sends it the whole `state` again, every 0.5 s until it fits, and a window also its open questions (app requests, permission questions). A meter frame that doesn't fit is only dropped: the next one replaces it. So a window that froze shows the current mix when it wakes, even if the change it missed was the last one. Inside the window, the pipe's reader thread hands events to the UI thread; a meter frame is dropped while three are already waiting there, so a hung UI thread doesn't pile them up in memory.

**Saving.** A change is saved at once if nothing was saved in the last second, otherwise one second after the last save (`save_due`), and on shutdown. So a single change is on disk at once, and a fader drag writes at most once a second. A save writes a temp file, flushes it to disk, copies the current file to `config.json.bak`, then renames the temp file over it. A file that won't load is renamed aside ("config unreadable (date and time).json", never overwritten). The engine then loads the backup, or starts a new mix if that fails too, and the next window to connect gets an `error` event saying which.

The mixer, the routing matrix and the patchbay (Routing page) all go through this one reducer, so the spec's "no three separate routing systems" holds by construction. The Routing page's connection editor sends the same `SetRoute`, `SetRouteDelay`, `SetRouteOptions`, `SetBusSend`, `SetMixMinus` and `SetBusOutput` commands as the mixer's bus buttons and the inspector. Before connecting, it runs the command on a copy of the config, so cells and cables that would make a feedback loop are marked with the reducer's own explanation.

Command kinds:
- **Parameter** commands (fader, EQ, gate…) become `RtMsg`s for the audio thread. They take effect within one block, with no glitch.
- **Structural** commands (devices, adding or removing strips and buses, cables) rebuild after a 250 ms debounce, **partially**:
  - Each stream (capture, cable tap, app capture, secondary output, cable bus) has a key: its device, channels, cable or app. A running, healthy stream whose key is unchanged is kept. Failed ones are reopened, and those no longer needed are stopped with their own stop flag (each stream has one).
  - "Follow the Windows default" is resolved to the current default device first, so a changed default reopens exactly the streams that follow it.
  - A new mixer is built on the control thread and handed to the clock thread through a lock-free queue (`MixerSwap`). Between two blocks, the clock thread moves the kept streams' bridge ends from the old mixer into the new one and swaps; the old mixer goes back to be freed off the audio thread.
  - Cables whose USB/IP links change are reconnected; the others keep their links.
  - Only engine settings (rate, periods, output queue), the clock device, or "Restart audio engine" restart everything.
  - Stream status lives in a table keyed per stream, so keys stay valid as streams come and go. Verified live: 0 ms of dropouts on a running stream while strips and buses were added and removed.

## Effect chains

Model (`tidepool-proto::effects`): every strip and bus has `effects: Vec<Effect>` in processing order, plus `effects_bypass`. An `Effect` is an id, `enabled`, `mix` (wet share 0..1) and an `EffectKind` with its parameters. Each kind describes its parameters (`params()`: key, label, range, default, unit, scale) and sets one by key (`set_param`, clamped). The UI's Effects tab, the API and, later, MIDI and automation all use these descriptions, so a new effect type needs no editor code of its own. Strips get gate → EQ → compressor (off) and buses an EQ (off) when created; configs from before chains are converted on load, keeping their settings.

Audio side (`engine::fx`):
- A `Chain` holds one slot per effect: the processor inline, its latest parameters, and a wet smoother (10 ms fades when an effect is switched on or off, or its mix changes).
- **Parameter changes** are small `RtMsg::Fx` messages applied in place (ignored if the slot no longer holds that effect id).
- **Structural changes** (add, remove, move, duplicate) send a whole new chain built on the control side (`RtAlloc::Chain`). On the audio thread the new chain *adopts* the effects it keeps from the old one by id (a move, no allocation), so a compressor's envelope or filter memory carries on, then applies its own copy of their settings (messages sent meanwhile may have missed them). The old chain goes back through the trash queue to be freed off the audio thread.
- Disabled effects are skipped after their fade, so they cost nothing; a whole bypassed chain costs nothing. Measured, the chain adds no cost over calling the same processors directly.
- The bus safety limiter stays outside the chain, always last.

The processors (`tidepool-dsp`): `biquad`/`eq` (parametric EQ), `tone` (graphic EQ, filter, stereo width, phase/alignment), `dynamics` (gate, compressor), `dynamics2` (expander, lookahead limiter, de-esser, 3-band compressor), `level` (auto gain, loudness normaliser), `color` (bass enhancer, exciter), `time_fx` (delay, reverb, pitch shift). They share one shape: `new(sample_rate, params)` allocates everything (delay lines are sized for the parameter's maximum at that rate), `set_params` and `process_stereo` never allocate, and `reset` clears the state. Notes on the less obvious ones:
- **Limiter**: the gain is the minimum over the lookahead window (a sliding minimum with a monotonic queue), smoothed by a box average of the same length, and the audio is delayed by that length. The gain is therefore fully down before a peak arrives, and the output can't go over the ceiling.
- **De-esser**: a dynamic high shelf. The level above the frequency is measured on a side chain, and the shelf's gain is recomputed every 16 frames.
- **3-band compressor**: Linkwitz-Riley crossovers (4th order). The low band also goes through an all-pass at the upper crossover, so the three bands sum back flat.
- **Reverb**: a Freeverb-style network (8 parallel comb filters with damping, then 4 all-passes per channel), with delays scaled to the sample rate.
- **Pitch shift**: two delay-line taps that sweep at the pitch ratio, faded in and out with sin² windows half a grain apart, so their gains always add to 1. It adds half a grain of delay.
- **Loudness**: BS.1770 K-weighting (a +4 dB shelf at 1.7 kHz and a 38 Hz high-pass) then a running mean square with a 1.5 s time constant (close to the standard's 3 s short-term window). Below −70 LUFS the gain holds.

Effects that delay the audio report it (`EffectKind::latency_frames`: limiter lookahead, half a pitch grain, the smaller phase delay). It isn't compensated yet. The plan (step 6) is to feed it into the route-delay machinery that already aligns routes.

### Sidechain keys

A compressor or a ducker can have a `key`: another strip or bus whose level drives it (`Effect::key`, set with `SetEffectKey`). The reducer refuses a key on other types, on the effect's own strip or bus, or to one that doesn't exist. Removing a strip or bus clears the keys that pointed at it, and loading a config drops invalid ones.

On the audio thread (`engine::keys`):
- Each strip or bus used as a key has a `KeyTap`: a ring of its last `MAX_BLOCK` frames. Strips write theirs after their effects and mute, before the fader (silence when muted or without input); buses write their output as heard, before the output delay. Strips and buses that aren't keys have no tap and cost nothing.
- A keyed effect's slot has its own key buffer. Each block, it copies the latest frames from the key's tap into that buffer, then the effect detects on them instead of on its own input.
- Strips run in key order (`MixerConfig::strip_key_order`, sent as `RtMsg::StripOrder`): a strip that keys another one is processed first, so its frames are from the same block. A key that hasn't run yet in this block (a bus keying a strip, or a bus later in the bus order) gives the frames just before. It is one block late but still continuous. Key cycles are allowed and broken the same way.
- A key carries only level into the effect, never audio into the mix, so keys can't create feedback loops and aren't part of the routing graph.
- Changing a key is a parameter change (`RtMsg::Fx` carries the key's slot). The engine gives the audio thread a tap through the allocation queue when a strip or bus becomes a key (`RtAlloc::KeyTap`), and takes it back to be freed when it no longer is. A missing tap reads as silence.

The ducker (`dsp::duck`) follows the key with a peak detector that releases in 10 ms. While the key is above the threshold, and for the hold time after it drops, the gain target is −amount. The gain moves there with one-pole attack and release in dB, and is converted to linear only while it is changing.

### Noise suppression

`dsp::denoise::Denoiser` has two modes, both built when the effect is created, so switching between them never allocates.
- **Voice** is RNNoise: a small recurrent network over 22 bands, plus a pitch filter, on 10 ms frames at 48 kHz. It works on the mono mix of both channels on the 16-bit scale, and writes the result to both channels. "Most reduction" blends the output with the input of one frame earlier (RNNoise's output lags one frame), so noise goes down at most that far.
- **Steady noise** is a short-time Fourier suppressor: 512-point frames (1024 at 96 kHz), half overlapped, sqrt-Hann windows. Per bin, it tracks a noise floor: the smoothed power's minimum, allowed to rise 4 dB/s, times 2 because a minimum reads low. The gain is a Wiener gain from a decision-directed a priori SNR (α = 0.98), never below the reduction limit, lightly smoothed across neighbouring bins. Both channels get the same gains.
- **Framing**: blocks of any size are cut into the mode's frames and back. The output waits as little as the block size allows: `hop − gcd(block, hop)` frames, so nothing at 10 ms blocks with Voice, 5 ms at 5 ms blocks. If a block arrives that would run dry (the block size grew), the delay grows once, so the output never has gaps. `latency_frames()` gives the current delay. `EffectKind::latency_frames` gives the most it can be (20 ms for Voice, 10.6 ms for Steady), for the editor and for latency compensation later (step 6).
- Voice needs 48 kHz. At other engine rates it runs as Steady noise, and the editor says so.

**`crates/rnnoise`** is the RNNoise inference code from `nnnoiseless` 0.5.2 (BSD-3-Clause, notices kept), changed for real time. `nnnoiseless` reaches its FFTs through `easyfft`, which keeps FFT plans and scratch buffers in thread-local caches filled on first use. That means planning and allocating in the audio thread's first frame, and again after every full restart, since the audio thread is new each time. Here the FFTs (`realfft`) are planned with their buffers when the `DenoiseState` is created, on the control side, and the shared tables are built then too. `process_frame` never allocates, locks or plans. A test runs both versions on the same input and gets bit-identical output.


### Presets

`tidepool-proto::presets`. A preset effect is an effect's settings without its id and key slot. Its sidechain key is kept by name (`KeyName::Strip("Microphone")`), so a preset works in any mix that has a strip or bus of that name. Loading resolves the name, never to the effect's own strip or bus.
- **Factory presets** are code (`factory_effects`, `factory_chains`): every client and the engine have the same ones, addressed by a stable key (`PresetRef::Factory("voice-clean")`). A test checks that every parameter key they set exists and every value is in range.
- **The user's presets** are part of `MixerConfig` (`presets`): saved atomically with the mix and its backup, and changed only through the reducer (`SaveEffectPreset`, `LoadChainPreset`, `ImportPresets`...). So the window, the API and later automation all see the same library, and a preset load is just another command. Loading a chain is a structural chain change on the audio thread (a new `Chain` through the allocation queue). Loading an effect preset is a parameter change.
- Every preset command checks everything before it changes anything, including allocating ids. A refused command isn't broadcast, so a half-applied change would leave the engine's id counter different from the clients'.
- **Files**: `PresetFile` is the library plus `"tidepool_presets": 1`. Newer formats are refused rather than misread. Import runs on a copy of the config first (so the window reports exactly what will happen), then as `ImportPresets`, which clamps every setting and renames clashes ("Voice (2)"). Configs from disk get the same cleaning (`sanitize_presets`: names, ids that clash with anything else, limits).
- **Dialogs** (`ui::files`): Windows' own Open and Save dialogs, each on its own thread with COM initialised there, owned by the Tidepool window. The answer comes back through `slint::invoke_from_event_loop`, so the UI thread never sits in a dialog's message loop with the app state borrowed.


### Live effect readings and latency compensation

- **Readings**: each strip and bus has a `ChainMeters` block in the `MeterBank`, with one slot per chain position. Once per block, every active effect reports `FxDsp::telemetry()`: its deepest gain reduction, its loudest detector level (dBFS, or LUFS for loudness), a gate's or the voice detector's state, the gain an automatic effect applies, and the delay it adds right now. The chain writes it to its slot with atomics (max for peaks, plain stores for states). An effect that's off clears its slot. The engine's meter frames carry them as `effects: [{id, gr_db, level_db, active, gain_db, latency}]`; the window matches them to the selected effect by id. The strip's own gain-reduction meter takes the same per-block reading, so nothing is read twice.
- **Partial mix of a delaying effect**: effects that can delay (limiter lookahead, pitch-shift grains, phase delay, noise suppression framing) have a dry delay line in their slot. It always runs, set to the effect's current delay, so when Mix is below 100 % the unprocessed signal is mixed in at the same time as the processed one. A rebuilt chain takes the dry line over together with the effect.
- **Keeping inputs in sync** (`BusConfig::align_inputs`): twice a second the server asks the engine to `align`. It reads each strip's current chain delay from those meter slots, works out the compensation for every route into an aligned bus (`compensation()`: the slowest routed strip minus this one), and adds it to the route's own delay through the existing route delay lines (a 10 ms crossfade when it changes). So switching noise suppression on or off moves the other inputs' delay with it within half a second. Routes into other buses get none.

### VST3 plugins

A plugin effect (`EffectKind::Plugin`: the .vst3 path, the effect's class id, its name and vendor, and its saved state) runs in a process of its own, so a plugin that crashes or hangs can't take the engine down. Four parts:

- **`tidepool-plugipc`**: what the engine and the host share. Audio: a shared-memory `Channel` (named `Local\Tidepool-<pid>-fx<effect>-<n>`) with two single-producer, single-consumer rings of interleaved stereo frames (engine → host input, host → engine output), monotonic counters with release/acquire ordering, an auto-reset wake event, a heartbeat counter and the plugin's latency. Control: JSON lines on the host's stdin/stdout (`load`, `set_param`, `get_state`, `open_editor`, `close_editor`, `quit`; `loaded`, `param_changed`, `state`, `latency_changed`, `editor_open`, `error`).
- **`tidepool-plughost`** (`tidepool-plugin.exe`, next to the engine): `--scan <path>` prints a file's effects; `--host` runs one. Its main thread is the plugin's UI thread (COM/OLE initialised, per-monitor DPI aware; parameters, state, its window). An audio thread at MMCSS "Pro Audio" priority waits on the wake event and runs `process` over whatever input is queued, in blocks of at most 2048 frames; with no audio it still passes parameter edits to the processor (a zero-length `process`), so a saved state includes them. Anything the plugin prints goes to stderr, never into the replies. The host's own COM objects (host application, component handler, memory stream for state, parameter change queues, messages and attribute lists for plugins with a separate controller) are in `com.rs`; the window, sized and resized as the plugin asks, in `editor.rs`. Uses the `vst3` crate's bindings (MIT/Apache).
- **Engine side** (`tidepool_engine::plugins`): one `PluginLink` per plugin effect, kept by effect id in a process-wide registry so rebuilt chains and mixers reuse it. Each block the audio thread pushes the input, wakes the host and pulls the output the host made `prefill` frames earlier (`prefill` = two engine periods + 64 frames, written as silence by the host when it starts). It never waits: if the output isn't there, the block goes out unprocessed and the frames owed are dropped when they arrive, so the delay stays exactly `prefill` plus the plugin's own latency. That delay is the effect's latency for compensation, and it's also the delay of the effect's dry line, which is what comes out while the plugin isn't running: timing never jumps. A restarted host gets a new channel: the control side leaves it in an atomic slot, the audio thread swaps it in at a block boundary and leaves the old one for the control side to free.
- **Service side** (`engined/src/plugins.rs`, `PluginHub`): starts a host per plugin effect, in a job object that ends them if the engine ends; restarts one when the effect's plugin, its state (a preset was loaded) or the sample rate changes. It watches each process: exited (crashed), no heartbeat for 2 s while audio flows (hung; audio counts as stopped only after 250 ms with no block, since the check runs after every message the loop handles, and the 2 s start once the plugin has loaded), or not loaded within 20 s; then it's restarted after a second, up to three times a minute, else left stopped until the user's "Restart". A load error (missing file, unknown effect) isn't retried. After an edit settles for a second, the plugin's state is fetched and stored in the config (no command broadcast: clients don't need it); at shutdown, unsaved states are fetched first. Scanning runs `--scan` for each .vst3 file or bundle in the standard folders and `plugin_folders`, one process per file with a 20 s limit, and caches the list in `plugins.json` in the data folder.

### Surround buses

`BusConfig::layout` (`proto::surround`): stereo, quad, 5.1 or 7.1, in Windows' channel order. Everything outside the bus stays stereo: strips, effects, bridges, delay lines (now made for any channel count), recordings. Inside the mixer a surround bus has an N-channel buffer:
- **Routes**: each route carries a weight matrix (`route_matrix`: how much of the source's left and right goes into each bus channel) for its `SurroundPosition`, recomputed on the audio thread when the position changes (pure arithmetic, no allocation). Mixing is `bus[c] += gain * (w[c].l * L + w[c].r * R)`.
- **Bus processing**: fader and mute over every channel; one safety limiter per channel pair; the output delay line has the bus's channels; the stereo-only parts (effects chain, mono fold) are skipped.
- **Sends**: `convert_matrix(from, to)`: the same speakers map straight across, a stereo destination gets the downmix, missing speakers fold into the front pair.
- **Stereo views**: meters, sidechain keys and the recorder take the stereo downmix (`downmix_matrix`, ITU-style: centre and surrounds at −3 dB, LFE left out).
- **Outputs**: `Mixer::process` returns the main bus with its channel count; `bus_to_device` writes it to the device's first channels (or folds it to stereo for a device with fewer). Secondary devices and cables get one stereo bridge per channel pair (`BusSink::Pairs`); every bridge sees the same pushes and pulls, so their drift correction stays identical and the channels stay sample-aligned.

### ASIO (optional module)

`crates/asio` (GPLv3) is compiled in only with the engine's `asio` feature (`tidepool-engined --features asio`); without it, ASIO settings and sources are kept but report that the build lacks them. The crate defines the ASIO driver interface (IASIO's vtable and structs) itself, so no SDK files are needed. A driver is created with `CoCreateInstance` (its class id doubles as the interface id, as ASIO requires) on an apartment-threaded clock thread.

With `EngineSettings::asio` set, the clock thread runs from the driver: `create_buffers` asks for double buffers on every input and output (up to 32 each) and installs callbacks. ASIO callbacks carry no context, so they reach one process-wide `Signal` (one driver at a time, as with every ASIO host): `bufferSwitch(index)` stores the index and sets an event. The clock thread waits for it, reads the half that's ready for each input (converted to floats by sample type), feeds the strips that take ASIO inputs straight into the mixer (`StripInput::Direct`, no bridge), runs the mixer for one buffer, mixes the buses that play into ASIO outputs into the driver's channels (`bus_to_device`), writes that half and calls `outputReady`: all within one buffer period. Windows devices are secondary then, bridged as usual. A reset request from the driver, or no switch within 2 s, ends the clock and reports the stream as failed, so the server restarts the engine; any structural change in ASIO mode also restarts it (the routing is fixed when the clock starts).

### Network audio (VBAN)

`proto::vban` has the protocol (a 28-byte header: "VBAN", sample-rate index, samples per packet − 1, channels − 1, data type and codec, a 16-byte stream name, a frame counter; then interleaved samples, at most 1436 bytes) and the address rule (`check_address`: IPv4, private, link-local or loopback only). `engine::vban` runs the network side, never on the audio thread:
- **Receiving**: one thread per UDP port in use (`spawn_receiver`), bound to all interfaces, or to the loopback address only when every stream on that port comes from this PC. A packet counts only if it's an uncompressed audio packet from the address and with the name one of the streams expects; its samples (8- to 32-bit, float, double; mono to both sides) go into that strip's clock bridge, which absorbs the sender's clock drift. Gaps in the frame counter count as lost packets; a sender at another rate is reported, not resampled.
- **Sending**: a bus playing into a stream pushes its output (folded to stereo if surround) into a ring (`BusSink::Net`, dropped when full); one sender thread drains every ring each millisecond into packets of as many frames as fit (≤ 256) and sends them.
- Every engine build starts a new sender with its own routes. Receivers carry on: each takes the new build's routes over a channel and keeps its socket (letting the port go and taking it again made every second rebuild fail: the old socket held the port until its thread noticed, up to 0.2 s later). A receiver whose address must change (streams from the network now, or only from this PC) is stopped and waited for first; one for a port no stream uses any more is stopped. With the switch off, VBAN strips and buses get a status saying so and no socket is opened. Each stream's status comes from its counters: receiving, waiting, silent for N seconds, wrong rate.

## Recording

Settings are config (`MixerConfig::recording`: tracks, folder, format); starting and stopping are requests, so a recording is never "restored" by loading a config.
- **Audio thread** (`engine::recorder::RecTaps`, inside the mixer): one lock-free ring per track, 3 s deep. A strip is written where its sidechain key is taken: after effects and mute, before the fader. A bus is written as heard, before its output delay. Every track gets exactly one block per mixer block: a strip with no input, a muted strip, or one that's gone gets silence at the end of the block. So the files can never drift apart, even if one track is silent for an hour. If a ring is full (the disk stalled for 3 s), the excess is counted as lost and reported.
- **Mixer rebuilds**: the taps follow strip and bus ids, not slots. At a swap the clock thread first applies anything still queued for the old mixer (a recording started a moment ago), then moves the taps into the new mixer, which finds each track's new slot (`Mixer::adopt_recording`). No allocation, no gap.
- **Full engine restarts** (a new clock thread): the old taps go away with the old mixer. The server gives the new engine fresh rings for the same writer and files (`Recording::reattach`), so the recording continues after a short gap, noted in its status. Only a changed sample rate ends it. If no engine comes back within 10 s, the writer finishes the files by itself.
- **Writer thread** (`tp-recorder`): drains the rings every 20 ms into buffered files, rewrites the WAV headers every second (a crash leaves playable files), splits a file before 4 GB, checks free disk space every 10 s (stops below 200 MB), and finishes the files on stop or shutdown. Stopping sets a flag the mixer sees at its next block. The mixer then hands the taps back to be freed off the audio thread, and the writer drains what's left.
- **Files**: `<folder>/<YYYY-MM-DD HH.MM.SS>/<strip or bus name>.wav` (names cleaned of characters Windows forbids, made unique). 24-bit PCM, or 32-bit float with a `fact` chunk; both stereo at the engine rate.

## Macro buttons

`MixerConfig::macros` (`proto::macros`): each button has `actions` (mixer commands, start or stop recording) and, for a toggle, `off_actions`. A toggle has no stored on/off state: it's on while its actions already hold, checked by applying them to a copy of the config and comparing (`MacroButton::is_on`), so it follows changes made anywhere (the strip's own mute button, another client, a preset). The server runs a press (`run_macro`) action by action through the same `apply_command` path as any client command, so each is validated, broadcast and saved as usual; failures are collected and reported together. The window builds actions from plain choices and makes a toggle's `off_actions` as the opposite of each action that has one.

Hotkeys: the engine registers them with `RegisterHotKey` on the tray's thread (it has the engine's only window and message loop), so they work with Tidepool's window closed. `WM_HOTKEY` comes back to the control loop as a tray action and presses the button. Registration results (a combination another app holds can't be registered) are in `status.macros`. Keys that are typed need Ctrl, Alt or Win, so a hotkey never takes a letter away from other apps.
## Profiles

`MixerConfig::profiles` (`proto::profiles`) lists the profiles and the active one; each profile's setup is a file the engine writes (`profiles/<id>.json`: `ProfileFile` with the setup, the names of the cables it uses, and the window's layout). `MixerConfig::setup` leaves out what every profile shares (cables and permissions, presets, plugin folders, the list, the automatic-switching switch) and `with_setup` puts a setup into the live config keeping those; ids only grow (`next_id` is the larger of the two), so nothing made later reuses a profile's ids. An import is fitted first (`fit_import`): its ids that this PC uses for something shared get new ones everywhere they appear (one map works for strips, buses, effects, macro buttons and streams, because ids are unique across kinds), and its cables are this PC's cables of the same name.

The active profile's file is rewritten whenever the config is saved (see Saving, above). A switch saves the active profile, then replaces the config and rebuilds as any structural change does, with one difference: the running mixer is told to fade to silence (`RtMsg::Fade`, 15 ms), the clock thread holds the new mixer until the old one is silent (at most 40 blocks), and the new one starts silent and fades in. When the new profile needs a new clock (another rate, main device or ASIO driver), the engine fades out, waits 30 ms, stops, and starts a new engine that fades in (`Engine::start_faded`).

Automatic switching (`AutoSwitcher` in the engine): every 2 s, while any profile has a rule and the feature is on, the engine lists running programs (a Toolhelp snapshot) and matches the rules against them and the devices present. It switches only when what the rules pick changes; going back needs the auto-switched profile to still be active. Nothing is watched without rules, and the watcher waits while a recording runs. Profile hotkeys share the macro buttons' registration on the tray thread.

The window keeps its layout with each profile: when its layout changes it sends `set_profile_ui`; after a switch, and when it connects, it gets `profile_ui` and takes it (moving the window only when the mode changes). Before switching by hand it saves where it is, so the profile it leaves keeps that.

Backups (`backups/<date time>.json`): the config and every profile file in one, written by the engine once a day, before a profile is deleted or a backup restored, and by hand; the newest 20 are kept. A restore keeps the cables and permissions as they are now, so restoring an old backup never gives back a permission since taken away.

## Macro automation

Pressing a button (`run_macro`, a hotkey, a click) starts a `Run` (`engined::automation`): its actions run on the control loop up to the first wait, and the rest is kept with the time it's due; `next_wake` includes that time, so the loop sleeps until then. Pressing a button whose run is still waiting drops the rest. A hold button keeps a set of holders (an app or window by its connection, the hotkey, the level trigger): its actions run when the first one holds it and its `off_actions` when the last one lets go, stopping its press run if that's still waiting. A connection that closes lets go of what it held. Windows sends no message when a hotkey's key is let go, so after `WM_HOTKEY` the tray thread looks at that key (`GetAsyncKeyState`) every 20 ms until it's up, then reports `HotkeyUp`; re-registering the hotkeys forgets the keys held and the engine lets go of their buttons.

Level triggers read the same meter frame the window gets: while any button has a trigger (and the feature is on), the control loop takes a frame at least every 20 ms (merged into the windows' frames as before, so their peaks aren't lost) and steps each trigger's `TriggerWatch` with the peak of its input or output: over the threshold it holds the button (a push or toggle button is pressed), and it lets go once the level has stayed under for the release time. Presses from a level don't stop a running sequence and aren't logged. A profile switch forgets held buttons and watches (they belong to the setup before); a sequence that switched profile carries on.

## MIDI

MIDI controllers go through Windows' MIDI functions (WinMM, `engined::midi::MidiHub`). The hub opens only the inputs that mappings name (every input while a client is learning), so a controller nobody maps stays free for other apps and costs nothing; while any is wanted, the control loop asks Windows for the list every 2 s and reopens everything if it changed (plugged in or out). WinMM's callback runs on a system thread: it only sends the raw message and the input's name to the control loop (`Ctl::Midi`), where `tidepool_proto::midi` decodes it and each mapping on that control makes a command (applied like any other, so the window sees `applied`) or presses or lets go of a macro button as `Holder::Midi`. Buttons act on the change between up and down; a controller closed or a mapping removed lets go of what it held.

Feedback goes to the output whose name matches the input (with "IN"/"OUT" taken out). After each change to the config, and when a macro button's state changes, the loop works out what each mapped control should show and sends only what differs from what it last sent; a newly opened output gets everything. A fader moved by hand is recorded as already showing its value, so it isn't sent back to it. Outputs whose technology is a synthesizer, and any named "wavetable", are never listed: feedback can't play notes. The feature switch closes everything.

## Device changes and recovery

An `IMMNotificationClient` forwards plug, unplug and default-change events. The engine rebuilds when the Windows default changes and a strip or bus follows it, or when a previously failed stream's device might be back. A stream failure schedules one retry after 2 s, with a retry budget of 3 that resets on every device notification. This way an absent USB mic doesn't cause periodic glitches on the other devices.

## Virtual devices: hybrid transport

Virtual playback and recording endpoints ("cables") come from **emulated USB Audio devices**: a USB/IP server inside the engine, on 127.0.0.1, with usbip-win2 (Microsoft-signed) and Windows' built-in USB audio drivers on the other side. No kernel code is ours. Rationale, verification and measurements are in DRIVER.md.

Each route uses the fastest transport that works for it:

| Route | Transport | One way (measured) |
|---|---|---|
| Microphones, headphones, speakers | Direct WASAPI (IAudioClient3 low-latency periods); ASIO planned | headphones 16 ms (11 ms Low); mic ≥ 3.5 ms |
| Apps → Tidepool (playback side of a cable) | **Endpoint loopback** of the cable's playback endpoint, plus a silent keep-alive stream so packets keep coming (`engine::cable_tap_thread`); USB/IP packets optional per cable | 20 ms (USB/IP: 34 ms) |
| Tidepool → apps (recording side of a cable) | USB/IP isochronous IN, paced 1 ms per packet | 39 ms |

Structure:
- `crates/usbip`: protocol, UAC1/UAC2 device models, server with runtime `export`/`unexport`.
- `crates/engine/src/cables.rs`: **`CablePort`**, the engine side of one cable. It lives across engine rebuilds. Each `Engine::start` connects fresh clock bridges to it: strips reading USB/IP packets, and the bus feeding the recording side. The pacer uses `try_lock`, so a rebuild never blocks it; that packet carries silence.
- `crates/engined/src/cables.rs`: **`CableManager`** exports configured cables, runs `usbip.exe attach/detach` on worker threads, retries failed attaches (Windows may still be removing the previous instance), attaches a cable again 2 s after its connection ends without Tidepool detaching it (the server's per-cable `attached` flag goes false; `usbip detach` from outside, a driver reset; three times a minute, then once a minute), matches cables to their Windows endpoints by name, and detaches on exit.
- `crates/engined/src/defaults.rs`: **`DefaultsGuard`**, which keeps the user's default devices after an attach, with permission (DRIVER.md).
- **Loop protection:** while Windows points a default at one of Tidepool's cables, streams that follow "the default device" use the user's previous default instead (`DefaultOverride`). Device lists mark cable endpoints (`DeviceInfo.cable`), and the UI offers them only as cables, never as physical devices.

Any other transport (e.g. a signed kernel driver, Plan B) can replace USB/IP behind `CablePort`'s two bridge ends without touching the mixer, routing model or UI.

## Output queue

WASAPI's usual pattern refills the whole buffer at every wakeup: about 2.2 periods queued with IAudioClient3. Measured on the onboard headphones, that's 16.0 ms from write to presentation at a 5 ms period. **Low** output latency keeps one period plus 2 ms queued instead: 11.0 ms. It tolerates a wakeup up to about one period late, where Standard tolerates more (`stream::frames_to_write`).

## Latency compensation per route

Each strip → bus route can be delayed by 0–500 ms (`Route.delay_ms`, `SetRouteDelay`), e.g. to line up a microphone (direct WASAPI) with game audio that arrives through a cable about 20 ms later. Delay lines are allocated on the control thread at full capacity (500 ms, 192 KB) and handed to the audio thread through a queue (`RtAlloc`). The lines they replace come back through a trash queue and are freed on the control thread. Later changes only move the read position, with a 10 ms crossfade. Verified live: a 100 ms route delay added exactly 100.0 ms end to end.

## IPC

A Windows named pipe, `\\.\pipe\tidepool-engine-<user>`, carrying newline-delimited JSON. See [API.md](API.md).
- **Overlapped I/O:** synchronous pipe handles serialise reads and writes, which would stall meter output behind a pending read.
- **DACL:** grants the current user and SYSTEM only.
- **No network clients:** `PIPE_REJECT_REMOTE_CLIENTS`.
- **Single instance:** the first pipe instance is created with `FILE_FLAG_FIRST_PIPE_INSTANCE`.
- **Other apps switch:** at connect the engine reads the client's process id (`GetNamedPipeClientProcessId`) and its program file. Only `tidepool.exe` from the engine's own folder counts as the window; while Settings → Features → Other apps is off, anything else gets one error line and the pipe closes. This is a switch for people who use no other apps.
- **Apps and what they may do:** the program file read at connect is also how the control loop knows an app (`Client.access`: the window, an app being asked about, or the user's answer from `config.api_apps`). Every request passes `tidepool_proto::access::need_of` before it's handled: watch, changes to listed channels, full, or window-only; the lists are exhaustive matches, so a new request or command can't be added without deciding what it needs. Apps being asked about get no broadcasts. When the user's answer changes, the apps connected are told (`access`), blocked ones are disconnected, and anything they held (hold buttons, MIDI learning) is let go. It stops unrelated programs, not a determined one running as the same user (which could edit the config file).
- **Summaries:** a client that subscribed (`subscribe_summary`) keeps the last summary it was sent; after every pass of the control loop, if anyone subscribed, the engine builds one (`tidepool_proto::summary::Summary::of`, microseconds) and sends it to those whose last one differs. So a fader dragged in the window reaches a macro pad as one small message per change, and nothing is sent while nothing changes.
- **Client library:** `crates/client` uses the same overlapped pipe (`tidepool_proto::pipe`) and messages as the window; its `Mirror` applies `applied` commands with the same reducer the engine uses, so its copy stays identical.
- **Measuring what parts cost:** `get_costs` reads every engine thread's CPU time by its name (`tp-vban-out`, `tp-recorder`, `plugin 12`, `tp-client3-r`; Rust names threads for Windows), plus the plugin processes' CPU and memory through their handles, and reports the difference since the previous call.
- **No impersonation:** clients connect with `SECURITY_IDENTIFICATION`.

## Interface

**Slint 1.19**, chosen over egui:
- Retained mode: nothing redraws unless a property changes.
- Fully custom components driven by one token file (`ui/theme.slint`).
- Built-in animations.
- Royalty-free licence with attribution.

egui redraws the whole UI on any change, which costs CPU whenever meters move.

**Renderer:** Slint's software renderer, not OpenGL. Measured, the OpenGL (femtovg) path used ~232 MB, mostly AMD driver heaps, against ~26 MB for software rendering, and the software renderer also used less CPU because it repaints only changed regions. `--renderer femtovg` stays available.

**Data flow:** a single `Store` global holds all view data and callbacks. Rust keeps the `MixerConfig` mirror, rebuilds view rows when it changes (in place, so drags aren't disturbed), and applies meter ballistics (peak hold, 26 dB/s fall) at the meter rate. Meter positions are rounded to 1/1024 of the meter and a meter row is set only when it changed: setting a model row redraws it even when equal, and the readings differ in their last digits every frame, so without this every meter was redrawn 30 times a second. For the same reason nothing else in a strip or bus reads the meter struct: a binding that reads one field is re-evaluated whenever any field changes, so a value derived from a reading (whether an output's limiter is acting) is a separate model set only when it flips. The lists the window fills go through `reuse_model` (except the patchbay's picture tiles and the Diagnostics figures, which differ every time): a list that keeps its length is updated row by row and stays the same model; only a new length makes a new one. Slint compares models by identity, so a freshly built list, even an identical one, rebuilds and redraws every row showing it, and the engine confirms every fader move with a config change. A row that holds a list of its own always differs from a freshly built one, so a strip's route buttons and an effect parameter's choices keep the old inner list when it is unchanged (the matrix rows and the Audio page's channel lists don't yet; they only show on their own page).

**Patchbay cables** are pictures, not drawn items (`cable_tiles.rs`). The software renderer draws every item again on each frame, so one item per cable made a frame cost grow with the cables (40 ms at 48 × 24). Rust draws the cables with tiny-skia into 256-pixel tiles at the window's scale, only for the part of the canvas the patchbay reports on screen (`pb-view`, sent on open, scroll and resize). When the cables change, only tiles crossed by a cable that changed are dropped and drawn again; tiles out of view are freed, and leaving the patchbay frees them all (`pb-hide`, page and mode changes). The selected cable (theme colour) and the one being dragged stay Slint paths in boxes of their own size, with `fit: preserve` so they're drawn exactly as given.

**Cards clip their contents** (strips, buses, compact cards and vertical-mode rows). On every frame Slint walks every item to find what changed, then walks them again to draw, and it skips an item's children only when that item clips and its clip is out of view or untouched by the change. So with clipping cards a meter frame walks the visible cards and draws only the one whose meter moved, and strips scrolled out of view cost nothing; without it, every strip of the mix was walked on every frame. Nothing inside a card may reach past its edge. When many meters move, Slint merges the changed areas (it keeps at most three rectangles) into one band across the mixer and repaints all of it, so what sits in that band matters: the fader thumbs' shadows are five faint layers rather than a blurred drop shadow, which the software renderer computes again on every such frame.

**Idle behaviour:** meters are unsubscribed while minimised; sessions and stats are polled only while their page is open.

## Installer and uninstaller

`crates/setup` builds `tidepool-setup.exe`. `tools/package.ps1` builds the release programs, then packs them and the licences into one installer, `tidepool-setup-<version>.exe`: the setup program, the files compressed (deflate, `miniz_oxide`), an index (JSON) with each file's size and SHA-256, and a footer that points at the index. The installer reads its own file back and checks every file as it unpacks it, so a damaged download is refused rather than installed.

- **Per user, no administrator rights.** The programs go to `%LOCALAPPDATA%\Programs\Tidepool`, with a Start menu shortcut (a desktop one if chosen), the uninstall entry under HKEY_CURRENT_USER (Settings → Apps), and "Start with Windows" only if chosen (the same Run value as the tray item; another copy's value is left alone). Settings stay in `%APPDATA%\Tidepool`, where Tidepool already keeps them.
- **Closing a running Tidepool** goes through the Restart Manager with Tidepool's window and engine processes, found by their program path (not by file: a Windows service can have the file open, and then the Restart Manager does nothing). The engine closes as on Windows shutdown (above); plugin hosts and the guard end after it. The installer waits up to 10 s for every program from the install folder to end.
- **Updating** writes every file beside its old copy, then swaps them all in; if anything fails, the old copies go back, so an update never leaves a mix of versions. The record, `setup.json`, lists what was installed, plus the default devices from before Tidepool's first install (never a cable). Files the new version no longer has are removed.
- **usbip-win2** only if the user asks, after a page that says what it is and what installing it does (USB 3 hubs restart, a Windows restart, a restore point recommended). The installer is downloaded from GitHub at the reviewed version (0.9.8.1), into a new folder of its own; it runs only if its SHA-256 is the pinned one and its Authenticode signature is valid and from its publisher (checked again right before it runs). It runs as is, its own wizard with Windows' administrator prompt, as on the development PC. A failure leaves Tidepool installed without cables.
- **Uninstalling** (the setup program kept in the install folder; Settings → Apps runs it): Tidepool is closed (its cables detach), then the default devices that were a cable go back to what they were before Tidepool, and running apps sent to a cable follow the default again (others use the default anyway once the cable is gone). Then exactly what was installed is removed: the files the record lists and Tidepool's own programs, the shortcuts that point into the folder, Start with Windows if it starts this copy, the uninstall entry. Anything else in the folder stays (and so does the folder). Settings are deleted only if asked; recordings never. usbip-win2 is offered for removal through its own uninstaller, off by default. The uninstaller can't delete its own running file, so a hidden command prompt removes it and the folder 2 s after it exits.
- **Test installs** (`--test-root DIR`): everything under DIR, the registry in a JSON file there, Windows' sound settings neither read nor changed, usbip-win2 never installed, and the installed programs never started (a new mix would open the real devices). `--quiet` installs or removes without the window (`--autostart` and `--desktop-shortcut` add those choices to a quiet install; an update keeps *Start with Windows* as it was); `--dev-page N` opens a test install's window on page N with sample contents, for screenshots.

The programs aren't code-signed yet, so Windows SmartScreen warns about the installer when it comes from the internet.

## Key decisions and trade-offs

| Decision | Why | Cost / revisit when |
|---|---|---|
| Separate engine process | Audio survives UI crashes and freezes; closing the UI frees its memory | IPC hop for meters (negligible: ~2 KB at 30 Hz) |
| JSON lines over a named pipe | Trivial for external clients (macro pad companion, scripts) | Shared-memory meters if many clients at 60 Hz ever matter |
| Partial rebuilds with an audio-thread mixer swap | Structural changes don't interrupt unrelated streams | Engine-setting and clock-device changes still restart everything (a brief gap) |
| Windows SRC for physical devices at another rate | Good quality, zero code | Our own sinc resampler (used for cables since Phase 2) |
| Software renderer | ~9× less memory, less CPU, no GPU use | Re-measure on 4K and very large windows |
| `windows` crate directly (no wrapper crates) | One dependency, full API access | More unsafe code; kept in `engine/src/win` |
| USB/IP virtual cables instead of a kernel driver | Works with Secure Boot + HVCI, no paid certificate, no kernel code | 20 ms in / 39 ms out per cable; a signed WaveRT driver (Plan B) would be faster |
| Endpoint loopback for the playback side of cables | 14 ms faster than the USB packets | One silent keep-alive stream per tapped cable |
| Default output queue: Low | 5 ms less on every output; 0 glitches in the 30-minute run, including full-CPU stress | Standard stays available for PCs where Low glitches |
