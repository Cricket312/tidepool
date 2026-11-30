//! Lock-free meter exchange between the audio thread and readers.
//!
//! The audio thread merges each block's readings in with atomic max/store
//! operations; a reader takes (and resets) them at its own rate. Peak values
//! are non-negative floats, whose IEEE-754 bit patterns order the same way as
//! the numbers, so `fetch_max` on the raw bits is a correct float max.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use tidepool_dsp::MeterReading;
use tidepool_proto::ipc::{ChannelMeter, MeterFrame};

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

/// One slot per strip and bus, in mixer slot order.
#[derive(Debug, Default)]
pub struct MeterBank {
    pub strips: Vec<MeterSlot>,
    pub buses: Vec<MeterSlot>,
}

impl MeterBank {
    pub fn new(strip_ids: &[u32], bus_ids: &[u32]) -> Self {
        Self {
            strips: strip_ids.iter().map(|&id| MeterSlot::new(id)).collect(),
            buses: bus_ids.iter().map(|&id| MeterSlot::new(id)).collect(),
        }
    }

    pub fn take_frame(&self) -> MeterFrame {
        MeterFrame {
            strips: self.strips.iter().map(MeterSlot::take).collect(),
            buses: self.buses.iter().map(MeterSlot::take).collect(),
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
}
