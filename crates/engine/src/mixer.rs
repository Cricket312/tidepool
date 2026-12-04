//! The real-time mixer: input strips -> per-route sends -> buses -> submix
//! sends -> devices.
//!
//! Signal flow per strip:
//!   input -> gain -> phase/mono -> gate -> EQ -> compressor -> [meter]
//!         -> pre-fader sends (after mute/solo)
//!         -> fader + balance + mute/solo -> post-fader sends
//! Each send: channel mode -> delay (latency compensation) -> level -> bus.
//! Per bus, in dependency order (every bus after the buses sending to it):
//!   sum -> fader/mute -> EQ -> submix sends -> safety limiter -> mono fold
//!       -> clamp -> [meter] -> output delay -> device
//!
//! `process` never allocates, locks, or blocks. All buffers are sized when
//! the mixer is built (on the control thread) and the mixer is then moved to
//! the clock thread. Structural changes (adding strips, changing devices)
//! build a new mixer; parameter and routing changes arrive as [`RtMsg`]s, and
//! new delay lines as [`RtAlloc`]s.

use std::sync::Arc;

use rtrb::{Consumer, Producer};
use tidepool_dsp::{db_to_lin, GainSmoother, SafetyLimiter, StereoMeter};
use tidepool_proto::model::{MixerConfig, RouteChannels, FADER_OFF_DB, MAX_BUS_DELAY_MS, MAX_ROUTE_DELAY_MS};
use tidepool_proto::surround::{convert_matrix, downmix_matrix, route_matrix, BusLayout, MAX_BUS_CHANNELS};

use crate::bridge::{BridgeConsumer, BridgeProducer};
use crate::delay::DelayLine;
use crate::fx::Chain;
use crate::keys::{KeyBank, KeyMap};
use crate::recorder::RecTaps;
use crate::meters::MeterBank;
use crate::rt::{Owner, RtAlloc, RtMsg, StripScalars, Trash, MAX_BUSES, MAX_STRIPS};
use crate::MAX_BLOCK;

/// Frames for a delay given in milliseconds (route or bus).
pub fn delay_frames(ms: f32, sample_rate: u32) -> usize {
    (ms.clamp(0.0, MAX_ROUTE_DELAY_MS.max(MAX_BUS_DELAY_MS)) * sample_rate as f32 / 1000.0).round() as usize
}

/// Capacity of every delay line: the longest allowed delay, so later changes
/// never need a new allocation.
pub fn delay_capacity(sample_rate: u32) -> usize {
    delay_frames(MAX_ROUTE_DELAY_MS.max(MAX_BUS_DELAY_MS), sample_rate)
}

/// Gain ramps for faders, mutes and routes: long enough to be click-free,
/// short enough to feel immediate.
const RAMP_MS: f32 = 15.0;

pub enum StripInput {
    None,
    Bridge(BridgeConsumer),
    /// A constant signal; used by tests.
    Constant([f32; 2]),
    /// Sine test tone: phase and per-sample phase increment (radians), amplitude.
    Tone { phase: f32, inc: f32, amp: f32 },
    /// Written by the clock thread just before each block (ASIO inputs:
    /// same clock, no buffering). Holds MAX_BLOCK stereo frames.
    Direct(Vec<f32>),
}

pub enum BusSink {
    /// Not connected to a device (still metered).
    None,
    /// The clock device; the caller reads the bus buffer after `process`.
    Main,
    /// A secondary device, fed through a clock bridge.
    Bridge(BridgeProducer),
    /// A surround bus into a secondary device or a cable: one bridge per
    /// channel pair (all fed the same way, so they stay sample-aligned).
    Pairs(Vec<BridgeProducer>),
    /// A ring a network sender drains (VBAN): stereo, dropped when full.
    Net(Producer<f32>),
}

struct StripRt {
    input: StripInput,
    p: StripScalars,
    gain: GainSmoother,
    out_l: GainSmoother,
    out_r: GainSmoother,
    /// Mute/solo gate for pre-fader sends (they ignore the fader, not mute).
    pre: GainSmoother,
    /// Effects, after gain, phase and mono; before the fader.
    chain: Box<Chain>,
    meter: StereoMeter,
    /// One send per bus slot; gain target 0 means "not routed".
    routes: Vec<RouteRt>,
}

struct RouteRt {
    gain: GainSmoother,
    pre_fader: bool,
    channels: RouteChannels,
    /// Where it lands on a surround bus: weights of left and right per bus
    /// channel.
    matrix: [[f32; 2]; MAX_BUS_CHANNELS],
    /// Latency compensation, only for routes that have (had) a delay.
    delay: Option<Box<DelayLine>>,
}

impl RouteRt {
    fn silent(&self) -> bool {
        self.gain.is_settled() && self.gain.current() == 0.0
    }
}

struct BusRt {
    layout: BusLayout,
    /// Channels in `buf` (2 for stereo).
    ch: usize,
    fader_db: f32,
    mute: bool,
    fader: GainSmoother,
    /// Effects, after the fader and before sends and the safety limiter.
    chain: Box<Chain>,
    limiter_on: bool,
    limiter: SafetyLimiter,
    /// Surround buses: one more limiter per further channel pair.
    pair_limiters: Vec<SafetyLimiter>,
    meter: StereoMeter,
    mono: bool,
    /// Submix send level to each bus slot (target 0 = no send).
    sends: Vec<GainSmoother>,
    /// Output synchronisation delay, only for buses that have (had) one.
    delay: Option<Box<DelayLine>>,
    buf: Vec<f32>,
    sink: BusSink,
}

pub struct Mixer {
    strips: Vec<StripRt>,
    buses: Vec<BusRt>,
    /// Processing order of bus slots.
    order: [u8; MAX_BUSES],
    order_len: usize,
    /// Processing order of strip slots (sidechain keys first).
    strip_order: [u8; MAX_STRIPS],
    strip_order_len: usize,
    /// Sidechain key taps of the strips and buses used as keys.
    keys: KeyBank,
    /// Config ids by slot (for recording taps, which follow ids).
    strip_ids: Vec<u32>,
    bus_ids: Vec<u32>,
    /// A recording in progress.
    rec: Option<Box<RecTaps>>,
    /// Strip signal after effects: the pre-fader tap.
    scratch: Vec<f32>,
    /// Strip signal after fader and balance: the post-fader tap.
    post: Vec<f32>,
    /// A send after its channel mode / delay; also the submix copy.
    tmp: Vec<f32>,
    tmp2: Vec<f32>,
    /// A surround bus folded to stereo (meters, keys, recording), or one
    /// of its channel pairs.
    mixdown: Vec<f32>,
    meters: Arc<MeterBank>,
    msgs: Consumer<RtMsg>,
    allocs: Option<Consumer<RtAlloc>>,
    trash: Option<Producer<Trash>>,
    main_bus: Option<usize>,
    /// The whole output's level: 1, or ramping to or from silence around a
    /// profile switch.
    fade: GainSmoother,
}

/// Balance law for stereo sources: centre is unity on both sides; turning
/// towards one side attenuates the other.
#[inline]
fn balance(pan: f32) -> (f32, f32) {
    ((1.0 - pan).min(1.0), (1.0 + pan).min(1.0))
}

fn fader_lin(db: f32) -> f32 {
    if db <= FADER_OFF_DB {
        0.0
    } else {
        db_to_lin(db)
    }
}

pub fn strip_scalars(s: &tidepool_proto::model::StripConfig) -> StripScalars {
    StripScalars {
        gain_db: s.gain_db,
        fader_db: s.fader_db,
        pan: s.pan,
        mute: s.mute,
        solo: s.solo,
        mono: s.mono,
        invert: s.invert_phase,
    }
}

/// Bus processing order for `config` in the real-time format.
pub fn rt_bus_order(config: &MixerConfig) -> ([u8; MAX_BUSES], u8) {
    let mut order = [0u8; MAX_BUSES];
    // A cycle can't be in an accepted config; fall back to display order.
    let list = config.bus_order().unwrap_or_else(|| (0..config.buses.len()).collect());
    let n = list.len().min(MAX_BUSES);
    for (dst, src) in order.iter_mut().zip(list.into_iter().take(n)) {
        *dst = src as u8;
    }
    (order, n as u8)
}

/// Strip processing order for `config` in the real-time format: strips
/// that are sidechain keys for other strips come first.
pub fn rt_strip_order(config: &MixerConfig) -> ([u8; MAX_STRIPS], u8) {
    let mut order = [0u8; MAX_STRIPS];
    let list = config.strip_key_order();
    let n = list.len().min(MAX_STRIPS);
    for (dst, src) in order.iter_mut().zip(list.into_iter().take(n)) {
        *dst = src as u8;
    }
    (order, n as u8)
}

/// Slots of the strips and buses used as sidechain keys in `config`.
pub fn key_sources(config: &MixerConfig, map: &KeyMap) -> Vec<Owner> {
    let mut v: Vec<Owner> = config.sidechain_keys().into_iter().filter_map(|(_, k)| map.owner(k)).collect();
    v.sort_by_key(|o| match o {
        Owner::Strip(i) => (0, *i),
        Owner::Bus(i) => (1, *i),
    });
    v.dedup();
    v
}

