//! VST3 plugin effects, audio side: the link between an effect in a chain
//! and the `tidepool-plugin` process that runs it (started and watched by
//! the engine service).
//!
//! Each plugin effect has one [`PluginLink`] for as long as it exists, kept
//! by effect id in a process-wide registry, so rebuilt chains and mixers
//! pick up the same link. Every block, the audio thread hands its input to
//! the host through the link's shared-memory channel and takes back the
//! output the host made `prefill` frames earlier: it never waits. When the
//! host isn't running or is late, the effect outputs its input delayed by
//! the same amount instead, so the timing never jumps.
//!
//! A (re)started host gets a new channel: the control side leaves it in
//! `pending`, the audio thread swaps it in at a block boundary and leaves
//! the old one in `retired` for the control side to free.

use std::cell::UnsafeCell;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::MAX_BLOCK;

#[cfg(windows)]
pub use tidepool_plugipc::Channel;

/// Stand-in where there's no shared memory: never created.
#[cfg(not(windows))]
pub struct Channel;

#[cfg(not(windows))]
impl Channel {
    fn push_input(&self, _: &[f32]) -> bool {
        false
    }
    fn pull_output(&self, _: &mut [f32]) -> bool {
        false
    }
    fn wake(&self) {}
    fn discard_output(&self, _: usize) -> usize {
        0
    }
    fn capacity(&self) -> usize {
        0
    }
}

/// The most delay a plugin effect can add at `sample_rate` (its own, up to
/// a second, plus the hand-over buffer), frames.
pub fn max_latency(sample_rate: u32) -> usize {
    sample_rate as usize + 4 * MAX_BLOCK
}

struct RtState {
    channel: Option<Box<Channel>>,
    /// Output frames owed: blocks that went out unprocessed because the
    /// host was late. Its output for them is dropped when it arrives, so
    /// later blocks stay aligned.
    debt: usize,
}

pub struct PluginLink {
    pub id: u32,
    pending: AtomicPtr<Channel>,
    retired: AtomicPtr<Channel>,
    /// The host has the plugin loaded and the channel primed.
    running: AtomicBool,
    /// The delay this effect adds, frames.
    latency: AtomicU32,
    processed: AtomicU64,
    late: AtomicU64,
    /// The audio side's state is in use (one thread at a time).
    busy: AtomicBool,
    rt: UnsafeCell<RtState>,
}

// The audio-side state is only touched while holding `busy`; the rest is
// atomics.
unsafe impl Sync for PluginLink {}
unsafe impl Send for PluginLink {}

fn free(p: *mut Channel) {
    if !p.is_null() {
        drop(unsafe { Box::from_raw(p) });
    }
}

impl PluginLink {
    fn new(id: u32) -> Self {
        PluginLink {
            id,
            pending: AtomicPtr::new(ptr::null_mut()),
            retired: AtomicPtr::new(ptr::null_mut()),
            running: AtomicBool::new(false),
            latency: AtomicU32::new(0),
            processed: AtomicU64::new(0),
            late: AtomicU64::new(0),
            busy: AtomicBool::new(false),
            rt: UnsafeCell::new(RtState { channel: None, debt: 0 }),
        }
    }

    /// A link that belongs to no effect (passes audio through).
    pub fn unattached() -> Arc<PluginLink> {
        Arc::new(PluginLink::new(0))
    }

    // ---------------- Control side ----------------

    /// Hand a new host's channel to the audio thread. The effect passes
    /// audio through until [`Self::set_running`].
    pub fn attach(&self, channel: Channel) {
        self.running.store(false, Ordering::Release);
        self.collect();
        free(self.pending.swap(Box::into_raw(Box::new(channel)), Ordering::AcqRel));
    }

