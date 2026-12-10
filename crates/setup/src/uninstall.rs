//! Removing Tidepool: it's closed (so it detaches its cables), the default
//! devices that were a cable go back to what they were before Tidepool,
//! then exactly what the setup installed is removed: the files its record
//! lists, its shortcuts, "Start with Windows" if it starts this copy, the
//! uninstall entry. Files someone else put in the folder stay (and so does
//! the folder then). Settings go only if the user asks; recordings never.
//! usbip-win2 was installed by its own installer and is removed by its own
//! uninstaller, only if asked (other programs may use it).

use std::path::{Path, PathBuf};

use crate::audio::{AppOnCable, Fix};
use crate::install::{read_record, Record};
use crate::payload::valid_name;
use crate::places::{Places, ENGINE_EXE, PLUGIN_EXE, RECORD, SETUP_EXE, WINDOW_EXE};
use crate::reg::{RUN_KEY, RUN_VALUE, UNINSTALL_KEY};

/// What removing would do, for the uninstaller to show first.
pub struct Plan {
    pub record: Option<Record>,
    pub running: bool,
    pub fixes: Vec<Fix>,
    pub apps: Vec<AppOnCable>,
    pub has_settings: bool,
    pub usbip: bool,
}

pub fn plan(p: &Places) -> Plan {
    let record = read_record(p);
    let (fixes, apps) = match p.audio().then(crate::audio::now).and_then(Result::ok) {
        Some(now) => (crate::audio::fixes(&now, record.as_ref().map_or(&[][..], |r| &r.defaults_before)), crate::audio::apps_on_cables(&now)),
        None => (Vec::new(), Vec::new()),
    };
    Plan {
        running: crate::close::find().iter().any(|r| r.in_dir(&p.install_dir)),
        record,
        fixes,
        apps,
        has_settings: p.data_dir.is_dir(),
        usbip: p.test_root.is_none() && crate::usbip::installed(),
    }
}

#[derive(Clone, Debug, Default)]
pub struct Options {
    pub restore_sound: bool,
    pub delete_settings: bool,
    pub remove_usbip: bool,
}

/// The files a removal may delete from the install folder: the record's,
/// the known programs, the uninstaller and the record, and their leftover
/// copies from an update.
fn removable(record: Option<&Record>) -> Vec<String> {
    let mut names: Vec<String> = [WINDOW_EXE, ENGINE_EXE, PLUGIN_EXE, SETUP_EXE, RECORD].iter().map(|s| s.to_string()).collect();
    if let Some(r) = record {
        names.extend(r.files.iter().filter(|f| valid_name(f)).cloned());
    }
    names.sort();
    names.dedup();
    let mut out = Vec::new();
    for n in names {
        for ext in ["", ".old", ".new"] {
            out.push(format!("{n}{ext}"));
        }
    }
    out.push(format!("{RECORD}.tmp"));
    out
}

pub struct Outcome {
    pub notes: Vec<String>,
    /// The uninstaller itself and the folder are removed just after it
    /// exits (it can't remove its own running file).
    pub removes_itself: bool,
}

