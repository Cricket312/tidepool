//! Mixer configuration model and its reducer.

use serde::{Deserialize, Serialize};
use tidepool_dsp::{eq::default_bands, CompressorParams, EqBand, NoiseGateParams, MAX_EQ_BANDS};

use crate::macros::{MacroButton, MacroId, MAX_MACROS};
use crate::access::{same_path, ApiAccess, ApiApp, MAX_APPS};
use crate::midi::{MidiMapId, MidiMapping, MAX_MAPPINGS};
use crate::features::{Feature, Features};
use crate::profiles::{AutoSwitch, ProfileId, Profiles};
use crate::surround::{BusLayout, SurroundPosition};
use crate::vban::{check_address, check_name, VbanFormat, VbanIncoming, VbanOutgoing, VbanSettings, DEFAULT_PORT, MAX_STREAMS};
use crate::effects::{Effect, EffectId, EffectKind, EffectType, PluginParams, PluginState, MAX_EFFECTS};
use crate::presets::{self, ChainPreset, EffectPreset, KeyName, PresetEffect, PresetId, PresetLibrary, PresetRef, MAX_PRESETS};
use crate::recording::{RecordFormat, RecordingConfig, MAX_TRACKS};

pub type StripId = u32;
pub type BusId = u32;

pub const CONFIG_VERSION: u32 = 1;

/// Fader position treated as "off" (-inf dB).
pub const FADER_OFF_DB: f32 = -80.0;
pub const FADER_MAX_DB: f32 = 12.0;
pub const GAIN_MIN_DB: f32 = -40.0;
pub const GAIN_MAX_DB: f32 = 24.0;

/// Default palette for new strips and buses (seafoam/aqua family plus
/// distinguishable accents). Users can override per channel.
pub const CHANNEL_COLORS: [&str; 8] =
    ["#3DDBB5", "#4CB8F5", "#B48CF2", "#F2A65A", "#F27A8C", "#8FD16A", "#F2D45C", "#5CC8C8"];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct EqConfig {
    pub enabled: bool,
    pub bands: Vec<EqBand>,
}

impl Default for EqConfig {
    fn default() -> Self {
        Self { enabled: false, bands: default_bands()[..5].to_vec() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct GateConfig {
    pub enabled: bool,
    #[serde(flatten)]
    pub params: NoiseGateParams,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct CompConfig {
    pub enabled: bool,
    #[serde(flatten)]
    pub params: CompressorParams,
}

/// Which device channels feed a strip (channels are 0-based).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum InputChannels {
    /// Mono devices are duplicated to both sides; otherwise the first two
    /// channels are used as left and right.
    #[default]
    Auto,
    /// One channel, centred (e.g. a microphone on input 1 of an interface).
    Mono { ch: u16 },
    /// Any two channels as left and right.
    Stereo { left: u16, right: u16 },
    /// Each side is the sum of the device channels in its bit mask (bit 0
    /// = channel 1), e.g. a microphone and an instrument on inputs 1 and 2
    /// as one mono source.
    Mix { left: u32, right: u32 },
}

/// Which device channels a bus plays into.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum OutputChannels {
    /// Left and right to the first two channels (their mix to a mono
    /// device); other channels silent.
    #[default]
    Auto,
    /// Left and right to channels `first` and `first + 1` (0-based), e.g.
    /// an interface's second headphone output on 3-4.
    Pair { first: u16 },
    /// Left to every channel in `left`, right to every one in `right` (bit
    /// masks, bit 0 = channel 1); a channel in both gets the mono mix.
    Map { left: u32, right: u32 },
}

fn is_auto_out(c: &OutputChannels) -> bool {
    *c == OutputChannels::Auto
}


/// Where a strip's audio comes from.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StripSource {
    #[default]
    None,
    /// A Windows capture endpoint (microphone, line in, virtual cable).
    /// `device_id: None` follows the Windows default recording device.
    Input {
        device_id: Option<String>,
        #[serde(default)]
        channels: InputChannels,
    },
    /// A built-in sine generator for testing routing and outputs.
    Tone { freq: f32, level_db: f32 },
    /// An incoming VBAN stream (`vban.incoming`, by id) from the local network.
    Vban { stream: u32 },
    /// Inputs of the ASIO driver chosen in the engine settings (`channels`
    /// counts its input channels from 0). Needs a build with ASIO support.
    Asio {
        #[serde(default)]
        channels: InputChannels,
    },
    /// What Windows apps play into one of Tidepool's virtual cables.
    /// `channels` picks from a multichannel cable (Auto: channels 1-2).
    Cable {
        cable: CableId,
        #[serde(default, skip_serializing_if = "is_auto_channels")]
        channels: InputChannels,
    },
    /// One app (and its child processes), captured with Windows' process
    /// loopback wherever it plays. `process` is the executable name without
    /// ".exe", case-insensitive (e.g. "firefox"). The app is still heard
    /// where it plays, so to avoid hearing it twice, either play it into a
    /// cable or route this strip only to buses you don't listen to.
    App { process: String },
}

fn is_auto_channels(c: &InputChannels) -> bool {
    *c == InputChannels::Auto
}

impl StripSource {
    /// A whole stereo cable (channels 1-2 of a multichannel one).
    pub fn cable(cable: CableId) -> Self {
        StripSource::Cable { cable, channels: InputChannels::Auto }
    }

    /// The cable this strip hears, if any.
    pub fn cable_id(&self) -> Option<CableId> {
        match self {
            StripSource::Cable { cable, .. } => Some(*cable),
            _ => None,
        }
    }
}

impl BusOutput {
    /// A playback device (None: the Windows default), channels 1-2.
    pub fn device(device_id: Option<String>) -> Self {
        BusOutput::Device { device_id, channels: OutputChannels::Auto }
    }

    /// Follows the Windows default playback device.
    pub fn is_default_device(&self) -> bool {
        matches!(self, BusOutput::Device { device_id: None, .. })
    }

    /// Channels 1-2 of a cable.
    pub fn cable(cable: CableId) -> Self {
        BusOutput::Cable { cable, first_channel: 0 }
    }

    /// The cable this bus plays into, if any.
    pub fn cable_id(&self) -> Option<CableId> {
        match self {
            BusOutput::Cable { cable, .. } => Some(*cable),
            _ => None,
        }
    }
}

/// Where a bus sends its audio.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BusOutput {
    #[default]
    None,
    /// A Windows render endpoint. `device_id: None` follows the Windows default
    /// playback device.
    Device {
        device_id: Option<String>,
        #[serde(default, skip_serializing_if = "is_auto_out")]
        channels: OutputChannels,
    },
    /// An outgoing VBAN stream (`vban.outgoing`, by id) to the local network.
    Vban { stream: u32 },
    /// Outputs of the engine's ASIO driver (`channels` counts its output
    /// channels; Auto: outputs 1-2).
    Asio {
        #[serde(default, skip_serializing_if = "is_auto_out")]
        channels: OutputChannels,
    },
    /// The recording side of a virtual cable: apps that record from the
    /// cable's microphone hear this bus (e.g. Discord's input). On a
    /// multichannel cable the bus fills channels `first_channel` and
    /// `first_channel + 1` (0-based), so several buses can share one cable
    /// (e.g. separate tracks for a recorder).
    Cable {
        cable: CableId,
        #[serde(default, skip_serializing_if = "is_zero_u16")]
        first_channel: u16,
    },
}

fn is_zero_u16(v: &u16) -> bool {
    *v == 0
}

/// Longest per-route delay for latency compensation.
pub const MAX_ROUTE_DELAY_MS: f32 = 500.0;

/// A strip-to-bus connection with its own level and delay.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Route {
    pub bus: BusId,
    #[serde(default)]
    pub level_db: f32,
    /// Latency compensation: delays this route only, so sources that reach
    /// Tidepool by faster paths can be lined up with slower ones on a bus.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub delay_ms: f32,
    /// Take the send before the strip's fader and balance (still after its
    /// effects, and still silenced by mute and solo). For monitor mixes that
    /// shouldn't follow the main fader.
    #[serde(default, skip_serializing_if = "is_false")]
    pub pre_fader: bool,
    #[serde(default, skip_serializing_if = "RouteChannels::is_stereo")]
    pub channels: RouteChannels,
    /// Where the route lands on a surround bus (ignored on stereo buses).
    #[serde(default, skip_serializing_if = "SurroundPosition::is_front")]
    pub position: SurroundPosition,
}

/// Which of the source's channels a route carries.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RouteChannels {
    #[default]
    Stereo,
    /// (L + R) / 2 on both sides.
    Mono,
    /// The source's left channel on both sides.
    Left,
    /// The source's right channel on both sides.
    Right,
    /// Left and right exchanged.
    Swap,
}

impl RouteChannels {
    fn is_stereo(&self) -> bool {
        *self == RouteChannels::Stereo
    }
}

/// A bus feeding another bus (a submix), taken after the source bus's fader
/// and EQ, before its limiter.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct BusSend {
    pub bus: BusId,
    #[serde(default)]
    pub level_db: f32,
}

/// Mix-minus: every strip feeds this bus (post-fader, unity) except the
/// excluded ones, including strips added later. Explicit routes to the bus
/// override the automatic level. Strips whose source is this bus's own output
/// cable are always left out (they would loop).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct MixMinus {
    pub exclude: Vec<StripId>,
}

/// Longest per-bus output delay.
pub const MAX_BUS_DELAY_MS: f32 = 500.0;

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

fn is_false(v: &bool) -> bool {
    !*v
}

pub type CableId = u32;

/// Most input strips in one mixer.
pub const MAX_STRIPS: usize = 128;
/// Most buses in one mixer (the engine processes up to 64).
pub const MAX_BUSES: usize = 64;
/// Most virtual cables Tidepool serves at once.
pub const MAX_CABLES: usize = 8;
/// Sample rates a UAC2 cable can run at (same list as `tidepool_usbip::model`).
pub const CABLE_RATES: [u32; 6] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000];
/// Channel counts a UAC2 cable can have.
pub const CABLE_CHANNELS: [u16; 4] = [2, 4, 6, 8];

/// USB Audio Class version a virtual cable emulates. Both go through
/// Windows' own inbox drivers (usbaudio.sys / usbaudio2.sys).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum CableModel {
    /// Full-speed UAC1, 48 kHz stereo. Measured lowest latency; the default.
    #[default]
    Uac1,
    /// High-speed UAC2: 2, 4, 6 or 8 channels at 44.1 to 192 kHz.
    /// Measured 10 ms slower than UAC1 on the USB/IP playback path.
    Uac2,
}

/// How Tidepool receives what apps play into a cable.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum CableTap {
    /// Windows' endpoint loopback: taps the cable's mix inside the Windows
    /// audio engine, before the USB path. Measured 20 ms vs 34 ms (UAC1).
    #[default]
    Loopback,
    /// The cable's USB/IP playback stream itself.
    Usb,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CableConfig {
    pub id: CableId,
    /// Shown by Windows as "Speakers (name)" and "Microphone (name)".
    pub name: String,
    pub model: CableModel,
    pub tap: CableTap,
    /// Bumped on every rename; part of the USB serial (see
    /// `usb_serial`).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub serial_rev: u32,
    pub enabled: bool,
    /// Sample rate. UAC1 cables are always 48 kHz; UAC2 ones take any of
    /// `CABLE_RATES`. Tidepool converts to the engine rate if they differ.
    pub rate: u32,
    /// 2, 4, 6 or 8 (stereo, quad, 5.1, 7.1). UAC1 cables are always stereo.
    pub channels: u16,
}

impl CableConfig {
    fn default_format(&self) -> bool {
        (self.rate, self.channels) == (48_000, 2)
    }

    /// The cable's USB serial number. Windows identifies the device by it,
    /// so it stays the same across restarts (apps keep their choice of
    /// device). It changes on rename (Windows then shows the new name) and
    /// with the format: Windows caches a device's format, so the same device
    /// with a new format fails to open (0x88890008, measured). Each format
    /// has its own serial, so going back to a format reuses its device.
    /// 48 kHz stereo cables keep the plain serial.
    pub fn usb_serial(&self) -> String {
        let mut s = format!("TP{:06}", self.id);
        if self.serial_rev > 0 {
            s += &format!("R{}", self.serial_rev);
        }
        if !self.default_format() {
            s += &format!("F{}{}", self.channels, self.rate / 100);
        }
        s
    }

    /// The name Windows shows ("Speakers (name)"): the cable's name, plus
    /// the format when it isn't 48 kHz stereo ("Tracks 8ch 96k"). Windows
    /// numbers a new device whose name matches one it remembers ("2- name"),
    /// so each format needs its own name.
    pub fn device_name(&self) -> String {
        if self.default_format() {
            return self.name.clone();
        }
        let khz = if self.rate % 1000 == 0 { format!("{}k", self.rate / 1000) } else { format!("{:.1}k", self.rate as f64 / 1000.0) };
        format!("{} {}ch {khz}", self.name, self.channels)
    }

    /// Whether a strip can read `sel` from this cable.
    pub fn has_channels(&self, sel: InputChannels) -> bool {
        match sel {
            InputChannels::Auto => true,
            InputChannels::Mono { ch } => ch < self.channels,
            InputChannels::Stereo { left, right } => left < self.channels && right < self.channels,
            InputChannels::Mix { left, right } => (left | right) != 0 && (left | right) >> self.channels.min(32) == 0,
        }
    }

    /// Whether a bus can fill channels `first` and `first + 1`.
    pub fn has_pair(&self, first: u16) -> bool {
        first + 1 < self.channels
    }
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

impl Default for CableConfig {
    fn default() -> Self {
        Self { id: 0, name: "Tidepool Cable".into(), model: CableModel::Uac1, tap: CableTap::Loopback, enabled: true, serial_rev: 0, rate: 48_000, channels: 2 }
    }
}

/// How usbip-win2 receives data from Tidepool's server.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum UsbipReceive {
    /// usbip-win2's own default. Under full-CPU stress: 4.7 s of dropouts
    /// and 331 discontinuities in 5 minutes (TESTING.md).
    ZeroCopy,
    /// Tidepool's default: same latency, and under the same stress only
    /// 9 ms of dropouts and no discontinuities.
    #[default]
    LowLatency,
}

/// The user's answer to "may Tidepool change a Windows setting".
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    #[default]
    Ask,
    Granted,
    Denied,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct VirtualDevices {
    pub cables: Vec<CableConfig>,
    /// Windows makes a newly attached cable its default playback and
    /// recording device. With this on, Tidepool switches the defaults back to
    /// what they were (only right after a cable attaches; a default the user
    /// picks later is left alone).
    pub preserve_defaults: bool,
    /// Whether the user allowed Tidepool to change Windows' default devices.
    /// Nothing is changed until this is `Granted`.
    pub defaults_permission: Permission,
    /// Whether the user allowed Tidepool to change which device an app plays
    /// to or records from (Windows' "App volume and device preferences").
    pub app_devices_permission: Permission,
    /// Local TCP port of Tidepool's USB/IP server (127.0.0.1 only).
    pub tcp_port: u16,
    /// usbip-win2's receive mode for attached cables (see DRIVER.md).
    pub usbip_receive: UsbipReceive,
}

impl Default for VirtualDevices {
    fn default() -> Self {
        Self {
            cables: Vec::new(),
            preserve_defaults: true,
            defaults_permission: Permission::Ask,
            app_devices_permission: Permission::Ask,
            tcp_port: 3240,
            usbip_receive: UsbipReceive::LowLatency,
        }
    }
}

