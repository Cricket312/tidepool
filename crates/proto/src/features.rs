//! Optional parts of Tidepool (Settings → Features). A part that's switched
//! off doesn't start at all: no threads, processes or registrations. Network
//! audio has its own switch already (`vban.enabled`); the window shows it
//! with these.

use serde::{Deserialize, Serialize};

/// Which optional parts run. A config from before these existed loads with
/// everything on, as it ran then.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Features {
    /// VST3 plugins: their processes and scanning. Off: plugin effects
    /// pass audio through, untouched.
    pub vst3: bool,
    /// Recording. Off: recording can't start.
    pub recording: bool,
    /// Global hotkeys for macro buttons. Off: none are registered.
    pub hotkeys: bool,
    /// Other apps using the local API (the macro pad, Aqua Glass, scripts).
    /// Off: only Tidepool's own window and tray connect.
    pub api_clients: bool,
    /// Engine statistics for the Diagnostics page. Off: none are gathered.
    pub diagnostics: bool,
    /// Profiles switching on their own when an app runs or a device is
    /// plugged in. Off: nothing is watched. Every profile shares it.
    pub auto_profiles: bool,
    /// Macro buttons pressed by a level going over a threshold. Off: no
    /// levels are watched.
    pub level_triggers: bool,
    /// MIDI controllers. Off: none are opened.
    pub midi: bool,
}

impl Default for Features {
    fn default() -> Self {
        Self { vst3: true, recording: true, hotkeys: true, api_clients: true, diagnostics: true, auto_profiles: true, level_triggers: true, midi: true }
    }
}

/// One switch, for `set_feature`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Feature {
    Vst3,
    Recording,
    Hotkeys,
    ApiClients,
    Diagnostics,
    AutoProfiles,
    LevelTriggers,
    Midi,
}

impl Feature {
    pub const ALL: [Feature; 8] = [
        Feature::Vst3,
        Feature::Recording,
        Feature::Hotkeys,
        Feature::ApiClients,
        Feature::Diagnostics,
        Feature::AutoProfiles,
        Feature::LevelTriggers,
        Feature::Midi,
    ];
}

impl Features {
    pub fn get(&self, f: Feature) -> bool {
        match f {
            Feature::Vst3 => self.vst3,
            Feature::Recording => self.recording,
            Feature::Hotkeys => self.hotkeys,
            Feature::ApiClients => self.api_clients,
            Feature::Diagnostics => self.diagnostics,
            Feature::AutoProfiles => self.auto_profiles,
            Feature::LevelTriggers => self.level_triggers,
            Feature::Midi => self.midi,
        }
    }

    pub fn set(&mut self, f: Feature, on: bool) {
        match f {
            Feature::Vst3 => self.vst3 = on,
            Feature::Recording => self.recording = on,
            Feature::Hotkeys => self.hotkeys = on,
            Feature::ApiClients => self.api_clients = on,
            Feature::Diagnostics => self.diagnostics = on,
            Feature::AutoProfiles => self.auto_profiles = on,
            Feature::LevelTriggers => self.level_triggers = on,
            Feature::Midi => self.midi = on,
        }
    }
}

/// What an optional part costs right now, measured by the engine from the
/// threads and processes that belong to it (`get_costs`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct FeatureCost {
    /// "vst3", "network", "recording", "hotkeys", "api_clients", "diagnostics",
    /// "auto_profiles", "level_triggers", "midi".
    pub feature: String,
    /// Share of the whole CPU (all cores, as Task Manager shows it) since the
    /// previous `get_costs`, percent.
    pub cpu_pct: f32,
    /// Memory of its own processes (plugin hosts), bytes. 0 when it runs
    /// inside the engine process, where memory isn't kept apart.
    pub memory: u64,
    /// Threads in the engine and processes of its own now.
    pub threads: u32,
    pub processes: u32,
    /// What is running: "2 plugins", "3 hotkeys", "nothing running".
    pub detail: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_files_have_everything_on_and_switches_round_trip() {
        let f: Features = serde_json::from_str("{}").unwrap();
        assert!(Feature::ALL.iter().all(|&x| f.get(x)));
        let mut f = Features::default();
        f.set(Feature::ApiClients, false);
        f.set(Feature::Vst3, false);
        let back: Features = serde_json::from_str(&serde_json::to_string(&f).unwrap()).unwrap();
        assert_eq!(back, f);
        assert!(!back.get(Feature::ApiClients) && !back.get(Feature::Vst3) && back.get(Feature::Hotkeys));
        let cmd: Feature = serde_json::from_str("\"api_clients\"").unwrap();
        assert_eq!(cmd, Feature::ApiClients);
    }
}
