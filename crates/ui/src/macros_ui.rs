//! The Macros page: a grid of buttons (press to run, or edit), and an
//! editor that builds each button's actions from plain choices ("Mute an
//! input: Microphone"). A toggle's "off" actions (a hold button's "let go"
//! ones) are made automatically as the opposite of each action that has one.
//! A button can also press itself while a level is over a threshold.

use std::collections::HashSet;
use std::rc::Rc;

use slint::{Color, ComponentHandle, ModelRc, SharedString, VecModel};
use tidepool_proto::ipc::{DeviceInfo, Flow, MeterFrame, Request};
use tidepool_proto::macros::{Hotkey, LevelTrigger, MacroAction, MacroButton};
use tidepool_proto::model::{BusOutput, Command, MixerConfig, OutputChannels, Target};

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
    OutDevice,
    BypassOn,
    BypassOff,
    ChainPreset,
    RecStart,
    RecStop,
    LoadProfile,
    Wait,
    Restart,
}

pub const KINDS: [(Kind, &str); 17] = [
    (Kind::MuteIn, "Mute an input"),
    (Kind::UnmuteIn, "Unmute an input"),
    (Kind::MuteOut, "Mute an output"),
    (Kind::UnmuteOut, "Unmute an output"),
    (Kind::RouteOn, "Connect an input to an output"),
    (Kind::RouteOff, "Disconnect an input from an output"),
    (Kind::InFader, "Set an input's level"),
    (Kind::OutFader, "Set an output's level"),
    (Kind::OutDevice, "Change an output's device"),
    (Kind::BypassOn, "Bypass effects"),
    (Kind::BypassOff, "Stop bypassing effects"),
    (Kind::ChainPreset, "Load a chain preset"),
    (Kind::RecStart, "Start recording"),
    (Kind::RecStop, "Stop recording"),
    (Kind::LoadProfile, "Switch to a profile"),
    (Kind::Wait, "Wait"),
    (Kind::Restart, "Restart the audio engine"),
];

/// The kinds of button, as the editor lists them.
const MODE_PUSH: usize = 0;
const MODE_TOGGLE: usize = 1;
const MODE_HOLD: usize = 2;

const DEFAULT_COLOR: &str = "#3ddbb5";
const DB_MIN: f32 = -60.0;
const DB_MAX: f32 = 12.0;
/// The waits the editor offers.
const WAITS_MS: [u32; 19] = [100, 250, 500, 750, 1000, 1500, 2000, 3000, 5000, 7500, 10_000, 15_000, 20_000, 30_000, 45_000, 60_000, 120_000, 300_000, 600_000];
const DEFAULT_WAIT_MS: u32 = 1000;
/// How long a level must stay under its threshold before the button is let go.
const RELEASES_MS: [u32; 12] = [50, 100, 200, 300, 500, 750, 1000, 1500, 2000, 3000, 5000, 10_000];
/// A level trigger's threshold slider and level bar: -60 to 0 dBFS.
const TRIG_MIN_DB: f32 = -60.0;

/// What the first and second pickers list for a kind of action.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pick {
    None,
    Strips,
    Buses,
    Both,
    Presets,
    Profiles,
    Devices,
}

fn picks(kind: Kind) -> (Pick, Pick) {
    use Kind::*;
    match kind {
        MuteIn | UnmuteIn | InFader => (Pick::Strips, Pick::None),
        MuteOut | UnmuteOut | OutFader => (Pick::Buses, Pick::None),
        OutDevice => (Pick::Buses, Pick::Devices),
        RouteOn | RouteOff => (Pick::Strips, Pick::Buses),
        BypassOn | BypassOff => (Pick::Both, Pick::None),
        ChainPreset => (Pick::Both, Pick::Presets),
        RecStart | RecStop | Wait | Restart => (Pick::None, Pick::None),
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
        Pick::None | Pick::Presets | Pick::Profiles | Pick::Devices => Vec::new(),
    }
}

/// Playback devices an output can change to: the Windows default first
/// (it follows Windows), then each device (cables are outputs of their own).
fn device_choices(devices: &[DeviceInfo]) -> Vec<(String, Option<String>)> {
    let mut v = vec![("Windows default".to_string(), None)];
    v.extend(devices.iter().filter(|d| d.flow == Flow::Render && d.cable.is_none()).map(|d| (d.name.clone(), Some(d.id.clone()))));
    v
}