impl VirtualDevices {
    pub fn cable(&self, id: CableId) -> Option<&CableConfig> {
        self.cables.iter().find(|c| c.id == id)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StripConfig {
    pub id: StripId,
    pub name: String,
    pub color: String,
    pub icon: Option<String>,
    pub source: StripSource,
    pub gain_db: f32,
    pub fader_db: f32,
    /// -1 (left) .. +1 (right). Balance law: the far side is attenuated.
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
    pub mono: bool,
    pub invert_phase: bool,
    pub routes: Vec<Route>,
    /// The effect chain, in processing order (after gain, phase and mono;
    /// before the fader). New strips get a gate, an EQ and a compressor,
    /// all off.
    pub effects: Vec<Effect>,
    /// Skip the whole chain (to compare processed and unprocessed audio).
    #[serde(skip_serializing_if = "is_false")]
    pub effects_bypass: bool,
    /// Configs from before effect chains: read once, turned into a chain.
    #[serde(rename = "gate", skip_serializing)]
    pub legacy_gate: Option<GateConfig>,
    #[serde(rename = "eq", skip_serializing)]
    pub legacy_eq: Option<EqConfig>,
    #[serde(rename = "comp", skip_serializing)]
    pub legacy_comp: Option<CompConfig>,
}

impl Default for StripConfig {
    fn default() -> Self {
        Self {
            id: 0,
            name: "Input".into(),
            color: CHANNEL_COLORS[0].into(),
            icon: None,
            source: StripSource::None,
            gain_db: 0.0,
            fader_db: 0.0,
            pan: 0.0,
            mute: false,
            solo: false,
            mono: false,
            invert_phase: false,
            routes: Vec::new(),
            effects: Vec::new(),
            effects_bypass: false,
            legacy_gate: None,
            legacy_eq: None,
            legacy_comp: None,
        }
    }
}


/// The chain's first gate / compressor / EQ in the shape of the old fixed
/// effects (defaults, off, if the chain has none). For editors that show one
/// of each.
fn gate_view(effects: &[Effect]) -> GateConfig {
    match effects.iter().find_map(|e| match e.kind {
        EffectKind::Gate(p) => Some((e.enabled, p)),
        _ => None,
    }) {
        Some((enabled, params)) => GateConfig { enabled, params },
        None => GateConfig::default(),
    }
}

fn comp_view(effects: &[Effect]) -> CompConfig {
    match effects.iter().find_map(|e| match e.kind {
        EffectKind::Compressor(p) => Some((e.enabled, p)),
        _ => None,
    }) {
        Some((enabled, params)) => CompConfig { enabled, params },
        None => CompConfig::default(),
    }
}

fn eq_view(effects: &[Effect]) -> EqConfig {
    match effects.iter().find_map(|e| match &e.kind {
        EffectKind::Eq { bands } => Some((e.enabled, bands.clone())),
        _ => None,
    }) {
        Some((enabled, bands)) => EqConfig { enabled, bands },
        None => EqConfig::default(),
    }
}
impl StripConfig {
    pub fn route(&self, bus: BusId) -> Option<&Route> {
        self.routes.iter().find(|r| r.bus == bus)
    }

    /// The first gate, compressor or EQ in the chain, as the old fixed
    /// effects (see `gate_view`).
    pub fn gate_view(&self) -> GateConfig {
        gate_view(&self.effects)
    }
    pub fn comp_view(&self) -> CompConfig {
        comp_view(&self.effects)
    }
    pub fn eq_view(&self) -> EqConfig {
        eq_view(&self.effects)
    }

    /// The first effect of type `t` in the chain.
    pub fn effect(&self, t: EffectType) -> Option<&Effect> {
        self.effects.iter().find(|e| e.kind.effect_type() == t)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BusConfig {
    pub id: BusId,
    pub name: String,
    pub color: String,
    pub output: BusOutput,
    pub fader_db: f32,
    pub mute: bool,
    /// The effect chain, after the fader (new buses get an EQ, off).
    pub effects: Vec<Effect>,
    #[serde(skip_serializing_if = "is_false")]
    pub effects_bypass: bool,
    /// Configs from before effect chains: read once, turned into a chain.
    #[serde(rename = "eq", skip_serializing)]
    pub legacy_eq: Option<EqConfig>,
    /// Safety limiter just below 0 dBFS, after the effect chain. On by
    /// default to protect ears and speakers from sudden spikes.
    pub limiter: bool,
    /// Submix sends to other buses.
    pub sends: Vec<BusSend>,
    /// When set, this bus is a mix-minus bus (see [`MixMinus`]).
    pub mix_minus: Option<MixMinus>,
    /// Output synchronisation delay (0..=500 ms), e.g. to line speakers up
    /// with a slower Bluetooth device.
    pub delay_ms: f32,
    /// Fold the bus to mono before the output.
    pub mono: bool,
    /// Keep the inputs arriving at this bus in sync: routes from inputs
    /// whose effects add less delay are delayed to match the slowest.
    #[serde(default, skip_serializing_if = "is_false")]
    pub align_inputs: bool,
    /// Play into the device in exclusive mode: lower latency, but no other
    /// app can use the device meanwhile (device outputs only).
    #[serde(default, skip_serializing_if = "is_false")]
    pub exclusive: bool,
    /// Stereo, or a surround layout (4, 6 or 8 channels).
    #[serde(default, skip_serializing_if = "BusLayout::is_stereo")]
    pub layout: BusLayout,
}

impl Default for BusConfig {
    fn default() -> Self {
        Self {
            id: 0,
            name: "Bus".into(),
            color: CHANNEL_COLORS[1].into(),
            output: BusOutput::None,
            fader_db: 0.0,
            mute: false,
            effects: Vec::new(),
            effects_bypass: false,
            legacy_eq: None,
            limiter: true,
            sends: Vec::new(),
            mix_minus: None,
            delay_ms: 0.0,
            mono: false,
            align_inputs: false,
            exclusive: false,
            layout: BusLayout::Stereo,
        }
    }
}

impl BusConfig {
    /// The first gate, compressor or EQ in the chain, as the old fixed
    /// effects (see `gate_view`).
    pub fn gate_view(&self) -> GateConfig {
        gate_view(&self.effects)
    }
    pub fn comp_view(&self) -> CompConfig {
        comp_view(&self.effects)
    }
    pub fn eq_view(&self) -> EqConfig {
        eq_view(&self.effects)
    }

    /// The first effect of type `t` in the chain.
    pub fn effect(&self, t: EffectType) -> Option<&Effect> {
        self.effects.iter().find(|e| e.kind.effect_type() == t)
    }

    pub fn send(&self, to: BusId) -> Option<&BusSend> {
        self.sends.iter().find(|s| s.bus == to)
    }
}

/// The level and options a strip effectively sends to a bus, after
/// mix-minus is taken into account.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectiveRoute {
    pub level_db: f32,
    pub delay_ms: f32,
    pub pre_fader: bool,
    pub channels: RouteChannels,
    pub position: SurroundPosition,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct EngineSettings {
    /// Internal processing rate. Devices at other rates are converted.
    pub sample_rate: u32,
    /// Use the smallest shared-mode period the device supports
    /// (IAudioClient3) when its format allows. Lower latency, more wakeups.
    pub low_latency: bool,
    /// How much audio the output devices keep queued.
    pub output_latency: OutputLatency,
    /// Run the engine from an ASIO driver (it becomes the clock; Windows
    /// devices are then bridged to it). Needs a build with ASIO support.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asio: Option<AsioSettings>,
}

/// Which ASIO driver, and its buffer size.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct AsioSettings {
    /// The driver's name, as Windows lists it.
    pub driver: String,
    /// Frames per buffer (None: the driver's preferred size).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffer_frames: Option<u32>,
}

/// Output queue policy (see ARCHITECTURE.md, "Output queue").
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum OutputLatency {
    /// Fill the device buffer every period (about 2.2 periods queued).
    /// Tolerates a late wakeup of up to about one extra period.
    Standard,
    /// Keep one period plus 2 ms queued: about 5 ms lower on every output
    /// (measured 16.0 -> 11.0 ms on onboard HD Audio headphones). The
    /// default since the 30-minute stability run: 0 output glitches, even
    /// with every core saturated.
    #[default]
    Low,
}

impl Default for EngineSettings {
    fn default() -> Self {
        Self { sample_rate: 48_000, low_latency: true, output_latency: OutputLatency::Low, asio: None }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MixerConfig {
    pub version: u32,
    pub engine: EngineSettings,
    pub strips: Vec<StripConfig>,
    pub buses: Vec<BusConfig>,
    pub virtual_devices: VirtualDevices,
    /// The user's effect and chain presets (factory ones are in code).
    pub presets: PresetLibrary,
    /// What the recorder records, where and how.
    pub recording: RecordingConfig,
    /// Extra folders to look for VST3 plugins in (besides the standard ones).
    pub plugin_folders: Vec<String>,
    /// Macro buttons, in display order.
    pub macros: Vec<MacroButton>,
    /// MIDI controls and what they do (Settings → MIDI).
    pub midi: Vec<MidiMapping>,
    /// Network audio (VBAN). Off unless switched on.
    pub vban: VbanSettings,
    /// Optional parts that can be switched off (Settings → Features).
    pub features: Features,
    /// Saved setups and which one is active (Settings → Profiles). Every
    /// profile shares this list.
    pub profiles: Profiles,
    /// Apps the user has answered about, and what each may do (Settings →
    /// Other apps). Every profile shares this list.
    pub api_apps: Vec<ApiApp>,
    /// Next id handed out to a new strip, bus or cable. Shared counter so
    /// ids are unique across all kinds.
    pub next_id: u32,
}

impl Default for MixerConfig {
    fn default() -> Self {
        Self::default_layout()
    }
}

/// Which strip or bus an EQ command targets.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum Target {
    Strip(StripId),
    Bus(BusId),
}

/// Every change to the mixer goes through one of these. The engine applies
/// it, then broadcasts it so every connected client applies the same change.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    AddStrip { name: Option<String>, source: Option<StripSource> },
    RemoveStrip { strip: StripId },
    MoveStrip { strip: StripId, to_index: usize },
    SetStripName { strip: StripId, name: String },
    SetStripColor { strip: StripId, color: String },
    SetStripSource { strip: StripId, source: StripSource },
    SetGain { strip: StripId, db: f32 },
    SetFader { strip: StripId, db: f32 },
    SetPan { strip: StripId, pan: f32 },
    SetMute { strip: StripId, on: bool },
    SetSolo { strip: StripId, on: bool },
    SetMono { strip: StripId, on: bool },
    SetInvert { strip: StripId, on: bool },
    SetRoute { strip: StripId, bus: BusId, on: bool, level_db: Option<f32> },
    /// The first gate / compressor / EQ in a chain (one is added if there's none).
    SetGate { strip: StripId, gate: GateConfig },
    SetComp { strip: StripId, comp: CompConfig },
    SetEq { target: Target, eq: EqConfig },
    SetEqBand { target: Target, index: usize, band: EqBand },
    SetEqEnabled { target: Target, on: bool },
    /// Effect chains (strips and buses). `index`: where to insert (end if None).
    AddEffect { target: Target, effect_type: EffectType, index: Option<usize> },
    /// Add a VST3 plugin (from a scan: `Event::PluginList`). Its state starts
    /// empty (the plugin's defaults).
    AddPlugin { target: Target, plugin: PluginParams, index: Option<usize> },
    RemoveEffect { target: Target, effect: EffectId },
    MoveEffect { target: Target, effect: EffectId, to_index: usize },
    /// Insert a copy (same parameters, new id) right after the effect.
    DuplicateEffect { target: Target, effect: EffectId },
    SetEffectEnabled { target: Target, effect: EffectId, on: bool },
    /// Wet share 0..=1.
    SetEffectMix { target: Target, effect: EffectId, mix: f32 },
    /// One parameter by key (see `EffectKind::params`), clamped to its range.
    SetEffectParam { target: Target, effect: EffectId, param: String, value: f32 },
    /// Replace all of an effect's parameters (same type).
    SetEffect { target: Target, effect: EffectId, kind: EffectKind },
    /// Skip the whole chain (compare processed and unprocessed).
    SetChainBypass { target: Target, on: bool },
    /// Sidechain key of a compressor or ducking effect: another strip or
    /// bus (None = no key).
    SetEffectKey { target: Target, effect: EffectId, key: Option<Target> },
    /// Presets (`presets`). Save an effect's settings as a user preset; one
    /// of the same type and name is updated.
    SaveEffectPreset { target: Target, effect: EffectId, name: String },
    /// Save a whole chain; a chain preset of the same name is updated.
    SaveChainPreset { target: Target, name: String },
    RenamePreset { preset: PresetId, name: String },
    DeletePreset { preset: PresetId },
    /// Load an effect preset into an effect of the same type (it stays on
    /// or off as it was).
    LoadEffectPreset { target: Target, effect: EffectId, preset: PresetRef },
    /// Add an effect made from a preset.
    AddEffectFromPreset { target: Target, preset: PresetRef, index: Option<usize> },
    /// Replace the whole chain with a chain preset (bypass off).
    LoadChainPreset { target: Target, preset: PresetRef },
    /// Add presets (from a file): names that clash get " (2)", settings are
    /// clamped into range.
    ImportPresets { presets: PresetLibrary },
    /// Recorder: the strips and buses to record (one file each), in order.
    SetRecordTracks { tracks: Vec<Target> },
    /// Folder for recordings (None: Music\Tidepool Recordings).
    SetRecordFolder { folder: Option<String> },
    SetRecordFormat { format: RecordFormat },
    /// Extra folders to scan for VST3 plugins (at most 16).
    SetPluginFolders { folders: Vec<String> },
    /// Macro buttons (`macros`): a new one with no actions yet.
    AddMacro { name: Option<String> },
    /// Replace a button's whole definition (same id).
    SetMacro { button: MacroButton },
    RemoveMacro { id: MacroId },
    MoveMacro { id: MacroId, to_index: usize },
    /// Map a MIDI control (its `id` is ignored: a new one is given; refused
    /// if that control on that controller is mapped already).
    AddMidiMapping { mapping: MidiMapping },
    /// Change a mapping (same `id`): what it does, how it moves.
    SetMidiMapping { mapping: MidiMapping },
    RemoveMidiMapping { id: MidiMapId },
    /// Network audio (VBAN): the master switch (nothing is sent or received
    /// while it's off), and streams to and from the local network.
    SetVbanEnabled { on: bool },
    /// Switch an optional part on or off (Settings → Features). What's off
    /// doesn't start; see `features::Features`.
    SetFeature { feature: Feature, on: bool },
    /// Profiles (Settings → Profiles): rename one, when it switches on its
    /// own, and its hotkey. Saving, switching, deleting, importing and
    /// exporting are requests (`save_profile`, `load_profile`...): they
    /// involve files.
    SetProfileName { profile: ProfileId, name: String },
    SetProfileAuto { profile: ProfileId, auto: AutoSwitch },
    SetProfileHotkey { profile: ProfileId, hotkey: Option<crate::macros::Hotkey> },
    AddVbanIncoming { name: String, from: String, port: Option<u16> },
    AddVbanOutgoing { name: String, to: String, port: Option<u16>, format: Option<VbanFormat> },
    /// Either kind; strips and buses using it fall back to none.
    RemoveVbanStream { id: u32 },
    AddBus { name: Option<String>, output: Option<BusOutput> },
    RemoveBus { bus: BusId },
    MoveBus { bus: BusId, to_index: usize },
    SetBusName { bus: BusId, name: String },
    SetBusColor { bus: BusId, color: String },
    SetBusOutput { bus: BusId, output: BusOutput },
    SetBusFader { bus: BusId, db: f32 },
    SetBusMute { bus: BusId, on: bool },
    SetBusLimiter { bus: BusId, on: bool },
    /// Exclusive mode for a bus that plays into a device (reopens it).
    SetBusExclusive { bus: BusId, on: bool },
    /// A bus's channel layout: stereo or surround (reopens its output).
    SetBusLayout { bus: BusId, layout: BusLayout },
    /// Where a route lands on a surround bus.
    SetRoutePosition { strip: StripId, bus: BusId, position: SurroundPosition },
    SetEngine { settings: EngineSettings },
    /// Latency compensation for one strip-to-bus route (0..=500 ms).
    SetRouteDelay { strip: StripId, bus: BusId, ms: f32 },
    AddCable { name: Option<String>, model: Option<CableModel> },
    RemoveCable { cable: CableId },
    SetCableName { cable: CableId, name: String },
    SetCableModel { cable: CableId, model: CableModel },
    /// Rate and channel count of a UAC2 cable (re-attaches it as a new device).
    SetCableFormat { cable: CableId, rate: u32, channels: u16 },
    SetCableTap { cable: CableId, tap: CableTap },
    SetCableEnabled { cable: CableId, on: bool },
    SetPreserveDefaults { on: bool },
    SetDefaultsPermission { permission: Permission },
    /// Whether Tidepool may change which device individual apps use.
    SetAppDevicesPermission { permission: Permission },
    /// What an app (by its program file) may do through the local API;
    /// `name` is what it calls itself. Only Tidepool's window can send this.
    SetApiAccess { path: String, name: Option<String>, access: ApiAccess },
    /// Forget an app: it's asked about again next time it connects.
    ForgetApiApp { path: String },
    /// usbip-win2 receive mode for all cables (re-attaches them).
    SetUsbipReceive { mode: UsbipReceive },
    /// Pre/post-fader and channel mode of an existing route.
    SetRouteOptions { strip: StripId, bus: BusId, pre_fader: Option<bool>, channels: Option<RouteChannels> },
    /// Submix: feed bus `from` into bus `to`. Refused if it would form a loop.
    SetBusSend { from: BusId, to: BusId, on: bool, level_db: Option<f32> },
    /// Turn a bus into a mix-minus bus (`Some`) or back into a normal one.
    SetMixMinus { bus: BusId, mix_minus: Option<MixMinus> },
    SetBusDelay { bus: BusId, ms: f32 },
    SetBusMono { bus: BusId, on: bool },
    /// Keep inputs in sync on this bus (latency compensation).
    SetBusAlign { bus: BusId, on: bool },
}

impl Command {
    /// Whether this changes where audio flows, so feedback loops must be
    /// checked before it's accepted.
    pub fn changes_routing(&self) -> bool {
        matches!(
            self,
            Command::SetRoute { on: true, .. }
                | Command::SetStripSource { .. }
                | Command::SetBusOutput { .. }
                | Command::SetBusSend { on: true, .. }
                | Command::SetMixMinus { .. }
                | Command::AddStrip { .. }
                | Command::AddVbanIncoming { .. }
                | Command::AddVbanOutgoing { .. }
        )
    }

    /// Whether applying this needs audio streams reopened (device or format
    /// changes), as opposed to a parameter update the audio thread absorbs.
    pub fn changes_streams(&self) -> bool {
        matches!(
            self,
            Command::AddStrip { .. }
                | Command::RemoveStrip { .. }
                | Command::SetStripSource { .. }
                | Command::AddBus { .. }
                | Command::RemoveBus { .. }
                | Command::MoveBus { .. }
                | Command::SetBusOutput { .. }
                | Command::SetBusExclusive { .. }
                | Command::SetBusLayout { .. }
                | Command::SetVbanEnabled { .. }
                | Command::AddVbanIncoming { .. }
                | Command::AddVbanOutgoing { .. }
                | Command::RemoveVbanStream { .. }
                | Command::SetEngine { .. }
                | Command::AddCable { .. }
                | Command::RemoveCable { .. }
                | Command::SetCableName { .. }
                | Command::SetCableModel { .. }
                | Command::SetCableFormat { .. }
                | Command::SetCableTap { .. }
                | Command::SetCableEnabled { .. }
                | Command::SetUsbipReceive { .. }
        )
    }

    /// Whether this changes which virtual cables exist or how Windows sees
    /// them (they must be re-attached).
    pub fn changes_cables(&self) -> bool {
        matches!(
            self,
            Command::AddCable { .. }
                | Command::RemoveCable { .. }
                | Command::SetCableName { .. }
                | Command::SetCableModel { .. }
                | Command::SetCableFormat { .. }
                | Command::SetCableEnabled { .. }
                | Command::SetUsbipReceive { .. }
        )
    }
}

fn clamp_finite(v: f32, lo: f32, hi: f32) -> f32 {
    if v.is_nan() {
        lo.max(0.0).min(hi)
    } else {
        v.clamp(lo, hi)
    }
}

fn valid_color(c: &str) -> bool {
    c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|ch| ch.is_ascii_hexdigit())
}

fn sanitize_band(b: EqBand) -> EqBand {
    EqBand {
        enabled: b.enabled,
        kind: b.kind,
        freq: clamp_finite(b.freq, 10.0, 24_000.0),
        gain_db: clamp_finite(b.gain_db, -24.0, 24.0),
        q: clamp_finite(b.q, 0.1, 30.0),
    }
}

fn sanitize_eq(mut eq: EqConfig) -> EqConfig {
    eq.bands.truncate(MAX_EQ_BANDS);
    eq.bands = eq.bands.into_iter().map(sanitize_band).collect();
    eq
}

impl MixerConfig {
    /// A modest starting layout: one microphone strip on the default recording
    /// device and one spare input, a main bus on the default playback device
    /// and one spare bus. Nothing is routed, so a fresh install can never feed
    /// a microphone back into speakers.
    pub fn default_layout() -> Self {
        let mut c = Self {
            version: CONFIG_VERSION,
            engine: EngineSettings::default(),
            strips: vec![],
            buses: vec![],
            virtual_devices: VirtualDevices::default(),
            presets: PresetLibrary::default(),
            recording: RecordingConfig::default(),
            plugin_folders: Vec::new(),
            macros: Vec::new(),
            midi: Vec::new(),
            api_apps: Vec::new(),
            vban: VbanSettings::default(),
            features: Features::default(),
            profiles: Profiles::default(),
            next_id: 1,
        };
        c.apply(&Command::AddBus { name: Some("A1 Main".into()), output: Some(BusOutput::device(None)) }).ok();
        c.apply(&Command::AddBus { name: Some("A2".into()), output: Some(BusOutput::None) }).ok();
        c.apply(&Command::AddStrip { name: Some("Microphone".into()), source: Some(StripSource::Input { device_id: None, channels: InputChannels::Mono { ch: 0 } }) }).ok();
        c.apply(&Command::AddStrip { name: Some("Input 2".into()), source: Some(StripSource::None) }).ok();
        c
    }

    pub fn strip(&self, id: StripId) -> Option<&StripConfig> {
        self.strips.iter().find(|s| s.id == id)
    }

    pub fn strip_mut(&mut self, id: StripId) -> Result<&mut StripConfig, String> {
        self.strips.iter_mut().find(|s| s.id == id).ok_or_else(|| format!("no strip {id}"))
    }

    pub fn bus(&self, id: BusId) -> Option<&BusConfig> {
        self.buses.iter().find(|b| b.id == id)
    }

    pub fn bus_mut(&mut self, id: BusId) -> Result<&mut BusConfig, String> {
        self.buses.iter_mut().find(|b| b.id == id).ok_or_else(|| format!("no bus {id}"))
    }

    /// A strip's or bus's effect chain.
    pub fn chain(&self, target: Target) -> Option<&Vec<Effect>> {
        match target {
            Target::Strip(id) => self.strip(id).map(|s| &s.effects),
            Target::Bus(id) => self.bus(id).map(|b| &b.effects),
        }
    }

    fn chain_mut(&mut self, target: Target) -> Result<&mut Vec<Effect>, String> {
        match target {
            Target::Strip(id) => Ok(&mut self.strip_mut(id)?.effects),
            Target::Bus(id) => Ok(&mut self.bus_mut(id)?.effects),
        }
    }

    fn effect_mut(&mut self, target: Target, id: EffectId) -> Result<&mut Effect, String> {
        self.chain_mut(target)?.iter_mut().find(|e| e.id == id).ok_or_else(|| format!("no effect {id}"))
    }

    /// Every effect with its strip or bus.
    pub fn all_effects(&self) -> impl Iterator<Item = (Target, &Effect)> {
        let strips = self.strips.iter().flat_map(|s| s.effects.iter().map(move |e| (Target::Strip(s.id), e)));
        let buses = self.buses.iter().flat_map(|b| b.effects.iter().map(move |e| (Target::Bus(b.id), e)));
        strips.chain(buses)
    }

    /// Store the state a plugin effect reported (engine-internal: the
    /// plugin's own settings, saved with the config). False if there's no
    /// such plugin effect.
    pub fn set_plugin_state(&mut self, effect: EffectId, state: PluginState) -> bool {
        let chains = self.strips.iter_mut().map(|s| &mut s.effects).chain(self.buses.iter_mut().map(|b| &mut b.effects));
        for chain in chains {
            if let Some(Effect { kind: EffectKind::Plugin(p), .. }) = chain.iter_mut().find(|e| e.id == effect) {
                p.state = Some(state);
                return true;
            }
        }
        false
    }

    /// A new effect (enabled, default parameters).
    fn new_effect(&mut self, t: EffectType) -> Effect {
        Effect { mix: t.default_mix(), ..Effect::new(self.alloc_id(), t.default_kind()) }
    }

    /// New strips' and buses' chains: these effects, all off.
    fn default_chain(&mut self, types: &[EffectType]) -> Vec<Effect> {
        types.iter().map(|t| Effect { enabled: false, ..self.new_effect(*t) }).collect()
    }

    /// The first effect of type `t`; one is added (off) if the chain has
    /// none: a gate at the front, others at the end.
    fn first_or_add(&mut self, target: Target, t: EffectType) -> Result<&mut Effect, String> {
        let chain = self.chain(target).ok_or("no such strip or bus")?;
        if !chain.iter().any(|e| e.kind.effect_type() == t) {
            if chain.len() >= MAX_EFFECTS {
                return Err(format!("at most {MAX_EFFECTS} effects per chain"));
            }
            let e = Effect { enabled: false, ..self.new_effect(t) };
            let chain = self.chain_mut(target)?;
            let at = if t == EffectType::Gate { 0 } else { chain.len() };
            chain.insert(at, e);
        }
        let chain = self.chain_mut(target)?;
        Ok(chain.iter_mut().find(|e| e.kind.effect_type() == t).expect("just ensured"))
    }

    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        id
    }

    pub fn cable_mut(&mut self, id: CableId) -> Result<&mut CableConfig, String> {
        self.virtual_devices.cables.iter_mut().find(|c| c.id == id).ok_or_else(|| format!("no cable {id}"))
    }

    /// Repair a config loaded from disk: unique ids, valid ranges, routes only
    /// to buses that exist.
    fn profile_mut(&mut self, id: ProfileId) -> Result<&mut crate::profiles::ProfileInfo, String> {
        self.profiles.list.iter_mut().find(|p| p.id == id).ok_or_else(|| format!("no profile {id}"))
    }

    /// Who has this hotkey already: "\"Mute mic\"" (a macro button) or
    /// "the profile \"Gaming\"", leaving out one button or profile.
    pub fn hotkey_owner(&self, h: &crate::macros::Hotkey, except_macro: Option<MacroId>, except_profile: Option<ProfileId>) -> Option<String> {
        let same = |o: &Option<crate::macros::Hotkey>| o.as_ref().is_some_and(|o| o.key.eq_ignore_ascii_case(&h.key) && o.modifiers() == h.modifiers());
        if let Some(m) = self.macros.iter().find(|m| Some(m.id) != except_macro && same(&m.hotkey)) {
            return Some(format!("\"{}\"", m.name));
        }
        self.profiles.list.iter().find(|p| Some(p.id) != except_profile && same(&p.hotkey)).map(|p| format!("the profile \"{}\"", p.name))
    }

    pub fn sanitize(&mut self) {
        self.version = CONFIG_VERSION;
        let max_id = self
            .strips
            .iter()
            .map(|s| s.id)
            .chain(self.buses.iter().map(|b| b.id))
            .chain(self.virtual_devices.cables.iter().map(|c| c.id))
            .chain(self.strips.iter().flat_map(|s| s.effects.iter().map(|e| e.id)))
            .chain(self.buses.iter().flat_map(|b| b.effects.iter().map(|e| e.id)))
            .chain(self.presets.ids())
            .chain(self.macros.iter().map(|m| m.id))
            .chain(self.midi.iter().map(|m| m.id))
            .chain(self.vban.incoming.iter().map(|s| s.id))
            .chain(self.vban.outgoing.iter().map(|s| s.id))
            .max()
            .unwrap_or(0);
        self.next_id = self.next_id.max(max_id + 1);
        let mut seen = std::collections::HashSet::new();
        for s in &mut self.strips {
            if !seen.insert(s.id) {
                s.id = self.next_id;
                self.next_id += 1;
            }
        }
        for b in &mut self.buses {
            if !seen.insert(b.id) {
                b.id = self.next_id;
                self.next_id += 1;
            }
        }
        self.strips.truncate(MAX_STRIPS);
        self.buses.truncate(MAX_BUSES);
        self.virtual_devices.cables.truncate(MAX_CABLES);
        for c in &mut self.virtual_devices.cables {
            if !seen.insert(c.id) {
                c.id = self.next_id;
                self.next_id += 1;
            }
            c.name = clean_cable_name(&c.name).unwrap_or_else(|| format!("Tidepool Cable {}", c.id));
            let valid = match c.model {
                CableModel::Uac1 => c.rate == 48_000 && c.channels == 2,
                CableModel::Uac2 => CABLE_RATES.contains(&c.rate) && CABLE_CHANNELS.contains(&c.channels),
            };
            if !valid {
                (c.rate, c.channels) = (48_000, 2);
            }
        }
        let cable_ids: Vec<CableId> = self.virtual_devices.cables.iter().map(|c| c.id).collect();
        for s in &mut self.strips {
            if let StripSource::Cable { cable, .. } = s.source {
                if !cable_ids.contains(&cable) {
                    s.source = StripSource::None;
                }
            }
        }
        for b in &mut self.buses {
            if let BusOutput::Cable { cable, .. } = b.output {
                if !cable_ids.contains(&cable) {
                    b.output = BusOutput::None;
                }
            }
        }
        self.fit_cable_channels();
        self.profiles.sanitize();
        crate::midi::sanitize(&mut self.midi);
        crate::access::sanitize(&mut self.api_apps);
        self.sanitize_effects();
        self.sanitize_presets();
        let targets: Vec<Target> = self.strips.iter().map(|s| Target::Strip(s.id)).chain(self.buses.iter().map(|b| Target::Bus(b.id))).collect();
        self.recording.sanitize(&targets);
        let bus_ids: Vec<BusId> = self.buses.iter().map(|b| b.id).collect();
        for s in &mut self.strips {
            for r in &mut s.routes {
                r.delay_ms = clamp_finite(r.delay_ms, 0.0, MAX_ROUTE_DELAY_MS);
            }
            s.gain_db = clamp_finite(s.gain_db, GAIN_MIN_DB, GAIN_MAX_DB);
            s.fader_db = clamp_finite(s.fader_db, FADER_OFF_DB, FADER_MAX_DB);
            s.pan = clamp_finite(s.pan, -1.0, 1.0);
            s.routes.retain(|r| bus_ids.contains(&r.bus));
            s.routes.dedup_by_key(|r| r.bus);
        }
        let strip_ids: Vec<StripId> = self.strips.iter().map(|s| s.id).collect();
        for b in &mut self.buses {
            b.fader_db = clamp_finite(b.fader_db, FADER_OFF_DB, FADER_MAX_DB);
            let own = b.id;
            b.sends.retain(|s| s.bus != own && bus_ids.contains(&s.bus));
            b.sends.dedup_by_key(|s| s.bus);
            for s in &mut b.sends {
                s.level_db = clamp_finite(s.level_db, FADER_OFF_DB, FADER_MAX_DB);
            }
            b.delay_ms = clamp_finite(b.delay_ms, 0.0, MAX_BUS_DELAY_MS);
            if let Some(m) = b.mix_minus.as_mut() {
                m.exclude.retain(|id| strip_ids.contains(id));
            }
        }
        // A hand-edited file could contain a loop of sends: break it.
        while self.bus_order().is_none() {
            if let Some(b) = self.buses.iter_mut().rev().find(|b| !b.sends.is_empty()) {
                b.sends.pop();
            }
        }
        if !matches!(self.engine.sample_rate, 44_100 | 48_000 | 88_200 | 96_000 | 176_400 | 192_000) {
            self.engine.sample_rate = 48_000;
        }
    }

    /// What strip `s` effectively sends to bus `b`: its own route, or the
    /// automatic mix-minus send.
    pub fn effective_route(&self, s: &StripConfig, b: &BusConfig) -> Option<EffectiveRoute> {
        if let Some(r) = s.route(b.id) {
            return Some(EffectiveRoute { level_db: r.level_db, delay_ms: r.delay_ms, pre_fader: r.pre_fader, channels: r.channels, position: r.position });
        }
        let mm = b.mix_minus.as_ref()?;
        if mm.exclude.contains(&s.id) || matches!(s.source, StripSource::None) {
            return None;
        }
        if let (StripSource::Cable { cable, .. }, BusOutput::Cable { cable: out, .. }) = (&s.source, &b.output) {
            if cable == out {
                return None; // would feed the cable back into itself
            }
        }
        Some(EffectiveRoute { level_db: 0.0, delay_ms: 0.0, pre_fader: false, channels: RouteChannels::Stereo, position: SurroundPosition::Front })
    }

    /// Bus indices in processing order: every bus comes after all buses that
    /// send to it. `None` if the sends form a cycle.
    pub fn bus_order(&self) -> Option<Vec<usize>> {
        let n = self.buses.len();
        let index = |id: BusId| self.buses.iter().position(|b| b.id == id);
        let mut indegree = vec![0usize; n];
        for b in &self.buses {
            for s in &b.sends {
                if let Some(t) = index(s.bus) {
                    indegree[t] += 1;
                }
            }
        }
        // Kahn's algorithm, taking buses in their display order when free.
        let mut order = Vec::with_capacity(n);
        let mut done = vec![false; n];
        while order.len() < n {
            let next = (0..n).find(|&i| !done[i] && indegree[i] == 0)?;
            done[next] = true;
            order.push(next);
            for s in &self.buses[next].sends {
                if let Some(t) = index(s.bus) {
                    indegree[t] -= 1;
                }
            }
        }
        Some(order)
    }

    /// Buses reachable from bus index `from` through sends (including itself).
    fn reachable_buses(&self, from: usize) -> Vec<usize> {
        let mut seen = vec![false; self.buses.len()];
        let mut stack = vec![from];
        while let Some(i) = stack.pop() {
            if std::mem::replace(&mut seen[i], true) {
                continue;
            }
            for s in &self.buses[i].sends {
                if let Some(t) = self.buses.iter().position(|b| b.id == s.bus) {
                    stack.push(t);
                }
            }
        }
        (0..self.buses.len()).filter(|&i| seen[i]).collect()
    }

    /// Describe a feedback loop if the routing has one: buses sending in a
    /// circle, or audio from a virtual cable that reaches a bus playing into
    /// the same cable (a loop through Windows).
    pub fn feedback_loop(&self) -> Option<String> {
        if self.bus_order().is_none() {
            return Some("these bus sends would form a loop".into());
        }
        for s in &self.strips {
            let Some(cable) = s.source.cable_id() else { continue };
            for (bi, b) in self.buses.iter().enumerate() {
                if self.effective_route(s, b).is_none() {
                    continue;
                }
                for di in self.reachable_buses(bi) {
                    let d = &self.buses[di];
                    if d.output.cable_id() == Some(cable) {
                        let cname = self.virtual_devices.cable(cable).map(|c| c.name.as_str()).unwrap_or("the cable");
                        return Some(format!(
                            "feedback loop: \"{}\" hears {cname}, and its audio reaches \"{}\", which plays into {cname}",
                            s.name, d.name
                        ));
                    }
                }
            }
        }
        // VBAN through this PC: an outgoing loopback stream heard again by a
        // strip whose audio reaches the bus that sends it.
        for s in &self.strips {
            let StripSource::Vban { stream } = s.source else { continue };
            let Some(inc) = self.vban.incoming.iter().find(|i| i.id == stream) else { continue };
            let local = |a: &str| a.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_loopback());
            if !local(&inc.from) {
                continue;
            }
            for (bi, b) in self.buses.iter().enumerate() {
                if self.effective_route(s, b).is_none() {
                    continue;
                }
                for di in self.reachable_buses(bi) {
                    let d = &self.buses[di];
                    let BusOutput::Vban { stream: out } = d.output else { continue };
                    if let Some(o) = self.vban.outgoing.iter().find(|o| o.id == out) {
                        if local(&o.to) && o.port == inc.port && o.name.eq_ignore_ascii_case(&inc.name) {
                            return Some(format!("feedback loop: \"{}\" hears the VBAN stream \"{}\" that \"{}\" sends to this PC", s.name, inc.name, d.name));
                        }
                    }
                }
            }
        }
        None
    }

