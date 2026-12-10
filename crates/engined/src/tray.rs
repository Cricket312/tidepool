//! System tray icon for the engine process.
//!
//! Runs its own thread with a hidden window and a Win32 message loop (the
//! only way to receive tray clicks). It never touches engine state directly:
//! menu choices are sent to the control loop as `Ctl::Tray` messages, and
//! the control loop pushes check-mark state and the tooltip back.
//!
//! Its window is also where Windows says the session is ending (shut down,
//! restart, sign out, or an installer closing Tidepool through the Restart
//! Manager). The control loop then closes as the tray's Exit does, and the
//! window doesn't let Windows go on until it has (at most `SESSION_WAIT`):
//! once `WM_ENDSESSION` returns, the process can be ended at any moment.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, GetDC, ReleaseDC, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics, KillTimer, PostMessageW, PostQuitMessage,
    RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetMenuDefaultItem, SetTimer, TrackPopupMenu, TranslateMessage,
    HICON, ICONINFO, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, SM_CXSMICON, TPM_BOTTOMALIGN,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_DESTROY, WM_LBUTTONUP,
    WM_NULL, WM_RBUTTONUP, WNDCLASSW,
};

use crate::server::Ctl;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    OpenMixer,
    ToggleOutputsMute,
    ToggleMicsMute,
    RestartAudio,
    ToggleAutostart,
    Exit,
    /// A macro hotkey was pressed: its index in the last `set_hotkeys` list.
    Hotkey(usize),
    /// That hotkey's key was let go (for hold buttons).
    HotkeyUp(usize),
    /// `set_hotkeys` is done: `hotkey_errors` has the outcome.
    HotkeysRegistered,
    /// Windows is ending the session: close now, then call
    /// `Tray::session_closed`.
    SessionEnding(SessionEnd),
}

/// Why the session is ending (`WM_ENDSESSION`'s flags).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEnd {
    /// Shut down or restart.
    ShutDown,
    /// The user is signing out.
    SignOut,
    /// An installer or an update asked Tidepool to close (Windows' Restart
    /// Manager), so it can replace files that are in use.
    Asked,
}

impl SessionEnd {
    fn from_flags(lparam: isize) -> SessionEnd {
        const ENDSESSION_CLOSEAPP: u32 = 0x1;
        const ENDSESSION_LOGOFF: u32 = 0x8000_0000;
        let flags = lparam as u32;
        if flags & ENDSESSION_CLOSEAPP != 0 {
            SessionEnd::Asked
        } else if flags & ENDSESSION_LOGOFF != 0 {
            SessionEnd::SignOut
        } else {
            SessionEnd::ShutDown
        }
    }

    /// For the log: "Windows is shutting down or restarting".
    pub fn describe(self) -> &'static str {
        match self {
            SessionEnd::ShutDown => "Windows is shutting down or restarting",
            SessionEnd::SignOut => "the user is signing out of Windows",
            SessionEnd::Asked => "an installer or update asked Tidepool to close",
        }
    }

    /// The note a recording ends with when this closes Tidepool.
    pub fn recording_note(self) -> &'static str {
        match self {
            SessionEnd::ShutDown => "stopped: Windows was shutting down",
            SessionEnd::SignOut => "stopped: you signed out of Windows",
            SessionEnd::Asked => "stopped: an installer or update closed Tidepool",
        }
    }
}

/// How long the window holds Windows back while the engine closes.
const SESSION_WAIT: Duration = Duration::from_secs(4);

const WM_TRAY: u32 = WM_APP + 1;
const WM_TRAY_REFRESH: u32 = WM_APP + 2;
const WM_TRAY_HOTKEYS: u32 = WM_APP + 3;
const WM_HOTKEY: u32 = 0x0312;
const WM_TIMER: u32 = 0x0113;
const WM_QUERYENDSESSION: u32 = 0x0011;
const WM_ENDSESSION: u32 = 0x0016;
/// Looks for hotkeys being let go, every 20 ms while one is down.
const KEY_TIMER: usize = 1;

