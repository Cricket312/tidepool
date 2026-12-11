//! Tidepool mixer window.
//!
//! This process never touches audio. It mirrors the engine's state, sends
//! commands, and draws. Closing or crashing it leaves audio running; if the
//! engine itself disappears, the window restarts it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod conn;
mod session;
mod prefs;
mod effects;
mod features_ui;
mod fx_live;
mod files;
mod layout;
mod look;
mod asio_ui;
mod vban_ui;
mod channels_ui;
mod macros_ui;
mod plugins_ui;
mod presets_ui;
mod profiles_ui;
mod midi_ui;
mod apps_ui;
mod record_ui;
mod cable_tiles;
mod routing;
mod view;
mod window_icon;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use tidepool_dsp::{EqBand, FilterKind};
use tidepool_proto::surround::{BusLayout, SurroundPosition};
use tidepool_proto::ipc::{DeviceInfo, EngineStats, EngineStatus, Event, Flow, PermissionKind, Request, SessionInfo};
use tidepool_proto::model::{
    BusOutput, CableModel, CableTap, Command, CompConfig, EngineSettings, GateConfig, InputChannels, MixerConfig, OutputChannels, OutputLatency,
    MixMinus, Permission, StripSource, Target, CABLE_CHANNELS, CABLE_RATES, MAX_BUS_DELAY_MS, MAX_CABLES, MAX_ROUTE_DELAY_MS,
};

use view::{scales, Ballistics};

slint::include_modules!();

struct App {
    ui: slint::Weak<AppWindow>,
    conn: conn::Conn,
    config: Option<MixerConfig>,
    rev: u64,
    devices: Vec<DeviceInfo>,
    status: EngineStatus,
    sessions: Vec<SessionInfo>,
    strips: Rc<VecModel<StripData>>,
    strip_meters: Rc<VecModel<MeterData>>,
    buses: Rc<VecModel<BusData>>,
    bus_meters: Rc<VecModel<MeterData>>,
    /// Each output's limiter acting (the Limit chip lights).
    bus_limiting: Rc<VecModel<bool>>,
    balls: HashMap<(u8, u32), Ballistics>,
    selected: Option<Target>,
    band: usize,
    page: i32,
    /// Selected connection on the routing page.
    mx_sel: Option<routing::Selection>,
    /// Keyboard focus on the routing matrix.
    mx_focus: Option<routing::Selection>,
    /// Showing a generated mix (--dev-demo-mix): engine config ignored,
    /// and no commands are sent.
    demo: bool,
    /// Selected effect in the inspector's Effects tab.
    fx_sel: Option<u32>,
    /// Select the next effect added (set when "Add effect" is used).
    fx_select_last: bool,
    /// What each entry of the Effects tab's preset menus loads.
    fx_chain_choices: Vec<tidepool_proto::presets::PresetRef>,
    fx_effect_choices: Vec<tidepool_proto::presets::PresetRef>,
    /// A chain preset waiting for "Replace": where, which, its name.
    fx_pending_chain: Option<(Target, tidepool_proto::presets::PresetRef, String)>,
    /// Saving a preset: 0 no, 1 the selected effect, 2 the chain.
    fx_saving: i32,
    /// Per-effect readings from the latest meter frame, by effect id.
    fx_meters: HashMap<u32, tidepool_proto::ipc::EffectMeter>,
    /// An effect row being dragged: its id and where it would land.
    fx_drag: Option<(u32, usize)>,
    fx_note: String,
    presets_note: String,
    /// VST3 plugins from the engine's last scan.
    plugin_list: tidepool_proto::ipc::PluginList,
    /// The "Add a VST3 plugin" picker is open.
    plug_picking: bool,
    /// The Macros page.
    mu: macros_ui::MacroUi,
    /// The Audio page's open "Custom…" channel grid.
    chan_edit: Option<channels_ui::ChanEdit>,
    /// The drawn patchbay, for hit-testing.
    pb: routing::Layout,
    /// The patchbay's cables, drawn as picture tiles.
    pb_tiles: cable_tiles::CableTiles,
    prefs: prefs::Prefs,
    /// Settings → Appearance: what Windows says, fonts, the launch scale.
    look: look::LookState,
    /// Settings → Features: what each part costs, as last measured.
    costs: Vec<tidepool_proto::features::FeatureCost>,
    /// Settings → Profiles.
    pu: profiles_ui::ProfileUi,
    mi: midi_ui::MidiUi,
    /// Settings → Other apps.
    au: apps_ui::AppsUi,
    /// Commands made in a demo window, applied to its own mix only.
    demo_cmds: RefCell<Vec<Command>>,
    data_dir: Option<String>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.borrow_mut().as_mut().map(f))
}

/// Development timing (`TIDEPOOL_DEV_TIMING=1`): how long a piece of work
/// took, with its parts, and marks for input, drawing and engine replies,
/// printed to stderr. Off, it costs one clock read per use. On, the writes
/// slow the window down (a fader move took about twice as long), so measure
/// latency and CPU with it off and use it for where the time goes.
struct Laps {
    start: std::time::Instant,
    last: std::time::Instant,
    parts: Vec<(&'static str, Duration)>,
}

impl Laps {
    fn on() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("TIDEPOOL_DEV_TIMING").is_some())
    }
    fn start() -> Self {
        let now = std::time::Instant::now();
        Laps { start: now, last: now, parts: Vec::new() }
    }
    fn lap(&mut self, what: &'static str) {
        if Self::on() {
            let now = std::time::Instant::now();
            self.parts.push((what, now - self.last));
            self.last = now;
        }
    }
    /// A point in time, in microseconds since 1970 (the precise system
    /// clock, so outside tools can line their own times up with it).
    fn mark(what: &str) {
        if Self::on() {
            let us = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros()).unwrap_or(0);
            eprintln!("{what} at {us}");
        }
    }
    fn done(self, what: &str) {
        if Self::on() {
            let ms = |d: Duration| d.as_secs_f64() * 1000.0;
            let parts: Vec<String> = self.parts.iter().filter(|p| p.1 >= Duration::from_micros(200)).map(|(n, d)| format!("{n} {:.2}", ms(*d))).collect();
            eprintln!("{what}: {:.2} ms ({})", ms(self.start.elapsed()), parts.join(", "));
        }
    }
}

/// Like with_app, for callbacks that can fire while the app is in use (a
/// component's init during a refresh): then it runs just after.
fn with_app_soon(f: impl FnOnce(&mut App) + 'static) {
    if APP.with(|a| a.try_borrow_mut().is_ok()) {
        with_app(f);
    } else {
        Timer::single_shot(Duration::ZERO, move || {
            with_app(f);
        });
    }
}

const RATES: [u32; 3] = [44_100, 48_000, 96_000];

// Sidebar pages, in order (app.slint).
const PAGE_ROUTING: i32 = 1;
const PAGE_APPS: i32 = 2;
const PAGE_AUDIO: i32 = 3;
pub(crate) const PAGE_DIAGNOSTICS: i32 = 4;
pub(crate) const PAGE_SETTINGS: i32 = 5;
pub(crate) const PAGE_RECORD: i32 = 6;
const PAGE_MACROS: i32 = 7;
const METER_RATES: [u32; 3] = [15, 30, 60];

enum StripSourceChoice {
    None,
    Default,
    Tone,
    Device(String),
    /// Cable id and the first channel of the pair (0 = channels 1-2).
    Cable(u32, u16),
    App(String),
    /// The engine's ASIO driver's inputs.
    Asio,
    /// An incoming VBAN stream (by id).
    Vban(u32),
}

enum OutputChoice {
    None,
    Default,
    Device(String),
    Cable(u32, u16),
    Asio,
    Vban(u32),
}

impl App {
    fn send(&self, r: Request) {
        let _ = self.conn.tx.send(conn::Out::Req(r));
    }

    fn cmd(&self, c: Command) {
        if self.demo {
            // A demo mix never edits the real one; it changes only on screen.
            self.demo_cmds.borrow_mut().push(c);
            Timer::single_shot(Duration::ZERO, || {
                with_app(|a| a.apply_demo_cmds());
            });
            return;
        }
        self.send(Request::Command { command: c });
    }

    fn ui(&self) -> Option<AppWindow> {
        self.ui.upgrade()
    }

    /// Rebuild mixer view data from the config. Rows are updated in place
    /// when the count is unchanged, so faders being dragged keep their state.
    /// The config or device list changed: everything that shows them. (Not
    /// for status updates, which arrive several times a second.)
    fn apply_demo_cmds(&mut self) {
        let cmds = std::mem::take(&mut *self.demo_cmds.borrow_mut());
        if let Some(cfg) = self.config.as_mut() {
            for c in &cmds {
                let _ = cfg.apply(c);
            }
        }
        if !cmds.is_empty() {
            self.config_changed();
        }
    }

    fn config_changed(&mut self) {
        let mut t = Laps::start();
        self.refresh_layout_lists();
        t.lap("layout lists");
        self.refresh_features();
        t.lap("features");
        self.refresh_profiles();
        t.lap("profiles");
        self.refresh_midi();
        t.lap("midi");
        self.refresh_apps();
        t.lap("apps");
        self.refresh_presets();
        t.lap("presets");
        self.refresh_asio();
        t.lap("asio");
        self.refresh_vban();
        t.lap("vban");
        self.refresh_plugins_ui();
        t.lap("plugins");
        self.refresh_macros();
        t.lap("macros");
        self.refresh_record();
        t.lap("record");
        self.refresh_mixer();
        t.lap("mixer");
        // The routing page rebuilds only while open (a big mix takes ~20 ms).
        if self.page == PAGE_ROUTING {
            self.refresh_routing();
            t.lap("routing");
        }
        t.done("config changed");
    }

    fn refresh_mixer(&mut self) {
        let Some(cfg) = &self.config else { return };
        let mut strips: Vec<StripData> = cfg.strips.iter().map(|s| view::strip_data(s, cfg, &self.devices)).collect();
        // Keep each strip's route list when its buttons are unchanged, so
        // the row compares equal and isn't rebuilt.
        for (i, s) in strips.iter_mut().enumerate() {
            if let Some(old) = self.strips.row_data(i) {
                s.routes = reuse_model(old.routes, s.routes.iter().collect());
            }
        }
        let bus_ok = |name: &str| self.status.outputs.iter().any(|o| o.ok && o.name.starts_with(name));
        let buses: Vec<BusData> = cfg
            .buses
            .iter()
            .map(|b| view::bus_data(b, cfg, &self.devices, !matches!(b.output, BusOutput::None) && bus_ok(&b.name)))
            .collect();
        sync_model(&self.strips, strips);
        sync_model(&self.buses, buses);
        if self.strip_meters.row_count() != cfg.strips.len() {
            self.strip_meters.set_vec(vec![MeterData::default(); cfg.strips.len()]);
        }
        if self.bus_meters.row_count() != cfg.buses.len() {
            self.bus_meters.set_vec(vec![MeterData::default(); cfg.buses.len()]);
            self.bus_limiting.set_vec(vec![false; cfg.buses.len()]);
        }
        // Drop the selection if its strip/bus vanished.
        if let Some(t) = self.selected {
            let exists = match t {
                Target::Strip(id) => cfg.strip(id).is_some(),
                Target::Bus(id) => cfg.bus(id).is_some(),
            };
            if !exists {
                self.selected = None;
            }
        }
        self.refresh_inspector();
        self.refresh_devices_page();
        self.refresh_chan_edit();
    }