    /// Apply a command. Values are clamped to safe ranges rather than
    /// rejected; unknown ids are errors, and so are routing changes that
    /// would create a feedback loop (the config is left unchanged).
    /// Deterministic: two copies of the same config that apply the same
    /// commands end up identical (including ids).
    pub fn apply(&mut self, cmd: &Command) -> Result<(), String> {
        if cmd.changes_routing() {
            let mut next = self.clone();
            next.apply_inner(cmd)?;
            if let Some(why) = next.feedback_loop() {
                return Err(why);
            }
            *self = next;
            Ok(())
        } else {
            self.apply_inner(cmd)
        }
    }

    fn apply_inner(&mut self, cmd: &Command) -> Result<(), String> {
        use Command::*;
        match cmd.clone() {
            AddStrip { name, source } => {
                if self.strips.len() >= MAX_STRIPS {
                    return Err(format!("at most {MAX_STRIPS} input strips"));
                }
                if let Some(s) = &source {
                    self.check_source(s)?;
                }
                let id = self.alloc_id();
                let effects = self.default_chain(&[EffectType::Gate, EffectType::Eq, EffectType::Compressor]);
                let n = self.strips.len();
                self.strips.push(StripConfig {
                    id,
                    name: name.unwrap_or_else(|| format!("Input {}", n + 1)),
                    color: CHANNEL_COLORS[n % CHANNEL_COLORS.len()].into(),
                    source: source.unwrap_or_default(),
                    effects,
                    ..Default::default()
                });
            }
            RemoveStrip { strip } => {
                let before = self.strips.len();
                self.strips.retain(|s| s.id != strip);
                for b in &mut self.buses {
                    if let Some(m) = b.mix_minus.as_mut() {
                        m.exclude.retain(|id| *id != strip);
                    }
                }
                if self.strips.len() == before {
                    return Err(format!("no strip {strip}"));
                }
                self.clear_keys(Target::Strip(strip));
                self.recording.tracks.retain(|t| *t != Target::Strip(strip));
            }
            MoveStrip { strip, to_index } => {
                let from = self.strips.iter().position(|s| s.id == strip).ok_or_else(|| format!("no strip {strip}"))?;
                let s = self.strips.remove(from);
                let to = to_index.min(self.strips.len());
                self.strips.insert(to, s);
            }
            SetStripName { strip, name } => self.strip_mut(strip)?.name = name.chars().take(64).collect(),
            SetStripColor { strip, color } => {
                if !valid_color(&color) {
                    return Err(format!("invalid color {color}"));
                }
                self.strip_mut(strip)?.color = color;
            }
            SetStripSource { strip, source } => {
                self.check_source(&source)?;
                self.strip_mut(strip)?.source = source;
            }
            SetGain { strip, db } => self.strip_mut(strip)?.gain_db = clamp_finite(db, GAIN_MIN_DB, GAIN_MAX_DB),
            SetFader { strip, db } => self.strip_mut(strip)?.fader_db = clamp_finite(db, FADER_OFF_DB, FADER_MAX_DB),
            SetPan { strip, pan } => self.strip_mut(strip)?.pan = clamp_finite(pan, -1.0, 1.0),
            SetMute { strip, on } => self.strip_mut(strip)?.mute = on,
            SetSolo { strip, on } => self.strip_mut(strip)?.solo = on,
            SetMono { strip, on } => self.strip_mut(strip)?.mono = on,
            SetInvert { strip, on } => self.strip_mut(strip)?.invert_phase = on,
            SetRoute { strip, bus, on, level_db } => {
                if self.bus(bus).is_none() {
                    return Err(format!("no bus {bus}"));
                }
                let s = self.strip_mut(strip)?;
                let level = level_db.map(|l| clamp_finite(l, FADER_OFF_DB, FADER_MAX_DB));
                match (s.routes.iter_mut().find(|r| r.bus == bus), on) {
                    (Some(r), true) => {
                        if let Some(l) = level {
                            r.level_db = l;
                        }
                    }
                    (Some(_), false) => s.routes.retain(|r| r.bus != bus),
                    (None, true) => s.routes.push(Route { bus, level_db: level.unwrap_or(0.0), delay_ms: 0.0, pre_fader: false, channels: RouteChannels::Stereo, position: SurroundPosition::Front }),
                    (None, false) => {}
                }
            }
            // The fixed-effect commands act on the first effect of their type.
            SetGate { strip, gate } => {
                let e = self.first_or_add(Target::Strip(strip), EffectType::Gate)?;
                e.enabled = gate.enabled;
                e.kind = EffectKind::Gate(gate.params);
                e.kind.sanitize();
            }
            SetComp { strip, comp } => {
                let e = self.first_or_add(Target::Strip(strip), EffectType::Compressor)?;
                e.enabled = comp.enabled;
                e.kind = EffectKind::Compressor(comp.params);
                e.kind.sanitize();
            }
            SetEq { target, eq } => {
                let eq = sanitize_eq(eq);
                let e = self.first_or_add(target, EffectType::Eq)?;
                e.enabled = eq.enabled;
                e.kind = EffectKind::Eq { bands: eq.bands };
            }
            SetEqBand { target, index, band } => {
                if index >= MAX_EQ_BANDS {
                    return Err(format!("band index {index} out of range"));
                }
                let e = self.first_or_add(target, EffectType::Eq)?;
                if let EffectKind::Eq { bands } = &mut e.kind {
                    while bands.len() <= index {
                        bands.push(EqBand::default());
                    }
                    bands[index] = sanitize_band(band);
                }
            }
            SetEqEnabled { target, on } => self.first_or_add(target, EffectType::Eq)?.enabled = on,
            AddEffect { target, effect_type, index } => {
                if self.chain(target).ok_or("no such strip or bus")?.len() >= MAX_EFFECTS {
                    return Err(format!("at most {MAX_EFFECTS} effects per chain"));
                }
                if effect_type == EffectType::Plugin {
                    return Err("add a plugin with add_plugin (it needs the plugin's file)".into());
                }
                let e = self.new_effect(effect_type);
                let chain = self.chain_mut(target)?;
                let at = index.unwrap_or(chain.len()).min(chain.len());
                chain.insert(at, e);
            }
            AddPlugin { target, plugin, index } => {
                if self.chain(target).ok_or("no such strip or bus")?.len() >= MAX_EFFECTS {
                    return Err(format!("at most {MAX_EFFECTS} effects per chain"));
                }
                if plugin.path.trim().is_empty() || plugin.class_id.len() != 32 || !plugin.class_id.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err("that isn't a plugin from a scan (path and 32-digit class id needed)".into());
                }
                let name = if plugin.name.trim().is_empty() { "Plugin".to_string() } else { plugin.name.trim().chars().take(64).collect() };
                let kind = EffectKind::Plugin(PluginParams { name, vendor: plugin.vendor.chars().take(64).collect(), ..plugin });
                let e = Effect::new(self.alloc_id(), kind);
                let chain = self.chain_mut(target)?;
                let at = index.unwrap_or(chain.len()).min(chain.len());
                chain.insert(at, e);
            }
            RemoveEffect { target, effect } => {
                let chain = self.chain_mut(target)?;
                let before = chain.len();
                chain.retain(|e| e.id != effect);
                if chain.len() == before {
                    return Err(format!("no effect {effect}"));
                }
            }
            MoveEffect { target, effect, to_index } => {
                let chain = self.chain_mut(target)?;
                let from = chain.iter().position(|e| e.id == effect).ok_or_else(|| format!("no effect {effect}"))?;
                let e = chain.remove(from);
                let to = to_index.min(chain.len());
                chain.insert(to, e);
            }
            DuplicateEffect { target, effect } => {
                let chain = self.chain(target).ok_or("no such strip or bus")?;
                if chain.len() >= MAX_EFFECTS {
                    return Err(format!("at most {MAX_EFFECTS} effects per chain"));
                }
                let at = chain.iter().position(|e| e.id == effect).ok_or_else(|| format!("no effect {effect}"))?;
                let mut copy = chain[at].clone();
                copy.id = self.alloc_id();
                self.chain_mut(target)?.insert(at + 1, copy);
            }
            SetEffectEnabled { target, effect, on } => self.effect_mut(target, effect)?.enabled = on,
            SetEffectMix { target, effect, mix } => self.effect_mut(target, effect)?.mix = clamp_finite(mix, 0.0, 1.0),
            SetEffectParam { target, effect, param, value } => self.effect_mut(target, effect)?.kind.set_param(&param, value)?,
            SetEffect { target, effect, kind } => {
                let e = self.effect_mut(target, effect)?;
                if e.kind.effect_type() != kind.effect_type() {
                    return Err(format!("effect {effect} is a {}, not a {}", e.kind.effect_type().label(), kind.effect_type().label()));
                }
                e.kind = kind;
                e.kind.sanitize();
            }
            SetChainBypass { target, on } => match target {
                Target::Strip(id) => self.strip_mut(id)?.effects_bypass = on,
                Target::Bus(id) => self.bus_mut(id)?.effects_bypass = on,
            },
            SetEffectKey { target, effect, key } => {
                if let Some(k) = key {
                    if !self.has_target(k) {
                        return Err("the key strip or bus doesn't exist".into());
                    }
                    if k == target {
                        return Err("an effect can't be keyed by its own strip or bus".into());
                    }
                }
                let e = self.effect_mut(target, effect)?;
                if key.is_some() && !e.kind.effect_type().takes_key() {
                    return Err(format!("a {} can't have a sidechain key", e.kind.effect_type().label()));
                }
                e.key = key;
            }
            // Presets: every check comes before any change (including ids),
            // so a refused command leaves the config exactly as it was.
            SaveEffectPreset { target, effect, name } => {
                let name = presets::clean_name(&name)?;
                let e = self.chain(target).ok_or("no such strip or bus")?.iter().find(|e| e.id == effect).cloned().ok_or_else(|| format!("no effect {effect}"))?;
                let p = PresetEffect { enabled: true, ..self.to_preset(&e) };
                let t = p.effect_type();
                match self.presets.effects.iter_mut().find(|x| x.name == name && x.effect.effect_type() == t) {
                    Some(existing) => existing.effect = p,
                    None => {
                        if self.presets.effects.len() >= MAX_PRESETS {
                            return Err(format!("at most {MAX_PRESETS} effect presets"));
                        }
                        let id = self.alloc_id();
                        self.presets.effects.push(EffectPreset { id, name, effect: p });
                    }
                }
            }
            SaveChainPreset { target, name } => {
                let name = presets::clean_name(&name)?;
                let chain = self.chain(target).ok_or("no such strip or bus")?;
                if chain.is_empty() {
                    return Err("the chain is empty".into());
                }
                let effects: Vec<PresetEffect> = chain.iter().map(|e| self.to_preset(e)).collect();
                match self.presets.chains.iter_mut().find(|x| x.name == name) {
                    Some(existing) => existing.effects = effects,
                    None => {
                        if self.presets.chains.len() >= MAX_PRESETS {
                            return Err(format!("at most {MAX_PRESETS} chain presets"));
                        }
                        let id = self.alloc_id();
                        self.presets.chains.push(ChainPreset { id, name, effects });
                    }
                }
            }
            RenamePreset { preset, name } => {
                let name = presets::clean_name(&name)?;
                let lib = &mut self.presets;
                if let Some(i) = lib.effects.iter().position(|p| p.id == preset) {
                    let t = lib.effects[i].effect.effect_type();
                    if lib.effects.iter().any(|p| p.id != preset && p.name == name && p.effect.effect_type() == t) {
                        return Err(format!("there's already a {} preset called \"{name}\"", t.label()));
                    }
                    lib.effects[i].name = name;
                } else if let Some(i) = lib.chains.iter().position(|p| p.id == preset) {
                    if lib.chains.iter().any(|p| p.id != preset && p.name == name) {
                        return Err(format!("there's already a chain preset called \"{name}\""));
                    }
                    lib.chains[i].name = name;
                } else {
                    return Err(format!("no preset {preset}"));
                }
            }
            DeletePreset { preset } => {
                let lib = &mut self.presets;
                let before = lib.effects.len() + lib.chains.len();
                lib.effects.retain(|p| p.id != preset);
                lib.chains.retain(|p| p.id != preset);
                if lib.effects.len() + lib.chains.len() == before {
                    return Err(format!("no preset {preset}"));
                }
            }
            LoadEffectPreset { target, effect, preset } => {
                let p = self.effect_preset(&preset)?;
                let key = self.resolve_key(&p.key, target);
                let e = self.effect_mut(target, effect)?;
                if e.kind.effect_type() != p.effect_type() {
                    return Err(format!("that preset is for a {}, not a {}", p.effect_type().label(), e.kind.effect_type().label()));
                }
                e.kind = p.kind;
                e.kind.sanitize();
                e.mix = p.mix.clamp(0.0, 1.0);
                if key.is_some() {
                    e.key = key;
                }
            }
            AddEffectFromPreset { target, preset, index } => {
                let p = self.effect_preset(&preset)?;
                if self.chain(target).ok_or("no such strip or bus")?.len() >= MAX_EFFECTS {
                    return Err(format!("at most {MAX_EFFECTS} effects per chain"));
                }
                let e = Effect { enabled: true, ..self.effect_from_preset(&p, target) };
                let chain = self.chain_mut(target)?;
                let at = index.unwrap_or(chain.len()).min(chain.len());
                chain.insert(at, e);
            }
            LoadChainPreset { target, preset } => {
                let effects = self.chain_preset(&preset)?;
                self.chain(target).ok_or("no such strip or bus")?;
                let new: Vec<Effect> = effects.iter().take(MAX_EFFECTS).map(|p| self.effect_from_preset(p, target)).collect();
                *self.chain_mut(target)? = new;
                match target {
                    Target::Strip(id) => self.strip_mut(id)?.effects_bypass = false,
                    Target::Bus(id) => self.bus_mut(id)?.effects_bypass = false,
                }
            }
            SetRecordTracks { tracks } => {
                if tracks.len() > MAX_TRACKS {
                    return Err(format!("at most {MAX_TRACKS} tracks"));
                }
                for (i, t) in tracks.iter().enumerate() {
                    if !self.has_target(*t) {
                        return Err("that strip or bus doesn't exist".into());
                    }
                    if tracks[..i].contains(t) {
                        return Err("a strip or bus can only be one track".into());
                    }
                }
                self.recording.tracks = tracks;
            }
            SetRecordFolder { folder } => {
                self.recording.folder = folder.map(|f| f.trim().to_string()).filter(|f| !f.is_empty());
            }
            SetRecordFormat { format } => self.recording.format = format,
            SetPluginFolders { folders } => {
                let mut clean: Vec<String> = Vec::new();
                for f in folders.iter().map(|f| f.trim()).filter(|f| !f.is_empty()) {
                    if !clean.iter().any(|c| c.eq_ignore_ascii_case(f)) {
                        clean.push(f.to_string());
                    }
                }
                if clean.len() > 16 {
                    return Err("at most 16 plugin folders".into());
                }
                self.plugin_folders = clean;
            }
            AddMacro { name } => {
                if self.macros.len() >= MAX_MACROS {
                    return Err(format!("at most {MAX_MACROS} macro buttons"));
                }
                let name = name.map(|n| n.trim().chars().take(32).collect::<String>()).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("Button {}", self.macros.len() + 1));
                let id = self.alloc_id();
                self.macros.push(MacroButton { id, name, color: String::new(), actions: Vec::new(), off_actions: Vec::new(), hotkey: None, hold: false, trigger: None });
            }
            SetMacro { button } => {
                button.check()?;
                let at = self.macros.iter().position(|m| m.id == button.id).ok_or_else(|| format!("no macro button {}", button.id))?;
                if let Some(h) = &button.hotkey {
                    if let Some(who) = self.hotkey_owner(h, Some(button.id), None) {
                        return Err(format!("{} is already the hotkey of {who}", h.label()));
                    }
                }
                self.macros[at] = MacroButton { name: button.name.trim().to_string(), ..button };
            }
            RemoveMacro { id } => {
                let before = self.macros.len();
                self.macros.retain(|m| m.id != id);
                if self.macros.len() == before {
                    return Err(format!("no macro button {id}"));
                }
            }
            SetVbanEnabled { on } => self.vban.enabled = on,
            SetFeature { feature, on } => self.features.set(feature, on),
            SetProfileName { profile, name } => {
                let name = self.profiles.check_name(&name, Some(profile))?;
                self.profile_mut(profile)?.name = name;
            }
            SetProfileAuto { profile, auto } => {
                let auto = auto.clean()?;
                self.profile_mut(profile)?.auto = auto;
            }
            SetProfileHotkey { profile, hotkey } => {
                if let Some(h) = &hotkey {
                    h.check()?;
                    if let Some(who) = self.hotkey_owner(h, None, Some(profile)) {
                        return Err(format!("{} is already the hotkey of {who}", h.label()));
                    }
                }
                self.profile_mut(profile)?.hotkey = hotkey;
            }
            AddVbanIncoming { name, from, port } => {
                if self.vban.incoming.len() >= MAX_STREAMS {
                    return Err(format!("at most {MAX_STREAMS} incoming streams"));
                }
                let name = check_name(&name)?;
                let from = check_address(&from)?.to_string();
                let port = port.unwrap_or(DEFAULT_PORT).max(1);
                if self.vban.incoming.iter().any(|s| s.name.eq_ignore_ascii_case(&name) && s.from == from && s.port == port) {
                    return Err(format!("\"{name}\" from {from} is already there"));
                }
                let id = self.alloc_id();
                self.vban.incoming.push(VbanIncoming { id, name, from, port });
            }
            AddVbanOutgoing { name, to, port, format } => {
                if self.vban.outgoing.len() >= MAX_STREAMS {
                    return Err(format!("at most {MAX_STREAMS} outgoing streams"));
                }
                let name = check_name(&name)?;
                let to = check_address(&to)?.to_string();
                let id = self.alloc_id();
                self.vban.outgoing.push(VbanOutgoing { id, name, to, port: port.unwrap_or(DEFAULT_PORT).max(1), format: format.unwrap_or_default() });
            }
            RemoveVbanStream { id } => {
                let before = self.vban.incoming.len() + self.vban.outgoing.len();
                self.vban.incoming.retain(|s| s.id != id);
                self.vban.outgoing.retain(|s| s.id != id);
                if self.vban.incoming.len() + self.vban.outgoing.len() == before {
                    return Err(format!("no VBAN stream {id}"));
                }
                for s in &mut self.strips {
                    if s.source == (StripSource::Vban { stream: id }) {
                        s.source = StripSource::None;
                    }
                }
                for b in &mut self.buses {
                    if b.output == (BusOutput::Vban { stream: id }) {
                        b.output = BusOutput::None;
                    }
                }
            }
            MoveMacro { id, to_index } => {
                let from = self.macros.iter().position(|m| m.id == id).ok_or_else(|| format!("no macro button {id}"))?;
                let m = self.macros.remove(from);
                let to = to_index.min(self.macros.len());
                self.macros.insert(to, m);
            }
            AddMidiMapping { mapping } => {
                mapping.check()?;
                let mapping = MidiMapping { device: mapping.device.trim().to_string(), ..mapping };
                if self.midi.len() >= MAX_MAPPINGS {
                    return Err(format!("at most {MAX_MAPPINGS} MIDI mappings"));
                }
                if self.midi.iter().any(|m| m.device == mapping.device && m.control == mapping.control) {
                    return Err(format!("{} on {} already does something: remove that first", mapping.control.label(), mapping.device));
                }
                let id = self.alloc_id();
                self.midi.push(MidiMapping { id, ..mapping });
            }
            SetMidiMapping { mapping } => {
                mapping.check()?;
                let mapping = MidiMapping { device: mapping.device.trim().to_string(), ..mapping };
                let at = self.midi.iter().position(|m| m.id == mapping.id).ok_or_else(|| format!("no MIDI mapping {}", mapping.id))?;
                if self.midi.iter().any(|m| m.id != mapping.id && m.device == mapping.device && m.control == mapping.control) {
                    return Err(format!("{} on {} already does something else", mapping.control.label(), mapping.device));
                }
                self.midi[at] = mapping;
            }
            SetApiAccess { path, name, access } => {
                let path = path.trim();
                if path.is_empty() || path.chars().count() > 1024 {
                    return Err("an app is known by its program file's path".into());
                }
                if let ApiAccess::Channels { targets } = &access {
                    if targets.is_empty() {
                        return Err("pick the channels this app may change".into());
                    }
                    for t in targets {
                        match t {
                            Target::Strip(id) => self.strip(*id).map(|_| ()).ok_or_else(|| format!("no strip {id}"))?,
                            Target::Bus(id) => self.bus(*id).map(|_| ()).ok_or_else(|| format!("no bus {id}"))?,
                        }
                    }
                }
                let name = name.map(|n| n.trim().chars().take(64).collect::<String>()).filter(|n| !n.is_empty());
                match self.api_apps.iter_mut().find(|a| same_path(&a.path, path)) {
                    Some(a) => {
                        a.access = access;
                        if let Some(n) = name {
                            a.name = n;
                        }
                    }
                    None => {
                        if self.api_apps.len() >= MAX_APPS {
                            return Err(format!("at most {MAX_APPS} apps; forget one first"));
                        }
                        self.api_apps.push(ApiApp { path: path.to_string(), name: name.unwrap_or_default(), access });
                    }
                }
            }
            ForgetApiApp { path } => {
                let before = self.api_apps.len();
                self.api_apps.retain(|a| !same_path(&a.path, path.trim()));
                if self.api_apps.len() == before {
                    return Err("that app isn't in the list".into());
                }
            }
            RemoveMidiMapping { id } => {
                let before = self.midi.len();
                self.midi.retain(|m| m.id != id);
                if self.midi.len() == before {
                    return Err(format!("no MIDI mapping {id}"));
                }
            }
            ImportPresets { presets: incoming } => {
                if incoming.is_empty() {
                    return Err("no presets to import".into());
                }
                let room = (MAX_PRESETS - self.presets.effects.len().min(MAX_PRESETS), MAX_PRESETS - self.presets.chains.len().min(MAX_PRESETS));
                if incoming.effects.len() > room.0 || incoming.chains.len() > room.1 {
                    return Err(format!("that would be more than {MAX_PRESETS} presets of a kind"));
                }
                for p in incoming.effects {
                    let mut effect = p.effect;
                    effect.sanitize();
                    let t = effect.effect_type();
                    let base = presets::clean_name(&p.name).unwrap_or_else(|_| "Imported".into());
                    let taken: Vec<&str> = self.presets.effects.iter().filter(|x| x.effect.effect_type() == t).map(|x| x.name.as_str()).collect();
                    let name = presets::unique_name(&base, &taken);
                    let id = self.alloc_id();
                    self.presets.effects.push(EffectPreset { id, name, effect });
                }
                for p in incoming.chains {
                    let mut effects = p.effects;
                    effects.truncate(MAX_EFFECTS);
                    for e in effects.iter_mut() {
                        e.sanitize();
                    }
                    if effects.is_empty() {
                        continue;
                    }
                    let base = presets::clean_name(&p.name).unwrap_or_else(|_| "Imported".into());
                    let taken: Vec<&str> = self.presets.chains.iter().map(|x| x.name.as_str()).collect();
                    let name = presets::unique_name(&base, &taken);
                    let id = self.alloc_id();
                    self.presets.chains.push(ChainPreset { id, name, effects });
                }
            }
            AddBus { name, output } => {
                if self.buses.len() >= MAX_BUSES {
                    return Err(format!("at most {MAX_BUSES} buses"));
                }
                if let Some(o) = &output {
                    self.check_output(o)?;
                }
                let id = self.alloc_id();
                let effects = self.default_chain(&[EffectType::Eq]);
                let n = self.buses.len();
                self.buses.push(BusConfig {
                    id,
                    name: name.unwrap_or_else(|| format!("A{}", n + 1)),
                    color: CHANNEL_COLORS[(n + 1) % CHANNEL_COLORS.len()].into(),
                    output: output.unwrap_or_default(),
                    effects,
                    ..Default::default()
                });
            }
            RemoveBus { bus } => {
                let before = self.buses.len();
                self.buses.retain(|b| b.id != bus);
                if self.buses.len() == before {
                    return Err(format!("no bus {bus}"));
                }
                for b in &mut self.buses {
                    b.sends.retain(|s| s.bus != bus);
                }
                for s in &mut self.strips {
                    s.routes.retain(|r| r.bus != bus);
                }
                self.clear_keys(Target::Bus(bus));
                self.recording.tracks.retain(|t| *t != Target::Bus(bus));
            }
            MoveBus { bus, to_index } => {
                let from = self.buses.iter().position(|b| b.id == bus).ok_or_else(|| format!("no bus {bus}"))?;
                let b = self.buses.remove(from);
                let to = to_index.min(self.buses.len());
                self.buses.insert(to, b);
            }
            SetBusName { bus, name } => self.bus_mut(bus)?.name = name.chars().take(64).collect(),
            SetBusColor { bus, color } => {
                if !valid_color(&color) {
                    return Err(format!("invalid color {color}"));
                }
                self.bus_mut(bus)?.color = color;
            }
            SetBusOutput { bus, output } => {
                self.check_output(&output)?;
                let layout = self.bus(bus).map(|b| b.layout).unwrap_or_default();
                self.check_layout(&output, layout)?;
                self.bus_mut(bus)?.output = output;
            }
            SetBusFader { bus, db } => self.bus_mut(bus)?.fader_db = clamp_finite(db, FADER_OFF_DB, FADER_MAX_DB),
            SetBusMute { bus, on } => self.bus_mut(bus)?.mute = on,
            SetBusLimiter { bus, on } => self.bus_mut(bus)?.limiter = on,
            SetBusExclusive { bus, on } => self.bus_mut(bus)?.exclusive = on,
            SetBusLayout { bus, layout } => {
                let b = self.bus(bus).ok_or_else(|| format!("no bus {bus}"))?;
                self.check_layout(&b.output, layout)?;
                self.bus_mut(bus)?.layout = layout;
            }
            SetRoutePosition { strip, bus, position } => {
                let s = self.strip_mut(strip)?;
                let r = s.routes.iter_mut().find(|r| r.bus == bus).ok_or_else(|| format!("strip {strip} isn't routed to bus {bus}"))?;
                r.position = position;
            }
            SetEngine { settings } => {
                self.engine = settings;
                self.sanitize();
            }
            SetRouteDelay { strip, bus, ms } => {
                let s = self.strip_mut(strip)?;
                let r = s.routes.iter_mut().find(|r| r.bus == bus).ok_or_else(|| format!("strip {strip} isn't routed to bus {bus}"))?;
                r.delay_ms = clamp_finite(ms, 0.0, MAX_ROUTE_DELAY_MS);
            }
            AddCable { name, model } => {
                if self.virtual_devices.cables.len() >= MAX_CABLES {
                    return Err(format!("at most {MAX_CABLES} virtual cables"));
                }
                let id = self.alloc_id();
                let n = self.virtual_devices.cables.len() + 1;
                let name = name.and_then(|n| clean_cable_name(&n)).unwrap_or_else(|| format!("Tidepool Cable {n}"));
                if self.virtual_devices.cables.iter().any(|c| c.name.eq_ignore_ascii_case(&name)) {
                    return Err(format!("a cable named {name} already exists"));
                }
                self.virtual_devices.cables.push(CableConfig { id, name, model: model.unwrap_or_default(), ..Default::default() });
            }
            RemoveCable { cable } => {
                let before = self.virtual_devices.cables.len();
                self.virtual_devices.cables.retain(|c| c.id != cable);
                if self.virtual_devices.cables.len() == before {
                    return Err(format!("no cable {cable}"));
                }
                for s in &mut self.strips {
                    if s.source.cable_id() == Some(cable) {
                        s.source = StripSource::None;
                    }
                }
                for b in &mut self.buses {
                    if b.output.cable_id() == Some(cable) {
                        b.output = BusOutput::None;
                    }
                }
            }
            SetCableName { cable, name } => {
                let name = clean_cable_name(&name).ok_or_else(|| "cable name can't be empty".to_string())?;
                if self.virtual_devices.cables.iter().any(|c| c.id != cable && c.name.eq_ignore_ascii_case(&name)) {
                    return Err(format!("a cable named {name} already exists"));
                }
                let c = self.cable_mut(cable)?;
                if c.name != name {
                    // Windows keeps a device's first name for as long as it
                    // knows the device, so a renamed cable becomes a new USB
                    // device (new serial) to show its new name.
                    c.name = name;
                    c.serial_rev += 1;
                }
            }
            SetCableModel { cable, model } => {
                let c = self.cable_mut(cable)?;
                c.model = model;
                if model == CableModel::Uac1 {
                    (c.rate, c.channels) = (48_000, 2);
                }
                self.fit_cable_channels();
            }
            SetCableFormat { cable, rate, channels } => {
                let c = self.cable_mut(cable)?;
                if c.model == CableModel::Uac1 && (rate, channels) != (48_000, 2) {
                    return Err("USB Audio 1.0 cables are 48 kHz stereo; switch the cable to USB Audio 2.0 for other formats".into());
                }
                if !CABLE_RATES.contains(&rate) {
                    return Err(format!("{rate} Hz isn't available: 44.1, 48, 88.2, 96, 176.4 or 192 kHz"));
                }
                if !CABLE_CHANNELS.contains(&channels) {
                    return Err(format!("a cable can't have {channels} channels: 2, 4, 6 or 8"));
                }
                // The serial and Windows name follow the format (see usb_serial).
                (c.rate, c.channels) = (rate, channels);
                self.fit_cable_channels();
            }
            SetCableTap { cable, tap } => self.cable_mut(cable)?.tap = tap,
            SetCableEnabled { cable, on } => self.cable_mut(cable)?.enabled = on,
            SetPreserveDefaults { on } => self.virtual_devices.preserve_defaults = on,
            SetDefaultsPermission { permission } => self.virtual_devices.defaults_permission = permission,
            SetAppDevicesPermission { permission } => self.virtual_devices.app_devices_permission = permission,
            SetUsbipReceive { mode } => self.virtual_devices.usbip_receive = mode,
            SetRouteOptions { strip, bus, pre_fader, channels } => {
                let s = self.strip_mut(strip)?;
                let r = s.routes.iter_mut().find(|r| r.bus == bus).ok_or_else(|| format!("strip {strip} isn't routed to bus {bus}"))?;
                if let Some(p) = pre_fader {
                    r.pre_fader = p;
                }
                if let Some(c) = channels {
                    r.channels = c;
                }
            }
            SetBusSend { from, to, on, level_db } => {
                if from == to {
                    return Err("a bus can't feed itself".into());
                }
                if self.bus(to).is_none() {
                    return Err(format!("no bus {to}"));
                }
                let b = self.bus_mut(from)?;
                let level = level_db.map(|l| clamp_finite(l, FADER_OFF_DB, FADER_MAX_DB));
                match (b.sends.iter_mut().find(|s| s.bus == to), on) {
                    (Some(s), true) => {
                        if let Some(l) = level {
                            s.level_db = l;
                        }
                    }
                    (Some(_), false) => b.sends.retain(|s| s.bus != to),
                    (None, true) => b.sends.push(BusSend { bus: to, level_db: level.unwrap_or(0.0) }),
                    (None, false) => {}
                }
            }
            SetMixMinus { bus, mix_minus } => {
                let strips: Vec<StripId> = self.strips.iter().map(|s| s.id).collect();
                self.bus_mut(bus)?.mix_minus = mix_minus.map(|mut m| {
                    m.exclude.retain(|id| strips.contains(id));
                    m.exclude.sort_unstable();
                    m.exclude.dedup();
                    m
                });
            }
            SetBusDelay { bus, ms } => self.bus_mut(bus)?.delay_ms = clamp_finite(ms, 0.0, MAX_BUS_DELAY_MS),
            SetBusMono { bus, on } => self.bus_mut(bus)?.mono = on,
            SetBusAlign { bus, on } => self.bus_mut(bus)?.align_inputs = on,
        }
        Ok(())
    }
}

