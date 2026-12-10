//! The engine's control loop: owns the config (source of truth), the audio
//! engine, connected clients, and the tray. Single-threaded: everything that
//! changes state arrives as a `Ctl` message.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::time::{Duration, Instant};

use tidepool_engine::engine::{DefaultOverride, Engine, EngineEvent, RawStats};
use tidepool_engine::recorder::{folder_name_now, Recording, TrackSpec};
use tidepool_engine::win::{devices, notify::DeviceChange, sessions};
use tidepool_proto::ipc::{
    ChannelMeter, DeviceInfo, EngineStats, EngineStatus, Event, Flow, MeterFrame, PermissionKind, Request, PROTOCOL_VERSION,
};
use tidepool_proto::model::{BusOutput, Command, MixerConfig, Permission, StripSource};
use tidepool_proto::macros::{key_code, Hotkey, MacroAction, MacroButton, MacroId};

use crate::cables::{CableEvent, CableManager};
use crate::defaults::{DefaultsGuard, Outcome};
use crate::plugins::{HubEvent, PluginHub, PluginMsg};
use crate::tray::{SessionEnd, Tray, TrayAction};
use crate::{autostart, config::ConfigStore, costs, info, ipc, procstats, warn};
use crate::profiles::{AutoSwitcher, ProfileStore, BACKUP_EVERY};
use crate::automation::{level_of, Holder, Run, TriggerWatch, TRIGGER_EVERY};
use crate::midi::MidiHub;
use tidepool_proto::midi::{encode, ControlMode, MidiControl, MidiEffect, MidiMapId, MidiMapping};
use tidepool_proto::features::{Feature, FeatureCost};
use tidepool_proto::access::{self, file_name, same_path, ApiAccess, ApiRequest};
use tidepool_proto::summary::Summary;
use tidepool_proto::ipc::ProfileStatus;
use tidepool_proto::profiles::{ProfileFile, ProfileId};

/// What a registered hotkey does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum HotkeyFor {
    Macro(MacroId),
    Profile(ProfileId),
}

/// Why a profile is switched to.
#[derive(Clone, Debug, PartialEq)]
enum Why {
    /// By the user: the window, a hotkey, a macro button, the API.
    Hand,
    /// Its rule applies (the reason, for the status).
    Auto(String),
    /// Back to the profile before an automatic switch.
    Back,
}

pub type ClientId = u64;

pub enum Ctl {
    /// `own`: Tidepool's own window (by its program file), not another app.
    /// `program`: its program file, when Windows says.
    Connected { id: ClientId, tx: SyncSender<Event>, own: bool, program: Option<String> },
    Gone(ClientId),
    Request { id: ClientId, req: Request },
    Engine(EngineEvent),
    Device(DeviceChange),
    Tray(TrayAction),
    Cable(CableEvent),
    Plugin(PluginMsg),
    /// A MIDI message from a controller (the input's name).
    Midi { device: std::sync::Arc<str>, msg: u32 },
}

/// What a connection may do.
#[derive(Clone, Debug, PartialEq)]
enum Access {
    /// Tidepool's own window.
    Own,
    /// An app the user hasn't answered about yet: only `hello`.
    Asking,
    App(ApiAccess),
}

impl Access {
    /// Whether it gets the state and what changes.
    fn watches(&self) -> bool {
        match self {
            Access::Own => true,
            Access::Asking => false,
            Access::App(a) => a.watches(),
        }
    }
}

struct Client {
    name: String,
    /// Tidepool's own window (not another app using the API).
    own: bool,
    /// Its program file.
    program: Option<String>,
    access: Access,
    /// It asked for summaries (`subscribe_summary`): the last one sent.
    summary: Option<Option<Summary>>,
    tx: SyncSender<Event>,
    meter_interval: Option<Duration>,
    last_meter: Instant,
    /// Meter data accumulated between this client's sends (peaks max'ed),
    /// so slower subscribers don't miss peaks.
    pending: Option<MeterFrame>,
    last_stats: Option<(Instant, RawStats)>,
    /// Set when a message other than a meter frame didn't fit in its queue
    /// (it stopped reading for a while: a frozen window, a slow app): when to
    /// try sending it the whole state again (`resync`).
    missed: Cell<Option<Instant>>,
}

/// How often a client that missed messages is offered the whole state again
/// while its queue is still full.
const RESYNC_EVERY: Duration = Duration::from_millis(500);

/// At most one config save in this time.
const SAVE_EVERY: Duration = Duration::from_secs(1);

/// When a change made `now` is saved: at once after a quiet second, else a
/// second after the last save.
fn save_due(last_save: Option<Instant>, now: Instant) -> Instant {
    last_save.map_or(now, |t| (t + SAVE_EVERY).max(now))
}

impl Client {
    /// Queue a message. A full queue means the client stopped reading for a
    /// while; it's noted, and the client gets the whole state again once it
    /// reads (meter frames are left to `try_send`: the next one replaces a
    /// lost one). False: the client is gone.
    fn send(&self, ev: Event) -> bool {
        match self.tx.try_send(ev) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => {
                if self.missed.get().is_none() {
                    self.missed.set(Some(Instant::now()));
                }
                true
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }

    /// Tidepool's window (not a helper of ours or another app).
    fn is_window(&self) -> bool {
        self.own && self.name == "tidepool-ui"
    }
}

/// What an app may do, as it's told (None: Tidepool is asking the user).
fn access_event(access: &Access) -> Event {
    Event::Access {
        access: match access {
            Access::App(a) => Some(a.clone()),
            _ => None,
        },
    }
}

fn merge_meter(acc: &mut ChannelMeter, m: &ChannelMeter) {
    acc.peak[0] = acc.peak[0].max(m.peak[0]);
    acc.peak[1] = acc.peak[1].max(m.peak[1]);
    acc.rms = m.rms;
    acc.clip |= m.clip;
    acc.gr_db = acc.gr_db.min(m.gr_db);
    acc.gate_open = m.gate_open;
}

fn merge_frame(acc: &mut Option<MeterFrame>, f: &MeterFrame) {
    match acc {
        Some(a) if a.strips.len() == f.strips.len() && a.buses.len() == f.buses.len() => {
            for (x, y) in a.strips.iter_mut().zip(&f.strips) {
                merge_meter(x, y);
            }
            for (x, y) in a.buses.iter_mut().zip(&f.buses) {
                merge_meter(x, y);
            }
            // Effects: deepest reduction and loudest level over both frames,
            // the latest state.
            for y in &f.effects {
                match a.effects.iter_mut().find(|x| x.id == y.id) {
                    Some(x) => {
                        let level = match (x.level_db, y.level_db) {
                            (Some(p), Some(q)) => Some(p.max(q)),
                            (p, q) => p.or(q),
                        };
                        *x = tidepool_proto::ipc::EffectMeter { gr_db: x.gr_db.min(y.gr_db), level_db: level, ..y.clone() };
                    }
                    None => a.effects.push(y.clone()),
                }
            }
        }
        _ => *acc = Some(f.clone()),
    }
}

pub struct Server {
    config: MixerConfig,
    store: ConfigStore,
    en: devices::Enumerator,
    engine: Engine,
    ev_tx: Sender<EngineEvent>,
    rev: u64,
    clients: HashMap<ClientId, Client>,
    devices: Vec<DeviceInfo>,
    /// When to save the config (it changed), and when it was last saved.
    save_at: Option<Instant>,
    last_save: Option<Instant>,
    rebuild_at: Option<Instant>,
    retry_budget: u32,
    cpu: procstats::CpuMeter,
    cores: f32,
    last_meter_take: Instant,
    tray: Option<Tray>,
    /// Set when the engine was started with --data-dir; passed on to the
    /// window it launches and to the autostart entry.
    custom_data_dir: Option<PathBuf>,
    /// Cached; the registry is read at start and after toggling only.
    autostart_on: bool,
    shutdown: bool,
    /// Why Windows is ending the session, when that is why it closes.
    session_end: Option<SessionEnd>,
    cables: CableManager,
    guard: DefaultsGuard,
    /// An unanswered permission request, re-sent to windows that connect.
    pending_permission: Option<String>,
    /// An app-device change waiting for permission: (pid, flow, device, message).
    pending_app_device: Option<(u32, Flow, Option<String>, String)>,
    /// The next rebuild must reopen every stream ("Restart audio engine").
    full_restart: bool,
    /// The recorder: running, or the last recording (for its status).
    recording: Option<Recording>,
    last_rec_status: Instant,
    rec_reported_active: bool,
    /// When latency compensation was last brought up to date.
    last_align: Instant,
    /// VST3 plugin effects (their processes) and the plugin list.
    plugins: PluginHub,
    /// The main output's period, frames (sizes plugins' hand-over buffer).
    period: u32,
    last_plugin_status: Instant,
    /// Macro hotkeys as registered: the macro of each, the list sent to
    /// the tray, and the ones that failed.
    hotkey_map: Vec<HotkeyFor>,
    hotkey_list: Vec<(u32, u32, String)>,
    hotkey_errors: HashMap<HotkeyFor, String>,
    /// Settings → Features: CPU per part, and the time spent gathering
    /// statistics (all of it, and as of the last `get_costs`).
    costs: costs::CostMeter,
    diag_busy: Duration,
    diag_reported: Duration,
    /// Profiles: their files and backups; the active profile's window
    /// layout; automatic switching (when it last looked, why the active
    /// profile was switched to, the time it took); a switch whose new
    /// streams must fade in.
    profiles: ProfileStore,
    profile_ui: Option<serde_json::Value>,
    auto: AutoSwitcher,
    auto_reason: Option<String>,
    last_auto: Instant,
    auto_busy: Duration,
    auto_reported: Duration,
    switch_fade: bool,
    last_backup_check: Instant,
    /// Macro sequences waiting before their next action; hold buttons held
    /// down (and by whom); level triggers, and the time they took.
    runs: Vec<Run>,
    held: HashMap<MacroId, HashSet<Holder>>,
    triggers: HashMap<MacroId, TriggerWatch>,
    trig_busy: Duration,
    trig_reported: Duration,
    /// MIDI controllers: the open ones; the client learning a control;
    /// buttons held down and the feedback last sent, per mapping; the
    /// config revision feedback was last sent for (and a macro's light
    /// changed since); when controllers were last looked for; the time
    /// spent on messages.
    midi: MidiHub,
    midi_learner: Option<ClientId>,
    midi_down: HashSet<MidiMapId>,
    midi_sent: HashMap<MidiMapId, u16>,
    feedback_rev: u64,
    feedback_due: bool,
    last_midi_scan: Instant,
    midi_busy: Duration,
    midi_reported: Duration,
    /// Apps waiting for the user's answer (Settings → Other apps).
    asking: Vec<ApiRequest>,
    /// Apps the window was opened for (once each while the engine runs).
    opened_for: HashSet<String>,
}

impl Server {
    pub fn new(
        mut config: MixerConfig,
        store: ConfigStore,
        en: devices::Enumerator,
        ctl_tx: Sender<Ctl>,
        custom_data_dir: Option<PathBuf>,
    ) -> Self {
        let (ev_tx, ev_rx) = mpsc::channel::<EngineEvent>();
        {
            let tx = ctl_tx.clone();
            std::thread::Builder::new()
                .name("tp-events".into())
                .spawn(move || {
                    for e in ev_rx {
                        if tx.send(Ctl::Engine(e)).is_err() {
                            break;
                        }
                    }
                })
                .expect("event thread");
        }
        config.sanitize();
        // Export (and start attaching) cables before the first engine build,
        // so cable strips and buses connect right away.
        let mut cables = CableManager::new(&config.virtual_devices, ctl_tx.clone());
        let mut guard = DefaultsGuard::default();
        if config.virtual_devices.cables.iter().any(|c| c.enabled) {
            guard.before_attach(&en, &|_| false);
        }
        cables.sync(&config.virtual_devices);
        let engine = Engine::start(&config, ev_tx.clone(), &cables.ports(), &DefaultOverride::default());
        info!("audio started at {} Hz", config.engine.sample_rate);
        let plugins = PluginHub::new(store.dir(), ctl_tx.clone());
        let profiles = ProfileStore::new(store.dir());
        let profile_ui = config.profiles.active.and_then(|id| profiles.read(id).ok()).and_then(|f| f.ui);
        let midi = MidiHub::new(ctl_tx.clone());
        let tray = Tray::start(ctl_tx);
        if tray.is_none() {
            warn!("tray icon unavailable");
        }
        let mut s = Self {
            devices: devices::list(&en).unwrap_or_default(),
            config,
            store,
            en,
            engine,
            ev_tx,
            rev: 0,
            clients: HashMap::new(),
            save_at: None,
            last_save: None,
            rebuild_at: None,
            retry_budget: 3,
            cpu: procstats::CpuMeter::new(),
            cores: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f32,
            last_meter_take: Instant::now(),
            tray,
            custom_data_dir,
            autostart_on: autostart::is_enabled(),
            shutdown: false,
            session_end: None,
            cables,
            guard,
            pending_permission: None,
            pending_app_device: None,
            full_restart: false,
            recording: None,
            last_rec_status: Instant::now(),
            rec_reported_active: false,
            last_align: Instant::now(),
            plugins,
            period: 0,
            last_plugin_status: Instant::now(),
            hotkey_map: Vec::new(),
            hotkey_list: Vec::new(),
            hotkey_errors: HashMap::new(),
            costs: costs::CostMeter::new(),
            diag_busy: Duration::ZERO,
            diag_reported: Duration::ZERO,
            profiles,
            profile_ui,
            auto: AutoSwitcher::default(),
            auto_reason: None,
            last_auto: Instant::now(),
            auto_busy: Duration::ZERO,
            auto_reported: Duration::ZERO,
            switch_fade: false,
            last_backup_check: Instant::now(),
            runs: Vec::new(),
            held: HashMap::new(),
            triggers: HashMap::new(),
            trig_busy: Duration::ZERO,
            trig_reported: Duration::ZERO,
            midi,
            midi_learner: None,
            midi_down: HashSet::new(),
            midi_sent: HashMap::new(),
            feedback_rev: 0,
            feedback_due: true,
            last_midi_scan: Instant::now(),
            midi_busy: Duration::ZERO,
            midi_reported: Duration::ZERO,
            asking: Vec::new(),
            opened_for: HashSet::new(),
        };
        s.sync_midi(false);
        s.daily_backup();
        ipc::OTHER_APPS.store(s.config.features.api_clients, std::sync::atomic::Ordering::Relaxed);
        s.sync_plugins();
        s.sync_hotkeys();
        s.update_tray();
        s
    }