    fn selected_eq(&self) -> Option<tidepool_proto::model::EqConfig> {
        let cfg = self.config.as_ref()?;
        match self.selected? {
            Target::Strip(id) => cfg.strip(id).map(|s| s.eq_view()),
            Target::Bus(id) => cfg.bus(id).map(|b| b.eq_view()),
        }
    }

    fn refresh_inspector(&mut self) {
        let Some(ui) = self.ui() else { return };
        let store = ui.global::<Store>();
        let (kind, id) = match self.selected {
            None => (0, -1),
            Some(Target::Strip(id)) => (1, id as i32),
            Some(Target::Bus(id)) => (2, id as i32),
        };
        store.set_selected_kind(kind);
        store.set_selected_id(id);
        self.refresh_effects();
        let Some(cfg) = &self.config else { return };
        let (title, col) = match self.selected {
            Some(Target::Strip(id)) => cfg.strip(id).map(|s| (s.name.clone(), s.color.clone())).unwrap_or_default(),
            Some(Target::Bus(id)) => cfg.bus(id).map(|b| (b.name.clone(), b.color.clone())).unwrap_or_default(),
            None => return,
        };
        store.set_insp_title(title.into());
        store.set_insp_color(view::color(&col));
        store.set_insp_is_strip(matches!(self.selected, Some(Target::Strip(_))));

        if let Some(eq) = self.selected_eq() {
            let bands = &eq.bands;
            let band = self.band.min(bands.len().saturating_sub(1));
            let (curve, fill) = view::eq_paths(bands);
            store.set_eq_on(eq.enabled);
            store.set_eq_curve(curve.into());
            store.set_eq_fill(fill.into());
            store.set_bands(reuse_model(store.get_bands(), view::band_handles(bands)));
            store.set_selected_band(band as i32);
            if let Some(b) = bands.get(band) {
                store.set_band_type(view::kind_index(b.kind));
                store.set_band_enabled(b.enabled);
                let mut params = vec![view::param("band.freq", "Frequency", b.freq, scales::FREQ, 1000.0, view::freq_text(b.freq), false)];
                if b.kind.uses_gain() {
                    params.push(view::param("band.gain", "Gain", b.gain_db, scales::EQ_GAIN, 0.0, view::db_text(b.gain_db), true));
                }
                params.push(view::param("band.q", "Q", b.q, scales::Q, 0.707, format!("{:.2}", b.q), false));
                store.set_band_params(reuse_model(store.get_band_params(), params));
            }
            self.band = band;
        }
        let Some(cfg) = &self.config else { return };
        if let Some(Target::Strip(id)) = self.selected {
            if let Some(s) = cfg.strip(id) {
                let gate = s.gate_view();
                let g = gate.params;
                store.set_gate_on(gate.enabled);
                store.set_gate_params(reuse_model(store.get_gate_params(), vec![
                    view::param("gate.threshold", "Threshold", g.threshold_db, scales::GATE_THRESH, -45.0, view::db_text(g.threshold_db), false),
                    view::param("gate.range", "Range", g.range_db, scales::GATE_RANGE, 80.0, format!("{:.0} dB", g.range_db), false),
                    view::param("gate.attack", "Attack", g.attack_ms, scales::GATE_ATTACK, 1.0, view::ms_text(g.attack_ms), false),
                    view::param("gate.hold", "Hold", g.hold_ms, scales::GATE_HOLD, 80.0, view::ms_text(g.hold_ms), false),
                    view::param("gate.release", "Release", g.release_ms, scales::RELEASE, 150.0, view::ms_text(g.release_ms), false),
                ]));
                let comp = s.comp_view();
                let c = comp.params;
                store.set_comp_on(comp.enabled);
                store.set_comp_params(reuse_model(store.get_comp_params(), vec![
                    view::param("comp.threshold", "Threshold", c.threshold_db, scales::COMP_THRESH, -18.0, view::db_text(c.threshold_db), false),
                    view::param("comp.ratio", "Ratio", c.ratio, scales::RATIO, 3.0, format!("{:.1}:1", c.ratio), false),
                    view::param("comp.knee", "Knee", c.knee_db, scales::KNEE, 6.0, format!("{:.0} dB", c.knee_db), false),
                    view::param("comp.attack", "Attack", c.attack_ms, scales::COMP_ATTACK, 10.0, view::ms_text(c.attack_ms), false),
                    view::param("comp.release", "Release", c.release_ms, scales::RELEASE, 120.0, view::ms_text(c.release_ms), false),
                    view::param("comp.makeup", "Makeup", c.makeup_db, scales::MAKEUP, 0.0, view::db_text(c.makeup_db), false),
                ]));
                // Routing tab: every bus this strip reaches (own routes and
                // automatic mix-minus sends).
                let rows: Vec<RouteRow> = cfg
                    .buses
                    .iter()
                    .filter_map(|b| cfg.effective_route(s, b).map(|r| (b, r, s.route(b.id).is_none())))
                    .map(|(b, r, auto)| RouteRow {
                        bus_id: b.id as i32,
                        label: b.name.clone().into(),
                        color: view::color(&b.color),
                        level_norm: view::level_to_norm(r.level_db),
                        level_text: view::db_text(r.level_db).into(),
                        delay_norm: (r.delay_ms / MAX_ROUTE_DELAY_MS).sqrt(),
                        delay_text: if r.delay_ms <= 0.0 { "No delay".into() } else { format!("{:.1} ms", r.delay_ms).into() },
                        pre: r.pre_fader,
                        channels: view::channels_index(r.channels),
                        auto,
                        surround: !b.layout.is_stereo(),
                        position: SurroundPosition::ALL.iter().position(|p| *p == r.position).unwrap_or(0) as i32,
                    })
                    .collect();
                store.set_route_rows(reuse_model(store.get_route_rows(), rows));
                store.set_route_positions(reuse_model(store.get_route_positions(), SurroundPosition::ALL.iter().map(|p| SharedString::from(p.label())).collect::<Vec<_>>()));
                let path = self.status.inputs.iter().find(|st| st.name.starts_with(&s.name) && st.ok).map(|st| st.latency_ms);
                store.set_route_hint(
                    format!(
                        "Pre takes the send before this strip's fader (for monitor mixes); Post follows the fader. Delay lines a route up with slower sources on the same bus, e.g. a microphone with game audio that arrives through a virtual cable about 20 ms later. {}",
                        path.map(|ms| format!("This strip's device stream adds {ms:.1} ms.")).unwrap_or_default()
                    )
                    .into(),
                );
            }
        }
        if let Some(Target::Bus(id)) = self.selected {
            if let Some(b) = cfg.bus(id) {
                let sends: Vec<SendRow> = cfg
                    .buses
                    .iter()
                    .filter(|o| o.id != id)
                    .map(|o| {
                        let s = b.send(o.id);
                        let level = s.map(|s| s.level_db).unwrap_or(0.0);
                        SendRow {
                            bus_id: o.id as i32,
                            label: o.name.clone().into(),
                            color: view::color(&o.color),
                            on: s.is_some(),
                            level_norm: view::level_to_norm(level),
                            level_text: view::db_text(level).into(),
                        }
                    })
                    .collect();
                store.set_bus_sends(reuse_model(store.get_bus_sends(), sends));
                store.set_mm_on(b.mix_minus.is_some());
                let excluded = b.mix_minus.as_ref().map(|m| m.exclude.clone()).unwrap_or_default();
                let mm: Vec<MmRow> = cfg
                    .strips
                    .iter()
                    .map(|s| MmRow {
                        strip_id: s.id as i32,
                        name: s.name.clone().into(),
                        color: view::color(&s.color),
                        included: !excluded.contains(&s.id),
                    })
                    .collect();
                store.set_mm_strips(reuse_model(store.get_mm_strips(), mm));
                store.set_bus_delay_norm((b.delay_ms / MAX_BUS_DELAY_MS).sqrt());
                store.set_bus_delay_text(if b.delay_ms <= 0.0 { "No delay".into() } else { format!("{:.1} ms", b.delay_ms).into() });
                store.set_bus_mono(b.mono);
                store.set_bus_align(b.align_inputs);
                store.set_bus_layouts(reuse_model(store.get_bus_layouts(), BusLayout::ALL.iter().map(|l| SharedString::from(l.label())).collect::<Vec<_>>()));
                store.set_bus_layout(BusLayout::ALL.iter().position(|l| *l == b.layout).unwrap_or(0) as i32);
                store.set_bus_surround(!b.layout.is_stereo());
                store.set_bus_route_hint(
                    "A bus can feed other buses (a submix, e.g. a Stream bus mixed into your headphones). Tidepool refuses any send that would loop audio back into itself."
                        .into(),
                );
            }
        }
    }

    fn input_choices(&self) -> Vec<(String, StripSourceChoice)> {
        let mut v = vec![
            ("None".to_string(), StripSourceChoice::None),
            (view::device_name(&self.devices, Flow::Capture, None), StripSourceChoice::Default),
            ("Test tone (1 kHz, -20 dB)".to_string(), StripSourceChoice::Tone),
        ];
        // Cable endpoints are offered as cables below, never as devices:
        // recording Tidepool's own output would loop it back in.
        for d in self.devices.iter().filter(|d| d.flow == Flow::Capture && d.cable.is_none()) {
            v.push((format!("{} ({}ch)", d.name, d.channels), StripSourceChoice::Device(d.id.clone())));
        }
        if let Some(cfg) = &self.config {
            for c in &cfg.virtual_devices.cables {
                for first in (0..c.channels).step_by(2) {
                    v.push((format!("Cable · {}{} (what apps play into it)", c.name, view::pair_label(first, c.channels)), StripSourceChoice::Cable(c.id, first)));
                }
            }
        }
        // Apps: those playing audio now, plus any a strip already uses.
        let mut apps: Vec<String> = self
            .sessions
            .iter()
            .filter(|s| !s.is_system_sounds && !s.process_name.is_empty())
            .map(|s| s.process_name.to_ascii_lowercase())
            .filter(|p| !p.starts_with("tidepool"))
            .collect();
        if let Some(cfg) = &self.config {
            apps.extend(cfg.strips.iter().filter_map(|s| match &s.source {
                StripSource::App { process } => Some(process.to_ascii_lowercase()),
                _ => None,
            }));
        }
        apps.sort();
        apps.dedup();
        for a in apps {
            v.push((format!("App · {a} (captured from the app itself)"), StripSourceChoice::App(a)));
        }
        if let Some(a) = self.config.as_ref().and_then(|c| c.engine.asio.as_ref()) {
            v.push((format!("ASIO · {} inputs", a.driver), StripSourceChoice::Asio));
        }
        if let Some(cfg) = self.config.as_ref() {
            for s in &cfg.vban.incoming {
                v.push((format!("VBAN · \"{}\" from {}", s.name, s.from), StripSourceChoice::Vban(s.id)));
            }
        }
        v
    }

