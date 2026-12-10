//! Where Tidepool goes. A normal install is for the current user only, so it
//! needs no administrator rights: the programs in
//! `%LOCALAPPDATA%\Programs\Tidepool`, a Start menu shortcut, the uninstall
//! entry and "Start with Windows" under HKEY_CURRENT_USER. Settings stay
//! where Tidepool keeps them (`%APPDATA%\Tidepool`).
//!
//! A test install (`--test-root DIR`) puts all of it under DIR, keeps the
//! registry in a file there and changes nothing in Windows' sound settings.

use std::path::{Path, PathBuf};

use crate::reg::{FileReg, Reg, UserReg};

pub struct Places {
    pub install_dir: PathBuf,
    pub start_menu: PathBuf,
    pub desktop: PathBuf,
    pub data_dir: PathBuf,
    /// For the usbip-win2 download: a folder of its own.
    pub downloads: PathBuf,
    pub test_root: Option<PathBuf>,
    pub reg: Box<dyn Reg + Send>,
}

/// The programs installed, besides the uninstaller and the record.
pub const WINDOW_EXE: &str = "tidepool.exe";
pub const ENGINE_EXE: &str = "tidepool-engine.exe";
pub const PLUGIN_EXE: &str = "tidepool-plugin.exe";
/// The setup program itself, kept as the uninstaller.
pub const SETUP_EXE: &str = "tidepool-setup.exe";
/// What was installed (files, shortcuts, the default devices before).
pub const RECORD: &str = "setup.json";
pub const SHORTCUT: &str = "Tidepool.lnk";

fn known_folder(id: &windows::core::GUID) -> Result<PathBuf, String> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).map_err(|e| format!("couldn't find a Windows folder: {e}"))?;
        let s = p.to_string();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from).map_err(|e| e.to_string())
    }
}

impl Places {
    pub fn user() -> Result<Places, String> {
        use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs, FOLDERID_RoamingAppData, FOLDERID_UserProgramFiles};
        Ok(Places {
            install_dir: known_folder(&FOLDERID_UserProgramFiles)?.join("Tidepool"),
            start_menu: known_folder(&FOLDERID_Programs)?,
            desktop: known_folder(&FOLDERID_Desktop)?,
            data_dir: known_folder(&FOLDERID_RoamingAppData)?.join("Tidepool"),
            downloads: std::env::temp_dir().join(format!("Tidepool setup {}", std::process::id())),
            test_root: None,
            reg: Box::new(UserReg),
        })
    }

    pub fn test(root: &Path) -> Places {
        let _ = std::fs::create_dir_all(root);
        Places {
            install_dir: root.join("Programs").join("Tidepool"),
            start_menu: root.join("Start menu"),
            desktop: root.join("Desktop"),
            data_dir: root.join("AppData").join("Tidepool"),
            downloads: root.join("Downloads"),
            test_root: Some(root.to_path_buf()),
            reg: Box::new(FileReg::open(root.join("registry.json"))),
        }
    }

    /// Whether Windows' sound settings (default devices, apps' devices) may
    /// be read and changed: never for a test install.
    pub fn audio(&self) -> bool {
        self.test_root.is_none()
    }

    pub fn exe(&self, name: &str) -> PathBuf {
        self.install_dir.join(name)
    }

    pub fn start_menu_shortcut(&self) -> PathBuf {
        self.start_menu.join(SHORTCUT)
    }

    pub fn desktop_shortcut(&self) -> PathBuf {
        self.desktop.join(SHORTCUT)
    }

    /// The Run value that starts this install's engine at login (the same
    /// as the engine's tray item writes).
    pub fn autostart_command(&self) -> String {
        format!("\"{}\" --background", self.exe(ENGINE_EXE).display())
    }

    /// Whether a Run value starts a program from this install.
    pub fn is_ours(&self, command: &str) -> bool {
        let dir = self.install_dir.to_string_lossy().to_lowercase();
        let cmd = command.trim_start_matches('"').to_lowercase();
        cmd.starts_with(&format!("{}\\", dir.trim_end_matches('\\')))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_value_is_ours_only_when_it_starts_a_program_in_the_install_folder() {
        let p = Places::test(&std::env::temp_dir().join(format!("tp-setup-places-{}", std::process::id())));
        assert!(p.is_ours(&p.autostart_command()));
        let dir = p.install_dir.display().to_string();
        assert!(p.is_ours(&format!("{dir}\\tidepool-engine.exe --background")));
        assert!(!p.is_ours(&format!("\"{dir} old\\tidepool-engine.exe\" --background")), "a folder that only starts the same");
        assert!(!p.is_ours(r#""C:\dev\tidepool\target\release\tidepool-engine.exe" --background"#), "a copy elsewhere");
        let _ = std::fs::remove_dir_all(p.test_root.unwrap());
    }
}
