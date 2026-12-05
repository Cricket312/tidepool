//! Messages on the engine's local named pipe.
//!
//! Framing: one JSON object per line (UTF-8, `\n`-terminated). Clients send
//! [`Request`]s and receive [`Event`]s. See API.md for the full protocol.

use std::io::{self, BufRead, Write};

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::model::{BusId, Command, MixerConfig, StripId};

pub const PROTOCOL_VERSION: u32 = 2;

/// Longest line accepted from a client (1 MiB). Protects the engine from a
/// misbehaving client sending unbounded data.
pub const MAX_LINE: usize = 1 << 20;

/// Pipe name, unique per Windows user so two users' engines don't collide.
/// Access is additionally restricted to the owner by the pipe's DACL.
pub fn pipe_name() -> String {
    pipe_name_for(&std::env::var("USERNAME").unwrap_or_else(|_| "user".into()), std::env::var("TIDEPOOL_INSTANCE").ok().as_deref())
}

/// The pipe for a user. `instance` (the `TIDEPOOL_INSTANCE` variable, for
/// development) gives an engine a pipe of its own, so a test engine can run
/// beside the one in use; a window or engine it starts inherits it.
pub fn pipe_name_for(user: &str, instance: Option<&str>) -> String {
    let clean = |s: &str| s.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(32).collect::<String>();
    let user = clean(user);
    match instance.map(clean).filter(|i| !i.is_empty()) {
        Some(i) => format!(r"\\.\pipe\tidepool-engine-{user}-{i}"),
        None => format!(r"\\.\pipe\tidepool-engine-{user}"),
    }
}

use crate::profiles::ProfileId;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Hello { client: String, protocol: u32 },
    /// Full state: config, devices, status.
    GetState,
    Command { command: Command },
    /// Stream meter frames at `hz` (clamped to 1..=60). 0 stops them.
    SubscribeMeters { hz: u32 },
    ListDevices,
    ListSessions,
    SetSessionVolume { session: String, volume: f32 },
    SetSessionMute { session: String, on: bool },
    /// Make the app running as `pid` use `device_id` (None: the Windows
    /// default again). A Windows setting: the engine asks permission first.
    SetAppDevice { pid: u32, flow: Flow, device_id: Option<String> },
    GetStats,
    /// The built-in effect and chain presets (keys for `PresetRef::Factory`).
    ListFactoryPresets,
    /// Start recording the tracks in the config's `recording` (one WAV per
    /// track, in a new dated folder).
    StartRecording,
    StopRecording,
    /// VST3 plugins: the list from the last scan (`plugin_list`).
    ListPlugins,
    /// Look for plugins again (standard VST3 folders and `plugin_folders`);
    /// `plugin_list` with `scanning: true` now, the result when done.
    ScanPlugins,
    /// Open a plugin effect's own window (or bring it forward).
    OpenPluginEditor { effect: crate::effects::EffectId },
    /// Start a plugin that stopped (crashed, hung) again.
    RestartPlugin { effect: crate::effects::EffectId },
    /// Press a macro button (a toggle switches on or off; a hold button
    /// runs its actions for pressing, then those for letting go). Pressing
    /// a button whose sequence is still running (waiting) stops it.
    RunMacro { id: crate::macros::MacroId },
    /// A macro button pushed down (`down: true`) or let go: a hold button
    /// runs its actions while held. Others run when pushed down, as
    /// `run_macro`. A hold button stays held until the app that holds it
    /// lets go or disconnects.
    PressMacro { id: crate::macros::MacroId, down: bool },
    /// What each optional part (Settings → Features) costs now: CPU since
    /// the previous `get_costs`, its threads, processes and memory.
    GetCosts,
    /// Profiles (Settings → Profiles). Save the setup as it is now as a new
    /// profile, which becomes the active one. `ui`: the window's layout to
    /// keep with it.
    SaveProfile {
        name: String,
        #[serde(default)]
        ui: Option<serde_json::Value>,
    },
    /// Switch to a profile: the active one is saved first, then the other's
    /// setup replaces it while the output fades out and in (15 ms each).
    /// Refused while recording.
    LoadProfile { profile: ProfileId },
    /// Delete a profile and its file (a backup is made first).
    DeleteProfile { profile: ProfileId },
    /// A profile as a file's text, to save somewhere (`profile_export`).
    ExportProfile { profile: ProfileId },
    /// Add a profile from an exported file's text. It isn't switched to.
    ImportProfile { data: String },
    /// The window's layout changed: it's kept with the active profile.
    SetProfileUi { ui: serde_json::Value },
    /// Backups of every profile and the config (`backups`).
    ListBackups,
    BackUpNow,
    /// Put a backup's profiles and setup back (a backup of now is made
    /// first). Cables and permissions stay as they are now.
    RestoreBackup { name: String },
    /// Close and reopen every audio stream without changing settings.
    RestartAudio,
    /// Stop the engine process (UI "Exit" / tray "Exit").
    Shutdown,
    /// The MIDI controllers Windows lists (answered with `midi`).
    ListMidi,
    /// Learn a control: while on, every controller is open, and the next
    /// control moved comes back to this client as `midi_learned` (then
    /// learning stops). Off: stop waiting.
    MidiLearn { on: bool },
    /// Names and states in brief (answered with `summary`).
    GetSummary,
    /// On: a `summary` now and whenever something in it changes. Off: stop.
    SubscribeSummary { on: bool },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "ev", rename_all = "snake_case")]
