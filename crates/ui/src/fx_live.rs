//! The effect editor's live parts: readings from the engine (gain
//! reduction, levels, gate and voice state, automatic gain, delay), the
//! transfer curve of dynamics effects with the live level on it, the
//! frequency response of EQs and filters, and drag-and-drop reordering.

use std::fmt::Write;

use slint::{ComponentHandle, Model};
use tidepool_dsp::dynamics2::Expander;
use tidepool_dsp::tone::{FilterFx, GRAPHIC_BANDS};
use tidepool_dsp::{BiquadCoeffs, Compressor, FilterKind};
use tidepool_proto::effects::{EffectKind, EffectType};
use tidepool_proto::ipc::EffectMeter;
use tidepool_proto::model::Command;

use crate::{view, with_app, App, Store};

/// The transfer graph's range: input and output from -60 to 0 dB.
const FLOOR_DB: f32 = -60.0;
/// The reduction bar's full scale.
const GR_FULL_DB: f32 = 30.0;
/// The graphic EQ's band width (its peaking filters' Q).
const GRAPHIC_Q: f64 = 1.41;

/// Output level for an input level, for dynamics effects with a static curve.
pub fn transfer_out(kind: &EffectKind, input_db: f32) -> Option<f32> {
    match kind {
        EffectKind::Compressor(p) => Some(input_db + Compressor::new(48_000, *p).gain_computer(input_db) + p.makeup_db),
        EffectKind::Expander(p) => Some(input_db + Expander::new(48_000, *p).gain_computer(input_db)),
        EffectKind::Gate(p) => Some(if input_db >= p.threshold_db { input_db } else { input_db - p.range_db.abs() }),
        EffectKind::Limiter(p) => Some(input_db.min(p.ceiling_db)),
        _ => None,
    }
}

/// Response in dB at `freq` for EQs and filters.
pub fn response_db(kind: &EffectKind, freq: f64) -> Option<f64> {
    const SR: f64 = 48_000.0;
    match kind {
        EffectKind::Eq { bands } => Some(tidepool_dsp::eq::response_db(bands, SR, freq)),
        EffectKind::GraphicEq(p) => Some(
            GRAPHIC_BANDS
                .iter()
                .zip(p.gains_db.iter())
                .filter(|(_, g)| g.abs() > 1e-3)
                .map(|(&f, &g)| BiquadCoeffs::new(FilterKind::Peak, SR, f as f64, GRAPHIC_Q, g as f64).magnitude_db(SR, freq))
                .sum(),
        ),
        EffectKind::Filter(p) => Some(FilterFx::stage_coeffs(SR, *p).iter().map(|c| c.magnitude_db(SR, freq)).sum()),
        _ => None,
    }
}

fn to_xy(input_db: f32, output_db: f32) -> (f32, f32) {
    let n = |db: f32| ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0);
    (n(input_db), 1.0 - n(output_db))
}

/// Which graph an effect gets (1 transfer curve, 2 frequency response, 0
/// none) and its path (0..1000 viewbox).
pub fn graph(kind: &EffectKind) -> (i32, String) {
    let mut path = String::with_capacity(4096);
    if transfer_out(kind, 0.0).is_some() {
        let n = 121;
        for i in 0..n {
            let input = FLOOR_DB + i as f32 * (-FLOOR_DB) / (n - 1) as f32;
            let (x, y) = to_xy(input, transfer_out(kind, input).unwrap_or(input));
            let _ = write!(path, "{} {:.1} {:.1} ", if i == 0 { "M" } else { "L" }, x * 1000.0, y * 1000.0);
        }
        return (1, path);
    }
    if response_db(kind, 1000.0).is_some() {
        let n = 240;
        for i in 0..n {
            let x = i as f32 / (n - 1) as f32;
            let db = response_db(kind, view::x_to_freq(x) as f64).unwrap_or(0.0) as f32;
            let _ = write!(path, "{} {:.1} {:.1} ", if i == 0 { "M" } else { "L" }, x * 1000.0, view::gain_to_y(db) * 1000.0);
        }
        return (2, path);
    }
    (0, path)
}

/// What the editor shows from an effect's readings.
#[derive(Debug, Default, PartialEq)]
pub struct Readings {
    pub show_gr: bool,
    pub gr_norm: f32,
    pub gr_text: String,
    pub active: i32,
    pub active_text: String,
    pub gain_text: String,
    pub level_text: String,
    pub dot: Option<(f32, f32)>,
}

