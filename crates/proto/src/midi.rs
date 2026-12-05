//! MIDI controllers (Settings → MIDI): a control on a controller (a CC, a
//! note, the pitch wheel) mapped to a fader, a pan, a mute or a macro
//! button. Values go back to the controller (lights, motor faders, encoder
//! rings) when they change.

use serde::{Deserialize, Serialize};

use crate::macros::MacroId;
use crate::model::{Command, MixerConfig, StripId, Target, FADER_MAX_DB, FADER_OFF_DB};

pub type MidiMapId = u32;

/// Most mappings in one setup.
pub const MAX_MAPPINGS: usize = 256;
/// The fader range a control covers (its bottom is "off"): the same as the
/// window's faders.
const FADER_LOW_DB: f32 = -60.0;
/// A relative encoder's step.
const FADER_STEP_DB: f32 = 0.5;
const PAN_STEP: f32 = 0.02;

/// A control on a controller.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MidiControl {
    /// Control change: channel 0–15, controller 0–127.
    Cc { channel: u8, number: u8 },
    /// A key or pad (note on and off).
    Note { channel: u8, number: u8 },
    /// The pitch wheel (14 bits), e.g. the faders of a Mackie-style controller.
    PitchBend { channel: u8 },
}

impl MidiControl {
    fn channel(&self) -> u8 {
        match self {
            MidiControl::Cc { channel, .. } | MidiControl::Note { channel, .. } | MidiControl::PitchBend { channel } => *channel,
        }
    }

    /// The highest value it sends.
    pub fn max(&self) -> u16 {
        match self {
            MidiControl::PitchBend { .. } => 16383,
            _ => 127,
        }
    }

    /// "CC 7, channel 1", "Note C4 (60), channel 10", "Pitch wheel, channel 1".
    pub fn label(&self) -> String {
        const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
        match self {
            MidiControl::Cc { channel, number } => format!("CC {number}, channel {}", channel + 1),
            MidiControl::Note { channel, number } => {
                format!("Note {}{} ({number}), channel {}", NAMES[*number as usize % 12], (*number as i32) / 12 - 1, channel + 1)
            }
            MidiControl::PitchBend { channel } => format!("Pitch wheel, channel {}", channel + 1),
        }
    }

    fn valid(&self) -> bool {
        self.channel() < 16
            && match self {
                MidiControl::Cc { number, .. } | MidiControl::Note { number, .. } => *number < 128,
                MidiControl::PitchBend { .. } => true,
            }
    }
}

/// A short MIDI message (as Windows hands it over: status in the low
/// byte, then the two data bytes): its control and value. Note off is a
/// note with value 0. Other messages (clock, aftertouch...) are None.
pub fn decode(msg: u32) -> Option<(MidiControl, u16)> {
    let status = (msg & 0xFF) as u8;
    let (d1, d2) = (((msg >> 8) & 0x7F) as u8, ((msg >> 16) & 0x7F) as u16);
    let channel = status & 0x0F;
    match status & 0xF0 {
        0x80 => Some((MidiControl::Note { channel, number: d1 }, 0)),
        0x90 => Some((MidiControl::Note { channel, number: d1 }, d2)),
        0xB0 => Some((MidiControl::Cc { channel, number: d1 }, d2)),
        0xE0 => Some((MidiControl::PitchBend { channel }, d1 as u16 | d2 << 7)),
        _ => None,
    }
}

/// The message that sets a control to `value` (its light, its motor fader).
pub fn encode(control: MidiControl, value: u16) -> u32 {
    let v = value.min(control.max()) as u32;
    match control {
        MidiControl::Cc { channel, number } => 0xB0 | channel as u32 | (number as u32) << 8 | v << 16,
        MidiControl::Note { channel, number } => 0x90 | channel as u32 | (number as u32) << 8 | v << 16,
        MidiControl::PitchBend { channel } => 0xE0 | channel as u32 | (v & 0x7F) << 8 | (v >> 7) << 16,
    }
}

/// How a knob or fader moves.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ControlMode {
    /// Its position is the value (a fader, a knob with ends).
    #[default]
    Absolute,
    /// It sends steps up or down (an endless encoder).
    Relative,
}

/// What a control does.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum MidiAction {
    /// An input's or output's fader.
    Fader { target: Target },
    /// An input's pan.
    Pan { strip: StripId },
    /// Mute an input or output: each press switches it (lit while muted).
    Mute { target: Target },
    /// A macro button: held while the control is held (lit while it's lit).
    Macro { id: MacroId },
}

