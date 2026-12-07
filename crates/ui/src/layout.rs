//! Interface modes and layout (Settings → Interface, and the mode menu in
//! the top bar): standard, compact, vertical and minimal modes; performance
//! mode; strip width; the sidebar's pages and labels; the inspector's width (and its height under the rows in vertical mode);
//! which channels compact and minimal modes show; and a window size and
//! place for each mode. Saved in ui.json with the other window preferences.
//! Nothing here touches the mix, so switching never interrupts audio.

use std::collections::HashMap;

use slint::{ComponentHandle, SharedString};
use tidepool_proto::model::MixerConfig;

use crate::{view, with_app, App, Layout, RowRef, ShownRow};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Standard,
    /// The mixer only: chosen channels as narrow strips.
    Compact,
    /// Rows instead of strips, for portrait screens.
    Vertical,
    /// Only the chosen faders and mutes, in a small window; no meters.
    Minimal,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Standard, Mode::Compact, Mode::Vertical, Mode::Minimal];

    pub fn index(self) -> i32 {
        Mode::ALL.iter().position(|m| *m == self).unwrap_or(0) as i32
    }

    pub fn key(self) -> &'static str {
        match self {
            Mode::Standard => "standard",
            Mode::Compact => "compact",
            Mode::Vertical => "vertical",
            Mode::Minimal => "minimal",
        }
    }

    /// The window's size when this mode has none saved yet (logical px).
    fn default_size(self, rows: usize) -> (f32, f32) {
        match self {
            Mode::Standard => (1360.0, 820.0),
            Mode::Compact => (860.0, 560.0),
            Mode::Vertical => (680.0, 1000.0),
            Mode::Minimal => (400.0, 54.0 + rows.max(1) as f32 * 46.0 + 10.0),
        }
    }
}

/// Where a mode's window was: position in physical pixels (as Windows
/// places it), size in logical pixels (so it survives a scale change).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub x: i32,
    pub y: i32,
    pub w: f32,
    pub h: f32,
    pub maximized: bool,
}

/// The layout preferences.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub mode: Mode,
    pub performance: bool,
    pub strip_width: f32,
    pub nav_labels: bool,
    /// Pages switched off in the sidebar.
    pub nav_hidden: Vec<i32>,
    pub inspector_width: f32,
    /// The inspector under the rows (vertical mode).
    pub inspector_height: f32,
    /// Channels compact mode leaves out ("s:3", "b:1"); new ones show.
    pub compact_hidden: Vec<String>,
    /// What minimal mode shows; None until the user picks (then the first
    /// output and every input).
    pub minimal_shown: Option<Vec<String>>,
    pub windows: HashMap<String, Geometry>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            mode: Mode::Standard,
            performance: false,
            strip_width: 126.0,
            nav_labels: true,
            nav_hidden: Vec::new(),
            inspector_width: 340.0,
            inspector_height: 420.0,
            compact_hidden: Vec::new(),
            minimal_shown: None,
            windows: HashMap::new(),
        }
    }
}

pub const STRIP_WIDTHS: [(&str, f32); 3] = [("Narrow", 112.0), ("Normal", 126.0), ("Wide", 152.0)];
/// The sidebar's order (page numbers, as in app.slint).
pub const NAV_ORDER: [i32; 8] = [0, 1, 6, 7, 2, 3, 4, 5];
/// Pages that can't be switched off: the mixer, and Settings (the way back).
const ALWAYS_SHOWN: [i32; 2] = [0, crate::PAGE_SETTINGS];
pub const INSPECTOR_WIDTH: (f32, f32) = (300.0, 640.0);
/// Smallest and largest height of the inspector under the rows.
pub const INSPECTOR_HEIGHT: (f32, f32) = (240.0, 900.0);

pub fn key(kind: i32, id: u32) -> String {
    format!("{}:{id}", if kind == 1 { "s" } else { "b" })
}