pub fn readings(kind: &EffectKind, m: Option<&EffectMeter>) -> Readings {
    let t = kind.effect_type();
    let mut r = Readings::default();
    let gr = m.map_or(0.0, |m| m.gr_db).min(0.0);
    r.show_gr = matches!(t, EffectType::Compressor | EffectType::Expander | EffectType::Gate | EffectType::Limiter | EffectType::DeEsser | EffectType::Multiband | EffectType::Ducker);
    if r.show_gr {
        r.gr_norm = (-gr / GR_FULL_DB).clamp(0.0, 1.0);
        r.gr_text = if gr > -0.05 { "0 dB".into() } else { format!("{gr:.1} dB") };
    }
    let Some(m) = m else { return r };
    if let Some(a) = m.active {
        r.active = if a { 2 } else { 1 };
        r.active_text = match (t, a) {
            (EffectType::Gate, true) => "Open",
            (EffectType::Gate, false) => "Closed",
            (_, true) => "Voice",
            (_, false) => "No voice",
        }
        .into();
    }
    if let Some(g) = m.gain_db {
        r.gain_text = format!("Gain {g:+.1} dB");
    }
    if let Some(l) = m.level_db.filter(|l| *l > -100.0) {
        r.level_text = match t {
            EffectType::Loudness => format!("Input {l:.1} LUFS"),
            EffectType::Ducker => format!("Key {l:.0} dB"),
            _ => format!("In {l:.0} dB"),
        };
        if l > FLOOR_DB {
            r.dot = transfer_out(kind, l).map(|out| to_xy(l, out));
        }
    }
    r
}

/// "This chain adds 15.0 ms of delay right now." from its effects' readings.
pub fn chain_latency_text(frames: u32, sample_rate: u32) -> String {
    if frames == 0 || sample_rate == 0 {
        return String::new();
    }
    format!("This chain adds {:.1} ms of delay right now.", frames as f32 * 1000.0 / sample_rate as f32)
}

/// Where a row dragged from `from` by `rows` rows lands (its new index).
pub fn drop_index(from: usize, rows: f32, len: usize) -> usize {
    ((from as f32 + rows).round().max(0.0) as usize).min(len.saturating_sub(1))
}

impl App {
    /// Update the selected effect's live readings (called for each meter
    /// frame while the Effects tab is open; doesn't rebuild the tab).
    pub(crate) fn refresh_fx_meters(&mut self) {
        let Some(ui) = self.ui() else { return };
        let store = ui.global::<Store>();
        let Some(cfg) = self.config.as_ref() else { return };
        let Some(chain) = (match self.selected {
            Some(tidepool_proto::model::Target::Strip(id)) => cfg.strip(id).map(|s| &s.effects),
            Some(tidepool_proto::model::Target::Bus(id)) => cfg.bus(id).map(|b| &b.effects),
            None => None,
        }) else {
            return;
        };
        let frames: u32 = chain.iter().filter_map(|e| self.fx_meters.get(&e.id)).map(|m| m.latency).sum();
        // A surround bus doesn't run its (stereo) effects.
        let surround = match self.selected {
            Some(tidepool_proto::model::Target::Bus(id)) => cfg.bus(id).map(|b| b.layout).filter(|l| !l.is_stereo()),
            _ => None,
        };
        let text = match surround {
            Some(l) => format!("This output is {}: its effects don't run (they're stereo). Use them on its inputs, or on a stereo output.", l.label()),
            None => chain_latency_text(frames, self.status.sample_rate),
        };
        store.set_fx_chain_latency(text.into());
        let Some(e) = self.fx_sel.and_then(|id| chain.iter().find(|e| e.id == id)) else { return };
        let r = readings(&e.kind, self.fx_meters.get(&e.id));
        store.set_fx_show_gr(r.show_gr);
        store.set_fx_gr_norm(r.gr_norm);
        store.set_fx_gr_text(r.gr_text.into());
        store.set_fx_active(r.active);
        store.set_fx_active_text(r.active_text.into());
        store.set_fx_gain_text(r.gain_text.into());
        store.set_fx_level_text(r.level_text.into());
        store.set_fx_dot_show(r.dot.is_some());
        if let Some((x, y)) = r.dot {
            store.set_fx_dot_x(x);
            store.set_fx_dot_y(y);
        }
    }

    /// The selected effect's graph (when its settings change).
    pub(crate) fn refresh_fx_graph(&mut self, kind: Option<&EffectKind>) {
        let Some(ui) = self.ui() else { return };
        let store = ui.global::<Store>();
        let (g, path) = kind.map(graph).unwrap_or_default();
        store.set_fx_graph(g);
        store.set_fx_curve(path.into());
    }

    /// While dragging: mark where the row would land, in place (rebuilding
    /// the rows would interrupt the drag).
    fn mark_drop(&mut self) {
        let Some(ui) = self.ui() else { return };
        let rows = ui.global::<Store>().get_fx_rows();
        let from = self.fx_drag.and_then(|(id, _)| (0..rows.row_count()).find(|&i| rows.row_data(i).is_some_and(|r| r.id == id as i32)));
        for i in 0..rows.row_count() {
            let Some(mut r) = rows.row_data(i) else { continue };
            let mark = match (from, self.fx_drag) {
                (Some(f), Some((_, to))) if to != f && i == to => {
                    if to < f {
                        1
                    } else {
                        2
                    }
                }
                _ => 0,
            };
            if r.drop_mark != mark {
                r.drop_mark = mark;
                rows.set_row_data(i, r);
            }
        }
        ui.global::<Store>().set_fx_dragging(self.fx_drag.is_some());
    }
}

