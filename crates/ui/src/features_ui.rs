//! Settings → Features: switch optional parts off, with what each costs now
//! (measured by the engine from that part's own threads and processes, and
//! asked for every 2 s while Settings is open). What's off also disappears
//! from the rest of the window: the Record and Diagnostics pages, plugin
//! scanning, hotkey notes.

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use tidepool_proto::features::{Feature, FeatureCost};
use tidepool_proto::model::{Command, MixerConfig};

use crate::{with_app, App, AppWindow, FeatureRow, Features};

/// The parts in the order shown: key, title, what it is and what "off" does.
const PARTS: [(&str, &str, &str); 9] = [
    ("vst3", "VST3 plugins", "Effects from other makers, each in its own process. Off: no plugin starts, plugin effects pass audio through untouched, and there's no scanning."),
    ("network", "Network audio (VBAN)", "Audio to and from other computers on your network (Audio page). Off: nothing is sent or received."),
    ("recording", "Recording", "Multitrack recording. Off: the Record page is hidden and recording can't start."),
    ("hotkeys", "Hotkeys", "Keyboard shortcuts for macro buttons and profiles, from any app. Off: none are registered, so other apps get those keys."),
    ("api_clients", "Other apps", "The macro pad, Aqua Glass and scripts, through Tidepool's local API. Off: only this window connects, and apps already connected are disconnected."),
    ("diagnostics", "Diagnostics", "Engine statistics (Diagnostics page). Off: the page is hidden and nothing is gathered."),
    ("auto_profiles", "Automatic profiles", "Profiles that switch on their own while an app runs or a device is plugged in (Profiles, above). Off: nothing is watched. Every profile shares this switch."),
    ("level_triggers", "Level triggers", "Macro buttons pressed by a level going over a threshold (Macros page). Off: no levels are watched."),
    ("midi", "MIDI", "MIDI controllers (MIDI, above). Off: no controller is opened, so other apps can use them."),
];

fn feature_of(key: &str) -> Option<Feature> {
    Some(match key {
        "vst3" => Feature::Vst3,
        "recording" => Feature::Recording,
        "hotkeys" => Feature::Hotkeys,
        "api_clients" => Feature::ApiClients,
        "diagnostics" => Feature::Diagnostics,
        "auto_profiles" => Feature::AutoProfiles,
        "level_triggers" => Feature::LevelTriggers,
        "midi" => Feature::Midi,
        _ => return None,
    })
}

/// Whether a part is on in this config (network audio has its own switch).
pub fn is_on(cfg: &MixerConfig, key: &str) -> bool {
    match key {
        "network" => cfg.vban.enabled,
        k => feature_of(k).is_none_or(|f| cfg.features.get(f)),
    }
}

/// The command that switches a part on or off.
pub fn toggle_command(cfg: &MixerConfig, key: &str) -> Option<Command> {
    let on = !is_on(cfg, key);
    match key {
        "network" => Some(Command::SetVbanEnabled { on }),
        k => feature_of(k).map(|feature| Command::SetFeature { feature, on }),
    }
}

/// One line on what a part costs now.
pub fn cost_text(on: bool, cost: Option<&FeatureCost>, engine: bool) -> String {
    if !on {
        return "Off: none of it runs.".into();
    }
    let Some(c) = cost else {
        return if engine { "Measuring…".into() } else { "Measured by the engine, which isn't running.".into() };
    };
    let mut parts = Vec::new();
    let cpu = if c.cpu_pct < 0.05 { "under 0.1 % CPU".to_string() } else { format!("{:.1} % CPU", c.cpu_pct) };
    parts.push(cpu);
    if c.processes > 0 {
        let mb = (c.memory as f64 / 1_048_576.0).round();
        parts.push(format!("{} process{}, {mb:.0} MB", c.processes, if c.processes == 1 { "" } else { "es" }));
    }
    if c.threads > 0 {
        parts.push(format!("{} thread{}", c.threads, if c.threads == 1 { "" } else { "s" }));
    }
    if !c.detail.is_empty() {
        parts.push(c.detail.clone());
    }
    format!("Now: {}", parts.join(" · "))
}

impl App {
    /// The Features card and the "what's off" flags the other pages use.
    pub(crate) fn refresh_features(&mut self) {
        let Some(ui) = self.ui() else { return };
        let f = ui.global::<Features>();
        let Some(cfg) = self.config.as_ref() else { return };
        let engine = !self.demo && ui.global::<crate::Store>().get_connected();
        let rows: Vec<FeatureRow> = PARTS
            .iter()
            .map(|(key, title, hint)| {
                let on = is_on(cfg, key);
                let cost = self.costs.iter().find(|c| c.feature == *key);
                FeatureRow { key: (*key).into(), title: (*title).into(), hint: (*hint).into(), cost: cost_text(on, cost, engine).into(), on }
            })
            .collect();
        f.set_rows(ModelRc::new(VecModel::from(rows)));
        f.set_vst3(cfg.features.vst3);
        f.set_recording(cfg.features.recording);
        f.set_hotkeys(cfg.features.hotkeys);
        f.set_diagnostics(cfg.features.diagnostics);
        // A page that was just switched off: back to the mixer.
        if self.page != 0 && self.page != crate::PAGE_SETTINGS && !self.sidebar_pages().contains(&self.page) {
            self.page = 0;
            ui.set_page(0);
        }
    }

    pub(crate) fn feature_toggle(&mut self, key: &str) {
        let Some(cmd) = self.config.as_ref().and_then(|c| toggle_command(c, key)) else { return };
        self.cmd(cmd);
    }
}

pub fn connect(ui: &AppWindow) {
    ui.global::<Features>().on_toggle(|key: SharedString| {
        with_app(|a| a.feature_toggle(&key));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_map_to_commands_and_costs_read_plainly() {
        let mut cfg = MixerConfig::default();
        assert!(PARTS.iter().all(|(k, _, _)| *k == "network" || is_on(&cfg, k)), "all on, network off, by default");
        assert!(!is_on(&cfg, "network"));
        assert_eq!(toggle_command(&cfg, "network"), Some(Command::SetVbanEnabled { on: true }));
        let off = toggle_command(&cfg, "api_clients").unwrap();
        assert_eq!(off, Command::SetFeature { feature: Feature::ApiClients, on: false });
        cfg.apply(&off).unwrap();
        assert!(!is_on(&cfg, "api_clients"));
        assert_eq!(toggle_command(&cfg, "bogus"), None);

        assert_eq!(cost_text(false, None, true), "Off: none of it runs.");
        assert_eq!(cost_text(true, None, true), "Measuring…");
        let c = FeatureCost { feature: "vst3".into(), cpu_pct: 2.345, memory: 85 * 1_048_576, threads: 2, processes: 2, detail: "2 plugins running".into() };
        assert_eq!(cost_text(true, Some(&c), true), "Now: 2.3 % CPU · 2 processes, 85 MB · 2 threads · 2 plugins running");
        let idle = FeatureCost { feature: "recording".into(), detail: "nothing runs until you record".into(), ..Default::default() };
        assert_eq!(cost_text(true, Some(&idle), true), "Now: under 0.1 % CPU · nothing runs until you record");
    }
}
