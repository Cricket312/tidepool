//! Config persistence with crash-safe writes and a last-known-good backup.

use std::io::Write;
use std::path::{Path, PathBuf};

use tidepool_proto::model::MixerConfig;

pub struct ConfigStore {
    path: PathBuf,
    backup: PathBuf,
    /// What the user is told about loading (the config couldn't be read, so
    /// Tidepool started from the backup or a new mix), until a window shows it.
    notice: Option<String>,
}

impl ConfigStore {
    pub fn new(dir: &Path) -> Self {
        Self { path: dir.join("config.json"), backup: dir.join("config.json.bak"), notice: None }
    }

    /// The data folder.
    pub fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }

    /// Load the config, falling back to the backup, then to defaults. A file
    /// that can't be understood (damaged, or written by a newer Tidepool) is
    /// set aside under a name of its own, never overwritten, and the user is
    /// told (`take_notice`).
    pub fn load(&mut self) -> (MixerConfig, String) {
        let mut kept: Vec<String> = Vec::new();
        let mut unreadable = false;
        for (p, label) in [(self.path.clone(), "config"), (self.backup.clone(), "backup config")] {
            match std::fs::read_to_string(&p) {
                Ok(text) => match serde_json::from_str::<MixerConfig>(&text) {
                    Ok(mut c) => {
                        c.sanitize();
                        if p == self.backup {
                            self.notice = Some(if unreadable || !kept.is_empty() {
                                format!(
                                    "Your mix settings couldn't be read, so Tidepool started from their backup copy (from the save before){}",
                                    kept_text(&kept)
                                )
                            } else {
                                "Your mix settings were missing, so Tidepool started from their backup copy (from the save before)".into()
                            });
                        }
                        return (c, format!("loaded {label} from {}", p.display()));
                    }
                    Err(e) => {
                        crate::warn!("{label} at {} is invalid: {e}", p.display());
                        unreadable = true;
                        if let Some(name) = set_aside(&p) {
                            kept.push(name);
                        }
                    }
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    crate::warn!("can't read {}: {e}", p.display());
                    unreadable = true;
                }
            }
        }
        if unreadable {
            self.notice = Some(format!(
                "Your mix settings and their backup copy couldn't be read, so Tidepool started with a new mix. Earlier setups can be restored in Settings → Profiles → Backups{}",
                kept_text(&kept)
            ));
        }
        (MixerConfig::default_layout(), "no saved config; using the default layout".into())
    }

    /// What to tell the user about loading, once.
    pub fn take_notice(&mut self) -> Option<String> {
        self.notice.take()
    }

    /// Write atomically: temp file (flushed to the disk), then the current
    /// file becomes the backup, then the temp file replaces it. A crash or a
    /// power cut mid-save never leaves a half-written config.
    pub fn save(&self, config: &MixerConfig) -> std::io::Result<()> {
        let text = serde_json::to_string_pretty(config).map_err(std::io::Error::other)?;
        let tmp = self.path.with_extension("json.tmp");
        {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
        }
        if self.path.exists() {
            let _ = std::fs::copy(&self.path, &self.backup);
        }
        std::fs::rename(&tmp, &self.path)
    }
}

/// Rename an unreadable file to "<name> unreadable <date time>.json" beside
/// it, so nothing overwrites it. Its new name, if that worked.
fn set_aside(p: &Path) -> Option<String> {
    let stem = p.file_name()?.to_string_lossy().replace(".json", "");
    let mut name = format!("{stem} unreadable {}.json", tidepool_engine::recorder::folder_name_now());
    let mut n = 2;
    while p.with_file_name(&name).exists() {
        name = format!("{stem} unreadable {} {n}.json", tidepool_engine::recorder::folder_name_now());
        n += 1;
    }
    match std::fs::rename(p, p.with_file_name(&name)) {
        Ok(()) => {
            crate::warn!("kept the unreadable file as {name}");
            Some(name)
        }
        Err(e) => {
            crate::warn!("couldn't set {} aside: {e}", p.display());
            None
        }
    }
}

fn kept_text(kept: &[String]) -> String {
    match kept {
        [] => String::new(),
        [one] => format!(". The unreadable file is kept in Tidepool's data folder as \"{one}\""),
        many => format!(". The unreadable files are kept in Tidepool's data folder as \"{}\"", many.join("\" and \"")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tp-config-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn files(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    fn named(name: &str) -> MixerConfig {
        let mut c = MixerConfig::default_layout();
        c.strips[0].name = name.into();
        c
    }

    #[test]
    fn saves_keep_the_one_before_as_the_backup() {
        let d = dir("save");
        let mut s = ConfigStore::new(&d);
        assert_eq!(s.load().0, MixerConfig::default_layout(), "first run: defaults");
        assert_eq!(s.take_notice(), None, "and nothing to tell");
        s.save(&named("One")).unwrap();
        s.save(&named("Two")).unwrap();
        assert_eq!(files(&d), ["config.json", "config.json.bak"], "no temp file left");
        let mut s = ConfigStore::new(&d);
        assert_eq!(s.load().0.strips[0].name, "Two");
        assert_eq!(s.take_notice(), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_unreadable_config_is_set_aside_and_the_backup_used() {
        let d = dir("bad");
        let s = ConfigStore::new(&d);
        s.save(&named("Good")).unwrap();
        s.save(&named("Newer")).unwrap();
        // Damaged (cut short), or written by a newer Tidepool.
        std::fs::write(d.join("config.json"), "{\"strips\": [").unwrap();
        let mut s = ConfigStore::new(&d);
        assert_eq!(s.load().0.strips[0].name, "Good");
        let notice = s.take_notice().expect("told");
        assert!(notice.starts_with("Your mix settings couldn't be read, so Tidepool started from their backup copy"), "{notice}");
        assert!(notice.contains("\"config unreadable "), "{notice}");
        assert_eq!(s.take_notice(), None, "once");
        let kept: Vec<String> = files(&d).into_iter().filter(|f| f.starts_with("config unreadable ")).collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(std::fs::read_to_string(d.join(&kept[0])).unwrap(), "{\"strips\": [", "kept as it was");
        // The next save doesn't copy the damaged file over the good backup.
        s.save(&named("After")).unwrap();
        let mut s = ConfigStore::new(&d);
        assert_eq!(s.load().0.strips[0].name, "After");
        std::fs::remove_file(d.join("config.json")).unwrap();
        let mut s = ConfigStore::new(&d);
        assert_eq!(s.load().0.strips[0].name, "Good", "the backup is still the good one");
        assert!(s.take_notice().unwrap().starts_with("Your mix settings were missing"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn both_unreadable_gives_a_new_mix_and_keeps_both() {
        let d = dir("both");
        std::fs::write(d.join("config.json"), "not json").unwrap();
        std::fs::write(d.join("config.json.bak"), "").unwrap();
        let mut s = ConfigStore::new(&d);
        assert_eq!(s.load().0, MixerConfig::default_layout());
        let notice = s.take_notice().expect("told");
        assert!(notice.contains("started with a new mix") && notice.contains("Settings → Profiles → Backups"), "{notice}");
        assert!(notice.contains("\" and \""), "both named: {notice}");
        let f = files(&d);
        assert_eq!(f.len(), 2);
        assert!(f.iter().any(|n| n.starts_with("config unreadable ")) && f.iter().any(|n| n.starts_with("config.bak unreadable ")), "{f:?}");
        let _ = std::fs::remove_dir_all(&d);
    }
}