pub fn connect(store: &Store) {
    store.on_fx_drag(|id, rows| {
        with_app(|a| {
            let Some(cfg) = a.config.as_ref() else { return };
            let chain = match a.selected {
                Some(tidepool_proto::model::Target::Strip(s)) => cfg.strip(s).map(|s| s.effects.clone()),
                Some(tidepool_proto::model::Target::Bus(b)) => cfg.bus(b).map(|b| b.effects.clone()),
                None => None,
            };
            let Some(chain) = chain else { return };
            let Some(from) = chain.iter().position(|e| e.id == id as u32) else { return };
            let to = drop_index(from, rows, chain.len());
            if a.fx_drag != Some((id as u32, to)) {
                a.fx_drag = Some((id as u32, to));
                a.mark_drop();
            }
        });
    });
    store.on_fx_drop(|id| {
        with_app(|a| {
            let drag = a.fx_drag.take();
            a.mark_drop();
            let (Some((did, to)), Some(target)) = (drag, a.selected) else { return };
            let Some(cfg) = a.config.as_ref() else { return };
            let from = cfg.chain(target).and_then(|c| c.iter().position(|e| e.id == did));
            if did == id as u32 && from.is_some_and(|f| f != to) {
                a.cmd(Command::MoveEffect { target, effect: did, to_index: to });
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tidepool_proto::effects::EffectType;

    #[test]
    fn curves() {
        // Compressor 3:1 above -18 dB (6 dB knee): unity well below, then a third of the slope.
        let comp = EffectType::Compressor.default_kind();
        assert!((transfer_out(&comp, -40.0).unwrap() + 40.0).abs() < 1e-4);
        let a = transfer_out(&comp, -6.0).unwrap();
        let b = transfer_out(&comp, 0.0).unwrap();
        assert!(((b - a) - 2.0).abs() < 0.01, "6 dB in -> 2 dB out above the knee: {}", b - a);
        // Gate: below the threshold, down by its range.
        let gate = EffectType::Gate.default_kind();
        assert_eq!(transfer_out(&gate, -50.0), Some(-130.0));
        assert_eq!(transfer_out(&EffectType::Limiter.default_kind(), -0.2), Some(-1.0));
        assert_eq!(graph(&comp).0, 1);
        assert_eq!(graph(&EffectType::Reverb.default_kind()).0, 0);
        // Graphic EQ: +6 dB at 1 kHz reads +6 there, flat far away.
        let mut g = EffectType::GraphicEq.default_kind();
        g.set_param("g6", 6.0).unwrap();
        assert!((response_db(&g, 1000.0).unwrap() - 6.0).abs() < 0.2);
        assert!(response_db(&g, 40.0).unwrap().abs() < 0.3);
        // Default filter: 80 Hz high-pass, -3 dB at its corner, open above.
        let f = EffectType::Filter.default_kind();
        assert!((response_db(&f, 80.0).unwrap() + 3.0).abs() < 0.2);
        assert!(response_db(&f, 5000.0).unwrap().abs() < 0.1);
        assert_eq!(graph(&f).0, 2);
    }

    #[test]
    fn readings_and_drag() {
        let comp = EffectType::Compressor.default_kind();
        let m = EffectMeter { id: 1, gr_db: -6.0, level_db: Some(-12.0), ..Default::default() };
        let r = readings(&comp, Some(&m));
        assert!(r.show_gr && (r.gr_norm - 0.2).abs() < 1e-6 && r.gr_text == "-6.0 dB" && r.level_text == "In -12 dB");
        let (x, _) = r.dot.unwrap();
        assert!((x - 0.8).abs() < 1e-6, "-12 dB is 80 % across");
        let gate = readings(&EffectType::Gate.default_kind(), Some(&EffectMeter { id: 2, active: Some(true), ..Default::default() }));
        assert_eq!((gate.active, gate.active_text.as_str()), (2, "Open"));
        let agc = readings(&EffectType::Agc.default_kind(), Some(&EffectMeter { id: 3, gain_db: Some(4.25), ..Default::default() }));
        assert!(!agc.show_gr && agc.gain_text == "Gain +4.2 dB");
        assert_eq!(chain_latency_text(720, 48_000), "This chain adds 15.0 ms of delay right now.");
        assert_eq!(chain_latency_text(0, 48_000), "");
        assert_eq!(drop_index(1, 1.4, 5), 2);
        assert_eq!(drop_index(1, -3.0, 5), 0);
        assert_eq!(drop_index(3, 9.0, 5), 4);
    }
}
