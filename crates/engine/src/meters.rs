//! Lock-free meter exchange between the audio thread and readers.
//!
//! The audio thread merges each block's readings in with atomic max/store
//! operations; a reader takes (and resets) them at its own rate. Peak values
//! are non-negative floats, whose IEEE-754 bit patterns order the same way as
//! the numbers, so `fetch_max` on the raw bits is a correct float max.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use tidepool_dsp::MeterReading;
use tidepool_proto::ipc::{ChannelMeter, EffectMeter, MeterFrame};

#[derive(Default, Debug)]
pub struct MeterSlot {
    pub id: u32,
    peak: [AtomicU32; 2],
    rms: [AtomicU32; 2],
    clip: AtomicBool,
    /// Deepest gain reduction, stored as a positive dB amount.
    reduction: AtomicU32,
    gate_open: AtomicBool,
}

impl MeterSlot {
    fn new(id: u32) -> Self {
        Self { id, ..Default::default() }
    }

    /// Audio thread: merge a block's reading.
    #[inline]
    pub fn publish(&self, r: &MeterReading, gr_db: f32, gate_open: bool) {
        for ch in 0..2 {
            self.peak[ch].fetch_max(r.peak[ch].max(0.0).to_bits(), Ordering::Relaxed);
            self.rms[ch].store(r.rms[ch].to_bits(), Ordering::Relaxed);
        }
        if r.clipped {
            self.clip.store(true, Ordering::Relaxed);
        }
        self.reduction.fetch_max((-gr_db).max(0.0).to_bits(), Ordering::Relaxed);
        self.gate_open.store(gate_open, Ordering::Relaxed);
    }

    /// Reader: take and reset.
    pub fn take(&self) -> ChannelMeter {
        ChannelMeter {
            id: self.id,
            peak: [
                f32::from_bits(self.peak[0].swap(0, Ordering::Relaxed)),
                f32::from_bits(self.peak[1].swap(0, Ordering::Relaxed)),
            ],
            rms: [
                f32::from_bits(self.rms[0].load(Ordering::Relaxed)),
                f32::from_bits(self.rms[1].load(Ordering::Relaxed)),
            ],
            clip: self.clip.swap(false, Ordering::Relaxed),
            gr_db: -f32::from_bits(self.reduction.swap(0, Ordering::Relaxed)),
            gate_open: self.gate_open.load(Ordering::Relaxed),
        }
    }
}

/// What one effect reports for a block (see `FxDsp::telemetry`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FxTelemetry {
    pub reduction_db: f32,
    pub level_db: Option<f32>,
    pub active: Option<bool>,
    pub gain_db: Option<f32>,
    pub latency: u32,
}

/// One chain position's live readings. Single writer (the audio thread),
/// any reader; `take` resets the peaks.
#[derive(Debug, Default)]
pub struct FxMeterSlot {
    id: AtomicU32,
    /// Deepest reduction as a positive dB amount (max on the bits).
    reduction: AtomicU32,
    /// Level + 200 dB, so it's positive and max works on the bits; 0: none.
    level: AtomicU32,
    /// 0 none, 1 off, 2 on.
    active: AtomicU32,
    /// f32 bits; NaN: none.
    gain: AtomicU32,
    latency: AtomicU32,
}

const NO_GAIN: u32 = 0x7fc0_0000; // NaN

/// The per-effect readings of one strip's or bus's chain, by position.
#[derive(Debug)]
pub struct ChainMeters {
    len: AtomicU32,
    slots: [FxMeterSlot; tidepool_proto::effects::MAX_EFFECTS],
}

impl Default for ChainMeters {
    fn default() -> Self {
        Self { len: AtomicU32::new(0), slots: Default::default() }
    }
}

impl ChainMeters {
    /// Audio thread: the chain now has `n` effects.
    pub fn set_len(&self, n: usize) {
        self.len.store(n.min(self.slots.len()) as u32, Ordering::Relaxed);
    }

    /// Audio thread: effect `id` at position `i` reported `t` this block.
    pub fn publish(&self, i: usize, id: u32, t: &FxTelemetry) {
        let Some(s) = self.slots.get(i) else { return };
        s.id.store(id, Ordering::Relaxed);
        s.reduction.fetch_max((-t.reduction_db).max(0.0).to_bits(), Ordering::Relaxed);
        if let Some(l) = t.level_db.filter(|l| l.is_finite()) {
            s.level.fetch_max((l + 200.0).max(1e-3).to_bits(), Ordering::Relaxed);
        }
        s.active.store(t.active.map_or(0, |a| 1 + a as u32), Ordering::Relaxed);
        s.gain.store(t.gain_db.filter(|g| g.is_finite()).map_or(NO_GAIN, f32::to_bits), Ordering::Relaxed);
        s.latency.store(t.latency, Ordering::Relaxed);
    }

