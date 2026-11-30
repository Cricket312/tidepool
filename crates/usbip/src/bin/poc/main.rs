//! USB/IP virtual-cable proof of concept.
//!
//! Exports N loopback cables on 127.0.0.1 (audio played into cable N comes
//! back out of cable N's recording side). With usbip-win2 installed, attach
//! one with:   usbip attach -r 127.0.0.1 -b 1-1
//! Then Windows shows "Speakers" and "Microphone" endpoints for
//! "Tidepool Virtual Cable 1", and the round trip can be measured silently
//! with tidepool-engine --measure-latency.
//!
//! Usage: tidepool-usbip-poc [--port 3240] [--cables 2] [--cushion-ms 2]
//!        [--uac2 [--rate 48000] [--channels 2]]

use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use tidepool_usbip::model::{Format, Model};
use tidepool_usbip::server::{CableIo, CableSpec, Loopback, Server};

mod selftest;

fn arg<T: std::str::FromStr>(name: &str, default: T) -> T {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == name).and_then(|i| a.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn main() {
    // 1 ms timer resolution for this process only (Windows 10 2004+ scopes
    // timeBeginPeriod per process), so the pacer's 1 ms deadlines are met.
    #[cfg(windows)]
    unsafe {
        windows::Win32::Media::timeBeginPeriod(1);
    }
    let port: u16 = arg("--port", 3240);
    let cables: usize = arg("--cables", 2);
    let cushion_ms: usize = arg("--cushion-ms", 2);
    let model = if std::env::args().any(|a| a == "--uac2") { Model::Uac2 } else { Model::Uac1 };
    let format = Format { rate: arg("--rate", 48_000), channels: arg("--channels", 2) };
    if !model.supports(format) {
        eprintln!("{model:?} can't carry {format:?} (UAC1: 48 kHz stereo only; UAC2: 2/4/6/8 channels, 44.1-192 kHz)");
        std::process::exit(2);
    }
    if std::env::args().any(|a| a == "--log-stalls") {
        tidepool_usbip::server::LOG_STALLS.store(true, Ordering::Relaxed);
    }
    if std::env::args().any(|a| a == "--read-ahead") {
        tidepool_usbip::server::READ_AHEAD.store(true, Ordering::Relaxed);
    }
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let list = (0..cables)
        .map(|i| {
            (
                CableSpec { name: format!("Tidepool Virtual Cable {}", i + 1), serial: format!("TPVC{:04}", i + 1), model, format, number: i as u32 + 1 },
                Box::new(Loopback::for_format(cushion_ms * format.rate as usize / 1000, format)) as Box<dyn CableIo>,
            )
        })
        .collect();
    let server = match Server::bind(addr, list) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("can't listen on {addr}: {e}");
            std::process::exit(1);
        }
    };
    let stats = server.stats();
    println!("USB/IP server on {addr} exporting {cables} {model:?} loopback cable(s): busids 1-1..1-{cables}");
    println!("attach with:  usbip attach -r 127.0.0.1 -b 1-1");
    std::thread::spawn(move || server.run());

    let self_test: f64 = arg("--self-test", 0.0);
    if self_test > 0.0 {
        let per_urb: u32 = arg("--packets-per-urb", 1);
        let in_flight: u32 = arg("--urbs-in-flight", 2);
        println!("self-test: {self_test} s, {per_urb} packet(s) per URB, {in_flight} URB(s) in flight per direction");
        match selftest::run(addr, self_test, per_urb, in_flight) {
            Ok(r) => {
                let mut l = r.latency_ms.clone();
                l.sort_by(|a, b| a.partial_cmp(b).unwrap());
                let pct = |p: f64| l.get(((l.len() as f64 - 1.0) * p).max(0.0) as usize).copied().unwrap_or(f64::NAN);
                println!("  ran {:.1} s", r.seconds);
                println!("  throughput: out {:.1} packets/s, in {:.1} packets/s (ideal 1000)", r.out_packets_per_s, r.in_packets_per_s);
                println!(
                    "  transport latency (OUT submit -> IN receive): median {:.2} ms, p99 {:.2} ms, max {:.2} ms ({} samples)",
                    pct(0.5),
                    pct(0.99),
                    pct(1.0),
                    l.len()
                );
                println!("  bit-exactness: {} mismatches in {} frames compared", r.mismatches, r.compared);
                println!("  server lateness (worst): {} ms", stats[0].late_ms_max.load(Ordering::Relaxed));
            }
            Err(e) => println!("  self-test failed: {e}"),
        }
        return;
    }

    let start = Instant::now();
    let mut last: Vec<(u64, u64)> = vec![(0, 0); cables];
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let mut line = format!("{:>6.0}s", start.elapsed().as_secs_f32());
        for (i, s) in stats.iter().enumerate() {
            let (o, n) = (s.out_packets.load(Ordering::Relaxed), s.in_packets.load(Ordering::Relaxed));
            let (po, pn) = last[i];
            last[i] = (o, n);
            line += &format!(
                " | cable {}: {} out {:>4}/s in {:>4}/s unlinks {} late-max {} ms | urb pk out {} in {} | queued max out {} in {} ms",
                i + 1,
                if s.attached.load(Ordering::Relaxed) { "attached" } else { "idle    " },
                (o - po) / 2,
                (n - pn) / 2,
                s.unlinks.load(Ordering::Relaxed),
                s.late_ms_max.swap(0, Ordering::Relaxed),
                s.urb_packets[0].load(Ordering::Relaxed),
                s.urb_packets[1].load(Ordering::Relaxed),
                s.queued_max[0].swap(0, Ordering::Relaxed),
                s.queued_max[1].swap(0, Ordering::Relaxed)
            );
        }
        println!("{line}");
    }
}
