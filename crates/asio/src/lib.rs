//! ASIO driver support for Tidepool (GPLv3; only in builds with the
//! engine's `asio` feature).
//!
//! An ASIO driver is an in-process COM object (listed under
//! HKLM\SOFTWARE\ASIO). This crate talks to it through the ASIO driver
//! interface directly: load it, ask for its channels, buffer sizes and
//! rate, create double buffers for the channels in use, and start it. The
//! driver then calls `bufferSwitch(index)` from its own thread whenever one
//! half of every channel's buffer is ready: inputs filled, outputs to be
//! written before the next switch. The callback only records the index and
//! signals an event; the engine's clock thread waits for that event,
//! converts the inputs, runs the mixer and writes the outputs, well within
//! the buffer period.
//!
//! The driver interface has no context pointer in its callbacks, so one
//! driver runs at a time (ASIO hosts all work this way).
//!
//! ASIO is a trademark and software of Steinberg Media Technologies GmbH.

#![allow(non_snake_case)]

use std::ffi::{c_char, c_long, c_void};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU64, Ordering};

pub mod mock;
pub mod samples;

pub use samples::SampleType;

pub type AsioBool = c_long;
pub type AsioError = c_long;

pub const ASE_OK: AsioError = 0;
pub const ASE_SUCCESS: AsioError = 0x3f48_47a0;

