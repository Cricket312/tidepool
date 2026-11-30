//! Effect and chain presets.
//!
//! An effect preset holds one effect's settings; a chain preset a whole
//! chain. Factory presets are built in (and the same in every client, since
//! they come from this code); the user's own live in the mixer config
//! (`MixerConfig::presets`), so they are saved with it and reach every client
//! through the reducer like any other change. Presets travel between mixes as
//! JSON files ([`PresetFile`]).
//!
//! A sidechain key is kept by *name* ("Microphone"): loading a preset into
//! another mix connects it to the strip or bus of that name, if there is one.

use serde::{Deserialize, Serialize};

use crate::effects::{EffectKind, EffectType};

pub type PresetId = u32;

/// Most user presets of each kind (effects, chains).
pub const MAX_PRESETS: usize = 500;
/// Longest preset name, in characters.
pub const MAX_NAME: usize = 64;

/// A sidechain key by name.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum KeyName {
    Strip(String),
    Bus(String),
}

/// An effect's settings, without the id and key slot it has in a mix.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PresetEffect {
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub mix: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<KeyName>,
    #[serde(flatten)]
    pub kind: EffectKind,
}

fn yes() -> bool {
    true
}
fn one() -> f32 {
    1.0
}
fn is_one(v: &f32) -> bool {
    *v == 1.0
}

impl PresetEffect {
    pub fn effect_type(&self) -> EffectType {
        self.kind.effect_type()
    }

    /// Clamp everything into range (files and the API).
    pub fn sanitize(&mut self) {
        self.mix = if self.mix.is_finite() { self.mix.clamp(0.0, 1.0) } else { 1.0 };
        self.kind.sanitize();
        if !self.effect_type().takes_key() {
            self.key = None;
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct EffectPreset {
    pub id: PresetId,
    pub name: String,
    #[serde(flatten)]
    pub effect: PresetEffect,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ChainPreset {
    pub id: PresetId,
    pub name: String,
    pub effects: Vec<PresetEffect>,
}

/// The user's presets.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PresetLibrary {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<EffectPreset>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub chains: Vec<ChainPreset>,
}

impl PresetLibrary {
    pub fn is_empty(&self) -> bool {
        self.effects.is_empty() && self.chains.is_empty()
    }

    pub fn ids(&self) -> impl Iterator<Item = PresetId> + '_ {
        self.effects.iter().map(|p| p.id).chain(self.chains.iter().map(|p| p.id))
    }
}

/// Which preset: a factory one by its key, or one of the user's by id.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PresetRef {
    Factory(String),
    User(PresetId),
}

/// The file format for importing and exporting presets.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PresetFile {
    /// Format version (1).
    pub tidepool_presets: u32,
    #[serde(flatten)]
    pub library: PresetLibrary,
}

pub const PRESET_FILE_VERSION: u32 = 1;

