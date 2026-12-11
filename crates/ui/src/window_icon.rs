//! The window's title-bar and taskbar icons. winit's windows have none of
//! their own, so they're set from the program's icon resource
//! (`assets/tidepool.res`, ID 1) at the sizes Windows uses at the window's
//! DPI. Shared with the setup program (`crates/setup`), which includes this
//! file.

use std::cell::Cell;

use slint::winit_030::winit;
use windows::Win32::UI::HiDpi::GetSystemMetricsForDpi;
use windows::Win32::UI::WindowsAndMessaging::{SM_CXICON, SM_CXSMICON, SYSTEM_METRICS_INDEX};
use winit::platform::windows::{IconExtWindows, WindowExtWindows};
use winit::window::{Icon, Window, WindowId};

thread_local! {
    static SET_FOR: Cell<Option<(WindowId, u32)>> = const { Cell::new(None) };
}

/// Sets the icons the first time it's called for a window, and again when
/// the window's DPI changes; otherwise does nothing (it's called on the
/// window's events).
pub fn ensure(w: &Window) {
    let dpi = (w.scale_factor() * 96.0).round() as u32;
    let key = (w.id(), dpi);
    if SET_FOR.get() == Some(key) {
        return;
    }
    SET_FOR.set(Some(key));
    let load = |metric: SYSTEM_METRICS_INDEX| {
        let s = unsafe { GetSystemMetricsForDpi(metric, dpi) }.max(16) as u32;
        Icon::from_resource(1, Some(winit::dpi::PhysicalSize::new(s, s))).ok()
    };
    w.set_window_icon(load(SM_CXSMICON));
    w.set_taskbar_icon(load(SM_CXICON));
}
