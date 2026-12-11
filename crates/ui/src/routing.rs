//! Routing page: the matrix of every connection (inputs -> buses, buses ->
//! buses) and an editor for the selected one. It sends the same reducer
//! commands as the mixer's bus buttons and the inspector, so all views stay
//! in step through the engine's config.

use std::collections::HashMap;

use slint::{ComponentHandle, ModelRc, VecModel};
use tidepool_proto::ipc::{DeviceInfo, Flow};
use tidepool_proto::model::{BusConfig, BusOutput, Command, MixMinus, MixerConfig, StripConfig, FADER_OFF_DB, MAX_ROUTE_DELAY_MS};

use crate::cable_tiles::{Ink, TILE};
use crate::{view, App, MxCell, MxCol, MxRow, PbLabel, PbNode, PbTile, PbWire, Store};

/// Connection kinds, as the page sends them.
pub const ROUTE: i32 = 1;
pub const SEND: i32 = 2;

/// Selected connection: (kind, from, to).
pub type Selection = (i32, u32, u32);

/// Cell level text: "0 dB", "-6 dB", "+3 dB", "off".
fn cell_db(db: f32) -> String {
    if db <= FADER_OFF_DB {
        "off".into()
    } else if db.abs() < 0.05 {
        "0 dB".into()
    } else {
        let t = format!("{db:+.1}");
        format!("{} dB", t.strip_suffix(".0").unwrap_or(&t))
    }
}

fn badge(pre: bool, delay_ms: f32, channels: tidepool_proto::model::RouteChannels) -> String {
    use tidepool_proto::model::RouteChannels::*;
    let mut parts: Vec<String> = Vec::new();
    if pre {
        parts.push("pre".into());
    }
    if delay_ms > 0.0 {
        parts.push(format!("{delay_ms:.0} ms"));
    }
    match channels {
        Stereo => {}
        Mono => parts.push("mono".into()),
        Left => parts.push("L".into()),
        Right => parts.push("R".into()),
        Swap => parts.push("L⇄R".into()),
    }
    parts.join(" · ")
}

/// Why `cmd` can't be applied (a feedback loop), if it can't.
fn refusal(cfg: &MixerConfig, cmd: &Command) -> Option<String> {
    cfg.clone().apply(cmd).err()
}

/// A matrix row's cells, in the model that row already has when it's the same
/// row with as many cells: updated in place, so the window keeps each cell's
/// item. A new model would make Slint build every cell again, and a click
/// (which selects, so the matrix refreshes) would then leave the second click
/// of a double-click on a new cell, which counts it as a first click: the
/// double-click to remove a connection never happened.
fn keep_cells(cur: &ModelRc<MxRow>, index: usize, id: u32, cells: Vec<MxCell>) -> ModelRc<MxCell> {
    use slint::Model;
    match cur.row_data(index).filter(|r| r.id == id as i32) {
        Some(old) => crate::reuse_model(old.cells, cells),
        None => ModelRc::new(VecModel::from(cells)),
    }
}

fn route_cell(cfg: &MixerConfig, s: &StripConfig, b: &BusConfig, selected: bool) -> MxCell {
    let mut cell = MxCell { selected, ..Default::default() };
    if let Some(r) = s.route(b.id) {
        cell.state = 1;
        cell.text = cell_db(r.level_db).into();
        cell.badge = badge(r.pre_fader, r.delay_ms, r.channels).into();
    } else if cfg.effective_route(s, b).is_some() {
        cell.state = 2;
    } else if b.mix_minus.as_ref().is_some_and(|m| m.exclude.contains(&s.id)) {
        cell.state = 3;
    } else if s.source.cable_id().is_some() {
        // Only a cable can loop through Windows back into a bus.
        if let Some(why) = refusal(cfg, &Command::SetRoute { strip: s.id, bus: b.id, on: true, level_db: None }) {
            cell.state = 4;
            cell.hint = why.into();
        }
    }
    cell
}

fn send_cell(cfg: &MixerConfig, from: &BusConfig, to: &BusConfig, selected: bool) -> MxCell {
    let mut cell = MxCell { selected, ..Default::default() };
    if from.id == to.id {
        cell.state = 4;
        cell.hint = "a bus can't feed itself".into();
    } else if let Some(s) = from.send(to.id) {
        cell.state = 1;
        cell.text = cell_db(s.level_db).into();
    } else if let Some(why) = refusal(cfg, &Command::SetBusSend { from: from.id, to: to.id, on: true, level_db: None }) {
        cell.state = 4;
        cell.hint = why.into();
    }
    cell
}

impl App {
    /// Rebuild the routing page from the config (on every config change):
    /// the matrix and the patchbay.
    pub(crate) fn refresh_routing(&mut self) {
        self.refresh_matrix();
        self.refresh_patchbay();
    }

