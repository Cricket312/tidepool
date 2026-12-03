//! `tidepool-plugin`: runs one VST3 effect for Tidepool's engine, in its
//! own process, so a plugin that crashes or hangs can't take the mix with
//! it.
//!
//! - `tidepool-plugin --scan <path>` prints a [`ScanResult`] (one JSON line).
//! - `tidepool-plugin --host` takes [`ToHost`] lines on stdin and answers
//!   with [`FromHost`] lines on stdout. Audio goes through the shared-memory
//!   [`Channel`] named in `load`.
//!
//! Threads: the main thread owns the plugin (VST3's UI thread: parameters,
//! state, the plugin's window); an audio thread runs `process` whenever the
//! engine signals input. Anything the plugin prints goes to stderr, so it
//! can't garble the replies.

#![cfg_attr(not(test), windows_subsystem = "windows")]

mod com;
#[cfg(windows)]
mod editor;
mod plugin;

use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use tidepool_plugipc::{Channel, FromHost, ScanResult, ToHost};
use vst3::Steinberg::Vst::RestartFlags_;

use crate::com::HandlerEvent;
use crate::plugin::{Audio, Module, Plugin};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let code = match args.get(1).map(String::as_str) {
        Some("--scan") if args.len() == 3 => scan(&args[2]),
        Some("--host") => host(),
        _ => {
            eprintln!("usage: tidepool-plugin --scan <file.vst3> | --host");
            2
        }
    };
    std::process::exit(code);
}

/// Our replies go to the original stdout; the process's stdout (Rust's and
/// the C runtime's) becomes stderr, for whatever the plugin prints.
fn protocol_out() -> Box<dyn Write> {
    #[cfg(windows)]
    unsafe {
        use std::os::windows::io::FromRawHandle;
        use windows::Win32::Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE};
        use windows::Win32::System::Console::{GetStdHandle, SetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
        use windows::Win32::System::Threading::GetCurrentProcess;
        extern "C" {
            fn _dup2(from: i32, to: i32) -> i32;
        }
        let me = GetCurrentProcess();
        if let Ok(orig) = GetStdHandle(STD_OUTPUT_HANDLE) {
            let mut dup = HANDLE::default();
            if !orig.is_invalid() && DuplicateHandle(me, orig, me, &mut dup, 0, false, DUPLICATE_SAME_ACCESS).is_ok() {
                if let Ok(err) = GetStdHandle(STD_ERROR_HANDLE) {
                    let _ = SetStdHandle(STD_OUTPUT_HANDLE, err);
                    _dup2(2, 1);
                }
                return Box::new(std::fs::File::from_raw_handle(dup.0));
            }
        }
    }
    Box::new(std::io::stdout())
}

fn init_thread() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Ole::OleInitialize;
        use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = OleInitialize(None);
    }
}

fn scan(path: &str) -> i32 {
    let mut out = protocol_out();
    init_thread();
    let result = match Module::load(path) {
        Ok(m) => ScanResult { path: path.to_string(), classes: m.classes(), error: None },
        Err(e) => ScanResult { path: path.to_string(), classes: Vec::new(), error: Some(e) },
    };
    let _ = writeln!(out, "{}", serde_json::to_string(&result).unwrap_or_default());
    let _ = out.flush();
    0
}

struct Running {
    // Field order is drop order: the plugin before its module.
    plugin: Plugin,
    _module: Module,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    attach: Sender<(Channel, u32)>,
    latency: Arc<AtomicU32>,
    title: String,
}

