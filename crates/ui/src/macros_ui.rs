//! The Macros page: a grid of buttons (press to run, or edit), and an
//! editor that builds each button's actions from plain choices ("Mute an
//! input: Microphone"). A toggle's "off" actions are made automatically as
//! the opposite of each action that has one.

use std::collections::HashSet;

use slint::{Color, ComponentHandle, ModelRc, SharedString, VecModel};
use tidepool_proto::ipc::Request;
use tidepool_proto::macros::{Hotkey, MacroAction, MacroButton};
use tidepool_proto::model::{Command, MixerConfig, Target};

use crate::effects::{chain_preset_menu, preset_name};
use crate::{with_app, App, MacroTile, Store};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    MuteIn,
    UnmuteIn,
    MuteOut,
    UnmuteOut,
    RouteOn,
    RouteOff,
    InFader,
    OutFader,
    BypassOn,
    BypassOff,
    ChainPreset,
    RecStart,
    RecStop,
    LoadProfile,
}

pub const KINDS: [(Kind, &str); 14] = [
    (Kind::MuteIn, "Mute an input"),
    (Kind::UnmuteIn, "Unmute an input"),
    (Kind::MuteOut, "Mute an output"),
    (Kind::UnmuteOut, "Unmute an output"),
    (Kind::RouteOn, "Connect an input to an output"),
    (Kind::RouteOff, "Disconnect an input from an output"),
    (Kind::InFader, "Set an input's level"),
    (Kind::OutFader, "Set an output's level"),
    (Kind::BypassOn, "Bypass effects"),
    (Kind::BypassOff, "Stop bypassing effects"),
    (Kind::ChainPreset, "Load a chain preset"),
    (Kind::RecStart, "Start recording"),
    (Kind::RecStop, "Stop recording"),
    (Kind::LoadProfile, "Switch to a profile"),
];

const DEFAULT_COLOR: &str = "#3ddbb5";
const DB_MIN: f32 = -60.0;
const DB_MAX: f32 = 12.0;

/// What the first and second pickers list for a kind of action.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pick {
    None,
    Strips,
    Buses,
    Both,
    Presets,
    Profiles,
}

fn picks(kind: Kind) -> (Pick, Pick) {
    use Kind::*;
    match kind {
        MuteIn | UnmuteIn | InFader => (Pick::Strips, Pick::None),
        MuteOut | UnmuteOut | OutFader => (Pick::Buses, Pick::None),
        RouteOn | RouteOff => (Pick::Strips, Pick::Buses),
        BypassOn | BypassOff => (Pick::Both, Pick::None),
        ChainPreset => (Pick::Both, Pick::Presets),
        RecStart | RecStop => (Pick::None, Pick::None),
        LoadProfile => (Pick::Profiles, Pick::None),
    }
}

fn targets(cfg: &MixerConfig, p: Pick) -> Vec<(String, Target)> {
    let strips = cfg.strips.iter().map(|s| (s.name.clone(), Target::Strip(s.id)));
    let buses = cfg.buses.iter().map(|b| (b.name.clone(), Target::Bus(b.id)));
    match p {
        Pick::Strips => strips.collect(),
        Pick::Buses => buses.collect(),
        Pick::Both => strips.map(|(n, t)| (format!("Input: {n}"), t)).chain(buses.map(|(n, t)| (format!("Output: {n}"), t))).collect(),
        Pick::None | Pick::Presets | Pick::Profiles => Vec::new(),
    }
}

/// What a picker lists.
fn pick_names(cfg: &MixerConfig, p: Pick) -> Vec<String> {
    match p {
        Pick::Presets => chain_preset_menu(&cfg.presets).0,
        Pick::Profiles => cfg.profiles.list.iter().map(|p| p.name.clone()).collect(),
        p => targets(cfg, p).into_iter().map(|(n, _)| n).collect(),
    }
}

pub fn db_to_norm(db: f32) -> f32 {
    ((db - DB_MIN) / (DB_MAX - DB_MIN)).clamp(0.0, 1.0)
}