    /// The matrix and the connection editor.
    fn refresh_matrix(&mut self) {
        let Some(ui) = self.ui() else { return };
        let Some(cfg) = &self.config else { return };
        let store = ui.global::<Store>();
        // Drop a selection whose connection or ends are gone.
        if let Some((kind, from, to)) = self.mx_sel {
            let alive = match kind {
                ROUTE => cfg.strip(from).zip(cfg.bus(to)).is_some_and(|(s, b)| cfg.effective_route(s, b).is_some()),
                _ => cfg.bus(from).is_some_and(|b| b.send(to).is_some()),
            };
            if !alive {
                self.mx_sel = None;
            }
        }
        let (sel, focus) = (self.mx_sel, self.mx_focus);
        let with_focus = |mut c: MxCell, at: Selection| {
            c.focused = focus == Some(at);
            c
        };
        let cols: Vec<MxCol> = cfg
            .buses
            .iter()
            .map(|b| MxCol {
                id: b.id as i32,
                name: b.name.clone().into(),
                color: view::color(&b.color),
                sub: view::output_label(b, cfg, &self.devices).into(),
                mm: b.mix_minus.is_some(),
            })
            .collect();
        let (cur_rows, cur_send_rows) = (store.get_mx_rows(), store.get_mx_send_rows());
        let rows: Vec<MxRow> = cfg
            .strips
            .iter()
            .enumerate()
            .map(|(i, s)| MxRow {
                id: s.id as i32,
                name: s.name.clone().into(),
                color: view::color(&s.color),
                sub: view::source_label(s, cfg, &self.devices).into(),
                cells: keep_cells(
                    &cur_rows,
                    i,
                    s.id,
                    cfg.buses.iter().map(|b| with_focus(route_cell(cfg, s, b, sel == Some((ROUTE, s.id, b.id))), (ROUTE, s.id, b.id))).collect(),
                ),
            })
            .collect();
        let send_rows: Vec<MxRow> = cfg
            .buses
            .iter()
            .enumerate()
            .map(|(i, from)| MxRow {
                id: from.id as i32,
                name: from.name.clone().into(),
                color: view::color(&from.color),
                sub: view::output_label(from, cfg, &self.devices).into(),
                cells: keep_cells(
                    &cur_send_rows,
                    i,
                    from.id,
                    cfg.buses.iter().map(|to| with_focus(send_cell(cfg, from, to, sel == Some((SEND, from.id, to.id))), (SEND, from.id, to.id))).collect(),
                ),
            })
            .collect();
        store.set_mx_cols(crate::reuse_model(store.get_mx_cols(), cols));
        store.set_mx_rows(crate::reuse_model(cur_rows, rows));
        store.set_mx_send_rows(crate::reuse_model(cur_send_rows, send_rows));
        let (section, row, col) = self.focus_cell(cfg).map(|(s, r, c)| (s, r as i32, c as i32)).unwrap_or((1, -1, -1));
        store.set_mx_focus_section(section);
        store.set_mx_focus_row(row);
        store.set_mx_focus_col(col);

        // The editor.
        store.set_mx_sel(sel.is_some());
        let Some((kind, from, to)) = sel else { return };
        store.set_mx_sel_kind(kind);
        match kind {
            ROUTE => {
                let (Some(s), Some(b)) = (cfg.strip(from), cfg.bus(to)) else { return };
                let own = s.route(b.id);
                let r = own.cloned().map(|r| (r.level_db, r.delay_ms, r.pre_fader, r.channels));
                let (level, delay, pre, ch) = r.unwrap_or((0.0, 0.0, false, Default::default()));
                store.set_mx_sel_title(format!("{} → {}", s.name, b.name).into());
                store.set_mx_sel_color(view::color(&b.color));
                store.set_mx_sel_auto(own.is_none());
                store.set_mx_sel_level_norm(view::level_to_norm(level));
                store.set_mx_sel_level_text(view::db_text(level).into());
                store.set_mx_sel_delay_norm((delay / MAX_ROUTE_DELAY_MS).sqrt());
                store.set_mx_sel_delay_text(if delay <= 0.0 { "No delay".into() } else { format!("{delay:.1} ms").into() });
                store.set_mx_sel_pre(pre);
                store.set_mx_sel_channels(view::channels_index(ch));
            }
            _ => {
                let (Some(f), Some(t)) = (cfg.bus(from), cfg.bus(to)) else { return };
                let level = f.send(t.id).map(|s| s.level_db).unwrap_or(0.0);
                store.set_mx_sel_title(format!("{} → {} (submix)", f.name, t.name).into());
                store.set_mx_sel_color(view::color(&t.color));
                store.set_mx_sel_auto(false);
                store.set_mx_sel_level_norm(view::level_to_norm(level));
                store.set_mx_sel_level_text(view::db_text(level).into());
            }
        }
    }

    /// A cell was clicked: connect an empty cell, bring back an excluded
    /// mix-minus input, and select the connection. Impossible cells explain why.
    pub(crate) fn mx_click(&mut self, kind: i32, from: u32, to: u32) {
        let Some(cfg) = self.config.clone() else { return };
        match kind {
            ROUTE => {
                let (Some(s), Some(b)) = (cfg.strip(from), cfg.bus(to)) else { return };
                if s.route(to).is_none() && cfg.effective_route(s, b).is_none() {
                    match b.mix_minus.as_ref().filter(|m| m.exclude.contains(&from)) {
                        Some(mm) => {
                            let mut mm = mm.clone();
                            mm.exclude.retain(|x| *x != from);
                            self.cmd(Command::SetMixMinus { bus: to, mix_minus: Some(mm) });
                        }
                        None => {
                            let cmd = Command::SetRoute { strip: from, bus: to, on: true, level_db: None };
                            if let Some(why) = refusal(&cfg, &cmd) {
                                return self.notify(&why);
                            }
                            self.cmd(cmd);
                        }
                    }
                }
            }
            _ => {
                if from == to {
                    return self.notify("A bus can't feed itself.");
                }
                let Some(f) = cfg.bus(from) else { return };
                if f.send(to).is_none() {
                    let cmd = Command::SetBusSend { from, to, on: true, level_db: None };
                    if let Some(why) = refusal(&cfg, &cmd) {
                        return self.notify(&why);
                    }
                    self.cmd(cmd);
                }
            }
        }
        self.mx_sel = Some((kind, from, to));
        self.mx_focus = Some((kind, from, to));
        self.refresh_routing();
    }

    /// Double-click: remove a connection (or exclude an automatic one).
    pub(crate) fn mx_double(&mut self, kind: i32, from: u32, to: u32) {
        self.mx_sel = Some((kind, from, to));
        self.mx_remove();
    }

    /// Disconnect the selected connection; an automatic mix-minus send is
    /// excluded instead.
    pub(crate) fn mx_remove(&mut self) {
        let (Some((kind, from, to)), Some(cfg)) = (self.mx_sel, self.config.clone()) else { return };
        match kind {
            ROUTE => {
                let Some(s) = cfg.strip(from) else { return };
                if s.route(to).is_some() {
                    self.cmd(Command::SetRoute { strip: from, bus: to, on: false, level_db: None });
                } else if let Some(mm) = cfg.bus(to).and_then(|b| b.mix_minus.clone()) {
                    let mut mm: MixMinus = mm;
                    if !mm.exclude.contains(&from) {
                        mm.exclude.push(from);
                    }
                    self.cmd(Command::SetMixMinus { bus: to, mix_minus: Some(mm) });
                }
            }
            _ => self.cmd(Command::SetBusSend { from, to, on: false, level_db: None }),
        }
        self.mx_sel = None;
        self.refresh_routing();
    }

    pub(crate) fn mx_level(&mut self, norm: f32) {
        let Some((kind, from, to)) = self.mx_sel else { return };
        let level_db = Some(view::norm_to_level(norm));
        match kind {
            ROUTE => self.cmd(Command::SetRoute { strip: from, bus: to, on: true, level_db }),
            _ => self.cmd(Command::SetBusSend { from, to, on: true, level_db }),
        }
    }

    pub(crate) fn mx_delay(&mut self, norm: f32) {
        if let Some((ROUTE, strip, bus)) = self.mx_sel {
            // Square law: fine steps at small delays; 0.5 ms resolution.
            let ms = (norm.clamp(0.0, 1.0).powi(2) * MAX_ROUTE_DELAY_MS * 2.0).round() / 2.0;
            self.cmd(Command::SetRouteDelay { strip, bus, ms });
        }
    }

