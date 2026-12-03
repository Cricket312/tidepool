//! "Tidepool Test ASIO": an in-process ASIO driver for tests. Two inputs
//! and two outputs, 32-bit samples, 48 kHz, 128-frame buffers. Once
//! started, a thread switches buffers every 3 ms: it fills the inputs with
//! a known ramp and checks that what the host wrote to the outputs for the
//! previous switch is that switch's input (a host copying inputs to
//! outputs passes). It plays nothing anywhere.

use std::ffi::{c_char, c_long, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use crate::{AsioBool, AsioError, AsioSamples, BufferInfo, Callbacks, ChannelInfoRaw, ClockSource, IAsio, IAsioVtbl, ASE_OK};

pub const NAME: &str = "Tidepool Test ASIO";
/// The marker id the host uses for this driver (not a registered class).
pub const CLSID: &str = "builtin:test-asio";
pub const FRAMES: usize = 128;
const RATE: f64 = 48_000.0;
const ASE_INVALID_PARAMETER: AsioError = -998;
const ASE_NO_CLOCK: AsioError = -995;
const INT32_LSB: c_long = 18;

static PLAYED: AtomicU64 = AtomicU64::new(0);
static ERRORS: AtomicU64 = AtomicU64::new(0);

/// (buffers checked, samples that didn't match) since the last `create`.
pub fn results() -> (u64, u64) {
    (PLAYED.load(Ordering::Acquire), ERRORS.load(Ordering::Acquire))
}

struct Buf {
    input: bool,
    halves: [Vec<i32>; 2],
}

#[derive(Default)]
struct Inner {
    bufs: Vec<Buf>,
    callbacks: Option<usize>,
    thread: Option<JoinHandle<()>>,
}

#[repr(C)]
struct Mock {
    vtbl: *const IAsioVtbl,
    refs: AtomicU32,
    inner: Arc<Mutex<Inner>>,
    stop: Arc<AtomicBool>,
}

fn me<'a>(this: *mut IAsio) -> &'a Mock {
    unsafe { &*(this as *const Mock) }
}

/// The input sample for frame `t` of channel `c`: exact in a float.
fn ramp(t: u64, c: usize) -> i32 {
    let v = ((t % 1000) as i32) << 20;
    if c == 0 {
        v
    } else {
        -v
    }
}

unsafe extern "system" fn query_interface(this: *mut IAsio, _iid: *const u128, out: *mut *mut c_void) -> i32 {
    add_ref(this);
    *out = this as *mut c_void;
    0
}
unsafe extern "system" fn add_ref(this: *mut IAsio) -> u32 {
    me(this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "system" fn release(this: *mut IAsio) -> u32 {
    let n = me(this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        stop(this);
        drop(Box::from_raw(this as *mut Mock));
    }
    n
}
unsafe extern "system" fn init(_this: *mut IAsio, _h: *mut c_void) -> AsioBool {
    1
}
unsafe extern "system" fn get_driver_name(_this: *mut IAsio, name: *mut c_char) {
    for (i, b) in NAME.bytes().chain([0]).enumerate() {
        *name.add(i) = b as c_char;
    }
}
unsafe extern "system" fn get_driver_version(_this: *mut IAsio) -> c_long {
    1
}
unsafe extern "system" fn get_error_message(_this: *mut IAsio, msg: *mut c_char) {
    *msg = 0;
}
unsafe extern "system" fn start(this: *mut IAsio) -> AsioError {
    let m = me(this);
    let inner = m.inner.clone();
    let stop = m.stop.clone();
    let Some(cb) = inner.lock().unwrap().callbacks else { return ASE_NO_CLOCK };
    stop.store(false, Ordering::Release);
    let t = std::thread::spawn(move || {
        let cb = cb as *const Callbacks;
        let mut t: u64 = 0;
        let mut half = 0usize;
        let mut last: Option<(usize, u64)> = None;
        while !stop.load(Ordering::Acquire) {
            {
                let mut g = inner.lock().unwrap();
                // What the host wrote after the previous switch.
                if let Some((h, t0)) = last {
                    let mut out_ch = 0;
                    for b in g.bufs.iter().filter(|b| !b.input) {
                        for (i, &v) in b.halves[h].iter().enumerate() {
                            if v != ramp(t0 + i as u64, out_ch) {
                                ERRORS.fetch_add(1, Ordering::AcqRel);
                            }
                        }
                        out_ch += 1;
                    }
                    PLAYED.fetch_add(1, Ordering::AcqRel);
                }
                let mut in_ch = 0;
                for b in g.bufs.iter_mut().filter(|b| b.input) {
                    for (i, v) in b.halves[half].iter_mut().enumerate() {
                        *v = ramp(t + i as u64, in_ch);
                    }
                    in_ch += 1;
                }
            }
            unsafe { ((*cb).buffer_switch)(half as c_long, 1) };
            last = Some((half, t));
            t += FRAMES as u64;
            half ^= 1;
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
    });
    m.inner.lock().unwrap().thread = Some(t);
    ASE_OK
}
unsafe extern "system" fn stop(this: *mut IAsio) -> AsioError {
    let m = me(this);
    m.stop.store(true, Ordering::Release);
    let t = m.inner.lock().unwrap().thread.take();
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
    *o = FRAMES as c_long;
    ASE_OK
}
unsafe extern "system" fn get_buffer_size(_this: *mut IAsio, min: *mut c_long, max: *mut c_long, pref: *mut c_long, gran: *mut c_long) -> AsioError {
    *min = 64;
    *max = 1024;
    *pref = FRAMES as c_long;
    *gran = -1;
    ASE_OK
}
unsafe extern "system" fn can_sample_rate(_this: *mut IAsio, rate: f64) -> AsioError {
    if rate == RATE || rate == 44_100.0 || rate == 96_000.0 {
        ASE_OK
    } else {
        ASE_NO_CLOCK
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
    let name = format!("{} {}", if info.is_input != 0 { "In" } else { "Out" }, info.channel + 1);
    for (i, b) in name.bytes().chain([0]).enumerate() {
        info.name[i] = b as c_char;
    }
    info.sample_type = INT32_LSB;
    info.is_active = 1;
    ASE_OK
}
unsafe extern "system" fn create_buffers(this: *mut IAsio, infos: *mut BufferInfo, count: c_long, frames: c_long, callbacks: *mut Callbacks) -> AsioError {
    if frames <= 0 || callbacks.is_null() {
        return ASE_INVALID_PARAMETER;
    }
    let infos = std::slice::from_raw_parts_mut(infos, count.max(0) as usize);
    let mut g = me(this).inner.lock().unwrap();
    g.bufs.clear();
    for b in infos.iter_mut() {
        if !(0..2).contains(&b.channel_num) {
            return ASE_INVALID_PARAMETER;
        }
        let mut buf = Buf { input: b.is_input != 0, halves: [vec![0; frames as usize], vec![0; frames as usize]] };
        b.buffers = [buf.halves[0].as_mut_ptr() as *mut c_void, buf.halves[1].as_mut_ptr() as *mut c_void];
        g.bufs.push(buf);
    }
    g.callbacks = Some(callbacks as usize);
    ASE_OK
}
unsafe extern "system" fn dispose_buffers(this: *mut IAsio) -> AsioError {
    stop(this);
    let mut g = me(this).inner.lock().unwrap();
    g.bufs.clear();
    g.callbacks = None;
    ASE_OK
}
unsafe extern "system" fn control_panel(_this: *mut IAsio) -> AsioError {
    ASE_OK
}
unsafe extern "system" fn future(_this: *mut IAsio, _s: c_long, _o: *mut c_void) -> AsioError {
    -1000
}
unsafe extern "system" fn output_ready(_this: *mut IAsio) -> AsioError {
    ASE_OK
}

static VTBL: IAsioVtbl = IAsioVtbl {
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

/// A new test driver (one reference), with its results reset.
pub fn create() -> *mut IAsio {
    PLAYED.store(0, Ordering::Release);
    ERRORS.store(0, Ordering::Release);
    let m = Box::new(Mock { vtbl: &VTBL, refs: AtomicU32::new(1), inner: Arc::new(Mutex::new(Inner::default())), stop: Arc::new(AtomicBool::new(false)) });
    Box::into_raw(m) as *mut IAsio
}
