//! Effect chains, model side: what an effect is, its parameters, and how
//! they are described to editors and clients.
//!
//! Every strip and bus has an ordered chain of effects (`StripConfig::effects`,
//! `BusConfig::effects`). Each effect has a stable id, an enabled switch, a
//! wet/dry mix and its own parameters. Parameters are addressed by key
//! ("threshold", "b2.freq"...), so one command (`SetEffectParam`) edits any
//! of them, for the UI, the API, and later MIDI and automation. Values are
//! clamped to each parameter's range.

use serde::{Deserialize, Serialize};
use tidepool_dsp::color::{BassParams, ExciterParams};
use tidepool_dsp::denoise::{DenoiseMode, DenoiseParams, Denoiser};
use tidepool_dsp::duck::DuckerParams;

use crate::model::Target;
use tidepool_dsp::dynamics2::{DeEsserParams, ExpanderParams, LimiterParams, MultibandParams};
use tidepool_dsp::level::{AgcParams, LoudnessParams};
use tidepool_dsp::time_fx::{DelayParams, PitchParams, ReverbParams};
use tidepool_dsp::tone::{FilterMode, FilterParams, GraphicEqParams, PhaseParams, WidthParams, GRAPHIC_BANDS};
use tidepool_dsp::{eq::default_bands, CompressorParams, EqBand, FilterKind, NoiseGateParams, MAX_EQ_BANDS};

pub type EffectId = u32;

/// Most effects in one chain.
pub const MAX_EFFECTS: usize = 16;

/// One effect in a chain.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Effect {
    pub id: EffectId,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Wet share, 0..=1 (1 = fully processed; less blends the unprocessed
    /// signal back in, e.g. parallel compression). Delay and reverb output
    /// only the effect, so their mix is the effect level.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub mix: f32,
    /// Sidechain key: the strip or bus whose level drives this effect
    /// (compressor, ducking; see `EffectType::takes_key`). It never carries
    /// audio into the chain, only its level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<Target>,
    #[serde(flatten)]
    pub kind: EffectKind,
}

impl Effect {
    pub fn new(id: EffectId, kind: EffectKind) -> Self {
        Self { id, enabled: true, mix: 1.0, key: None, kind }
    }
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

/// An effect's type and parameters.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EffectKind {
    /// Parametric EQ, up to 12 bands.
    Eq { bands: Vec<EqBand> },
    GraphicEq(GraphicEqParams),
    Filter(FilterParams),
    Gate(NoiseGateParams),
    /// Noise suppression: RNNoise for a voice, or spectral for steady noise.
    Denoise(DenoiseParams),
    Expander(ExpanderParams),
    Compressor(CompressorParams),
    /// Turns the signal down while its key (another strip or bus) is active.
    Ducker(DuckerParams),
    Multiband(MultibandParams),
    Limiter(LimiterParams),
    DeEsser(DeEsserParams),
    Agc(AgcParams),
    Loudness(LoudnessParams),
    Width(WidthParams),
    Phase(PhaseParams),
    BassEnhancer(BassParams),
    Exciter(ExciterParams),
    Delay(DelayParams),
    Reverb(ReverbParams),
    PitchShift(PitchParams),
    /// A VST3 plugin, run in a process of its own (`tidepool-plugin`).
    Plugin(PluginParams),
}

/// A VST3 plugin effect: which plugin, and its saved state.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct PluginParams {
    /// The .vst3 file or bundle ("builtin:test-gain": Tidepool's test plugin).
    pub path: String,
    /// The effect's class id in that file, 32 hex digits.
    pub class_id: String,
    pub name: String,
    #[serde(default)]
    pub vendor: String,
    /// The plugin's own settings, as it saved them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<PluginState>,
}

/// A plugin's saved settings: its processor's and its controller's, base64.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct PluginState {
    pub component: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub controller: String,
}

/// A plugin parameter key: "p" and the plugin's parameter id. Values are
/// normalized (0..=1).
pub fn plugin_param_key(key: &str) -> Option<u32> {
    key.strip_prefix('p')?.parse().ok()
}

/// Effect types, for adding effects and listing them.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EffectType {
    Eq,
    GraphicEq,
    Filter,
    Gate,
    Denoise,
    Expander,
    Compressor,
    Ducker,
    Multiband,
    Limiter,
    DeEsser,
    Agc,
    Loudness,
    Width,
    Phase,
    BassEnhancer,
    Exciter,
    Delay,
    Reverb,
    PitchShift,
    /// Added with `Command::AddPlugin` (not in `ALL`).
    Plugin,
}

impl EffectType {
    /// Tidepool's own effects, in the order the "Add effect" menu lists them.
    pub const ALL: [EffectType; 20] = [
        EffectType::Eq,
        EffectType::GraphicEq,
        EffectType::Filter,
        EffectType::Gate,
        EffectType::Denoise,
        EffectType::Expander,
        EffectType::Compressor,
        EffectType::Ducker,
        EffectType::Multiband,
        EffectType::Limiter,
        EffectType::DeEsser,
        EffectType::Agc,
        EffectType::Loudness,
        EffectType::Width,
        EffectType::Phase,
        EffectType::BassEnhancer,
        EffectType::Exciter,
        EffectType::Delay,
        EffectType::Reverb,
        EffectType::PitchShift,
    ];

