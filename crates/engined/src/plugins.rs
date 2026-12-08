//! VST3 plugin effects, service side: one `tidepool-plugin` process per
//! plugin effect, started, watched and restarted here; scanning for
//! plugins; keeping each plugin's state in the config.
//!
//! The audio side is `tidepool_engine::plugins`: each effect's link gets a
//! fresh shared-memory channel per process, and is marked running once the
//! process has loaded the plugin and primed the channel. A process that
//! exits, stops answering the audio (no heartbeat while audio flows), or
//! takes too long to load is stopped; it's restarted up to three times a
//! minute, then left stopped (the effect passes audio through) until the
//! user restarts it.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command as Process, Stdio};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tidepool_engine::plugins::{self, Channel, PluginLink};
use tidepool_engine::MAX_BLOCK;
use tidepool_plugipc::{FromHost, ScanResult, ToHost};
use tidepool_proto::effects::{EffectKind, PluginParams, PluginState};
use tidepool_proto::ipc::{PluginEntry, PluginList, PluginParam, PluginProblem, PluginRun, PluginStatus};
use tidepool_proto::model::MixerConfig;

use crate::server::Ctl;
use crate::{info, warn};

/// The test plugin linked into `tidepool-plugin` (listed when the
/// TIDEPOOL_TEST_PLUGIN environment variable is set).
pub const BUILTIN_TEST: &str = "builtin:test-gain";

const RESTARTS_PER_MINUTE: usize = 3;
const LOAD_TIMEOUT: Duration = Duration::from_secs(20);
const HANG_TIMEOUT: Duration = Duration::from_secs(2);
/// No block through a plugin for this long: no audio, so it can't be judged
/// hung (longer than any audio block).
const IDLE_AFTER: Duration = Duration::from_millis(250);
const SCAN_TIMEOUT: Duration = Duration::from_secs(20);
/// Edits settle this long before the plugin's state is fetched and saved.
const STATE_DELAY: Duration = Duration::from_secs(1);

pub enum PluginMsg {
    /// A reply from process `gen` of plugin effect `effect`.
    Reply { effect: u32, gen: u64, msg: FromHost },
    ScanDone(PluginList),
}

/// What the server should do after a plugin message.
pub enum HubEvent {
    /// Store this state in the config (it's saved with it).
    State(u32, PluginState),
    /// Tell the user.
    Error(String),
}

struct Proc {
    gen: u64,
    child: Child,
    stdin: Option<ChildStdin>,
    /// Our own view of the channel: the heartbeat and the plugin's latency.
    monitor: Option<Channel>,
    prefill: usize,
    sample_rate: u32,
    started: Instant,
    beats: u64,
    beat_seen: Instant,
    /// Blocks through its link (processed or late), and when that last moved.
    flow: u64,
    flow_seen: Instant,
}

impl Proc {
    fn send(&mut self, m: &ToHost) {
        if let Some(s) = self.stdin.as_mut() {
            if writeln!(s, "{}", m.line()).and_then(|_| s.flush()).is_err() {
                self.stdin = None;
            }
        }
    }