    /// To every client that watches (not apps waiting for the user's
    /// answer).
    fn broadcast(&mut self, ev: &Event) {
        self.clients.retain(|_, c| !c.access.watches() || c.send(ev.clone()));
    }

    /// To Tidepool's windows only.
    fn broadcast_windows(&self, ev: &Event) {
        for c in self.clients.values().filter(|c| c.own) {
            c.send(ev.clone());
        }
    }

    /// What a window is told besides the state: the apps waiting for the
    /// user's answer and the permission questions pending. `always`: the list
    /// of apps even when it's empty, so a window that missed an answer drops
    /// the question.
    fn window_notices(&self, always: bool) -> Vec<Event> {
        let mut out = Vec::new();
        if always || !self.asking.is_empty() {
            out.push(Event::ApiRequests { apps: self.asking.clone() });
        }
        if let Some(message) = self.pending_permission.clone() {
            out.push(Event::PermissionRequest { kind: PermissionKind::RestoreDefaultDevices, message });
        }
        if let Some((_, _, _, message)) = self.pending_app_device.clone() {
            out.push(Event::PermissionRequest { kind: PermissionKind::ChangeAppDevices, message });
        }
        out
    }

    /// A client that missed messages (its queue was full: it stopped reading
    /// for a while) gets what it would on connecting once it reads again: the
    /// whole state, and a window its notices. So a window that was frozen
    /// never goes on showing a mix that has changed meanwhile.
    fn resync(&mut self, now: Instant) {
        if !self.clients.values().any(|c| c.missed.get().is_some_and(|t| now >= t)) {
            return;
        }
        let state = self.state_event();
        let notices = self.window_notices(true);
        for c in self.clients.values_mut() {
            if !c.missed.get().is_some_and(|t| now >= t) {
                continue;
            }
            // Still full: try again a little later.
            if c.access.watches() && c.tx.try_send(state.clone()).is_err() {
                c.missed.set(Some(now + RESYNC_EVERY));
                continue;
            }
            c.missed.set(None);
            if c.is_window() {
                for ev in &notices {
                    c.send(ev.clone());
                }
            } else if !c.own {
                c.send(access_event(&c.access));
            }
            if c.summary.is_some() {
                // Sent again by push_summaries.
                c.summary = Some(None);
            }
        }
        self.push_summaries();
    }

    /// What an app may do, by its program file.
    fn access_for(&self, program: Option<&str>) -> Access {
        match program.and_then(|p| self.config.api_apps.iter().find(|a| same_path(&a.path, p))) {
            Some(a) => Access::App(a.access.clone()),
            None => Access::Asking,
        }
    }

    /// An app connected: turned away if blocked, asked about if new.
    fn app_connected(&mut self, id: ClientId) {
        let Some(c) = self.clients.get(&id) else { return };
        let Some(path) = c.program.clone() else {
            self.turn_away(id, "Tidepool couldn't tell which program this is, so it can't let it in".into());
            return;
        };
        match c.access.clone() {
            Access::App(ApiAccess::Blocked) => self.turn_away(id, "this app is blocked (Tidepool → Settings → Other apps)".into()),
            Access::Asking => self.ask_about(&path),
            _ => info!("app {id} connected: {}", file_name(&path)),
        }
    }

    fn turn_away(&mut self, id: ClientId, message: String) {
        info!("turned away app {id}: {message}");
        self.reply(id, Event::Error { message });
        self.clients.remove(&id);
        self.let_go_all(|h| h == Holder::Client(id));
        std::thread::spawn(move || ipc::disconnect(id));
    }

    /// Ask the user about a new app (the window shows it; it's opened once
    /// for each app while the engine runs).
    fn ask_about(&mut self, path: &str) {
        if !self.asking.iter().any(|r| same_path(&r.path, path)) {
            info!("asking the user about {}", file_name(path));
            self.asking.push(ApiRequest { path: path.to_string(), name: String::new() });
            self.broadcast_requests();
        }
        if self.opened_for.insert(path.to_ascii_lowercase()) {
            self.open_mixer();
        }
    }

    fn broadcast_requests(&self) {
        self.broadcast_windows(&Event::ApiRequests { apps: self.asking.clone() });
    }

    /// The user changed what apps may do: tell the apps connected, turn
    /// away the blocked ones, and stop asking about those answered.
    fn sync_app_access(&mut self) {
        let mut changed = Vec::new();
        let apps = &self.config.api_apps;
        for (id, c) in self.clients.iter_mut().filter(|(_, c)| !c.own) {
            let now = match c.program.as_deref().and_then(|p| apps.iter().find(|a| same_path(&a.path, p))) {
                Some(a) => Access::App(a.access.clone()),
                None => Access::Asking,
            };
            if now != c.access {
                c.access = now.clone();
                if !now.watches() {
                    c.meter_interval = None;
                    c.pending = None;
                    c.summary = None;
                }
                changed.push((*id, now, c.program.clone()));
            }
        }
        for (id, now, program) in changed {
            if now != Access::App(ApiAccess::Full) {
                self.let_go_all(|h| h == Holder::Client(id));
                if self.midi_learner == Some(id) {
                    self.midi_learner = None;
                    self.sync_midi(false);
                    self.broadcast_midi();
                }
            }
            match now {
                Access::App(ApiAccess::Blocked) => self.turn_away(id, "the user blocked this app (Tidepool → Settings → Other apps)".into()),
                Access::App(a) => self.reply(id, Event::Access { access: Some(a) }),
                Access::Asking => {
                    self.reply(id, Event::Access { access: None });
                    if let Some(p) = program {
                        self.ask_about(&p);
                    }
                }
                Access::Own => {}
            }
        }
        let before = self.asking.len();
        let apps = &self.config.api_apps;
        self.asking.retain(|r| !apps.iter().any(|a| same_path(&a.path, &r.path)));
        if self.asking.len() != before {
            self.broadcast_requests();
        }
    }

    /// Names and states in brief, for small controllers.
    fn summary(&self) -> Summary {
        let rec = self.recording_active();
        let config = &self.config;
        let lit = |id: MacroId| config.macros.iter().find(|m| m.id == id).is_some_and(|m| if m.hold { self.held.contains_key(&id) } else { m.is_on(config, rec) });
        Summary::of(config, lit, rec)
    }

    /// Send a summary to each subscriber whose last one differs.
    fn push_summaries(&mut self) {
        if !self.clients.values().any(|c| c.summary.is_some()) {
            return;
        }
        let s = self.summary();
        for c in self.clients.values_mut().filter(|c| c.access.watches()) {
            if let Some(last) = &mut c.summary {
                if last.as_ref() != Some(&s) {
                    *last = Some(s.clone());
                    c.send(Event::Summary(s.clone()));
                }
            }
        }
    }

    /// Why this client can't make this request (None: it can).
    fn refusal(&self, id: ClientId, req: &Request) -> Option<String> {
        let c = self.clients.get(&id)?;
        if matches!(req, Request::Hello { .. }) {
            return None;
        }
        match &c.access {
            Access::Own => None,
            Access::Asking => Some("Tidepool is asking its user whether this app may use it (in Tidepool's window); until they answer, only hello works".into()),
            Access::App(a) => {
                let need = access::need_of(req);
                (!a.allows(&need)).then(|| a.refusal(&need, &self.config))
            }
        }
    }

    fn reply(&self, id: ClientId, ev: Event) {
        if let Some(c) = self.clients.get(&id) {
            c.send(ev);
        }
    }

    fn status(&self) -> EngineStatus {
        let mut st = self.engine.status();
        st.cables = self.cables.status();
        st.cables_unavailable = self.cables.unavailable();
        st.recording = self.recording.as_ref().map(|r| r.status());
        st.record_folder = self.recordings_base().map(|p| p.display().to_string()).unwrap_or_default();
        st.plugins = self.plugins.statuses();
        let rec = self.recording_active();
        st.macros = self
            .config
            .macros
            .iter()
            .map(|m| tidepool_proto::ipc::MacroStatus {
                id: m.id,
                on: if m.hold { self.held.contains_key(&m.id) } else { m.is_on(&self.config, rec) },
                running: self.runs.iter().any(|r| r.id == m.id),
                hotkey_error: self.hotkey_errors.get(&HotkeyFor::Macro(m.id)).cloned(),
            })
            .collect();
        st.profiles = self
            .config
            .profiles
            .list
            .iter()
            .map(|p| ProfileStatus { id: p.id, hotkey_error: self.hotkey_errors.get(&HotkeyFor::Profile(p.id)).cloned() })
            .collect();
        st.auto_profile = self.auto_reason.clone();
        st
    }

