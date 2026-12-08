//! Control-side engine: builds the mixer and audio threads from a config,
//! forwards parameter changes, and reports meters, status and statistics.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    IAudioCaptureClient, IAudioRenderClient, AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
};
use windows::Win32::System::Threading::WaitForMultipleObjects;

use tidepool_proto::ipc::{AsioStatus, EngineStatus, Flow, MeterFrame, StreamStatus};
use tidepool_proto::model::{
    BusOutput, CableTap, Command, EngineSettings, InputChannels, MixerConfig, OutputChannels, OutputLatency, StripSource, Target,
};

use crate::bridge::{bridge, bridge_rates, BridgeConsumer, BridgeProducer, BridgeShared};
use crate::vban;
use std::net::{Ipv4Addr, SocketAddrV4};
use crate::cables::CablePort;
use crate::delay::DelayLine;
use crate::meters::MeterBank;
use crate::keys::{KeyMap, KeyTap};
use crate::mixer::{delay_capacity, delay_frames, key_sources, rt_bus_order, rt_strip_order, strip_scalars, BusSink, Mixer, StripInput};
use crate::fx::{Chain, FxParams};
use crate::rt::{Owner, RtAlloc, RtMsg, RtStats, Trash};
use crate::win::stream::OutputQueue;
use crate::win::{self, devices, loopback, stream, ComGuard, MmcssGuard};
use crate::MAX_BLOCK;

/// Events the engine reports to its owner (the engine process main loop).
#[derive(Debug, Clone)]
pub enum EngineEvent {
    /// An audio stream stopped because of an error (device unplugged,
    /// invalidated, stalled). The owner should rebuild after a short delay.
    StreamFailed { name: String, error: String },
}

/// Devices to use where the config says "follow the Windows default", when
/// the owner decides the Windows default must not be used: right after a
/// virtual cable attaches, Windows points the default at the cable, and
/// following it would loop Tidepool's output back into itself.
#[derive(Clone, Debug, Default)]
pub struct DefaultOverride {
    pub render: Option<String>,
    pub capture: Option<String>,
}

/// Raw counters for computing statistics over an interval.
#[derive(Debug, Clone, Default)]
pub struct RawStats {
    pub blocks: u64,
    pub frames: u64,
    pub busy_ns: u64,
    pub max_ns: u64,
    pub glitches: u64,
    pub underruns: u64,
    pub overruns: u64,
}

/// Where a thread reports its stream status: a key into the status table.
/// Keys stay valid when other streams come and go (partial rebuilds).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct StatusSlot(u64);

type StatusTable = Arc<Mutex<HashMap<u64, StreamStatus>>>;

#[derive(Clone)]
struct Shared {
    /// This thread's stop flag (each stream has its own, so it can be
    /// stopped alone).
    stop: Arc<AtomicBool>,
    status: StatusTable,
    next_key: Arc<std::sync::atomic::AtomicU64>,
    events: Sender<EngineEvent>,
    sample_rate: u32,
    low_latency: bool,
    queue: OutputQueue,
}

impl Shared {
    /// A copy for a new stream thread, with its own stop flag.
    fn for_stream(&self) -> Shared {
        Shared { stop: Arc::new(AtomicBool::new(false)), ..self.clone() }
    }

    fn new_slot(&self, status: StreamStatus) -> StatusSlot {
        let key = self.next_key.fetch_add(1, Ordering::Relaxed);
        self.status.lock().unwrap().insert(key, status);
        StatusSlot(key)
    }

    fn add_input(&self, name: &str) -> StatusSlot {
        self.new_slot(StreamStatus { name: name.to_string(), ..Default::default() })
    }

    fn set_status(&self, slot: StatusSlot, f: impl FnOnce(&mut StreamStatus)) {
        if let Ok(mut st) = self.status.lock() {
            if let Some(e) = st.get_mut(&slot.0) {
                f(e);
            }
        }
    }

    fn is_ok(&self, slot: StatusSlot) -> bool {
        self.status.lock().map(|st| st.get(&slot.0).is_some_and(|s| s.ok)).unwrap_or(false)
    }

    fn fail(&self, slot: StatusSlot, name: &str, err: String) {
        self.set_status(slot, |s| {
            s.ok = false;
            s.error = Some(err.clone());
        });
        // Only report failures that weren't caused by us stopping.
        if !self.stop.load(Ordering::Relaxed) {
            let _ = self.events.send(EngineEvent::StreamFailed { name: name.to_string(), error: err });
        }
    }
}

/// What a strip's input stream is. A rebuild keeps a running stream when
/// its key is unchanged (and it's healthy), instead of reopening it.
#[derive(Clone, Debug, PartialEq)]
enum InputKey {
    Device { dev: Option<String>, channels: InputChannels },
    CableTap { endpoint: String, rate: u32, channels: InputChannels },
    CableUsb { cable: u32, channels: InputChannels },
    App { process: String },
}

#[derive(Clone, Debug, PartialEq)]
enum OutputKey {
    Main { dev: Option<String>, map: OutputChannels, exclusive: bool },
    /// `channels`: the bus's (a surround bus gets one bridge per pair).
    Device { dev: Option<String>, map: OutputChannels, exclusive: bool, channels: usize },
    Cable { cable: u32, first_channel: u16, channels: usize },
    /// The ASIO driver as the clock (no bus has this key).
    Asio { driver: String, buffer: Option<u32> },
}

/// One strip's input stream (or a placeholder when it couldn't be opened).
struct InputStream {
    strip: u32,
    /// `None` for placeholders (never reused).
    key: Option<InputKey>,
    slot: StatusSlot,
    stop: Option<Arc<AtomicBool>>,
    thread: Option<JoinHandle<()>>,
    bridge: Option<Arc<BridgeShared>>,
}

/// One bus's output stream (the main output's thread is the clock thread).
struct OutputStream {
    bus: u32,
    key: Option<OutputKey>,
    slot: StatusSlot,
    stop: Option<Arc<AtomicBool>>,
    thread: Option<JoinHandle<()>>,
    bridge: Option<Arc<BridgeShared>>,
}

/// Which strips and bus feed a cable through USB/IP packets (the links its
/// pacer holds). A cable whose signature changes is reconnected with fresh
/// bridges; an unchanged one keeps its links.
#[derive(Clone, Debug, PartialEq, Default)]
struct PortSig {
    /// Strips reading the USB/IP playback side, with their channels.
    usb_strips: Vec<(u32, InputChannels)>,
    /// Buses feeding the recording side, by first channel (one per pair).
    buses: Vec<(u32, u16)>,
}

/// A new mixer for the clock thread, plus which strip inputs and bus sinks
/// to carry over from the running mixer (old slot -> new slot). Built on the
/// control side; the clock thread only moves values and swaps.
pub struct MixerSwap {
    mixer: Mixer,
    strip_moves: Vec<(usize, usize)>,
    bus_moves: Vec<(usize, usize)>,
    /// Wait until the running mixer has faded to silence, then fade the
    /// new one in (a profile switch: nothing jumps).
    fade: bool,
}

/// The clock thread's ends of the swap queues.
struct SwapPort {
    rx: Consumer<Box<MixerSwap>>,
    back: Producer<Box<MixerSwap>>,
    /// Blocks a fading swap has waited (it goes ahead after a while even
    /// if the fade never finished, so swaps can't get stuck).
    waited: u32,
}

impl SwapPort {
    /// At a block boundary: take over a new mixer if one is waiting.
    fn poll(&mut self, mixer: &mut Mixer) {
        if let Ok(next) = self.rx.peek() {
            if next.fade && !mixer.faded_out() && self.waited < 40 {
                self.waited += 1;
                return;
            }
        }
        if let Ok(mut swap) = self.rx.pop() {
            self.waited = 0;
            if swap.fade {
                swap.mixer.fade_in();
            }
            for &(old, new) in &swap.strip_moves {
                let input = mixer.take_input(old);
                swap.mixer.put_input(new, input);
            }
            for &(old, new) in &swap.bus_moves {
                let sink = mixer.take_sink(old);
                swap.mixer.put_sink(new, sink);
            }
            // Anything still queued for the old mixer (a recording just
            // started) is applied, then a running recording moves over.
            mixer.drain_allocs();
            swap.mixer.adopt_recording(mixer);
            std::mem::swap(mixer, &mut swap.mixer);
            // The old mixer is freed on the control side. A full queue would
            // mean the control side stopped collecting; leak rather than free.
            if let Err(rtrb::PushError::Full(b)) = self.back.push(swap) {
                std::mem::forget(b);
            }
        }
    }
}

pub struct Engine {
    /// The clock thread's shared state; its stop flag stops the engine.
    base: Shared,
    /// The settings the clock and streams were opened with.
    settings: EngineSettings,
    clock: Option<JoinHandle<()>>,
    /// Stopped stream threads, joined once they've finished.
    retired: Vec<JoinHandle<()>>,
    inputs: Vec<InputStream>,
    outputs: Vec<OutputStream>,
    main_key: Option<(u32, OutputKey)>,
    msgs: Producer<RtMsg>,
    meters: Arc<MeterBank>,
    stats: Arc<RtStats>,
    strip_slots: Vec<u32>,
    bus_slots: Vec<u32>,
    allocs: Producer<RtAlloc>,
    trash: Consumer<Trash>,
    /// Effect ids in each chain the audio thread holds (to tell structural
    /// changes from parameter changes).
    rt_chains: HashMap<Owner, Vec<u32>>,
    /// Strip and bus slots the audio thread has a sidechain key tap for.
    rt_keys: Vec<Owner>,
    /// Strip processing order the audio thread uses.
    rt_strip_order: Vec<u8>,
    /// Latency compensation per [strip slot][bus slot], frames, added to
    /// the route's own delay (buses with "keep inputs in sync").
    rt_comp: Vec<Vec<usize>>,
    /// Delay-line capacity per [strip slot][bus slot], 0 = none yet.
    delay_caps: Vec<Vec<usize>>,
    /// Output delay-line capacity per bus slot, 0 = none yet.
    bus_delay_caps: Vec<usize>,
    swaps: Producer<Box<MixerSwap>>,
    swapped: Consumer<Box<MixerSwap>>,
    ports: HashMap<u32, Arc<CablePort>>,
    port_sigs: HashMap<u32, PortSig>,
    /// ASIO: what this build has and what the driver reports.
    asio: Arc<Mutex<Option<AsioStatus>>>,
    /// VBAN network threads: the sender (rebuilt with each build) and the
    /// receivers by port (kept from build to build); each VBAN stream's
    /// counters by status slot.
    vban_threads: Vec<vban::NetThread>,
    vban_rx: HashMap<u16, vban::Receiver>,
    /// The next `update` fades out, swaps, and fades in (a profile switch).
    fade_next: bool,
    net: HashMap<u64, NetInfo>,
}

/// A VBAN stream's counters and who it talks to.
struct NetInfo {
    stats: Arc<vban::NetStats>,
    incoming: bool,
    peer: String,
}

/// Latency compensation per [strip][bus], frames, for strips whose effects
/// delay them by `latency` frames: on a bus with `align_inputs`, every
/// strip routed there is delayed up to the slowest of them. Other routes: 0.
pub fn compensation(config: &MixerConfig, latency: &[usize]) -> Vec<Vec<usize>> {
    let mut out = vec![vec![0; config.buses.len()]; config.strips.len()];
    for (bi, b) in config.buses.iter().enumerate().filter(|(_, b)| b.align_inputs) {
        let routed: Vec<usize> = config.strips.iter().enumerate().filter(|(_, s)| config.effective_route(s, b).is_some()).map(|(si, _)| si).collect();
        let slowest = routed.iter().map(|&si| latency.get(si).copied().unwrap_or(0)).max().unwrap_or(0);
        for si in routed {
            out[si][bi] = slowest - latency.get(si).copied().unwrap_or(0).min(slowest);
        }
    }
    out
}

fn margin_frames(sample_rate: u32) -> usize {
    // 2 ms of safety on top of producer packet + consumer block.
    (sample_rate as usize) / 500
}

/// Everything a build produces for the new mixer.
struct Built {
    inputs: Vec<StripInput>,
    sinks: Vec<BusSink>,
    strip_moves: Vec<(usize, usize)>,
    bus_moves: Vec<(usize, usize)>,
    main: Option<(Option<String>, String, StatusSlot, OutputChannels, bool)>,
    /// Strips taking ASIO inputs and buses playing into ASIO outputs, by slot.
    asio_inputs: Vec<(usize, InputChannels)>,
    asio_outputs: Vec<(usize, OutputChannels)>,
}

/// What runs the clock thread.
enum ClockMain {
    /// No device: a timer.
    None,
    /// The main output device: id, bus name, status slot, channels, exclusive.
    Wasapi(Option<String>, String, StatusSlot, OutputChannels, bool),
    /// An ASIO driver.
    #[cfg_attr(not(feature = "asio"), allow(dead_code))]
    Asio(AsioPlan),
}

#[cfg_attr(not(feature = "asio"), allow(dead_code))]
struct AsioPlan {
    settings: tidepool_proto::model::AsioSettings,
    slot: StatusSlot,
    inputs: Vec<(usize, InputChannels)>,
    outputs: Vec<(usize, OutputChannels)>,
    status: Arc<Mutex<Option<AsioStatus>>>,
}

impl Engine {
    /// Open every device in `config` and start processing. Devices that fail
    /// to open are reported in the status (and via `events`); the rest run.
    /// `ports` are the virtual cables' engine sides, by cable id.
    pub fn start(config: &MixerConfig, events: Sender<EngineEvent>, ports: &HashMap<u32, Arc<CablePort>>, defaults: &DefaultOverride) -> Engine {
        Self::start_with(config, events, ports, defaults, false)
    }

    /// As [`Engine::start`], the output fading in from silence (15 ms): a
    /// profile switch that needed new streams.
    pub fn start_faded(config: &MixerConfig, events: Sender<EngineEvent>, ports: &HashMap<u32, Arc<CablePort>>, defaults: &DefaultOverride) -> Engine {
        Self::start_with(config, events, ports, defaults, true)
    }

