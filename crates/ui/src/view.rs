//! Turning engine state into view data, and view gestures back into values.

use std::time::Instant;

use slint::{Color, ModelRc, SharedString, VecModel};
use tidepool_dsp::{eq::response_db, EqBand, FilterKind};
use tidepool_proto::ipc::{ChannelMeter, DeviceInfo, Flow};
use tidepool_proto::model::{BusConfig, BusOutput, InputChannels, MixerConfig, StripConfig, StripSource};

use crate::{BandHandle, BusData, MeterData, ParamData, RouteData, StripData};

pub fn color(hex: &str) -> Color {
    let v = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0x3ddbb5);
    Color::from_rgb_u8((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub fn hex(c: Color) -> String {
    let v = c.to_argb_u8();
    format!("#{:02X}{:02X}{:02X}", v.red, v.green, v.blue)
}

pub fn db_text(db: f32) -> String {
    if db <= -80.0 {
        "-∞ dB".into()
    } else {
        format!("{}{:.1} dB", if db > 0.05 { "+" } else { "" }, db)
    }
}

/// Short label for a strip's bus buttons: the first word ("A1", "B1"), or
/// the initials when another bus starts with the same word ("Test Sub" and
/// "Test Main" become "TS" and "TM").
fn short_bus_label(name: &str, all: &[BusConfig]) -> String {
    let first_word = |n: &str| n.split_whitespace().next().unwrap_or(n).chars().take(4).collect::<String>();
    let first = first_word(name);
    let clashes = all.iter().filter(|b| first_word(&b.name).eq_ignore_ascii_case(&first)).count() > 1;
    if clashes {
        name.split_whitespace().filter_map(|w| w.chars().next()).take(4).collect::<String>().to_uppercase()
    } else {
        first
    }
}

pub fn device_name(devices: &[DeviceInfo], flow: Flow, id: Option<&str>) -> String {
    match id {
        Some(id) => devices.iter().find(|d| d.id == id).map(|d| d.name.clone()).unwrap_or_else(|| "Missing device".into()),
        None => devices
            .iter()
            .find(|d| d.flow == flow && d.is_default)
            .map(|d| format!("Default · {}", d.name))
            .unwrap_or_else(|| "Windows default".into()),
    }
}

fn channels_suffix(c: InputChannels) -> String {
    match c {
        InputChannels::Auto => String::new(),
        InputChannels::Mono { ch } => format!(" · In {}", ch + 1),
        InputChannels::Stereo { left, right } => format!(" · {}/{}", left + 1, right + 1),
        InputChannels::Mix { left, right } if left == right => format!(" · In {}", crate::channels_ui::mask_label(left)),
        InputChannels::Mix { left, right } => format!(" · {}/{}", crate::channels_ui::mask_label(left), crate::channels_ui::mask_label(right)),
    }
}

/// First channel of a cable channel pick (0 for Auto and non-pair picks).
pub fn cable_pair(sel: InputChannels) -> u16 {
    match sel {
        InputChannels::Stereo { left, right } if right == left + 1 => left,
        _ => 0,
    }
}

/// The pick for the pair starting at `first` (channels 1-2 stay Auto).
pub fn pair_channels(first: u16) -> InputChannels {
    if first == 0 {
        InputChannels::Auto
    } else {
        InputChannels::Stereo { left: first, right: first + 1 }
    }
}

/// " · ch 3-4" on multichannel cables, nothing on stereo ones.
pub fn pair_label(first: u16, channels: u16) -> String {
    if channels > 2 {
        format!(" · ch {}-{}", first + 1, first + 2)
    } else {
        String::new()
    }
}

/// Where a strip's audio comes from, for labels.
pub fn source_label(s: &StripConfig, cfg: &MixerConfig, devices: &[DeviceInfo]) -> String {
    match &s.source {
        StripSource::None => "No input".to_string(),
        StripSource::Tone { freq, level_db } => format!("Test tone · {freq:.0} Hz, {level_db:.0} dB"),
        StripSource::Input { device_id, channels } => format!("{}{}", device_name(devices, Flow::Capture, device_id.as_deref()), channels_suffix(*channels)),
        StripSource::App { process } => format!("App · {process}"),
        StripSource::Asio { channels } => format!("ASIO{}", channels_suffix(*channels)),
        StripSource::Vban { stream } => cfg.vban.incoming.iter().find(|s| s.id == *stream).map_or("VBAN (removed)".to_string(), |s| format!("VBAN · {} from {}", s.name, s.from)),
        StripSource::Cable { cable, channels } => {
            let c = cfg.virtual_devices.cable(*cable);
            let pair = c.map(|c| pair_label(cable_pair(*channels), c.channels)).unwrap_or_default();
            format!("Cable · {}{pair}", c.map(|c| c.name.as_str()).unwrap_or("missing"))
        }
    }
}

/// Where a bus plays, for labels.
pub fn output_label(b: &BusConfig, cfg: &MixerConfig, devices: &[DeviceInfo]) -> String {
    match &b.output {
        BusOutput::None => "No device".to_string(),
        BusOutput::Vban { stream } => cfg.vban.outgoing.iter().find(|s| s.id == *stream).map_or("VBAN (removed)".to_string(), |s| format!("VBAN · {} to {}", s.name, s.to)),
        BusOutput::Asio { .. } => cfg.engine.asio.as_ref().map_or("ASIO (none chosen)".to_string(), |a| format!("ASIO · {}", a.driver)),
        BusOutput::Device { device_id, .. } => device_name(devices, Flow::Render, device_id.as_deref()),
        BusOutput::Cable { cable, first_channel } => {
            let c = cfg.virtual_devices.cable(*cable);
            let pair = c.map(|c| pair_label(*first_channel, c.channels)).unwrap_or_default();
            format!("Cable · {}{pair}", c.map(|c| c.name.as_str()).unwrap_or("missing"))
        }
    }
}

pub fn strip_data(s: &StripConfig, cfg: &MixerConfig, devices: &[DeviceInfo]) -> StripData {
    let (source, has_input) = (source_label(s, cfg, devices), !matches!(s.source, StripSource::None));
    let routes: Vec<RouteData> = cfg
        .buses
        .iter()
        .map(|b| RouteData {
            bus_id: b.id as i32,
            label: short_bus_label(&b.name, &cfg.buses).into(),
            on: s.route(b.id).is_some(),
            color: color(&b.color),
        })
        .collect();
    let pan_text = if s.pan.abs() < 0.01 {
        "C".to_string()
    } else if s.pan < 0.0 {
        format!("L {:.0}", -s.pan * 100.0)
    } else {
        format!("R {:.0}", s.pan * 100.0)
    };
    StripData {
        id: s.id as i32,
        name: s.name.clone().into(),
        color: color(&s.color),
        source: source.into(),
        has_input,
        gain_norm: (s.gain_db + 40.0) / 64.0,
        gain_text: db_text(s.gain_db).into(),
        fader_db: s.fader_db,
        pan_norm: (s.pan + 1.0) / 2.0,
        pan_text: pan_text.into(),
        mute: s.mute,
        solo: s.solo,
        mono: s.mono,
        invert: s.invert_phase,
        gate_on: s.gate_view().enabled,
        eq_on: s.eq_view().enabled,
        comp_on: s.comp_view().enabled,
        routes: ModelRc::new(VecModel::from(routes)),
    }
}

pub fn bus_data(b: &BusConfig, cfg: &MixerConfig, devices: &[DeviceInfo], ok: bool) -> BusData {
    let device = output_label(b, cfg, devices);
    BusData {
        id: b.id as i32,
        name: b.name.clone().into(),
        color: color(&b.color),
        device: device.into(),
        ok,
        fader_db: b.fader_db,
        mute: b.mute,
        limiter: b.limiter,
        eq_on: b.eq_view().enabled,
    }
}

// ---------- meters ----------

/// dB to the 0..1 meter scale: -60 dB at the bottom, +3 dB at the top.
pub fn meter_pos(lin: f32) -> f32 {
    if lin <= 1e-6 {
        return 0.0;
    }
    ((20.0 * lin.log10() + 60.0) / 63.0).clamp(0.0, 1.0)
}

/// Display ballistics for one channel pair: fast attack, smooth fall, peak
/// hold, latched clip light.
#[derive(Clone)]
pub struct Ballistics {
    peak: [f32; 2],
    hold: [f32; 2],
    hold_at: [Instant; 2],
    clip_until: Option<Instant>,
    last: Instant,
}

impl Ballistics {
    pub fn new() -> Self {
        let now = Instant::now();
        Self { peak: [0.0; 2], hold: [0.0; 2], hold_at: [now; 2], clip_until: None, last: now }
    }

    pub fn update(&mut self, m: &ChannelMeter) -> MeterData {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f32().min(0.25);
        self.last = now;
        let fall = 26.0 / 63.0 * dt; // 26 dB/s
        let hold_fall = 14.0 / 63.0 * dt;
        let mut rms = [0.0; 2];
        for ch in 0..2 {
            let p = meter_pos(m.peak[ch]);
            self.peak[ch] = p.max(self.peak[ch] - fall);
            if p >= self.hold[ch] {
                self.hold[ch] = p;
                self.hold_at[ch] = now;
            } else if now.duration_since(self.hold_at[ch]).as_secs_f32() > 1.5 {
                self.hold[ch] = (self.hold[ch] - hold_fall).max(self.peak[ch]);
            }
            rms[ch] = meter_pos(m.rms[ch]);
        }
        if m.clip {
            self.clip_until = Some(now + std::time::Duration::from_secs(2));
        }
        MeterData {
            peak_l: meter_step(self.peak[0]),
            peak_r: meter_step(self.peak[1]),
            rms_l: meter_step(rms[0]),
            rms_r: meter_step(rms[1]),
            hold_l: meter_step(self.hold[0]),
            hold_r: meter_step(self.hold[1]),
            clip: self.clip_until.is_some_and(|t| now < t),
            gr: (m.gr_db * 10.0).round() / 10.0,
            gate_open: m.gate_open,
        }
    }
}

/// A meter position in steps finer than a pixel on any meter (1/1024 of its
/// height). A silent or steady channel then gives the same data frame after
/// frame, and the window doesn't redraw it (the readings themselves change
/// in their last digits every time).
pub fn meter_step(pos: f32) -> f32 {
    (pos * 1024.0).round() / 1024.0
}

// ---------- EQ graph ----------

pub const BAND_COLORS: [&str; 6] = ["#f2a65a", "#f2d45c", "#3ddbb5", "#4cb8f5", "#b48cf2", "#f27a8c"];
pub const FILTER_NAMES: [&str; 8] = ["Peak", "Low shelf", "High shelf", "Low pass", "High pass", "Band pass", "Notch", "All pass"];
const EQ_RANGE_DB: f32 = 18.0;

pub fn freq_to_x(f: f32) -> f32 {
    ((f / 20.0).log10() / 3.0).clamp(0.0, 1.0)
}

pub fn x_to_freq(x: f32) -> f32 {
    20.0 * 1000f32.powf(x.clamp(0.0, 1.0))
}

pub fn gain_to_y(g: f32) -> f32 {
    (0.5 - g / (2.0 * EQ_RANGE_DB)).clamp(0.0, 1.0)
}

pub fn y_to_gain(y: f32) -> f32 {
    ((0.5 - y) * 2.0 * EQ_RANGE_DB).clamp(-EQ_RANGE_DB, EQ_RANGE_DB)
}

/// SVG path data (0..1000 viewbox) for the combined response, and a closed
/// variant filled down to the 0 dB line.
pub fn eq_paths(bands: &[EqBand]) -> (String, String) {
    use std::fmt::Write;
    let mut curve = String::with_capacity(4096);
    let n = 240;
    for i in 0..n {
        let x = i as f32 / (n - 1) as f32;
        let db = response_db(bands, 48_000.0, x_to_freq(x) as f64) as f32;
        let y = gain_to_y(db) * 1000.0;
        let _ = write!(curve, "{} {:.1} {:.1} ", if i == 0 { "M" } else { "L" }, x * 1000.0, y);
    }
    let fill = format!("{curve}L 1000 500 L 0 500 Z");
    (curve, fill)
}

pub fn band_handles(bands: &[EqBand]) -> Vec<BandHandle> {
    bands
        .iter()
        .enumerate()
        .map(|(i, b)| BandHandle {
            x: freq_to_x(b.freq),
            y: if b.kind.uses_gain() { gain_to_y(b.gain_db) } else { 0.5 },
            color: color(BAND_COLORS[i % BAND_COLORS.len()]),
            enabled: b.enabled,
            label: (i + 1).to_string().into(),
        })
        .collect()
}

pub fn kind_index(k: FilterKind) -> i32 {
    FilterKind::ALL.iter().position(|x| *x == k).unwrap_or(0) as i32
}

// ---------- parameter mapping ----------

/// A parameter's mapping between its real range and a 0..1 slider.
#[derive(Clone, Copy)]
pub enum Scale {
    Lin(f32, f32),
    Log(f32, f32),
}

impl Scale {
    pub fn to_norm(self, v: f32) -> f32 {
        match self {
            Scale::Lin(a, b) => ((v - a) / (b - a)).clamp(0.0, 1.0),
            Scale::Log(a, b) => ((v.max(a) / a).ln() / (b / a).ln()).clamp(0.0, 1.0),
        }
    }
    pub fn from_norm(self, n: f32) -> f32 {
        let n = n.clamp(0.0, 1.0);
        match self {
            Scale::Lin(a, b) => a + n * (b - a),
            Scale::Log(a, b) => a * (b / a).powf(n),
        }
    }
}

pub fn param(id: &str, label: &str, v: f32, scale: Scale, default: f32, text: String, centered: bool) -> ParamData {
    ParamData {
        id: SharedString::from(id),
        label: label.into(),
        value_text: text.into(),
        norm: scale.to_norm(v),
        default_norm: scale.to_norm(default),
        centered,
    }
}

pub fn freq_text(f: f32) -> String {
    if f >= 1000.0 {
        format!("{:.2} kHz", f / 1000.0)
    } else {
        format!("{f:.0} Hz")
    }
}

pub fn ms_text(ms: f32) -> String {
    if ms >= 1000.0 {
        format!("{:.2} s", ms / 1000.0)
    } else if ms < 10.0 {
        format!("{ms:.1} ms")
    } else {
        format!("{ms:.0} ms")
    }
}

pub mod scales {
    use super::Scale;
    pub const FREQ: Scale = Scale::Log(20.0, 20_000.0);
    pub const EQ_GAIN: Scale = Scale::Lin(-18.0, 18.0);
    pub const Q: Scale = Scale::Log(0.1, 30.0);
    pub const GATE_THRESH: Scale = Scale::Lin(-80.0, 0.0);
    pub const GATE_RANGE: Scale = Scale::Lin(0.0, 80.0);
    pub const GATE_ATTACK: Scale = Scale::Log(0.1, 50.0);
    pub const GATE_HOLD: Scale = Scale::Lin(0.0, 500.0);
    pub const RELEASE: Scale = Scale::Log(10.0, 2000.0);
    pub const COMP_THRESH: Scale = Scale::Lin(-60.0, 0.0);
    pub const RATIO: Scale = Scale::Log(1.0, 20.0);
    pub const KNEE: Scale = Scale::Lin(0.0, 24.0);
    pub const COMP_ATTACK: Scale = Scale::Log(0.1, 200.0);
    pub const MAKEUP: Scale = Scale::Lin(0.0, 24.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_round_trip() {
        for s in [scales::FREQ, scales::Q, scales::GATE_THRESH, scales::RATIO] {
            for n in [0.0, 0.25, 0.5, 1.0] {
                assert!((s.to_norm(s.from_norm(n)) - n).abs() < 1e-4);
            }
        }
        assert!((x_to_freq(freq_to_x(1000.0)) - 1000.0).abs() < 0.5);
        assert!((y_to_gain(gain_to_y(6.0)) - 6.0).abs() < 1e-4);
    }

    #[test]
    fn meter_scale() {
        assert_eq!(meter_pos(0.0), 0.0);
        assert!((meter_pos(1.0) - 60.0 / 63.0).abs() < 1e-5);
    }

    #[test]
    fn steady_meters_give_the_same_data() {
        // A steady tone's readings differ in their last digits every frame
        // (as the engine sends them); the window must see no change, so it
        // doesn't redraw. A silent channel settles too.
        let frame = |peak: f32, rms: f32| ChannelMeter { id: 1, peak: [peak; 2], rms: [rms; 2], clip: false, gr_db: -0.000012, gate_open: true };
        let mut b = Ballistics::new();
        let first = b.update(&frame(0.063095, 0.044593));
        for (p, r) in [(0.063096, 0.044625), (0.063094, 0.044636), (0.063095, 0.044601)] {
            assert_eq!(b.update(&frame(p, r)), first);
        }
        assert_eq!(first.gr, 0.0);
        // A real change shows.
        assert_ne!(b.update(&frame(0.2, 0.1)), first);
        // Silence: the peak falls (changing), then rests at the bottom.
        let mut s = Ballistics::new();
        let rest = s.update(&frame(0.0, 0.0));
        assert_eq!(s.update(&frame(0.0, 0.0)), rest);
        assert_eq!(rest.peak_l, 0.0);
    }
}

// ---------- routing ----------

/// Route / send level sliders: -60..+12 dB, linear in dB; the bottom is off.
pub fn level_to_norm(db: f32) -> f32 {
    if db <= tidepool_proto::model::FADER_OFF_DB {
        0.0
    } else {
        ((db + 60.0) / 72.0).clamp(0.0, 1.0)
    }
}

pub fn norm_to_level(n: f32) -> f32 {
    if n <= 0.005 {
        tidepool_proto::model::FADER_OFF_DB
    } else {
        // 0.5 dB steps.
        ((n.clamp(0.0, 1.0) * 72.0 - 60.0) * 2.0).round() / 2.0
    }
}

pub fn channels_index(c: tidepool_proto::model::RouteChannels) -> i32 {
    use tidepool_proto::model::RouteChannels::*;
    match c {
        Stereo => 0,
        Mono => 1,
        Left => 2,
        Right => 3,
        Swap => 4,
    }
}

pub fn channels_from_index(i: i32) -> tidepool_proto::model::RouteChannels {
    use tidepool_proto::model::RouteChannels::*;
    match i {
        1 => Mono,
        2 => Left,
        3 => Right,
        4 => Swap,
        _ => Stereo,
    }
}
