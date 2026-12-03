//! "Tidepool Test Gain": a minimal VST3 plugin for testing Tidepool's
//! plugin host. Adapted from the gain example of the `vst3` crate
//! (coupler-rs/vst3-rs, MIT OR Apache-2.0).
//!
//! Parameters (normalized 0..1):
//! - 0 Gain: linear gain = 2 × value (0.5 is unity).
//! - 1 Latency: value × 4800 samples of real delay, reported to the host.
//! - 2 Crash: at 0.5 or more, `process` aborts the process (crash-isolation tests).
//! - 3 Hang: at 0.5 or more, `process` sleeps 3 s per call (time-out tests).
//!
//! State (component and controller): gain and latency, as two f64.

#![allow(non_upper_case_globals)]
#![allow(non_camel_case_types)]
#![allow(non_snake_case)]

use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void, CString};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::{ptr, slice};

use vst3::{uid, Class, ComPtr, ComRef, ComWrapper, Steinberg::Vst::*, Steinberg::*};

pub const PLUGIN_NAME: &str = "Tidepool Test Gain";
pub const VENDOR: &str = "Tidepool";
const MAX_LATENCY: usize = 4800;

pub const PARAM_GAIN: u32 = 0;
pub const PARAM_LATENCY: u32 = 1;
pub const PARAM_CRASH: u32 = 2;
pub const PARAM_HANG: u32 = 3;
const PARAM_NAMES: [&str; 4] = ["Gain", "Latency", "Crash", "Hang"];
const PARAM_DEFAULTS: [f64; 4] = [0.5, 0.0, 0.0, 0.0];

/// The processor's class id, as the host reads it (hex).
pub const PROCESSOR_CID: TUID = uid(0x7A1D_0E35, 0x4C2B_4F11, 0x9B6E_2D3A, 0x5F40_C871);
const CONTROLLER_CID: TUID = uid(0x3E95_B7C2, 0x1A6D_4E08, 0xA2F4_8C19, 0x6B07_D3E5);

fn copy_cstring(src: &str, dst: &mut [c_char]) {
    let c = CString::new(src).unwrap_or_default();
    for (s, d) in c.as_bytes_with_nul().iter().zip(dst.iter_mut()) {
        *d = *s as c_char;
    }
    if c.as_bytes_with_nul().len() > dst.len() {
        if let Some(last) = dst.last_mut() {
            *last = 0;
        }
    }
}

fn copy_wstring(src: &str, dst: &mut [TChar]) {
    let mut len = 0;
    for (s, d) in src.encode_utf16().zip(dst.iter_mut()) {
        *d = s as TChar;
        len += 1;
    }
    if len < dst.len() {
        dst[len] = 0;
    } else if let Some(last) = dst.last_mut() {
        *last = 0;
    }
}

fn latency_samples(norm: f64) -> usize {
    ((norm.clamp(0.0, 1.0) * MAX_LATENCY as f64).round() as usize).min(MAX_LATENCY)
}

unsafe fn write_state(stream: *mut IBStream, values: [f64; 2]) -> tresult {
    let Some(s) = ComRef::from_raw(stream) else { return kInvalidArgument };
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&values[0].to_le_bytes());
    bytes[8..].copy_from_slice(&values[1].to_le_bytes());
    let mut written = 0;
    s.write(bytes.as_mut_ptr() as *mut c_void, 16, &mut written);
    if written == 16 {
        kResultOk
    } else {
        kResultFalse
    }
}

unsafe fn read_state(stream: *mut IBStream) -> Option<[f64; 2]> {
    let s = ComRef::from_raw(stream)?;
    let mut bytes = [0u8; 16];
    let mut read = 0;
    s.read(bytes.as_mut_ptr() as *mut c_void, 16, &mut read);
    (read == 16).then(|| [f64::from_le_bytes(bytes[..8].try_into().unwrap()), f64::from_le_bytes(bytes[8..].try_into().unwrap())])
}

struct Processor {
    params: [AtomicU64; 4],
    /// Delay lines (one per channel) and the write position.
    delay: Mutex<([Vec<f32>; 2], usize)>,
}

impl Class for Processor {
    type Interfaces = (IComponent, IAudioProcessor, IProcessContextRequirements);
}

impl Processor {
    fn new() -> Self {
        Processor {
            params: PARAM_DEFAULTS.map(|d| AtomicU64::new(d.to_bits())),
            delay: Mutex::new(([vec![0.0; MAX_LATENCY + 1], vec![0.0; MAX_LATENCY + 1]], 0)),
        }
    }

    fn param(&self, id: u32) -> f64 {
        f64::from_bits(self.params[id as usize].load(Ordering::Relaxed))
    }
}

