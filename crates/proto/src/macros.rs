//! Macro buttons: a press runs a list of actions (mixer commands, starting
//! or stopping a recording, switching profile, waiting). A toggle button has
//! a second list for "off"; it's lit while its "on" actions already hold
//! (e.g. the microphone is muted), so it follows changes made elsewhere. A
//! hold button runs its actions while held down and the second list when
//! let go (push-to-talk). A button can have a global hotkey, and can press
//! itself while a level is over a threshold. They're the base for the
//! ESP32 macro pad (Phase 7).

use serde::{Deserialize, Serialize};

use crate::model::{Command, MixerConfig, Target};

pub type MacroId = u32;

/// Most macro buttons, and most actions in one list.
pub const MAX_MACROS: usize = 64;
pub const MAX_ACTIONS: usize = 32;
/// The longest wait in a sequence (10 minutes).
pub const MAX_WAIT_MS: u32 = 600_000;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MacroButton {
    pub id: MacroId,
    pub name: String,
    /// "#RRGGBB", or empty for the accent colour.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    /// What a press does (for a toggle: switching it on).
    #[serde(default)]
    pub actions: Vec<MacroAction>,
    /// A toggle's "off" actions; a hold button's actions for letting go.
    /// Empty (and not `hold`): a push button.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub off_actions: Vec<MacroAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotkey: Option<Hotkey>,
    /// A hold button: `actions` when pressed, `off_actions` when let go.
    /// Never a toggle.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hold: bool,
    /// Presses itself while a level is over a threshold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<LevelTrigger>,
}

/// "When a level goes over a threshold": the button is held down while
/// the level is over `above_db`, and let go once it has stayed under for
/// `release_ms`. A push or toggle button is pressed when the level goes
/// over (and can be pressed again after it was let go).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LevelTrigger {
    /// An input (its level after its effects, before its fader and mute)
    /// or an output (as it leaves, after its fader).
    pub target: Target,
    /// Peak level, dBFS (-90 to 0).
    pub above_db: f32,
    /// 20 ms to 60 s.
    #[serde(default = "default_release_ms")]
    pub release_ms: u32,
}

fn default_release_ms() -> u32 {
    500
}