/// Apply a route's channel mode from `src` into `dst`.
fn shuffle(mode: RouteChannels, src: &[f32], dst: &mut [f32]) {
    for (d, s) in dst.chunks_exact_mut(2).zip(src.chunks_exact(2)) {
        let (l, r) = match mode {
            RouteChannels::Stereo => (s[0], s[1]),
            RouteChannels::Mono => {
                let m = 0.5 * (s[0] + s[1]);
                (m, m)
            }
            RouteChannels::Left => (s[0], s[0]),
            RouteChannels::Right => (s[1], s[1]),
            RouteChannels::Swap => (s[1], s[0]),
        };
        d[0] = l;
        d[1] = r;
    }
}

/// `dst += src * gain`, ramping when the gain is moving.
#[inline]
fn mix_into(dst: &mut [f32], src: &[f32], gain: &mut GainSmoother) {
    if gain.is_settled() {
        let g = gain.current();
        for (d, x) in dst.iter_mut().zip(src.iter()) {
            *d += x * g;
        }
    } else {
        for (d, x) in dst.chunks_exact_mut(2).zip(src.chunks_exact(2)) {
            let g = gain.next();
            d[0] += x[0] * g;
            d[1] += x[1] * g;
        }
    }
}

/// `dst` (`ch` channels) += stereo `src` through a route's speaker weights,
/// times its (possibly ramping) gain.
#[inline]
fn mix_matrix(dst: &mut [f32], ch: usize, src: &[f32], gain: &mut GainSmoother, m: &[[f32; 2]; MAX_BUS_CHANNELS]) {
    for (d, x) in dst.chunks_exact_mut(ch).zip(src.chunks_exact(2)) {
        let g = gain.next();
        let (l, r) = (x[0] * g, x[1] * g);
        for (c, y) in d.iter_mut().enumerate() {
            let w = m[c];
            *y += w[0] * l + w[1] * r;
        }
    }
}

/// `dst` (`dch` channels) += `src` (`sch` channels) through a layout
/// conversion (`m[d][s]`), times the send's gain.
#[inline]
fn mix_convert(dst: &mut [f32], dch: usize, src: &[f32], sch: usize, gain: &mut GainSmoother, m: &[[f32; MAX_BUS_CHANNELS]; MAX_BUS_CHANNELS]) {
    for (d, x) in dst.chunks_exact_mut(dch).zip(src.chunks_exact(sch)) {
        let g = gain.next();
        for (c, y) in d.iter_mut().enumerate() {
            let row = &m[c];
            let mut acc = 0.0;
            for (s, v) in x.iter().enumerate() {
                acc += row[s] * v;
            }
            *y += acc * g;
        }
    }
}

/// A surround buffer folded to stereo into `out`.
fn fold(src: &[f32], ch: usize, m: &[[f32; 2]; MAX_BUS_CHANNELS], out: &mut [f32]) {
    for (d, x) in out.chunks_exact_mut(2).zip(src.chunks_exact(ch)) {
        let (mut l, mut r) = (0.0, 0.0);
        for (c, v) in x.iter().enumerate() {
            l += m[c][0] * v;
            r += m[c][1] * v;
        }
        d[0] = l;
        d[1] = r;
    }
}

/// Copy channel pair `p` of an interleaved buffer to stereo `out`, or back.
fn get_pair(src: &[f32], ch: usize, p: usize, out: &mut [f32]) {
    for (d, x) in out.chunks_exact_mut(2).zip(src.chunks_exact(ch)) {
        d[0] = x[2 * p];
        d[1] = x[2 * p + 1];
    }
}

fn put_pair(dst: &mut [f32], ch: usize, p: usize, src: &[f32]) {
    for (x, d) in src.chunks_exact(2).zip(dst.chunks_exact_mut(ch)) {
        d[2 * p] = x[0];
        d[2 * p + 1] = x[1];
    }
}

impl Mixer {
    /// Build a mixer for `config`. `inputs` and `sinks` are in strip/bus
    /// order. Initial parameters come straight from the config; gains start
    /// at their targets so a rebuild doesn't fade everything in.
    pub fn new(
        sample_rate: u32,
        config: &MixerConfig,
        inputs: Vec<StripInput>,
        sinks: Vec<BusSink>,
        msgs: Consumer<RtMsg>,
        meters: Arc<MeterBank>,
    ) -> Self {
        assert_eq!(inputs.len(), config.strips.len());
        assert_eq!(sinks.len(), config.buses.len());
        let any_solo = config.strips.iter().any(|s| s.solo);
        let strip_ids: Vec<u32> = config.strips.iter().map(|s| s.id).collect();
        let bus_ids: Vec<u32> = config.buses.iter().map(|b| b.id).collect();
        let map = KeyMap { strips: &strip_ids, buses: &bus_ids };
        let line = |ms: f32| {
            let d = delay_frames(ms, sample_rate);
            (d > 0).then(|| Box::new(DelayLine::new(delay_capacity(sample_rate), d, sample_rate)))
        };
        let strips = config
            .strips
            .iter()
            .zip(inputs)
            .map(|(s, input)| {
                let p = strip_scalars(s);
                let routes = config
                    .buses
                    .iter()
                    .map(|b| {
                        let r = config.effective_route(s, b);
                        RouteRt {
                            gain: GainSmoother::new(r.map(|r| fader_lin(r.level_db)).unwrap_or(0.0), sample_rate, RAMP_MS),
                            pre_fader: r.is_some_and(|r| r.pre_fader),
                            channels: r.map(|r| r.channels).unwrap_or_default(),
                            matrix: route_matrix(b.layout, r.map(|r| r.position).unwrap_or_default()),
                            delay: r.and_then(|r| line(r.delay_ms)),
                        }
                    })
                    .collect();
                let (l, r) = balance(p.pan);
                let audible = !p.mute && (!any_solo || p.solo);
                let f = if audible { fader_lin(p.fader_db) } else { 0.0 };
                StripRt {
                    input,
                    p,
                    gain: GainSmoother::new(db_to_lin(p.gain_db), sample_rate, RAMP_MS),
                    out_l: GainSmoother::new(f * l, sample_rate, RAMP_MS),
                    out_r: GainSmoother::new(f * r, sample_rate, RAMP_MS),
                    pre: GainSmoother::new(if audible { 1.0 } else { 0.0 }, sample_rate, RAMP_MS),
                    chain: Box::new(Chain::new_keyed(&s.effects, s.effects_bypass, sample_rate, &[], &map)),
                    meter: StereoMeter::new(sample_rate),
                    routes,
                }
            })
            .collect();
        let mut main_bus = None;
        let buses = config
            .buses
            .iter()
            .zip(sinks)
            .enumerate()
            .map(|(i, (b, sink))| {
                if matches!(sink, BusSink::Main) {
                    main_bus = Some(i);
                }
                let g = if b.mute { 0.0 } else { fader_lin(b.fader_db) };
                let sends = config
                    .buses
                    .iter()
                    .map(|to| GainSmoother::new(b.send(to.id).map(|s| fader_lin(s.level_db)).unwrap_or(0.0), sample_rate, RAMP_MS))
                    .collect();
                let ch = b.layout.channels();
                BusRt {
                    layout: b.layout,
                    ch,
                    fader_db: b.fader_db,
                    mute: b.mute,
                    fader: GainSmoother::new(g, sample_rate, RAMP_MS),
                    chain: Box::new(Chain::new_keyed(&b.effects, b.effects_bypass, sample_rate, &[], &map)),
                    limiter_on: b.limiter,
                    limiter: SafetyLimiter::new(sample_rate),
                    pair_limiters: (1..ch / 2).map(|_| SafetyLimiter::new(sample_rate)).collect(),
                    meter: StereoMeter::new(sample_rate),
                    mono: b.mono,
                    sends,
                    delay: {
                        let d = delay_frames(b.delay_ms, sample_rate);
                        (d > 0).then(|| Box::new(DelayLine::with_channels(delay_capacity(sample_rate), d, sample_rate, ch)))
                    },
                    buf: vec![0.0; MAX_BLOCK * ch],
                    sink,
                }
            })
            .collect();
        let (order, len) = rt_bus_order(config);
        let (strip_order, strip_len) = rt_strip_order(config);
        let keys = KeyBank::new(config.strips.len(), config.buses.len(), key_sources(config, &map));
        Self {
            strips,
            buses,
            order,
            order_len: len as usize,
            strip_order,
            strip_order_len: strip_len as usize,
            keys,
            strip_ids,
            bus_ids,
            rec: None,
            scratch: vec![0.0; MAX_BLOCK * 2],
            post: vec![0.0; MAX_BLOCK * 2],
            tmp: vec![0.0; MAX_BLOCK * MAX_BUS_CHANNELS],
            tmp2: vec![0.0; MAX_BLOCK * 2],
            mixdown: vec![0.0; MAX_BLOCK * 2],
            meters,
            msgs,
            allocs: None,
            trash: None,
            main_bus,
            fade: GainSmoother::new(1.0, sample_rate, RAMP_MS),
        }
    }

    /// Silent now, after a fade to 0: the moment to swap mixers.
    pub(crate) fn faded_out(&self) -> bool {
        self.fade.is_settled() && self.fade.current() == 0.0
    }

    /// Start silent and fade in (a mixer taking over after a fade out).
    pub(crate) fn fade_in(&mut self) {
        self.fade.reset(0.0);
        self.fade.set_target(1.0);
    }

    /// Connect the queues for buffers allocated on the control side
    /// (delay lines) and for returning the ones they replace.
    pub fn with_alloc_queues(mut self, allocs: Consumer<RtAlloc>, trash: Producer<Trash>) -> Self {
        self.allocs = Some(allocs);
        self.trash = Some(trash);
        self
    }