    fn start_with(config: &MixerConfig, events: Sender<EngineEvent>, ports: &HashMap<u32, Arc<CablePort>>, defaults: &DefaultOverride, fade_in: bool) -> Engine {
        let sr = config.engine.sample_rate;
        let defaults = &Self::resolve_defaults(defaults);
        let base = Shared {
            stop: Arc::new(AtomicBool::new(false)),
            status: Arc::default(),
            next_key: Arc::default(),
            events,
            sample_rate: sr,
            low_latency: config.engine.low_latency,
            queue: match config.engine.output_latency {
                OutputLatency::Standard => OutputQueue::Full,
                OutputLatency::Low => OutputQueue::Low { cushion: sr / 500 },
            },
        };
        for p in ports.values() {
            p.disconnect();
        }
        let (msgs, _) = RingBuffer::new(1);
        let (allocs, _) = RingBuffer::new(1);
        let (_, trash) = RingBuffer::new(1);
        let (swaps, swap_rx) = RingBuffer::new(4);
        let (swap_back, swapped) = RingBuffer::new(4);
        let mut e = Engine {
            base,
            settings: config.engine.clone(),
            clock: None,
            retired: Vec::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            main_key: None,
            msgs,
            meters: Arc::new(MeterBank::new(&[], &[])),
            stats: Arc::new(RtStats::default()),
            strip_slots: Vec::new(),
            bus_slots: Vec::new(),
            allocs,
            trash,
            rt_chains: HashMap::new(),
            rt_keys: Vec::new(),
            rt_strip_order: Vec::new(),
            rt_comp: Vec::new(),
            delay_caps: Vec::new(),
            bus_delay_caps: Vec::new(),
            swaps,
            swapped,
            ports: HashMap::new(),
            port_sigs: HashMap::new(),
            asio: Arc::new(Mutex::new(asio_status_at_start(config))),
            vban_threads: Vec::new(),
            vban_rx: HashMap::new(),
            net: HashMap::new(),
            fade_next: false,
        };
        let built = e.build(config, ports, defaults);
        let mut mixer = e.make_mixer(config, built.inputs, built.sinks);
        if fade_in {
            mixer.fade_in();
        }
        let (sh, st, port) = (e.base.clone(), e.stats.clone(), SwapPort { rx: swap_rx, back: swap_back, waited: 0 });
        let main = match (&config.engine.asio, built.main) {
            (Some(settings), _) => {
                let slot = e.base.new_slot(StreamStatus { name: format!("ASIO: {}", settings.driver), clock_master: true, ..Default::default() });
                ClockMain::Asio(AsioPlan { settings: settings.clone(), slot, inputs: built.asio_inputs, outputs: built.asio_outputs, status: e.asio.clone() })
            }
            (None, Some((dev, name, slot, map, exclusive))) => ClockMain::Wasapi(dev, name, slot, map, exclusive),
            (None, None) => ClockMain::None,
        };
        e.clock = Some(spawn("tp-clock", move || clock_thread(sh, st, mixer, main, port)));
        e
    }

    /// Make the next `update` click-free whatever changes: the output fades
    /// to silence (15 ms), the new mixer takes over, and it fades in.
    pub fn fade_next(&mut self) {
        self.fade_next = true;
    }

    /// Fade the output to silence now (15 ms), before stopping this engine
    /// for one started with [`Engine::start_faded`].
    pub fn fade_out(&mut self) {
        let _ = self.msgs.push(RtMsg::Fade { to: 0.0 });
    }

    /// Bring the running engine in line with `config` without reopening
    /// streams that didn't change. Returns false when that isn't possible
    /// (engine settings or the clock device changed): the caller then stops
    /// this engine and starts a new one.
    pub fn update(&mut self, config: &MixerConfig, ports: &HashMap<u32, Arc<CablePort>>, defaults: &DefaultOverride) -> bool {
        self.collect_garbage();
        let defaults = &Self::resolve_defaults(defaults);
        if config.engine != self.settings || Self::main_key(config, defaults) != self.main_key {
            return false;
        }
        // An ASIO clock takes its routing when it starts: any structural
        // change restarts it.
        if config.engine.asio.is_some() {
            return false;
        }
        if let Some((_, _)) = &self.main_key {
            // A main output that failed needs its clock thread restarted.
            let main_ok = self.outputs.iter().any(|o| matches!(o.key, Some(OutputKey::Main { .. })) && self.base.is_ok(o.slot));
            if !main_ok {
                return false;
            }
        }
        // A profile switch: the running mixer fades out first (its queue,
        // before the new mixer gets one).
        let fade = std::mem::take(&mut self.fade_next);
        if fade {
            let _ = self.msgs.push(RtMsg::Fade { to: 0.0 });
        }
        let built = self.build(config, ports, defaults);
        let mixer = self.make_mixer(config, built.inputs, built.sinks);
        let swap = Box::new(MixerSwap { mixer, strip_moves: built.strip_moves, bus_moves: built.bus_moves, fade });
        if self.swaps.push(swap).is_err() {
            // The clock thread isn't taking swaps (stalled): start over.
            return false;
        }
        true
    }

    /// "Follow the Windows default" resolved to the current default device,
    /// so a changed default changes the stream's key (and reopens it).
    fn resolve_defaults(defaults: &DefaultOverride) -> DefaultOverride {
        let en = devices::enumerator().ok();
        let current = |flow| en.as_ref().and_then(|e| devices::default_id(e, flow));
        DefaultOverride {
            render: defaults.render.clone().or_else(|| current(Flow::Render)),
            capture: defaults.capture.clone().or_else(|| current(Flow::Capture)),
        }
    }

    fn main_key(config: &MixerConfig, defaults: &DefaultOverride) -> Option<(u32, OutputKey)> {
        if let Some(a) = &config.engine.asio {
            return Some((u32::MAX, OutputKey::Asio { driver: a.driver.clone(), buffer: a.buffer_frames }));
        }
        config.buses.iter().find_map(|b| match &b.output {
            BusOutput::Device { device_id, channels } => {
                Some((b.id, OutputKey::Main { dev: device_id.clone().or_else(|| defaults.render.clone()), map: *channels, exclusive: b.exclusive }))
            }
            _ => None,
        })
    }

    fn make_mixer(&mut self, config: &MixerConfig, inputs: Vec<StripInput>, sinks: Vec<BusSink>) -> Mixer {
        let sr = self.base.sample_rate;
        let strip_slots: Vec<u32> = config.strips.iter().map(|s| s.id).collect();
        let bus_slots: Vec<u32> = config.buses.iter().map(|b| b.id).collect();
        let meters = Arc::new(MeterBank::new(&strip_slots, &bus_slots));
        let (msgs, rx) = RingBuffer::new(1024);
        let (allocs, alloc_rx) = RingBuffer::new(64);
        let (trash_tx, trash) = RingBuffer::new(256);
        let mixer = Mixer::new(sr, config, inputs, sinks, rx, meters.clone()).with_alloc_queues(alloc_rx, trash_tx);
        self.delay_caps = mixer.delay_capacities();
        // The new mixer's routes have their own delays only; `align` adds
        // any compensation again.
        self.rt_comp = vec![vec![0; config.buses.len()]; config.strips.len()];
        self.bus_delay_caps = mixer.bus_delay_capacities();
        // The new mixer's chains are built from this config.
        self.rt_chains = config
            .strips
            .iter()
            .enumerate()
            .map(|(i, s)| (Owner::Strip(i as u16), s.effects.iter().map(|e| e.id).collect()))
            .chain(config.buses.iter().enumerate().map(|(i, b)| (Owner::Bus(i as u16), b.effects.iter().map(|e| e.id).collect())))
            .collect();
        // And its key taps and strip order.
        self.rt_keys = key_sources(config, &KeyMap { strips: &strip_slots, buses: &bus_slots });
        let (order, len) = rt_strip_order(config);
        self.rt_strip_order = order[..len as usize].to_vec();
        self.strip_slots = strip_slots;
        self.bus_slots = bus_slots;
        self.meters = meters;
        self.msgs = msgs;
        self.allocs = allocs;
        // Lines swapped out of the old mixer still come back on the old
        // queue until the swap; collect it once more, then replace it.
        while self.trash.pop().is_ok() {}
        self.trash = trash;
        mixer
    }

    fn input_key(s: &tidepool_proto::model::StripConfig, config: &MixerConfig, ports: &HashMap<u32, Arc<CablePort>>, defaults: &DefaultOverride) -> Option<InputKey> {
        match &s.source {
            StripSource::Asio { .. } | StripSource::Vban { .. } => None,
            StripSource::Input { device_id, channels } => {
                Some(InputKey::Device { dev: device_id.clone().or_else(|| defaults.capture.clone()), channels: *channels })
            }
            StripSource::Cable { cable, channels } => {
                let (port, cfg) = (ports.get(cable)?, config.virtual_devices.cable(*cable)?);
                let channels = *channels;
                Some(match (cfg.tap, port.playback_endpoint()) {
                    (CableTap::Loopback, Some(endpoint)) => InputKey::CableTap { endpoint, rate: port.rate, channels },
                    _ => InputKey::CableUsb { cable: *cable, channels },
                })
            }
            StripSource::App { process } => Some(InputKey::App { process: process.clone() }),
            StripSource::Tone { .. } | StripSource::None => None,
        }
    }