    pub fn label(self) -> &'static str {
        match self {
            EffectType::Eq => "Parametric EQ",
            EffectType::GraphicEq => "Graphic EQ",
            EffectType::Filter => "Filter",
            EffectType::Gate => "Noise gate",
            EffectType::Denoise => "Noise suppression",
            EffectType::Expander => "Expander",
            EffectType::Compressor => "Compressor",
            EffectType::Ducker => "Ducking",
            EffectType::Multiband => "Multi-band compressor",
            EffectType::Limiter => "Limiter",
            EffectType::DeEsser => "De-esser",
            EffectType::Agc => "Auto gain",
            EffectType::Loudness => "Loudness normaliser",
            EffectType::Width => "Stereo width",
            EffectType::Phase => "Phase / alignment",
            EffectType::BassEnhancer => "Bass enhancer",
            EffectType::Exciter => "Exciter",
            EffectType::Delay => "Delay",
            EffectType::Reverb => "Reverb",
            EffectType::PitchShift => "Pitch shift",
            EffectType::Plugin => "Plugin",
        }
    }

    /// The effect with default parameters.
    pub fn default_kind(self) -> EffectKind {
        match self {
            EffectType::Eq => EffectKind::Eq { bands: default_bands()[..5].to_vec() },
            EffectType::GraphicEq => EffectKind::GraphicEq(Default::default()),
            EffectType::Filter => EffectKind::Filter(Default::default()),
            EffectType::Gate => EffectKind::Gate(Default::default()),
            EffectType::Denoise => EffectKind::Denoise(Default::default()),
            EffectType::Expander => EffectKind::Expander(Default::default()),
            EffectType::Compressor => EffectKind::Compressor(Default::default()),
            EffectType::Ducker => EffectKind::Ducker(Default::default()),
            EffectType::Multiband => EffectKind::Multiband(Default::default()),
            EffectType::Limiter => EffectKind::Limiter(Default::default()),
            EffectType::DeEsser => EffectKind::DeEsser(Default::default()),
            EffectType::Agc => EffectKind::Agc(Default::default()),
            EffectType::Loudness => EffectKind::Loudness(Default::default()),
            EffectType::Width => EffectKind::Width(Default::default()),
            EffectType::Phase => EffectKind::Phase(Default::default()),
            EffectType::BassEnhancer => EffectKind::BassEnhancer(Default::default()),
            EffectType::Exciter => EffectKind::Exciter(Default::default()),
            EffectType::Delay => EffectKind::Delay(Default::default()),
            EffectType::Reverb => EffectKind::Reverb(Default::default()),
            EffectType::PitchShift => EffectKind::PitchShift(Default::default()),
            EffectType::Plugin => EffectKind::Plugin(Default::default()),
        }
    }

    /// Mix for a newly added effect. Delay and reverb output only the
    /// effect: blended in at a modest level, not replacing the sound.
    pub fn default_mix(self) -> f32 {
        match self {
            EffectType::Delay => 0.3,
            EffectType::Reverb => 0.25,
            _ => 1.0,
        }
    }

    /// Whether this type can be keyed by another strip or bus. Ducking
    /// needs a key to do anything; a compressor without one follows its
    /// own input.
    pub fn takes_key(self) -> bool {
        matches!(self, EffectType::Compressor | EffectType::Ducker)
    }
}

/// How a parameter is shown and edited.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scale {
    Linear,
    /// Logarithmic (frequencies, times, ratios).
    Log,
    /// An on/off switch (0 or 1).
    Toggle,
    /// A choice: the value is an index into `ParamInfo::choices`.
    Choice,
}

/// Description of one parameter, for generic editors and API clients.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ParamInfo {
    pub key: String,
    pub label: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub unit: &'static str,
    pub scale: Scale,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<&'static str>,
}

fn p(key: &str, label: &str, min: f32, max: f32, default: f32, unit: &'static str, scale: Scale) -> ParamInfo {
    ParamInfo { key: key.into(), label: label.into(), min, max, default, unit, scale, choices: Vec::new() }
}

const FILTER_LABELS: [&str; 8] = ["Peak", "Low shelf", "High shelf", "Low-pass", "High-pass", "Band-pass", "Notch", "All-pass"];
const FILTER_MODES: [&str; 4] = ["High-pass", "Low-pass", "Band-pass", "Notch"];
const DENOISE_MODES: [&str; 2] = ["Voice", "Steady noise"];

fn clamp(v: f32, lo: f32, hi: f32) -> f32 {
    if v.is_nan() {
        lo
    } else {
        v.clamp(lo, hi)
    }
}

/// One parameter of a params struct: its description and how to read and
/// write it. Effect types are tables of these.
struct Field<T> {
    key: &'static str,
    label: &'static str,
    min: f32,
    max: f32,
    default: f32,
    unit: &'static str,
    scale: Scale,
    choices: &'static [&'static str],
    get: fn(&T) -> f32,
    set: fn(&mut T, f32),
}

#[allow(clippy::too_many_arguments)]
fn field<T>(key: &'static str, label: &'static str, min: f32, max: f32, default: f32, unit: &'static str, scale: Scale, get: fn(&T) -> f32, set: fn(&mut T, f32)) -> Field<T> {
    Field { key, label, min, max, default, unit, scale, choices: &[], get, set }
}