const ID_OPEN: u32 = 1;
const ID_MUTE_OUT: u32 = 2;
const ID_MUTE_MIC: u32 = 3;
const ID_RESTART: u32 = 4;
const ID_AUTOSTART: u32 = 5;
const ID_EXIT: u32 = 6;

#[derive(Default)]
struct Shared {
    outputs_muted: AtomicBool,
    mics_muted: AtomicBool,
    autostart: AtomicBool,
    tooltip: Mutex<String>,
    /// Global hotkeys to register: (modifiers, virtual key, label).
    hotkeys: Mutex<Vec<(u32, u32, String)>>,
    /// Per hotkey, why it couldn't be registered.
    hotkey_errors: Mutex<Vec<Option<String>>>,
    /// Set once the engine has closed for the session's end.
    session_closed: Mutex<bool>,
    session_cv: Condvar,
}

pub struct Tray {
    hwnd: Arc<AtomicIsize>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

struct Ctx {
    tx: Sender<Ctl>,
    shared: Arc<Shared>,
    icon: HICON,
    taskbar_created: u32,
}

thread_local! {
    static CTX: RefCell<Option<Ctx>> = const { RefCell::new(None) };
}

impl Tray {
    pub fn start(tx: Sender<Ctl>) -> Option<Tray> {
        Self::start_with(tx, true)
    }

    /// `show_icon: false`: the hidden window and its message loop only (tests).
    fn start_with(tx: Sender<Ctl>, show_icon: bool) -> Option<Tray> {
        let hwnd = Arc::new(AtomicIsize::new(0));
        let shared = Arc::new(Shared::default());
        let (h2, s2) = (hwnd.clone(), shared.clone());
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("tp-tray".into())
            .spawn(move || unsafe { run(tx, s2, h2, ready_tx, show_icon) })
            .ok()?;
        if ready_rx.recv().unwrap_or(false) {
            Some(Tray { hwnd, shared, thread: Some(thread) })
        } else {
            let _ = thread.join();
            None
        }
    }

    /// Register these global hotkeys (replacing the previous ones). A
    /// press comes back as `TrayAction::Hotkey(index)`.
    pub fn set_hotkeys(&self, keys: Vec<(u32, u32, String)>) {
        if let Ok(mut h) = self.shared.hotkeys.lock() {
            *h = keys;
        }
        self.post(WM_TRAY_HOTKEYS);
    }

    /// Per hotkey of the last `set_hotkeys`, why it isn't registered.
    pub fn hotkey_errors(&self) -> Vec<Option<String>> {
        self.shared.hotkey_errors.lock().map(|e| e.clone()).unwrap_or_default()
    }

    /// The engine has closed (recordings finished, cables detached,
    /// settings saved): a waiting `WM_ENDSESSION` lets Windows go on.
    pub fn session_closed(&self) {
        if let Ok(mut done) = self.shared.session_closed.lock() {
            *done = true;
        }
        self.shared.session_cv.notify_all();
    }

    pub fn update(&self, outputs_muted: bool, mics_muted: bool, autostart: bool, tooltip: &str) {
        self.shared.outputs_muted.store(outputs_muted, Ordering::Relaxed);
        self.shared.mics_muted.store(mics_muted, Ordering::Relaxed);
        self.shared.autostart.store(autostart, Ordering::Relaxed);
        let changed = {
            let mut t = self.shared.tooltip.lock().unwrap();
            if *t != tooltip {
                *t = tooltip.to_string();
                true
            } else {
                false
            }
        };
        if changed {
            self.post(WM_TRAY_REFRESH);
        }
    }

