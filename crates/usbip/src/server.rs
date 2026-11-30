//! USB/IP server: exports virtual cables, handles each attached device's
//! URBs, and paces isochronous transfers in real time.
//!
//! Threads per attached device: a reader (parses URBs, answers control
//! requests immediately, queues isochronous URBs), a pacer (completes queued
//! isochronous URBs when their time comes), and a writer (sends replies).
//!
//! Clocking: an isochronous URB of N packets "occupies the bus" for N ms.
//! Each endpoint's URBs complete back to back on this server's clock, which
//! makes the server the device's sample clock, exactly as a real USB audio
//! interface clocks the host.

use std::collections::VecDeque;
use std::io::{self, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::proto::{self, DeviceRecord, Incoming, IsoDesc, Submit};
use crate::model::{Format, Model};
use crate::uac1;

/// Audio connection between one virtual cable and its owner (the engine, or
/// the PoC's loopback). Called from the pacer thread once per packet (every
/// 1 ms, or every 125 µs for large UAC2 formats; see `Model::packet_us`).
/// Samples are interleaved with the cable's channel count.
pub trait CableIo: Send {
    /// Audio that Windows apps played into the cable.
    fn played(&mut self, samples: &[f32]);
    /// Fill the start of `out` (room for the largest packet) with audio for
    /// apps recording from the cable, and return the frame count to send.
    /// `nominal` is this packet's share of the rate (the server spreads
    /// fractional rates such as 44.1 frames/ms over packets): send exactly
    /// that, or one more or less to track a buffer (asynchronous endpoint).
    fn capture(&mut self, out: &mut [f32], nominal: usize) -> usize;
    /// Windows started or stopped using a side of the cable.
    fn streaming(&mut self, _playback: bool, _record: bool) {}
}

pub struct CableSpec {
    pub name: String,
    pub serial: String,
    pub model: Model,
    /// Rate and channels (both directions). Must be supported by `model`.
    pub format: Format,
    /// Exported as bus id "1-<number>". Keep it stable per cable so the
    /// attach command stays the same.
    pub number: u32,
}

/// Hand playback audio to the owner as soon as a URB arrives instead of at
/// each packet's scheduled time. The host queues playback URBs ahead of time
/// (Windows' UAC1 driver: 2 x 10 ms), so this removes most of that queue from
/// the latency. Completion is still paced in real time, so the host's clock
/// is unchanged. Off by default: measured on Windows UAC1 it gained nothing
/// (72 vs 73 ms), because the cushion must then absorb a whole 10 ms URB.
pub static READ_AHEAD: AtomicBool = AtomicBool::new(false);

/// Print control requests the device refuses (stalls). For bring-up of new
/// device models.
pub static LOG_STALLS: AtomicBool = AtomicBool::new(false);

#[derive(Default, Debug)]
pub struct CableStats {
    pub out_packets: AtomicU64,
    pub in_packets: AtomicU64,
    pub out_urbs: AtomicU64,
    pub in_urbs: AtomicU64,
    pub unlinks: AtomicU64,
    pub late_ms_max: AtomicU64,
    /// Most packets (= ms) queued at once per endpoint [playback, record], since last read.
    pub queued_max: [AtomicU64; 2],
    /// Packets in the most recent URB per endpoint.
    pub urb_packets: [AtomicU64; 2],
    pub attached: AtomicBool,
}

fn record_for(spec: &CableSpec) -> DeviceRecord {
    let n = spec.number;
    let model = spec.model;
    let (class, subclass, protocol) = model.device_class();
    DeviceRecord {
        path: format!("/tidepool/cable{n}"),
        busid: format!("1-{n}"),
        busnum: 1,
        devnum: n,
        speed: model.speed(),
        vendor: uac1::VID,
        product: model.product_id(),
        bcd_device: 0x0100,
        class,
        subclass,
        protocol,
        config_value: 1,
        num_configs: 1,
        interfaces: model.interfaces(),
    }
}

/// One exported cable. A connection keeps its export alive until the
/// device is detached, even if the cable is unexported meanwhile.
struct Export {
    spec: CableSpec,
    io: Arc<Mutex<Box<dyn CableIo>>>,
    stats: Arc<CableStats>,
}

type Exports = Arc<Mutex<Vec<Arc<Export>>>>;

pub struct Server {
    listener: TcpListener,
    exports: Exports,
}

/// Adds and removes exported cables while the server runs.
#[derive(Clone)]
pub struct ServerHandle {
    exports: Exports,
}

impl ServerHandle {
    /// Export a cable (replacing any export with the same number). Returns
    /// its statistics.
    pub fn export(&self, spec: CableSpec, io: Box<dyn CableIo>) -> Arc<CableStats> {
        let stats = Arc::new(CableStats::default());
        let mut ex = self.exports.lock().unwrap();
        ex.retain(|e| e.spec.number != spec.number);
        ex.push(Arc::new(Export { spec, io: Arc::new(Mutex::new(io)), stats: stats.clone() }));
        stats
    }

    pub fn unexport(&self, number: u32) {
        self.exports.lock().unwrap().retain(|e| e.spec.number != number);
    }
}

impl Server {
    /// Bind to `addr`, which must be a loopback address: USB/IP has no
    /// authentication, so it must never be reachable from the network.
    /// Cables in `cables` are exported as 1-1, 1-2, ... in order.
    pub fn bind(addr: SocketAddr, cables: Vec<(CableSpec, Box<dyn CableIo>)>) -> io::Result<Server> {
        if !addr.ip().is_loopback() {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "USB/IP server must bind to a loopback address"));
        }
        let listener = TcpListener::bind(addr)?;
        let server = Server { listener, exports: Arc::default() };
        let h = server.handle();
        for (spec, io) in cables {
            h.export(spec, io);
        }
        Ok(server)
    }

    pub fn handle(&self) -> ServerHandle {
        ServerHandle { exports: self.exports.clone() }
    }

    /// Statistics of the current exports, in export order.
    pub fn stats(&self) -> Vec<Arc<CableStats>> {
        self.exports.lock().unwrap().iter().map(|e| e.stats.clone()).collect()
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Accept connections forever (one thread per connection).
    pub fn run(self) {
        for conn in self.listener.incoming() {
            let Ok(stream) = conn else { continue };
            // Defence in depth: only loopback peers.
            if !stream.peer_addr().map(|a| a.ip().is_loopback()).unwrap_or(false) {
                continue;
            }
            let exports = self.exports.clone();
            std::thread::Builder::new()
                .name("tp-usbip-conn".into())
                .spawn(move || {
                    let _ = handle_connection(&exports, stream);
                })
                .ok();
        }
    }
}