fn toggle<T>(key: &'static str, label: &'static str, get: fn(&T) -> f32, set: fn(&mut T, f32)) -> Field<T> {
    Field { key, label, min: 0.0, max: 1.0, default: 0.0, unit: "", scale: Scale::Toggle, choices: &[], get, set }
}

fn describe<T>(fields: &[Field<T>], v: &T) -> Vec<(ParamInfo, f32)> {
    fields
        .iter()
        .map(|f| {
            let mut i = p(f.key, f.label, f.min, f.max, f.default, f.unit, f.scale);
            i.choices = f.choices.to_vec();
            (i, (f.get)(v))
        })
        .collect()
}

fn assign<T>(fields: &[Field<T>], v: &mut T, key: &str, value: f32) -> bool {
    match fields.iter().find(|f| f.key == key) {
        Some(f) => {
            (f.set)(v, clamp(value, f.min, f.max));
            true
        }
        None => false,
    }
}

use Scale::{Linear, Log};

fn filter_fields() -> Vec<Field<FilterParams>> {
    vec![
        Field {
            key: "mode",
            label: "Type",
            min: 0.0,
            max: 3.0,
            default: 0.0,
            unit: "",
            scale: Scale::Choice,
            choices: &FILTER_MODES,
            get: |p| FilterMode::ALL.iter().position(|m| *m == p.mode).unwrap_or(0) as f32,
            set: |p, v| p.mode = FilterMode::ALL[(v.round() as usize).min(3)],
        },
        field("freq", "Frequency", 10.0, 22_000.0, 80.0, "Hz", Log, |p| p.freq_hz, |p, v| p.freq_hz = v),
        field("q", "Q", 0.1, 20.0, 0.707, "", Log, |p| p.q, |p, v| p.q = v),
        toggle("steep", "24 dB/octave", |p| p.steep as u8 as f32, |p, v| p.steep = v >= 0.5),
    ]
}

fn denoise_fields() -> Vec<Field<DenoiseParams>> {
    vec![
        Field {
            key: "mode",
            label: "Type",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            unit: "",
            scale: Scale::Choice,
            choices: &DENOISE_MODES,
            get: |p| DenoiseMode::ALL.iter().position(|m| *m == p.mode).unwrap_or(0) as f32,
            set: |p, v| p.mode = DenoiseMode::ALL[(v.round() as usize).min(1)],
        },
        field("reduction", "Most reduction", 0.0, 60.0, 30.0, "dB", Linear, |p| p.reduction_db, |p, v| p.reduction_db = v),
    ]
}

fn ducker_fields() -> Vec<Field<DuckerParams>> {
    vec![
        field("threshold", "Key above", -70.0, 0.0, -40.0, "dB", Linear, |p| p.threshold_db, |p, v| p.threshold_db = v),
        field("amount", "Turn down by", 0.0, 40.0, 12.0, "dB", Linear, |p| p.amount_db, |p, v| p.amount_db = v),
        field("attack", "Attack", 1.0, 500.0, 20.0, "ms", Log, |p| p.attack_ms, |p, v| p.attack_ms = v),
        field("hold", "Hold", 0.0, 3000.0, 300.0, "ms", Linear, |p| p.hold_ms, |p, v| p.hold_ms = v),
        field("release", "Release", 20.0, 5000.0, 800.0, "ms", Log, |p| p.release_ms, |p, v| p.release_ms = v),
    ]
}

fn expander_fields() -> Vec<Field<ExpanderParams>> {
    vec![
        field("threshold", "Threshold", -80.0, 0.0, -40.0, "dB", Linear, |p| p.threshold_db, |p, v| p.threshold_db = v),
        field("ratio", "Ratio", 1.0, 10.0, 2.0, ":1", Log, |p| p.ratio, |p, v| p.ratio = v),
        field("range", "Range", 0.0, 60.0, 20.0, "dB", Linear, |p| p.range_db, |p, v| p.range_db = v),
        field("attack", "Attack", 0.1, 50.0, 2.0, "ms", Log, |p| p.attack_ms, |p, v| p.attack_ms = v),
        field("release", "Release", 10.0, 2000.0, 150.0, "ms", Log, |p| p.release_ms, |p, v| p.release_ms = v),
    ]
}

fn limiter_fields() -> Vec<Field<LimiterParams>> {
    vec![
        field("ceiling", "Ceiling", -24.0, 0.0, -1.0, "dB", Linear, |p| p.ceiling_db, |p, v| p.ceiling_db = v),
        field("release", "Release", 5.0, 1000.0, 60.0, "ms", Log, |p| p.release_ms, |p, v| p.release_ms = v),
        field("lookahead", "Lookahead (adds delay)", 0.0, 5.0, 1.5, "ms", Linear, |p| p.lookahead_ms, |p, v| p.lookahead_ms = v),
    ]
}

fn deesser_fields() -> Vec<Field<DeEsserParams>> {
    vec![
        field("freq", "Frequency", 2000.0, 12_000.0, 6000.0, "Hz", Log, |p| p.freq_hz, |p, v| p.freq_hz = v),
        field("threshold", "Threshold", -60.0, 0.0, -30.0, "dB", Linear, |p| p.threshold_db, |p, v| p.threshold_db = v),
        field("range", "Most reduction", 0.0, 24.0, 10.0, "dB", Linear, |p| p.range_db, |p, v| p.range_db = v),
    ]
}