/// What a picker lists.
fn pick_names(cfg: &MixerConfig, devices: &[DeviceInfo], p: Pick) -> Vec<String> {
    match p {
        Pick::Presets => chain_preset_menu(&cfg.presets).0,
        Pick::Profiles => cfg.profiles.list.iter().map(|p| p.name.clone()).collect(),
        Pick::Devices => device_choices(devices).into_iter().map(|(n, _)| n).collect(),
        p => targets(cfg, p).into_iter().map(|(n, _)| n).collect(),
    }
}

pub fn db_to_norm(db: f32) -> f32 {
    ((db - DB_MIN) / (DB_MAX - DB_MIN)).clamp(0.0, 1.0)
}

pub fn norm_to_db(n: f32) -> f32 {
    ((DB_MIN + n.clamp(0.0, 1.0) * (DB_MAX - DB_MIN)) * 2.0).round() / 2.0
}

/// A slider over a list of steps: the step nearest `n` (0..1).
fn step_of(steps: &[u32], n: f32) -> u32 {
    steps[((n.clamp(0.0, 1.0) * (steps.len() - 1) as f32).round() as usize).min(steps.len() - 1)]
}

/// Where `v` sits on a slider over a list of steps.
fn norm_of(steps: &[u32], v: u32) -> f32 {
    let i = steps.iter().position(|s| *s >= v).unwrap_or(steps.len() - 1);
    i as f32 / (steps.len() - 1) as f32
}

/// "750 ms", "1.5 s", "2 min", "1 min 30 s".
pub fn duration_text(ms: u32) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        if ms.is_multiple_of(1000) {
            format!("{} s", ms / 1000)
        } else {
            format!("{:.1} s", ms as f32 / 1000.0)
        }
    } else {
        let (m, s) = (ms / 60_000, (ms % 60_000) / 1000);
        if s == 0 {
            format!("{m} min")
        } else {
            format!("{m} min {s} s")
        }
    }
}

/// The action the editor's choices make.
pub fn build(cfg: &MixerConfig, devices: &[DeviceInfo], kind: Kind, t: usize, t2: usize, db: f32, wait_ms: u32) -> Option<MacroAction> {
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
        Kind::OutDevice => {
            let device_id = device_choices(devices).get(t2)?.1.clone();
            c(Command::SetBusOutput { bus: bus(first)?, output: BusOutput::Device { device_id, channels: OutputChannels::Auto } })
        }
        Kind::BypassOn => c(Command::SetChainBypass { target: first?, on: true }),
        Kind::BypassOff => c(Command::SetChainBypass { target: first?, on: false }),
        Kind::ChainPreset => {
            let preset = chain_preset_menu(&cfg.presets).1.get(t2).cloned()?;
            c(Command::LoadChainPreset { target: first?, preset })
        }
        Kind::RecStart => Some(MacroAction::StartRecording),
        Kind::RecStop => Some(MacroAction::StopRecording),
        Kind::LoadProfile => cfg.profiles.list.get(t).map(|p| MacroAction::LoadProfile { profile: p.id }),
        Kind::Wait => Some(MacroAction::Wait { ms: wait_ms }),
        Kind::Restart => Some(MacroAction::RestartAudio),
    }
}

/// The action that undoes `a`, if there is one. A wait stays a wait (it
/// keeps its place between the opposites).
pub fn inverse(a: &MacroAction) -> Option<MacroAction> {
    let c = |command| Some(MacroAction::Command { command });
    match a {
        MacroAction::StartRecording => Some(MacroAction::StopRecording),
        MacroAction::StopRecording => Some(MacroAction::StartRecording),
        MacroAction::Wait { ms } => Some(MacroAction::Wait { ms: *ms }),
        MacroAction::LoadProfile { .. } | MacroAction::RestartAudio => None,
        MacroAction::Command { command } => match command {
            Command::SetMute { strip, on } => c(Command::SetMute { strip: *strip, on: !on }),
            Command::SetBusMute { bus, on } => c(Command::SetBusMute { bus: *bus, on: !on }),
            Command::SetRoute { strip, bus, on, .. } => c(Command::SetRoute { strip: *strip, bus: *bus, on: !on, level_db: None }),
            Command::SetChainBypass { target, on } => c(Command::SetChainBypass { target: *target, on: !on }),
            _ => None,
        },
    }
}

