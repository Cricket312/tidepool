//! Inspector "Effects" tab: the selected strip's or bus's effect chain, and a
//! generic editor built from each effect's parameter descriptions
//! (`EffectKind::params`), so every effect type gets an editor.

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use tidepool_dsp::denoise::{DenoiseMode, VOICE_RATE};
use tidepool_proto::effects::{Effect, EffectKind, EffectType, ParamInfo, Scale};
use tidepool_proto::model::{Command, MixerConfig, Target};
use tidepool_proto::presets::{self, factory_chain, factory_chains, factory_effect, factory_effects, PresetLibrary, PresetRef};

use crate::{view, with_app, App, FxParam, FxRow, Store};

/// Slider position (0..1) of `v` in `info`'s range.
pub fn to_norm(info: &ParamInfo, v: f32) -> f32 {
    let n = match info.scale {
        Scale::Log if info.min > 0.0 => (v / info.min).ln() / (info.max / info.min).ln(),
        _ => (v - info.min) / (info.max - info.min),
    };
    n.clamp(0.0, 1.0)
}

/// Value at slider position `n`, rounded to a sensible step.
pub fn from_norm(info: &ParamInfo, n: f32) -> f32 {
    let n = n.clamp(0.0, 1.0);
    let v = match info.scale {
        Scale::Log if info.min > 0.0 => info.min * (info.max / info.min).powf(n),
        _ => info.min + n * (info.max - info.min),
    };
    let step = match info.unit {
        "dB" => 0.5,
        "Hz" => {
            if v < 100.0 {
                1.0
            } else if v < 1000.0 {
                5.0
            } else {
                50.0
            }
        }
        "ms" if v >= 100.0 => 5.0,
        "ms" if v >= 10.0 => 1.0,
        "ms" => 0.1,
        ":1" => 0.1,
        "%" => 1.0,
        "st" => 0.1,
        "LUFS" | "s" => 0.5,
        _ => 0.01,
    };
    ((v / step).round() * step).clamp(info.min, info.max)
}

/// Readable value with its unit.
pub fn value_text(info: &ParamInfo, v: f32) -> String {
    match info.unit {
        "Hz" => view::freq_text(v),
        "ms" => view::ms_text(v),
        "dB" => format!("{v:.1} dB"),
        ":1" => format!("{v:.1}:1"),
        "%" => format!("{v:.0} %"),
        "" => format!("{v:.2}"),
        u => format!("{v:.1} {u}"),
    }
}

/// Sidechain key choices for an effect on `own`: no key, then every other
/// strip, then every other bus.
pub fn key_options(cfg: &MixerConfig, own: Target) -> Vec<(String, Option<Target>)> {
    let mut v = vec![("None".to_string(), None)];
    v.extend(cfg.strips.iter().filter(|s| Target::Strip(s.id) != own).map(|s| (s.name.clone(), Some(Target::Strip(s.id)))));
    v.extend(cfg.buses.iter().filter(|b| Target::Bus(b.id) != own).map(|b| (format!("{} (output)", b.name), Some(Target::Bus(b.id)))));
    v
}

pub fn key_name(cfg: &MixerConfig, key: Target) -> String {
    match key {
        Target::Strip(id) => cfg.strip(id).map(|s| s.name.clone()),
        Target::Bus(id) => cfg.bus(id).map(|b| b.name.clone()),
    }
    .unwrap_or_else(|| "?".into())
}

/// The note under the key picker.
fn key_note(cfg: &MixerConfig, own: Target, e: &Effect) -> String {
    let ducking = e.kind.effect_type() == EffectType::Ducker;
    match e.key {
        None if ducking => "Pick what to duck under, e.g. the microphone: this is turned down while it's active.".into(),
        None => "None: compresses by its own level. With a key it follows another strip or bus instead.".into(),
        Some(k) => {
            let name = key_name(cfg, k);
            let what = if ducking { format!("Turned down while {name} is above the threshold.") } else { format!("Compressed by {name}'s level.") };
            // Buses are mixed after the inputs, and in their own order.
            let late = matches!(k, Target::Bus(_)) && (matches!(own, Target::Strip(_)) || !bus_runs_before(cfg, k, own));
            if late {
                format!("{what} Outputs are mixed after inputs, so it reacts one block (a few ms) later.")
            } else {
                what
            }
        }
    }
}

