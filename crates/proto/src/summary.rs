//! A compact view of the mix for small controllers such as a macro pad
//! (`get_summary`, `subscribe_summary`): names and states, without the
//! whole configuration.

use serde::{Deserialize, Serialize};

use crate::macros::MacroId;
use crate::model::MixerConfig;
use crate::profiles::ProfileId;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct Summary {
    pub inputs: Vec<ChannelSummary>,
    pub outputs: Vec<ChannelSummary>,
    pub macros: Vec<MacroSummary>,
    pub profiles: Vec<ProfileSummary>,
    /// The active profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileId>,
    pub recording: bool,
}

/// An input or output, in display order.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct ChannelSummary {
    pub id: u32,
    pub name: String,
    /// "#rrggbb".
    pub color: String,
    /// Fader, dB (−80 is off).
    pub db: f32,
    pub mute: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub solo: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MacroKind {
    #[default]
    Push,
    Toggle,
    Hold,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct MacroSummary {
    pub id: MacroId,
    pub name: String,
    pub color: String,
    pub kind: MacroKind,
    /// A toggle that's on, or a hold button held down.
    pub lit: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct ProfileSummary {
    pub id: ProfileId,
    pub name: String,
}

impl Summary {
    /// The summary of a config. `lit`: whether a macro button is lit now.
    pub fn of(config: &MixerConfig, lit: impl Fn(MacroId) -> bool, recording: bool) -> Summary {
        Summary {
            inputs: config
                .strips
                .iter()
                .map(|s| ChannelSummary { id: s.id, name: s.name.clone(), color: s.color.clone(), db: s.fader_db, mute: s.mute, solo: s.solo })
                .collect(),
            outputs: config
                .buses
                .iter()
                .map(|b| ChannelSummary { id: b.id, name: b.name.clone(), color: b.color.clone(), db: b.fader_db, mute: b.mute, solo: false })
                .collect(),
            macros: config
                .macros
                .iter()
                .map(|m| MacroSummary {
                    id: m.id,
                    name: m.name.clone(),
                    color: m.color.clone(),
                    kind: if m.hold {
                        MacroKind::Hold
                    } else if m.is_toggle() {
                        MacroKind::Toggle
                    } else {
                        MacroKind::Push
                    },
                    lit: lit(m.id),
                })
                .collect(),
            profiles: config.profiles.list.iter().map(|p| ProfileSummary { id: p.id, name: p.name.clone() }).collect(),
            profile: config.profiles.active,
            recording,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::Event;
    use crate::model::Command;

    #[test]
    fn a_summary_of_the_mix() {
        let mut cfg = MixerConfig::default_layout();
        let mic = cfg.strips[0].id;
        cfg.apply(&Command::SetFader { strip: mic, db: -6.0 }).unwrap();
        cfg.apply(&Command::SetMute { strip: mic, on: true }).unwrap();
        cfg.apply(&Command::AddMacro { name: Some("Talk".into()) }).unwrap();
        let talk = cfg.macros[0].id;
        let s = Summary::of(&cfg, |id| id == talk, true);
        assert_eq!(s.inputs.len(), cfg.strips.len());
        assert_eq!((s.inputs[0].name.as_str(), s.inputs[0].db, s.inputs[0].mute), (cfg.strips[0].name.as_str(), -6.0, true));
        assert_eq!(s.outputs[0].id, cfg.buses[0].id);
        assert_eq!(s.macros, [MacroSummary { id: talk, name: "Talk".into(), color: cfg.macros[0].color.clone(), kind: MacroKind::Push, lit: true }]);
        assert!(s.recording && s.profiles.is_empty() && s.profile.is_none());
        let j = serde_json::to_string(&Event::Summary(s.clone())).unwrap();
        assert!(j.starts_with(r#"{"ev":"summary","inputs":[{"id":"#), "{j}");
        assert!(!j.contains("\"solo\"") && !j.contains("\"profile\""), "left out when off or none: {j}");
        let back: Event = serde_json::from_str(&j).unwrap();
        assert_eq!(back, Event::Summary(s));
    }
}