fn handle_connection(exports: &Exports, stream: TcpStream) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let mut r = BufReader::new(stream.try_clone()?);
    let mut w = stream;
    let _version = proto::read_u16(&mut r)?;
    let code = proto::read_u16(&mut r)?;
    let _status = proto::read_u32(&mut r)?;
    match code {
        proto::OP_REQ_DEVLIST => {
            let list: Vec<Arc<Export>> = exports.lock().unwrap().clone();
            let mut b = proto::op_header(proto::OP_REP_DEVLIST, 0);
            b.extend_from_slice(&(list.len() as u32).to_be_bytes());
            for e in &list {
                record_for(&e.spec).write(&mut b, true);
            }
            w.write_all(&b)
        }
        proto::OP_REQ_IMPORT => {
            let mut busid = [0u8; 32];
            r.read_exact(&mut busid)?;
            let busid = String::from_utf8_lossy(&busid).trim_end_matches('\0').to_string();
            let found = exports.lock().unwrap().iter().find(|e| record_for(&e.spec).busid == busid).cloned();
            let Some(e) = found else {
                return w.write_all(&proto::op_header(proto::OP_REP_IMPORT, 1));
            };
            if e.stats.attached.swap(true, Ordering::SeqCst) {
                // Already attached by another client.
                return w.write_all(&proto::op_header(proto::OP_REP_IMPORT, 1));
            }
            let mut b = proto::op_header(proto::OP_REP_IMPORT, 0);
            record_for(&e.spec).write(&mut b, false);
            w.write_all(&b)?;
            let res = run_device(r, w, &e.spec, e.io.clone(), e.stats.clone());
            e.stats.attached.store(false, Ordering::SeqCst);
            e.io.lock().unwrap().streaming(false, false);
            res
        }
        _ => Err(io::Error::new(io::ErrorKind::InvalidData, "unknown operation")),
    }
}

/// A queued isochronous URB, processed one 1 ms packet at a time like real
/// hardware: packet k's audio moves at start + (k + 1) ms, and the URB
/// completes after its last packet. Audio flow stays smooth whatever URB
/// size the host driver chooses.
struct PendingIso {
    submit: Submit,
    start: Instant,
    /// Bus time per packet (1 ms or 125 µs).
    interval: Duration,
    next: usize,
    /// Playback audio already handed over (read-ahead).
    delivered: bool,
    descs: Vec<IsoDesc>,
    /// Recording data built so far (packed).
    pcm: Vec<u8>,
}

impl PendingIso {
    fn due(&self) -> Instant {
        self.start + self.interval * (self.next as u32 + 1)
    }
}

struct DevState {
    /// Queued isochronous URBs per streaming endpoint (index 0 = playback, 1 = record).
    queues: [VecDeque<PendingIso>; 2],
    /// When each endpoint's "bus time" is next free.
    next_free: [Option<Instant>; 2],
    closed: bool,
}