impl PresetFile {
    pub fn new(library: PresetLibrary) -> Self {
        Self { tidepool_presets: PRESET_FILE_VERSION, library }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// Read a preset file. Newer versions are refused rather than misread.
    pub fn from_json(s: &str) -> Result<Self, String> {
        let f: PresetFile = serde_json::from_str(s).map_err(|e| format!("not a Tidepool preset file: {e}"))?;
        if f.tidepool_presets > PRESET_FILE_VERSION {
            return Err(format!("made by a newer Tidepool (preset format {})", f.tidepool_presets));
        }
        Ok(f)
    }
}

/// A trimmed, non-empty name of at most `MAX_NAME` characters.
pub fn clean_name(name: &str) -> Result<String, String> {
    let n: String = name.trim().chars().filter(|c| !c.is_control()).take(MAX_NAME).collect();
    if n.trim().is_empty() {
        Err("a preset needs a name".into())
    } else {
        Ok(n.trim().to_string())
    }
}

/// `name`, or `name (2)`, `name (3)`... whichever isn't in `taken`.
pub fn unique_name(name: &str, taken: &[&str]) -> String {
    if !taken.contains(&name) {
        return name.to_string();
    }
    (2..).map(|i| format!("{name} ({i})")).find(|n| !taken.contains(&n.as_str())).expect("unbounded")
}

// ---------------- Factory presets ----------------

pub struct FactoryEffect {
    pub key: &'static str,
    pub name: &'static str,
    pub effect: PresetEffect,
}

pub struct FactoryChain {
    pub key: &'static str,
    pub name: &'static str,
    /// One line for menus and the API.
    pub about: &'static str,
    pub effects: Vec<PresetEffect>,
}

/// An effect of type `t` with these parameters (by key) changed.
fn fx(t: EffectType, params: &[(&str, f32)]) -> PresetEffect {
    let mut kind = t.default_kind();
    for (k, v) in params {
        // Factory presets use valid keys (tested).
        let _ = kind.set_param(k, *v);
    }
    PresetEffect { enabled: true, mix: t.default_mix(), key: None, kind }
}

fn eq_bands(bands: &[(u8, f32, f32, f32)]) -> PresetEffect {
    // (kind index, frequency, gain dB, Q); the other default bands off.
    let mut p: Vec<(String, f32)> = Vec::new();
    for b in 1..=5 {
        p.push((format!("b{b}.on"), 0.0));
    }
    for (i, &(kind, freq, gain, q)) in bands.iter().enumerate() {
        let n = i + 1;
        p.extend([(format!("b{n}.on"), 1.0), (format!("b{n}.kind"), kind as f32), (format!("b{n}.freq"), freq), (format!("b{n}.gain"), gain), (format!("b{n}.q"), q)]);
    }
    let refs: Vec<(&str, f32)> = p.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    fx(EffectType::Eq, &refs)
}

// EQ band types (`FilterKind` order): peak, low shelf, high shelf, low-pass, high-pass.
const PEAK: u8 = 0;
const LOW_SHELF: u8 = 1;
const HIGH_SHELF: u8 = 2;
const LOW_PASS: u8 = 3;
const HIGH_PASS: u8 = 4;

pub fn factory_effects() -> Vec<FactoryEffect> {
    use EffectType::*;
    let e = |key, name, effect| FactoryEffect { key, name, effect };
    vec![
        e("eq-voice-presence", "Voice presence", eq_bands(&[(HIGH_PASS, 80.0, 0.0, 0.707), (PEAK, 250.0, -2.0, 1.0), (PEAK, 3500.0, 3.0, 1.0), (HIGH_SHELF, 10_000.0, 2.0, 0.707)])),
        e("eq-bass-boost", "Bass boost", eq_bands(&[(LOW_SHELF, 100.0, 6.0, 0.707)])),
        e("eq-telephone", "Telephone", eq_bands(&[(HIGH_PASS, 400.0, 0.0, 0.707), (LOW_PASS, 3400.0, 0.0, 0.707), (PEAK, 1500.0, 4.0, 1.0)])),
        e("eq-flat", "Flat", eq_bands(&[])),
        e("gate-close-mic", "Close microphone", fx(Gate, &[("threshold", -50.0), ("range", 40.0), ("release", 200.0)])),
        e("gate-noisy-room", "Noisy room", fx(Gate, &[("threshold", -38.0), ("range", 80.0), ("hold", 120.0)])),
        e("denoise-light", "Voice, light", fx(Denoise, &[("mode", 0.0), ("reduction", 12.0)])),
        e("denoise-strong", "Voice, strong", fx(Denoise, &[("mode", 0.0), ("reduction", 60.0)])),
        e("denoise-steady", "Fan and hiss", fx(Denoise, &[("mode", 1.0), ("reduction", 18.0)])),
        e("comp-gentle", "Gentle (2:1)", fx(Compressor, &[("threshold", -20.0), ("ratio", 2.0), ("knee", 8.0), ("attack", 15.0), ("release", 200.0), ("makeup", 2.0)])),
        e("comp-vocal", "Vocal (3:1)", fx(Compressor, &[("threshold", -22.0), ("ratio", 3.0), ("knee", 6.0), ("attack", 8.0), ("release", 120.0), ("makeup", 4.0)])),
        e("comp-heavy", "Heavy (6:1)", fx(Compressor, &[("threshold", -26.0), ("ratio", 6.0), ("knee", 4.0), ("attack", 3.0), ("release", 80.0), ("makeup", 7.0)])),
        e("duck-under-voice", "Under the voice", fx(Ducker, &[("amount", 12.0), ("threshold", -40.0), ("hold", 400.0), ("release", 900.0)])),
        e("duck-deep", "Deep", fx(Ducker, &[("amount", 24.0), ("threshold", -40.0), ("hold", 500.0), ("release", 1200.0)])),
        e("limiter-safety", "Safety (-1 dB)", fx(Limiter, &[("ceiling", -1.0), ("release", 60.0), ("lookahead", 1.5)])),
        e("limiter-loud", "Loud (-0.3 dB)", fx(Limiter, &[("ceiling", -0.3), ("release", 120.0), ("lookahead", 3.0)])),
        e("deess-voice", "Voice", fx(DeEsser, &[("freq", 6000.0), ("threshold", -30.0), ("range", 8.0)])),
        e("reverb-small-room", "Small room", PresetEffect { mix: 0.2, ..fx(Reverb, &[("size", 35.0), ("damping", 50.0), ("pre_delay", 5.0)]) }),
        e("reverb-hall", "Hall", PresetEffect { mix: 0.3, ..fx(Reverb, &[("size", 85.0), ("damping", 30.0), ("pre_delay", 25.0)]) }),
        e("delay-slapback", "Slapback", PresetEffect { mix: 0.25, ..fx(Delay, &[("time", 110.0), ("feedback", 10.0), ("high_cut", 6000.0)]) }),
        e("delay-ping-pong", "Ping-pong", PresetEffect { mix: 0.3, ..fx(Delay, &[("time", 375.0), ("feedback", 45.0), ("ping_pong", 1.0)]) }),
        e("loudness-streaming", "Streaming (-14 LUFS)", fx(Loudness, &[("target", -14.0)])),
        e("loudness-night", "Night (-23 LUFS)", fx(Loudness, &[("target", -23.0), ("max_gain", 18.0)])),
        e("width-mono", "Mono", fx(Width, &[("width", 0.0)])),
        e("width-wide", "Wide (150 %)", fx(Width, &[("width", 150.0)])),
    ]
}

pub fn factory_chains() -> Vec<FactoryChain> {
    use EffectType::*;
    let limiter = fx(Limiter, &[("ceiling", -1.0)]);
    vec![
        FactoryChain {
            key: "voice-clean",
            name: "Voice: clean",
            about: "Low cut, noise suppression, a gentle compressor, de-esser and a safety limiter",
            effects: vec![
                fx(Filter, &[("mode", 0.0), ("freq", 80.0)]),
                fx(Denoise, &[("mode", 0.0), ("reduction", 30.0)]),
                fx(Compressor, &[("threshold", -22.0), ("ratio", 3.0), ("knee", 6.0), ("attack", 8.0), ("release", 120.0), ("makeup", 4.0)]),
                fx(DeEsser, &[("threshold", -30.0), ("range", 8.0)]),
                limiter.clone(),
            ],
        },
        FactoryChain {
            key: "voice-broadcast",
            name: "Voice: broadcast",
            about: "Noise suppression, presence EQ, firmer compression, de-esser and a limiter",
            effects: vec![
                fx(Denoise, &[("mode", 0.0), ("reduction", 40.0)]),
                eq_bands(&[(HIGH_PASS, 90.0, 0.0, 0.707), (PEAK, 250.0, -2.0, 1.0), (PEAK, 3500.0, 3.0, 1.0), (HIGH_SHELF, 10_000.0, 2.0, 0.707)]),
                fx(Compressor, &[("threshold", -26.0), ("ratio", 4.0), ("knee", 6.0), ("attack", 5.0), ("release", 100.0), ("makeup", 6.0)]),
                fx(DeEsser, &[("threshold", -32.0), ("range", 10.0)]),
                fx(Limiter, &[("ceiling", -1.0), ("lookahead", 2.0)]),
            ],
        },
        FactoryChain {
            key: "voice-noisy-room",
            name: "Voice: noisy room",
            about: "Strong noise suppression and a gate between words, then compression",
            effects: vec![
                fx(Filter, &[("mode", 0.0), ("freq", 100.0)]),
                fx(Denoise, &[("mode", 0.0), ("reduction", 60.0)]),
                fx(Gate, &[("threshold", -45.0), ("range", 30.0), ("hold", 150.0), ("release", 250.0)]),
                fx(Compressor, &[("threshold", -22.0), ("ratio", 3.0), ("makeup", 4.0)]),
                limiter.clone(),
            ],
        },
        FactoryChain {
            key: "duck-under-mic",
            name: "Duck under the microphone",
            about: "Turns this down 12 dB while the strip called Microphone is active",
            effects: vec![PresetEffect { key: Some(KeyName::Strip("Microphone".into())), ..fx(Ducker, &[("amount", 12.0), ("hold", 400.0), ("release", 900.0)]) }],
        },
        FactoryChain {
            key: "even-loudness",
            name: "Even out loudness",
            about: "Brings quiet and loud apps to the same loudness, with a limiter for peaks",
            effects: vec![fx(Loudness, &[("target", -18.0), ("max_gain", 12.0), ("max_cut", 18.0)]), limiter.clone()],
        },
        FactoryChain {
            key: "night-mode",
            name: "Night mode",
            about: "Quiet parts up, loud parts down: films and games at low volume",
            effects: vec![
                fx(Compressor, &[("threshold", -30.0), ("ratio", 4.0), ("knee", 10.0), ("attack", 10.0), ("release", 250.0), ("makeup", 8.0)]),
                fx(Loudness, &[("target", -23.0)]),
                fx(Limiter, &[("ceiling", -3.0)]),
            ],
        },
    ]
}

/// A factory effect preset by key.
pub fn factory_effect(key: &str) -> Option<FactoryEffect> {
    factory_effects().into_iter().find(|p| p.key == key)
}

/// A factory chain preset by key.
pub fn factory_chain(key: &str) -> Option<FactoryChain> {
    factory_chains().into_iter().find(|p| p.key == key)
}


/// A factory effect preset, for listing (API, menus).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct NamedEffect {
    pub key: String,
    pub name: String,
    #[serde(flatten)]
    pub effect: PresetEffect,
}

