//! The shared-memory audio channel between the engine and a plugin host.
//!
//! Layout: a header with monotonic frame counters, then the input ring
//! (engine → host) and the output ring (host → engine), interleaved
//! stereo f32, `cap` frames each. Each ring has one writer and one reader
//! (Release/Acquire on the counters). Plus an auto-reset event the engine
//! signals after writing input.

use std::io;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows::Win32::System::Memory::{CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE};
use windows::Win32::System::Threading::{CreateEventW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_ALL_ACCESS};

const MAGIC: u32 = 0x5450_4C47; // "TPLG"
const HEADER_BYTES: usize = 128;

#[repr(C)]
struct Header {
    magic: AtomicU32,
    protocol: AtomicU32,
    cap: AtomicU32,
    /// The plugin's own latency, samples (written by the host).
    latency: AtomicU32,
    in_w: AtomicU64,
    in_r: AtomicU64,
    out_w: AtomicU64,
    out_r: AtomicU64,
    /// Incremented by the host for each chunk it processes.
    beats: AtomicU64,
}

pub struct Channel {
    name: String,
    map: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    event: HANDLE,
    hdr: *const Header,
    inbuf: *mut f32,
    outbuf: *mut f32,
    cap: usize,
}

// Each side uses its end from one thread at a time; the shared state is
// atomics plus ring regions owned by one writer each.
unsafe impl Send for Channel {}

fn bytes_for(cap: usize) -> usize {
    HEADER_BYTES + 2 * cap * 2 * std::mem::size_of::<f32>()
}