    fn output_choices(&self) -> Vec<(String, OutputChoice)> {
        let mut v = vec![
            ("None".to_string(), OutputChoice::None),
            (view::device_name(&self.devices, Flow::Render, None), OutputChoice::Default),
        ];
        for d in self.devices.iter().filter(|d| d.flow == Flow::Render && d.cable.is_none()) {
            v.push((d.name.clone(), OutputChoice::Device(d.id.clone())));
        }
        if let Some(cfg) = &self.config {
            for c in &cfg.virtual_devices.cables {
                for first in (0..c.channels).step_by(2) {
                    v.push((format!("Cable · {}{} (what apps record from it)", c.name, view::pair_label(first, c.channels)), OutputChoice::Cable(c.id, first)));
                }
            }
            if let Some(a) = &cfg.engine.asio {
                v.push((format!("ASIO · {} outputs", a.driver), OutputChoice::Asio));
            }
            for s in &cfg.vban.outgoing {
                v.push((format!("VBAN · \"{}\" to {}:{}", s.name, s.to, s.port), OutputChoice::Vban(s.id)));
            }
        }
        v
    }

    fn device_channels(&self, id: Option<&str>) -> u16 {
        match id {
            Some(id) => self.devices.iter().find(|d| d.id == id).map(|d| d.channels),
            None => self.devices.iter().find(|d| d.flow == Flow::Capture && d.is_default).map(|d| d.channels),
        }
        .unwrap_or(2)
        .max(1)
    }

    fn refresh_devices_page(&mut self) {
        let Some(ui) = self.ui() else { return };
        let Some(cfg) = &self.config else { return };
        let store = ui.global::<Store>();
        let inputs = self.input_choices();
        let outputs = self.output_choices();
        store.set_input_items(reuse_model(store.get_input_items(), inputs.iter().map(|(n, _)| SharedString::from(n.as_str())).collect::<Vec<_>>()));
        store.set_output_items(reuse_model(store.get_output_items(), outputs.iter().map(|(n, _)| SharedString::from(n.as_str())).collect::<Vec<_>>()));
        let mut in_status = self.status.inputs.iter();
        let strip_rows: Vec<DevRow> = cfg
            .strips
            .iter()
            .map(|s| {
                let (current, chans, dev_id) = match &s.source {
                    StripSource::None => (0, None, None),
                    StripSource::Tone { .. } => (2, None, None),
                    StripSource::Input { device_id: None, channels } => (1, Some(*channels), None),
                    StripSource::Input { device_id: Some(id), channels } => (
                        inputs.iter().position(|(_, c)| matches!(c, StripSourceChoice::Device(d) if d == id)).unwrap_or(0) as i32,
                        Some(*channels),
                        Some(id.as_str()),
                    ),
                    StripSource::Cable { cable, channels } => (
                        inputs.iter().position(|(_, c)| matches!(c, StripSourceChoice::Cable(x, f) if x == cable && *f == view::cable_pair(*channels))).unwrap_or(0) as i32,
                        None,
                        None,
                    ),
                    StripSource::App { process } => (
                        inputs
                            .iter()
                            .position(|(_, c)| matches!(c, StripSourceChoice::App(x) if x.eq_ignore_ascii_case(process)))
                            .unwrap_or(0) as i32,
                        None,
                        None,
                    ),
                    StripSource::Asio { channels } => (inputs.iter().position(|(_, c)| matches!(c, StripSourceChoice::Asio)).unwrap_or(0) as i32, Some(*channels), None),
                    StripSource::Vban { stream } => (inputs.iter().position(|(_, c)| matches!(c, StripSourceChoice::Vban(x) if x == stream)).unwrap_or(0) as i32, None, None),
                };
                let choices: Vec<(String, Option<InputChannels>)> = match (&s.source, chans.is_some()) {
                    (StripSource::Asio { .. }, _) => asio_ui::input_choices(self.asio_channels(true)).into_iter().map(|(l, c)| (l, Some(c))).collect(),
                    (_, true) => channels_ui::input_choices(self.device_channels(dev_id)),
                    _ => Vec::new(),
                };
                let ch_current = chans.map(|c| channels_ui::index_of(&choices, &c)).unwrap_or(-1);
                // The engine reports a stream status for device, cable and app inputs, in strip order.
                let has_stream = matches!(s.source, StripSource::Input { .. } | StripSource::Cable { .. } | StripSource::App { .. } | StripSource::Vban { .. });
                let st = if has_stream { in_status.next() } else { None };
                DevRow {
                    id: s.id as i32,
                    name: s.name.clone().into(),
                    color: view::color(&s.color),
                    current,
                    channel_items: ModelRc::new(VecModel::from(choices.into_iter().map(|(n, _)| SharedString::from(n)).collect::<Vec<_>>())),
                    channel_current: ch_current,
                    can_exclusive: false,
                    exclusive: false,
                    status: st
                        .map(|st| st.error.clone().unwrap_or_else(|| format!("{:.1} ms latency", st.latency_ms)))
                        .unwrap_or_else(|| "Off".into())
                        .into(),
                    ok: st.is_some_and(|st| st.ok),
                }
            })
            .collect();
        let mut out_status = self.status.outputs.iter();
        let bus_rows: Vec<DevRow> = cfg
            .buses
            .iter()
            .map(|b| {
                let current = match &b.output {
                    BusOutput::None => 0,
                    BusOutput::Device { device_id: None, .. } => 1,
                    BusOutput::Device { device_id: Some(id), .. } => {
                        outputs.iter().position(|(_, o)| matches!(o, OutputChoice::Device(x) if x == id)).unwrap_or(0) as i32
                    }
                    BusOutput::Cable { cable, first_channel } => {
                        outputs.iter().position(|(_, o)| matches!(o, OutputChoice::Cable(x, f) if x == cable && f == first_channel)).unwrap_or(0) as i32
                    }
                    BusOutput::Asio { .. } => outputs.iter().position(|(_, o)| matches!(o, OutputChoice::Asio)).unwrap_or(0) as i32,
                    BusOutput::Vban { stream } => outputs.iter().position(|(_, o)| matches!(o, OutputChoice::Vban(x) if x == stream)).unwrap_or(0) as i32,
                };
                let st = if matches!(b.output, BusOutput::None) { None } else { out_status.next() };
                let (ch_items, ch_current) = match &b.output {
                    BusOutput::Asio { channels } => {
                        let choices = asio_ui::output_choices(self.asio_channels(false));
                        let cur = choices.iter().position(|(_, c)| c == channels).map_or(0, |i| i as i32);
                        (choices.into_iter().map(|(n, _)| SharedString::from(n)).collect::<Vec<_>>(), cur)
                    }
                    BusOutput::Device { device_id, channels } => {
                        let choices = channels_ui::output_choices(self.device_channels_for(Flow::Render, device_id.as_deref()));
                        let cur = channels_ui::index_of(&choices, channels);
                        (choices.into_iter().map(|(n, _)| SharedString::from(n)).collect::<Vec<_>>(), cur)
                    }
                    _ => (Vec::new(), -1),
                };
                DevRow {
                    id: b.id as i32,
                    name: b.name.clone().into(),
                    color: view::color(&b.color),
                    current,
                    channel_items: ModelRc::new(VecModel::from(ch_items)),
                    channel_current: ch_current,
                    can_exclusive: matches!(b.output, BusOutput::Device { .. }),
                    exclusive: b.exclusive,
                    status: st
                        .map(|st| {
                            st.error
                                .clone()
                                .unwrap_or_else(|| {
                                    let ex = st.exclusive.as_ref().map(|f| format!(" · exclusive, {f}")).unwrap_or_default();
                                    format!("{:.1} ms{}{ex}", st.latency_ms, if st.clock_master { " · clock" } else { "" })
                                })
                        })
                        .unwrap_or_else(|| "Off".into())
                        .into(),
                    ok: st.is_some_and(|st| st.ok),
                }
            })
            .collect();
        store.set_strip_devs(reuse_model(store.get_strip_devs(), strip_rows));
        store.set_bus_devs(reuse_model(store.get_bus_devs(), bus_rows));
        store.set_rate_items(reuse_model(store.get_rate_items(), vec![SharedString::from("44.1 kHz"), "48 kHz".into(), "96 kHz".into()]));
        store.set_rate_current(RATES.iter().position(|r| *r == cfg.engine.sample_rate).map(|i| i as i32).unwrap_or(-1));
        store.set_low_latency(cfg.engine.low_latency);
        store.set_output_latency(match cfg.engine.output_latency {
            OutputLatency::Standard => 0,
            OutputLatency::Low => 1,
        });

        // Virtual cables.
        let vd = &cfg.virtual_devices;
        let cable_rows: Vec<CableRow> = vd
            .cables
            .iter()
            .map(|c| {
                let st = self.status.cables.iter().find(|s| s.id == c.id);
                let (status, ok) = match st {
                    _ if !c.enabled => ("Off".to_string(), false),
                    Some(s) if s.error.is_some() => (s.error.clone().unwrap_or_default(), false),
                    Some(s) if s.attached && s.playback_endpoint.is_some() && s.recording_endpoint.is_some() => {
                        ("Connected · Speakers and Microphone ready".to_string(), true)
                    }
                    Some(s) if s.attached => ("Connected · waiting for Windows".to_string(), true),
                    _ => ("Connecting…".to_string(), false),
                };
                CableRow {
                    id: c.id as i32,
                    name: c.name.clone().into(),
                    model: match c.model {
                        CableModel::Uac1 => 0,
                        CableModel::Uac2 => 1,
                    },
                    tap: match c.tap {
                        CableTap::Loopback => 0,
                        CableTap::Usb => 1,
                    },
                    rate: CABLE_RATES.iter().position(|&r| r == c.rate).unwrap_or(1) as i32,
                    channels: CABLE_CHANNELS.iter().position(|&n| n == c.channels).unwrap_or(0) as i32,
                    status: status.into(),
                    ok,
                }
            })
            .collect();
        store.set_cables(reuse_model(store.get_cables(), cable_rows));
        store.set_cables_available(self.status.cables_unavailable.is_none() && vd.cables.len() < MAX_CABLES);
        store.set_cables_note(
            self.status
                .cables_unavailable
                .clone()
                .unwrap_or_else(|| {
                    "Each cable appears in Windows as \"Speakers (name)\" for apps to play into and \"Microphone (name)\" for apps to record from. \
                     Pick a cable as a strip's input to hear and process apps, or as a bus's output to feed apps such as Discord. \
                     Cables use usbip-win2 (Microsoft-signed) and Windows' own USB audio driver."
                        .to_string()
                })
                .into(),
        );
        store.set_preserve_defaults(vd.preserve_defaults);
        store.set_defaults_permission(match vd.defaults_permission {
            Permission::Ask => 0,
            Permission::Granted => 1,
            Permission::Denied => 2,
        });
        store.set_app_devices_permission(match vd.app_devices_permission {
            Permission::Ask => 0,
            Permission::Granted => 1,
            Permission::Denied => 2,
        });
        // Hide the banner once its question has been answered elsewhere.
        let answered = match store.get_permission_kind() {
            1 => vd.app_devices_permission != Permission::Ask,
            _ => vd.defaults_permission != Permission::Ask,
        };
        if answered {
            store.set_permission_message("".into());
        }
    }