/// A 64-bit value as the driver passes it (high and low halves).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct AsioSamples {
    pub hi: u32,
    pub lo: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ChannelInfoRaw {
    pub channel: c_long,
    pub is_input: AsioBool,
    pub is_active: AsioBool,
    pub channel_group: c_long,
    pub sample_type: c_long,
    pub name: [c_char; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BufferInfo {
    pub is_input: AsioBool,
    pub channel_num: c_long,
    pub buffers: [*mut c_void; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ClockSource {
    pub index: c_long,
    pub associated_channel: c_long,
    pub associated_group: c_long,
    pub is_current_source: AsioBool,
    pub name: [c_char; 32],
}

#[repr(C)]
pub struct Callbacks {
    pub buffer_switch: unsafe extern "C" fn(index: c_long, direct: AsioBool),
    pub sample_rate_did_change: unsafe extern "C" fn(rate: f64),
    pub asio_message: unsafe extern "C" fn(selector: c_long, value: c_long, message: *mut c_void, opt: *mut f64) -> c_long,
    pub buffer_switch_time_info: unsafe extern "C" fn(params: *mut c_void, index: c_long, direct: AsioBool) -> *mut c_void,
}

/// The driver interface (IASIO): IUnknown, then the ASIO methods, in this
/// order. 64-bit Windows has one calling convention, `this` first.
#[repr(C)]
pub struct IAsioVtbl {
    pub query_interface: unsafe extern "system" fn(this: *mut IAsio, iid: *const u128, out: *mut *mut c_void) -> i32,
    pub add_ref: unsafe extern "system" fn(this: *mut IAsio) -> u32,
    pub release: unsafe extern "system" fn(this: *mut IAsio) -> u32,
    pub init: unsafe extern "system" fn(this: *mut IAsio, sys_handle: *mut c_void) -> AsioBool,
    pub get_driver_name: unsafe extern "system" fn(this: *mut IAsio, name: *mut c_char),
    pub get_driver_version: unsafe extern "system" fn(this: *mut IAsio) -> c_long,
    pub get_error_message: unsafe extern "system" fn(this: *mut IAsio, msg: *mut c_char),
    pub start: unsafe extern "system" fn(this: *mut IAsio) -> AsioError,
    pub stop: unsafe extern "system" fn(this: *mut IAsio) -> AsioError,
    pub get_channels: unsafe extern "system" fn(this: *mut IAsio, inputs: *mut c_long, outputs: *mut c_long) -> AsioError,
    pub get_latencies: unsafe extern "system" fn(this: *mut IAsio, input: *mut c_long, output: *mut c_long) -> AsioError,
    pub get_buffer_size: unsafe extern "system" fn(this: *mut IAsio, min: *mut c_long, max: *mut c_long, preferred: *mut c_long, granularity: *mut c_long) -> AsioError,
    pub can_sample_rate: unsafe extern "system" fn(this: *mut IAsio, rate: f64) -> AsioError,
    pub get_sample_rate: unsafe extern "system" fn(this: *mut IAsio, rate: *mut f64) -> AsioError,
    pub set_sample_rate: unsafe extern "system" fn(this: *mut IAsio, rate: f64) -> AsioError,
    pub get_clock_sources: unsafe extern "system" fn(this: *mut IAsio, clocks: *mut ClockSource, count: *mut c_long) -> AsioError,
    pub set_clock_source: unsafe extern "system" fn(this: *mut IAsio, reference: c_long) -> AsioError,
    pub get_sample_position: unsafe extern "system" fn(this: *mut IAsio, pos: *mut AsioSamples, stamp: *mut AsioSamples) -> AsioError,
    pub get_channel_info: unsafe extern "system" fn(this: *mut IAsio, info: *mut ChannelInfoRaw) -> AsioError,
    pub create_buffers: unsafe extern "system" fn(this: *mut IAsio, infos: *mut BufferInfo, count: c_long, frames: c_long, callbacks: *mut Callbacks) -> AsioError,
    pub dispose_buffers: unsafe extern "system" fn(this: *mut IAsio) -> AsioError,
    pub control_panel: unsafe extern "system" fn(this: *mut IAsio) -> AsioError,
    pub future: unsafe extern "system" fn(this: *mut IAsio, selector: c_long, opt: *mut c_void) -> AsioError,
    pub output_ready: unsafe extern "system" fn(this: *mut IAsio) -> AsioError,
}

#[repr(C)]
pub struct IAsio {
    pub vtbl: *const IAsioVtbl,
}

// ---------------- Callbacks (one driver at a time) ----------------

/// What the driver's callbacks report to the host.
pub struct Signal {
    /// Auto-reset event set at every buffer switch.
    #[cfg(windows)]
    event: windows::Win32::Foundation::HANDLE,
    index: AtomicI32,
    switches: AtomicU64,
    /// The driver asked to be reset (its settings changed) or its rate changed.
    reset: AtomicBool,
}

unsafe impl Send for Signal {}
unsafe impl Sync for Signal {}

static SIGNAL: AtomicPtr<Signal> = AtomicPtr::new(std::ptr::null_mut());

unsafe extern "C" fn on_buffer_switch(index: c_long, _direct: AsioBool) {
    let s = SIGNAL.load(Ordering::Acquire);
    if let Some(s) = s.as_ref() {
        s.index.store(index, Ordering::Release);
        s.switches.fetch_add(1, Ordering::AcqRel);
        #[cfg(windows)]
        {
            let _ = windows::Win32::System::Threading::SetEvent(s.event);
        }
    }
}

unsafe extern "C" fn on_rate_change(_rate: f64) {
    if let Some(s) = SIGNAL.load(Ordering::Acquire).as_ref() {
        s.reset.store(true, Ordering::Release);
    }
}

const K_SELECTOR_SUPPORTED: c_long = 1;
const K_ENGINE_VERSION: c_long = 2;
const K_RESET_REQUEST: c_long = 3;
const K_BUFFER_SIZE_CHANGE: c_long = 4;
const K_RESYNC_REQUEST: c_long = 5;
const K_LATENCIES_CHANGED: c_long = 6;
const K_SUPPORTS_TIME_INFO: c_long = 7;

unsafe extern "C" fn on_message(selector: c_long, value: c_long, _message: *mut c_void, _opt: *mut f64) -> c_long {
    match selector {
        K_SELECTOR_SUPPORTED => matches!(value, K_ENGINE_VERSION | K_RESET_REQUEST | K_BUFFER_SIZE_CHANGE | K_RESYNC_REQUEST | K_LATENCIES_CHANGED) as c_long,
        K_ENGINE_VERSION => 2,
        K_RESET_REQUEST | K_BUFFER_SIZE_CHANGE | K_RESYNC_REQUEST => {
            if let Some(s) = SIGNAL.load(Ordering::Acquire).as_ref() {
                s.reset.store(true, Ordering::Release);
            }
            1
        }
        K_LATENCIES_CHANGED => 1,
        // No time info: the driver calls plain `bufferSwitch`.
        K_SUPPORTS_TIME_INFO => 0,
        _ => 0,
    }
}

unsafe extern "C" fn on_buffer_switch_time_info(params: *mut c_void, index: c_long, direct: AsioBool) -> *mut c_void {
    on_buffer_switch(index, direct);
    params
}

static CALLBACKS: Callbacks = Callbacks {
    buffer_switch: on_buffer_switch,
    sample_rate_did_change: on_rate_change,
    asio_message: on_message,
    buffer_switch_time_info: on_buffer_switch_time_info,
};

// ---------------- The driver ----------------

#[derive(Debug, Clone, PartialEq)]
pub struct ChannelInfo {
    pub name: String,
    pub sample_type: Option<SampleType>,
}

fn c_str(b: &[c_char]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end].iter().map(|&c| c as u8).collect::<Vec<_>>()).into_owned()
}

/// A loaded, initialised driver.
pub struct Driver {
    ptr: *mut IAsio,
    buffers: Vec<BufferInfo>,
    /// Per buffer: its sample type.
    types: Vec<SampleType>,
    frames: usize,
    signal: Option<Box<Signal>>,
    running: bool,
}

// The driver object may be used from the thread that created it and its
// own callback thread; the host serialises calls to it.
unsafe impl Send for Driver {}

impl Driver {
    fn vt(&self) -> &IAsioVtbl {
        unsafe { &*(*self.ptr).vtbl }
    }

    /// Wrap a driver object (one reference is taken over) and initialise it.
    ///
    /// # Safety
    /// `ptr` is a live driver object.
    pub unsafe fn from_raw(ptr: *mut IAsio, sys_handle: *mut c_void) -> Result<Driver, String> {
        if ptr.is_null() {
            return Err("no driver".into());
        }
        let d = Driver { ptr, buffers: Vec::new(), types: Vec::new(), frames: 0, signal: None, running: false };
        if (d.vt().init)(ptr, sys_handle) == 0 {
            let mut msg = [0 as c_char; 128];
            (d.vt().get_error_message)(ptr, msg.as_mut_ptr());
            let m = c_str(&msg);
            return Err(if m.is_empty() { "the driver didn't start (is the device connected and free?)".into() } else { m });
        }
        Ok(d)
    }

    pub fn name(&self) -> String {
        let mut n = [0 as c_char; 64];
        unsafe { (self.vt().get_driver_name)(self.ptr, n.as_mut_ptr()) };
        c_str(&n[..32])
    }

    /// (inputs, outputs).
    pub fn channels(&self) -> (usize, usize) {
        let (mut i, mut o) = (0, 0);
        unsafe { (self.vt().get_channels)(self.ptr, &mut i, &mut o) };
        (i.max(0) as usize, o.max(0) as usize)
    }

    /// (min, max, preferred, granularity) in frames.
    pub fn buffer_sizes(&self) -> (usize, usize, usize, i32) {
        let (mut a, mut b, mut c, mut g) = (0, 0, 0, 0);
        unsafe { (self.vt().get_buffer_size)(self.ptr, &mut a, &mut b, &mut c, &mut g) };
        (a.max(0) as usize, b.max(0) as usize, c.max(0) as usize, g)
    }

    pub fn sample_rate(&self) -> f64 {
        let mut r = 0.0;
        unsafe { (self.vt().get_sample_rate)(self.ptr, &mut r) };
        r
    }

    pub fn can_sample_rate(&self, rate: f64) -> bool {
        unsafe { (self.vt().can_sample_rate)(self.ptr, rate) == ASE_OK }
    }

    pub fn set_sample_rate(&self, rate: f64) -> Result<(), String> {
        match unsafe { (self.vt().set_sample_rate)(self.ptr, rate) } {
            ASE_OK => Ok(()),
            e => Err(format!("the driver can't run at {} kHz (error {e})", rate / 1000.0)),
        }
    }

    /// (input, output) latency, frames, as the driver reports it.
    pub fn latencies(&self) -> (usize, usize) {
        let (mut i, mut o) = (0, 0);
        unsafe { (self.vt().get_latencies)(self.ptr, &mut i, &mut o) };
        (i.max(0) as usize, o.max(0) as usize)
    }

    pub fn channel_info(&self, channel: usize, input: bool) -> ChannelInfo {
        let mut raw = ChannelInfoRaw { channel: channel as c_long, is_input: input as AsioBool, is_active: 0, channel_group: 0, sample_type: -1, name: [0; 32] };
        unsafe { (self.vt().get_channel_info)(self.ptr, &mut raw) };
        ChannelInfo { name: c_str(&raw.name), sample_type: SampleType::from_raw(raw.sample_type) }
    }

    /// The driver's own settings window (if it has one).
    pub fn control_panel(&self) {
        unsafe { (self.vt().control_panel)(self.ptr) };
    }

    /// Create double buffers for `inputs` and `outputs` (driver channel
    /// numbers) of `frames` frames, and connect the callbacks. Buffers are
    /// then numbered inputs first, in the order given.
    pub fn create_buffers(&mut self, inputs: &[usize], outputs: &[usize], frames: usize) -> Result<(), String> {
        self.dispose();
        let mut infos: Vec<BufferInfo> = inputs
            .iter()
            .map(|&c| (c, true))
            .chain(outputs.iter().map(|&c| (c, false)))
            .map(|(c, input)| BufferInfo { is_input: input as AsioBool, channel_num: c as c_long, buffers: [std::ptr::null_mut(); 2] })
            .collect();
        let mut types = Vec::with_capacity(infos.len());
        for b in &infos {
            let t = self.channel_info(b.channel_num as usize, b.is_input != 0).sample_type.ok_or_else(|| format!("channel {} uses a sample format Tidepool doesn't know", b.channel_num + 1))?;
            types.push(t);
        }
        if !SIGNAL.load(Ordering::Acquire).is_null() {
            // Another driver is running in this process: ASIO allows one.
            return Err("another ASIO driver is already running".into());
        }
        let signal = Box::new(Signal {
            #[cfg(windows)]
            event: unsafe { windows::Win32::System::Threading::CreateEventW(None, false, false, None).map_err(|e| e.to_string())? },
            index: AtomicI32::new(0),
            switches: AtomicU64::new(0),
            reset: AtomicBool::new(false),
        });
        SIGNAL.store(&*signal as *const Signal as *mut Signal, Ordering::Release);
        let cb = &CALLBACKS as *const Callbacks as *mut Callbacks;
        let r = unsafe { (self.vt().create_buffers)(self.ptr, infos.as_mut_ptr(), infos.len() as c_long, frames as c_long, cb) };
        if r != ASE_OK || infos.iter().any(|b| b.buffers.iter().any(|p| p.is_null())) {
            SIGNAL.store(std::ptr::null_mut(), Ordering::Release);
            #[cfg(windows)]
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(signal.event);
            }
            return Err(format!("the driver couldn't make {frames}-frame buffers (error {r})"));
        }
        self.buffers = infos;
        self.types = types;
        self.frames = frames;
        self.signal = Some(signal);
        Ok(())
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    pub fn start(&mut self) -> Result<(), String> {
        match unsafe { (self.vt().start)(self.ptr) } {
            ASE_OK => {
                self.running = true;
                Ok(())
            }
            e => Err(format!("the driver didn't start (error {e})")),
        }
    }

    pub fn stop(&mut self) {
        if self.running {
            unsafe { (self.vt().stop)(self.ptr) };
            self.running = false;
        }
    }

    /// Wait for the next buffer switch (or `ms`): the buffer half to
    /// process. None on a time-out or a reset request.
    pub fn wait(&self, ms: u32) -> Option<usize> {
        let s = self.signal.as_ref()?;
        #[cfg(windows)]
        unsafe {
            let r = windows::Win32::System::Threading::WaitForSingleObject(s.event, ms);
            if r != windows::Win32::Foundation::WAIT_OBJECT_0 {
                return None;
            }
        }
        #[cfg(not(windows))]
        let _ = ms;
        if s.reset.load(Ordering::Acquire) {
            return None;
        }
        Some(s.index.load(Ordering::Acquire).clamp(0, 1) as usize)
    }

    /// The driver asked to be reset (its settings or rate changed).
    pub fn reset_requested(&self) -> bool {
        self.signal.as_ref().is_some_and(|s| s.reset.load(Ordering::Acquire))
    }

    pub fn switches(&self) -> u64 {
        self.signal.as_ref().map_or(0, |s| s.switches.load(Ordering::Acquire))
    }

    /// Buffer `k` (inputs first, as created), half `half`, into floats:
    /// `out[i * stride + offset]` for each frame `i`.
    pub fn read(&self, k: usize, half: usize, out: &mut [f32], stride: usize, offset: usize) {
        if let (Some(b), Some(t)) = (self.buffers.get(k), self.types.get(k)) {
            let p = b.buffers[half & 1] as *const u8;
            let bytes = unsafe { std::slice::from_raw_parts(p, self.frames * t.bytes()) };
            samples::to_f32(bytes, *t, out, stride, offset);
        }
    }

    /// Floats `src[i * stride + offset]` into buffer `k`, half `half`.
    pub fn write(&self, k: usize, half: usize, src: &[f32], stride: usize, offset: usize) {
        if let (Some(b), Some(t)) = (self.buffers.get(k), self.types.get(k)) {
            let p = b.buffers[half & 1] as *mut u8;
            let bytes = unsafe { std::slice::from_raw_parts_mut(p, self.frames * t.bytes()) };
            samples::from_f32(src, stride, offset, *t, bytes);
        }
    }

    /// Silence buffer `k`, half `half`.
    pub fn silence(&self, k: usize, half: usize) {
        if let (Some(b), Some(t)) = (self.buffers.get(k), self.types.get(k)) {
            unsafe { std::ptr::write_bytes(b.buffers[half & 1] as *mut u8, 0, self.frames * t.bytes()) };
        }
    }

    /// Tell the driver the outputs are written (lower latency on drivers
    /// that support it).
    pub fn output_ready(&self) {
        unsafe { (self.vt().output_ready)(self.ptr) };
    }

    fn dispose(&mut self) {
        self.stop();
        if !self.buffers.is_empty() {
            unsafe { (self.vt().dispose_buffers)(self.ptr) };
            self.buffers.clear();
            self.types.clear();
        }
        if let Some(s) = self.signal.take() {
            let me = &*s as *const Signal as *mut Signal;
            let _ = SIGNAL.compare_exchange(me, std::ptr::null_mut(), Ordering::AcqRel, Ordering::Acquire);
            #[cfg(windows)]
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(s.event);
            }
        }
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.dispose();
        unsafe { ((*(*self.ptr).vtbl).release)(self.ptr) };
    }
}

// ---------------- Installed drivers ----------------

/// An installed driver: its name and COM class id.
#[derive(Debug, Clone, PartialEq)]
pub struct DriverEntry {
    pub name: String,
    pub clsid: String,
}

/// The ASIO drivers registered on this PC (HKLM\SOFTWARE\ASIO), plus the
/// built-in test driver when `with_test` is set.
#[cfg(windows)]
pub fn list_drivers(with_test: bool) -> Vec<DriverEntry> {
    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::System::Registry::{RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ};
    let mut out = Vec::new();
    if with_test {
        out.push(DriverEntry { name: mock::NAME.into(), clsid: mock::CLSID.into() });
    }
    // Tests: the test driver only (the installed ones aren't looked at).
    if std::env::var("TIDEPOOL_TEST_ASIO").as_deref() == Ok("only") {
        return out;
    }
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, &HSTRING::from("SOFTWARE\\ASIO"), None, KEY_READ, &mut key).is_err() {
            return out;
        }
        for i in 0.. {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(key, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None).is_err() {
                break;
            }
            let sub = String::from_utf16_lossy(&name[..len as usize]);
            let mut buf = [0u16; 64];
            let mut size = (buf.len() * 2) as u32;
            let ok = RegGetValueW(key, &HSTRING::from(sub.as_str()), &HSTRING::from("CLSID"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut c_void), Some(&mut size)).is_ok();
            if ok {
                let n = (size as usize / 2).saturating_sub(1).min(buf.len());
                out.push(DriverEntry { name: sub, clsid: String::from_utf16_lossy(&buf[..n]) });
            }
        }
        let _ = RegCloseKey(key);
    }
    out
}