pub fn norm_to_db(n: f32) -> f32 {
    ((DB_MIN + n.clamp(0.0, 1.0) * (DB_MAX - DB_MIN)) * 2.0).round() / 2.0
}

/// The action the editor's choices make.
pub fn build(cfg: &MixerConfig, kind: Kind, t: usize, t2: usize, db: f32) -> Option<MacroAction> {
    let (p1, p2) = picks(kind);
    let first = targets(cfg, p1).get(t).map(|(_, t)| *t);
    let second = targets(cfg, p2).get(t2).map(|(_, t)| *t);
    let strip = |t: Option<Target>| match t {
        Some(Target::Strip(id)) => Some(id),
        _ => None,
    };
    let bus = |t: Option<Target>| match t {
        Some(Target::Bus(id)) => Some(id),
        _ => None,
    };
    let c = |command| Some(MacroAction::Command { command });
    match kind {
        Kind::MuteIn => c(Command::SetMute { strip: strip(first)?, on: true }),
        Kind::UnmuteIn => c(Command::SetMute { strip: strip(first)?, on: false }),
        Kind::MuteOut => c(Command::SetBusMute { bus: bus(first)?, on: true }),
        Kind::UnmuteOut => c(Command::SetBusMute { bus: bus(first)?, on: false }),
        Kind::RouteOn => c(Command::SetRoute { strip: strip(first)?, bus: bus(second)?, on: true, level_db: None }),
        Kind::RouteOff => c(Command::SetRoute { strip: strip(first)?, bus: bus(second)?, on: false, level_db: None }),
        Kind::InFader => c(Command::SetFader { strip: strip(first)?, db }),
        Kind::OutFader => c(Command::SetBusFader { bus: bus(first)?, db }),
        Kind::BypassOn => c(Command::SetChainBypass { target: first?, on: true }),
        Kind::BypassOff => c(Command::SetChainBypass { target: first?, on: false }),
        Kind::ChainPreset => {
            let preset = chain_preset_menu(&cfg.presets).1.get(t2).cloned()?;
            c(Command::LoadChainPreset { target: first?, preset })
        }
        Kind::RecStart => Some(MacroAction::StartRecording),
        Kind::RecStop => Some(MacroAction::StopRecording),
        Kind::LoadProfile => cfg.profiles.list.get(t).map(|p| MacroAction::LoadProfile { profile: p.id }),
    }
}

/// The action that undoes `a`, if there is one.
pub fn inverse(a: &MacroAction) -> Option<MacroAction> {
    let c = |command| Some(MacroAction::Command { command });
    match a {
        MacroAction::StartRecording => Some(MacroAction::StopRecording),
        MacroAction::StopRecording => Some(MacroAction::StartRecording),
        MacroAction::LoadProfile { .. } => None,
        MacroAction::Command { command } => match command {
            Command::SetMute { strip, on } => c(Command::SetMute { strip: *strip, on: !on }),
            Command::SetBusMute { bus, on } => c(Command::SetBusMute { bus: *bus, on: !on }),
            Command::SetRoute { strip, bus, on, .. } => c(Command::SetRoute { strip: *strip, bus: *bus, on: !on, level_db: None }),
            Command::SetChainBypass { target, on } => c(Command::SetChainBypass { target: *target, on: !on }),
            _ => None,
        },
    }
}

/// A toggle's "off" list: the opposite of each action, last first.
pub fn off_actions(actions: &[MacroAction]) -> Vec<MacroAction> {
    actions.iter().rev().filter_map(inverse).collect()
}

fn target_name(cfg: &MixerConfig, t: Target) -> String {
    match t {
        Target::Strip(id) => cfg.strip(id).map(|s| s.name.clone()),
        Target::Bus(id) => cfg.bus(id).map(|b| b.name.clone()),
    }
    .unwrap_or_else(|| "(removed)".into())
}