pub enum Event {
    Hello { server: String, protocol: u32, version: String },
    State { rev: u64, config: MixerConfig, devices: Vec<DeviceInfo>, status: EngineStatus },
    /// A command was applied; clients apply it to their copy of the config.
    /// `rev` increases by one per applied command; a gap means the client
    /// missed something and should send `get_state`.
    Applied { rev: u64, command: Command },
    Devices { devices: Vec<DeviceInfo> },
    Sessions { sessions: Vec<SessionInfo> },
    Status { status: EngineStatus },
    Meters(MeterFrame),
    Stats(EngineStats),
    FactoryPresets { effects: Vec<crate::presets::NamedEffect>, chains: Vec<crate::presets::NamedChain> },
    /// Plugins found by scanning.
    PluginList { list: PluginList },
    /// Plugin effects while they run (also in `EngineStatus::plugins`).
    Plugins { plugins: Vec<PluginStatus> },
    /// Reply to `get_costs`.
    Costs { costs: Vec<crate::features::FeatureCost> },
    /// The active profile's window layout: after a switch, and to a window
    /// that says hello. `ui` is None when it has none saved.
    ProfileUi { profile: Option<ProfileId>, ui: Option<serde_json::Value> },
    /// Reply to `export_profile`: the file's text.
    ProfileExport { profile: ProfileId, name: String, data: String },
    /// Reply to `list_backups`, `back_up_now` and `restore_backup`, newest first.
    Backups { backups: Vec<BackupInfo> },
    /// MIDI controllers: reply to `list_midi`, and sent to everyone when
    /// they change (plugged in, opened, learning started or stopped).
    Midi { inputs: Vec<MidiPort>, outputs: Vec<MidiPort>, learning: bool },
    /// The control moved while learning (to the client that asked).
    MidiLearned { device: String, control: crate::midi::MidiControl, value: u16 },
    /// To an app: what it may do (after `hello`, and when the user changes
    /// it). None: Tidepool is asking the user; until then only `hello`
    /// works.
    Access { access: Option<crate::access::ApiAccess> },
    /// To Tidepool's window: apps waiting for the user's answer.
    ApiRequests { apps: Vec<crate::access::ApiRequest> },
    /// Names and states in brief (`get_summary`, `subscribe_summary`).
    Summary(crate::summary::Summary),
    Error { message: String },
    /// Ask a connected window to show itself (tray "Open mixer").
    Activate,
    /// The engine is exiting on purpose; windows should close rather than
    /// restart it.
    ShuttingDown,
    /// The engine needs the user's OK before changing a Windows setting.
    /// Windows show it; the answer comes back as a command (e.g.
    /// `set_defaults_permission`).
    PermissionRequest { kind: PermissionKind, message: String },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Flow {
    Render,
    Capture,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub flow: Flow,
    pub is_default: bool,
    pub channels: u16,
    pub sample_rate: u32,
    /// Set when this endpoint is one side of a Tidepool virtual cable (its id).
    /// Windows hide these from physical device lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cable: Option<u32>,
    /// USB vendor/product id and serial number, for USB devices that have
    /// one (stable across renames).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usb: Option<UsbId>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SessionInfo {
    /// Windows session instance identifier; stable while the session lives.
    pub id: String,
    pub pid: u32,
    pub process_name: String,
    pub exe_path: Option<String>,
    pub display_name: String,
    pub device_id: String,
    pub device_name: String,
    pub active: bool,
    pub volume: f32,
    pub mute: bool,
    pub is_system_sounds: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct StreamStatus {
    pub device_id: String,
    pub name: String,
    pub ok: bool,
    pub error: Option<String>,
    pub period_frames: u32,
    pub latency_ms: f32,
    /// True when the device runs the engine clock (the main output).
    pub clock_master: bool,
    /// Clock-bridge underruns / overruns of this stream since the engine started.
    #[serde(default)]
    pub underruns: u64,
    #[serde(default)]
    pub overruns: u64,
    /// Current clock-bridge cushion of this stream, ms (grows if the
    /// device delivers irregularly; see bridge.rs).
    #[serde(default)]
    pub bridge_ms: f32,
    /// Running in exclusive mode, and the device's sample format then
    /// ("24-bit"...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusive: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct EngineStatus {
    pub running: bool,
    pub sample_rate: u32,
    pub inputs: Vec<StreamStatus>,
    pub outputs: Vec<StreamStatus>,
    pub message: Option<String>,
    /// Virtual cables (USB/IP) and their Windows endpoints.
    #[serde(default)]
    pub cables: Vec<CableStatus>,
    /// Why virtual cables are unavailable (e.g. usbip-win2 not installed).
    #[serde(default)]
    pub cables_unavailable: Option<String>,
    /// The recorder: running, or how the last recording ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording: Option<RecordingStatus>,
    /// Where recordings go (the configured folder, or the default).
    #[serde(default)]
    pub record_folder: String,
    /// ASIO: whether this build has it, the drivers installed, the running one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asio: Option<AsioStatus>,
    /// Macro buttons: lit or not, and hotkeys that couldn't be registered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub macros: Vec<MacroStatus>,
    /// Plugin effects: running, starting, stopped.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<PluginStatus>,
    /// Profiles' hotkeys that couldn't be registered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<ProfileStatus>,
    /// Why the active profile was switched to on its own ("obs64.exe is
    /// running"); None after a switch by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_profile: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct ProfileStatus {
    pub id: ProfileId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotkey_error: Option<String>,
}

/// A MIDI input or output (`midi`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct MidiPort {
    pub name: String,
    /// Tidepool has it open (a mapping uses it, or learning).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub open: bool,
    /// Why it couldn't be opened (another app has it...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A backup (`list_backups`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct BackupInfo {
    /// Its file name, for `restore_backup`.
    pub name: String,
    /// When, local time: "2026-12-04 15:30".
    pub made: String,
    /// "daily", "before deleting \"Gaming\"", "by hand"...
    pub why: String,
    /// How many profiles it holds.
    pub profiles: u32,
    pub bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct ChannelMeter {
    pub id: u32,
    /// Peak since the last frame, linear, [L, R].
    pub peak: [f32; 2],
    /// RMS (300 ms window), linear, [L, R].
    pub rms: [f32; 2],
    pub clip: bool,
    /// Compressor gain reduction in dB (<= 0); strips only.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub gr_db: f32,
    /// Noise gate open; strips only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gate_open: bool,
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

/// Live readings of one effect (in a chain), for its editor.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct EffectMeter {
    pub id: u32,
    /// Deepest gain reduction since the last frame, dB (<= 0).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub gr_db: f32,
    /// Loudest detector level since the last frame: dBFS (compressor,
    /// expander, gate, limiter, a ducker's key), LUFS (loudness).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_db: Option<f32>,
    /// A gate that's open, or noise suppression hearing a voice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
    /// The gain an automatic effect is applying now (auto gain, loudness), dB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain_db: Option<f32>,
    /// Delay the effect adds right now, frames.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub latency: u32,
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct MeterFrame {
    pub strips: Vec<ChannelMeter>,
    pub buses: Vec<ChannelMeter>,
    /// Per-effect readings (every effect in every chain).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<EffectMeter>,
}

impl MeterFrame {
    pub fn strip(&self, id: StripId) -> Option<&ChannelMeter> {
        self.strips.iter().find(|m| m.id == id)
    }
    pub fn bus(&self, id: BusId) -> Option<&ChannelMeter> {
        self.buses.iter().find(|m| m.id == id)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct EngineStats {
    /// Audio-thread time spent processing as a share of the real-time budget.
    pub dsp_load_pct: f32,
    pub avg_block_us: f32,
    pub max_block_us: f32,
    pub blocks: u64,
    /// Input ring buffers that ran dry (audible as dropouts on that input).
    pub input_underruns: u64,
    /// Input ring buffers that overflowed and had to drop audio.
    pub input_overruns: u64,
    /// Output device glitches reported by Windows or late buffers.
    pub output_glitches: u64,
    pub engine_working_set_bytes: u64,
    pub engine_private_bytes: u64,
    /// Engine process CPU over the last interval, % of one core.
    pub engine_cpu_pct_one_core: f32,
    /// Engine process CPU as % of the whole machine (all cores).
    pub engine_cpu_pct_total: f32,
    pub engine_threads: u32,
}

/// Write one message as a JSON line.
pub fn write_msg<W: Write, T: Serialize>(w: &mut W, msg: &T) -> io::Result<()> {
    let mut buf = serde_json::to_vec(msg).map_err(io::Error::other)?;
    buf.push(b'\n');
    w.write_all(&buf)?;
    w.flush()
}

/// Read one JSON line. Returns `Ok(None)` at end of stream.
pub fn read_msg<R: BufRead, T: DeserializeOwned>(r: &mut R, line: &mut String) -> io::Result<Option<T>> {
    line.clear();
    let mut limited = io::Read::take(&mut *r, MAX_LINE as u64);
    let n = limited.read_line(line)?;
    if n == 0 {
        return Ok(None);
    }
    if !line.ends_with('\n') && n >= MAX_LINE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "message too long"));
    }
    serde_json::from_str(line.trim_end()).map(Some).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_names() {
        assert_eq!(pipe_name_for("Sam", None), r"\\.\pipe\tidepool-engine-Sam");
        assert_eq!(pipe_name_for("Sam", Some("test")), r"\\.\pipe\tidepool-engine-Sam-test", "a test engine of its own");
        assert_eq!(pipe_name_for("Sam", Some("")), r"\\.\pipe\tidepool-engine-Sam");
        assert_eq!(pipe_name_for("Sam O'Neil", Some(r"..\x")), r"\\.\pipe\tidepool-engine-SamONeil-x", "nothing that leaves the name");
    }

    #[test]
    fn request_wire_format_is_stable() {
        let r = Request::Command { command: Command::SetFader { strip: 3, db: -6.0 } };
        let j = serde_json::to_string(&r).unwrap();
        assert_eq!(j, r#"{"op":"command","command":{"cmd":"set_fader","strip":3,"db":-6.0}}"#);
        let r2: Request = serde_json::from_str(r#"{"op":"subscribe_meters","hz":30}"#).unwrap();
        assert_eq!(r2, Request::SubscribeMeters { hz: 30 });
    }

    #[test]
    fn line_framing_round_trip() {
        let mut buf = Vec::new();
        write_msg(&mut buf, &Request::GetState).unwrap();
        write_msg(&mut buf, &Request::SubscribeMeters { hz: 15 }).unwrap();
        let mut rd = io::BufReader::new(&buf[..]);
        let mut line = String::new();
        assert_eq!(read_msg::<_, Request>(&mut rd, &mut line).unwrap(), Some(Request::GetState));
        assert_eq!(read_msg::<_, Request>(&mut rd, &mut line).unwrap(), Some(Request::SubscribeMeters { hz: 15 }));
        assert_eq!(read_msg::<_, Request>(&mut rd, &mut line).unwrap(), None);
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PermissionKind {
    /// Switch Windows' default playback/recording devices back after
    /// attaching a virtual cable made Windows switch them to the cable.
    RestoreDefaultDevices,
    /// Change which device an app plays to or records from.
    ChangeAppDevices,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct CableStatus {
    pub id: u32,
    pub name: String,
    pub attached: bool,
    /// Windows endpoint IDs of the cable's two sides, once Windows created them.
    pub playback_endpoint: Option<String>,
    pub recording_endpoint: Option<String>,
    /// USB/IP packets moved so far [playback side, recording side]; each
    /// side moves 1000 per second while Windows streams it.
    #[serde(default)]
    pub packets: [u64; 2],
    /// Worst lateness of the 1 ms packet pacer since the last status, ms.
    #[serde(default)]
    pub late_ms_max: u64,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct UsbId {
    pub vid: u16,
    pub pid: u16,
    pub serial: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct RecordingStatus {
    pub active: bool,
    /// Length recorded so far, seconds.
    pub seconds: f64,
    /// The recording's own folder.
    pub folder: String,
    pub files: Vec<RecordedFile>,
    /// Audio lost because the disk couldn't keep up, milliseconds.
    #[serde(default)]
    pub lost_ms: f64,
    /// Why it stopped, or something to know (a gap while audio restarted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct RecordedFile {
    pub name: String,
    pub bytes: u64,
}

/// A VST3 effect found by scanning.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct PluginEntry {
    pub path: String,
    pub class_id: String,
    pub name: String,
    #[serde(default)]
    pub vendor: String,
    /// VST3 subcategories ("Fx|Dynamics"...).
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub version: String,
}

/// A plugin file that couldn't be scanned, and why.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct PluginProblem {
    pub path: String,
    pub error: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct PluginList {
    pub plugins: Vec<PluginEntry>,
    #[serde(default)]
    pub problems: Vec<PluginProblem>,
    /// The folders that were looked in.
    #[serde(default)]
    pub folders: Vec<String>,
    /// A scan is running (the list is the previous one).
    #[serde(default)]
    pub scanning: bool,
    /// When the list was made, seconds since 1970 (0: never scanned).
    #[serde(default)]
    pub scanned_at: u64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PluginRun {
    /// Its process is starting or loading the plugin (the effect passes
    /// audio through meanwhile).
    #[default]
    Starting,
    Running,
    /// Stopped: crashed, stopped responding, or couldn't load
    /// (`message` says which). Audio passes through.
    Stopped,
}

/// A plugin parameter, as the plugin describes it. Values are normalized
/// (0..=1); `text` is the plugin's own display of the value.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct PluginParam {
    pub id: u32,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub units: String,
    /// 0: continuous, else the number of steps (1: a switch).
    #[serde(default)]
    pub steps: i32,
    pub default: f64,
    pub value: f64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct PluginStatus {
    /// The effect's id.
    pub effect: u32,
    pub run: PluginRun,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The plugin's own delay, frames.
    #[serde(default)]
    pub plugin_latency: u32,
    /// The whole delay the effect adds (the plugin's plus the hand-over
    /// buffer to its process), frames.
    #[serde(default)]
    pub latency: u32,
    #[serde(default)]
    pub has_editor: bool,
    #[serde(default)]
    pub editor_open: bool,
    /// Its parameters (the first 128 that can be automated).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<PluginParam>,
    /// Blocks passed through unprocessed because the plugin was late.
    #[serde(default)]
    pub late_blocks: u64,
    /// How often it was restarted after stopping.
    #[serde(default)]
    pub restarts: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct MacroStatus {
    pub id: u32,
    /// Lit: a toggle whose "on" actions hold right now, or a hold button
    /// that's held down.
    pub on: bool,
    /// Its sequence is running (waiting before its next action).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub running: bool,
    /// Why its hotkey doesn't work (another app has it...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotkey_error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct AsioStatus {
    /// This build includes ASIO support (an optional GPLv3 module).
    pub built: bool,
    /// Drivers installed on this PC (names to put in the engine settings).
    #[serde(default)]
    pub drivers: Vec<String>,
    /// The driver running as the engine's clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Its channel names.
    #[serde(default)]
    pub inputs: Vec<String>,
    #[serde(default)]
    pub outputs: Vec<String>,
    #[serde(default)]
    pub buffer_frames: u32,
    /// Input plus output latency the driver reports, plus one buffer, ms.
    #[serde(default)]
    pub latency_ms: f32,
    /// The driver's sample format ("24-bit"...).
    #[serde(default)]
    pub sample_format: String,
}
