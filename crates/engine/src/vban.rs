//! VBAN, engine side: one receiver thread per UDP port the incoming streams
//! use, and one sender thread for every outgoing stream. Neither touches the
//! audio thread: received audio goes into a strip's clock bridge (drift
//! corrected like any other input); a bus pushes its output into a ring the
//! sender drains into packets.
//!
//! Receivers only accept packets from the sender address each stream names
//! (all checked to be on the local network); a port whose streams all come
//! from this PC is bound to the loopback address only.
//!
//! A receiver outlives engine rebuilds: it takes the new build's routes
//! instead of letting its port go (the old socket can still hold the port
//! for a moment, and a new bind would then fail).

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tidepool_proto::vban::{decode, encode, frames_per_packet, parse, VbanFormat};

use crate::bridge::BridgeProducer;

/// Counters a stream's status is made from.
#[derive(Default)]
pub struct NetStats {
    pub packets: AtomicU64,
    /// Packets missing (gaps in the sender's frame counter).
    pub lost: AtomicU64,
    /// When the last packet came or went (ms since the stream started).
    pub last_ms: AtomicI64,
    /// A sender at another sample rate than the engine's (its rate), or 0.
    pub wrong_rate: AtomicU32,
    pub started: Option<Instant>,
}

impl NetStats {
    pub fn new() -> Arc<NetStats> {
        Arc::new(NetStats { started: Some(Instant::now()), last_ms: AtomicI64::new(-1), ..Default::default() })
    }

    fn mark(&self) {
        let ms = self.started.map_or(0, |s| s.elapsed().as_millis() as i64);
        self.last_ms.store(ms, Ordering::Relaxed);
        self.packets.fetch_add(1, Ordering::Relaxed);
    }

    /// Milliseconds since the last packet (None: never).
    pub fn idle_ms(&self) -> Option<i64> {
        let last = self.last_ms.load(Ordering::Relaxed);
        (last >= 0).then(|| self.started.map_or(0, |s| s.elapsed().as_millis() as i64) - last)
    }
}

/// A stopper for a network thread.
pub struct NetThread {
    pub stop: Arc<AtomicBool>,
    pub thread: JoinHandle<()>,
}

/// An incoming stream's destination.
pub struct InRoute {
    pub from: Ipv4Addr,
    pub name: String,
    pub prod: BridgeProducer,
    pub stats: Arc<NetStats>,
    pub last_counter: Option<u32>,
}

/// A port's receiver thread.
pub struct Receiver {
    /// The address it listens on (see [`bind_addr`]).
    pub bind: Ipv4Addr,
    pub net: NetThread,
    routes: mpsc::Sender<Vec<InRoute>>,
}

impl Receiver {
    /// Deliver this port's packets to `routes` from now on (the routes
    /// back if the thread has ended).
    pub fn reroute(&self, routes: Vec<InRoute>) -> Result<(), Vec<InRoute>> {
        self.routes.send(routes).map_err(|e| e.0)
    }
}

/// The address a port with these streams listens on: the loopback address
/// when they all come from this PC.
pub fn bind_addr(routes: &[InRoute]) -> Ipv4Addr {
    if routes.iter().all(|r| r.from.is_loopback()) { Ipv4Addr::LOCALHOST } else { Ipv4Addr::UNSPECIFIED }
}

/// Listen on `port` for the routes' streams (`rate`: the engine's).
pub fn spawn_receiver(port: u16, mut routes: Vec<InRoute>, rate: u32) -> std::io::Result<Receiver> {
    let bind = bind_addr(&routes);
    let sock = UdpSocket::bind((bind, port))?;
    sock.set_read_timeout(Some(Duration::from_millis(200)))?;
    let stop = Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
    let (routes_tx, routes_rx) = mpsc::channel::<Vec<InRoute>>();
    let thread = std::thread::Builder::new().name(format!("tp-vban-in-{port}")).spawn(move || {
        let mut buf = [0u8; 2048];
        let mut stereo = vec![0.0f32; 2 * 256];
        while !s2.load(Ordering::Relaxed) {
            let got = sock.recv_from(&mut buf);
            // A rebuild's routes (the latest), before this packet goes anywhere.
            while let Ok(r) = routes_rx.try_recv() {
                routes = r;
            }
            let Ok((n, SocketAddr::V4(src))) = got else { continue };
            let Some((h, body)) = parse(&buf[..n]) else { continue };
            for r in routes.iter_mut().filter(|r| r.from == *src.ip() && r.name.eq_ignore_ascii_case(&h.name)) {
                if h.rate != rate {
                    r.stats.wrong_rate.store(h.rate, Ordering::Relaxed);
                    continue;
                }
                r.stats.wrong_rate.store(0, Ordering::Relaxed);
                if let Some(last) = r.last_counter {
                    let gap = h.counter.wrapping_sub(last).wrapping_sub(1);
                    if gap > 0 && gap < 1000 {
                        r.stats.lost.fetch_add(gap as u64, Ordering::Relaxed);
                    }
                }
                r.last_counter = Some(h.counter);
                let out = &mut stereo[..2 * h.frames];
                decode(&h, body, out);
                r.prod.push(out);
                r.stats.mark();
            }
        }
    })?;
    Ok(Receiver { bind, net: NetThread { stop, thread }, routes: routes_tx })
}