    fn stop(mut self) {
        self.send(&ToHost::Quit);
        drop(self.stdin.take());
        // Give it a moment to close the plugin properly, off this thread.
        std::thread::spawn(move || {
            let end = Instant::now() + Duration::from_secs(2);
            while Instant::now() < end {
                if let Ok(Some(_)) = self.child.try_wait() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        });
    }
}

struct Slot {
    plugin: PluginParams,
    link: Arc<PluginLink>,
    proc: Option<Proc>,
    status: PluginStatus,
    /// The state the process was started with or last reported.
    state: Option<PluginState>,
    restarts: Vec<Instant>,
    retry_at: Option<Instant>,
    state_dirty: Option<Instant>,
    awaiting_state: bool,
}

impl Slot {
    fn same_plugin(&self, p: &PluginParams) -> bool {
        self.plugin.path == p.path && self.plugin.class_id == p.class_id
    }
}

pub struct PluginHub {
    exe: PathBuf,
    cache: PathBuf,
    tx: Sender<Ctl>,
    slots: HashMap<u32, Slot>,
    next_gen: u64,
    list: PluginList,
    changed: bool,
    sample_rate: u32,
    #[cfg(windows)]
    job: Option<job::Job>,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The standard VST3 folders: all users', then this user's.
pub fn standard_folders() -> Vec<String> {
    let mut v = Vec::new();
    if let Ok(c) = std::env::var("CommonProgramFiles") {
        v.push(Path::new(&c).join("VST3").display().to_string());
    }
    if let Ok(l) = std::env::var("LOCALAPPDATA") {
        v.push(Path::new(&l).join("Programs").join("Common").join("VST3").display().to_string());
    }
    v
}

/// .vst3 files and bundles under `dir` (bundles aren't searched inside).
fn find_vst3(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        let is_vst3 = p.extension().is_some_and(|x| x.eq_ignore_ascii_case("vst3"));
        let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_vst3 {
            out.push(p);
        } else if is_dir && depth > 0 {
            find_vst3(&p, depth - 1, out);
        }
    }
}

/// Run `tidepool-plugin --scan <path>` (a plugin that crashes or hangs while
/// loading takes only that process with it).
fn scan_one(exe: &Path, path: &str) -> ScanResult {
    let failed = |error: String| ScanResult { path: path.to_string(), classes: Vec::new(), error: Some(error) };
    let mut child = match no_window(Process::new(exe)).args(["--scan", path]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() {
        Ok(c) => c,
        Err(e) => return failed(format!("couldn't run the plugin host: {e}")),
    };
    let mut stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(o) = stdout.as_mut() {
            let _ = o.read_to_string(&mut s);
        }
        s
    });
    let end = Instant::now() + SCAN_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let text = reader.join().unwrap_or_default();
    match status {
        None => failed("it didn't finish loading (stopped after 20 s)".into()),
        Some(s) => match text.lines().rev().find_map(|l| serde_json::from_str::<ScanResult>(l).ok()) {
            Some(r) => r,
            None if !s.success() => failed("it crashed while loading".into()),
            None => failed("it didn't say what's in it".into()),
        },
    }
}

#[cfg(windows)]
fn no_window(mut p: Process) -> Process {
    use std::os::windows::process::CommandExt;
    p.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    p
}

#[cfg(not(windows))]
fn no_window(p: Process) -> Process {
    p
}

fn to_param(p: tidepool_plugipc::ParamInfo) -> PluginParam {
    PluginParam { id: p.id, title: p.title, units: p.units, steps: p.steps, default: p.default, value: p.value, text: p.text }
}

fn ipc_state(s: &PluginState) -> tidepool_plugipc::PluginState {
    tidepool_plugipc::PluginState { component: s.component.clone(), controller: s.controller.clone() }
}