impl LevelTrigger {
    pub fn check(&self) -> Result<(), String> {
        if !(-90.0..=0.0).contains(&self.above_db) {
            return Err("a level trigger's threshold is -90 to 0 dB".into());
        }
        if !(20..=60_000).contains(&self.release_ms) {
            return Err("a level trigger lets go after 20 ms to 60 s".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum MacroAction {
    /// Any mixer command (not one that edits macros or gives permissions).
    Command { command: Command },
    StartRecording,
    StopRecording,
    /// Switch to a profile (Settings → Profiles). The actions after it
    /// apply to that profile's setup.
    LoadProfile { profile: crate::profiles::ProfileId },
    /// Wait before the next action (1 ms to [`MAX_WAIT_MS`]). Pressing the
    /// button again while it waits stops the rest.
    Wait { ms: u32 },
    /// Restart the audio engine: every stream reopens (the tray's
    /// "Restart audio engine").
    RestartAudio,
}

/// A global key combination ("Ctrl+Alt+M").
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Hotkey {
    /// A key name from [`KEYS`].
    pub key: String,
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub win: bool,
}

/// Key names and their Windows virtual-key codes.
pub const KEYS: &[(&str, u32)] = &[
    ("Space", 0x20),
    ("PageUp", 0x21),
    ("PageDown", 0x22),
    ("End", 0x23),
    ("Home", 0x24),
    ("Left", 0x25),
    ("Up", 0x26),
    ("Right", 0x27),
    ("Down", 0x28),
    ("Insert", 0x2D),
    ("Delete", 0x2E),
    ("Pause", 0x13),
    ("ScrollLock", 0x91),
    ("MediaNext", 0xB0),
    ("MediaPrev", 0xB1),
    ("MediaStop", 0xB2),
    ("MediaPlayPause", 0xB3),
];

/// The virtual-key code of a key name ("M", "7", "F13", "Num5", "Pause"...).
pub fn key_code(key: &str) -> Option<u32> {
    let k = key.trim();
    if k.len() == 1 {
        let c = k.chars().next()?.to_ascii_uppercase();
        if c.is_ascii_uppercase() || c.is_ascii_digit() {
            return Some(c as u32);
        }
    }
    if let Some(n) = k.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        return (1..=24).contains(&n).then_some(0x6F + n);
    }
    if let Some(n) = k.strip_prefix("Num").and_then(|n| n.parse::<u32>().ok()) {
        return (n <= 9).then_some(0x60 + n);
    }
    KEYS.iter().find(|(name, _)| name.eq_ignore_ascii_case(k)).map(|(_, vk)| *vk)
}

/// Keys that can be a hotkey on their own: nothing types them.
fn standalone(key: &str) -> bool {
    let k = key.trim();
    if let Some(n) = k.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        return (13..=24).contains(&n);
    }
    matches!(k, "Pause" | "ScrollLock" | "MediaNext" | "MediaPrev" | "MediaStop" | "MediaPlayPause")
}

impl Hotkey {
    /// Windows' RegisterHotKey modifier flags (without MOD_NOREPEAT).
    pub fn modifiers(&self) -> u32 {
        (self.alt as u32) | (self.ctrl as u32) << 1 | (self.shift as u32) << 2 | (self.win as u32) << 3
    }

    /// "Ctrl+Alt+M".
    pub fn label(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.win {
            parts.push("Win");
        }
        parts.push(self.key.as_str());
        parts.join("+")
    }

    /// The key exists, and it isn't one that's typed (a letter, a digit,
    /// F1–F12...) without Ctrl, Alt or Win: a global hotkey takes the key
    /// away from every other app.
    pub fn check(&self) -> Result<(), String> {
        if key_code(&self.key).is_none() {
            return Err(format!("\"{}\" isn't a key a hotkey can use", self.key));
        }
        if !(self.ctrl || self.alt || self.win) && !standalone(&self.key) {
            return Err(format!("{} needs Ctrl, Alt or Win as well: on its own it would stop working in every other app", self.label()));
        }
        Ok(())
    }
}

impl MacroAction {
    fn allowed(&self) -> Result<(), String> {
        match self {
            MacroAction::Command { command } => match command {
                Command::AddMacro { .. } | Command::SetMacro { .. } | Command::RemoveMacro { .. } | Command::MoveMacro { .. } => {
                    Err("a macro can't change macros".into())
                }
                Command::SetDefaultsPermission { .. } | Command::SetAppDevicesPermission { .. } | Command::SetApiAccess { .. } | Command::ForgetApiApp { .. } => {
                    Err("a macro can't give or take permissions".into())
                }
                Command::ImportPresets { .. } => Err("a macro can't import presets".into()),
                Command::AddMidiMapping { .. } | Command::SetMidiMapping { .. } | Command::RemoveMidiMapping { .. } => Err("a macro can't change MIDI mappings".into()),
                Command::SetProfileName { .. } | Command::SetProfileAuto { .. } | Command::SetProfileHotkey { .. } => {
                    Err("a macro can't change profiles (it can switch to one)".into())
                }
                _ => Ok(()),
            },
            _ => Ok(()),
        }
    }

    /// Whether it changes the mix (waiting and restarting don't): a
    /// toggle is lit by these only.
    pub fn has_state(&self) -> bool {
        !matches!(self, MacroAction::Wait { .. } | MacroAction::RestartAudio)
    }

    /// Whether running this would change nothing now.
    fn holds(&self, config: &mut MixerConfig, recording: bool) -> bool {
        match self {
            MacroAction::Wait { .. } | MacroAction::RestartAudio => true,
            MacroAction::StartRecording => recording,
            MacroAction::StopRecording => !recording,
            MacroAction::LoadProfile { profile } => config.profiles.active == Some(*profile),
            MacroAction::Command { command } => {
                let before = config.clone();
                config.apply(command).is_ok() && *config == before
            }
        }
    }
}

impl MacroButton {
    pub fn is_toggle(&self) -> bool {
        !self.hold && !self.off_actions.is_empty()
    }

    /// A toggle is on while all of its "on" actions that change the mix
    /// already hold. Push and hold buttons are never on by this (the
    /// engine knows when a hold button is held).
    pub fn is_on(&self, config: &MixerConfig, recording: bool) -> bool {
        if !self.is_toggle() || !self.actions.iter().any(MacroAction::has_state) {
            return false;
        }
        let mut c = config.clone();
        self.actions.iter().all(|a| a.holds(&mut c, recording))
    }

    /// What a press runs now (a hold button: its actions for pressing).
    pub fn press(&self, config: &MixerConfig, recording: bool) -> &[MacroAction] {
        if self.is_on(config, recording) {
            &self.off_actions
        } else {
            &self.actions
        }
    }

    /// Check a button from a client: name, counts, allowed actions, hotkey.
    pub fn check(&self) -> Result<(), String> {
        let n = self.name.trim().chars().count();
        if n == 0 || n > 32 {
            return Err("a macro button's name is 1–32 characters".into());
        }
        if self.actions.len() > MAX_ACTIONS || self.off_actions.len() > MAX_ACTIONS {
            return Err(format!("at most {MAX_ACTIONS} actions per list"));
        }
        if !self.color.is_empty() && !(self.color.len() == 7 && self.color.starts_with('#') && self.color[1..].bytes().all(|b| b.is_ascii_hexdigit())) {
            return Err("colour must be \"#RRGGBB\"".into());
        }
        for a in self.actions.iter().chain(&self.off_actions) {
            a.allowed()?;
            if let MacroAction::Wait { ms } = a {
                if *ms == 0 || *ms > MAX_WAIT_MS {
                    return Err("a wait is 1 ms to 10 minutes".into());
                }
            }
        }
        if let Some(h) = &self.hotkey {
            h.check()?;
        }
        if let Some(t) = &self.trigger {
            t.check()?;
            // Restarting silences the level it watches: it would go round.
            if self.actions.iter().chain(&self.off_actions).any(|a| *a == MacroAction::RestartAudio) {
                return Err("a button pressed by a level can't restart the audio engine (restarting changes the level)".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Command, Target};

    fn cfg() -> MixerConfig {
        MixerConfig::default_layout()
    }

    #[test]
    fn keys_and_hotkeys() {
        assert_eq!(key_code("m"), Some(0x4D));
        assert_eq!(key_code("7"), Some(0x37));
        assert_eq!(key_code("F13"), Some(0x7C));
        assert_eq!(key_code("F25"), None);
        assert_eq!(key_code("Num5"), Some(0x65));
        assert_eq!(key_code("pause"), Some(0x13));
        assert_eq!(key_code("Banana"), None);
        let h = |key: &str, ctrl, alt, shift| Hotkey { key: key.into(), ctrl, alt, shift, win: false };
        assert!(h("M", true, true, false).check().is_ok());
        assert_eq!(h("M", true, true, false).label(), "Ctrl+Alt+M");
        assert_eq!(h("M", true, true, true).modifiers(), 0b111);
        assert!(h("M", false, false, false).check().is_err(), "a plain letter would break typing");
        assert!(h("M", false, false, true).check().is_err(), "Shift+M is just a capital M");
        assert!(h("F5", false, false, false).check().is_err());
        assert!(h("F13", false, false, false).check().is_ok(), "nothing types F13");
        assert!(h("Pause", false, false, false).check().is_ok());
        assert!(h("Nope", true, false, false).check().is_err());
    }

    #[test]
    fn toggles_follow_the_mix() {
        let mut c = cfg();
        let mic = c.strips[0].id;
        let mute = |on| MacroAction::Command { command: Command::SetMute { strip: mic, on } };
        let b = MacroButton { id: 1, name: "Mute mic".into(), color: String::new(), actions: vec![mute(true)], off_actions: vec![mute(false)], hotkey: None, hold: false, trigger: None };
        assert!(!b.is_on(&c, false));
        assert_eq!(b.press(&c, false), &[mute(true)]);
        // Muted from anywhere (the fader's M button): the button lights.
        c.apply(&Command::SetMute { strip: mic, on: true }).unwrap();
        assert!(b.is_on(&c, false));
        assert_eq!(b.press(&c, false), &[mute(false)]);
        // A push button is never lit.
        let push = MacroButton { off_actions: vec![], ..b.clone() };
        assert!(!push.is_on(&c, false));
        // Recording.
        let rec = MacroButton { actions: vec![MacroAction::StartRecording], off_actions: vec![MacroAction::StopRecording], ..b.clone() };
        assert!(!rec.is_on(&c, false) && rec.is_on(&c, true));
        // Several actions: lit only when all hold.
        let bus = c.buses[0].id;
        let two = MacroButton { actions: vec![mute(true), MacroAction::Command { command: Command::SetRoute { strip: mic, bus, on: true, level_db: None } }], ..b.clone() };
        assert!(!two.is_on(&c, false));
        c.apply(&Command::SetRoute { strip: mic, bus, on: true, level_db: None }).unwrap();
        assert!(two.is_on(&c, false));
        // Waits and restarts don't decide whether it's lit.
        let seq = MacroButton { actions: vec![mute(true), MacroAction::Wait { ms: 500 }, MacroAction::RestartAudio], ..b.clone() };
        assert!(seq.is_on(&c, false));
        let only_wait = MacroButton { actions: vec![MacroAction::Wait { ms: 500 }], ..b.clone() };
        assert!(!only_wait.is_on(&c, false), "nothing to be lit by");
        // A hold button is never a toggle; a press runs its actions.
        let hold = MacroButton { hold: true, ..b.clone() };
        assert!(!hold.is_toggle() && !hold.is_on(&c, false));
        assert_eq!(hold.press(&c, false), &[mute(true)]);
        let _ = Target::Strip(mic);
    }

    #[test]
    fn checks() {
        let ok = MacroButton { id: 1, name: "Go".into(), color: "#3ddbb5".into(), actions: vec![MacroAction::StartRecording], off_actions: vec![], hotkey: None, hold: false, trigger: None };
        assert!(ok.check().is_ok());
        assert!(MacroButton { name: " ".into(), ..ok.clone() }.check().is_err());
        assert!(MacroButton { color: "red".into(), ..ok.clone() }.check().is_err());
        let nested = MacroAction::Command { command: Command::RemoveMacro { id: 1 } };
        assert!(MacroButton { actions: vec![nested], ..ok.clone() }.check().is_err());
        let perm = MacroAction::Command { command: Command::SetDefaultsPermission { permission: crate::model::Permission::Granted } };
        assert!(MacroButton { off_actions: vec![perm], ..ok.clone() }.check().is_err());
        assert!(MacroButton { actions: vec![MacroAction::StopRecording; 33], ..ok.clone() }.check().is_err());
        // Waits: 1 ms to 10 minutes.
        assert!(MacroButton { actions: vec![MacroAction::Wait { ms: 1500 }], ..ok.clone() }.check().is_ok());
        assert!(MacroButton { actions: vec![MacroAction::Wait { ms: 0 }], ..ok.clone() }.check().is_err());
        assert!(MacroButton { off_actions: vec![MacroAction::Wait { ms: MAX_WAIT_MS + 1 }], ..ok.clone() }.check().is_err());
        // Level triggers: a sane threshold and release, and no restarting.
        let trig = LevelTrigger { target: Target::Strip(1), above_db: -30.0, release_ms: 500 };
        let t = MacroButton { trigger: Some(trig.clone()), hold: true, ..ok.clone() };
        assert!(t.check().is_ok());
        assert!(MacroButton { trigger: Some(LevelTrigger { above_db: 3.0, ..trig.clone() }), ..ok.clone() }.check().is_err());
        assert!(MacroButton { trigger: Some(LevelTrigger { release_ms: 5, ..trig.clone() }), ..ok.clone() }.check().is_err());
        assert!(MacroButton { actions: vec![MacroAction::RestartAudio], ..t.clone() }.check().is_err());
        assert!(MacroButton { actions: vec![MacroAction::RestartAudio], ..ok.clone() }.check().is_ok());
        let s = serde_json::to_string(&t).unwrap();
        assert!(s.contains(r#""hold":true,"trigger":{"target":{"kind":"strip","id":1},"above_db":-30.0,"release_ms":500}"#), "{s}");
        let old: LevelTrigger = serde_json::from_str(r#"{"target":{"kind":"bus","id":2},"above_db":-20}"#).unwrap();
        assert_eq!(old.release_ms, 500);
        assert_eq!(serde_json::to_string(&MacroAction::Wait { ms: 250 }).unwrap(), r#"{"do":"wait","ms":250}"#);
        let s = serde_json::to_string(&ok).unwrap();
        assert_eq!(s, r##"{"id":1,"name":"Go","color":"#3ddbb5","actions":[{"do":"start_recording"}]}"##);
        assert_eq!(serde_json::from_str::<MacroButton>(&s).unwrap(), ok);
    }

    #[test]
    fn macro_commands() {
        let mut c = cfg();
        c.apply(&Command::AddMacro { name: None }).unwrap();
        c.apply(&Command::AddMacro { name: Some("  Mute  ".into()) }).unwrap();
        assert_eq!(c.macros.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Button 1", "Mute"]);
        let (a, b) = (c.macros[0].id, c.macros[1].id);
        let hk = Hotkey { key: "M".into(), ctrl: true, alt: true, shift: false, win: false };
        let ba = MacroButton { hotkey: Some(hk.clone()), ..c.macros[0].clone() };
        c.apply(&Command::SetMacro { button: ba }).unwrap();
        let bb = MacroButton { hotkey: Some(hk), ..c.macros[1].clone() };
        assert!(c.apply(&Command::SetMacro { button: bb }).unwrap_err().contains("already the hotkey"));
        let bad = MacroButton { id: 999, ..c.macros[1].clone() };
        assert!(c.apply(&Command::SetMacro { button: bad }).is_err());
        c.apply(&Command::MoveMacro { id: b, to_index: 0 }).unwrap();
        assert_eq!(c.macros[0].id, b);
        c.apply(&Command::RemoveMacro { id: a }).unwrap();
        assert!(c.apply(&Command::RemoveMacro { id: a }).is_err());
        // Ids stay unique after a reload.
        let mut d: MixerConfig = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        d.sanitize();
        d.apply(&Command::AddMacro { name: None }).unwrap();
        assert!(d.macros[1].id > b);
    }
}