fn ep_slot(ep: u32) -> Option<usize> {
    match ep {
        uac1::EP_PLAYBACK => Some(0),
        uac1::EP_RECORD => Some(1),
        _ => None,
    }
}

/// Registers the calling thread with MMCSS "Pro Audio" (high priority) for
/// as long as the guard lives. The reader, pacer and writer move audio every
/// millisecond: at normal priority a full-CPU compile stalled them for up to
/// 27 ms and the cables dropped out (first stability run, 2026-11-26).
struct ProAudioThread(#[cfg(windows)] Option<windows::Win32::Foundation::HANDLE>);

impl ProAudioThread {
    fn register() -> Self {
        #[cfg(windows)]
        unsafe {
            use windows::Win32::System::Threading::{AvSetMmThreadCharacteristicsW, AvSetMmThreadPriority, AVRT_PRIORITY_HIGH};
            let mut task = 0u32;
            let h = AvSetMmThreadCharacteristicsW(windows::core::w!("Pro Audio"), &mut task).ok();
            if let Some(h) = h {
                let _ = AvSetMmThreadPriority(h, AVRT_PRIORITY_HIGH);
            }
            ProAudioThread(h)
        }
        #[cfg(not(windows))]
        ProAudioThread()
    }
}

impl Drop for ProAudioThread {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let Some(h) = self.0 {
            unsafe {
                let _ = windows::Win32::System::Threading::AvRevertMmThreadCharacteristics(h);
            }
        }
    }
}

fn run_device(
    mut r: BufReader<TcpStream>,
    mut w: TcpStream,
    spec: &CableSpec,
    io: Arc<Mutex<Box<dyn CableIo>>>,
    stats: Arc<CableStats>,
) -> io::Result<()> {
    let _prio = ProAudioThread::register();
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let writer = std::thread::Builder::new().name("tp-usbip-w".into()).spawn(move || {
        let _prio = ProAudioThread::register();
        for msg in rx {
            if w.write_all(&msg).is_err() {
                break;
            }
        }
        let _ = w.shutdown(std::net::Shutdown::Both);
    })?;

    let state = Arc::new((
        Mutex::new(DevState { queues: [VecDeque::new(), VecDeque::new()], next_free: [None, None], closed: false }),
        Condvar::new(),
    ));
    let pacer = {
        let (state, tx, io, stats) = (state.clone(), tx.clone(), io.clone(), stats.clone());
        let (model, format) = (spec.model, spec.format);
        std::thread::Builder::new().name("tp-usbip-pacer".into()).spawn(move || pacer_loop(state, tx, io, stats, model, format))?
    };

    let interval = Duration::from_micros(spec.model.packet_us(spec.format) as u64);
    let mut configured = false;
    let mut alts = [0u16; 3];
    let result = loop {
        let msg = match proto::read_incoming(&mut r) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break Ok(()),
            Err(e) => break Err(e),
        };
        match msg {
            Incoming::Submit(s) if s.ep == 0 => {
                let (res, effect) = spec.model.control(spec.format, s.setup, &mut configured, &mut alts, &spec.name, &spec.serial);
                if let uac1::ControlEffect::Interface { .. } = effect {
                    io.lock().unwrap().streaming(alts[uac1::IF_PLAYBACK as usize] == 1, alts[uac1::IF_RECORD as usize] == 1);
                }
                let reply = match res {
                    Ok(data) if s.direction == proto::DIR_IN => proto::ret_submit(s.seqnum, 0, data.len() as u32, 0, &data, None),
                    Ok(_) => proto::ret_submit(s.seqnum, 0, s.transfer_buffer_length, 0, &[], None),
                    Err(()) => {
                        if LOG_STALLS.load(Ordering::Relaxed) {
                            eprintln!("stalled control request: {:02x?}", s.setup);
                        }
                        proto::ret_submit(s.seqnum, proto::EPIPE, 0, 0, &[], None)
                    }
                };
                let _ = tx.send(reply);
            }
            Incoming::Submit(s) => match (ep_slot(s.ep), s.iso_packets) {
                (Some(slot), Some(n)) if (slot == 0) == (s.direction == proto::DIR_OUT) => {
                    let (lock, cv) = &*state;
                    let mut st = lock.lock().unwrap();
                    let now = Instant::now();
                    // Back-to-back on the endpoint's timeline; restart after a gap.
                    let start = match st.next_free[slot] {
                        Some(t) if t > now => t,
                        _ => now,
                    };
                    st.next_free[slot] = Some(start + interval * n as u32);
                    let queued: u64 = st.queues[slot].iter().map(|p| (p.descs.len() - p.next) as u64).sum::<u64>() + n as u64;
                    stats.queued_max[slot].fetch_max(queued, Ordering::Relaxed);
                    stats.urb_packets[slot].store(n as u64, Ordering::Relaxed);
                    let mut descs = s.iso.clone();
                    let mut delivered = false;
                    if slot == 0 && READ_AHEAD.load(Ordering::Relaxed) {
                        let mut samples = Vec::with_capacity(s.data.len() / 3);
                        for d in &mut descs {
                            let (o, l) = (d.offset as usize, d.length as usize);
                            if let Some(bytes) = s.data.get(o..o + l) {
                                spec.model.decode(spec.format, bytes, &mut samples);
                            }
                            d.actual_length = d.length;
                        }
                        io.lock().unwrap().played(&samples);
                        delivered = true;
                    }
                    st.queues[slot].push_back(PendingIso { submit: s, start, interval, next: 0, delivered, descs, pcm: Vec::new() });
                    cv.notify_one();
                }
                // Anything else (bulk/interrupt, wrong direction): stall.
                _ => {
                    let _ = tx.send(proto::ret_submit(s.seqnum, proto::EPIPE, 0, 0, &[], None));
                }
            },
            Incoming::Unlink { seqnum, unlink_seqnum } => {
                stats.unlinks.fetch_add(1, Ordering::Relaxed);
                let (lock, _) = &*state;
                let mut st = lock.lock().unwrap();
                let mut found = false;
                for q in st.queues.iter_mut() {
                    if let Some(pos) = q.iter().position(|p| p.submit.seqnum == unlink_seqnum) {
                        q.remove(pos);
                        found = true;
                    }
                }
                // Removed before completion: -ECONNRESET and no RET_SUBMIT.
                // Already completed: status 0.
                let _ = tx.send(proto::ret_unlink(seqnum, if found { proto::ECONNRESET } else { 0 }));
            }
        }
    };

    {
        let (lock, cv) = &*state;
        lock.lock().unwrap().closed = true;
        cv.notify_all();
    }
    let _ = pacer.join();
    drop(tx);
    let _ = writer.join();
    result
}

