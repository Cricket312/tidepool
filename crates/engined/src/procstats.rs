//! Process resource usage (memory, CPU, threads) for the diagnostics page.

use std::time::Instant;

use windows::Win32::Foundation::{CloseHandle, FILETIME};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, GetProcessTimes};

#[derive(Debug, Clone, Copy, Default)]
pub struct Memory {
    pub working_set: u64,
    pub private_bytes: u64,
}

pub fn memory() -> Memory {
    unsafe {
        let mut c = PROCESS_MEMORY_COUNTERS_EX { cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS, c.cb).as_bool() {
            Memory { working_set: c.WorkingSetSize as u64, private_bytes: c.PrivateUsage as u64 }
        } else {
            Memory::default()
        }
    }
}

fn ft(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

/// Total CPU time (user + kernel) of this process, in 100 ns units.
pub fn cpu_time_100ns() -> u64 {
    unsafe {
        let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        if GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u).is_ok() {
            ft(k) + ft(u)
        } else {
            0
        }
    }
}

pub fn thread_count() -> u32 {
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) else { return 0 };
        let pid = GetCurrentProcessId();
        let mut e = THREADENTRY32 { dwSize: std::mem::size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let mut n = 0;
        if Thread32First(snap, &mut e).is_ok() {
            loop {
                if e.th32OwnerProcessID == pid {
                    n += 1;
                }
                if Thread32Next(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        n
    }
}

/// CPU usage between successive `sample` calls.
pub struct CpuMeter {
    last_cpu: u64,
    last_wall: Instant,
}

impl CpuMeter {
    pub fn new() -> Self {
        Self { last_cpu: cpu_time_100ns(), last_wall: Instant::now() }
    }

    /// Returns % of one core used since the previous call.
    pub fn sample(&mut self) -> f32 {
        let cpu = cpu_time_100ns();
        let now = Instant::now();
        let wall_100ns = now.duration_since(self.last_wall).as_nanos() as f64 / 100.0;
        let pct = if wall_100ns > 0.0 { (cpu - self.last_cpu) as f64 / wall_100ns * 100.0 } else { 0.0 };
        self.last_cpu = cpu;
        self.last_wall = now;
        pct as f32
    }
}