impl IPluginBaseTrait for Processor {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for Processor {
    unsafe fn getControllerClassId(&self, class_id: *mut TUID) -> tresult {
        *class_id = CONTROLLER_CID;
        kResultOk
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, media_type: MediaType, _dir: BusDirection) -> i32 {
        (media_type as MediaTypes == MediaTypes_::kAudio) as i32
    }
    unsafe fn getBusInfo(&self, media_type: MediaType, dir: BusDirection, index: i32, bus: *mut BusInfo) -> tresult {
        if media_type as MediaTypes != MediaTypes_::kAudio || index != 0 {
            return kInvalidArgument;
        }
        let bus = &mut *bus;
        bus.mediaType = MediaTypes_::kAudio as MediaType;
        bus.direction = dir;
        bus.channelCount = 2;
        copy_wstring(if dir as BusDirections == BusDirections_::kInput { "Input" } else { "Output" }, &mut bus.name);
        bus.busType = BusTypes_::kMain as BusType;
        bus.flags = BusInfo_::BusFlags_::kDefaultActive as u32;
        kResultOk
    }
    unsafe fn getRoutingInfo(&self, _i: *mut RoutingInfo, _o: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn activateBus(&self, _t: MediaType, _d: BusDirection, _i: i32, _s: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, _state: TBool) -> tresult {
        if let Ok(mut d) = self.delay.lock() {
            d.0[0].fill(0.0);
            d.0[1].fill(0.0);
            d.1 = 0;
        }
        kResultOk
    }
    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        match read_state(state) {
            Some([g, l]) => {
                self.params[0].store(g.to_bits(), Ordering::Relaxed);
                self.params[1].store(l.to_bits(), Ordering::Relaxed);
                kResultOk
            }
            None => kResultFalse,
        }
    }
    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        write_state(state, [self.param(PARAM_GAIN), self.param(PARAM_LATENCY)])
    }
}

impl IAudioProcessorTrait for Processor {
    unsafe fn setBusArrangements(&self, inputs: *mut SpeakerArrangement, num_ins: i32, outputs: *mut SpeakerArrangement, num_outs: i32) -> tresult {
        if num_ins == 1 && num_outs == 1 && *inputs == SpeakerArr::kStereo && *outputs == SpeakerArr::kStereo {
            kResultTrue
        } else {
            kResultFalse
        }
    }
    unsafe fn getBusArrangement(&self, _dir: BusDirection, index: i32, arr: *mut SpeakerArrangement) -> tresult {
        if index != 0 {
            return kInvalidArgument;
        }
        *arr = SpeakerArr::kStereo;
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size as SymbolicSampleSizes == SymbolicSampleSizes_::kSample32 {
            kResultOk
        } else {
            kNotImplemented
        }
    }
    unsafe fn getLatencySamples(&self) -> u32 {
        latency_samples(self.param(PARAM_LATENCY)) as u32
    }
    unsafe fn setupProcessing(&self, _setup: *mut ProcessSetup) -> tresult {
        kResultOk
    }
    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let data = &*data;
        if let Some(changes) = ComRef::from_raw(data.inputParameterChanges) {
            for i in 0..changes.getParameterCount() {
                let Some(queue) = ComRef::from_raw(changes.getParameterData(i)) else { continue };
                let id = queue.getParameterId();
                let n = queue.getPointCount();
                let (mut offset, mut value) = (0, 0.0);
                if (id as usize) < 4 && n > 0 && queue.getPoint(n - 1, &mut offset, &mut value) == kResultTrue {
                    self.params[id as usize].store(value.to_bits(), Ordering::Relaxed);
                }
            }
        }
        if self.param(PARAM_CRASH) >= 0.5 {
            std::process::abort();
        }
        if self.param(PARAM_HANG) >= 0.5 {
            std::thread::sleep(std::time::Duration::from_secs(3));
        }
        let n = data.numSamples as usize;
        if data.numInputs != 1 || data.numOutputs != 1 || n == 0 {
            return kResultOk;
        }
        let ins = slice::from_raw_parts(data.inputs, 1);
        let outs = slice::from_raw_parts(data.outputs, 1);
        if ins[0].numChannels != 2 || outs[0].numChannels != 2 {
            return kResultOk;
        }
        let ic = slice::from_raw_parts(ins[0].__field0.channelBuffers32, 2);
        let oc = slice::from_raw_parts(outs[0].__field0.channelBuffers32, 2);
        let gain = (2.0 * self.param(PARAM_GAIN)) as f32;
        let lat = latency_samples(self.param(PARAM_LATENCY));
        let Ok(mut guard) = self.delay.lock() else { return kResultOk };
        let (lines, pos) = &mut *guard;
        let cap = MAX_LATENCY + 1;
        let start = *pos;
        for ch in 0..2 {
            let input = slice::from_raw_parts(ic[ch], n);
            let output = slice::from_raw_parts_mut(oc[ch], n);
            let line = &mut lines[ch];
            let mut p = start;
            for i in 0..n {
                line[p] = input[i];
                output[i] = gain * line[(p + cap - lat) % cap];
                p = (p + 1) % cap;
            }
        }
        *pos = (start + n) % cap;
        kResultOk
    }
    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}