fn multiband_fields() -> Vec<Field<MultibandParams>> {
    vec![
        field("low_hz", "Low / mid split", 40.0, 1000.0, 200.0, "Hz", Log, |p| p.low_hz, |p, v| p.low_hz = v),
        field("high_hz", "Mid / high split", 1000.0, 12_000.0, 2500.0, "Hz", Log, |p| p.high_hz, |p, v| p.high_hz = v),
        field("low.threshold", "Low threshold", -60.0, 0.0, -24.0, "dB", Linear, |p| p.low.threshold_db, |p, v| p.low.threshold_db = v),
        field("low.ratio", "Low ratio", 1.0, 20.0, 2.0, ":1", Log, |p| p.low.ratio, |p, v| p.low.ratio = v),
        field("low.gain", "Low gain", -12.0, 12.0, 0.0, "dB", Linear, |p| p.low.gain_db, |p, v| p.low.gain_db = v),
        field("mid.threshold", "Mid threshold", -60.0, 0.0, -24.0, "dB", Linear, |p| p.mid.threshold_db, |p, v| p.mid.threshold_db = v),
        field("mid.ratio", "Mid ratio", 1.0, 20.0, 2.0, ":1", Log, |p| p.mid.ratio, |p, v| p.mid.ratio = v),
        field("mid.gain", "Mid gain", -12.0, 12.0, 0.0, "dB", Linear, |p| p.mid.gain_db, |p, v| p.mid.gain_db = v),
        field("high.threshold", "High threshold", -60.0, 0.0, -24.0, "dB", Linear, |p| p.high.threshold_db, |p, v| p.high.threshold_db = v),
        field("high.ratio", "High ratio", 1.0, 20.0, 2.0, ":1", Log, |p| p.high.ratio, |p, v| p.high.ratio = v),
        field("high.gain", "High gain", -12.0, 12.0, 0.0, "dB", Linear, |p| p.high.gain_db, |p, v| p.high.gain_db = v),
        field("attack", "Attack", 0.1, 200.0, 10.0, "ms", Log, |p| p.attack_ms, |p, v| p.attack_ms = v),
        field("release", "Release", 10.0, 2000.0, 150.0, "ms", Log, |p| p.release_ms, |p, v| p.release_ms = v),
    ]
}

fn agc_fields() -> Vec<Field<AgcParams>> {
    vec![
        field("target", "Target level", -40.0, -6.0, -20.0, "dB", Linear, |p| p.target_db, |p, v| p.target_db = v),
        field("max_gain", "Most boost", 0.0, 30.0, 12.0, "dB", Linear, |p| p.max_gain_db, |p, v| p.max_gain_db = v),
        field("max_cut", "Most cut", 0.0, 30.0, 12.0, "dB", Linear, |p| p.max_cut_db, |p, v| p.max_cut_db = v),
        field("speed", "Speed", 100.0, 10_000.0, 1500.0, "ms", Log, |p| p.speed_ms, |p, v| p.speed_ms = v),
        field("gate", "Hold below", -80.0, -30.0, -55.0, "dB", Linear, |p| p.gate_db, |p, v| p.gate_db = v),
    ]
}

fn loudness_fields() -> Vec<Field<LoudnessParams>> {
    vec![
        field("target", "Target loudness", -36.0, -8.0, -16.0, "LUFS", Linear, |p| p.target_lufs, |p, v| p.target_lufs = v),
        field("max_gain", "Most boost", 0.0, 24.0, 12.0, "dB", Linear, |p| p.max_gain_db, |p, v| p.max_gain_db = v),
        field("max_cut", "Most cut", 0.0, 24.0, 12.0, "dB", Linear, |p| p.max_cut_db, |p, v| p.max_cut_db = v),
        field("speed", "Speed", 1.0, 10.0, 3.0, "s", Linear, |p| p.speed_s, |p, v| p.speed_s = v),
    ]
}

fn width_fields() -> Vec<Field<WidthParams>> {
    vec![field("width", "Width", 0.0, 200.0, 100.0, "%", Linear, |p| p.width_pct, |p, v| p.width_pct = v)]
}

fn phase_fields() -> Vec<Field<PhaseParams>> {
    vec![
        toggle("invert_left", "Invert left", |p| p.invert_left as u8 as f32, |p, v| p.invert_left = v >= 0.5),
        toggle("invert_right", "Invert right", |p| p.invert_right as u8 as f32, |p, v| p.invert_right = v >= 0.5),
        field("delay_left", "Delay left", 0.0, 20.0, 0.0, "ms", Linear, |p| p.delay_left_ms, |p, v| p.delay_left_ms = v),
        field("delay_right", "Delay right", 0.0, 20.0, 0.0, "ms", Linear, |p| p.delay_right_ms, |p, v| p.delay_right_ms = v),
    ]
}

