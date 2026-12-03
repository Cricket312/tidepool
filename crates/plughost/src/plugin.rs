//! Loading a VST3 module, listing its effects, and running one.

#![allow(non_snake_case)]

use std::ffi::c_void;
use std::path::Path;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use tidepool_plugipc::{b64, ParamInfo, PluginClass, PluginState};
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{ComPtr, ComWrapper, Interface};

use crate::com::{from_cstring, from_wstring, hex_tuid, tuid_hex, Handler, HandlerEvent, HostApp, MemoryStream};

/// The linked-in test plugin's path.
pub const BUILTIN_TEST: &str = "builtin:test-gain";

/// Most parameters reported (the rest are reachable in the plugin's window).
pub const MAX_PARAMS: usize = 128;

pub struct Module {
    pub factory: ComPtr<IPluginFactory>,
    #[cfg(windows)]
    _lib: Option<windows::Win32::Foundation::HMODULE>,
}

/// A .vst3 path to its DLL: a bundle folder holds it in
/// Contents\x86_64-win\; an older plugin is the DLL itself.
pub fn dll_path(path: &str) -> String {
    let p = Path::new(path);
    if p.is_dir() {
        let name = p.file_name().map(|n| n.to_os_string()).unwrap_or_default();
        p.join("Contents").join("x86_64-win").join(name).display().to_string()
    } else {
        path.to_string()
    }
}

impl Module {
    pub fn load(path: &str) -> Result<Module, String> {
        if path == BUILTIN_TEST {
            let f = tidepool_vst3_test::factory();
            let factory = unsafe { ComPtr::from_raw(f) }.ok_or("no factory")?;
            return Ok(Module {
                factory,
                #[cfg(windows)]
                _lib: None,
            });
        }
        #[cfg(windows)]
        unsafe {
            use windows::core::{s, HSTRING};
            use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
            let dll = dll_path(path);
            let lib = LoadLibraryW(&HSTRING::from(dll.as_str())).map_err(|e| format!("couldn't load {dll}: {e}"))?;
            if let Some(init) = GetProcAddress(lib, s!("InitDll")) {
                let init: extern "system" fn() -> bool = std::mem::transmute(init);
                init();
            }
            let get = GetProcAddress(lib, s!("GetPluginFactory")).ok_or("not a VST3 plugin (no GetPluginFactory)")?;
            let get: extern "system" fn() -> *mut IPluginFactory = std::mem::transmute(get);
            let factory = ComPtr::from_raw(get()).ok_or("the plugin returned no factory")?;
            Ok(Module { factory, _lib: Some(lib) })
        }
        #[cfg(not(windows))]
        Err("VST3 hosting is Windows-only here".into())
    }

    /// The audio effects in the module.
    pub fn classes(&self) -> Vec<PluginClass> {
        let mut out = Vec::new();
        unsafe {
            let mut finfo: PFactoryInfo = std::mem::zeroed();
            let vendor = if self.factory.getFactoryInfo(&mut finfo) == kResultOk { from_cstring(&finfo.vendor) } else { String::new() };
            let f2 = self.factory.cast::<IPluginFactory2>();
            for i in 0..self.factory.countClasses() {
                let mut info: PClassInfo = std::mem::zeroed();
                if self.factory.getClassInfo(i, &mut info) != kResultOk || from_cstring(&info.category) != "Audio Module Class" {
                    continue;
                }
                let mut c = PluginClass { class_id: tuid_hex(&info.cid), name: from_cstring(&info.name), vendor: vendor.clone(), version: String::new(), category: String::new() };
                if let Some(f2) = f2.as_ref() {
                    let mut i2: PClassInfo2 = std::mem::zeroed();
                    if f2.getClassInfo2(i, &mut i2) == kResultOk {
                        c.category = from_cstring(&i2.subCategories);
                        c.version = from_cstring(&i2.version);
                        let v = from_cstring(&i2.vendor);
                        if !v.is_empty() {
                            c.vendor = v;
                        }
                    }
                }
                out.push(c);
            }
        }
        out
    }

    unsafe fn create<I: Interface>(&self, cid: &TUID) -> Option<ComPtr<I>> {
        let mut obj: *mut c_void = std::ptr::null_mut();
        let r = self.factory.createInstance(cid.as_ptr(), I::IID.as_ptr() as FIDString, &mut obj);
        if r == kResultOk {
            ComPtr::from_raw(obj as *mut I)
        } else {
            None
        }
    }
}