/// An outgoing stream's source and destination.
pub struct OutRoute {
    pub to: SocketAddrV4,
    pub name: String,
    pub format: VbanFormat,
    pub ring: rtrb::Consumer<f32>,
    pub stats: Arc<NetStats>,
}

/// Send every route's audio as packets whenever a packet's worth is there.
pub fn spawn_sender(mut routes: Vec<OutRoute>, rate: u32) -> std::io::Result<NetThread> {
    let local_only = routes.iter().all(|r| r.to.ip().is_loopback());
    let sock = UdpSocket::bind((if local_only { Ipv4Addr::LOCALHOST } else { Ipv4Addr::UNSPECIFIED }, 0))?;
    let stop = Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
    let thread = std::thread::Builder::new().name("tp-vban-out".into()).spawn(move || {
        let mut packet = Vec::with_capacity(1500);
        let mut chunk = vec![0.0f32; 2 * 256];
        let mut counters = vec![0u32; routes.len()];
        while !s2.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(1));
            for (r, counter) in routes.iter_mut().zip(counters.iter_mut()) {
                let fpp = frames_per_packet(2, r.format);
                while r.ring.slots() >= 2 * fpp {
                    let Ok(c) = r.ring.read_chunk(2 * fpp) else { break };
                    let (a, b) = c.as_slices();
                    chunk[..a.len()].copy_from_slice(a);
                    chunk[a.len()..a.len() + b.len()].copy_from_slice(b);
                    c.commit_all();
                    if encode(&chunk[..2 * fpp], rate, r.format, &r.name, *counter, &mut packet) && sock.send_to(&packet, r.to).is_ok() {
                        *counter = counter.wrapping_add(1);
                        r.stats.mark();
                    }
                }
            }
        }
    })?;
    Ok(NetThread { stop, thread })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::bridge;

    /// A sender and a receiver on the loopback address (nothing leaves
    /// this PC): what's pushed comes out of the strip's bridge.
    #[test]
    fn loopback_stream_carries_audio() {
        let port = 40_000 + (std::process::id() % 20_000) as u16;
        let rate = 48_000;
        let (prod, mut cons) = bridge(rate, rate as usize, 480, crate::win::now_ns);
        let in_stats = NetStats::new();
        let rx = spawn_receiver(port, vec![InRoute { from: Ipv4Addr::LOCALHOST, name: "Test".into(), prod, stats: in_stats.clone(), last_counter: None }], rate).unwrap();
        let (mut ring, ring_rx) = rtrb::RingBuffer::new(rate as usize);
        let out_stats = NetStats::new();
        let tx = spawn_sender(vec![OutRoute { to: SocketAddrV4::new(Ipv4Addr::LOCALHOST, port), name: "Test".into(), format: VbanFormat::Float32, ring: ring_rx, stats: out_stats.clone() }], rate).unwrap();
        // 0.2 s of a constant level.
        for _ in 0..2 * 9600 {
            let _ = ring.push(0.25);
        }
        let end = Instant::now() + Duration::from_secs(3);
        while in_stats.packets.load(Ordering::Relaxed) < 50 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(out_stats.packets.load(Ordering::Relaxed) >= 50, "sent");
        assert!(in_stats.packets.load(Ordering::Relaxed) >= 50, "received");
        assert_eq!(in_stats.lost.load(Ordering::Relaxed), 0);
        assert!(in_stats.idle_ms().is_some());
        let mut out = vec![0.0f32; 2 * 960];
        cons.pull(&mut out);
        assert!(out.iter().any(|&x| (x - 0.25).abs() < 1e-6), "the level came through");

        // A rebuild: the receiver keeps its socket and hands the stream to
        // the new strip's bridge; the old one gets nothing more.
        let end = Instant::now() + Duration::from_secs(3);
        while (ring.slots() < rate as usize || in_stats.packets.load(Ordering::Relaxed) < out_stats.packets.load(Ordering::Relaxed)) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        let old_packets = in_stats.packets.load(Ordering::Relaxed);
        let (prod2, mut cons2) = bridge(rate, rate as usize, 480, crate::win::now_ns);
        let in_stats2 = NetStats::new();
        assert!(rx.reroute(vec![InRoute { from: Ipv4Addr::LOCALHOST, name: "Test".into(), prod: prod2, stats: in_stats2.clone(), last_counter: None }]).is_ok());
        for _ in 0..2 * 9600 {
            let _ = ring.push(0.5);
        }
        let end = Instant::now() + Duration::from_secs(3);
        while in_stats2.packets.load(Ordering::Relaxed) < 50 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(in_stats2.packets.load(Ordering::Relaxed) >= 50, "received after the rebuild");
        assert_eq!(in_stats.packets.load(Ordering::Relaxed), old_packets, "the old route got nothing more");
        cons2.pull(&mut out);
        assert!(out.iter().any(|&x| (x - 0.5).abs() < 1e-6), "the new level came through");

        for t in [rx.net, tx] {
            t.stop.store(true, Ordering::Relaxed);
            let _ = t.thread.join();
        }
        // A stream that has had no packet yet: never, not "0 ms ago".
        assert_eq!(NetStats::new().idle_ms(), None);
    }
}
