//! Command-line client modes for testing and scripting (`--monitor`,
//! `--send`, `--stats`). They talk to a running engine over the same API as
//! every other client.

use std::collections::HashMap;
use std::io::BufReader;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tidepool_proto::ipc::{pipe_name, read_msg, write_msg, ChannelMeter, Event, Request, PROTOCOL_VERSION};
use tidepool_proto::pipe::{Pipe, PipeStream};

fn connect() -> (PipeStream, BufReader<PipeStream>) {
    let pipe = match Pipe::connect(&pipe_name(), 2000) {
        Ok(p) => Arc::new(p),
        Err(e) => {
            eprintln!("can't connect to the engine ({e}). Is tidepool-engine running?");
            std::process::exit(1);
        }
    };
    (PipeStream(pipe.clone()), BufReader::new(PipeStream(pipe)))
}

fn reader_thread(mut r: BufReader<PipeStream>) -> Receiver<Event> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        loop {
            match read_msg::<_, Event>(&mut r, &mut line) {
                Ok(Some(ev)) => {
                    if tx.send(ev).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {}
                Err(_) => break,
            }
        }
    });
    rx
}

fn db(x: f32) -> f32 {
    if x <= 1e-7 {
        -140.0
    } else {
        20.0 * x.log10()
    }
}

pub fn monitor(secs: u64) {
    let (mut w, r) = connect();
    let rx = reader_thread(r);
    write_msg(&mut w, &Request::Hello { client: "monitor".into(), protocol: PROTOCOL_VERSION }).unwrap();
    write_msg(&mut w, &Request::GetState).unwrap();
    write_msg(&mut w, &Request::SubscribeMeters { hz: 4 }).unwrap();
    let end = Instant::now() + Duration::from_secs(secs);
    let mut names: HashMap<u32, String> = HashMap::new();
    while let Ok(ev) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
        match ev {
            Event::State { config, status, .. } => {
                for s in &config.strips {
                    names.insert(s.id, s.name.clone());
                }
                for b in &config.buses {
                    names.insert(b.id, b.name.clone());
                }
                println!("engine running={} rate={} Hz", status.running, status.sample_rate);
                for s in status.inputs.iter().chain(status.outputs.iter()) {
                    println!(
                        "  {:<50} {} period {} frames, latency {:.1} ms{}",
                        s.name,
                        if s.ok { "OK " } else { "ERR" },
                        s.period_frames,
                        s.latency_ms,
                        s.error.as_ref().map(|e| format!("  ({e})")).unwrap_or_default()
                    );
                }
            }
            Event::Meters(m) => {
                let fmt = |c: &ChannelMeter| {
                    format!("{}: {:>6.1}/{:>6.1} dB", names.get(&c.id).map(String::as_str).unwrap_or("?"), db(c.peak[0]), db(c.peak[1]))
                };
                let line: Vec<String> = m.strips.iter().chain(m.buses.iter()).map(fmt).collect();
                println!("{}", line.join(" | "));
            }
            Event::Hello { .. } => {}
            other => println!("{other:?}"),
        }
        if Instant::now() >= end {
            break;
        }
    }
}

/// Measure over a window on one connection, so CPU and DSP load are
/// averages over `secs` rather than a single sample.
pub fn stats(secs: u64) {
    let (mut w, r) = connect();
    let rx = reader_thread(r);
    // The first reply only sets the baseline; the second has the averages.
    let next_stats = || loop {
        match rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Event::Stats(s)) => return Some(s),
            Ok(_) => continue,
            Err(_) => return None,
        }
    };
    write_msg(&mut w, &Request::GetStats).unwrap();
    let _ = next_stats();
    std::thread::sleep(Duration::from_secs(secs));
    write_msg(&mut w, &Request::GetStats).unwrap();
    if let Some(s) = next_stats() {
        println!("{}", serde_json::to_string_pretty(&s).unwrap());
    }
}

pub fn send(reqs: &[String]) {
    let (mut w, r) = connect();
    let rx = reader_thread(r);
    // Named, so Tidepool can say who's asking (Settings → Other apps).
    write_msg(&mut w, &Request::Hello { client: "Tidepool command line".into(), protocol: PROTOCOL_VERSION }).unwrap();
    for j in reqs {
        match serde_json::from_str::<Request>(j) {
            Ok(req) => write_msg(&mut w, &req).unwrap(),
            Err(e) => {
                eprintln!("invalid request {j}: {e}");
                std::process::exit(2);
            }
        }
    }
    let end = Instant::now() + Duration::from_millis(800);
    while let Ok(ev) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
        if !matches!(ev, Event::Hello { .. }) {
            println!("{}", serde_json::to_string(&ev).unwrap());
        }
    }
}
