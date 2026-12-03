//! Config persistence with crash-safe writes and a last-known-good backup.

use std::path::{Path, PathBuf};

use tidepool_proto::model::MixerConfig;

pub struct ConfigStore {
    path: PathBuf,
    backup: PathBuf,
}

impl ConfigStore {
    pub fn new(dir: &Path) -> Self {
        Self { path: dir.join("config.json"), backup: dir.join("config.json.bak") }
    }

    /// The data folder.
    pub fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }

    /// Load the config, falling back to the backup, then to defaults.
    pub fn load(&self) -> (MixerConfig, String) {
        for (p, label) in [(&self.path, "config"), (&self.backup, "backup config")] {
            match std::fs::read_to_string(p) {
                Ok(text) => match serde_json::from_str::<MixerConfig>(&text) {
                    Ok(mut c) => {
                        c.sanitize();
                        return (c, format!("loaded {label} from {}", p.display()));
                    }
                    Err(e) => crate::warn!("{label} at {} is invalid: {e}", p.display()),
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => crate::warn!("can't read {}: {e}", p.display()),
            }
        }
        (MixerConfig::default_layout(), "no saved config; using the default layout".into())
    }

    /// Write atomically: temp file, then the current file becomes the backup,
    /// then the temp file replaces it. A crash mid-save never leaves a
    /// half-written config.
    pub fn save(&self, config: &MixerConfig) -> std::io::Result<()> {
        let text = serde_json::to_string_pretty(config).map_err(std::io::Error::other)?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, text)?;
        if self.path.exists() {
            let _ = std::fs::copy(&self.path, &self.backup);
        }
        std::fs::rename(&tmp, &self.path)
    }
}