fn bus_runs_before(cfg: &MixerConfig, key: Target, own: Target) -> bool {
    let (Target::Bus(k), Target::Bus(o)) = (key, own) else { return false };
    let order = cfg.bus_order().unwrap_or_else(|| (0..cfg.buses.len()).collect());
    let pos = |id: u32| cfg.buses.iter().position(|b| b.id == id).and_then(|i| order.iter().position(|&x| x == i));
    matches!((pos(k), pos(o)), (Some(a), Some(b)) if a < b)
}

/// The note under the selected effect's title.
pub fn effect_hint(e: &Effect, first_eq: bool, rate: u32) -> String {
    let mut parts: Vec<String> = Vec::new();
    if first_eq {
        parts.push("Also on the Equalizer tab, with its curve.".into());
    }
    if let EffectKind::Denoise(d) = &e.kind {
        match d.mode {
            DenoiseMode::Voice if rate != VOICE_RATE => {
                parts.push(format!("Voice needs the engine at 48 kHz (it's at {} kHz), so this runs as Steady noise.", rate as f32 / 1000.0))
            }
            DenoiseMode::Voice => parts.push("Voice (RNNoise) is made for a microphone: it works on the mono mix.".into()),
            DenoiseMode::Steady => parts.push("Steady noise: hiss, hum and fans, in stereo. It learns the noise in a second or two.".into()),
        }
    }
    let lat = e.kind.latency_frames(rate.max(1));
    if lat > 0 {
        parts.push(format!(
            "Adds up to {:.1} ms of delay. Below 100 %, Mix blends in the sound without that delay.",
            lat as f32 * 1000.0 / rate.max(1) as f32
        ));
    }
    parts.join(" ")
}

/// "a preset needs a name" -> "A preset needs a name."
pub fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => format!("{}{}.", f.to_uppercase(), c.as_str().trim_end_matches('.')),
        None => String::new(),
    }
}

fn strings(v: Vec<String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(v.into_iter().map(SharedString::from).collect::<Vec<_>>()))
}

/// "Load a chain preset" entries: the user's ("Yours: ..."), then factory.
pub fn chain_preset_menu(lib: &PresetLibrary) -> (Vec<String>, Vec<PresetRef>) {
    let mut labels = Vec::new();
    let mut refs = Vec::new();
    for p in &lib.chains {
        labels.push(format!("Yours: {}", p.name));
        refs.push(PresetRef::User(p.id));
    }
    for p in factory_chains() {
        labels.push(p.name.to_string());
        refs.push(PresetRef::Factory(p.key.into()));
    }
    (labels, refs)
}

/// "Load a preset" entries for an effect of type `t`.
pub fn effect_preset_menu(lib: &PresetLibrary, t: EffectType) -> (Vec<String>, Vec<PresetRef>) {
    let mut labels = Vec::new();
    let mut refs = Vec::new();
    for p in lib.effects.iter().filter(|p| p.effect.effect_type() == t) {
        labels.push(format!("Yours: {}", p.name));
        refs.push(PresetRef::User(p.id));
    }
    for p in factory_effects().into_iter().filter(|p| p.effect.effect_type() == t) {
        labels.push(p.name.to_string());
        refs.push(PresetRef::Factory(p.key.into()));
    }
    (labels, refs)
}