impl IProcessContextRequirementsTrait for Processor {
    unsafe fn getProcessContextRequirements(&self) -> u32 {
        0
    }
}

struct Controller {
    params: [Cell<f64>; 4],
    handler: RefCell<Option<ComPtr<IComponentHandler>>>,
}

impl Class for Controller {
    type Interfaces = (IEditController,);
}

impl Controller {
    fn new() -> Self {
        Controller { params: PARAM_DEFAULTS.map(Cell::new), handler: RefCell::new(None) }
    }
}

impl IPluginBaseTrait for Controller {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        *self.handler.borrow_mut() = None;
        kResultOk
    }
}

impl IEditControllerTrait for Controller {
    unsafe fn setComponentState(&self, state: *mut IBStream) -> tresult {
        match read_state(state) {
            Some([g, l]) => {
                self.params[0].set(g);
                self.params[1].set(l);
                kResultOk
            }
            None => kResultFalse,
        }
    }
    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getParameterCount(&self) -> i32 {
        4
    }
    unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
        let Some(name) = PARAM_NAMES.get(index as usize) else { return kInvalidArgument };
        let info = &mut *info;
        info.id = index as u32;
        copy_wstring(name, &mut info.title);
        copy_wstring(name, &mut info.shortTitle);
        copy_wstring(if index == 0 { "x" } else { "" }, &mut info.units);
        info.stepCount = if index >= 2 { 1 } else { 0 };
        info.defaultNormalizedValue = PARAM_DEFAULTS[index as usize];
        info.unitId = 0;
        info.flags = ParameterInfo_::ParameterFlags_::kCanAutomate as i32;
        kResultOk
    }
    unsafe fn getParamStringByValue(&self, id: u32, value: f64, string: *mut String128) -> tresult {
        let text = match id {
            PARAM_GAIN => format!("{:.2}", 2.0 * value),
            PARAM_LATENCY => format!("{} samples", latency_samples(value)),
            PARAM_CRASH | PARAM_HANG => (if value >= 0.5 { "On" } else { "Off" }).to_string(),
            _ => return kInvalidArgument,
        };
        copy_wstring(&text, &mut *string);
        kResultOk
    }
    unsafe fn getParamValueByString(&self, _id: u32, _string: *mut TChar, _value: *mut f64) -> tresult {
        kNotImplemented
    }
    unsafe fn normalizedParamToPlain(&self, _id: u32, value: f64) -> f64 {
        value
    }
    unsafe fn plainParamToNormalized(&self, _id: u32, value: f64) -> f64 {
        value
    }
    unsafe fn getParamNormalized(&self, id: u32) -> f64 {
        self.params.get(id as usize).map_or(0.0, Cell::get)
    }
    unsafe fn setParamNormalized(&self, id: u32, value: f64) -> tresult {
        let Some(p) = self.params.get(id as usize) else { return kInvalidArgument };
        let old = p.replace(value);
        if id == PARAM_LATENCY && latency_samples(old) != latency_samples(value) {
            if let Some(h) = self.handler.borrow().as_ref() {
                h.restartComponent(RestartFlags_::kLatencyChanged as i32);
            }
        }
        kResultOk
    }
    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        *self.handler.borrow_mut() = ComRef::from_raw(handler).map(|h| h.to_com_ptr());
        kResultOk
    }
    unsafe fn createView(&self, name: *const c_char) -> *mut IPlugView {
        let editor = !name.is_null() && std::ffi::CStr::from_ptr(name).to_bytes() == b"editor";
        if !editor {
            return ptr::null_mut();
        }
        ComWrapper::new(View::default()).to_com_ptr::<IPlugView>().map_or(ptr::null_mut(), ComPtr::into_raw)
    }
}

struct Factory;

