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
//!
//! It has a hidden window, only so that Windows and installers can ask it to
//! close: the Restart Manager closes nothing while one of the programs it
//! was asked to close has no window, since it can't ask that one. Asked, it
//! agrees, and once the session ends (or an installer closes Tidepool) it
//! ends too and restarts nothing.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tidepool_proto::ipc::pipe_name;
use tidepool_proto::pipe::Pipe;

use crate::{info, warn};

/// After a crash, how long a window gets to restart the engine first.
const SETTLE: Duration = Duration::from_secs(2);
/// Restarts allowed within `PER`.
const MAX_RESTARTS: usize = 3;
const PER: Duration = Duration::from_secs(60);

/// Set once Windows ends the session or an installer closes Tidepool.
static ENDING: AtomicBool = AtomicBool::new(false);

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
    ENDING.load(Ordering::Relaxed) || unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) != 0 }
}

/// Start the guard's hidden window (see the module doc) on a thread of its
/// own; its handle once it exists. With `exit`, the process ends as soon
/// as the window has answered that the session ends.
fn start_window(exit: bool) -> Option<isize> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("tp-guard-window".into())
        .spawn(move || unsafe {
            use windows::core::w;
            use windows::Win32::System::LibraryLoader::GetModuleHandleW;
            use windows::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DispatchMessageW, GetMessageW, RegisterClassW, MSG, WINDOW_EX_STYLE, WINDOW_STYLE, WNDCLASSW,
            };
            let Ok(hinst) = GetModuleHandleW(None) else {
                let _ = tx.send(0);
                return;
            };
            let class = w!("TidepoolEngineGuard");
            let wc = WNDCLASSW { lpfnWndProc: Some(window_proc), hInstance: hinst.into(), lpszClassName: class, ..Default::default() };
            RegisterClassW(&wc);
            // Top-level (no parent), never shown: message-only windows
            // aren't asked about the session.
            let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("Tidepool engine guard"), WINDOW_STYLE(0), 0, 0, 0, 0, None, None, Some(hinst.into()), None);
            let _ = tx.send(hwnd.as_ref().map_or(0, |h| h.0 as isize));
            if hwnd.is_err() {
                return;
            }
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                DispatchMessageW(&msg);
            }
            if exit && ENDING.load(Ordering::Relaxed) {
                info!("guard: closing, as Windows ends the session or an installer asked");
                std::process::exit(0);
            }
        })
        .ok()?;
    rx.recv_timeout(Duration::from_secs(2)).ok().filter(|&h| h != 0)
}

unsafe extern "system" fn window_proc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::UI::WindowsAndMessaging::{DefWindowProcW, PostQuitMessage};
    const WM_QUERYENDSESSION: u32 = 0x0011;
    const WM_ENDSESSION: u32 = 0x0016;
    match msg {
        // Never hold the session up.
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            // 0: the ending was called off.
            if wparam.0 != 0 {
                ENDING.store(true, Ordering::Relaxed);
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// `--guard PID [ARGS...]`: watch the engine with that process id.
pub fn run(args: &[String]) {
    let Some(pid) = args.first().and_then(|s| s.parse::<u32>().ok()) else {
        std::process::exit(2);
    };
    let engine_args = &args[1..];
    crate::log::open(&data_dir(engine_args));
    let Some(mut engine) = Engine::open(pid) else { return };
    if start_window(true).is_none() {
        warn!("guard: no window, so installers can't close Tidepool by themselves");
    }
    let mut restarts = VecDeque::new();
    loop {
        let code = engine.wait();
        if !is_crash(code) || shutting_down() {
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
    fn the_window_agrees_to_close_and_ends_the_guard() {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::SendMessageW;
        let h = start_window(false).expect("the guard's window");
        let send = |msg: u32, w: usize, l: isize| unsafe { SendMessageW(HWND(h as _), msg, Some(WPARAM(w)), Some(LPARAM(l))) }.0;
        assert_eq!(send(0x0011, 0, 1), 1, "WM_QUERYENDSESSION: yes");
        assert_eq!(send(0x0016, 0, 1), 0);
        assert!(!ENDING.load(Ordering::Relaxed), "an ending that was called off changes nothing");
        assert!(!shutting_down());
        // ENDSESSION_CLOSEAPP: the Restart Manager.
        send(0x0016, 1, 1);
        assert!(ENDING.load(Ordering::Relaxed));
        assert!(shutting_down(), "so a crash code now starts nothing");
        ENDING.store(false, Ordering::Relaxed);
    }

    #[test]
    fn data_folder_from_the_engine_arguments() {
        let args: Vec<String> = ["--background", "--data-dir", r"D:\Mix"].iter().map(|s| s.to_string()).collect();
        assert_eq!(data_dir(&args), PathBuf::from(r"D:\Mix"));
        assert_eq!(data_dir(&[]), crate::default_data_dir());
    }
}
