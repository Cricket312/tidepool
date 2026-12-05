//! What each optional part (Settings → Features) costs, measured from the
//! threads and processes that belong to it: CPU time since the previous
//! measurement, thread and process counts, and the memory of its own
//! processes. Threads are told apart by their names (`tp-vban-out`,
//! `tp-recorder`, `plugin 12`, `tp-client3-r`...), which Rust gives Windows
//! when it starts them.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, LocalFree, FILETIME, HANDLE, HLOCAL};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetProcessTimes, GetThreadDescription, GetThreadTimes, OpenProcess, OpenThread,
    QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, THREAD_QUERY_LIMITED_INFORMATION,
};

fn ft(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

/// A thread of this process: id, name, CPU time so far (100 ns units).
pub struct ThreadTime {
    pub tid: u32,
    pub name: String,
    pub cpu: u64,
}

/// Every thread of this process, with its name and CPU time.
pub fn threads() -> Vec<ThreadTime> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) else { return out };
        let pid = GetCurrentProcessId();
        let mut e = THREADENTRY32 { dwSize: std::mem::size_of::<THREADENTRY32>() as u32, ..Default::default() };
        if Thread32First(snap, &mut e).is_ok() {
            loop {
                if e.th32OwnerProcessID == pid {
                    if let Ok(h) = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, false, e.th32ThreadID) {
                        let name = match GetThreadDescription(h) {
                            Ok(p) => {
                                let s = p.to_string().unwrap_or_default();
                                let _ = LocalFree(Some(HLOCAL(p.0 as _)));
                                s
                            }
                            Err(_) => String::new(),
                        };
                        let (mut c, mut x, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
                        let cpu = if GetThreadTimes(h, &mut c, &mut x, &mut k, &mut u).is_ok() { ft(k) + ft(u) } else { 0 };
                        let _ = CloseHandle(h);
                        out.push(ThreadTime { tid: e.th32ThreadID, name, cpu });
                    }
                }
                if Thread32Next(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// CPU time (100 ns units) and working set of a process we hold a handle to.
pub fn process_usage(h: HANDLE) -> (u64, u64) {
    unsafe {
        let (mut c, mut x, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let cpu = if GetProcessTimes(h, &mut c, &mut x, &mut k, &mut u).is_ok() { ft(k) + ft(u) } else { 0 };
        let mut m = PROCESS_MEMORY_COUNTERS { cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
        let mem = if K32GetProcessMemoryInfo(h, &mut m, m.cb).as_bool() { m.WorkingSetSize as u64 } else { 0 };
        (cpu, mem)
    }
}

/// The program file a process runs, by process id.
pub fn process_path(pid: u32) -> Option<PathBuf> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        r.ok()?;
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
    }
}

/// Whether a program file is Tidepool's own window (tidepool.exe next to
/// this engine).
pub fn is_own_window_path(path: &str) -> bool {
    let Ok(me) = std::env::current_exe() else { return false };
    path.eq_ignore_ascii_case(&me.with_file_name("tidepool.exe").to_string_lossy())
}

/// Totals for one part since the previous measurement.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    /// CPU time since the previous measurement, 100 ns units.
    pub cpu: u64,
    pub threads: u32,
    pub processes: u32,
    pub memory: u64,
}

/// Remembers each thread's and process's CPU time, so the next
/// measurement reports only what was used in between.
pub struct CostMeter {
    threads: HashMap<u32, u64>,
    procs: HashMap<u32, u64>,
    last: Instant,
}

impl CostMeter {
    pub fn new() -> Self {
        let threads = threads().into_iter().map(|t| (t.tid, t.cpu)).collect();
        Self { threads, procs: HashMap::new(), last: Instant::now() }
    }

    /// Group this process's threads with `part_of` (thread name → part) and
    /// add processes of our own (part, pid, handle). Returns the usage per
    /// part and the seconds since the previous measurement.
    pub fn measure<K: std::hash::Hash + Eq + Copy>(
        &mut self,
        part_of: impl Fn(&str) -> Option<K>,
        procs: &[(K, u32, HANDLE)],
    ) -> (HashMap<K, Usage>, f64) {
        let mut out: HashMap<K, Usage> = HashMap::new();
        let mut seen = HashMap::new();
        for t in threads() {
            let before = self.threads.get(&t.tid).copied().unwrap_or(0);
            seen.insert(t.tid, t.cpu);
            if let Some(k) = part_of(&t.name) {
                let u = out.entry(k).or_default();
                u.cpu += t.cpu.saturating_sub(before);
                u.threads += 1;
            }
        }
        self.threads = seen;
        let mut seen = HashMap::new();
        for &(k, pid, h) in procs {
            let (cpu, mem) = process_usage(h);
            let before = self.procs.get(&pid).copied().unwrap_or(0);
            seen.insert(pid, cpu);
            let u = out.entry(k).or_default();
            u.cpu += cpu.saturating_sub(before);
            u.processes += 1;
            u.memory += mem;
        }
        self.procs = seen;
        let now = Instant::now();
        let secs = now.duration_since(self.last).as_secs_f64();
        self.last = now;
        (out, secs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[test]
    fn a_named_busy_thread_is_measured_and_this_exe_is_not_the_window() {
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let t = std::thread::Builder::new()
            .name("tp-cost-test".into())
            .spawn(move || {
                let mut x = 0u64;
                while !s2.load(Ordering::Relaxed) {
                    x = x.wrapping_mul(31).wrapping_add(7);
                    std::hint::black_box(x);
                }
            })
            .unwrap();
        let mut m = CostMeter::new();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let (u, secs) = m.measure(|n| (n == "tp-cost-test").then_some(1), &[]);
        stop.store(true, Ordering::Relaxed);
        t.join().unwrap();
        let u = u.get(&1).cloned().unwrap_or_default();
        assert_eq!(u.threads, 1);
        // A spinning thread uses most of a core: at least a third of the time.
        let busy = u.cpu as f64 / 1e7 / secs;
        assert!(busy > 0.33, "busy {busy:.2}");
        // The test runner is a process of ours, and not tidepool.exe.
        let me = std::process::id();
        let path = process_path(me).unwrap().to_string_lossy().into_owned();
        assert!(!is_own_window_path(&path));
        let window = std::env::current_exe().unwrap().with_file_name("TIDEPOOL.EXE");
        assert!(is_own_window_path(&window.to_string_lossy()), "tidepool.exe next to the engine, in any case");
    }
}
