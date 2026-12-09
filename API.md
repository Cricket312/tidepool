# Local API

The engine serves every client (the Tidepool window, the macro pad companion, Aqua Glass, scripts) over one local named pipe.

- **Pipe:** `\\.\pipe\tidepool-engine-<USERNAME>` (non-alphanumeric characters removed from the user name). For development, the `TIDEPOOL_INSTANCE` environment variable gives an engine a pipe of its own (`…-<USERNAME>-<instance>`), so a test engine can run beside the one in use; the window or engine it starts inherits it.
- **Framing:** one JSON object per line, UTF-8, `\n`-terminated. Lines are limited to 1 MiB.
- **Access:** current Windows user and SYSTEM only. Remote clients are rejected. Low-integrity processes and AppContainers can't connect.
- **Apps are asked about once** (Settings → Other apps, below). Tidepool's own window can do everything; any other program is known by its program file, and the user decides what it may do.
- **Other apps can be switched off** (Settings → Features → Other apps, or `set_feature {feature: "api_clients", on: false}`). Then only Tidepool's own window connects, recognised by its program file (`tidepool.exe` next to the engine). Any other process, `tidepool-engine --send` included, gets one `error` ("Tidepool doesn't accept other apps right now…") and the pipe closes; apps already connected get the same and are disconnected.
- **Versioning:** `protocol` is currently `2` (2 added virtual cables, route delays and permission requests). Clients should check `Event::Hello.protocol` and ignore unknown fields.
- **Types:** the canonical definitions are in `crates/proto/src/ipc.rs` and `crates/proto/src/model.rs`.

## Apps and what they may do

