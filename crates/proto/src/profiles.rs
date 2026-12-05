//! Profiles: whole setups saved under a name and switched between (Settings
//! → Profiles, the top bar, a hotkey, a macro button or the API; on their
//! own when an app runs or a device is plugged in).
//!
//! A profile is the setup: inputs, outputs, routing, effects, devices,
//! macro buttons, recording, network audio, optional features, and the
//! window's layout. What every profile shares stays as it is when switching:
//! virtual cables and permissions, the preset library, plugin folders, the
//! profile list itself, and whether profiles switch automatically.
//!
//! The list and which one is active are in the config; each profile's setup
//! is its own file (`profiles/<id>.json` in the data folder, written by the
//! engine). The active profile follows every change as it's made.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::macros::Hotkey;
use crate::model::{MixerConfig, VirtualDevices};
use crate::presets::PresetLibrary;

pub type ProfileId = u32;

/// At most this many profiles.
pub const MAX_PROFILES: usize = 32;

/// One saved setup, as listed.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct ProfileInfo {
    pub id: ProfileId,
    pub name: String,
    /// When to switch to it on its own.
    #[serde(skip_serializing_if = "AutoSwitch::is_empty")]
    pub auto: AutoSwitch,
    /// A global key combination that switches to it (from any app).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hotkey: Option<Hotkey>,
}

/// Switch to a profile while one of its apps runs or one of its devices is
/// plugged in; back to the one before when that ends (unless the user
/// switched in the meantime).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct AutoSwitch {
    /// Program files: "obs64.exe" (".exe" may be left out; case doesn't matter).
    pub apps: Vec<String>,
    /// A device's name, or part of it: "Scarlett", "Headset".
    pub devices: Vec<String>,
}

impl AutoSwitch {
    pub fn is_empty(&self) -> bool {
        self.apps.is_empty() && self.devices.is_empty()
    }

    /// Whether it applies now. `running`: program file names of running
    /// processes, lowercase without ".exe" (see [`app_key`]); `devices`:
    /// names of the audio devices present.
    pub fn matches(&self, running: &HashSet<String>, devices: &[String]) -> bool {
        self.apps.iter().any(|a| running.contains(&app_key(a)))
            || self.devices.iter().map(|d| d.trim().to_lowercase()).filter(|d| !d.is_empty()).any(|d| devices.iter().any(|n| n.to_lowercase().contains(&d)))
    }

    /// Why it applies: "obs64.exe is running", "Speakers (Scarlett 2i2) is
    /// plugged in".
    pub fn reason(&self, running: &HashSet<String>, devices: &[String]) -> Option<String> {
        if let Some(a) = self.apps.iter().find(|a| running.contains(&app_key(a))) {
            return Some(format!("{} is running", a.trim()));
        }
        self.devices
            .iter()
            .map(|d| d.trim().to_lowercase())
            .filter(|d| !d.is_empty())
            .find_map(|d| devices.iter().find(|n| n.to_lowercase().contains(&d)))
            .map(|n| format!("{n} is plugged in"))
    }

    /// Trim, drop empty and repeated entries, at most 16 of each.
    pub fn clean(&self) -> Result<AutoSwitch, String> {
        fn list(v: &[String], what: &str) -> Result<Vec<String>, String> {
            let mut out: Vec<String> = Vec::new();
            for s in v.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
                if s.chars().count() > 64 {
                    return Err(format!("{what} \"{}…\" is too long (64 characters at most)", s.chars().take(20).collect::<String>()));
                }
                if !out.iter().any(|o| o.eq_ignore_ascii_case(s)) {
                    out.push(s.to_string());
                }
            }
            if out.len() > 16 {
                return Err(format!("at most 16 {what}s per profile"));
            }
            Ok(out)
        }
        Ok(AutoSwitch { apps: list(&self.apps, "app")?, devices: list(&self.devices, "device")? })
    }
}

/// "OBS64.EXE", " obs64 " → "obs64": how running programs and app rules compare.
pub fn app_key(name: &str) -> String {
    let n = name.trim().to_lowercase();
    let n = n.rsplit(['\\', '/']).next().unwrap_or(&n).to_string();
    n.strip_suffix(".exe").map(str::to_string).unwrap_or(n)
}

