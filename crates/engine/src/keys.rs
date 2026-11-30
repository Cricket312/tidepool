//! Sidechain keys on the audio thread.
//!
//! A strip or bus used as a key writes each block into its [`KeyTap`]; a
//! keyed effect (compressor, ducking) reads the latest frames back. Strips
//! that are keys for other strips are processed first, so those keys are from
//! the same block. A key that hasn't been processed yet in this block (a bus
//! keying a strip, or a bus later in the bus order) gives the frames just
//! before: the key follows one block late, still continuous. Keys carry only
//! level information into the effect, never audio into the mix, so they can't
//! create feedback.

use tidepool_proto::model::Target;

use crate::rt::Owner;
use crate::MAX_BLOCK;

/// The last `MAX_BLOCK` frames of one strip's or bus's signal.
pub struct KeyTap {
    buf: Box<[f32]>,
    /// Next frame to write.
    pos: usize,
}

impl Default for KeyTap {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyTap {
    pub fn new() -> Self {
        Self { buf: vec![0.0; MAX_BLOCK * 2].into_boxed_slice(), pos: 0 }
    }

    /// Append `x` (interleaved stereo, at most `MAX_BLOCK` frames).
    pub fn write(&mut self, x: &[f32]) {
        let frames = (x.len() / 2).min(MAX_BLOCK);
        let first = frames.min(MAX_BLOCK - self.pos);
        self.buf[self.pos * 2..(self.pos + first) * 2].copy_from_slice(&x[..first * 2]);
        let rest = frames - first;
        self.buf[..rest * 2].copy_from_slice(&x[first * 2..frames * 2]);
        self.pos = (self.pos + frames) % MAX_BLOCK;
    }

    pub fn write_silence(&mut self, frames: usize) {
        let frames = frames.min(MAX_BLOCK);
        let first = frames.min(MAX_BLOCK - self.pos);
        self.buf[self.pos * 2..(self.pos + first) * 2].fill(0.0);
        self.buf[..(frames - first) * 2].fill(0.0);
        self.pos = (self.pos + frames) % MAX_BLOCK;
    }

    /// The most recent `out.len() / 2` frames written.
    pub fn read_last(&self, out: &mut [f32]) {
        let frames = (out.len() / 2).min(MAX_BLOCK);
        let start = (self.pos + MAX_BLOCK - frames) % MAX_BLOCK;
        let first = frames.min(MAX_BLOCK - start);
        out[..first * 2].copy_from_slice(&self.buf[start * 2..(start + first) * 2]);
        out[first * 2..frames * 2].copy_from_slice(&self.buf[..(frames - first) * 2]);
    }
}

/// Taps of the strips and buses that are keys, by mixer slot (None for the
/// others, which then cost nothing).
#[derive(Default)]
pub struct KeyBank {
    strips: Vec<Option<Box<KeyTap>>>,
    buses: Vec<Option<Box<KeyTap>>>,
}

impl KeyBank {
    /// No keys at all.
    pub const EMPTY: KeyBank = KeyBank { strips: Vec::new(), buses: Vec::new() };

    /// Room for `strips` and `buses` slots, with taps for `keys`.
    pub fn new(strips: usize, buses: usize, keys: impl IntoIterator<Item = Owner>) -> Self {
        let mut b = KeyBank { strips: (0..strips).map(|_| None).collect(), buses: (0..buses).map(|_| None).collect() };
        for k in keys {
            if let Some(slot) = b.slot_mut(k) {
                *slot = Some(Box::new(KeyTap::new()));
            }
        }
        b
    }

    fn slot_mut(&mut self, o: Owner) -> Option<&mut Option<Box<KeyTap>>> {
        match o {
            Owner::Strip(i) => self.strips.get_mut(i as usize),
            Owner::Bus(i) => self.buses.get_mut(i as usize),
        }
    }