impl PluginHub {
    pub fn new(data_dir: &Path, tx: Sender<Ctl>) -> PluginHub {
        let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("tidepool-plugin.exe"))).unwrap_or_else(|| PathBuf::from("tidepool-plugin.exe"));
        let cache = data_dir.join("plugins.json");
        let list = std::fs::read_to_string(&cache).ok().and_then(|t| serde_json::from_str::<PluginList>(&t).ok()).unwrap_or_default();
        PluginHub {
            exe,
            cache,
            tx,
            slots: HashMap::new(),
            next_gen: 1,
            list: PluginList { scanning: false, ..list },
            changed: false,
            sample_rate: 48_000,
            #[cfg(windows)]
            job: job::Job::new(),
        }
    }

    pub fn list(&self) -> PluginList {
        self.list.clone()
    }

    pub fn statuses(&self) -> Vec<PluginStatus> {
        let mut v: Vec<PluginStatus> = self.slots.values().map(|s| s.status.clone()).collect();
        v.sort_by_key(|s| s.effect);
        v
    }

    /// Status changed since the last call.
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    pub fn has_plugins(&self) -> bool {
        !self.slots.is_empty()
    }

    /// The plugin processes running now (id and handle), for measuring
    /// what they cost (Settings → Features). Handles stay ours.
    #[cfg(windows)]
    pub fn processes(&self) -> Vec<(u32, windows::Win32::Foundation::HANDLE)> {
        use std::os::windows::io::AsRawHandle;
        self.slots
            .values()
            .filter_map(|s| s.proc.as_ref())
            .map(|p| (p.child.id(), windows::Win32::Foundation::HANDLE(p.child.as_raw_handle())))
            .collect()
    }

    /// Bring the processes in line with the config: start plugins that
    /// were added, stop removed ones, restart ones whose plugin, state (a
    /// preset was loaded) or sample rate changed. `period`: the main
    /// output's period, frames (sizes the hand-over buffer).
    pub fn sync(&mut self, config: &MixerConfig, sample_rate: u32, period: u32) {
        self.sample_rate = sample_rate;
        // VST3 switched off (Settings → Features): no plugin runs, and
        // plugin effects pass audio through.
        let want: Vec<(u32, PluginParams)> = config
            .all_effects()
            .filter(|_| config.features.vst3)
            .filter_map(|(_, e)| match &e.kind {
                EffectKind::Plugin(p) => Some((e.id, p.clone())),
                _ => None,
            })
            .collect();
        let ids: Vec<u32> = want.iter().map(|(id, _)| *id).collect();
        plugins::retain(&ids);
        let gone: Vec<u32> = self.slots.keys().copied().filter(|id| !ids.contains(id)).collect();
        for id in gone {
            if let Some(mut s) = self.slots.remove(&id) {
                s.link.set_running(false);
                if let Some(p) = s.proc.take() {
                    p.stop();
                }
                self.changed = true;
            }
        }
        for (id, p) in want {
            let restart = match self.slots.get(&id) {
                None => true,
                Some(s) => !s.same_plugin(&p) || s.state != p.state || s.proc.as_ref().is_some_and(|pr| pr.sample_rate != sample_rate),
            };
            if !restart {
                continue;
            }
            let link = plugins::link(id);
            let slot = self.slots.entry(id).or_insert_with(|| Slot {
                plugin: p.clone(),
                link: link.clone(),
                proc: None,
                status: PluginStatus { effect: id, ..Default::default() },
                state: None,
                restarts: Vec::new(),
                retry_at: None,
                state_dirty: None,
                awaiting_state: false,
            });
            if !slot.same_plugin(&p) {
                slot.restarts.clear();
            }
            slot.plugin = p.clone();
            slot.state = p.state.clone();
            self.start(id, period);
        }
    }

    fn prefill(period: u32) -> usize {
        let p = if period == 0 { 480 } else { period as usize };
        (2 * p + 64).clamp(256, 2 * MAX_BLOCK)
    }

    /// (Re)start effect `id`'s process.
    fn start(&mut self, id: u32, period: u32) {
        let gen = self.next_gen;
        self.next_gen += 1;
        let sample_rate = self.sample_rate;
        let exe = self.exe.clone();
        let tx = self.tx.clone();
        let Some(slot) = self.slots.get_mut(&id) else { return };
        if let Some(p) = slot.proc.take() {
            p.stop();
        }
        slot.link.set_running(false);
        slot.retry_at = None;
        slot.state_dirty = None;
        slot.awaiting_state = false;
        self.changed = true;
        let prefill = Self::prefill(period);
        let st = &mut slot.status;
        st.run = PluginRun::Starting;
        st.message = None;
        st.editor_open = false;
        let fail = |st: &mut PluginStatus, m: String| {
            warn!("plugin {}: {m}", id);
            st.run = PluginRun::Stopped;
            st.message = Some(m);
        };
        if !exe.exists() {
            return fail(st, "the plugin host (tidepool-plugin.exe) is missing next to the engine".into());
        }
        let name = format!("Local\\Tidepool-{}-fx{}-{}", std::process::id(), id, gen);
        let channel = match Channel::create(&name, 4 * MAX_BLOCK + prefill) {
            Ok(c) => c,
            Err(e) => return fail(st, format!("couldn't make its audio channel: {e}")),
        };
        let monitor = Channel::open(&name).ok();
        slot.link.attach(channel);
        let mut child = match no_window(Process::new(&exe)).arg("--host").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() {
            Ok(c) => c,
            Err(e) => return fail(st, format!("couldn't start the plugin host: {e}")),
        };
        #[cfg(windows)]
        if let Some(j) = self.job.as_ref() {
            j.assign(&child);
        }
        if let Some(out) = child.stdout.take() {
            std::thread::Builder::new()
                .name(format!("plugin {id}"))
                .spawn(move || {
                    for line in BufReader::new(out).lines().map_while(Result::ok) {
                        if let Ok(msg) = serde_json::from_str::<FromHost>(&line) {
                            if tx.send(Ctl::Plugin(PluginMsg::Reply { effect: id, gen, msg })).is_err() {
                                return;
                            }
                        }
                    }
                })
                .ok();
        }
        let stdin = child.stdin.take();
        let now = Instant::now();
        let mut proc = Proc { gen, child, stdin, monitor, prefill, sample_rate, started: now, beats: 0, beat_seen: now, flow: 0, flow_seen: now };
        proc.send(&ToHost::Load {
            path: slot.plugin.path.clone(),
            class_id: slot.plugin.class_id.clone(),
            sample_rate,
            max_block: MAX_BLOCK as u32,
            channel: name,
            prefill: prefill as u32,
            state: slot.state.as_ref().map(ipc_state),
        });
        info!("plugin {id}: starting {} ({})", slot.plugin.name, if slot.plugin.path == BUILTIN_TEST { "built-in test plugin" } else { "VST3" });
        slot.proc = Some(proc);
    }

    /// A process stopped (crashed, hung, too slow to load): restart it soon,
    /// unless it keeps stopping.
    fn stopped(&mut self, id: u32, why: &str) {
        let Some(slot) = self.slots.get_mut(&id) else { return };
        slot.link.set_running(false);
        if let Some(mut p) = slot.proc.take() {
            let _ = p.child.kill();
            p.stop();
        }
        let now = Instant::now();
        slot.restarts.retain(|t| now.duration_since(*t) < Duration::from_secs(60));
        slot.status.run = PluginRun::Stopped;
        slot.status.editor_open = false;
        if slot.restarts.len() < RESTARTS_PER_MINUTE {
            slot.restarts.push(now);
            slot.status.restarts += 1;
            slot.retry_at = Some(now + Duration::from_secs(1));
            slot.status.message = Some(format!("{why}; restarting it"));
        } else {
            slot.retry_at = None;
            slot.status.message = Some(format!("{why} (stopped after {RESTARTS_PER_MINUTE} tries; audio passes through)"));
        }
        warn!("plugin {id} ({}): {why}", slot.plugin.name);
        self.changed = true;
    }

    pub fn on_reply(&mut self, effect: u32, gen: u64, msg: FromHost) -> Option<HubEvent> {
        let max = plugins::max_latency(self.sample_rate);
        let slot = self.slots.get_mut(&effect)?;
        let proc = slot.proc.as_mut().filter(|p| p.gen == gen)?;
        self.changed = true;
        let st = &mut slot.status;
        match msg {
            FromHost::Loaded { name, latency, has_editor, params, .. } => {
                // Its heartbeat is watched from now on, not from when its
                // process started (loading can take longer than a hang).
                proc.beat_seen = Instant::now();
                st.run = PluginRun::Running;
                st.message = None;
                st.plugin_latency = latency;
                st.latency = (proc.prefill + latency as usize).min(max) as u32;
                st.has_editor = has_editor;
                st.params = params.into_iter().map(to_param).collect();
                slot.link.set_latency(st.latency as usize);
                slot.link.set_running(true);
                info!("plugin {effect}: {name} running ({latency} frames of its own delay)");
                None
            }
            FromHost::Error { message } if st.run == PluginRun::Starting => {
                // Not something a restart fixes.
                st.run = PluginRun::Stopped;
                st.message = Some(message.clone());
                slot.link.set_running(false);
                if let Some(p) = slot.proc.take() {
                    p.stop();
                }
                warn!("plugin {effect}: {message}");
                Some(HubEvent::Error(format!("{}: {message}", slot.plugin.name)))
            }
            FromHost::Error { message } => Some(HubEvent::Error(format!("{}: {message}", slot.plugin.name))),
            FromHost::ParamChanged { id, value, text } => {
                if let Some(p) = st.params.iter_mut().find(|p| p.id == id) {
                    p.value = value;
                    p.text = text;
                }
                slot.state_dirty = Some(Instant::now());
                None
            }
            FromHost::StateDirty => {
                slot.state_dirty = Some(Instant::now());
                None
            }
            FromHost::State { state } => {
                let s = PluginState { component: state.component, controller: state.controller };
                slot.awaiting_state = false;
                slot.state = Some(s.clone());
                Some(HubEvent::State(effect, s))
            }
            FromHost::LatencyChanged { latency } => {
                st.plugin_latency = latency;
                st.latency = (proc.prefill + latency as usize).min(max) as u32;
                slot.link.set_latency(st.latency as usize);
                None
            }
            FromHost::EditorOpen { open } => {
                st.editor_open = open;
                None
            }
        }
    }

    /// Watch the processes; fetch states that changed. Call often (every
    /// 100–250 ms while there are plugins).
    pub fn tick(&mut self, period: u32) {
        let now = Instant::now();
        let mut stopped: Vec<(u32, &'static str)> = Vec::new();
        let mut retry: Vec<u32> = Vec::new();
        for (&id, slot) in self.slots.iter_mut() {
            slot.link.collect();
            let late = slot.link.late_blocks();
            if late != slot.status.late_blocks && slot.status.run == PluginRun::Running {
                slot.status.late_blocks = late;
                self.changed = true;
            }
            let Some(p) = slot.proc.as_mut() else {
                if slot.retry_at.is_some_and(|t| now >= t) {
                    retry.push(id);
                }
                continue;
            };
            if let Ok(Some(status)) = p.child.try_wait() {
                stopped.push((id, if slot.status.run == PluginRun::Starting && status.success() { "it closed while loading" } else { "it crashed" }));
                continue;
            }
            if slot.status.run == PluginRun::Starting && now.duration_since(p.started) > LOAD_TIMEOUT {
                stopped.push((id, "it took too long to load"));
                continue;
            }
            if slot.link.is_running() {
                let flow = slot.link.processed_blocks() + slot.link.late_blocks();
                if flow != p.flow {
                    p.flow = flow;
                    p.flow_seen = now;
                }
                let beats = p.monitor.as_ref().map_or(0, |m| m.beats());
                // Audio stands still only if no block came for a while: this
                // runs after every message the engine handles, often twice
                // within one block, and that's no reason to excuse a hang.
                let idle = now.duration_since(p.flow_seen) > IDLE_AFTER;
                if beats != p.beats || idle {
                    // Progress, or no audio to process.
                    p.beats = beats;
                    p.beat_seen = now;
                } else if now.duration_since(p.beat_seen) > HANG_TIMEOUT {
                    stopped.push((id, "it stopped responding"));
                    continue;
                }
            }
            if slot.state_dirty.is_some_and(|t| now.duration_since(t) >= STATE_DELAY) && !slot.awaiting_state {
                slot.state_dirty = None;
                slot.awaiting_state = true;
                p.send(&ToHost::GetState);
            }
        }
        for (id, why) in stopped {
            self.stopped(id, why);
        }
        for id in retry {
            self.start(id, period);
        }
    }

    pub fn set_param(&mut self, effect: u32, id: u32, value: f64) {
        if let Some(p) = self.slots.get_mut(&effect).and_then(|s| s.proc.as_mut()) {
            p.send(&ToHost::SetParam { id, value: value.clamp(0.0, 1.0) });
        }
    }

    pub fn open_editor(&mut self, effect: u32) -> Result<(), String> {
        let slot = self.slots.get_mut(&effect).ok_or("that isn't a plugin effect")?;
        if slot.status.run != PluginRun::Running {
            return Err(format!("{} isn't running", slot.plugin.name));
        }
        if !slot.status.has_editor {
            return Err(format!("{} has no window of its own", slot.plugin.name));
        }
        if let Some(p) = slot.proc.as_mut() {
            p.send(&ToHost::OpenEditor);
        }
        Ok(())
    }

    /// The user's restart: start afresh (the restart count too).
    pub fn restart(&mut self, effect: u32, period: u32) -> Result<(), String> {
        let slot = self.slots.get_mut(&effect).ok_or("that isn't a plugin effect")?;
        slot.restarts.clear();
        self.start(effect, period);
        Ok(())
    }

    /// Ask every plugin with unsaved changes for its state; how many asked.
    pub fn request_dirty_states(&mut self) -> usize {
        let mut n = 0;
        for slot in self.slots.values_mut() {
            if slot.state_dirty.is_some() || slot.awaiting_state {
                if let Some(p) = slot.proc.as_mut() {
                    slot.state_dirty = None;
                    slot.awaiting_state = true;
                    p.send(&ToHost::GetState);
                    n += 1;
                }
            }
        }
        n
    }

    pub fn awaiting_states(&self) -> bool {
        self.slots.values().any(|s| s.awaiting_state && s.proc.is_some())
    }

    /// Stop every process (the engine is closing).
    pub fn shutdown(&mut self) {
        for (_, mut s) in self.slots.drain() {
            s.link.set_running(false);
            if let Some(p) = s.proc.take() {
                p.stop();
            }
        }
    }

    /// Look for plugins in the standard folders and `extra`, in the
    /// background; the result comes back as `PluginMsg::ScanDone`.
    pub fn scan(&mut self, extra: &[String]) {
        let mut folders = standard_folders();
        for f in extra {
            if !folders.iter().any(|x| x.eq_ignore_ascii_case(f)) {
                folders.push(f.clone());
            }
        }
        self.scan_folders(folders, std::env::var_os("TIDEPOOL_TEST_PLUGIN").is_some());
    }

    fn scan_folders(&mut self, folders: Vec<String>, test: bool) {
        if self.list.scanning {
            return;
        }
        self.list.scanning = true;
        let exe = self.exe.clone();
        let tx = self.tx.clone();
        info!("scanning for plugins in {}", folders.join("; "));
        std::thread::Builder::new()
            .name("plugin scan".into())
            .spawn(move || {
                let mut files = Vec::new();
                for f in &folders {
                    find_vst3(Path::new(f), 6, &mut files);
                }
                let mut list = PluginList { folders, scanned_at: now_secs(), ..Default::default() };
                let mut paths: Vec<String> = files.iter().map(|p| p.display().to_string()).collect();
                if test {
                    paths.insert(0, BUILTIN_TEST.to_string());
                }
                for path in paths {
                    let r = scan_one(&exe, &path);
                    match r.error {
                        Some(error) => list.problems.push(PluginProblem { path, error }),
                        None if r.classes.is_empty() => list.problems.push(PluginProblem { path, error: "no audio effects in it".into() }),
                        None => list.plugins.extend(r.classes.into_iter().map(|c| PluginEntry { path: path.clone(), class_id: c.class_id, name: c.name, vendor: c.vendor, category: c.category, version: c.version })),
                    }
                }
                list.plugins.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.vendor.cmp(&b.vendor)));
                let _ = tx.send(Ctl::Plugin(PluginMsg::ScanDone(list)));
            })
            .ok();
    }

    pub fn scan_done(&mut self, list: PluginList) {
        info!("plugin scan: {} effect(s), {} file(s) with problems", list.plugins.len(), list.problems.len());
        self.list = list;
        if let Ok(text) = serde_json::to_string_pretty(&self.list) {
            if let Err(e) = std::fs::write(&self.cache, text) {
                warn!("saving the plugin list failed: {e}");
            }
        }
    }
}

