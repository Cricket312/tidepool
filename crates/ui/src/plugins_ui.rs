//! VST3 plugins in the window: adding one (from the engine's last scan),
//! a plugin effect's state, own window and parameters in the Effects tab,
//! and the plugin folders and scan on the Settings page.

use slint::{ComponentHandle, ModelRc, SharedString};
use tidepool_proto::effects::{plugin_param_key, Effect, EffectKind, PluginParams};
use tidepool_proto::ipc::{PluginEntry, PluginList, PluginParam, PluginRun, PluginStatus, Request};
use tidepool_proto::model::Command;

use crate::{files, with_app, App, FxParam, PresetRow, Store};

/// A picker line: "Name — Vendor".
pub fn choice_label(e: &PluginEntry) -> String {
    if e.vendor.is_empty() {
        e.name.clone()
    } else {
        format!("{} — {}", e.name, e.vendor)
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// "12 effects found; 1 file couldn't be loaded." and the like.
pub fn scan_summary(list: &PluginList) -> String {
    if list.scanning {
        return "Looking for plugins… Each one is loaded in a separate process, so a faulty plugin can't affect Tidepool.".into();
    }
    if list.scanned_at == 0 {
        return "Not scanned yet. Scanning lists the VST3 effects in your plugin folders.".into();
    }
    let mut s = format!("{} found", plural(list.plugins.len(), "effect", "effects"));
    if !list.problems.is_empty() {
        s.push_str(&format!("; {} couldn't be loaded", plural(list.problems.len(), "file", "files")));
    }
    s.push('.');
    s
}

/// The selected plugin effect's state line.
pub fn status_text(st: Option<&PluginStatus>, rate: u32) -> String {
    let Some(st) = st else { return "Starting…".into() };
    let ms = |frames: u32| frames as f32 * 1000.0 / rate.max(1) as f32;
    match st.run {
        PluginRun::Starting => "Starting… (audio passes through meanwhile)".into(),
        PluginRun::Running => {
            let mut s = format!("Running · adds {:.1} ms", ms(st.latency));
            if st.plugin_latency > 0 {
                s.push_str(&format!(" ({:.1} ms its own)", ms(st.plugin_latency)));
            }
            if st.late_blocks > 0 {
                s.push_str(&format!(" · late {} times", st.late_blocks));
            }
            s
        }
        PluginRun::Stopped => match &st.message {
            Some(m) => format!("Stopped: {m}"),
            None => "Stopped (audio passes through).".into(),
        },
    }
}

/// Editor rows for a plugin's parameters (switches for on/off ones).
pub fn param_rows(st: &PluginStatus) -> Vec<FxParam> {
    st.params
        .iter()
        .map(|p: &PluginParam| {
            let text = if p.text.is_empty() {
                format!("{:.2}", p.value)
            } else if p.units.is_empty() || p.text.ends_with(&p.units) {
                p.text.clone()
            } else {
                format!("{} {}", p.text, p.units)
            };
            FxParam {
                key: format!("p{}", p.id).into(),
                label: p.title.clone().into(),
                kind: if p.steps == 1 { 1 } else { 0 },
                norm: p.value as f32,
                default_norm: p.default as f32,
                text: text.into(),
                on: p.value >= 0.5,
                choices: ModelRc::default(),
                choice: 0,
            }
        })
        .collect()
}

/// The row line under a plugin effect's name.
pub fn row_summary(p: &PluginParams, st: Option<&PluginStatus>) -> String {
    let base = if p.vendor.is_empty() { "VST3".to_string() } else { format!("VST3, {}", p.vendor) };
    match st.map(|s| s.run) {
        Some(PluginRun::Stopped) => format!("{base} · stopped"),
        Some(PluginRun::Starting) | None => format!("{base} · starting"),
        Some(PluginRun::Running) => base,
    }
}

impl App {
    pub(crate) fn plugin_status(&self, effect: u32) -> Option<&PluginStatus> {
        self.status.plugins.iter().find(|s| s.effect == effect)
    }

    /// Fill the plugin parts of the selected effect's editor (none if it
    /// isn't a plugin).
    pub(crate) fn refresh_plugin_effect(&self, e: Option<&Effect>) {
        let Some(ui) = self.ui() else { return };
        let store = ui.global::<Store>();
        let Some((e, p)) = e.and_then(|e| match &e.kind {
            EffectKind::Plugin(p) => Some((e, p)),
            _ => None,
        }) else {
            store.set_fx_plugin_show(false);
            return;
        };
        let st = self.plugin_status(e.id);
        let rate = self.status.sample_rate.max(1);
        store.set_fx_plugin_show(true);
        store.set_fx_sel_title(p.name.clone().into());
        store.set_fx_sel_hint(if p.vendor.is_empty() { "VST3 plugin".into() } else { format!("VST3 plugin by {}", p.vendor).into() });
        store.set_fx_plugin_run(match st.map(|s| s.run) {
            Some(PluginRun::Running) => 1,
            Some(PluginRun::Stopped) => 2,
            _ => 0,
        });
        let vst3 = self.config.as_ref().is_none_or(|c| c.features.vst3);
        store.set_fx_plugin_status(if vst3 { status_text(st, rate) } else { "VST3 plugins are switched off (Settings → Features): audio passes through untouched.".into() }.into());
        store.set_fx_plugin_editor(st.is_some_and(|s| s.run == PluginRun::Running && s.has_editor));
        let note = match st {
            Some(s) if s.run == PluginRun::Running && s.params.is_empty() => "It shows no parameters here: use its own window.".to_string(),
            Some(s) if s.params.len() >= 128 => "The first 128 of its parameters; the rest are in its own window.".into(),
            Some(s) if s.run == PluginRun::Running => "Its settings are saved with Tidepool's.".into(),
            _ => String::new(),
        };
        store.set_fx_plugin_note(note.into());
        let rows = st.map(param_rows).unwrap_or_default();
        store.set_fx_params(crate::reuse_model(store.get_fx_params(), rows));
    }

    /// The "Add a VST3 plugin" picker and the Settings card.
    pub(crate) fn refresh_plugins_ui(&self) {
        let Some(ui) = self.ui() else { return };
        let store = ui.global::<Store>();
        let list = &self.plugin_list;
        store.set_plug_picking(self.plug_picking);
        store.set_plug_scanning(list.scanning);
        store.set_plug_choices(crate::reuse_model(store.get_plug_choices(), list.plugins.iter().map(|e| SharedString::from(choice_label(e))).collect::<Vec<_>>()));
        let note = if list.scanning {
            "Looking for plugins…".to_string()
        } else if list.scanned_at == 0 {
            "Not scanned yet.".into()
        } else if list.plugins.is_empty() {
            "No VST3 effects found. Install some, or add their folder in Settings, then scan again.".into()
        } else {
            "Each plugin runs in its own process: if one crashes, the mix carries on.".into()
        };
        store.set_plug_note(note.into());
        store.set_plug_summary(scan_summary(list).into());
        let standard = if list.folders.is_empty() { "the standard VST3 folders".to_string() } else { list.folders.join("; ") };
        store.set_plug_folders_text(format!("Looks in {standard}.").into());
        let extra = self.config.as_ref().map(|c| c.plugin_folders.clone()).unwrap_or_default();
        store.set_plug_extra_folders(crate::reuse_model(store.get_plug_extra_folders(), 
            extra.iter().enumerate().map(|(i, f)| PresetRow { id: i as i32, name: f.clone().into(), what: SharedString::default() }).collect::<Vec<_>>(),
        ));
        store.set_plug_problems(crate::reuse_model(store.get_plug_problems(), 
            list.problems
                .iter()
                .map(|p| PresetRow {
                    id: 0,
                    name: std::path::Path::new(&p.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.path.clone()).into(),
                    what: p.error.clone().into(),
                })
                .collect::<Vec<_>>(),
        ));
    }

    /// Open the picker ("VST3 plugin…" in "Add effect"); scans first if
    /// there's never been a scan.
    pub(crate) fn start_plugin_pick(&mut self) {
        if self.config.as_ref().is_some_and(|c| !c.features.vst3) {
            if let Some(ui) = self.ui() {
                ui.global::<Store>().set_notice("VST3 plugins are switched off (Settings → Features).".into());
            }
            return;
        }
        self.plug_picking = true;
        if self.plugin_list.scanned_at == 0 && !self.plugin_list.scanning && !self.demo {
            self.send(Request::ScanPlugins);
        }
        self.refresh_plugins_ui();
    }
}

/// Let the plugin's process bring its window to the front (Windows only
/// allows that when the foreground app agrees).
fn allow_foreground() {
    #[cfg(windows)]
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(windows::Win32::UI::WindowsAndMessaging::ASFW_ANY);
    }
}

pub fn connect(store: &Store) {
    store.on_plug_pick(|i| {
        with_app(|a| {
            let (Some(target), Some(entry)) = (a.selected, a.plugin_list.plugins.get(i.max(0) as usize).cloned()) else { return };
            a.plug_picking = false;
            a.fx_select_last = true;
            let plugin = PluginParams { path: entry.path, class_id: entry.class_id, name: entry.name, vendor: entry.vendor, state: None };
            a.cmd(Command::AddPlugin { target, plugin, index: None });
            a.refresh_plugins_ui();
        });
    });
    store.on_plug_scan(|| {
        with_app(|a| {
            if !a.plugin_list.scanning && !a.demo && a.config.as_ref().is_none_or(|c| c.features.vst3) {
                a.send(Request::ScanPlugins);
            }
        });
    });
    store.on_plug_cancel(|| {
        with_app(|a| {
            a.plug_picking = false;
            a.refresh_plugins_ui();
        });
    });
    store.on_fx_plugin_open(|| {
        with_app(|a| {
            if let Some(effect) = a.fx_sel {
                allow_foreground();
                a.send(Request::OpenPluginEditor { effect });
            }
        });
    });
    store.on_fx_plugin_restart(|| {
        with_app(|a| {
            if let Some(effect) = a.fx_sel {
                a.send(Request::RestartPlugin { effect });
            }
        });
    });
    store.on_plug_folder_add(|| {
        files::pick_folder("Folder with VST3 plugins", |path| {
            let Some(p) = path else { return };
            with_app(|a| {
                let mut folders = a.config.as_ref().map(|c| c.plugin_folders.clone()).unwrap_or_default();
                folders.push(p.display().to_string());
                a.cmd(Command::SetPluginFolders { folders });
            });
        });
    });
    store.on_plug_folder_remove(|i| {
        with_app(|a| {
            let mut folders = a.config.as_ref().map(|c| c.plugin_folders.clone()).unwrap_or_default();
            if (i as usize) < folders.len() {
                folders.remove(i as usize);
                a.cmd(Command::SetPluginFolders { folders });
            }
        });
    });
}

/// Statuses for the demo mix's plugin effects (--dev-demo-plugin): running,
/// with a few parameters.
pub fn demo_statuses(cfg: Option<&tidepool_proto::model::MixerConfig>) -> Vec<PluginStatus> {
    let Some(cfg) = cfg else { return Vec::new() };
    cfg.all_effects()
        .filter(|(_, e)| matches!(e.kind, EffectKind::Plugin(_)))
        .map(|(_, e)| PluginStatus {
            effect: e.id,
            run: PluginRun::Running,
            latency: 1024,
            plugin_latency: 0,
            has_editor: true,
            params: vec![
                PluginParam { id: 0, title: "Gain".into(), units: "x".into(), default: 0.5, value: 0.5, text: "1.00".into(), ..Default::default() },
                PluginParam { id: 1, title: "Latency".into(), default: 0.0, value: 0.0, text: "0 samples".into(), ..Default::default() },
                PluginParam { id: 2, title: "Crash".into(), steps: 1, text: "Off".into(), ..Default::default() },
            ],
            ..Default::default()
        })
        .collect()
}

impl App {
    /// --dev-demo-plugin: a plugin on the demo mix's first strip and a
    /// scanned list (display only).
    pub(crate) fn add_demo_plugin(&mut self) {
        if !self.demo {
            return;
        }
        let Some(cfg) = self.config.as_mut() else { return };
        let Some(strip) = cfg.strips.first().map(|s| s.id) else { return };
        let plugin = PluginParams { path: "builtin:test-gain".into(), class_id: "7A1D0E354C2B4F119B6E2D3A5F40C871".into(), name: "Tidepool Test Gain".into(), vendor: "Tidepool".into(), state: None };
        let _ = cfg.apply(&Command::AddPlugin { target: tidepool_proto::model::Target::Strip(strip), plugin, index: None });
        self.status.plugins = demo_statuses(self.config.as_ref());
        let entry = |name: &str, vendor: &str| PluginEntry { path: format!(r"C:\Program Files\Common Files\VST3\{name}.vst3"), class_id: "0".repeat(32), name: name.into(), vendor: vendor.into(), category: "Fx".into(), version: "1.0".into() };
        self.plugin_list = PluginList {
            plugins: vec![entry("Clean Comp", "Example Audio"), entry("Room Verb", "Example Audio"), entry("Tidepool Test Gain", "Tidepool")],
            problems: vec![tidepool_proto::ipc::PluginProblem { path: r"C:\Program Files\Common Files\VST3\Old.vst3".into(), error: "it crashed while loading".into() }],
            folders: vec![r"C:\Program Files\Common Files\VST3".into()],
            scanning: false,
            scanned_at: 1,
        };
    }
}

/// A plugin parameter edit from the generic editor: (key, normalized value).
pub fn plugin_param(key: &str) -> Option<u32> {
    plugin_param_key(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts() {
        let mut list = PluginList::default();
        assert!(scan_summary(&list).starts_with("Not scanned yet"));
        list.scanned_at = 1;
        list.plugins.push(PluginEntry { name: "Comp".into(), vendor: "Acme".into(), ..Default::default() });
        list.problems.push(Default::default());
        assert_eq!(scan_summary(&list), "1 effect found; 1 file couldn't be loaded.");
        assert_eq!(choice_label(&list.plugins[0]), "Comp — Acme");
        let mut st = PluginStatus { run: PluginRun::Running, latency: 1024, plugin_latency: 64, ..Default::default() };
        assert_eq!(status_text(Some(&st), 48_000), "Running · adds 21.3 ms (1.3 ms its own)");
        st.run = PluginRun::Stopped;
        st.message = Some("it crashed; restarting it".into());
        assert_eq!(status_text(Some(&st), 48_000), "Stopped: it crashed; restarting it");
        st.params = vec![
            PluginParam { id: 7, title: "Gain".into(), units: "dB".into(), steps: 0, default: 0.5, value: 0.25, text: "-6.0".into() },
            PluginParam { id: 9, title: "Bypass".into(), steps: 1, value: 1.0, ..Default::default() },
        ];
        let rows = param_rows(&st);
        assert_eq!((rows[0].key.as_str(), rows[0].text.as_str(), rows[0].kind), ("p7", "-6.0 dB", 0));
        assert_eq!((rows[1].kind, rows[1].on, rows[1].text.as_str()), (1, true, "1.00"));
        assert_eq!(plugin_param("p7"), Some(7));
    }
}