impl Running {
    fn shut_down(mut self) {
        #[cfg(windows)]
        editor::close();
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            // A plugin stuck in `process` would keep us here: give it a
            // second, then leave without tidying up.
            let end = std::time::Instant::now() + std::time::Duration::from_secs(1);
            while !t.is_finished() {
                if std::time::Instant::now() > end {
                    std::process::exit(0);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let _ = t.join();
        }
        self.plugin.stop();
    }
}

fn host() -> i32 {
    let mut out = protocol_out();
    init_thread();
    let mut send = move |m: FromHost| {
        let _ = writeln!(out, "{}", m.line());
        let _ = out.flush();
    };
    // Commands arrive on a reader thread; None when the engine is gone.
    let (cmd_tx, cmd_rx) = mpsc::channel::<Option<ToHost>>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(cmd) = serde_json::from_str::<ToHost>(&line) {
                if cmd_tx.send(Some(cmd)).is_err() {
                    return;
                }
            }
        }
        let _ = cmd_tx.send(None);
    });
    let (ev_tx, ev_rx) = mpsc::channel::<HandlerEvent>();
    let edits: Arc<Mutex<Vec<(u32, f64)>>> = Arc::new(Mutex::new(Vec::new()));
    let mut running: Option<Running> = None;
    let mut sent_latency = None;
    loop {
        #[cfg(windows)]
        {
            editor::pump(10);
            if editor::take_closed() && editor::close() {
                send(FromHost::EditorOpen { open: false });
            }
        }
        let mut quit = false;
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                None | Some(ToHost::Quit) => quit = true,
                Some(ToHost::Load { path, class_id, sample_rate, max_block, channel, prefill, state }) => {
                    if running.is_some() {
                        send(FromHost::Error { message: "a plugin is already loaded".into() });
                        continue;
                    }
                    let opened = Module::load(&path).and_then(|m| {
                        let (p, a) = Plugin::open(&m, &class_id, sample_rate, max_block.max(16), state.as_ref(), edits.clone(), ev_tx.clone())?;
                        let ch = Channel::open(&channel).map_err(|e| format!("couldn't open the audio channel: {e}"))?;
                        Ok((m, p, a, ch))
                    });
                    match opened {
                        Ok((module, plugin, audio, ch)) => {
                            let latency = Arc::new(AtomicU32::new(plugin.latency()));
                            ch.set_plugin_latency(plugin.latency());
                            ch.write_silence(prefill as usize);
                            let stop = Arc::new(AtomicBool::new(false));
                            let (attach_tx, attach_rx) = mpsc::channel();
                            let thread = {
                                let (stop, latency, edits) = (stop.clone(), latency.clone(), edits.clone());
                                let max = max_block.max(16) as usize;
                                std::thread::Builder::new().name("plugin audio".into()).spawn(move || audio_loop(audio, ch, max, edits, stop, attach_rx, latency)).ok()
                            };
                            send(FromHost::Loaded { name: plugin.name.clone(), vendor: plugin.vendor.clone(), latency: plugin.latency(), has_editor: plugin.has_editor(), params: plugin.params() });
                            sent_latency = Some(plugin.latency());
                            let title = format!("{} — Tidepool", plugin.name);
                            running = Some(Running { plugin, _module: module, stop, thread, attach: attach_tx, latency, title });
                        }
                        Err(message) => send(FromHost::Error { message }),
                    }
                }
                Some(ToHost::Attach { channel, prefill }) => match (running.as_ref(), Channel::open(&channel)) {
                    (Some(r), Ok(ch)) => {
                        let _ = r.attach.send((ch, prefill));
                    }
                    (None, _) => send(FromHost::Error { message: "no plugin loaded".into() }),
                    (_, Err(e)) => send(FromHost::Error { message: format!("couldn't open the audio channel: {e}") }),
                },
                Some(ToHost::SetParam { id, value }) => {
                    if let Some(r) = running.as_ref() {
                        r.plugin.set_param(id, value);
                        if let Ok(mut e) = edits.lock() {
                            e.push((id, value.clamp(0.0, 1.0)));
                        }
                        // Back with the plugin's display of the value.
                        let v = r.plugin.param_value(id);
                        send(FromHost::ParamChanged { id, value: v, text: r.plugin.param_text(id, v) });
                    }
                }
                Some(ToHost::GetState) => match running.as_ref() {
                    Some(r) => send(FromHost::State { state: r.plugin.state() }),
                    None => send(FromHost::Error { message: "no plugin loaded".into() }),
                },
                Some(ToHost::OpenEditor) => {
                    #[cfg(windows)]
                    match running.as_ref().and_then(|r| r.plugin.controller.as_ref().map(|c| (c, &r.title))) {
                        Some((ctrl, title)) => match editor::open(ctrl, title) {
                            Ok(()) => send(FromHost::EditorOpen { open: true }),
                            Err(message) => send(FromHost::Error { message }),
                        },
                        None => send(FromHost::Error { message: "this plugin has no window of its own".into() }),
                    }
                }
                Some(ToHost::CloseEditor) => {
                    #[cfg(windows)]
                    if editor::close() {
                        send(FromHost::EditorOpen { open: false });
                    }
                }
            }
        }
        if quit {
            break;
        }
        while let Ok(ev) = ev_rx.try_recv() {
            match ev {
                HandlerEvent::Edit(id, value) => {
                    let text = running.as_ref().map(|r| r.plugin.param_text(id, value)).unwrap_or_default();
                    send(FromHost::ParamChanged { id, value, text });
                }
                HandlerEvent::Restart(flags) => {
                    let state_flags = (RestartFlags_::kParamValuesChanged | RestartFlags_::kReloadComponent) as i32;
                    if flags & state_flags != 0 {
                        send(FromHost::StateDirty);
                    }
                }
            }
        }
        if let Some(r) = running.as_ref() {
            let l = r.latency.load(Ordering::Relaxed);
            if sent_latency != Some(l) {
                sent_latency = Some(l);
                send(FromHost::LatencyChanged { latency: l });
            }
        }
    }
    if let Some(r) = running.take() {
        r.shut_down();
    }
    0
}