impl MixerConfig {
    /// Refuse sources Tidepool can't use (see `check_source`), and cable
    /// channels the cable doesn't have.
    fn check_source(&self, source: &StripSource) -> Result<(), String> {
        check_source(source)?;
        if let StripSource::Vban { stream } = source {
            if !self.vban.incoming.iter().any(|s| s.id == *stream) {
                return Err(format!("no incoming VBAN stream {stream}"));
            }
        }
        if let StripSource::Cable { cable, channels } = source {
            if let Some(c) = self.virtual_devices.cable(*cable) {
                if !c.has_channels(*channels) {
                    return Err(format!("{} has {} channels", c.name, c.channels));
                }
            }
        }
        Ok(())
    }

    /// A surround bus into a cable needs the cable to have its channels.
    fn check_layout(&self, output: &BusOutput, layout: BusLayout) -> Result<(), String> {
        if let BusOutput::Cable { cable, first_channel } = output {
            if let Some(c) = self.virtual_devices.cable(*cable) {
                if *first_channel as usize + layout.channels() > c.channels as usize {
                    return Err(format!("{} has {} channels: a {} output needs {} from channel {}", c.name, c.channels, layout.label(), layout.channels(), first_channel + 1));
                }
            }
        }
        Ok(())
    }

    /// Refuse a cable channel pair the cable doesn't have.
    fn check_output(&self, output: &BusOutput) -> Result<(), String> {
        if let BusOutput::Vban { stream } = output {
            if !self.vban.outgoing.iter().any(|s| s.id == *stream) {
                return Err(format!("no outgoing VBAN stream {stream}"));
            }
        }
        match output {
            BusOutput::Device { channels: OutputChannels::Map { left: 0, right: 0 }, .. } => return Err("pick at least one channel".into()),
            BusOutput::Device { channels: OutputChannels::Pair { first }, .. } if *first > 30 => return Err("a device has at most 32 channels".into()),
            _ => {}
        }
        if let BusOutput::Cable { cable, first_channel } = output {
            if let Some(c) = self.virtual_devices.cable(*cable) {
                if !c.has_pair(*first_channel) {
                    return Err(format!("{} has {} channels", c.name, c.channels));
                }
            }
        }
        Ok(())
    }