    /// The config changed: save it now if the last save was a second ago or
    /// more, else a second after it. So one change (a mute) is on the disk at
    /// once, and a stream of them (a fader drag) is saved once a second
    /// without waiting for it to end.
    fn mark_dirty(&mut self) {
        if self.save_at.is_none() {
            self.save_at = Some(save_due(self.last_save, Instant::now()));
        }
    }

    fn state_event(&self) -> Event {
        Event::State { rev: self.rev, config: self.config.clone(), devices: self.devices.clone(), status: self.status() }
    }

    fn refresh_devices(&mut self) {
        let mut list = devices::list(&self.en).unwrap_or_default();
        for d in &mut list {
            d.cable = self.cables.cable_for(d);
        }
        self.devices = list;
    }

    fn is_cable_id(&self, id: &str) -> bool {
        self.devices.iter().any(|d| d.id == id && d.cable.is_some())
    }

    fn device_name(&self, id: &str) -> String {
        self.devices.iter().find(|d| d.id == id).map(|d| d.name.clone()).unwrap_or_else(|| id.to_string())
    }

    /// Remember Windows' defaults, then (re)attach cables as configured.
    fn sync_cables(&mut self) {
        if self.config.virtual_devices.cables.iter().any(|c| c.enabled) {
            let mut g = std::mem::take(&mut self.guard);
            g.before_attach(&self.en, &|id| self.is_cable_id(id));
            self.guard = g;
        }
        self.cables.sync(&self.config.virtual_devices);
    }

    /// What "follow the Windows default" streams should use instead while
    /// Windows points the default at one of Tidepool's own cables.
    fn default_override(&self) -> DefaultOverride {
        let (saved_render, saved_capture) = self.guard.saved_normal();
        let pick = |flow: Flow, saved: Option<String>| -> Option<String> {
            let cur = devices::default_id(&self.en, flow)?;
            if !self.is_cable_id(&cur) {
                return None;
            }
            saved.filter(|s| !self.is_cable_id(s)).or_else(|| {
                self.devices.iter().find(|d| d.flow == flow && d.cable.is_none()).map(|d| d.id.clone())
            })
        };
        DefaultOverride { render: pick(Flow::Render, saved_render), capture: pick(Flow::Capture, saved_capture) }
    }

    /// Would streams that follow the default for `flow` now open a different
    /// device than the running ones use?
    fn default_moved(&self, flow: Flow, status: &EngineStatus) -> bool {
        let ov = self.default_override();
        let effective = match flow {
            Flow::Render => ov.render,
            Flow::Capture => ov.capture,
        }
        .or_else(|| devices::default_id(&self.en, flow));
        // The running stream of the first bus/strip that follows the default.
        let running = match flow {
            Flow::Render => {
                let idx = self.config.buses.iter().filter(|b| !matches!(b.output, BusOutput::None)).position(|b| b.output.is_default_device());
                idx.and_then(|i| status.outputs.get(i)).map(|s| s.device_id.clone())
            }
            Flow::Capture => {
                let idx = self
                    .config
                    .strips
                    .iter()
                    .filter(|s| matches!(s.source, StripSource::Input { .. } | StripSource::Cable { .. }))
                    .position(|s| matches!(&s.source, StripSource::Input { device_id: None, .. }));
                idx.and_then(|i| status.inputs.get(i)).map(|s| s.device_id.clone())
            }
        };
        match (effective, running) {
            (Some(e), Some(r)) => e != r,
            _ => true,
        }
    }

    fn start_engine(&self) -> Engine {
        Engine::start(&self.config, self.ev_tx.clone(), &self.cables.ports(), &self.default_override())
    }

    /// Where recordings go: the configured folder, or Music\Tidepool Recordings.
    fn recordings_base(&self) -> Option<PathBuf> {
        self.config.recording.folder.as_ref().map(PathBuf::from).or_else(default_recordings_folder)
    }

    fn start_recording(&mut self) -> Result<(), String> {
        if !self.config.features.recording {
            return Err("recording is switched off (Settings → Features)".into());
        }
        if self.recording.as_ref().is_some_and(|r| r.is_active()) {
            return Err("already recording".into());
        }
        let rc = &self.config.recording;
        let tracks: Vec<TrackSpec> = rc
            .tracks
            .iter()
            .filter_map(|t| {
                let name = match *t {
                    tidepool_proto::model::Target::Strip(id) => self.config.strip(id)?.name.clone(),
                    tidepool_proto::model::Target::Bus(id) => self.config.bus(id)?.name.clone(),
                };
                Some(TrackSpec { source: *t, name })
            })
            .collect();
        if tracks.is_empty() {
            return Err("choose what to record first (Record page)".into());
        }
        let base = self.recordings_base().ok_or("there's no folder for recordings")?;
        let (rec, taps) = Recording::start(&base, &folder_name_now(), tracks, self.engine.sample_rate(), rc.format)
            .map_err(|e| format!("couldn't start recording in {}: {e}", base.display()))?;
        if !self.engine.record(taps) {
            return Err("the audio engine isn't responding".into());
        }
        info!("recording {} track(s) to {}", rc.tracks.len(), rec.status().folder);
        // A finished recording before it is let go (its files are done).
        self.recording = Some(rec);
        self.rec_reported_active = true;
        self.last_rec_status = Instant::now();
        Ok(())
    }

    fn stop_recording(&mut self) {
        if let Some(r) = self.recording.as_mut().filter(|r| r.is_active()) {
            r.stop(None);
            r.join();
            info!("recording stopped");
        }
    }

    fn recording_active(&self) -> bool {
        self.recording.as_ref().is_some_and(|r| r.is_active())
    }

    fn macro_by_id(&self, id: MacroId) -> Result<MacroButton, String> {
        self.config.macros.iter().find(|m| m.id == id).cloned().ok_or_else(|| format!("no macro button {id}"))
    }

    /// Press macro button `id` (a click in the window, `run_macro`). A hold
    /// button is pressed and let go at once, unless something holds it.
    fn run_macro(&mut self, id: MacroId, by: Holder) -> Result<(), String> {
        let m = self.macro_by_id(id)?;
        if !m.hold {
            return self.macro_key(id, by, true);
        }
        if self.held.contains_key(&id) {
            return Ok(());
        }
        self.cancel_run(id);
        let actions = m.actions.iter().chain(&m.off_actions).cloned().collect();
        self.start_run(&m, actions, true)
    }

    /// Macro button `id` pushed down or let go by `by`. A push or toggle
    /// button runs when pushed down (a lit toggle: its "off" actions);
    /// pushing it while its sequence still runs stops that instead (a level
    /// leaves it running). A hold button runs its actions when the first
    /// holder pushes it, and its "let go" actions when the last one lets
    /// go, stopping what still runs.
    fn macro_key(&mut self, id: MacroId, by: Holder, down: bool) -> Result<(), String> {
        let m = self.macro_by_id(id)?;
        let log = by != Holder::Trigger;
        if !m.hold {
            if !down {
                return Ok(());
            }
            if self.runs.iter().any(|r| r.id == id) {
                if by != Holder::Trigger {
                    self.cancel_run(id);
                    self.macro_status_changed();
                }
                return Ok(());
            }
            let actions = m.press(&self.config, self.recording_active()).to_vec();
            return self.start_run(&m, actions, log);
        }
        let holders = self.held.entry(id).or_default();
        let changed = if down {
            let first = holders.is_empty();
            holders.insert(by) && first
        } else {
            holders.remove(&by) && holders.is_empty()
        };
        if self.held.get(&id).is_some_and(|h| h.is_empty()) {
            self.held.remove(&id);
        }
        if !changed {
            return Ok(());
        }
        self.cancel_run(id);
        let actions = if down { m.actions.clone() } else { m.off_actions.clone() };
        self.start_run(&m, actions, log)
    }

    /// Start running `actions` of button `m`: those before the first wait
    /// now, the rest later. Errors from now come back.
    fn start_run(&mut self, m: &MacroButton, actions: Vec<MacroAction>, log: bool) -> Result<(), String> {
        let mut run = Run::new(m.id, m.name.clone(), actions);
        self.step_run(&mut run);
        let errors = std::mem::take(&mut run.errors);
        if log {
            let what = if run.done() { "ran" } else { "started (it waits)" };
            info!("macro \"{}\" {what}{}", m.name, if errors.is_empty() { String::new() } else { format!(" with {} error(s)", errors.len()) });
        }
        if !run.done() {
            self.runs.push(run);
        }
        self.macro_status_changed();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(format!("{}: {}", m.name, errors.join("; ")))
        }
    }

    /// Run a sequence's actions that are due, up to its next wait.
    fn step_run(&mut self, run: &mut Run) {
        let now = Instant::now();
        while let Some(a) = run.next(now) {
            if let Err(e) = self.do_action(a) {
                run.errors.push(e);
            }
        }
    }

    fn do_action(&mut self, a: MacroAction) -> Result<(), String> {
        match a {
            MacroAction::Command { command } => self.apply_command(command),
            MacroAction::StartRecording if self.recording_active() => Ok(()),
            MacroAction::StartRecording => self.start_recording(),
            MacroAction::StopRecording => {
                self.stop_recording();
                Ok(())
            }
            MacroAction::LoadProfile { profile } => self.load_profile(profile, Why::Hand),
            MacroAction::RestartAudio => {
                info!("a macro restarts the audio engine");
                self.full_restart = true;
                self.rebuild_at = Some(Instant::now());
                Ok(())
            }
            MacroAction::Wait { .. } => Ok(()),
        }
    }

    /// Stop what still runs of button `id`.
    fn cancel_run(&mut self, id: MacroId) {
        let before = self.runs.len();
        self.runs.retain(|r| r.id != id);
        if self.runs.len() < before {
            info!("macro {id}: the rest of its sequence was stopped");
        }
    }

    /// Sequences whose wait is over: their next actions.
    fn resume_runs(&mut self, now: Instant) {
        if !self.runs.iter().any(|r| now >= r.at) {
            return;
        }
        let (due, waiting): (Vec<Run>, Vec<Run>) = std::mem::take(&mut self.runs).into_iter().partition(|r| now >= r.at);
        self.runs = waiting;
        for mut run in due {
            self.step_run(&mut run);
            if !run.errors.is_empty() {
                let message = format!("{}: {}", run.name, run.errors.join("; "));
                warn!("macro {message}");
                self.broadcast(&Event::Error { message });
                run.errors.clear();
            }
            if !run.done() {
                self.runs.push(run);
            }
        }
        self.macro_status_changed();
    }

    fn macro_status_changed(&mut self) {
        self.feedback_due = true;
        let ev = Event::Status { status: self.status() };
        self.broadcast(&ev);
        self.update_tray();
    }

    /// Let go of every hold button that `pred` holds.
    fn let_go_all(&mut self, pred: impl Fn(Holder) -> bool) {
        let mut held: Vec<(MacroId, Holder)> = Vec::new();
        for (id, hs) in &self.held {
            held.extend(hs.iter().filter(|h| pred(**h)).map(|h| (*id, *h)));
        }
        for (id, h) in held {
            if let Err(message) = self.macro_key(id, h, false) {
                warn!("macro: {message}");
            }
        }
    }

