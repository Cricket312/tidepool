//! Finding running processes by executable name, for per-app strips.

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};

struct Entry {
    pid: u32,
    parent: u32,
    name: String,
}

fn snapshot() -> Vec<Entry> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                out.push(Entry { pid: e.th32ProcessID, parent: e.th32ParentProcessID, name: String::from_utf16_lossy(&e.szExeFile[..len]) });
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// "firefox.exe" / "Firefox" -> "firefox".
pub fn normalize(name: &str) -> String {
    let n = name.trim().to_ascii_lowercase();
    n.strip_suffix(".exe").map(str::to_string).unwrap_or(n)
}

/// The root process of an app: a running process named `process` whose
/// parent isn't also named `process` (multi-process apps like browsers and
/// Discord play audio from a child; capturing the root's tree covers them).
pub fn find_root(process: &str) -> Option<u32> {
    let want = normalize(process);
    let all = snapshot();
    let named: Vec<&Entry> = all.iter().filter(|e| normalize(&e.name) == want).collect();
    named
        .iter()
        .find(|e| !named.iter().any(|p| p.pid == e.parent))
        .or_else(|| named.first())
        .map(|e| e.pid)
}

/// A handle that tells whether a process is still running.
pub struct ProcessWatch(HANDLE);

// Process handles are thread-agnostic kernel objects.
unsafe impl Send for ProcessWatch {}

impl ProcessWatch {
    pub fn open(pid: u32) -> Option<Self> {
        unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid).ok().map(ProcessWatch) }
    }

    pub fn alive(&self) -> bool {
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_TIMEOUT }
    }
}

impl Drop for ProcessWatch {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_this_process() {
        let me = std::env::current_exe().unwrap();
        let name = me.file_name().unwrap().to_string_lossy().to_string();
        let pid = find_root(&name).expect("the test binary is running");
        assert!(ProcessWatch::open(pid).unwrap().alive());
        assert_eq!(normalize("Firefox.EXE"), "firefox");
        assert!(find_root("no-such-process-tidepool").is_none());
    }
}