    /// Effect chains: configs from before chains become chains (gate, EQ,
    /// compressor on strips; EQ on buses, with their settings), effect ids
    /// are unique, chains hold at most MAX_EFFECTS, parameters in range.
    fn sanitize_effects(&mut self) {
        for i in 0..self.strips.len() {
            let s = &mut self.strips[i];
            let (g, e, c) = (s.legacy_gate.take(), s.legacy_eq.take(), s.legacy_comp.take());
            if s.effects.is_empty() && (g.is_some() || e.is_some() || c.is_some()) {
                let (g, e, c) = (g.unwrap_or_default(), sanitize_eq(e.unwrap_or_default()), c.unwrap_or_default());
                let ids = [self.alloc_id(), self.alloc_id(), self.alloc_id()];
                self.strips[i].effects = vec![
                    Effect { enabled: g.enabled, ..Effect::new(ids[0], EffectKind::Gate(g.params)) },
                    Effect { enabled: e.enabled, ..Effect::new(ids[1], EffectKind::Eq { bands: e.bands }) },
                    Effect { enabled: c.enabled, ..Effect::new(ids[2], EffectKind::Compressor(c.params)) },
                ];
            }
        }
        for i in 0..self.buses.len() {
            if let Some(e) = self.buses[i].legacy_eq.take() {
                if self.buses[i].effects.is_empty() {
                    let e = sanitize_eq(e);
                    let id = self.alloc_id();
                    self.buses[i].effects = vec![Effect { enabled: e.enabled, ..Effect::new(id, EffectKind::Eq { bands: e.bands }) }];
                }
            }
        }
        let mut seen = std::collections::HashSet::new();
        let mut next = self.next_id;
        let chains = self.strips.iter_mut().map(|s| &mut s.effects).chain(self.buses.iter_mut().map(|b| &mut b.effects));
        for chain in chains {
            chain.truncate(MAX_EFFECTS);
            for e in chain.iter_mut() {
                if !seen.insert(e.id) {
                    e.id = next;
                    next += 1;
                }
                e.mix = clamp_finite(e.mix, 0.0, 1.0);
                e.kind.sanitize();
            }
        }
        self.next_id = next;
        // Keys must point at another strip or bus that exists.
        let targets: std::collections::HashSet<Target> =
            self.strips.iter().map(|s| Target::Strip(s.id)).chain(self.buses.iter().map(|b| Target::Bus(b.id))).collect();
        let owners = self.strips.iter_mut().map(|s| (Target::Strip(s.id), &mut s.effects)).chain(self.buses.iter_mut().map(|b| (Target::Bus(b.id), &mut b.effects)));
        for (owner, chain) in owners {
            for e in chain.iter_mut() {
                if e.key.is_some_and(|k| k == owner || !targets.contains(&k) || !e.kind.effect_type().takes_key()) {
                    e.key = None;
                }
            }
        }
    }