/// A preset's name, for messages.
pub fn preset_name(lib: &PresetLibrary, r: &PresetRef) -> String {
    match r {
        PresetRef::Factory(k) => factory_chain(k).map(|p| p.name).or_else(|| factory_effect(k).map(|p| p.name)).unwrap_or("preset").to_string(),
        PresetRef::User(id) => lib.chains.iter().find(|p| p.id == *id).map(|p| p.name.clone()).or_else(|| lib.effects.iter().find(|p| p.id == *id).map(|p| p.name.clone())).unwrap_or_else(|| "preset".into()),
    }
}

fn chain_of(app: &App) -> Option<(Target, Vec<Effect>, bool)> {
    let cfg = app.config.as_ref()?;
    match app.selected? {
        Target::Strip(id) => cfg.strip(id).map(|s| (Target::Strip(id), s.effects.clone(), s.effects_bypass)),
        Target::Bus(id) => cfg.bus(id).map(|b| (Target::Bus(id), b.effects.clone(), b.effects_bypass)),
    }
}

impl App {
    /// Fill the Effects tab (with the rest of the inspector).
    pub(crate) fn refresh_effects(&mut self) {
        let Some(ui) = self.ui() else { return };
        let store = ui.global::<Store>();
        // Tidepool's effects, then "VST3 plugin…" (opens the plugin picker).
        let mut types: Vec<SharedString> = EffectType::ALL.iter().map(|t| SharedString::from(t.label())).collect();
        types.push("VST3 plugin…".into());
        store.set_fx_types(crate::reuse_model(store.get_fx_types(), types));
        let Some((own, effects, bypass)) = chain_of(self) else {
            store.set_fx_rows(ModelRc::default());
            store.set_fx_has_sel(false);
            return;
        };
        let Some(cfg) = self.config.as_ref() else { return };
        // After adding, select the new effect.
        if self.fx_select_last {
            self.fx_select_last = false;
            self.fx_sel = effects.last().map(|e| e.id);
        }
        if self.fx_sel.is_some_and(|id| !effects.iter().any(|e| e.id == id)) {
            self.fx_sel = None;
        }
        let first_eq = effects.iter().find(|e| e.kind.effect_type() == EffectType::Eq).map(|e| e.id);
        let rows: Vec<FxRow> = effects
            .iter()
            .map(|e| FxRow {
                id: e.id as i32,
                name: match &e.kind {
                    EffectKind::Plugin(p) => p.name.clone().into(),
                    k => k.effect_type().label().into(),
                },
                summary: {
                    let mut s = match &e.kind {
                        EffectKind::Plugin(p) => crate::plugins_ui::row_summary(p, self.plugin_status(e.id)),
                        k => k.summary(),
                    };
                    match e.key {
                        Some(k) => s = format!("key {} · {s}", key_name(cfg, k)),
                        None if e.kind.effect_type() == EffectType::Ducker => s = format!("no key set · {s}"),
                        None => {}
                    }
                    if e.mix < 1.0 {
                        s = format!("{s} · {:.0} % wet", e.mix * 100.0);
                    }
                    s.into()
                },
                on: e.enabled,
                selected: self.fx_sel == Some(e.id),
                drop_mark: 0,
            })
            .collect();
        store.set_fx_rows(crate::reuse_model(store.get_fx_rows(), rows));
        store.set_fx_bypass(bypass);
        // Chain presets: yours first, then the factory ones.
        let (labels, refs) = chain_preset_menu(&cfg.presets);
        store.set_fx_chain_presets(strings(labels));
        self.fx_chain_choices = refs;
        let confirm = match &self.fx_pending_chain {
            Some((t, _, name)) if *t == own && effects.is_empty() => format!("Load \"{name}\" into this empty chain?"),
            Some((t, _, name)) if *t == own => {
                format!("Replace this chain with \"{name}\"? Its {} effect{} and their settings are replaced.", effects.len(), if effects.len() == 1 { "" } else { "s" })
            }
            _ => String::new(),
        };
        store.set_fx_chain_confirm(confirm.into());
        store.set_fx_preset_note(self.fx_note.clone().into());
        let sel = self.fx_sel.and_then(|id| effects.iter().find(|e| e.id == id));
        if self.fx_saving == 1 && sel.is_none() {
            self.fx_saving = 0;
        }
        store.set_fx_saving(self.fx_saving);
        let suggestion = match (self.fx_saving, sel) {
            (1, Some(e)) => format!("My {}", e.kind.effect_type().label().to_lowercase()),
            (2, _) => format!("{} chain", key_name(cfg, own)),
            _ => String::new(),
        };
        store.set_fx_save_name(suggestion.into());
        let Some(e) = sel else {
            self.fx_effect_choices.clear();
            self.refresh_fx_graph(None);
            self.refresh_plugin_effect(None);
            self.refresh_fx_meters();
            store.set_fx_effect_presets(ModelRc::default());
            store.set_fx_has_sel(false);
            return;
        };
        let (labels, refs) = effect_preset_menu(&cfg.presets, e.kind.effect_type());
        store.set_fx_effect_presets(strings(labels));
        self.fx_effect_choices = refs;
        store.set_fx_has_sel(true);
        store.set_fx_sel_title(e.kind.effect_type().label().into());
        let rate = if self.status.sample_rate > 0 { self.status.sample_rate } else { cfg.engine.sample_rate };
        store.set_fx_sel_hint(effect_hint(e, Some(e.id) == first_eq, rate).into());
        let takes_key = e.kind.effect_type().takes_key();
        store.set_fx_key_show(takes_key);
        if takes_key {
            let opts = key_options(cfg, own);
            store.set_fx_key_choices(crate::reuse_model(store.get_fx_key_choices(), opts.iter().map(|(n, _)| SharedString::from(n.as_str())).collect::<Vec<_>>()));
            store.set_fx_key_index(opts.iter().position(|(_, t)| *t == e.key).unwrap_or(0) as i32);
            store.set_fx_key_note(key_note(cfg, own, e).into());
        }
        store.set_fx_sel_mix_norm(e.mix);
        store.set_fx_sel_mix_text(format!("{:.0} %", e.mix * 100.0).into());
        let params: Vec<FxParam> = e
            .kind
            .params()
            .into_iter()
            .map(|(info, v)| {
                let kind = match info.scale {
                    Scale::Toggle => 1,
                    Scale::Choice => 2,
                    _ => 0,
                };
                FxParam {
                    key: info.key.clone().into(),
                    label: info.label.clone().into(),
                    kind,
                    norm: to_norm(&info, v),
                    default_norm: to_norm(&info, info.default),
                    text: value_text(&info, v).into(),
                    on: v >= 0.5,
                    choices: ModelRc::new(VecModel::from(info.choices.iter().map(|c| SharedString::from(*c)).collect::<Vec<_>>())),
                    choice: v.round() as i32,
                }
            })
            .collect();
        // Keep each row's choice list (a new one makes the row differ).
        let old = store.get_fx_params();
        let params = params
            .into_iter()
            .enumerate()
            .map(|(i, mut p)| {
                if let Some(o) = old.row_data(i).filter(|o| o.key == p.key) {
                    p.choices = crate::reuse_model(o.choices, p.choices.iter().collect());
                }
                p
            })
            .collect();
        store.set_fx_params(crate::reuse_model(old, params));
        // A plugin: its name, state and parameters instead.
        let e2 = e.clone();
        self.refresh_plugin_effect(Some(&e2));
        let kind = e.kind.clone();
        self.refresh_fx_graph(Some(&kind));
        self.refresh_fx_meters();
    }