    /// Open the controllers the mappings use (every one while learning),
    /// close the rest, and tell the windows when that changes. `relist`:
    /// ask Windows for the list again (a controller plugged in or out).
    fn sync_midi(&mut self, relist: bool) {
        let on = self.config.features.midi;
        if !on {
            self.midi_learner = None;
        }
        let want: HashSet<String> = if !on {
            HashSet::new()
        } else if self.midi_learner.is_some() {
            self.midi.input_names().into_iter().collect()
        } else {
            self.config.midi.iter().map(|m| m.device.clone()).collect()
        };
        let (changed, fresh) = self.midi.sync(&want, relist);
        if !fresh.is_empty() {
            // Just opened: show it where everything is.
            let cfg = &self.config;
            self.midi_sent.retain(|id, _| !cfg.midi.iter().any(|m| m.id == *id && fresh.contains(&m.device)));
            self.feedback_due = true;
        }
        // Buttons held on a controller that's closed, or by a mapping
        // that's gone: let go.
        let open: HashSet<MidiMapId> = self.config.midi.iter().filter(|m| self.midi.is_open(&m.device)).map(|m| m.id).collect();
        self.let_go_all(|h| matches!(h, Holder::Midi(id) if !open.contains(&id)));
        self.midi_down.retain(|id| open.contains(id));
        if changed {
            self.broadcast_midi();
        }
    }

    fn midi_event(&mut self) -> Event {
        let (inputs, outputs) = self.midi.ports();
        Event::Midi { inputs, outputs, learning: self.midi_learner.is_some() }
    }

    fn broadcast_midi(&mut self) {
        let ev = self.midi_event();
        self.broadcast(&ev);
    }

    /// A message from a controller: learned, or what its mappings do.
    fn on_midi(&mut self, device: &str, msg: u32) {
        let t0 = Instant::now();
        let Some((control, value)) = tidepool_proto::midi::decode(msg) else { return };
        if let Some(client) = self.midi_learner {
            // A key let go isn't a choice.
            if matches!(control, MidiControl::Note { .. }) && value == 0 {
                return;
            }
            self.midi_learner = None;
            info!("MIDI: learned {} on {device}", control.label());
            self.reply(client, Event::MidiLearned { device: device.to_string(), control, value });
            self.sync_midi(false);
            self.broadcast_midi();
            return;
        }
        if !self.config.features.midi {
            return;
        }
        let maps: Vec<MidiMapping> = self.config.midi.iter().filter(|m| m.device == device && m.control == control).cloned().collect();
        for m in maps {
            let was = self.midi_down.contains(&m.id);
            if m.is_down(value) {
                self.midi_down.insert(m.id);
            } else {
                self.midi_down.remove(&m.id);
            }
            match m.effect(&self.config, value, was) {
                Some(MidiEffect::Command(command)) => {
                    if let Err(e) = self.apply_command(command) {
                        warn!("MIDI: {e}");
                    }
                    // A fader or knob moved by hand is where it shows
                    // already: nothing is sent back to it.
                    if m.action.is_continuous() && m.mode == ControlMode::Absolute {
                        if let Some(v) = m.feedback(&self.config, |_| false) {
                            self.midi_sent.insert(m.id, v);
                        }
                    }
                }
                Some(MidiEffect::Macro { id, down }) => {
                    if let Err(message) = self.macro_key(id, Holder::Midi(m.id), down) {
                        warn!("MIDI: {message}");
                        self.broadcast(&Event::Error { message });
                    }
                }
                None => {}
            }
        }
        self.midi_busy += t0.elapsed();
    }

    /// Send controllers the values that changed: faders, pans, mutes,
    /// macro buttons' lights.
    fn send_midi_feedback(&mut self) {
        let rec = self.recording_active();
        let lit = |id: MacroId| self.config.macros.iter().find(|m| m.id == id).is_some_and(|m| if m.hold { self.held.contains_key(&id) } else { m.is_on(&self.config, rec) });
        let mut out = Vec::new();
        for m in &self.config.midi {
            if !self.midi.has_output(&m.device) {
                continue;
            }
            let Some(v) = m.feedback(&self.config, &lit) else { continue };
            if self.midi_sent.get(&m.id) != Some(&v) {
                out.push((m.device.clone(), m.id, encode(m.control, v), v));
            }
        }
        for (device, id, msg, v) in out {
            self.midi.send(&device, msg);
            self.midi_sent.insert(id, v);
        }
    }

    fn midi_wanted(&self) -> bool {
        self.config.features.midi && (!self.config.midi.is_empty() || self.midi_learner.is_some())
    }

    fn triggers_on(&self) -> bool {
        self.config.features.level_triggers && self.config.macros.iter().any(|m| m.trigger.is_some())
    }

    /// Levels for the triggers: press or let go of their buttons.
    fn check_triggers(&mut self, frame: &tidepool_proto::ipc::MeterFrame, dt: Duration) {
        let mut edges = Vec::new();
        for m in &self.config.macros {
            let Some(t) = &m.trigger else { continue };
            if let Some(down) = self.triggers.entry(m.id).or_default().step(t, level_of(frame, t.target), dt) {
                edges.push((m.id, down));
            }
        }
        for (id, down) in edges {
            if let Err(message) = self.macro_key(id, Holder::Trigger, down) {
                warn!("level trigger: {message}");
                self.broadcast(&Event::Error { message });
            }
        }
    }

    /// Holds and level watches that no longer apply: the trigger was
    /// removed or switched off (its button is let go), or the button is
    /// gone or no longer a hold button (forgotten).
    fn tidy_holds(&mut self) {
        if self.held.is_empty() && self.triggers.is_empty() {
            return;
        }
        let on = self.config.features.level_triggers;
        let lost: Vec<MacroId> = self.triggers.keys().copied().filter(|id| !on || !self.config.macros.iter().any(|m| m.id == *id && m.trigger.is_some())).collect();
        for id in lost {
            self.triggers.remove(&id);
            if self.held.get(&id).is_some_and(|h| h.contains(&Holder::Trigger)) {
                let _ = self.macro_key(id, Holder::Trigger, false);
            }
        }
        let cfg = &self.config;
        self.held.retain(|id, _| cfg.macros.iter().any(|m| m.id == *id && m.hold));
    }

    /// Register the macros' hotkeys (on the tray's thread).
    fn sync_hotkeys(&mut self) {
        // Switched off (Settings → Features): none registered.
        let on = self.config.features.hotkeys;
        let with: Vec<(HotkeyFor, Hotkey)> = self
            .config
            .macros
            .iter()
            .filter_map(|m| m.hotkey.clone().map(|h| (HotkeyFor::Macro(m.id), h)))
            .chain(self.config.profiles.list.iter().filter_map(|p| p.hotkey.clone().map(|h| (HotkeyFor::Profile(p.id), h))))
            .filter(|_| on)
            .collect();
        let list: Vec<(u32, u32, String)> = with.iter().filter_map(|(_, h)| Some((h.modifiers(), key_code(&h.key)?, h.label()))).collect();
        if self.hotkey_map.iter().copied().eq(with.iter().map(|(id, _)| *id)) && self.hotkey_list == list {
            return;
        }
        self.hotkey_map = with.iter().map(|(id, _)| *id).collect();
        self.hotkey_list = list.clone();
        self.hotkey_errors.clear();
        // The tray forgets the keys held down: let go of what they hold.
        self.let_go_all(|h| h == Holder::Hotkey);
        match self.tray.as_ref() {
            Some(t) => t.set_hotkeys(list),
            None => {
                for id in &self.hotkey_map {
                    self.hotkey_errors.insert(*id, "hotkeys need the tray icon, which couldn't start".into());
                }
            }
        }
    }

    /// After a full engine restart: a running recording carries on into the
    /// same files (a short gap), unless the sample rate changed.
    fn recording_after_restart(&mut self) {
        let rate = self.engine.sample_rate();
        let Some(r) = self.recording.as_mut().filter(|r| r.is_active()) else { return };
        if r.sample_rate() == rate {
            let taps = r.reattach();
            if self.engine.record(taps) {
                info!("recording continues after the audio restart");
                return;
            }
            r.stop(Some("stopped: the audio engine didn't respond after restarting".into()));
        } else {
            r.stop(Some(format!("stopped: the sample rate changed to {} kHz", rate as f32 / 1000.0)));
        }
        info!("recording stopped by the audio restart");
    }

    fn check_defaults(&mut self, granted_now: bool) {
        let mut g = std::mem::take(&mut self.guard);
        let is_cable = |id: &str| self.is_cable_id(id);
        let name = |id: &str| self.device_name(id);
        let outcome = if granted_now {
            g.granted(&self.en, &is_cable, &name)
        } else {
            g.check(&self.en, &self.config.virtual_devices, &is_cable, &name)
        };
        self.guard = g;
        match outcome {
            Outcome::Nothing => {}
            Outcome::Restored(list) => {
                info!("kept default devices: {}", list.join(", "));
                self.pending_permission = None;
            }
            Outcome::NeedPermission(message) => {
                info!("asking for permission to restore default devices");
                self.pending_permission = Some(message.clone());
                let has_ui = self.clients.values().any(|c| c.name == "tidepool-ui");
                self.broadcast_windows(&Event::PermissionRequest { kind: PermissionKind::RestoreDefaultDevices, message });
                if !has_ui {
                    self.open_mixer();
                }
            }
        }
    }

    /// Plugin processes in line with the config, the sample rate and the
    /// main output's period.
    fn sync_plugins(&mut self) {
        let status = self.engine.status();
        self.period = status.outputs.iter().find(|o| o.clock_master).map(|o| o.period_frames).unwrap_or(0);
        self.plugins.sync(&self.config, self.engine.sample_rate(), self.period);
    }

    fn broadcast_plugins(&mut self) {
        self.last_plugin_status = Instant::now();
        let ev = Event::Plugins { plugins: self.plugins.statuses() };
        self.broadcast(&ev);
    }

    fn on_plugin(&mut self, msg: PluginMsg) {
        match msg {
            PluginMsg::Reply { effect, gen, msg } => match self.plugins.on_reply(effect, gen, msg) {
                Some(HubEvent::State(id, state)) => {
                    // The plugin's own settings: saved with the config (no
                    // command; clients don't need it).
                    if self.config.set_plugin_state(id, state) {
                        self.mark_dirty();
                    }
                }
                Some(HubEvent::Error(message)) => self.broadcast(&Event::Error { message }),
                None => {}
            },
            PluginMsg::ScanDone(list) => {
                self.plugins.scan_done(list);
                let ev = Event::PluginList { list: self.plugins.list() };
                self.broadcast(&ev);
            }
        }
    }