/// A toggle's "off" list (a hold button's "let go" list): the opposite of
/// each action, last first, with the waits between them. A changed output
/// device goes back to the one the output had when the action was added
/// (kept from the `old` list after that).
pub fn off_actions(cfg: &MixerConfig, actions: &[MacroAction], old: &[MacroAction]) -> Vec<MacroAction> {
    let mut v: Vec<MacroAction> = actions
        .iter()
        .rev()
        .filter_map(|a| match a {
            MacroAction::Command { command: Command::SetBusOutput { bus, output } } => {
                let back = |o: &&MacroAction| matches!(o, MacroAction::Command { command: Command::SetBusOutput { bus: b, .. } } if b == bus);
                old.iter().find(back).cloned().or_else(|| {
                    let now = cfg.bus(*bus)?.output.clone();
                    (now != *output).then_some(MacroAction::Command { command: Command::SetBusOutput { bus: *bus, output: now } })
                })
            }
            a => inverse(a),
        })
        .collect();
    // Waits with nothing to wait for.
    while matches!(v.first(), Some(MacroAction::Wait { .. })) {
        v.remove(0);
    }
    while matches!(v.last(), Some(MacroAction::Wait { .. })) {
        v.pop();
    }
    v
}

fn target_name(cfg: &MixerConfig, t: Target) -> String {
    match t {
        Target::Strip(id) => cfg.strip(id).map(|s| s.name.clone()),
        Target::Bus(id) => cfg.bus(id).map(|b| b.name.clone()),
    }
    .unwrap_or_else(|| "(removed)".into())
}