impl View {
    pub fn from_json(v: &serde_json::Value) -> View {
        let mut l = View::default();
        let Some(o) = v.get("view") else { return l };
        if let Some(m) = o.get("mode").and_then(|x| x.as_str()) {
            l.mode = Mode::ALL.into_iter().find(|x| x.key() == m).unwrap_or_default();
        }
        l.performance = o.get("performance").and_then(|x| x.as_bool()).unwrap_or(false);
        if let Some(w) = o.get("strip_width").and_then(|x| x.as_f64()) {
            l.strip_width = STRIP_WIDTHS[crate::look::nearest(&STRIP_WIDTHS, w as f32)].1;
        }
        l.nav_labels = o.get("nav_labels").and_then(|x| x.as_bool()).unwrap_or(true);
        if let Some(a) = o.get("nav_hidden").and_then(|x| x.as_array()) {
            l.nav_hidden = a.iter().filter_map(|p| p.as_i64()).map(|p| p as i32).filter(|p| NAV_ORDER.contains(p) && !ALWAYS_SHOWN.contains(p)).collect();
        }
        if let Some(w) = o.get("inspector_width").and_then(|x| x.as_f64()) {
            l.inspector_width = (w as f32).clamp(INSPECTOR_WIDTH.0, INSPECTOR_WIDTH.1);
        }
        if let Some(h) = o.get("inspector_height").and_then(|x| x.as_f64()) {
            l.inspector_height = (h as f32).clamp(INSPECTOR_HEIGHT.0, INSPECTOR_HEIGHT.1);
        }
        let keys = |x: &serde_json::Value| -> Vec<String> {
            x.as_array().map(|a| a.iter().filter_map(|k| k.as_str()).filter(|k| valid_key(k)).map(String::from).collect()).unwrap_or_default()
        };
        if let Some(a) = o.get("compact_hidden") {
            l.compact_hidden = keys(a);
        }
        l.minimal_shown = o.get("minimal_shown").filter(|x| x.is_array()).map(keys);
        if let Some(ws) = o.get("windows").and_then(|x| x.as_object()) {
            for (mode, g) in ws {
                let Some(a) = g.as_array() else { continue };
                let num = |i: usize| a.get(i).and_then(|x| x.as_f64()).filter(|x| x.is_finite());
                if let (Some(x), Some(y), Some(w), Some(h)) = (num(0), num(1), num(2), num(3)) {
                    if Mode::ALL.iter().any(|m| m.key() == mode) && w >= 100.0 && h >= 60.0 {
                        let maximized = a.get(4).and_then(|x| x.as_bool()).unwrap_or(false);
                        l.windows.insert(mode.clone(), Geometry { x: x as i32, y: y as i32, w: w.min(10_000.0) as f32, h: h.min(10_000.0) as f32, maximized });
                    }
                }
            }
        }
        l
    }

    pub fn to_json(&self, obj: &mut serde_json::Map<String, serde_json::Value>) {
        use serde_json::json;
        let windows: serde_json::Map<String, serde_json::Value> =
            self.windows.iter().map(|(k, g)| (k.clone(), json!([g.x, g.y, g.w.round(), g.h.round(), g.maximized]))).collect();
        obj.insert(
            "view".into(),
            json!({
                "mode": self.mode.key(),
                "performance": self.performance,
                "strip_width": self.strip_width,
                "nav_labels": self.nav_labels,
                "nav_hidden": self.nav_hidden,
                "inspector_width": self.inspector_width.round(),
                "inspector_height": self.inspector_height.round(),
                "compact_hidden": self.compact_hidden,
                "minimal_shown": self.minimal_shown,
                "windows": windows,
            }),
        );
    }

    pub fn nav_pages(&self) -> Vec<i32> {
        NAV_ORDER.into_iter().filter(|p| !self.nav_hidden.contains(p)).collect()
    }

    pub fn in_compact(&self, kind: i32, id: u32) -> bool {
        !self.compact_hidden.contains(&key(kind, id))
    }