    fn post(&self, msg: u32) {
        let h = self.hwnd.load(Ordering::Acquire);
        if h != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(h as _)), msg, WPARAM(0), LPARAM(0));
            }
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.post(WM_CLOSE);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Draw the app icon (seafoam rounded square with a white wave) at `size`
/// pixels, 4x supersampled for smooth edges.
unsafe fn make_icon(size: i32) -> Option<HICON> {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let hdc = GetDC(None);
    let color = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
    ReleaseDC(None, hdc);
    let px = std::slice::from_raw_parts_mut(bits as *mut u32, (size * size) as usize);
    let s = size as f32;
    let radius = 0.26;
    let ss = 4;
    for y in 0..size {
        for x in 0..size {
            let (mut cover, mut wave) = (0.0f32, 0.0f32);
            for sy in 0..ss {
                for sx in 0..ss {
                    let u = (x as f32 + (sx as f32 + 0.5) / ss as f32) / s;
                    let v = (y as f32 + (sy as f32 + 0.5) / ss as f32) / s;
                    // Rounded square in [0.04, 0.96].
                    let (lo, hi) = (0.04 + radius, 0.96 - radius);
                    let dx = (u - u.clamp(lo, hi)).abs();
                    let dy = (v - v.clamp(lo, hi)).abs();
                    if (dx * dx + dy * dy).sqrt() <= radius {
                        cover += 1.0;
                        let wy = 0.52 + 0.14 * ((u - 0.16) / 0.68 * std::f32::consts::TAU).sin();
                        if (u > 0.16 && u < 0.84) && (v - wy).abs() < 0.065 {
                            wave += 1.0;
                        }
                    }
                }
            }
            let n = (ss * ss) as f32;
            let a = cover / n;
            let w = wave / n;
            // Gradient from #3ddbb5 (top-left) to #23a487 (bottom-right).
            let t = (x + y) as f32 / (2.0 * s);
            let (r0, g0, b0) = (0x3d as f32 + (0x23 - 0x3d) as f32 * t, 0xdb as f32 + (0xa4 - 0xdb) as f32 * t, 0xb5 as f32 + (0x87 - 0xb5) as f32 * t);
            let mix = if a > 0.0 { w / a } else { 0.0 };
            let r = r0 + (255.0 - r0) * mix;
            let g = g0 + (255.0 - g0) * mix;
            let b = b0 + (255.0 - b0) * mix;
            let a8 = (a * 255.0) as u32;
            // Icons expect premultiplied BGRA.
            let pm = |c: f32| ((c * a) as u32).min(255);
            px[(y * size + x) as usize] = (a8 << 24) | (pm(r) << 16) | (pm(g) << 8) | pm(b);
        }
    }
    let mask = CreateBitmap(size, size, 1, 1, None);
    let ii = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
    let icon = CreateIconIndirect(&ii).ok();
    let _ = DeleteObject(color.into());
    let _ = DeleteObject(mask.into());
    icon
}

fn wide_into(dst: &mut [u16], s: &str) {
    let n = dst.len() - 1;
    let mut i = 0;
    for c in s.encode_utf16().take(n) {
        dst[i] = c;
        i += 1;
    }
    dst[i] = 0;
}

unsafe fn notify(hwnd: HWND, op: windows::Win32::UI::Shell::NOTIFY_ICON_MESSAGE, icon: HICON, tip: &str) -> bool {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: icon,
        ..Default::default()
    };
    wide_into(&mut nid.szTip, tip);
    Shell_NotifyIconW(op, &nid).as_bool()
}