    pub(crate) fn mx_pre(&mut self) {
        if let Some((ROUTE, strip, bus)) = self.mx_sel {
            let pre = self.config.as_ref().and_then(|c| c.strip(strip)).and_then(|s| s.route(bus)).is_some_and(|r| r.pre_fader);
            self.cmd(Command::SetRouteOptions { strip, bus, pre_fader: Some(!pre), channels: None });
        }
    }

    pub(crate) fn mx_channels(&mut self, i: i32) {
        if let Some((ROUTE, strip, bus)) = self.mx_sel {
            self.cmd(Command::SetRouteOptions { strip, bus, pre_fader: None, channels: Some(view::channels_from_index(i)) });
        }
    }

    /// Give an automatic mix-minus send its own route (level, delay...).
    pub(crate) fn mx_own(&mut self) {
        if let Some((ROUTE, strip, bus)) = self.mx_sel {
            self.cmd(Command::SetRoute { strip, bus, on: true, level_db: Some(0.0) });
        }
    }

    /// Show a short notice (same bar as refused engine changes).
    fn notify(&self, message: &str) {
        if let Some(ui) = self.ui() {
            let mut m = message.to_string();
            if let Some(c) = m.get(0..1) {
                m.replace_range(0..1, &c.to_uppercase());
            }
            if !m.ends_with('.') {
                m.push('.');
            }
            ui.global::<Store>().set_notice(m.into());
        }
    }

    pub(crate) fn mx_close(&mut self) {
        self.mx_sel = None;
        self.refresh_routing();
    }

    /// Where the keyboard focus is: (section 1 inputs / 2 submixes, row, column).
    fn focus_cell(&self, cfg: &MixerConfig) -> Option<(i32, usize, usize)> {
        let (kind, from, to) = self.mx_focus?;
        let col = cfg.buses.iter().position(|b| b.id == to)?;
        let row = match kind {
            ROUTE => cfg.strips.iter().position(|s| s.id == from)?,
            _ => cfg.buses.iter().position(|b| b.id == from)?,
        };
        Some((kind, row, col))
    }

    /// Keyboard on the matrix. Returns true if the key did something.
    pub(crate) fn mx_key(&mut self, key: &str) -> bool {
        let Some(cfg) = self.config.clone() else { return false };
        if cfg.buses.is_empty() {
            return false;
        }
        // One list of rows: inputs, then buses (the submix section, shown
        // when there are two buses or more).
        let mut rows: Vec<(i32, u32)> = cfg.strips.iter().map(|s| (ROUTE, s.id)).collect();
        if cfg.buses.len() > 1 {
            rows.extend(cfg.buses.iter().map(|b| (SEND, b.id)));
        }
        if rows.is_empty() {
            return false;
        }
        let at = self.focus_cell(&cfg).map(|(kind, r, c)| (if kind == ROUTE { r } else { cfg.strips.len() + r }, c));
        let (row, col) = at.unwrap_or((0, 0));
        let (row, col) = match key {
            // The first arrow press only shows the focus.
            "up" | "down" | "left" | "right" if at.is_none() => (row, col),
            "up" => (row.saturating_sub(1), col),
            "down" => ((row + 1).min(rows.len() - 1), col),
            "left" => (row, col.saturating_sub(1)),
            "right" => (row, (col + 1).min(cfg.buses.len() - 1)),
            "enter" => {
                let (kind, from) = rows[row.min(rows.len() - 1)];
                self.mx_click(kind, from, cfg.buses[col].id);
                return true;
            }
            "delete" => {
                let Some((kind, from, to)) = self.mx_focus else { return false };
                let connected = match kind {
                    ROUTE => cfg.strip(from).zip(cfg.bus(to)).is_some_and(|(s, b)| cfg.effective_route(s, b).is_some()),
                    _ => cfg.bus(from).is_some_and(|b| b.send(to).is_some()),
                };
                if connected {
                    self.mx_double(kind, from, to);
                }
                return connected;
            }
            "escape" if self.mx_sel.is_some() => {
                self.mx_close();
                return true;
            }
            _ => return false,
        };
        let (kind, from) = rows[row];
        self.mx_focus = Some((kind, from, cfg.buses[col].id));
        self.refresh_matrix();
        true
    }
}

// ---------------- Patchbay ----------------

const NODE_W: f32 = 196.0;
const NODE_H: f32 = 46.0;
const COL_GAP: f32 = 140.0;
const ROW_GAP: f32 = 14.0;
const MARGIN: f32 = 24.0;
/// Room above the columns.
const TOP: f32 = 24.0;
/// A cable's level label (routing.slint: 44 x 18, centred on its spot).
const LABEL_W: f32 = 44.0;
const LABEL_H: f32 = 18.0;

/// Node kinds, as the page sends them.
pub const INPUT: i32 = 1;
pub const BUS: i32 = 2;
pub const OUTPUT: i32 = 3;

#[derive(Clone, Debug, PartialEq)]
struct NodeBox {
    kind: i32,
    id: u32,
    x: f32,
    y: f32,
    has_in: bool,
    /// Stable name for hand placement ("i:3", "b:1", "o:default"...).
    key: String,
}

impl NodeBox {
    fn out_port(&self) -> (f32, f32) {
        (self.x + NODE_W, self.y + NODE_H / 2.0)
    }
    fn in_port(&self) -> (f32, f32) {
        (self.x, self.y + NODE_H / 2.0)
    }
    fn contains(&self, x: f32, y: f32, slack: f32) -> bool {
        x >= self.x - slack && x <= self.x + NODE_W + slack && y >= self.y - slack && y <= self.y + NODE_H + slack
    }
}

/// Where a cable's level label goes: the first of a few points along it,
/// nearest its end first, where the label covers neither another label nor a
/// box (ports included). None when every point does: labels piled up where
/// cables meet, and their backgrounds blanked out the cables' ends. The
/// matrix and the editor bar show every level anyway.
fn label_spot(w: &WireGeom, taken: &[(f32, f32)], nodes: &[NodeBox]) -> Option<(f32, f32)> {
    let (hw, hh) = (LABEL_W / 2.0, LABEL_H / 2.0);
    [0.82, 0.7, 0.58, 0.46].into_iter().map(|t| w.at(t)).find(|&(x, y)| {
        taken.iter().all(|&(lx, ly)| (x - lx).abs() >= LABEL_W + 4.0 || (y - ly).abs() >= LABEL_H + 2.0)
            && nodes.iter().all(|n| x + hw < n.x - 8.0 || x - hw > n.x + NODE_W + 8.0 || y + hh < n.y - 2.0 || y - hh > n.y + NODE_H + 2.0)
    })
}