    pub fn in_minimal(&self, cfg: &MixerConfig, kind: i32, id: u32) -> bool {
        match &self.minimal_shown {
            Some(list) => list.contains(&key(kind, id)),
            None => kind == 1 || cfg.buses.first().is_some_and(|b| b.id == id),
        }
    }

    /// What compact mode shows: indices into the strips and the buses.
    pub fn compact_lists(&self, cfg: &MixerConfig) -> (Vec<i32>, Vec<i32>) {
        let s = cfg.strips.iter().enumerate().filter(|(_, s)| self.in_compact(1, s.id)).map(|(i, _)| i as i32).collect();
        let b = cfg.buses.iter().enumerate().filter(|(_, b)| self.in_compact(2, b.id)).map(|(i, _)| i as i32).collect();
        (s, b)
    }

    /// Minimal mode's rows (kind, index): inputs first, then outputs.
    pub fn minimal_rows(&self, cfg: &MixerConfig) -> Vec<(i32, i32)> {
        let s = cfg.strips.iter().enumerate().filter(|(_, s)| self.in_minimal(cfg, 1, s.id)).map(|(i, _)| (1, i as i32));
        let b = cfg.buses.iter().enumerate().filter(|(_, b)| self.in_minimal(cfg, 2, b.id)).map(|(i, _)| (2, i as i32));
        s.chain(b).collect()
    }

    /// Show or hide a channel in compact (`minimal` false) or minimal mode.
    pub fn toggle_shown(&mut self, cfg: &MixerConfig, kind: i32, id: u32, minimal: bool) {
        let k = key(kind, id);
        if minimal {
            let mut list = self.minimal_shown.clone().unwrap_or_else(|| {
                cfg.strips.iter().filter(|s| self.in_minimal(cfg, 1, s.id)).map(|s| key(1, s.id))
                    .chain(cfg.buses.iter().filter(|b| self.in_minimal(cfg, 2, b.id)).map(|b| key(2, b.id)))
                    .collect()
            });
            match list.iter().position(|x| *x == k) {
                Some(i) => {
                    list.remove(i);
                }
                None => list.push(k),
            }
            self.minimal_shown = Some(list);
        } else {
            match self.compact_hidden.iter().position(|x| *x == k) {
                Some(i) => {
                    self.compact_hidden.remove(i);
                }
                None => self.compact_hidden.push(k),
            }
        }
    }
}

fn valid_key(k: &str) -> bool {
    matches!(k.split_once(':'), Some(("s" | "b", id)) if id.parse::<u32>().is_ok())
}

// ---------- the window ----------

/// Whether a window placed at (x, y) would be on a monitor (they may have
/// changed since it was saved).
#[cfg(windows)]
fn on_screen(x: i32, y: i32) -> bool {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONULL};
    // A point a little inside the title bar.
    !unsafe { MonitorFromPoint(POINT { x: x + 60, y: y + 12 }, MONITOR_DEFAULTTONULL) }.is_invalid()
}

#[cfg(not(windows))]
fn on_screen(_x: i32, _y: i32) -> bool {
    true
}

impl App {
    /// Put the layout preferences and the mode's channel lists on screen.
    pub(crate) fn apply_layout(&self) {
        let Some(ui) = self.ui() else { return };
        let v = &self.prefs.view;
        let l = ui.global::<Layout>();
        l.set_mode(v.mode.index());
        l.set_performance(v.performance);
        l.set_strip_width(v.strip_width);
        l.set_strip_width_items(crate::reuse_model(l.get_strip_width_items(), STRIP_WIDTHS.iter().map(|(n, _)| SharedString::from(*n)).collect::<Vec<_>>()));
        l.set_strip_width_index(crate::look::nearest(&STRIP_WIDTHS, v.strip_width) as i32);
        l.set_nav_labels(v.nav_labels);
        l.set_nav_pages(crate::reuse_model(l.get_nav_pages(), self.sidebar_pages()));
        l.set_nav_on(crate::reuse_model(l.get_nav_on(), (0..8).map(|p| !v.nav_hidden.contains(&p)).collect::<Vec<_>>()));
        l.set_inspector_width(v.inspector_width);
        l.set_inspector_height(v.inspector_height);
        self.refresh_layout_lists();
    }

