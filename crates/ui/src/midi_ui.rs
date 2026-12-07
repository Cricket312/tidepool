//! Settings → MIDI: the controllers Windows lists, what each mapped control
//! does, and learning a new one (pick what it should do, press Learn, move
//! a control on the controller). The engine opens the controllers and does
//! the work.

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use tidepool_proto::ipc::{MidiPort, Request};
use tidepool_proto::midi::{describe, ControlMode, MidiAction, MidiControl, MidiMapping};
use tidepool_proto::model::{Command, MixerConfig, Target};

use crate::{with_app, App, AppWindow, Midi, MidiRow};

/// What a new mapping does, as the first picker lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Level,
    Pan,
    Mute,
    Macro,
}

const KINDS: [(Kind, &str); 4] = [(Kind::Level, "Level (fader or knob)"), (Kind::Pan, "Pan (knob)"), (Kind::Mute, "Mute (button)"), (Kind::Macro, "Macro button (button)")];

/// The window's own state for MIDI.
#[derive(Default)]
pub struct MidiUi {
    kind: usize,
    target: usize,
    learning: bool,
    inputs: Vec<MidiPort>,
    /// What the last action did.
    note: String,
}

/// What the second picker lists for a kind, and the action each makes.
fn choices(cfg: &MixerConfig, kind: Kind) -> Vec<(String, MidiAction)> {
    let strips = cfg.strips.iter().map(|s| (s.name.clone(), Target::Strip(s.id)));
    let buses = cfg.buses.iter().map(|b| (b.name.clone(), Target::Bus(b.id)));
    let both = || strips.clone().map(|(n, t)| (format!("Input: {n}"), t)).chain(buses.clone().map(|(n, t)| (format!("Output: {n}"), t)));
    match kind {
        Kind::Level => both().map(|(n, target)| (n, MidiAction::Fader { target })).collect(),
        Kind::Mute => both().map(|(n, target)| (n, MidiAction::Mute { target })).collect(),
        Kind::Pan => cfg.strips.iter().map(|s| (s.name.clone(), MidiAction::Pan { strip: s.id })).collect(),
        Kind::Macro => cfg.macros.iter().map(|m| (m.name.clone(), MidiAction::Macro { id: m.id })).collect(),
    }
}

/// The controllers line: names, which are in use, which failed.
fn devices_text(inputs: &[MidiPort]) -> String {
    if inputs.is_empty() {
        return "No MIDI controllers found. Plug one in: it shows up here within a few seconds.".into();
    }
    let parts: Vec<String> = inputs
        .iter()
        .map(|p| match (&p.error, p.open) {
            (Some(e), _) => format!("{} (not available: {e})", p.name),
            (None, true) => format!("{} (in use)", p.name),
            (None, false) => p.name.clone(),
        })
        .collect();
    format!("Controllers: {}.", parts.join(", "))
}

/// A mapping's control, in words: "nanoKONTROL2 · CC 0, channel 1".
fn control_text(m: &MidiMapping) -> String {
    format!("{} · {}", m.device, m.control.label())
}

fn strings(v: Vec<String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(v.into_iter().map(SharedString::from).collect::<Vec<_>>()))
}

impl App {
    pub(crate) fn refresh_midi(&mut self) {
        let Some(ui) = self.ui() else { return };
        let g = ui.global::<Midi>();
        let Some(cfg) = self.config.as_ref() else { return };
        let rows: Vec<MidiRow> = cfg
            .midi
            .iter()
            .map(|m| MidiRow {
                id: m.id as i32,
                control: control_text(m).into(),
                action: describe(cfg, &m.action).into(),
                continuous: m.action.is_continuous(),
                relative: m.mode == ControlMode::Relative,
            })
            .collect();
        g.set_rows(crate::reuse_model(g.get_rows(), rows));
        g.set_devices(devices_text(&self.mi.inputs).into());
        let note = if !cfg.features.midi {
            "MIDI is switched off (Settings → Features below): no controller is opened.".to_string()
        } else {
            self.mi.note.clone()
        };
        g.set_note(note.into());
        g.set_kinds(strings(KINDS.iter().map(|(_, l)| l.to_string()).collect()));
        let kind = KINDS[self.mi.kind.min(KINDS.len() - 1)].0;
        g.set_kind(self.mi.kind as i32);
        let list = choices(cfg, kind);
        g.set_targets(strings(list.iter().map(|(n, _)| n.clone()).collect()));
        g.set_target(self.mi.target.min(list.len().saturating_sub(1)) as i32);
        g.set_learning(self.mi.learning);
    }