unsafe fn run(tx: Sender<Ctl>, shared: Arc<Shared>, hwnd_out: Arc<AtomicIsize>, ready: std::sync::mpsc::Sender<bool>, show_icon: bool) {
    let Ok(hinst) = GetModuleHandleW(None) else {
        let _ = ready.send(false);
        return;
    };
    let class = w!("TidepoolEngineTray");
    let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: class, ..Default::default() };
    RegisterClassW(&wc);
    let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("Tidepool engine"), WINDOW_STYLE(0), 0, 0, 0, 0, None, None, Some(hinst.into()), None)
    else {
        let _ = ready.send(false);
        return;
    };
    let size = GetSystemMetrics(SM_CXSMICON).max(16);
    let Some(icon) = make_icon(size) else {
        let _ = DestroyWindow(hwnd);
        let _ = ready.send(false);
        return;
    };
    let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
    CTX.with(|c| *c.borrow_mut() = Some(Ctx { tx, shared, icon, taskbar_created }));
    let ok = !show_icon || notify(hwnd, NIM_ADD, icon, "Tidepool");
    hwnd_out.store(hwnd.0 as isize, Ordering::Release);
    let _ = ready.send(ok);

    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    hwnd_out.store(0, Ordering::Release);
    let _ = DestroyIcon(icon);
}

fn send(action: TrayAction) {
    CTX.with(|c| {
        if let Some(ctx) = c.borrow().as_ref() {
            let _ = ctx.tx.send(Ctl::Tray(action));
        }
    });
}

/// Until the engine says it has closed, or `SESSION_WAIT`.
fn wait_session_closed() {
    let Some(shared) = CTX.with(|c| c.borrow().as_ref().map(|x| x.shared.clone())) else { return };
    let Ok(done) = shared.session_closed.lock() else { return };
    let _ = shared.session_cv.wait_timeout_while(done, SESSION_WAIT, |closed| !*closed);
}

