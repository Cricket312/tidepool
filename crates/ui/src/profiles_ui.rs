//! Settings → Profiles and the top bar's profile menu: save the setup as a
//! profile, switch, rename, delete, export and import; automatic switching
//! (apps and devices); hotkeys; backups. The engine does the work (profiles
//! are its files). The window keeps its layout with each profile: it sends
//! its layout when that changes, and takes the one that comes with a switch.

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use tidepool_proto::ipc::{BackupInfo, Request};
use tidepool_proto::macros::Hotkey;
use tidepool_proto::model::{Command, MixerConfig};
use tidepool_proto::profiles::{AutoSwitch, ProfileId};

use crate::prefs::Prefs;
use crate::{files, with_app, App, AppWindow, BackupRow, ProfileRow, Profiles};

/// An exported profile bigger than this isn't one.
const MAX_FILE: u64 = 16 * 1024 * 1024;

/// The window's own state for profiles.
#[derive(Default)]
pub struct ProfileUi {
    /// The profile whose details are open.
    pub open: Option<ProfileId>,
    /// Waiting for a hotkey for the open profile.
    pub capturing: bool,
    pub hotkey_note: String,
    /// What the last action did.
    pub note: String,
    /// An action waiting for "Yes": "delete:5", "restore:<backup>".
    pub confirm: String,
    pub backups: Vec<BackupInfo>,
    /// The layout last sent to the engine (not sent again unchanged).
    pub sent_ui: Option<serde_json::Value>,
    /// Profiles before an import, to name the new one when it arrives.
    pub importing: Option<usize>,
}

/// The part of the window's preferences that goes with a profile: the
/// layout ("view": mode, sidebar, inspector, channels shown, window places)
/// and patchbay positions. Appearance and the meter rate stay the same
/// for every profile.
pub fn layout_json(p: &Prefs) -> serde_json::Value {
    let full: serde_json::Value = serde_json::from_str(&p.to_json()).unwrap_or_default();
    serde_json::json!({ "view": full.get("view"), "patchbay": full.get("patchbay") })
}

/// Take a profile's layout into the preferences.
pub fn take_layout(p: &mut Prefs, ui: &serde_json::Value) {
    let other = Prefs::parse(&ui.to_string());
    p.view = other.view;
    p.patchbay = other.patchbay;
}