    fn has_target(&self, t: Target) -> bool {
        match t {
            Target::Strip(id) => self.strip(id).is_some(),
            Target::Bus(id) => self.bus(id).is_some(),
        }
    }

    // ---------------- Presets ----------------

    /// An effect as preset data: its key by name.
    fn to_preset(&self, e: &Effect) -> PresetEffect {
        let key = e.key.and_then(|k| match k {
            Target::Strip(id) => self.strip(id).map(|s| KeyName::Strip(s.name.clone())),
            Target::Bus(id) => self.bus(id).map(|b| KeyName::Bus(b.name.clone())),
        });
        PresetEffect { enabled: e.enabled, mix: e.mix, key, kind: e.kind.clone() }
    }

    /// The strip or bus a preset's key names, other than `own`.
    fn resolve_key(&self, key: &Option<KeyName>, own: Target) -> Option<Target> {
        match key.as_ref()? {
            KeyName::Strip(n) => self.strips.iter().map(|s| (Target::Strip(s.id), &s.name)).find(|(t, name)| *name == n && *t != own).map(|(t, _)| t),
            KeyName::Bus(n) => self.buses.iter().map(|b| (Target::Bus(b.id), &b.name)).find(|(t, name)| *name == n && *t != own).map(|(t, _)| t),
        }
    }

    fn effect_preset(&self, r: &PresetRef) -> Result<PresetEffect, String> {
        match r {
            PresetRef::Factory(k) => presets::factory_effect(k).map(|p| p.effect).ok_or_else(|| format!("no factory preset \"{k}\"")),
            PresetRef::User(id) => self.presets.effects.iter().find(|p| p.id == *id).map(|p| p.effect.clone()).ok_or_else(|| format!("no effect preset {id}")),
        }
    }

    fn chain_preset(&self, r: &PresetRef) -> Result<Vec<PresetEffect>, String> {
        match r {
            PresetRef::Factory(k) => presets::factory_chain(k).map(|p| p.effects).ok_or_else(|| format!("no factory chain \"{k}\"")),
            PresetRef::User(id) => self.presets.chains.iter().find(|p| p.id == *id).map(|p| p.effects.clone()).ok_or_else(|| format!("no chain preset {id}")),
        }
    }

    /// A new effect (new id) from preset data, for strip or bus `own`.
    fn effect_from_preset(&mut self, p: &PresetEffect, own: Target) -> Effect {
        let key = if p.effect_type().takes_key() { self.resolve_key(&p.key, own) } else { None };
        let mut kind = p.kind.clone();
        kind.sanitize();
        Effect { id: self.alloc_id(), enabled: p.enabled, mix: p.mix.clamp(0.0, 1.0), key, kind }
    }

    /// Presets from disk: in range, named, unique ids, at most MAX_PRESETS.
    fn sanitize_presets(&mut self) {
        let mut taken: std::collections::HashSet<u32> = self
            .strips
            .iter()
            .map(|s| s.id)
            .chain(self.buses.iter().map(|b| b.id))
            .chain(self.virtual_devices.cables.iter().map(|c| c.id))
            .chain(self.strips.iter().flat_map(|s| s.effects.iter().map(|e| e.id)))
            .chain(self.buses.iter().flat_map(|b| b.effects.iter().map(|e| e.id)))
            .collect();
        let mut next = self.next_id;
        let mut fresh = |id: &mut u32| {
            if !taken.insert(*id) {
                *id = next;
                taken.insert(next);
                next += 1;
            }
        };
        self.presets.effects.truncate(MAX_PRESETS);
        for p in self.presets.effects.iter_mut() {
            fresh(&mut p.id);
            p.name = presets::clean_name(&p.name).unwrap_or_else(|_| "Preset".into());
            p.effect.sanitize();
        }
        self.presets.chains.truncate(MAX_PRESETS);
        self.presets.chains.retain(|c| !c.effects.is_empty());
        for p in self.presets.chains.iter_mut() {
            fresh(&mut p.id);
            p.name = presets::clean_name(&p.name).unwrap_or_else(|_| "Chain".into());
            p.effects.truncate(MAX_EFFECTS);
            for e in p.effects.iter_mut() {
                e.sanitize();
            }
        }
        self.next_id = next;
    }

    /// A strip or bus was removed: effects keyed by it lose their key.
    fn clear_keys(&mut self, gone: Target) {
        let chains = self.strips.iter_mut().map(|s| &mut s.effects).chain(self.buses.iter_mut().map(|b| &mut b.effects));
        for chain in chains {
            for e in chain.iter_mut().filter(|e| e.key == Some(gone)) {
                e.key = None;
            }
        }
    }

    /// Every sidechain key in use: (keyed strip or bus, key source).
    pub fn sidechain_keys(&self) -> Vec<(Target, Target)> {
        let owners = self.strips.iter().map(|s| (Target::Strip(s.id), &s.effects)).chain(self.buses.iter().map(|b| (Target::Bus(b.id), &b.effects)));
        owners.flat_map(|(owner, chain)| chain.iter().filter_map(move |e| e.key.map(|k| (owner, k)))).collect()
    }

    /// Strip processing order so that strips used as keys by other strips
    /// come first (their key is then ready in the same block). Indexes into
    /// `strips`; otherwise display order. Key cycles are broken in display
    /// order (one of them follows its key a block late).
    pub fn strip_key_order(&self) -> Vec<usize> {
        let n = self.strips.len();
        let index = |id: StripId| self.strips.iter().position(|s| s.id == id);
        // needs[i]: strips whose key strip i must wait for.
        let mut needs: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (owner, key) in self.sidechain_keys() {
            if let (Target::Strip(o), Target::Strip(k)) = (owner, key) {
                if let (Some(o), Some(k)) = (index(o), index(k)) {
                    needs[o].push(k);
                }
            }
        }
        let mut order = Vec::with_capacity(n);
        let mut state = vec![0u8; n]; // 0 new, 1 visiting, 2 done
        fn visit(i: usize, needs: &[Vec<usize>], state: &mut [u8], order: &mut Vec<usize>) {
            if state[i] != 0 {
                return; // done, or a cycle: break it here
            }
            state[i] = 1;
            for &k in &needs[i] {
                visit(k, needs, state, order);
            }
            state[i] = 2;
            order.push(i);
        }
        for i in 0..n {
            visit(i, &needs, &mut state, &mut order);
        }
        order
    }

    /// After a cable lost channels: strips and buses using channels it no
    /// longer has fall back to channels 1-2.
    fn fit_cable_channels(&mut self) {
        let cables = self.virtual_devices.cables.clone();
        let find = |id: CableId| cables.iter().find(|c| c.id == id);
        for s in &mut self.strips {
            if let StripSource::Cable { cable, channels } = &mut s.source {
                if find(*cable).is_some_and(|c| !c.has_channels(*channels)) {
                    *channels = InputChannels::Auto;
                }
            }
        }
        for b in &mut self.buses {
            if let BusOutput::Cable { cable, first_channel } = &mut b.output {
                if find(*cable).is_some_and(|c| !c.has_pair(*first_channel)) {
                    *first_channel = 0;
                }
            }
        }
    }
}