    pub fn tap_mut(&mut self, o: Owner) -> Option<&mut KeyTap> {
        self.slot_mut(o).and_then(|t| t.as_deref_mut())
    }

    /// Install (or with None remove) a tap; returns what it replaces, to be
    /// freed off the audio thread. A slot that doesn't exist hands the new
    /// tap straight back.
    pub fn replace(&mut self, o: Owner, tap: Option<Box<KeyTap>>) -> Option<Box<KeyTap>> {
        match self.slot_mut(o) {
            Some(slot) => std::mem::replace(slot, tap),
            None => tap,
        }
    }

    /// The key's latest frames into `out`; silence if it has no tap.
    pub fn read(&self, o: Owner, out: &mut [f32]) {
        let tap = match o {
            Owner::Strip(i) => self.strips.get(i as usize),
            Owner::Bus(i) => self.buses.get(i as usize),
        };
        match tap.and_then(|t| t.as_deref()) {
            Some(t) => t.read_last(out),
            None => out.fill(0.0),
        }
    }
}

/// Config ids to mixer slots, for resolving keys.
#[derive(Clone, Copy, Default)]
pub struct KeyMap<'a> {
    pub strips: &'a [u32],
    pub buses: &'a [u32],
}

impl KeyMap<'_> {
    pub fn owner(&self, t: Target) -> Option<Owner> {
        match t {
            Target::Strip(id) => self.strips.iter().position(|&x| x == id).map(|i| Owner::Strip(i as u16)),
            Target::Bus(id) => self.buses.iter().position(|&x| x == id).map(|i| Owner::Bus(i as u16)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tap_returns_the_latest_frames_across_the_wrap() {
        let mut t = KeyTap::new();
        let block = |start: usize, frames: usize| (start..start + frames).flat_map(|i| [i as f32, -(i as f32)]).collect::<Vec<_>>();
        let mut n = 0;
        // Odd block sizes so the ring wraps at every position.
        for frames in [300, 777, 1024, 2048, 5, 1999] {
            t.write(&block(n, frames));
            n += frames;
            for want in [1, frames, MAX_BLOCK] {
                let mut out = vec![9.0; want * 2];
                t.read_last(&mut out);
                // Before the first write the ring holds silence.
                let mut expect = vec![0.0; want.saturating_sub(n) * 2];
                expect.extend(block(n.saturating_sub(want), want.min(n)));
                assert_eq!(out, expect, "after {n} frames, last {want}");
            }
        }
        t.write_silence(10);
        let mut out = vec![1.0; 20];
        t.read_last(&mut out);
        assert!(out.iter().all(|&x| x == 0.0));
    }

    #[test]
    fn bank_slots() {
        let mut b = KeyBank::new(3, 2, [Owner::Strip(1), Owner::Bus(0), Owner::Strip(9)]);
        assert!(b.tap_mut(Owner::Strip(1)).is_some() && b.tap_mut(Owner::Bus(0)).is_some());
        assert!(b.tap_mut(Owner::Strip(0)).is_none(), "only keys get a tap");
        b.tap_mut(Owner::Strip(1)).unwrap().write(&[0.5, 0.5]);
        let mut out = [0.0; 2];
        b.read(Owner::Strip(1), &mut out);
        assert_eq!(out, [0.5, 0.5]);
        b.read(Owner::Strip(2), &mut out);
        assert_eq!(out, [0.0, 0.0], "no tap reads as silence");
        assert!(b.replace(Owner::Strip(1), None).is_some());
        assert!(b.replace(Owner::Strip(7), Some(Box::new(KeyTap::new()))).is_some(), "unknown slot hands it back");
        let map = KeyMap { strips: &[10, 11], buses: &[20] };
        assert_eq!(map.owner(Target::Strip(11)), Some(Owner::Strip(1)));
        assert_eq!(map.owner(Target::Bus(20)), Some(Owner::Bus(0)));
        assert_eq!(map.owner(Target::Bus(99)), None);
    }
}