/// The profile list, in the config.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Profiles {
    pub list: Vec<ProfileInfo>,
    /// The profile changes go to (none until one is saved or loaded).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<ProfileId>,
    pub next_id: ProfileId,
}

impl Default for Profiles {
    fn default() -> Self {
        Self { list: Vec::new(), active: None, next_id: 1 }
    }
}

impl Profiles {
    pub fn get(&self, id: ProfileId) -> Option<&ProfileInfo> {
        self.list.iter().find(|p| p.id == id)
    }

    pub fn active_info(&self) -> Option<&ProfileInfo> {
        self.active.and_then(|id| self.get(id))
    }

    /// The first profile (in list order) whose rules apply now.
    pub fn wanted(&self, running: &HashSet<String>, devices: &[String]) -> Option<ProfileId> {
        self.list.iter().find(|p| !p.auto.is_empty() && p.auto.matches(running, devices)).map(|p| p.id)
    }

    /// Whether any profile switches on its own (the watcher only runs then).
    pub fn any_auto(&self) -> bool {
        self.list.iter().any(|p| !p.auto.is_empty())
    }

    /// A name for a profile: trimmed, 1–32 characters, not already used by
    /// another profile.
    pub fn check_name(&self, name: &str, except: Option<ProfileId>) -> Result<String, String> {
        let n = name.trim();
        let len = n.chars().count();
        if len == 0 || len > 32 {
            return Err("a profile's name is 1–32 characters".into());
        }
        if self.list.iter().any(|p| Some(p.id) != except && p.name.eq_ignore_ascii_case(n)) {
            return Err(format!("there's already a profile called \"{n}\""));
        }
        Ok(n.to_string())
    }

    /// Add a profile with this (checked) name; its id.
    pub fn add(&mut self, name: &str) -> Result<ProfileId, String> {
        if self.list.len() >= MAX_PROFILES {
            return Err(format!("at most {MAX_PROFILES} profiles"));
        }
        let name = self.check_name(name, None)?;
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        self.list.push(ProfileInfo { id, name, ..Default::default() });
        Ok(id)
    }

    /// A free name like "Gaming 2", for an import whose name is taken.
    pub fn free_name(&self, wanted: &str) -> String {
        let base: String = wanted.trim().chars().take(28).collect();
        let base = if base.is_empty() { "Profile".to_string() } else { base };
        if self.check_name(&base, None).is_ok() {
            return base;
        }
        (2..).map(|n| format!("{base} {n}")).find(|n| self.check_name(n, None).is_ok()).unwrap_or(base)
    }

    pub(crate) fn sanitize(&mut self) {
        let mut seen = HashSet::new();
        self.list.retain(|p| p.id != 0 && seen.insert(p.id));
        self.list.truncate(MAX_PROFILES);
        for p in &mut self.list {
            p.name = p.name.trim().chars().take(32).collect();
            if p.name.is_empty() {
                p.name = format!("Profile {}", p.id);
            }
            p.auto = p.auto.clean().unwrap_or_default();
            if p.hotkey.as_ref().is_some_and(|h| h.check().is_err()) {
                p.hotkey = None;
            }
        }
        let max = self.list.iter().map(|p| p.id).max().unwrap_or(0);
        self.next_id = self.next_id.max(max + 1);
        if self.active.is_some_and(|a| self.get(a).is_none()) {
            self.active = None;
        }
    }
}

/// A cable a setup uses, by name (so an imported profile finds the cable of
/// the same name on this PC).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CableName {
    pub id: u32,
    pub name: String,
}

/// A profile's file, and an exported profile.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ProfileFile {
    /// Format version (1).
    pub tidepool_profile: u32,
    pub name: String,
    /// The setup (what every profile shares is left out).
    pub setup: MixerConfig,
    /// The cables it uses, by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cables: Vec<CableName>,
    /// The window's layout with it: mode, sidebar, inspector size, which
    /// channels compact and minimal modes show, window places, patchbay
    /// positions. The window's own format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui: Option<serde_json::Value>,
}

impl ProfileFile {
    pub const VERSION: u32 = 1;

