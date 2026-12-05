//! A client for Tidepool's local API: the named pipe the engine serves
//! (API.md describes every request, command and event). For apps such as a
//! macro pad companion, or a music player that controls its own channel.
//!
//! The first time an app connects, Tidepool asks the user what it may do
//! (full control, its own channel, watch only, or nothing); until they
//! answer, only `hello` works. [`Client::access`] says where the app
//! stands, and a later answer arrives as [`Event::Access`].
//!
//! ```no_run
//! use std::time::Duration;
//! use tidepool_client::{Client, Command, Mirror, Request};
//!
//! // The name is what the user sees when Tidepool asks about this app.
//! let mut client = Client::connect("My macro pad")?;
//! let mut mix = Mirror::new();
//! client.send(&Request::GetState)?;
//! // Keep the copy up to date: feed it every event.
//! while !mix.is_synced() {
//!     let Ok(ev) = client.recv_timeout(Duration::from_secs(2)) else { break };
//!     if mix.update(&ev) {
//!         client.send(&Request::GetState)?; // a change was missed
//!     }
//! }
//! if let Some(mic) = mix.strip_named("Microphone") {
//!     client.command(Command::SetMute { strip: mic.id, on: !mic.mute })?;
//! }
//! # Ok::<(), std::io::Error>(())
//! ```

#[cfg(windows)]
use std::io::{self, BufReader};
#[cfg(windows)]
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
#[cfg(windows)]
use std::sync::Arc;
#[cfg(windows)]
use std::time::{Duration, Instant};

pub use tidepool_proto::access::ApiAccess;
pub use tidepool_proto::ipc::{DeviceInfo, EngineStatus, Event, Request, PROTOCOL_VERSION};
pub use tidepool_proto::model::{BusConfig, Command, MixerConfig, StripConfig, Target};
pub use tidepool_proto::summary::{ChannelSummary, MacroKind, MacroSummary, ProfileSummary, Summary};

#[cfg(windows)]
use tidepool_proto::ipc::{pipe_name, read_msg, write_msg};
#[cfg(windows)]
use tidepool_proto::pipe::{Pipe, PipeStream};

/// A connection to the engine. Events are read on a thread of their own
/// and wait in a queue until taken ([`recv_timeout`](Client::recv_timeout),
/// [`try_recv`](Client::try_recv)).
#[cfg(windows)]
pub struct Client {
    w: PipeStream,
    rx: Receiver<Event>,
    protocol: u32,
    version: String,
    access: Option<ApiAccess>,
}

#[cfg(windows)]
impl Client {
    /// Connect to the running engine and say hello. `name` is how Tidepool
    /// shows this app to the user (up to 64 characters). Fails if no engine
    /// runs, or it turns the app away (blocked, or other apps switched
    /// off); the error says why.
    pub fn connect(name: &str) -> io::Result<Client> {
        let pipe = Arc::new(Pipe::connect(&pipe_name(), 2000)?);
        let mut w = PipeStream(pipe.clone());
        let mut r = BufReader::new(PipeStream(pipe));
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new().name("tidepool-client".into()).spawn(move || {
            let mut line = String::new();
            loop {
                match read_msg::<_, Event>(&mut r, &mut line) {
                    Ok(Some(ev)) => {
                        if tx.send(ev).is_err() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    // An event this version doesn't know: skipped.
                    Err(e) if e.kind() == io::ErrorKind::InvalidData => {}
                    Err(_) => break,
                }
            }
        })?;
        write_msg(&mut w, &Request::Hello { client: name.to_string(), protocol: PROTOCOL_VERSION })?;
        // The engine's hello, then (in answer to ours) what this app may do.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut hello = None;
        loop {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Event::Hello { protocol, version, .. }) => hello = Some((protocol, version)),
                Ok(Event::Access { access }) => {
                    let (protocol, version) = hello.unwrap_or_default();
                    return Ok(Client { w, rx, protocol, version, access });
                }
                Ok(Event::Error { message }) => return Err(io::Error::new(io::ErrorKind::PermissionDenied, message)),
                Ok(_) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "the engine closed the connection")),
                Err(RecvTimeoutError::Timeout) => return Err(io::Error::new(io::ErrorKind::TimedOut, "the engine didn't answer")),
            }
        }
    }

    /// Send a request (see API.md).
    pub fn send(&mut self, req: &Request) -> io::Result<()> {
        write_msg(&mut self.w, req)
    }

    /// Send a command: on success it comes back as [`Event::Applied`] (to
    /// every client), otherwise as [`Event::Error`].
    pub fn command(&mut self, command: Command) -> io::Result<()> {
        self.send(&Request::Command { command })
    }

    /// The next event, waiting up to `timeout`.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<Event, RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }

    /// The next event if one is waiting.
    pub fn try_recv(&self) -> Result<Event, TryRecvError> {
        self.rx.try_recv()
    }

    /// The queue of events, e.g. to wait on with other work.
    pub fn events(&self) -> &Receiver<Event> {
        &self.rx
    }

    /// Wait up to `timeout` for an event `pick` accepts. `pick` sees every
    /// event until then (feed a [`Mirror`] from it, if one is kept).
    pub fn wait_for<T>(&self, timeout: Duration, mut pick: impl FnMut(Event) -> Option<T>) -> Option<T> {
        let end = Instant::now() + timeout;
        while let Ok(ev) = self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            if let Some(t) = pick(ev) {
                return Some(t);
            }
        }
        None
    }

    /// What this app may do, as it stood at connect. None: Tidepool is
    /// asking the user. Later answers come as [`Event::Access`].
    pub fn access(&self) -> Option<&ApiAccess> {
        self.access.as_ref()
    }

    /// The engine's protocol version (see API.md).
    pub fn protocol(&self) -> u32 {
        self.protocol
    }

    pub fn engine_version(&self) -> &str {
        &self.version
    }
}