/// What an action does, in words.
pub fn describe(cfg: &MixerConfig, a: &MacroAction) -> String {
    let strip = |id| target_name(cfg, Target::Strip(id));
    let bus = |id| target_name(cfg, Target::Bus(id));
    match a {
        MacroAction::StartRecording => "Start recording".into(),
        MacroAction::StopRecording => "Stop recording".into(),
        MacroAction::LoadProfile { profile } => match cfg.profiles.get(*profile) {
            Some(p) => format!("Switch to the profile \"{}\"", p.name),
            None => "Switch to a profile (deleted)".into(),
        },
        MacroAction::Command { command } => match command {
            Command::SetMute { strip: s, on: true } => format!("Mute {}", strip(*s)),
            Command::SetMute { strip: s, on: false } => format!("Unmute {}", strip(*s)),
            Command::SetBusMute { bus: b, on: true } => format!("Mute {}", bus(*b)),
            Command::SetBusMute { bus: b, on: false } => format!("Unmute {}", bus(*b)),
            Command::SetRoute { strip: s, bus: b, on: true, .. } => format!("Connect {} to {}", strip(*s), bus(*b)),
            Command::SetRoute { strip: s, bus: b, on: false, .. } => format!("Disconnect {} from {}", strip(*s), bus(*b)),
            Command::SetFader { strip: s, db } => format!("{} to {db:+.1} dB", strip(*s)),
            Command::SetBusFader { bus: b, db } => format!("{} to {db:+.1} dB", bus(*b)),
            Command::SetChainBypass { target, on: true } => format!("Bypass {}'s effects", target_name(cfg, *target)),
            Command::SetChainBypass { target, on: false } => format!("Stop bypassing {}'s effects", target_name(cfg, *target)),
            Command::LoadChainPreset { target, preset } => format!("Load \"{}\" on {}", preset_name(&cfg.presets, preset), target_name(cfg, *target)),
            other => {
                // Made through the API: its command name.
                let name = serde_json::to_value(other).ok().and_then(|v| v.get("cmd").and_then(|c| c.as_str()).map(String::from)).unwrap_or_default();
                format!("Other: {name}")
            }
        },
    }
}

/// A key name from the window's key event text (Slint key codes).
pub fn key_name(text: &str) -> Option<String> {
    let mut chars = text.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let named = match c as u32 {
        n @ 0xF704..=0xF71B => return Some(format!("F{}", n - 0xF704 + 1)),
        0xF700 => "Up",
        0xF701 => "Down",
        0xF702 => "Left",
        0xF703 => "Right",
        0xF727 => "Insert",
        0xF729 => "Home",
        0xF72B => "End",
        0xF72C => "PageUp",
        0xF72D => "PageDown",
        0xF72F => "ScrollLock",
        0xF730 => "Pause",
        0x7F => "Delete",
        0x20 => "Space",
        _ if c.is_ascii_alphanumeric() => return Some(c.to_ascii_uppercase().to_string()),
        // Shift with a digit (US layout).
        _ => return ")!@#$%^&*(".find(c).map(|i| i.to_string()),
    };
    Some(named.to_string())
}