fn bass_fields() -> Vec<Field<BassParams>> {
    vec![
        field("freq", "Bass below", 30.0, 300.0, 100.0, "Hz", Log, |p| p.freq_hz, |p, v| p.freq_hz = v),
        field("drive", "Drive", 0.0, 24.0, 12.0, "dB", Linear, |p| p.drive_db, |p, v| p.drive_db = v),
        field("amount", "Amount", 0.0, 100.0, 40.0, "%", Linear, |p| p.amount_pct, |p, v| p.amount_pct = v),
    ]
}

fn exciter_fields() -> Vec<Field<ExciterParams>> {
    vec![
        field("freq", "Above", 500.0, 16_000.0, 3000.0, "Hz", Log, |p| p.freq_hz, |p, v| p.freq_hz = v),
        field("drive", "Drive", 0.0, 24.0, 12.0, "dB", Linear, |p| p.drive_db, |p, v| p.drive_db = v),
        field("amount", "Amount", 0.0, 100.0, 25.0, "%", Linear, |p| p.amount_pct, |p, v| p.amount_pct = v),
    ]
}

fn delay_fields() -> Vec<Field<DelayParams>> {
    vec![
        field("time", "Time", 1.0, 2000.0, 300.0, "ms", Log, |p| p.time_ms, |p, v| p.time_ms = v),
        field("feedback", "Feedback", 0.0, 95.0, 35.0, "%", Linear, |p| p.feedback_pct, |p, v| p.feedback_pct = v),
        field("high_cut", "Echo high cut", 500.0, 20_000.0, 8000.0, "Hz", Log, |p| p.high_cut_hz, |p, v| p.high_cut_hz = v),
        toggle("ping_pong", "Ping-pong", |p| p.ping_pong as u8 as f32, |p, v| p.ping_pong = v >= 0.5),
    ]
}

fn reverb_fields() -> Vec<Field<ReverbParams>> {
    vec![
        field("size", "Room size", 0.0, 100.0, 60.0, "%", Linear, |p| p.size_pct, |p, v| p.size_pct = v),
        field("damping", "Damping", 0.0, 100.0, 40.0, "%", Linear, |p| p.damping_pct, |p, v| p.damping_pct = v),
        field("width", "Width", 0.0, 100.0, 100.0, "%", Linear, |p| p.width_pct, |p, v| p.width_pct = v),
        field("pre_delay", "Pre-delay", 0.0, 100.0, 10.0, "ms", Linear, |p| p.pre_delay_ms, |p, v| p.pre_delay_ms = v),
    ]
}

fn pitch_fields() -> Vec<Field<PitchParams>> {
    vec![
        field("semitones", "Pitch", -12.0, 12.0, 0.0, "st", Linear, |p| p.semitones, |p, v| p.semitones = v),
        field("window", "Grain (adds half as delay)", 10.0, 100.0, 50.0, "ms", Linear, |p| p.window_ms, |p, v| p.window_ms = v),
    ]
}

fn band_label(hz: f32) -> String {
    if hz >= 1000.0 {
        format!("{} kHz", hz / 1000.0)
    } else {
        format!("{hz} Hz")
    }
}

impl EffectKind {
    pub fn effect_type(&self) -> EffectType {
        match self {
            EffectKind::Eq { .. } => EffectType::Eq,
            EffectKind::GraphicEq(_) => EffectType::GraphicEq,
            EffectKind::Filter(_) => EffectType::Filter,
            EffectKind::Gate(_) => EffectType::Gate,
            EffectKind::Denoise(_) => EffectType::Denoise,
            EffectKind::Expander(_) => EffectType::Expander,
            EffectKind::Compressor(_) => EffectType::Compressor,
            EffectKind::Ducker(_) => EffectType::Ducker,
            EffectKind::Multiband(_) => EffectType::Multiband,
            EffectKind::Limiter(_) => EffectType::Limiter,
            EffectKind::DeEsser(_) => EffectType::DeEsser,
            EffectKind::Agc(_) => EffectType::Agc,
            EffectKind::Loudness(_) => EffectType::Loudness,
            EffectKind::Width(_) => EffectType::Width,
            EffectKind::Phase(_) => EffectType::Phase,
            EffectKind::BassEnhancer(_) => EffectType::BassEnhancer,
            EffectKind::Exciter(_) => EffectType::Exciter,
            EffectKind::Delay(_) => EffectType::Delay,
            EffectKind::Reverb(_) => EffectType::Reverb,
            EffectKind::PitchShift(_) => EffectType::PitchShift,
            EffectKind::Plugin(_) => EffectType::Plugin,
        }
    }