    /// The channel lists (after any change to the mix or the choices).
    /// The sidebar's pages: the user's choice, without the pages of parts
    /// that are switched off (Settings → Features).
    pub(crate) fn sidebar_pages(&self) -> Vec<i32> {
        let f = self.config.as_ref().map(|c| c.features.clone()).unwrap_or_default();
        let off = |p: i32| (p == crate::PAGE_RECORD && !f.recording) || (p == crate::PAGE_DIAGNOSTICS && !f.diagnostics);
        self.prefs.view.nav_pages().into_iter().filter(|&p| !off(p)).collect()
    }

    pub(crate) fn refresh_layout_lists(&self) {
        let (Some(ui), Some(cfg)) = (self.ui(), self.config.as_ref()) else { return };
        let v = &self.prefs.view;
        let l = ui.global::<Layout>();
        let (s, b) = v.compact_lists(cfg);
        l.set_nav_pages(crate::reuse_model(l.get_nav_pages(), self.sidebar_pages()));
        l.set_compact_strips(crate::reuse_model(l.get_compact_strips(), s));
        l.set_compact_buses(crate::reuse_model(l.get_compact_buses(), b));
        let rows: Vec<RowRef> = v.minimal_rows(cfg).into_iter().map(|(kind, idx)| RowRef { kind, idx }).collect();
        l.set_minimal_rows(crate::reuse_model(l.get_minimal_rows(), rows));
        let shown: Vec<ShownRow> = cfg
            .strips
            .iter()
            .map(|s| (1, s.id, &s.name, &s.color))
            .chain(cfg.buses.iter().map(|b| (2, b.id, &b.name, &b.color)))
            .map(|(kind, id, name, color)| ShownRow {
                kind,
                id: id as i32,
                name: name.clone().into(),
                color: view::color(color),
                compact: v.in_compact(kind, id),
                minimal: v.in_minimal(cfg, kind, id),
            })
            .collect();
        l.set_shown_rows(crate::reuse_model(l.get_shown_rows(), shown));
    }

    /// Remember where this mode's window is (on a mode switch and on close).
    pub(crate) fn save_geometry(&mut self) {
        let Some(ui) = self.ui() else { return };
        let w = ui.window();
        if w.is_minimized() || !w.is_visible() {
            return;
        }
        let key = self.prefs.view.mode.key().to_string();
        let g = if w.is_maximized() {
            // Keep the size it returns to, and note that it was maximized.
            match self.prefs.view.windows.get(&key) {
                Some(old) => Geometry { maximized: true, ..*old },
                None => return,
            }
        } else {
            let (sf, pos, size) = (w.scale_factor(), w.position(), w.size());
            Geometry { x: pos.x, y: pos.y, w: size.width as f32 / sf, h: size.height as f32 / sf, maximized: false }
        };
        self.prefs.view.windows.insert(key, g);
    }

    /// Size and place the window for the current mode.
    pub(crate) fn restore_geometry(&self) {
        let Some(ui) = self.ui() else { return };
        let w = ui.window();
        let mode = self.prefs.view.mode;
        match self.prefs.view.windows.get(mode.key()) {
            Some(g) => {
                w.set_maximized(false);
                w.set_size(slint::LogicalSize::new(g.w, g.h));
                if on_screen(g.x, g.y) {
                    w.set_position(slint::PhysicalPosition::new(g.x, g.y));
                }
                if g.maximized {
                    w.set_maximized(true);
                }
            }
            None => {
                let rows = self.config.as_ref().map_or(1, |c| self.prefs.view.minimal_rows(c).len());
                let (dw, dh) = mode.default_size(rows);
                w.set_maximized(false);
                w.set_size(slint::LogicalSize::new(dw, dh));
            }
        }
    }

