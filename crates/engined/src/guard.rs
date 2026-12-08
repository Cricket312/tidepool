//! The engine's guard: a small second process (`tidepool-engine --guard PID
//! [ARGS...]`) that the engine starts beside itself. It waits for the engine
//! to end and, if it crashed, starts it again with the same arguments. The
//! window restarts the engine too while it's open; the guard covers the time
//! it's closed, so audio comes back without anyone opening Tidepool.
//!
//! Only a crash counts: a panic (exit code 101) or a Windows exception
//! (0xC0000000 and up: access violation, stack overflow, abort; not Ctrl+C
//! in a console). A deliberate exit (tray, "Stop engine and quit", the API's
//! `shutdown`: 0), a refusal (another engine running: 3) or the engine ended
//! from outside (`taskkill /F`: 1, `Stop-Process`: -1) isn't, and the guard
//! ends with the engine.
//!
//! After a crash it waits 2 s, so a window's restart (0.4 s) goes first, and
//! steps aside if an engine answers by then. At most three restarts a minute;
//! then it gives up and says so in the log. An engine it starts gets
//! `--guarded` and no guard of its own: this one goes on watching it.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use tidepool_proto::ipc::pipe_name;
use tidepool_proto::pipe::Pipe;

use crate::{info, warn};

/// After a crash, how long a window gets to restart the engine first.
const SETTLE: Duration = Duration::from_secs(2);
/// Restarts allowed within `PER`.
const MAX_RESTARTS: usize = 3;
const PER: Duration = Duration::from_secs(60);

/// No console, and not ended with the starting process's group.
const SPAWN_FLAGS: u32 = 0x0800_0000 | 0x0000_0200;

/// Whether an engine's exit code means it crashed.
pub fn is_crash(code: u32) -> bool {
    /// STATUS_CONTROL_C_EXIT: Ctrl+C or Ctrl+Break in a console.
    const CTRL_C: u32 = 0xC000_013A;
    code == 101 || (code & 0xF000_0000 == 0xC000_0000 && code != CTRL_C)
}

/// Whether another restart fits in the budget; records it if so.
fn allow_restart(history: &mut VecDeque<Instant>, now: Instant) -> bool {
    while history.front().is_some_and(|&t| now.duration_since(t) >= PER) {
        history.pop_front();
    }
    if history.len() >= MAX_RESTARTS {
        return false;
    }
    history.push_back(now);
    true
}

/// The data folder the engine's arguments name (for the log).
fn data_dir(engine_args: &[String]) -> PathBuf {
    engine_args
        .iter()
        .position(|a| a == "--data-dir")
        .and_then(|i| engine_args.get(i + 1))
        .map(PathBuf::from)
        .unwrap_or_else(crate::default_data_dir)
}

/// Called by the engine as it starts: start its guard.
pub fn start(engine_args: &[String]) {
    let Ok(exe) = std::env::current_exe() else { return };
    let mut cmd = Command::new(exe);
    cmd.arg("--guard").arg(std::process::id().to_string()).args(engine_args);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(SPAWN_FLAGS);
    }
    match cmd.spawn() {
        Ok(c) => info!("guard started (process {})", c.id()),
        Err(e) => warn!("couldn't start the guard, so a crash while the window is closed won't be recovered: {e}"),
    }
}

/// The engine being watched: the one that started the guard, or one the
/// guard started.
enum Engine {
    Other(windows::Win32::Foundation::HANDLE),
    Child(Child),
}

impl Engine {
    /// The engine with this process id, if it's this program.
    fn open(pid: u32) -> Option<Engine> {
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE};
        let me = std::env::current_exe().ok()?;
        let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
        // The id could have been reused if the engine is already gone.
        let same = crate::costs::process_path(pid).is_some_and(|p| p.to_string_lossy().eq_ignore_ascii_case(&me.to_string_lossy()));
        if !same {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(h);
            }
            return None;
        }
        Some(Engine::Other(h))
    }

    /// Wait for it to end; its exit code.
    fn wait(self) -> u32 {
        match self {
            Engine::Other(h) => unsafe {
                use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
                WaitForSingleObject(h, INFINITE);
                let mut code = 0u32;
                let _ = GetExitCodeProcess(h, &mut code);
                let _ = windows::Win32::Foundation::CloseHandle(h);
                code
            },
            Engine::Child(mut c) => c.wait().ok().and_then(|s| s.code()).map_or(0, |c| c as u32),
        }
    }
}

fn shutting_down() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SHUTTINGDOWN};
    unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) != 0 }
}

/// `--guard PID [ARGS...]`: watch the engine with that process id.
pub fn run(args: &[String]) {
    let Some(pid) = args.first().and_then(|s| s.parse::<u32>().ok()) else {
        std::process::exit(2);
    };
    let engine_args = &args[1..];
    crate::log::open(&data_dir(engine_args));
    let Some(mut engine) = Engine::open(pid) else { return };
    let mut restarts = VecDeque::new();
    loop {
        let code = engine.wait();
        if !is_crash(code) {
            return;
        }
        warn!("guard: the engine stopped unexpectedly (exit code {code:#x})");
        std::thread::sleep(SETTLE);
        if shutting_down() {
            return;
        }
        if Pipe::exists(&pipe_name()) {
            info!("guard: an engine is running again (the window started it)");
            return;
        }
        if !allow_restart(&mut restarts, Instant::now()) {
            warn!("guard: the engine crashed {} times within a minute, so it isn't started again; open Tidepool to start it", MAX_RESTARTS + 1);
            return;
        }
        let Ok(exe) = std::env::current_exe() else { return };
        let mut cmd = Command::new(exe);
        cmd.args(engine_args).arg("--guarded");
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(SPAWN_FLAGS);
        }
        match cmd.spawn() {
            Ok(c) => {
                info!("guard: started the engine again (process {}; {} of {MAX_RESTARTS} this minute)", c.id(), restarts.len());
                engine = Engine::Child(c);
            }
            Err(e) => {
                warn!("guard: couldn't start the engine again: {e}");
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_crashes_count() {
        for code in [101, 0xC000_0005, 0xC000_00FD, 0xC000_0409] {
            assert!(is_crash(code), "{code:#x} is a crash");
        }
        // Deliberate exit, bad arguments or data folder, another engine
        // running, `taskkill /F` (1), Stop-Process (TerminateProcess with -1),
        // DBG_TERMINATE_PROCESS, Ctrl+C in a console.
        for code in [0, 1, 2, 3, 0xFFFF_FFFF, 0x4001_0004, 0xC000_013A] {
            assert!(!is_crash(code), "{code:#x} isn't a crash");
        }
    }

    #[test]
    fn three_restarts_a_minute() {
        let t0 = Instant::now();
        let mut h = VecDeque::new();
        for s in [0, 1, 2] {
            assert!(allow_restart(&mut h, t0 + Duration::from_secs(s)));
        }
        assert!(!allow_restart(&mut h, t0 + Duration::from_secs(30)), "a fourth within the minute");
        assert!(allow_restart(&mut h, t0 + Duration::from_secs(60)), "the first one has left the minute");
        assert!(!allow_restart(&mut h, t0 + Duration::from_secs(60)), "two still in it");
    }

    #[test]
    fn data_folder_from_the_engine_arguments() {
        let args: Vec<String> = ["--background", "--data-dir", r"D:\Mix"].iter().map(|s| s.to_string()).collect();
        assert_eq!(data_dir(&args), PathBuf::from(r"D:\Mix"));
        assert_eq!(data_dir(&[]), crate::default_data_dir());
    }
}
