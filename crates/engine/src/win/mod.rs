//! Windows Core Audio (WASAPI) integration.

pub mod approuting;
pub mod devices;
pub mod latency;
pub mod loopback;
pub mod timing;
pub mod notify;
pub mod policy;
pub mod processes;
pub mod sessions;
pub mod stream;

use std::sync::OnceLock;

use windows::core::w;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, AvSetMmThreadPriority, AVRT_PRIORITY_HIGH,
};

pub type Result<T> = windows::core::Result<T>;

/// Initializes COM (multithreaded apartment) for the current thread and
/// uninitializes it on drop. Every thread that touches WASAPI needs one.
pub struct ComGuard(());

impl ComGuard {
    pub fn init() -> Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        Ok(Self(()))
    }

    /// Apartment-threaded (what ASIO drivers expect).
    #[cfg_attr(not(feature = "asio"), allow(dead_code))]
    pub fn init_sta() -> Result<Self> {
        unsafe { CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED).ok()? };
        Ok(Self(()))
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

/// Registers the current thread with MMCSS ("Pro Audio", high priority) so
/// Windows schedules it ahead of normal work. Reverted on drop.
pub struct MmcssGuard(HANDLE);

impl MmcssGuard {
    pub fn pro_audio() -> Option<Self> {
        let mut task = 0u32;
        let h = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task) }.ok()?;
        unsafe {
            let _ = AvSetMmThreadPriority(h, AVRT_PRIORITY_HIGH);
        }
        Some(Self(h))
    }
}

impl Drop for MmcssGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = AvRevertMmThreadCharacteristics(self.0);
        }
    }
}

fn qpc_freq() -> i64 {
    static F: OnceLock<i64> = OnceLock::new();
    *F.get_or_init(|| {
        let mut f = 0i64;
        unsafe {
            let _ = QueryPerformanceFrequency(&mut f);
        }
        f.max(1)
    })
}

/// Monotonic nanoseconds from the performance counter. Cheap and safe to
/// call from the audio thread.
pub fn now_ns() -> i64 {
    let mut c = 0i64;
    unsafe {
        let _ = QueryPerformanceCounter(&mut c);
    }
    let f = qpc_freq();
    // Split to avoid overflow: whole seconds plus remainder.
    (c / f) * 1_000_000_000 + (c % f) * 1_000_000_000 / f
}

/// Take ownership of a COM-allocated wide string.
pub(crate) unsafe fn take_pwstr(p: windows::core::PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as _));
    s
}

/// Plain-language explanation for common WASAPI failures, for status text.
pub fn describe(e: &windows::core::Error) -> String {
    let code = e.code().0 as u32;
    let hint = match code {
        0x8889_0008 => "the device rejected its own format. On audio interfaces this usually means its playback and recording sides are set to different sample rates in Windows Sound settings; set both to the same rate",
        0x8889_000A => "another app is using the device in exclusive mode (or, for an exclusive output, other apps are playing through it)",
        0x8889_0004 => "the device was unplugged or disabled",
        0x8889_0001 => "the device isn't initialised (driver problem)",
        0x8889_0006 => "the requested buffer size isn't supported",
        0x8889_000E => "exclusive mode is switched off for this device (Windows Sound settings → the device → Properties → Advanced → \"Allow applications to take exclusive control\")",
        0x8889_0010 => "the Windows audio service isn't running",
        0x8889_0020 => "the device rejected its own period (driver problem)",
        0x8007_0005 => "access denied (check Windows microphone privacy settings)",
        _ => return format!("{e}"),
    };
    format!("{hint} ({code:#010x})")
}
