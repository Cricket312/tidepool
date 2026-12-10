//! Finding a running Tidepool and closing it the way Windows' installers
//! do: through the Restart Manager, which asks each program to close (the
//! engine finishes a recording, detaches its cables and saves, ARCHITECTURE.md).
//!
//! It's given Tidepool's processes, found by their program files, rather
//! than the files themselves: a file can also be open in a Windows service
//! (seen: the compatibility appraiser), and then the Restart Manager does
//! nothing at all. Plugin hosts aren't given to it (they have no window to
//! ask); the engine closes them.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::places::{ENGINE_EXE, PLUGIN_EXE, WINDOW_EXE};

#[derive(Clone, Debug, PartialEq)]
pub struct Running {
    pub pid: u32,
    pub path: PathBuf,
}

impl Running {
    fn name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default()
    }

    pub fn in_dir(&self, dir: &Path) -> bool {
        self.path.parent().is_some_and(|p| p.to_string_lossy().eq_ignore_ascii_case(&dir.to_string_lossy()))
    }

    pub fn is_engine(&self) -> bool {
        self.name() == ENGINE_EXE
    }

    pub fn is_window(&self) -> bool {
        self.name() == WINDOW_EXE
    }
}

/// Every Tidepool program running (any copy), with its program file.
pub fn find() -> Vec<Running> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            let name = String::from_utf16_lossy(&e.szExeFile[..n]).to_lowercase();
            if [WINDOW_EXE, ENGINE_EXE, PLUGIN_EXE].contains(&name.as_str()) {
                if let Some(path) = tidepool_engine::win::sessions::exe_path(e.th32ProcessID) {
                    out.push(Running { pid: e.th32ProcessID, path: PathBuf::from(path) });
                }
            }
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// Close every Tidepool program running from `dir` and wait until they've
/// all ended. What was running (to start it again after an update).
pub fn close(dir: &Path) -> Result<Vec<Running>, String> {
    let running: Vec<Running> = find().into_iter().filter(|r| r.in_dir(dir)).collect();
    if running.is_empty() {
        return Ok(running);
    }
    let ask: Vec<&Running> = running.iter().filter(|r| r.is_engine() || r.is_window()).collect();
    let result = restart_manager_close(&ask);
    // The engine closes its plugin hosts, and its guard ends after it.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let left: Vec<Running> = find().into_iter().filter(|r| r.in_dir(dir)).collect();
        if left.is_empty() {
            return Ok(running);
        }
        if Instant::now() >= deadline {
            let names: Vec<String> = left.iter().map(|r| r.path.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
            return Err(format!(
                "Tidepool didn't close ({}{}). Close it from its tray icon (Exit Tidepool), then try again.",
                names.join(", "),
                result.err().map(|e| format!("; {e}")).unwrap_or_default()
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn restart_manager_close(procs: &[&Running]) -> Result<(), String> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, FILETIME};
    use windows::Win32::System::RestartManager::{RmEndSession, RmRegisterResources, RmShutdown, RmStartSession, RM_UNIQUE_PROCESS, CCH_RM_SESSION_KEY};
    use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    if procs.is_empty() {
        return Ok(());
    }
    let mut apps = Vec::new();
    for r in procs {
        unsafe {
            let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, r.pid) else { continue };
            let (mut created, mut a, mut b, mut c) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
            let ok = GetProcessTimes(h, &mut created, &mut a, &mut b, &mut c).is_ok();
            let _ = CloseHandle(h);
            if ok {
                apps.push(RM_UNIQUE_PROCESS { dwProcessId: r.pid, ProcessStartTime: created });
            }
        }
    }
    unsafe {
        let mut session = 0u32;
        let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
        let e = RmStartSession(&mut session, None, PWSTR(key.as_mut_ptr()));
        if e.0 != 0 {
            return Err(format!("the Restart Manager didn't start (error {})", e.0));
        }
        let mut e = RmRegisterResources(session, None, Some(&apps), None);
        if e.0 == 0 {
            e = RmShutdown(session, 0, None);
        }
        let _ = RmEndSession(session);
        if e.0 != 0 {
            return Err(format!("the Restart Manager couldn't close it (error {})", e.0));
        }
    }
    Ok(())
}