    fn refresh_status(&mut self) {
        let Some(ui) = self.ui() else { return };
        let store = ui.global::<Store>();
        let st = &self.status;
        let failed = st.inputs.iter().chain(st.outputs.iter()).filter(|s| !s.ok).count();
        let clock = st.outputs.iter().find(|o| o.clock_master && o.ok);
        store.set_status_ok(st.running && failed == 0);
        let text = if !st.running {
            "Engine stopped".to_string()
        } else if failed > 0 {
            format!("{failed} device issue{}", if failed == 1 { "" } else { "s" })
        } else {
            "Engine running".to_string()
        };
        store.set_status_text(text.into());
        let detail = match clock {
            Some(c) => format!("{} kHz · {:.1} ms", st.sample_rate as f32 / 1000.0, c.latency_ms),
            None => format!("{} kHz", st.sample_rate as f32 / 1000.0),
        };
        store.set_status_detail(detail.into());
        let streams: Vec<StatItem> = st
            .inputs
            .iter()
            .chain(st.outputs.iter())
            .map(|s| StatItem {
                label: s.name.clone().into(),
                value: if s.ok { "OK".into() } else { "Error".into() },
                hint: s.error.clone().unwrap_or_else(|| format!("period {} frames · {:.1} ms", s.period_frames, s.latency_ms)).into(),
            })
            .collect();
        store.set_streams(reuse_model(store.get_streams(), streams));
    }

