//! Profiles on disk (Settings → Profiles): each profile's file, backups of
//! all of them, what automatic switching watches (running programs), and
//! when it switches.
//!
//! - `profiles/<id>.json`: a profile's setup (`ProfileFile`), rewritten
//!   with the config while it's the active one.
//! - `backups/<date time>.json`: the config and every profile at that
//!   moment. One a day (when the engine runs), one before a profile is
//!   deleted or a backup restored, and any made by hand; the newest
//!   [`KEEP_BACKUPS`] are kept.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use tidepool_proto::ipc::BackupInfo;
use tidepool_proto::model::MixerConfig;
use tidepool_proto::profiles::{app_key, ProfileFile, ProfileId};

pub const KEEP_BACKUPS: usize = 20;
/// A daily backup when the newest is older than this.
pub const BACKUP_EVERY: Duration = Duration::from_secs(24 * 3600);

/// A backup file.
#[derive(Serialize, Deserialize)]
pub struct Backup {
    pub tidepool_backup: u32,
    pub why: String,
    pub config: MixerConfig,
    #[serde(default)]
    pub profiles: BTreeMap<ProfileId, ProfileFile>,
}

/// Enough of a backup to list it.
#[derive(Deserialize)]
struct BackupHead {
    why: String,
    #[serde(default)]
    profiles: BTreeMap<ProfileId, serde::de::IgnoredAny>,
}

pub struct ProfileStore {
    dir: PathBuf,
    backups: PathBuf,
}

/// Write through a temporary file, so a crash never leaves half a file.
fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// "2026-12-04 15.30.10": local time, as a file name (as recordings' folders).
fn stamp_now() -> String {
    tidepool_engine::recorder::folder_name_now()
}

/// A backup's file name: the stamp, perhaps " 2", and ".json". Nothing that
/// could reach outside the folder.
fn valid_backup_name(name: &str) -> bool {
    name.ends_with(".json") && name.len() < 64 && name.bytes().all(|b| b.is_ascii_digit() || b" -.json".contains(&b))
}

/// "2026-12-04 15.30.10.json" → "2026-12-04 15:30".
fn made_label(name: &str) -> String {
    let s = name.trim_end_matches(".json");
    match (s.get(0..10), s.get(11..13), s.get(14..16)) {
        (Some(d), Some(h), Some(m)) => format!("{d} {h}:{m}"),
        _ => s.to_string(),
    }
}

impl ProfileStore {
    pub fn new(data_dir: &Path) -> Self {
        Self { dir: data_dir.join("profiles"), backups: data_dir.join("backups") }
    }

    fn path(&self, id: ProfileId) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    pub fn read(&self, id: ProfileId) -> Result<ProfileFile, String> {
        let text = std::fs::read_to_string(self.path(id)).map_err(|e| format!("can't read the profile's file ({e})"))?;
        ProfileFile::parse(&text)
    }

    pub fn write(&self, id: ProfileId, file: &ProfileFile) -> Result<(), String> {
        let text = serde_json::to_string_pretty(file).map_err(|e| e.to_string())?;
        write_atomic(&self.path(id), &text).map_err(|e| format!("can't save the profile ({e})"))
    }

    pub fn delete(&self, id: ProfileId) {
        let _ = std::fs::remove_file(self.path(id));
    }

    /// Back up the config and every profile in its list; the backup's name.
    pub fn back_up(&self, config: &MixerConfig, why: &str) -> Result<String, String> {
        let profiles = config.profiles.list.iter().filter_map(|p| self.read(p.id).ok().map(|f| (p.id, f))).collect();
        let b = Backup { tidepool_backup: 1, why: why.to_string(), config: config.clone(), profiles };
        let text = serde_json::to_string(&b).map_err(|e| e.to_string())?;
        let stamp = stamp_now();
        let name = (1..)
            .map(|n| if n == 1 { format!("{stamp}.json") } else { format!("{stamp} {n}.json") })
            .find(|n| !self.backups.join(n).exists())
            .unwrap_or_default();
        write_atomic(&self.backups.join(&name), &text).map_err(|e| format!("can't save a backup ({e})"))?;
        self.prune();
        Ok(name)
    }

    /// Backup files, newest first.
    fn files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.backups)
            .map(|rd| rd.filter_map(|e| e.ok()).filter_map(|e| e.file_name().into_string().ok()).filter(|n| valid_backup_name(n)).collect())
            .unwrap_or_default();
        // By time, then by the number added for a second backup in the
        // same second ("… 2.json" after "….json").
        let key = |n: &String| {
            let s = n.trim_end_matches(".json");
            let (stamp, nth) = s.split_at(s.len().min(19));
            (stamp.to_string(), nth.trim().parse::<u32>().unwrap_or(1))
        };
        names.sort_by_key(|n| std::cmp::Reverse(key(n)));
        names
    }

    fn prune(&self) {
        for old in self.files().into_iter().skip(KEEP_BACKUPS) {
            let _ = std::fs::remove_file(self.backups.join(old));
        }
    }

    pub fn list_backups(&self) -> Vec<BackupInfo> {
        self.files()
            .into_iter()
            .filter_map(|name| {
                let p = self.backups.join(&name);
                let text = std::fs::read_to_string(&p).ok()?;
                let head: BackupHead = serde_json::from_str(&text).ok()?;
                Some(BackupInfo { made: made_label(&name), why: head.why, profiles: head.profiles.len() as u32, bytes: text.len() as u64, name })
            })
            .collect()
    }

    pub fn read_backup(&self, name: &str) -> Result<Backup, String> {
        if !valid_backup_name(name) {
            return Err(format!("no backup called \"{name}\""));
        }
        let text = std::fs::read_to_string(self.backups.join(name)).map_err(|e| format!("can't read the backup ({e})"))?;
        serde_json::from_str(&text).map_err(|e| format!("the backup is damaged ({e})"))
    }

    /// How old the newest backup is (None: there's none).
    pub fn newest_backup_age(&self) -> Option<Duration> {
        let newest = self.files().into_iter().next()?;
        let modified = std::fs::metadata(self.backups.join(newest)).and_then(|m| m.modified()).ok()?;
        Some(SystemTime::now().duration_since(modified).unwrap_or_default())
    }
}