    /// Every parameter with its current value.
    pub fn params(&self) -> Vec<(ParamInfo, f32)> {
        use Scale::*;
        match self {
            EffectKind::Gate(g) => vec![
                (p("threshold", "Threshold", -80.0, 0.0, -45.0, "dB", Linear), g.threshold_db),
                (p("hysteresis", "Hysteresis", 0.0, 20.0, 6.0, "dB", Linear), g.hysteresis_db),
                (p("range", "Range", 0.0, 90.0, 80.0, "dB", Linear), g.range_db),
                (p("attack", "Attack", 0.1, 50.0, 1.0, "ms", Log), g.attack_ms),
                (p("hold", "Hold", 0.0, 500.0, 80.0, "ms", Linear), g.hold_ms),
                (p("release", "Release", 10.0, 2000.0, 150.0, "ms", Log), g.release_ms),
            ],
            EffectKind::Compressor(c) => vec![
                (p("threshold", "Threshold", -60.0, 0.0, -18.0, "dB", Linear), c.threshold_db),
                (p("ratio", "Ratio", 1.0, 20.0, 3.0, ":1", Log), c.ratio),
                (p("knee", "Knee", 0.0, 24.0, 6.0, "dB", Linear), c.knee_db),
                (p("attack", "Attack", 0.1, 200.0, 10.0, "ms", Log), c.attack_ms),
                (p("release", "Release", 10.0, 2000.0, 120.0, "ms", Log), c.release_ms),
                (p("makeup", "Makeup", -12.0, 24.0, 0.0, "dB", Linear), c.makeup_db),
            ],
            EffectKind::Eq { bands } => {
                let mut v = Vec::new();
                for (i, b) in bands.iter().enumerate() {
                    let n = i + 1;
                    v.push((p(&format!("b{n}.on"), &format!("Band {n}"), 0.0, 1.0, 1.0, "", Toggle), b.enabled as u8 as f32));
                    let mut kind = p(&format!("b{n}.kind"), &format!("Band {n} type"), 0.0, 7.0, 0.0, "", Choice);
                    kind.choices = FILTER_LABELS.to_vec();
                    let ki = FilterKind::ALL.iter().position(|k| *k == b.kind).unwrap_or(0) as f32;
                    v.push((kind, ki));
                    v.push((p(&format!("b{n}.freq"), &format!("Band {n} frequency"), 10.0, 24_000.0, 1000.0, "Hz", Log), b.freq));
                    v.push((p(&format!("b{n}.gain"), &format!("Band {n} gain"), -24.0, 24.0, 0.0, "dB", Linear), b.gain_db));
                    v.push((p(&format!("b{n}.q"), &format!("Band {n} Q"), 0.1, 30.0, 0.707, "", Log), b.q));
                }
                v
            }
            EffectKind::GraphicEq(g) => GRAPHIC_BANDS
                .iter()
                .enumerate()
                .map(|(i, hz)| (p(&format!("g{}", i + 1), &band_label(*hz), -12.0, 12.0, 0.0, "dB", Linear), g.gains_db[i]))
                .collect(),
            EffectKind::Filter(x) => describe(&filter_fields(), x),
            EffectKind::Expander(x) => describe(&expander_fields(), x),
            EffectKind::Ducker(x) => describe(&ducker_fields(), x),
            EffectKind::Denoise(x) => describe(&denoise_fields(), x),
            EffectKind::Multiband(x) => describe(&multiband_fields(), x),
            EffectKind::Limiter(x) => describe(&limiter_fields(), x),
            EffectKind::DeEsser(x) => describe(&deesser_fields(), x),
            EffectKind::Agc(x) => describe(&agc_fields(), x),
            EffectKind::Loudness(x) => describe(&loudness_fields(), x),
            EffectKind::Width(x) => describe(&width_fields(), x),
            EffectKind::Phase(x) => describe(&phase_fields(), x),
            EffectKind::BassEnhancer(x) => describe(&bass_fields(), x),
            EffectKind::Exciter(x) => describe(&exciter_fields(), x),
            EffectKind::Delay(x) => describe(&delay_fields(), x),
            EffectKind::Reverb(x) => describe(&reverb_fields(), x),
            EffectKind::PitchShift(x) => describe(&pitch_fields(), x),
            // A plugin's parameters live in the plugin (its state); the
            // engine reports them while it runs.
            EffectKind::Plugin(_) => Vec::new(),
        }
    }