fn pacer_loop(
    state: Arc<(Mutex<DevState>, Condvar)>,
    tx: Sender<Vec<u8>>,
    io: Arc<Mutex<Box<dyn CableIo>>>,
    stats: Arc<CableStats>,
    model: Model,
    format: Format,
) {
    let _prio = ProAudioThread::register();
    let (lock, cv) = &*state;
    let ch = format.channels as usize;
    let max_frames = model.max_frames(format);
    let mut samples: Vec<f32> = Vec::with_capacity(max_frames * ch);
    let mut frame_buf = vec![0.0f32; max_frames * ch];
    // Recording frames per packet: rate × interval, which isn't a whole
    // number for 44.1 kHz family rates (44.1 per 1 ms, 5.5125 per 125 µs).
    // Accumulated in frame-microseconds so the average is exact.
    let packet_us = model.packet_us(format) as u64;
    let mut owed: u64 = 0;
    loop {
        let mut st = lock.lock().unwrap();
        // Wait until the earliest endpoint head has a packet due.
        let slot = loop {
            if st.closed {
                return;
            }
            let earliest = st.queues.iter().enumerate().filter_map(|(i, q)| q.front().map(|p| (i, p.due()))).min_by_key(|x| x.1);
            match earliest {
                None => st = cv.wait(st).unwrap(),
                Some((slot, due)) => {
                    let now = Instant::now();
                    if due <= now {
                        let late = now.duration_since(due).as_micros() as u64;
                        stats.late_ms_max.fetch_max(late / 1000, Ordering::Relaxed);
                        break slot;
                    }
                    st = cv.wait_timeout(st, due - now).unwrap().0;
                }
            }
        };
        let p = st.queues[slot].front_mut().expect("head exists");
        let k = p.next;
        if slot == 0 && p.delivered {
            stats.out_packets.fetch_add(1, Ordering::Relaxed);
        } else if slot == 0 {
            // Playback packet k: decode and hand to the owner.
            let d = &mut p.descs[k];
            samples.clear();
            let (o, l) = (d.offset as usize, d.length as usize);
            if let Some(bytes) = p.submit.data.get(o..o + l) {
                model.decode(format, bytes, &mut samples);
            }
            d.actual_length = d.length;
            d.status = 0;
            io.lock().unwrap().played(&samples);
            stats.out_packets.fetch_add(1, Ordering::Relaxed);
        } else {
            // Recording packet k: fill from the owner.
            let d = &mut p.descs[k];
            let room = (d.length as usize / model.frame_bytes(format)).min(max_frames);
            owed += format.rate as u64 * packet_us;
            let nominal = ((owed / 1_000_000) as usize).min(room);
            // Keep only the fraction (a packet smaller than asked drops the rest).
            owed = (owed - nominal as u64 * 1_000_000).min(999_999);
            let n = io.lock().unwrap().capture(&mut frame_buf[..room * ch], nominal).min(room);
            model.encode(&frame_buf[..n * ch], &mut p.pcm);
            d.actual_length = (n * model.frame_bytes(format)) as u32;
            d.status = 0;
            stats.in_packets.fetch_add(1, Ordering::Relaxed);
        }
        p.next += 1;
        if p.next >= p.descs.len() {
            let p = st.queues[slot].pop_front().expect("head exists");
            drop(st);
            let reply = if slot == 0 {
                stats.out_urbs.fetch_add(1, Ordering::Relaxed);
                let total: u32 = p.descs.iter().map(|d| d.actual_length).sum();
                proto::ret_submit(p.submit.seqnum, 0, total, p.submit.start_frame, &[], Some(&p.descs))
            } else {
                stats.in_urbs.fetch_add(1, Ordering::Relaxed);
                proto::ret_submit(p.submit.seqnum, 0, p.pcm.len() as u32, p.submit.start_frame, &p.pcm, Some(&p.descs))
            };
            let _ = tx.send(reply);
        }
    }
}