/// A copy of the engine's state, kept up to date from events: the config
/// (each [`Event::Applied`] command applied to it, as the engine did),
/// the status, the devices, the latest summary and what this app may do.
#[derive(Clone, Debug, Default)]
pub struct Mirror {
    pub config: MixerConfig,
    pub status: EngineStatus,
    pub devices: Vec<DeviceInfo>,
    pub summary: Option<Summary>,
    /// What this app may do (None: not known, or the user is being asked).
    pub access: Option<ApiAccess>,
    rev: u64,
    synced: bool,
}

impl Mirror {
    pub fn new() -> Self {
        Self::default()
    }

    /// Take an event into account. Returns true when a change was missed
    /// (or couldn't be applied): send [`Request::GetState`] to catch up.
    pub fn update(&mut self, ev: &Event) -> bool {
        match ev {
            Event::State { rev, config, devices, status } => {
                self.config = config.clone();
                self.devices = devices.clone();
                self.status = status.clone();
                self.rev = *rev;
                self.synced = true;
            }
            Event::Applied { rev, command } if self.synced => {
                if *rev != self.rev + 1 || self.config.apply(command).is_err() {
                    self.synced = false;
                    return true;
                }
                self.rev = *rev;
            }
            Event::Status { status } => self.status = status.clone(),
            Event::Devices { devices } => self.devices = devices.clone(),
            Event::Summary(s) => self.summary = Some(s.clone()),
            Event::Access { access } => self.access = access.clone(),
            _ => {}
        }
        false
    }

    /// Whether it has the state and hasn't missed a change since.
    pub fn is_synced(&self) -> bool {
        self.synced
    }

    /// An input by name (case doesn't matter).
    pub fn strip_named(&self, name: &str) -> Option<&StripConfig> {
        self.config.strips.iter().find(|s| s.name.eq_ignore_ascii_case(name.trim()))
    }

    /// An output by name (case doesn't matter).
    pub fn bus_named(&self, name: &str) -> Option<&BusConfig> {
        self.config.buses.iter().find(|b| b.name.eq_ignore_ascii_case(name.trim()))
    }

    /// An input or, failing that, an output by name.
    pub fn target_named(&self, name: &str) -> Option<Target> {
        self.strip_named(name).map(|s| Target::Strip(s.id)).or_else(|| self.bus_named(name).map(|b| Target::Bus(b.id)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mirror_follows_the_engine() {
        let cfg = MixerConfig::default_layout();
        let mic = cfg.strips[0].clone();
        let mut m = Mirror::new();
        let fader = |rev, db| Event::Applied { rev, command: Command::SetFader { strip: mic.id, db } };
        assert!(!m.update(&fader(4, -3.0)), "before the state: nothing to catch up with yet");
        assert!(!m.is_synced());
        assert!(!m.update(&Event::State { rev: 4, config: cfg.clone(), devices: vec![], status: EngineStatus::default() }));
        assert!(m.is_synced());
        assert!(!m.update(&fader(5, -6.0)));
        assert_eq!(m.strip_named("microphone ").map(|s| s.fader_db), Some(-6.0), "applied; names in any case");
        // A change missed (rev 6): out of step until the state comes again.
        assert!(m.update(&fader(7, -9.0)));
        assert!(!m.is_synced());
        assert!(!m.update(&fader(8, -12.0)), "ignored while out of step");
        assert_eq!(m.strip_named(&mic.name).unwrap().fader_db, -6.0);
        m.update(&Event::State { rev: 8, config: cfg.clone(), devices: vec![], status: EngineStatus::default() });
        assert!(m.is_synced());
        // A command that doesn't apply here: out of step too.
        assert!(m.update(&Event::Applied { rev: 9, command: Command::SetFader { strip: 999, db: 0.0 } }));
        // Names, and what the app may do.
        assert_eq!(m.target_named(&cfg.buses[0].name), Some(Target::Bus(cfg.buses[0].id)));
        assert_eq!(m.target_named(&mic.name), Some(Target::Strip(mic.id)));
        assert_eq!(m.target_named("nothing"), None);
        m.update(&Event::Access { access: Some(ApiAccess::Watch) });
        assert_eq!(m.access, Some(ApiAccess::Watch));
    }
}
