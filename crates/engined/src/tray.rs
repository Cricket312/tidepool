//! System tray icon for the engine process.
//!
//! Runs its own thread with a hidden window and a Win32 message loop (the
//! only way to receive tray clicks). It never touches engine state directly:
//! menu choices are sent to the control loop as `Ctl::Tray` messages, and
//! the control loop pushes check-mark state and the tooltip back.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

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
    DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics, PostMessageW, PostQuitMessage,
    RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetMenuDefaultItem, TrackPopupMenu, TranslateMessage,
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
}

const WM_TRAY: u32 = WM_APP + 1;
const WM_TRAY_REFRESH: u32 = WM_APP + 2;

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
        let hwnd = Arc::new(AtomicIsize::new(0));
        let shared = Arc::new(Shared::default());
        let (h2, s2) = (hwnd.clone(), shared.clone());
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("tp-tray".into())
            .spawn(move || unsafe { run(tx, s2, h2, ready_tx) })
            .ok()?;
        if ready_rx.recv().unwrap_or(false) {
            Some(Tray { hwnd, shared, thread: Some(thread) })
        } else {
            let _ = thread.join();
            None
        }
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

unsafe fn run(tx: Sender<Ctl>, shared: Arc<Shared>, hwnd_out: Arc<AtomicIsize>, ready: std::sync::mpsc::Sender<bool>) {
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
    let ok = notify(hwnd, NIM_ADD, icon, "Tidepool");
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
