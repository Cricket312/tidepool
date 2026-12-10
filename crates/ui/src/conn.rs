//! Connection to the engine: launches it if needed, reconnects (and restarts
//! the engine) if the connection drops unexpectedly.

use std::io::BufReader;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tidepool_proto::ipc::{pipe_name, read_msg, write_msg, Event, Request, PROTOCOL_VERSION};
use tidepool_proto::pipe::{Pipe, PipeStream};

pub enum Out {
    Req(Request),
    Disconnected,
}

pub enum Status {
    Connecting,
    Connected,
    EngineMissing(String),
}

pub struct Conn {
    pub tx: Sender<Out>,
    /// Meter rate to (re)subscribe with after connecting. 0 = none.
    pub meter_hz: Arc<AtomicU32>,
    /// Set when the user asked the engine to stop, so we don't restart it.
    pub quitting: Arc<AtomicBool>,
}

fn engine_exe() -> Option<PathBuf> {
    let p = std::env::current_exe().ok()?.with_file_name("tidepool-engine.exe");
    p.exists().then_some(p)
}

fn spawn_engine(data_dir: &Option<String>) -> Result<(), String> {
    let exe = engine_exe().ok_or("tidepool-engine.exe not found next to the app")?;
    let mut cmd = std::process::Command::new(exe);
    if let Some(d) = data_dir {
        cmd.arg("--data-dir").arg(d);
    }
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP: no console, and not
        // killed with this window's process group.
        cmd.creation_flags(0x0800_0000 | 0x0000_0200);
    }
    cmd.spawn().map(|_| ()).map_err(|e| format!("couldn't start the engine: {e}"))
}

/// True while Windows is shutting down, restarting or signing out. The
/// engine closes itself then; starting another would only hold the
/// session up.
fn windows_is_ending() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SHUTTINGDOWN};
        unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) != 0 }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Start the connection thread. `on_event` and `on_status` are called from
/// that thread; they must hand work to the UI thread themselves. With
/// `launch` false the window never starts an engine (demo and test windows):
/// it waits for one that's running.
pub fn start(
    data_dir: Option<String>,
    launch: bool,
    on_event: impl Fn(Event) + Send + Sync + 'static,
    on_status: impl Fn(Status) + Send + Sync + 'static,
) -> Conn {
    let (tx, rx) = mpsc::channel::<Out>();
    let meter_hz = Arc::new(AtomicU32::new(0));
    let quitting = Arc::new(AtomicBool::new(false));
    let conn = Conn { tx: tx.clone(), meter_hz: meter_hz.clone(), quitting: quitting.clone() };
    let on_event = Arc::new(on_event);
    std::thread::Builder::new()
        .name("tp-ui-conn".into())
        .spawn(move || run(rx, tx, data_dir, launch, meter_hz, quitting, on_event, on_status))
        .expect("connection thread");
    conn
}

fn run(
    rx: Receiver<Out>,
    tx: Sender<Out>,
    data_dir: Option<String>,
    launch: bool,
    meter_hz: Arc<AtomicU32>,
    quitting: Arc<AtomicBool>,
    on_event: Arc<dyn Fn(Event) + Send + Sync>,
    on_status: impl Fn(Status),
) {
    let mut last_spawn: Option<Instant> = None;
    loop {
        if quitting.load(Ordering::Relaxed) {
            return;
        }
        on_status(Status::Connecting);
        let pipe = match Pipe::connect(&pipe_name(), 1000) {
            Ok(p) => Arc::new(p),
            Err(_) => {
                // Not running (or crashed): start it, at most every 5 s.
                if !launch {
                    on_status(Status::EngineMissing("not running (this window doesn't start it)".into()));
                } else if windows_is_ending() {
                    on_status(Status::EngineMissing("Windows is shutting down".into()));
                } else if last_spawn.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
                    last_spawn = Some(Instant::now());
                    if let Err(e) = spawn_engine(&data_dir) {
                        on_status(Status::EngineMissing(e));
                    }
                }
                // Drain requests made while disconnected; they'd be stale.
                let _ = rx.recv_timeout(Duration::from_millis(300));
                while rx.try_recv().is_ok() {}
                continue;
            }
        };
        on_status(Status::Connected);

        // Reader: events to the UI; signals the writer loop when the pipe ends.
        {
            let (pipe, tx, on_event, quitting) = (pipe.clone(), tx.clone(), on_event.clone(), quitting.clone());
            std::thread::Builder::new()
                .name("tp-ui-read".into())
                .spawn(move || {
                    let mut r = BufReader::new(PipeStream(pipe));
                    let mut line = String::new();
                    loop {
                        match read_msg::<_, Event>(&mut r, &mut line) {
                            Ok(Some(ev)) => {
                                // Noted here, not on the UI thread: the pipe ends right
                                // after, and a busy UI thread mustn't let the engine be
                                // started again meanwhile.
                                if matches!(ev, Event::ShuttingDown) {
                                    quitting.store(true, Ordering::Relaxed);
                                }
                                on_event(ev)
                            }
                            Ok(None) => break,
                            // One unreadable message (e.g. a newer engine) must not
                            // drop the connection; skip it and keep going.
                            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                                eprintln!("ignoring unreadable engine message: {e}");
                            }
                            Err(_) => break,
                        }
                    }
                    let _ = tx.send(Out::Disconnected);
                })
                .ok();
        }

        let mut w = PipeStream(pipe.clone());
        let hello = [
            Request::Hello { client: "tidepool-ui".into(), protocol: PROTOCOL_VERSION },
            Request::GetState,
            Request::SubscribeMeters { hz: meter_hz.load(Ordering::Relaxed) },
        ];
        if hello.iter().any(|r| write_msg(&mut w, r).is_err()) {
            continue;
        }
        loop {
            match rx.recv_timeout(Duration::from_secs(1)) {
                Ok(Out::Req(r)) => {
                    if write_msg(&mut w, &r).is_err() {
                        break;
                    }
                }
                Ok(Out::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        if quitting.load(Ordering::Relaxed) {
            return;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}
