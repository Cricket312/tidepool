//! Opt-in "Start with Windows": a value under the current user's Run key
//! (HKCU\Software\Microsoft\Windows\CurrentVersion\Run). Changed only when
//! the user picks the tray menu item; never written automatically.

use std::path::Path;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ};

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const VALUE: PCWSTR = w!("Tidepool");

pub fn is_enabled() -> bool {
    let mut size = 0u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE, RRF_RT_REG_SZ, None, None, Some(&mut size)) }.is_ok()
}

/// Enable (with the engine's path and optional data dir) or disable.
pub fn set(enabled: bool, exe: &Path, data_dir: Option<&Path>) -> windows::core::Result<()> {
    unsafe {
        if enabled {
            let mut cmd = format!("\"{}\" --background", exe.display());
            if let Some(d) = data_dir {
                cmd.push_str(&format!(" --data-dir \"{}\"", d.display()));
            }
            let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                VALUE,
                REG_SZ.0,
                Some(wide.as_ptr() as *const _),
                (wide.len() * 2) as u32,
            )
            .ok()
        } else {
            let r = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE);
            if r == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                r.ok()
            }
        }
    }
}