/// A cable: what it connects (ROUTE, SEND, or OUTPUT for bus -> output) and
/// its cubic curve.
#[derive(Clone, Debug, PartialEq)]
struct WireGeom {
    kind: i32,
    from: u32,
    to: u32,
    p: [(f32, f32); 4],
}

impl WireGeom {
    fn new(kind: i32, from: u32, to: u32, a: (f32, f32), b: (f32, f32)) -> Self {
        let dx = ((b.0 - a.0) * 0.5).max(50.0);
        WireGeom { kind, from, to, p: [a, (a.0 + dx, a.1), (b.0 - dx, b.1), b] }
    }
    fn at(&self, t: f32) -> (f32, f32) {
        let u = 1.0 - t;
        let [p0, p1, p2, p3] = self.p;
        let f = |a: f32, b: f32, c: f32, d: f32| u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d;
        (f(p0.0, p1.0, p2.0, p3.0), f(p0.1, p1.1, p2.1, p3.1))
    }
    /// Bounding box of the curve (it lies inside its control points), padded
    /// for the stroke: (x, y, w, h).
    fn bbox(&self) -> (f32, f32, f32, f32) {
        let xs = self.p.iter().map(|p| p.0);
        let ys = self.p.iter().map(|p| p.1);
        let (x0, x1) = (xs.clone().fold(f32::MAX, f32::min), xs.fold(f32::MIN, f32::max));
        let (y0, y1) = (ys.clone().fold(f32::MAX, f32::min), ys.fold(f32::MIN, f32::max));
        let pad = 4.0;
        (x0 - pad, y0 - pad, x1 - x0 + 2.0 * pad, y1 - y0 + 2.0 * pad)
    }

    /// SVG path relative to its bounding box: each cable is drawn as an
    /// element of its own size, so drawing cost follows the cable, not the
    /// canvas (canvas-sized paths cost a whole core while scrolling a 48 x 24
    /// mix; measured).
    fn svg_local(&self) -> String {
        let (ox, oy, _, _) = self.bbox();
        let [a, b, c, d] = self.p.map(|(x, y)| (x - ox, y - oy));
        format!("M {:.1} {:.1} C {:.1} {:.1} {:.1} {:.1} {:.1} {:.1}", a.0, a.1, b.0, b.1, c.0, c.1, d.0, d.1)
    }

    /// Distance from (x, y) to the curve (sampled).
    fn distance(&self, x: f32, y: f32) -> f32 {
        let pts: Vec<(f32, f32)> = (0..=32).map(|i| self.at(i as f32 / 32.0)).collect();
        pts.windows(2)
            .map(|s| {
                let ((ax, ay), (bx, by)) = (s[0], s[1]);
                let (vx, vy) = (bx - ax, by - ay);
                let len2 = (vx * vx + vy * vy).max(1e-6);
                let t = (((x - ax) * vx + (y - ay) * vy) / len2).clamp(0.0, 1.0);
                let (px, py) = (ax + t * vx, ay + t * vy);
                ((x - px).powi(2) + (y - py).powi(2)).sqrt()
            })
            .fold(f32::MAX, f32::min)
    }
}

/// Hit-testing data of the drawn patchbay.
#[derive(Default)]
pub struct Layout {
    nodes: Vec<NodeBox>,
    wires: Vec<WireGeom>,
    /// Output nodes' targets, by output index.
    outputs: Vec<BusOutput>,
}

impl Layout {
    fn node(&self, kind: i32, id: u32) -> Option<&NodeBox> {
        self.nodes.iter().find(|n| n.kind == kind && n.id == id)
    }
    /// The selectable cable nearest (x, y), within a few pixels.
    fn wire_at(&self, x: f32, y: f32) -> Option<&WireGeom> {
        self.wires
            .iter()
            .filter(|w| w.kind != OUTPUT)
            .map(|w| (w, w.distance(x, y)))
            .filter(|(_, d)| *d <= 7.0)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(w, _)| w)
    }
    /// The node under (x, y) that has an input.
    fn target_at(&self, x: f32, y: f32) -> Option<&NodeBox> {
        self.nodes.iter().find(|n| n.has_in && n.contains(x, y, 10.0))
    }
}

/// Bus columns: a bus sits one column right of every bus that sends to it,
/// so submix cables always run left to right.
fn bus_depths(cfg: &MixerConfig) -> Vec<usize> {
    let mut depth = vec![0usize; cfg.buses.len()];
    let order = cfg.bus_order().unwrap_or_else(|| (0..cfg.buses.len()).collect());
    for i in order {
        for s in &cfg.buses[i].sends {
            if let Some(t) = cfg.buses.iter().position(|b| b.id == s.bus) {
                depth[t] = depth[t].max(depth[i] + 1);
            }
        }
    }
    depth
}

/// Where buses can play: the Windows default, each playback device, and each
/// cable channel pair. (name, detail, target)
fn output_targets(cfg: &MixerConfig, devices: &[DeviceInfo]) -> Vec<(String, String, BusOutput)> {
    let mut v = vec![("Windows default".to_string(), view::device_name(devices, Flow::Render, None), BusOutput::device(None))];
    for d in devices.iter().filter(|d| d.flow == Flow::Render && d.cable.is_none()) {
        v.push((d.name.clone(), "Playback device".into(), BusOutput::device(Some(d.id.clone()))));
    }
    for c in &cfg.virtual_devices.cables {
        for first in (0..c.channels).step_by(2) {
            v.push((
                format!("{}{}", c.name, view::pair_label(first, c.channels)),
                "Virtual cable · apps record it".into(),
                BusOutput::Cable { cable: c.id, first_channel: first },
            ));
        }
    }
    v
}

/// Stable key of an output box (its index changes as devices come and go).
fn output_key(o: &BusOutput) -> String {
    match o {
        BusOutput::Device { device_id: None, .. } => "o:default".into(),
        BusOutput::Device { device_id: Some(id), .. } => format!("o:dev:{id}"),
        BusOutput::Cable { cable, first_channel } => format!("o:cable:{cable}:{first_channel}"),
        BusOutput::None => "o:none".into(),
        BusOutput::Asio { .. } => "o:asio".into(),
        BusOutput::Vban { stream } => format!("o:vban:{stream}"),
    }
}