/// The audio thread: process whatever input the engine queued, in chunks
/// of at most `max_block`, and queue the output.
fn audio_loop(mut audio: Audio, mut ch: Channel, max_block: usize, edits: Arc<Mutex<Vec<(u32, f64)>>>, stop: Arc<AtomicBool>, attach: Receiver<(Channel, u32)>, latency: Arc<AtomicU32>) {
    #[cfg(windows)]
    let _mmcss = unsafe {
        let mut index = 0u32;
        windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW(windows::core::w!("Pro Audio"), &mut index).ok()
    };
    let mut input = vec![0.0f32; 2 * max_block];
    let mut output = vec![0.0f32; 2 * max_block];
    let mut pending: Vec<(u32, f64)> = Vec::with_capacity(256);
    let mut last_latency = audio.latency();
    let mut chunks = 0u32;
    while !stop.load(Ordering::Relaxed) {
        if let Ok((c, prefill)) = attach.try_recv() {
            ch = c;
            ch.set_plugin_latency(last_latency);
            ch.write_silence(prefill as usize);
        }
        ch.wait(20);
        if ch.input_available() == 0 {
            // No audio: parameter edits still go to the processor (a call
            // with no samples), so its state, and a saved state, has them.
            pending.clear();
            if let Ok(mut e) = edits.try_lock() {
                pending.append(&mut e);
            }
            if !pending.is_empty() {
                audio.process(&[], &mut [], 0, &pending);
                let l = audio.latency();
                if l != last_latency {
                    last_latency = l;
                    ch.set_plugin_latency(l);
                    latency.store(l, Ordering::Relaxed);
                }
            }
        }
        while ch.input_available() > 0 && !stop.load(Ordering::Relaxed) {
            let n = ch.read_input(&mut input);
            pending.clear();
            if let Ok(mut e) = edits.try_lock() {
                pending.append(&mut e);
            }
            audio.process(&input[..2 * n], &mut output[..2 * n], n, &pending);
            // If there's no room the engine isn't reading: drop it.
            ch.write_output(&output[..2 * n]);
            ch.beat();
            chunks = chunks.wrapping_add(1);
            if !pending.is_empty() || chunks % 64 == 0 {
                let l = audio.latency();
                if l != last_latency {
                    last_latency = l;
                    ch.set_plugin_latency(l);
                    latency.store(l, Ordering::Relaxed);
                }
            }
        }
    }
}