    /// The one path every change takes, whether from a client or the tray.
    fn apply_command(&mut self, command: Command) -> Result<(), String> {
        if let Command::SetFeature { feature: Feature::Recording, on: false } = command {
            if self.recording.as_ref().is_some_and(|r| r.is_active()) {
                return Err("stop the recording first, then switch recording off".into());
            }
        }
        self.config.apply(&command)?;
        self.rev += 1;
        if command.changes_cables() {
            self.sync_cables();
        }
        match &command {
            Command::SetDefaultsPermission { permission: Permission::Granted } => self.check_defaults(true),
            Command::SetDefaultsPermission { .. } => self.pending_permission = None,
            Command::SetAppDevicesPermission { permission: Permission::Granted } => {
                if let Some((pid, flow, device, _)) = self.pending_app_device.take() {
                    self.apply_app_device(pid, flow, device.as_deref());
                }
            }
            Command::SetAppDevicesPermission { .. } => self.pending_app_device = None,
            Command::SetFeature { feature: Feature::ApiClients, on } => self.other_apps(*on),
            Command::SetApiAccess { .. } | Command::ForgetApiApp { .. } => self.sync_app_access(),
            Command::SetFeature { feature: Feature::Hotkeys, .. } | Command::SetProfileHotkey { .. } => self.sync_hotkeys(),
            Command::SetFeature { feature: Feature::Midi, .. } | Command::AddMidiMapping { .. } | Command::SetMidiMapping { .. } | Command::RemoveMidiMapping { .. } => self.sync_midi(false),
            // Look again soon with the new rules.
            Command::SetProfileAuto { .. } | Command::SetFeature { feature: Feature::AutoProfiles, on: true } => self.last_auto = Instant::now() - Duration::from_secs(10),
            _ => {}
        }
        if command.changes_streams() {
            // Debounce: several quick structural edits = one rebuild.
            self.rebuild_at = Some(Instant::now() + Duration::from_millis(250));
        } else {
            self.engine.apply(&self.config, &command);
        }
        // Plugin effects: a parameter goes to the plugin; added, removed or
        // replaced plugins start or stop.
        if matches!(command, Command::AddMacro { .. } | Command::SetMacro { .. } | Command::RemoveMacro { .. } | Command::MoveMacro { .. }) {
            self.sync_hotkeys();
        }
        if let Command::SetEffectParam { effect, param, value, .. } = &command {
            if let Some(id) = tidepool_proto::effects::plugin_param_key(param) {
                self.plugins.set_param(*effect, id, *value as f64);
            }
        } else {
            self.sync_plugins();
        }
        self.mark_dirty();
        let rev = self.rev;
        self.broadcast(&Event::Applied { rev, command });
        self.update_tray();
        Ok(())
    }

    fn outputs_muted(&self) -> bool {
        let mut devs = self.config.buses.iter().filter(|b| matches!(b.output, BusOutput::Device { .. })).peekable();
        devs.peek().is_some() && devs.all(|b| b.mute)
    }

    fn mic_strips(&self) -> impl Iterator<Item = &tidepool_proto::model::StripConfig> {
        self.config.strips.iter().filter(|s| matches!(s.source, StripSource::Input { .. }))
    }

    fn mics_muted(&self) -> bool {
        let mut m = self.mic_strips().peekable();
        m.peek().is_some() && m.all(|s| s.mute)
    }

    fn update_tray(&self) {
        if let Some(t) = &self.tray {
            let st = self.engine.status();
            let failed = st.inputs.iter().chain(st.outputs.iter()).filter(|s| !s.ok).count();
            let tip = if failed > 0 {
                format!("Tidepool: {failed} device issue{}", if failed == 1 { "" } else { "s" })
            } else if self.outputs_muted() {
                "Tidepool: outputs muted".to_string()
            } else {
                format!("Tidepool: running at {} kHz", st.sample_rate as f32 / 1000.0)
            };
            t.update(self.outputs_muted(), self.mics_muted(), self.autostart_on, &tip);
        }
    }

    fn handle_tray(&mut self, action: TrayAction) {
        match action {
            TrayAction::OpenMixer => self.open_mixer(),
            TrayAction::ToggleOutputsMute => {
                let on = !self.outputs_muted();
                let ids: Vec<u32> =
                    self.config.buses.iter().filter(|b| matches!(b.output, BusOutput::Device { .. })).map(|b| b.id).collect();
                for bus in ids {
                    let _ = self.apply_command(Command::SetBusMute { bus, on });
                }
            }
            TrayAction::ToggleMicsMute => {
                let on = !self.mics_muted();
                let ids: Vec<u32> = self.mic_strips().map(|s| s.id).collect();
                for strip in ids {
                    let _ = self.apply_command(Command::SetMute { strip, on });
                }
            }
            TrayAction::RestartAudio => {
                self.full_restart = true;
                self.rebuild_at = Some(Instant::now());
            }
            TrayAction::ToggleAutostart => {
                let want = !self.autostart_on;
                match std::env::current_exe() {
                    Ok(exe) => {
                        if let Err(e) = autostart::set(want, &exe, self.custom_data_dir.as_deref()) {
                            warn!("changing start-with-Windows failed: {e}");
                        } else {
                            info!("start with Windows: {}", if want { "on" } else { "off" });
                        }
                    }
                    Err(e) => warn!("can't locate engine executable: {e}"),
                }
                self.autostart_on = autostart::is_enabled();
                self.update_tray();
            }
            TrayAction::Exit => self.shutdown = true,
            TrayAction::SessionEnding(why) => {
                info!("{}: closing", why.describe());
                self.session_end = Some(why);
                self.shutdown = true;
            }
            TrayAction::Hotkey(i) => {
                let r = match self.hotkey_map.get(i).copied() {
                    Some(HotkeyFor::Macro(id)) => self.macro_key(id, Holder::Hotkey, true),
                    Some(HotkeyFor::Profile(id)) => self.load_profile(id, Why::Hand),
                    None => Ok(()),
                };
                if let Err(message) = r {
                    warn!("hotkey: {message}");
                    self.broadcast(&Event::Error { message });
                }
            }
            TrayAction::HotkeyUp(i) => {
                if let Some(HotkeyFor::Macro(id)) = self.hotkey_map.get(i).copied() {
                    if let Err(message) = self.macro_key(id, Holder::Hotkey, false) {
                        warn!("hotkey: {message}");
                        self.broadcast(&Event::Error { message });
                    }
                }
            }
            TrayAction::HotkeysRegistered => {
                let errors = self.tray.as_ref().map(|t| t.hotkey_errors()).unwrap_or_default();
                self.hotkey_errors = self.hotkey_map.iter().zip(errors).filter_map(|(id, e)| e.map(|e| (*id, e))).collect();
                for e in self.hotkey_errors.values() {
                    warn!("hotkey: {e}");
                }
                let ev = Event::Status { status: self.status() };
                self.broadcast(&ev);
            }
        }
    }

    /// Show the window: raise it if one is connected, otherwise launch it.
    fn open_mixer(&mut self) {
        let ui_ids: Vec<ClientId> = self.clients.iter().filter(|(_, c)| c.own && c.name == "tidepool-ui").map(|(id, _)| *id).collect();
        if !ui_ids.is_empty() {
            for id in ui_ids {
                self.reply(id, Event::Activate);
            }
            return;
        }
        let Ok(exe) = std::env::current_exe() else { return };
        let ui = exe.with_file_name("tidepool.exe");
        let mut cmd = std::process::Command::new(&ui);
        if let Some(d) = &self.custom_data_dir {
            cmd.arg("--data-dir").arg(d);
        }
        if let Err(e) = cmd.spawn() {
            warn!("couldn't open the mixer window ({}): {e}", ui.display());
        }
    }

    fn handle_request(&mut self, id: ClientId, req: Request) {
        if let Some(message) = self.refusal(id, &req) {
            self.reply(id, Event::Error { message });
            return;
        }
        match req {
            Request::Hello { client, .. } => {
                let client: String = client.chars().take(64).collect();
                if let Some(c) = self.clients.get(&id).filter(|c| !c.own) {
                    // An app: what it may do; its name for the question.
                    c.send(access_event(&c.access));
                    if let Some(p) = c.program.clone() {
                        if let Some(r) = self.asking.iter_mut().find(|r| same_path(&r.path, &p)) {
                            if r.name != client {
                                r.name = client.clone();
                                self.broadcast_requests();
                            }
                        }
                    }
                }
                let notices = self.window_notices(false);
                if let Some(c) = self.clients.get_mut(&id) {
                    c.name = client;
                    if c.is_window() {
                        for ev in notices {
                            c.send(ev);
                        }
                        if let Some(ui) = self.profile_ui.clone() {
                            c.send(Event::ProfileUi { profile: self.config.profiles.active, ui: Some(ui) });
                        }
                        // The config couldn't be read at start: the first
                        // window to open says so (a banner).
                        if let Some(message) = self.store.take_notice() {
                            c.send(Event::Error { message });
                        }
                    }
                }
            }
            Request::GetState => self.reply(id, self.state_event()),
            Request::Command { command } => {
                if let Err(e) = self.apply_command(command) {
                    self.reply(id, Event::Error { message: e });
                }
            }
            Request::SubscribeMeters { hz } => {
                if let Some(c) = self.clients.get_mut(&id) {
                    c.meter_interval = (hz > 0).then(|| Duration::from_secs_f64(1.0 / hz.clamp(1, 60) as f64));
                    c.pending = None;
                }
            }
            Request::ListDevices => {
                self.refresh_devices();
                self.reply(id, Event::Devices { devices: self.devices.clone() });
            }
            Request::ListSessions => match sessions::list(&self.en) {
                Ok(s) => self.reply(id, Event::Sessions { sessions: s }),
                Err(e) => self.reply(id, Event::Error { message: format!("list sessions: {e}") }),
            },
            Request::SetSessionVolume { session, volume } => {
                let r = sessions::set_volume(&self.en, &session, volume);
                self.session_result(id, r);
            }
            Request::SetAppDevice { pid, flow, device_id } => match self.config.virtual_devices.app_devices_permission {
                Permission::Granted => self.apply_app_device(pid, flow, device_id.as_deref()),
                Permission::Denied => self.reply(
                    id,
                    Event::Error {
                        message: "changing apps' devices isn't allowed (Audio page → Permission to change apps' devices)".into(),
                    },
                ),
                Permission::Ask => {
                    let app = sessions::list(&self.en)
                        .ok()
                        .and_then(|l| l.into_iter().find(|s| s.pid == pid))
                        .map(|s| s.process_name)
                        .unwrap_or_else(|| format!("process {pid}"));
                    let target = device_id.as_deref().map(|d| self.device_name(d)).unwrap_or_else(|| "the Windows default".into());
                    let message = format!(
                        "Allow Tidepool to change which device apps use? It would make {app} use {target}, \
                         the same setting as Windows' \"App volume and device preferences\". Tidepool only does this when you ask for a specific app."
                    );
                    self.pending_app_device = Some((pid, flow, device_id, message.clone()));
                    self.broadcast_windows(&Event::PermissionRequest { kind: PermissionKind::ChangeAppDevices, message });
                }
            },
            Request::SetSessionMute { session, on } => {
                let r = sessions::set_mute(&self.en, &session, on);
                self.session_result(id, r);
            }
            Request::ListFactoryPresets => {
                let (effects, chains) = tidepool_proto::presets::factory_list();
                self.reply(id, Event::FactoryPresets { effects, chains });
            }
            Request::GetStats if !self.config.features.diagnostics => {
                self.reply(id, Event::Error { message: "diagnostics are switched off (Settings → Features)".into() });
            }
            Request::GetStats => {
                let t = Instant::now();
                let st = self.stats_for(id);
                self.diag_busy += t.elapsed();
                self.reply(id, Event::Stats(st));
            }
            Request::ListPlugins => self.reply(id, Event::PluginList { list: self.plugins.list() }),
            Request::ScanPlugins if !self.config.features.vst3 => {
                self.reply(id, Event::Error { message: "VST3 plugins are switched off (Settings → Features)".into() });
            }
            Request::ScanPlugins => {
                let folders = self.config.plugin_folders.clone();
                self.plugins.scan(&folders);
                let ev = Event::PluginList { list: self.plugins.list() };
                self.broadcast(&ev);
            }
            Request::OpenPluginEditor { effect } => {
                if let Err(message) = self.plugins.open_editor(effect) {
                    self.reply(id, Event::Error { message });
                }
            }
            Request::RestartPlugin { effect } => match self.plugins.restart(effect, self.period) {
                Ok(()) => self.broadcast_plugins(),
                Err(message) => self.reply(id, Event::Error { message }),
            },
            Request::GetCosts => {
                let costs = self.feature_costs();
                self.reply(id, Event::Costs { costs });
            }
            Request::SaveProfile { name, ui } => {
                if let Err(message) = self.save_profile(&name, ui) {
                    self.reply(id, Event::Error { message });
                }
            }
            Request::LoadProfile { profile } => {
                if let Err(message) = self.load_profile(profile, Why::Hand) {
                    self.reply(id, Event::Error { message });
                }
            }
            Request::DeleteProfile { profile } => {
                if let Err(message) = self.delete_profile(profile) {
                    self.reply(id, Event::Error { message });
                }
            }
            Request::ExportProfile { profile } => match self.export_profile(profile) {
                Ok((name, data)) => self.reply(id, Event::ProfileExport { profile, name, data }),
                Err(message) => self.reply(id, Event::Error { message }),
            },
            Request::ImportProfile { data } => {
                if let Err(message) = self.import_profile(&data) {
                    self.reply(id, Event::Error { message });
                }
            }
            Request::SetProfileUi { ui } => {
                self.profile_ui = Some(ui);
                if self.config.profiles.active.is_some() {
                    self.mark_dirty();
                }
            }
            Request::ListBackups => self.reply(id, Event::Backups { backups: self.profiles.list_backups() }),
            Request::BackUpNow => match self.profiles.back_up(&self.config, "by hand") {
                Ok(_) => self.reply(id, Event::Backups { backups: self.profiles.list_backups() }),
                Err(message) => self.reply(id, Event::Error { message }),
            },
            Request::RestoreBackup { name } => match self.restore_backup(&name) {
                Ok(()) => self.reply(id, Event::Backups { backups: self.profiles.list_backups() }),
                Err(message) => self.reply(id, Event::Error { message }),
            },
            Request::RestartAudio => {
                self.full_restart = true;
                self.rebuild_at = Some(Instant::now());
            }
            Request::Shutdown => self.shutdown = true,
            Request::StartRecording => match self.start_recording() {
                Ok(()) => {
                    let ev = Event::Status { status: self.status() };
                    self.broadcast(&ev);
                    self.update_tray();
                }
                Err(message) => self.reply(id, Event::Error { message }),
            },
            Request::StopRecording => {
                self.stop_recording();
                let ev = Event::Status { status: self.status() };
                self.broadcast(&ev);
                self.update_tray();
            }
            Request::RunMacro { id: macro_id } => {
                if let Err(message) = self.run_macro(macro_id, Holder::Client(id)) {
                    self.reply(id, Event::Error { message });
                }
            }
            Request::ListMidi => {
                self.sync_midi(true);
                let ev = self.midi_event();
                self.reply(id, ev);
            }
            Request::MidiLearn { on } => {
                if on && !self.config.features.midi {
                    self.reply(id, Event::Error { message: "MIDI is switched off (Settings → Features)".into() });
                } else {
                    self.midi_learner = on.then_some(id);
                    self.sync_midi(false);
                    self.broadcast_midi();
                }
            }
            Request::GetSummary => {
                let s = self.summary();
                self.reply(id, Event::Summary(s));
            }
            Request::SubscribeSummary { on } => {
                if let Some(c) = self.clients.get_mut(&id) {
                    // None inside: nothing sent yet, so the next look sends one.
                    c.summary = on.then_some(None);
                }
            }
            Request::PressMacro { id: macro_id, down } => {
                if let Err(message) = self.macro_key(macro_id, Holder::Client(id), down) {
                    self.reply(id, Event::Error { message });
                }
            }
        }
    }