/// Program files of running processes, as [`app_key`] gives them.
pub fn running_apps() -> HashSet<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    let mut out = HashSet::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            out.insert(app_key(&String::from_utf16_lossy(&e.szExeFile[..len])));
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// When automatic switching switches: when what the rules pick changes.
/// Switched to a profile on its own, it goes back to the one before when
/// the rule stops applying, unless the user switched in the meantime.
#[derive(Default)]
pub struct AutoSwitcher {
    /// What the rules picked at the last look.
    wanted: Option<ProfileId>,
    /// The profile switched to on its own, and the one to go back to.
    switched: Option<(ProfileId, Option<ProfileId>)>,
}

impl AutoSwitcher {
    /// The rules pick `wanted` now and `active` is the active profile: the
    /// profile to switch to, if any.
    pub fn step(&mut self, wanted: Option<ProfileId>, active: Option<ProfileId>) -> Option<ProfileId> {
        if wanted == self.wanted {
            return None;
        }
        self.wanted = wanted;
        match wanted {
            Some(p) if active == Some(p) => None,
            Some(p) => {
                let back = match self.switched {
                    Some((_, back)) => back,
                    None => active,
                };
                self.switched = Some((p, back));
                Some(p)
            }
            None => {
                let (p, back) = self.switched.take()?;
                if active == Some(p) {
                    back
                } else {
                    None
                }
            }
        }
    }

    /// The user switched: nothing to go back to.
    pub fn by_hand(&mut self) {
        self.switched = None;
    }

    /// Nothing is watched (no rules, or switched off): start afresh, so a
    /// rule that applies later switches again.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_on_and_back_unless_the_user_switched() {
        let mut a = AutoSwitcher::default();
        assert_eq!(a.step(None, Some(1)), None);
        // OBS starts: to profile 2; it closes: back to 1.
        assert_eq!(a.step(Some(2), Some(1)), Some(2));
        assert_eq!(a.step(Some(2), Some(2)), None, "only on a change");
        assert_eq!(a.step(None, Some(2)), Some(1));
        // Again, but the user picks 3 meanwhile: stays on 3.
        assert_eq!(a.step(Some(2), Some(1)), Some(2));
        a.by_hand();
        assert_eq!(a.step(None, Some(3)), None);
        // A second rule takes over: back goes to the first profile.
        assert_eq!(a.step(Some(2), Some(1)), Some(2));
        assert_eq!(a.step(Some(4), Some(2)), Some(4));
        assert_eq!(a.step(None, Some(4)), Some(1));
        // Already on it: nothing to do, nothing to go back to.
        assert_eq!(a.step(Some(1), Some(1)), None);
        assert_eq!(a.step(None, Some(1)), None);
        // Rules removed while switched in, then back: it switches again.
        assert_eq!(a.step(Some(2), Some(1)), Some(2));
        a.reset();
        assert_eq!(a.step(Some(2), Some(1)), Some(2));
    }

    #[test]
    fn profiles_and_backups_on_disk() {
        let dir = std::env::temp_dir().join(format!("tp-profiles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ProfileStore::new(&dir);
        let mut cfg = MixerConfig::default_layout();
        let id = cfg.profiles.add("Gaming").unwrap();
        let file = ProfileFile::of(&cfg, "Gaming", Some(serde_json::json!({"view": {"mode": "compact"}})));
        store.write(id, &file).unwrap();
        assert_eq!(store.read(id).unwrap(), file);
        assert!(store.read(99).is_err());

        assert!(store.newest_backup_age().is_none());
        let first = store.back_up(&cfg, "by hand").unwrap();
        let second = store.back_up(&cfg, "daily").unwrap();
        assert_ne!(first, second, "two in one second get different names");
        let list = store.list_backups();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, second, "newest first");
        assert_eq!((list[0].why.as_str(), list[0].profiles), ("daily", 1));
        assert_eq!(list[0].made.len(), 16, "\"2026-12-04 15:30\"");
        let b = store.read_backup(&first).unwrap();
        assert_eq!(b.profiles[&id], file);
        assert!(store.read_backup("..\\config.json").is_err(), "nothing outside the folder");
        assert!(store.newest_backup_age().unwrap() < Duration::from_secs(60));

        for _ in 0..KEEP_BACKUPS + 3 {
            store.back_up(&cfg, "daily").unwrap();
        }
        assert_eq!(store.list_backups().len(), KEEP_BACKUPS);
        store.delete(id);
        assert!(store.read(id).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn this_test_runner_is_running() {
        let apps = running_apps();
        let me = std::env::current_exe().unwrap();
        assert!(apps.contains(&app_key(&me.to_string_lossy())), "{} in {} processes", me.display(), apps.len());
    }
}
