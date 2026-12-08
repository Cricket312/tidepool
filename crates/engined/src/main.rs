//! Tidepool engine process.
//!
//! Owns all audio. Runs headless with a tray icon; the window, the macro pad
//! companion, Aqua Glass and scripts all talk to it over the local named pipe
//! (see API.md). Closing or crashing the window never touches this process.
//!
//! Usage:
//!   tidepool-engine [--data-dir DIR] [--background]   run the engine (it starts its guard, below)
//!   tidepool-engine --guard PID [ARGS...]     restart engine PID with ARGS if it crashes (guard.rs)
//!   tidepool-engine --list-devices            print audio endpoints and exit
//!   tidepool-engine --list-sessions           print app audio sessions and exit
//!   tidepool-engine --probe-input [DEVICE_ID] capture 2 s from a device and report levels
//!   tidepool-engine --probe-exclusive [DEVICE_ID]  formats a playback device takes in exclusive mode (queries only)
//!   tidepool-engine --monitor [SECONDS]       connect to a running engine, print meters
//!   tidepool-engine --stats [SECONDS]         average CPU / DSP load of a running engine
//!   tidepool-engine --send JSON [JSON...]     send requests to a running engine, print replies
//!   tidepool-engine --measure-latency OUT IN CH --yes   round-trip latency via loopback (makes sound)
//!   tidepool-engine --measure-routes [--uac2] [--no-cables] [--output ID] [--input ID]   silent one-way latency of every route
//!   tidepool-engine --play-into CABLE_ID SECONDS [DB]   quiet tone into a Tidepool cable (refuses real devices)
//!   tidepool-engine --record-from CABLE_ID SECONDS      record a Tidepool cable; level and dropouts
//!
//! Release builds use the Windows subsystem (no console window when started
//! at login); the command-line modes attach to the parent console instead.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod cables;
mod cabletest;
mod client;
mod config;
mod costs;
mod defaults;
mod guard;
mod ipc;
mod log;
mod measure;
mod plugins;
mod procstats;
mod automation;
mod midi;
mod profiles;
mod server;
mod tray;
mod usbipctl;

use std::path::PathBuf;
use std::sync::mpsc;

use tidepool_engine::win::{devices, notify::DeviceWatcher, sessions, ComGuard};
use tidepool_proto::ipc::{pipe_name, Flow};
use tidepool_proto::pipe::Pipe;

use server::{Ctl, Server};

fn default_data_dir() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".")).join("Tidepool")
}

fn attach_parent_console() {
    use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

const CLI_FLAGS: [&str; 15] = ["--list-midi", "--dump-endpoint", "--probe-exclusive", "--measure-routes", "--play-into", "--record-from", "--set-default", "--probe-output", "--list-devices", "--list-sessions", "--probe-input", "--monitor", "--stats", "--send", "--measure-latency"];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--guard") {
        return guard::run(&args[1..]);
    }
    if args.iter().any(|a| CLI_FLAGS.contains(&a.as_str())) {
        attach_parent_console();
    }
    let mut data_dir: Option<PathBuf> = None;
    let mut guarded = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--data-dir" => {
                i += 1;
                data_dir = args.get(i).map(PathBuf::from);
            }
            // Marker used by the start-with-Windows entry; same as no flag.
            "--background" => {}
            // Started again by the guard, which goes on watching it.
            "--guarded" => guarded = true,
            "--list-devices" => return list_devices(),
            "--list-sessions" => return list_sessions(),
            "--list-midi" => return list_midi(),
            "--probe-input" => return probe_input(args.get(i + 1).cloned()),
            "--set-default" => return set_default(args.get(i + 1).cloned()),
            "--probe-exclusive" => return probe_exclusive(args.get(i + 1).cloned()),
            "--probe-output" => return probe_output(args.get(i + 1).cloned(), args.get(i + 2).and_then(|s| s.parse().ok()).unwrap_or(48_000)),
            "--monitor" => return client::monitor(args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(5)),
            "--stats" => return client::stats(args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(10)),
            "--send" => return client::send(&args[i + 1..]),
            "--measure-latency" => return measure_latency(&args[i + 1..]),
            "--measure-routes" => return measure::run(&args[i + 1..]),
            "--play-into" => return cabletest::play_into(&args[i + 1..]),
            "--record-from" => return cabletest::record_from(&args[i + 1..]),
            "--dump-endpoint" => return cabletest::dump_endpoint(&args[i + 1..]),
            other => {
                eprintln!("unknown argument: {other}");
                std::process::exit(2);
            }
        }
        i += 1;
    }
    run_engine(data_dir, (!guarded).then_some(&args[..]));
}

