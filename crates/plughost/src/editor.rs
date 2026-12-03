//! A plugin's own window: a top-level window that hosts its IPlugView,
//! sized and resized the way the plugin asks. One per host process (one
//! plugin per process), on the main thread.

#![allow(non_snake_case)]

use std::cell::{Cell, RefCell};
use std::ffi::c_void;

use vst3::Steinberg::Vst::{IEditController, IEditControllerTrait};
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComRef, ComWrapper};
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetStockObject, BLACK_BRUSH, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::WindowsAndMessaging::*;

struct Editor {
    hwnd: HWND,
    view: ComPtr<IPlugView>,
    _frame: ComWrapper<PlugFrame>,
}

thread_local! {
    static EDITOR: RefCell<Option<Editor>> = const { RefCell::new(None) };
    /// The plugin is resizing its window: don't answer with onSize again.
    static PLUGIN_RESIZE: Cell<bool> = const { Cell::new(false) };
    /// The user closed the window (handled by the main loop).
    static CLOSED: Cell<bool> = const { Cell::new(false) };
}

const CLASS: windows::core::PCWSTR = w!("TidepoolPluginEditor");

pub struct PlugFrame {
    hwnd: Cell<isize>,
}

impl Class for PlugFrame {
    type Interfaces = (IPlugFrame,);
}

impl IPlugFrameTrait for PlugFrame {
    unsafe fn resizeView(&self, view: *mut IPlugView, new_size: *mut ViewRect) -> tresult {
        if new_size.is_null() {
            return kInvalidArgument;
        }
        let r = *new_size;
        let hwnd = HWND(self.hwnd.get() as *mut c_void);
        PLUGIN_RESIZE.with(|f| f.set(true));
        set_client_size(hwnd, r.right - r.left, r.bottom - r.top);
        PLUGIN_RESIZE.with(|f| f.set(false));
        if let Some(v) = ComRef::from_raw(view) {
            v.onSize(new_size);
        }
        kResultTrue
    }
}

unsafe fn set_client_size(hwnd: HWND, w: i32, h: i32) {
    let style = WINDOW_STYLE(GetWindowLongW(hwnd, GWL_STYLE) as u32);
    let ex = WINDOW_EX_STYLE(GetWindowLongW(hwnd, GWL_EXSTYLE) as u32);
    let mut r = RECT { left: 0, top: 0, right: w.max(1), bottom: h.max(1) };
    let _ = AdjustWindowRectExForDpi(&mut r, style, false, ex, GetDpiForWindow(hwnd));
    let _ = SetWindowPos(hwnd, None, 0, 0, r.right - r.left, r.bottom - r.top, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
}

fn register_class() {
    thread_local!(static DONE: Cell<bool> = const { Cell::new(false) });
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            ..Default::default()
        };
        RegisterClassW(&wc);
    }
}