/// A cable whose recording side plays back what was played into it, after a
/// small cushion. Used by the proof of concept to test transport, latency and
/// bit-exactness without touching any real audio device.
pub struct Loopback {
    ring: VecDeque<f32>,
    ch: usize,
    /// Backlog (frames over the cushion) dropped at once: 20 ms.
    backlog: usize,
    /// Cushion in frames before audio is returned, on top of the largest
    /// chunk the playback side delivers at once.
    base: usize,
    burst: usize,
    primed: bool,
    pub underruns: u64,
}

impl Loopback {
    /// A stereo loopback holding `target_frames` of cushion.
    pub fn new(target_frames: usize) -> Self {
        Self::for_format(target_frames, Format::STEREO_48K)
    }
    pub fn for_format(target_frames: usize, f: Format) -> Self {
        let channels = f.channels as usize;
        Self { ring: VecDeque::with_capacity(48_000 * channels), ch: channels, backlog: f.rate as usize / 50, base: target_frames, burst: 0, primed: false, underruns: 0 }
    }
    fn target(&self) -> usize {
        self.base + self.burst
    }
    pub fn fill_frames(&self) -> usize {
        self.ring.len() / self.ch
    }
}

impl CableIo for Loopback {
    fn played(&mut self, samples: &[f32]) {
        self.burst = self.burst.max(samples.len() / self.ch);
        self.ring.extend(samples.iter().copied());
        // Cap at 100 ms so a stalled reader can't grow without bound.
        let cap = self.backlog * 5 * self.ch;
        while self.ring.len() > cap {
            self.ring.pop_front();
        }
    }

    fn capture(&mut self, out: &mut [f32], nominal: usize) -> usize {
        let ch = self.ch;
        // A large backlog (e.g. Windows played silence into the cable before
        // anyone recorded) would otherwise be drained one frame per packet.
        // Jump straight back to the cushion instead.
        if self.fill_frames() > self.target() + self.backlog {
            let drop = (self.fill_frames() - self.target()) * ch;
            self.ring.drain(..drop);
        }
        let fill = self.fill_frames();
        let room = out.len() / ch;
        if !self.primed {
            if fill < self.target() {
                let n = nominal.min(room);
                out[..n * ch].fill(0.0);
                return n;
            }
            self.primed = true;
        }
        // Asynchronous IN: send one frame more/less to hold the cushion.
        let n = if fill > self.target() + nominal / 2 {
            nominal + 1
        } else if fill + nominal / 2 < self.target() {
            nominal.saturating_sub(1)
        } else {
            nominal
        }
        .min(room);
        for i in 0..n * ch {
            out[i] = match self.ring.pop_front() {
                Some(v) => v,
                None => {
                    if i == 0 {
                        self.underruns += 1;
                        self.primed = false;
                    }
                    0.0
                }
            };
        }
        n
    }

    fn streaming(&mut self, playback: bool, _record: bool) {
        if !playback {
            self.ring.clear();
            self.primed = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::*;

    fn op(code: u16) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&VERSION.to_be_bytes());
        b.extend_from_slice(&code.to_be_bytes());
        b.extend_from_slice(&0u32.to_be_bytes());
        b
    }

    fn submit(seq: u32, dir: u32, ep: u32, setup: [u8; 8], len: u32, iso: &[(u32, u32)], data: &[u8]) -> Vec<u8> {
        let mut m = Vec::new();
        for v in [CMD_SUBMIT, seq, 0x0001_0001, dir, ep, 0, len] {
            m.extend_from_slice(&v.to_be_bytes());
        }
        m.extend_from_slice(&0i32.to_be_bytes());
        let npk = if iso.is_empty() { u32::MAX } else { iso.len() as u32 };
        m.extend_from_slice(&npk.to_be_bytes());
        m.extend_from_slice(&1i32.to_be_bytes());
        m.extend_from_slice(&setup);
        m.extend_from_slice(data);
        for &(o, l) in iso {
            for v in [o, l, 0, 0] {
                m.extend_from_slice(&v.to_be_bytes());
            }
        }
        m
    }

