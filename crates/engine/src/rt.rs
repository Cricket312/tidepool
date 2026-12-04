//! Messages from the control side to the audio thread, and audio-thread
//! statistics. Everything here is plain `Copy` data or atomics: the audio
//! thread never allocates or frees memory when handling them.

use std::sync::atomic::{AtomicU64, Ordering};

use tidepool_proto::model::RouteChannels;

use crate::delay::DelayLine;
use crate::fx::{Chain, FxParams};
use crate::keys::KeyTap;
use crate::recorder::RecTaps;

/// Most buses the real-time bus order can hold.
pub const MAX_BUSES: usize = 64;
/// Most strips the real-time strip order can hold.
pub const MAX_STRIPS: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StripScalars {
    pub gain_db: f32,
    pub fader_db: f32,
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
    pub mono: bool,
    pub invert: bool,
}

/// Which strip or bus slot an effect chain belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Owner {
    Strip(u16),
    Bus(u16),
}

/// A parameter update for one strip or bus, addressed by slot index (its
/// position in the mixer, fixed until the next stream rebuild).
#[derive(Clone, Copy, Debug)]
pub enum RtMsg {
    Strip { slot: u16, p: StripScalars },
    Route { strip: u16, bus: u16, gain_db: Option<f32> },
    Bus { slot: u16, fader_db: f32, mute: bool, limiter: bool },
    /// New parameters for the effect at `index` of a chain; ignored if that
    /// position no longer holds effect `id` (the chain changed meanwhile).
    /// `key`: the sidechain key slot, for effects that take one.
    Fx { owner: Owner, index: u8, id: u32, enabled: bool, mix: f32, p: FxParams, key: Option<Owner> },
    /// Order strips are processed in (sidechain keys before the strips they
    /// key); slot indexes, a permutation of all strips.
    StripOrder { order: [u8; MAX_STRIPS], len: u8 },
    /// Skip a whole effect chain.
    ChainBypass { owner: Owner, on: bool },
    /// New delay (frames) for a route that already has a delay line.
    RouteDelay { strip: u16, bus: u16, frames: u32 },
    /// Pre/post-fader tap and channel mode of a route.
    RouteOpts { strip: u16, bus: u16, pre_fader: bool, channels: RouteChannels, position: tidepool_proto::surround::SurroundPosition },
    /// Submix send level from one bus slot to another (None = no send).
    BusSend { from: u16, to: u16, gain_db: Option<f32> },
    /// Order buses are processed in (every bus after those sending to it).
    BusOrder { order: [u8; MAX_BUSES], len: u8 },
    BusMono { slot: u16, on: bool },
    /// New output delay for a bus that already has a delay line.
    BusDelay { slot: u16, frames: u32 },
    /// Fade every bus's output towards `to` (0 or 1) over the gain ramp:
    /// silence before a profile switch, so nothing jumps (`Engine::fade_next`).
    Fade { to: f32 },
}

/// Counters written by the clock thread, read by the control side.
#[derive(Default, Debug)]
pub struct RtStats {
    pub blocks: AtomicU64,
    pub frames: AtomicU64,
    /// Total time spent inside mixer processing, in nanoseconds.
    pub busy_ns: AtomicU64,
    /// Longest single processing call since last reset, nanoseconds.
    pub max_ns: AtomicU64,
    /// Output glitches: late wakeups / device-reported discontinuities.
    pub glitches: AtomicU64,
}

impl RtStats {
    pub fn record(&self, frames: usize, ns: u64) {
        self.blocks.fetch_add(1, Ordering::Relaxed);
        self.frames.fetch_add(frames as u64, Ordering::Relaxed);
        self.busy_ns.fetch_add(ns, Ordering::Relaxed);
        self.max_ns.fetch_max(ns, Ordering::Relaxed);
    }
}

/// Buffers allocated on the control side for the audio thread. Whatever they
/// replace comes back through the mixer's trash queue to be freed off the
/// audio thread.
pub enum RtAlloc {
    RouteDelay { strip: u16, bus: u16, line: Box<DelayLine> },
    BusDelay { slot: u16, line: Box<DelayLine> },
    /// A new effect chain (structure changed); it adopts the effects it
    /// keeps from the chain it replaces.
    Chain { owner: Owner, chain: Box<Chain> },
    /// A sidechain key tap for a strip or bus (None removes it).
    KeyTap { owner: Owner, tap: Option<Box<KeyTap>> },
    /// Start recording: the tracks' taps (replacing any running ones).
    Record(Box<RecTaps>),
}

/// What the audio thread hands back to be freed.
pub enum Trash {
    Delay(Box<DelayLine>),
    Chain(Box<Chain>),
    KeyTap(Box<KeyTap>),
    Record(Box<RecTaps>),
}