The first time a program connects, Tidepool asks the user (a question under the window's top bar; the engine opens the window once for each new program while it runs). Until they answer, the app gets `{"ev":"access","access":null}` after its `hello` and an `error` for anything else. The answer is remembered by program file (shared by every profile) and can be changed in Settings → Other apps:

| Level | `access` | What it may do |
|---|---|---|
| Full control | `{"level":"full"}` | Everything below, except what only the window can do |
| Its own channel | `{"level":"channels","targets":[{"kind":"strip","id":5}]}` | Watch, and change those inputs and outputs: name, colour, gain, fader, pan, mute, solo, mono, phase; EQ and effects (presets loaded, not saved); where an input goes (`set_route`, route delay, options, surround position) and an output's sends. Not what an input hears, an output's device, or anything else. A sidechain key must be one of its channels too |
| Watch only | `{"level":"watch"}` | `get_state`, `subscribe_meters`, `list_devices`, `list_sessions`, `get_stats`, `list_factory_presets`, `list_plugins`, and every broadcast |
| Blocked | `{"level":"blocked"}` | Nothing: the pipe closes at connect with an `error` |

Only the window can approve apps (`set_api_access`, `forget_api_app`), give Windows permissions (`set_defaults_permission`, `set_app_devices_permission`) and store its layout (`set_profile_ui`). A refused request gets an `error` saying why ("this app may only change its own channels (Music; …)"). When the user changes an app's answer, its connections get a new `access` event; blocking it closes them. Apps waiting for an answer get no broadcasts. `tidepool-engine --send` is an app like any other ("Tidepool command line").

This keeps programs that have no business with the mix from changing it. It isn't a wall between programs of the same Windows user, which can also edit Tidepool's files.

## Lifecycle

1. Connect. The engine immediately sends `{"ev":"hello","server":"tidepool-engine","protocol":2,"version":"0.1.0"}`.
2. Send `{"op":"get_state"}` to receive the full config, devices and stream status.
3. Optionally send `{"op":"subscribe_meters","hz":30}`.
4. Send commands. Each applied command is broadcast to **all** clients as `applied` with an increasing `rev`. Apply it to your copy of the config. If `rev` skips a number, send `get_state` again. Each client's queue holds 256 messages; if you stop reading long enough to fill it, messages are dropped and the engine sends you a fresh `state` (unasked) once there's room, so treat every `state` as a replacement for your copy. Meter frames that don't fit are just dropped.

## Requests (`op`)

| op | Fields | Reply |
|---|---|---|
| `hello` | `client` (a name for the user to recognise it by, up to 64 characters), `protocol` | an app gets `access` |
| `get_state` | | `state` |
| `command` | `command` (see below) | `applied` broadcast, or `error` |
| `subscribe_meters` | `hz` (1–60; 0 stops) | `meters` stream |
| `list_devices` | | `devices` |
| `list_sessions` | | `sessions` |
| `set_session_volume` | `session` (id), `volume` 0–1 | `sessions` broadcast |
| `set_session_mute` | `session`, `on` | `sessions` broadcast |
| `set_app_device` | `pid`, `flow` ("render"/"capture"), `device_id` (null = Windows default) | `sessions` broadcast; needs permission (`set_app_devices_permission`), otherwise a `permission_request` with kind `change_app_devices` |
| `get_stats` | | `stats` (averages since this client's previous `get_stats`, so a client's first one has none; the input underrun and overrun counts are the current audio streams' and start again whenever the engine rebuilds them); `error` while diagnostics are switched off |
| `get_costs` | | `costs {costs: [{feature, cpu_pct, memory, threads, processes, detail}]}`: what each optional part costs now (Settings → Features), measured from its own threads and processes. `feature` is `vst3`, `network`, `recording`, `hotkeys`, `api_clients`, `diagnostics`, `auto_profiles`, `level_triggers` or `midi`; `cpu_pct` is the share of the whole CPU since the previous `get_costs` from any client (one measurement is shared, so ask from one place); `memory` counts its own processes only (plugin hosts) |
| `start_recording` | | `status` broadcast with `recording` (or `error`: no tracks chosen, already recording, folder not writable) |
| `stop_recording` | | `status` broadcast; the files are finished |
| `list_factory_presets` | | `factory_presets`: `effects` (`key`, `name` and the effect's settings) and `chains` (`key`, `name`, `about`, `effects`) |
| `list_plugins` | | `plugin_list` (the last scan) |
| `scan_plugins` | | `plugin_list` broadcast with `scanning: true` now, and the result when done (a few seconds per plugin file at most); `error` while VST3 plugins are switched off |
| `open_plugin_editor` | `effect` (a plugin effect's id) | the plugin's own window opens (or comes forward); `plugins` broadcast with `editor_open`, or `error` |
| `restart_plugin` | `effect` | `plugins` broadcast (starting); for a plugin that stopped |
| `run_macro` | `id` (a macro button) | a press: its actions run as commands (each broadcast as `applied`) up to the first wait, the rest later; a `status` broadcast; `error` listing the actions that failed (the others still ran). A hold button runs its actions, then its `off_actions`. Pressing a button whose sequence still waits stops the rest |
| `press_macro` | `id`, `down` (true: pushed down, false: let go) | a hold button runs its `actions` when the first app (or its hotkey, or its level) holds it and its `off_actions` when the last one lets go; an app that disconnects lets go. Other buttons run when pushed down, as `run_macro` |
| `save_profile` | `name`, `ui?` (the window's layout to keep with it) | the setup now becomes a new profile, the active one: `state` broadcast; `error` if the name is taken (any case) or empty, or at 32 profiles |
| `load_profile` | `profile` | the active profile is saved, then the other's setup replaces it while the output fades out and in: `state` and `profile_ui {profile, ui}` broadcasts; `error` while recording |
| `delete_profile` | `profile` | a backup is made first, then the profile and its file go: `state` broadcast. The setup in use stays; if it was the active profile, none is |
| `export_profile` | `profile` | `profile_export {profile, name, data}`: `data` is the file's text (the active profile as it is now) |
| `import_profile` | `data` (an exported file's text) | a new profile, not switched to (named "… 2" if the name is taken): `state` broadcast |
| `set_profile_ui` | `ui` | kept with the active profile (the window sends its layout when that changes); no reply |
| `list_backups` | | `backups {backups: [{name, made, why, profiles, bytes}]}`, newest first |
| `back_up_now` | | `backups` |
| `restore_backup` | `name` | a backup of now first, then every profile and the setup as in the backup (cables and permissions stay as they are now): `state`, `profile_ui` broadcasts and `backups`; `error` while recording |
| `restart_audio` | | `state` after the streams reopen |
| `list_midi` | | `midi {inputs, outputs, learning}`: the MIDI controllers Windows lists, each `{name, open?, error?}` (`open`: Tidepool has it open; `error`: why it couldn't, e.g. "another app is using it"). Synthesizers aren't listed as outputs |
| `midi_learn` | `on` | on: every controller is opened, and the next control moved comes back to this client as `midi_learned {device, control, value}` (a key let go doesn't count); learning then stops. Each change is a `midi` broadcast with `learning`. `error` while MIDI is switched off |
| `get_summary` | | `summary`: names and states in brief (below) |
| `subscribe_summary` | `on` | a `summary` now and whenever something in it changes (a fader, a mute, a macro button's light, the active profile, recording...); nothing is sent while nothing changes |
| `shutdown` | | engine exits (saves config first) |

## Commands (`command.cmd`)

Strips (at most 128): `add_strip {name?, source?}`, `remove_strip {strip}`, `move_strip {strip, to_index}`, `set_strip_name`, `set_strip_color {strip, color:"#RRGGBB"}`, `set_strip_source {strip, source}`, `set_gain {strip, db}`, `set_fader {strip, db}` (−80 = off), `set_pan {strip, pan}` (−1..1), `set_mute`, `set_solo`, `set_mono`, `set_invert {strip, on}`, `set_route {strip, bus, on, level_db?}`, `set_gate {strip, gate}`, `set_comp {strip, comp}` (these two edit the first gate / compressor in the strip's effect chain, adding one if there is none).

EQ (strip or bus): `set_eq {target, eq}`, `set_eq_band {target, index, band}`, `set_eq_enabled {target, on}`. `target` is `{"kind":"strip","id":3}` or `{"kind":"bus","id":1}`.

Effect chains (strip or bus; `target` as for EQ): every strip and bus has `effects` (in processing order) and `effects_bypass` in its config. Each effect is `{"id":12,"enabled":true,"mix":1.0,"type":"compressor","threshold_db":-18.0,...}`; `mix` (wet share, 0–1) is left out when 1. Types: `eq` (`bands`), `graphic_eq`, `filter`, `gate`, `denoise`, `expander`, `compressor`, `ducker`, `multiband`, `limiter`, `de_esser`, `agc`, `loudness`, `width`, `phase`, `bass_enhancer`, `exciter`, `delay`, `reverb`, `pitch_shift`. A compressor or ducker can have `"key":{"kind":"strip","id":5}` (or `"bus"`): the sidechain key, left out when there is none.
- `add_effect {target, effect_type, index?}` (at most 16 per chain; default parameters, on);
- `remove_effect {target, effect}`, `move_effect {target, effect, to_index}`, `duplicate_effect {target, effect}` (a copy right after it, new id);
- `set_effect_enabled {target, effect, on}`, `set_effect_mix {target, effect, mix}`;
- `set_effect_param {target, effect, param, value}`: one parameter by key, clamped to its range. Keys: gate `threshold`, `hysteresis`, `range`, `attack`, `hold`, `release`; compressor `threshold`, `ratio`, `knee`, `attack`, `release`, `makeup`; EQ `b1.on`, `b1.kind` (0 peak, 1 low shelf, 2 high shelf, 3 low-pass, 4 high-pass, 5 band-pass, 6 notch, 7 all-pass), `b1.freq`, `b1.gain`, `b1.q` for each band; graphic EQ `g1`…`g10` (31.5 Hz…16 kHz, dB); ducker `threshold` (the key level it reacts to), `amount` (dB down), `attack`, `hold`, `release`; denoise `mode` (0 voice, 1 steady), `reduction` (dB, the most it turns noise down); filter `mode` (0 high-pass, 1 low-pass, 2 band-pass, 3 notch), `freq`, `q`, `steep` (0/1: 24 dB/octave); expander `threshold`, `ratio`, `range`, `attack`, `release`; multiband `low_hz`, `high_hz`, `low.threshold`, `low.ratio`, `low.gain` (same for `mid.` and `high.`), `attack`, `release`; limiter `ceiling`, `release`, `lookahead`; de-esser `freq`, `threshold`, `range`; AGC `target`, `max_gain`, `max_cut`, `speed` (ms), `gate`; loudness `target` (LUFS), `max_gain`, `max_cut`, `speed` (s); width `width` (%); phase `invert_left`, `invert_right`, `delay_left`, `delay_right`; bass enhancer and exciter `freq`, `drive`, `amount`; delay `time`, `feedback`, `high_cut`, `ping_pong`; reverb `size`, `damping`, `width`, `pre_delay`; pitch shift `semitones`, `window`. Toggles take 0 or 1, choices their index. The units and ranges are in each effect's parameter descriptions (`EffectKind::params`);
- `set_effect {target, effect, kind}`: all parameters at once (same type);
- `set_chain_bypass {target, on}`;
- `set_effect_key {target, effect, key}`: the sidechain key of a compressor or ducker, `{"kind":"strip"|"bus","id":N}`, or `null` for none. Refused for other types, for the effect's own strip or bus, and for one that doesn't exist. Removing a strip or bus clears the keys that used it.

VST3 plugins: a plugin effect is `{"id":30,"enabled":true,"type":"plugin","path":"C:\\...\\Comp.vst3","class_id":"<32 hex digits>","name":"Comp","vendor":"Acme","state":{"component":"<base64>","controller":"<base64>"}}`. The state is the plugin's own settings: the engine fetches and saves it a second after the plugin's parameters change.
- `add_plugin {target, plugin: {path, class_id, name, vendor}, index?}`: an entry from `plugin_list`. It starts with the plugin's defaults;
- `set_effect_param {target, effect, param: "p<id>", value}`: a plugin parameter by the plugin's parameter id, normalized 0–1 (ids and current values are in `status.plugins[].params`);
- `set_plugin_folders {folders}`: extra folders to scan (at most 16), besides `C:\Program Files\Common Files\VST3` and the user's `AppData\Local\Programs\Common\VST3`.

Presets: the user's own are in the config as `presets: {"effects": [...], "chains": [...]}`. An effect preset is `{"id":40,"name":"Squash","type":"compressor","ratio":6.0,...}`, the same as an effect but without its key slot. A chain preset is `{"id":41,"name":"Voice","effects":[...]}`. A sidechain key is kept by name, `"key":{"strip":"Microphone"}`. Factory presets are built in: `list_factory_presets` gives their keys. A preset is named as `{"factory":"voice-clean"}` or `{"user":41}`.
- `save_effect_preset {target, effect, name}`, `save_chain_preset {target, name}`: an existing preset with the same name (and, for effects, the same type) is updated;
- `load_effect_preset {target, effect, preset}`: settings and mix from a preset of the same type; the effect stays on or off. A key named in the preset is connected if that strip or bus exists;
- `add_effect_from_preset {target, preset, index?}`;
- `load_chain_preset {target, preset}`: replaces the whole chain (new effect ids, bypass off). Keys connect by name, never to the chain's own strip or bus;
- `rename_preset {preset: id, name}`, `delete_preset {preset: id}`;
- `import_presets {presets: {"effects": [...], "chains": [...]}}`: adds them, with " (2)" after names already taken and settings clamped into range. The file format is the same object plus `"tidepool_presets": 1` (Settings → Presets → Import/Export).

Names are 1–64 characters; at most 500 effect presets and 500 chain presets. A refused preset command changes nothing.

Macro buttons (in the config as `macros`, in display order): `{"id":50,"name":"Mute mic","color":"#f27a8c","actions":[...],"off_actions":[...],"hotkey":{"key":"M","ctrl":true,"alt":true,"shift":false,"win":false}}`. An action is `{"do":"command","command":{...any command...}}`, `{"do":"start_recording"}`, `{"do":"stop_recording"}`, `{"do":"load_profile","profile":2}` (the actions after it apply to that profile's setup), `{"do":"wait","ms":1500}` (1 ms to 10 minutes; the actions after it run then) or `{"do":"restart_audio"}` (every stream reopens). A button with `off_actions` is a toggle: it's on while running its `actions` would change nothing (they already hold; waits and restarts don't count), and a press then runs `off_actions` instead. `"hold":true` makes it a hold button: `actions` while held down, `off_actions` when let go. `"trigger":{"target":{"kind":"strip","id":5},"above_db":-30,"release_ms":500}` presses it while that input's level (peak, after its effects, before its fader and mute; an output's as it leaves) is over `above_db` (−90 to 0), letting go once it has stayed under for `release_ms` (20 ms to 60 s, 500 when missing); a push or toggle button is pressed when the level goes over. A button with a trigger can't restart the audio engine. Commands that edit macros, give permissions, import presets or change MIDI mappings aren't allowed in actions. Hotkey keys: `A`–`Z`, `0`–`9`, `F1`–`F24`, `Num0`–`Num9`, `Space`, `Insert`, `Delete`, `Home`, `End`, `PageUp`, `PageDown`, `Left`, `Up`, `Right`, `Down`, `Pause`, `ScrollLock`, `MediaPlayPause`, `MediaNext`, `MediaPrev`, `MediaStop`; a key that's typed needs `ctrl`, `alt` or `win` (F13–F24, Pause, ScrollLock and media keys may stand alone).
- `add_macro {name?}` (at most 64; no actions yet), `set_macro {button}` (the whole definition, same `id`; refused if the hotkey is another button's), `remove_macro {id}`, `move_macro {id, to_index}`;
- `status.macros: [{id, on, running?, hotkey_error?}]`: which toggles are on and which hold buttons are held, which sequences are waiting before their next action, and hotkeys Windows wouldn't register (another app has them).

Recorder settings (in the config as `recording: {"folder": "D:\Rec", "format": "wav24"|"wav_float", "tracks": [{"kind":"strip","id":3}, {"kind":"bus","id":1}]}`; no folder means Music\Tidepool Recordings): `set_record_tracks {tracks}` (at most 32, each strip or bus once), `set_record_folder {folder}` (null for the default), `set_record_format {format}`. A running recording keeps its tracks; changes apply to the next one. The status has `record_folder` (where recordings go) and, once one has started, `recording`: `{active, seconds, folder, files: [{name, bytes}], lost_ms, message}`.
The EQ commands above (`set_eq`, `set_eq_band`, `set_eq_enabled`) edit the chain's first EQ. Effect edits never reopen audio streams.

Buses (at most 64): `add_bus {name?, output?}`, `remove_bus`, `move_bus {bus, to_index}` (the first bus with a device is the engine clock, so moving buses reopens streams), `set_bus_name`, `set_bus_color`, `set_bus_output {bus, output}`, `set_bus_fader {bus, db}`, `set_bus_mute`, `set_bus_limiter {bus, on}`.

Engine: `set_engine {settings: {sample_rate, low_latency, output_latency: "standard"|"low", asio?: {driver, buffer_frames?}}}`. With `asio` set (a driver name from `status.asio.drivers`), that ASIO driver runs the engine; strips take its inputs with the source `{"type":"asio","channels":{...like an input...}}` and buses play into its outputs with `{"type":"asio","channels":{...like a device output...}}`. `status.asio: {built, drivers, running?, error?, inputs, outputs, buffer_frames, latency_ms, sample_format}`; `built: false` means this build has no ASIO support (it's an optional GPLv3 module: `--features asio`).

Optional parts (Settings → Features; in the config as `features: {vst3, recording, hotkeys, api_clients, diagnostics, auto_profiles, level_triggers, midi}`, all on when missing): `set_feature {feature: "vst3"|"recording"|"hotkeys"|"api_clients"|"diagnostics"|"auto_profiles"|"level_triggers"|"midi", on}`. What's off doesn't start: no plugin processes (plugin effects pass audio through) and no scanning; recording can't start (switching it off while recording is refused); no hotkeys are registered; other apps are turned away (above); statistics aren't gathered; no profile switches on its own; no levels are watched for triggers (buttons they hold are let go); no MIDI controller is opened. Network audio has its own switch, `set_vban_enabled`.

Profiles (Settings → Profiles; in the config as `profiles: {list: [{id, name, auto?: {apps, devices}, hotkey?}], active?, next_id}`). A profile is the setup: everything in the config except `virtual_devices` (cables and permissions), `presets`, `plugin_folders`, `profiles` and `features.auto_profiles`, which all profiles share; each is a file in the data folder (`profiles/<id>.json`), and the active one follows every change. Saving, switching, deleting, exporting, importing and backups are requests (above); these are commands:
- `set_profile_name {profile, name}` (1–32 characters, not another profile's name);
- `set_profile_auto {profile, auto: {apps: ["obs64.exe"], devices: ["Scarlett"]}}`: switch to it while one of the programs runs (".exe" and case don't matter) or a device whose name contains one of the words is present (at most 16 of each); back to the profile before when that ends, unless the user switched meanwhile. The first profile in the list whose rule applies wins; the engine looks every 2 s, and right away when a device comes or goes;
- `set_profile_hotkey {profile, hotkey?}`: a global hotkey that switches to it (refused if a macro button or another profile has it).

A macro button can't use these three. `status.profiles: [{id, hotkey_error?}]` and `status.auto_profile` ("obs64.exe is running": why the active profile was switched to on its own) report on them.

MIDI (Settings → MIDI; in the config as `midi`, part of the setup, so each profile has its own): `{"id":19,"device":"nanoKONTROL2","control":{"type":"cc","channel":0,"number":7},"action":{"do":"fader","target":{"kind":"strip","id":3}},"mode":"relative"}`. `device` is the controller's input as Windows names it (1–64 characters). Controls: `{"type":"cc","channel","number"}`, `{"type":"note","channel","number"}` and `{"type":"pitch_bend","channel"}` (14 bits: the faders of Mackie-style controllers); channels 0–15 (shown as 1–16), numbers 0–127. Actions: `{"do":"fader","target"}` (the bottom value is off, the rest covers −60 to +12 dB as the window's faders do), `{"do":"pan","strip"}` (the middle value is the centre), `{"do":"mute","target"}` (each press switches it) and `{"do":"macro","id"}` (pushed down while the control is down, let go when it's let go). A button is down above half its range (a note on, CC 64 and up). `mode` (faders and pans): `absolute` (left out; the value is the position) or `relative` (an endless encoder: 1–32 up and 127–96 down, or 65–95 up and 63–33 down; 0.5 dB or 2 % of pan a step).
- `add_midi_mapping {mapping}` (a new id; at most 256; refused if that controller's control already does something), `set_midi_mapping {mapping}` (same `id`), `remove_midi_mapping {id}`;
- the engine opens only the controllers that mappings name (every one while learning) and looks for them every 2 s while any is wanted. Each control's output, when the controller has one with the same name ("MIDIIN2 (x)" and "MIDIOUT2 (x)" count as the same), gets the value it should show: a fader's or pan's position, a mute's light, a macro button's light (a toggle while on, a hold button while held). Values are sent when they change, and all again when the output opens; a fader moved by hand isn't sent its own value back.

Other apps (Settings → Other apps; in the config as `api_apps: [{path, name, access}]`, shared by every profile; only Tidepool's window can send these): `set_api_access {path, name?, access}` (adds or changes an app; `path` is its program file, compared without regard to case; `channels` needs at least one input or output that exists; at most 64 apps), `forget_api_app {path}` (it's asked about again next time).

Network audio (VBAN; in the config as `vban: {enabled, incoming: [{id, name, from, port}], outgoing: [{id, name, to, port, format}]}`): `set_vban_enabled {on}` (off by default: nothing is sent or received while it's off), `add_vban_incoming {name, from, port?}`, `add_vban_outgoing {name, to, port?, format?: "int16"|"int24"|"float32"}` (names 1–16 characters; addresses IPv4 on the local network, private, link-local or loopback, others refused; port 6980 by default; at most 16 of each), `remove_vban_stream {id}` (strips and buses using it fall back to none). Sources `{"type":"vban","stream":<incoming id>}`, outputs `{"type":"vban","stream":<outgoing id>}`. A sender must run at the engine's sample rate (the status names the rate it has otherwise). An incoming loopback stream that a strip hears while its audio reaches the bus sending that stream is refused as a feedback loop.

Surround: `set_bus_layout {bus, layout: "stereo"|"quad"|"surround51"|"surround71"}` (in the config as the bus's `layout`, left out for stereo; channel order L, R, C, LFE, rear L, rear R, side L, side R, as Windows orders them; a cable output needs that many channels from its `first_channel`). `set_route_position {strip, bus, position: "front"|"center"|"lfe"|"rear"|"side"|"wide"|"all"}`: where that route lands on a surround bus (the route's `position`, left out for front; ignored on stereo buses). Meter entries of a surround bus are its stereo downmix.

Exclusive mode: `set_bus_exclusive {bus, on}` (a bus playing into a device opens it in WASAPI exclusive mode: lower latency, but no other app can play through that device meanwhile). The bus's stream status then has `exclusive: "24-bit"` (the sample format the device took). If Windows won't give the device (another app plays through it, or exclusive mode is off in the device's Advanced settings), the status says so and nothing else changes.

Latency compensation per bus: `set_bus_align {bus, on}` ("keep inputs in sync": routes from inputs whose effects delay less wait for the slowest). Meter frames include per-effect readings: `effects: [{id, gr_db, level_db?, active?, gain_db?, latency}]` (`latency` in frames).

Routing: `set_route_delay {strip, bus, ms}` (0–500, latency compensation; the route must exist; applied live without reopening streams), `set_route_options {strip, bus, pre_fader?, channels?: "stereo"|"mono"|"left"|"right"|"swap"}`, `set_bus_send {from, to, on, level_db?}` (submix), `set_mix_minus {bus, mix_minus: {exclude:[strip ids]} | null}`, `set_bus_delay {bus, ms}` (0–500), `set_bus_mono {bus, on}`. Routing changes that would create a feedback loop (a circle of bus sends, or a cable heard by a strip whose audio reaches a bus playing into that same cable) are refused with an `error` explaining the loop; nothing changes.

Virtual cables:
- `add_cable {name?, model?: "uac1"|"uac2"}` (at most 8; names unique; parentheses removed);
- `remove_cable {cable}` (strips and buses using it fall back to none);
- `set_cable_name {cable, name}`, `set_cable_model {cable, model}`, `set_cable_enabled {cable, on}`: these re-attach the cable;
- `set_cable_format {cable, rate, channels}`: UAC2 cables only (UAC1 is 48 kHz stereo). `rate`: 44100, 48000, 88200, 96000, 176400 or 192000; `channels`: 2, 4, 6 or 8. Each format is its own Windows device with the format in its name ("Speakers (Tracks 8ch 96k)", "Line (Tracks 8ch 96k)"; 48 kHz stereo keeps the plain name), because Windows caches a device's format. Going back to a format used before brings back that device, so apps that picked it find it again. Strips and buses using channels the cable no longer has fall back to channels 1-2. Switching a cable to UAC1 resets it to 48 kHz stereo;
- `set_cable_tap {cable, tap: "loopback"|"usb"}`;
- `set_preserve_defaults {on}`;
- `set_defaults_permission {permission: "ask"|"granted"|"denied"}`. Granting it while a restore is waiting performs the restore at once;
- `set_usbip_receive {mode: "zero_copy"|"low_latency"}`: usbip-win2's receive mode. It re-attaches all cables;
- `set_app_devices_permission {permission}`: whether Tidepool may change which device an app uses (`set_app_device`). Granting it while a change is waiting applies that change.

Out-of-range values are clamped, never rejected. Unknown ids return `error`.

Sources: `{"type":"app","process":"firefox"}` (one app and its child processes, by executable name without ".exe"; Tidepool refuses itself), `{"type":"none"}`, `{"type":"input","device_id":null,"channels":{"mode":"mono","ch":0}}` (`device_id: null` follows the Windows default, but never onto a Tidepool cable; channel modes are `auto`, `mono {ch}`, `stereo {left,right}` (0-based), and `mix {left,right}`: each side the sum of the channels in a bit mask, bit 0 = channel 1, e.g. `{"mode":"mix","left":3,"right":3}` is inputs 1 and 2 mixed to mono), `{"type":"tone","freq":1000,"level_db":-20}`, `{"type":"cable","cable":5}` (what apps play into cable 5; on a multichannel cable add `"channels"` like an input, e.g. `{"mode":"stereo","left":4,"right":5}` for channels 5-6; default channels 1-2).

Bus outputs: `{"type":"none"}`, `{"type":"device","device_id":null}` (add `"channels"` on a device with more than two channels: `{"mode":"pair","first":2}` plays into channels 3-4, `{"mode":"map","left":5,"right":10}` plays left into channels 1 and 3 and right into 2 and 4 (bit masks; a channel in both gets the mono mix); default channels 1-2, other channels silent), `{"type":"cable","cable":5}` (apps recording from cable 5 hear the bus). On a multichannel cable, `"first_channel"` (0-based, default 0) picks the pair the bus fills, so several buses can share one cable: `{"type":"cable","cable":5,"first_channel":2}` is channels 3-4. Unfed channels are silent; two buses on the same pair: the first one (in bus order) plays, the other reports an error. Channels a cable doesn't have are refused.

Outputs: `{"type":"none"}`, `{"type":"device","device_id":null}`, `{"type":"cable","cable":6}` (apps recording from cable 6's microphone hear this bus).

## Events (`ev`)

`hello`, `state {rev, config, devices, status}`, `applied {rev, command}`, `devices`, `sessions`, `status`, `meters {strips:[...], buses:[...]}`, `stats {...}`, `error {message}`, `activate` (sent to the window when the tray's "Open mixer" is used while it's open), `shutting_down` (the engine is exiting on purpose, so clients shouldn't restart it), `permission_request {kind: "restore_default_devices", message}` (the engine needs the user's OK before changing a Windows setting; answer with `set_defaults_permission`. It's re-sent to a window that connects while the request is open, and the engine opens the window if none is connected), `profile_ui {profile, ui}` (after a switch, and to a window that says hello as `tidepool-ui`: the active profile's window layout, in the window's own format), `profile_export`, `backups`, `costs`, `midi {inputs, outputs, learning}` (also sent to everyone when a controller is plugged in or out, opened or closed, or learning starts or stops), `midi_learned {device, control, value}` (to the client learning).

Status additions:
- `status.cables: [{id, name, attached, playback_endpoint, recording_endpoint, error, packets:[out,in], late_ms_max}]`;
- `status.cables_unavailable` (e.g. usbip-win2 not installed);
- `status.plugins: [{effect, run: "starting"|"running"|"stopped", message?, plugin_latency, latency, has_editor, editor_open, params: [{id, title, units?, steps, default, value, text?}], late_blocks, restarts}]`: plugin effects while they run (`latency` is the whole delay the effect adds, in frames). Changes come as `plugins {plugins}` events (at most ten a second);
- `plugin_list {list: {plugins: [{path, class_id, name, vendor, category, version}], problems: [{path, error}], folders, scanning, scanned_at}}`: the result of `list_plugins` / `scan_plugins`;
- per stream (`inputs[]`, `outputs[]`): `underruns`, `overruns` and `bridge_ms`, the stream's current clock-bridge cushion. It grows by 2 ms per underrun and shrinks by 1 ms per clean minute.

Devices that belong to a cable carry `"cable": <id>`.

`summary {inputs, outputs, macros, profiles, profile?, recording}` (`get_summary`, `subscribe_summary`: inputs and outputs `{id, name, color, db, mute, solo?}` in display order, macro buttons `{id, name, color, kind: "push"|"toggle"|"hold", lit}`, profiles `{id, name}` and the active one), `access {access}` (to an app: what it may do; `null` while the user is asked), `api_requests {apps: [{path, name}]}` (to the window: apps waiting for an answer).

Clients should ignore events they don't recognise; new ones are added without a protocol bump. Match meters to strips by `id`, not by position: the engine's order can differ from the display order after a reorder.

Send `{"op":"hello","client":"<name>",...}` with a stable name. The window uses `tidepool-ui`, which the tray relies on to find it.

Meter entries: `{"id":3,"peak":[l,r],"rms":[l,r],"clip":false,"gr_db":-3.2,"gate_open":true}`. Values are linear. `peak` is the maximum since the previous frame you received, so slow subscribers don't miss peaks.

## Examples

```
tidepool-engine --send '{"op":"command","command":{"cmd":"set_fader","strip":3,"db":-6}}'
tidepool-engine --send '{"op":"command","command":{"cmd":"set_route","strip":3,"bus":1,"on":true,"level_db":-3}}'
tidepool-engine --send '{"op":"command","command":{"cmd":"set_eq_band","target":{"kind":"strip","id":3},"index":1,"band":{"enabled":true,"kind":"peak","freq":1000,"gain_db":6,"q":1}}}'
```

## Rust client library

`crates/client` (`tidepool-client`, a path dependency: `tidepool-client = { path = "…/crates/client" }`) wraps the pipe:
- `Client::connect("My app")` connects, says hello with that name (what the user sees when Tidepool asks about the app) and returns once the engine has said what the app may do (`client.access()`: `None` while the user is asked). It fails with the engine's reason when the app is blocked or other apps are switched off.
- `send(&Request)`, `command(Command)`; events arrive on a thread of their own and wait in a queue: `recv_timeout`, `try_recv`, `events()` (the receiver), `wait_for(timeout, pick)`. Events this version doesn't know are skipped.
- `Mirror` keeps a copy of the config, status, devices, latest summary and access: feed it every event (`update` returns true when a change was missed, so send `get_state`), then look channels up by name (`strip_named`, `bus_named`, `target_named`).

Two examples (`cargo run -p tidepool-client --example …`): `summary` prints names, states and levels as they change, as a macro pad's display would; `own_channel -12 [name]` sets its channel's level and switches its EQ on, as Aqua Glass would.

## Macro pad

The macro pad's companion program on the PC is the client (the engine listens only on this PC; the pad talks to its companion). Give it full control when Tidepool asks. What it needs, and how:

| Need | How |
|---|---|
| Names and states | `subscribe_summary`: inputs, outputs, macro buttons (lit or not), profiles and the active one, recording |
| Live levels | `subscribe_meters {hz}` (`peak` is linear: dB = 20·log10; match entries to channels by `id`) |
| Microphone, master and per-input volume, mutes | `set_fader`, `set_bus_fader` (dB, −80 off), `set_mute`, `set_bus_mute`; for a rotary encoder, add its steps to the `db` the summary shows |
| Windows per-app volume | `list_sessions`, `set_session_volume`, `set_session_mute` |
| Routing | `set_route {strip, bus, on}` |
| Output device | `list_devices`, then `set_bus_output {bus, output: {"type":"device","device_id":…}}` |
| Effects | `set_effect_enabled`, `set_chain_bypass` |
| Profiles | `load_profile {profile}` |
| Recording | `start_recording`, `stop_recording` |
| Keys | `press_macro {id, down}` on key down and up: a hold button works as push-to-talk, others run on down |

## Aqua Glass

Aqua Glass controls its own channel, and nothing else:
1. Give it an input: source `{"type":"app","process":"AquaGlass"}` (its program name without ".exe"), or a cable it plays into.
2. When it first connects, Tidepool's question offers "Only <that input>" (an input that plays the app is found by its source); otherwise pick "Its own channel" in Settings → Other apps.
3. Aqua Glass reads its channel from `access.targets` and sends `set_fader`, `set_mute`, `set_eq_band`, `add_effect`, `set_effect_param`, `set_route` and the like for it; anything else is refused. Its EQ changes nothing else in the mix.

## Planned
- Aqua Glass PCM over shared memory (a dedicated, driver-free channel), if a cable or app capture ever falls short.