/// The MIDI controllers Windows lists (nothing is opened).
fn list_midi() {
    let (ins, outs) = midi::list();
    for (_, n) in &ins {
        println!("MIDI in   {n}");
    }
    for (_, n) in &outs {
        println!("MIDI out  {n}");
    }
    if ins.is_empty() && outs.is_empty() {
        println!("no MIDI controllers");
    }
}

fn list_devices() {
    let _com = ComGuard::init().expect("COM");
    let en = devices::enumerator().expect("device enumerator");
    for d in devices::list(&en).expect("list devices") {
        println!(
            "{:<8} {} {:<45} {}ch {:>6} Hz  {}{}",
            format!("{:?}", d.flow),
            if d.is_default { "*" } else { " " },
            d.name,
            d.channels,
            d.sample_rate,
            d.id,
            d.usb.as_ref().map(|u| format!("  [USB {:04x}:{:04x} {}]", u.vid, u.pid, u.serial)).unwrap_or_default()
        );
    }
}

fn probe_input(id: Option<String>) {
    let _com = ComGuard::init().expect("COM");
    let en = devices::enumerator().expect("device enumerator");
    let dev = devices::find(&en, Flow::Capture, id.as_deref()).expect("find device");
    println!("probing {} for 2 s...", devices::friendly_name(&dev));
    match tidepool_engine::win::stream::probe_capture(&dev, 48_000, 2.0) {
        Ok(s) => println!("  {s}"),
        Err(e) => println!("  failed: {}", tidepool_engine::win::describe(&e)),
    }
}

/// `--measure-latency OUTPUT_ID INPUT_ID CHANNEL --yes`: plays 6 quiet clicks
/// (-30 dBFS) and times them through a loopback. Refuses to make sound
/// without `--yes`.
fn measure_latency(args: &[String]) {
    let pos: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    if pos.len() < 3 || !args.iter().any(|a| a == "--yes") {
        println!("usage: tidepool-engine --measure-latency OUTPUT_ID INPUT_ID CHANNEL --yes");
        println!("  Plays 6 short clicks at -30 dBFS on OUTPUT and listens on INPUT channel CHANNEL (1-based),");
        println!("  which must hear that output (loopback cable, or e.g. Scarlett inputs 3/4). Needs --yes because it makes sound.");
        println!("  Device IDs: tidepool-engine --list-devices");
        return;
    }
    let ch: usize = pos[2].parse::<usize>().unwrap_or(1).max(1) - 1;
    let _com = ComGuard::init().expect("COM");
    let en = devices::enumerator().expect("device enumerator");
    let out = devices::find(&en, Flow::Render, Some(pos[0])).expect("output device");
    let inp = devices::find(&en, Flow::Capture, Some(pos[1])).expect("input device");
    println!("output: {}
input:  {} (channel {})", devices::friendly_name(&out), devices::friendly_name(&inp), ch + 1);
    for low in [true, false] {
        match tidepool_engine::win::latency::measure_round_trip(&out, &inp, ch, 48_000, low, 6, -30.0) {
            Ok(r) => {
                let mut v = r.round_trips_ms.clone();
                v.sort_by(|a, b| a.partial_cmp(b).unwrap());
                let med = v.get(v.len() / 2).copied().unwrap_or(f64::NAN);
                println!(
                    "{}: detected {}/{} clicks, round trip median {:.2} ms (min {:.2}, max {:.2}); periods out {} / in {} frames; noise floor {:.0} dB",
                    if low { "low-latency periods" } else { "default periods    " },
                    v.len(), r.clicks_sent, med,
                    v.first().copied().unwrap_or(f64::NAN), v.last().copied().unwrap_or(f64::NAN),
                    r.render_period, r.capture_period, r.noise_floor_db
                );
            }
            Err(e) => println!("measurement failed: {}", tidepool_engine::win::describe(&e)),
        }
    }
}

fn set_default(id: Option<String>) {
    let Some(id) = id else {
        println!("usage: tidepool-engine --set-default DEVICE_ID   (IDs from --list-devices)");
        return;
    };
    let _com = ComGuard::init().expect("COM");
    match tidepool_engine::win::policy::set_default_device(&id) {
        Ok(()) => println!("default set for console, multimedia and communications: {id}"),
        Err(e) => println!("failed: {}", tidepool_engine::win::describe(&e)),
    }
}

fn probe_output(id: Option<String>, rate: u32) {
    let _com = ComGuard::init().expect("COM");
    let en = devices::enumerator().expect("device enumerator");
    let dev = devices::find(&en, Flow::Render, id.as_deref()).expect("find device");
    println!("render stream options on {} at {rate} Hz (silent: nothing is started):", devices::friendly_name(&dev));
    for line in tidepool_engine::win::stream::probe_render_formats(&dev, rate) {
        println!("  {line}");
    }
}

/// Which format a playback device would take in exclusive mode at each
/// common rate, and its periods. Queries only: nothing is opened or played.
fn probe_exclusive(id: Option<String>) {
    use windows::Win32::Media::Audio::IAudioClient;
    use windows::Win32::System::Com::CLSCTX_ALL;
    let _com = ComGuard::init().expect("COM");
    let en = devices::enumerator().expect("device enumerator");
    let dev = devices::find(&en, Flow::Render, id.as_deref()).expect("find device");
    println!("exclusive mode on {} (queries only: nothing is opened):", devices::friendly_name(&dev));
    unsafe {
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).expect("activate");
        let (mut def, mut min) = (0i64, 0i64);
        if client.GetDevicePeriod(Some(&mut def), Some(&mut min)).is_ok() {
            println!("  periods: default {:.2} ms, shortest {:.2} ms", def as f64 / 10_000.0, min as f64 / 10_000.0);
        }
        for rate in [44_100, 48_000, 96_000] {
            match tidepool_engine::win::stream::exclusive_format(&client, rate) {
                Some((f, ch, _)) => println!("  {rate} Hz: {}, {ch} channels", f.label()),
                None => println!("  {rate} Hz: not available"),
            }
        }
    }
}