/// A factory chain preset, for listing.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct NamedChain {
    pub key: String,
    pub name: String,
    pub about: String,
    pub effects: Vec<PresetEffect>,
}

/// Every factory preset, owned (for the API's `list_factory_presets`).
pub fn factory_list() -> (Vec<NamedEffect>, Vec<NamedChain>) {
    let effects = factory_effects().into_iter().map(|p| NamedEffect { key: p.key.into(), name: p.name.into(), effect: p.effect }).collect();
    let chains = factory_chains().into_iter().map(|p| NamedChain { key: p.key.into(), name: p.name.into(), about: p.about.into(), effects: p.effects }).collect();
    (effects, chains)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factory_presets_are_valid() {
        // Every parameter key used exists, keys are unique, values in range.
        let check = |e: &PresetEffect, what: &str| {
            let mut s = e.clone();
            s.sanitize();
            assert_eq!(&s, e, "{what}: already in range");
        };
        let effects = factory_effects();
        let mut keys: Vec<&str> = effects.iter().map(|p| p.key).collect();
        for p in &effects {
            check(&p.effect, p.key);
        }
        let chains = factory_chains();
        for c in &chains {
            assert!(!c.effects.is_empty() && c.effects.len() <= crate::effects::MAX_EFFECTS, "{}", c.key);
            for e in &c.effects {
                check(e, c.key);
            }
            keys.push(c.key);
        }
        let n = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), n, "factory keys are unique");
        // Spot checks that the parameters took.
        let heavy = factory_effect("comp-heavy").unwrap().effect.kind;
        assert!(heavy.params().iter().any(|(i, v)| i.key == "ratio" && *v == 6.0));
        let tel = factory_effect("eq-telephone").unwrap().effect.kind;
        assert!(tel.summary().starts_with("3 active"), "{}", tel.summary());
        assert_eq!(factory_effect("eq-flat").unwrap().effect.kind.summary(), "0 active bands");
    }

    #[test]
    fn file_format() {
        let lib = PresetLibrary {
            effects: vec![EffectPreset { id: 4, name: "Mine".into(), effect: factory_effect("comp-vocal").unwrap().effect }],
            chains: vec![ChainPreset { id: 5, name: "Chain".into(), effects: factory_chain("duck-under-mic").unwrap().effects }],
        };
        let json = PresetFile::new(lib.clone()).to_json();
        assert!(json.contains(r#""tidepool_presets": 1"#) && json.contains(r#""type": "compressor""#) && json.contains(r#""strip": "Microphone""#), "{json}");
        assert_eq!(PresetFile::from_json(&json).unwrap().library, lib);
        assert!(PresetFile::from_json(r#"{"tidepool_presets": 9}"#).unwrap_err().contains("newer"));
        assert!(PresetFile::from_json("{}").is_err());
        assert!(PresetFile::from_json("not json").unwrap_err().starts_with("not a Tidepool preset file"));
    }

    #[test]
    fn names() {
        assert_eq!(clean_name("  My voice  ").unwrap(), "My voice");
        assert!(clean_name("   ").is_err());
        assert_eq!(clean_name(&"x".repeat(100)).unwrap().len(), MAX_NAME);
        assert_eq!(unique_name("A", &["A", "A (2)"]), "A (3)");
        assert_eq!(unique_name("B", &["A"]), "B");
    }
}
