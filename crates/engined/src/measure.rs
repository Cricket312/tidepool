//! `--measure-routes`: silent one-way latency of every path Tidepool uses,
//! measured on this PC's real devices.
//!
//! Physical devices (headphones, microphone) are timed with Windows' own
//! clocks while writing silence (see `win::timing`). Virtual cables are timed
//! with a probe cable served in-process over USB/IP: a helper thread plays
//! clicks into the cable like a game would, and the tool notes when each
//! Tidepool-side tap receives them (USB/IP, endpoint loopback, process
//! loopback); then the probe sends clicks towards apps and a helper thread
//! records from the cable like Discord would.
//!
//! Nothing reaches the speakers or headphones. Clicks played *into* the cable
//! go nowhere audible. Clicks sent *from* the cable are at -60 dBFS because
//! Windows makes a newly attached cable the default recording device, so an
//! app following the default could pick them up for a few seconds.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tidepool_engine::win::loopback::{self, ProcessScope};
use tidepool_engine::win::timing::{self, Summary};
use tidepool_engine::win::{self, devices, now_ns, stream, ComGuard};
use tidepool_proto::ipc::Flow;
use tidepool_usbip::model::{Format, Model};
use tidepool_usbip::server::{CableIo, CableSpec, Server};
use windows::Win32::Media::Audio::{
    IAudioCaptureClient, IAudioRenderClient, ISimpleAudioVolume, AUDCLNT_BUFFERFLAGS_SILENT,
};

use crate::usbipctl::{self, ReceiveMode};

const CLICK_GAP_NS: i64 = 250_000_000;
const OUT_AMP: f32 = 0.25; // -12 dBFS, into the cable (inaudible anywhere)
const OUT_THRESH: f32 = 0.1;
const IN_AMP: f32 = 0.001; // -60 dBFS, towards apps
const IN_THRESH: f32 = 0.0004;
const HOLDOFF_NS: i64 = 120_000_000;
const SR: u32 = 48_000;

#[derive(Default)]
struct Detector {
    last: i64,
    hits: Vec<i64>,
}

impl Detector {
    fn scan(&mut self, samples: &[f32], thresh: f32, t: i64) {
        if t - self.last >= HOLDOFF_NS && samples.iter().any(|x| x.abs() > thresh) {
            self.hits.push(t);
            self.last = t;
        }
    }
}

type Det = Arc<Mutex<Detector>>;

#[derive(Default)]
struct Probe {
    usb_out: Det,
    injected: Mutex<Vec<i64>>,
    inject: AtomicBool,
    packets: AtomicU64,
}

struct ProbeIo(Arc<Probe>);

impl CableIo for ProbeIo {
    fn played(&mut self, samples: &[f32]) {
        self.0.usb_out.lock().unwrap().scan(samples, OUT_THRESH, now_ns());
    }
    fn capture(&mut self, out: &mut [f32], _nominal: usize) -> usize {
        let n = 48.min(out.len() / 2);
        out[..n * 2].fill(0.0);
        let k = self.0.packets.fetch_add(1, Ordering::Relaxed);
        if self.0.inject.load(Ordering::Relaxed) && k % (CLICK_GAP_NS / 1_000_000) as u64 == 0 {
            for i in 0..n {
                let v = (std::f32::consts::PI * i as f32 / n as f32).sin() * IN_AMP;
                out[2 * i] = v;
                out[2 * i + 1] = v;
            }
            self.0.injected.lock().unwrap().push(now_ns());
        }
        n
    }
}

/// Pair each send time with the first detection within `window`. Returns
/// latencies (ms) and the number of detections that matched no send.
fn pair(sent: &[i64], hits: &[i64]) -> (Vec<f64>, usize) {
    let mut used = vec![false; hits.len()];
    let mut lat = Vec::new();
    for &t0 in sent {
        if let Some(i) = hits.iter().enumerate().position(|(i, &h)| !used[i] && h >= t0 - 1_000_000 && h < t0 + 200_000_000) {
            used[i] = true;
            lat.push((hits[i] - t0) as f64 / 1e6);
        }
    }
    (lat, used.iter().filter(|u| !**u).count())
}

struct AppRender {
    clicks: Mutex<Vec<i64>>,
    click_on: AtomicBool,
    mute: AtomicBool,
    stop: AtomicBool,
    period: AtomicU64,
}

