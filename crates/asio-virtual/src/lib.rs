//! Prototype "Tidepool Virtual ASIO": an ASIO driver that DAWs (and any
//! ASIO host) could load to exchange audio with Tidepool: the DAW's
//! outputs would become a Tidepool input, and a Tidepool output its inputs
//! (Voicemeeter's "virtual ASIO" and "inserts").
//!
//! The point of this prototype is the feasibility question of Phase 6,
//! step 8: an ASIO driver is a user-mode COM DLL, not a kernel driver. It
//! needs no driver signing, test mode or Secure Boot change. Installing it
//! means registering the DLL (admin rights, once).
//!
//! Audio goes through the same shared-memory channel as Tidepool's plugin
//! host (`tidepool_plugipc::Channel`): Tidepool (the channel's creator)
//! pushes a block and signals; the driver copies it to the host's input
//! buffers, hands the host the outputs it wrote for the previous switch,
//! and calls the host's `bufferSwitch`. Tidepool's clock drives the DAW,
//! so the two never drift apart.
//!
//! GPLv3, part of the optional ASIO module. ASIO is a trademark and
//! software of Steinberg Media Technologies GmbH.

#![allow(non_snake_case)]

use std::ffi::{c_char, c_long, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use tidepool_asio::{AsioBool, AsioError, AsioSamples, BufferInfo, Callbacks, ChannelInfoRaw, ClockSource, IAsio, IAsioVtbl, ASE_OK};
use tidepool_plugipc::Channel;

pub const NAME: &str = "Tidepool Virtual ASIO";
/// The shared-memory channel Tidepool creates (overridable for tests with
/// TIDEPOOL_VIRTUAL_ASIO_CHANNEL).
pub const CHANNEL: &str = "Local\\TidepoolVirtualAsio";
pub const FRAMES: usize = 256;
pub const RATE: f64 = 48_000.0;
/// {E3A9F2B4-7C41-4D8E-9A3F-2B6C1D5E8F70}, in memory order.
pub const CLSID: [u8; 16] = [0xB4, 0xF2, 0xA9, 0xE3, 0x41, 0x7C, 0x8E, 0x4D, 0x9A, 0x3F, 0x2B, 0x6C, 0x1D, 0x5E, 0x8F, 0x70];
pub const CLSID_TEXT: &str = "{E3A9F2B4-7C41-4D8E-9A3F-2B6C1D5E8F70}";
const IID_IUNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46];
const IID_ICLASSFACTORY: [u8; 16] = [1, 0, 0, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46];
const FLOAT32_LSB: c_long = 19;
const ASE_NOT_PRESENT: AsioError = -1000;
const ASE_INVALID_PARAMETER: AsioError = -998;
const E_NOINTERFACE: i32 = 0x8000_4002_u32 as i32;
const CLASS_E_NOAGGREGATION: i32 = 0x8004_0110_u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: i32 = 0x8004_0111_u32 as i32;

fn channel_name() -> String {
    std::env::var("TIDEPOOL_VIRTUAL_ASIO_CHANNEL").unwrap_or_else(|_| CHANNEL.to_string())
}

unsafe fn guid(p: *const c_void) -> [u8; 16] {
    if p.is_null() {
        [0; 16]
    } else {
        *(p as *const [u8; 16])
    }
}

// ---------------- The driver ----------------

struct Buf {
    input: bool,
    halves: [Vec<f32>; 2],
}

#[derive(Default)]
struct State {
    bufs: Vec<Buf>,
    callbacks: Option<usize>,
    thread: Option<JoinHandle<()>>,
    error: String,
}

#[repr(C)]
struct Driver {
    vtbl: *const IAsioVtbl,
    refs: AtomicU32,
    st: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
}

fn me<'a>(this: *mut IAsio) -> &'a Driver {
    unsafe { &*(this as *const Driver) }
}

fn put_str(dst: *mut c_char, s: &str, max: usize) {
    for (i, b) in s.bytes().take(max - 1).chain([0]).enumerate() {
        unsafe { *dst.add(i) = b as c_char };
    }
}

