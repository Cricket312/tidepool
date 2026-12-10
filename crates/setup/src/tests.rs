//! Installing, updating and removing, end to end, in test installs (each
//! in a temporary folder of its own: the registry in a file there, Windows'
//! sound settings untouched).

use std::path::{Path, PathBuf};

use crate::install::{self, read_record};
use crate::payload::{pack, Payload};
use crate::places::{Places, ENGINE_EXE, PLUGIN_EXE, RECORD, SETUP_EXE, WINDOW_EXE};
use crate::reg::{FileReg, Reg, Value, RUN_KEY, RUN_VALUE, UNINSTALL_KEY};
use crate::uninstall;

struct Root(PathBuf);

impl Root {
    fn new(name: &str) -> Root {
        let r = std::env::temp_dir().join(format!("tp-setup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&r);
        std::fs::create_dir_all(&r).unwrap();
        Root(r)
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const PROGRAM: &[u8] = b"MZ the setup program";

fn installer(version: &str, files: &[(&str, &str)]) -> Payload {
    let files: Vec<(String, Vec<u8>)> = files.iter().map(|(n, c)| (n.to_string(), c.as_bytes().to_vec())).collect();
    Payload::read(pack(PROGRAM, &files, version).unwrap()).unwrap().unwrap()
}

fn v1() -> Payload {
    installer("0.1.0", &[(WINDOW_EXE, "window 1"), (ENGINE_EXE, "engine 1"), (PLUGIN_EXE, "plugin 1"), ("LICENSE-MIT", "mit"), ("OLD-NOTES.txt", "old")])
}

fn v2() -> Payload {
    installer("0.2.0", &[(WINDOW_EXE, "window 2"), (ENGINE_EXE, "engine 2"), (PLUGIN_EXE, "plugin 2"), ("LICENSE-MIT", "mit")])
}

fn read(p: &Path) -> String {
    String::from_utf8(std::fs::read(p).unwrap()).unwrap()
}

fn reg(root: &Root) -> FileReg {
    FileReg::open(root.0.join("registry.json"))
}

fn no_log() -> impl FnMut(String) {
    |_| {}
}

#[test]
fn install_update_and_remove() {
    let _com = crate::com();
    let root = Root::new("cycle");
    let mut p = Places::test(&root.0);
    let opts = install::Options { desktop_shortcut: true, autostart: true };

    // Install.
    let out = install::install(&mut p, &v1(), &opts, &mut no_log()).unwrap();
    assert!(!out.engine_was_running);
    let dir = p.install_dir.clone();
    assert_eq!(read(&dir.join(WINDOW_EXE)), "window 1");
    assert_eq!(std::fs::read(dir.join(SETUP_EXE)).unwrap(), PROGRAM, "the uninstaller is the program without the files");
    let rec = read_record(&p).unwrap();
    assert_eq!(rec.version, "0.1.0");
    assert_eq!(rec.files.len(), 5);
    assert!(rec.defaults_before.is_empty(), "a test install doesn't read the sound settings");
    for lnk in [p.start_menu_shortcut(), p.desktop_shortcut()] {
        assert_eq!(crate::shortcut::target(&lnk).unwrap(), dir.join(WINDOW_EXE), "{}", lnk.display());
    }
    let r = reg(&root);
    let u = r.values(UNINSTALL_KEY);
    assert_eq!(u.get("displayname"), Some(&Value::Str("Tidepool".into())));
    assert_eq!(u.get("displayversion"), Some(&Value::Str("0.1.0".into())));
    assert_eq!(u.get("uninstallstring"), Some(&Value::Str(format!("\"{}\" --uninstall", dir.join(SETUP_EXE).display()))));
    assert_eq!(u.get("nomodify"), Some(&Value::Dword(1)));
    assert_eq!(r.get(RUN_KEY, RUN_VALUE), Some(p.autostart_command()));

    // Something of the user's in the folder.
    std::fs::write(dir.join("my notes.txt"), "mine").unwrap();

    // Update: a file gone, the others new, no desktop shortcut, no autostart.
    let opts = install::Options { desktop_shortcut: false, autostart: false };
    install::install(&mut p, &v2(), &opts, &mut no_log()).unwrap();
    assert_eq!(read(&dir.join(ENGINE_EXE)), "engine 2");
    assert!(!dir.join("OLD-NOTES.txt").exists(), "a file the new version doesn't have");
    assert_eq!(read(&dir.join("my notes.txt")), "mine");
    let left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert!(!left.iter().any(|n| n.ends_with(".old") || n.ends_with(".new") || n.ends_with(".tmp")), "{left:?}");
    assert!(!p.desktop_shortcut().exists(), "the desktop shortcut it made, removed when unchosen");
    assert!(p.start_menu_shortcut().exists());
    assert_eq!(reg(&root).get(RUN_KEY, RUN_VALUE), None, "its own autostart removed when unchosen");
    assert_eq!(read_record(&p).unwrap().version, "0.2.0");

    // Remove, keeping the settings.
    std::fs::create_dir_all(&p.data_dir).unwrap();
    std::fs::write(p.data_dir.join("config.json"), "{}").unwrap();
    let plan = uninstall::plan(&p);
    assert!(!plan.running && !plan.usbip && plan.fixes.is_empty() && plan.has_settings);
    let out = uninstall::uninstall(&mut p, &plan, &uninstall::Options::default(), &mut no_log()).unwrap();
    assert!(!out.removes_itself, "the test isn't the uninstaller in the folder");
    let left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(left, ["my notes.txt"], "only what Tidepool didn't install stays");
    assert!(out.notes.iter().any(|n| n.contains("was kept")));
    assert!(!p.start_menu_shortcut().exists());
    assert!(reg(&root).values(UNINSTALL_KEY).is_empty());
    assert!(p.data_dir.join("config.json").exists(), "settings kept unless asked");

    // Remove again, now deleting the settings: the folder goes too.
    std::fs::remove_file(dir.join("my notes.txt")).unwrap();
    let opts = uninstall::Options { delete_settings: true, ..Default::default() };
    let plan = uninstall::plan(&p);
    uninstall::uninstall(&mut p, &plan, &opts, &mut no_log()).unwrap();
    assert!(!dir.exists());
    assert!(!p.data_dir.exists());
}

#[test]
fn another_copys_autostart_is_left_alone() {
    let _com = crate::com();
    let root = Root::new("other");
    let mut p = Places::test(&root.0);
    let theirs = r#""C:\dev\tidepool\target\release\tidepool-engine.exe" --background"#.to_string();
    p.reg.set(RUN_KEY, RUN_VALUE, Value::Str(theirs.clone())).unwrap();
    install::install(&mut p, &v1(), &install::Options { desktop_shortcut: false, autostart: false }, &mut no_log()).unwrap();
    assert_eq!(p.reg.get(RUN_KEY, RUN_VALUE), Some(theirs.clone()), "not chosen: the other copy's stays");
    let plan = uninstall::plan(&p);
    uninstall::uninstall(&mut p, &plan, &uninstall::Options::default(), &mut no_log()).unwrap();
    assert_eq!(p.reg.get(RUN_KEY, RUN_VALUE), Some(theirs), "removing this copy doesn't touch it either");
}

#[test]
fn a_failed_update_leaves_the_old_version() {
    let _com = crate::com();
    let root = Root::new("fail");
    let mut p = Places::test(&root.0);
    let opts = install::Options { desktop_shortcut: false, autostart: false };
    install::install(&mut p, &v1(), &opts, &mut no_log()).unwrap();
    let dir = p.install_dir.clone();

    // Writing fails (a folder where a new copy goes): nothing changes.
    std::fs::create_dir_all(dir.join("LICENSE-MIT.new")).unwrap();
    assert!(install::install(&mut p, &v2(), &opts, &mut no_log()).is_err());
    assert_eq!(read(&dir.join(ENGINE_EXE)), "engine 1");
    std::fs::remove_dir(dir.join("LICENSE-MIT.new")).unwrap();

    // Swapping fails part way (the plugin's old copy can't be made): the
    // files already swapped go back.
    std::fs::create_dir_all(dir.join(format!("{PLUGIN_EXE}.old")).join("busy")).unwrap();
    assert!(install::install(&mut p, &v2(), &opts, &mut no_log()).is_err());
    for (f, want) in [(ENGINE_EXE, "engine 1"), (WINDOW_EXE, "window 1"), (PLUGIN_EXE, "plugin 1"), ("OLD-NOTES.txt", "old")] {
        assert_eq!(read(&dir.join(f)), want, "{f}");
    }
    assert_eq!(read_record(&p).unwrap().version, "0.1.0");
    let left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert!(!left.iter().any(|n| n.ends_with(".new")), "{left:?}");
}

#[test]
fn removing_without_a_record_removes_only_tidepools_own_programs() {
    let _com = crate::com();
    let root = Root::new("norecord");
    let mut p = Places::test(&root.0);
    install::install(&mut p, &v1(), &install::Options { desktop_shortcut: false, autostart: false }, &mut no_log()).unwrap();
    std::fs::remove_file(p.install_dir.join(RECORD)).unwrap();
    let plan = uninstall::plan(&p);
    assert!(plan.record.is_none());
    uninstall::uninstall(&mut p, &plan, &uninstall::Options::default(), &mut no_log()).unwrap();
    let mut left: Vec<String> = std::fs::read_dir(&p.install_dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, ["LICENSE-MIT", "OLD-NOTES.txt"], "unrecorded files aren't known to be Tidepool's");
}