    /// Open (or keep) every stream `config` needs, and collect the inputs and
    /// sinks for a new mixer. Streams no longer needed are stopped.
    fn build(&mut self, config: &MixerConfig, ports: &HashMap<u32, Arc<CablePort>>, defaults: &DefaultOverride) -> Built {
        let sr = self.base.sample_rate;
        let old_strip_slot = |id: u32, slots: &[u32]| slots.iter().position(|&s| s == id);
        let mut old_inputs: HashMap<u32, InputStream> = self.inputs.drain(..).map(|i| (i.strip, i)).collect();
        let mut old_outputs: HashMap<u32, OutputStream> = self.outputs.drain(..).map(|o| (o.bus, o)).collect();

        // Which cables' USB/IP links change.
        let mut new_sigs: HashMap<u32, PortSig> = HashMap::new();
        for s in &config.strips {
            if let Some(InputKey::CableUsb { cable, channels }) = Self::input_key(s, config, ports, defaults) {
                new_sigs.entry(cable).or_default().usb_strips.push((s.id, channels));
            }
        }
        // One bus per channel pair: the first one in display order wins.
        for b in &config.buses {
            if let BusOutput::Cable { cable, first_channel } = b.output {
                // A surround bus takes several pairs, all or none.
                let pairs: Vec<u16> = (0..b.layout.channels() as u16 / 2).map(|k| first_channel + 2 * k).collect();
                let fits = ports.get(&cable).is_some_and(|p| first_channel as usize + b.layout.channels() <= p.channels);
                let sig = new_sigs.entry(cable).or_default();
                if fits && !pairs.iter().any(|f| sig.buses.iter().any(|(_, g)| g == f)) {
                    sig.buses.extend(pairs.iter().map(|&f| (b.id, f)));
                }
            }
        }
        let port_kept = |cable: u32| {
            self.port_sigs.get(&cable) == new_sigs.get(&cable) && self.ports.get(&cable).zip(ports.get(&cable)).is_some_and(|(a, b)| Arc::ptr_eq(a, b))
        };
        let kept_ports: Vec<u32> = new_sigs.keys().copied().filter(|&c| port_kept(c)).collect();
        let mut cable_strips: HashMap<u32, Vec<(BridgeProducer, InputChannels)>> = HashMap::new();
        let mut cable_buses: HashMap<u32, Vec<(u16, BridgeConsumer)>> = HashMap::new();

        let mut built = Built { inputs: Vec::new(), sinks: Vec::new(), strip_moves: Vec::new(), bus_moves: Vec::new(), main: None, asio_inputs: Vec::new(), asio_outputs: Vec::new() };
        // VBAN: the previous build's sender stops; this build's starts below
        // (receivers carry on with this build's routes).
        for t in self.vban_threads.drain(..) {
            t.stop.store(true, Ordering::SeqCst);
            self.retired.push(t.thread);
        }
        self.net.clear();
        let mut vban_in: HashMap<u16, (Vec<vban::InRoute>, Vec<StatusSlot>)> = HashMap::new();
        let mut vban_out: (Vec<vban::OutRoute>, Vec<StatusSlot>) = (Vec::new(), Vec::new());
        let asio_on = cfg!(feature = "asio") && config.engine.asio.is_some();
        let mut inputs = Vec::new();
        for (ni, s) in config.strips.iter().enumerate() {
            if let StripSource::Vban { stream } = &s.source {
                if let Some(old) = old_inputs.remove(&s.id) {
                    self.retire_input(old);
                }
                let slot = self.base.new_slot(StreamStatus { name: s.name.clone(), ..Default::default() });
                let inc = config.vban.incoming.iter().find(|i| i.id == *stream);
                let mut bridge_shared = None;
                match inc.filter(|_| config.vban.enabled) {
                    Some(inc) => {
                        let (prod, cons) = bridge_rates(sr, sr, sr as usize, margin_frames(sr), win::now_ns);
                        bridge_shared = Some(prod.shared().clone());
                        let stats = vban::NetStats::new();
                        let from: Ipv4Addr = inc.from.parse().unwrap_or(Ipv4Addr::LOCALHOST);
                        let e = vban_in.entry(inc.port).or_default();
                        e.0.push(vban::InRoute { from, name: inc.name.clone(), prod, stats: stats.clone(), last_counter: None });
                        e.1.push(slot);
                        self.net.insert(slot.0, NetInfo { stats, incoming: true, peer: format!("\"{}\" from {}", inc.name, inc.from) });
                        self.base.set_status(slot, |st| st.name = format!("{} ← VBAN \"{}\" from {}", s.name, inc.name, inc.from));
                        built.inputs.push(StripInput::Bridge(cons));
                    }
                    None => {
                        let why = if config.vban.enabled { "that VBAN stream is gone" } else { "network audio (VBAN) is off (Audio page)" };
                        self.base.set_status(slot, |st| st.error = Some(why.into()));
                        built.inputs.push(StripInput::None);
                    }
                }
                inputs.push(InputStream { strip: s.id, key: None, slot, stop: None, thread: None, bridge: bridge_shared });
                continue;
            }
            let key = Self::input_key(s, config, ports, defaults);
            let has_stream = matches!(s.source, StripSource::Input { .. } | StripSource::Cable { .. } | StripSource::App { .. });
            if !has_stream {
                built.inputs.push(match &s.source {
                    StripSource::Tone { freq, level_db } => StripInput::Tone {
                        phase: 0.0,
                        inc: std::f32::consts::TAU * freq.clamp(10.0, sr as f32 / 2.0 - 1.0) / sr as f32,
                        amp: tidepool_dsp::db_to_lin(level_db.clamp(-80.0, 0.0)),
                    },
                    StripSource::Asio { channels } if asio_on => {
                        built.asio_inputs.push((ni, *channels));
                        StripInput::Direct(vec![0.0; MAX_BLOCK * 2])
                    }
                    _ => StripInput::None,
                });
                continue;
            }
            // Keep a healthy stream whose key didn't change.
            if let Some(old) = old_inputs.remove(&s.id) {
                let usb_ok = match &key {
                    Some(InputKey::CableUsb { cable, .. }) => kept_ports.contains(cable),
                    _ => true,
                };
                let alive = old.thread.as_ref().is_none_or(|t| !t.is_finished());
                if old.key.is_some() && old.key == key && usb_ok && alive && self.base.is_ok(old.slot) {
                    if let Some(oi) = old_strip_slot(s.id, &self.strip_slots) {
                        built.strip_moves.push((oi, ni));
                    }
                    self.base.set_status(old.slot, |st| {
                        let dev = st.name.split_once(" → ").map(|(_, d)| d.to_string()).unwrap_or_default();
                        st.name = if dev.is_empty() { s.name.clone() } else { format!("{} → {dev}", s.name) };
                    });
                    built.inputs.push(StripInput::None); // replaced by the moved input
                    inputs.push(old);
                    continue;
                }
                self.retire_input(old);
            }
            let sh = self.base.for_stream();
            let slot = sh.add_input(&s.name);
            let stop = sh.stop.clone();
            let mut stream = InputStream { strip: s.id, key: key.clone(), slot, stop: Some(stop), thread: None, bridge: None };
            match (&s.source, key) {
                (StripSource::Input { .. }, Some(InputKey::Device { dev, channels })) => {
                    let (prod, cons) = bridge(sr, sr as usize, margin_frames(sr), win::now_ns);
                    stream.bridge = Some(prod.shared().clone());
                    let name = s.name.clone();
                    stream.thread = Some(spawn("tp-capture", move || capture_thread(sh, slot, name, dev, channels, prod)));
                    built.inputs.push(StripInput::Bridge(cons));
                }
                (StripSource::Cable { cable, .. }, Some(k)) => {
                    let port = &ports[cable];
                    let (prod, cons) = bridge_rates(port.rate, sr, port.rate as usize, margin_frames(port.rate), win::now_ns);
                    stream.bridge = Some(prod.shared().clone());
                    let cname = config.virtual_devices.cable(*cable).map(|c| c.name.clone()).unwrap_or_default();
                    match k {
                        InputKey::CableTap { endpoint, rate, channels } => {
                            let name = s.name.clone();
                            stream.thread = Some(spawn("tp-cable-tap", move || cable_tap_thread(sh, slot, name, endpoint, rate, channels, prod)));
                        }
                        InputKey::CableUsb { channels, .. } => {
                            // USB/IP packets (also the fallback until Windows
                            // has created the cable's endpoint).
                            let per_ms = port.frames_per_ms();
                            sh.set_status(slot, |st| {
                                st.ok = true;
                                st.name = format!("{} → {cname} (USB/IP)", s.name);
                                st.period_frames = per_ms;
                            });
                            cable_strips.entry(*cable).or_default().push((prod, channels));
                        }
                        _ => {}
                    }
                    built.inputs.push(StripInput::Bridge(cons));
                }
                (StripSource::Cable { .. }, None) => {
                    sh.fail(slot, &s.name, "virtual cable not available".into());
                    stream.key = None;
                    built.inputs.push(StripInput::None);
                }
                (StripSource::App { .. }, Some(InputKey::App { process })) => {
                    let (prod, cons) = bridge(sr, sr as usize, margin_frames(sr), win::now_ns);
                    stream.bridge = Some(prod.shared().clone());
                    let name = s.name.clone();
                    stream.thread = Some(spawn("tp-app", move || app_capture_thread(sh, slot, name, process, prod)));
                    built.inputs.push(StripInput::Bridge(cons));
                }
                _ => built.inputs.push(StripInput::None),
            }
            inputs.push(stream);
        }
        for (_, old) in old_inputs.drain() {
            self.retire_input(old);
        }
        self.inputs = inputs;

        let main = Self::main_key(config, defaults);
        let mut outputs = Vec::new();
        for (ni, b) in config.buses.iter().enumerate() {
            let is_main = main.as_ref().is_some_and(|(id, _)| *id == b.id);
            // Outputs the engine feeds itself (VBAN, ASIO): a status each, no stream.
            if let BusOutput::Vban { stream } = &b.output {
                if let Some(old) = old_outputs.remove(&b.id) {
                    self.retire_output(old);
                }
                let slot = self.base.new_slot(StreamStatus { name: b.name.clone(), ..Default::default() });
                let out = config.vban.outgoing.iter().find(|o| o.id == *stream);
                match out.filter(|_| config.vban.enabled) {
                    Some(o) => {
                        let (prod, cons) = RingBuffer::new(sr as usize);
                        let stats = vban::NetStats::new();
                        let to = SocketAddrV4::new(o.to.parse().unwrap_or(Ipv4Addr::LOCALHOST), o.port);
                        vban_out.0.push(vban::OutRoute { to, name: o.name.clone(), format: o.format, ring: cons, stats: stats.clone() });
                        vban_out.1.push(slot);
                        self.net.insert(slot.0, NetInfo { stats, incoming: false, peer: format!("\"{}\" to {to}", o.name) });
                        self.base.set_status(slot, |st| st.name = format!("{} → VBAN \"{}\" to {to}", b.name, o.name));
                        built.sinks.push(BusSink::Net(prod));
                    }
                    None => {
                        let why = if config.vban.enabled { "that VBAN stream is gone" } else { "network audio (VBAN) is off (Audio page)" };
                        self.base.set_status(slot, |st| st.error = Some(why.into()));
                        built.sinks.push(BusSink::None);
                    }
                }
                outputs.push(OutputStream { bus: b.id, key: None, slot, stop: None, thread: None, bridge: None });
                continue;
            }
            if let BusOutput::Asio { channels } = &b.output {
                if let Some(old) = old_outputs.remove(&b.id) {
                    self.retire_output(old);
                }
                let slot = self.base.new_slot(StreamStatus { name: format!("{} → ASIO", b.name), ok: asio_on, ..Default::default() });
                if asio_on {
                    built.asio_outputs.push((ni, *channels));
                } else {
                    let why = if cfg!(feature = "asio") { "no ASIO driver is chosen (Audio page)" } else { "this build has no ASIO support" };
                    self.base.set_status(slot, |st| st.error = Some(why.into()));
                }
                built.sinks.push(BusSink::None);
                outputs.push(OutputStream { bus: b.id, key: None, slot, stop: None, thread: None, bridge: None });
                continue;
            }
            let key = match &b.output {
                BusOutput::Device { device_id, channels } => {
                    let dev = device_id.clone().or_else(|| defaults.render.clone());
                    let (map, exclusive) = (*channels, b.exclusive);
                    Some(if is_main { OutputKey::Main { dev, map, exclusive } } else { OutputKey::Device { dev, map, exclusive, channels: b.layout.channels() } })
                }
                BusOutput::Cable { cable, first_channel } => Some(OutputKey::Cable { cable: *cable, first_channel: *first_channel, channels: b.layout.channels() }),
                BusOutput::Asio { .. } | BusOutput::Vban { .. } => None,
                BusOutput::None => None,
            };
            let Some(key) = key else {
                if let Some(old) = old_outputs.remove(&b.id) {
                    self.retire_output(old);
                }
                built.sinks.push(BusSink::None);
                continue;
            };
            if let Some(old) = old_outputs.remove(&b.id) {
                let cable_ok = match &key {
                    OutputKey::Cable { cable, .. } => kept_ports.contains(cable) && new_sigs.get(cable).is_some_and(|s| s.buses.iter().any(|&(id, _)| id == b.id)),
                    _ => true,
                };
                let alive = old.thread.as_ref().is_none_or(|t| !t.is_finished());
                if old.key.as_ref() == Some(&key) && cable_ok && alive && self.base.is_ok(old.slot) {
                    if is_main {
                        built.sinks.push(BusSink::Main);
                    } else {
                        if let Some(oi) = old_strip_slot(b.id, &self.bus_slots) {
                            built.bus_moves.push((oi, ni));
                        }
                        built.sinks.push(BusSink::None); // replaced by the moved sink
                    }
                    self.base.set_status(old.slot, |st| {
                        let dev = st.name.split_once(" → ").map(|(_, d)| d.to_string()).unwrap_or_default();
                        st.name = if dev.is_empty() { b.name.clone() } else { format!("{} → {dev}", b.name) };
                    });
                    outputs.push(old);
                    continue;
                }
                self.retire_output(old);
            }
            let status = StreamStatus { name: b.name.clone(), clock_master: is_main, ..Default::default() };
            match key.clone() {
                OutputKey::Asio { .. } => continue, // never a bus's key
                OutputKey::Main { dev, map, exclusive } => {
                    let slot = self.base.new_slot(status);
                    built.main = Some((dev, b.name.clone(), slot, map, exclusive));
                    built.sinks.push(BusSink::Main);
                    outputs.push(OutputStream { bus: b.id, key: Some(key), slot, stop: None, thread: None, bridge: None });
                }
                OutputKey::Device { dev, map, exclusive, channels } => {
                    let sh = self.base.for_stream();
                    let slot = sh.new_slot(status);
                    // One bridge per channel pair (a stereo bus has one).
                    let (mut prods, mut conss): (Vec<BridgeProducer>, Vec<BridgeConsumer>) = (0..channels.max(2) / 2).map(|_| bridge(sr, sr as usize, margin_frames(sr), win::now_ns)).unzip();
                    let br = prods[0].shared().clone();
                    let (stop, name) = (sh.stop.clone(), b.name.clone());
                    let sink = if prods.len() == 1 { BusSink::Bridge(prods.remove(0)) } else { BusSink::Pairs(prods) };
                    let cons = std::mem::take(&mut conss);
                    let thread = spawn("tp-output", move || secondary_output_thread(sh, slot, name, dev, map, exclusive, cons));
                    built.sinks.push(sink);
                    outputs.push(OutputStream { bus: b.id, key: Some(key), slot, stop: Some(stop), thread: Some(thread), bridge: Some(br) });
                }
                OutputKey::Cable { cable, first_channel, channels } => {
                    let slot = self.base.new_slot(status);
                    let cfg = config.virtual_devices.cable(cable);
                    let problem = match (ports.get(&cable), cfg) {
                        (Some(p), Some(c)) if first_channel as usize + channels.max(2) > p.channels => Some(format!("{} has {} channels", c.name, p.channels)),
                        (Some(_), Some(_)) if !new_sigs.get(&cable).is_some_and(|s| s.buses.iter().any(|&(id, _)| id == b.id)) => {
                            Some(format!("another bus already feeds channels {}-{} of this cable", first_channel + 1, first_channel + 2))
                        }
                        (Some(_), Some(_)) => None,
                        _ => Some("virtual cable not available".to_string()),
                    };
                    if let Some(p) = problem {
                        self.base.fail(slot, &b.name, p);
                        built.sinks.push(BusSink::None);
                        outputs.push(OutputStream { bus: b.id, key: None, slot, stop: None, thread: None, bridge: None });
                        continue;
                    }
                    let port = &ports[&cable];
                    let (mut prods, conss): (Vec<BridgeProducer>, Vec<BridgeConsumer>) = (0..channels.max(2) / 2).map(|_| bridge_rates(sr, port.rate, sr as usize, margin_frames(sr), win::now_ns)).unzip();
                    let br = prods[0].shared().clone();
                    let cname = cfg.map(|c| c.name.clone()).unwrap_or_default();
                    let endpoint = port.recording_endpoint().unwrap_or_default();
                    let pair = if port.channels > 2 { format!(" ch {}-{}", first_channel + 1, first_channel as usize + channels.max(2)) } else { String::new() };
                    let per_ms = port.frames_per_ms();
                    let label = port.recording_label();
                    self.base.set_status(slot, |st| {
                        st.ok = true;
                        st.name = format!("{} → {label} ({cname}){pair}", b.name);
                        st.device_id = endpoint;
                        st.period_frames = per_ms;
                    });
                    for (k, cons) in conss.into_iter().enumerate() {
                        cable_buses.entry(cable).or_default().push((first_channel + 2 * k as u16, cons));
                    }
                    built.sinks.push(if prods.len() == 1 { BusSink::Bridge(prods.remove(0)) } else { BusSink::Pairs(prods) });
                    outputs.push(OutputStream { bus: b.id, key: Some(key), slot, stop: None, thread: None, bridge: Some(br) });
                }
            }
        }
        // This build's VBAN threads: a receiver per port (the last build's,
        // given the new routes, so the port is never let go), one sender.
        let mut old_rx = std::mem::take(&mut self.vban_rx);
        for (port, (routes, slots)) in vban_in {
            let routes = match old_rx.remove(&port) {
                Some(rx) if rx.bind == vban::bind_addr(&routes) => match rx.reroute(routes) {
                    Ok(()) => {
                        self.vban_rx.insert(port, rx);
                        continue;
                    }
                    // Its thread has ended: start another.
                    Err(routes) => {
                        self.retired.push(rx.net.thread);
                        routes
                    }
                },
                // Another address (a stream from the network now, or only
                // streams from this PC): wait for the old socket to let the
                // port go (≤ 0.2 s; rare).
                Some(rx) => {
                    rx.net.stop.store(true, Ordering::SeqCst);
                    let _ = rx.net.thread.join();
                    routes
                }
                None => routes,
            };
            match vban::spawn_receiver(port, routes, sr) {
                Ok(rx) => {
                    self.vban_rx.insert(port, rx);
                }
                Err(e) => {
                    for s in slots {
                        self.base.set_status(s, |st| st.error = Some(format!("couldn't listen on UDP port {port}: {e}")));
                    }
                }
            }
        }
        // Ports no stream uses any more.
        for (_, rx) in old_rx {
            rx.net.stop.store(true, Ordering::SeqCst);
            self.retired.push(rx.net.thread);
        }
        if !vban_out.0.is_empty() {
            match vban::spawn_sender(vban_out.0, sr) {
                Ok(t) => self.vban_threads.push(t),
                Err(e) => {
                    for s in vban_out.1 {
                        self.base.set_status(s, |st| st.error = Some(format!("couldn't open a UDP socket: {e}")));
                    }
                }
            }
        }
        for (_, old) in old_outputs.drain() {
            self.retire_output(old);
        }
        self.outputs = outputs;
        self.main_key = main;

        // Reconnect cables whose links changed; disconnect unused ones.
        for (id, port) in &self.ports {
            if !new_sigs.contains_key(id) {
                port.disconnect();
            }
        }
        for (id, sig) in &new_sigs {
            if kept_ports.contains(id) {
                continue;
            }
            if let Some(port) = ports.get(id) {
                let _ = sig;
                port.connect(cable_strips.remove(id).unwrap_or_default(), cable_buses.remove(id).unwrap_or_default());
            }
        }
        self.ports = ports.iter().filter(|(id, _)| new_sigs.contains_key(id)).map(|(id, p)| (*id, p.clone())).collect();
        self.port_sigs = new_sigs;
        built
    }