    fn refresh_sessions(&mut self) {
        let Some(ui) = self.ui() else { return };
        // "Plays to" choices: Windows default, then every playback device.
        let targets: Vec<&DeviceInfo> = self.devices.iter().filter(|d| d.flow == Flow::Render).collect();
        let mut items = vec![SharedString::from("Windows default")];
        items.extend(targets.iter().map(|d| SharedString::from(d.name.as_str())));
        let store = ui.global::<Store>();
        store.set_app_device_items(reuse_model(store.get_app_device_items(), items));
        let mut rows: Vec<SessionData> = self
            .sessions
            .iter()
            .filter(|s| !s.is_system_sounds || s.active)
            // Tidepool's own streams (outputs, cable keep-alives) aren't apps to manage.
            .filter(|s| !s.process_name.to_ascii_lowercase().starts_with("tidepool"))
            .map(|s| {
                let name = if s.display_name.is_empty() { s.process_name.clone() } else { s.display_name.clone() };
                SessionData {
                    id: s.id.clone().into(),
                    initial: name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default().into(),
                    name: name.into(),
                    detail: s.device_name.clone().into(),
                    volume: s.volume,
                    volume_text: format!("{:.0}%", s.volume * 100.0).into(),
                    mute: s.mute,
                    active: s.active,
                    device: targets.iter().position(|d| d.id == s.device_id).map(|i| i as i32 + 1).unwrap_or(0),
                }
            })
            .collect();
        rows.sort_by(|a, b| b.active.cmp(&a.active).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        let store = ui.global::<Store>();
        store.set_sessions(reuse_model(store.get_sessions(), rows));
    }

    fn show_stats(&mut self, s: EngineStats) {
        let Some(ui) = self.ui() else { return };
        let mb = |b: u64| format!("{:.1} MB", b as f64 / 1_048_576.0);
        let ui_mem = prefs::own_memory();
        let items = vec![
            StatItem { label: "ENGINE MEMORY".into(), value: mb(s.engine_working_set_bytes).into(), hint: format!("{} private", mb(s.engine_private_bytes)).into() },
            StatItem { label: "WINDOW MEMORY".into(), value: mb(ui_mem.0).into(), hint: format!("{} private · freed when closed", mb(ui_mem.1)).into() },
            StatItem { label: "ENGINE CPU".into(), value: format!("{:.2}%", s.engine_cpu_pct_total).into(), hint: format!("{:.1}% of one core", s.engine_cpu_pct_one_core).into() },
            StatItem { label: "DSP LOAD".into(), value: format!("{:.2}%", s.dsp_load_pct).into(), hint: format!("avg {:.0} µs · max {:.0} µs per block", s.avg_block_us, s.max_block_us).into() },
            StatItem { label: "INPUT DROPOUTS".into(), value: s.input_underruns.to_string().into(), hint: format!("{} overflows", s.input_overruns).into() },
            StatItem { label: "OUTPUT GLITCHES".into(), value: s.output_glitches.to_string().into(), hint: "late or missed device buffers".into() },
            StatItem { label: "ENGINE THREADS".into(), value: s.engine_threads.to_string().into(), hint: format!("{} blocks processed", s.blocks).into() },
            StatItem { label: "SAMPLE RATE".into(), value: format!("{} kHz", self.status.sample_rate as f32 / 1000.0).into(), hint: "32-bit float internally".into() },
        ];
        ui.global::<Store>().set_stats(ModelRc::new(VecModel::from(items)));
    }

    fn on_event(&mut self, ev: Event) {
        match ev {
            Event::State { rev, config, devices, status } => {
                self.rev = rev;
                // A demo mix (--dev-demo-mix) stays on screen instead.
                if !self.demo {
                    self.config = Some(config);
                }
                self.devices = devices;
                self.status = status;
                if self.demo {
                    self.status.plugins = plugins_ui::demo_statuses(self.config.as_ref());
                }
                self.balls.clear();
                self.refresh_status();
                self.config_changed();
            }
            Event::Applied { rev, command } => {
                Laps::mark("applied");
                if self.demo {
                    return;
                }
                if rev != self.rev + 1 {
                    self.send(Request::GetState);
                    return;
                }
                self.rev = rev;
                if let Some(cfg) = &mut self.config {
                    let _ = cfg.apply(&command);
                }
                self.config_changed();
            }
            Event::Devices { devices } => {
                self.devices = devices;
                self.config_changed();
            }
            Event::Status { status } => {
                self.status = status;
                self.refresh_asio();
                self.refresh_macros();
                self.refresh_profiles();
                if self.demo {
                    self.status.plugins = plugins_ui::demo_statuses(self.config.as_ref());
                }
                self.refresh_status();
                self.refresh_mixer();
                self.refresh_record();
            }
            Event::Sessions { sessions } => {
                self.sessions = sessions;
                self.refresh_sessions();
            }
            Event::Meters(frame) => {
                self.fx_meters = frame.effects.iter().map(|m| (m.id, m.clone())).collect();
                if self.page == PAGE_MACROS {
                    self.macro_meter(&frame);
                }
                if self.page == 0 && self.ui().is_some_and(|ui| ui.global::<Store>().get_insp_tab() == 3) {
                    self.refresh_fx_meters();
                }
                // Match meters to rows by id: the engine keeps its own slot
                // order, which differs from display order after a reorder.
                let (strip_ids, bus_ids): (Vec<u32>, Vec<u32>) = match &self.config {
                    Some(c) => (c.strips.iter().map(|s| s.id).collect(), c.buses.iter().map(|b| b.id).collect()),
                    None => return,
                };
                // Only meters that changed: an unchanged one isn't redrawn.
                for m in frame.strips.iter() {
                    if let Some(i) = strip_ids.iter().position(|id| *id == m.id) {
                        let d = self.balls.entry((0, m.id)).or_insert_with(Ballistics::new).update(m);
                        set_row_if_changed(&self.strip_meters, i, d);
                    }
                }
                for m in frame.buses.iter() {
                    if let Some(i) = bus_ids.iter().position(|id| *id == m.id) {
                        let d = self.balls.entry((1, m.id)).or_insert_with(Ballistics::new).update(m);
                        set_row_if_changed(&self.bus_meters, i, d);
                        set_row_if_changed(&self.bus_limiting, i, m.gr_db < -0.5);
                    }
                }
                if let (Some(Target::Strip(id)), Some(ui)) = (self.selected, self.ui()) {
                    if let Some(m) = frame.strip(id) {
                        let store = ui.global::<Store>();
                        let gr = (m.gr_db * 10.0).round() / 10.0;
                        if store.get_gate_open() != m.gate_open {
                            store.set_gate_open(m.gate_open);
                        }
                        let bar = (-gr / 24.0).clamp(0.0, 1.0);
                        if store.get_comp_gr() != bar {
                            store.set_comp_gr(bar);
                            store.set_comp_gr_text(format!("{gr:.1} dB").into());
                        }
                    }
                }
            }
            Event::PluginList { list } => {
                self.plugin_list = list;
                self.refresh_plugins_ui();
            }
            Event::Plugins { plugins } => {
                self.status.plugins = plugins;
                if self.page == 0 && self.ui().is_some_and(|ui| ui.global::<Store>().get_insp_tab() == 3) {
                    self.refresh_effects();
                }
            }
            Event::Stats(s) => self.show_stats(s),
            Event::Costs { costs } => {
                self.costs = costs;
                self.refresh_features();
            }
            Event::ProfileUi { ui, .. } => self.on_profile_ui(ui),
            Event::ProfileExport { name, data, .. } => self.on_profile_export(name, data),
            Event::Backups { backups } => self.on_backups(backups),
            Event::Midi { inputs, learning, .. } => self.on_midi_ports(inputs, learning),
            Event::MidiLearned { device, control, .. } => self.on_midi_learned(device, control),
            Event::ApiRequests { apps } => self.on_api_requests(apps),
            // For other apps: what they may do, and the brief view.
            Event::Access { .. } | Event::Summary(_) => {}
            // The window has the factory presets built in.
            Event::FactoryPresets { .. } => {}
            Event::Error { message } => {
                eprintln!("engine: {message}");
                if let Some(ui) = self.ui() {
                    let first = message.chars().next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
                    let rest: String = message.chars().skip(1).collect();
                    ui.global::<Store>().set_notice(format!("{first}{rest}.").into());
                }
            }
            Event::Activate => {
                if let Some(ui) = self.ui() {
                    let _ = ui.show();
                    ui.window().set_minimized(false);
                    use slint::winit_030::WinitWindowAccessor;
                    ui.window().with_winit_window(|w| w.focus_window());
                }
            }
            Event::ShuttingDown => {
                // Deliberate exit (tray or API): close instead of restarting it.
                self.conn.quitting.store(true, Ordering::Relaxed);
                let _ = slint::quit_event_loop();
            }
            Event::Hello { protocol, version, .. } => {
                self.send(Request::ListPlugins);
                // Opened on Settings (`--page 5`, or the engine restarted): its backups.
                if self.page == PAGE_SETTINGS {
                    self.send(Request::ListBackups);
                    self.send(Request::ListMidi);
                }
                if protocol != tidepool_proto::ipc::PROTOCOL_VERSION {
                    if let Some(ui) = self.ui() {
                        let store = ui.global::<Store>();
                        store.set_status_text("Engine version mismatch".into());
                        store.set_status_detail(format!("engine {version}, protocol {protocol}").into());
                    }
                }
            }
            Event::PermissionRequest { kind, message } => {
                let vd = self.config.as_ref().map(|c| &c.virtual_devices);
                let (asked, k) = match kind {
                    PermissionKind::RestoreDefaultDevices => (vd.is_none_or(|v| v.defaults_permission == Permission::Ask), 0),
                    PermissionKind::ChangeAppDevices => (vd.is_none_or(|v| v.app_devices_permission == Permission::Ask), 1),
                };
                if let (true, Some(ui)) = (asked, self.ui()) {
                    ui.global::<Store>().set_permission_kind(k);
                    ui.global::<Store>().set_permission_message(message.into());
                    // Make sure the user sees it.
                    let _ = ui.show();
                    ui.window().set_minimized(false);
                }
            }
        }
    }

    // ----- gestures -----

    fn strip(&self, id: i32) -> Option<&tidepool_proto::model::StripConfig> {
        self.config.as_ref()?.strip(id as u32)
    }

    fn toggle_strip(&self, id: i32, what: &str) {
        let Some(s) = self.strip(id) else { return };
        let strip = s.id;
        let c = match what {
            "mute" => Command::SetMute { strip, on: !s.mute },
            "solo" => Command::SetSolo { strip, on: !s.solo },
            "mono" => Command::SetMono { strip, on: !s.mono },
            "invert" => Command::SetInvert { strip, on: !s.invert_phase },
            "gate" => Command::SetGate { strip, gate: { let g = s.gate_view(); GateConfig { enabled: !g.enabled, ..g } } },
            "comp" => Command::SetComp { strip, comp: { let c = s.comp_view(); CompConfig { enabled: !c.enabled, ..c } } },
            "eq" => Command::SetEqEnabled { target: Target::Strip(strip), on: !s.eq_view().enabled },
            _ => return,
        };
        self.cmd(c);
    }

    fn toggle_bus(&self, id: i32, what: &str) {
        let Some(b) = self.config.as_ref().and_then(|c| c.bus(id as u32)) else { return };
        let bus = b.id;
        let c = match what {
            "mute" => Command::SetBusMute { bus, on: !b.mute },
            "limiter" => Command::SetBusLimiter { bus, on: !b.limiter },
            "eq" => Command::SetEqEnabled { target: Target::Bus(bus), on: !b.eq_view().enabled },
            _ => return,
        };
        self.cmd(c);
    }

    fn set_band(&self, f: impl FnOnce(&mut EqBand)) {
        let (Some(target), Some(eq)) = (self.selected, self.selected_eq()) else { return };
        let Some(mut band) = eq.bands.get(self.band).copied() else { return };
        let eq_was_on = eq.enabled;
        f(&mut band);
        self.cmd(Command::SetEqBand { target, index: self.band, band });
        if !eq_was_on {
            // Editing a band means you want to hear it.
            self.cmd(Command::SetEqEnabled { target, on: true });
        }
    }

    fn param_changed(&self, id: &str, n: f32) {
        if let Some(rest) = id.strip_prefix("band.") {
            match rest {
                "freq" => self.set_band(|b| b.freq = scales::FREQ.from_norm(n)),
                "gain" => self.set_band(|b| {
                    b.gain_db = (scales::EQ_GAIN.from_norm(n) * 10.0).round() / 10.0;
                    b.enabled = true;
                }),
                "q" => self.set_band(|b| b.q = scales::Q.from_norm(n)),
                _ => {}
            }
            return;
        }
        let Some(Target::Strip(sid)) = self.selected else { return };
        let Some(s) = self.strip(sid as i32) else { return };
        if let Some(rest) = id.strip_prefix("gate.") {
            let mut g = s.gate_view();
            match rest {
                "threshold" => g.params.threshold_db = scales::GATE_THRESH.from_norm(n).round(),
                "range" => g.params.range_db = scales::GATE_RANGE.from_norm(n).round(),
                "attack" => g.params.attack_ms = scales::GATE_ATTACK.from_norm(n),
                "hold" => g.params.hold_ms = scales::GATE_HOLD.from_norm(n).round(),
                "release" => g.params.release_ms = scales::RELEASE.from_norm(n),
                _ => return,
            }
            self.cmd(Command::SetGate { strip: s.id, gate: g });
        } else if let Some(rest) = id.strip_prefix("comp.") {
            let mut c = s.comp_view();
            match rest {
                "threshold" => c.params.threshold_db = scales::COMP_THRESH.from_norm(n).round(),
                "ratio" => c.params.ratio = (scales::RATIO.from_norm(n) * 10.0).round() / 10.0,
                "knee" => c.params.knee_db = scales::KNEE.from_norm(n).round(),
                "attack" => c.params.attack_ms = scales::COMP_ATTACK.from_norm(n),
                "release" => c.params.release_ms = scales::RELEASE.from_norm(n),
                "makeup" => c.params.makeup_db = (scales::MAKEUP.from_norm(n) * 2.0).round() / 2.0,
                _ => return,
            }
            self.cmd(Command::SetComp { strip: s.id, comp: c });
        }
    }

    fn set_engine(&self, f: impl FnOnce(&mut EngineSettings)) {
        let Some(cfg) = &self.config else { return };
        let mut e = cfg.engine.clone();
        f(&mut e);
        self.cmd(Command::SetEngine { settings: e });
    }

    /// Meters stream only while the window is visible.
    fn set_meter_rate(&mut self) {
        let Some(ui) = self.ui() else { return };
        let visible = !ui.window().is_minimized();
        // None in performance and minimal modes (minimal draws no meters).
        let v = &self.prefs.view;
        let hz = if visible && !v.performance && v.mode != layout::Mode::Minimal { self.prefs.meter_hz } else { 0 };
        if self.conn.meter_hz.swap(hz, Ordering::Relaxed) != hz {
            self.send(Request::SubscribeMeters { hz });
        }
    }
}

/// Update a VecModel in place: same length → only changed rows; otherwise replace.
/// Set one row only if it differs (setting it redraws it even when equal).
fn set_row_if_changed<T: Clone + PartialEq + 'static>(model: &VecModel<T>, i: usize, item: T) {
    if model.row_data(i).as_ref() != Some(&item) {
        model.set_row_data(i, item);
    }
}

/// The model to show `items`: the current one, updated in place, when the
/// row count is unchanged. A new model rebuilds and redraws every row of
/// each list showing it, even when nothing changed (models compare by
/// identity), and ends a drag on any of its sliders; a setter given the same
/// model does nothing. So a config change (every fader move sends one) only
/// touches the rows that really changed.
pub(crate) fn reuse_model<T: Clone + PartialEq + 'static>(cur: ModelRc<T>, items: Vec<T>) -> ModelRc<T> {
    if cur.row_count() == items.len() {
        if let Some(vm) = cur.as_any().downcast_ref::<VecModel<T>>() {
            sync_model(vm, items);
            return cur;
        }
        if items.iter().enumerate().all(|(i, it)| cur.row_data(i).as_ref() == Some(it)) {
            return cur;
        }
    }
    ModelRc::new(VecModel::from(items))
}

