//! Settings → Presets: the user's presets, import and export.

use slint::{ComponentHandle, ModelRc, VecModel};
use tidepool_proto::model::{Command, MixerConfig};
use tidepool_proto::presets::{PresetFile, PresetLibrary};

use crate::{files, with_app, App, PresetRow, Store};

/// Preset files bigger than this aren't read (a full library is ~1 MB).
const MAX_FILE: u64 = 8 << 20;

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Rows for the list: chains, then effect presets.
pub fn preset_rows(lib: &PresetLibrary) -> Vec<PresetRow> {
    let chains = lib.chains.iter().map(|p| PresetRow { id: p.id as i32, name: p.name.clone().into(), what: format!("Chain · {}", plural(p.effects.len(), "effect", "effects")).into() });
    let effects = lib.effects.iter().map(|p| PresetRow { id: p.id as i32, name: p.name.clone().into(), what: p.effect.effect_type().label().into() });
    chains.chain(effects).collect()
}

pub fn summary(lib: &PresetLibrary) -> String {
    if lib.is_empty() {
        "None of your own yet. Save one in Inspector → Effects (\"Save preset…\" or \"Save chain…\"); the factory presets are always in those menus.".into()
    } else {
        format!(
            "{} and {} of your own, saved with your mix. Export them to keep a copy or use them on another PC.",
            plural(lib.effects.len(), "effect preset", "effect presets"),
            plural(lib.chains.len(), "chain preset", "chain presets")
        )
    }
}

/// What importing `file_text` into `cfg` would do: the command to send and
/// a message, or why it can't (checked on a copy first).
pub fn plan_import(cfg: &MixerConfig, file_text: &str, file_name: &str) -> Result<(Command, String), String> {
    let f = PresetFile::from_json(file_text)?;
    let (e, c) = (f.library.effects.len(), f.library.chains.len());
    let cmd = Command::ImportPresets { presets: f.library };
    cfg.clone().apply(&cmd)?;
    Ok((cmd, format!("Imported {} and {} from {file_name}.", plural(e, "effect preset", "effect presets"), plural(c, "chain preset", "chain presets"))))
}

impl App {
    pub(crate) fn refresh_presets(&mut self) {
        let Some(ui) = self.ui() else { return };
        let store = ui.global::<Store>();
        let Some(cfg) = &self.config else { return };
        store.set_presets_summary(summary(&cfg.presets).into());
        store.set_preset_rows(ModelRc::new(VecModel::from(preset_rows(&cfg.presets))));
        store.set_presets_note(self.presets_note.clone().into());
    }

    fn set_presets_note(&mut self, note: String) {
        self.presets_note = note;
        self.refresh_presets();
    }
}

pub fn connect(store: &Store) {
    store.on_presets_export(|| {
        let Some(lib) = with_app(|a| a.config.as_ref().map(|c| c.presets.clone())).flatten() else { return };
        if lib.is_empty() {
            with_app(|a| a.set_presets_note("Nothing to export yet: save a preset first.".into()));
            return;
        }
        files::save("Export presets", "Tidepool presets.json", move |path| {
            let Some(path) = path else { return };
            let n = lib.effects.len() + lib.chains.len();
            let note = match std::fs::write(&path, PresetFile::new(lib).to_json()) {
                Ok(()) => format!("Exported {} to {}.", plural(n, "preset", "presets"), path.display()),
                Err(e) => format!("Couldn't write {}: {e}.", path.display()),
            };
            with_app(|a| a.set_presets_note(note));
        });
    });
    store.on_presets_import(|| {
        files::open("Import presets", |path| {
            let Some(path) = path else { return };
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let text = match std::fs::metadata(&path) {
                Ok(m) if m.len() > MAX_FILE => Err(format!("{name} is too big to be a preset file.")),
                _ => std::fs::read_to_string(&path).map_err(|e| format!("Couldn't read {name}: {e}.")),
            };
            with_app(|a| {
                let note = match (text, a.config.as_ref()) {
                    (Err(e), _) => e,
                    (Ok(_), None) => "Not connected to the engine.".into(),
                    (Ok(t), Some(cfg)) => match plan_import(cfg, &t, &name) {
                        Ok((cmd, msg)) => {
                            a.cmd(cmd);
                            msg
                        }
                        Err(e) => format!("Couldn't import {name}: {e}."),
                    },
                };
                a.set_presets_note(note);
            });
        });
    });
    store.on_preset_delete(|id| {
        with_app(|a| {
            a.cmd(Command::DeletePreset { preset: id as u32 });
            a.presets_note.clear();
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tidepool_proto::model::Target;

    #[test]
    fn import_plan_and_list() {
        let mut cfg = MixerConfig::default_layout();
        assert!(summary(&cfg.presets).starts_with("None of your own yet"));
        let mic = cfg.strips[0].id;
        cfg.apply(&Command::SaveChainPreset { target: Target::Strip(mic), name: "Mic".into() }).unwrap();
        let comp = cfg.strips[0].effects[2].id;
        cfg.apply(&Command::SaveEffectPreset { target: Target::Strip(mic), effect: comp, name: "Squash".into() }).unwrap();
        let rows = preset_rows(&cfg.presets);
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].name.as_str(), rows[0].what.as_str()), ("Mic", "Chain · 3 effects"));
        assert_eq!(rows[1].what.as_str(), "Compressor");
        assert_eq!(summary(&cfg.presets), "1 effect preset and 1 chain preset of your own, saved with your mix. Export them to keep a copy or use them on another PC.");
        // The exported file imports into a fresh mix.
        let text = PresetFile::new(cfg.presets.clone()).to_json();
        let mut other = MixerConfig::default_layout();
        let (cmd, msg) = plan_import(&other, &text, "mine.json").unwrap();
        assert_eq!(msg, "Imported 1 effect preset and 1 chain preset from mine.json.");
        other.apply(&cmd).unwrap();
        assert_eq!(other.presets.chains[0].name, "Mic");
        // Not a preset file; nothing in it.
        assert!(plan_import(&other, "{\"strips\": []}", "x.json").is_err());
        assert!(plan_import(&other, "{\"tidepool_presets\": 1}", "x.json").unwrap_err().contains("no presets"));
    }
}