    fn retire_input(&mut self, s: InputStream) {
        if let Some(stop) = &s.stop {
            stop.store(true, Ordering::SeqCst);
        }
        if let Some(t) = s.thread {
            self.retired.push(t);
        }
        self.base.status.lock().unwrap().remove(&s.slot.0);
    }

    fn retire_output(&mut self, s: OutputStream) {
        if let Some(stop) = &s.stop {
            stop.store(true, Ordering::SeqCst);
        }
        if let Some(t) = s.thread {
            self.retired.push(t);
        }
        self.base.status.lock().unwrap().remove(&s.slot.0);
    }

    /// Free what the audio thread has handed back (delay lines, old mixers)
    /// and join stream threads that have finished.
    pub fn collect_garbage(&mut self) {
        while self.trash.pop().is_ok() {}
        while self.swapped.pop().is_ok() {}
        let (done, running): (Vec<_>, Vec<_>) = self.retired.drain(..).partition(|t| t.is_finished());
        for t in done {
            let _ = t.join();
        }
        self.retired = running;
    }

    /// Stop all audio threads and wait for them.
    pub fn stop(&mut self) {
        self.base.stop.store(true, Ordering::SeqCst);
        for t in self.vban_threads.drain(..).chain(self.vban_rx.drain().map(|(_, rx)| rx.net)) {
            t.stop.store(true, Ordering::SeqCst);
            self.retired.push(t.thread);
        }
        for s in &self.inputs {
            if let Some(stop) = &s.stop {
                stop.store(true, Ordering::SeqCst);
            }
        }
        for s in &self.outputs {
            if let Some(stop) = &s.stop {
                stop.store(true, Ordering::SeqCst);
            }
        }
        for p in self.ports.values() {
            p.disconnect();
        }
        let threads: Vec<JoinHandle<()>> = self
            .inputs
            .iter_mut()
            .filter_map(|s| s.thread.take())
            .chain(self.outputs.iter_mut().filter_map(|s| s.thread.take()))
            .chain(self.retired.drain(..))
            .chain(self.clock.take())
            .collect();
        for t in threads {
            let _ = t.join();
        }
    }

    /// Keep inputs in sync on buses that ask for it: each route into such a
    /// bus is delayed by how much less its strip's effects delay than the
    /// slowest strip routed there (measured on the audio thread, so it
    /// follows effects being switched on and off). Cheap; called often.
    pub fn align(&mut self, config: &MixerConfig) {
        let any = config.buses.iter().any(|b| b.align_inputs) || self.rt_comp.iter().flatten().any(|&c| c > 0);
        // Only while the mixer's slots are the config's (a rebuild is on its
        // way otherwise, and starts from no compensation).
        let same = config.strips.iter().map(|s| s.id).eq(self.strip_slots.iter().copied()) && config.buses.iter().map(|b| b.id).eq(self.bus_slots.iter().copied());
        if !any || !same || self.rt_comp.len() != config.strips.len() {
            return;
        }
        let lat: Vec<usize> = (0..config.strips.len()).map(|si| self.meters.strip_fx.get(si).map_or(0, |m| m.latency())).collect();
        let want = compensation(config, &lat);
        for (si, s) in config.strips.iter().enumerate() {
            for (bi, b) in config.buses.iter().enumerate() {
                let w = want[si][bi];
                if self.rt_comp[si].get(bi).copied() != Some(w) {
                    if let Some(c) = self.rt_comp[si].get_mut(bi) {
                        *c = w;
                    }
                    let ms = config.effective_route(s, b).map(|r| r.delay_ms).unwrap_or(0.0);
                    self.route_delay(si as u16, bi as u16, ms);
                }
            }
        }
    }

    /// Compensation currently added to strip slot `si`'s route to bus `bi`.
    pub fn route_compensation(&self, si: usize, bi: usize) -> usize {
        self.rt_comp.get(si).and_then(|r| r.get(bi)).copied().unwrap_or(0)
    }

    /// Set a route's delay (its own, plus any compensation): in place if it
    /// already has a delay line, else by handing the audio thread a new one
    /// (allocated here).
    fn route_delay(&mut self, si: u16, bi: u16, ms: f32) {
        let sr = self.base.sample_rate;
        let frames = (delay_frames(ms, sr) + self.route_compensation(si as usize, bi as usize)).min(delay_capacity(sr));
        let cap = self.delay_caps.get(si as usize).and_then(|r| r.get(bi as usize)).copied().unwrap_or(0);
        if cap >= frames && cap > 0 {
            let _ = self.msgs.push(RtMsg::RouteDelay { strip: si, bus: bi, frames: frames as u32 });
        } else if frames > 0 {
            let line = Box::new(DelayLine::new(delay_capacity(sr), frames, sr));
            let cap = line.capacity();
            if self.allocs.push(RtAlloc::RouteDelay { strip: si, bus: bi, line }).is_ok() {
                if let Some(c) = self.delay_caps.get_mut(si as usize).and_then(|r| r.get_mut(bi as usize)) {
                    *c = cap;
                }
            }
        }
    }

    /// Forward a parameter change (one that doesn't need streams reopened).
    /// `config` is the state after the command was applied.
    pub fn apply(&mut self, config: &MixerConfig, cmd: &Command) {
        self.collect_garbage();
        let strip_slot = |id: u32| self.strip_slots.iter().position(|&s| s == id).map(|i| i as u16);
        let bus_slot = |id: u32| self.bus_slots.iter().position(|&b| b == id).map(|i| i as u16);
        let mut out: Vec<RtMsg> = Vec::new();
        // Strip -> bus pairs whose effective route must be re-sent.
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        let mut sends_changed = false;
        let mut bus_delay: Option<(u16, f32, usize)> = None;
        let mut chain: Option<Target> = None;
        match cmd {
            Command::SetRouteDelay { strip, bus, .. }
            | Command::SetRouteOptions { strip, bus, .. }
            | Command::SetRoutePosition { strip, bus, .. }
            | Command::SetRoute { strip, bus, .. } => {
                pairs.push((*strip, *bus));
            }
            Command::SetMixMinus { bus, .. } => pairs.extend(config.strips.iter().map(|s| (s.id, *bus))),
            Command::SetBusSend { .. } => sends_changed = true,
            Command::SetBusDelay { bus, .. } => {
                if let (Some(slot), Some(b)) = (bus_slot(*bus), config.bus(*bus)) {
                    bus_delay = Some((slot, b.delay_ms, b.layout.channels()));
                }
            }
            Command::SetBusMono { bus, .. } => {
                if let (Some(slot), Some(b)) = (bus_slot(*bus), config.bus(*bus)) {
                    out.push(RtMsg::BusMono { slot, on: b.mono });
                }
            }
            Command::SetGain { strip, .. }
            | Command::SetFader { strip, .. }
            | Command::SetPan { strip, .. }
            | Command::SetMute { strip, .. }
            | Command::SetSolo { strip, .. }
            | Command::SetMono { strip, .. }
            | Command::SetInvert { strip, .. } => {
                if let (Some(slot), Some(s)) = (strip_slot(*strip), config.strip(*strip)) {
                    out.push(RtMsg::Strip { slot, p: strip_scalars(s) });
                }
            }
            Command::SetGate { strip, .. } | Command::SetComp { strip, .. } => chain = Some(Target::Strip(*strip)),
            Command::SetEq { target, .. }
            | Command::SetEqBand { target, .. }
            | Command::SetEqEnabled { target, .. }
            | Command::AddEffect { target, .. }
            | Command::AddPlugin { target, .. }
            | Command::RemoveEffect { target, .. }
            | Command::MoveEffect { target, .. }
            | Command::DuplicateEffect { target, .. }
            | Command::SetEffectEnabled { target, .. }
            | Command::SetEffectMix { target, .. }
            | Command::SetEffectParam { target, .. }
            | Command::SetEffect { target, .. }
            | Command::SetChainBypass { target, .. }
            | Command::SetEffectKey { target, .. }
            | Command::LoadEffectPreset { target, .. }
            | Command::AddEffectFromPreset { target, .. }
            | Command::LoadChainPreset { target, .. } => chain = Some(*target),
            Command::SetBusFader { bus, .. } | Command::SetBusMute { bus, .. } | Command::SetBusLimiter { bus, .. } => {
                if let (Some(slot), Some(b)) = (bus_slot(*bus), config.bus(*bus)) {
                    out.push(RtMsg::Bus { slot, fader_db: b.fader_db, mute: b.mute, limiter: b.limiter });
                }
            }
            // Cosmetic: nothing for the audio thread.
            Command::SetStripName { .. }
            | Command::SetStripColor { .. }
            | Command::SetBusName { .. }
            | Command::SetBusColor { .. }
            | Command::MoveStrip { .. } => {}
            // Structural: the owner rebuilds the engine instead.
            _ => {}
        }
        // Effective routes (own route, or mix-minus) for the affected pairs.
        let mut delays = Vec::new();
        for (sid, bid) in pairs {
            let (Some(si), Some(bi), Some(s), Some(b)) = (strip_slot(sid), bus_slot(bid), config.strip(sid), config.bus(bid)) else {
                continue;
            };
            let r = config.effective_route(s, b);
            out.push(RtMsg::Route { strip: si, bus: bi, gain_db: r.map(|r| r.level_db) });
            out.push(RtMsg::RouteOpts {
                strip: si,
                bus: bi,
                pre_fader: r.is_some_and(|r| r.pre_fader),
                channels: r.map(|r| r.channels).unwrap_or_default(),
                position: r.map(|r| r.position).unwrap_or_default(),
            });
            delays.push((si, bi, r.map(|r| r.delay_ms).unwrap_or(0.0)));
        }
        if sends_changed {
            for (fi, from) in config.buses.iter().enumerate() {
                for (ti, to) in config.buses.iter().enumerate() {
                    if fi != ti {
                        out.push(RtMsg::BusSend { from: fi as u16, to: ti as u16, gain_db: from.send(to.id).map(|s| s.level_db) });
                    }
                }
            }
            let (order, len) = rt_bus_order(config);
            out.push(RtMsg::BusOrder { order, len });
        }
        for m in out {
            // A full queue means the audio thread is stalled; dropping a
            // parameter update is better than blocking the control side.
            let _ = self.msgs.push(m);
        }
        for (si, bi, ms) in delays {
            self.route_delay(si, bi, ms);
        }
        if let Some((slot, ms, ch)) = bus_delay {
            self.bus_delay(slot, ms, ch);
        }
        if let Some(t) = chain {
            self.sync_chain(config, t);
            self.sync_keys(config);
        }
    }

    /// Give the audio thread a key tap for every strip or bus used as a
    /// sidechain key (and remove unused ones), and the strip order that puts
    /// keys first.
    fn sync_keys(&mut self, config: &MixerConfig) {
        let map = KeyMap { strips: &self.strip_slots, buses: &self.bus_slots };
        let want = key_sources(config, &map);
        let added: Vec<Owner> = want.iter().copied().filter(|o| !self.rt_keys.contains(o)).collect();
        let removed: Vec<Owner> = self.rt_keys.iter().copied().filter(|o| !want.contains(o)).collect();
        for owner in added {
            if self.allocs.push(RtAlloc::KeyTap { owner, tap: Some(Box::new(KeyTap::new())) }).is_ok() {
                self.rt_keys.push(owner);
            }
        }
        for owner in removed {
            if self.allocs.push(RtAlloc::KeyTap { owner, tap: None }).is_ok() {
                self.rt_keys.retain(|o| *o != owner);
            }
        }
        // The order is in slots: only while the config's strips are the
        // mixer's (otherwise a rebuild is on its way and sets it).
        if config.strips.iter().map(|s| s.id).eq(self.strip_slots.iter().copied()) {
            let (order, len) = rt_strip_order(config);
            if order[..len as usize] != self.rt_strip_order[..] && self.msgs.push(RtMsg::StripOrder { order, len }).is_ok() {
                self.rt_strip_order = order[..len as usize].to_vec();
            }
        }
    }

    /// Bring the audio thread's chain for `target` in line with `config`: a
    /// whole new chain when effects were added, removed or moved (the kept
    /// ones carry on with their state), else parameter messages.
    fn sync_chain(&mut self, config: &MixerConfig, target: Target) {
        let (owner, effects, bypass) = match target {
            Target::Strip(id) => {
                let (Some(slot), Some(s)) = (self.strip_slots.iter().position(|&x| x == id), config.strip(id)) else { return };
                (Owner::Strip(slot as u16), &s.effects, s.effects_bypass)
            }
            Target::Bus(id) => {
                let (Some(slot), Some(b)) = (self.bus_slots.iter().position(|&x| x == id), config.bus(id)) else { return };
                (Owner::Bus(slot as u16), &b.effects, b.effects_bypass)
            }
        };
        let ids: Vec<u32> = effects.iter().map(|e| e.id).collect();
        let current = self.rt_chains.get(&owner).cloned().unwrap_or_default();
        let map = KeyMap { strips: &self.strip_slots, buses: &self.bus_slots };
        if ids != current {
            let keep: Vec<u32> = ids.iter().copied().filter(|i| current.contains(i)).collect();
            let chain = Box::new(Chain::new_keyed(effects, bypass, self.base.sample_rate, &keep, &map));
            if self.allocs.push(RtAlloc::Chain { owner, chain }).is_ok() {
                self.rt_chains.insert(owner, ids);
            }
            return;
        }
        for (i, e) in effects.iter().enumerate() {
            let p = FxParams::from_kind(&e.kind);
            let key = e.key.and_then(|k| map.owner(k));
            let _ = self.msgs.push(RtMsg::Fx { owner, index: i as u8, id: e.id, enabled: e.enabled, mix: e.mix, p, key });
        }
        let _ = self.msgs.push(RtMsg::ChainBypass { owner, on: bypass });
    }

