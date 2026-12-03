//! What Tidepool's engine and its plugin host process (`tidepool-plugin`)
//! share.
//!
//! - **Audio**: a shared-memory [`Channel`] with two single-producer,
//!   single-consumer rings (engine → host input, host → engine output) and
//!   an auto-reset wake event. The engine's audio thread only copies into
//!   and out of the rings and signals the event: it never waits for the
//!   host. The host starts the output ring `prefill` frames ahead, so the
//!   round trip has a fixed delay (reported to latency compensation); if
//!   the host falls behind or dies, the engine passes audio through dry.
//! - **Control**: JSON lines over the host's stdin/stdout ([`ToHost`],
//!   [`FromHost`]): load a plugin, parameters, state, editor window.

use serde::{Deserialize, Serialize};

pub mod b64;
#[cfg(windows)]
mod shm;
#[cfg(windows)]
pub use shm::Channel;

/// Format version of the shared memory layout and messages.
pub const PROTOCOL: u32 = 1;

/// A plugin class found in a .vst3 file (scan result).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PluginClass {
    /// The processor class id, 32 hex digits.
    pub class_id: String,
    pub name: String,
    pub vendor: String,
    #[serde(default)]
    pub version: String,
    /// VST3 subcategories ("Fx|Dynamics"...).
    #[serde(default)]
    pub category: String,
}

/// `tidepool-plugin --scan <path>` prints one of these.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ScanResult {
    pub path: String,
    #[serde(default)]
    pub classes: Vec<PluginClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A plugin parameter, as the host reports it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ParamInfo {
    pub id: u32,
    pub title: String,
    #[serde(default)]
    pub units: String,
    /// 0: continuous; else the number of steps.
    #[serde(default)]
    pub steps: i32,
    pub default: f64,
    pub value: f64,
    /// The plugin's own display of the value ("-12.0 dB").
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "msg", rename_all = "snake_case")]
pub enum ToHost {
    /// Load `class_id` from `path` ("builtin:test-gain" for the linked-in
    /// test plugin), open the shared-memory `channel`, restore `state`.
    Load { path: String, class_id: String, sample_rate: u32, max_block: u32, channel: String, prefill: u32, state: Option<PluginState> },
    /// Use a new shared-memory channel (after the engine restarted).
    Attach { channel: String, prefill: u32 },
    SetParam { id: u32, value: f64 },
    GetState,
    OpenEditor,
    CloseEditor,
    Quit,
}

/// A plugin's saved state: its processor's and its controller's.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct PluginState {
    /// Base64.
    pub component: String,
    /// Base64.
    #[serde(default)]
    pub controller: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "msg", rename_all = "snake_case")]
pub enum FromHost {
    Loaded { name: String, vendor: String, latency: u32, has_editor: bool, params: Vec<ParamInfo> },
    Error { message: String },
    /// A parameter moved (in the plugin's own window, usually).
    ParamChanged { id: u32, value: f64, #[serde(default)] text: String },
    /// Something changed that the saved state should get.
    StateDirty,
    State { state: PluginState },
    LatencyChanged { latency: u32 },
    EditorOpen { open: bool },
}

impl FromHost {
    pub fn line(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

impl ToHost {
    pub fn line(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip() {
        let m = ToHost::Load {
            path: "builtin:test-gain".into(),
            class_id: "00".into(),
            sample_rate: 48_000,
            max_block: 2048,
            channel: "c".into(),
            prefill: 512,
            state: Some(PluginState { component: b64::encode(&[1, 2, 3]), controller: String::new() }),
        };
        let line = m.line();
        assert!(line.starts_with(r#"{"msg":"load""#), "{line}");
        assert_eq!(serde_json::from_str::<ToHost>(&line).unwrap(), m);
        let f = FromHost::LatencyChanged { latency: 64 };
        assert_eq!(serde_json::from_str::<FromHost>(&f.line()).unwrap(), f);
    }
}