    /// Settings → Features → Other apps: switched off, every app but
    /// Tidepool's own window is told why and disconnected.
    fn other_apps(&mut self, on: bool) {
        ipc::OTHER_APPS.store(on, std::sync::atomic::Ordering::Relaxed);
        if on {
            return;
        }
        let others: Vec<ClientId> = self.clients.iter().filter(|(_, c)| !c.own).map(|(id, _)| *id).collect();
        for id in others {
            self.reply(id, Event::Error { message: ipc::REFUSED.into() });
            self.clients.remove(&id);
            std::thread::spawn(move || ipc::disconnect(id));
            info!("disconnected app {id}: other apps were switched off");
        }
    }

    /// What each optional part costs now, measured from its threads and
    /// processes since the previous call (Settings → Features).
    fn feature_costs(&mut self) -> Vec<FeatureCost> {
        #[derive(Clone, Copy, Hash, PartialEq, Eq)]
        enum Part {
            Vst3,
            Network,
            Recording,
            Api,
        }
        let api: Vec<ClientId> = self.clients.iter().filter(|(_, c)| !c.own).map(|(id, _)| *id).collect();
        let procs: Vec<(Part, u32, windows::Win32::Foundation::HANDLE)> =
            self.plugins.processes().into_iter().map(|(pid, h)| (Part::Vst3, pid, h)).collect();
        let (usage, secs) = self.costs.measure(
            |name| {
                if name.starts_with("plugin ") || name == "plugin scan" {
                    Some(Part::Vst3)
                } else if name.starts_with("tp-vban") {
                    Some(Part::Network)
                } else if name.starts_with("tp-recorder") {
                    Some(Part::Recording)
                } else if ipc::client_of_thread(name).is_some_and(|id| api.contains(&id)) {
                    Some(Part::Api)
                } else {
                    None
                }
            },
            &procs,
        );
        let cores = self.cores as f64;
        let pct = |cpu: u64| if secs > 0.0 { (cpu as f64 / 1e7 / secs * 100.0 / cores) as f32 } else { 0.0 };
        let plural = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        let f = self.config.features.clone();
        let cost = |key: &str, part: Option<Part>, detail: String| {
            let u = part.and_then(|p| usage.get(&p)).cloned().unwrap_or_default();
            FeatureCost { feature: key.into(), cpu_pct: pct(u.cpu), memory: u.memory, threads: u.threads, processes: u.processes, detail }
        };
        let off = || "switched off".to_string();
        let plugins = self.plugins.statuses().len();
        let vb = &self.config.vban;
        let streams = vb.incoming.len() + vb.outgoing.len();
        // Streams a channel uses (only those have a thread).
        let in_use = vb.incoming.iter().filter(|i| self.config.strips.iter().any(|s| s.source == StripSource::Vban { stream: i.id })).count()
            + vb.outgoing.iter().filter(|o| self.config.buses.iter().any(|b| b.output == BusOutput::Vban { stream: o.id })).count();
        let recording = self.recording.as_ref().is_some_and(|r| r.is_active());
        let hotkeys = self.hotkey_list.len();
        let diag = self.diag_busy.saturating_sub(self.diag_reported);
        self.diag_reported = self.diag_busy;
        let watch = self.auto_busy.saturating_sub(self.auto_reported);
        self.auto_reported = self.auto_busy;
        let rules = self.config.profiles.list.iter().filter(|p| !p.auto.is_empty()).count();
        let trig = self.trig_busy.saturating_sub(self.trig_reported);
        self.trig_reported = self.trig_busy;
        let watched = self.config.macros.iter().filter(|m| m.trigger.is_some()).count();
        let midi = self.midi_busy.saturating_sub(self.midi_reported);
        self.midi_reported = self.midi_busy;
        let (mapped, open) = (self.config.midi.len(), self.midi.open_count());
        let mut v = vec![
            cost("vst3", Some(Part::Vst3), if !f.vst3 { off() } else if plugins == 0 { "no plugins in use".into() } else { format!("{} running", plural(plugins, "plugin", "plugins")) }),
            cost("network", Some(Part::Network), if !self.config.vban.enabled { off() } else if streams == 0 { "on, no streams".into() } else if in_use == 0 { format!("{} set up, none in use by a channel", plural(streams, "stream", "streams")) } else { format!("{} set up, {in_use} in use", plural(streams, "stream", "streams")) }),
            cost("recording", Some(Part::Recording), if !f.recording { off() } else if recording { "recording now".into() } else { "nothing runs until you record".into() }),
            cost("hotkeys", None, if !f.hotkeys { off() } else if hotkeys == 0 { "no hotkeys set".into() } else { format!("{} registered; Windows wakes the tray's thread only when one is pressed", plural(hotkeys, "hotkey", "hotkeys")) }),
            cost("api_clients", Some(Part::Api), if !f.api_clients { off() } else if api.is_empty() { "no apps connected".into() } else { format!("{} connected", plural(api.len(), "app", "apps")) }),
            cost("diagnostics", None, if !f.diagnostics { off() } else { "gathered only while the Diagnostics page is open".into() }),
            cost("auto_profiles", None, if !f.auto_profiles { off() } else if rules == 0 { "no profile switches on its own, so nothing is watched".into() } else { format!("looking at running apps and devices every 2 s for {}", plural(rules, "profile", "profiles")) }),
            cost("level_triggers", None, if !f.level_triggers { off() } else if watched == 0 { "no button has a level trigger, so no levels are read".into() } else { format!("reading levels 50 times a second for {}", plural(watched, "button", "buttons")) }),
            cost("midi", None, if !f.midi { off() } else if mapped == 0 && self.midi_learner.is_none() { "no controls mapped, so no controller is open".into() } else { format!("{} open for {}; looking for controllers every 2 s", plural(open, "controller", "controllers"), plural(mapped, "mapped control", "mapped controls")) }),
        ];
        // Statistics and the watcher run on the control thread: the time
        // they took.
        let share = |d: Duration| if secs > 0.0 { (d.as_secs_f64() / secs * 100.0 / cores) as f32 } else { 0.0 };
        for c in v.iter_mut() {
            match c.feature.as_str() {
                "diagnostics" => c.cpu_pct = share(diag),
                "auto_profiles" => c.cpu_pct = share(watch),
                "level_triggers" => c.cpu_pct = share(trig),
                "midi" => c.cpu_pct = share(midi),
                _ => {}
            }
        }
        v
    }

    /// The active profile's file follows the config (saved with it).
    fn save_active_profile(&self) {
        let Some(p) = self.config.profiles.active_info() else { return };
        if let Err(e) = self.profiles.write(p.id, &ProfileFile::of(&self.config, &p.name, self.profile_ui.clone())) {
            warn!("saving profile \"{}\" failed: {e}", p.name);
        }
    }

    /// One backup a day (at start, and checked hourly while running).
    fn daily_backup(&mut self) {
        if self.profiles.newest_backup_age().is_none_or(|age| age >= BACKUP_EVERY) {
            match self.profiles.back_up(&self.config, "daily") {
                Ok(name) => info!("backed up the setup and profiles ({name})"),
                Err(e) => warn!("{e}"),
            }
        }
    }