/// What an action does, in words.
pub fn describe(cfg: &MixerConfig, devices: &[DeviceInfo], a: &MacroAction) -> String {
    let strip = |id| target_name(cfg, Target::Strip(id));
    let bus = |id| target_name(cfg, Target::Bus(id));
    match a {
        MacroAction::StartRecording => "Start recording".into(),
        MacroAction::StopRecording => "Stop recording".into(),
        MacroAction::LoadProfile { profile } => match cfg.profiles.get(*profile) {
            Some(p) => format!("Switch to the profile \"{}\"", p.name),
            None => "Switch to a profile (deleted)".into(),
        },
        MacroAction::Wait { ms } => format!("Wait {}", duration_text(*ms)),
        MacroAction::RestartAudio => "Restart the audio engine".into(),
        MacroAction::Command { command } => match command {
            Command::SetMute { strip: s, on: true } => format!("Mute {}", strip(*s)),
            Command::SetMute { strip: s, on: false } => format!("Unmute {}", strip(*s)),
            Command::SetBusMute { bus: b, on: true } => format!("Mute {}", bus(*b)),
            Command::SetBusMute { bus: b, on: false } => format!("Unmute {}", bus(*b)),
            Command::SetRoute { strip: s, bus: b, on: true, .. } => format!("Connect {} to {}", strip(*s), bus(*b)),
            Command::SetRoute { strip: s, bus: b, on: false, .. } => format!("Disconnect {} from {}", strip(*s), bus(*b)),
            Command::SetFader { strip: s, db } => format!("{} to {db:+.1} dB", strip(*s)),
            Command::SetBusFader { bus: b, db } => format!("{} to {db:+.1} dB", bus(*b)),
            Command::SetBusOutput { bus: b, output: BusOutput::Device { device_id: Some(id), .. } } => {
                let name = devices.iter().find(|d| d.id == *id).map(|d| d.name.clone()).unwrap_or_else(|| "a device that isn't plugged in".into());
                format!("Send {} to {name}", bus(*b))
            }
            Command::SetBusOutput { bus: b, output: BusOutput::Device { device_id: None, .. } } => format!("Send {} to the Windows default device", bus(*b)),
            Command::SetBusOutput { bus: b, output: BusOutput::None } => format!("Send {} nowhere", bus(*b)),
            Command::SetBusOutput { bus: b, .. } => format!("Change where {} goes", bus(*b)),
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

/// A description inside a sentence ("…, then mute Tone"): its verb in
/// lower case. Levels start with a name, which stays as it is.
fn in_sentence(s: String, a: &MacroAction) -> String {
    if matches!(a, MacroAction::Command { command: Command::SetFader { .. } | Command::SetBusFader { .. } }) {
        return s;
    }
    let mut c = s.chars();
    c.next().map(|f| f.to_lowercase().chain(c).collect()).unwrap_or_default()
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

fn trig_norm(db: f32) -> f32 {
    ((db - TRIG_MIN_DB) / -TRIG_MIN_DB).clamp(0.0, 1.0)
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
    /// The wait to add (0: the default).
    pub wait_ms: u32,
    pub capturing: bool,
    pub note: String,
    pub hotkey_note: String,
    /// Buttons switched to "toggle" that have no action to undo yet.
    pub toggle_intent: HashSet<u32>,
    /// The tiles, changed in place: a held button's tile stays the same
    /// element, so letting go of it still arrives.
    pub tiles: Rc<VecModel<MacroTile>>,
    /// The level a trigger watches, as the bar shows it (falling slowly).
    pub level_db: f32,
}

impl MacroUi {
    fn wait(&self) -> u32 {
        if self.wait_ms == 0 {
            DEFAULT_WAIT_MS
        } else {
            self.wait_ms
        }
    }
}

impl App {
    fn macro_sel(&self) -> Option<MacroButton> {
        let id = self.mu.sel?;
        self.config.as_ref()?.macros.iter().find(|m| m.id == id).cloned()
    }

    fn macro_is_toggle(&self, m: &MacroButton) -> bool {
        m.is_toggle() || (!m.hold && self.mu.toggle_intent.contains(&m.id))
    }

    fn macro_mode(&self, m: &MacroButton) -> usize {
        if m.hold {
            MODE_HOLD
        } else if self.macro_is_toggle(m) {
            MODE_TOGGLE
        } else {
            MODE_PUSH
        }
    }

    /// Send a changed definition of the selected button.
    fn edit_macro(&mut self, f: impl FnOnce(&mut MacroButton)) {
        let Some(mut m) = self.macro_sel() else { return };
        f(&mut m);
        self.cmd(Command::SetMacro { button: m });
    }

    /// Edit the actions; a toggle's "off" list (a hold button's "let go"
    /// list) follows.
    fn edit_actions(&mut self, f: impl FnOnce(&mut Vec<MacroAction>)) {
        let (Some(m), Some(cfg)) = (self.macro_sel(), self.config.clone()) else { return };
        let undo = self.macro_mode(&m) != MODE_PUSH;
        self.edit_macro(|m| {
            f(&mut m.actions);
            m.off_actions = if undo { off_actions(&cfg, &m.actions, &m.off_actions) } else { Vec::new() };
        });
    }

    fn edit_trigger(&mut self, f: impl FnOnce(&mut LevelTrigger)) {
        self.edit_macro(|m| {
            if let Some(t) = m.trigger.as_mut() {
                f(t);
            }
        });
    }

    pub(crate) fn refresh_macros(&mut self) {
        let Some(ui) = self.ui() else { return };
        let store = ui.global::<Store>();
        store.set_macro_tiles(ModelRc::from(self.mu.tiles.clone()));
        let Some(cfg) = self.config.as_ref() else {
            self.mu.tiles.set_vec(Vec::new());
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
        let status = |id: u32| self.status.macros.iter().find(|s| s.id == id);
        let problem = |id: u32| status(id).and_then(|s| s.hotkey_error.clone());
        let tiles: Vec<MacroTile> = cfg
            .macros
            .iter()
            .map(|m| MacroTile {
                id: m.id as i32,
                name: m.name.clone().into(),
                hotkey: m.hotkey.as_ref().map(|h| h.label()).unwrap_or_default().into(),
                // A hold button is lit while held (only the engine knows).
                lit: if m.hold { status(m.id).is_some_and(|s| s.on) } else { m.is_on(cfg, rec) },
                toggle: self.macro_is_toggle(m),
                hold: m.hold,
                running: status(m.id).is_some_and(|s| s.running),
                color: color_of(&m.color),
                problem: problem(m.id).unwrap_or_default().into(),
                selected: self.mu.editing && self.mu.sel == Some(m.id),
            })
            .collect();
        crate::sync_model(&self.mu.tiles, tiles);
        store.set_macro_editing(self.mu.editing);
        let sel = self.mu.sel.and_then(|id| cfg.macros.iter().find(|m| m.id == id));
        store.set_macro_has_sel(sel.is_some());
        let Some(m) = sel else { return };
        let mode = self.macro_mode(m);
        store.set_macro_name(m.name.clone().into());
        store.set_macro_color(color_of(&m.color));
        store.set_macro_mode(mode as i32);
        store.set_macro_mode_text(
            match mode {
                MODE_TOGGLE => "Stays lit while its actions are in effect (also when you change them elsewhere); pressing it again undoes them.",
                MODE_HOLD => "Runs its actions while held down and undoes them when let go, like push-to-talk: with the mouse, its hotkey or a level.",
                _ => "Runs its actions each time it's pressed.",
            }
            .into(),
        );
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
        } else if m.hotkey.is_some() && m.hold {
            "Works in any app, even with this window closed. Held down as long as you hold the key.".into()
        } else if m.hotkey.is_some() {
            "Works in any app, even with this window closed.".into()
        } else {
            String::new()
        };
        store.set_macro_hotkey_note(hk_note.into());
        let devices = &self.devices;
        store.set_macro_actions(strings(m.actions.iter().map(|a| describe(cfg, devices, a)).collect()));
        let undo: Vec<String> = m.off_actions.iter().map(|a| in_sentence(describe(cfg, devices, a), a)).collect();
        let off_text = match mode {
            MODE_TOGGLE if !undo.is_empty() => format!("Pressed again: {}.", undo.join(", then ")),
            MODE_HOLD if !undo.is_empty() => format!("When let go: {}.", undo.join(", then ")),
            _ => String::new(),
        };
        store.set_macro_off_text(off_text.into());
        let mut note = self.mu.note.clone();
        if !m.actions.is_empty() && m.off_actions.is_empty() {
            if mode == MODE_TOGGLE {
                note = "None of these actions can be undone, so this button works as a push button.".into();
            } else if mode == MODE_HOLD {
                note = "None of these actions can be undone, so letting go does nothing.".into();
            }
        }
        store.set_macro_note(note.into());
        store.set_macro_kinds(strings(KINDS.iter().map(|(_, l)| l.to_string()).collect()));
        let kind = KINDS[self.mu.kind.min(KINDS.len() - 1)].0;
        store.set_macro_kind(self.mu.kind as i32);
        let (p1, p2) = picks(kind);
        store.set_macro_show_target(p1 != Pick::None);
        store.set_macro_targets(strings(pick_names(cfg, devices, p1)));
        store.set_macro_target(self.mu.target as i32);
        store.set_macro_show_target2(p2 != Pick::None);
        store.set_macro_targets2(strings(pick_names(cfg, devices, p2)));
        store.set_macro_target2(self.mu.target2 as i32);
        let wait = kind == Kind::Wait;
        store.set_macro_show_value(matches!(kind, Kind::InFader | Kind::OutFader) || wait);
        store.set_macro_value_label(if wait { "How long" } else { "Level" }.into());
        if wait {
            store.set_macro_value_norm(norm_of(&WAITS_MS, self.mu.wait()));
            store.set_macro_value_text(duration_text(self.mu.wait()).into());
        } else {
            store.set_macro_value_norm(db_to_norm(self.mu.db));
            store.set_macro_value_text(format!("{:+.1} dB", self.mu.db).into());
        }
        // Pressed by a level.
        let both = targets(cfg, Pick::Both);
        let mut names = vec!["Never (off)".to_string()];
        names.extend(both.iter().map(|(n, _)| n.clone()));
        store.set_macro_trig_targets(strings(names));
        let trig = m.trigger.as_ref();
        store.set_macro_trig_target(trig.and_then(|t| both.iter().position(|(_, x)| *x == t.target)).map(|i| i as i32 + 1).unwrap_or(0));
        store.set_macro_trig_on(trig.is_some());
        if let Some(t) = trig {
            store.set_macro_trig_db_norm(trig_norm(t.above_db));
            store.set_macro_trig_db_text(format!("{:.0} dB", t.above_db).into());
            store.set_macro_trig_release_norm(norm_of(&RELEASES_MS, t.release_ms));
            store.set_macro_trig_release_text(duration_text(t.release_ms).into());
            let what = match t.target {
                Target::Strip(_) => "after its effects, before its fader and mute",
                Target::Bus(_) => "as it leaves",
            };
            let how = if m.hold {
                format!("Held down while the level of {} ({what}) is over the threshold; let go once it has stayed under for the time below.", target_name(cfg, t.target))
            } else {
                format!("Pressed when the level of {} ({what}) goes over the threshold; again only after it has stayed under for the time below.", target_name(cfg, t.target))
            };
            let note = if cfg.features.level_triggers { how } else { "Level triggers are switched off (Settings → Features), so this does nothing for now.".into() };
            store.set_macro_trig_note(note.into());
        }
    }

    /// The level a trigger watches, for the bar under its threshold.
    pub(crate) fn macro_meter(&mut self, frame: &MeterFrame) {
        if !self.mu.editing {
            return;
        }
        let Some(t) = self.macro_sel().and_then(|m| m.trigger) else { return };
        let m = match t.target {
            Target::Strip(id) => frame.strips.iter().find(|m| m.id == id),
            Target::Bus(id) => frame.buses.iter().find(|m| m.id == id),
        };
        let peak = m.map(|m| m.peak[0].max(m.peak[1])).unwrap_or(0.0);
        let db = if peak > 1e-6 { 20.0 * peak.log10() } else { -120.0 };
        // Falls about 40 dB a second at 30 frames a second.
        self.mu.level_db = db.max(self.mu.level_db - 1.3);
        let Some(ui) = self.ui() else { return };
        let store = ui.global::<Store>();
        store.set_macro_trig_level_norm(trig_norm(self.mu.level_db));
        store.set_macro_trig_level_over(self.mu.level_db > t.above_db);
        let text = if self.mu.level_db < TRIG_MIN_DB { "the level now: silent".to_string() } else { format!("the level now: {:.0} dB", self.mu.level_db) };
        store.set_macro_trig_level_text(text.into());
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
            m.off_actions = if toggle { off_actions(cfg, &actions, &[]) } else { Vec::new() };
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
    store.on_macro_hold(|id, down| {
        with_app(|a| {
            if !a.demo {
                a.send(Request::PressMacro { id: id as u32, down });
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
    store.on_macro_mode_set(|i| {
        with_app(|a| {
            let (Some(m), Some(cfg)) = (a.macro_sel(), a.config.clone()) else { return };
            let mode = i.clamp(0, 2) as usize;
            if mode == MODE_TOGGLE {
                a.mu.toggle_intent.insert(m.id);
            } else {
                a.mu.toggle_intent.remove(&m.id);
            }
            a.edit_macro(|m| {
                m.hold = mode == MODE_HOLD;
                m.off_actions = if mode == MODE_PUSH { Vec::new() } else { off_actions(&cfg, &m.actions, &m.off_actions) };
            });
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
            if KINDS[a.mu.kind.min(KINDS.len() - 1)].0 == Kind::Wait {
                a.mu.wait_ms = step_of(&WAITS_MS, n);
            } else {
                a.mu.db = norm_to_db(n);
            }
            a.refresh_macros();
        });
    });
    store.on_macro_action_add(|| {
        with_app(|a| {
            let Some(cfg) = a.config.as_ref() else { return };
            let kind = KINDS[a.mu.kind.min(KINDS.len() - 1)].0;
            match build(cfg, &a.devices, kind, a.mu.target, a.mu.target2, a.mu.db, a.mu.wait()) {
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
    store.on_macro_trig_target_set(|i| {
        with_app(|a| {
            let Some(cfg) = a.config.as_ref() else { return };
            let target = (i > 0).then(|| targets(cfg, Pick::Both).get(i as usize - 1).map(|(_, t)| *t)).flatten();
            a.mu.level_db = -120.0;
            a.edit_macro(|m| {
                m.trigger = target.map(|target| match m.trigger.take() {
                    Some(t) => LevelTrigger { target, ..t },
                    None => LevelTrigger { target, above_db: -30.0, release_ms: 500 },
                });
            });
        });
    });
    store.on_macro_trig_db_set(|n| {
        with_app(|a| a.edit_trigger(|t| t.above_db = (TRIG_MIN_DB + n.clamp(0.0, 1.0) * -TRIG_MIN_DB).round()));
    });
    store.on_macro_trig_release_set(|n| {
        with_app(|a| a.edit_trigger(|t| t.release_ms = step_of(&RELEASES_MS, n)));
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

    fn device(id: &str, name: &str, flow: Flow) -> DeviceInfo {
        DeviceInfo { id: id.into(), name: name.into(), flow, is_default: false, channels: 2, sample_rate: 48_000, cable: None, usb: None }
    }

    #[test]
    fn actions_from_choices_and_back() {
        let mut cfg = MixerConfig::default_layout();
        let mic = cfg.strips[0].clone();
        let a1 = cfg.buses[0].clone();
        let none: &[DeviceInfo] = &[];
        // "Mute an input: Microphone" and its opposite.
        let mute = build(&cfg, none, Kind::MuteIn, 0, 0, 0.0, 0).unwrap();
        assert_eq!(describe(&cfg, none, &mute), format!("Mute {}", mic.name));
        assert_eq!(describe(&cfg, none, &inverse(&mute).unwrap()), format!("Unmute {}", mic.name));
        let route = build(&cfg, none, Kind::RouteOn, 0, 0, 0.0, 0).unwrap();
        assert_eq!(describe(&cfg, none, &route), format!("Connect {} to {}", mic.name, a1.name));
        let fader = build(&cfg, none, Kind::OutFader, 0, 0, -6.0, 0).unwrap();
        assert_eq!(describe(&cfg, none, &fader), format!("{} to -6.0 dB", a1.name));
        assert_eq!(inverse(&fader), None, "a level has no opposite");
        // The bypass picker lists inputs, then outputs.
        let bypass = build(&cfg, none, Kind::BypassOn, cfg.strips.len(), 0, 0.0, 0).unwrap();
        assert_eq!(describe(&cfg, none, &bypass), format!("Bypass {}'s effects", a1.name));
        let preset = build(&cfg, none, Kind::ChainPreset, 0, 0, 0.0, 0).unwrap();
        assert!(describe(&cfg, none, &preset).starts_with("Load \""));
        assert_eq!(build(&cfg, none, Kind::RouteOn, 99, 0, 0.0, 0), None, "nothing picked");
        // A toggle's off list: opposites, last first, skipping the level.
        let off = off_actions(&cfg, &[mute.clone(), fader, route.clone(), MacroAction::StartRecording], &[]);
        assert_eq!(off, vec![MacroAction::StopRecording, inverse(&route).unwrap(), inverse(&mute).unwrap()]);
        // A removed strip.
        cfg.apply(&Command::RemoveStrip { strip: mic.id }).unwrap();
        assert_eq!(describe(&cfg, none, &mute), "Mute (removed)");
        let other = MacroAction::Command { command: Command::SetPan { strip: 1, pan: 0.0 } };
        assert_eq!(describe(&cfg, none, &other), "Other: set_pan");
        // "Switch to a profile": the picker lists profiles; no opposite.
        assert_eq!(build(&cfg, none, Kind::LoadProfile, 0, 0, 0.0, 0), None, "no profiles yet");
        cfg.profiles.add("Music").unwrap();
        let gaming = cfg.profiles.add("Gaming").unwrap();
        assert_eq!(pick_names(&cfg, none, picks(Kind::LoadProfile).0), ["Music", "Gaming"]);
        let switch = build(&cfg, none, Kind::LoadProfile, 1, 0, 0.0, 0).unwrap();
        assert_eq!(switch, MacroAction::LoadProfile { profile: gaming });
        assert_eq!(describe(&cfg, none, &switch), "Switch to the profile \"Gaming\"");
        assert_eq!(inverse(&switch), None);
        cfg.profiles.list.retain(|p| p.id != gaming);
        assert_eq!(describe(&cfg, none, &switch), "Switch to a profile (deleted)");
    }

    #[test]
    fn waits_restarts_and_output_devices() {
        let mut cfg = MixerConfig::default_layout();
        let a1 = cfg.buses[0].clone();
        let none: &[DeviceInfo] = &[];
        let wait = build(&cfg, none, Kind::Wait, 0, 0, 0.0, 1500).unwrap();
        assert_eq!(wait, MacroAction::Wait { ms: 1500 });
        assert_eq!(describe(&cfg, none, &wait), "Wait 1.5 s");
        let restart = build(&cfg, none, Kind::Restart, 0, 0, 0.0, 0).unwrap();
        assert_eq!(describe(&cfg, none, &restart), "Restart the audio engine");
        assert_eq!(inverse(&restart), None);
        // The off list keeps waits between opposites, none at the ends.
        let mute = build(&cfg, none, Kind::MuteIn, 0, 0, 0.0, 0).unwrap();
        let route = build(&cfg, none, Kind::RouteOn, 0, 0, 0.0, 0).unwrap();
        let off = off_actions(&cfg, &[wait.clone(), mute.clone(), wait.clone(), route.clone(), wait.clone()], &[]);
        assert_eq!(off, vec![inverse(&route).unwrap(), wait.clone(), inverse(&mute).unwrap()]);
        assert!(off_actions(&cfg, &[wait.clone(), restart], &[]).is_empty(), "nothing to undo");
        assert_eq!(in_sentence(describe(&cfg, none, &wait), &wait), "wait 1.5 s");
        let level = build(&cfg, none, Kind::OutFader, 0, 0, -6.0, 0).unwrap();
        assert_eq!(in_sentence(describe(&cfg, none, &level), &level), format!("{} to -6.0 dB", a1.name), "a name stays as it is");
        // Output devices: the Windows default, then playback devices that
        // aren't cables.
        let devices = vec![device("{spk}", "Speakers", Flow::Render), device("{mic}", "Mic", Flow::Capture), device("{hp}", "Headphones", Flow::Render)];
        assert_eq!(pick_names(&cfg, &devices, picks(Kind::OutDevice).1), ["Windows default", "Speakers", "Headphones"]);
        let to_hp = build(&cfg, &devices, Kind::OutDevice, 0, 2, 0.0, 0).unwrap();
        assert_eq!(describe(&cfg, &devices, &to_hp), format!("Send {} to Headphones", a1.name));
        assert_eq!(describe(&cfg, none, &to_hp), format!("Send {} to a device that isn't plugged in", a1.name));
        let to_default = build(&cfg, &devices, Kind::OutDevice, 0, 0, 0.0, 0).unwrap();
        assert_eq!(describe(&cfg, &devices, &to_default), format!("Send {} to the Windows default device", a1.name));
        // Undone by going back to the device it has now; kept after the
        // output has moved.
        let speakers = BusOutput::Device { device_id: Some("{spk}".into()), channels: OutputChannels::Auto };
        cfg.apply(&Command::SetBusOutput { bus: a1.id, output: speakers.clone() }).unwrap();
        let back = MacroAction::Command { command: Command::SetBusOutput { bus: a1.id, output: speakers } };
        let off = off_actions(&cfg, std::slice::from_ref(&to_hp), &[]);
        assert_eq!(off, vec![back.clone()]);
        let MacroAction::Command { command } = &to_hp else { unreachable!() };
        cfg.apply(command).unwrap();
        assert_eq!(off_actions(&cfg, &[mute.clone(), to_hp.clone()], &off), vec![back, inverse(&mute).unwrap()]);
        assert!(off_actions(&cfg, &[to_hp], &[]).is_empty(), "already there, nothing known to go back to");
    }

    #[test]
    fn keys_levels_and_steps() {
        assert_eq!(key_name("m").as_deref(), Some("M"));
        assert_eq!(key_name("\u{F710}").as_deref(), Some("F13"));
        assert_eq!(key_name("\u{F730}").as_deref(), Some("Pause"));
        assert_eq!(key_name("!").as_deref(), Some("1"));
        assert_eq!(key_name("\u{0010}"), None, "Shift on its own");
        assert_eq!(key_name(""), None);
        assert_eq!(norm_to_db(db_to_norm(-6.0)), -6.0);
        assert_eq!(norm_to_db(0.0), -60.0);
        assert_eq!(norm_to_db(1.0), 12.0);
        assert_eq!(step_of(&WAITS_MS, 0.0), 100);
        assert_eq!(step_of(&WAITS_MS, 1.0), 600_000);
        assert_eq!(step_of(&WAITS_MS, norm_of(&WAITS_MS, 1500)), 1500);
        assert_eq!(step_of(&RELEASES_MS, norm_of(&RELEASES_MS, 500)), 500);
        assert_eq!(duration_text(750), "750 ms");
        assert_eq!(duration_text(2000), "2 s");
        assert_eq!(duration_text(7500), "7.5 s");
        assert_eq!(duration_text(120_000), "2 min");
        assert_eq!(duration_text(90_000), "1 min 30 s");
        assert_eq!(trig_norm(-30.0), 0.5);
    }
}
