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
    let user: String = std::env::var("USERNAME")
        .unwrap_or_else(|_| "user".into())
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    format!(r"\\.\pipe\tidepool-engine-{user}")
}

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
    /// Close and reopen every audio stream without changing settings.
    RestartAudio,
    /// Stop the engine process (UI "Exit" / tray "Exit").
    Shutdown,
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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct MeterFrame {
    pub strips: Vec<ChannelMeter>,
    pub buses: Vec<ChannelMeter>,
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