/// The audio side of a plugin: moved to the host's audio thread.
pub struct Audio {
    processor: ComPtr<IAudioProcessor>,
    sample_rate: f64,
    bufs: [Vec<f32>; 4],
    pos: i64,
}

// The processor is only called from the audio thread once processing has
// started (the VST3 threading model).
unsafe impl Send for Audio {}

impl Audio {
    /// Process `n` frames of interleaved stereo `input` into `output`.
    pub fn process(&mut self, input: &[f32], output: &mut [f32], n: usize, edits: &[(u32, f64)]) {
        let n = n.min(self.bufs[0].len());
        for i in 0..n {
            self.bufs[0][i] = input[2 * i];
            self.bufs[1][i] = input[2 * i + 1];
        }
        let [l_in, r_in, l_out, r_out] = &mut self.bufs;
        let mut in_ptrs = [l_in.as_mut_ptr(), r_in.as_mut_ptr()];
        let mut out_ptrs = [l_out.as_mut_ptr(), r_out.as_mut_ptr()];
        let mut in_bus = AudioBusBuffers { numChannels: 2, silenceFlags: 0, __field0: AudioBusBuffers__type0 { channelBuffers32: in_ptrs.as_mut_ptr() } };
        let mut out_bus = AudioBusBuffers { numChannels: 2, silenceFlags: 0, __field0: AudioBusBuffers__type0 { channelBuffers32: out_ptrs.as_mut_ptr() } };
        let changes = (!edits.is_empty()).then(|| crate::com::ParamChanges::new(edits));
        let changes_ptr = changes.as_ref().and_then(|c| c.to_com_ptr::<IParameterChanges>());
        unsafe {
            let mut ctx: ProcessContext = std::mem::zeroed();
            ctx.state = ProcessContext_::StatesAndFlags_::kPlaying as u32;
            ctx.sampleRate = self.sample_rate;
            ctx.projectTimeSamples = self.pos;
            ctx.continousTimeSamples = self.pos;
            ctx.tempo = 120.0;
            ctx.timeSigNumerator = 4;
            ctx.timeSigDenominator = 4;
            let mut data = ProcessData {
                processMode: ProcessModes_::kRealtime as int32,
                symbolicSampleSize: SymbolicSampleSizes_::kSample32 as int32,
                numSamples: n as int32,
                numInputs: 1,
                numOutputs: 1,
                inputs: &mut in_bus,
                outputs: &mut out_bus,
                inputParameterChanges: changes_ptr.as_ref().map_or(std::ptr::null_mut(), |c| c.as_ptr()),
                outputParameterChanges: std::ptr::null_mut(),
                inputEvents: std::ptr::null_mut(),
                outputEvents: std::ptr::null_mut(),
                processContext: &mut ctx,
            };
            self.processor.process(&mut data);
        }
        self.pos += n as i64;
        for i in 0..n {
            output[2 * i] = self.bufs[2][i];
            output[2 * i + 1] = self.bufs[3][i];
        }
    }

    pub fn latency(&self) -> u32 {
        unsafe { self.processor.getLatencySamples() }
    }
}

pub struct Plugin {
    component: ComPtr<IComponent>,
    pub controller: Option<ComPtr<IEditController>>,
    processor: ComPtr<IAudioProcessor>,
    _host: ComWrapper<HostApp>,
    _handler: ComWrapper<Handler>,
    pub name: String,
    pub vendor: String,
}

fn stream_ptr(s: &ComWrapper<MemoryStream>) -> *mut IBStream {
    s.to_com_ptr::<IBStream>().map_or(std::ptr::null_mut(), |p| p.as_ptr())
}