impl Channel {
    /// Engine side: create the shared memory and the wake event.
    pub fn create(name: &str, cap_frames: usize) -> io::Result<Channel> {
        let size = bytes_for(cap_frames);
        unsafe {
            let map = CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, (size >> 32) as u32, size as u32, &HSTRING::from(name))?;
            let event = match CreateEventW(None, false, false, &HSTRING::from(format!("{name}-wake"))) {
                Ok(e) => e,
                Err(e) => {
                    let _ = CloseHandle(map);
                    return Err(e.into());
                }
            };
            let mut c = Self::map(name, map, event, size)?;
            c.cap = cap_frames;
            let h = &*c.hdr;
            h.cap.store(cap_frames as u32, Ordering::Relaxed);
            h.protocol.store(crate::PROTOCOL, Ordering::Relaxed);
            h.magic.store(MAGIC, Ordering::Release);
            Ok(c)
        }
    }

    /// Host side: open a channel the engine created.
    pub fn open(name: &str) -> io::Result<Channel> {
        unsafe {
            let map = OpenFileMappingW(FILE_MAP_ALL_ACCESS.0, false, &HSTRING::from(name))?;
            let event = match OpenEventW(EVENT_ALL_ACCESS, false, &HSTRING::from(format!("{name}-wake"))) {
                Ok(e) => e,
                Err(e) => {
                    let _ = CloseHandle(map);
                    return Err(e.into());
                }
            };
            // Map the header first to learn the size.
            let probe = Self::map(name, map, event, HEADER_BYTES)?;
            let h = &*probe.hdr;
            if h.magic.load(Ordering::Acquire) != MAGIC || h.protocol.load(Ordering::Relaxed) != crate::PROTOCOL {
                return Err(io::Error::other("not a Tidepool plugin channel (or another version)"));
            }
            let cap = h.cap.load(Ordering::Relaxed) as usize;
            let _ = UnmapViewOfFile(probe.view);
            let mut c = Self::map(name, map, event, bytes_for(cap))?;
            c.cap = cap;
            std::mem::forget(probe);
            Ok(c)
        }
    }

    unsafe fn map(name: &str, map: HANDLE, event: HANDLE, size: usize) -> io::Result<Channel> {
        let view = MapViewOfFile(map, FILE_MAP_ALL_ACCESS, 0, 0, size);
        if view.Value.is_null() {
            let e = io::Error::last_os_error();
            let _ = CloseHandle(event);
            let _ = CloseHandle(map);
            return Err(e);
        }
        let base = view.Value as *mut u8;
        let cap = size.saturating_sub(HEADER_BYTES) / 16;
        Ok(Channel {
            name: name.to_string(),
            map,
            view,
            event,
            hdr: base as *const Header,
            inbuf: base.add(HEADER_BYTES) as *mut f32,
            outbuf: base.add(HEADER_BYTES + cap * 2 * 4) as *mut f32,
            cap,
        })
    }

    fn h(&self) -> &Header {
        unsafe { &*self.hdr }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn capacity(&self) -> usize {
        self.cap
    }

    /// Copy `n` frames into a ring at frame counter `at`.
    unsafe fn put(&self, ring: *mut f32, at: u64, src: &[f32]) {
        let start = (at % self.cap as u64) as usize;
        let frames = src.len() / 2;
        let first = frames.min(self.cap - start);
        std::ptr::copy_nonoverlapping(src.as_ptr(), ring.add(start * 2), first * 2);
        std::ptr::copy_nonoverlapping(src.as_ptr().add(first * 2), ring, (frames - first) * 2);
    }

    unsafe fn get(&self, ring: *const f32, at: u64, dst: &mut [f32]) {
        let start = (at % self.cap as u64) as usize;
        let frames = dst.len() / 2;
        let first = frames.min(self.cap - start);
        std::ptr::copy_nonoverlapping(ring.add(start * 2), dst.as_mut_ptr(), first * 2);
        std::ptr::copy_nonoverlapping(ring, dst.as_mut_ptr().add(first * 2), (frames - first) * 2);
    }

    // ---------------- Engine side (audio thread: no waiting) ----------------

    /// Queue input for the host: all of it, or nothing if there's no room.
    pub fn push_input(&self, frames: &[f32]) -> bool {
        let h = self.h();
        let n = (frames.len() / 2) as u64;
        let w = h.in_w.load(Ordering::Relaxed);
        let r = h.in_r.load(Ordering::Acquire);
        if (self.cap as u64) - (w - r) < n {
            return false;
        }
        unsafe { self.put(self.inbuf, w, frames) };
        h.in_w.store(w + n, Ordering::Release);
        true
    }

    /// Take processed output: all `out.len() / 2` frames, or nothing.
    pub fn pull_output(&self, out: &mut [f32]) -> bool {
        let h = self.h();
        let n = (out.len() / 2) as u64;
        let r = h.out_r.load(Ordering::Relaxed);
        let w = h.out_w.load(Ordering::Acquire);
        if w - r < n {
            return false;
        }
        unsafe { self.get(self.outbuf, r, out) };
        h.out_r.store(r + n, Ordering::Release);
        true
    }

    /// Processed frames waiting.
    pub fn output_ready(&self) -> usize {
        let h = self.h();
        (h.out_w.load(Ordering::Acquire) - h.out_r.load(Ordering::Relaxed)) as usize
    }

    /// Drop pending output except the newest `keep` frames, which become
    /// silence (when the effect is switched back on: no stale audio).
    pub fn reset_output(&self, keep: usize) {
        let h = self.h();
        let w = h.out_w.load(Ordering::Acquire);
        let r = h.out_r.load(Ordering::Relaxed);
        let new_r = w - (w - r).min(keep as u64);
        for f in new_r..w {
            let i = (f % self.cap as u64) as usize;
            unsafe {
                *self.outbuf.add(i * 2) = 0.0;
                *self.outbuf.add(i * 2 + 1) = 0.0;
            }
        }
        h.out_r.store(new_r, Ordering::Release);
    }

    /// Drop up to `n` frames of pending output (oldest first); returns how
    /// many were dropped.
    pub fn discard_output(&self, n: usize) -> usize {
        let h = self.h();
        let r = h.out_r.load(Ordering::Relaxed);
        let w = h.out_w.load(Ordering::Acquire);
        let k = ((w - r) as usize).min(n);
        h.out_r.store(r + k as u64, Ordering::Release);
        k
    }

    /// Tell the host there's input.
    pub fn wake(&self) {
        unsafe {
            let _ = SetEvent(self.event);
        }
    }

    pub fn beats(&self) -> u64 {
        self.h().beats.load(Ordering::Relaxed)
    }

    pub fn plugin_latency(&self) -> u32 {
        self.h().latency.load(Ordering::Relaxed)
    }

    // ---------------- Host side ----------------

    /// Wait for input (or `ms`). True if woken.
    pub fn wait(&self, ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.event, ms) == WAIT_OBJECT_0 }
    }

    pub fn input_available(&self) -> usize {
        let h = self.h();
        (h.in_w.load(Ordering::Acquire) - h.in_r.load(Ordering::Relaxed)) as usize
    }

    /// Read up to `out.len() / 2` frames of input; returns how many.
    pub fn read_input(&self, out: &mut [f32]) -> usize {
        let h = self.h();
        let r = h.in_r.load(Ordering::Relaxed);
        let w = h.in_w.load(Ordering::Acquire);
        let n = ((w - r) as usize).min(out.len() / 2);
        unsafe { self.get(self.inbuf, r, &mut out[..n * 2]) };
        h.in_r.store(r + n as u64, Ordering::Release);
        n
    }

    /// Queue processed output; false (nothing written) if there's no room.
    pub fn write_output(&self, data: &[f32]) -> bool {
        let h = self.h();
        let n = (data.len() / 2) as u64;
        let w = h.out_w.load(Ordering::Relaxed);
        let r = h.out_r.load(Ordering::Acquire);
        if (self.cap as u64) - (w - r) < n {
            return false;
        }
        unsafe { self.put(self.outbuf, w, data) };
        h.out_w.store(w + n, Ordering::Release);
        true
    }

    /// The start-up delay: `frames` of silence ahead of the first output.
    pub fn write_silence(&self, frames: usize) {
        let zeros = vec![0.0f32; 2 * frames.min(self.cap)];
        self.write_output(&zeros);
    }

    pub fn beat(&self) {
        self.h().beats.fetch_add(1, Ordering::Relaxed);
    }

    pub fn set_plugin_latency(&self, samples: u32) {
        self.h().latency.store(samples, Ordering::Relaxed);
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.event);
            let _ = CloseHandle(self.map);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rings_between_two_ends_and_wrap() {
        let name = format!("Local\\TidepoolPlugTest-{}", std::process::id());
        let engine = Channel::create(&name, 100).unwrap();
        let host = Channel::open(&name).unwrap();
        assert_eq!(host.capacity(), 100);
        // 30 frames (60 samples) of start-up silence, then the input × 2.
        host.write_silence(30);
        let mut seq = 0.0f32;
        let mut sample = 0usize;
        for round in 0..50 {
            let block: Vec<f32> = (0..2 * 24).map(|_| { seq += 1.0; seq }).collect();
            assert!(engine.push_input(&block), "round {round}");
            engine.wake();
            assert!(host.wait(100));
            // The host "processes" (×2) in two chunks.
            let mut buf = vec![0.0f32; 2 * 16];
            while host.input_available() > 0 {
                let n = host.read_input(&mut buf);
                let out: Vec<f32> = buf[..2 * n].iter().map(|x| x * 2.0).collect();
                assert!(host.write_output(&out));
                host.beat();
            }
            let mut out = vec![0.0f32; 2 * 24];
            assert!(engine.pull_output(&mut out));
            for x in out {
                let want = if sample < 60 { 0.0 } else { 2.0 * (sample - 60 + 1) as f32 };
                assert_eq!(x, want, "round {round}, sample {sample}");
                sample += 1;
            }
        }
        assert_eq!(engine.beats(), 100, "two chunks per round");
        // Too much input: refused whole.
        assert!(!engine.push_input(&vec![0.0; 2 * 101]));
        // Not enough output: refused whole.
        let mut big = vec![0.0f32; 2 * 99];
        assert!(!engine.pull_output(&mut big));
        host.set_plugin_latency(64);
        assert_eq!(engine.plugin_latency(), 64);
    }

    #[test]
    fn reset_keeps_only_silence() {
        let name = format!("Local\\TidepoolPlugTest2-{}", std::process::id());
        let engine = Channel::create(&name, 64).unwrap();
        let host = Channel::open(&name).unwrap();
        assert!(host.write_output(&[1.0; 2 * 40]));
        engine.reset_output(10);
        assert_eq!(engine.output_ready(), 10);
        let mut out = vec![9.0f32; 20];
        assert!(engine.pull_output(&mut out));
        assert!(out.iter().all(|&x| x == 0.0));
        assert!(Channel::open("Local\\TidepoolPlugNoSuchChannel").is_err());
    }
}