/// A job object that ends the plugin processes if the engine itself ends
/// (even by crashing).
#[cfg(windows)]
mod job {
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    pub struct Job(HANDLE);

    impl Job {
        pub fn new() -> Option<Job> {
            unsafe {
                let h = CreateJobObjectW(None, None).ok()?;
                let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(h, JobObjectExtendedLimitInformation, &info as *const _ as *const _, std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32);
                if ok.is_err() {
                    let _ = CloseHandle(h);
                    return None;
                }
                Some(Job(h))
            }
        }

        pub fn assign(&self, child: &Child) {
            unsafe {
                let _ = AssignProcessToJobObject(self.0, HANDLE(child.as_raw_handle()));
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::sync::mpsc::{self, Receiver};
    use tidepool_proto::model::{Command, Target};

    // The test plugin's parameters.
    const GAIN: u32 = 0;
    const CRASH: u32 = 2;
    const HANG: u32 = 3;
    const PERIOD: u32 = 480;

    /// The link registry is process-wide: tests that start plugins run one
    /// at a time, with effect ids of their own.
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// `tidepool-plugin.exe` from the same build (a few folders above the
    /// test binary).
    fn host_exe() -> Option<PathBuf> {
        let me = std::env::current_exe().ok()?;
        me.ancestors().skip(1).take(6).map(|d| d.join("tidepool-plugin.exe")).find(|p| p.exists())
    }

    fn test_dir(name: &str) -> PathBuf {
        // Inside the project's target folder, never elsewhere.
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-plugins").join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn status(hub: &PluginHub, id: u32) -> PluginStatus {
        hub.statuses().into_iter().find(|s| s.effect == id).expect("a status for the effect")
    }

    /// Run the hub (and, with `audio`, an audio thread's blocks through the
    /// effect's link) until `done`; the events it produced.
    fn pump(hub: &mut PluginHub, rx: &Receiver<Ctl>, audio: Option<&PluginLink>, what: &str, done: impl Fn(&PluginHub) -> bool) -> Vec<HubEvent> {
        pump_ticks(hub, rx, audio, 1, what, done)
    }

    /// As `pump`, looking at the plugins `ticks` times a block, as the
    /// engine does (after every message it handles).
    fn pump_ticks(hub: &mut PluginHub, rx: &Receiver<Ctl>, audio: Option<&PluginLink>, ticks: u32, what: &str, done: impl Fn(&PluginHub) -> bool) -> Vec<HubEvent> {
        let mut events = Vec::new();
        let end = Instant::now() + Duration::from_secs(10);
        let dry = vec![0.0f32; 2 * PERIOD as usize];
        while !done(hub) {
            assert!(Instant::now() < end, "timed out waiting for: {what}");
            match rx.recv_timeout(Duration::from_millis(10)) {
                Ok(Ctl::Plugin(PluginMsg::Reply { effect, gen, msg })) => events.extend(hub.on_reply(effect, gen, msg)),
                Ok(Ctl::Plugin(PluginMsg::ScanDone(list))) => hub.scan_done(list),
                _ => {}
            }
            if let Some(link) = audio {
                let mut buf = vec![0.1f32; 2 * PERIOD as usize];
                link.process(&mut buf, &dry);
            }
            hub.tick(PERIOD);
            for _ in 1..ticks {
                std::thread::sleep(Duration::from_millis(1));
                hub.tick(PERIOD);
            }
        }
        events
    }

    #[test]
    fn plugin_effects_run_restart_and_keep_their_state() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let Some(exe) = host_exe() else {
            eprintln!("skipped: build tidepool-plugin first (cargo build --workspace)");
            return;
        };
        let class_id = scan_one(&exe, BUILTIN_TEST).classes[0].class_id.clone();
        let (tx, rx) = mpsc::channel();
        let mut hub = PluginHub::new(&test_dir("hub"), tx);
        hub.exe = exe;
        let mut config = MixerConfig::default_layout();
        config.next_id = 7000;
        let target = Target::Strip(config.strips[0].id);
        let plugin = PluginParams { path: BUILTIN_TEST.into(), class_id, name: "Tidepool Test Gain".into(), vendor: "Tidepool".into(), state: None };
        config.apply(&Command::AddPlugin { target, plugin, index: None }).unwrap();
        let id = config.strips[0].effects.last().unwrap().id;
        hub.sync(&config, 48_000, PERIOD);
        assert_eq!(status(&hub, id).run, PluginRun::Starting);
        pump(&mut hub, &rx, None, "the plugin to load", |h| status(h, id).run == PluginRun::Running);
        let st = status(&hub, id);
        assert_eq!((st.latency, st.plugin_latency, st.has_editor), (2 * PERIOD + 64, 0, true));
        assert_eq!(st.params.iter().map(|p| p.title.as_str()).collect::<Vec<_>>(), ["Gain", "Latency", "Crash", "Hang"]);
        assert_eq!(st.params[0].text, "1.00");
        let link = plugins::link(id);
        assert!(link.is_running());
        assert_eq!(link.latency(), st.latency as usize);

        // Audio: an impulse comes back exactly `latency` frames later.
        let n = PERIOD as usize;
        let mut out = Vec::new();
        for b in 0..6 {
            let mut buf = vec![0.0f32; 2 * n];
            if b == 0 {
                buf[0] = 0.5;
                buf[1] = 0.5;
            }
            let dry = vec![0.0f32; 2 * n];
            link.process(&mut buf, &dry);
            out.extend(buf);
            std::thread::sleep(Duration::from_millis(5));
        }
        let at = st.latency as usize;
        assert_eq!((out[2 * at], out[2 * at + 1]), (0.5, 0.5));
        assert!(out.iter().enumerate().all(|(i, x)| i / 2 == at || *x == 0.0));
        assert_eq!(link.late_blocks(), 0);

        // A parameter: the plugin shows its value; its state is saved a
        // moment after the edit.
        hub.set_param(id, GAIN, 0.25);
        pump(&mut hub, &rx, None, "the new gain", |h| status(h, id).params[0].value == 0.25);
        assert_eq!(status(&hub, id).params[0].text, "0.50");
        let events = pump(&mut hub, &rx, None, "the state", |h| !h.slots[&id].awaiting_state && h.slots[&id].state.is_some());
        let Some(HubEvent::State(sid, state)) = events.into_iter().find(|e| matches!(e, HubEvent::State(..))) else { panic!("no state event") };
        assert_eq!(sid, id);
        assert!(config.set_plugin_state(id, state));
        hub.sync(&config, 48_000, PERIOD);
        assert_eq!(status(&hub, id).run, PluginRun::Running, "the stored state is the running one: no restart");

        // A crash: restarted with the saved state.
        hub.set_param(id, CRASH, 1.0);
        pump(&mut hub, &rx, Some(&link), "the crash", |h| status(h, id).run == PluginRun::Stopped);
        assert!(status(&hub, id).message.unwrap().starts_with("it crashed"));
        pump(&mut hub, &rx, None, "the restart", |h| status(h, id).run == PluginRun::Running);
        let st = status(&hub, id);
        assert_eq!((st.restarts, st.params[0].value, st.params[2].value), (1, 0.25, 0.0));

        // A hang: noticed while audio flows, restarted. Looked at three times
        // a block, as the engine does: found in 2 s all the same (it used to
        // take 15–25 s, or longer).
        hub.set_param(id, HANG, 1.0);
        let t0 = Instant::now();
        pump_ticks(&mut hub, &rx, Some(&link), 3, "the hang", |h| status(h, id).run == PluginRun::Stopped);
        assert!(t0.elapsed() < Duration::from_secs(4), "the hang was noticed after {:?}", t0.elapsed());
        assert!(status(&hub, id).message.unwrap().starts_with("it stopped responding"));
        pump(&mut hub, &rx, Some(&link), "the restart", |h| status(h, id).run == PluginRun::Running);
        assert_eq!(status(&hub, id).restarts, 2);

        // VST3 switched off (Settings → Features): its process stops and the
        // effect passes audio through; back on, it starts again.
        assert_eq!(hub.processes().len(), 1);
        config.apply(&Command::SetFeature { feature: tidepool_proto::features::Feature::Vst3, on: false }).unwrap();
        hub.sync(&config, 48_000, PERIOD);
        assert!(!hub.has_plugins() && hub.processes().is_empty());
        assert!(!link.is_running());
        config.apply(&Command::SetFeature { feature: tidepool_proto::features::Feature::Vst3, on: true }).unwrap();
        hub.sync(&config, 48_000, PERIOD);
        let link = plugins::link(id);
        pump(&mut hub, &rx, None, "the plugin back on", |h| status(h, id).run == PluginRun::Running);
        assert!(link.is_running());

        // Removed: its process stops.
        config.apply(&Command::RemoveEffect { target, effect: id }).unwrap();
        hub.sync(&config, 48_000, PERIOD);
        assert!(!hub.has_plugins() && hub.statuses().is_empty());
        assert!(!link.is_running());
    }

    #[test]
    fn a_plugin_that_cant_load_stays_stopped() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let Some(exe) = host_exe() else { return };
        let (tx, rx) = mpsc::channel();
        let mut hub = PluginHub::new(&test_dir("bad"), tx);
        hub.exe = exe;
        let mut config = MixerConfig::default_layout();
        config.next_id = 7100;
        let target = Target::Bus(config.buses[0].id);
        let plugin = PluginParams { path: r"C:\no such folder\Gone.vst3".into(), class_id: "0".repeat(32), name: "Gone".into(), ..Default::default() };
        config.apply(&Command::AddPlugin { target, plugin, index: None }).unwrap();
        let id = config.buses[0].effects.last().unwrap().id;
        hub.sync(&config, 48_000, PERIOD);
        let events = pump(&mut hub, &rx, None, "the load error", |h| status(h, id).run == PluginRun::Stopped);
        assert!(events.iter().any(|e| matches!(e, HubEvent::Error(m) if m.starts_with("Gone: couldn't load"))));
        // Not retried: a missing file doesn't come back by itself.
        std::thread::sleep(Duration::from_millis(1200));
        hub.tick(PERIOD);
        let st = status(&hub, id);
        assert_eq!((st.run, st.restarts), (PluginRun::Stopped, 0));
        // An unrelated change doesn't retry it either; a restart does.
        hub.sync(&config, 48_000, PERIOD);
        assert_eq!(status(&hub, id).run, PluginRun::Stopped);
        hub.restart(id, PERIOD).unwrap();
        assert_eq!(status(&hub, id).run, PluginRun::Starting);
        hub.shutdown();
    }