    /// Set a bus's output delay, like [`Self::route_delay`].
    fn bus_delay(&mut self, slot: u16, ms: f32, channels: usize) {
        let sr = self.base.sample_rate;
        let frames = delay_frames(ms, sr);
        let cap = self.bus_delay_caps.get(slot as usize).copied().unwrap_or(0);
        if cap >= frames && cap > 0 {
            let _ = self.msgs.push(RtMsg::BusDelay { slot, frames: frames as u32 });
        } else if frames > 0 {
            let line = Box::new(DelayLine::with_channels(delay_capacity(sr), frames, sr, channels));
            let cap = line.capacity();
            if self.allocs.push(RtAlloc::BusDelay { slot, line }).is_ok() {
                if let Some(c) = self.bus_delay_caps.get_mut(slot as usize) {
                    *c = cap;
                }
            }
        }
    }

    /// Start recording into these taps (from `recorder::Recording`). False if
    /// the audio thread isn't taking allocations (stalled).
    pub fn record(&mut self, taps: Box<crate::recorder::RecTaps>) -> bool {
        self.allocs.push(RtAlloc::Record(taps)).is_ok()
    }

    pub fn meters(&self) -> MeterFrame {
        self.meters.take_frame()
    }

    pub fn status(&self) -> EngineStatus {
        let table = self.base.status.lock().map(|t| t.clone()).unwrap_or_default();
        let entry = |slot: StatusSlot, bridge: &Option<Arc<BridgeShared>>| {
            let mut e = table.get(&slot.0).cloned().unwrap_or_default();
            if let Some(n) = self.net.get(&slot.0) {
                net_status(&mut e, n, self.base.sample_rate);
            }
            if let Some(b) = bridge {
                e.underruns = b.underruns.load(Ordering::Relaxed);
                e.overruns = b.overruns.load(Ordering::Relaxed);
                e.bridge_ms = b.latency_ms();
            }
            e
        };
        EngineStatus {
            running: self.clock.is_some(),
            sample_rate: self.base.sample_rate,
            inputs: self.inputs.iter().map(|s| entry(s.slot, &s.bridge)).collect(),
            outputs: self.outputs.iter().map(|s| entry(s.slot, &s.bridge)).collect(),
            asio: self.asio.lock().ok().and_then(|a| a.clone()),
            ..Default::default()
        }
    }

    fn bridges(&self) -> impl Iterator<Item = &Arc<BridgeShared>> {
        self.inputs.iter().filter_map(|s| s.bridge.as_ref()).chain(self.outputs.iter().filter_map(|s| s.bridge.as_ref()))
    }