/// Lay out the patchbay: inputs, bus columns by depth, outputs. Also
/// returns (name, detail, colour) per node.
fn layout(cfg: &MixerConfig, devices: &[DeviceInfo], placed: &HashMap<String, (f32, f32)>) -> (Layout, Vec<(String, String, String)>) {
    let mut lay = Layout::default();
    let mut text: Vec<(String, String, String)> = Vec::new();
    let col_x = |c: usize| MARGIN + c as f32 * (NODE_W + COL_GAP);
    let row_y = |r: usize| TOP + r as f32 * (NODE_H + ROW_GAP);
    for (r, s) in cfg.strips.iter().enumerate() {
        lay.nodes.push(NodeBox { kind: INPUT, id: s.id, x: col_x(0), y: row_y(r), has_in: false, key: format!("i:{}", s.id) });
        text.push((s.name.clone(), view::source_label(s, cfg, devices), s.color.clone()));
    }
    let depth = bus_depths(cfg);
    let bus_cols = depth.iter().copied().max().map(|d| d + 1).unwrap_or(1);
    let mut rows_in_col = vec![0usize; bus_cols];
    for (i, b) in cfg.buses.iter().enumerate() {
        let c = depth[i];
        lay.nodes.push(NodeBox { kind: BUS, id: b.id, x: col_x(1 + c), y: row_y(rows_in_col[c]), has_in: true, key: format!("b:{}", b.id) });
        rows_in_col[c] += 1;
        let sub = if b.mix_minus.is_some() { "Mix-minus bus".to_string() } else { view::output_label(b, cfg, devices) };
        text.push((b.name.clone(), sub, b.color.clone()));
    }
    let out_col = 1 + bus_cols;
    for (r, (name, sub, target)) in output_targets(cfg, devices).into_iter().enumerate() {
        lay.nodes.push(NodeBox { kind: OUTPUT, id: r as u32, x: col_x(out_col), y: row_y(r), has_in: true, key: output_key(&target) });
        text.push((name, sub, "#5a716d".into()));
        lay.outputs.push(target);
    }
    // Boxes moved by hand.
    for n in &mut lay.nodes {
        if let Some(&(x, y)) = placed.get(&n.key) {
            (n.x, n.y) = (x, y);
        }
    }
    // Cables: routes (own and automatic), sends, bus outputs.
    for s in &cfg.strips {
        for b in &cfg.buses {
            if cfg.effective_route(s, b).is_some() {
                if let (Some(f), Some(t)) = (lay.node(INPUT, s.id), lay.node(BUS, b.id)) {
                    let w = WireGeom::new(ROUTE, s.id, b.id, f.out_port(), t.in_port());
                    lay.wires.push(w);
                }
            }
        }
    }
    for b in &cfg.buses {
        for snd in &b.sends {
            if let (Some(f), Some(t)) = (lay.node(BUS, b.id), lay.node(BUS, snd.bus)) {
                let w = WireGeom::new(SEND, b.id, snd.bus, f.out_port(), t.in_port());
                lay.wires.push(w);
            }
        }
        if let Some(oi) = lay.outputs.iter().position(|o| *o == b.output) {
            if let (Some(f), Some(t)) = (lay.node(BUS, b.id), lay.node(OUTPUT, oi as u32)) {
                let w = WireGeom::new(OUTPUT, b.id, oi as u32, f.out_port(), t.in_port());
                lay.wires.push(w);
            }
        }
    }
    (lay, text)
}

impl App {
    /// Rebuild the patchbay (with the matrix, on every config change).
    pub(crate) fn refresh_patchbay(&mut self) {
        let Some(ui) = self.ui() else { return };
        let Some(cfg) = &self.config else { return };
        let store = ui.global::<Store>();
        let (lay, text) = layout(cfg, &self.devices, &self.prefs.patchbay);
        let used: Vec<bool> = lay.outputs.iter().map(|o| cfg.buses.iter().any(|b| b.output == *o)).collect();
        let nodes: Vec<PbNode> = lay
            .nodes
            .iter()
            .zip(&text)
            .map(|(n, (name, sub, color))| PbNode {
                kind: n.kind,
                id: n.id as i32,
                x: n.x,
                y: n.y,
                w: NODE_W,
                h: NODE_H,
                name: name.clone().into(),
                sub: sub.clone().into(),
                color: view::color(color),
                has_in: n.has_in,
                has_out: n.kind != OUTPUT,
                used: n.kind != OUTPUT || used[n.id as usize],
            })
            .collect();
        let color_of = |kind: i32, id: u32| match kind {
            ROUTE => cfg.strip(id).map(|s| s.color.clone()),
            _ => cfg.bus(id).map(|b| b.color.clone()),
        };
        // Cables go into the picture tiles, except the selected one (drawn on
        // its own, in the theme's text colour); levels not at 0 dB get labels.
        let mut inks = Vec::new();
        let mut labels = Vec::new();
        let mut taken: Vec<(f32, f32)> = Vec::new();
        let mut sel_wire = PbWire::default();
        for w in &lay.wires {
            let (level, auto) = match w.kind {
                ROUTE => match cfg.strip(w.from).and_then(|s| s.route(w.to)) {
                    Some(r) => (r.level_db, false),
                    None => (0.0, true),
                },
                SEND => (cfg.bus(w.from).and_then(|b| b.send(w.to)).map(|s| s.level_db).unwrap_or(0.0), false),
                _ => (0.0, false),
            };
            if self.mx_sel == Some((w.kind, w.from, w.to)) {
                let (x, y, bw, bh) = w.bbox();
                sel_wire = PbWire { path: w.svg_local().into(), x, y, w: bw, h: bh };
            } else {
                let faint = auto || w.kind == OUTPUT;
                let c = view::color(&color_of(w.kind, w.from).unwrap_or_default());
                let alpha = if faint { 0.35f32 } else { 0.85 };
                inks.push(Ink { p: w.p, rgba: [c.red(), c.green(), c.blue(), (alpha * 255.0).round() as u8], width: if faint { 1.5 } else { 2.0 } });
            }
            if w.kind != OUTPUT && level.abs() >= 0.05 {
                if let Some((x, y)) = label_spot(w, &taken, &lay.nodes) {
                    taken.push((x, y));
                    labels.push(PbLabel { text: cell_db(level).into(), x, y });
                }
            }
        }
        let width = lay.nodes.iter().map(|n| n.x + NODE_W).fold(0.0, f32::max) + MARGIN;
        let height = lay.nodes.iter().map(|n| n.y + NODE_H).fold(0.0, f32::max) + MARGIN;
        // Boxes update in place when the count is the same: a box being
        // dragged must keep its element (and its pointer grab).
        store.set_pb_nodes(crate::reuse_model(store.get_pb_nodes(), nodes));
        store.set_pb_sel_wire(sel_wire);
        store.set_pb_labels(crate::reuse_model(store.get_pb_labels(), labels));
        store.set_pb_width(width);
        store.set_pb_height(height);
        self.pb_tiles.set_inks(inks, (width, height));
        self.show_cable_tiles();
        store.set_pb_custom(!self.prefs.patchbay.is_empty());
        self.pb = lay;
    }