impl Class for Factory {
    type Interfaces = (IPluginFactory,);
}

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        let info = &mut *info;
        copy_cstring(VENDOR, &mut info.vendor);
        copy_cstring("", &mut info.url);
        copy_cstring("", &mut info.email);
        info.flags = PFactoryInfo_::FactoryFlags_::kUnicode as int32;
        kResultOk
    }
    unsafe fn countClasses(&self) -> i32 {
        2
    }
    unsafe fn getClassInfo(&self, index: i32, info: *mut PClassInfo) -> tresult {
        let info = &mut *info;
        let (cid, category) = match index {
            0 => (PROCESSOR_CID, "Audio Module Class"),
            1 => (CONTROLLER_CID, "Component Controller Class"),
            _ => return kInvalidArgument,
        };
        info.cid = cid;
        info.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as int32;
        copy_cstring(category, &mut info.category);
        copy_cstring(PLUGIN_NAME, &mut info.name);
        kResultOk
    }
    unsafe fn createInstance(&self, cid: FIDString, iid: FIDString, obj: *mut *mut c_void) -> tresult {
        let instance = match *(cid as *const TUID) {
            PROCESSOR_CID => ComWrapper::new(Processor::new()).to_com_ptr::<FUnknown>(),
            CONTROLLER_CID => ComWrapper::new(Controller::new()).to_com_ptr::<FUnknown>(),
            _ => None,
        };
        match instance {
            Some(instance) => {
                let p = instance.as_ptr();
                ((*(*p).vtbl).queryInterface)(p, iid as *mut TUID, obj)
            }
            None => kInvalidArgument,
        }
    }
}

/// The plugin factory (what `GetPluginFactory` returns), for hosts that
/// link this crate directly.
pub fn factory() -> *mut IPluginFactory {
    ComWrapper::new(Factory).to_com_ptr::<IPluginFactory>().map_or(ptr::null_mut(), ComPtr::into_raw)
}

#[cfg(target_os = "windows")]
#[no_mangle]
extern "system" fn InitDll() -> bool {
    true
}

#[cfg(target_os = "windows")]
#[no_mangle]
extern "system" fn ExitDll() -> bool {
    true
}

#[no_mangle]
extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    factory()
}

/// The plugin's window: a plain 320 × 180 panel with its name.
pub const VIEW_SIZE: (i32, i32) = (320, 180);

#[derive(Default)]
struct View {
    hwnd: Cell<isize>,
    frame: RefCell<Option<ComPtr<IPlugFrame>>>,
}

impl Class for View {
    type Interfaces = (IPlugView,);
}

impl IPlugViewTrait for View {
    unsafe fn isPlatformTypeSupported(&self, kind: FIDString) -> tresult {
        if !kind.is_null() && std::ffi::CStr::from_ptr(kind).to_bytes() == b"HWND" {
            kResultTrue
        } else {
            kResultFalse
        }
    }
    unsafe fn attached(&self, parent: *mut c_void, _kind: FIDString) -> tresult {
        #[cfg(windows)]
        {
            use windows::core::w;
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WINDOW_EX_STYLE, WS_CHILD, WS_VISIBLE};
            match CreateWindowExW(WINDOW_EX_STYLE::default(), w!("STATIC"), w!("Tidepool Test Gain"), WS_CHILD | WS_VISIBLE, 0, 0, VIEW_SIZE.0, VIEW_SIZE.1, Some(HWND(parent)), None, None, None) {
                Ok(h) => {
                    self.hwnd.set(h.0 as isize);
                    kResultOk
                }
                Err(_) => kResultFalse,
            }
        }
        #[cfg(not(windows))]
        {
            let _ = parent;
            kResultFalse
        }
    }
    unsafe fn removed(&self) -> tresult {
        #[cfg(windows)]
        {
            let h = self.hwnd.replace(0);
            if h != 0 {
                let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(windows::Win32::Foundation::HWND(h as *mut c_void));
            }
        }
        kResultOk
    }
    unsafe fn onWheel(&self, _distance: f32) -> tresult {
        kResultFalse
    }
    unsafe fn onKeyDown(&self, _key: char16, _code: int16, _mods: int16) -> tresult {
        kResultFalse
    }
    unsafe fn onKeyUp(&self, _key: char16, _code: int16, _mods: int16) -> tresult {
        kResultFalse
    }
    unsafe fn getSize(&self, size: *mut ViewRect) -> tresult {
        if size.is_null() {
            return kInvalidArgument;
        }
        *size = ViewRect { left: 0, top: 0, right: VIEW_SIZE.0, bottom: VIEW_SIZE.1 };
        kResultOk
    }
    unsafe fn onSize(&self, _size: *mut ViewRect) -> tresult {
        kResultOk
    }
    unsafe fn onFocus(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setFrame(&self, frame: *mut IPlugFrame) -> tresult {
        *self.frame.borrow_mut() = ComRef::from_raw(frame).map(|f| f.to_com_ptr());
        kResultOk
    }
    unsafe fn canResize(&self) -> tresult {
        kResultFalse
    }
    unsafe fn checkSizeConstraint(&self, _rect: *mut ViewRect) -> tresult {
        kResultOk
    }
}