    /// Reader: the delay the chain adds right now, frames (doesn't reset).
    pub fn latency(&self) -> usize {
        let n = self.len.load(Ordering::Relaxed) as usize;
        self.slots[..n].iter().map(|s| s.latency.load(Ordering::Relaxed) as usize).sum()
    }

    /// Audio thread: effect `id` at `i` is off (nothing to show).
    pub fn clear(&self, i: usize, id: u32) {
        self.publish(i, id, &FxTelemetry::default());
    }

    /// Reader: take this chain's readings.
    pub fn take(&self, out: &mut Vec<EffectMeter>) {
        let n = self.len.load(Ordering::Relaxed) as usize;
        for s in &self.slots[..n] {
            let id = s.id.load(Ordering::Relaxed);
            if id == 0 {
                continue;
            }
            let level = f32::from_bits(s.level.swap(0, Ordering::Relaxed));
            let gain = s.gain.load(Ordering::Relaxed);
            out.push(EffectMeter {
                id,
                gr_db: -f32::from_bits(s.reduction.swap(0, Ordering::Relaxed)),
                level_db: (level > 0.0).then_some(level - 200.0),
                active: match s.active.load(Ordering::Relaxed) {
                    0 => None,
                    a => Some(a == 2),
                },
                gain_db: (gain != NO_GAIN).then(|| f32::from_bits(gain)),
                latency: s.latency.load(Ordering::Relaxed),
            });
        }
    }
}

/// One slot per strip and bus, in mixer slot order, with their chains'
/// per-effect readings.
#[derive(Debug, Default)]
pub struct MeterBank {
    pub strips: Vec<MeterSlot>,
    pub buses: Vec<MeterSlot>,
    pub strip_fx: Vec<ChainMeters>,
    pub bus_fx: Vec<ChainMeters>,
}

impl MeterBank {
    pub fn new(strip_ids: &[u32], bus_ids: &[u32]) -> Self {
        Self {
            strips: strip_ids.iter().map(|&id| MeterSlot::new(id)).collect(),
            buses: bus_ids.iter().map(|&id| MeterSlot::new(id)).collect(),
            strip_fx: strip_ids.iter().map(|_| ChainMeters::default()).collect(),
            bus_fx: bus_ids.iter().map(|_| ChainMeters::default()).collect(),
        }
    }

    pub fn take_frame(&self) -> MeterFrame {
        let mut effects = Vec::new();
        for c in self.strip_fx.iter().chain(&self.bus_fx) {
            c.take(&mut effects);
        }
        MeterFrame {
            strips: self.strips.iter().map(MeterSlot::take).collect(),
            buses: self.buses.iter().map(MeterSlot::take).collect(),
            effects,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peak_is_max_since_last_take() {
        let s = MeterSlot::new(7);
        s.publish(&MeterReading { peak: [0.2, 0.1], rms: [0.1, 0.05], clipped: false }, -3.0, true);
        s.publish(&MeterReading { peak: [0.5, 0.05], rms: [0.2, 0.05], clipped: true }, -1.0, true);
        let m = s.take();
        assert_eq!(m.peak, [0.5, 0.1]);
        assert_eq!(m.rms, [0.2, 0.05]);
        assert!(m.clip);
        assert_eq!(m.gr_db, -3.0);
        let m2 = s.take();
        assert_eq!(m2.peak, [0.0, 0.0]);
        assert!(!m2.clip);
    }

    #[test]
    fn effect_readings() {
        let c = ChainMeters::default();
        c.set_len(2);
        c.publish(0, 11, &FxTelemetry { reduction_db: -3.0, level_db: Some(-20.0), active: Some(true), gain_db: None, latency: 72 });
        c.publish(0, 11, &FxTelemetry { reduction_db: -6.0, level_db: Some(-30.0), active: Some(false), gain_db: None, latency: 72 });
        c.clear(1, 12);
        let mut out = Vec::new();
        c.take(&mut out);
        assert_eq!(out.len(), 2);
        assert_eq!((out[0].id, out[0].gr_db, out[0].level_db, out[0].active, out[0].latency), (11, -6.0, Some(-20.0), Some(false), 72), "deepest cut, loudest level, latest state");
        assert_eq!((out[1].id, out[1].gr_db, out[1].level_db, out[1].active, out[1].gain_db), (12, 0.0, None, None, None), "an effect that's off shows nothing");
        // Peaks reset; states stay.
        let mut again = Vec::new();
        c.take(&mut again);
        assert_eq!((again[0].gr_db, again[0].level_db, again[0].active), (0.0, None, Some(false)));
        c.publish(0, 11, &FxTelemetry { gain_db: Some(-4.5), ..Default::default() });
        let mut g = Vec::new();
        c.take(&mut g);
        assert_eq!(g[0].gain_db, Some(-4.5));
    }
}