/// A "game": plays clicks into `dev_id` with default shared-mode settings.
fn app_render(dev_id: String, st: Arc<AppRender>) -> Result<(), String> {
    let _com = ComGuard::init().map_err(|e| e.to_string())?;
    let en = devices::enumerator().map_err(|e| e.to_string())?;
    let dev = devices::find(&en, Flow::Render, Some(&dev_id)).map_err(|e| e.to_string())?;
    let s = stream::open(&dev, SR, false).map_err(|e| win::describe(&e))?;
    st.period.store(s.period_frames as u64, Ordering::Relaxed);
    unsafe {
        let render: IAudioRenderClient = s.client.GetService().map_err(|e| e.to_string())?;
        let vol: ISimpleAudioVolume = s.client.GetService().map_err(|e| e.to_string())?;
        render.GetBuffer(s.buffer_frames).map_err(|e| e.to_string())?;
        render.ReleaseBuffer(s.buffer_frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32).map_err(|e| e.to_string())?;
        s.client.Start().map_err(|e| e.to_string())?;
        let burst = (s.sample_rate / 1000) as usize;
        let ch = s.channels;
        let mut next = now_ns() + 500_000_000;
        // Start unmuted even if an earlier run left this app muted here.
        let _ = vol.SetMute(false, std::ptr::null());
        let mut muted = false;
        while !st.stop.load(Ordering::Relaxed) {
            let want_mute = st.mute.load(Ordering::Relaxed);
            if want_mute != muted {
                let _ = vol.SetMute(want_mute, std::ptr::null());
                muted = want_mute;
            }
            if !s.wait(500) {
                continue;
            }
            let padding = s.client.GetCurrentPadding().map_err(|e| e.to_string())?;
            let avail = (s.buffer_frames - padding) as usize;
            if avail == 0 {
                continue;
            }
            let ptr = render.GetBuffer(avail as u32).map_err(|e| e.to_string())? as *mut f32;
            let dst = std::slice::from_raw_parts_mut(ptr, avail * ch);
            dst.fill(0.0);
            let click = st.click_on.load(Ordering::Relaxed) && now_ns() >= next && avail >= burst;
            if click {
                for i in 0..burst {
                    let v = (std::f32::consts::PI * i as f32 / burst as f32).sin() * OUT_AMP;
                    for c in 0..ch {
                        dst[i * ch + c] = v;
                    }
                }
            }
            render.ReleaseBuffer(avail as u32, 0).map_err(|e| e.to_string())?;
            if click {
                let t = now_ns();
                st.clicks.lock().unwrap().push(t);
                next = t + CLICK_GAP_NS;
            }
        }
        // Windows remembers per-app mute on the endpoint; never leave it muted.
        let _ = vol.SetMute(false, std::ptr::null());
        let _ = s.client.Stop();
    }
    Ok(())
}

/// Run a capture stream and feed every packet to `det`. Used for loopback
/// taps and for the "Discord" recording from the cable.
fn capture_into(open: impl FnOnce() -> win::Result<stream::Stream>, det: Det, thresh: f32, stop: Arc<AtomicBool>, period: Arc<AtomicU64>) -> Result<(), String> {
    let _com = ComGuard::init().map_err(|e| e.to_string())?;
    let s = open().map_err(|e| win::describe(&e))?;
    period.store(s.period_frames as u64, Ordering::Relaxed);
    unsafe {
        let cap: IAudioCaptureClient = s.client.GetService().map_err(|e| e.to_string())?;
        s.client.Start().map_err(|e| e.to_string())?;
        let ch = s.channels;
        while !stop.load(Ordering::Relaxed) {
            if !s.wait(200) {
                continue;
            }
            while cap.GetNextPacketSize().map_err(|e| e.to_string())? > 0 {
                let mut data: *mut u8 = std::ptr::null_mut();
                let (mut frames, mut flags) = (0u32, 0u32);
                cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None).map_err(|e| e.to_string())?;
                let t = now_ns();
                if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) == 0 && !data.is_null() {
                    let src = std::slice::from_raw_parts(data as *const f32, frames as usize * ch);
                    det.lock().unwrap().scan(src, thresh, t);
                }
                cap.ReleaseBuffer(frames).map_err(|e| e.to_string())?;
            }
        }
        let _ = s.client.Stop();
    }
    Ok(())
}

struct Detach(u8);
impl Drop for Detach {
    fn drop(&mut self) {
        if let Err(e) = usbipctl::detach(self.0) {
            println!("  !! detach of hub port {} failed: {e}. Run: usbip detach --all", self.0);
        }
    }
}

