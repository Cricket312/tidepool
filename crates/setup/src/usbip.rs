//! usbip-win2, the signed driver Tidepool's virtual cables use (DRIVER.md).
//! Installed only when the user asks for it, the way it was installed on
//! the development PC: its release installer from GitHub, at a pinned
//! version, checked to be exactly that file (SHA-256) and signed by its
//! publisher, then run as it is, with Windows' administrator prompt and its
//! own wizard. Tidepool never installs a driver itself.

use std::path::{Path, PathBuf};

pub const VERSION: &str = "0.9.8.1";
pub const URL: &str = "https://github.com/vadimgrn/usbip-win2/releases/download/v.0.9.8.1/USBip-0.9.8.1-x64.exe";
pub const FILE: &str = "USBip-0.9.8.1-x64.exe";
/// GitHub's published digest for that file, checked on 2026-11-26.
pub const SHA256: &str = "38cad6d4432b52d5bb9409d9ad03b72fdffc4ada4cd3a48fbeca1a2752a8518a";
/// The installer's Authenticode signer (OSSign's operator).
pub const SIGNER: &str = "Cloudyne Systems (Scheibling Consulting AB)";
/// Its uninstall entry (Inno Setup, all users).
const UNINSTALL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{199505b0-b93d-4521-a8c7-897818e0205a}_is1";

fn program_files() -> PathBuf {
    std::env::var_os("ProgramFiles").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
}

/// Whether it's installed: where the engine looks for it.
pub fn installed() -> bool {
    program_files().join("USBip").join("usbip.exe").exists()
}

/// Its installed version, from its uninstall entry.
pub fn installed_version() -> Option<String> {
    machine_value(UNINSTALL_KEY, "DisplayVersion")
}

fn machine_value(key: &str, name: &str) -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY};
    let w = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (k, n) = (w(key), w(name));
    let mut buf = vec![0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size))
    };
    r.ok().ok()?;
    Some(String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)]))
}

/// Download the installer into `dir` (a new, empty folder of its own).
pub fn download(dir: &Path) -> Result<PathBuf, String> {
    use windows::core::HSTRING;
    use windows::Win32::System::Com::Urlmon::URLDownloadToFileW;
    if dir.exists() {
        std::fs::remove_dir_all(dir).map_err(|e| format!("couldn't clear {}: {e}", dir.display()))?;
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("couldn't make {}: {e}", dir.display()))?;
    let dest = dir.join(FILE);
    unsafe { URLDownloadToFileW(None, &HSTRING::from(URL), &HSTRING::from(dest.as_os_str()), 0, None) }
        .map_err(|e| format!("couldn't download usbip-win2 from GitHub: {e}"))?;
    Ok(dest)
}

/// Exactly the pinned file, signed by its publisher.
pub fn check(path: &Path) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("couldn't read the download: {e}"))?;
    check_bytes(&bytes, path)
}

fn check_bytes(bytes: &[u8], path: &Path) -> Result<(), String> {
    let hash = crate::verify::sha256_hex(bytes);
    if hash != SHA256 {
        return Err(format!("the download isn't the expected file (SHA-256 {hash}, expected {SHA256}), so it wasn't run"));
    }
    match crate::verify::signer(path) {
        Ok(s) if s == SIGNER => Ok(()),
        Ok(s) => Err(format!("the download is signed by \"{s}\", not \"{SIGNER}\", so it wasn't run")),
        Err(e) => Err(format!("the download's signature isn't valid ({e}), so it wasn't run")),
    }
}

/// Run a program with Windows' administrator prompt and wait for it; its
/// exit code.
fn run_elevated(exe: &Path, args: &str) -> Result<u32, String> {
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED};
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let file = HSTRING::from(exe.as_os_str());
    let params = HSTRING::from(args);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: if args.is_empty() { PCWSTR::null() } else { PCWSTR(params.as_ptr()) },
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        if let Err(e) = ShellExecuteExW(&mut info) {
            if e.code() == ERROR_CANCELLED.to_hresult() {
                return Err("Windows' administrator prompt was declined".into());
            }
            return Err(format!("couldn't start it: {e}"));
        }
        if info.hProcess.is_invalid() {
            return Err("couldn't follow it".into());
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 0u32;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        Ok(code)
    }
}

/// Run the checked installer (its own wizard). Checked again right before
/// it runs, so nothing can swap the file in between.
pub fn install(installer: &Path) -> Result<(), String> {
    check(installer)?;
    match run_elevated(installer, "")? {
        0 => Ok(()),
        // Inno Setup: 2 and 5 are "cancelled".
        2 | 5 => Err("its installer was cancelled".into()),
        c => Err(format!("its installer ended with code {c}")),
    }
}

/// Start usbip-win2's own uninstaller (all users, so with Windows'
/// administrator prompt), if it's where it belongs.
pub fn uninstall() -> Result<(), String> {
    let cmd = machine_value(UNINSTALL_KEY, "UninstallString").ok_or("usbip-win2's uninstaller isn't registered")?;
    let exe = cmd.trim().strip_prefix('"').and_then(|s| s.split('"').next()).unwrap_or(cmd.trim());
    let exe = PathBuf::from(exe);
    let dir = program_files().join("USBip");
    let inside = exe.parent().is_some_and(|p| p.to_string_lossy().eq_ignore_ascii_case(&dir.to_string_lossy()));
    if !inside || !exe.exists() {
        return Err(format!("usbip-win2's uninstaller isn't in {}, so it wasn't run", dir.display()));
    }
    match run_elevated(&exe, "")? {
        0 => Ok(()),
        c => Err(format!("its uninstaller ended with code {c}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_different_file_is_refused_before_its_signature_is_even_read() {
        let e = check_bytes(b"MZ something else", Path::new("nowhere.exe")).unwrap_err();
        assert!(e.contains("isn't the expected file") && e.contains("wasn't run"), "{e}");
    }

    #[test]
    fn the_pinned_download_is_the_reviewed_release() {
        assert!(URL.starts_with("https://github.com/vadimgrn/usbip-win2/releases/download/") && URL.ends_with(FILE));
        assert!(FILE.contains(VERSION));
        assert_eq!(SHA256.len(), 64);
    }
}

/// Downloads the pinned installer from GitHub and checks it (nothing is
/// run): `cargo test -p tidepool-setup -- --ignored download`.
#[cfg(test)]
#[test]
#[ignore]
fn download_and_check_the_pinned_installer() {
    let dir = std::env::temp_dir().join(format!("tp-setup-usbip-{}", std::process::id()));
    let file = download(&dir).unwrap();
    let r = check(&file);
    let _ = std::fs::remove_dir_all(&dir);
    r.unwrap();
}