fn sync_model<T: Clone + PartialEq + 'static>(model: &VecModel<T>, items: Vec<T>) {
    if model.row_count() == items.len() {
        for (i, it) in items.into_iter().enumerate() {
            if model.row_data(i).as_ref() != Some(&it) {
                model.set_row_data(i, it);
            }
        }
    } else {
        model.set_vec(items);
    }
}

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn main() -> Result<(), slint::PlatformError> {
    let data_dir = arg("--data-dir");
    let prefs = prefs::Prefs::load(data_dir.as_deref());
    // Settings → Appearance → Interface scale: only when the window opens.
    look::apply_launch_scale(&prefs.look);

    // Renderer: the CPU renderer is the default. Measured on an RX 7800 XT it
    // used ~26 MB and less CPU than the OpenGL renderer (~230 MB, mostly
    // driver heaps), because it repaints only changed regions. Override with
    // --renderer femtovg (or SLINT_BACKEND) if a very large window needs GPU.
    if std::env::var_os("SLINT_BACKEND").is_none() {
        let renderer = arg("--renderer").unwrap_or_else(|| "software".into());
        if let Err(e) = slint::BackendSelector::new().backend_name("winit".into()).renderer_name(renderer).select() {
            eprintln!("renderer selection failed ({e}); using the default");
        }
    }

    let ui = AppWindow::new()?;

    let store = ui.global::<Store>();
    let strips = Rc::new(VecModel::<StripData>::default());
    let strip_meters = Rc::new(VecModel::<MeterData>::default());
    let buses = Rc::new(VecModel::<BusData>::default());
    let bus_meters = Rc::new(VecModel::<MeterData>::default());
    let bus_limiting = Rc::new(VecModel::<bool>::default());
    store.set_strips(strips.clone().into());
    store.set_strip_meters(strip_meters.clone().into());
    store.set_buses(buses.clone().into());
    store.set_bus_meters(bus_meters.clone().into());
    store.set_bus_limiting(bus_limiting.clone().into());
    store.set_channel_colors(reuse_model(store.get_channel_colors(), 
        tidepool_proto::model::CHANNEL_COLORS.iter().map(|c| view::color(c)).collect::<Vec<_>>(),
    ));
    store.set_band_types(reuse_model(store.get_band_types(), view::FILTER_NAMES.iter().map(|s| SharedString::from(*s)).collect::<Vec<_>>()));
    store.set_meter_rate_items(reuse_model(store.get_meter_rate_items(), METER_RATES.iter().map(|r| SharedString::from(format!("{r} Hz"))).collect::<Vec<_>>()));
    store.set_meter_rate_current(METER_RATES.iter().position(|r| *r == prefs.meter_hz).unwrap_or(1) as i32);

    // Connection: events and status are marshalled onto the UI thread.
    let weak = ui.as_weak();
    // A demo window (or --no-engine) never starts the engine: it shows a
    // generated mix and must not bring up audio with anyone's settings.
    let launch_engine = arg("--dev-demo-mix").is_none() && !std::env::args().any(|a| a == "--no-engine");
    let conn = conn::start(
        data_dir.clone(),
        launch_engine,
        move |ev| {
            // Meter frames waiting for the UI thread. If it hangs, the reader
            // goes on taking events off the pipe (so the engine's queue never
            // fills and nothing else is lost), but only a few meter frames
            // wait: each is replaced by the next anyway, and a long hang
            // mustn't pile them up (about 150 KB a second at 30 Hz).
            static METERS_WAITING: AtomicUsize = AtomicUsize::new(0);
            let meters = matches!(ev, Event::Meters(_));
            if meters && METERS_WAITING.fetch_add(1, Ordering::AcqRel) >= 3 {
                METERS_WAITING.fetch_sub(1, Ordering::AcqRel);
                return;
            }
            let _ = slint::invoke_from_event_loop(move || {
                if meters {
                    METERS_WAITING.fetch_sub(1, Ordering::AcqRel);
                }
                with_app(|a| a.on_event(ev));
            });
        },
        move |st| {
            let weak = weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade() {
                    let store = ui.global::<Store>();
                    match st {
                        conn::Status::Connecting => {
                            store.set_connected(false);
                            store.set_status_text("Connecting to engine…".into());
                            store.set_status_detail("".into());
                        }
                        conn::Status::Connected => store.set_connected(true),
                        conn::Status::EngineMissing(e) => {
                            store.set_connected(false);
                            store.set_status_text("Engine unavailable".into());
                            store.set_status_detail(e.into());
                        }
                    }
                }
            });
        },
    );
    conn.meter_hz.store(prefs.meter_hz, Ordering::Relaxed);
    // Windows ending the session or an installer closing Tidepool.
    let _ = session::watch(conn.quitting.clone(), true);

    APP.with(|a| {
        *a.borrow_mut() = Some(App {
            ui: ui.as_weak(),
            conn,
            config: None,
            rev: 0,
            devices: vec![],
            status: EngineStatus::default(),
            sessions: vec![],
            strips,
            strip_meters,
            buses,
            bus_meters,
            bus_limiting,
            balls: HashMap::new(),
            selected: None,
            band: 0,
            page: 0,
            mx_sel: None,
            mx_focus: None,
            demo: false,
            fx_sel: None,
            fx_select_last: false,
            fx_chain_choices: Vec::new(),
            fx_effect_choices: Vec::new(),
            fx_pending_chain: None,
            fx_saving: 0,
            fx_meters: HashMap::new(),
            fx_drag: None,
            plugin_list: Default::default(),
            plug_picking: false,
            mu: Default::default(),
            chan_edit: None,
            fx_note: String::new(),
            presets_note: String::new(),
            pb: Default::default(),
            pb_tiles: Default::default(),
            look: look::LookState::new(&prefs.look),
            costs: Vec::new(),
            pu: Default::default(),
            mi: Default::default(),
            au: Default::default(),
            demo_cmds: RefCell::new(Vec::new()),
            prefs,
            data_dir,
        })
    });
    with_app(|a| {
        a.apply_look();
        a.apply_layout();
        a.restore_geometry();
    });
    look::connect(&ui);
    layout::connect(&ui);
    features_ui::connect(&ui);
    profiles_ui::connect(&ui);
    midi_ui::connect(&ui);
    apps_ui::connect(&ui);

    // Developer flags for scripted screenshots and testing (not user-facing):
    // --dev-page N, --dev-select strip:ID|bus:ID, --dev-tab N, --dev-menu ID,
    // --dev-connection KIND:FROM:TO (routing page selection; 1 route, 2 send),
    // --dev-patchbay (routing page opens on the patchbay), --dev-demo-mix SxB
    // (show a generated mix of S inputs and B buses; display only),
    // --dev-fx N (with --dev-select: open the chain's Nth effect, from 0).
    if let Some(p) = arg("--page").or_else(|| arg("--dev-page")).and_then(|s| s.parse::<i32>().ok()) {
        ui.set_page(p);
        with_app(|a| a.page = p);
    }
    if let Some((s, b)) = arg("--dev-demo-mix").and_then(|v| v.split_once('x').map(|(s, b)| (s.parse().ok(), b.parse().ok()))) {
        if let (Some(s), Some(b)) = (s, b) {
            with_app(|a| {
                a.demo = true;
                a.config = Some(routing::demo_mix(s, b));
            });
        }
    }
    // --dev-demo-plugin (with --dev-demo-mix): a running plugin on the first
    // strip and a scanned plugin list, for screenshots.
    if std::env::args().any(|a| a == "--dev-demo-plugin") {
        with_app(|a| a.add_demo_plugin());
    }
    // --dev-demo-surround (with --dev-demo-mix): the first output is 5.1 and
    // the first input lands on its centre speaker.
    if std::env::args().any(|a| a == "--dev-demo-surround") {
        with_app(|a| {
            if let (true, Some(cfg)) = (a.demo, a.config.as_mut()) {
                if let (Some(b), Some(s)) = (cfg.buses.first().map(|b| b.id), cfg.strips.first().map(|s| s.id)) {
                    let _ = cfg.apply(&Command::SetBusLayout { bus: b, layout: BusLayout::Surround51 });
                    let _ = cfg.apply(&Command::SetRoutePosition { strip: s, bus: b, position: SurroundPosition::Center });
                }
            }
        });
    }
    if std::env::args().any(|a| a == "--dev-demo-macros") {
        with_app(|a| a.add_demo_macros());
    }
    // --dev-chan strip:ID|bus:ID: the Audio page's channel grid open for it.
    if let Some(sel) = arg("--dev-chan") {
        let (kind, id) = sel.split_once(':').map(|(k, i)| (k.to_string(), i.parse::<u32>().ok())).unwrap_or_default();
        with_app(|a| {
            // A demo strip on the default recording device, mono input 1 and 2 mixed.
            if let (true, "strip", Some(sid), Some(cfg)) = (a.demo, kind.as_str(), id, a.config.as_mut()) {
                let source = StripSource::Input { device_id: None, channels: InputChannels::Mix { left: 0b11, right: 0b11 } };
                let _ = cfg.apply(&Command::SetStripSource { strip: sid, source });
            }
            a.chan_edit = match (kind.as_str(), id) {
                ("strip", Some(id)) => Some(channels_ui::ChanEdit::Strip(id)),
                ("bus", Some(id)) => Some(channels_ui::ChanEdit::Bus(id)),
                _ => None,
            }
        });
    }
    if std::env::args().any(|a| a == "--dev-macro-edit") {
        with_app(|a| a.mu.editing = true);
    }
    if std::env::args().any(|a| a == "--dev-patchbay") {
        ui.global::<Store>().set_mx_view(1);
    }
    if let Some(c) = arg("--dev-connection") {
        let v: Vec<u32> = c.split(':').filter_map(|s| s.parse().ok()).collect();
        if let [kind, from, to] = v[..] {
            with_app(|a| a.mx_sel = Some((kind as i32, from, to)));
        }
    }
    if let Some(sel) = arg("--dev-select") {
        let mut it = sel.split(':');
        let (kind, id) = (it.next().unwrap_or(""), it.next().and_then(|s| s.parse::<u32>().ok()));
        with_app(|a| {
            a.selected = match (kind, id) {
                ("strip", Some(id)) => Some(Target::Strip(id)),
                ("bus", Some(id)) => Some(Target::Bus(id)),
                _ => None,
            }
        });
    }
    if let Some(n) = arg("--dev-fx").and_then(|s| s.parse::<usize>().ok()) {
        with_app(|a| {
            let chain = match (a.config.as_ref(), a.selected) {
                (Some(c), Some(Target::Strip(id))) => c.strip(id).map(|s| s.effects.clone()),
                (Some(c), Some(Target::Bus(id))) => c.bus(id).map(|b| b.effects.clone()),
                _ => None,
            };
            a.fx_sel = chain.and_then(|fx| fx.get(n).map(|e| e.id));
        });
    }
    if let Some(t) = arg("--dev-tab").and_then(|s| s.parse::<i32>().ok()) {
        store.set_insp_tab(t);
    }
    if let Some(id) = arg("--dev-menu").and_then(|s| s.parse::<i32>().ok()) {
        store.set_dev_menu_id(id);
    }
    // A demo window draws its mix at once: it may have no engine to wait for.
    with_app(|a| {
        if a.demo {
            a.status.plugins = plugins_ui::demo_statuses(a.config.as_ref());
            a.config_changed();
        }
    });

    // ----- mixer -----
    store.on_select(|kind, id| {
        with_app(|a| {
            a.selected = match kind {
                1 => Some(Target::Strip(id as u32)),
                2 => Some(Target::Bus(id as u32)),
                _ => None,
            };
            a.band = 0;
            a.refresh_inspector();
        });
    });
    store.on_strip_gain(|id, n| {
        with_app(|a| a.cmd(Command::SetGain { strip: id as u32, db: ((n * 64.0 - 40.0) * 2.0).round() / 2.0 }));
    });
    store.on_strip_pan(|id, n| {
        with_app(|a| a.cmd(Command::SetPan { strip: id as u32, pan: ((n * 2.0 - 1.0) * 100.0).round() / 100.0 }));
    });
    store.on_strip_fader(|id, db| {
        Laps::mark("fader");
        with_app(|a| a.cmd(Command::SetFader { strip: id as u32, db: if db <= -80.0 { -80.0 } else { (db * 10.0).round() / 10.0 } }));
    });
    store.on_strip_toggle(|id, what| {
        with_app(|a| a.toggle_strip(id, what.as_str()));
    });
    store.on_strip_route(|id, bus| {
        with_app(|a| {
            if let Some(s) = a.strip(id) {
                let on = s.route(bus as u32).is_none();
                a.cmd(Command::SetRoute { strip: s.id, bus: bus as u32, on, level_db: None });
            }
        });
    });
    store.on_rename_strip(|id, name| {
        let name = name.trim().to_string();
        if !name.is_empty() {
            with_app(|a| a.cmd(Command::SetStripName { strip: id as u32, name }));
        }
    });
    store.on_strip_color(|id, c| {
        with_app(|a| a.cmd(Command::SetStripColor { strip: id as u32, color: view::hex(c) }));
    });
    store.on_move_strip(|id, delta| {
        with_app(|a| {
            let Some(cfg) = &a.config else { return };
            if let Some(i) = cfg.strips.iter().position(|s| s.id == id as u32) {
                let to = (i as i32 + delta).clamp(0, cfg.strips.len() as i32 - 1) as usize;
                a.cmd(Command::MoveStrip { strip: id as u32, to_index: to });
            }
        });
    });
    store.on_rename_bus(|id, name| {
        let name = name.trim().to_string();
        if !name.is_empty() {
            with_app(|a| a.cmd(Command::SetBusName { bus: id as u32, name }));
        }
    });
    store.on_bus_color(|id, c| {
        with_app(|a| a.cmd(Command::SetBusColor { bus: id as u32, color: view::hex(c) }));
    });
    store.on_move_bus(|id, delta| {
        with_app(|a| {
            let Some(cfg) = &a.config else { return };
            if let Some(i) = cfg.buses.iter().position(|b| b.id == id as u32) {
                let to = (i as i32 + delta).clamp(0, cfg.buses.len() as i32 - 1) as usize;
                a.cmd(Command::MoveBus { bus: id as u32, to_index: to });
            }
        });
    });
    store.on_add_strip(|| {
        with_app(|a| a.cmd(Command::AddStrip { name: None, source: Some(StripSource::None) }));
    });
    store.on_remove_strip(|id| {
        with_app(|a| a.cmd(Command::RemoveStrip { strip: id as u32 }));
    });
    store.on_bus_fader(|id, db| {
        with_app(|a| a.cmd(Command::SetBusFader { bus: id as u32, db: if db <= -80.0 { -80.0 } else { (db * 10.0).round() / 10.0 } }));
    });
    store.on_bus_toggle(|id, what| {
        with_app(|a| a.toggle_bus(id, what.as_str()));
    });
    store.on_add_bus(|| {
        with_app(|a| a.cmd(Command::AddBus { name: None, output: Some(BusOutput::None) }));
    });
    store.on_remove_bus(|id| {
        with_app(|a| a.cmd(Command::RemoveBus { bus: id as u32 }));
    });

    // ----- inspector -----
    store.on_eq_toggle(|| {
        with_app(|a| {
            if let (Some(t), Some(eq)) = (a.selected, a.selected_eq()) {
                a.cmd(Command::SetEqEnabled { target: t, on: !eq.enabled });
            }
        });
    });
    store.on_band_select(|i| {
        with_app(|a| {
            a.band = i.max(0) as usize;
            a.refresh_inspector();
        });
    });
    store.on_band_drag(|i, x, y| {
        with_app(|a| {
            a.band = i.max(0) as usize;
            a.set_band(|b| {
                b.freq = view::x_to_freq(x).round();
                if b.kind.uses_gain() {
                    b.gain_db = (view::y_to_gain(y) * 10.0).round() / 10.0;
                }
                b.enabled = true;
            });
        });
    });
    store.on_band_scroll(|i, d| {
        with_app(|a| {
            a.band = i.max(0) as usize;
            a.set_band(|b| b.q = (b.q * 1.15f32.powf(d)).clamp(0.1, 30.0));
        });
    });
    store.on_band_toggle(|| {
        with_app(|a| a.set_band(|b| b.enabled = !b.enabled));
    });
    store.on_band_type_selected(|i| {
        with_app(|a| {
            if let Some(k) = FilterKind::ALL.get(i.max(0) as usize).copied() {
                a.set_band(|b| {
                    b.kind = k;
                    b.enabled = true;
                });
            }
        });
    });
    store.on_gate_toggle(|| {
        with_app(|a| {
            if let Some(Target::Strip(id)) = a.selected {
                a.toggle_strip(id as i32, "gate");
            }
        });
    });
    store.on_comp_toggle(|| {
        with_app(|a| {
            if let Some(Target::Strip(id)) = a.selected {
                a.toggle_strip(id as i32, "comp");
            }
        });
    });
    store.on_param_changed(|id, n| {
        with_app(|a| a.param_changed(id.as_str(), n));
    });

    // ----- apps -----
    store.on_session_volume(|id, v| {
        with_app(|a| a.send(Request::SetSessionVolume { session: id.to_string(), volume: v }));
    });
    store.on_session_mute(|id| {
        with_app(|a| {
            let on = !a.sessions.iter().find(|s| s.id == id.as_str()).map(|s| s.mute).unwrap_or(false);
            a.send(Request::SetSessionMute { session: id.to_string(), on });
        });
    });
    store.on_session_add_strip(|id| {
        with_app(|a| {
            if let Some(s) = a.sessions.iter().find(|s| s.id == id.as_str()) {
                let process = s.process_name.to_ascii_lowercase();
                let name = if s.display_name.trim().is_empty() { s.process_name.clone() } else { s.display_name.clone() };
                a.cmd(Command::AddStrip { name: Some(name), source: Some(StripSource::App { process }) });
            }
        });
    });

    // ----- audio page -----
    store.on_strip_device(|id, idx| {
        with_app(|a| {
            let choices = a.input_choices();
            let Some((_, choice)) = choices.get(idx.max(0) as usize) else { return };
            let channels = match a.strip(id).map(|s| &s.source) {
                Some(StripSource::Input { channels, .. }) => *channels,
                _ => InputChannels::Auto,
            };
            let source = match choice {
                StripSourceChoice::None => StripSource::None,
                StripSourceChoice::Default => StripSource::Input { device_id: None, channels },
                StripSourceChoice::Tone => StripSource::Tone { freq: 1000.0, level_db: -20.0 },
                StripSourceChoice::Device(d) => StripSource::Input { device_id: Some(d.clone()), channels },
                StripSourceChoice::Cable(c, f) => StripSource::Cable { cable: *c, channels: view::pair_channels(*f) },
                StripSourceChoice::App(p) => StripSource::App { process: p.clone() },
                StripSourceChoice::Asio => StripSource::Asio { channels: InputChannels::Auto },
                StripSourceChoice::Vban(id) => StripSource::Vban { stream: *id },
            };
            a.cmd(Command::SetStripSource { strip: id as u32, source });
        });
    });
    store.on_strip_channels(|id, idx| {
        with_app(|a| {
            if a.asio_strip_channels(id as u32, idx) {
                return;
            }
            let Some(StripSource::Input { device_id, .. }) = a.strip(id).map(|s| s.source.clone()) else { return };
            let n = a.device_channels(device_id.as_deref());
            let current = match a.strip(id).map(|s| &s.source) {
                Some(StripSource::Input { channels, .. }) => *channels,
                _ => InputChannels::Auto,
            };
            match channels_ui::input_choices(n).get(idx.max(0) as usize) {
                Some((_, Some(ch))) => {
                    a.chan_edit = None;
                    a.cmd(Command::SetStripSource { strip: id as u32, source: StripSource::Input { device_id, channels: *ch } });
                }
                Some((_, None)) => {
                    // Custom: start from the channels it takes now.
                    a.chan_edit = Some(channels_ui::ChanEdit::Strip(id as u32));
                    let (left, right) = channels_ui::input_masks(current, n);
                    a.cmd(Command::SetStripSource { strip: id as u32, source: StripSource::Input { device_id, channels: InputChannels::Mix { left, right } } });
                    a.refresh_chan_edit();
                }
                None => {}
            }
        });
    });
    store.on_bus_exclusive(|id| {
        with_app(|a| {
            if let Some(on) = a.config.as_ref().and_then(|c| c.bus(id as u32)).map(|b| !b.exclusive) {
                a.cmd(Command::SetBusExclusive { bus: id as u32, on });
            }
        });
    });
    store.on_bus_device(|id, idx| {
        with_app(|a| {
            let choices = a.output_choices();
            if let Some((_, o)) = choices.get(idx.max(0) as usize) {
                let output = match o {
                    OutputChoice::None => BusOutput::None,
                    OutputChoice::Default => BusOutput::device(None),
                    OutputChoice::Device(d) => BusOutput::device(Some(d.clone())),
                    OutputChoice::Cable(c, f) => BusOutput::Cable { cable: *c, first_channel: *f },
                    OutputChoice::Asio => BusOutput::Asio { channels: OutputChannels::Auto },
                    OutputChoice::Vban(id) => BusOutput::Vban { stream: *id },
                };
                a.cmd(Command::SetBusOutput { bus: id as u32, output });
            }
        });
    });
    store.on_output_latency_selected(|i| {
        with_app(|a| a.set_engine(|e| e.output_latency = if i == 1 { OutputLatency::Low } else { OutputLatency::Standard }));
    });

    // ----- virtual cables -----
    store.on_add_cable(|| {
        with_app(|a| a.cmd(Command::AddCable { name: None, model: None }));
    });
    store.on_remove_cable(|id| {
        with_app(|a| a.cmd(Command::RemoveCable { cable: id as u32 }));
    });
    store.on_rename_cable(|id, name| {
        with_app(|a| a.cmd(Command::SetCableName { cable: id as u32, name: name.to_string() }));
    });
    store.on_cable_model(|id, i| {
        with_app(|a| a.cmd(Command::SetCableModel { cable: id as u32, model: if i == 1 { CableModel::Uac2 } else { CableModel::Uac1 } }));
    });
    store.on_cable_format(|id, ri, ci| {
        let rate = CABLE_RATES.get(ri.max(0) as usize).copied().unwrap_or(48_000);
        let channels = CABLE_CHANNELS.get(ci.max(0) as usize).copied().unwrap_or(2);
        with_app(|a| a.cmd(Command::SetCableFormat { cable: id as u32, rate, channels }));
    });
    store.on_cable_tap(|id, i| {
        with_app(|a| a.cmd(Command::SetCableTap { cable: id as u32, tap: if i == 1 { CableTap::Usb } else { CableTap::Loopback } }));
    });
    store.on_preserve_defaults_toggle(|| {
        with_app(|a| {
            let on = a.config.as_ref().is_some_and(|c| c.virtual_devices.preserve_defaults);
            a.cmd(Command::SetPreserveDefaults { on: !on });
        });
    });
    store.on_defaults_permission_selected(|i| {
        let permission = match i {
            1 => Permission::Granted,
            2 => Permission::Denied,
            _ => Permission::Ask,
        };
        with_app(|a| a.cmd(Command::SetDefaultsPermission { permission }));
    });
    store.on_app_devices_permission_selected(|i| {
        let permission = match i {
            1 => Permission::Granted,
            2 => Permission::Denied,
            _ => Permission::Ask,
        };
        with_app(|a| a.cmd(Command::SetAppDevicesPermission { permission }));
    });
    store.on_permission_answer(|i| {
        with_app(|a| {
            let kind = a.ui().map(|ui| ui.global::<Store>().get_permission_kind()).unwrap_or(0);
            if let Some(ui) = a.ui() {
                ui.global::<Store>().set_permission_message("".into());
            }
            let permission = match i {
                1 => Permission::Granted,
                2 => Permission::Denied,
                _ => return, // "Not now"
            };
            match kind {
                1 => a.cmd(Command::SetAppDevicesPermission { permission }),
                _ => a.cmd(Command::SetDefaultsPermission { permission }),
            }
        });
    });
    store.on_session_device(|id, i| {
        with_app(|a| {
            let Some(s) = a.sessions.iter().find(|s| s.id == id.as_str()) else { return };
            let targets: Vec<&DeviceInfo> = a.devices.iter().filter(|d| d.flow == Flow::Render).collect();
            let device_id = if i <= 0 { None } else { targets.get(i as usize - 1).map(|d| d.id.clone()) };
            a.send(Request::SetAppDevice { pid: s.pid, flow: Flow::Render, device_id });
        });
    });
    store.on_route_delay(|bus, norm| {
        with_app(|a| {
            if let Some(Target::Strip(strip)) = a.selected {
                // Square law: fine steps at small delays; 0.5 ms resolution.
                let ms = (norm.clamp(0.0, 1.0).powi(2) * MAX_ROUTE_DELAY_MS * 2.0).round() / 2.0;
                a.cmd(Command::SetRouteDelay { strip, bus: bus as u32, ms });
            }
        });
    });
    store.on_route_level(|bus, norm| {
        with_app(|a| {
            if let Some(Target::Strip(strip)) = a.selected {
                a.cmd(Command::SetRoute { strip, bus: bus as u32, on: true, level_db: Some(view::norm_to_level(norm)) });
            }
        });
    });
    store.on_route_pre(|bus| {
        with_app(|a| {
            if let Some(Target::Strip(strip)) = a.selected {
                let pre = a.strip(strip as i32).and_then(|s| s.route(bus as u32)).is_some_and(|r| r.pre_fader);
                a.cmd(Command::SetRouteOptions { strip, bus: bus as u32, pre_fader: Some(!pre), channels: None });
            }
        });
    });
    store.on_route_channels(|bus, i| {
        with_app(|a| {
            if let Some(Target::Strip(strip)) = a.selected {
                a.cmd(Command::SetRouteOptions { strip, bus: bus as u32, pre_fader: None, channels: Some(view::channels_from_index(i)) });
            }
        });
    });
    store.on_route_position(|bus, i| {
        with_app(|a| {
            if let (Some(Target::Strip(strip)), Some(position)) = (a.selected, SurroundPosition::ALL.get(i.max(0) as usize)) {
                a.cmd(Command::SetRoutePosition { strip, bus: bus as u32, position: *position });
            }
        });
    });
    store.on_bus_layout_set(|i| {
        with_app(|a| {
            if let (Some(Target::Bus(bus)), Some(layout)) = (a.selected, BusLayout::ALL.get(i.max(0) as usize)) {
                a.cmd(Command::SetBusLayout { bus, layout: *layout });
            }
        });
    });
    store.on_bus_send_toggle(|to| {
        with_app(|a| {
            if let (Some(Target::Bus(from)), Some(cfg)) = (a.selected, a.config.as_ref()) {
                let on = cfg.bus(from).and_then(|b| b.send(to as u32)).is_none();
                a.cmd(Command::SetBusSend { from, to: to as u32, on, level_db: None });
            }
        });
    });
    store.on_bus_send_level(|to, norm| {
        with_app(|a| {
            if let Some(Target::Bus(from)) = a.selected {
                a.cmd(Command::SetBusSend { from, to: to as u32, on: true, level_db: Some(view::norm_to_level(norm)) });
            }
        });
    });
    store.on_mm_toggle(|| {
        with_app(|a| {
            if let (Some(Target::Bus(bus)), Some(cfg)) = (a.selected, a.config.as_ref()) {
                let mix_minus = match cfg.bus(bus).and_then(|b| b.mix_minus.as_ref()) {
                    Some(_) => None,
                    None => Some(MixMinus::default()),
                };
                a.cmd(Command::SetMixMinus { bus, mix_minus });
            }
        });
    });
    store.on_mm_strip_toggle(|strip| {
        with_app(|a| {
            if let (Some(Target::Bus(bus)), Some(cfg)) = (a.selected, a.config.as_ref()) {
                if let Some(mut mm) = cfg.bus(bus).and_then(|b| b.mix_minus.clone()) {
                    let id = strip as u32;
                    if mm.exclude.contains(&id) {
                        mm.exclude.retain(|x| *x != id);
                    } else {
                        mm.exclude.push(id);
                    }
                    a.cmd(Command::SetMixMinus { bus, mix_minus: Some(mm) });
                }
            }
        });
    });
    store.on_bus_delay(|norm| {
        with_app(|a| {
            if let Some(Target::Bus(bus)) = a.selected {
                let ms = (norm.clamp(0.0, 1.0).powi(2) * MAX_BUS_DELAY_MS * 2.0).round() / 2.0;
                a.cmd(Command::SetBusDelay { bus, ms });
            }
        });
    });
    store.on_bus_align_toggle(|| {
        with_app(|a| {
            if let (Some(Target::Bus(bus)), Some(cfg)) = (a.selected, a.config.as_ref()) {
                let on = !cfg.bus(bus).is_some_and(|b| b.align_inputs);
                a.cmd(Command::SetBusAlign { bus, on });
            }
        });
    });
    store.on_bus_mono_toggle(|| {
        with_app(|a| {
            if let (Some(Target::Bus(bus)), Some(cfg)) = (a.selected, a.config.as_ref()) {
                let on = !cfg.bus(bus).is_some_and(|b| b.mono);
                a.cmd(Command::SetBusMono { bus, on });
            }
        });
    });
    store.on_rate_selected(|i| {
        with_app(|a| {
            if let Some(r) = RATES.get(i.max(0) as usize) {
                a.set_engine(|e| e.sample_rate = *r);
            }
        });
    });
    store.on_low_latency_toggle(|| {
        with_app(|a| a.set_engine(|e| e.low_latency = !e.low_latency));
    });
    store.on_restart_audio(|| {
        with_app(|a| a.send(Request::RestartAudio));
    });

    // ----- settings -----
    store.on_meter_rate_selected(|i| {
        with_app(|a| {
            a.prefs.meter_hz = METER_RATES.get(i.max(0) as usize).copied().unwrap_or(30);
            a.save_prefs();
            if let Some(ui) = a.ui() {
                ui.global::<Store>().set_meter_rate_current(i);
            }
            a.conn.meter_hz.store(u32::MAX, Ordering::Relaxed); // force a resubscribe
            a.set_meter_rate();
        });
    });
    store.on_quit_engine(|| {
        with_app(|a| {
            a.conn.quitting.store(true, Ordering::Relaxed);
            a.send(Request::Shutdown);
        });
        // Give the request a moment to go out, then close the window.
        Timer::single_shot(Duration::from_millis(150), || {
            let _ = slint::quit_event_loop();
        });
    });

    routing::connect(&store);
    effects::connect(&store);
    presets_ui::connect(&store);
    plugins_ui::connect(&store);
    macros_ui::connect(&store);
    channels_ui::connect(&store);
    asio_ui::connect(&store);
    vban_ui::connect(&store);
    fx_live::connect(&store);
    record_ui::connect(&store);
    store.on_page_changed(|p| {
        with_app(|a| {
            a.page = p;
            if p != PAGE_ROUTING {
                a.hide_cable_tiles();
            }
            match p {
                PAGE_ROUTING => a.refresh_routing(),
                PAGE_APPS => a.send(Request::ListSessions),
                PAGE_DIAGNOSTICS => a.send(Request::GetStats),
                PAGE_SETTINGS => {
                    a.send(Request::GetCosts);
                    a.send(Request::ListBackups);
                    a.send(Request::ListMidi);
                }
                _ => {}
            }
        });
    });

    // Housekeeping at 2 Hz: pause meters while minimized; poll sessions and
    // stats only while their page is open. Nothing else runs periodically.
    let housekeeping = Timer::default();
    let mut ticks = 0u32;
    housekeeping.start(TimerMode::Repeated, Duration::from_millis(500), move || {
        ticks += 1;
        with_app(|a| {
            a.set_meter_rate();
            match a.page {
                PAGE_APPS | PAGE_AUDIO if ticks % 4 == 0 => a.send(Request::ListSessions),
                PAGE_DIAGNOSTICS if ticks % 2 == 0 => a.send(Request::GetStats),
                PAGE_SETTINGS if ticks % 4 == 0 => a.send(Request::GetCosts),
                _ => {}
            }
        });
    });

    ui.run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuse_model_keeps_the_model_and_updates_rows_in_place() {
        let cur: ModelRc<i32> = ModelRc::new(VecModel::from(vec![1, 2, 3]));
        // Same rows: the same model, so a setter does nothing.
        assert!(reuse_model(cur.clone(), vec![1, 2, 3]) == cur);
        // Same count, one row changed: still the same model, row updated.
        let kept = reuse_model(cur.clone(), vec![1, 5, 3]);
        assert!(kept == cur);
        assert_eq!(cur.iter().collect::<Vec<_>>(), vec![1, 5, 3]);
        // Another count: a new model.
        let grown = reuse_model(cur.clone(), vec![1, 5, 3, 4]);
        assert!(grown != cur);
        assert_eq!(grown.iter().collect::<Vec<_>>(), vec![1, 5, 3, 4]);
        // An empty default model and an empty list: nothing to change.
        let empty = ModelRc::<i32>::default();
        assert!(reuse_model(empty.clone(), vec![]) == empty);
    }

    #[test]
    fn unchanged_strip_routes_compare_equal() {
        let routes = |on: bool| vec![RouteData { bus_id: 1, label: "A1".into(), on, color: Default::default() }];
        let old: ModelRc<RouteData> = ModelRc::new(VecModel::from(routes(true)));
        let fresh: ModelRc<RouteData> = ModelRc::new(VecModel::from(routes(true)));
        // A freshly built list never equals the old one (models compare by
        // identity), which used to rebuild every strip on each change.
        assert!(fresh != old);
        assert!(reuse_model(old.clone(), fresh.iter().collect()) == old);
    }
}