/// Sources Tidepool refuses: capturing its own processes would loop its
/// output back into itself.
fn check_source(source: &StripSource) -> Result<(), String> {
    if let StripSource::Input { channels: InputChannels::Mix { left, right }, .. } | StripSource::Cable { channels: InputChannels::Mix { left, right }, .. } = source {
        if left | right == 0 {
            return Err("pick at least one channel".into());
        }
    }
    if let StripSource::App { process } = source {
        let p = process.trim().to_ascii_lowercase();
        let p = p.strip_suffix(".exe").unwrap_or(&p);
        if p.is_empty() {
            return Err("an app strip needs a process name".into());
        }
        if p == "tidepool" || p == "tidepool-engine" {
            return Err("Tidepool can't capture itself (that would loop its output back in)".into());
        }
    }
    Ok(())
}
/// Cable names become USB product strings and Windows endpoint names
/// ("Speakers (name)"), and Tidepool finds a cable's endpoints by them, so
/// parentheses and control characters are removed. At most 31 characters.
pub fn clean_cable_name(name: &str) -> Option<String> {
    let s: String = name.chars().filter(|c| !c.is_control() && *c != '(' && *c != ')').take(31).collect();
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_layout_routes_nothing() {
        let c = MixerConfig::default_layout();
        assert_eq!(c.strips.len(), 2);
        assert_eq!(c.buses.len(), 2);
        assert!(c.strips.iter().all(|s| s.routes.is_empty()));
    }

    #[test]
    fn same_commands_give_same_state() {
        let mut a = MixerConfig::default_layout();
        let mut b = a.clone();
        let (s, bus) = (a.strips[0].id, a.buses[0].id);
        let cmds = [
            Command::AddStrip { name: None, source: None },
            Command::SetFader { strip: s, db: -6.0 },
            Command::SetRoute { strip: s, bus, on: true, level_db: Some(-3.0) },
            Command::AddEffect { target: Target::Strip(s), effect_type: EffectType::Compressor, index: Some(0) },
        ];
        for c in &cmds {
            a.apply(c).unwrap();
            b.apply(c).unwrap();
        }
        assert_eq!(a, b);
    }

    #[test]
    fn values_are_clamped() {
        let mut c = MixerConfig::default_layout();
        let s = c.strips[0].id;
        c.apply(&Command::SetFader { strip: s, db: 99.0 }).unwrap();
        c.apply(&Command::SetGain { strip: s, db: f32::NAN }).unwrap();
        assert_eq!(c.strip(s).unwrap().fader_db, FADER_MAX_DB);
        assert!(c.strip(s).unwrap().gain_db.is_finite());
    }

    #[test]
    fn removing_bus_removes_routes() {
        let mut c = MixerConfig::default_layout();
        let (s, b) = (c.strips[0].id, c.buses[0].id);
        c.apply(&Command::SetRoute { strip: s, bus: b, on: true, level_db: None }).unwrap();
        c.apply(&Command::RemoveBus { bus: b }).unwrap();
        assert!(c.strip(s).unwrap().routes.is_empty());
    }

    #[test]
    fn move_bus_reorders_and_clamps() {
        let mut c = MixerConfig::default_layout();
        let (a, b) = (c.buses[0].id, c.buses[1].id);
        c.apply(&Command::MoveBus { bus: b, to_index: 0 }).unwrap();
        assert_eq!(c.buses.iter().map(|x| x.id).collect::<Vec<_>>(), vec![b, a]);
        c.apply(&Command::MoveBus { bus: b, to_index: 99 }).unwrap();
        assert_eq!(c.buses.last().unwrap().id, b);
        assert!(Command::MoveBus { bus: b, to_index: 0 }.changes_streams(), "the first device bus is the clock");
    }

    #[test]
    fn effect_chains() {
        let mut c = MixerConfig::default_layout();
        let s = c.strips[0].id;
        let t = Target::Strip(s);
        let types = |c: &MixerConfig| c.strip(s).unwrap().effects.iter().map(|e| e.kind.effect_type()).collect::<Vec<_>>();
        // New strips: gate, EQ, compressor, all off.
        assert_eq!(types(&c), [EffectType::Gate, EffectType::Eq, EffectType::Compressor]);
        assert!(c.strip(s).unwrap().effects.iter().all(|e| !e.enabled));
        assert_eq!(c.buses[0].effects.len(), 1);
        // Add a second compressor at the front, move it to the end, duplicate it.
        c.apply(&Command::AddEffect { target: t, effect_type: EffectType::Compressor, index: Some(0) }).unwrap();
        let added = c.strip(s).unwrap().effects[0].id;
        assert!(c.strip(s).unwrap().effects[0].enabled, "added effects start on");
        c.apply(&Command::MoveEffect { target: t, effect: added, to_index: 99 }).unwrap();
        assert_eq!(c.strip(s).unwrap().effects.last().unwrap().id, added);
        c.apply(&Command::SetEffectParam { target: t, effect: added, param: "ratio".into(), value: 8.0 }).unwrap();
        c.apply(&Command::DuplicateEffect { target: t, effect: added }).unwrap();
        let chain = &c.strip(s).unwrap().effects;
        assert_eq!(chain.len(), 5);
        assert_ne!(chain[4].id, added, "the copy has its own id");
        assert_eq!(chain[4].kind, chain[3].kind, "and the same parameters");
        // Mix, enable, bypass, wrong-type replace, unknown parameter.
        c.apply(&Command::SetEffectMix { target: t, effect: added, mix: 7.0 }).unwrap();
        c.apply(&Command::SetEffectEnabled { target: t, effect: added, on: false }).unwrap();
        let e = c.strip(s).unwrap().effects.iter().find(|e| e.id == added).unwrap();
        assert_eq!((e.mix, e.enabled), (1.0, false));
        c.apply(&Command::SetChainBypass { target: t, on: true }).unwrap();
        assert!(c.strip(s).unwrap().effects_bypass);
        assert!(c.apply(&Command::SetEffect { target: t, effect: added, kind: EffectType::Gate.default_kind() }).is_err());
        assert!(c.apply(&Command::SetEffectParam { target: t, effect: added, param: "nope".into(), value: 1.0 }).is_err());
        c.apply(&Command::RemoveEffect { target: t, effect: added }).unwrap();
        assert_eq!(c.strip(s).unwrap().effects.len(), 4);
        // The old commands edit the first effect of their type.
        let gate = GateConfig { enabled: true, params: NoiseGateParams { threshold_db: -30.0, ..Default::default() } };
        c.apply(&Command::SetGate { strip: s, gate }).unwrap();
        let g = c.strip(s).unwrap().effect(EffectType::Gate).unwrap();
        assert!(g.enabled && matches!(g.kind, EffectKind::Gate(p) if p.threshold_db == -30.0));
        c.apply(&Command::SetEqEnabled { target: t, on: true }).unwrap();
        assert!(c.strip(s).unwrap().effect(EffectType::Eq).unwrap().enabled);
        // ...and add one when the chain has none.
        let eq_id = c.strip(s).unwrap().effect(EffectType::Eq).unwrap().id;
        c.apply(&Command::RemoveEffect { target: t, effect: eq_id }).unwrap();
        c.apply(&Command::SetEqBand { target: t, index: 0, band: EqBand { enabled: true, gain_db: 3.0, ..Default::default() } }).unwrap();
        assert!(c.strip(s).unwrap().effect(EffectType::Eq).is_some());
        // At most MAX_EFFECTS.
        while c.strip(s).unwrap().effects.len() < MAX_EFFECTS {
            c.apply(&Command::AddEffect { target: t, effect_type: EffectType::Eq, index: None }).unwrap();
        }
        assert!(c.apply(&Command::AddEffect { target: t, effect_type: EffectType::Eq, index: None }).is_err());
        // Effect edits never reopen streams.
        assert!(!Command::AddEffect { target: t, effect_type: EffectType::Eq, index: None }.changes_streams());
        assert!(!Command::SetEffectParam { target: t, effect: 1, param: "q".into(), value: 1.0 }.changes_streams());
    }

    /// Migrate a real config file (path in TIDEPOOL_TEST_CONFIG) and check
    /// every old gate / EQ / compressor survives as a chain entry. Run on a
    /// copy before an engine with effect chains first loads a config.
    #[test]
    #[ignore]
    fn migrates_a_real_config() {
        let path = std::env::var("TIDEPOOL_TEST_CONFIG").expect("TIDEPOOL_TEST_CONFIG");
        let text = std::fs::read_to_string(&path).unwrap();
        let raw: serde_json::Value = serde_json::from_str(&text).unwrap();
        let mut c: MixerConfig = serde_json::from_str(&text).unwrap();
        c.sanitize();
        for (s, r) in c.strips.iter().zip(raw["strips"].as_array().unwrap()) {
            let g = &r["gate"];
            let gate = s.gate_view();
            assert_eq!(gate.enabled, g["enabled"].as_bool().unwrap_or(false), "{} gate on", s.name);
            assert_eq!(gate.params.threshold_db, g["threshold_db"].as_f64().unwrap_or(-45.0) as f32, "{} gate threshold", s.name);
            let e = &r["eq"];
            let eq = s.eq_view();
            assert_eq!(eq.enabled, e["enabled"].as_bool().unwrap_or(false), "{} EQ on", s.name);
            assert_eq!(eq.bands.len(), e["bands"].as_array().map(|b| b.len()).unwrap_or(5), "{} EQ bands", s.name);
            for (b, rb) in eq.bands.iter().zip(e["bands"].as_array().into_iter().flatten()) {
                assert_eq!(b.freq, rb["freq"].as_f64().unwrap() as f32, "{} band freq", s.name);
                assert_eq!(b.gain_db, rb["gain_db"].as_f64().unwrap() as f32, "{} band gain", s.name);
            }
            let k = &r["comp"];
            let comp = s.comp_view();
            assert_eq!(comp.enabled, k["enabled"].as_bool().unwrap_or(false), "{} comp on", s.name);
            assert_eq!(comp.params.ratio, k["ratio"].as_f64().unwrap_or(3.0) as f32, "{} comp ratio", s.name);
            eprintln!("{}: {} effects ({})", s.name, s.effects.len(), s.effects.iter().map(|e| format!("{}{}", e.kind.effect_type().label(), if e.enabled { " on" } else { "" })).collect::<Vec<_>>().join(", "));
        }
        for (b, r) in c.buses.iter().zip(raw["buses"].as_array().unwrap()) {
            assert_eq!(b.eq_view().enabled, r["eq"]["enabled"].as_bool().unwrap_or(false), "{} EQ on", b.name);
            eprintln!("{}: {} effects", b.name, b.effects.len());
        }
        // Everything else is untouched.
        let mut before: serde_json::Value = raw.clone();
        let mut after: serde_json::Value = serde_json::to_value(&c).unwrap();
        for v in [&mut before, &mut after] {
            for s in v["strips"].as_array_mut().unwrap() {
                let o = s.as_object_mut().unwrap();
                for k in ["gate", "eq", "comp", "effects"] {
                    o.remove(k);
                }
            }
            for b in v["buses"].as_array_mut().unwrap() {
                let o = b.as_object_mut().unwrap();
                o.remove("eq");
                o.remove("effects");
            }
            v.as_object_mut().unwrap().remove("next_id");
        }
        assert_eq!(before["strips"], after["strips"], "strips otherwise unchanged");
        assert_eq!(before["buses"], after["buses"], "buses otherwise unchanged");
        assert_eq!(before["virtual_devices"], after["virtual_devices"]);
        assert_eq!(before["engine"], after["engine"]);
    }

    #[test]
    fn presets() {
        use crate::presets::{factory_chain, PresetFile, PresetRef};
        let mut c = MixerConfig::default_layout();
        let (mic, music) = (c.strips[0].id, c.strips[1].id);
        c.apply(&Command::SetStripName { strip: music, name: "Music".into() }).unwrap();
        let (tm, tu) = (Target::Strip(mic), Target::Strip(music));
        let comp = c.strip(mic).unwrap().effects[2].id;
        // Save an effect preset, change the effect, load the preset back.
        c.apply(&Command::SetEffectParam { target: tm, effect: comp, param: "ratio".into(), value: 5.0 }).unwrap();
        c.apply(&Command::SaveEffectPreset { target: tm, effect: comp, name: "  Five  ".into() }).unwrap();
        let p = c.presets.effects[0].clone();
        assert_eq!(p.name, "Five");
        c.apply(&Command::SetEffectParam { target: tm, effect: comp, param: "ratio".into(), value: 2.0 }).unwrap();
        c.apply(&Command::LoadEffectPreset { target: tm, effect: comp, preset: PresetRef::User(p.id) }).unwrap();
        let ratio = |c: &MixerConfig| c.strip(mic).unwrap().effects[2].kind.params().into_iter().find(|(i, _)| i.key == "ratio").unwrap().1;
        assert_eq!(ratio(&c), 5.0);
        assert!(!c.strip(mic).unwrap().effects[2].enabled, "loading keeps the effect off, as it was");
        // Saving under the same name updates it (no duplicate).
        c.apply(&Command::SaveEffectPreset { target: tm, effect: comp, name: "Five".into() }).unwrap();
        assert_eq!(c.presets.effects.len(), 1);
        // Refused commands change nothing, not even the id counter.
        let gate = c.strip(mic).unwrap().effects[0].id;
        let before = c.clone();
        assert!(c.apply(&Command::LoadEffectPreset { target: tm, effect: gate, preset: PresetRef::User(p.id) }).unwrap_err().contains("for a Compressor"));
        assert!(c.apply(&Command::AddEffectFromPreset { target: tm, preset: PresetRef::Factory("nope".into()), index: None }).is_err());
        assert!(c.apply(&Command::SaveEffectPreset { target: tm, effect: comp, name: "   ".into() }).is_err());
        assert!(c.apply(&Command::LoadChainPreset { target: Target::Strip(999), preset: PresetRef::Factory("voice-clean".into()) }).is_err());
        assert!(c.apply(&Command::DeletePreset { preset: 999 }).is_err());
        assert!(c.apply(&Command::ImportPresets { presets: PresetLibrary::default() }).is_err());
        assert_eq!(c, before);
        // A factory chain replaces the chain, with new ids, bypass off.
        c.apply(&Command::SetChainBypass { target: tm, on: true }).unwrap();
        c.apply(&Command::LoadChainPreset { target: tm, preset: PresetRef::Factory("voice-clean".into()) }).unwrap();
        let s = c.strip(mic).unwrap();
        let types: Vec<EffectType> = s.effects.iter().map(|e| e.kind.effect_type()).collect();
        assert_eq!(types, [EffectType::Filter, EffectType::Denoise, EffectType::Compressor, EffectType::DeEsser, EffectType::Limiter]);
        assert!(!s.effects_bypass && s.effects.iter().all(|e| e.enabled && e.id != comp));
        // The ducking chain finds its key by name ("Microphone"), not itself.
        c.apply(&Command::LoadChainPreset { target: tu, preset: PresetRef::Factory("duck-under-mic".into()) }).unwrap();
        assert_eq!(c.strip(music).unwrap().effects[0].key, Some(tm));
        c.apply(&Command::LoadChainPreset { target: tm, preset: PresetRef::Factory("duck-under-mic".into()) }).unwrap();
        assert_eq!(c.strip(mic).unwrap().effects[0].key, None, "a strip isn't keyed by itself");
        // Save that chain: the key goes in by name; it loads into a fresh mix.
        c.apply(&Command::SaveChainPreset { target: tu, name: "Ducked".into() }).unwrap();
        let chain = c.presets.chains[0].clone();
        assert_eq!(chain.effects[0].key, Some(crate::presets::KeyName::Strip("Microphone".into())));
        // Rename (clashes refused), add one effect from a preset, delete.
        c.apply(&Command::SaveChainPreset { target: tu, name: "Other".into() }).unwrap();
        assert!(c.apply(&Command::RenamePreset { preset: chain.id, name: "Other".into() }).is_err());
        c.apply(&Command::RenamePreset { preset: chain.id, name: "Under mic".into() }).unwrap();
        c.apply(&Command::AddEffectFromPreset { target: tu, preset: PresetRef::Factory("reverb-hall".into()), index: Some(0) }).unwrap();
        let first = &c.strip(music).unwrap().effects[0];
        assert!(first.kind.effect_type() == EffectType::Reverb && first.enabled && (first.mix - 0.3).abs() < 1e-6);
        // Export and import into another mix: names that clash get " (2)",
        // keys resolve against that mix.
        let file = PresetFile::new(c.presets.clone()).to_json();
        let mut other = MixerConfig::default_layout();
        other.apply(&Command::ImportPresets { presets: PresetFile::from_json(&file).unwrap().library }).unwrap();
        other.apply(&Command::ImportPresets { presets: PresetFile::from_json(&file).unwrap().library }).unwrap();
        let names: Vec<&str> = other.presets.chains.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Under mic", "Other", "Under mic (2)", "Other (2)"]);
        let o2 = other.strips[1].id;
        let id = other.presets.chains[0].id;
        other.apply(&Command::LoadChainPreset { target: Target::Strip(o2), preset: PresetRef::User(id) }).unwrap();
        assert_eq!(other.strip(o2).unwrap().effects[0].key, Some(Target::Strip(other.strips[0].id)), "the other mix's Microphone");
        c.apply(&Command::DeletePreset { preset: chain.id }).unwrap();
        assert_eq!(c.presets.chains.len(), 1);
        assert!(!Command::LoadChainPreset { target: tm, preset: PresetRef::Factory("x".into()) }.changes_streams());
        // A hand-edited config: values clamped, ids made unique, empty names named.
        let mut json = serde_json::to_value(&c).unwrap();
        json["presets"]["effects"][0]["ratio"] = serde_json::json!(500.0);
        json["presets"]["effects"][0]["name"] = serde_json::json!("");
        json["presets"]["effects"][0]["id"] = serde_json::json!(mic);
        let mut loaded: MixerConfig = serde_json::from_value(json).unwrap();
        loaded.sanitize();
        let p = &loaded.presets.effects[0];
        assert_eq!(p.name, "Preset");
        assert_ne!(p.id, mic, "id no longer clashes with a strip");
        assert!(p.effect.kind.params().into_iter().any(|(i, v)| i.key == "ratio" && v == 20.0));
        // Older configs have no presets.
        assert!(factory_chain("voice-clean").is_some());
        let old: MixerConfig = serde_json::from_str(r#"{"version":1,"strips":[],"buses":[],"next_id":1}"#).unwrap();
        assert!(old.presets.is_empty());
    }

    #[test]
    fn sidechain_keys() {
        let mut c = MixerConfig::default_layout();
        let (mic, music) = (c.strips[0].id, c.strips[1].id);
        let bus = c.buses[0].id;
        let t = Target::Strip(music);
        c.apply(&Command::AddEffect { target: t, effect_type: EffectType::Ducker, index: None }).unwrap();
        let duck = c.strip(music).unwrap().effects.last().unwrap().id;
        let gate = c.strip(music).unwrap().effects[0].id;
        // Valid keys: another strip or a bus. Refused: itself, a missing
        // strip, an effect type without a key input.
        c.apply(&Command::SetEffectKey { target: t, effect: duck, key: Some(Target::Bus(bus)) }).unwrap();
        c.apply(&Command::SetEffectKey { target: t, effect: duck, key: Some(Target::Strip(mic)) }).unwrap();
        assert!(c.apply(&Command::SetEffectKey { target: t, effect: duck, key: Some(t) }).is_err());
        assert!(c.apply(&Command::SetEffectKey { target: t, effect: duck, key: Some(Target::Strip(999)) }).is_err());
        assert!(c.apply(&Command::SetEffectKey { target: t, effect: gate, key: Some(Target::Strip(mic)) }).is_err());
        assert!(!Command::SetEffectKey { target: t, effect: duck, key: None }.changes_streams());
        assert_eq!(c.sidechain_keys(), vec![(t, Target::Strip(mic))]);
        // Wire format, and a duplicate keeps the key.
        let e = c.strip(music).unwrap().effects.last().unwrap().clone();
        let s = serde_json::to_string(&e).unwrap();
        assert!(s.contains(r#""key":{"kind":"strip","id":"#) && s.contains(r#""type":"ducker""#), "{s}");
        assert!(!serde_json::to_string(&c.strip(mic).unwrap().effects[0]).unwrap().contains("key"), "no key: left out");
        c.apply(&Command::DuplicateEffect { target: t, effect: duck }).unwrap();
        assert_eq!(c.sidechain_keys().len(), 2);
        // The music strip comes after its key in processing order, even
        // when it's listed first.
        c.apply(&Command::MoveStrip { strip: music, to_index: 0 }).unwrap();
        let order: Vec<StripId> = c.strip_key_order().into_iter().map(|i| c.strips[i].id).collect();
        assert_eq!(order, vec![mic, music]);
        // A key cycle still gives every strip once.
        c.apply(&Command::AddEffect { target: Target::Strip(mic), effect_type: EffectType::Compressor, index: None }).unwrap();
        let comp = c.strip(mic).unwrap().effects.last().unwrap().id;
        c.apply(&Command::SetEffectKey { target: Target::Strip(mic), effect: comp, key: Some(t) }).unwrap();
        let mut order = c.strip_key_order();
        order.sort();
        assert_eq!(order, vec![0, 1]);
        // Removing the key strip clears the keys that used it.
        c.apply(&Command::RemoveStrip { strip: mic }).unwrap();
        assert!(c.sidechain_keys().is_empty());
        assert!(c.strip(music).unwrap().effects.iter().all(|e| e.key.is_none()));
        // Loading drops keys to missing strips, to itself, and on types
        // without a key input.
        let mut json: serde_json::Value = serde_json::to_value(&c).unwrap();
        let fx = json["strips"][0]["effects"].as_array_mut().unwrap();
        fx[0]["key"] = serde_json::json!({"kind":"strip","id":music}); // gate keyed by itself
        let n = fx.len();
        fx[n - 1]["key"] = serde_json::json!({"kind":"bus","id":4242});
        let mut loaded: MixerConfig = serde_json::from_value(json).unwrap();
        loaded.sanitize();
        assert!(loaded.sidechain_keys().is_empty());
    }

    #[test]
    fn configs_from_before_chains_become_chains() {
        let old = r#"{"version":1,"next_id":9,"strips":[{"id":3,"name":"Mic",
            "gate":{"enabled":true,"threshold_db":-40.0},
            "eq":{"enabled":true,"bands":[{"enabled":true,"kind":"high_pass","freq":90.0,"gain_db":0.0,"q":0.7}]},
            "comp":{"enabled":false,"ratio":4.0}}],
            "buses":[{"id":1,"name":"A1","eq":{"enabled":true,"bands":[]}}]}"#;
        let mut c: MixerConfig = serde_json::from_str(old).unwrap();
        c.sanitize();
        let s = &c.strips[0];
        let t: Vec<EffectType> = s.effects.iter().map(|e| e.kind.effect_type()).collect();
        assert_eq!(t, [EffectType::Gate, EffectType::Eq, EffectType::Compressor]);
        assert!(s.effects[0].enabled && matches!(s.effects[0].kind, EffectKind::Gate(p) if p.threshold_db == -40.0));
        assert!(s.effects[1].enabled && matches!(&s.effects[1].kind, EffectKind::Eq { bands } if bands[0].freq == 90.0));
        assert!(!s.effects[2].enabled && matches!(s.effects[2].kind, EffectKind::Compressor(p) if p.ratio == 4.0));
        assert!(c.buses[0].effects[0].enabled);
        // New ids don't clash with anything, and the old fields are gone when saved.
        let ids: std::collections::HashSet<u32> = s.effects.iter().map(|e| e.id).chain([3, 1]).collect();
        assert_eq!(ids.len(), 5);
        let saved = serde_json::to_string(&c).unwrap();
        assert!(!saved.contains("\"gate\":") && !saved.contains("\"comp\":") && !saved.contains("\"eq\":"), "{saved}");
        // Saved and loaded again: identical.
        let mut again: MixerConfig = serde_json::from_str(&saved).unwrap();
        again.sanitize();
        assert_eq!(again, c);
    }

    #[test]
    fn mixer_capacity_is_bounded() {
        let mut c = MixerConfig::default_layout();
        while c.buses.len() < MAX_BUSES {
            c.apply(&Command::AddBus { name: None, output: None }).unwrap();
        }
        assert!(c.apply(&Command::AddBus { name: None, output: None }).is_err(), "the engine processes at most 64 buses");
        while c.strips.len() < MAX_STRIPS {
            c.apply(&Command::AddStrip { name: None, source: None }).unwrap();
        }
        assert!(c.apply(&Command::AddStrip { name: None, source: None }).is_err());
        // A hand-edited config over the limits is trimmed on load.
        let mut big = c.clone();
        big.buses.push(big.buses[0].clone());
        big.sanitize();
        assert_eq!(big.buses.len(), MAX_BUSES);
    }

    #[test]
    fn cable_formats_and_channels() {
        let mut c = MixerConfig::default_layout();
        c.apply(&Command::AddCable { name: Some("Tracks".into()), model: None }).unwrap();
        let cable = c.virtual_devices.cables[0].id;
        let (s, b) = (c.strips[1].id, c.buses[1].id);
        // UAC1 is 48 kHz stereo only.
        assert!(c.apply(&Command::SetCableFormat { cable, rate: 96_000, channels: 2 }).is_err());
        assert!(c.apply(&Command::SetStripSource { strip: s, source: StripSource::Cable { cable, channels: InputChannels::Stereo { left: 2, right: 3 } } }).is_err(), "no channels 3-4 on a stereo cable");
        // UAC2, 8 channels at 96 kHz: its own serial and Windows name (Windows
        // caches a device's format, and numbers reused names).
        c.apply(&Command::SetCableModel { cable, model: CableModel::Uac2 }).unwrap();
        let stereo = c.virtual_devices.cables[0].clone();
        assert_eq!((stereo.usb_serial(), stereo.device_name()), (format!("TP{cable:06}"), "Tracks".to_string()), "48 kHz stereo keeps the plain serial and name");
        c.apply(&Command::SetCableFormat { cable, rate: 96_000, channels: 8 }).unwrap();
        let multi = c.virtual_devices.cables[0].clone();
        assert_eq!((multi.usb_serial(), multi.device_name()), (format!("TP{cable:06}F8960"), "Tracks 8ch 96k".to_string()));
        let mut f441 = multi.clone();
        (f441.rate, f441.channels) = (44_100, 6);
        assert_eq!((f441.usb_serial(), f441.device_name()), (format!("TP{cable:06}F6441"), "Tracks 6ch 44.1k".to_string()));
        assert!(Command::SetCableFormat { cable, rate: 96_000, channels: 8 }.changes_cables());
        assert!(c.apply(&Command::SetCableFormat { cable, rate: 32_000, channels: 8 }).is_err());
        assert!(c.apply(&Command::SetCableFormat { cable, rate: 48_000, channels: 3 }).is_err());
        // Strip on channels 7-8, bus on channels 5-6.
        c.apply(&Command::SetStripSource { strip: s, source: StripSource::Cable { cable, channels: InputChannels::Stereo { left: 6, right: 7 } } }).unwrap();
        c.apply(&Command::SetBusOutput { bus: b, output: BusOutput::Cable { cable, first_channel: 4 } }).unwrap();
        assert!(c.apply(&Command::SetBusOutput { bus: b, output: BusOutput::Cable { cable, first_channel: 7 } }).is_err(), "channel 8 has no partner");
        // Shrinking to 4 channels moves both back to channels 1-2.
        c.apply(&Command::SetCableFormat { cable, rate: 96_000, channels: 4 }).unwrap();
        assert_eq!(c.strip(s).unwrap().source, StripSource::cable(cable));
        assert_eq!(c.bus(b).unwrap().output, BusOutput::cable(cable));
        // Back to UAC1: back to 48 kHz stereo.
        c.apply(&Command::SetCableModel { cable, model: CableModel::Uac1 }).unwrap();
        assert_eq!((c.virtual_devices.cables[0].rate, c.virtual_devices.cables[0].channels), (48_000, 2));
        // Older configs (no rate, channels or channel picks) load as 48 kHz stereo.
        let old: CableConfig = serde_json::from_str(r#"{"id":3,"name":"Old","model":"uac2","tap":"loopback","enabled":true}"#).unwrap();
        assert_eq!((old.rate, old.channels), (48_000, 2));
        let src: StripSource = serde_json::from_str(r#"{"type":"cable","cable":3}"#).unwrap();
        assert_eq!(src, StripSource::cable(3));
        let out: BusOutput = serde_json::from_str(r#"{"type":"cable","cable":3}"#).unwrap();
        assert_eq!(out, BusOutput::cable(3));
        // Stereo picks keep the old wire format.
        assert_eq!(serde_json::to_string(&StripSource::cable(3)).unwrap(), r#"{"type":"cable","cable":3}"#);
        // An invalid format on disk is repaired.
        let mut bad = c.clone();
        bad.virtual_devices.cables[0].rate = 12_345;
        bad.sanitize();
        assert_eq!(bad.virtual_devices.cables[0].rate, 48_000);
    }

    #[test]
    fn cables_add_remove_and_unroute() {
        let mut c = MixerConfig::default_layout();
        c.apply(&Command::AddCable { name: Some("Game (main)".into()), model: None }).unwrap();
        let cable = c.virtual_devices.cables[0].id;
        assert_eq!(c.virtual_devices.cables[0].name, "Game main", "parentheses would break endpoint matching");
        assert!(c.apply(&Command::AddCable { name: Some("game main".into()), model: None }).is_err(), "names are unique");
        let (s, b) = (c.strips[1].id, c.buses[1].id);
        c.apply(&Command::SetStripSource { strip: s, source: StripSource::cable(cable) }).unwrap();
        c.apply(&Command::SetBusOutput { bus: b, output: BusOutput::cable(cable) }).unwrap();
        assert!(Command::RemoveCable { cable }.changes_cables());
        c.apply(&Command::RemoveCable { cable }).unwrap();
        assert_eq!(c.strip(s).unwrap().source, StripSource::None);
        assert_eq!(c.bus(b).unwrap().output, BusOutput::None);
    }

    #[test]
    fn route_delay_is_clamped_and_needs_a_route() {
        let mut c = MixerConfig::default_layout();
        let (s, b) = (c.strips[0].id, c.buses[0].id);
        assert!(c.apply(&Command::SetRouteDelay { strip: s, bus: b, ms: 10.0 }).is_err());
        c.apply(&Command::SetRoute { strip: s, bus: b, on: true, level_db: None }).unwrap();
        c.apply(&Command::SetRouteDelay { strip: s, bus: b, ms: 9999.0 }).unwrap();
        assert_eq!(c.strip(s).unwrap().route(b).unwrap().delay_ms, MAX_ROUTE_DELAY_MS);
        assert!(!Command::SetRouteDelay { strip: s, bus: b, ms: 1.0 }.changes_streams(), "applied live, no rebuild");
    }

    #[test]
    fn older_configs_load_with_safe_defaults() {
        // A Phase 1 config (no virtual devices, no route delays) still loads:
        // keep-defaults on, but no permission until the user gives it.
        let c = MixerConfig::default_layout();
        let mut v: serde_json::Value = serde_json::to_value(&c).unwrap();
        v.as_object_mut().unwrap().remove("virtual_devices");
        let back: MixerConfig = serde_json::from_value(v).unwrap();
        assert!(back.virtual_devices.preserve_defaults);
        assert_eq!(back.virtual_devices.defaults_permission, Permission::Ask);
        assert!(back.virtual_devices.cables.is_empty());
    }

    #[test]
    fn submixes_are_ordered_and_loops_refused() {
        let mut c = MixerConfig::default_layout();
        c.apply(&Command::AddBus { name: Some("Stream".into()), output: None }).unwrap();
        let (a1, a2, stream) = (c.buses[0].id, c.buses[1].id, c.buses[2].id);
        // Stream -> A1, A2 -> Stream: A2 before Stream before A1.
        c.apply(&Command::SetBusSend { from: stream, to: a1, on: true, level_db: Some(-6.0) }).unwrap();
        c.apply(&Command::SetBusSend { from: a2, to: stream, on: true, level_db: None }).unwrap();
        let order: Vec<BusId> = c.bus_order().unwrap().iter().map(|&i| c.buses[i].id).collect();
        let pos = |id| order.iter().position(|&x| x == id).unwrap();
        assert!(pos(a2) < pos(stream) && pos(stream) < pos(a1), "{order:?}");
        // A1 -> A2 would close the circle A2 -> Stream -> A1 -> A2.
        let before = c.clone();
        let err = c.apply(&Command::SetBusSend { from: a1, to: a2, on: true, level_db: None }).unwrap_err();
        assert!(err.contains("loop"), "{err}");
        assert_eq!(c, before, "a refused command changes nothing");
        assert!(c.apply(&Command::SetBusSend { from: a1, to: a1, on: true, level_db: None }).is_err());
        // Removing a bus removes sends to it.
        c.apply(&Command::RemoveBus { bus: a1 }).unwrap();
        assert!(c.bus(stream).unwrap().sends.is_empty());
    }

    #[test]
    fn feedback_through_a_cable_is_refused() {
        let mut c = MixerConfig::default_layout();
        c.apply(&Command::AddCable { name: Some("Chat".into()), model: None }).unwrap();
        let cable = c.virtual_devices.cables[0].id;
        let (s, a2) = (c.strips[1].id, c.buses[1].id);
        c.apply(&Command::SetStripSource { strip: s, source: StripSource::cable(cable) }).unwrap();
        c.apply(&Command::SetBusOutput { bus: a2, output: BusOutput::cable(cable) }).unwrap();
        // Strip hears the cable; routing it to the bus that plays into the same cable loops.
        let err = c.apply(&Command::SetRoute { strip: s, bus: a2, on: true, level_db: None }).unwrap_err();
        assert!(err.contains("feedback"), "{err}");
        // Also through a submix.
        c.apply(&Command::AddBus { name: Some("Sub".into()), output: None }).unwrap();
        let sub = c.buses[2].id;
        c.apply(&Command::SetRoute { strip: s, bus: sub, on: true, level_db: None }).unwrap();
        assert!(c.apply(&Command::SetBusSend { from: sub, to: a2, on: true, level_db: None }).is_err());
    }

    #[test]
    fn mix_minus_includes_everyone_except_excluded() {
        let mut c = MixerConfig::default_layout();
        c.apply(&Command::AddCable { name: Some("Chat".into()), model: None }).unwrap();
        let cable = c.virtual_devices.cables[0].id;
        let (mic, other, a2) = (c.strips[0].id, c.strips[1].id, c.buses[1].id);
        c.apply(&Command::SetStripSource { strip: other, source: StripSource::cable(cable) }).unwrap();
        c.apply(&Command::SetBusOutput { bus: a2, output: BusOutput::cable(cable) }).unwrap();
        // Mix-minus on the bus that feeds the cable: the strip hearing that
        // same cable is left out automatically, so this is no loop.
        c.apply(&Command::SetMixMinus { bus: a2, mix_minus: Some(MixMinus::default()) }).unwrap();
        let b = c.bus(a2).unwrap().clone();
        assert!(c.effective_route(c.strip(mic).unwrap(), &b).is_some());
        assert!(c.effective_route(c.strip(other).unwrap(), &b).is_none());
        // Strips added later are included; excluded ones aren't.
        c.apply(&Command::AddStrip { name: None, source: Some(StripSource::Tone { freq: 440.0, level_db: -20.0 }) }).unwrap();
        let new = c.strips[2].id;
        c.apply(&Command::SetMixMinus { bus: a2, mix_minus: Some(MixMinus { exclude: vec![mic] }) }).unwrap();
        let b = c.bus(a2).unwrap().clone();
        assert!(c.effective_route(c.strip(new).unwrap(), &b).is_some());
        assert!(c.effective_route(c.strip(mic).unwrap(), &b).is_none());
        // Removing a strip cleans the exclude list.
        c.apply(&Command::RemoveStrip { strip: mic }).unwrap();
        assert!(c.bus(a2).unwrap().mix_minus.as_ref().unwrap().exclude.is_empty());
    }

    #[test]
    fn route_options_and_bus_settings() {
        let mut c = MixerConfig::default_layout();
        let (s, b) = (c.strips[0].id, c.buses[0].id);
        assert!(c.apply(&Command::SetRouteOptions { strip: s, bus: b, pre_fader: Some(true), channels: None }).is_err());
        c.apply(&Command::SetRoute { strip: s, bus: b, on: true, level_db: None }).unwrap();
        c.apply(&Command::SetRouteOptions { strip: s, bus: b, pre_fader: Some(true), channels: Some(RouteChannels::Left) }).unwrap();
        let r = *c.strip(s).unwrap().route(b).unwrap();
        assert!(r.pre_fader);
        assert_eq!(r.channels, RouteChannels::Left);
        c.apply(&Command::SetBusDelay { bus: b, ms: 9999.0 }).unwrap();
        assert_eq!(c.bus(b).unwrap().delay_ms, MAX_BUS_DELAY_MS);
        c.apply(&Command::SetBusMono { bus: b, on: true }).unwrap();
        assert!(c.bus(b).unwrap().mono);
    }

    #[test]
    fn renaming_a_cable_gives_it_a_new_usb_serial() {
        let mut c = MixerConfig::default_layout();
        c.apply(&Command::AddCable { name: None, model: None }).unwrap();
        let id = c.virtual_devices.cables[0].id;
        let first = c.virtual_devices.cables[0].usb_serial();
        assert_eq!(first, format!("TP{id:06}"), "unrenamed cables keep the original serial");
        c.apply(&Command::SetCableName { cable: id, name: c.virtual_devices.cables[0].name.clone() }).unwrap();
        assert_eq!(c.virtual_devices.cables[0].usb_serial(), first, "same name: same device");
        c.apply(&Command::SetCableName { cable: id, name: "Aquaglass/Browser".into() }).unwrap();
        assert_ne!(c.virtual_devices.cables[0].usb_serial(), first, "Windows only shows a new name for a new device");
        assert!(Command::SetCableName { cable: id, name: String::new() }.changes_cables());
    }

    #[test]
    fn app_strips_refuse_tidepool_itself() {
        let mut c = MixerConfig::default_layout();
        let s = c.strips[1].id;
        c.apply(&Command::SetStripSource { strip: s, source: StripSource::App { process: "firefox".into() } }).unwrap();
        for bad in ["tidepool", "Tidepool-Engine.exe", " "] {
            assert!(c.apply(&Command::SetStripSource { strip: s, source: StripSource::App { process: bad.into() } }).is_err(), "{bad}");
            assert!(c.apply(&Command::AddStrip { name: None, source: Some(StripSource::App { process: bad.into() }) }).is_err(), "{bad}");
        }
        assert_eq!(c.strip(s).unwrap().source, StripSource::App { process: "firefox".into() });
    }

    #[test]
    fn json_round_trip() {
        let c = MixerConfig::default_layout();
        let s = serde_json::to_string_pretty(&c).unwrap();
        let back: MixerConfig = serde_json::from_str(&s).unwrap();
        assert_eq!(c, back);
        let cmd = Command::SetEqBand {
            target: Target::Strip(3),
            index: 1,
            band: EqBand { enabled: true, kind: tidepool_dsp::FilterKind::Peak, freq: 1000.0, gain_db: 3.0, q: 1.0 },
        };
        let j = serde_json::to_string(&cmd).unwrap();
        assert_eq!(serde_json::from_str::<Command>(&j).unwrap(), cmd);
    }

    #[test]
    fn channel_maps() {
        let mut c = MixerConfig::default_layout();
        let (s, b) = (c.strips[0].id, c.buses[0].id);
        // Inputs: any channels summed per side.
        let mix = StripSource::Input { device_id: None, channels: InputChannels::Mix { left: 0b11, right: 0b11 } };
        c.apply(&Command::SetStripSource { strip: s, source: mix.clone() }).unwrap();
        assert_eq!(serde_json::to_string(&mix).unwrap(), r#"{"type":"input","device_id":null,"channels":{"mode":"mix","left":3,"right":3}}"#);
        let none = StripSource::Input { device_id: None, channels: InputChannels::Mix { left: 0, right: 0 } };
        assert!(c.apply(&Command::SetStripSource { strip: s, source: none }).is_err());
        // Outputs: a pair or a free map; old configs have neither.
        let pair = BusOutput::Device { device_id: None, channels: OutputChannels::Pair { first: 2 } };
        c.apply(&Command::SetBusOutput { bus: b, output: pair.clone() }).unwrap();
        assert_eq!(serde_json::to_string(&pair).unwrap(), r#"{"type":"device","device_id":null,"channels":{"mode":"pair","first":2}}"#);
        assert_eq!(serde_json::to_string(&BusOutput::device(None)).unwrap(), r#"{"type":"device","device_id":null}"#);
        assert_eq!(serde_json::from_str::<BusOutput>(r#"{"type":"device","device_id":null}"#).unwrap(), BusOutput::device(None));
        let empty = BusOutput::Device { device_id: None, channels: OutputChannels::Map { left: 0, right: 0 } };
        assert!(c.apply(&Command::SetBusOutput { bus: b, output: empty }).is_err());
        assert!(c.apply(&Command::SetBusOutput { bus: b, output: BusOutput::Device { device_id: None, channels: OutputChannels::Pair { first: 40 } } }).is_err());
        let map = BusOutput::Device { device_id: None, channels: OutputChannels::Map { left: 0b0101, right: 0b1010 } };
        c.apply(&Command::SetBusOutput { bus: b, output: map }).unwrap();
        assert!(c.bus(b).unwrap().output.is_default_device());
        // A cable reads only channels it has.
        c.apply(&Command::AddCable { name: Some("Two".into()), model: None }).unwrap();
        let cable = c.virtual_devices.cables[0].clone();
        assert!(cable.has_channels(InputChannels::Mix { left: 0b01, right: 0b10 }));
        assert!(!cable.has_channels(InputChannels::Mix { left: 0b100, right: 0 }));
    }

    #[test]
    fn vban_streams() {
        use crate::vban::VbanFormat;
        let mut c = MixerConfig::default_layout();
        assert!(!c.vban.enabled, "off unless switched on");
        let (s, a1, a2) = (c.strips[0].id, c.buses[0].id, c.buses[1].id);
        assert!(c.apply(&Command::AddVbanIncoming { name: "Phone".into(), from: "8.8.8.8".into(), port: None }).is_err(), "internet addresses refused");
        c.apply(&Command::AddVbanIncoming { name: "Phone".into(), from: "192.168.1.20".into(), port: None }).unwrap();
        c.apply(&Command::AddVbanOutgoing { name: "Stream".into(), to: "127.0.0.1".into(), port: Some(6990), format: Some(VbanFormat::Float32) }).unwrap();
        let (inc, out) = (c.vban.incoming[0].id, c.vban.outgoing[0].id);
        assert_eq!(c.vban.incoming[0].port, 6980);
        c.apply(&Command::SetStripSource { strip: s, source: StripSource::Vban { stream: inc } }).unwrap();
        assert!(c.apply(&Command::SetStripSource { strip: s, source: StripSource::Vban { stream: 999 } }).is_err());
        c.apply(&Command::SetBusOutput { bus: a2, output: BusOutput::Vban { stream: out } }).unwrap();
        // A loop through this PC: a loopback stream heard by a strip that
        // reaches the bus sending it.
        c.apply(&Command::AddVbanIncoming { name: "Stream".into(), from: "127.0.0.1".into(), port: Some(6990) }).unwrap();
        let back = c.vban.incoming[1].id;
        let s2 = c.strips[1].id;
        c.apply(&Command::SetStripSource { strip: s2, source: StripSource::Vban { stream: back } }).unwrap();
        c.apply(&Command::SetRoute { strip: s2, bus: a1, on: true, level_db: None }).unwrap();
        let err = c.apply(&Command::SetRoute { strip: s2, bus: a2, on: true, level_db: None }).unwrap_err();
        assert!(err.contains("VBAN stream"), "{err}");
        // Removing a stream: whatever used it falls back to none.
        c.apply(&Command::RemoveVbanStream { id: inc }).unwrap();
        assert_eq!(c.strip(s).unwrap().source, StripSource::None);
        c.apply(&Command::RemoveVbanStream { id: out }).unwrap();
        assert_eq!(c.bus(a2).unwrap().output, BusOutput::None);
        assert!(c.apply(&Command::RemoveVbanStream { id: out }).is_err());
    }
}