fn list_sessions() {
    let _com = ComGuard::init().expect("COM");
    let en = devices::enumerator().expect("device enumerator");
    for s in sessions::list(&en).expect("list sessions") {
        println!(
            "{:<6} {:<24} {:<8} vol {:>3.0}% {:<5} on {}",
            s.pid,
            s.process_name,
            if s.active { "active" } else { "idle" },
            s.volume * 100.0,
            if s.mute { "MUTED" } else { "" },
            s.device_name
        );
    }
}

/// Run the engine. `guard_args`: start a guard that restarts it with these
/// arguments after a crash (none when the guard started this engine).
fn run_engine(custom_data_dir: Option<PathBuf>, guard_args: Option<&[String]>) {
    let data_dir = custom_data_dir.clone().unwrap_or_else(default_data_dir);
    if let Err(e) = std::fs::create_dir_all(&data_dir) {
        eprintln!("can't create data dir {}: {e}", data_dir.display());
        std::process::exit(1);
    }
    log::init(&data_dir);
    // Refuse to start twice: a live engine answers on the pipe.
    if Pipe::connect(&pipe_name(), 0).is_ok() {
        warn!("another engine is already running; exiting");
        std::process::exit(3);
    }
    info!("Tidepool engine {} starting; data dir {}", env!("CARGO_PKG_VERSION"), data_dir.display());
    if let Some(args) = guard_args {
        guard::start(args);
    }

    let _com = ComGuard::init().expect("COM init");
    let mut store = config::ConfigStore::new(&data_dir);
    let (config, how) = store.load();
    info!("{how}");

    let (tx, rx) = mpsc::channel::<Ctl>();
    {
        let tx = tx.clone();
        std::thread::Builder::new().name("tp-ipc".into()).spawn(move || ipc::serve(tx)).expect("ipc thread");
    }
    let en = devices::enumerator().expect("device enumerator");
    let watcher = {
        let tx = tx.clone();
        DeviceWatcher::new(en.clone(), move |c| {
            let _ = tx.send(Ctl::Device(c));
        })
    };
    if let Err(e) = &watcher {
        warn!("device notifications unavailable: {e}");
    }

    Server::new(config, store, en, tx, custom_data_dir).run(rx);
    drop(watcher);
    info!("engine stopped");
}