    #[test]
    fn scanning_finds_plugins_and_reports_problems() {
        let Some(exe) = host_exe() else { return };
        let dir = test_dir("scan");
        // A bundle and a plain file that aren't real plugins.
        let bundle = dir.join("Fake.vst3").join("Contents").join("x86_64-win");
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(bundle.join("Fake.vst3"), "not a plugin").unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub").join("Other.vst3"), "nor this").unwrap();
        std::fs::write(dir.join("readme.txt"), "ignored").unwrap();
        let (tx, rx) = mpsc::channel();
        let mut hub = PluginHub::new(&dir, tx);
        hub.exe = exe;
        hub.scan_folders(vec![dir.display().to_string()], true);
        assert!(hub.list().scanning);
        pump(&mut hub, &rx, None, "the scan", |h| !h.list().scanning);
        let list = hub.list();
        assert_eq!(list.plugins.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Tidepool Test Gain"]);
        assert_eq!(list.problems.len(), 2, "{:?}", list.problems);
        assert!(list.problems.iter().all(|p| p.error.starts_with("couldn't load")));
        assert!(list.scanned_at > 0);
        // Kept for next time.
        let (tx2, _rx2) = mpsc::channel();
        assert_eq!(PluginHub::new(&dir, tx2).list(), list);
    }
}
