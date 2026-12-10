//! Installing (or updating) Tidepool for the current user.
//!
//! Every file is written beside its old copy first and swapped in only when
//! all of them are ready; if anything fails, the old ones are put back, so
//! an update never leaves half of each version. The record (`setup.json`)
//! lists exactly what was installed, so the uninstaller removes those and
//! nothing else.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::audio::SavedDefault;
use crate::payload::{valid_name, Payload};
use crate::places::{Places, RECORD, SETUP_EXE, WINDOW_EXE};
use crate::reg::{Value, RUN_KEY, RUN_VALUE, UNINSTALL_KEY};

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Record {
    pub version: String,
    /// In the install folder (the uninstaller and the record not included).
    pub files: Vec<String>,
    pub shortcuts: Vec<PathBuf>,
    /// The default devices before Tidepool's first install (never cables).
    #[serde(default)]
    pub defaults_before: Vec<SavedDefault>,
    /// Whether this setup ran usbip-win2's installer.
    #[serde(default)]
    pub installed_usbip: bool,
}

pub fn read_record(p: &Places) -> Option<Record> {
    serde_json::from_slice(&std::fs::read(p.install_dir.join(RECORD)).ok()?).ok()
}

pub fn write_record(p: &Places, r: &Record) -> Result<(), String> {
    let path = p.install_dir.join(RECORD);
    let tmp = path.with_extension("json.tmp");
    let json = serde_json::to_vec_pretty(r).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, json).map_err(|e| format!("couldn't write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("couldn't write {}: {e}", path.display()))
}

#[derive(Clone, Debug)]
pub struct Options {
    pub desktop_shortcut: bool,
    pub autostart: bool,
}

pub struct Outcome {
    /// Tidepool's engine was running from the install folder (and was
    /// closed for the update).
    pub engine_was_running: bool,
    pub notes: Vec<String>,
}

/// A file swapped in: where, and its old copy if there was one.
struct Swapped {
    path: PathBuf,
    old: Option<PathBuf>,
}

fn side(path: &Path, ext: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(ext);
    PathBuf::from(s)
}

/// Write every file beside its old copy, then swap them all in; on failure
/// put the old ones back.
fn put_files(files: &[(String, Vec<u8>)], dir: &Path) -> Result<Vec<Swapped>, String> {
    let mut written: Vec<PathBuf> = Vec::new();
    for (name, data) in files {
        let path = dir.join(name);
        let new = side(&path, ".new");
        if let Err(e) = std::fs::write(&new, data) {
            for p in &written {
                let _ = std::fs::remove_file(side(p, ".new"));
            }
            let _ = std::fs::remove_file(&new);
            return Err(format!("couldn't write {}: {e}", new.display()));
        }
        written.push(path);
    }
    let mut swapped: Vec<Swapped> = Vec::new();
    for path in &written {
        let new = side(path, ".new");
        let old = side(path, ".old");
        let mut had_old = None;
        let r = (|| {
            if path.exists() {
                let _ = std::fs::remove_file(&old);
                // Renaming works even while an old copy is still in use.
                std::fs::rename(path, &old)?;
                had_old = Some(old.clone());
            }
            std::fs::rename(&new, path)
        })();
        if let Err(e) = r {
            if let Some(o) = &had_old {
                let _ = std::fs::rename(o, path);
            }
            roll_back(&swapped);
            for p in &written {
                let _ = std::fs::remove_file(side(p, ".new"));
            }
            return Err(format!("couldn't put {} in place: {e}", path.display()));
        }
        swapped.push(Swapped { path: path.clone(), old: had_old });
    }
    Ok(swapped)
}

fn roll_back(swapped: &[Swapped]) {
    for s in swapped.iter().rev() {
        let _ = std::fs::remove_file(&s.path);
        if let Some(o) = &s.old {
            let _ = std::fs::rename(o, &s.path);
        }
    }
}

/// Old copies of the files are left only if they couldn't be removed (still
/// in use); the next install or the uninstaller removes them.
fn clear_old(swapped: &[Swapped]) {
    for s in swapped {
        if let Some(o) = &s.old {
            let _ = std::fs::remove_file(o);
        }
    }
}

/// Install `payload` into `p`. `log` gets a line per step.
pub fn install(p: &mut Places, payload: &Payload, opts: &Options, log: &mut dyn FnMut(String)) -> Result<Outcome, String> {
    let old = read_record(p);
    let mut notes = Vec::new();
    std::fs::create_dir_all(&p.install_dir).map_err(|e| format!("couldn't make {}: {e}", p.install_dir.display()))?;

    // A running Tidepool from this folder closes first (it saves and
    // detaches its cables).
    let running = crate::close::find().into_iter().filter(|r| r.in_dir(&p.install_dir)).count();
    if running > 0 {
        log("Closing Tidepool…".into());
    }
    let closed = crate::close::close(&p.install_dir)?;
    let engine_was_running = closed.iter().any(|r| r.is_engine());

    // The default devices before Tidepool: kept from the first install.
    let defaults_before = match &old {
        Some(r) if !r.defaults_before.is_empty() => r.defaults_before.clone(),
        _ if p.audio() => crate::audio::now().map(|n| crate::audio::to_record(&n)).unwrap_or_default(),
        _ => Vec::new(),
    };

    log(format!("Copying Tidepool {} to {}", payload.index.version, p.install_dir.display()));
    let mut files = Vec::new();
    for e in &payload.index.files {
        files.push((e.name.clone(), payload.file(e)?));
    }
    // The setup program itself, as the uninstaller (unless that's what is
    // running: a repair from the install folder).
    let me = std::env::current_exe().ok();
    let setup_path = p.exe(SETUP_EXE);
    let running_from_install = me.as_ref().is_some_and(|m| m.to_string_lossy().eq_ignore_ascii_case(&setup_path.to_string_lossy()));
    if !running_from_install {
        files.push((SETUP_EXE.to_string(), payload.program().to_vec()));
    }
    let swapped = put_files(&files, &p.install_dir)?;

    let names: Vec<String> = payload.index.files.iter().map(|e| e.name.clone()).collect();
    let mut record = Record {
        version: payload.index.version.clone(),
        files: names.clone(),
        shortcuts: Vec::new(),
        defaults_before,
        installed_usbip: old.as_ref().is_some_and(|r| r.installed_usbip),
    };
    if let Err(e) = write_record(p, &record) {
        roll_back(&swapped);
        return Err(e);
    }
    clear_old(&swapped);
    // Files the old version had and this one doesn't.
    if let Some(o) = &old {
        for f in o.files.iter().filter(|f| !names.contains(f) && valid_name(f) && f.as_str() != SETUP_EXE && f.as_str() != RECORD) {
            let _ = std::fs::remove_file(p.install_dir.join(f));
        }
    }

    // Shortcuts.
    let window = p.exe(WINDOW_EXE);
    let start = p.start_menu_shortcut();
    crate::shortcut::create(&start, &window, "Tidepool audio mixer")?;
    record.shortcuts.push(start);
    let desktop = p.desktop_shortcut();
    if opts.desktop_shortcut {
        crate::shortcut::create(&desktop, &window, "Tidepool audio mixer")?;
        record.shortcuts.push(desktop);
    } else if old.as_ref().is_some_and(|o| o.shortcuts.contains(&desktop)) {
        let _ = std::fs::remove_file(&desktop);
    }
    log("Added Tidepool to the Start menu".into());

    // Settings → Apps.
    let setup = p.exe(SETUP_EXE).display().to_string();
    let size_kb = (payload.installed_size() / 1024) as u32;
    let values = [
        ("DisplayName", Value::Str("Tidepool".into())),
        ("DisplayVersion", Value::Str(payload.index.version.clone())),
        ("Publisher", Value::Str("Tidepool".into())),
        ("DisplayIcon", Value::Str(format!("{},0", window.display()))),
        ("InstallLocation", Value::Str(p.install_dir.display().to_string())),
        ("UninstallString", Value::Str(format!("\"{setup}\" --uninstall"))),
        ("QuietUninstallString", Value::Str(format!("\"{setup}\" --uninstall --quiet"))),
        ("URLInfoAbout", Value::Str("https://github.com/Cricket312/tidepool".into())),
        ("EstimatedSize", Value::Dword(size_kb)),
        ("NoModify", Value::Dword(1)),
        ("NoRepair", Value::Dword(1)),
    ];
    for (name, v) in values {
        p.reg.set(UNINSTALL_KEY, name, v)?;
    }

    // Start with Windows: only as chosen. Another copy's value is left
    // alone unless this one is to start instead.
    let current = p.reg.get(RUN_KEY, RUN_VALUE);
    if opts.autostart {
        p.reg.set(RUN_KEY, RUN_VALUE, Value::Str(p.autostart_command()))?;
        log("Tidepool will start with Windows".into());
    } else if current.as_deref().is_some_and(|c| p.is_ours(c)) {
        p.reg.delete_value(RUN_KEY, RUN_VALUE)?;
    }
    write_record(p, &record)?;

    let others: Vec<_> = crate::close::find().into_iter().filter(|r| !r.in_dir(&p.install_dir) && r.is_engine()).collect();
    if let Some(o) = others.first() {
        notes.push(format!(
            "Another copy of Tidepool is running ({}). Close it (tray icon → Exit Tidepool) before starting this one.",
            o.path.display()
        ));
    }
    Ok(Outcome { engine_was_running, notes })
}

/// Whether the installed copy can be started now (no other copy's engine
/// is running).
pub fn can_start(p: &Places) -> bool {
    !crate::close::find().iter().any(|r| r.is_engine() && !r.in_dir(&p.install_dir))
}

/// Start the installed Tidepool (its window, which starts the engine).
pub fn start(p: &Places, background: bool) -> Result<(), String> {
    // A test install has no settings of its own: a new mix could open the
    // real devices (and route a microphone to the speakers).
    if p.test_root.is_some() {
        return Err("a test install isn't started".into());
    }
    let (exe, args): (PathBuf, &[&str]) = if background {
        (p.exe(crate::places::ENGINE_EXE), &["--background"])
    } else {
        (p.exe(WINDOW_EXE), &[])
    };
    std::process::Command::new(&exe).args(args).current_dir(&p.install_dir).spawn().map(|_| ()).map_err(|e| format!("couldn't start {}: {e}", exe.display()))
}
