//! Recorder settings: which strips and buses become tracks, where the files
//! go and in what format. Starting and stopping are requests to the engine
//! (`Request::StartRecording`/`StopRecording`), not config: the settings
//! are remembered, a recording isn't.

use serde::{Deserialize, Serialize};

use crate::model::Target;

/// Most tracks in one recording.
pub const MAX_TRACKS: usize = 32;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RecordFormat {
    /// 24-bit PCM WAV: what most programs expect.
    #[default]
    Wav24,
    /// 32-bit float WAV: exactly what the mixer produced, never clips.
    WavFloat,
}

impl RecordFormat {
    pub const ALL: [RecordFormat; 2] = [RecordFormat::Wav24, RecordFormat::WavFloat];

    pub fn label(self) -> &'static str {
        match self {
            RecordFormat::Wav24 => "WAV, 24-bit",
            RecordFormat::WavFloat => "WAV, 32-bit float",
        }
    }

    pub fn bytes_per_sample(self) -> u16 {
        match self {
            RecordFormat::Wav24 => 3,
            RecordFormat::WavFloat => 4,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RecordingConfig {
    /// Where recordings go; None: the user's Music folder, "Tidepool
    /// Recordings". Each recording gets a folder of its own, named by date
    /// and time, with one stereo file per track.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    pub format: RecordFormat,
    /// Strips (after their effects and mute, before the fader) and buses
    /// (as heard), in order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<Target>,
}

impl RecordingConfig {
    /// Tracks that still exist, once each, at most MAX_TRACKS; a blank
    /// folder means the default.
    pub fn sanitize(&mut self, existing: &[Target]) {
        let mut seen = Vec::new();
        self.tracks.retain(|t| existing.contains(t) && !seen.contains(t) && {
            seen.push(*t);
            true
        });
        self.tracks.truncate(MAX_TRACKS);
        if self.folder.as_deref().is_some_and(|f| f.trim().is_empty()) {
            self.folder = None;
        }
    }
}

/// A file name from a strip or bus name: no characters Windows forbids, no
/// trailing dots or spaces, not a reserved device name.
pub fn file_stem(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
    let s = s.trim().trim_end_matches(['.', ' ']).to_string();
    let reserved = ["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "LPT1", "LPT2", "LPT3"];
    if s.is_empty() || reserved.iter().any(|r| r.eq_ignore_ascii_case(&s)) {
        format!("Track {s}").trim().to_string()
    } else {
        s.chars().take(80).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_sanitize() {
        assert_eq!(file_stem("Mic: left/right?"), "Mic_ left_right_");
        assert_eq!(file_stem(" Game ... "), "Game");
        assert_eq!(file_stem("con"), "Track con");
        assert_eq!(file_stem(""), "Track");
        let mut r = RecordingConfig { folder: Some("  ".into()), tracks: vec![Target::Strip(1), Target::Strip(9), Target::Strip(1), Target::Bus(2)], ..Default::default() };
        r.sanitize(&[Target::Strip(1), Target::Bus(2)]);
        assert_eq!(r.tracks, [Target::Strip(1), Target::Bus(2)]);
        assert_eq!(r.folder, None);
        assert_eq!(serde_json::to_string(&RecordingConfig::default()).unwrap(), r#"{"format":"wav24"}"#);
    }
}