    /// The profile of a live config: its setup now.
    pub fn of(config: &MixerConfig, name: &str, ui: Option<serde_json::Value>) -> Self {
        let cables = config.virtual_devices.cables.iter().map(|c| CableName { id: c.id, name: c.name.clone() }).collect();
        Self { tidepool_profile: Self::VERSION, name: name.to_string(), setup: config.setup(), cables, ui }
    }

    /// Read an exported profile (or a profile file).
    pub fn parse(text: &str) -> Result<Self, String> {
        let v: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("this isn't a Tidepool profile ({e})"))?;
        match v.get("tidepool_profile").and_then(|x| x.as_u64()) {
            None => return Err("this isn't a Tidepool profile".into()),
            Some(n) if n > Self::VERSION as u64 => return Err("this profile is from a newer Tidepool".into()),
            _ => {}
        }
        serde_json::from_value(v).map_err(|e| format!("this profile can't be read ({e})"))
    }
}

impl MixerConfig {
    /// The setup a profile holds: this config without what every profile
    /// shares (cables and permissions, presets, plugin folders, the
    /// profile list, the apps allowed to use the API).
    pub fn setup(&self) -> MixerConfig {
        let mut c = self.clone();
        c.virtual_devices = VirtualDevices::default();
        c.presets = PresetLibrary::default();
        c.plugin_folders = Vec::new();
        c.profiles = Profiles::default();
        c.api_apps = Vec::new();
        c
    }

    /// This config with a profile's setup: what every profile shares stays.
    pub fn with_setup(&self, setup: &MixerConfig) -> MixerConfig {
        let mut c = setup.clone();
        c.virtual_devices = self.virtual_devices.clone();
        c.presets = self.presets.clone();
        c.plugin_folders = self.plugin_folders.clone();
        c.profiles = self.profiles.clone();
        c.api_apps = self.api_apps.clone();
        c.features.auto_profiles = self.features.auto_profiles;
        // Ids only ever grow, so nothing made later reuses one.
        c.next_id = c.next_id.max(self.next_id);
        c.sanitize();
        c
    }

    /// Every id the setup's parts use (strips, buses, effects, macro
    /// buttons, network streams).
    fn setup_ids(&self) -> Vec<u32> {
        let effects = |e: &Vec<crate::effects::Effect>| e.iter().map(|x| x.id).collect::<Vec<_>>();
        self.strips
            .iter()
            .flat_map(|s| std::iter::once(s.id).chain(effects(&s.effects)))
            .chain(self.buses.iter().flat_map(|b| std::iter::once(b.id).chain(effects(&b.effects))))
            .chain(self.macros.iter().map(|m| m.id))
            .chain(self.midi.iter().map(|m| m.id))
            .chain(self.vban.incoming.iter().map(|s| s.id))
            .chain(self.vban.outgoing.iter().map(|s| s.id))
            .collect()
    }

    /// Make an imported profile fit this config: its ids that this PC
    /// already uses for something every profile shares (a cable, a preset)
    /// get new ones, everywhere they're referred to; its cables are this
    /// PC's cables of the same name, or none.
    pub fn fit_import(&self, file: &ProfileFile) -> Result<MixerConfig, String> {
        let taken: HashSet<u32> = self.virtual_devices.cables.iter().map(|c| c.id).chain(self.presets.ids()).collect();
        let own = file.setup.setup_ids();
        let own_set: HashSet<u32> = own.iter().copied().collect();
        let mut next = self.next_id.max(file.setup.next_id).max(own.iter().max().map_or(0, |m| m + 1));
        let mut ids: HashMap<u64, u64> = HashMap::new();
        for id in own.iter().filter(|id| taken.contains(id)) {
            while taken.contains(&next) || own_set.contains(&next) {
                next += 1;
            }
            ids.insert(*id as u64, next as u64);
            next += 1;
        }
        let cables: HashMap<u64, u64> = file
            .cables
            .iter()
            .map(|c| {
                let here = self.virtual_devices.cables.iter().find(|h| h.name.eq_ignore_ascii_case(&c.name)).map_or(u32::MAX, |h| h.id);
                (c.id as u64, here as u64)
            })
            .collect();
        let mut v = serde_json::to_value(&file.setup).map_err(|e| e.to_string())?;
        remap(&mut v, &ids, &cables);
        let mut setup: MixerConfig = serde_json::from_value(v).map_err(|e| format!("this profile can't be read ({e})"))?;
        setup.next_id = setup.next_id.max(next);
        Ok(setup)
    }
}