    /// A box is being dragged to (x, y); `done` when released. Positions
    /// snap to a 4 px grid and are saved with the window's preferences.
    pub(crate) fn pb_move(&mut self, kind: i32, id: u32, x: f32, y: f32, done: bool) {
        let Some(key) = self.pb.node(kind, id).map(|n| n.key.clone()) else { return };
        let snap = |v: f32| ((v / 4.0).round() * 4.0).clamp(0.0, 20_000.0);
        self.prefs.patchbay.insert(key, (snap(x), snap(y)));
        self.refresh_patchbay();
        if done {
            self.save_prefs();
        }
    }

    /// Back to the automatic layout.
    pub(crate) fn pb_reset(&mut self) {
        self.prefs.patchbay.clear();
        self.save_prefs();
        self.refresh_patchbay();
    }

    /// Draw the cable tiles the patchbay's view needs and hand any change
    /// to the window.
    pub(crate) fn show_cable_tiles(&mut self) {
        let Some(ui) = self.ui() else { return };
        let Some(tiles) = self.pb_tiles.update(ui.window().scale_factor()) else { return };
        let rows: Vec<PbTile> = tiles
            .into_iter()
            .map(|((c, r), img)| PbTile { x: c as f32 * TILE, y: r as f32 * TILE, w: TILE, h: TILE, img })
            .collect();
        ui.global::<Store>().set_pb_tiles(ModelRc::new(VecModel::from(rows)));
    }

    /// The patchbay closed (page, view or window mode changed): free its
    /// tiles. It reports its view again when it opens.
    pub(crate) fn hide_cable_tiles(&mut self) {
        self.pb_tiles.set_view(None);
        self.show_cable_tiles();
    }

    /// A cable was dragged from node (kind, id) and released at (x, y).
    pub(crate) fn pb_drop(&mut self, kind: i32, id: u32, x: f32, y: f32) {
        let Some(t) = self.pb.target_at(x, y).cloned() else { return };
        match (kind, t.kind) {
            (INPUT, BUS) => self.mx_click(ROUTE, id, t.id),
            (BUS, BUS) => self.mx_click(SEND, id, t.id),
            (BUS, OUTPUT) => {
                let (Some(output), Some(cfg)) = (self.pb.outputs.get(t.id as usize).cloned(), self.config.clone()) else { return };
                if cfg.bus(id).is_some_and(|b| b.output == output) {
                    return;
                }
                let cmd = Command::SetBusOutput { bus: id, output };
                if let Some(why) = refusal(&cfg, &cmd) {
                    return self.notify(&why);
                }
                self.cmd(cmd);
            }
            (INPUT, OUTPUT) => self.notify("Inputs reach outputs through a bus: drop the cable on a bus"),
            _ => {}
        }
    }

    /// Click on the canvas: select the nearest cable, or clear the selection.
    pub(crate) fn pb_click(&mut self, x: f32, y: f32) {
        self.mx_sel = self.pb.wire_at(x, y).map(|w| (w.kind, w.from, w.to));
        self.refresh_routing();
    }

    pub(crate) fn pb_double(&mut self, x: f32, y: f32) {
        if let Some(w) = self.pb.wire_at(x, y).cloned() {
            self.mx_double(w.kind, w.from, w.to);
        }
    }
}

/// A generated mix for testing the Routing page at size (--dev-demo-mix):
/// `strips` inputs (every third one a cable) x `buses` buses, each input
/// routed to 4 buses, and a chain of 6 submixes.
pub(crate) fn demo_mix(strips: usize, buses: usize) -> MixerConfig {
    use tidepool_proto::model::{StripSource, MAX_BUSES, MAX_STRIPS};
    let (strips, buses) = (strips.clamp(1, MAX_STRIPS), buses.clamp(2, MAX_BUSES));
    let mut c = MixerConfig::default_layout();
    for i in 0..4 {
        let _ = c.apply(&Command::AddCable { name: Some(format!("Cable {}", i + 1)), model: None });
    }
    let cables: Vec<u32> = c.virtual_devices.cables.iter().map(|x| x.id).collect();
    while c.buses.len() < buses {
        let _ = c.apply(&Command::AddBus { name: None, output: None });
    }
    while c.strips.len() < strips {
        let _ = c.apply(&Command::AddStrip { name: None, source: None });
    }
    let sids: Vec<u32> = c.strips.iter().map(|s| s.id).collect();
    let bids: Vec<u32> = c.buses.iter().map(|b| b.id).collect();
    for (i, s) in sids.iter().enumerate() {
        if i % 3 == 0 {
            let _ = c.apply(&Command::SetStripSource { strip: *s, source: StripSource::cable(cables[i % cables.len()]) });
        }
        for k in 0..4 {
            let _ = c.apply(&Command::SetRoute { strip: *s, bus: bids[(i + k * 5) % bids.len()], on: true, level_db: Some(-(k as f32) * 3.0) });
        }
    }
    for w in bids.windows(2).take(6) {
        let _ = c.apply(&Command::SetBusSend { from: w[0], to: w[1], on: true, level_db: None });
    }
    // A longer effect chain on the first input, for the Effects tab.
    {
        use tidepool_proto::effects::EffectType;
        use tidepool_proto::model::Target;
        let target = Target::Strip(sids[0]);
        for t in [EffectType::Filter, EffectType::DeEsser, EffectType::Multiband, EffectType::Limiter, EffectType::Reverb] {
            let _ = c.apply(&Command::AddEffect { target, effect_type: t, index: None });
        }
        // The second input ducks under the first.
        if let Some(&second) = sids.get(1) {
            let t = Target::Strip(second);
            let _ = c.apply(&Command::AddEffect { target: t, effect_type: EffectType::Ducker, index: None });
            if let Some(duck) = c.strip(second).and_then(|s| s.effects.last()).map(|e| e.id) {
                let _ = c.apply(&Command::SetEffectKey { target: t, effect: duck, key: Some(target) });
            }
        }
        // The third has noise suppression.
        if let Some(&third) = sids.get(2) {
            let _ = c.apply(&Command::AddEffect { target: Target::Strip(third), effect_type: EffectType::Denoise, index: None });
        }
        // Two record tracks (Record page): the first input and the main bus.
        let _ = c.apply(&Command::SetRecordTracks { tracks: vec![target, Target::Bus(bids[0])] });
        // Two saved presets, for the preset menus and Settings → Presets.
        let _ = c.apply(&Command::SaveChainPreset { target, name: "My voice chain".into() });
        if let Some(comp) = c.strip(sids[0]).and_then(|s| s.effects.iter().find(|e| e.kind.effect_type() == EffectType::Compressor)).map(|e| e.id) {
            let _ = c.apply(&Command::SaveEffectPreset { target, effect: comp, name: "My squash".into() });
        }
    }
    c
}