    struct Ret {
        seq: u32,
        status: i32,
        data: Vec<u8>,
        iso: Vec<IsoDesc>,
    }

    fn read_ret_in(s: &mut TcpStream) -> Ret {
        let mut h = [0u8; 48];
        s.read_exact(&mut h).unwrap();
        let g = |i: usize| u32::from_be_bytes(h[i..i + 4].try_into().unwrap());
        assert_eq!(g(0), RET_SUBMIT);
        let actual = g(24) as usize;
        let npk = g(32);
        let mut data = vec![0u8; actual];
        s.read_exact(&mut data).unwrap();
        let mut iso = Vec::new();
        if npk != u32::MAX {
            for _ in 0..npk {
                let mut d = [0u8; 16];
                s.read_exact(&mut d).unwrap();
                let f = |i: usize| u32::from_be_bytes(d[i..i + 4].try_into().unwrap());
                iso.push(IsoDesc { offset: f(0), length: f(4), actual_length: f(8), status: f(12) as i32 });
            }
        }
        Ret { seq: g(4), status: g(20) as i32, data, iso }
    }

    fn read_ret_out_iso(s: &mut TcpStream) -> Ret {
        let mut h = [0u8; 48];
        s.read_exact(&mut h).unwrap();
        let g = |i: usize| u32::from_be_bytes(h[i..i + 4].try_into().unwrap());
        let npk = g(32);
        let mut iso = Vec::new();
        for _ in 0..npk {
            let mut d = [0u8; 16];
            s.read_exact(&mut d).unwrap();
            let f = |i: usize| u32::from_be_bytes(d[i..i + 4].try_into().unwrap());
            iso.push(IsoDesc { offset: f(0), length: f(4), actual_length: f(8), status: f(12) as i32 });
        }
        Ret { seq: g(4), status: g(20) as i32, data: vec![], iso }
    }

    fn start_server() -> SocketAddr {
        let srv = Server::bind(
            "127.0.0.1:0".parse().unwrap(),
            vec![(CableSpec { name: "Tidepool Virtual Cable 1".into(), serial: "TP0001".into(), model: Model::Uac1, format: Format::STEREO_48K, number: 1 }, Box::new(Loopback::new(96)))],
        )
        .unwrap();
        let addr = srv.local_addr().unwrap();
        std::thread::spawn(move || srv.run());
        addr
    }

    #[test]
    fn refuses_non_loopback_bind() {
        let r = Server::bind("0.0.0.0:0".parse().unwrap(), vec![]);
        assert!(r.is_err());
    }

    #[test]
    fn devlist_and_import() {
        let addr = start_server();
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(&op(OP_REQ_DEVLIST)).unwrap();
        let mut h = [0u8; 12];
        s.read_exact(&mut h).unwrap();
        assert_eq!(u16::from_be_bytes([h[2], h[3]]), OP_REP_DEVLIST);
        assert_eq!(u32::from_be_bytes(h[8..12].try_into().unwrap()), 1);
        let mut dev = vec![0u8; 312 + 12];
        s.read_exact(&mut dev).unwrap();
        assert_eq!(&dev[256..259], b"1-1");

        let mut s = TcpStream::connect(addr).unwrap();
        let mut req = op(OP_REQ_IMPORT);
        let mut busid = [0u8; 32];
        busid[..3].copy_from_slice(b"1-1");
        req.extend_from_slice(&busid);
        s.write_all(&req).unwrap();
        let mut rep = vec![0u8; 8 + 312];
        s.read_exact(&mut rep).unwrap();
        assert_eq!(u32::from_be_bytes(rep[4..8].try_into().unwrap()), 0, "import status");

        // GET_DESCRIPTOR(device) on ep0.
        s.write_all(&submit(1, DIR_IN, 0, [0x80, 6, 0, 1, 0, 0, 18, 0], 18, &[], &[])).unwrap();
        let r = read_ret_in(&mut s);
        assert_eq!((r.seq, r.status, r.data.len()), (1, 0, 18));
        assert_eq!(&r.data[8..10], &uac1::VID.to_le_bytes());

        // Unknown request stalls.
        s.write_all(&submit(2, DIR_IN, 0, [0xC0, 0x55, 0, 0, 0, 0, 4, 0], 4, &[], &[])).unwrap();
        let r = read_ret_in(&mut s);
        assert_eq!((r.seq, r.status), (2, EPIPE));
    }