unsafe fn show_menu(hwnd: HWND) {
    let (out, mic, auto) = CTX.with(|c| {
        c.borrow()
            .as_ref()
            .map(|x| {
                (
                    x.shared.outputs_muted.load(Ordering::Relaxed),
                    x.shared.mics_muted.load(Ordering::Relaxed),
                    x.shared.autostart.load(Ordering::Relaxed),
                )
            })
            .unwrap_or_default()
    });
    let Ok(menu) = CreatePopupMenu() else { return };
    let check = |on: bool| if on { MF_CHECKED } else { MF_UNCHECKED };
    let _ = AppendMenuW(menu, MF_STRING, ID_OPEN as usize, w!("Open mixer"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING | check(out), ID_MUTE_OUT as usize, w!("Mute all outputs"));
    let _ = AppendMenuW(menu, MF_STRING | check(mic), ID_MUTE_MIC as usize, w!("Mute microphones"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, ID_RESTART as usize, w!("Restart audio engine"));
    let _ = AppendMenuW(menu, MF_STRING | check(auto), ID_AUTOSTART as usize, w!("Start with Windows"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, ID_EXIT as usize, w!("Exit Tidepool"));
    let _ = SetMenuDefaultItem(menu, ID_OPEN, 0);
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    // Required so the menu closes when the user clicks elsewhere.
    let _ = SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, None, hwnd, None);
    let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);
    let action = match cmd.0 as u32 {
        ID_OPEN => TrayAction::OpenMixer,
        ID_MUTE_OUT => TrayAction::ToggleOutputsMute,
        ID_MUTE_MIC => TrayAction::ToggleMicsMute,
        ID_RESTART => TrayAction::RestartAudio,
        ID_AUTOSTART => TrayAction::ToggleAutostart,
        ID_EXIT => TrayAction::Exit,
        _ => return,
    };
    send(action);
}

thread_local! {
    /// How many hotkeys are registered (ids 1..=n).
    static HOTKEYS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Hotkeys held down: (index, virtual key).
    static DOWN: RefCell<Vec<(usize, u32)>> = const { RefCell::new(Vec::new()) };
}

/// Replace the registered hotkeys with the shared list (ids 1..=n, in
/// order), note which failed, and tell the control loop.
unsafe fn register_hotkeys(hwnd: HWND) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT};
    // Keys held down are forgotten (the control loop lets go of them).
    DOWN.with(|d| d.borrow_mut().clear());
    let _ = KillTimer(Some(hwnd), KEY_TIMER);
    for id in 1..=HOTKEYS.with(|h| h.get()) {
        let _ = UnregisterHotKey(Some(hwnd), id as i32);
    }
    let Some(shared) = CTX.with(|c| c.borrow().as_ref().map(|x| x.shared.clone())) else { return };
    let keys = shared.hotkeys.lock().map(|k| k.clone()).unwrap_or_default();
    let errors: Vec<Option<String>> = keys
        .iter()
        .enumerate()
        .map(|(i, (mods, vk, label))| match RegisterHotKey(Some(hwnd), i as i32 + 1, HOT_KEY_MODIFIERS(*mods) | MOD_NOREPEAT, *vk) {
            Ok(()) => None,
            Err(_) => Some(format!("{label} is already taken by another app (or Windows)")),
        })
        .collect();
    HOTKEYS.with(|h| h.set(keys.len()));
    if let Ok(mut e) = shared.hotkey_errors.lock() {
        *e = errors;
    }
    send(TrayAction::HotkeysRegistered);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            match lparam.0 as u32 {
                WM_LBUTTONUP => send(TrayAction::OpenMixer),
                WM_RBUTTONUP => show_menu(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_TRAY_HOTKEYS => {
            register_hotkeys(hwnd);
            LRESULT(0)
        }
        // Tidepool never holds up a shutdown: yes, the session may end.
        WM_QUERYENDSESSION => LRESULT(1),
        // It's ending (wparam 0: another app cancelled it). Close, and
        // keep Windows waiting until that's done.
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                send(TrayAction::SessionEnding(SessionEnd::from_flags(lparam.0)));
                wait_session_closed();
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            if let Some(i) = (wparam.0 as usize).checked_sub(1) {
                send(TrayAction::Hotkey(i));
                // Watch for its key being let go: it's in the high word.
                // Windows sends no message for that.
                let vk = ((lparam.0 as usize >> 16) & 0xFFFF) as u32;
                DOWN.with(|d| {
                    let mut d = d.borrow_mut();
                    if !d.iter().any(|(j, _)| *j == i) {
                        d.push((i, vk));
                    }
                });
                SetTimer(Some(hwnd), KEY_TIMER, 20, None);
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == KEY_TIMER => {
            use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
            let mut up = Vec::new();
            let idle = DOWN.with(|d| {
                let mut d = d.borrow_mut();
                d.retain(|(i, vk)| {
                    let held = *vk != 0 && (GetAsyncKeyState(*vk as i32) as u16 & 0x8000) != 0;
                    if !held {
                        up.push(*i);
                    }
                    held
                });
                d.is_empty()
            });
            for i in up {
                send(TrayAction::HotkeyUp(i));
            }
            if idle {
                let _ = KillTimer(Some(hwnd), KEY_TIMER);
            }
            LRESULT(0)
        }
        WM_TRAY_REFRESH => {
            CTX.with(|c| {
                if let Some(ctx) = c.borrow().as_ref() {
                    let tip = ctx.shared.tooltip.lock().map(|t| t.clone()).unwrap_or_default();
                    notify(hwnd, NIM_MODIFY, ctx.icon, &tip);
                }
            });
            LRESULT(0)
        }
        WM_CLOSE => {
            CTX.with(|c| {
                if let Some(ctx) = c.borrow().as_ref() {
                    notify(hwnd, NIM_DELETE, ctx.icon, "");
                }
            });
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        m => {
            // Explorer restarted: add the icon again.
            let recreate = CTX.with(|c| {
                c.borrow().as_ref().and_then(|ctx| (m == ctx.taskbar_created && m != 0).then(|| (ctx.icon, ctx.shared.tooltip.lock().map(|t| t.clone()).unwrap_or_default())))
            });
            if let Some((icon, tip)) = recreate {
                notify(hwnd, NIM_ADD, icon, &tip);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn next(rx: &std::sync::mpsc::Receiver<Ctl>) -> TrayAction {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ctl::Tray(a)) => a,
            _ => panic!("no tray action"),
        }
    }

    /// Registers Ctrl+Alt+Shift+F24 for a moment. The press is a WM_HOTKEY
    /// posted to the tray's own hidden window: no keys are sent anywhere.
    /// Its key isn't down, so it's let go 20 ms later.
    #[test]
    fn hotkeys_register_report_and_fire() {
        let (tx, rx) = std::sync::mpsc::channel();
        let tray = Tray::start_with(tx, false).expect("tray thread");
        let combo = (0b111, 0x87, "Ctrl+Alt+Shift+F24".to_string());
        // The same combo twice: the second can't be registered.
        tray.set_hotkeys(vec![combo.clone(), combo]);
        assert_eq!(next(&rx), TrayAction::HotkeysRegistered);
        let errors = tray.hotkey_errors();
        assert_eq!(errors.len(), 2);
        assert_eq!(errors[0], None);
        assert!(errors[1].as_deref().is_some_and(|e| e.starts_with("Ctrl+Alt+Shift+F24 is already taken")));
        unsafe {
            let h = HWND(tray.hwnd.load(Ordering::Acquire) as _);
            // F24 (0x87) in the high word, the modifiers in the low one.
            PostMessageW(Some(h), WM_HOTKEY, WPARAM(1), LPARAM((0x87 << 16) | 0b111)).unwrap();
        }
        assert_eq!(next(&rx), TrayAction::Hotkey(0));
        // Nobody holds F24 down: let go at the next look (a hold button).
        assert_eq!(next(&rx), TrayAction::HotkeyUp(0));
        // Cleared again.
        tray.set_hotkeys(Vec::new());
        assert_eq!(next(&rx), TrayAction::HotkeysRegistered);
        assert!(tray.hotkey_errors().is_empty());
    }

    /// Windows asks whether the session may end, then ends it. The messages
    /// go to the tray's own hidden window (as Windows would send them);
    /// nothing is sent anywhere else, and nothing shuts down.
    #[test]
    fn session_end_waits_for_the_engine() {
        use windows::Win32::UI::WindowsAndMessaging::SendMessageW;
        let (tx, rx) = std::sync::mpsc::channel();
        let tray = Tray::start_with(tx, false).expect("tray thread");
        let h = tray.hwnd.load(Ordering::Acquire);
        let ask = move |msg: u32, w: usize, l: isize| unsafe { SendMessageW(HWND(h as _), msg, Some(WPARAM(w)), Some(LPARAM(l))).0 };
        assert_eq!(ask(WM_QUERYENDSESSION, 0, 0), 1, "Tidepool never holds up a shutdown");
        // Another app cancelled it: nothing to do.
        assert_eq!(ask(WM_ENDSESSION, 0, 0), 0);
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        // An installer closing Tidepool through the Restart Manager: the
        // window answers only once the engine has closed.
        let ender = std::thread::spawn(move || {
            let t = std::time::Instant::now();
            ask(WM_ENDSESSION, 1, 0x1);
            t.elapsed()
        });
        assert_eq!(next(&rx), TrayAction::SessionEnding(SessionEnd::Asked));
        std::thread::sleep(Duration::from_millis(300));
        tray.session_closed();
        let waited = ender.join().unwrap();
        assert!(waited >= Duration::from_millis(300) && waited < SESSION_WAIT, "{waited:?}");
    }

    #[test]
    fn why_the_session_ends() {
        assert_eq!(SessionEnd::from_flags(0), SessionEnd::ShutDown);
        assert_eq!(SessionEnd::from_flags(0x8000_0000), SessionEnd::SignOut);
        assert_eq!(SessionEnd::from_flags(0x1), SessionEnd::Asked);
        // ENDSESSION_CRITICAL: a forced shutdown is still a shutdown.
        assert_eq!(SessionEnd::from_flags(0x4000_0000), SessionEnd::ShutDown);
    }
}