unsafe extern "system" fn query_interface(this: *mut IAsio, iid: *const u128, out: *mut *mut c_void) -> i32 {
    // ASIO hosts ask for the class id itself as the interface.
    let g = guid(iid as *const c_void);
    if g == CLSID || g == IID_IUNKNOWN {
        add_ref(this);
        *out = this as *mut c_void;
        0
    } else {
        *out = std::ptr::null_mut();
        E_NOINTERFACE
    }
}
unsafe extern "system" fn add_ref(this: *mut IAsio) -> u32 {
    me(this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "system" fn release(this: *mut IAsio) -> u32 {
    let n = me(this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        stop(this);
        drop(Box::from_raw(this as *mut Driver));
    }
    n
}
unsafe extern "system" fn init(this: *mut IAsio, _h: *mut c_void) -> AsioBool {
    // Tidepool has to be running with its virtual ASIO device on.
    match Channel::open(&channel_name()) {
        Ok(_) => 1,
        Err(_) => {
            me(this).st.lock().unwrap().error = "Tidepool isn't running, or its virtual ASIO device is off".into();
            0
        }
    }
}
unsafe extern "system" fn get_driver_name(_this: *mut IAsio, name: *mut c_char) {
    put_str(name, NAME, 32);
}
unsafe extern "system" fn get_driver_version(_this: *mut IAsio) -> c_long {
    1
}
unsafe extern "system" fn get_error_message(this: *mut IAsio, msg: *mut c_char) {
    let e = me(this).st.lock().unwrap().error.clone();
    put_str(msg, &e, 124);
}
unsafe extern "system" fn start(this: *mut IAsio) -> AsioError {
    let m = me(this);
    let st = m.st.clone();
    let stop = m.stop.clone();
    let Some(cb) = st.lock().unwrap().callbacks else { return ASE_NOT_PRESENT };
    let Ok(ch) = Channel::open(&channel_name()) else { return ASE_NOT_PRESENT };
    stop.store(false, Ordering::Release);
    let t = std::thread::spawn(move || {
        let cb = cb as *const Callbacks;
        let mut half = 0usize;
        let mut input = vec![0.0f32; 2 * FRAMES];
        let mut output = vec![0.0f32; 2 * FRAMES];
        while !stop.load(Ordering::Acquire) {
            ch.wait(100);
            // One switch per block Tidepool sends: its clock drives the host.
            while ch.input_available() >= FRAMES && !stop.load(Ordering::Acquire) {
                ch.read_input(&mut input);
                {
                    let g = st.lock().unwrap();
                    // What the host wrote for the previous switch goes to Tidepool.
                    let outs: Vec<&Buf> = g.bufs.iter().filter(|b| !b.input).collect();
                    for (i, f) in output.chunks_exact_mut(2).enumerate() {
                        f[0] = outs.first().map_or(0.0, |b| b.halves[half ^ 1][i]);
                        f[1] = outs.get(1).map_or(f[0], |b| b.halves[half ^ 1][i]);
                    }
                }
                ch.write_output(&output);
                {
                    let mut g = st.lock().unwrap();
                    let mut k = 0;
                    for b in g.bufs.iter_mut().filter(|b| b.input) {
                        for (i, f) in input.chunks_exact(2).enumerate() {
                            b.halves[half][i] = f[k.min(1)];
                        }
                        k += 1;
                    }
                }
                unsafe { ((*cb).buffer_switch)(half as c_long, 1) };
                ch.beat();
                half ^= 1;
            }
        }
    });
    m.st.lock().unwrap().thread = Some(t);
    ASE_OK
}
unsafe extern "system" fn stop(this: *mut IAsio) -> AsioError {
    let m = me(this);
    m.stop.store(true, Ordering::Release);
    let t = m.st.lock().unwrap().thread.take();
    if let Some(t) = t {
        let _ = t.join();
    }
    ASE_OK
}
unsafe extern "system" fn get_channels(_this: *mut IAsio, i: *mut c_long, o: *mut c_long) -> AsioError {
    *i = 2;
    *o = 2;
    ASE_OK
}
unsafe extern "system" fn get_latencies(_this: *mut IAsio, i: *mut c_long, o: *mut c_long) -> AsioError {
    *i = FRAMES as c_long;
    *o = 2 * FRAMES as c_long;
    ASE_OK
}
unsafe extern "system" fn get_buffer_size(_this: *mut IAsio, min: *mut c_long, max: *mut c_long, pref: *mut c_long, gran: *mut c_long) -> AsioError {
    *min = FRAMES as c_long;
    *max = FRAMES as c_long;
    *pref = FRAMES as c_long;
    *gran = 0;
    ASE_OK
}
unsafe extern "system" fn can_sample_rate(_this: *mut IAsio, rate: f64) -> AsioError {
    if rate == RATE {
        ASE_OK
    } else {
        -995
    }
}
unsafe extern "system" fn get_sample_rate(_this: *mut IAsio, rate: *mut f64) -> AsioError {
    *rate = RATE;
    ASE_OK
}
unsafe extern "system" fn set_sample_rate(this: *mut IAsio, rate: f64) -> AsioError {
    can_sample_rate(this, rate)
}
unsafe extern "system" fn get_clock_sources(_this: *mut IAsio, clocks: *mut ClockSource, n: *mut c_long) -> AsioError {
    if !clocks.is_null() {
        *clocks = ClockSource { is_current_source: 1, ..Default::default() };
        put_str((*clocks).name.as_mut_ptr(), "Tidepool", 32);
    }
    *n = 1;
    ASE_OK
}
unsafe extern "system" fn set_clock_source(_this: *mut IAsio, _r: c_long) -> AsioError {
    ASE_OK
}
unsafe extern "system" fn get_sample_position(_this: *mut IAsio, pos: *mut AsioSamples, stamp: *mut AsioSamples) -> AsioError {
    *pos = AsioSamples::default();
    *stamp = AsioSamples::default();
    ASE_OK
}
unsafe extern "system" fn get_channel_info(_this: *mut IAsio, info: *mut ChannelInfoRaw) -> AsioError {
    let info = &mut *info;
    if !(0..2).contains(&info.channel) {
        return ASE_INVALID_PARAMETER;
    }
    let side = if info.channel == 0 { "L" } else { "R" };
    let name = if info.is_input != 0 { format!("From Tidepool {side}") } else { format!("To Tidepool {side}") };
    put_str(info.name.as_mut_ptr(), &name, 32);
    info.sample_type = FLOAT32_LSB;
    info.is_active = 1;
    ASE_OK
}
unsafe extern "system" fn create_buffers(this: *mut IAsio, infos: *mut BufferInfo, count: c_long, frames: c_long, callbacks: *mut Callbacks) -> AsioError {
    if frames as usize != FRAMES || callbacks.is_null() {
        return ASE_INVALID_PARAMETER;
    }
    let infos = std::slice::from_raw_parts_mut(infos, count.max(0) as usize);
    let mut g = me(this).st.lock().unwrap();
    g.bufs.clear();
    for b in infos.iter_mut() {
        if !(0..2).contains(&b.channel_num) {
            return ASE_INVALID_PARAMETER;
        }
        let mut buf = Buf { input: b.is_input != 0, halves: [vec![0.0; FRAMES], vec![0.0; FRAMES]] };
        b.buffers = [buf.halves[0].as_mut_ptr() as *mut c_void, buf.halves[1].as_mut_ptr() as *mut c_void];
        g.bufs.push(buf);
    }
    g.callbacks = Some(callbacks as usize);
    ASE_OK
}
unsafe extern "system" fn dispose_buffers(this: *mut IAsio) -> AsioError {
    stop(this);
    let mut g = me(this).st.lock().unwrap();
    g.bufs.clear();
    g.callbacks = None;
    ASE_OK
}
unsafe extern "system" fn control_panel(_this: *mut IAsio) -> AsioError {
    ASE_OK
}
unsafe extern "system" fn future(_this: *mut IAsio, _s: c_long, _o: *mut c_void) -> AsioError {
    ASE_NOT_PRESENT
}
unsafe extern "system" fn output_ready(_this: *mut IAsio) -> AsioError {
    ASE_NOT_PRESENT // outputs are taken at the next switch
}

static DRIVER_VTBL: IAsioVtbl = IAsioVtbl {
    query_interface,
    add_ref,
    release,
    init,
    get_driver_name,
    get_driver_version,
    get_error_message,
    start,
    stop,
    get_channels,
    get_latencies,
    get_buffer_size,
    can_sample_rate,
    get_sample_rate,
    set_sample_rate,
    get_clock_sources,
    set_clock_source,
    get_sample_position,
    get_channel_info,
    create_buffers,
    dispose_buffers,
    control_panel,
    future,
    output_ready,
};

fn new_driver() -> *mut IAsio {
    let d = Box::new(Driver { vtbl: &DRIVER_VTBL, refs: AtomicU32::new(1), st: Arc::default(), stop: Arc::new(AtomicBool::new(false)) });
    Box::into_raw(d) as *mut IAsio
}

// ---------------- The class factory and DLL exports ----------------

#[repr(C)]
struct FactoryVtbl {
    query_interface: unsafe extern "system" fn(*mut Factory, *const c_void, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut Factory) -> u32,
    release: unsafe extern "system" fn(*mut Factory) -> u32,
    create_instance: unsafe extern "system" fn(*mut Factory, *mut c_void, *const c_void, *mut *mut c_void) -> i32,
    lock_server: unsafe extern "system" fn(*mut Factory, i32) -> i32,
}

#[repr(C)]
pub struct Factory {
    vtbl: *const FactoryVtbl,
}

unsafe extern "system" fn f_query(this: *mut Factory, iid: *const c_void, out: *mut *mut c_void) -> i32 {
    let g = guid(iid);
    if g == IID_ICLASSFACTORY || g == IID_IUNKNOWN {
        *out = this as *mut c_void;
        0
    } else {
        *out = std::ptr::null_mut();
        E_NOINTERFACE
    }
}
unsafe extern "system" fn f_add_ref(_this: *mut Factory) -> u32 {
    2
}
unsafe extern "system" fn f_release(_this: *mut Factory) -> u32 {
    1 // a static object
}
unsafe extern "system" fn f_create(_this: *mut Factory, outer: *mut c_void, iid: *const c_void, out: *mut *mut c_void) -> i32 {
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let d = new_driver();
    let r = query_interface(d, iid as *const u128, out);
    release(d);
    r
}
unsafe extern "system" fn f_lock(_this: *mut Factory, _lock: i32) -> i32 {
    0
}

static FACTORY_VTBL: FactoryVtbl = FactoryVtbl { query_interface: f_query, add_ref: f_add_ref, release: f_release, create_instance: f_create, lock_server: f_lock };

struct StaticFactory(Factory);
unsafe impl Sync for StaticFactory {}
static FACTORY: StaticFactory = StaticFactory(Factory { vtbl: &FACTORY_VTBL });

/// COM's entry point: the class factory for Tidepool Virtual ASIO.
///
/// # Safety
/// COM calls it with valid pointers.
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(clsid: *const c_void, iid: *const c_void, out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return E_NOINTERFACE;
    }
    if guid(clsid) != CLSID {
        *out = std::ptr::null_mut();
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    f_query(&FACTORY.0 as *const Factory as *mut Factory, iid, out)
}

/// Stay loaded while the process runs (a driver thread may be running).
#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> i32 {
    1 // S_FALSE
}

/// Register the driver (needs admin rights: HKCR and HKLM). An installer
/// would call this once (`regsvr32`); nothing in Tidepool runs it today.
#[cfg(windows)]
#[no_mangle]
pub extern "system" fn DllRegisterServer() -> i32 {
    match register(true) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

#[cfg(windows)]
#[no_mangle]
pub extern "system" fn DllUnregisterServer() -> i32 {
    match register(false) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

#[cfg(windows)]
fn register(on: bool) -> Result<(), i32> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::{HMODULE, MAX_PATH};
    use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT};
    use windows::Win32::System::Registry::{RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, HKEY, HKEY_CLASSES_ROOT, HKEY_LOCAL_MACHINE, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ};
    let clsid_key = format!("CLSID\\{CLSID_TEXT}");
    let asio_key = format!("SOFTWARE\\ASIO\\{NAME}");
    unsafe {
        if !on {
            let _ = RegDeleteTreeW(HKEY_CLASSES_ROOT, &HSTRING::from(clsid_key.as_str()));
            let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, &HSTRING::from(asio_key.as_str()));
            return Ok(());
        }
        let mut module = HMODULE::default();
        GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, PCWSTR(DllGetClassObject as *const u16), &mut module).map_err(|e| e.code().0)?;
        let mut path = [0u16; MAX_PATH as usize];
        let n = GetModuleFileNameW(Some(module), &mut path) as usize;
        let path = String::from_utf16_lossy(&path[..n]);
        let set = |root: HKEY, key: &str, values: &[(&str, &str)]| -> Result<(), i32> {
            let mut k = HKEY::default();
            RegCreateKeyExW(root, &HSTRING::from(key), None, None, REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut k, None).ok().map_err(|e| e.code().0)?;
            for (name, value) in values {
                let wide: Vec<u16> = value.encode_utf16().chain([0]).collect();
                let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
                let name = HSTRING::from(*name);
                let _ = RegSetValueExW(k, if name.is_empty() { PCWSTR::null() } else { PCWSTR(name.as_ptr()) }, None, REG_SZ, Some(bytes));
            }
            let _ = RegCloseKey(k);
            Ok(())
        };
        set(HKEY_CLASSES_ROOT, &clsid_key, &[("", NAME)])?;
        set(HKEY_CLASSES_ROOT, &format!("{clsid_key}\\InprocServer32"), &[("", &path), ("ThreadingModel", "Apartment")])?;
        set(HKEY_LOCAL_MACHINE, &asio_key, &[("CLSID", CLSID_TEXT), ("Description", NAME)])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    static SERIAL: Mutex<()> = Mutex::new(());

    /// A stand-in for Tidepool: makes the channel, sends a ramp block every
    /// 4 ms and collects what comes back.
    fn run_engine(ch: &Channel, blocks: usize) -> (Vec<f32>, Vec<f32>) {
        let mut sent = Vec::new();
        let mut got = Vec::new();
        let mut out = vec![0.0f32; 2 * FRAMES];
        for b in 0..blocks {
            let block: Vec<f32> = (0..2 * FRAMES).map(|i| (((b * FRAMES * 2 + i) % 997) as f32 / 997.0) * if i % 2 == 0 { 1.0 } else { -1.0 }).collect();
            assert!(ch.push_input(&block));
            ch.wake();
            sent.extend(block);
            std::thread::sleep(Duration::from_millis(4));
            while ch.pull_output(&mut out) {
                got.extend_from_slice(&out);
            }
        }
        (sent, got)
    }

    /// A DAW-like host loads the driver through its class factory (as COM
    /// would from the registry), runs it and copies its inputs to its
    /// outputs: the audio Tidepool sends comes back, one buffer later.
    fn round_trip(get: unsafe extern "system" fn(*const c_void, *const c_void, *mut *mut c_void) -> i32, name: &str) {
        std::env::set_var("TIDEPOOL_VIRTUAL_ASIO_CHANNEL", name);
        unsafe {
            // Without Tidepool's channel, the driver says so.
            let mut f: *mut c_void = std::ptr::null_mut();
            assert_eq!(get(CLSID.as_ptr() as _, IID_ICLASSFACTORY.as_ptr() as _, &mut f), 0);
            let factory = f as *mut Factory;
            let mut obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(((*(*factory).vtbl).create_instance)(factory, std::ptr::null_mut(), CLSID.as_ptr() as _, &mut obj), 0, "created with its class id as the interface, as ASIO hosts do");
            let err = tidepool_asio::Driver::from_raw(obj as *mut IAsio, std::ptr::null_mut()).err().unwrap();
            assert!(err.contains("Tidepool isn't running"), "{err}");
            // With it.
            let ch = Channel::create(name, 8192).unwrap();
            let mut obj: *mut c_void = std::ptr::null_mut();
            ((*(*factory).vtbl).create_instance)(factory, std::ptr::null_mut(), CLSID.as_ptr() as _, &mut obj);
            let mut d = tidepool_asio::Driver::from_raw(obj as *mut IAsio, std::ptr::null_mut()).unwrap();
            assert_eq!((d.name().as_str(), d.channels(), d.buffer_sizes().2, d.sample_rate()), (NAME, (2, 2), FRAMES, RATE));
            assert_eq!(d.channel_info(0, true).name, "From Tidepool L");
            assert_eq!(d.channel_info(1, false).sample_type, Some(tidepool_asio::SampleType::Float32Lsb));
            d.create_buffers(&[0, 1], &[0, 1], FRAMES).unwrap();
            d.start().unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let s2 = stop.clone();
            let host = std::thread::spawn(move || {
                let mut buf = vec![0.0f32; 2 * FRAMES];
                while !s2.load(Ordering::Acquire) {
                    if let Some(half) = d.wait(200) {
                        d.read(0, half, &mut buf, 2, 0);
                        d.read(1, half, &mut buf, 2, 1);
                        d.write(2, half, &buf, 2, 0);
                        d.write(3, half, &buf, 2, 1);
                    }
                }
                d.stop();
            });
            let (sent, got) = run_engine(&ch, 40);
            stop.store(true, Ordering::Release);
            host.join().unwrap();
            assert!(got.len() >= 30 * 2 * FRAMES, "{} frames back", got.len() / 2);
            // The first block back is silence; then each block is the one sent before it.
            assert!(got[..2 * FRAMES].iter().all(|&x| x == 0.0));
            let n = got.len() - 2 * FRAMES;
            assert_eq!(&got[2 * FRAMES..], &sent[..n], "exactly the audio sent, one buffer later");
        }
    }

    #[test]
    fn a_host_runs_the_driver_through_its_class_factory() {
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        round_trip(DllGetClassObject, &format!("Local\\TidepoolVirtualAsioTest-{}", std::process::id()));
        // Asked for another class: refused.
        unsafe {
            let mut f: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(IID_IUNKNOWN.as_ptr() as _, IID_ICLASSFACTORY.as_ptr() as _, &mut f), CLASS_E_CLASSNOTAVAILABLE);
        }
    }

    /// The same through the built DLL file, loaded like a host would
    /// (LoadLibrary and the exported DllGetClassObject). Nothing is
    /// registered: registering needs admin rights and changes the PC.
    #[test]
    fn the_built_dll_loads_and_runs() {
        use windows::core::{s, HSTRING};
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let me = std::env::current_exe().unwrap();
        let Some(dll) = me.ancestors().skip(1).take(6).map(|d| d.join("tidepool_asio_virtual.dll")).find(|p| p.exists()) else {
            eprintln!("skipped: build the DLL first (cargo build -p tidepool-asio-virtual)");
            return;
        };
        unsafe {
            let lib = LoadLibraryW(&HSTRING::from(dll.as_os_str())).unwrap();
            let get = GetProcAddress(lib, s!("DllGetClassObject")).expect("exported");
            let get: unsafe extern "system" fn(*const c_void, *const c_void, *mut *mut c_void) -> i32 = std::mem::transmute(get);
            assert!(GetProcAddress(lib, s!("DllRegisterServer")).is_some(), "registration entry point exported");
            let start = Instant::now();
            round_trip(get, &format!("Local\\TidepoolVirtualAsioDll-{}", std::process::id()));
            assert!(start.elapsed() < Duration::from_secs(5));
        }
    }
}