    /// Set one parameter by key; the value is clamped to its range.
    pub fn set_param(&mut self, key: &str, value: f32) -> Result<(), String> {
        let label = self.effect_type().label();
        let missing = || format!("{label} has no parameter \"{key}\"");
        let found = match self {
            EffectKind::Gate(g) => {
                let v = |lo, hi| clamp(value, lo, hi);
                match key {
                    "threshold" => g.threshold_db = v(-80.0, 0.0),
                    "hysteresis" => g.hysteresis_db = v(0.0, 20.0),
                    "range" => g.range_db = v(0.0, 90.0),
                    "attack" => g.attack_ms = v(0.1, 50.0),
                    "hold" => g.hold_ms = v(0.0, 500.0),
                    "release" => g.release_ms = v(10.0, 2000.0),
                    _ => return Err(missing()),
                }
                true
            }
            EffectKind::Compressor(c) => {
                let v = |lo, hi| clamp(value, lo, hi);
                match key {
                    "threshold" => c.threshold_db = v(-60.0, 0.0),
                    "ratio" => c.ratio = v(1.0, 20.0),
                    "knee" => c.knee_db = v(0.0, 24.0),
                    "attack" => c.attack_ms = v(0.1, 200.0),
                    "release" => c.release_ms = v(10.0, 2000.0),
                    "makeup" => c.makeup_db = v(-12.0, 24.0),
                    _ => return Err(missing()),
                }
                true
            }
            EffectKind::Eq { bands } => {
                let parsed = key.strip_prefix('b').and_then(|k| k.split_once('.')).and_then(|(n, f)| Some((n.parse::<usize>().ok()?.checked_sub(1)?, f)));
                let Some((i, field)) = parsed.filter(|(i, _)| *i < bands.len()) else { return Err(missing()) };
                let b = &mut bands[i];
                match field {
                    "on" => b.enabled = value >= 0.5,
                    "kind" => b.kind = FilterKind::ALL[(clamp(value, 0.0, 7.0).round() as usize).min(7)],
                    "freq" => b.freq = clamp(value, 10.0, 24_000.0),
                    "gain" => b.gain_db = clamp(value, -24.0, 24.0),
                    "q" => b.q = clamp(value, 0.1, 30.0),
                    _ => return Err(missing()),
                }
                true
            }
            EffectKind::GraphicEq(g) => match key.strip_prefix('g').and_then(|n| n.parse::<usize>().ok()) {
                Some(n @ 1..=10) => {
                    g.gains_db[n - 1] = clamp(value, -12.0, 12.0);
                    true
                }
                _ => false,
            },
            EffectKind::Filter(x) => assign(&filter_fields(), x, key, value),
            EffectKind::Expander(x) => assign(&expander_fields(), x, key, value),
            EffectKind::Ducker(x) => assign(&ducker_fields(), x, key, value),
            EffectKind::Denoise(x) => assign(&denoise_fields(), x, key, value),
            EffectKind::Multiband(x) => assign(&multiband_fields(), x, key, value),
            EffectKind::Limiter(x) => assign(&limiter_fields(), x, key, value),
            EffectKind::DeEsser(x) => assign(&deesser_fields(), x, key, value),
            EffectKind::Agc(x) => assign(&agc_fields(), x, key, value),
            EffectKind::Loudness(x) => assign(&loudness_fields(), x, key, value),
            EffectKind::Width(x) => assign(&width_fields(), x, key, value),
            EffectKind::Phase(x) => assign(&phase_fields(), x, key, value),
            EffectKind::BassEnhancer(x) => assign(&bass_fields(), x, key, value),
            EffectKind::Exciter(x) => assign(&exciter_fields(), x, key, value),
            EffectKind::Delay(x) => assign(&delay_fields(), x, key, value),
            EffectKind::Reverb(x) => assign(&reverb_fields(), x, key, value),
            EffectKind::PitchShift(x) => assign(&pitch_fields(), x, key, value),
            // Passed on to the plugin (it keeps the value in its state).
            EffectKind::Plugin(_) => plugin_param_key(key).is_some() && value.is_finite(),
        };
        if found {
            Ok(())
        } else {
            Err(missing())
        }
    }

    /// Clamp every parameter into range (configs from disk or the API).
    pub fn sanitize(&mut self) {
        if let EffectKind::Eq { bands } = self {
            bands.truncate(MAX_EQ_BANDS);
        }
        for (info, v) in self.params() {
            if info.scale != Scale::Choice && info.scale != Scale::Toggle {
                let _ = self.set_param(&info.key, v);
            }
        }
    }

    /// Delay this effect adds at `sample_rate`, in frames (lookahead,
    /// pitch-shifting grains, channel alignment).
    pub fn latency_frames(&self, sample_rate: u32) -> usize {
        let frames = |ms: f32| (ms * 0.001 * sample_rate as f32).round() as usize;
        match self {
            EffectKind::Limiter(l) => frames(l.lookahead_ms.clamp(0.0, 5.0)),
            EffectKind::PitchShift(p) => frames(p.window_ms.clamp(10.0, 100.0) / 2.0),
            EffectKind::Denoise(d) => Denoiser::max_latency_frames(d.mode, sample_rate),
            EffectKind::Phase(p) => frames(p.delay_left_ms.min(p.delay_right_ms).clamp(0.0, 20.0)),
            _ => 0,
        }
    }

