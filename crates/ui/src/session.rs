//! Windows ending the session, or an installer closing Tidepool through the
//! Restart Manager. The engine closes itself then (and tells this window,
//! which closes too); this covers the window's own process. Its Slint
//! window can't see the messages, so a hidden top-level window of our own,
//! on a thread of its own, answers for the process: it always agrees, and
//! once the session really ends, the window quits without starting the
//! engine again. If the UI thread doesn't get there (a hung window), the
//! process ends anyway 2 s later, so a frozen window can't hold up an
//! installer.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

static QUITTING: std::sync::OnceLock<Arc<AtomicBool>> = std::sync::OnceLock::new();

/// How long the UI thread gets to quit by itself.
const GRACE: Duration = Duration::from_secs(2);

/// Start watching; `quitting` is the connection's flag that stops it from
/// starting the engine again. With `exit`, the process ends `GRACE` after
/// the session ends if it hasn't by then. The window's handle, once it
/// exists.
pub fn watch(quitting: Arc<AtomicBool>, exit: bool) -> Option<isize> {
    let _ = QUITTING.set(quitting);
    #[cfg(windows)]
    {
        imp::start(exit)
    }
    #[cfg(not(windows))]
    {
        let _ = exit;
        None
    }
}

/// Called on the helper's thread once the session is really ending.
fn ending() {
    if let Some(q) = QUITTING.get() {
        q.store(true, Ordering::Relaxed);
    }
    // (Tests have no event loop to quit.)
    #[cfg(not(test))]
    let _ = slint::invoke_from_event_loop(|| {
        let _ = slint::quit_event_loop();
    });
}

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, PostQuitMessage, RegisterClassW, MSG, WINDOW_EX_STYLE,
        WINDOW_STYLE, WNDCLASSW,
    };

    const WM_QUERYENDSESSION: u32 = 0x0011;
    const WM_ENDSESSION: u32 = 0x0016;

    static ENDED: AtomicBool = AtomicBool::new(false);

    pub fn start(exit: bool) -> Option<isize> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("tp-ui-session".into())
            .spawn(move || unsafe {
                let Ok(hinst) = GetModuleHandleW(None) else {
                    let _ = tx.send(0);
                    return;
                };
                let class = w!("TidepoolWindowSession");
                let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: hinst.into(), lpszClassName: class, ..Default::default() };
                RegisterClassW(&wc);
                // Top-level (no parent), never shown: message-only windows
                // aren't asked about the session.
                let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("Tidepool"), WINDOW_STYLE(0), 0, 0, 0, 0, None, None, Some(hinst.into()), None);
                let _ = tx.send(hwnd.as_ref().map_or(0, |h| h.0 as isize));
                if hwnd.is_err() {
                    return;
                }
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    DispatchMessageW(&msg);
                }
                if exit && ENDED.load(Ordering::Relaxed) {
                    std::thread::sleep(super::GRACE);
                    std::process::exit(0);
                }
            })
            .ok()?;
        rx.recv_timeout(std::time::Duration::from_secs(2)).ok().filter(|&h| h != 0)
    }

    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            // Never hold the session up.
            WM_QUERYENDSESSION => LRESULT(1),
            WM_ENDSESSION => {
                // 0: the ending was called off.
                if wparam.0 != 0 {
                    ENDED.store(true, Ordering::Relaxed);
                    super::ending();
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    #[cfg(test)]
    pub fn ended() -> bool {
        ENDED.load(Ordering::Relaxed)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::SendMessageW;

    #[test]
    fn the_window_quits_when_the_session_ends() {
        let quitting = Arc::new(AtomicBool::new(false));
        let h = watch(quitting.clone(), false).expect("the session window");
        let send = |msg: u32, w: usize, l: isize| unsafe { SendMessageW(HWND(h as _), msg, Some(WPARAM(w)), Some(LPARAM(l))) }.0;
        assert_eq!(send(0x0011, 0, 1), 1, "WM_QUERYENDSESSION: yes");
        send(0x0016, 0, 1);
        assert!(!quitting.load(Ordering::Relaxed) && !imp::ended(), "an ending that was called off changes nothing");
        // ENDSESSION_CLOSEAPP: the Restart Manager.
        send(0x0016, 1, 1);
        assert!(imp::ended());
        assert!(quitting.load(Ordering::Relaxed), "so the engine isn't started again");
    }
}