fn wait_endpoints(name: &str, timeout: Duration) -> Result<(String, String), String> {
    let en = devices::enumerator().map_err(|e| e.to_string())?;
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        if let Ok(list) = devices::list(&en) {
            let r = list.iter().find(|d| d.flow == Flow::Render && d.name.contains(name)).map(|d| d.id.clone());
            let c = list.iter().find(|d| d.flow == Flow::Capture && d.name.contains(name)).map(|d| d.id.clone());
            if let (Some(r), Some(c)) = (r, c) {
                return Ok((r, c));
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(format!("endpoints for '{name}' didn't appear within {} s", timeout.as_secs()))
}

#[derive(Default)]
pub struct CableResult {
    pub label: String,
    pub usb_out: Summary,
    pub endpoint_tap: Summary,
    pub process_tap: Summary,
    pub usb_in: Summary,
    pub app_period: u64,
    pub tap_period: u64,
    pub app_capture_period: u64,
    pub unpaired: usize,
    pub muted_seen: [usize; 3],
    pub muted_sent: usize,
}

fn spawn_named<T: Send + 'static>(name: &str, f: impl FnOnce() -> T + Send + 'static) -> std::thread::JoinHandle<T> {
    std::thread::Builder::new().name(name.into()).spawn(f).expect("thread")
}

fn cable_round(model: Model, mode: ReceiveMode, tcp_port: u16, phase_secs: f32) -> Result<CableResult, String> {
    let tag = match model {
        Model::Uac1 => "UAC1",
        Model::Uac2 => "UAC2",
    };
    let label = format!("{tag}, {} receive", mode.as_str());
    let name = format!("Tidepool Probe {tag}");
    let probe = Arc::new(Probe::default());
    let spec = CableSpec { name: name.clone(), serial: format!("TPPROBE{tag}"), model, format: Format::STEREO_48K, number: 1 };
    let server = Server::bind(([127, 0, 0, 1], tcp_port).into(), vec![(spec, Box::new(ProbeIo(probe.clone())) as Box<dyn CableIo>)])
        .map_err(|e| format!("can't listen on port {tcp_port}: {e}"))?;
    spawn_named("tp-usbip", move || server.run());

    println!("  attaching {name} ({label})...");
    let hub = usbipctl::attach(tcp_port, "1-1", mode)?;
    println!("    attached on hub port {hub}");
    let _detach = Detach(hub);
    let (render_id, capture_id) = wait_endpoints(&name, Duration::from_secs(30))?;
    println!("    endpoints ready: {render_id} / {capture_id}");
    std::thread::sleep(Duration::from_millis(1500)); // let Windows finish setting up

    // Playback side: a "game" plays clicks; three taps listen.
    let app = Arc::new(AppRender {
        clicks: Mutex::default(),
        click_on: AtomicBool::new(false),
        mute: AtomicBool::new(false),
        stop: AtomicBool::new(false),
        period: AtomicU64::new(0),
    });
    let stop_taps = Arc::new(AtomicBool::new(false));
    let ep_det: Det = Arc::default();
    let pl_det: Det = Arc::default();
    let tap_period = Arc::new(AtomicU64::new(0));
    let app_t = {
        let (id, a) = (render_id.clone(), app.clone());
        spawn_named("tp-m-app", move || app_render(id, a))
    };
    std::thread::sleep(Duration::from_millis(300));
    let ep_t = {
        let (id, d, s, p) = (render_id.clone(), ep_det.clone(), stop_taps.clone(), tap_period.clone());
        spawn_named("tp-m-eptap", move || {
            capture_into(
                move || {
                    let en = devices::enumerator()?;
                    let dev = devices::find(&en, Flow::Render, Some(&id))?;
                    loopback::open_endpoint(&dev, SR)
                },
                d,
                OUT_THRESH,
                s,
                p,
            )
        })
    };
    println!("    endpoint tap started");
    let pl_t = {
        let (d, s) = (pl_det.clone(), stop_taps.clone());
        spawn_named("tp-m-ptap", move || {
            capture_into(|| loopback::open_process(std::process::id(), ProcessScope::Include, SR), d, OUT_THRESH, s, Arc::default())
        })
    };
    std::thread::sleep(Duration::from_millis(700));
    println!("    taps started");
    app.click_on.store(true, Ordering::Relaxed);
    std::thread::sleep(Duration::from_secs_f32(phase_secs));
    app.click_on.store(false, Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(400));

    let sent: Vec<i64> = app.clicks.lock().unwrap().clone();
    let (usb_out, u1) = pair(&sent, &probe.usb_out.lock().unwrap().hits);
    let (ep, u2) = pair(&sent, &ep_det.lock().unwrap().hits);
    let (pl, u3) = pair(&sent, &pl_det.lock().unwrap().hits);

    println!("    playback clicks done");
    // Same with the "game" muted in the Windows volume mixer: which taps
    // still hear it? (Process loopback hearing a muted app would allow
    // per-app processing without duplicate playback.)
    let marks = [
        probe.usb_out.lock().unwrap().hits.len(),
        ep_det.lock().unwrap().hits.len(),
        pl_det.lock().unwrap().hits.len(),
    ];
    let sent_before = sent.len();
    app.mute.store(true, Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(300));
    app.click_on.store(true, Ordering::Relaxed);
    std::thread::sleep(Duration::from_secs(2));
    app.click_on.store(false, Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(400));
    app.mute.store(false, Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(300)); // let the app thread apply it
    let muted_sent = app.clicks.lock().unwrap().len() - sent_before;
    let muted_seen = [
        probe.usb_out.lock().unwrap().hits.len() - marks[0],
        ep_det.lock().unwrap().hits.len() - marks[1],
        pl_det.lock().unwrap().hits.len() - marks[2],
    ];

    app.stop.store(true, Ordering::Relaxed);
    stop_taps.store(true, Ordering::Relaxed);
    for (what, r) in [("game", app_t.join()), ("endpoint tap", ep_t.join()), ("process tap", pl_t.join())] {
        if let Ok(Err(e)) = r {
            println!("  {what} stream failed: {e}");
        }
    }

    println!("    playback phase done");
    // Recording side: the probe sends clicks; a "Discord" records the cable.
    let rec_det: Det = Arc::default();
    let rec_stop = Arc::new(AtomicBool::new(false));
    let rec_period = Arc::new(AtomicU64::new(0));
    let rec_t = {
        let (id, d, s, p) = (capture_id.clone(), rec_det.clone(), rec_stop.clone(), rec_period.clone());
        spawn_named("tp-m-rec", move || {
            capture_into(
                move || {
                    let en = devices::enumerator()?;
                    let dev = devices::find(&en, Flow::Capture, Some(&id))?;
                    stream::open(&dev, SR, false)
                },
                d,
                IN_THRESH,
                s,
                p,
            )
        })
    };
    std::thread::sleep(Duration::from_millis(1000));
    probe.inject.store(true, Ordering::Relaxed);
    std::thread::sleep(Duration::from_secs_f32(phase_secs));
    probe.inject.store(false, Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(400));
    rec_stop.store(true, Ordering::Relaxed);
    if let Ok(Err(e)) = rec_t.join() {
        println!("  recording stream failed: {e}");
    }
    let injected = probe.injected.lock().unwrap().clone();
    println!("    recording phase done");
    let (usb_in, u4) = pair(&injected, &rec_det.lock().unwrap().hits);

    Ok(CableResult {
        label,
        usb_out: Summary::of(&usb_out),
        endpoint_tap: Summary::of(&ep),
        process_tap: Summary::of(&pl),
        usb_in: Summary::of(&usb_in),
        app_period: app.period.load(Ordering::Relaxed),
        tap_period: tap_period.load(Ordering::Relaxed),
        app_capture_period: rec_period.load(Ordering::Relaxed),
        unpaired: u1 + u2 + u3 + u4,
        muted_seen,
        muted_sent,
    })
}

/// Average wait of a sample in a clock bridge (see bridge.rs): the
/// controller holds the fill at packet + block + margin, and a sample waits
/// behind everything except, on average, half its own packet.
fn bridge_wait_ms(producer_packet: u32, consumer_block: u32) -> f64 {
    let margin = SR / 500;
    (producer_packet as f64 / 2.0 + consumer_block as f64 + margin as f64) / SR as f64 * 1000.0
}

pub fn run(args: &[String]) {
    let flag = |f: &str| args.iter().any(|a| a == f);
    if flag("--process-loopback-only") {
        return process_loopback_smoke();
    }
    let value = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).cloned();
    let out_id = value("--output");
    let in_id = value("--input");
    let phase: f32 = value("--seconds").and_then(|s| s.parse().ok()).unwrap_or(6.0);
    #[cfg(windows)]
    unsafe {
        windows::Win32::Media::timeBeginPeriod(1);
    }
    let _com = ComGuard::init().expect("COM");
    let en = devices::enumerator().expect("device enumerator");
    let hp = devices::find(&en, Flow::Render, out_id.as_deref()).expect("output device");
    let mic = devices::find(&en, Flow::Capture, in_id.as_deref()).expect("input device");
    let (hp_name, mic_name) = (devices::friendly_name(&hp), devices::friendly_name(&mic));
    println!("Tidepool route latency (silent). Output: {hp_name}. Input: {mic_name}.");
    println!();
    println!("Physical devices (direct WASAPI):");
    let show = |what: &str, t: &timing::StreamTiming| {
        println!(
            "  {what:<40} {}  [period {} frames, buffer {}, WASAPI predicts {:.1} ms{}{}]",
            t.latency,
            t.period_frames,
            t.buffer_frames,
            t.reported_ms,
            if t.converted { ", Windows converts format" } else { "" },
            if t.glitches > 0 { format!(", {} glitches", t.glitches) } else { String::new() }
        )
    };
    let render = |what: &str, low: bool, queue: stream::OutputQueue| -> Option<timing::StreamTiming> {
        match timing::render_one_way(&hp, SR, low, queue, 4.0) {
            Ok(t) => {
                show(what, &t);
                Some(t)
            }
            Err(e) => {
                println!("  {what:<40} failed: {}", win::describe(&e));
                None
            }
        }
    };
    let hp_engine = render("headphones, Tidepool engine stream", true, stream::OutputQueue::Full);
    let hp_app = render("headphones, typical app stream", false, stream::OutputQueue::Full);
    let hp_low1 = render("headphones, engine, low queue (+1 ms)", true, stream::OutputQueue::Low { cushion: SR / 1000 });
    let hp_low2 = render("headphones, engine, low queue (+2 ms)", true, stream::OutputQueue::Low { cushion: SR / 500 });
    // Capture: pick the first plausible estimate. The average sample of a
    // packet is at least half a packet old, so anything less is a driver
    // timestamp that marks the end of the packet instead of its start.
    let capture = |what: &str, low: bool| -> Option<(f64, u32)> {
        match timing::capture_one_way(&mic, SR, low, 4.0) {
            Ok((t, by_pos)) => {
                let half = t.period_frames as f64 / 2.0 / SR as f64 * 1000.0;
                show(what, &t);
                println!("  {:<40} by device position: {by_pos}", "");
                let (ms, how) = if t.latency.median >= half {
                    (t.latency.median, "driver timestamps")
                } else if by_pos.n > 0 && by_pos.median >= half {
                    (by_pos.median, "device position")
                } else {
                    (half, "lower bound (half a packet): this driver's timing reports are unusable")
                };
                println!("  {:<40} using {ms:.1} ms ({how})", "");
                Some((ms, t.period_frames))
            }
            Err(e) => {
                println!("  {what:<40} failed: {}", win::describe(&e));
                None
            }
        }
    };
    let mic_engine = capture("microphone, Tidepool engine stream", true);
    let mic_app = capture("microphone, typical app stream", false);

    let mut cables = Vec::new();
    if flag("--no-cables") {
        println!("\n(virtual cables skipped)");
    } else if usbipctl::exe().is_none() {
        println!("\nusbip-win2 isn't installed; virtual cables skipped.");
    } else {
        let defaults = (devices::default_id(&en, Flow::Render), devices::default_id(&en, Flow::Capture));
        println!("\nVirtual cables (USB/IP over 127.0.0.1). Windows may switch defaults to the probe while it's attached; detaching restores them.");
        let mut rounds = vec![(Model::Uac1, ReceiveMode::ZeroCopy), (Model::Uac1, ReceiveMode::LowLatency)];
        if flag("--uac2") {
            rounds.push((Model::Uac2, ReceiveMode::ZeroCopy));
            rounds.push((Model::Uac2, ReceiveMode::LowLatency));
        }
        for (i, (model, mode)) in rounds.into_iter().enumerate() {
            match cable_round(model, mode, 3250 + i as u16, phase) {
                Ok(r) => {
                    println!("  [{}] app stream period {} frames, loopback tap period {}, app recording period {}", r.label, r.app_period, r.tap_period, r.app_capture_period);
                    println!("    app -> Tidepool via USB/IP playback      {}", r.usb_out);
                    println!("    app -> Tidepool via endpoint loopback    {}", r.endpoint_tap);
                    println!("    app -> Tidepool via process loopback     {}", r.process_tap);
                    println!("    Tidepool -> app via USB/IP recording     {}", r.usb_in);
                    println!(
                        "    app muted in Windows mixer: heard {}/{} clicks via USB/IP, {}/{} via endpoint loopback, {}/{} via process loopback",
                        r.muted_seen[0], r.muted_sent, r.muted_seen[1], r.muted_sent, r.muted_seen[2], r.muted_sent
                    );
                    if r.unpaired > 0 {
                        println!("    ({} detections matched no click: other audio was playing into the probe)", r.unpaired);
                    }
                    cables.push(r);
                }
                Err(e) => println!("  round failed: {e}"),
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        // Windows restores the defaults a moment after the last detach.
        let mut now = (None, None);
        for _ in 0..20 {
            now = (devices::default_id(&en, Flow::Render), devices::default_id(&en, Flow::Capture));
            if now == defaults {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        if now != defaults {
            println!("  !! Windows defaults differ from before the test. Before: {defaults:?}. Now: {now:?}");
        }
    }

    // Composite routes.
    let _ = (&hp_low1, &hp_low2);
    let (Some(hpe), Some(hpa), Some((mic_e, mic_period)), Some((mic_a, _))) = (&hp_engine, &hp_app, mic_engine, mic_app) else {
        return;
    };
    let block = hpe.period_frames;
    let render = hpe.latency.median;
    let mic_wait = bridge_wait_ms(mic_period, block);
    println!("\nRoutes (one way, medians; bridge waits computed from the measured stream periods):");
    println!("  Microphone monitoring  mic -> Tidepool -> headphones");
    println!(
        "    {:.1} ms = capture {:.1} + bridge {:.1} + playback {:.1}",
        mic_e + mic_wait + render,
        mic_e,
        mic_wait,
        render
    );
    println!("  Game audio, direct to headphones (no Tidepool), for comparison: {:.1} ms", hpa.latency.median);
    println!("  Discord reading the microphone directly, for comparison: {:.1} ms", mic_a);
    for c in &cables {
        let usb_path = c.usb_out.median + bridge_wait_ms(48, block) + render;
        let ep_path = c.endpoint_tap.median + bridge_wait_ms(c.tap_period.max(1) as u32, block) + render;
        let pl_path = c.process_tap.median + bridge_wait_ms(480, block) + render;
        let out_wait = bridge_wait_ms(block, 48);
        println!("  [{}]", c.label);
        println!("    Game/Discord audio  app -> cable -> Tidepool -> headphones");
        println!("      via USB/IP playback   {:.1} ms (+{:.1} vs direct)", usb_path, usb_path - hpa.latency.median);
        println!("      via endpoint loopback {:.1} ms (+{:.1} vs direct)", ep_path, ep_path - hpa.latency.median);
        println!("      via process loopback  {:.1} ms (+{:.1} vs direct)", pl_path, pl_path - hpa.latency.median);
        let disc_out = mic_e + mic_wait + out_wait + c.usb_in.median;
        println!("    Microphone to Discord  mic -> Tidepool -> cable -> Discord");
        println!(
            "      {:.1} ms = capture {:.1} + bridges {:.1} + USB/IP recording {:.1} (+{:.1} vs Discord reading the mic directly)",
            disc_out,
            mic_e,
            mic_wait + out_wait,
            c.usb_in.median,
            disc_out - mic_a
        );
    }
}

/// `--measure-routes --process-loopback-only`: open a process-loopback stream
/// on this process for 1 s (diagnostic for the activation path).
pub fn process_loopback_smoke() {
    let _com = ComGuard::init().expect("COM");
    println!("activating process loopback for pid {}...", std::process::id());
    match loopback::open_process(std::process::id(), ProcessScope::Include, SR) {
        Ok(s) => {
            println!("  ok: buffer {} frames, period {} frames", s.buffer_frames, s.period_frames);
            unsafe {
                let cap: IAudioCaptureClient = s.client.GetService().expect("capture client");
                s.client.Start().expect("start");
                let mut packets = 0;
                let end = Instant::now() + Duration::from_secs(1);
                while Instant::now() < end {
                    if s.wait(100) {
                        while cap.GetNextPacketSize().unwrap_or(0) > 0 {
                            let mut data: *mut u8 = std::ptr::null_mut();
                            let (mut frames, mut flags) = (0u32, 0u32);
                            cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None).expect("GetBuffer");
                            cap.ReleaseBuffer(frames).expect("release");
                            packets += 1;
                        }
                    }
                }
                let _ = s.client.Stop();
                println!("  {packets} packets in 1 s while nothing in this process plays");
            }
        }
        Err(e) => println!("  failed: {}", win::describe(&e)),
    }
}