    /// Delay-line capacity per [strip][bus] (0 = no line), for the control
    /// side to know which delay changes need a new allocation.
    pub fn delay_capacities(&self) -> Vec<Vec<usize>> {
        self.strips
            .iter()
            .map(|s| s.routes.iter().map(|r| r.delay.as_ref().map(|d| d.capacity()).unwrap_or(0)).collect())
            .collect()
    }

    /// Take a strip's input (leaving none), for moving it into a rebuilt
    /// mixer. Moves only: no allocation or freeing (audio-thread safe).
    pub(crate) fn take_input(&mut self, slot: usize) -> StripInput {
        match self.strips.get_mut(slot) {
            Some(s) => std::mem::replace(&mut s.input, StripInput::None),
            None => StripInput::None,
        }
    }

    /// Put a moved input in place of a placeholder.
    pub(crate) fn put_input(&mut self, slot: usize, input: StripInput) {
        if let Some(s) = self.strips.get_mut(slot) {
            let placeholder = std::mem::replace(&mut s.input, input);
            debug_assert!(matches!(placeholder, StripInput::None));
            std::mem::forget(placeholder); // StripInput::None owns nothing
        }
    }

    pub(crate) fn take_sink(&mut self, slot: usize) -> BusSink {
        match self.buses.get_mut(slot) {
            Some(b) => std::mem::replace(&mut b.sink, BusSink::None),
            None => BusSink::None,
        }
    }

    pub(crate) fn put_sink(&mut self, slot: usize, sink: BusSink) {
        if let Some(b) = self.buses.get_mut(slot) {
            let placeholder = std::mem::replace(&mut b.sink, sink);
            debug_assert!(matches!(placeholder, BusSink::None));
            std::mem::forget(placeholder);
        }
    }

    /// The clock thread's input for strip `slot` for the next block
    /// (interleaved stereo; a `Direct` input only).
    pub fn feed(&mut self, slot: usize, frames: &[f32]) {
        if let Some(StripInput::Direct(b)) = self.strips.get_mut(slot).map(|s| &mut s.input) {
            let n = frames.len().min(b.len());
            b[..n].copy_from_slice(&frames[..n]);
        }
    }

    /// Bus `slot`'s output of the last block (`frames` long), with its channel
    /// count (for outputs the clock thread writes itself, like ASIO's).
    pub fn bus_output(&self, slot: usize, frames: usize) -> Option<(&[f32], usize)> {
        self.buses.get(slot).map(|b| (&b.buf[..frames.min(MAX_BLOCK) * b.ch], b.ch))
    }

    /// Output delay-line capacity per bus (0 = no line).
    pub fn bus_delay_capacities(&self) -> Vec<usize> {
        self.buses.iter().map(|b| b.delay.as_ref().map(|d| d.capacity()).unwrap_or(0)).collect()
    }

    /// Hand something back to the control side to be freed.
    fn discard(&mut self, old: Option<Trash>) {
        if let (Some(old), Some(trash)) = (old, self.trash.as_mut()) {
            // A full trash queue would mean the control side stopped
            // collecting; leaking is better than freeing here.
            if let Err(rtrb::PushError::Full(b)) = trash.push(old) {
                std::mem::forget(b);
            }
        }
    }

    fn chain_mut(&mut self, owner: Owner) -> Option<&mut Box<Chain>> {
        match owner {
            Owner::Strip(i) => self.strips.get_mut(i as usize).map(|s| &mut s.chain),
            Owner::Bus(i) => self.buses.get_mut(i as usize).map(|b| &mut b.chain),
        }
    }

    /// Audio thread, at a mixer swap: apply everything still queued for the
    /// old mixer (e.g. a recording that was just started), so it isn't lost.
    pub fn drain_allocs(&mut self) {
        while let Some(a) = self.allocs.as_mut().and_then(|q| q.pop().ok()) {
            self.handle_alloc(a);
        }
    }

    /// Audio thread, at a mixer swap: carry a running recording over from
    /// the old mixer, finding each track's slot in this one (a track whose
    /// strip or bus is gone records silence).
    pub fn adopt_recording(&mut self, old: &mut Mixer) {
        if let Some(mut r) = old.rec.take() {
            r.resolve(&self.strip_ids, &self.bus_ids);
            let replaced = self.rec.replace(r).map(Trash::Record);
            self.discard(replaced);
        }
    }

    /// Whether a recording is running in this mixer.
    pub fn is_recording(&self) -> bool {
        self.rec.is_some()
    }

    fn handle_alloc(&mut self, a: RtAlloc) {
        let old = match a {
            RtAlloc::RouteDelay { strip, bus, line } => match self.strips.get_mut(strip as usize).and_then(|s| s.routes.get_mut(bus as usize)) {
                Some(r) => r.delay.replace(line),
                None => Some(line),
            }
            .map(Trash::Delay),
            RtAlloc::BusDelay { slot, line } => match self.buses.get_mut(slot as usize) {
                Some(b) => b.delay.replace(line),
                None => Some(line),
            }
            .map(Trash::Delay),
            RtAlloc::Chain { owner, mut chain } => match self.chain_mut(owner) {
                Some(cur) => {
                    // Kept effects (and their state) move into the new chain.
                    chain.adopt(cur);
                    Some(Trash::Chain(std::mem::replace(cur, chain)))
                }
                None => Some(Trash::Chain(chain)),
            },
            RtAlloc::KeyTap { owner, tap } => self.keys.replace(owner, tap).map(Trash::KeyTap),
            RtAlloc::Record(mut taps) => {
                taps.resolve(&self.strip_ids, &self.bus_ids);
                self.rec.replace(taps).map(Trash::Record)
            }
        };
        self.discard(old);
    }

    fn handle(&mut self, m: RtMsg) {
        match m {
            RtMsg::Strip { slot, p } => {
                if let Some(s) = self.strips.get_mut(slot as usize) {
                    s.p = p;
                }
            }
            RtMsg::Route { strip, bus, gain_db } => {
                if let Some(r) = self.strips.get_mut(strip as usize).and_then(|s| s.routes.get_mut(bus as usize)) {
                    r.gain.set_target(gain_db.map(fader_lin).unwrap_or(0.0));
                }
            }
            RtMsg::RouteOpts { strip, bus, pre_fader, channels, position } => {
                let layout = self.buses.get(bus as usize).map(|b| b.layout).unwrap_or_default();
                if let Some(r) = self.strips.get_mut(strip as usize).and_then(|s| s.routes.get_mut(bus as usize)) {
                    r.pre_fader = pre_fader;
                    r.channels = channels;
                    r.matrix = route_matrix(layout, position);
                }
            }
            RtMsg::RouteDelay { strip, bus, frames } => {
                if let Some(d) = self.strips.get_mut(strip as usize).and_then(|s| s.routes.get_mut(bus as usize)).and_then(|r| r.delay.as_mut()) {
                    d.set_delay(frames as usize);
                }
            }
            RtMsg::Fx { owner, index, id, enabled, mix, p, key } => {
                if let Some(c) = self.chain_mut(owner) {
                    c.set(index as usize, id, enabled, mix, &p, key);
                }
            }
            RtMsg::StripOrder { order, len } => {
                let len = (len as usize).min(MAX_STRIPS);
                // Only accept a permutation of the current strips.
                let mut seen = [false; MAX_STRIPS];
                let ok = len == self.strips.len()
                    && order[..len].iter().all(|&i| {
                        let i = i as usize;
                        i < len && !std::mem::replace(&mut seen[i], true)
                    });
                if ok {
                    self.strip_order = order;
                    self.strip_order_len = len;
                }
            }
            RtMsg::ChainBypass { owner, on } => {
                if let Some(c) = self.chain_mut(owner) {
                    c.bypass = on;
                }
            }
            RtMsg::Bus { slot, fader_db, mute, limiter } => {
                if let Some(b) = self.buses.get_mut(slot as usize) {
                    b.fader_db = fader_db;
                    b.mute = mute;
                    b.limiter_on = limiter;
                }
            }
            RtMsg::BusSend { from, to, gain_db } => {
                if let Some(g) = self.buses.get_mut(from as usize).and_then(|b| b.sends.get_mut(to as usize)) {
                    g.set_target(gain_db.map(fader_lin).unwrap_or(0.0));
                }
            }
            RtMsg::BusOrder { order, len } => {
                let len = (len as usize).min(MAX_BUSES);
                // Only accept a complete permutation of the current buses.
                if len == self.buses.len() && order[..len].iter().all(|&i| (i as usize) < len) {
                    self.order = order;
                    self.order_len = len;
                }
            }
            RtMsg::BusMono { slot, on } => {
                if let Some(b) = self.buses.get_mut(slot as usize) {
                    b.mono = on;
                }
            }
            RtMsg::BusDelay { slot, frames } => {
                if let Some(d) = self.buses.get_mut(slot as usize).and_then(|b| b.delay.as_mut()) {
                    d.set_delay(frames as usize);
                }
            }
            RtMsg::Fade { to } => self.fade.set_target(to.clamp(0.0, 1.0)),
        }
    }