    pub(crate) fn set_mode(&mut self, mode: Mode) {
        if mode == self.prefs.view.mode {
            return;
        }
        self.save_geometry();
        self.prefs.view.mode = mode;
        // Compact and minimal modes have no routing page: the patchbay closes.
        if matches!(mode, Mode::Compact | Mode::Minimal) {
            self.hide_cable_tiles();
        }
        self.save_prefs();
        self.apply_layout();
        self.restore_geometry();
        self.set_meter_rate();
    }

    fn change_view(&mut self, f: impl FnOnce(&mut View)) {
        f(&mut self.prefs.view);
        self.save_prefs();
        self.apply_layout();
    }
}

pub fn connect(ui: &crate::AppWindow) {
    let l = ui.global::<Layout>();
    l.on_mode_selected(|i| {
        with_app(|a| a.set_mode(Mode::ALL.get(i.max(0) as usize).copied().unwrap_or_default()));
    });
    l.on_performance_toggle(|| {
        with_app(|a| {
            a.change_view(|v| v.performance = !v.performance);
            a.apply_look();
            a.set_meter_rate();
        });
    });
    l.on_strip_width_selected(|i| {
        with_app(|a| a.change_view(|v| v.strip_width = STRIP_WIDTHS.get(i.max(0) as usize).map_or(126.0, |o| o.1)));
    });
    l.on_nav_labels_toggle(|| {
        with_app(|a| a.change_view(|v| v.nav_labels = !v.nav_labels));
    });
    l.on_nav_toggle(|page| {
        with_app(|a| {
            if ALWAYS_SHOWN.contains(&page) || !NAV_ORDER.contains(&page) {
                return;
            }
            a.change_view(|v| match v.nav_hidden.iter().position(|p| *p == page) {
                Some(i) => {
                    v.nav_hidden.remove(i);
                }
                None => v.nav_hidden.push(page),
            });
        });
    });
    l.on_inspector_resized(|| {
        with_app(|a| {
            if let Some(ui) = a.ui() {
                let w = ui.global::<Layout>().get_inspector_width();
                let h = ui.global::<Layout>().get_inspector_height();
                a.change_view(|v| {
                    v.inspector_width = w.clamp(INSPECTOR_WIDTH.0, INSPECTOR_WIDTH.1);
                    v.inspector_height = h.clamp(INSPECTOR_HEIGHT.0, INSPECTOR_HEIGHT.1);
                });
            }
        });
    });
    l.on_shown_toggle(|kind, id, minimal| {
        with_app(|a| {
            let Some(cfg) = a.config.clone() else { return };
            a.change_view(|v| v.toggle_shown(&cfg, kind, id as u32, minimal));
        });
    });
    // Closing the window: remember where it was.
    ui.window().on_close_requested(|| {
        with_app(|a| {
            a.save_geometry();
            a.save_prefs();
        });
        slint::CloseRequestResponse::HideWindow
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tidepool_proto::model::Command;

    #[test]
    fn view_round_trips_and_ignores_junk() {
        let mut v = View { mode: Mode::Vertical, performance: true, strip_width: 152.0, nav_labels: false, inspector_width: 420.0, inspector_height: 600.0, ..Default::default() };
        v.nav_hidden = vec![1, 4];
        v.compact_hidden = vec!["s:3".into()];
        v.minimal_shown = Some(vec!["b:1".into(), "s:2".into()]);
        v.windows.insert("vertical".into(), Geometry { x: -1900, y: 40, w: 700.0, h: 1100.0, maximized: false });
        v.windows.insert("standard".into(), Geometry { x: 10, y: 10, w: 1360.0, h: 820.0, maximized: true });
        let mut obj = serde_json::Map::new();
        v.to_json(&mut obj);
        assert_eq!(View::from_json(&serde_json::Value::Object(obj)), v);
        // Files from before step 2 have no "view": the defaults.
        assert_eq!(View::from_json(&serde_json::json!({ "dark": true })), View::default());
        let junk = View::from_json(&serde_json::json!({ "view": {
            "mode": "tiny", "strip_width": 500, "nav_hidden": [0, 5, 3, 99], "inspector_width": 5, "inspector_height": 9000,
            "compact_hidden": ["s:1", "x:2", "s:abc"], "windows": { "minimal": [0, 0, 10, 10], "bogus": [0, 0, 500, 500], "compact": [1, 2, 900, 600, true] }
        }}));
        assert_eq!(junk.mode, Mode::Standard);
        assert_eq!(junk.strip_width, 152.0);
        assert_eq!(junk.nav_hidden, vec![3], "Mixer and Settings can't be hidden");
        assert_eq!(junk.inspector_width, INSPECTOR_WIDTH.0);
        assert_eq!(junk.inspector_height, INSPECTOR_HEIGHT.1);
        assert_eq!(junk.compact_hidden, vec!["s:1".to_string()]);
        assert_eq!(junk.windows.len(), 1, "too small and unknown modes are dropped");
        assert!(junk.windows["compact"].maximized);
    }

    #[test]
    fn compact_and_minimal_choose_channels() {
        let mut cfg = MixerConfig::default();
        cfg.apply(&Command::AddStrip { name: Some("Game".into()), source: None }).unwrap();
        cfg.apply(&Command::AddBus { name: Some("B1".into()), output: None }).unwrap();
        let strips: Vec<u32> = cfg.strips.iter().map(|s| s.id).collect();
        let buses: Vec<u32> = cfg.buses.iter().map(|b| b.id).collect();
        let mut v = View::default();
        // Compact starts with everything; minimal with the first output and every input.
        assert_eq!(v.compact_lists(&cfg), ((0..strips.len() as i32).collect(), (0..buses.len() as i32).collect()));
        let rows = v.minimal_rows(&cfg);
        assert_eq!(rows.iter().filter(|r| r.0 == 1).count(), strips.len());
        assert_eq!(rows.iter().filter(|r| r.0 == 2).collect::<Vec<_>>(), vec![&(2, 0)]);
        // Hide the first input in compact mode: the others keep their indices.
        v.toggle_shown(&cfg, 1, strips[0], false);
        assert_eq!(v.compact_lists(&cfg).0, (1..strips.len() as i32).collect::<Vec<_>>());
        // Picking in minimal mode starts from what it showed.
        v.toggle_shown(&cfg, 2, buses[1], true);
        assert!(v.in_minimal(&cfg, 2, buses[1]) && v.in_minimal(&cfg, 2, buses[0]));
        v.toggle_shown(&cfg, 1, strips[0], true);
        assert!(!v.in_minimal(&cfg, 1, strips[0]));
        // A channel added later shows in compact mode but not in minimal.
        cfg.apply(&Command::AddStrip { name: Some("Later".into()), source: None }).unwrap();
        let later = cfg.strips.last().unwrap().id;
        assert!(v.in_compact(1, later) && !v.in_minimal(&cfg, 1, later));
        // A deleted channel drops out of both (the first input stays hidden).
        cfg.apply(&Command::RemoveStrip { strip: strips[1] }).unwrap();
        let shown: Vec<u32> = v.compact_lists(&cfg).0.iter().map(|&i| cfg.strips[i as usize].id).collect();
        assert!(!shown.contains(&strips[1]) && !shown.contains(&strips[0]) && shown.contains(&later));
        assert!(v.minimal_rows(&cfg).iter().all(|r| r.0 != 1 || cfg.strips[r.1 as usize].id != strips[1]));
    }

    #[test]
    fn sidebar_keeps_mixer_and_settings() {
        let v = View { nav_hidden: vec![1, 2], ..Default::default() };
        assert_eq!(v.nav_pages(), vec![0, 6, 7, 3, 4, 5]);
    }
}