impl Plugin {
    /// Create, connect, restore and start an effect.
    #[allow(clippy::too_many_arguments)]
    pub fn open(module: &Module, class_id: &str, sample_rate: u32, max_block: u32, state: Option<&PluginState>, edits: Arc<Mutex<Vec<(u32, f64)>>>, events: Sender<HandlerEvent>) -> Result<(Plugin, Audio), String> {
        let cid = hex_tuid(class_id).ok_or("bad class id")?;
        let class = module.classes().into_iter().find(|c| c.class_id == class_id).ok_or("that effect isn't in this plugin file")?;
        unsafe {
            let host = ComWrapper::new(HostApp);
            let host_ptr = host.to_com_ptr::<FUnknown>().ok_or("host")?.as_ptr();
            let component: ComPtr<IComponent> = module.create(&cid).ok_or("the plugin couldn't create its effect")?;
            if component.initialize(host_ptr) != kResultOk {
                return Err("the effect didn't initialise".into());
            }
            // The controller: the component itself, or a class of its own.
            let controller: Option<ComPtr<IEditController>> = component.cast::<IEditController>().or_else(|| {
                let mut ccid: TUID = [0; 16];
                (component.getControllerClassId(&mut ccid) == kResultOk).then_some(())?;
                let c: ComPtr<IEditController> = module.create(&ccid)?;
                (c.initialize(host_ptr) == kResultOk).then_some(c)
            });
            if let Some(ctrl) = controller.as_ref() {
                if let (Some(a), Some(b)) = (component.cast::<IConnectionPoint>(), ctrl.cast::<IConnectionPoint>()) {
                    a.connect(b.as_ptr());
                    b.connect(a.as_ptr());
                }
            }
            let handler = ComWrapper::new(Handler { edits, events });
            if let (Some(ctrl), Some(h)) = (controller.as_ref(), handler.to_com_ptr::<IComponentHandler>()) {
                ctrl.setComponentHandler(h.as_ptr());
            }
            // State: restore it, or bring the controller in line with the
            // processor's defaults.
            match state {
                Some(st) => {
                    let comp = b64::decode(&st.component).unwrap_or_default();
                    let s = MemoryStream::new(comp.clone());
                    component.setState(stream_ptr(&s));
                    if let Some(ctrl) = controller.as_ref() {
                        let s2 = MemoryStream::new(comp);
                        ctrl.setComponentState(stream_ptr(&s2));
                        let c = b64::decode(&st.controller).unwrap_or_default();
                        if !c.is_empty() {
                            let s3 = MemoryStream::new(c);
                            ctrl.setState(stream_ptr(&s3));
                        }
                    }
                }
                None => {
                    if let Some(ctrl) = controller.as_ref() {
                        let s = MemoryStream::new(Vec::new());
                        if component.getState(stream_ptr(&s)) == kResultOk {
                            let s2 = MemoryStream::new(s.bytes());
                            ctrl.setComponentState(stream_ptr(&s2));
                        }
                    }
                }
            }
            let processor: ComPtr<IAudioProcessor> = component.cast::<IAudioProcessor>().ok_or("not an audio effect")?;
            let mut ins = SpeakerArr::kStereo;
            let mut outs = SpeakerArr::kStereo;
            processor.setBusArrangements(&mut ins, 1, &mut outs, 1);
            let audio = MediaTypes_::kAudio as MediaType;
            component.activateBus(audio, BusDirections_::kInput as BusDirection, 0, 1);
            component.activateBus(audio, BusDirections_::kOutput as BusDirection, 0, 1);
            let mut setup = ProcessSetup {
                processMode: ProcessModes_::kRealtime as int32,
                symbolicSampleSize: SymbolicSampleSizes_::kSample32 as int32,
                maxSamplesPerBlock: max_block as int32,
                sampleRate: sample_rate as f64,
            };
            if processor.setupProcessing(&mut setup) != kResultOk {
                return Err(format!("the effect can't run at {} Hz", sample_rate));
            }
            component.setActive(1);
            processor.setProcessing(1);
            let audio_side = Audio {
                processor: processor.clone(),
                sample_rate: sample_rate as f64,
                bufs: std::array::from_fn(|_| vec![0.0; max_block as usize]),
                pos: 0,
            };
            Ok((Plugin { component, controller, processor, _host: host, _handler: handler, name: class.name, vendor: class.vendor }, audio_side))
        }
    }

    pub fn latency(&self) -> u32 {
        unsafe { self.processor.getLatencySamples() }
    }

    /// The parameters a user can set (not hidden, read-only, program or
    /// bypass switches), at most `MAX_PARAMS`.
    pub fn params(&self) -> Vec<ParamInfo> {
        use ParameterInfo_::ParameterFlags_::*;
        let Some(ctrl) = self.controller.as_ref() else { return Vec::new() };
        let skip = (kIsReadOnly | kIsHidden | kIsProgramChange | kIsBypass) as i32;
        let mut out = Vec::new();
        unsafe {
            for i in 0..ctrl.getParameterCount() {
                let mut info: ParameterInfo = std::mem::zeroed();
                if ctrl.getParameterInfo(i, &mut info) == kResultOk && info.flags & skip == 0 {
                    let value = ctrl.getParamNormalized(info.id);
                    out.push(ParamInfo {
                        id: info.id,
                        title: from_wstring(&info.title),
                        units: from_wstring(&info.units),
                        steps: info.stepCount,
                        default: info.defaultNormalizedValue,
                        value,
                        text: self.param_text(info.id, value),
                    });
                    if out.len() == MAX_PARAMS {
                        break;
                    }
                }
            }
        }
        out
    }