pub fn uninstall(p: &mut Places, plan: &Plan, opts: &Options, log: &mut dyn FnMut(String)) -> Result<Outcome, String> {
    let mut notes = Vec::new();
    if plan.running {
        log("Closing Tidepool…".into());
    }
    crate::close::close(&p.install_dir)?;

    if opts.restore_sound && p.audio() {
        for line in crate::audio::apply(&plan.fixes).into_iter().chain(crate::audio::reset_apps(&plan.apps)) {
            log(line);
        }
    }

    // Start with Windows, if it starts this copy.
    if p.reg.get(RUN_KEY, RUN_VALUE).is_some_and(|c| p.is_ours(&c)) {
        p.reg.delete_value(RUN_KEY, RUN_VALUE)?;
        log("Tidepool no longer starts with Windows".into());
    }

    // Shortcuts it made (and the Start menu one if it starts this copy).
    let mut shortcuts: Vec<PathBuf> = plan.record.as_ref().map(|r| r.shortcuts.clone()).unwrap_or_default();
    shortcuts.push(p.start_menu_shortcut());
    for s in shortcuts {
        let ours = crate::shortcut::target(&s).is_some_and(|t| t.parent().is_some_and(|d| d.to_string_lossy().eq_ignore_ascii_case(&p.install_dir.to_string_lossy())));
        if s.exists() && ours {
            let _ = std::fs::remove_file(&s);
        }
    }
    log("Removed Tidepool's shortcuts".into());

    // The program files.
    let me = std::env::current_exe().ok();
    let mut removes_itself = false;
    for name in removable(plan.record.as_ref()) {
        let path = p.install_dir.join(&name);
        if !path.exists() {
            continue;
        }
        if me.as_ref().is_some_and(|m| same_file(m, &path)) {
            removes_itself = true;
            continue;
        }
        if let Err(e) = std::fs::remove_file(&path) {
            notes.push(format!("Couldn't remove {}: {e}", path.display()));
        }
    }
    p.reg.delete_key(UNINSTALL_KEY)?;
    let left = std::fs::read_dir(&p.install_dir).map(|d| d.count()).unwrap_or(0);
    if left == 0 {
        let _ = std::fs::remove_dir(&p.install_dir);
    } else if !removes_itself || left > 1 {
        notes.push(format!("{} still has files Tidepool didn't install, so it was kept.", p.install_dir.display()));
    }
    log("Removed Tidepool's program files".into());

    if opts.delete_settings {
        match delete_settings(p) {
            Ok(()) => log("Deleted your Tidepool settings".into()),
            Err(e) => notes.push(e),
        }
    }

    if opts.remove_usbip && plan.usbip {
        log("Starting usbip-win2's uninstaller…".into());
        match crate::usbip::uninstall() {
            Ok(()) => notes.push("usbip-win2 was removed. Restart Windows to finish removing it.".into()),
            Err(e) => notes.push(format!("usbip-win2 wasn't removed: {e}.")),
        }
    }
    Ok(Outcome { notes, removes_itself })
}

fn same_file(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

/// Tidepool's settings folder (mixes, profiles, presets, logs). Only a
/// folder named Tidepool where Places says it is.
fn delete_settings(p: &Places) -> Result<(), String> {
    let d = &p.data_dir;
    let named = d.file_name().is_some_and(|n| n.eq_ignore_ascii_case("Tidepool"));
    let deep = d.components().count() >= 3;
    if !named || !deep {
        return Err(format!("{} doesn't look like Tidepool's settings folder, so it was kept", d.display()));
    }
    if !d.exists() {
        return Ok(());
    }
    std::fs::remove_dir_all(d).map_err(|e| format!("Couldn't delete {}: {e}", d.display()))
}

/// After the uninstaller exits: remove it and the folder (if empty), from
/// a hidden command prompt that waits a moment first.
pub fn remove_after_exit(p: &Places) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let exe = p.exe(SETUP_EXE);
    let dir = &p.install_dir;
    let (e, d) = (exe.display().to_string(), dir.display().to_string());
    // cmd can't quote these safely.
    if [&e, &d].iter().any(|s| s.contains('"') || s.contains('%') || s.contains('^')) {
        return Err(format!("{} couldn't remove itself; delete it by hand", exe.display()));
    }
    let script = format!("/d /s /c \"ping -n 3 127.0.0.1 >nul & del /f /q \"{e}\" & rd \"{d}\"\"");
    let sys = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    std::process::Command::new(sys.join("System32").join("cmd.exe"))
        .raw_arg(script)
        .current_dir(std::env::temp_dir())
        .creation_flags(0x0800_0000)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("couldn't remove the uninstaller: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_files_are_removable() {
        let r = Record { files: vec!["LICENSE-MIT".into(), "..\\elsewhere.txt".into()], ..Default::default() };
        let names = removable(Some(&r));
        for n in ["tidepool.exe", "tidepool.exe.old", "tidepool-setup.exe", "setup.json", "setup.json.tmp", "LICENSE-MIT", "LICENSE-MIT.new"] {
            assert!(names.contains(&n.to_string()), "{n}");
        }
        assert!(!names.iter().any(|n| n.contains("elsewhere")), "never outside the folder");
        assert!(!names.iter().any(|n| n.contains('\\') || n.contains('/')));
    }
}