/// "obs64.exe, Discord" → the list (commas or semicolons between).
pub fn split_list(text: &str) -> Vec<String> {
    text.split([',', ';']).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// When a profile switches on its own, in words.
pub fn auto_text(a: &AutoSwitch) -> String {
    let mut parts = Vec::new();
    if !a.apps.is_empty() {
        parts.push(format!("while {} runs", a.apps.join(" or ")));
    }
    if !a.devices.is_empty() {
        parts.push(format!("while {} is plugged in", a.devices.join(" or ")));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("On its own {}", parts.join(", or "))
    }
}

/// The line under the card's title: what's active and where changes go.
pub fn active_note(cfg: &MixerConfig, auto_reason: Option<&str>) -> String {
    match cfg.profiles.active_info() {
        Some(p) => {
            let mut s = format!("Active: \"{}\". Changes are saved to it as you make them.", p.name);
            if let Some(r) = auto_reason {
                s.push_str(&format!(" Switched to on its own: {r}."));
            }
            s
        }
        None if !cfg.profiles.list.is_empty() => "No profile is active, so changes aren't saved to one. Switch to a profile, or save this setup as a new one.".into(),
        None => "Save this setup as a profile, then make others and switch between them: here or in the top bar, with a hotkey or a macro button, or on their own while an app runs or a device is plugged in.".into(),
    }
}

/// "daily" → "Daily" (no full stop: it's part of a line).
fn first_upper(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

fn kb(bytes: u64) -> String {
    if bytes >= 1_048_576 {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    }
}

fn strings(v: Vec<String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(v.into_iter().map(SharedString::from).collect::<Vec<_>>()))
}

impl App {
    /// The Profiles card and the top bar's menu.
    pub(crate) fn refresh_profiles(&mut self) {
        let Some(ui) = self.ui() else { return };
        let g = ui.global::<Profiles>();
        let Some(cfg) = self.config.as_ref() else { return };
        // An import arrived: name it.
        if let Some(before) = self.pu.importing {
            if cfg.profiles.list.len() > before {
                self.pu.importing = None;
                if let Some(p) = cfg.profiles.list.last() {
                    self.pu.note = format!("Imported \"{}\". Switch to it to use it.", p.name);
                }
            }
        }
        let problem = |id: ProfileId| self.status.profiles.iter().find(|s| s.id == id).and_then(|s| s.hotkey_error.clone()).unwrap_or_default();
        let rows: Vec<ProfileRow> = cfg
            .profiles
            .list
            .iter()
            .map(|p| ProfileRow {
                id: p.id as i32,
                name: p.name.clone().into(),
                active: cfg.profiles.active == Some(p.id),
                open: self.pu.open == Some(p.id),
                apps: p.auto.apps.join(", ").into(),
                devices: p.auto.devices.join(", ").into(),
                auto: auto_text(&p.auto).into(),
                hotkey: p.hotkey.as_ref().map(|h| h.label()).unwrap_or_default().into(),
                problem: problem(p.id).into(),
            })
            .collect();
        g.set_rows(crate::reuse_model(g.get_rows(), rows));
        let mut menu: Vec<String> = cfg.profiles.list.iter().map(|p| p.name.clone()).collect();
        menu.push("Profiles…".into());
        g.set_menu_items(strings(menu));
        g.set_active_index(cfg.profiles.active.and_then(|a| cfg.profiles.list.iter().position(|p| p.id == a)).map_or(-1, |i| i as i32));
        g.set_active_note(active_note(cfg, self.status.auto_profile.as_deref()).into());
        g.set_auto_off(!cfg.features.auto_profiles && cfg.profiles.any_auto());
        g.set_hotkeys_off(!cfg.features.hotkeys && cfg.profiles.list.iter().any(|p| p.hotkey.is_some()));
        g.set_note(self.pu.note.clone().into());
        g.set_confirm(self.pu.confirm.clone().into());
        g.set_capturing(self.pu.capturing);
        g.set_hotkey_note(self.pu.hotkey_note.clone().into());
        let backups: Vec<BackupRow> = self
            .pu
            .backups
            .iter()
            .map(|b| BackupRow {
                name: b.name.clone().into(),
                made: b.made.clone().into(),
                what: format!("{} · {} profile{} · {}", first_upper(&b.why), b.profiles, if b.profiles == 1 { "" } else { "s" }, kb(b.bytes)).into(),
            })
            .collect();
        g.set_backups(crate::reuse_model(g.get_backups(), backups));
    }

    /// Save ui.json; the layout part also goes to the engine, for the
    /// active profile (only when it changed).
    pub(crate) fn save_prefs(&mut self) {
        self.prefs.save(self.data_dir.as_deref());
        if self.demo || !self.connected() {
            return;
        }
        let ui = layout_json(&self.prefs);
        if self.pu.sent_ui.as_ref() != Some(&ui) {
            self.pu.sent_ui = Some(ui.clone());
            self.send(Request::SetProfileUi { ui });
        }
    }

    fn connected(&self) -> bool {
        self.ui().is_some_and(|ui| ui.global::<crate::Store>().get_connected())
    }

    /// A profile's layout arrived (after a switch, or on connecting): take
    /// it. The window moves only if the mode changes.
    pub(crate) fn on_profile_ui(&mut self, ui: Option<serde_json::Value>) {
        let Some(ui) = ui else { return };
        if self.demo || layout_json(&self.prefs) == layout_json(&{
            let mut p = self.prefs.clone();
            take_layout(&mut p, &ui);
            p
        }) {
            self.pu.sent_ui = Some(layout_json(&self.prefs));
            return;
        }
        let mode_was = self.prefs.view.mode;
        if self.prefs.view.mode != crate::layout::Mode::Minimal {
            self.save_geometry();
        }
        take_layout(&mut self.prefs, &ui);
        self.pu.sent_ui = Some(layout_json(&self.prefs));
        self.prefs.save(self.data_dir.as_deref());
        self.apply_layout();
        if self.prefs.view.mode != mode_was {
            self.restore_geometry();
            self.set_meter_rate();
        }
        self.refresh_routing();
    }

    /// Open a page as the sidebar would ("Profiles…" in the top bar opens
    /// Settings).
    pub(crate) fn show_page(&mut self, page: i32) {
        self.page = page;
        if let Some(ui) = self.ui() {
            ui.set_page(page);
        }
        if page == crate::PAGE_SETTINGS {
            self.send(Request::GetCosts);
            self.send(Request::ListBackups);
        }
    }

    /// Before the window switches profiles: where it is now goes with the
    /// profile it leaves.
    fn leave_profile(&mut self) {
        self.save_geometry();
        self.save_prefs();
    }

    pub(crate) fn load_profile(&mut self, id: ProfileId) {
        self.leave_profile();
        self.pu.note.clear();
        self.send(Request::LoadProfile { profile: id });
    }

    fn save_new_profile(&mut self, name: &str) {
        self.leave_profile();
        self.pu.note = format!("Saved \"{}\". It's the active profile now.", name.trim());
        self.send(Request::SaveProfile { name: name.to_string(), ui: Some(layout_json(&self.prefs)) });
        if let Some(ui) = self.ui() {
            ui.global::<Profiles>().set_new_name("".into());
        }
        self.refresh_profiles();
    }

    fn edit_auto(&mut self, id: ProfileId, f: impl FnOnce(&mut AutoSwitch)) {
        let Some(mut auto) = self.config.as_ref().and_then(|c| c.profiles.get(id)).map(|p| p.auto.clone()) else { return };
        f(&mut auto);
        self.cmd(Command::SetProfileAuto { profile: id, auto });
    }

    pub(crate) fn on_profile_export(&mut self, name: String, data: String) {
        let file = format!("{name}.tidepool-profile.json").replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_");
        files::save("Export profile", file, move |path| {
            let Some(path) = path else { return };
            let note = match std::fs::write(&path, data) {
                Ok(()) => format!("Exported \"{name}\" to {}.", path.display()),
                Err(e) => format!("Couldn't write {}: {e}.", path.display()),
            };
            with_app(|a| {
                a.pu.note = note;
                a.refresh_profiles();
            });
        });
    }

    pub(crate) fn on_backups(&mut self, backups: Vec<BackupInfo>) {
        self.pu.backups = backups;
        self.refresh_profiles();
    }
}

fn with_profiles(f: impl FnOnce(&mut App)) {
    with_app(|a| {
        f(a);
        a.refresh_profiles();
    });
}

pub fn connect(ui: &AppWindow) {
    let g = ui.global::<Profiles>();
    g.on_menu_selected(|i| {
        with_profiles(|a| {
            let id = a.config.as_ref().and_then(|c| c.profiles.list.get(i.max(0) as usize)).map(|p| p.id);
            match id {
                Some(id) => a.load_profile(id),
                None => a.show_page(crate::PAGE_SETTINGS),
            }
        });
    });
    g.on_save_new(|name| with_profiles(|a| a.save_new_profile(&name)));
    g.on_load(|id| with_profiles(|a| a.load_profile(id as u32)));
    g.on_toggle_open(|id| {
        with_profiles(|a| {
            let id = id as u32;
            a.pu.open = if a.pu.open == Some(id) { None } else { Some(id) };
            a.pu.capturing = false;
            a.pu.hotkey_note.clear();
            a.pu.confirm.clear();
        });
    });
    g.on_rename(|id, name| with_profiles(|a| a.cmd(Command::SetProfileName { profile: id as u32, name: name.to_string() })));
    g.on_set_apps(|id, text| with_profiles(|a| a.edit_auto(id as u32, |au| au.apps = split_list(&text))));
    g.on_set_devices(|id, text| with_profiles(|a| a.edit_auto(id as u32, |au| au.devices = split_list(&text))));
    g.on_hotkey_start(|| {
        with_profiles(|a| {
            a.pu.capturing = true;
            a.pu.hotkey_note.clear();
        });
    });
    g.on_hotkey_cancel(|| with_profiles(|a| a.pu.capturing = false));
    g.on_hotkey_key(|text, ctrl, alt, shift, win| {
        with_profiles(|a| {
            let Some(key) = crate::macros_ui::key_name(text.as_str()) else { return };
            let Some(id) = a.pu.open else { return };
            let h = Hotkey { key, ctrl, alt, shift, win };
            match h.check() {
                Ok(()) => {
                    a.pu.capturing = false;
                    a.pu.hotkey_note.clear();
                    a.cmd(Command::SetProfileHotkey { profile: id, hotkey: Some(h) });
                }
                Err(e) => a.pu.hotkey_note = crate::effects::capitalized(&e),
            }
        });
    });
    g.on_hotkey_clear(|id| {
        with_profiles(|a| {
            a.pu.hotkey_note.clear();
            a.cmd(Command::SetProfileHotkey { profile: id as u32, hotkey: None });
        });
    });
    g.on_export(|id| with_profiles(|a| a.send(Request::ExportProfile { profile: id as u32 })));
    g.on_import(|| {
        files::open("Import profile", |path| {
            let Some(path) = path else { return };
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let text = match std::fs::metadata(&path) {
                Ok(m) if m.len() > MAX_FILE => Err(format!("{name} is too big to be a profile.")),
                _ => std::fs::read_to_string(&path).map_err(|e| format!("Couldn't read {name}: {e}.")),
            };
            with_profiles(|a| match text {
                Ok(data) => {
                    a.pu.importing = a.config.as_ref().map(|c| c.profiles.list.len());
                    a.pu.note.clear();
                    a.send(Request::ImportProfile { data });
                }
                Err(e) => a.pu.note = e,
            });
        });
    });
    g.on_ask(|what| with_profiles(|a| a.pu.confirm = what.to_string()));
    g.on_answer(|yes| {
        with_profiles(|a| {
            let what = std::mem::take(&mut a.pu.confirm);
            if !yes {
                return;
            }
            if let Some(id) = what.strip_prefix("delete:").and_then(|s| s.parse::<u32>().ok()) {
                a.pu.note = "Deleted (a backup was made first).".into();
                if a.pu.open == Some(id) {
                    a.pu.open = None;
                }
                a.send(Request::DeleteProfile { profile: id });
                a.send(Request::ListBackups);
            } else if let Some(name) = what.strip_prefix("restore:") {
                a.leave_profile();
                a.pu.note = "Restored (a backup of how things were was made first).".into();
                a.send(Request::RestoreBackup { name: name.to_string() });
            }
        });
    });
    g.on_back_up_now(|| {
        with_profiles(|a| {
            a.pu.note = "Backed up.".into();
            a.send(Request::BackUpNow);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_lists_and_notes() {
        let mut p = Prefs::default();
        p.view.mode = crate::layout::Mode::Compact;
        p.view.inspector_width = 420.0;
        p.patchbay.insert("b:2".into(), (10.0, 20.0));
        p.meter_hz = 60;
        let ui = layout_json(&p);
        assert!(ui.get("view").is_some() && ui.get("patchbay").is_some());
        assert!(ui.get("meter_hz").is_none(), "the meter rate stays the same for every profile");
        let mut q = Prefs::default();
        take_layout(&mut q, &ui);
        assert_eq!(q.view, p.view);
        assert_eq!(q.patchbay, p.patchbay);
        assert_eq!(q.meter_hz, 30, "untouched");

        assert_eq!(split_list(" obs64.exe, Discord ;; "), ["obs64.exe", "Discord"]);
        assert_eq!(auto_text(&AutoSwitch::default()), "");
        let a = AutoSwitch { apps: vec!["obs64.exe".into(), "Discord".into()], devices: vec!["Scarlett".into()] };
        assert_eq!(auto_text(&a), "On its own while obs64.exe or Discord runs, or while Scarlett is plugged in");

        let mut cfg = MixerConfig::default_layout();
        assert!(active_note(&cfg, None).starts_with("Save this setup"));
        let id = cfg.profiles.add("Gaming").unwrap();
        assert!(active_note(&cfg, None).starts_with("No profile is active"));
        cfg.profiles.active = Some(id);
        assert_eq!(active_note(&cfg, Some("obs64.exe is running")), "Active: \"Gaming\". Changes are saved to it as you make them. Switched to on its own: obs64.exe is running.");
        assert_eq!(kb(1500), "2 KB");
        assert_eq!(first_upper("before deleting \"x\""), "Before deleting \"x\"");
        assert_eq!(kb(3 * 1_048_576), "3.0 MB");
    }
}