    /// Replace the config with another setup (a profile, a backup) without
    /// a click: the mixer fades out, the new one fades in.
    fn switch_config(&mut self, next: MixerConfig, ui: Option<serde_json::Value>) {
        let apps_were = self.config.features.api_clients;
        self.config = next;
        // Held buttons and level watches belong to the setup before.
        self.held.clear();
        self.triggers.clear();
        self.rev += 1;
        self.engine.fade_next();
        self.switch_fade = true;
        self.rebuild_at = Some(Instant::now());
        if self.config.features.api_clients != apps_were {
            self.other_apps(self.config.features.api_clients);
        }
        self.sync_hotkeys();
        self.midi_down.clear();
        self.midi_sent.clear();
        self.sync_midi(false);
        self.mark_dirty();
        self.profile_ui = ui.clone();
        let ev = self.state_event();
        self.broadcast(&ev);
        self.broadcast(&Event::ProfileUi { profile: self.config.profiles.active, ui });
        self.update_tray();
    }

    /// Switch to a profile: the active one is saved first.
    fn load_profile(&mut self, id: ProfileId, why: Why) -> Result<(), String> {
        let name = self.config.profiles.get(id).map(|p| p.name.clone()).ok_or_else(|| format!("no profile {id}"))?;
        if why == Why::Hand {
            self.auto.by_hand();
        }
        if self.config.profiles.active == Some(id) {
            if why == Why::Hand && self.auto_reason.take().is_some() {
                let ev = Event::Status { status: self.status() };
                self.broadcast(&ev);
            }
            return Ok(());
        }
        if self.recording_active() {
            return Err("stop the recording first, then switch profiles".into());
        }
        let file = self.profiles.read(id).map_err(|e| format!("profile \"{name}\": {e}"))?;
        self.save_active_profile();
        let mut next = self.config.with_setup(&file.setup);
        next.profiles.active = Some(id);
        self.auto_reason = match &why {
            Why::Auto(r) => Some(r.clone()),
            _ => None,
        };
        info!("switched to profile \"{name}\"{}", match &why {
            Why::Hand => String::new(),
            Why::Auto(r) => format!(" ({r})"),
            Why::Back => " (back after an automatic switch)".into(),
        });
        self.switch_config(next, file.ui);
        Ok(())
    }

    /// The setup now, as a new profile (the active one from now on).
    fn save_profile(&mut self, name: &str, ui: Option<serde_json::Value>) -> Result<(), String> {
        self.save_active_profile();
        let mut profiles = self.config.profiles.clone();
        let id = profiles.add(name)?;
        let name = profiles.get(id).map(|p| p.name.clone()).unwrap_or_default();
        let ui = ui.or_else(|| self.profile_ui.clone());
        self.profiles.write(id, &ProfileFile::of(&self.config, &name, ui.clone()))?;
        profiles.active = Some(id);
        self.config.profiles = profiles;
        self.profile_ui = ui;
        self.auto.by_hand();
        self.auto_reason = None;
        self.rev += 1;
        self.mark_dirty();
        info!("saved profile \"{name}\"");
        let ev = self.state_event();
        self.broadcast(&ev);
        Ok(())
    }

    /// Delete a profile and its file, after a backup. The setup in use
    /// stays as it is; if it was the active profile, none is active.
    fn delete_profile(&mut self, id: ProfileId) -> Result<(), String> {
        let name = self.config.profiles.get(id).map(|p| p.name.clone()).ok_or_else(|| format!("no profile {id}"))?;
        self.save_active_profile();
        self.profiles.back_up(&self.config, &format!("before deleting \"{name}\"")).map_err(|e| format!("{e}, so nothing was deleted"))?;
        self.config.profiles.list.retain(|p| p.id != id);
        if self.config.profiles.active == Some(id) {
            self.config.profiles.active = None;
            self.auto_reason = None;
        }
        self.profiles.delete(id);
        self.rev += 1;
        self.mark_dirty();
        self.sync_hotkeys();
        info!("deleted profile \"{name}\"");
        let ev = self.state_event();
        self.broadcast(&ev);
        Ok(())
    }

    /// A profile as an exported file's text (the active one as it is now).
    fn export_profile(&self, id: ProfileId) -> Result<(String, String), String> {
        let name = self.config.profiles.get(id).map(|p| p.name.clone()).ok_or_else(|| format!("no profile {id}"))?;
        let mut file = if self.config.profiles.active == Some(id) {
            ProfileFile::of(&self.config, &name, self.profile_ui.clone())
        } else {
            self.profiles.read(id)?
        };
        file.name = name.clone();
        let data = serde_json::to_string_pretty(&file).map_err(|e| e.to_string())?;
        Ok((name, data))
    }

    /// Add a profile from an exported file (not switched to).
    fn import_profile(&mut self, data: &str) -> Result<(), String> {
        let file = ProfileFile::parse(data)?;
        let setup = self.config.fit_import(&file)?;
        let merged = self.config.with_setup(&setup);
        let mut profiles = self.config.profiles.clone();
        let name = profiles.free_name(&file.name);
        let id = profiles.add(&name)?;
        self.profiles.write(id, &ProfileFile::of(&merged, &name, file.ui))?;
        self.config.profiles = profiles;
        // Its ids are taken from now on.
        self.config.next_id = self.config.next_id.max(merged.next_id);
        self.rev += 1;
        self.mark_dirty();
        info!("imported profile \"{name}\"");
        let ev = self.state_event();
        self.broadcast(&ev);
        Ok(())
    }

    /// Put a backup's profiles and setup back, after backing up now.
    fn restore_backup(&mut self, name: &str) -> Result<(), String> {
        if self.recording_active() {
            return Err("stop the recording first, then restore".into());
        }
        let b = self.profiles.read_backup(name)?;
        self.save_active_profile();
        self.profiles.back_up(&self.config, "before restoring a backup").map_err(|e| format!("{e}, so nothing was restored"))?;
        for p in &self.config.profiles.list {
            if !b.config.profiles.list.iter().any(|q| q.id == p.id) {
                self.profiles.delete(p.id);
            }
        }
        for (id, f) in &b.profiles {
            self.profiles.write(*id, f)?;
        }
        let mut next = self.config.with_setup(&b.config);
        next.profiles = b.config.profiles.clone();
        next.presets = b.config.presets.clone();
        next.sanitize();
        let ui = next.profiles.active.and_then(|a| b.profiles.get(&a)).and_then(|f| f.ui.clone());
        self.auto.by_hand();
        self.auto_reason = None;
        info!("restored the backup {name}");
        self.switch_config(next, ui);
        Ok(())
    }

    /// Automatic switching: which profile the rules pick now (running apps,
    /// devices present), and a switch when that changes. Not while
    /// recording: it waits until the recording ends.
    fn check_auto(&mut self) {
        if !self.config.features.auto_profiles || !self.config.profiles.any_auto() {
            self.auto.reset();
            return;
        }
        if self.recording_active() {
            return;
        }
        let t = Instant::now();
        let running = crate::profiles::running_apps();
        let devices: Vec<String> = self.devices.iter().filter(|d| d.cable.is_none()).map(|d| d.name.clone()).collect();
        let wanted = self.config.profiles.wanted(&running, &devices);
        let reason = wanted.and_then(|w| self.config.profiles.get(w)).and_then(|p| p.auto.reason(&running, &devices));
        self.auto_busy += t.elapsed();
        let Some(to) = self.auto.step(wanted, self.config.profiles.active) else { return };
        let why = if Some(to) == wanted { Why::Auto(reason.unwrap_or_default()) } else { Why::Back };
        if let Err(message) = self.load_profile(to, why) {
            warn!("automatic profile switch: {message}");
            self.broadcast(&Event::Error { message });
        }
    }

    fn session_result(&mut self, id: ClientId, r: windows::core::Result<bool>) {
        match r {
            Ok(true) => {
                if let Ok(s) = sessions::list(&self.en) {
                    self.broadcast(&Event::Sessions { sessions: s });
                }
            }
            Ok(false) => self.reply(id, Event::Error { message: "no such session".into() }),
            Err(e) => self.reply(id, Event::Error { message: format!("session: {e}") }),
        }
    }

    fn stats_for(&mut self, id: ClientId) -> EngineStats {
        let raw = self.engine.raw_stats();
        let now = Instant::now();
        let mem = procstats::memory();
        let cpu_one = self.cpu.sample();
        let mut st = EngineStats {
            blocks: raw.blocks,
            input_underruns: raw.underruns,
            input_overruns: raw.overruns,
            output_glitches: raw.glitches,
            engine_working_set_bytes: mem.working_set,
            engine_private_bytes: mem.private_bytes,
            engine_cpu_pct_one_core: cpu_one,
            engine_cpu_pct_total: cpu_one / self.cores,
            engine_threads: procstats::thread_count(),
            max_block_us: raw.max_ns as f32 / 1000.0,
            ..Default::default()
        };
        let sr = self.engine.sample_rate() as f64;
        if let Some(c) = self.clients.get_mut(&id) {
            if let Some((_, prev)) = &c.last_stats {
                let blocks = raw.blocks.saturating_sub(prev.blocks).max(1);
                let busy = raw.busy_ns.saturating_sub(prev.busy_ns) as f64;
                let frames = raw.frames.saturating_sub(prev.frames) as f64;
                let budget_ns = frames / sr * 1e9;
                st.avg_block_us = (busy / blocks as f64 / 1000.0) as f32;
                st.dsp_load_pct = if budget_ns > 0.0 { (busy / budget_ns * 100.0) as f32 } else { 0.0 };
            }
            c.last_stats = Some((now, raw));
        }
        st
    }

    fn handle_device(&mut self, change: DeviceChange) {
        info!("device change: {change:?}");
        self.refresh_devices();
        if self.cables.resolve_endpoints(&self.devices) {
            // A cable's endpoints appeared or went away: loopback taps
            // need them, and cable endpoints must be marked before anything
            // follows the Windows default.
            self.refresh_devices();
            self.rebuild_at = Some(Instant::now() + Duration::from_millis(300));
        }
        self.check_defaults(false);
        self.last_auto = Instant::now() - Duration::from_secs(10);
        let ev = Event::Devices { devices: self.devices.clone() };
        self.broadcast(&ev);
        self.retry_budget = 3;
        let status = self.engine.status();
        let any_failed = status.inputs.iter().chain(status.outputs.iter()).any(|s| !s.ok);
        let follows_default = |flow: Flow| match flow {
            Flow::Render => self.config.buses.iter().any(|b| b.output.is_default_device()),
            Flow::Capture => self.config.strips.iter().any(|s| matches!(&s.source, StripSource::Input { device_id: None, .. })),
        };
        let needs = match change {
            // Only if the device "default" streams should use actually
            // changed: a switch to one of Tidepool's cables keeps them on
            // the previous device (loop protection), so it needs no rebuild.
            DeviceChange::DefaultChanged(flow) => follows_default(flow) && self.default_moved(flow, &status),
            _ => any_failed,
        };
        if needs {
            self.rebuild_at = Some(Instant::now() + Duration::from_millis(500));
        }
    }

    fn next_wake(&self) -> Instant {
        let now = Instant::now();
        let mut wake = now + Duration::from_secs(1);
        for c in self.clients.values() {
            if let Some(iv) = c.meter_interval {
                wake = wake.min(c.last_meter + iv);
            }
            if let Some(t) = c.missed.get() {
                wake = wake.min(t);
            }
        }
        if let Some(t) = self.cables.next_wake() {
            wake = wake.min(t);
        }
        if let Some(t) = self.rebuild_at {
            wake = wake.min(t);
        }
        if let Some(t) = self.save_at {
            wake = wake.min(t);
        }
        if self.plugins.has_plugins() {
            wake = wake.min(now + Duration::from_millis(100));
        }
        if self.config.features.auto_profiles && self.config.profiles.any_auto() {
            wake = wake.min(self.last_auto + Duration::from_secs(2));
        }
        if let Some(t) = self.runs.iter().map(|r| r.at).min() {
            wake = wake.min(t);
        }
        if self.triggers_on() {
            wake = wake.min(self.last_meter_take + TRIGGER_EVERY);
        }
        if self.midi_wanted() {
            wake = wake.min(self.last_midi_scan + Duration::from_secs(2));
        }
        wake
    }