/// Load and initialise a driver by its entry. COM must be initialised on
/// this thread (apartment-threaded, as ASIO drivers expect).
#[cfg(windows)]
pub fn load(entry: &DriverEntry) -> Result<Driver, String> {
    use windows::core::{GUID, HSTRING};
    use windows::Win32::System::Com::{CLSIDFromString, CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::WindowsAndMessaging::GetDesktopWindow;
    unsafe {
        let hwnd = GetDesktopWindow().0;
        if entry.clsid == mock::CLSID {
            return Driver::from_raw(mock::create(), hwnd);
        }
        let clsid: GUID = CLSIDFromString(&HSTRING::from(entry.clsid.as_str())).map_err(|e| format!("bad driver id: {e}"))?;
        // ASIO drivers are created with their class id as the interface id.
        let unk: windows::core::IUnknown = CoCreateInstance(&clsid, None, CLSCTX_INPROC_SERVER).map_err(|e| format!("couldn't load the driver: {e}"))?;
        let mut ptr: *mut c_void = std::ptr::null_mut();
        let r = windows::core::Interface::query(&unk, &clsid, &mut ptr);
        if r.is_err() || ptr.is_null() {
            return Err("the driver didn't answer as an ASIO driver".into());
        }
        Driver::from_raw(ptr as *mut IAsio, hwnd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_test_driver_runs_and_passes_audio() {
        let mut d = unsafe { Driver::from_raw(mock::create(), std::ptr::null_mut()) }.unwrap();
        assert_eq!(d.name(), mock::NAME);
        assert_eq!(d.channels(), (2, 2));
        assert_eq!(d.buffer_sizes().2, mock::FRAMES);
        assert_eq!(d.sample_rate(), 48_000.0);
        assert!(d.can_sample_rate(48_000.0) && !d.can_sample_rate(12_345.0));
        assert_eq!(d.channel_info(1, true).name, "In 2");
        assert_eq!(d.channel_info(0, false).sample_type, Some(SampleType::Int32Lsb));
        d.create_buffers(&[0, 1], &[0, 1], mock::FRAMES).unwrap();
        // A second driver can't run beside it.
        let mut other = unsafe { Driver::from_raw(mock::create(), std::ptr::null_mut()) }.unwrap();
        assert!(other.create_buffers(&[0], &[0], mock::FRAMES).is_err());
        drop(other);
        d.start().unwrap();
        // Copy the inputs to the outputs for 40 switches.
        let n = mock::FRAMES;
        let mut buf = vec![0.0f32; 2 * n];
        let mut seen = 0;
        while seen < 40 {
            let Some(half) = d.wait(1000) else { panic!("no buffer switch") };
            d.read(0, half, &mut buf, 2, 0);
            d.read(1, half, &mut buf, 2, 1);
            d.write(2, half, &buf, 2, 0);
            d.write(3, half, &buf, 2, 1);
            d.output_ready();
            seen += 1;
        }
        d.stop();
        // The test driver checks what it played: its own input, one
        // buffer later, through 32-bit samples.
        let (played, errors) = mock::results();
        assert!(played >= 30, "{played} buffers played");
        assert_eq!(errors, 0, "outputs matched the inputs");
        assert!(d.switches() >= 40);
    }
}