    #[test]
    fn iso_loopback_is_paced_and_bit_exact() {
        let addr = start_server();
        let mut s = TcpStream::connect(addr).unwrap();
        let mut req = op(OP_REQ_IMPORT);
        let mut busid = [0u8; 32];
        busid[..3].copy_from_slice(b"1-1");
        req.extend_from_slice(&busid);
        s.write_all(&req).unwrap();
        let mut rep = vec![0u8; 8 + 312];
        s.read_exact(&mut rep).unwrap();
        // Configure and start both streaming interfaces.
        s.write_all(&submit(1, DIR_OUT, 0, [0x00, 9, 1, 0, 0, 0, 0, 0], 0, &[], &[])).unwrap();
        let _ = read_ret_in(&mut s);
        for (seq, iface) in [(2u32, 1u8), (3, 2)] {
            s.write_all(&submit(seq, DIR_OUT, 0, [0x01, 11, 1, 0, iface, 0, 0, 0], 0, &[], &[])).unwrap();
            let r = read_ret_in(&mut s);
            assert_eq!(r.status, 0);
        }

        // 10 packets (10 ms) of a distinctive ramp into the playback side.
        let frames: Vec<f32> = (0..480 * 2).map(|i| ((i as i32 % 2000) - 1000) as f32 / 8_388_608.0).collect();
        let mut pcm = Vec::new();
        uac1::encode_s24(&frames, &mut pcm);
        let iso_out: Vec<(u32, u32)> = (0..10).map(|i| (i * 288, 288)).collect();
        let t0 = Instant::now();
        s.write_all(&submit(10, DIR_OUT, uac1::EP_PLAYBACK, [0; 8], pcm.len() as u32, &iso_out, &pcm)).unwrap();
        let r = read_ret_out_iso(&mut s);
        let took = t0.elapsed();
        assert_eq!((r.seq, r.status), (10, 0));
        assert!(r.iso.iter().all(|d| d.actual_length == 288));
        assert!(took >= Duration::from_millis(9), "OUT URB must take ~10 ms of bus time, took {took:?}");

        // Read back through the recording side: 20 packets.
        let iso_in: Vec<(u32, u32)> = (0..20).map(|i| (i * uac1::MAX_PACKET as u32, uac1::MAX_PACKET as u32)).collect();
        s.write_all(&submit(11, DIR_IN, uac1::EP_RECORD, [0; 8], 20 * uac1::MAX_PACKET as u32, &iso_in, &[])).unwrap();
        let r = read_ret_in(&mut s);
        assert_eq!(r.seq, 11);
        let total: u32 = r.iso.iter().map(|d| d.actual_length).sum();
        assert_eq!(total as usize, r.data.len(), "IN data is packed");
        let mut back = Vec::new();
        uac1::decode_s24(&r.data, &mut back);
        // The ramp must appear intact, in order, somewhere in what came back.
        let first = frames[0];
        let start = back.iter().position(|&x| x == first).expect("played audio came back");
        let n = (back.len() - start).min(frames.len());
        assert!(n > 400, "enough audio returned ({n} samples)");
        assert_eq!(&back[start..start + n], &frames[..n], "loopback must be bit-exact");
    }

    #[test]
    fn unlink_cancels_queued_urb() {
        let addr = start_server();
        let mut s = TcpStream::connect(addr).unwrap();
        let mut req = op(OP_REQ_IMPORT);
        let mut busid = [0u8; 32];
        busid[..3].copy_from_slice(b"1-1");
        req.extend_from_slice(&busid);
        s.write_all(&req).unwrap();
        let mut rep = vec![0u8; 8 + 312];
        s.read_exact(&mut rep).unwrap();
        // A long URB (50 ms) then unlink it immediately.
        let iso: Vec<(u32, u32)> = (0..50).map(|i| (i * uac1::MAX_PACKET as u32, uac1::MAX_PACKET as u32)).collect();
        s.write_all(&submit(20, DIR_IN, uac1::EP_RECORD, [0; 8], 50 * uac1::MAX_PACKET as u32, &iso, &[])).unwrap();
        let mut u = Vec::new();
        for v in [CMD_UNLINK, 21, 0x0001_0001, DIR_IN, uac1::EP_RECORD, 20] {
            u.extend_from_slice(&v.to_be_bytes());
        }
        u.extend_from_slice(&[0u8; 24]);
        s.write_all(&u).unwrap();
        let mut h = [0u8; 48];
        s.read_exact(&mut h).unwrap();
        let g = |i: usize| u32::from_be_bytes(h[i..i + 4].try_into().unwrap());
        assert_eq!(g(0), RET_UNLINK);
        assert_eq!(g(4), 21);
        assert_eq!(g(20) as i32, ECONNRESET);
    }