    fn fx_target(&self) -> Option<Target> {
        chain_of(self).map(|(t, _, _)| t)
    }

    fn fx_effect(&self, id: u32) -> Option<Effect> {
        chain_of(self).and_then(|(_, fx, _)| fx.into_iter().find(|e| e.id == id))
    }

    fn fx_param(&self, key: &str) -> Option<(Target, u32, ParamInfo, f32)> {
        let target = self.fx_target()?;
        let id = self.fx_sel?;
        let e = self.fx_effect(id)?;
        let (info, v) = e.kind.params().into_iter().find(|(i, _)| i.key == key)?;
        Some((target, id, info, v))
    }
}

/// Wire the Effects tab's callbacks.
pub fn connect(store: &Store) {
    store.on_fx_add(|i| {
        with_app(|a| {
            if i as usize == EffectType::ALL.len() {
                a.start_plugin_pick();
                return;
            }
            let (Some(target), Some(t)) = (a.fx_target(), EffectType::ALL.get(i.max(0) as usize)) else { return };
            a.fx_select_last = true;
            a.cmd(Command::AddEffect { target, effect_type: *t, index: None });
        });
    });
    store.on_fx_select(|id| {
        with_app(|a| {
            a.fx_sel = Some(id as u32);
            a.fx_note.clear();
            if a.fx_saving == 1 {
                a.fx_saving = 0;
            }
            a.refresh_effects();
        });
    });
    // ---- Presets ----
    store.on_fx_chain_preset(|i| {
        with_app(|a| {
            let (Some(target), Some(r), Some(cfg)) = (a.fx_target(), a.fx_chain_choices.get(i.max(0) as usize).cloned(), a.config.as_ref()) else { return };
            let name = preset_name(&cfg.presets, &r);
            a.fx_pending_chain = Some((target, r, name));
            a.fx_note.clear();
            a.refresh_effects();
        });
    });
    store.on_fx_chain_confirmed(|yes| {
        with_app(|a| {
            if let Some((target, preset, name)) = a.fx_pending_chain.take() {
                if yes {
                    a.fx_sel = None;
                    a.cmd(Command::LoadChainPreset { target, preset });
                    a.fx_note = format!("Loaded \"{name}\".");
                }
            }
            a.refresh_effects();
        });
    });
    store.on_fx_effect_preset(|i| {
        with_app(|a| {
            let (Some(target), Some(effect), Some(r), Some(cfg)) = (a.fx_target(), a.fx_sel, a.fx_effect_choices.get(i.max(0) as usize).cloned(), a.config.as_ref()) else { return };
            let name = preset_name(&cfg.presets, &r);
            a.cmd(Command::LoadEffectPreset { target, effect, preset: r });
            a.fx_note = format!("Loaded \"{name}\".");
            a.refresh_effects();
        });
    });
    store.on_fx_save_start(|kind| {
        with_app(|a| {
            a.fx_saving = kind;
            a.fx_note.clear();
            a.refresh_effects();
        });
    });
    store.on_fx_save_cancel(|| {
        with_app(|a| {
            a.fx_saving = 0;
            a.refresh_effects();
        });
    });
    store.on_fx_save(|name| {
        with_app(|a| {
            let Some((target, chain, _)) = chain_of(a) else { return };
            a.fx_note = match presets::clean_name(&name) {
                Err(e) => capitalized(&e),
                Ok(_) if a.fx_saving == 2 && chain.is_empty() => "The chain is empty: add an effect first.".into(),
                Ok(n) => {
                    let cmd = match a.fx_saving {
                        1 => a.fx_sel.map(|effect| Command::SaveEffectPreset { target, effect, name: n.clone() }),
                        2 => Some(Command::SaveChainPreset { target, name: n.clone() }),
                        _ => None,
                    };
                    a.fx_saving = 0;
                    match cmd {
                        Some(c) => {
                            a.cmd(c);
                            format!("Saved \"{n}\". It's in the preset menus; Settings → Presets exports it.")
                        }
                        None => String::new(),
                    }
                }
            };
            a.refresh_effects();
        });
    });
    store.on_fx_toggle(|id| {
        with_app(|a| {
            if let (Some(target), Some(e)) = (a.fx_target(), a.fx_effect(id as u32)) {
                a.cmd(Command::SetEffectEnabled { target, effect: e.id, on: !e.enabled });
            }
        });
    });
    store.on_fx_move(|id, delta| {
        with_app(|a| {
            let Some((target, fx, _)) = chain_of(a) else { return };
            let Some(pos) = fx.iter().position(|e| e.id == id as u32) else { return };
            let to = (pos as i32 + delta).clamp(0, fx.len() as i32 - 1) as usize;
            if to != pos {
                a.cmd(Command::MoveEffect { target, effect: id as u32, to_index: to });
            }
        });
    });
    store.on_fx_duplicate(|id| {
        with_app(|a| {
            if let Some(target) = a.fx_target() {
                a.cmd(Command::DuplicateEffect { target, effect: id as u32 });
            }
        });
    });
    store.on_fx_remove(|id| {
        with_app(|a| {
            if let Some(target) = a.fx_target() {
                a.cmd(Command::RemoveEffect { target, effect: id as u32 });
            }
        });
    });
    store.on_fx_mix(|n| {
        with_app(|a| {
            if let (Some(target), Some(id)) = (a.fx_target(), a.fx_sel) {
                a.cmd(Command::SetEffectMix { target, effect: id, mix: (n * 100.0).round() / 100.0 });
            }
        });
    });
    store.on_fx_param(|key, n| {
        with_app(|a| {
            if let (Some(_), Some(target), Some(id)) = (crate::plugins_ui::plugin_param(&key), a.fx_target(), a.fx_sel) {
                if a.fx_effect(id).is_some_and(|e| matches!(e.kind, EffectKind::Plugin(_))) {
                    a.cmd(Command::SetEffectParam { target, effect: id, param: key.to_string(), value: n.clamp(0.0, 1.0) });
                    return;
                }
            }
            if let Some((target, id, info, _)) = a.fx_param(key.as_str()) {
                a.cmd(Command::SetEffectParam { target, effect: id, param: info.key.clone(), value: from_norm(&info, n) });
            }
        });
    });
    store.on_fx_param_switch(|key| {
        with_app(|a| {
            if let (Some(pid), Some(target), Some(id)) = (crate::plugins_ui::plugin_param(&key), a.fx_target(), a.fx_sel) {
                if let Some(v) = a.plugin_status(id).and_then(|s| s.params.iter().find(|p| p.id == pid)).map(|p| p.value) {
                    a.cmd(Command::SetEffectParam { target, effect: id, param: key.to_string(), value: if v >= 0.5 { 0.0 } else { 1.0 } });
                    return;
                }
            }
            if let Some((target, id, info, v)) = a.fx_param(key.as_str()) {
                a.cmd(Command::SetEffectParam { target, effect: id, param: info.key, value: if v >= 0.5 { 0.0 } else { 1.0 } });
            }
        });
    });
    store.on_fx_param_choice(|key, i| {
        with_app(|a| {
            if let Some((target, id, info, _)) = a.fx_param(key.as_str()) {
                a.cmd(Command::SetEffectParam { target, effect: id, param: info.key, value: i as f32 });
            }
        });
    });
    store.on_fx_key(|i| {
        with_app(|a| {
            let (Some(target), Some(id), Some(cfg)) = (a.fx_target(), a.fx_sel, a.config.as_ref()) else { return };
            if let Some((_, key)) = key_options(cfg, target).get(i.max(0) as usize).cloned() {
                a.cmd(Command::SetEffectKey { target, effect: id, key });
            }
        });
    });
    store.on_fx_bypass_toggle(|| {
        with_app(|a| {
            if let Some((target, _, bypass)) = chain_of(a) {
                a.cmd(Command::SetChainBypass { target, on: !bypass });
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_menus() {
        let mut cfg = MixerConfig::default_layout();
        let mic = Target::Strip(cfg.strips[0].id);
        cfg.apply(&Command::SaveChainPreset { target: mic, name: "Mine".into() }).unwrap();
        let (labels, refs) = chain_preset_menu(&cfg.presets);
        assert_eq!(labels[0], "Yours: Mine");
        assert_eq!(refs[0], PresetRef::User(cfg.presets.chains[0].id));
        assert_eq!(labels.len(), 1 + factory_chains().len());
        assert!(labels.contains(&"Voice: clean".to_string()));
        let (comp, _) = effect_preset_menu(&cfg.presets, EffectType::Compressor);
        assert_eq!(comp, ["Gentle (2:1)", "Vocal (3:1)", "Heavy (6:1)"]);
        assert!(effect_preset_menu(&cfg.presets, EffectType::Phase).0.is_empty(), "no presets: the menu is hidden");
        assert_eq!(preset_name(&cfg.presets, &PresetRef::Factory("comp-heavy".into())), "Heavy (6:1)");
        assert_eq!(preset_name(&cfg.presets, &refs[0]), "Mine");
        assert_eq!(capitalized("a preset needs a name"), "A preset needs a name.");
    }

    #[test]
    fn effect_hints() {
        let e = Effect::new(1, EffectType::Denoise.default_kind());
        let at48 = effect_hint(&e, false, 48_000);
        assert!(at48.starts_with("Voice (RNNoise)") && at48.contains("up to 20.0 ms of delay"), "{at48}");
        assert!(effect_hint(&e, false, 44_100).starts_with("Voice needs the engine at 48 kHz (it's at 44.1 kHz)"));
        let limiter = Effect::new(2, EffectType::Limiter.default_kind());
        assert!(effect_hint(&limiter, false, 48_000).contains("up to 1.5 ms"));
        let comp = Effect::new(3, EffectType::Compressor.default_kind());
        assert_eq!(effect_hint(&comp, false, 48_000), "", "no delay, no note");
        let eq = Effect::new(4, EffectType::Eq.default_kind());
        assert_eq!(effect_hint(&eq, true, 48_000), "Also on the Equalizer tab, with its curve.");
    }

    #[test]
    fn key_choices_and_notes() {
        let mut cfg = MixerConfig::default_layout();
        let (mic, other, bus) = (cfg.strips[0].id, cfg.strips[1].id, cfg.buses[0].id);
        let own = Target::Strip(other);
        let opts = key_options(&cfg, own);
        let names: Vec<&str> = opts.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["None", "Microphone", "A1 Main (output)", "A2 (output)"], "never itself");
        assert_eq!(opts[1].1, Some(Target::Strip(mic)));
        cfg.apply(&Command::AddEffect { target: own, effect_type: EffectType::Ducker, index: None }).unwrap();
        let duck = cfg.strip(other).unwrap().effects.last().unwrap().clone();
        assert!(key_note(&cfg, own, &duck).starts_with("Pick what to duck under"));
        let keyed = Effect { key: Some(Target::Strip(mic)), ..duck.clone() };
        assert_eq!(key_note(&cfg, own, &keyed), "Turned down while Microphone is above the threshold.");
        let by_bus = Effect { key: Some(Target::Bus(bus)), ..duck };
        assert!(key_note(&cfg, own, &by_bus).contains("one block"), "a strip keyed by a bus reacts a block late");
    }

    #[test]
    fn slider_mapping_round_trips() {
        for t in EffectType::ALL {
            for (info, v) in t.default_kind().params() {
                if matches!(info.scale, Scale::Linear | Scale::Log) {
                    let back = from_norm(&info, to_norm(&info, v));
                    assert!((back - v).abs() <= (v.abs() * 0.03).max(0.06), "{t:?} {}: {v} -> {back}", info.key);
                    assert_eq!(from_norm(&info, 0.0), info.min, "{}", info.key);
                    assert!((from_norm(&info, 1.0) - info.max).abs() < 1e-3, "{}", info.key);
                }
            }
        }
    }
}