fn with_view(f: impl FnOnce(&ComPtr<IPlugView>)) {
    EDITOR.with(|e| {
        if let Ok(e) = e.try_borrow() {
            if let Some(ed) = e.as_ref() {
                f(&ed.view);
            }
        }
    });
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CLOSE => {
            CLOSED.with(|c| c.set(true));
            LRESULT(0)
        }
        WM_SIZE if !PLUGIN_RESIZE.with(|f| f.get()) => {
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            with_view(|v| {
                let mut r = ViewRect { left: 0, top: 0, right: rc.right, bottom: rc.bottom };
                if v.canResize() == kResultTrue {
                    v.checkSizeConstraint(&mut r);
                    v.onSize(&mut r);
                }
            });
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = (wparam.0 & 0xFFFF) as f32;
            with_view(|v| {
                if let Some(cs) = v.cast::<IPlugViewContentScaleSupport>() {
                    cs.setContentScaleFactor(dpi / 96.0);
                }
            });
            let r = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Open the plugin's window (or bring it forward).
pub fn open(controller: &ComPtr<IEditController>, title: &str) -> Result<(), String> {
    if let Some(hwnd) = EDITOR.with(|e| e.borrow().as_ref().map(|ed| ed.hwnd)) {
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
        return Ok(());
    }
    register_class();
    unsafe {
        let view = ComPtr::<IPlugView>::from_raw(controller.createView(c"editor".as_ptr())).ok_or("this plugin has no window of its own")?;
        if view.isPlatformTypeSupported(kPlatformTypeHWND) != kResultTrue {
            return Err("this plugin's window doesn't support Windows".into());
        }
        let resizable = view.canResize() == kResultTrue;
        let mut style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        if resizable {
            style |= WS_THICKFRAME | WS_MAXIMIZEBOX;
        }
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            CLASS,
            &HSTRING::from(title),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            400,
            300,
            None,
            None,
            Some(GetModuleHandleW(None).unwrap_or_default().into()),
            None,
        )
        .map_err(|e| format!("couldn't create the window: {e}"))?;
        if let Some(cs) = view.cast::<IPlugViewContentScaleSupport>() {
            cs.setContentScaleFactor(GetDpiForWindow(hwnd) as f32 / 96.0);
        }
        let mut r = ViewRect { left: 0, top: 0, right: 0, bottom: 0 };
        view.getSize(&mut r);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        PLUGIN_RESIZE.with(|f| f.set(true));
        set_client_size(hwnd, if w > 0 { w } else { 400 }, if h > 0 { h } else { 300 });
        PLUGIN_RESIZE.with(|f| f.set(false));
        let frame = ComWrapper::new(PlugFrame { hwnd: Cell::new(hwnd.0 as isize) });
        if let Some(f) = frame.to_com_ptr::<IPlugFrame>() {
            view.setFrame(f.as_ptr());
        }
        if view.attached(hwnd.0, kPlatformTypeHWND) != kResultOk {
            view.setFrame(std::ptr::null_mut());
            let _ = DestroyWindow(hwnd);
            return Err("the plugin couldn't open its window".into());
        }
        // Tests open windows without showing them.
        if std::env::var_os("TIDEPOOL_EDITOR_HIDDEN").is_none() {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
        CLOSED.with(|c| c.set(false));
        EDITOR.with(|e| *e.borrow_mut() = Some(Editor { hwnd, view, _frame: frame }));
    }
    Ok(())
}

/// The user closed the window since the last call.
pub fn take_closed() -> bool {
    CLOSED.with(|c| c.replace(false))
}

/// Close the plugin's window, if open. True if it was.
/// The open window's client size (tests).
#[cfg(test)]
pub fn client_size() -> Option<(i32, i32)> {
    let hwnd = EDITOR.with(|e| e.borrow().as_ref().map(|ed| ed.hwnd))?;
    let mut rc = RECT::default();
    unsafe { GetClientRect(hwnd, &mut rc).ok()? };
    Some((rc.right, rc.bottom))
}

pub fn close() -> bool {
    let Some(ed) = EDITOR.with(|e| e.borrow_mut().take()) else { return false };
    unsafe {
        ed.view.removed();
        ed.view.setFrame(std::ptr::null_mut());
        drop(ed.view);
        let _ = DestroyWindow(ed.hwnd);
    }
    true
}

/// Run window messages until there are none (or for up to `ms` when idle).
pub fn pump(ms: u32) {
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::MsgWaitForMultipleObjects(None, false, ms, QS_ALLINPUT);
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::{Module, Plugin, BUILTIN_TEST};
    use std::sync::{Arc, Mutex};

    #[test]
    fn the_plugin_window_opens_at_its_size_and_closes() {
        std::env::set_var("TIDEPOOL_EDITOR_HIDDEN", "1");
        let m = Module::load(BUILTIN_TEST).unwrap();
        let class = m.classes().remove(0);
        let (tx, _rx) = std::sync::mpsc::channel();
        let (p, _audio) = Plugin::open(&m, &class.class_id, 48_000, 256, None, Arc::new(Mutex::new(Vec::new())), tx).unwrap();
        let ctrl = p.controller.as_ref().unwrap();
        open(ctrl, "Test — Tidepool").unwrap();
        assert_eq!(client_size(), Some(tidepool_vst3_test::VIEW_SIZE));
        // Again: the same window, brought forward.
        open(ctrl, "Test — Tidepool").unwrap();
        assert!(close());
        assert!(!close(), "already closed");
        assert_eq!(client_size(), None);
        p.stop();
    }
}