fn color_of(s: &str) -> Color {
    let hex = if s.len() == 7 { &s[1..] } else { &DEFAULT_COLOR[1..] };
    let v = u32::from_str_radix(hex, 16).unwrap_or(0x3ddbb5);
    Color::from_rgb_u8((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

fn strings(v: Vec<String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(v.into_iter().map(SharedString::from).collect::<Vec<_>>()))
}

/// The Macros page's own state in the app.
#[derive(Default)]
pub struct MacroUi {
    pub editing: bool,
    pub sel: Option<u32>,
    pub select_last: bool,
    pub kind: usize,
    pub target: usize,
    pub target2: usize,
    pub db: f32,
    pub capturing: bool,
    pub note: String,
    pub hotkey_note: String,
    /// Buttons switched to "toggle" that have no action to undo yet.
    pub toggle_intent: HashSet<u32>,
}

impl App {
    fn macro_sel(&self) -> Option<MacroButton> {
        let id = self.mu.sel?;
        self.config.as_ref()?.macros.iter().find(|m| m.id == id).cloned()
    }

    fn macro_is_toggle(&self, m: &MacroButton) -> bool {
        m.is_toggle() || self.mu.toggle_intent.contains(&m.id)
    }

    /// Send a changed definition of the selected button.
    fn edit_macro(&mut self, f: impl FnOnce(&mut MacroButton)) {
        let Some(mut m) = self.macro_sel() else { return };
        f(&mut m);
        self.cmd(Command::SetMacro { button: m });
    }

    /// Edit the actions; a toggle's "off" list follows.
    fn edit_actions(&mut self, f: impl FnOnce(&mut Vec<MacroAction>)) {
        let Some(m) = self.macro_sel() else { return };
        let toggle = self.macro_is_toggle(&m);
        self.edit_macro(|m| {
            f(&mut m.actions);
            m.off_actions = if toggle { off_actions(&m.actions) } else { Vec::new() };
        });
    }

    pub(crate) fn refresh_macros(&mut self) {
        let Some(ui) = self.ui() else { return };
        let store = ui.global::<Store>();
        let Some(cfg) = self.config.as_ref() else {
            store.set_macro_tiles(ModelRc::default());
            return;
        };
        if self.mu.select_last {
            self.mu.select_last = false;
            self.mu.sel = cfg.macros.last().map(|m| m.id);
        }
        if self.mu.sel.is_some_and(|id| !cfg.macros.iter().any(|m| m.id == id)) {
            self.mu.sel = None;
        }
        let rec = self.status.recording.as_ref().is_some_and(|r| r.active);
        let problem = |id: u32| self.status.macros.iter().find(|s| s.id == id).and_then(|s| s.hotkey_error.clone());
        let tiles: Vec<MacroTile> = cfg
            .macros
            .iter()
            .map(|m| MacroTile {
                id: m.id as i32,
                name: m.name.clone().into(),
                hotkey: m.hotkey.as_ref().map(|h| h.label()).unwrap_or_default().into(),
                lit: m.is_on(cfg, rec),
                toggle: m.is_toggle() || self.mu.toggle_intent.contains(&m.id),
                color: color_of(&m.color),
                problem: problem(m.id).unwrap_or_default().into(),
                selected: self.mu.editing && self.mu.sel == Some(m.id),
            })
            .collect();
        store.set_macro_tiles(ModelRc::new(VecModel::from(tiles)));
        store.set_macro_editing(self.mu.editing);
        let sel = self.mu.sel.and_then(|id| cfg.macros.iter().find(|m| m.id == id));
        store.set_macro_has_sel(sel.is_some());
        let Some(m) = sel else { return };
        let toggle = m.is_toggle() || self.mu.toggle_intent.contains(&m.id);
        store.set_macro_name(m.name.clone().into());
        store.set_macro_color(color_of(&m.color));
        store.set_macro_toggle(toggle);
        store.set_macro_hotkey(m.hotkey.as_ref().map(|h| h.label()).unwrap_or_default().into());
        store.set_macro_capturing(self.mu.capturing);
        let hk_note = if self.mu.capturing {
            "Press a key with Ctrl, Alt or Win (F13–F24, Pause and media keys work alone). Esc cancels.".to_string()
        } else if !self.mu.hotkey_note.is_empty() {
            self.mu.hotkey_note.clone()
        } else if m.hotkey.is_some() && !cfg.features.hotkeys {
            "Hotkeys are switched off (Settings → Features), so this one does nothing for now.".into()
        } else if let Some(p) = problem(m.id) {
            format!("Not working: {p}.")
        } else if m.hotkey.is_some() {
            "Works in any app, even with this window closed.".into()
        } else {
            String::new()
        };
        store.set_macro_hotkey_note(hk_note.into());
        store.set_macro_actions(strings(m.actions.iter().map(|a| describe(cfg, a)).collect()));
        let mut note = self.mu.note.clone();
        if toggle && !m.actions.is_empty() && m.off_actions.is_empty() {
            note = "None of these actions can be undone, so this button works as a push button.".into();
        }
        store.set_macro_note(note.into());
        store.set_macro_kinds(strings(KINDS.iter().map(|(_, l)| l.to_string()).collect()));
        let kind = KINDS[self.mu.kind.min(KINDS.len() - 1)].0;
        store.set_macro_kind(self.mu.kind as i32);
        let (p1, p2) = picks(kind);
        store.set_macro_show_target(p1 != Pick::None);
        store.set_macro_targets(strings(pick_names(cfg, p1)));
        store.set_macro_target(self.mu.target as i32);
        store.set_macro_show_target2(p2 != Pick::None);
        store.set_macro_targets2(strings(pick_names(cfg, p2)));
        store.set_macro_target2(self.mu.target2 as i32);
        store.set_macro_show_value(matches!(kind, Kind::InFader | Kind::OutFader));
        store.set_macro_value_norm(db_to_norm(self.mu.db));
        store.set_macro_value_text(format!("{:+.1} dB", self.mu.db).into());
    }
}

impl App {
    /// --dev-demo-macros (with --dev-demo-mix): sample buttons, one lit, one
    /// with a hotkey, and the first open in the editor.
    pub(crate) fn add_demo_macros(&mut self) {
        if !self.demo {
            return;
        }
        let Some(cfg) = self.config.as_mut() else { return };
        let (Some(mic), Some(a1)) = (cfg.strips.first().map(|s| s.id), cfg.buses.first().map(|b| b.id)) else { return };
        let c = |command| MacroAction::Command { command };
        let specs: Vec<(&str, &str, Vec<MacroAction>, bool, Option<Hotkey>)> = vec![
            ("Mute mic", "#f27a8c", vec![c(Command::SetMute { strip: mic, on: true })], true, Some(Hotkey { key: "M".into(), ctrl: true, alt: true, shift: false, win: false })),
            ("Music to stream", "#4cb8f5", vec![c(Command::SetRoute { strip: mic, bus: a1, on: true, level_db: None })], true, None),
            ("Talk mode", "#b48cf2", vec![c(Command::SetBusFader { bus: a1, db: -12.0 }), c(Command::SetChainBypass { target: Target::Strip(mic), on: false })], false, Some(Hotkey { key: "F13".into(), ctrl: false, alt: false, shift: false, win: false })),
            ("Record", "#f2a65a", vec![MacroAction::StartRecording], true, None),
        ];
        for (name, color, actions, toggle, hotkey) in specs {
            let _ = cfg.apply(&Command::AddMacro { name: Some(name.into()) });
            let Some(mut m) = cfg.macros.last().cloned() else { return };
            m.color = color.into();
            m.off_actions = if toggle { off_actions(&actions) } else { Vec::new() };
            m.actions = actions;
            m.hotkey = hotkey;
            let _ = cfg.apply(&Command::SetMacro { button: m });
        }
        self.mu.sel = cfg.macros.first().map(|m| m.id);
    }
}

pub fn connect(store: &Store) {
    store.on_macro_add(|| {
        with_app(|a| {
            a.mu.editing = true;
            a.mu.select_last = true;
            a.mu.note.clear();
            a.cmd(Command::AddMacro { name: None });
            a.refresh_macros();
        });
    });
    store.on_macro_press(|id| {
        with_app(|a| {
            if !a.demo {
                a.send(Request::RunMacro { id: id as u32 });
            }
        });
    });
    store.on_macro_edit_toggle(|| {
        with_app(|a| {
            a.mu.editing = !a.mu.editing;
            a.mu.capturing = false;
            a.mu.note.clear();
            a.refresh_macros();
        });
    });
    store.on_macro_select(|id| {
        with_app(|a| {
            a.mu.sel = Some(id as u32);
            a.mu.capturing = false;
            a.mu.note.clear();
            a.mu.hotkey_note.clear();
            a.refresh_macros();
        });
    });
    store.on_macro_rename(|n| {
        with_app(|a| a.edit_macro(|m| m.name = n.trim().to_string()));
    });
    store.on_macro_color_set(|c| {
        with_app(|a| a.edit_macro(|m| m.color = format!("#{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue())));
    });
    store.on_macro_toggle_flip(|| {
        with_app(|a| {
            let Some(m) = a.macro_sel() else { return };
            let now = !a.macro_is_toggle(&m);
            if now {
                a.mu.toggle_intent.insert(m.id);
            } else {
                a.mu.toggle_intent.remove(&m.id);
            }
            a.edit_macro(|m| m.off_actions = if now { off_actions(&m.actions) } else { Vec::new() });
            a.refresh_macros();
        });
    });
    store.on_macro_hotkey_start(|| {
        with_app(|a| {
            a.mu.capturing = true;
            a.mu.hotkey_note.clear();
            a.refresh_macros();
        });
    });
    store.on_macro_hotkey_cancel(|| {
        with_app(|a| {
            a.mu.capturing = false;
            a.refresh_macros();
        });
    });
    store.on_macro_hotkey_key(|text, ctrl, alt, shift, win| {
        with_app(|a| {
            // Modifier keys on their own: wait for the real key.
            let Some(key) = key_name(text.as_str()) else { return };
            let h = Hotkey { key, ctrl, alt, shift, win };
            match h.check() {
                Ok(()) => {
                    a.mu.capturing = false;
                    a.mu.hotkey_note.clear();
                    a.edit_macro(|m| m.hotkey = Some(h));
                }
                Err(e) => a.mu.hotkey_note = crate::effects::capitalized(&e),
            }
            a.refresh_macros();
        });
    });
    store.on_macro_hotkey_clear(|| {
        with_app(|a| {
            a.mu.hotkey_note.clear();
            a.edit_macro(|m| m.hotkey = None);
        });
    });
    store.on_macro_kind_set(|i| {
        with_app(|a| {
            a.mu.kind = (i.max(0) as usize).min(KINDS.len() - 1);
            a.mu.target = 0;
            a.mu.target2 = 0;
            a.refresh_macros();
        });
    });
    store.on_macro_target_set(|i| {
        with_app(|a| {
            a.mu.target = i.max(0) as usize;
            a.refresh_macros();
        });
    });
    store.on_macro_target2_set(|i| {
        with_app(|a| {
            a.mu.target2 = i.max(0) as usize;
            a.refresh_macros();
        });
    });
    store.on_macro_value_set(|n| {
        with_app(|a| {
            a.mu.db = norm_to_db(n);
            a.refresh_macros();
        });
    });
    store.on_macro_action_add(|| {
        with_app(|a| {
            let Some(cfg) = a.config.as_ref() else { return };
            let kind = KINDS[a.mu.kind.min(KINDS.len() - 1)].0;
            match build(cfg, kind, a.mu.target, a.mu.target2, a.mu.db) {
                Some(action) => {
                    a.mu.note.clear();
                    a.edit_actions(|v| v.push(action));
                }
                None => {
                    a.mu.note = "Pick what it applies to first.".into();
                    a.refresh_macros();
                }
            }
        });
    });
    store.on_macro_action_remove(|i| {
        with_app(|a| {
            a.edit_actions(|v| {
                if (i as usize) < v.len() {
                    v.remove(i as usize);
                }
            })
        });
    });
    store.on_macro_delete(|| {
        with_app(|a| {
            if let Some(id) = a.mu.sel.take() {
                a.cmd(Command::RemoveMacro { id });
            }
            a.refresh_macros();
        });
    });
    store.on_macro_move(|delta| {
        with_app(|a| {
            let (Some(id), Some(cfg)) = (a.mu.sel, a.config.as_ref()) else { return };
            let Some(pos) = cfg.macros.iter().position(|m| m.id == id) else { return };
            let to = (pos as i32 + delta).clamp(0, cfg.macros.len() as i32 - 1) as usize;
            if to != pos {
                a.cmd(Command::MoveMacro { id, to_index: to });
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_from_choices_and_back() {
        let mut cfg = MixerConfig::default_layout();
        let mic = cfg.strips[0].clone();
        let a1 = cfg.buses[0].clone();
        // "Mute an input: Microphone" and its opposite.
        let mute = build(&cfg, Kind::MuteIn, 0, 0, 0.0).unwrap();
        assert_eq!(describe(&cfg, &mute), format!("Mute {}", mic.name));
        assert_eq!(describe(&cfg, &inverse(&mute).unwrap()), format!("Unmute {}", mic.name));
        let route = build(&cfg, Kind::RouteOn, 0, 0, 0.0).unwrap();
        assert_eq!(describe(&cfg, &route), format!("Connect {} to {}", mic.name, a1.name));
        let fader = build(&cfg, Kind::OutFader, 0, 0, -6.0).unwrap();
        assert_eq!(describe(&cfg, &fader), format!("{} to -6.0 dB", a1.name));
        assert_eq!(inverse(&fader), None, "a level has no opposite");
        // The bypass picker lists inputs, then outputs.
        let bypass = build(&cfg, Kind::BypassOn, cfg.strips.len(), 0, 0.0).unwrap();
        assert_eq!(describe(&cfg, &bypass), format!("Bypass {}'s effects", a1.name));
        let preset = build(&cfg, Kind::ChainPreset, 0, 0, 0.0).unwrap();
        assert!(describe(&cfg, &preset).starts_with("Load \""));
        assert_eq!(build(&cfg, Kind::RouteOn, 99, 0, 0.0), None, "nothing picked");
        // A toggle's off list: opposites, last first, skipping the level.
        let off = off_actions(&[mute.clone(), fader, route.clone(), MacroAction::StartRecording]);
        assert_eq!(off, vec![MacroAction::StopRecording, inverse(&route).unwrap(), inverse(&mute).unwrap()]);
        // A removed strip.
        cfg.apply(&Command::RemoveStrip { strip: mic.id }).unwrap();
        assert_eq!(describe(&cfg, &mute), "Mute (removed)");
        let other = MacroAction::Command { command: Command::SetPan { strip: 1, pan: 0.0 } };
        assert_eq!(describe(&cfg, &other), "Other: set_pan");
        // "Switch to a profile": the picker lists profiles; no opposite.
        assert_eq!(build(&cfg, Kind::LoadProfile, 0, 0, 0.0), None, "no profiles yet");
        cfg.profiles.add("Music").unwrap();
        let gaming = cfg.profiles.add("Gaming").unwrap();
        assert_eq!(pick_names(&cfg, picks(Kind::LoadProfile).0), ["Music", "Gaming"]);
        let switch = build(&cfg, Kind::LoadProfile, 1, 0, 0.0).unwrap();
        assert_eq!(switch, MacroAction::LoadProfile { profile: gaming });
        assert_eq!(describe(&cfg, &switch), "Switch to the profile \"Gaming\"");
        assert_eq!(inverse(&switch), None);
        cfg.profiles.list.retain(|p| p.id != gaming);
        assert_eq!(describe(&cfg, &switch), "Switch to a profile (deleted)");
    }

    #[test]
    fn keys_and_levels() {
        assert_eq!(key_name("m").as_deref(), Some("M"));
        assert_eq!(key_name("\u{F710}").as_deref(), Some("F13"));
        assert_eq!(key_name("\u{F730}").as_deref(), Some("Pause"));
        assert_eq!(key_name("!").as_deref(), Some("1"));
        assert_eq!(key_name("\u{0010}"), None, "Shift on its own");
        assert_eq!(key_name(""), None);
        assert_eq!(norm_to_db(db_to_norm(-6.0)), -6.0);
        assert_eq!(norm_to_db(0.0), -60.0);
        assert_eq!(norm_to_db(1.0), 12.0);
    }
}