/// Wire the routing page's callbacks.
pub fn connect(store: &Store) {
    use crate::with_app;
    store.on_mx_click(|kind, from, to| {
        with_app(|a| a.mx_click(kind, from as u32, to as u32));
    });
    store.on_mx_key(|key| with_app(|a| a.mx_key(key.as_str())).unwrap_or(false));
    store.on_mx_double(|kind, from, to| {
        with_app(|a| a.mx_double(kind, from as u32, to as u32));
    });
    store.on_mx_sel_level(|v| {
        with_app(|a| a.mx_level(v));
    });
    store.on_mx_sel_delay(|v| {
        with_app(|a| a.mx_delay(v));
    });
    store.on_mx_pre_toggle(|| {
        with_app(|a| a.mx_pre());
    });
    store.on_mx_channels_selected(|i| {
        with_app(|a| a.mx_channels(i));
    });
    store.on_mx_sel_remove(|| {
        with_app(|a| a.mx_remove());
    });
    store.on_mx_sel_own(|| {
        with_app(|a| a.mx_own());
    });
    store.on_pb_drop(|kind, id, x, y| {
        with_app(|a| a.pb_drop(kind, id as u32, x, y));
    });
    store.on_pb_click(|x, y| {
        with_app(|a| a.pb_click(x, y));
    });
    store.on_pb_move(|kind, id, x, y, done| {
        with_app(|a| a.pb_move(kind, id as u32, x, y, done));
    });
    store.on_pb_reset(|| {
        with_app(|a| a.pb_reset());
    });
    store.on_pb_double(|x, y| {
        with_app(|a| a.pb_double(x, y));
    });
    // Sent by the patchbay's init too, which may run while the app is busy.
    store.on_pb_view(|x, y, w, h| {
        crate::with_app_soon(move |a| {
            a.pb_tiles.set_view(Some((x, y, w, h)));
            a.show_cable_tiles();
        });
    });
    store.on_pb_hide(|| crate::with_app_soon(|a| a.hide_cable_tiles()));
    store.on_mx_sel_close(|| {
        with_app(|a| a.mx_close());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_levels_are_short() {
        assert_eq!(cell_db(0.0), "0 dB");
        assert_eq!(cell_db(-6.0), "-6 dB");
        assert_eq!(cell_db(3.0), "+3 dB");
        assert_eq!(cell_db(-4.5), "-4.5 dB");
        assert_eq!(cell_db(FADER_OFF_DB), "off");
    }

    #[test]
    fn cells_show_routes_mix_minus_and_loops() {
        let mut c = MixerConfig::default_layout();
        let (mic, in2) = (c.strips[0].id, c.strips[1].id);
        let (a1, a2) = (c.buses[0].id, c.buses[1].id);
        c.apply(&Command::SetRoute { strip: mic, bus: a1, on: true, level_db: Some(-6.0) }).unwrap();
        c.apply(&Command::SetRouteDelay { strip: mic, bus: a1, ms: 20.0 }).unwrap();
        c.apply(&Command::SetMixMinus { bus: a2, mix_minus: Some(MixMinus { exclude: vec![in2] }) }).unwrap();
        let (s_mic, s_in2) = (c.strip(mic).unwrap(), c.strip(in2).unwrap());
        let (b1, b2) = (c.bus(a1).unwrap(), c.bus(a2).unwrap());
        let cell = route_cell(&c, s_mic, b1, false);
        assert_eq!((cell.state, cell.text.as_str(), cell.badge.as_str()), (1, "-6 dB", "20 ms"));
        assert_eq!(route_cell(&c, s_mic, b2, false).state, 2, "mix-minus includes the mic automatically");
        assert_eq!(route_cell(&c, s_in2, b2, false).state, 3, "Input 2 is excluded");
        assert_eq!(route_cell(&c, s_in2, b1, false).state, 0);
        // Sends: the diagonal is impossible; A1 -> A2 then makes A2 -> A1 a loop.
        assert_eq!(send_cell(&c, b1, b1, false).state, 4);
        c.apply(&Command::SetBusSend { from: a1, to: a2, on: true, level_db: None }).unwrap();
        let (b1, b2) = (c.bus(a1).unwrap(), c.bus(a2).unwrap());
        assert_eq!(send_cell(&c, b1, b2, false).state, 1);
        let back = send_cell(&c, b2, b1, false);
        assert_eq!(back.state, 4);
        assert!(back.hint.contains("loop"), "{}", back.hint);
    }

    #[test]
    fn a_rows_cells_keep_their_model_so_a_double_click_reaches_the_same_cell() {
        use slint::Model;
        let cell = |selected| MxCell { selected, ..Default::default() };
        let row = |id, cells: ModelRc<MxCell>| MxRow { id, cells, ..Default::default() };
        let first = ModelRc::new(VecModel::from(vec![cell(false), cell(false)]));
        let cur: ModelRc<MxRow> = ModelRc::new(VecModel::from(vec![row(7, first.clone())]));
        // The first click selects the cell, and the matrix refreshes: the same
        // row's cells stay in the same model, updated in place.
        let kept = keep_cells(&cur, 0, 7, vec![cell(true), cell(false)]);
        assert!(kept == first, "a new model would make the window build every cell again");
        assert!(first.row_data(0).unwrap().selected);
        // Another row in that place, or another number of cells: a new model.
        assert!(keep_cells(&cur, 0, 8, vec![cell(false), cell(false)]) != first);
        assert!(keep_cells(&cur, 0, 7, vec![cell(false)]) != first);
        assert!(keep_cells(&cur, 1, 7, vec![cell(false), cell(false)]) != first);
    }

    #[test]
    fn patchbay_layout_columns_and_hit_testing() {
        let mut c = MixerConfig::default_layout();
        let (mic, in2) = (c.strips[0].id, c.strips[1].id);
        let (a1, a2) = (c.buses[0].id, c.buses[1].id);
        c.apply(&Command::SetRoute { strip: mic, bus: a2, on: true, level_db: Some(-6.0) }).unwrap();
        c.apply(&Command::SetRoute { strip: in2, bus: a1, on: true, level_db: None }).unwrap();
        // A2 is a submix feeding A1: A2 must sit left of A1.
        c.apply(&Command::SetBusSend { from: a2, to: a1, on: true, level_db: None }).unwrap();
        let (lay, text) = layout(&c, &[], &HashMap::new());
        assert_eq!(text.len(), lay.nodes.len());
        let (n_a1, n_a2) = (lay.node(BUS, a1).unwrap(), lay.node(BUS, a2).unwrap());
        assert!(n_a2.x < n_a1.x, "submix A2 is a column left of A1");
        let inputs_x = lay.node(INPUT, mic).unwrap().x;
        let outputs: Vec<&NodeBox> = lay.nodes.iter().filter(|n| n.kind == OUTPUT).collect();
        assert!(outputs.iter().all(|o| o.x > n_a1.x && o.x > inputs_x), "outputs on the right");
        // Cables: 2 routes + 1 send + A1's output (Windows default; A2 plays nowhere).
        let kinds: Vec<i32> = lay.wires.iter().map(|w| w.kind).collect();
        assert_eq!(kinds.iter().filter(|&&k| k == ROUTE).count(), 2);
        assert_eq!(kinds.iter().filter(|&&k| k == SEND).count(), 1);
        assert_eq!(kinds.iter().filter(|&&k| k == OUTPUT).count(), 1);
        // Every cable runs left to right.
        assert!(lay.wires.iter().all(|w| w.p[3].0 > w.p[0].0));
        // Each cable's box holds its whole curve (drawn in box coordinates).
        for w in &lay.wires {
            let (bx, by, bw, bh) = w.bbox();
            assert!((0..=16).map(|i| w.at(i as f32 / 16.0)).all(|(x, y)| x > bx && x < bx + bw && y > by && y < by + bh));
            assert!(w.svg_local().starts_with("M 4.0 "), "starts 4 px (the padding) inside its box: {}", w.svg_local());
        }
        // Clicking on a cable's middle finds it; empty space finds nothing.
        let w = lay.wires.iter().find(|w| w.kind == ROUTE && w.from == mic).unwrap();
        let (mx, my) = w.at(0.5);
        let hit = lay.wire_at(mx + 3.0, my).unwrap();
        assert_eq!((hit.kind, hit.from, hit.to), (ROUTE, mic, a2));
        assert!(lay.wire_at(mx, my + 200.0).is_none());
        // Output cables aren't selectable (they show where a bus plays).
        let o = lay.wires.iter().find(|w| w.kind == OUTPUT).unwrap();
        let (ox, oy) = o.at(0.5);
        assert!(lay.wire_at(ox, oy).is_none_or(|w| w.kind != OUTPUT));
        // Drop targets: a bus centre; an input isn't one.
        assert_eq!(lay.target_at(n_a1.x + 20.0, n_a1.y + 20.0).map(|n| (n.kind, n.id)), Some((BUS, a1)));
        let n_mic = lay.node(INPUT, mic).unwrap();
        assert!(lay.target_at(n_mic.x + 20.0, n_mic.y + 20.0).is_none());
        // The first output is the Windows default, where A1 plays.
        assert_eq!(lay.outputs[0], BusOutput::device(None));
        // A box moved by hand keeps its place, and its cables follow it.
        let placed: HashMap<String, (f32, f32)> = [(format!("b:{a1}"), (900.0, 400.0))].into_iter().collect();
        let (moved, _) = layout(&c, &[], &placed);
        let n = moved.node(BUS, a1).unwrap();
        assert_eq!((n.x, n.y), (900.0, 400.0));
        let into_a1 = moved.wires.iter().find(|w| w.kind == ROUTE && w.to == a1).unwrap();
        assert_eq!(into_a1.p[3], n.in_port());
        assert_eq!(moved.node(BUS, a2), lay.node(BUS, a2), "other boxes stay put");
    }

    #[test]
    fn cable_labels_cover_no_box_and_no_other_label() {
        // The demo mix routes every input to every bus: 18 cables meet at
        // three boxes, where labels used to pile up and hide the cable ends.
        let c = demo_mix(6, 3);
        let (lay, _) = layout(&c, &[], &HashMap::new());
        let mut taken: Vec<(f32, f32)> = Vec::new();
        for w in lay.wires.iter().filter(|w| w.kind != OUTPUT) {
            if let Some(spot) = label_spot(w, &taken, &lay.nodes) {
                taken.push(spot);
            }
        }
        assert!(taken.len() >= 3, "some cables keep a label: {}", taken.len());
        for (i, &(x, y)) in taken.iter().enumerate() {
            for &(ox, oy) in &taken[..i] {
                assert!((x - ox).abs() >= LABEL_W || (y - oy).abs() >= LABEL_H, "labels at ({x}, {y}) and ({ox}, {oy}) overlap");
            }
            for n in &lay.nodes {
                let inside_x = x + LABEL_W / 2.0 > n.x && x - LABEL_W / 2.0 < n.x + NODE_W;
                let inside_y = y + LABEL_H / 2.0 > n.y && y - LABEL_H / 2.0 < n.y + NODE_H;
                assert!(!(inside_x && inside_y), "label at ({x}, {y}) covers box {}", n.key);
            }
        }
        // A cable whose every spot is taken gets no label.
        let w = lay.wires.iter().find(|w| w.kind == ROUTE).unwrap();
        let all: Vec<(f32, f32)> = [0.82, 0.7, 0.58, 0.46].into_iter().map(|t| w.at(t)).collect();
        assert_eq!(label_spot(w, &all, &[]), None);
    }

    #[test]
    fn a_big_mix_builds_quickly() {
        let c = demo_mix(48, 24);
        let t = std::time::Instant::now();
        let (lay, _) = layout(&c, &[], &HashMap::new());
        let mut cells = 0;
        for s in &c.strips {
            for b in &c.buses {
                std::hint::black_box(route_cell(&c, s, b, false));
                cells += 1;
            }
        }
        for f in &c.buses {
            for b in &c.buses {
                std::hint::black_box(send_cell(&c, f, b, false));
                cells += 1;
            }
        }
        let ms = t.elapsed().as_secs_f64() * 1e3;
        eprintln!("48 x 24 mix: {} nodes, {} cables, {cells} matrix cells in {ms:.1} ms", lay.nodes.len(), lay.wires.len());
        assert!(ms < 250.0, "{ms:.1} ms");
    }
}