/// Ids are unique across kinds in a config, and only these keys hold them,
/// so one map covers strips, buses, effects, macros and streams (also
/// inside macro commands, sidechain keys and recording tracks). A cable
/// referred to that isn't in `cables` points at none.
fn remap(v: &mut serde_json::Value, ids: &HashMap<u64, u64>, cables: &HashMap<u64, u64>) {
    match v {
        serde_json::Value::Object(o) => {
            for (k, x) in o.iter_mut() {
                match (k.as_str(), x.as_u64()) {
                    ("id" | "strip" | "bus" | "stream" | "effect", Some(n)) => {
                        if let Some(m) = ids.get(&n) {
                            *x = (*m).into();
                        }
                    }
                    ("cable", Some(n)) => *x = cables.get(&n).copied().unwrap_or(u32::MAX as u64).into(),
                    _ => remap(x, ids, cables),
                }
            }
        }
        serde_json::Value::Array(a) => a.iter_mut().for_each(|x| remap(x, ids, cables)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BusOutput, Command, InputChannels, StripSource};

    fn set(v: &[&str]) -> HashSet<String> {
        v.iter().map(|s| app_key(s)).collect()
    }

    #[test]
    fn rules_match_apps_and_devices() {
        let a = AutoSwitch { apps: vec!["OBS64.exe".into(), "  ".into()], devices: vec![] };
        assert!(a.matches(&set(&["obs64.exe", "explorer.exe"]), &[]));
        assert!(a.matches(&set(&["C:\\Program Files\\obs\\OBS64"]), &[]), "path and case don't matter");
        assert!(!a.matches(&set(&["obs32.exe"]), &[]));
        let d = AutoSwitch { apps: vec![], devices: vec!["scarlett".into()] };
        assert!(d.matches(&HashSet::new(), &["Speakers (Focusrite Scarlett 2i2)".into()]));
        assert_eq!(d.reason(&HashSet::new(), &["Speakers (Focusrite Scarlett 2i2)".into()]).unwrap(), "Speakers (Focusrite Scarlett 2i2) is plugged in");
        assert_eq!(a.reason(&set(&["obs64"]), &[]).unwrap(), "OBS64.exe is running");
        assert!(!d.matches(&HashSet::new(), &["Headphones (Realtek)".into()]));
        assert!(!AutoSwitch { apps: vec![], devices: vec![" ".into()] }.matches(&HashSet::new(), &["x".into()]), "an empty name matches nothing");

        let mut p = Profiles::default();
        let music = p.add("Music").unwrap();
        let stream = p.add("Streaming").unwrap();
        p.list[1].auto = a.clone();
        assert_eq!(p.wanted(&set(&["obs64"]), &[]), Some(stream));
        assert_eq!(p.wanted(&set(&["notepad"]), &[]), None);
        p.list[0].auto = d;
        assert_eq!(p.wanted(&set(&["obs64"]), &["Scarlett".into()]), Some(music), "the first in the list wins");
        assert!(p.any_auto());

        assert_eq!(p.add(" music ").unwrap_err(), "there's already a profile called \"music\"");
        assert!(p.add("").is_err());
        assert_eq!(p.free_name("Music"), "Music 2");
        let cleaned = AutoSwitch { apps: vec![" obs64.exe ".into(), "OBS64.EXE".into(), "".into()], devices: vec![] }.clean().unwrap();
        assert_eq!(cleaned.apps, ["obs64.exe"]);
    }

    #[test]
    fn a_setup_leaves_shared_parts_and_switching_keeps_them() {
        let mut live = MixerConfig::default_layout();
        live.apply(&Command::AddCable { name: Some("Game".into()), model: None }).unwrap();
        live.apply(&Command::SetPluginFolders { folders: vec!["D:\\VST3".into()] }).unwrap();
        live.profiles.add("A").unwrap();
        let setup = live.setup();
        assert!(setup.virtual_devices.cables.is_empty() && setup.plugin_folders.is_empty() && setup.profiles.list.is_empty());

        // Another setup: a strip on the cable, and features changed.
        let cable = live.virtual_devices.cables[0].id;
        let mut other = live.clone();
        other.apply(&Command::AddStrip { name: Some("Game".into()), source: Some(StripSource::Cable { cable, channels: InputChannels::Auto }) }).unwrap();
        other.features.auto_profiles = false;
        other.features.vst3 = false;
        let saved = other.setup();
        // Meanwhile the live config handed out more ids.
        live.apply(&Command::AddBus { name: None, output: Some(BusOutput::None) }).unwrap();
        let next = live.next_id;

        let after = live.with_setup(&saved);
        assert_eq!(after.virtual_devices, live.virtual_devices, "cables stay");
        assert_eq!(after.plugin_folders, live.plugin_folders);
        assert_eq!(after.profiles, live.profiles);
        assert!(after.features.auto_profiles, "automatic switching is shared");
        assert!(!after.features.vst3, "other features come with the profile");
        assert!(after.strips.iter().any(|s| s.source == StripSource::Cable { cable, channels: InputChannels::Auto }), "cable strip kept");
        assert!(after.next_id >= next, "ids never go back");
    }

    #[test]
    fn an_import_gets_free_ids_and_finds_cables_by_name() {
        // This PC: a cable that has the id the imported strip uses.
        let mut here = MixerConfig::default_layout();
        here.apply(&Command::AddCable { name: Some("Chat".into()), model: None }).unwrap();
        here.apply(&Command::AddCable { name: Some("Music".into()), model: None }).unwrap();
        let (chat, music) = (here.virtual_devices.cables[0].id, here.virtual_devices.cables[1].id);

        // There: same ids, but the cable "Music" is id `chat` there, and a
        // strip and a macro button use ids this PC's cables have.
        let mut there = MixerConfig::default_layout();
        there.apply(&Command::AddCable { name: Some("Music".into()), model: None }).unwrap();
        let there_music = there.virtual_devices.cables[0].id;
        assert_eq!(there_music, chat);
        there.apply(&Command::AddStrip { name: Some("Tunes".into()), source: Some(StripSource::Cable { cable: there_music, channels: InputChannels::Auto }) }).unwrap();
        let tunes = there.strips.last().unwrap().id;
        assert_eq!(tunes, music, "collides with a cable here");
        let bus = there.buses[0].id;
        there.apply(&Command::SetRoute { strip: tunes, bus, on: true, level_db: None }).unwrap();
        there.apply(&Command::AddMacro { name: Some("Mute tunes".into()) }).unwrap();
        let mut button = there.macros[0].clone();
        button.actions = vec![crate::macros::MacroAction::Command { command: Command::SetMute { strip: tunes, on: true } }];
        there.apply(&Command::SetMacro { button }).unwrap();
        let file = ProfileFile::of(&there, "There", None);
        let text = serde_json::to_string(&file).unwrap();
        let back = ProfileFile::parse(&text).unwrap();

        let setup = here.fit_import(&back).unwrap();
        let after = here.with_setup(&setup);
        let t = after.strips.iter().find(|s| s.name == "Tunes").unwrap();
        assert_ne!(t.id, music, "a new id");
        assert_eq!(t.source, StripSource::Cable { cable: music, channels: InputChannels::Auto }, "this PC's cable called Music");
        assert_eq!(t.routes.len(), 1, "its routes came along");
        let crate::macros::MacroAction::Command { command } = &after.macros[0].actions[0] else { panic!() };
        assert_eq!(*command, Command::SetMute { strip: t.id, on: true }, "the macro follows the new id");
        assert_eq!(after.virtual_devices.cables.iter().map(|c| c.id).collect::<Vec<_>>(), [chat, music], "cables untouched");

        assert!(ProfileFile::parse("{\"strips\":[]}").is_err());
        assert!(ProfileFile::parse("{\"tidepool_profile\":9,\"name\":\"x\",\"setup\":{}}").unwrap_err().contains("newer"));
    }
}