    pub fn set_running(&self, on: bool) {
        self.running.store(on, Ordering::Release);
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    /// The delay the effect adds (clamped to [`max_latency`] by the caller).
    pub fn set_latency(&self, frames: usize) {
        self.latency.store(frames as u32, Ordering::Relaxed);
    }

    pub fn latency(&self) -> usize {
        self.latency.load(Ordering::Relaxed) as usize
    }

    /// Blocks the host processed in time.
    pub fn processed_blocks(&self) -> u64 {
        self.processed.load(Ordering::Relaxed)
    }

    /// Blocks passed through because the host was late (while running).
    pub fn late_blocks(&self) -> u64 {
        self.late.load(Ordering::Relaxed)
    }

    /// Free a channel the audio thread is done with.
    pub fn collect(&self) {
        free(self.retired.swap(ptr::null_mut(), Ordering::AcqRel));
    }

    /// The audio thread took the last attached channel.
    pub fn taken(&self) -> bool {
        self.pending.load(Ordering::Acquire).is_null()
    }

    // ---------------- Audio side ----------------

    /// Process `buf` (interleaved stereo) through the plugin. `dry` is the
    /// input delayed by [`Self::latency`]: the output whenever the plugin's
    /// isn't there in time. True if the plugin's output was used.
    pub fn process(&self, buf: &mut [f32], dry: &[f32]) -> bool {
        if self.busy.swap(true, Ordering::Acquire) {
            buf.copy_from_slice(dry);
            return false;
        }
        // SAFETY: `busy` gives this thread the audio-side state.
        let st = unsafe { &mut *self.rt.get() };
        let p = self.pending.load(Ordering::Acquire);
        if !p.is_null() && self.retired.load(Ordering::Acquire).is_null() && self.pending.compare_exchange(p, ptr::null_mut(), Ordering::AcqRel, Ordering::Acquire).is_ok() {
            if let Some(old) = st.channel.take() {
                self.retired.store(Box::into_raw(old), Ordering::Release);
            }
            // SAFETY: the pointer came from Box::into_raw in `attach`, and
            // the exchange gave it to this thread alone.
            st.channel = Some(unsafe { Box::from_raw(p) });
            st.debt = 0;
        }
        let used = match st.channel.as_deref() {
            Some(ch) if self.running.load(Ordering::Acquire) => {
                let n = buf.len() / 2;
                if ch.push_input(buf) {
                    ch.wake();
                    if st.debt > 0 {
                        st.debt -= ch.discard_output(st.debt);
                    }
                    if st.debt == 0 && ch.pull_output(buf) {
                        true
                    } else {
                        st.debt = (st.debt + n).min(ch.capacity());
                        false
                    }
                } else {
                    // No room: the host isn't reading (hung). Nothing of
                    // this block will come back, so nothing is owed.
                    false
                }
            }
            _ => {
                st.debt = 0;
                buf.copy_from_slice(dry);
                self.busy.store(false, Ordering::Release);
                return false;
            }
        };
        if used {
            self.processed.fetch_add(1, Ordering::Relaxed);
        } else {
            buf.copy_from_slice(dry);
            self.late.fetch_add(1, Ordering::Relaxed);
        }
        self.busy.store(false, Ordering::Release);
        used
    }
}

impl Drop for PluginLink {
    fn drop(&mut self) {
        free(*self.pending.get_mut());
        free(*self.retired.get_mut());
    }
}

static LINKS: Mutex<Vec<Arc<PluginLink>>> = Mutex::new(Vec::new());

/// The link for plugin effect `id` (made on first use). Control side.
pub fn link(id: u32) -> Arc<PluginLink> {
    let mut links = LINKS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(l) = links.iter().find(|l| l.id == id) {
        return l.clone();
    }
    let l = Arc::new(PluginLink::new(id));
    links.push(l.clone());
    l
}

/// Forget the links of effects not in `ids` (chains still holding one
/// keep it until they're freed).
pub fn retain(ids: &[u32]) {
    LINKS.lock().unwrap_or_else(|e| e.into_inner()).retain(|l| ids.contains(&l.id));
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn block(start: usize, n: usize) -> Vec<f32> {
        (0..2 * n).map(|i| (start * 2 + i) as f32).collect()
    }

    /// A stand-in host on the other end: copies input to output (×2).
    fn host_step(h: &Channel) {
        let mut buf = vec![0.0f32; 2 * 64];
        loop {
            let n = h.read_input(&mut buf);
            if n == 0 {
                break;
            }
            let out: Vec<f32> = buf[..2 * n].iter().map(|x| x * 2.0).collect();
            assert!(h.write_output(&out));
        }
    }

    #[test]
    fn plugin_link_stays_aligned_through_late_blocks_and_restarts() {
        const N: usize = 64;
        const PREFILL: usize = 128;
        let link = link(990_001);
        assert!(Arc::ptr_eq(&link, &super::link(990_001)), "one link per effect");
        let name = format!("Local\\TidepoolLinkTest-{}", std::process::id());
        let engine_end = Channel::create(&name, 4096).unwrap();
        let host = Channel::open(&name).unwrap();
        link.set_latency(PREFILL);
        link.attach(engine_end);
        // Not running yet: the dry (delayed) signal.
        let mut buf = block(0, N);
        let dry = vec![7.0f32; 2 * N];
        assert!(!link.process(&mut buf, &dry));
        assert_eq!(buf, dry);
        assert!(link.taken());
        assert_eq!(host.input_available(), 0, "nothing sent before it runs");
        // The host primes the channel, then runs.
        host.write_silence(PREFILL);
        link.set_running(true);
        // Output frame k = 2 × input frame k - PREFILL, whether the host
        // keeps up or is late for a few blocks (those go out dry).
        let mut out_frames = Vec::new();
        for b in 0..20 {
            let mut buf = block(b * N, N);
            let dry = vec![-1.0f32; 2 * N];
            // The host skips blocks 8 to 10; its one block of slack covers
            // block 8, so 9 and 10 go out late.
            let skip = (8..11).contains(&b);
            let late = (9..11).contains(&b);
            if !skip {
                host_step(&host);
            }
            let used = link.process(&mut buf, &dry);
            assert_eq!(used, !late, "block {b}");
            out_frames.push((b, buf));
        }
        for (b, buf) in &out_frames {
            if (9..11).contains(b) {
                assert!(buf.iter().all(|&x| x == -1.0));
                continue;
            }
            for (i, &x) in buf.iter().enumerate() {
                let frame = (b * N) as isize + (i / 2) as isize - PREFILL as isize;
                let want = if frame < 0 { 0.0 } else { 2.0 * (frame as f32 * 2.0 + (i % 2) as f32) };
                assert_eq!(x, want, "block {b} sample {i}");
            }
        }
        assert_eq!((link.late_blocks(), link.processed_blocks()), (2, 18));
        // A restart: a new channel; the old one is retired and freed.
        let name2 = format!("Local\\TidepoolLinkTest2-{}", std::process::id());
        let engine2 = Channel::create(&name2, 4096).unwrap();
        let host2 = Channel::open(&name2).unwrap();
        link.attach(engine2);
        assert!(!link.is_running());
        let mut buf = block(0, N);
        link.process(&mut buf, &dry);
        host2.write_silence(PREFILL);
        link.set_running(true);
        host_step(&host2);
        let mut buf = block(0, N);
        assert!(link.process(&mut buf, &dry));
        assert!(buf.iter().all(|&x| x == 0.0), "the new host's prefill");
        link.collect();
        retain(&[]);
        assert!(!Arc::ptr_eq(&link, &super::link(990_001)), "forgotten once the effect is gone");
        retain(&[]);
    }
}