    pub fn raw_stats(&self) -> RawStats {
        RawStats {
            blocks: self.stats.blocks.load(Ordering::Relaxed),
            frames: self.stats.frames.load(Ordering::Relaxed),
            busy_ns: self.stats.busy_ns.load(Ordering::Relaxed),
            max_ns: self.stats.max_ns.swap(0, Ordering::Relaxed),
            glitches: self.stats.glitches.load(Ordering::Relaxed),
            underruns: self.bridges().map(|b| b.underruns.load(Ordering::Relaxed)).sum(),
            overruns: self.bridges().map(|b| b.overruns.load(Ordering::Relaxed)).sum(),
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.base.sample_rate
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) -> JoinHandle<()> {
    std::thread::Builder::new().name(name.into()).spawn(f).expect("spawn audio thread")
}

fn open_device(flow: Flow, id: Option<&str>, sr: u32, low_latency: bool, exclusive: bool) -> win::Result<(stream::Stream, String, String)> {
    let en = devices::enumerator()?;
    let dev = devices::find(&en, flow, id)?;
    let name = devices::friendly_name(&dev);
    let dev_id = devices::device_id(&dev)?;
    let s = if exclusive { stream::open_exclusive(&dev, sr)? } else { stream::open(&dev, sr, low_latency)? };
    Ok((s, name, dev_id))
}

fn report_open(sh: &Shared, slot: StatusSlot, s: &stream::Stream, name: &str, dev_id: &str) {
    sh.set_status(slot, |st| {
        st.ok = true;
        st.error = None;
        st.device_id = dev_id.to_string();
        st.name = format!("{} → {}", st.name.split(" → ").next().unwrap_or(""), name);
        st.period_frames = s.period_frames;
        st.latency_ms = s.latency_ms;
        st.exclusive = s.exclusive.map(|f| f.label().to_string());
    });
}

/// Main clock: runs the mixer from the main output device's event.
fn clock_thread(sh: Shared, stats: Arc<RtStats>, mut mixer: Mixer, main: ClockMain, mut port: SwapPort) {
    #[cfg(feature = "asio")]
    if let ClockMain::Asio(plan) = &main {
        // ASIO drivers expect an apartment-threaded COM thread.
        let _com = ComGuard::init_sta();
        let _mmcss = MmcssGuard::pro_audio();
        run_asio(&sh, &stats, &mut mixer, plan);
        run_clockless(&sh, &stats, &mut mixer, &mut port);
        return;
    }
    let _com = ComGuard::init();
    let _mmcss = MmcssGuard::pro_audio();
    if let ClockMain::Wasapi(dev, name, slot, map, exclusive) = main {
        match open_device(Flow::Render, dev.as_deref(), sh.sample_rate, sh.low_latency, exclusive) {
            Ok((s, dev_name, dev_id)) => {
                report_open(&sh, slot, &s, &dev_name, &dev_id);
                if let Err(e) = unsafe { run_clock_render(&sh, &stats, &mut mixer, &s, &mut port, map) } {
                    sh.fail(slot, &name, win::describe(&e));
                } else if !sh.stop.load(Ordering::Relaxed) {
                    sh.fail(slot, &name, "device stopped responding".into());
                }
                unsafe {
                    let _ = s.client.Stop();
                }
            }
            Err(e) => sh.fail(slot, &name, win::describe(&e)),
        }
    }
    // No (working) main device: keep inputs metered and secondary outputs
    // fed from a timer until the owner rebuilds.
    run_clockless(&sh, &stats, &mut mixer, &mut port);
}

/// Returns Ok(()) on stop request or stall (caller distinguishes), Err on a
/// WASAPI error.
unsafe fn run_clock_render(sh: &Shared, stats: &RtStats, mixer: &mut Mixer, s: &stream::Stream, port: &mut SwapPort, map: OutputChannels) -> win::Result<()> {
    let render: IAudioRenderClient = s.client.GetService()?;
    // Prefill with silence so the first wakeup has a full cushion.
    render.GetBuffer(s.buffer_frames)?;
    render.ReleaseBuffer(s.buffer_frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
    s.client.Start()?;
    let ch = s.channels;
    // Exclusive mode: mixed into floats here, converted to the device's format.
    let mut scratch = if s.exclusive.is_some() { vec![0.0f32; s.buffer_frames as usize * ch] } else { Vec::new() };
    let mut first = true;
    while !sh.stop.load(Ordering::Relaxed) {
        if !s.wait(2000) {
            return Ok(());
        }
        let padding = s.client.GetCurrentPadding()?;
        // (In exclusive mode the device takes the whole buffer every period.)
        if padding == 0 && !first && s.exclusive.is_none() {
            stats.glitches.fetch_add(1, Ordering::Relaxed);
        }
        first = false;
        let avail = stream::frames_to_write(s.buffer_frames, padding, s.period_frames, sh.queue) as usize;
        if avail == 0 {
            continue;
        }
        // Take over a rebuilt mixer at this block boundary (partial rebuild).
        port.poll(mixer);
        let ptr = render.GetBuffer(avail as u32)?;
        let dst: &mut [f32] = match s.exclusive {
            None => std::slice::from_raw_parts_mut(ptr as *mut f32, avail * ch),
            Some(_) => &mut scratch[..avail * ch],
        };
        let mut done = 0;
        while done < avail {
            let n = (avail - done).min(MAX_BLOCK);
            let t0 = win::now_ns();
            let out = mixer.process(n);
            let d = &mut dst[done * ch..(done + n) * ch];
            match out {
                Some((o, bch)) => stream::bus_to_device(o, bch, d, ch, map),
                None => d.fill(0.0),
            }
            stats.record(n, (win::now_ns() - t0).max(0) as u64);
            done += n;
        }
        if let Some(fmt) = s.exclusive {
            stream::write_samples(&scratch[..avail * ch], std::slice::from_raw_parts_mut(ptr, avail * ch * fmt.bytes()), fmt);
        }
        render.ReleaseBuffer(avail as u32, 0)?;
    }
    Ok(())
}

fn run_clockless(sh: &Shared, stats: &RtStats, mixer: &mut Mixer, port: &mut SwapPort) {
    let sr = sh.sample_rate as i64;
    let mut clock_frames: i64 = 0;
    let start = win::now_ns();
    while !sh.stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(10));
        let due = (win::now_ns() - start) * sr / 1_000_000_000;
        let mut pending = (due - clock_frames).clamp(0, sr) as usize;
        clock_frames = due;
        while pending > 0 {
            let n = pending.min(MAX_BLOCK);
            let t0 = win::now_ns();
            port.poll(mixer);
            mixer.process(n);
            stats.record(n, (win::now_ns() - t0).max(0) as u64);
            pending -= n;
        }
    }
}

/// What the status says about ASIO when the engine starts: whether this
/// build has it, and the drivers installed.
fn asio_status_at_start(config: &MixerConfig) -> Option<AsioStatus> {
    #[cfg(feature = "asio")]
    {
        let _ = config;
        let drivers = tidepool_asio::list_drivers(asio_test_driver()).into_iter().map(|d| d.name).collect();
        Some(AsioStatus { built: true, drivers, ..Default::default() })
    }
    #[cfg(not(feature = "asio"))]
    {
        let error = config.engine.asio.as_ref().map(|_| "this build of Tidepool has no ASIO support (it's an optional GPLv3 module)".to_string());
        Some(AsioStatus { built: false, error, ..Default::default() })
    }
}

/// The built-in test driver is listed when TIDEPOOL_TEST_ASIO is set.
#[cfg(feature = "asio")]
fn asio_test_driver() -> bool {
    std::env::var_os("TIDEPOOL_TEST_ASIO").is_some()
}

/// The ASIO driver as the clock: each buffer switch, its inputs go straight
/// into the strips that take them, the mixer runs one buffer, and the buses
/// that play into its outputs are written back before the next switch.
#[cfg(feature = "asio")]
fn run_asio(sh: &Shared, stats: &RtStats, mixer: &mut Mixer, plan: &AsioPlan) {
    let name = format!("ASIO: {}", plan.settings.driver);
    let set = |f: &dyn Fn(&mut AsioStatus)| {
        if let Ok(mut g) = plan.status.lock() {
            f(g.get_or_insert_with(|| AsioStatus { built: true, ..Default::default() }));
        }
    };
    let fail = |msg: String| {
        set(&|s| {
            s.running = None;
            s.error = Some(msg.clone());
        });
        sh.fail(plan.slot, &name, msg.clone());
    };
    let Some(entry) = tidepool_asio::list_drivers(asio_test_driver()).into_iter().find(|d| d.name == plan.settings.driver) else {
        return fail(format!("the ASIO driver \"{}\" isn't installed", plan.settings.driver));
    };
    let mut d = match tidepool_asio::load(&entry) {
        Ok(d) => d,
        Err(e) => return fail(e),
    };
    let sr = sh.sample_rate as f64;
    if (d.sample_rate() - sr).abs() > 0.5 {
        if let Err(e) = d.set_sample_rate(sr) {
            return fail(e);
        }
    }
    let (min, max, preferred, _) = d.buffer_sizes();
    let want = plan.settings.buffer_frames.map(|b| b as usize).unwrap_or(preferred);
    let frames = want.clamp(min.max(16), max.max(min).max(16)).min(MAX_BLOCK);
    let (n_in, n_out) = d.channels();
    let (n_in, n_out) = (n_in.min(32), n_out.min(32));
    let ins: Vec<usize> = (0..n_in).collect();
    let outs: Vec<usize> = (0..n_out).collect();
    if let Err(e) = d.create_buffers(&ins, &outs, frames) {
        return fail(e);
    }
    let in_names: Vec<String> = ins.iter().map(|&c| d.channel_info(c, true).name).collect();
    let out_names: Vec<String> = outs.iter().map(|&c| d.channel_info(c, false).name).collect();
    let format = outs.first().map(|&c| d.channel_info(c, false)).or_else(|| ins.first().map(|&c| d.channel_info(c, true))).and_then(|i| i.sample_type).map(|t| t.label()).unwrap_or("");
    if let Err(e) = d.start() {
        return fail(e);
    }
    let (li, lo) = d.latencies();
    let latency_ms = (li + lo + frames) as f32 * 1000.0 / sh.sample_rate as f32;
    set(&|s| {
        s.running = Some(d.name());
        s.error = None;
        s.inputs = in_names.clone();
        s.outputs = out_names.clone();
        s.buffer_frames = frames as u32;
        s.latency_ms = latency_ms;
        s.sample_format = format.to_string();
    });
    sh.set_status(plan.slot, |st| {
        st.ok = true;
        st.error = None;
        st.period_frames = frames as u32;
        st.latency_ms = latency_ms;
    });
    // All sized up front: nothing allocates in the loop.
    let mut planar = vec![0.0f32; frames * n_in.max(1)];
    let mut frame = vec![0.0f32; n_in.max(1)];
    let mut stereo = vec![0.0f32; frames * 2];
    let mut out_mix = vec![0.0f32; frames * n_out.max(1)];
    let mut one = vec![0.0f32; frames * n_out.max(1)];
    while !sh.stop.load(Ordering::Relaxed) {
        let Some(half) = d.wait(2000) else {
            if !sh.stop.load(Ordering::Relaxed) {
                fail(if d.reset_requested() { "the ASIO driver asked to restart (its settings changed)".into() } else { "the ASIO driver stopped responding".into() });
            }
            break;
        };
        let t0 = win::now_ns();
        for k in 0..n_in {
            d.read(k, half, &mut planar[k * frames..(k + 1) * frames], 1, 0);
        }
        if n_in > 0 {
            for &(slot, map) in &plan.inputs {
                for i in 0..frames {
                    for k in 0..n_in {
                        frame[k] = planar[k * frames + i];
                    }
                    stream::map_to_stereo(&frame[..n_in], n_in, map, &mut stereo[2 * i..2 * i + 2]);
                }
                mixer.feed(slot, &stereo);
            }
        }
        mixer.process(frames);
        if n_out > 0 {
            out_mix.fill(0.0);
            for &(slot, map) in &plan.outputs {
                if let Some((o, bch)) = mixer.bus_output(slot, frames) {
                    let dst = &mut one[..frames * n_out];
                    stream::bus_to_device(o, bch, dst, n_out, map);
                    for (a, b) in out_mix.iter_mut().zip(dst.iter()) {
                        *a += *b;
                    }
                }
            }
            for k in 0..n_out {
                d.write(n_in + k, half, &out_mix, n_out, k);
            }
        }
        d.output_ready();
        stats.record(frames, (win::now_ns() - t0).max(0) as u64);
    }
    d.stop();
    set(&|s| s.running = None);
}

/// A VBAN stream's status from its counters: receiving or sending, waiting,
/// or a sender at the wrong rate.
fn net_status(e: &mut StreamStatus, n: &NetInfo, rate: u32) {
    if e.error.is_some() && n.stats.packets.load(Ordering::Relaxed) == 0 {
        return; // couldn't open its socket
    }
    let wrong = n.stats.wrong_rate.load(Ordering::Relaxed);
    let idle = n.stats.idle_ms();
    let (ok, error) = match (n.incoming, wrong, idle) {
        (true, w, _) if w > 0 => (false, Some(format!("the sender runs at {} kHz: set it to {} kHz, like Tidepool", w as f32 / 1000.0, rate as f32 / 1000.0))),
        (true, _, None) => (false, Some(format!("waiting for {}", n.peer))),
        (false, _, None) => (false, Some(format!("nothing sent yet ({})", n.peer))),
        (true, _, Some(ms)) if ms > 1500 => (false, Some(format!("nothing from {} for {} s", n.peer, ms / 1000))),
        (false, _, Some(ms)) if ms > 1500 => (false, Some("not sending (no audio from the bus)".to_string())),
        _ => (true, None),
    };
    e.ok = ok;
    e.error = error;
    let lost = n.stats.lost.load(Ordering::Relaxed);
    if lost > 0 {
        e.overruns = lost;
    }
}

fn capture_thread(
    sh: Shared,
    slot: StatusSlot,
    name: String,
    dev: Option<String>,
    map: InputChannels,
    mut prod: BridgeProducer,
) {
    let _com = ComGuard::init();
    let _mmcss = MmcssGuard::pro_audio();
    match open_device(Flow::Capture, dev.as_deref(), sh.sample_rate, sh.low_latency, false) {
        Ok((s, dev_name, dev_id)) => {
            report_open(&sh, slot, &s, &dev_name, &dev_id);
            let r = unsafe { run_capture(&sh, &s, map, &mut prod) };
            unsafe {
                let _ = s.client.Stop();
            }
            match r {
                Err(e) => sh.fail(slot, &name, win::describe(&e)),
                Ok(()) if !sh.stop.load(Ordering::Relaxed) => sh.fail(slot, &name, "device stopped delivering audio".into()),
                Ok(()) => {}
            }
        }
        Err(e) => sh.fail(slot, &name, win::describe(&e)),
    }
    prod.set_alive(false);
}

unsafe fn run_capture(sh: &Shared, s: &stream::Stream, map: InputChannels, prod: &mut BridgeProducer) -> win::Result<()> {
    let cap: IAudioCaptureClient = s.client.GetService()?;
    let ch = s.channels;
    let mut stereo = vec![0.0f32; s.buffer_frames as usize * 2];
    s.client.Start()?;
    while !sh.stop.load(Ordering::Relaxed) {
        if !s.wait(2000) {
            return Ok(());
        }
        loop {
            if cap.GetNextPacketSize()? == 0 {
                break;
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
            let n = frames as usize;
            if stereo.len() < n * 2 {
                // Packets never exceed the buffer size; this is a safety net.
                stereo.resize(n * 2, 0.0);
            }
            let out = &mut stereo[..n * 2];
            if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                out.fill(0.0);
            } else {
                let src = std::slice::from_raw_parts(data as *const f32, n * ch);
                stream::map_to_stereo(src, ch, map, out);
            }
            if flags & (AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32) != 0 {
                // Glitch on the capture side; the bridge re-syncs on its own.
            }
            prod.push(out);
            cap.ReleaseBuffer(frames)?;
        }
    }
    Ok(())
}

fn secondary_output_thread(sh: Shared, slot: StatusSlot, name: String, dev: Option<String>, map: OutputChannels, exclusive: bool, mut cons: Vec<BridgeConsumer>) {
    let _com = ComGuard::init();
    let _mmcss = MmcssGuard::pro_audio();
    match open_device(Flow::Render, dev.as_deref(), sh.sample_rate, sh.low_latency, exclusive) {
        Ok((s, dev_name, dev_id)) => {
            report_open(&sh, slot, &s, &dev_name, &dev_id);
            let r = unsafe { run_secondary(&sh, &s, &mut cons, map) };
            unsafe {
                let _ = s.client.Stop();
            }
            match r {
                Err(e) => sh.fail(slot, &name, win::describe(&e)),
                Ok(()) if !sh.stop.load(Ordering::Relaxed) => sh.fail(slot, &name, "device stopped responding".into()),
                Ok(()) => {}
            }
        }
        Err(e) => sh.fail(slot, &name, win::describe(&e)),
    }
}

/// `cons`: one bridge per channel pair of the bus (one for a stereo bus).
unsafe fn run_secondary(sh: &Shared, s: &stream::Stream, cons: &mut [BridgeConsumer], map: OutputChannels) -> win::Result<()> {
    let render: IAudioRenderClient = s.client.GetService()?;
    render.GetBuffer(s.buffer_frames)?;
    render.ReleaseBuffer(s.buffer_frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
    let ch = s.channels;
    // The bus's channels: two per bridge.
    let bus_ch = 2 * cons.len().max(1);
    let frames_max = s.buffer_frames as usize;
    let mut stereo = vec![0.0f32; frames_max * 2];
    let mut bus = vec![0.0f32; if bus_ch > 2 { frames_max * bus_ch } else { 0 }];
    let mut scratch = if s.exclusive.is_some() { vec![0.0f32; frames_max * ch] } else { Vec::new() };
    s.client.Start()?;
    while !sh.stop.load(Ordering::Relaxed) {
        if !s.wait(2000) {
            return Ok(());
        }
        let padding = s.client.GetCurrentPadding()?;
        let avail = stream::frames_to_write(s.buffer_frames, padding, s.period_frames, sh.queue) as usize;
        if avail == 0 {
            continue;
        }
        let src: &[f32] = if bus_ch == 2 {
            let tmp = &mut stereo[..avail * 2];
            if let Some(c) = cons.first_mut() {
                c.pull(tmp);
            }
            tmp
        } else {
            // Every pair's bridge pulls the same amount: they stay aligned.
            let b = &mut bus[..avail * bus_ch];
            for (p, c) in cons.iter_mut().enumerate() {
                let tmp = &mut stereo[..avail * 2];
                c.pull(tmp);
                for (d, x) in b.chunks_exact_mut(bus_ch).zip(tmp.chunks_exact(2)) {
                    d[2 * p] = x[0];
                    d[2 * p + 1] = x[1];
                }
            }
            b
        };
        let ptr = render.GetBuffer(avail as u32)?;
        match s.exclusive {
            None => stream::bus_to_device(src, bus_ch, std::slice::from_raw_parts_mut(ptr as *mut f32, avail * ch), ch, map),
            Some(fmt) => {
                let d = &mut scratch[..avail * ch];
                stream::bus_to_device(src, bus_ch, d, ch, map);
                stream::write_samples(d, std::slice::from_raw_parts_mut(ptr, avail * ch * fmt.bytes()), fmt);
            }
        }
        render.ReleaseBuffer(avail as u32, 0)?;
    }
    Ok(())
}

/// Hear what apps play into a virtual cable through Windows' endpoint
/// loopback (taps the cable's mix in the Windows audio engine, before the
/// USB path). A silent stream is kept playing into the same endpoint so the
/// loopback delivers packets continuously, even when no app plays.
/// Both streams run at the cable's own rate (no Windows resampling); the
/// bridge converts to the engine rate if it differs.
fn cable_tap_thread(sh: Shared, slot: StatusSlot, name: String, endpoint: String, rate: u32, channels: InputChannels, mut prod: BridgeProducer) {
    let _com = ComGuard::init();
    let _mmcss = MmcssGuard::pro_audio();
    let opened = (|| -> win::Result<(stream::Stream, stream::Stream, String)> {
        let en = devices::enumerator()?;
        let dev = devices::find(&en, Flow::Render, Some(&endpoint))?;
        let dev_name = devices::friendly_name(&dev);
        let keep_alive = stream::open(&dev, rate, false)?;
        let tap = loopback::open_endpoint(&dev, rate)?;
        Ok((tap, keep_alive, dev_name))
    })();
    match opened {
        Ok((tap, keep_alive, dev_name)) => {
            report_open(&sh, slot, &tap, &format!("{dev_name} (loopback)"), &endpoint);
            let r = unsafe { run_cable_tap(&sh, &tap, &keep_alive, channels, &mut prod) };
            unsafe {
                let _ = tap.client.Stop();
                let _ = keep_alive.client.Stop();
            }
            match r {
                Err(e) => sh.fail(slot, &name, win::describe(&e)),
                Ok(()) if !sh.stop.load(Ordering::Relaxed) => sh.fail(slot, &name, "virtual cable stopped delivering audio".into()),
                Ok(()) => {}
            }
        }
        Err(e) => sh.fail(slot, &name, win::describe(&e)),
    }
    prod.set_alive(false);
}

unsafe fn run_cable_tap(sh: &Shared, tap: &stream::Stream, keep_alive: &stream::Stream, sel: InputChannels, prod: &mut BridgeProducer) -> win::Result<()> {
    let cap: IAudioCaptureClient = tap.client.GetService()?;
    let render: IAudioRenderClient = keep_alive.client.GetService()?;
    render.GetBuffer(keep_alive.buffer_frames)?;
    render.ReleaseBuffer(keep_alive.buffer_frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
    keep_alive.client.Start()?;
    tap.client.Start()?;
    let ch = tap.channels;
    let mut stereo = vec![0.0f32; tap.buffer_frames as usize * 2];
    let events: [HANDLE; 2] = [tap.event.0, keep_alive.event.0];
    let mut last_packet = win::now_ns();
    while !sh.stop.load(Ordering::Relaxed) {
        let w = WaitForMultipleObjects(&events, false, 500);
        if w.0 == WAIT_OBJECT_0.0 + 1 {
            let padding = keep_alive.client.GetCurrentPadding()?;
            let room = keep_alive.buffer_frames - padding;
            if room > 0 {
                render.GetBuffer(room)?;
                render.ReleaseBuffer(room, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
            }
        } else if w == WAIT_OBJECT_0 {
            while cap.GetNextPacketSize()? > 0 {
                let mut data: *mut u8 = std::ptr::null_mut();
                let (mut frames, mut flags) = (0u32, 0u32);
                cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let n = frames as usize;
                if stereo.len() < n * 2 {
                    stereo.resize(n * 2, 0.0);
                }
                let out = &mut stereo[..n * 2];
                if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                    out.fill(0.0);
                } else {
                    stream::map_to_stereo(std::slice::from_raw_parts(data as *const f32, n * ch), ch, sel, out);
                }
                prod.push(out);
                cap.ReleaseBuffer(frames)?;
                last_packet = win::now_ns();
            }
        }
        if win::now_ns() - last_packet > 2_000_000_000 {
            return Ok(()); // stalled: the cable went away
        }
    }
    Ok(())
}

/// Per-app strip: wait for the app to run, capture it with process
/// loopback (its whole process tree, wherever it plays), and go back to
/// waiting when it exits. While it isn't running the strip is silent and the
/// bridge counts no underruns.
fn app_capture_thread(sh: Shared, slot: StatusSlot, name: String, process: String, mut prod: BridgeProducer) {
    use crate::win::processes::{self, ProcessWatch};
    let _com = ComGuard::init();
    let _mmcss = MmcssGuard::pro_audio();
    let wait = |sh: &Shared, ms: u64| {
        let end = win::now_ns() + ms as i64 * 1_000_000;
        while win::now_ns() < end && !sh.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let app = processes::normalize(&process);
    while !sh.stop.load(Ordering::Relaxed) {
        let Some(pid) = processes::find_root(&app) else {
            prod.set_alive(false);
            sh.set_status(slot, |st| {
                st.ok = true;
                st.error = None;
                st.name = format!("{name} → App {app} (not running)");
                st.device_id.clear();
            });
            wait(&sh, 1000);
            continue;
        };
        let Some(watch) = ProcessWatch::open(pid) else {
            wait(&sh, 1000);
            continue;
        };
        match loopback::open_process(pid, loopback::ProcessScope::Include, sh.sample_rate) {
            Ok(s) => {
                sh.set_status(slot, |st| {
                    st.ok = true;
                    st.error = None;
                    st.name = format!("{name} → App {app} (pid {pid})");
                    st.period_frames = s.period_frames;
                    st.latency_ms = s.latency_ms;
                    st.device_id = format!("app:{app}");
                });
                prod.set_alive(true);
                let r = unsafe { run_app_capture(&sh, &s, &watch, &mut prod) };
                unsafe {
                    let _ = s.client.Stop();
                }
                prod.set_alive(false);
                if let Err(e) = r {
                    sh.set_status(slot, |st| {
                        st.ok = false;
                        st.error = Some(win::describe(&e));
                    });
                    wait(&sh, 2000);
                }
            }
            Err(e) => {
                sh.set_status(slot, |st| {
                    st.ok = false;
                    st.error = Some(format!("can't capture {app}: {}", win::describe(&e)));
                });
                wait(&sh, 2000);
            }
        }
    }
    prod.set_alive(false);
}

/// Returns Ok when the app exits or the engine stops.
unsafe fn run_app_capture(sh: &Shared, s: &stream::Stream, watch: &crate::win::processes::ProcessWatch, prod: &mut BridgeProducer) -> win::Result<()> {
    let cap: IAudioCaptureClient = s.client.GetService()?;
    let mut stereo = vec![0.0f32; s.buffer_frames as usize * 2];
    s.client.Start()?;
    let mut last_check = win::now_ns();
    while !sh.stop.load(Ordering::Relaxed) {
        // Process loopback delivers packets even while the app is silent,
        // so a timeout here means something is wrong; just check the app.
        s.wait(200);
        while cap.GetNextPacketSize()? > 0 {
            let mut data: *mut u8 = std::ptr::null_mut();
            let (mut frames, mut flags) = (0u32, 0u32);
            cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
            let n = frames as usize;
            if stereo.len() < n * 2 {
                stereo.resize(n * 2, 0.0);
            }
            let out = &mut stereo[..n * 2];
            if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                out.fill(0.0);
            } else {
                out.copy_from_slice(std::slice::from_raw_parts(data as *const f32, n * 2));
            }
            prod.push(out);
            cap.ReleaseBuffer(frames)?;
        }
        if win::now_ns() - last_check > 1_000_000_000 {
            last_check = win::now_ns();
            if !watch.alive() {
                return Ok(());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod swap_tests {
    use super::*;
    use tidepool_proto::model::Command;

    #[test]
    fn compensation_aligns_inputs_only_on_buses_that_ask() {
        let mut c = MixerConfig::default_layout();
        let (mic, other) = (c.strips[0].id, c.strips[1].id);
        let (a1, a2) = (c.buses[0].id, c.buses[1].id);
        for b in [a1, a2] {
            for s in [mic, other] {
                c.apply(&Command::SetRoute { strip: s, bus: b, on: true, level_db: None }).unwrap();
            }
        }
        c.apply(&Command::SetBusAlign { bus: a1, on: true }).unwrap();
        // The microphone's noise suppression delays it 720 frames.
        let comp = compensation(&c, &[720, 0]);
        assert_eq!(comp[0][0], 0, "the slowest input isn't delayed");
        assert_eq!(comp[1][0], 720, "the other input waits for it");
        assert_eq!((comp[0][1], comp[1][1]), (0, 0), "A2 doesn't keep inputs in sync");
        // Not routed: no compensation, and it doesn't count as the slowest.
        c.apply(&Command::SetRoute { strip: mic, bus: a1, on: false, level_db: None }).unwrap();
        assert_eq!(compensation(&c, &[720, 0])[1][0], 0);
    }

    #[test]
    fn swap_moves_inputs_and_takes_over_the_new_routing() {
        // Running mixer: strip A (a moving input) routed to bus 1.
        let mut cfg = MixerConfig::default_layout();
        let (a, b, bus) = (cfg.strips[0].id, cfg.strips[1].id, cfg.buses[0].id);
        cfg.apply(&Command::SetRoute { strip: a, bus, on: true, level_db: None }).unwrap();
        cfg.apply(&Command::SetBusLimiter { bus, on: false }).unwrap();
        let meters = Arc::new(MeterBank::new(&[a, b], &[bus, cfg.buses[1].id]));
        let (_tx, rx) = RingBuffer::new(8);
        let mut running = Mixer::new(
            48_000,
            &cfg,
            vec![StripInput::Constant([0.25, 0.25]), StripInput::None],
            vec![BusSink::Main, BusSink::None],
            rx,
            meters.clone(),
        );
        assert!((running.process(64).unwrap().0[10] - 0.25).abs() < 1e-6);

        // Rebuilt config: a new strip C in front, strip A kept (moved), B routed too.
        let mut next = cfg.clone();
        next.apply(&Command::AddStrip { name: Some("C".into()), source: Some(StripSource::Tone { freq: 1000.0, level_db: -20.0 }) }).unwrap();
        let c = next.strips[2].id;
        next.apply(&Command::MoveStrip { strip: c, to_index: 0 }).unwrap();
        next.apply(&Command::SetRoute { strip: b, bus, on: true, level_db: None }).unwrap();
        let (_tx2, rx2) = RingBuffer::new(8);
        let new_mixer = Mixer::new(
            48_000,
            &next,
            // C (fresh, silent here), A (placeholder for the moved input), B (fresh constant)
            vec![StripInput::None, StripInput::None, StripInput::Constant([0.125, 0.125])],
            vec![BusSink::Main, BusSink::None],
            rx2,
            Arc::new(MeterBank::new(&[c, a, b], &[bus, next.buses[1].id])),
        );
        let (mut swaps, swap_rx) = RingBuffer::new(4);
        let (swap_back, mut swapped) = RingBuffer::new(4);
        let mut port = SwapPort { rx: swap_rx, back: swap_back, waited: 0 };
        swaps.push(Box::new(MixerSwap { mixer: new_mixer, strip_moves: vec![(0, 1)], bus_moves: vec![], fade: false })).ok().unwrap();
        port.poll(&mut running);
        let out = running.process(64).unwrap().0[10];
        assert!((out - 0.375).abs() < 1e-5, "moved A (0.25) + new B (0.125) = {out}");
        assert!(swapped.pop().is_ok(), "the old mixer comes back to be freed off the audio thread");
    }

    #[test]
    fn a_profile_switch_fades_out_swaps_and_fades_in_without_a_jump() {
        // Running: a constant 0.5 to the main bus. Next: the same input at
        // -12 dB on its route (a different "profile").
        let mut cfg = MixerConfig::default_layout();
        let (a, bus) = (cfg.strips[0].id, cfg.buses[0].id);
        cfg.apply(&Command::SetRoute { strip: a, bus, on: true, level_db: None }).unwrap();
        cfg.apply(&Command::SetBusLimiter { bus, on: false }).unwrap();
        let ids = |c: &MixerConfig| (c.strips.iter().map(|s| s.id).collect::<Vec<_>>(), c.buses.iter().map(|b| b.id).collect::<Vec<_>>());
        let (s, b) = ids(&cfg);
        let (mut tx, rx) = RingBuffer::new(8);
        let inputs = |c: &MixerConfig| (0..c.strips.len()).map(|i| if i == 0 { StripInput::Constant([0.5, 0.5]) } else { StripInput::None }).collect::<Vec<_>>();
        let sinks = |c: &MixerConfig| (0..c.buses.len()).map(|i| if i == 0 { BusSink::Main } else { BusSink::None }).collect::<Vec<_>>();
        let mut running = Mixer::new(48_000, &cfg, inputs(&cfg), sinks(&cfg), rx, Arc::new(MeterBank::new(&s, &b)));
        let mut next = cfg.clone();
        next.apply(&Command::SetRoute { strip: a, bus, on: true, level_db: Some(-12.0) }).unwrap();
        let (_tx2, rx2) = RingBuffer::new(8);
        let new_mixer = Mixer::new(48_000, &next, inputs(&next), sinks(&next), rx2, Arc::new(MeterBank::new(&s, &b)));
        let (mut swaps, swap_rx) = RingBuffer::new(4);
        let (swap_back, _swapped) = RingBuffer::new(4);
        let mut port = SwapPort { rx: swap_rx, back: swap_back, waited: 0 };

        let mut out = Vec::new();
        let block = |m: &mut Mixer, port: &mut SwapPort, out: &mut Vec<f32>| {
            port.poll(m);
            out.extend(m.process(64).unwrap().0.iter().step_by(2).copied());
        };
        for _ in 0..4 {
            block(&mut running, &mut port, &mut out);
        }
        // The switch: fade out, then the swap (which waits for silence).
        tx.push(RtMsg::Fade { to: 0.0 }).ok().unwrap();
        swaps.push(Box::new(MixerSwap { mixer: new_mixer, strip_moves: vec![], bus_moves: vec![], fade: true })).ok().unwrap();
        for _ in 0..40 {
            block(&mut running, &mut port, &mut out);
        }
        let quiet = out.iter().copied().fold(f32::MAX, f32::min);
        let biggest_step = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        let end = *out.last().unwrap();
        assert!(quiet < 1e-3, "it went silent in between ({quiet})");
        // A 15 ms ramp over 0.5 moves about 0.0007 per sample; a jump would be 0.25+.
        assert!(biggest_step < 0.002, "no jump: biggest step {biggest_step}");
        assert!((end - 0.5 * 0.2512).abs() < 1e-3, "the new level after: {end}");
        assert!((out[10] - 0.5).abs() < 1e-6, "the old level before");
    }
}

#[cfg(test)]
mod rate_tests {
    use super::*;
    use tidepool_proto::model::{CableModel, CableTap, Command, EngineSettings, InputChannels};
    use tidepool_usbip::server::CableIo;

    /// The whole engine at 44.1, 48 and 96 kHz with two 48 kHz virtual cables:
    /// a 1 kHz sine played into cable "Game" (USB/IP side) goes through a
    /// strip and a bus into cable "Chat" and comes out at 48 kHz, intact.
    /// Driven in-process: no Windows audio device or USB/IP connection is
    /// opened, so it is silent. Real time (3 × 8 s), hence ignored by default:
    /// `cargo test --release -p tidepool-engine -- --ignored cables_at`.
    #[test]
    #[ignore]
    fn cables_at_any_engine_rate() {
        for rate in [44_100, 48_000, 96_000] {
            cables_at(rate);
        }
    }

    fn cables_at(rate: u32) {
        let mut cfg = MixerConfig::default_layout();
        cfg.apply(&Command::AddCable { name: Some("Game".into()), model: None }).unwrap();
        cfg.apply(&Command::AddCable { name: Some("Chat".into()), model: None }).unwrap();
        let (game, chat) = (cfg.virtual_devices.cables[0].id, cfg.virtual_devices.cables[1].id);
        cfg.apply(&Command::SetCableTap { cable: game, tap: CableTap::Usb }).unwrap();
        let (strip, bus) = (cfg.strips[0].id, cfg.buses[0].id);
        cfg.apply(&Command::SetStripSource { strip, source: StripSource::cable(game) }).unwrap();
        cfg.apply(&Command::SetBusOutput { bus, output: BusOutput::cable(chat) }).unwrap();
        cfg.apply(&Command::SetBusLimiter { bus, on: false }).unwrap();
        cfg.apply(&Command::SetRoute { strip, bus, on: true, level_db: Some(0.0) }).unwrap();
        cfg.apply(&Command::SetEngine { settings: EngineSettings { sample_rate: rate, ..Default::default() } }).unwrap();

        let ports: HashMap<u32, Arc<CablePort>> = [(game, CablePort::stereo_48k(game)), (chat, CablePort::stereo_48k(chat))].into_iter().collect();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut engine = Engine::start(&cfg, tx, &ports, &DefaultOverride { render: Some(String::new()), capture: Some(String::new()) });
        let (mut into_game, mut from_chat) = (crate::cables::PortIo(ports[&game].clone()), crate::cables::PortIo(ports[&chat].clone()));

        // The USB/IP pacer: one 1 ms packet each way per millisecond.
        unsafe { windows::Win32::Media::timeBeginPeriod(1) };
        let start = win::now_ns();
        let (mut sent, mut n) = (0i64, 0u64);
        let mut packet = [0.0f32; 96];
        let mut got = Vec::new();
        let mut buf = [0.0f32; 96];
        while sent < 8000 {
            std::thread::sleep(Duration::from_millis(1));
            let due = (win::now_ns() - start) / 1_000_000;
            while sent < due.min(8000) {
                for f in packet.chunks_exact_mut(2) {
                    let v = (std::f64::consts::TAU * 1000.0 * n as f64 / 48_000.0).sin() as f32 * 0.5;
                    f[0] = v;
                    f[1] = v;
                    n += 1;
                }
                into_game.played(&packet);
                let k = from_chat.capture(&mut buf, 48);
                got.extend(buf[..k * 2].chunks_exact(2).map(|f| f[0]));
                sent += 1;
            }
        }
        unsafe { windows::Win32::Media::timeEndPeriod(1) };
        let status = engine.status();
        engine.stop();

        let strip_st = &status.inputs[0];
        let bus_st = status.outputs.iter().find(|o| o.name.contains("Chat")).expect("bus to Chat");
        eprintln!("engine at {rate} Hz");
        eprintln!("strip: {} ok={} underruns={} bridge {:.1} ms", strip_st.name, strip_st.ok, strip_st.underruns, strip_st.bridge_ms);
        eprintln!("bus:   {} ok={} underruns={} bridge {:.1} ms", bus_st.name, bus_st.ok, bus_st.underruns, bus_st.bridge_ms);
        assert!(strip_st.ok && bus_st.ok, "both cable streams run at {rate} Hz");

        // The last 2 s. Clicks and dropouts: a clean 1 kHz sine in every 5 ms
        // window (a dropout scores ~0 dB, a click ~-20 dB). Pitch: the drift
        // loop steers the ratio by tens of ppm under this test's coarse 1 ms
        // sleep pacing, the same at 48 kHz without conversion; measured from
        // the phase of consecutive 20 ms windows.
        let tail = &got[got.len() - 96_000..];
        let peak = tail.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        let mut res: Vec<f64> = tail.chunks_exact(240).map(|w| crate::bridge::tests::sine_residual_db(w, 1000.0, 48_000.0)).collect();
        res.sort_by(|a, b| a.total_cmp(b));
        let (median, worst) = (res[res.len() / 2], res[res.len() - 1]);
        let w = std::f64::consts::TAU * 1000.0 / 48_000.0;
        let phase = |x: &[f32], off: usize| {
            let (s, c) = x.iter().enumerate().fold((0.0, 0.0), |(s, c), (i, &v)| {
                let t = w * (off + i) as f64;
                (s + v as f64 * t.sin(), c + v as f64 * t.cos())
            });
            c.atan2(s)
        };
        let phases: Vec<f64> = tail.chunks_exact(960).enumerate().map(|(k, x)| phase(x, k * 960)).collect();
        let max_ppm = phases
            .windows(2)
            .map(|p| {
                let d = (p[1] - p[0] + 3.0 * std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
                (d / (std::f64::consts::TAU * 1000.0 * 0.02)).abs() * 1e6
            })
            .fold(0.0f64, f64::max);
        eprintln!("out: peak {peak:.3}; 5 ms windows: median {median:.1} dB, worst {worst:.1} dB; pitch within {max_ppm:.0} ppm");
        assert!(peak > 0.2, "audio came through ({peak})");
        assert!(worst < -50.0, "worst 5 ms window {worst:.1} dB");
        assert!(median < -60.0, "median 5 ms window {median:.1} dB");
        assert!(max_ppm < 500.0, "pitch wobble {max_ppm:.0} ppm (500 ppm = 0.9 cents)");
    }

    /// Multichannel cables at their own rates, engine at 48 kHz. Cable "In"
    /// (6 ch, 44.1 kHz): a strip hears its channels 5-6. Cable "Out" (8 ch,
    /// 96 kHz): bus 1 (that strip) fills channels 3-4, bus 2 (a 500 Hz test
    /// tone) fills channels 7-8, and channels 1-2 and 5-6 stay silent. Both
    /// cables run 125 µs packets with fractional frame counts, as the USB/IP
    /// server sends them. Silent and in-process; real time (8 s).
    #[test]
    #[ignore]
    fn multichannel_cables_at_their_own_rates() {
        let mut cfg = MixerConfig::default_layout();
        cfg.apply(&Command::AddCable { name: Some("In".into()), model: Some(CableModel::Uac2) }).unwrap();
        cfg.apply(&Command::AddCable { name: Some("Out".into()), model: Some(CableModel::Uac2) }).unwrap();
        let (cin, cout) = (cfg.virtual_devices.cables[0].id, cfg.virtual_devices.cables[1].id);
        cfg.apply(&Command::SetCableFormat { cable: cin, rate: 44_100, channels: 6 }).unwrap();
        cfg.apply(&Command::SetCableFormat { cable: cout, rate: 96_000, channels: 8 }).unwrap();
        cfg.apply(&Command::SetCableTap { cable: cin, tap: CableTap::Usb }).unwrap();
        let (s_in, s_tone) = (cfg.strips[0].id, cfg.strips[1].id);
        let (b1, b2) = (cfg.buses[0].id, cfg.buses[1].id);
        cfg.apply(&Command::SetStripSource { strip: s_in, source: StripSource::Cable { cable: cin, channels: InputChannels::Stereo { left: 4, right: 5 } } }).unwrap();
        cfg.apply(&Command::SetStripSource { strip: s_tone, source: StripSource::Tone { freq: 500.0, level_db: -20.0 } }).unwrap();
        cfg.apply(&Command::SetBusOutput { bus: b1, output: BusOutput::Cable { cable: cout, first_channel: 2 } }).unwrap();
        cfg.apply(&Command::SetBusOutput { bus: b2, output: BusOutput::Cable { cable: cout, first_channel: 6 } }).unwrap();
        for b in [b1, b2] {
            cfg.apply(&Command::SetBusLimiter { bus: b, on: false }).unwrap();
        }
        cfg.apply(&Command::SetRoute { strip: s_in, bus: b1, on: true, level_db: Some(0.0) }).unwrap();
        cfg.apply(&Command::SetRoute { strip: s_tone, bus: b2, on: true, level_db: Some(0.0) }).unwrap();

        let ports: HashMap<u32, Arc<CablePort>> = [(cin, CablePort::new(cin, 44_100, 6, true)), (cout, CablePort::new(cout, 96_000, 8, true))].into_iter().collect();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut engine = Engine::start(&cfg, tx, &ports, &DefaultOverride { render: Some(String::new()), capture: Some(String::new()) });
        let (mut into_in, mut from_out) = (crate::cables::PortIo(ports[&cin].clone()), crate::cables::PortIo(ports[&cout].clone()));

        // Pacer: 125 µs packets, frame counts accumulated like the server's.
        unsafe { windows::Win32::Media::timeBeginPeriod(1) };
        let start = win::now_ns();
        let total = 8 * 8000i64;
        let (mut sent, mut n, mut owed_in, mut owed_out) = (0i64, 0u64, 0u64, 0u64);
        let mut packet = vec![0.0f32; 7 * 6];
        let mut buf = vec![0.0f32; 13 * 8];
        let mut got: Vec<f32> = Vec::new();
        while sent < total {
            std::thread::sleep(Duration::from_millis(1));
            let due = ((win::now_ns() - start) / 125_000).min(total);
            while sent < due {
                owed_in += 44_100 * 125;
                let k = (owed_in / 1_000_000) as usize;
                owed_in -= k as u64 * 1_000_000;
                for f in packet[..k * 6].chunks_exact_mut(6) {
                    let v = (std::f64::consts::TAU * 1000.0 * n as f64 / 44_100.0).sin() as f32 * 0.5;
                    f.copy_from_slice(&[0.9, 0.9, 0.9, 0.9, v, -v]); // only 5-6 should be heard
                    n += 1;
                }
                into_in.played(&packet[..k * 6]);
                owed_out += 96_000 * 125;
                let m = (owed_out / 1_000_000) as usize;
                owed_out -= m as u64 * 1_000_000;
                let got_n = from_out.capture(&mut buf, m);
                got.extend_from_slice(&buf[..got_n * 8]);
                sent += 1;
            }
        }
        unsafe { windows::Win32::Media::timeEndPeriod(1) };
        let status = engine.status();
        engine.stop();
        for st in status.inputs.iter().chain(&status.outputs) {
            eprintln!("{} ok={} underruns={} bridge {:.1} ms {}", st.name, st.ok, st.underruns, st.bridge_ms, st.error.clone().unwrap_or_default());
        }
        assert!(status.outputs.iter().all(|o| o.ok), "both buses feed their pairs");
        assert!(status.outputs.iter().any(|o| o.name.ends_with("ch 3-4")) && status.outputs.iter().any(|o| o.name.ends_with("ch 7-8")));

        // Last second at 96 kHz, per channel.
        let tail = &got[got.len() - 96_000 * 8..];
        let chan = |c: usize| -> Vec<f32> { tail.chunks_exact(8).map(|f| f[c]).collect() };
        let peak = |x: &[f32]| x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let worst = |x: &[f32], freq: f64| {
            x.chunks_exact(480).map(|w| crate::bridge::tests::sine_residual_db(w, freq, 96_000.0)).fold(f64::MIN, f64::max)
        };
        let (c3, c4, c7) = (chan(2), chan(3), chan(6));
        eprintln!(
            "ch1 {:.4} ch3 {:.3} ch4 {:.3} ch5 {:.4} ch7 {:.3}; residual ch3 {:.1} dB, ch7 {:.1} dB",
            peak(&chan(0)),
            peak(&c3),
            peak(&c4),
            peak(&chan(4)),
            peak(&c7),
            worst(&c3, 1000.0),
            worst(&c7, 500.0)
        );
        assert!(peak(&chan(0)) == 0.0 && peak(&chan(1)) == 0.0 && peak(&chan(4)) == 0.0 && peak(&chan(5)) == 0.0, "unfed pairs are silent");
        assert!((peak(&c3) - 0.5).abs() < 0.02, "cable In ch 5 arrives on Out ch 3");
        assert!(c3.iter().zip(&c4).all(|(a, b)| (a + b).abs() < 1e-4), "and ch 6 (inverted) on ch 4");
        assert!((peak(&c7) - 0.1).abs() < 0.01, "-20 dB tone on ch 7");
        assert!(worst(&c3, 1000.0) < -45.0 && worst(&c7, 500.0) < -45.0, "clean in every 5 ms window");
    }
}

#[cfg(all(test, feature = "asio"))]
mod asio_tests {
    use super::*;
    use tidepool_asio::mock;
    use tidepool_proto::model::{AsioSettings, Command};

    /// The test ASIO driver clocks the engine: a strip takes its inputs, a
    /// bus plays into its outputs, and the driver checks that every sample
    /// came back (one buffer later) through the mixer. Nothing else is
    /// opened: no Windows device, no installed driver.
    #[test]
    fn the_asio_driver_clocks_the_engine() {
        std::env::set_var("TIDEPOOL_TEST_ASIO", "only");
        let mut c = MixerConfig::default_layout();
        let second = c.strips[1].id;
        c.apply(&Command::RemoveStrip { strip: second }).unwrap();
        let s = c.strips[0].id;
        let (a1, a2) = (c.buses[0].id, c.buses[1].id);
        c.apply(&Command::SetStripSource { strip: s, source: StripSource::Asio { channels: InputChannels::Auto } }).unwrap();
        c.apply(&Command::SetBusOutput { bus: a1, output: BusOutput::Asio { channels: OutputChannels::Auto } }).unwrap();
        c.apply(&Command::SetBusOutput { bus: a2, output: BusOutput::None }).unwrap();
        c.apply(&Command::SetBusLimiter { bus: a1, on: false }).unwrap();
        c.apply(&Command::SetRoute { strip: s, bus: a1, on: true, level_db: None }).unwrap();
        c.engine.asio = Some(AsioSettings { driver: mock::NAME.into(), buffer_frames: None });
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut e = Engine::start(&c, tx, &HashMap::new(), &DefaultOverride::default());
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while mock::results().0 < 60 && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let st = e.status().asio.unwrap();
        assert!(st.built);
        assert_eq!(st.running.as_deref(), Some(mock::NAME), "{st:?}");
        assert_eq!((st.inputs.as_slice(), st.buffer_frames, st.sample_format.as_str()), (&["In 1".to_string(), "In 2".to_string()][..], 128, "32-bit"));
        let (played, errors) = mock::results();
        assert!(played >= 60, "{played} buffers");
        assert_eq!(errors, 0, "every sample came back exactly");
        e.stop();
        // A driver that isn't installed: the status says so.
        c.engine.asio = Some(AsioSettings { driver: "Nope".into(), buffer_frames: None });
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut e = Engine::start(&c, tx, &HashMap::new(), &DefaultOverride::default());
        std::thread::sleep(std::time::Duration::from_millis(200));
        let st = e.status().asio.unwrap();
        assert!(st.error.unwrap().contains("isn't installed"));
        e.stop();
    }
}

#[cfg(test)]
mod vban_tests {
    use super::*;
    use tidepool_proto::model::Command;
    use tidepool_proto::vban::VbanFormat;

    /// A tone strip into A2, A2 sent as VBAN to this PC, received by a
    /// second strip: its meter shows the tone. Only the loopback address is
    /// used (nothing reaches the network) and no audio device is opened.
    #[test]
    fn a_vban_stream_goes_round_through_the_engine() {
        let port = 41_000 + (std::process::id() % 20_000) as u16;
        let mut c = MixerConfig::default_layout();
        let (s1, s2) = (c.strips[0].id, c.strips[1].id);
        let (a1, a2) = (c.buses[0].id, c.buses[1].id);
        c.apply(&Command::SetBusOutput { bus: a1, output: BusOutput::None }).unwrap();
        c.apply(&Command::SetStripSource { strip: s1, source: StripSource::Tone { freq: 1000.0, level_db: -12.0 } }).unwrap();
        c.apply(&Command::SetRoute { strip: s1, bus: a2, on: true, level_db: None }).unwrap();
        c.apply(&Command::SetBusLimiter { bus: a2, on: false }).unwrap();
        c.apply(&Command::AddVbanOutgoing { name: "Loop".into(), to: "127.0.0.1".into(), port: Some(port), format: Some(VbanFormat::Float32) }).unwrap();
        c.apply(&Command::AddVbanIncoming { name: "Loop".into(), from: "127.0.0.1".into(), port: Some(port) }).unwrap();
        let (out, inc) = (c.vban.outgoing[0].id, c.vban.incoming[0].id);
        c.apply(&Command::SetBusOutput { bus: a2, output: BusOutput::Vban { stream: out } }).unwrap();
        c.apply(&Command::SetStripSource { strip: s2, source: StripSource::Vban { stream: inc } }).unwrap();
        c.apply(&Command::SetRoute { strip: s2, bus: a1, on: true, level_db: None }).unwrap();
        // Off: no sockets, and the statuses say why.
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut e = Engine::start(&c, tx, &HashMap::new(), &DefaultOverride::default());
        let st = e.status();
        assert!(st.inputs.iter().any(|i| i.error.as_deref().is_some_and(|m| m.contains("VBAN) is off"))), "{:?}", st.inputs);
        e.stop();
        // On.
        c.apply(&Command::SetVbanEnabled { on: true }).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut e = Engine::start(&c, tx, &HashMap::new(), &DefaultOverride::default());
        let end = std::time::Instant::now() + std::time::Duration::from_secs(4);
        let mut peak = 0.0f32;
        while std::time::Instant::now() < end && peak < 0.2 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let m = e.meters();
            peak = m.strips.iter().find(|x| x.id == s2).map_or(0.0, |x| x.peak[0]);
        }
        let want = tidepool_dsp::db_to_lin(-12.0);
        assert!((peak - want).abs() < 0.02, "the tone came back: {peak} vs {want}");
        let st = e.status();
        let vin = st.inputs.iter().find(|i| i.name.contains("VBAN")).unwrap();
        let vout = st.outputs.iter().find(|o| o.name.contains("VBAN")).unwrap();
        assert!(vin.ok && vout.ok, "{vin:?} {vout:?}");
        // Rebuilds (a strip added, then another) keep the stream going: the
        // receiver keeps its port instead of taking it again.
        for round in 0..2 {
            c.apply(&Command::AddStrip { name: None, source: None }).unwrap();
            assert!(e.update(&c, &HashMap::new(), &DefaultOverride::default()), "round {round}");
            let end = std::time::Instant::now() + std::time::Duration::from_secs(4);
            let (mut ok, mut peak) = (false, 0.0f32);
            while std::time::Instant::now() < end && !(ok && peak > 0.2) {
                std::thread::sleep(std::time::Duration::from_millis(50));
                let st = e.status();
                let vin = st.inputs.iter().find(|i| i.name.contains("VBAN")).unwrap();
                assert_eq!(vin.error, None, "round {round}");
                ok = vin.ok;
                peak = e.meters().strips.iter().find(|x| x.id == s2).map_or(0.0, |x| x.peak[0]);
            }
            assert!(ok && (peak - want).abs() < 0.02, "round {round}: still coming back: {peak}");
        }
        e.stop();
    }
}