    /// Serve one cable of `model`/`format`, import it, configure the device
    /// and start both streaming interfaces.
    fn start_cable(model: Model, format: Format, cushion: usize) -> TcpStream {
        let spec = CableSpec { name: "Test".into(), serial: "TPTEST".into(), model, format, number: 1 };
        let srv = Server::bind("127.0.0.1:0".parse().unwrap(), vec![(spec, Box::new(Loopback::for_format(cushion, format)))]).unwrap();
        let addr = srv.local_addr().unwrap();
        std::thread::spawn(move || srv.run());
        let mut s = TcpStream::connect(addr).unwrap();
        let mut req = op(OP_REQ_IMPORT);
        let mut busid = [0u8; 32];
        busid[..3].copy_from_slice(b"1-1");
        req.extend_from_slice(&busid);
        s.write_all(&req).unwrap();
        let mut rep = vec![0u8; 8 + 312];
        s.read_exact(&mut rep).unwrap();
        s.write_all(&submit(1, DIR_OUT, 0, [0x00, 9, 1, 0, 0, 0, 0, 0], 0, &[], &[])).unwrap();
        let _ = read_ret_in(&mut s);
        for (seq, iface) in [(2u32, 1u8), (3, 2)] {
            s.write_all(&submit(seq, DIR_OUT, 0, [0x01, 11, 1, 0, iface, 0, 0, 0], 0, &[], &[])).unwrap();
            assert_eq!(read_ret_in(&mut s).status, 0);
        }
        s
    }

    #[test]
    fn uac2_7_1_at_96k_uses_microframes_and_is_bit_exact() {
        let f = Format { rate: 96_000, channels: 8 };
        let (m, fb) = (Model::Uac2, Model::Uac2.frame_bytes(f));
        assert_eq!(m.packet_us(f), 125);
        let mut s = start_cable(m, f, 48);
        // 80 packets = 10 ms of 12-frame, 8-channel packets into the cable.
        let frames: Vec<f32> = (0..960 * 8).map(|i| ((i as i32 % 3000) - 1500) as f32 / 8_388_608.0).collect();
        let mut pcm = Vec::new();
        m.encode(&frames, &mut pcm);
        let per = (12 * fb) as u32;
        let iso_out: Vec<(u32, u32)> = (0..80).map(|i| (i * per, per)).collect();
        let t0 = Instant::now();
        s.write_all(&submit(10, DIR_OUT, uac1::EP_PLAYBACK, [0; 8], pcm.len() as u32, &iso_out, &pcm)).unwrap();
        let r = read_ret_out_iso(&mut s);
        let took = t0.elapsed();
        assert_eq!((r.seq, r.status), (10, 0));
        assert!(took >= Duration::from_millis(9), "80 microframes take ~10 ms of bus time, took {took:?}");
        // Read back 160 packets (20 ms): 12 frames each at 96 kHz.
        let mp = m.max_packet(f) as u32;
        let iso_in: Vec<(u32, u32)> = (0..160).map(|i| (i * mp, mp)).collect();
        s.write_all(&submit(11, DIR_IN, uac1::EP_RECORD, [0; 8], 160 * mp, &iso_in, &[])).unwrap();
        let r = read_ret_in(&mut s);
        let sizes: Vec<u32> = r.iso.iter().map(|d| d.actual_length / fb as u32).collect();
        assert!(sizes.iter().all(|&n| (11..=13).contains(&n)), "frames per microframe {sizes:?}");
        let mut back = Vec::new();
        m.decode(f, &r.data, &mut back);
        let start = back.iter().position(|&x| x == frames[0]).expect("played audio came back");
        assert_eq!(start % 8, 0, "channels stay aligned");
        let n = (back.len() - start).min(frames.len());
        assert!(n > 4000, "enough audio returned ({n} samples)");
        assert_eq!(&back[start..start + n], &frames[..n], "8-channel loopback must be bit-exact");
    }

    #[test]
    fn fractional_rate_sends_the_exact_average() {
        // 44.1 kHz at 1 ms packets: 44 or 45 frames, exactly 4410 per 100 ms.
        let f = Format { rate: 44_100, channels: 2 };
        let m = Model::Uac2;
        assert_eq!(m.packet_us(f), 1000);
        let mut s = start_cable(m, f, 10_000); // never primes: sends nominal silence
        let mp = m.max_packet(f) as u32;
        let iso_in: Vec<(u32, u32)> = (0..100).map(|i| (i * mp, mp)).collect();
        s.write_all(&submit(11, DIR_IN, uac1::EP_RECORD, [0; 8], 100 * mp, &iso_in, &[])).unwrap();
        let r = read_ret_in(&mut s);
        let frames: Vec<u32> = r.iso.iter().map(|d| d.actual_length / m.frame_bytes(f) as u32).collect();
        assert_eq!(frames.iter().sum::<u32>(), 4410);
        assert!(frames.iter().all(|&n| n == 44 || n == 45), "{frames:?}");
    }
}