    /// The plugin's display of `value` for parameter `id`.
    pub fn param_text(&self, id: u32, value: f64) -> String {
        let Some(ctrl) = self.controller.as_ref() else { return String::new() };
        unsafe {
            let mut s: String128 = [0; 128];
            if ctrl.getParamStringByValue(id, value, &mut s) == kResultOk {
                from_wstring(&s)
            } else {
                String::new()
            }
        }
    }

    pub fn param_value(&self, id: u32) -> f64 {
        self.controller.as_ref().map_or(0.0, |c| unsafe { c.getParamNormalized(id) })
    }

    pub fn set_param(&self, id: u32, value: f64) {
        if let Some(ctrl) = self.controller.as_ref() {
            unsafe {
                ctrl.setParamNormalized(id, value.clamp(0.0, 1.0));
            }
        }
    }

    pub fn has_editor(&self) -> bool {
        let Some(ctrl) = self.controller.as_ref() else { return false };
        unsafe {
            let v = ctrl.createView(c"editor".as_ptr());
            let view = ComPtr::<IPlugView>::from_raw(v);
            view.is_some()
        }
    }

    pub fn state(&self) -> PluginState {
        unsafe {
            let s = MemoryStream::new(Vec::new());
            self.component.getState(stream_ptr(&s));
            let c = MemoryStream::new(Vec::new());
            if let Some(ctrl) = self.controller.as_ref() {
                ctrl.getState(stream_ptr(&c));
            }
            PluginState { component: b64::encode(&s.bytes()), controller: b64::encode(&c.bytes()) }
        }
    }

    /// Stop processing (before the audio side goes away).
    pub fn stop(&self) {
        unsafe {
            self.processor.setProcessing(0);
            self.component.setActive(0);
        }
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        unsafe {
            if let Some(ctrl) = self.controller.take() {
                if let (Some(a), Some(b)) = (self.component.cast::<IConnectionPoint>(), ctrl.cast::<IConnectionPoint>()) {
                    a.disconnect(b.as_ptr());
                    b.disconnect(a.as_ptr());
                }
                ctrl.setComponentHandler(std::ptr::null_mut());
                // A separate controller is terminated on its own.
                if self.component.cast::<IEditController>().is_none() {
                    ctrl.terminate();
                }
            }
            self.component.terminate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_test_plugin_processes_and_keeps_state() {
        let m = Module::load(BUILTIN_TEST).unwrap();
        let classes = m.classes();
        assert_eq!(classes.len(), 1, "one effect (the controller class isn't listed)");
        assert_eq!((classes[0].name.as_str(), classes[0].vendor.as_str()), ("Tidepool Test Gain", "Tidepool"));
        let edits = Arc::new(Mutex::new(Vec::new()));
        let (tx, _rx) = std::sync::mpsc::channel();
        let (p, mut audio) = Plugin::open(&m, &classes[0].class_id, 48_000, 512, None, edits.clone(), tx.clone()).unwrap();
        assert_eq!(p.latency(), 0);
        assert!(p.has_editor());
        let params = p.params();
        assert_eq!(params.iter().map(|p| p.title.as_str()).collect::<Vec<_>>(), ["Gain", "Latency", "Crash", "Hang"]);
        // Unity gain, then half gain (0.25 normalized) through a parameter change.
        let input: Vec<f32> = (0..2 * 256).map(|i| (i % 7) as f32 * 0.1).collect();
        let mut out = vec![0.0f32; 2 * 256];
        audio.process(&input, &mut out, 256, &[]);
        assert_eq!(out, input);
        audio.process(&input, &mut out, 256, &[(tidepool_vst3_test::PARAM_GAIN, 0.25)]);
        assert!(out.iter().zip(&input).all(|(o, i)| (o - i * 0.5).abs() < 1e-6));
        // Latency 0.01 normalized = 48 samples, reported and real.
        audio.process(&input, &mut out, 256, &[(tidepool_vst3_test::PARAM_LATENCY, 0.01)]);
        assert_eq!(p.latency(), 48);
        // State round trip into a second instance.
        let st = p.state();
        assert!(!st.component.is_empty());
        let (p2, _a2) = Plugin::open(&m, &classes[0].class_id, 48_000, 512, Some(&st), edits, tx).unwrap();
        assert_eq!(p2.latency(), 48, "restored latency");
        assert!((p2.params()[0].value - 0.25).abs() < 1e-9, "the controller got the processor's state");
        p.stop();
        p2.stop();
    }
}