impl MidiAction {
    /// A fader or pan (a knob); otherwise a button.
    pub fn is_continuous(&self) -> bool {
        matches!(self, MidiAction::Fader { .. } | MidiAction::Pan { .. })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MidiMapping {
    pub id: MidiMapId,
    /// The controller's name, as Windows lists its input.
    pub device: String,
    pub control: MidiControl,
    pub action: MidiAction,
    /// Faders and pans: how the control moves.
    #[serde(default, skip_serializing_if = "is_absolute")]
    pub mode: ControlMode,
}

fn is_absolute(m: &ControlMode) -> bool {
    *m == ControlMode::Absolute
}

/// What a control's message does.
#[derive(Clone, Debug, PartialEq)]
pub enum MidiEffect {
    Command(Command),
    /// A macro button pushed down or let go.
    Macro { id: MacroId, down: bool },
}

/// A control's value as a fader level: the bottom is off, the rest covers
/// -60 to +12 dB as the window's faders do.
pub fn value_to_db(value: u16, max: u16) -> f32 {
    if value == 0 {
        return FADER_OFF_DB;
    }
    let n = (value - 1) as f32 / (max - 1) as f32;
    ((FADER_LOW_DB + n * (FADER_MAX_DB - FADER_LOW_DB)) * 100.0).round() / 100.0
}

/// A fader level as a control's value.
pub fn db_to_value(db: f32, max: u16) -> u16 {
    if db <= FADER_LOW_DB - 0.05 {
        return if db <= FADER_OFF_DB + 0.05 { 0 } else { 1 };
    }
    let n = ((db - FADER_LOW_DB) / (FADER_MAX_DB - FADER_LOW_DB)).clamp(0.0, 1.0);
    1 + (n * (max - 1) as f32).round() as u16
}

/// An endless encoder's step from one message: encoders send either "two's
/// complement" (1 up, 127 down) or "offset" (65 up, 63 down) values; the
/// smaller of the two readings is the one meant.
pub fn relative_step(value: u16) -> i32 {
    let v = (value & 0x7F) as i32;
    match v {
        1..=32 => v,
        33..=95 => v - 64,
        96..=127 => v - 128,
        _ => 0,
    }
}

/// A button control is down at half its range or more (note on, CC 127).
fn is_down(value: u16, max: u16) -> bool {
    value * 2 > max
}

impl MidiMapping {
    /// What a value from its control does now. `was_down`: whether the
    /// control was down before (a button acts on the change).
    pub fn effect(&self, config: &MixerConfig, value: u16, was_down: bool) -> Option<MidiEffect> {
        let max = self.control.max();
        let c = |command| Some(MidiEffect::Command(command));
        match &self.action {
            MidiAction::Fader { target } => {
                let now = match target {
                    Target::Strip(id) => config.strip(*id)?.fader_db,
                    Target::Bus(id) => config.bus(*id)?.fader_db,
                };
                let db = match self.mode {
                    ControlMode::Absolute => value_to_db(value, max),
                    ControlMode::Relative => {
                        let step = relative_step(value) as f32 * FADER_STEP_DB;
                        let from = if now <= FADER_LOW_DB && step > 0.0 { FADER_LOW_DB } else { now };
                        let to = (from + step).min(FADER_MAX_DB);
                        if to < FADER_LOW_DB {
                            FADER_OFF_DB
                        } else {
                            to
                        }
                    }
                };
                if db == now {
                    return None;
                }
                match target {
                    Target::Strip(strip) => c(Command::SetFader { strip: *strip, db }),
                    Target::Bus(bus) => c(Command::SetBusFader { bus: *bus, db }),
                }
            }
            MidiAction::Pan { strip } => {
                let now = config.strip(*strip)?.pan;
                let pan = match self.mode {
                    ControlMode::Absolute => {
                        // The middle value (64 of 127) is the centre.
                        let mid = (max as f32 + 1.0) / 2.0;
                        ((value as f32 - mid) / (if value as f32 >= mid { max as f32 - mid } else { mid })).clamp(-1.0, 1.0)
                    }
                    ControlMode::Relative => (now + relative_step(value) as f32 * PAN_STEP).clamp(-1.0, 1.0),
                };
                let pan = (pan * 100.0).round() / 100.0;
                (pan != now).then(|| MidiEffect::Command(Command::SetPan { strip: *strip, pan }))
            }
            MidiAction::Mute { target } => {
                if !is_down(value, max) || was_down {
                    return None;
                }
                match target {
                    Target::Strip(strip) => c(Command::SetMute { strip: *strip, on: !config.strip(*strip)?.mute }),
                    Target::Bus(bus) => c(Command::SetBusMute { bus: *bus, on: !config.bus(*bus)?.mute }),
                }
            }
            MidiAction::Macro { id } => {
                let down = is_down(value, max);
                (down != was_down).then_some(MidiEffect::Macro { id: *id, down })
            }
        }
    }

    /// Whether a value means "held down" (for the next message's `was_down`).
    pub fn is_down(&self, value: u16) -> bool {
        is_down(value, self.control.max())
    }

    /// The value its control should show now: a fader's or pan's position,
    /// a button's light. `lit`: whether its macro button is lit. None when
    /// what it controls is gone.
    pub fn feedback(&self, config: &MixerConfig, lit: impl Fn(MacroId) -> bool) -> Option<u16> {
        let max = self.control.max();
        let on = |b: bool| if b { max } else { 0 };
        Some(match &self.action {
            MidiAction::Fader { target } => db_to_value(
                match target {
                    Target::Strip(id) => config.strip(*id)?.fader_db,
                    Target::Bus(id) => config.bus(*id)?.fader_db,
                },
                max,
            ),
            MidiAction::Pan { strip } => {
                let pan = config.strip(*strip)?.pan;
                let mid = (max as f32 + 1.0) / 2.0;
                (mid + pan * if pan >= 0.0 { max as f32 - mid } else { mid }).round().clamp(0.0, max as f32) as u16
            }
            MidiAction::Mute { target } => on(match target {
                Target::Strip(id) => config.strip(*id)?.mute,
                Target::Bus(id) => config.bus(*id)?.mute,
            }),
            MidiAction::Macro { id } => {
                config.macros.iter().find(|m| m.id == *id)?;
                on(lit(*id))
            }
        })
    }

    /// Check a mapping from a client.
    pub fn check(&self) -> Result<(), String> {
        if !self.control.valid() {
            return Err("a MIDI control has channels 1–16 and numbers 0–127".into());
        }
        let n = self.device.trim().chars().count();
        if n == 0 || n > 64 {
            return Err("a MIDI mapping needs its controller's name (up to 64 characters)".into());
        }
        Ok(())
    }
}

/// What a mapping does, in words ("Mic's level", "Mute Music", "Press \"Talk\"").
pub fn describe(config: &MixerConfig, a: &MidiAction) -> String {
    let name = |t: Target| match t {
        Target::Strip(id) => config.strip(id).map(|s| s.name.clone()),
        Target::Bus(id) => config.bus(id).map(|b| b.name.clone()),
    };
    let gone = || "(removed)".to_string();
    match a {
        MidiAction::Fader { target } => format!("{}'s level", name(*target).unwrap_or_else(gone)),
        MidiAction::Pan { strip } => format!("{}'s pan", name(Target::Strip(*strip)).unwrap_or_else(gone)),
        MidiAction::Mute { target } => format!("Mute {}", name(*target).unwrap_or_else(gone)),
        MidiAction::Macro { id } => match config.macros.iter().find(|m| m.id == *id) {
            Some(m) => format!("Press \"{}\"", m.name),
            None => "Press a macro button (removed)".into(),
        },
    }
}

/// Mappings loaded from a file: valid ones, unique ids, at most
/// [`MAX_MAPPINGS`].
pub(crate) fn sanitize(list: &mut Vec<MidiMapping>) {
    let mut seen = std::collections::HashSet::new();
    list.retain(|m| m.check().is_ok() && seen.insert(m.id));
    list.truncate(MAX_MAPPINGS);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_decode_and_encode() {
        // Note on, channel 1, middle C, velocity 100.
        assert_eq!(decode(0x0064_3C90), Some((MidiControl::Note { channel: 0, number: 60 }, 100)));
        // Note off (and note on with velocity 0) are value 0.
        assert_eq!(decode(0x0040_3C80), Some((MidiControl::Note { channel: 0, number: 60 }, 0)));
        // CC 7 on channel 2 at 127.
        assert_eq!(decode(0x007F_07B1), Some((MidiControl::Cc { channel: 1, number: 7 }, 127)));
        // Pitch wheel at its centre (8192).
        assert_eq!(decode(0x0040_00E0), Some((MidiControl::PitchBend { channel: 0 }, 8192)));
        assert_eq!(decode(0xF8), None, "clock");
        assert_eq!(decode(0x0040_3CA0), None, "aftertouch");
        for (c, v) in [(MidiControl::Cc { channel: 3, number: 20 }, 99), (MidiControl::Note { channel: 9, number: 36 }, 127), (MidiControl::PitchBend { channel: 0 }, 12345)] {
            assert_eq!(decode(encode(c, v)), Some((c, v)));
        }
        assert_eq!(MidiControl::Note { channel: 9, number: 60 }.label(), "Note C4 (60), channel 10");
        assert_eq!(MidiControl::Cc { channel: 0, number: 7 }.label(), "CC 7, channel 1");
    }

    #[test]
    fn fader_values_and_encoder_steps() {
        assert_eq!(value_to_db(0, 127), FADER_OFF_DB);
        assert_eq!(value_to_db(1, 127), -60.0);
        assert_eq!(value_to_db(127, 127), 12.0);
        assert_eq!(value_to_db(106, 127), 0.0, "0 dB near the top, as on screen");
        for v in [0, 1, 50, 106, 127] {
            assert_eq!(db_to_value(value_to_db(v, 127), 127), v);
        }
        assert_eq!(db_to_value(-70.0, 127), 1, "under the scale but not off");
        assert_eq!(db_to_value(value_to_db(9000, 16383), 16383), 9000);
        // Two's complement and offset encoders.
        assert_eq!(relative_step(1), 1);
        assert_eq!(relative_step(127), -1);
        assert_eq!(relative_step(65), 1);
        assert_eq!(relative_step(63), -1);
        assert_eq!(relative_step(3), 3);
        assert_eq!(relative_step(125), -3);
        assert_eq!(relative_step(64), 0);
    }

    #[test]
    fn mappings_turn_values_into_commands() {
        let mut cfg = MixerConfig::default_layout();
        let mic = cfg.strips[0].id;
        let a1 = cfg.buses[0].id;
        cfg.apply(&Command::AddMacro { name: Some("Talk".into()) }).unwrap();
        let talk = cfg.macros[0].id;
        let map = |control, action, mode| MidiMapping { id: 1, device: "nanoKONTROL2".into(), control, action, mode };
        let cc = MidiControl::Cc { channel: 0, number: 0 };
        // An absolute fader.
        let fader = map(cc, MidiAction::Fader { target: Target::Strip(mic) }, ControlMode::Absolute);
        assert_eq!(fader.effect(&cfg, 106, false), None, "already at 0 dB");
        assert_eq!(fader.effect(&cfg, 1, false), Some(MidiEffect::Command(Command::SetFader { strip: mic, db: -60.0 })));
        // An encoder on the output: half a dB per step, off under -60.
        let enc = map(cc, MidiAction::Fader { target: Target::Bus(a1) }, ControlMode::Relative);
        assert_eq!(enc.effect(&cfg, 2, false), Some(MidiEffect::Command(Command::SetBusFader { bus: a1, db: 1.0 })));
        cfg.apply(&Command::SetBusFader { bus: a1, db: -60.0 }).unwrap();
        assert_eq!(enc.effect(&cfg, 127, false), Some(MidiEffect::Command(Command::SetBusFader { bus: a1, db: FADER_OFF_DB })));
        cfg.apply(&Command::SetBusFader { bus: a1, db: FADER_OFF_DB }).unwrap();
        assert_eq!(enc.effect(&cfg, 1, false), Some(MidiEffect::Command(Command::SetBusFader { bus: a1, db: -59.5 })), "up from off");
        assert_eq!(enc.feedback(&cfg, |_| false), Some(0));
        // A pan knob: the middle is the centre.
        let pan = map(cc, MidiAction::Pan { strip: mic }, ControlMode::Absolute);
        assert_eq!(pan.effect(&cfg, 64, false), None);
        assert_eq!(pan.effect(&cfg, 127, false), Some(MidiEffect::Command(Command::SetPan { strip: mic, pan: 1.0 })));
        assert_eq!(pan.effect(&cfg, 0, false), Some(MidiEffect::Command(Command::SetPan { strip: mic, pan: -1.0 })));
        assert_eq!(pan.feedback(&cfg, |_| false), Some(64));
        // A mute button switches on each press, not on letting go.
        let note = MidiControl::Note { channel: 0, number: 40 };
        let mute = map(note, MidiAction::Mute { target: Target::Strip(mic) }, ControlMode::Absolute);
        assert_eq!(mute.effect(&cfg, 127, false), Some(MidiEffect::Command(Command::SetMute { strip: mic, on: true })));
        assert_eq!(mute.effect(&cfg, 127, true), None, "still held");
        assert_eq!(mute.effect(&cfg, 0, true), None, "let go");
        assert_eq!(mute.feedback(&cfg, |_| false), Some(0));
        cfg.apply(&Command::SetMute { strip: mic, on: true }).unwrap();
        assert_eq!(mute.feedback(&cfg, |_| false), Some(127), "lit while muted");
        // A macro button follows the control: down, then up.
        let m = map(note, MidiAction::Macro { id: talk }, ControlMode::Absolute);
        assert_eq!(m.effect(&cfg, 100, false), Some(MidiEffect::Macro { id: talk, down: true }));
        assert_eq!(m.effect(&cfg, 0, true), Some(MidiEffect::Macro { id: talk, down: false }));
        assert_eq!(m.feedback(&cfg, |id| id == talk), Some(127));
        assert_eq!(describe(&cfg, &m.action), "Press \"Talk\"");
        // What it controls is gone: nothing happens, nothing is shown.
        cfg.apply(&Command::RemoveMacro { id: talk }).unwrap();
        assert_eq!(m.feedback(&cfg, |_| true), None);
        assert_eq!(describe(&cfg, &m.action), "Press a macro button (removed)");
        let gone = map(cc, MidiAction::Fader { target: Target::Strip(9999) }, ControlMode::Absolute);
        assert_eq!(gone.effect(&cfg, 50, false), None);
    }

    #[test]
    fn mapping_commands() {
        let mut cfg = MixerConfig::default_layout();
        let mic = cfg.strips[0].id;
        let m = MidiMapping { id: 0, device: " nanoKONTROL2 ".into(), control: MidiControl::Cc { channel: 0, number: 0 }, action: MidiAction::Fader { target: Target::Strip(mic) }, mode: ControlMode::Absolute };
        cfg.apply(&Command::AddMidiMapping { mapping: m.clone() }).unwrap();
        let added = cfg.midi[0].clone();
        assert!(added.id > 0 && added.device == "nanoKONTROL2", "a new id, the name trimmed");
        let again = MidiMapping { device: "nanoKONTROL2".into(), ..m.clone() };
        assert!(cfg.apply(&Command::AddMidiMapping { mapping: again }).unwrap_err().contains("already does something"));
        let padded = MidiMapping { device: "nanoKONTROL2  ".into(), ..m.clone() };
        assert!(cfg.apply(&Command::AddMidiMapping { mapping: padded.clone() }).is_err(), "spaces don't make it another controller");
        let other = MidiMapping { control: MidiControl::Cc { channel: 0, number: 1 }, ..padded };
        cfg.apply(&Command::AddMidiMapping { mapping: other }).unwrap();
        let second = cfg.midi[1].clone();
        assert!(cfg.apply(&Command::SetMidiMapping { mapping: MidiMapping { device: " nanoKONTROL2".into(), control: added.control, ..second.clone() } }).is_err(), "moved onto the first one's control");
        cfg.apply(&Command::RemoveMidiMapping { id: second.id }).unwrap();
        let enc = MidiMapping { mode: ControlMode::Relative, ..added.clone() };
        cfg.apply(&Command::SetMidiMapping { mapping: enc }).unwrap();
        assert_eq!(cfg.midi[0].mode, ControlMode::Relative);
        assert!(cfg.apply(&Command::SetMidiMapping { mapping: MidiMapping { id: 999, ..added.clone() } }).is_err());
        cfg.apply(&Command::RemoveMidiMapping { id: added.id }).unwrap();
        assert!(cfg.midi.is_empty());
        assert!(cfg.apply(&Command::RemoveMidiMapping { id: added.id }).is_err());
    }

    #[test]
    fn checks_and_json() {
        let ok = MidiMapping { id: 3, device: "X-Touch".into(), control: MidiControl::PitchBend { channel: 0 }, action: MidiAction::Fader { target: Target::Bus(2) }, mode: ControlMode::Absolute };
        assert!(ok.check().is_ok());
        assert!(MidiMapping { control: MidiControl::Cc { channel: 16, number: 1 }, ..ok.clone() }.check().is_err());
        assert!(MidiMapping { control: MidiControl::Note { channel: 0, number: 128 }, ..ok.clone() }.check().is_err());
        assert!(MidiMapping { device: " ".into(), ..ok.clone() }.check().is_err());
        let s = serde_json::to_string(&ok).unwrap();
        assert_eq!(s, r#"{"id":3,"device":"X-Touch","control":{"type":"pitch_bend","channel":0},"action":{"do":"fader","target":{"kind":"bus","id":2}}}"#);
        let mut list = vec![ok.clone(), ok.clone(), MidiMapping { id: 4, device: String::new(), ..ok.clone() }];
        sanitize(&mut list);
        assert_eq!(list, vec![ok], "a repeated id and a bad one dropped");
    }
}