    /// The engine's list of controllers (and whether it's learning).
    pub(crate) fn on_midi_ports(&mut self, inputs: Vec<MidiPort>, learning: bool) {
        self.mi.inputs = inputs;
        self.mi.learning = learning;
        self.refresh_midi();
    }

    /// A control was moved while learning: map it to what's picked.
    pub(crate) fn on_midi_learned(&mut self, device: String, control: MidiControl) {
        self.mi.learning = false;
        let Some(cfg) = self.config.as_ref() else { return };
        let kind = KINDS[self.mi.kind.min(KINDS.len() - 1)].0;
        let Some((name, action)) = choices(cfg, kind).into_iter().nth(self.mi.target) else {
            self.mi.note = "Pick what the control should do first.".into();
            self.refresh_midi();
            return;
        };
        if let Some(m) = cfg.midi.iter().find(|m| m.device == device && m.control == control) {
            self.mi.note = format!("{} already does this: {}. Remove it first to change it.", control_text(m), describe(cfg, &m.action));
            self.refresh_midi();
            return;
        }
        let mapping = MidiMapping { id: 0, device: device.clone(), control, action, mode: ControlMode::Absolute };
        self.mi.note = format!("{} now controls {name}.", control_text(&mapping));
        self.cmd(Command::AddMidiMapping { mapping });
        self.refresh_midi();
    }

    fn set_midi_mode(&mut self, id: u32, relative: bool) {
        let Some(m) = self.config.as_ref().and_then(|c| c.midi.iter().find(|m| m.id == id)).cloned() else { return };
        let mode = if relative { ControlMode::Relative } else { ControlMode::Absolute };
        if m.mode != mode {
            self.cmd(Command::SetMidiMapping { mapping: MidiMapping { mode, ..m } });
        }
    }
}

fn with_midi(f: impl FnOnce(&mut App)) {
    with_app(|a| {
        f(a);
        a.refresh_midi();
    });
}

pub fn connect(ui: &AppWindow) {
    let g = ui.global::<Midi>();
    g.on_kind_set(|i| {
        with_midi(|a| {
            a.mi.kind = (i.max(0) as usize).min(KINDS.len() - 1);
            a.mi.target = 0;
        })
    });
    g.on_target_set(|i| with_midi(|a| a.mi.target = i.max(0) as usize));
    g.on_learn(|on| {
        with_midi(|a| {
            a.mi.note.clear();
            a.mi.learning = on;
            a.send(Request::MidiLearn { on });
        })
    });
    g.on_mode_set(|id, relative| with_midi(|a| a.set_midi_mode(id as u32, relative)));
    g.on_remove(|id| {
        with_midi(|a| {
            a.mi.note.clear();
            a.cmd(Command::RemoveMidiMapping { id: id as u32 });
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_and_texts() {
        let mut cfg = MixerConfig::default_layout();
        let (mic, a1) = (cfg.strips[0].clone(), cfg.buses[0].clone());
        let level = choices(&cfg, Kind::Level);
        assert_eq!(level.len(), cfg.strips.len() + cfg.buses.len(), "inputs, then outputs");
        assert_eq!(level[0], (format!("Input: {}", mic.name), MidiAction::Fader { target: Target::Strip(mic.id) }));
        assert_eq!(level[cfg.strips.len()].1, MidiAction::Fader { target: Target::Bus(a1.id) });
        assert_eq!(choices(&cfg, Kind::Pan).len(), cfg.strips.len(), "inputs only");
        assert!(choices(&cfg, Kind::Macro).is_empty());
        cfg.apply(&Command::AddMacro { name: Some("Talk".into()) }).unwrap();
        assert_eq!(choices(&cfg, Kind::Macro)[0].0, "Talk");
        assert_eq!(devices_text(&[]), "No MIDI controllers found. Plug one in: it shows up here within a few seconds.");
        let ports = vec![
            MidiPort { name: "nanoKONTROL2".into(), open: true, error: None },
            MidiPort { name: "Keys".into(), open: false, error: Some("another app is using it".into()) },
            MidiPort { name: "Pads".into(), open: false, error: None },
        ];
        assert_eq!(devices_text(&ports), "Controllers: nanoKONTROL2 (in use), Keys (not available: another app is using it), Pads.");
        let m = MidiMapping { id: 1, device: "nanoKONTROL2".into(), control: MidiControl::Cc { channel: 0, number: 16 }, action: MidiAction::Pan { strip: mic.id }, mode: ControlMode::Absolute };
        assert_eq!(control_text(&m), "nanoKONTROL2 · CC 16, channel 1");
        assert_eq!(describe(&cfg, &m.action), format!("{}'s pan", mic.name));
    }
}