    /// Process `frames` (<= MAX_BLOCK) and return the main bus's output, if
    /// there is a main bus.
    pub fn process(&mut self, frames: usize) -> Option<(&[f32], usize)> {
        let frames = frames.min(MAX_BLOCK);
        while let Some(a) = self.allocs.as_mut().and_then(|q| q.pop().ok()) {
            self.handle_alloc(a);
        }
        while let Ok(m) = self.msgs.pop() {
            self.handle(m);
        }
        // A stopped recording goes back to be freed.
        if self.rec.as_ref().is_some_and(|r| r.stop.load(std::sync::atomic::Ordering::Relaxed)) {
            let old = self.rec.take().map(Trash::Record);
            self.discard(old);
        }
        if let Some(r) = self.rec.as_mut() {
            r.begin_block();
        }
        let n = frames * 2;
        let Mixer { strips, buses, scratch, post, tmp, tmp2, mixdown, meters, order, order_len, strip_order, strip_order_len, keys, rec, fade, .. } = self;
        // Every bus takes the same fade curve this block.
        let fade_now = (!(fade.is_settled() && fade.current() == 1.0)).then(|| fade.clone());
        // `tmp` stays whole: a surround bus's submix copy needs all its channels.
        let (scratch, post, tmp2, mixdown) = (&mut scratch[..n], &mut post[..n], &mut tmp2[..n], &mut mixdown[..n]);
        for b in buses.iter_mut() {
            b.buf[..frames * b.ch].fill(0.0);
        }
        let any_solo = strips.iter().any(|s| s.p.solo);

        // Strips in key order: a strip that keys another one is processed
        // first, so its key is from this block.
        for &slot in strip_order[..*strip_order_len].iter() {
            let si = slot as usize;
            let Some(s) = strips.get_mut(si) else { continue };
            let has_input = match &mut s.input {
                StripInput::None => false,
                StripInput::Bridge(c) => {
                    c.pull(scratch);
                    true
                }
                StripInput::Constant(v) => {
                    for f in scratch.chunks_exact_mut(2) {
                        f[0] = v[0];
                        f[1] = v[1];
                    }
                    true
                }
                StripInput::Direct(b) => {
                    scratch.copy_from_slice(&b[..n]);
                    true
                }
                StripInput::Tone { phase, inc, amp } => {
                    for f in scratch.chunks_exact_mut(2) {
                        let v = phase.sin() * *amp;
                        f[0] = v;
                        f[1] = v;
                        *phase += *inc;
                        if *phase > std::f32::consts::TAU {
                            *phase -= std::f32::consts::TAU;
                        }
                    }
                    true
                }
            };

            if !has_input {
                s.meter.process_silence(frames);
                meters.strips[si].publish(&s.meter.take(), 0.0, false);
                if let Some(t) = keys.tap_mut(Owner::Strip(slot as u16)) {
                    t.write_silence(frames);
                }
                continue;
            }

            s.gain.set_target(db_to_lin(s.p.gain_db));
            s.gain.apply_stereo(scratch);
            if s.p.invert {
                for x in scratch.iter_mut() {
                    *x = -*x;
                }
            }
            if s.p.mono {
                for f in scratch.chunks_exact_mut(2) {
                    let m = 0.5 * (f[0] + f[1]);
                    f[0] = m;
                    f[1] = m;
                }
            }
            let fx = s.chain.process_keyed(scratch, keys, meters.strip_fx.get(si));
            s.meter.process(scratch);
            meters.strips[si].publish(&s.meter.take(), fx.reduction_db, fx.gate_open);
            // As a sidechain key: after its effects and mute, before the
            // fader (moving the fader doesn't change what it ducks).
            if let Some(t) = keys.tap_mut(Owner::Strip(slot as u16)) {
                if s.p.mute {
                    t.write_silence(frames);
                } else {
                    t.write(scratch);
                }
            }
            // Recorded at the same point (muted: silence, written at the
            // end of the block).
            if let Some(r) = rec.as_mut() {
                if !s.p.mute {
                    r.write(Owner::Strip(slot as u16), scratch);
                }
            }

            let audible = !s.p.mute && (!any_solo || s.p.solo);
            let f = if audible { fader_lin(s.p.fader_db) } else { 0.0 };
            let (bl, br) = balance(s.p.pan);
            s.out_l.set_target(f * bl);
            s.out_r.set_target(f * br);
            s.pre.set_target(if audible { 1.0 } else { 0.0 });

            let any_delay = s.routes.iter().any(|r| r.delay.is_some());
            let any_pre = s.routes.iter().any(|r| r.pre_fader && !r.silent());
            let post_silent = s.out_l.is_settled() && s.out_r.is_settled() && s.out_l.current() == 0.0 && s.out_r.current() == 0.0;
            let pre_silent = s.pre.is_settled() && s.pre.current() == 0.0;
            if post_silent && (pre_silent || !any_pre) && !any_delay {
                continue; // nothing reaches any bus
            }

            // Post-fader tap.
            if s.out_l.is_settled() && s.out_r.is_settled() {
                let (gl, gr) = (s.out_l.current(), s.out_r.current());
                if gl == 0.0 && gr == 0.0 {
                    post.fill(0.0);
                } else {
                    for (d, x) in post.chunks_exact_mut(2).zip(scratch.chunks_exact(2)) {
                        d[0] = x[0] * gl;
                        d[1] = x[1] * gr;
                    }
                }
            } else {
                for (d, x) in post.chunks_exact_mut(2).zip(scratch.chunks_exact(2)) {
                    d[0] = x[0] * s.out_l.next();
                    d[1] = x[1] * s.out_r.next();
                }
            }
            // Pre-fader tap (only if a send uses it): mute/solo still apply.
            if any_pre {
                s.pre.apply_stereo(scratch);
            }

            for (route, bus) in s.routes.iter_mut().zip(buses.iter_mut()) {
                if route.silent() && route.delay.is_none() {
                    continue;
                }
                let tap: &[f32] = if route.pre_fader { scratch } else { post };
                let src: &[f32] = if route.channels == RouteChannels::Stereo {
                    tap
                } else {
                    let t = &mut tmp[..n];
                    shuffle(route.channels, tap, t);
                    t
                };
                let src: &[f32] = match route.delay.as_mut() {
                    Some(d) => {
                        d.process(src, tmp2);
                        tmp2
                    }
                    None => src,
                };
                if !route.silent() {
                    if bus.ch == 2 {
                        mix_into(&mut bus.buf[..n], src, &mut route.gain);
                    } else {
                        mix_matrix(&mut bus.buf[..frames * bus.ch], bus.ch, src, &mut route.gain, &route.matrix);
                    }
                }
            }
        }

        // Buses in dependency order; submix sends feed buses processed later.
        for k in 0..*order_len {
            let bi = order[k] as usize;
            let Some(b) = buses.get_mut(bi) else { continue };
            let ch = b.ch;
            let nb = frames * ch;
            let buf = &mut b.buf[..nb];
            let target = if b.mute { 0.0 } else { fader_lin(b.fader_db) };
            b.fader.set_target(target);
            b.fader.apply_interleaved(buf, ch);
            // Effects are stereo: a surround bus skips them.
            if ch == 2 {
                b.chain.process_keyed(buf, keys, meters.bus_fx.get(bi));
            }
            let has_sends = b.sends.iter().any(|g| !(g.is_settled() && g.current() == 0.0));
            if has_sends {
                tmp[..nb].copy_from_slice(buf);
                let from = b.layout;
                for to in 0..buses.len() {
                    if to == bi {
                        continue;
                    }
                    let (src_bus, dst_bus) = if bi < to {
                        let (a, c) = buses.split_at_mut(to);
                        (&mut a[bi], &mut c[0])
                    } else {
                        let (a, c) = buses.split_at_mut(bi);
                        (&mut c[0], &mut a[to])
                    };
                    let g = &mut src_bus.sends[to];
                    if g.is_settled() && g.current() == 0.0 {
                        continue;
                    }
                    if ch == 2 && dst_bus.ch == 2 {
                        mix_into(&mut dst_bus.buf[..n], &tmp[..n], g);
                    } else {
                        let dch = dst_bus.ch;
                        mix_convert(&mut dst_bus.buf[..frames * dch], dch, &tmp[..nb], ch, g, &convert_matrix(from, dst_bus.layout));
                    }
                }
            }
            let b = &mut buses[bi];
            let buf = &mut b.buf[..nb];
            if b.limiter_on {
                if ch == 2 {
                    b.limiter.process_stereo(buf);
                } else {
                    // One limiter per channel pair.
                    for p in 0..ch / 2 {
                        get_pair(buf, ch, p, mixdown);
                        let lim = if p == 0 { &mut b.limiter } else { &mut b.pair_limiters[p - 1] };
                        lim.process_stereo(mixdown);
                        put_pair(buf, ch, p, mixdown);
                    }
                }
            }
            if b.mono && ch == 2 {
                for f in buf.chunks_exact_mut(2) {
                    let m = 0.5 * (f[0] + f[1]);
                    f[0] = m;
                    f[1] = m;
                }
            }
            if let Some(f) = &fade_now {
                f.clone().apply_interleaved(buf, ch);
            }
            for x in buf.iter_mut() {
                // Last line of defence: never hand a device NaN/inf or >0 dBFS.
                *x = if x.is_finite() { x.clamp(-1.0, 1.0) } else { 0.0 };
            }
            // Meters, sidechain keys and recordings are stereo: a surround
            // bus folded down.
            let st: &[f32] = if ch == 2 {
                buf
            } else {
                fold(buf, ch, &downmix_matrix(b.layout), mixdown);
                mixdown
            };
            b.meter.process(st);
            let red = if b.limiter_on { b.pair_limiters.iter_mut().fold(b.limiter.take_reduction_db(), |r, l| r.min(l.take_reduction_db())) } else { 0.0 };
            meters.buses[bi].publish(&b.meter.take(), red, false);
            // As a sidechain key: the bus as heard (before its output delay).
            if let Some(t) = keys.tap_mut(Owner::Bus(bi as u16)) {
                t.write(st);
            }
            if let Some(r) = rec.as_mut() {
                r.write(Owner::Bus(bi as u16), st);
            }
            if let Some(d) = b.delay.as_mut().filter(|d| d.channels() == ch) {
                tmp[..nb].copy_from_slice(buf);
                d.process(&tmp[..nb], buf);
            }
            match &mut b.sink {
                BusSink::Bridge(p) if ch == 2 => p.push(buf),
                BusSink::Bridge(p) => {
                    fold(buf, ch, &downmix_matrix(b.layout), mixdown);
                    p.push(mixdown);
                }
                BusSink::Net(p) => {
                    let st: &[f32] = if ch == 2 {
                        buf
                    } else {
                        fold(buf, ch, &downmix_matrix(b.layout), mixdown);
                        mixdown
                    };
                    if let Ok(c) = p.write_chunk_uninit(st.len()) {
                        c.fill_from_iter(st.iter().copied());
                    }
                }
                BusSink::Pairs(ps) => {
                    for (p, prod) in ps.iter_mut().enumerate().take(ch / 2) {
                        get_pair(buf, ch, p, mixdown);
                        prod.push(mixdown);
                    }
                }
                BusSink::None | BusSink::Main => {}
            }
        }
        if let Some(r) = rec.as_mut() {
            r.end_block(frames);
        }
        if fade_now.is_some() {
            for _ in 0..frames {
                fade.next();
            }
        }

        match self.main_bus {
            Some(i) => {
                let b = &self.buses[i];
                Some((&b.buf[..frames * b.ch], b.ch))
            }
            None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtrb::RingBuffer;
    use tidepool_proto::model::{Command, MixerConfig, StripSource};

    fn setup(cfg: &MixerConfig, input: [f32; 2]) -> (Mixer, rtrb::Producer<RtMsg>, Arc<MeterBank>) {
        let (tx, rx) = RingBuffer::new(64);
        let ids: Vec<u32> = cfg.strips.iter().map(|s| s.id).collect();
        let bids: Vec<u32> = cfg.buses.iter().map(|b| b.id).collect();
        let meters = Arc::new(MeterBank::new(&ids, &bids));
        let inputs = cfg.strips.iter().map(|_| StripInput::Constant(input)).collect();
        let sinks = cfg.buses.iter().enumerate().map(|(i, _)| if i == 0 { BusSink::Main } else { BusSink::None }).collect();
        (Mixer::new(48_000, cfg, inputs, sinks, rx, meters.clone()), tx, meters)
    }

    fn one_strip_config() -> MixerConfig {
        let mut c = MixerConfig::default_layout();
        let second = c.strips[1].id;
        c.apply(&Command::RemoveStrip { strip: second }).unwrap();
        let s = c.strips[0].id;
        c.apply(&Command::SetStripSource { strip: s, source: StripSource::Input { device_id: None, channels: Default::default() } }).unwrap();
        c
    }

    /// Music (listed first) routed to the main bus, ducked under the
    /// microphone (listed second, routed nowhere). Both get constant 0.25.
    fn ducking_config(with_key: bool) -> (MixerConfig, u32, u32) {
        use tidepool_proto::effects::EffectType;
        use tidepool_proto::model::Target;
        let mut c = MixerConfig::default_layout();
        let (mic, music, bus) = (c.strips[0].id, c.strips[1].id, c.buses[0].id);
        c.apply(&Command::MoveStrip { strip: music, to_index: 0 }).unwrap();
        c.apply(&Command::SetStripSource { strip: music, source: StripSource::Input { device_id: None, channels: Default::default() } }).unwrap();
        for b in c.buses.iter().map(|b| b.id).collect::<Vec<_>>() {
            c.apply(&Command::SetRoute { strip: mic, bus: b, on: false, level_db: None }).unwrap();
            c.apply(&Command::SetRoute { strip: music, bus: b, on: b == bus, level_db: None }).unwrap();
        }
        c.apply(&Command::SetBusLimiter { bus, on: false }).unwrap();
        let t = Target::Strip(music);
        c.apply(&Command::AddEffect { target: t, effect_type: EffectType::Ducker, index: None }).unwrap();
        let duck = c.strip(music).unwrap().effects.last().unwrap().id;
        for (k, v) in [("attack", 1.0), ("hold", 0.0), ("release", 20.0)] {
            c.apply(&Command::SetEffectParam { target: t, effect: duck, param: k.into(), value: v }).unwrap();
        }
        if with_key {
            c.apply(&Command::SetEffectKey { target: t, effect: duck, key: Some(Target::Strip(mic)) }).unwrap();
        }
        (c, mic, duck)
    }

    #[test]
    fn ducking_follows_another_strip_in_the_same_block() {
        let (cfg, _, _) = ducking_config(true);
        assert_eq!(cfg.strip_key_order(), vec![1, 0], "the microphone is processed first");
        let (mut m, tx, _meters) = setup(&cfg, [0.25, 0.25]);
        let mut tx = tx;
        // Down 12 dB within the first block: the key is from this block, not
        // the previous one (which would leave block one untouched).
        let out = m.process(480).unwrap().0[2 * 479];
        let want = 0.25 * db_to_lin(-12.0);
        assert!((out - want).abs() < want * 0.01, "ducked in block one: {out} vs {want}");
        for _ in 0..10 {
            m.process(480);
        }
        assert!((m.process(480).unwrap().0[100] - want).abs() < want * 0.01);
        // Muting the microphone stops the ducking (key after mute)...
        let mic_slot = 1u16;
        let mut p = strip_scalars(&cfg.strips[1]);
        p.mute = true;
        tx.push(RtMsg::Strip { slot: mic_slot, p }).unwrap();
        for _ in 0..20 {
            m.process(480);
        }
        assert!((m.process(480).unwrap().0[100] - 0.25).abs() < 0.001, "back up after the mic is muted");
        // ...and its fader doesn't matter.
        p.mute = false;
        p.fader_db = -60.0;
        tx.push(RtMsg::Strip { slot: mic_slot, p }).unwrap();
        for _ in 0..10 {
            m.process(480);
        }
        assert!((m.process(480).unwrap().0[100] - want).abs() < want * 0.01, "the key is before the fader");
    }

    #[test]
    fn recording_taps_follow_strips_and_buses_across_a_swap() {
        use crate::recorder::{make_taps, TrackSpec};
        use crate::rt::{RtAlloc, Trash};
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        use tidepool_proto::model::Target;
        let mut cfg = MixerConfig::default_layout();
        let (mic, other, bus) = (cfg.strips[0].id, cfg.strips[1].id, cfg.buses[0].id);
        for b in cfg.buses.iter().map(|b| b.id).collect::<Vec<_>>() {
            cfg.apply(&Command::SetRoute { strip: mic, bus: b, on: b == bus, level_db: None }).unwrap();
            cfg.apply(&Command::SetRoute { strip: other, bus: b, on: false, level_db: None }).unwrap();
        }
        cfg.apply(&Command::SetBusLimiter { bus, on: false }).unwrap();
        cfg.apply(&Command::SetFader { strip: mic, db: -20.0 }).unwrap();
        cfg.apply(&Command::SetMute { strip: other, on: true }).unwrap();
        let (m, _tx, _meters) = setup(&cfg, [0.25, 0.25]);
        let (mut allocs, alloc_rx) = RingBuffer::new(4);
        let (trash_tx, mut trash) = RingBuffer::new(4);
        let mut m = m.with_alloc_queues(alloc_rx, trash_tx);
        let tracks: Vec<TrackSpec> = [Target::Strip(mic), Target::Bus(bus), Target::Strip(other), Target::Strip(999)]
            .into_iter()
            .map(|source| TrackSpec { source, name: String::new() })
            .collect();
        let lost: Vec<_> = tracks.iter().map(|_| std::sync::Arc::new(AtomicU64::new(0))).collect();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let (taps, mut cons) = make_taps(&tracks, &lost, &stop, 48_000);
        allocs.push(RtAlloc::Record(taps)).ok().unwrap();
        for _ in 0..10 {
            m.process(480);
        }
        assert!(m.is_recording());
        let read = |c: &mut rtrb::Consumer<f32>| -> Vec<f32> { let n = c.slots(); c.read_chunk(n).unwrap().into_iter().collect() };
        let got: Vec<Vec<f32>> = cons.iter_mut().map(read).collect();
        assert!(got.iter().all(|t| t.len() == 4800 * 2), "every track has exactly the frames processed");
        assert!(got[0].iter().all(|&x| (x - 0.25).abs() < 1e-6), "the microphone before its fader (-20 dB)");
        assert!(got[1][2000..].iter().all(|&x| (x - 0.025).abs() < 1e-4), "the bus as heard (after the fader): {}", got[1][2000]);
        assert!(got[2].iter().all(|&x| x == 0.0), "a muted strip records silence");
        assert!(got[3].iter().all(|&x| x == 0.0), "a strip that isn't there records silence");
        // A rebuild (a strip added in front): the recording moves to the new
        // mixer and finds the microphone in its new slot.
        cfg.apply(&Command::AddStrip { name: None, source: None }).unwrap();
        cfg.apply(&Command::MoveStrip { strip: cfg.strips.last().unwrap().id, to_index: 0 }).unwrap();
        let (m2, _tx2, _meters2) = setup(&cfg, [0.5, 0.5]);
        let (_allocs2, alloc_rx2) = RingBuffer::new(4);
        let (trash_tx2, mut trash2) = RingBuffer::new(4);
        let mut m2 = m2.with_alloc_queues(alloc_rx2, trash_tx2);
        m.drain_allocs();
        m2.adopt_recording(&mut m);
        assert!(!m.is_recording() && m2.is_recording());
        for _ in 0..5 {
            m2.process(480);
        }
        let mic_after = read(&mut cons[0]);
        assert_eq!(mic_after.len(), 2400 * 2);
        assert!(mic_after.iter().all(|&x| (x - 0.5).abs() < 1e-6), "still the microphone, now in slot 1");
        assert!(cons[1..].iter_mut().all(|c| c.slots() == 4800), "the other tracks kept pace");
        // Stopping hands the taps back to be freed.
        stop.store(true, Ordering::Relaxed);
        m2.process(480);
        assert!(!m2.is_recording());
        assert!(matches!(trash2.pop(), Ok(Trash::Record(_))));
        assert!(trash.pop().is_err(), "nothing left behind in the old mixer");
    }

    #[test]
    fn a_key_set_while_running_gets_a_tap_and_ducks() {
        use crate::keys::KeyTap;
        use crate::rt::{Owner, RtAlloc};
        use tidepool_proto::effects::EffectType;
        let (cfg, _, duck) = ducking_config(false);
        let (m, tx, _meters) = setup(&cfg, [0.25, 0.25]);
        let mut tx = tx;
        let (mut allocs, alloc_rx) = RingBuffer::new(4);
        let (trash_tx, mut trash) = RingBuffer::new(4);
        let mut m = m.with_alloc_queues(alloc_rx, trash_tx);
        assert!((m.process(480).unwrap().0[100] - 0.25).abs() < 1e-4, "no key: untouched");
        // What the engine sends for SetEffectKey: a tap for the microphone
        // (slot 1), then the ducker's settings with its key.
        let index = cfg.strips[0].effects.iter().position(|e| e.id == duck).unwrap();
        let e = &cfg.strips[0].effects[index];
        assert_eq!(e.kind.effect_type(), EffectType::Ducker);
        allocs.push(RtAlloc::KeyTap { owner: Owner::Strip(1), tap: Some(Box::new(KeyTap::new())) }).ok().unwrap();
        let p = crate::fx::FxParams::from_kind(&e.kind);
        tx.push(RtMsg::Fx { owner: Owner::Strip(0), index: index as u8, id: duck, enabled: true, mix: 1.0, p, key: Some(Owner::Strip(1)) }).unwrap();
        // The mic comes after the music in this mixer's order: the key is a
        // block late, then steady.
        let mut strip_order = [0u8; MAX_STRIPS];
        strip_order[..2].copy_from_slice(&[1, 0]);
        tx.push(RtMsg::StripOrder { order: strip_order, len: 2 }).unwrap();
        for _ in 0..5 {
            m.process(480);
        }
        let want = 0.25 * db_to_lin(-12.0);
        assert!((m.process(480).unwrap().0[100] - want).abs() < want * 0.01);
        // Removing the key: the tap comes back to be freed, the music comes back up.
        allocs.push(RtAlloc::KeyTap { owner: Owner::Strip(1), tap: None }).ok().unwrap();
        for _ in 0..20 {
            m.process(480);
        }
        assert!((m.process(480).unwrap().0[100] - 0.25).abs() < 0.001);
        assert!(matches!(trash.pop(), Ok(Trash::KeyTap(_))));
    }

    #[test]
    fn effect_chain_swaps_on_the_audio_thread() {
        use crate::fx::Chain;
        use crate::rt::{Owner, Trash};
        use tidepool_proto::effects::EffectType;
        use tidepool_proto::model::Target;
        let mut cfg = one_strip_config();
        let (s, bus) = (cfg.strips[0].id, cfg.buses[0].id);
        cfg.apply(&Command::SetRoute { strip: s, bus, on: true, level_db: None }).unwrap();
        cfg.apply(&Command::SetBusLimiter { bus, on: false }).unwrap();
        let (m, _tx, _meters) = setup(&cfg, [0.25, 0.25]);
        let (mut allocs, alloc_rx) = RingBuffer::new(4);
        let (trash_tx, mut trash) = RingBuffer::new(4);
        let mut m = m.with_alloc_queues(alloc_rx, trash_tx);
        let before = m.process(64).unwrap().0[10];
        assert!((before - 0.25).abs() < 1e-4, "{before}");
        // Add a +6 dB EQ (a low shelf at 20 kHz: boosts the test DC) to the chain.
        let kept: Vec<u32> = cfg.strips[0].effects.iter().map(|e| e.id).collect();
        let t = Target::Strip(s);
        cfg.apply(&Command::AddEffect { target: t, effect_type: EffectType::Eq, index: None }).unwrap();
        let id = cfg.strips[0].effects.last().unwrap().id;
        for (k, v) in [("b1.kind", 1.0), ("b1.freq", 20_000.0), ("b1.gain", 6.0206)] {
            cfg.apply(&Command::SetEffectParam { target: t, effect: id, param: k.into(), value: v }).unwrap();
        }
        for b in 2..=5 {
            cfg.apply(&Command::SetEffectParam { target: t, effect: id, param: format!("b{b}.on"), value: 0.0 }).unwrap();
        }
        let chain = Chain::new(&cfg.strips[0].effects, false, 48_000, &kept);
        allocs.push(crate::rt::RtAlloc::Chain { owner: Owner::Strip(0), chain: Box::new(chain) }).ok().unwrap();
        let mut after = 0.0;
        for _ in 0..20 {
            after = m.process(480).unwrap().0[400];
        }
        assert!((after - 0.5).abs() < 0.005, "the new EQ doubles the level: {after}");
        // The old chain comes back, its kept effects moved out (none freed or copied).
        match trash.pop() {
            Ok(Trash::Chain(old)) => assert!(old.slots.iter().all(|s| s.dsp.is_none()), "kept effects moved into the new chain"),
            _ => panic!("old chain not returned"),
        }
    }

    #[test]
    fn unrouted_strip_is_silent_but_metered() {
        let cfg = one_strip_config();
        let (mut m, _tx, meters) = setup(&cfg, [0.5, 0.5]);
        let out = m.process(256).unwrap().0;
        assert!(out.iter().all(|&x| x == 0.0));
        let frame = meters.take_frame();
        assert!((frame.strips[0].peak[0] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn routed_strip_reaches_bus_at_fader_level() {
        let mut cfg = one_strip_config();
        let (s, b) = (cfg.strips[0].id, cfg.buses[0].id);
        cfg.apply(&Command::SetRoute { strip: s, bus: b, on: true, level_db: None }).unwrap();
        cfg.apply(&Command::SetFader { strip: s, db: -6.0 }).unwrap();
        cfg.apply(&Command::SetBusLimiter { bus: b, on: false }).unwrap();
        let (mut m, _tx, _) = setup(&cfg, [0.5, 0.5]);
        let out = m.process(256).unwrap().0;
        let expect = 0.5 * db_to_lin(-6.0);
        assert!((out[0] - expect).abs() < 1e-4, "{} vs {expect}", out[0]);
    }

    #[test]
    fn mute_ramps_to_silence_without_jump() {
        let mut cfg = one_strip_config();
        let (s, b) = (cfg.strips[0].id, cfg.buses[0].id);
        cfg.apply(&Command::SetRoute { strip: s, bus: b, on: true, level_db: None }).unwrap();
        let (mut m, mut tx, _) = setup(&cfg, [0.5, 0.5]);
        m.process(256);
        cfg.apply(&Command::SetMute { strip: s, on: true }).unwrap();
        tx.push(RtMsg::Strip { slot: 0, p: strip_scalars(&cfg.strips[0]) }).unwrap();
        let out = m.process(1024).unwrap().0.to_vec();
        // First sample barely moved, last is silent, and it decreases monotonically.
        assert!(out[0] > 0.49);
        assert_eq!(*out.last().unwrap(), 0.0);
        assert!(out.windows(2).all(|w| w[1] <= w[0] + 1e-7));
    }

    #[test]
    fn solo_silences_other_strips() {
        let mut cfg = MixerConfig::default_layout();
        let b = cfg.buses[0].id;
        let ids: Vec<u32> = cfg.strips.iter().map(|s| s.id).collect();
        for &s in &ids {
            cfg.apply(&Command::SetRoute { strip: s, bus: b, on: true, level_db: None }).unwrap();
        }
        cfg.apply(&Command::SetSolo { strip: ids[0], on: true }).unwrap();
        cfg.apply(&Command::SetBusLimiter { bus: b, on: false }).unwrap();
        let (mut m, _tx, _) = setup(&cfg, [0.25, 0.25]);
        let out = m.process(128).unwrap().0;
        assert!((out[0] - 0.25).abs() < 1e-6, "only the soloed strip should be heard, got {}", out[0]);
    }

    #[test]
    fn limiter_protects_bus() {
        let mut cfg = MixerConfig::default_layout();
        let b = cfg.buses[0].id;
        let ids: Vec<u32> = cfg.strips.iter().map(|s| s.id).collect();
        for &s in &ids {
            cfg.apply(&Command::SetRoute { strip: s, bus: b, on: true, level_db: Some(12.0) }).unwrap();
        }
        let (mut m, _tx, meters) = setup(&cfg, [0.9, 0.9]);
        let out = m.process(512).unwrap().0;
        assert!(out.iter().all(|x| x.abs() < 1.0));
        assert!(meters.take_frame().buses[0].gr_db < -10.0);
    }
}

#[cfg(test)]
mod delay_tests {
    use super::*;
    use rtrb::RingBuffer;
    use tidepool_proto::model::{Command, StripSource};

    #[test]
    fn route_delay_shifts_audio_on_that_route_only() {
        let mut cfg = MixerConfig::default_layout();
        let s = cfg.strips[0].id;
        let second = cfg.strips[1].id;
        cfg.apply(&Command::RemoveStrip { strip: second }).unwrap();
        cfg.apply(&Command::SetStripSource { strip: s, source: StripSource::Input { device_id: None, channels: Default::default() } }).unwrap();
        let (b1, b2) = (cfg.buses[0].id, cfg.buses[1].id);
        for b in [b1, b2] {
            cfg.apply(&Command::SetRoute { strip: s, bus: b, on: true, level_db: None }).unwrap();
            cfg.apply(&Command::SetBusLimiter { bus: b, on: false }).unwrap();
        }
        cfg.apply(&Command::SetRouteDelay { strip: s, bus: b1, ms: 10.0 }).unwrap();
        let (_tx, rx) = RingBuffer::new(8);
        let meters = Arc::new(MeterBank::new(&[s], &[b1, b2]));
        let mut m = Mixer::new(48_000, &cfg, vec![StripInput::Constant([0.5, 0.5])], vec![BusSink::Main, BusSink::None], rx, meters.clone());
        assert_eq!(m.delay_capacities()[0], vec![delay_capacity(48_000), 0]);
        let out = m.process(1024).unwrap().0.to_vec();
        assert_eq!(out[2 * 479], 0.0, "silent for the first 10 ms");
        assert!((out[2 * 480] - 0.5).abs() < 1e-6, "then the signal");
        // The undelayed route on bus 2 got the signal immediately.
        assert!((meters.take_frame().buses[1].peak[0] - 0.5).abs() < 1e-6);
    }
}

#[cfg(test)]
mod graph_tests {
    use super::*;
    use rtrb::RingBuffer;
    use tidepool_proto::model::{BusOutput, Command, MixMinus, StripSource};

    /// Strips with constant inputs; bus 0 is the main output, others are
    /// metered only. Returns the main output of one block and the meters.
    fn run(cfg: &MixerConfig, inputs: &[[f32; 2]], frames: usize) -> (Vec<f32>, tidepool_proto::ipc::MeterFrame) {
        let (_tx, rx) = RingBuffer::new(8);
        let ids: Vec<u32> = cfg.strips.iter().map(|s| s.id).collect();
        let bids: Vec<u32> = cfg.buses.iter().map(|b| b.id).collect();
        let meters = Arc::new(MeterBank::new(&ids, &bids));
        let ins = inputs.iter().map(|v| StripInput::Constant(*v)).collect();
        let sinks = cfg.buses.iter().enumerate().map(|(i, _)| if i == 0 { BusSink::Main } else { BusSink::None }).collect();
        let mut m = Mixer::new(48_000, cfg, ins, sinks, rx, meters.clone());
        let out = m.process(frames).unwrap().0.to_vec();
        (out, meters.take_frame())
    }

    fn base(strips: usize) -> MixerConfig {
        let mut c = MixerConfig::default_layout();
        while c.strips.len() > strips {
            let id = c.strips.last().unwrap().id;
            c.apply(&Command::RemoveStrip { strip: id }).unwrap();
        }
        while c.strips.len() < strips {
            c.apply(&Command::AddStrip { name: None, source: None }).unwrap();
        }
        for s in c.strips.iter().map(|s| s.id).collect::<Vec<_>>() {
            c.apply(&Command::SetStripSource { strip: s, source: StripSource::Tone { freq: 1000.0, level_db: -20.0 } }).unwrap();
        }
        for b in c.buses.iter().map(|b| b.id).collect::<Vec<_>>() {
            c.apply(&Command::SetBusLimiter { bus: b, on: false }).unwrap();
        }
        c
    }

    #[test]
    fn submix_feeds_main_at_send_level() {
        let mut c = base(1);
        c.apply(&Command::AddBus { name: Some("Stream".into()), output: Some(BusOutput::None) }).unwrap();
        let (s, a1, stream) = (c.strips[0].id, c.buses[0].id, c.buses[2].id);
        c.apply(&Command::SetBusLimiter { bus: stream, on: false }).unwrap();
        c.apply(&Command::SetRoute { strip: s, bus: stream, on: true, level_db: None }).unwrap();
        c.apply(&Command::SetBusSend { from: stream, to: a1, on: true, level_db: Some(-6.0) }).unwrap();
        let (out, meters) = run(&c, &[[0.5, 0.5]], 256);
        let expect = 0.5 * db_to_lin(-6.0);
        assert!((out[10] - expect).abs() < 1e-4, "{} vs {expect}", out[10]);
        assert!((meters.buses[2].peak[0] - 0.5).abs() < 1e-4, "the submix itself carries the strip");
    }

    #[test]
    fn pre_fader_send_ignores_the_fader_but_not_mute() {
        let mut c = base(1);
        let (s, a1, a2) = (c.strips[0].id, c.buses[0].id, c.buses[1].id);
        c.apply(&Command::SetRoute { strip: s, bus: a1, on: true, level_db: None }).unwrap();
        c.apply(&Command::SetRoute { strip: s, bus: a2, on: true, level_db: None }).unwrap();
        c.apply(&Command::SetRouteOptions { strip: s, bus: a1, pre_fader: Some(true), channels: None }).unwrap();
        c.apply(&Command::SetFader { strip: s, db: FADER_OFF_DB }).unwrap();
        let (out, meters) = run(&c, &[[0.5, 0.5]], 256);
        assert!((out[10] - 0.5).abs() < 1e-4, "pre-fader send at full level with the fader off");
        assert_eq!(meters.buses[1].peak[0], 0.0, "post-fader send follows the fader");
        c.apply(&Command::SetMute { strip: s, on: true }).unwrap();
        let (out, _) = run(&c, &[[0.5, 0.5]], 256);
        assert!(out.iter().all(|&x| x == 0.0), "mute silences pre-fader sends too");
    }

    #[test]
    fn channel_modes() {
        for (mode, expect) in [
            (RouteChannels::Stereo, [0.5, 0.25]),
            (RouteChannels::Left, [0.5, 0.5]),
            (RouteChannels::Right, [0.25, 0.25]),
            (RouteChannels::Swap, [0.25, 0.5]),
            (RouteChannels::Mono, [0.375, 0.375]),
        ] {
            let mut c = base(1);
            let (s, a1) = (c.strips[0].id, c.buses[0].id);
            c.apply(&Command::SetRoute { strip: s, bus: a1, on: true, level_db: None }).unwrap();
            c.apply(&Command::SetRouteOptions { strip: s, bus: a1, pre_fader: None, channels: Some(mode) }).unwrap();
            let (out, _) = run(&c, &[[0.5, 0.25]], 64);
            assert!((out[20] - expect[0]).abs() < 1e-5 && (out[21] - expect[1]).abs() < 1e-5, "{mode:?}: {:?}", &out[20..22]);
        }
    }

    #[test]
    fn mix_minus_bus_gets_everyone_but_the_excluded() {
        let mut c = base(2);
        let (a, b, a1) = (c.strips[0].id, c.strips[1].id, c.buses[0].id);
        c.apply(&Command::SetMixMinus { bus: a1, mix_minus: Some(MixMinus { exclude: vec![a] }) }).unwrap();
        let _ = b;
        let (out, _) = run(&c, &[[0.5, 0.5], [0.125, 0.125]], 64);
        assert!((out[20] - 0.125).abs() < 1e-5, "only strip b: {}", out[20]);
    }

    #[test]
    fn bus_mono_and_output_delay() {
        let mut c = base(1);
        let (s, a1) = (c.strips[0].id, c.buses[0].id);
        c.apply(&Command::SetRoute { strip: s, bus: a1, on: true, level_db: None }).unwrap();
        c.apply(&Command::SetBusMono { bus: a1, on: true }).unwrap();
        c.apply(&Command::SetBusDelay { bus: a1, ms: 5.0 }).unwrap();
        let (out, meters) = run(&c, &[[0.5, 0.0]], 512);
        assert_eq!(out[2 * 239], 0.0, "silent for 5 ms (240 frames)");
        assert!((out[2 * 240] - 0.25).abs() < 1e-5 && (out[2 * 240 + 1] - 0.25).abs() < 1e-5, "then mono: {:?}", &out[480..482]);
        assert!((meters.buses[0].peak[0] - 0.25).abs() < 1e-5, "the meter shows the bus before its delay");
    }
}

#[cfg(test)]
mod capacity_tests {
    use super::*;
    use rtrb::RingBuffer;
    use tidepool_proto::model::{CompConfig, Command, GateConfig, MixerConfig, Target, MAX_BUSES as CFG_MAX_BUSES, MAX_STRIPS};

    /// A mixer with `strips` inputs and `buses` buses, every effect on
    /// (gate, EQ, compressor on strips; EQ and limiter on buses), each input
    /// routed to 4 buses, and a chain of 8 submixes.
    fn big(strips: usize, buses: usize) -> Mixer {
        let mut c = MixerConfig::default_layout();
        while c.buses.len() < buses {
            c.apply(&Command::AddBus { name: None, output: None }).unwrap();
        }
        while c.strips.len() < strips {
            c.apply(&Command::AddStrip { name: None, source: None }).unwrap();
        }
        let bids: Vec<u32> = c.buses.iter().map(|b| b.id).collect();
        let sids: Vec<u32> = c.strips.iter().map(|s| s.id).collect();
        for (i, &s) in sids.iter().enumerate() {
            c.apply(&Command::SetGate { strip: s, gate: GateConfig { enabled: true, ..Default::default() } }).unwrap();
            c.apply(&Command::SetComp { strip: s, comp: CompConfig { enabled: true, ..Default::default() } }).unwrap();
            c.apply(&Command::SetEqEnabled { target: Target::Strip(s), on: true }).unwrap();
            for k in 0..4 {
                c.apply(&Command::SetRoute { strip: s, bus: bids[(i + k * 7) % buses], on: true, level_db: Some(-6.0) }).unwrap();
            }
        }
        for &b in &bids {
            c.apply(&Command::SetEqEnabled { target: Target::Bus(b), on: true }).unwrap();
            c.apply(&Command::SetBusLimiter { bus: b, on: true }).unwrap();
        }
        for w in bids.windows(2).take(8) {
            c.apply(&Command::SetBusSend { from: w[0], to: w[1], on: true, level_db: Some(-3.0) }).unwrap();
        }
        let (_tx, rx) = RingBuffer::new(64);
        let meters = Arc::new(MeterBank::new(&sids, &bids));
        // Varying inputs so the gate and compressor do real work.
        let inputs = (0..strips).map(|i| StripInput::Tone { phase: 0.0, inc: 0.01 + i as f32 * 0.003, amp: 0.3 }).collect();
        let sinks = (0..buses).map(|i| if i == 0 { BusSink::Main } else { BusSink::None }).collect();
        Mixer::new(48_000, &c, inputs, sinks, rx, meters)
    }

    /// Share of one core needed to mix in real time (1.0 = all of it).
    fn load(m: &mut Mixer) -> f64 {
        for _ in 0..20 {
            m.process(480);
        }
        let t = std::time::Instant::now();
        for _ in 0..200 {
            std::hint::black_box(m.process(480));
        }
        t.elapsed().as_secs_f64() / 2.0 // 200 blocks x 10 ms = 2 s of audio
    }

    #[test]
    // A real-time benchmark: only meaningful in an optimised build
    // (`cargo test --release`); debug builds are several times slower.
    #[cfg_attr(debug_assertions, ignore)]
    fn full_size_mixer_runs_in_real_time() {
        assert_eq!(CFG_MAX_BUSES, MAX_BUSES, "config and engine agree on the bus limit");
        let typical = load(&mut big(32, 16));
        let full = load(&mut big(MAX_STRIPS, MAX_BUSES));
        eprintln!(
            "DSP load, every effect on: 32 strips x 16 buses {:.2} % of one core; {MAX_STRIPS} x {MAX_BUSES} (the maximum) {:.1} %",
            typical * 100.0,
            full * 100.0
        );
        assert!(full < 0.5, "the maximum mixer must leave headroom ({:.1} % of a core)", full * 100.0);
    }
}

#[cfg(test)]
mod surround_tests {
    use super::*;
    use rtrb::RingBuffer;
    use tidepool_proto::model::{Command, MixerConfig, StripSource};
    use tidepool_proto::surround::{BusLayout, SurroundPosition};

    /// One strip (a constant [0.5, 0.25]) routed to A1, which is 5.1; A2 is
    /// stereo and gets nothing unless a test sends A1 to it.
    fn config() -> (MixerConfig, u32, u32, u32) {
        let mut c = MixerConfig::default_layout();
        let second = c.strips[1].id;
        c.apply(&Command::RemoveStrip { strip: second }).unwrap();
        let s = c.strips[0].id;
        c.apply(&Command::SetStripSource { strip: s, source: StripSource::Input { device_id: None, channels: Default::default() } }).unwrap();
        let (a1, a2) = (c.buses[0].id, c.buses[1].id);
        for b in [a1, a2] {
            c.apply(&Command::SetBusLimiter { bus: b, on: false }).unwrap();
        }
        c.apply(&Command::SetRoute { strip: s, bus: a1, on: true, level_db: None }).unwrap();
        c.apply(&Command::SetBusLayout { bus: a1, layout: BusLayout::Surround51 }).unwrap();
        (c, s, a1, a2)
    }

    /// The mixer, with bus `main` (0 or 1) as the main output.
    fn mixer(cfg: &MixerConfig, main: usize) -> (Mixer, Arc<MeterBank>) {
        let (_tx, rx) = RingBuffer::new(8);
        let ids: Vec<u32> = cfg.strips.iter().map(|s| s.id).collect();
        let bids: Vec<u32> = cfg.buses.iter().map(|b| b.id).collect();
        let meters = Arc::new(MeterBank::new(&ids, &bids));
        let inputs = cfg.strips.iter().map(|_| StripInput::Constant([0.5, 0.25])).collect();
        let sinks = (0..cfg.buses.len()).map(|i| if i == main { BusSink::Main } else { BusSink::None }).collect();
        (Mixer::new(48_000, cfg, inputs, sinks, rx, meters.clone()), meters)
    }

    fn close(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5)
    }

    #[test]
    fn a_route_lands_where_its_position_says() {
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let cases: [(SurroundPosition, [f32; 6]); 5] = [
            (SurroundPosition::Front, [0.5, 0.25, 0.0, 0.0, 0.0, 0.0]),
            (SurroundPosition::Center, [0.0, 0.0, 0.375, 0.0, 0.0, 0.0]),
            (SurroundPosition::Lfe, [0.0, 0.0, 0.0, 0.375, 0.0, 0.0]),
            (SurroundPosition::Rear, [0.0, 0.0, 0.0, 0.0, 0.5, 0.25]),
            (SurroundPosition::Wide, [0.5 * h, 0.25 * h, 0.0, 0.0, 0.5 * h, 0.25 * h]),
        ];
        for (pos, want) in cases {
            let (mut c, s, a1, _) = config();
            c.apply(&Command::SetRoutePosition { strip: s, bus: a1, position: pos }).unwrap();
            let (mut m, _) = mixer(&c, 0);
            let (out, ch) = m.process(64).unwrap();
            assert_eq!(ch, 6);
            assert!(close(&out[60..66], &want), "{pos:?}: {:?}", &out[60..66]);
        }
    }

    #[test]
    fn sends_fold_down_and_the_meter_reads_the_downmix() {
        let (mut c, s, a1, a2) = config();
        c.apply(&Command::SetRoutePosition { strip: s, bus: a1, position: SurroundPosition::Center }).unwrap();
        c.apply(&Command::SetBusSend { from: a1, to: a2, on: true, level_db: None }).unwrap();
        // A2 (stereo) is the main output: A1's centre arrives folded down.
        let (mut m, meters) = mixer(&c, 1);
        let (out, ch) = m.process(64).unwrap();
        let h = std::f32::consts::FRAC_1_SQRT_2;
        assert_eq!(ch, 2);
        assert!(close(&out[20..22], &[0.375 * h, 0.375 * h]), "{:?}", &out[20..22]);
        // A1's meter: its downmix, the same.
        let peak = meters.buses[0].take().peak;
        assert!((peak[0] - 0.375 * h).abs() < 1e-4 && (peak[1] - 0.375 * h).abs() < 1e-4, "{peak:?}");
    }

    #[test]
    fn fader_delay_and_clamp_cover_every_channel() {
        let (mut c, s, a1, _) = config();
        c.apply(&Command::SetRoutePosition { strip: s, bus: a1, position: SurroundPosition::Wide }).unwrap();
        c.apply(&Command::SetBusFader { bus: a1, db: -6.0 }).unwrap();
        c.apply(&Command::SetBusDelay { bus: a1, ms: 1.0 }).unwrap(); // 48 frames
        let (mut m, _) = mixer(&c, 0);
        let (out, _) = m.process(128).unwrap();
        let g = db_to_lin(-6.0) * std::f32::consts::FRAC_1_SQRT_2;
        assert!(out[..47 * 6].iter().all(|&x| x == 0.0), "delayed: silent first");
        let f = &out[100 * 6..101 * 6];
        assert!(close(f, &[0.5 * g, 0.25 * g, 0.0, 0.0, 0.5 * g, 0.25 * g]), "{f:?}");
        // Too loud: every channel is clamped to full scale.
        let (mut c, s, a1, _) = config();
        c.apply(&Command::SetRoutePosition { strip: s, bus: a1, position: SurroundPosition::Rear }).unwrap();
        c.apply(&Command::SetRoute { strip: s, bus: a1, on: true, level_db: Some(12.0) }).unwrap();
        let (mut m, _) = mixer(&c, 0);
        let (out, _) = m.process(64).unwrap();
        assert!(out.iter().all(|x| x.abs() <= 1.0) && out[4] == 1.0);
    }

    #[test]
    fn channel_pairs_go_out_and_come_back() {
        let src: Vec<f32> = (0..3 * 6).map(|i| i as f32).collect();
        let mut pair = vec![0.0; 3 * 2];
        get_pair(&src, 6, 2, &mut pair);
        assert_eq!(pair, [4.0, 5.0, 10.0, 11.0, 16.0, 17.0]);
        let mut back = vec![0.0; 3 * 6];
        put_pair(&mut back, 6, 2, &pair);
        assert_eq!(&back[4..6], &[4.0, 5.0]);
        assert!(back[..4].iter().all(|&x| x == 0.0));
    }
}