    fn tick(&mut self) {
        if self.cables.tick() {
            let mut g = std::mem::take(&mut self.guard);
            g.before_attach(&self.en, &|id| self.is_cable_id(id));
            self.guard = g;
        }
        let now = Instant::now();
        if self.rebuild_at.is_some_and(|t| now >= t) {
            self.rebuild_at = None;
            let full = std::mem::take(&mut self.full_restart);
            let (ports, defaults) = (self.cables.ports(), self.default_override());
            if !full && self.engine.update(&self.config, &ports, &defaults) {
                info!("updated audio streams (unchanged ones kept running)");
            } else {
                info!("restarting all audio streams");
                if self.switch_fade {
                    // A profile switch that needs new streams: fade out,
                    // then the new engine fades in.
                    self.engine.fade_out();
                    std::thread::sleep(Duration::from_millis(30));
                }
                self.engine.stop();
                self.engine = if self.switch_fade {
                    Engine::start_faded(&self.config, self.ev_tx.clone(), &self.cables.ports(), &self.default_override())
                } else {
                    self.start_engine()
                };
                self.recording_after_restart();
            }
            self.switch_fade = false;
            // Give devices a moment to open before reporting status.
            std::thread::sleep(Duration::from_millis(50));
            // Plugins follow a new sample rate or period.
            self.sync_plugins();
            let ev = self.state_event();
            self.broadcast(&ev);
            self.update_tray();
        }
        // Plugin processes: watch them, save their state, report changes.
        if self.plugins.has_plugins() {
            self.plugins.tick(self.period);
        }
        if now >= self.last_plugin_status + Duration::from_millis(100) && self.plugins.take_changed() {
            self.broadcast_plugins();
        }
        // Latency compensation follows effects switched on and off.
        if now >= self.last_align + Duration::from_millis(500) {
            self.last_align = now;
            self.engine.align(&self.config);
        }
        // While recording, the status (length, file sizes) once a second;
        // once more when a recording ends by itself (disk full, ...).
        let rec_active = self.recording.as_ref().is_some_and(|r| r.is_active());
        if (rec_active && now >= self.last_rec_status + Duration::from_secs(1)) || (self.rec_reported_active && !rec_active) {
            self.last_rec_status = now;
            if self.rec_reported_active && !rec_active {
                if let Some(m) = self.recording.as_ref().and_then(|r| r.status().message) {
                    info!("recording ended: {m}");
                }
            }
            self.rec_reported_active = rec_active;
            let ev = Event::Status { status: self.status() };
            self.broadcast(&ev);
        }
        if self.save_at.is_some_and(|t| now >= t) {
            self.save_at = None;
            self.last_save = Some(now);
            if let Err(e) = self.store.save(&self.config) {
                warn!("saving config failed: {e}");
            }
            self.save_active_profile();
        }
        if now >= self.last_auto + Duration::from_secs(2) {
            self.last_auto = now;
            self.check_auto();
        }
        if now >= self.last_backup_check + Duration::from_secs(3600) {
            self.last_backup_check = now;
            self.daily_backup();
        }
        // MIDI: look for controllers plugged in or out every 2 s while any
        // is wanted; feedback when something changed.
        if self.midi_wanted() && now >= self.last_midi_scan + Duration::from_secs(2) {
            self.last_midi_scan = now;
            self.sync_midi(true);
        }
        if self.midi.has_outputs() && (self.rev != self.feedback_rev || self.feedback_due) {
            self.feedback_rev = self.rev;
            self.feedback_due = false;
            self.send_midi_feedback();
        }
        // Macro sequences whose wait is over; holds and level watches that
        // no longer apply.
        self.resume_runs(now);
        self.tidy_holds();
        // Clients that missed messages, before this round's meter frames
        // take the room in their queues.
        self.resync(now);
        // Meters: take once, for level triggers and to merge into every
        // subscriber's pending frame, sending to those that are due.
        let subscribed = self.clients.values().any(|c| c.meter_interval.is_some());
        let triggers = self.triggers_on();
        let since = now.duration_since(self.last_meter_take);
        if (subscribed && since >= Duration::from_millis(15)) || (triggers && since >= TRIGGER_EVERY) {
            self.last_meter_take = now;
            let t0 = Instant::now();
            let frame = self.engine.meters();
            if triggers {
                self.check_triggers(&frame, since);
                self.trig_busy += t0.elapsed();
            }
            for c in self.clients.values_mut() {
                if let Some(iv) = c.meter_interval {
                    merge_frame(&mut c.pending, &frame);
                    if now >= c.last_meter + iv {
                        c.last_meter = now;
                        if let Some(p) = c.pending.take() {
                            // Full queue = slow client: skip this frame.
                            let _ = c.tx.try_send(Event::Meters(p));
                        }
                    }
                }
            }
        }
    }

    pub fn run(mut self, rx: Receiver<Ctl>) {
        while !self.shutdown {
            let timeout = self.next_wake().saturating_duration_since(Instant::now());
            match rx.recv_timeout(timeout) {
                Ok(Ctl::Connected { id, tx, own, program }) => {
                    let _ = tx.try_send(Event::Hello {
                        server: "tidepool-engine".into(),
                        protocol: PROTOCOL_VERSION,
                        version: env!("CARGO_PKG_VERSION").into(),
                    });
                    self.clients.insert(
                        id,
                        Client {
                            name: String::new(),
                            own,
                            access: if own { Access::Own } else { self.access_for(program.as_deref()) },
                            program,
                            summary: None,
                            tx,
                            meter_interval: None,
                            last_meter: Instant::now(),
                            pending: None,
                            last_stats: None,
                            missed: Cell::new(None),
                        },
                    );
                    if !own {
                        self.app_connected(id);
                    }
                }
                Ok(Ctl::Gone(id)) => {
                    self.clients.remove(&id);
                    self.let_go_all(|h| h == Holder::Client(id));
                    if self.midi_learner == Some(id) {
                        self.midi_learner = None;
                        self.sync_midi(false);
                        self.broadcast_midi();
                    }
                }
                Ok(Ctl::Request { id, req }) => self.handle_request(id, req),
                Ok(Ctl::Engine(EngineEvent::StreamFailed { name, error })) => {
                    warn!("stream '{name}' failed: {error}");
                    if self.retry_budget > 0 {
                        self.retry_budget -= 1;
                        self.rebuild_at.get_or_insert(Instant::now() + Duration::from_secs(2));
                    }
                    let ev = Event::Status { status: self.status() };
                    self.broadcast(&ev);
                    self.update_tray();
                }
                Ok(Ctl::Device(change)) => self.handle_device(change),
                Ok(Ctl::Tray(action)) => self.handle_tray(action),
                Ok(Ctl::Cable(ev)) => {
                    self.cables.on_event(ev);
                    let ev = Event::Status { status: self.status() };
                    self.broadcast(&ev);
                }
                Ok(Ctl::Plugin(msg)) => self.on_plugin(msg),
                Ok(Ctl::Midi { device, msg }) => self.on_midi(&device, msg),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.tick();
            self.push_summaries();
        }

        // Tell windows this is deliberate so they close instead of
        // restarting the engine, then give the writers a moment to flush.
        let closing = Instant::now();
        self.broadcast(&Event::ShuttingDown);
        let note = self
            .session_end
            .map_or("stopped: Tidepool was closed", SessionEnd::recording_note);
        if let Some(r) = self.recording.as_mut() {
            if r.is_active() {
                r.stop(Some(note.into()));
                info!("recording finished ({note})");
            }
            r.join();
        }
        // Plugins with unsaved changes: their state first (briefly).
        if self.plugins.request_dirty_states() > 0 {
            let end = Instant::now() + Duration::from_secs(1);
            while self.plugins.awaiting_states() {
                match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                    Ok(Ctl::Plugin(msg)) => self.on_plugin(msg),
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        }
        self.plugins.shutdown();
        self.midi.close_all();
        std::thread::sleep(Duration::from_millis(100));
        self.engine.stop();
        self.cables.shutdown();
        if let Err(e) = self.store.save(&self.config) {
            warn!("saving config failed: {e}");
        }
        self.save_active_profile();
        if let Some(why) = self.session_end {
            // Windows waits for this before it ends the session, and may
            // end the process right after: log first.
            info!(
                "closed for the session end in {} ms ({})",
                closing.elapsed().as_millis(),
                why.describe()
            );
            if let Some(t) = &self.tray {
                t.session_closed();
            }
        }
        drop(self.tray.take());
    }
}

impl Server {
    /// Change one app's device (permission already given).
    fn apply_app_device(&mut self, pid: u32, flow: Flow, device_id: Option<&str>) {
        match tidepool_engine::win::approuting::set_app_device(pid, flow, device_id) {
            Ok(()) => {
                info!("app {pid} now uses {}", device_id.map(|d| self.device_name(d)).unwrap_or_else(|| "the Windows default".into()));
                if let Ok(s) = sessions::list(&self.en) {
                    self.broadcast(&Event::Sessions { sessions: s });
                }
            }
            Err(e) => {
                warn!("changing app {pid}'s device failed: {e}");
                self.broadcast(&Event::Error { message: format!("couldn't change the app's device: {e}") });
            }
        }
    }
}

/// The user's Music folder, "Tidepool Recordings".
fn default_recordings_folder() -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Music, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Music, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(|s| PathBuf::from(s).join("Tidepool Recordings"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(queue: usize) -> (Client, Receiver<Event>) {
        let (tx, rx) = mpsc::sync_channel(queue);
        let c = Client {
            name: "tidepool-ui".into(),
            own: true,
            program: None,
            access: Access::Own,
            summary: None,
            tx,
            meter_interval: None,
            last_meter: Instant::now(),
            pending: None,
            last_stats: None,
            missed: Cell::new(None),
        };
        (c, rx)
    }

    #[test]
    fn a_full_queue_marks_the_client_for_the_whole_state_again() {
        let (c, rx) = window(2);
        assert!(c.is_window());
        assert!(c.send(Event::Activate) && c.send(Event::Activate));
        assert_eq!(c.missed.get(), None, "room for both");
        // Full: still connected, but it has missed something.
        assert!(c.send(Event::Activate));
        let first = c.missed.get().expect("marked");
        assert!(c.send(Event::Activate));
        assert_eq!(c.missed.get(), Some(first), "the first miss counts");
        // Reading makes room again.
        assert_eq!(rx.try_iter().count(), 2);
        assert!(c.tx.try_send(Event::Activate).is_ok());
        // Gone.
        drop(rx);
        assert!(!c.send(Event::Activate));
    }

    #[test]
    fn a_change_is_saved_at_once_after_a_quiet_second() {
        let t0 = Instant::now();
        let ms = |n| Duration::from_millis(n);
        assert_eq!(save_due(None, t0), t0, "the first change");
        assert_eq!(save_due(Some(t0), t0 + ms(1500)), t0 + ms(1500), "quiet for a second: at once");
        assert_eq!(save_due(Some(t0), t0 + ms(300)), t0 + ms(1000), "soon after a save: a second after it");
    }
}