    /// Short summary for lists ("-18 dB, 3:1").
    pub fn summary(&self) -> String {
        match self {
            EffectKind::Eq { bands } => {
                let active = bands.iter().filter(|b| b.is_active()).count();
                format!("{active} active band{}", if active == 1 { "" } else { "s" })
            }
            EffectKind::GraphicEq(g) => {
                let n = g.gains_db.iter().filter(|x| x.abs() >= 0.05).count();
                if n == 0 { "flat".into() } else { format!("{n} band{} changed", if n == 1 { "" } else { "s" }) }
            }
            EffectKind::Filter(f) => {
                let mode = FILTER_MODES[FilterMode::ALL.iter().position(|m| *m == f.mode).unwrap_or(0)];
                format!("{mode} {} Hz{}", f.freq_hz.round(), if f.steep { ", 24 dB/oct" } else { "" })
            }
            EffectKind::Gate(g) => format!("opens above {:.0} dB", g.threshold_db),
            EffectKind::Denoise(d) => format!("{}, up to {:.0} dB", DENOISE_MODES[DenoiseMode::ALL.iter().position(|m| *m == d.mode).unwrap_or(0)], d.reduction_db),
            EffectKind::Expander(e) => format!("below {:.0} dB, {:.1}:1", e.threshold_db, e.ratio),
            EffectKind::Compressor(c) => format!("{:.0} dB, {:.1}:1", c.threshold_db, c.ratio),
            EffectKind::Ducker(d) => format!("down {:.0} dB, key above {:.0} dB", d.amount_db, d.threshold_db),
            EffectKind::Multiband(m) => format!("splits at {:.0} Hz and {:.0} Hz", m.low_hz, m.high_hz),
            EffectKind::Limiter(l) => format!("ceiling {:.1} dB, {:.1} ms lookahead", l.ceiling_db, l.lookahead_ms),
            EffectKind::DeEsser(d) => format!("above {:.1} kHz, up to {:.0} dB", d.freq_hz / 1000.0, d.range_db),
            EffectKind::Agc(a) => format!("towards {:.0} dB", a.target_db),
            EffectKind::Loudness(l) => format!("towards {:.0} LUFS", l.target_lufs),
            EffectKind::Width(w) => format!("{:.0} %", w.width_pct),
            EffectKind::Phase(p) => {
                let mut parts = Vec::new();
                if p.invert_left {
                    parts.push("left inverted".to_string());
                }
                if p.invert_right {
                    parts.push("right inverted".to_string());
                }
                if p.delay_left_ms > 0.0 || p.delay_right_ms > 0.0 {
                    parts.push(format!("delays {:.1} / {:.1} ms", p.delay_left_ms, p.delay_right_ms));
                }
                if parts.is_empty() { "no change".into() } else { parts.join(", ") }
            }
            EffectKind::BassEnhancer(b) => format!("below {:.0} Hz, {:.0} %", b.freq_hz, b.amount_pct),
            EffectKind::Exciter(e) => format!("above {:.1} kHz, {:.0} %", e.freq_hz / 1000.0, e.amount_pct),
            EffectKind::Delay(d) => format!("{:.0} ms, {:.0} % feedback{}", d.time_ms, d.feedback_pct, if d.ping_pong { ", ping-pong" } else { "" }),
            EffectKind::Reverb(r) => format!("room {:.0} %", r.size_pct),
            EffectKind::PitchShift(p) => format!("{:+.1} semitones", p.semitones),
            EffectKind::Plugin(p) if p.vendor.is_empty() => "VST3 plugin".into(),
            EffectKind::Plugin(p) => format!("VST3, {}", p.vendor),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_round_trip_and_clamp() {
        for t in EffectType::ALL {
            let mut k = t.default_kind();
            for (info, v) in k.params() {
                assert!(v >= info.min && v <= info.max, "{t:?} {} default {v} in range", info.key);
                k.set_param(&info.key, info.max + 1000.0).unwrap();
                let now = k.params().into_iter().find(|(i, _)| i.key == info.key).unwrap().1;
                assert_eq!(now, info.max, "{t:?} {} clamps to max", info.key);
            }
            assert!(k.set_param("nope", 1.0).is_err());
        }
        let mut eq = EffectType::Eq.default_kind();
        eq.set_param("b2.kind", 4.0).unwrap();
        eq.set_param("b2.freq", 80.0).unwrap();
        let EffectKind::Eq { bands } = &eq else { unreachable!() };
        assert_eq!((bands[1].kind, bands[1].freq), (FilterKind::HighPass, 80.0));
    }

    #[test]
    fn wire_format() {
        let e = Effect::new(7, EffectType::Compressor.default_kind());
        let s = serde_json::to_string(&e).unwrap();
        assert!(s.starts_with(r#"{"id":7,"enabled":true,"type":"compressor","threshold_db":-18.0"#), "{s}");
        let back: Effect = serde_json::from_str(r#"{"id":3,"type":"gate"}"#).unwrap();
        assert!(back.enabled && back.mix == 1.0, "defaults: on, fully wet");
        assert_eq!(back.kind, EffectKind::Gate(NoiseGateParams::default()));
    }

    #[test]
    fn every_type_round_trips_and_has_a_summary() {
        for t in EffectType::ALL {
            let e = Effect { mix: t.default_mix(), ..Effect::new(1, t.default_kind()) };
            let s = serde_json::to_string(&e).unwrap();
            let back: Effect = serde_json::from_str(&s).unwrap();
            assert_eq!(back, e, "{t:?}: {s}");
            assert_eq!(e.kind.effect_type(), t);
            assert!(!e.kind.summary().is_empty());
            assert!(!e.kind.params().is_empty(), "{t:?} has parameters");
            // Every key is unique.
            let keys: std::collections::HashSet<String> = e.kind.params().into_iter().map(|(i, _)| i.key).collect();
            assert_eq!(keys.len(), e.kind.params().len(), "{t:?}");
        }
        assert_eq!(EffectType::Reverb.default_mix(), 0.25);
        assert_eq!(EffectType::Delay.default_mix(), 0.3);
        // Latency reported for the effects that add delay.
        assert_eq!(EffectType::Limiter.default_kind().latency_frames(48_000), 72);
        assert_eq!(EffectType::PitchShift.default_kind().latency_frames(48_000), 1200);
        assert_eq!(EffectType::Reverb.default_kind().latency_frames(48_000), 0);
        // Graphic EQ keys g1..g10; choice parameters set by index.
        let mut g = EffectType::GraphicEq.default_kind();
        g.set_param("g6", 30.0).unwrap();
        assert!(matches!(g, EffectKind::GraphicEq(p) if p.gains_db[5] == 12.0), "clamped to +12");
        assert!(g.set_param("g11", 1.0).is_err());
        let mut f = EffectType::Filter.default_kind();
        f.set_param("mode", 3.0).unwrap();
        assert!(f.summary().starts_with("Notch"));
    }
}
