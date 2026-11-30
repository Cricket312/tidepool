//! Effect chains, audio side.
//!
//! A `Chain` is built on the control side (it allocates) and handed to the
//! audio thread whole. When a chain's structure changes (an effect added,
//! removed or moved), the new chain carries no DSP for the effects that
//! already exist: the audio thread moves them over from the old chain by
//! id (`adopt`), so their state (envelopes, filter memory) carries on, and
//! the old chain goes back to the control side to be freed. Parameter
//! changes are small messages (`FxParams`), applied in place.
//!
//! Disabled effects cost nothing: they are skipped, after a short fade out.

use tidepool_dsp::color::{BassEnhancer, BassParams, Exciter, ExciterParams};
use tidepool_dsp::denoise::{DenoiseParams, Denoiser};
use tidepool_dsp::duck::{Ducker, DuckerParams};
use tidepool_dsp::dynamics2::{DeEsser, DeEsserParams, Expander, ExpanderParams, LimiterParams, LookaheadLimiter, MultibandCompressor, MultibandParams};
use tidepool_dsp::level::{Agc, AgcParams, LoudnessNormalizer, LoudnessParams};
use tidepool_dsp::time_fx::{DelayParams, Echo, PitchParams, PitchShifter, Reverb, ReverbParams};
use tidepool_dsp::tone::{FilterFx, FilterParams, GraphicEq, GraphicEqParams, PhaseAdjust, PhaseParams, StereoWidth, WidthParams};
use tidepool_dsp::{Compressor, CompressorParams, EqBand, GainSmoother, NoiseGate, NoiseGateParams, ParametricEq, MAX_EQ_BANDS};
use tidepool_proto::effects::{Effect, EffectKind, MAX_EFFECTS};

use crate::keys::{KeyBank, KeyMap};
use crate::rt::Owner;
use crate::MAX_BLOCK;

/// Fade time when an effect is switched on or off, or its mix changes.
const FADE_MS: f32 = 10.0;

/// An effect's parameters as plain data, for real-time messages.
#[derive(Clone, Copy, Debug)]
pub enum FxParams {
    Eq { bands: [EqBand; MAX_EQ_BANDS], len: u8 },
    GraphicEq(GraphicEqParams),
    Filter(FilterParams),
    Gate(NoiseGateParams),
    Denoise(DenoiseParams),
    Expander(ExpanderParams),
    Comp(CompressorParams),
    Ducker(DuckerParams),
    Multiband(MultibandParams),
    Limiter(LimiterParams),
    DeEsser(DeEsserParams),
    Agc(AgcParams),
    Loudness(LoudnessParams),
    Width(WidthParams),
    Phase(PhaseParams),
    Bass(BassParams),
    Exciter(ExciterParams),
    Delay(DelayParams),
    Reverb(ReverbParams),
    Pitch(PitchParams),
}

impl FxParams {
    pub fn from_kind(k: &EffectKind) -> Self {
        match k {
            EffectKind::Eq { bands } => {
                let mut b = [EqBand::default(); MAX_EQ_BANDS];
                let len = bands.len().min(MAX_EQ_BANDS);
                b[..len].copy_from_slice(&bands[..len]);
                FxParams::Eq { bands: b, len: len as u8 }
            }
            EffectKind::GraphicEq(p) => FxParams::GraphicEq(*p),
            EffectKind::Filter(p) => FxParams::Filter(*p),
            EffectKind::Gate(p) => FxParams::Gate(*p),
            EffectKind::Denoise(p) => FxParams::Denoise(*p),
            EffectKind::Expander(p) => FxParams::Expander(*p),
            EffectKind::Compressor(p) => FxParams::Comp(*p),
            EffectKind::Ducker(p) => FxParams::Ducker(*p),
            EffectKind::Multiband(p) => FxParams::Multiband(*p),
            EffectKind::Limiter(p) => FxParams::Limiter(*p),
            EffectKind::DeEsser(p) => FxParams::DeEsser(*p),
            EffectKind::Agc(p) => FxParams::Agc(*p),
            EffectKind::Loudness(p) => FxParams::Loudness(*p),
            EffectKind::Width(p) => FxParams::Width(*p),
            EffectKind::Phase(p) => FxParams::Phase(*p),
            EffectKind::BassEnhancer(p) => FxParams::Bass(*p),
            EffectKind::Exciter(p) => FxParams::Exciter(*p),
            EffectKind::Delay(p) => FxParams::Delay(*p),
            EffectKind::Reverb(p) => FxParams::Reverb(*p),
            EffectKind::PitchShift(p) => FxParams::Pitch(*p),
        }
    }
}

/// One effect's processor.
pub enum FxDsp {
    Eq(ParametricEq),
    GraphicEq(GraphicEq),
    Filter(FilterFx),
    Gate(NoiseGate),
    Denoise(Box<Denoiser>),
    Expander(Expander),
    Comp(Compressor),
    Ducker(Ducker),
    Multiband(Box<MultibandCompressor>),
    Limiter(LookaheadLimiter),
    DeEsser(DeEsser),
    Agc(Agc),
    Loudness(LoudnessNormalizer),
    Width(StereoWidth),
    Phase(PhaseAdjust),
    Bass(BassEnhancer),
    Exciter(Exciter),
    Delay(Echo),
    Reverb(Box<Reverb>),
    Pitch(PitchShifter),
}

impl FxDsp {
    pub fn new(k: &EffectKind, sample_rate: u32) -> Self {
        let sr = sample_rate;
        let mut d = match FxParams::from_kind(k) {
            FxParams::Eq { .. } => FxDsp::Eq(ParametricEq::new(sr)),
            FxParams::GraphicEq(p) => FxDsp::GraphicEq(GraphicEq::new(sr, p)),
            FxParams::Filter(p) => FxDsp::Filter(FilterFx::new(sr, p)),
            FxParams::Gate(p) => FxDsp::Gate(NoiseGate::new(sr, p)),
            FxParams::Denoise(p) => FxDsp::Denoise(Box::new(Denoiser::new(sr, p))),
            FxParams::Expander(p) => FxDsp::Expander(Expander::new(sr, p)),
            FxParams::Comp(p) => FxDsp::Comp(Compressor::new(sr, p)),
            FxParams::Ducker(p) => FxDsp::Ducker(Ducker::new(sr, p)),
            FxParams::Multiband(p) => FxDsp::Multiband(Box::new(MultibandCompressor::new(sr, p))),
            FxParams::Limiter(p) => FxDsp::Limiter(LookaheadLimiter::new(sr, p)),
            FxParams::DeEsser(p) => FxDsp::DeEsser(DeEsser::new(sr, p)),
            FxParams::Agc(p) => FxDsp::Agc(Agc::new(sr, p)),
            FxParams::Loudness(p) => FxDsp::Loudness(LoudnessNormalizer::new(sr, p)),
            FxParams::Width(p) => FxDsp::Width(StereoWidth::new(sr, p)),
            FxParams::Phase(p) => FxDsp::Phase(PhaseAdjust::new(sr, p)),
            FxParams::Bass(p) => FxDsp::Bass(BassEnhancer::new(sr, p)),
            FxParams::Exciter(p) => FxDsp::Exciter(Exciter::new(sr, p)),
            FxParams::Delay(p) => FxDsp::Delay(Echo::new(sr, p)),
            FxParams::Reverb(p) => FxDsp::Reverb(Box::new(Reverb::new(sr, p))),
            FxParams::Pitch(p) => FxDsp::Pitch(PitchShifter::new(sr, p)),
        };
        d.set(&FxParams::from_kind(k));
        d
    }

    /// New parameters (ignored if they are for another type).
    pub fn set(&mut self, p: &FxParams) {
        match (self, p) {
            (FxDsp::Eq(eq), FxParams::Eq { bands, len }) => {
                // Bands past the given count are switched off.
                let mut all = *bands;
                for b in all.iter_mut().skip(*len as usize) {
                    b.enabled = false;
                }
                eq.set_bands(&all);
            }
            (FxDsp::GraphicEq(x), FxParams::GraphicEq(p)) => x.set_params(*p),
            (FxDsp::Filter(x), FxParams::Filter(p)) => x.set_params(*p),
            (FxDsp::Gate(x), FxParams::Gate(p)) => x.set_params(*p),
            (FxDsp::Denoise(x), FxParams::Denoise(p)) => x.set_params(*p),
            (FxDsp::Expander(x), FxParams::Expander(p)) => x.set_params(*p),
            (FxDsp::Comp(x), FxParams::Comp(p)) => x.set_params(*p),
            (FxDsp::Ducker(x), FxParams::Ducker(p)) => x.set_params(*p),
            (FxDsp::Multiband(x), FxParams::Multiband(p)) => x.set_params(*p),
            (FxDsp::Limiter(x), FxParams::Limiter(p)) => x.set_params(*p),
            (FxDsp::DeEsser(x), FxParams::DeEsser(p)) => x.set_params(*p),
            (FxDsp::Agc(x), FxParams::Agc(p)) => x.set_params(*p),
            (FxDsp::Loudness(x), FxParams::Loudness(p)) => x.set_params(*p),
            (FxDsp::Width(x), FxParams::Width(p)) => x.set_params(*p),
            (FxDsp::Phase(x), FxParams::Phase(p)) => x.set_params(*p),
            (FxDsp::Bass(x), FxParams::Bass(p)) => x.set_params(*p),
            (FxDsp::Exciter(x), FxParams::Exciter(p)) => x.set_params(*p),
            (FxDsp::Delay(x), FxParams::Delay(p)) => x.set_params(*p),
            (FxDsp::Reverb(x), FxParams::Reverb(p)) => x.set_params(*p),
            (FxDsp::Pitch(x), FxParams::Pitch(p)) => x.set_params(*p),
            _ => {}
        }
    }

    /// `key`: the sidechain key's frames (same length as `buf`), for
    /// effects that take one and have one set.
    fn process(&mut self, buf: &mut [f32], key: Option<&[f32]>) {
        match self {
            FxDsp::Eq(eq) => {
                if !eq.is_transparent() {
                    eq.process_stereo(buf)
                }
            }
            FxDsp::GraphicEq(x) => x.process_stereo(buf),
            FxDsp::Filter(x) => x.process_stereo(buf),
            FxDsp::Gate(x) => x.process_stereo(buf),
            FxDsp::Denoise(x) => x.process_stereo(buf),
            FxDsp::Expander(x) => x.process_stereo(buf),
            FxDsp::Comp(x) => match key {
                Some(k) => x.process_stereo_keyed(buf, k),
                None => x.process_stereo(buf),
            },
            FxDsp::Ducker(x) => x.process_stereo_keyed(buf, key),
            FxDsp::Multiband(x) => x.process_stereo(buf),
            FxDsp::Limiter(x) => x.process_stereo(buf),
            FxDsp::DeEsser(x) => x.process_stereo(buf),
            FxDsp::Agc(x) => x.process_stereo(buf),
            FxDsp::Loudness(x) => x.process_stereo(buf),
            FxDsp::Width(x) => x.process_stereo(buf),
            FxDsp::Phase(x) => x.process_stereo(buf),
            FxDsp::Bass(x) => x.process_stereo(buf),
            FxDsp::Exciter(x) => x.process_stereo(buf),
            FxDsp::Delay(x) => x.process_stereo(buf),
            FxDsp::Reverb(x) => x.process_stereo(buf),
            FxDsp::Pitch(x) => x.process_stereo(buf),
        }
    }

    fn reset(&mut self) {
        match self {
            FxDsp::Eq(x) => x.reset(),
            FxDsp::GraphicEq(x) => x.reset(),
            FxDsp::Filter(x) => x.reset(),
            FxDsp::Gate(x) => x.reset(),
            FxDsp::Denoise(x) => x.reset(),
            FxDsp::Expander(x) => x.reset(),
            FxDsp::Comp(x) => x.reset(),
            FxDsp::Ducker(x) => x.reset(),
            FxDsp::Multiband(x) => x.reset(),
            FxDsp::Limiter(x) => x.reset(),
            FxDsp::DeEsser(x) => x.reset(),
            FxDsp::Agc(x) => x.reset(),
            FxDsp::Loudness(x) => x.reset(),
            FxDsp::Phase(x) => x.reset(),
            FxDsp::Bass(x) => x.reset(),
            FxDsp::Exciter(x) => x.reset(),
            FxDsp::Delay(x) => x.reset(),
            FxDsp::Reverb(x) => x.reset(),
            FxDsp::Pitch(x) => x.reset(),
            FxDsp::Width(_) => {}
        }
    }

    /// Gain reduction for the strip's meter (dB, at most 0), from effects
    /// that turn the level down dynamically.
    fn take_reduction_db(&mut self) -> f32 {
        match self {
            FxDsp::Comp(c) => c.take_max_reduction(),
            FxDsp::Ducker(d) => d.take_reduction_db(),
            FxDsp::Multiband(m) => m.take_reduction_db(),
            FxDsp::Limiter(l) => l.take_reduction_db(),
            FxDsp::DeEsser(d) => d.take_reduction_db(),
            _ => 0.0,
        }
    }
}

pub struct FxSlot {
    pub id: u32,
    pub enabled: bool,
    mix: f32,
    /// Latest parameters (applied when a rebuilt chain adopts this effect).
    params: FxParams,
    /// Wet share, faded: 0 when off.
    wet: GainSmoother,
    /// Inline: a chain's effects sit together in memory.
    pub dsp: Option<FxDsp>,
    /// Sidechain key slot (effects that take one).
    key: Option<Owner>,
    /// The key's frames for this block; allocated only for effect types
    /// that take a key.
    key_buf: Vec<f32>,
}

impl FxSlot {
    fn apply(&mut self, enabled: bool, mix: f32, p: &FxParams) {
        if enabled && !self.active() {
            // Switched on from silence: start from a clean state.
            if let Some(d) = self.dsp.as_mut() {
                d.reset();
            }
        }
        self.enabled = enabled;
        self.mix = mix;
        self.params = *p;
        self.wet.set_target(if enabled { mix } else { 0.0 });
        if let Some(d) = self.dsp.as_mut() {
            d.set(p);
        }
    }

    /// Processing (or fading out).
    fn active(&self) -> bool {
        self.enabled || !(self.wet.is_settled() && self.wet.current() == 0.0)
    }
}

/// What the chain did this block, for the meters.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChainReport {
    /// Largest compressor gain reduction (dB, <= 0).
    pub reduction_db: f32,
    /// An enabled gate is open.
    pub gate_open: bool,
}

pub struct Chain {
    pub slots: Vec<FxSlot>,
    pub bypass: bool,
    dry: Vec<f32>,
}

impl Chain {
    /// A chain for `effects`. Effects whose id is in `keep` get no DSP: the
    /// audio thread takes theirs from the chain this one replaces.
    pub fn new(effects: &[Effect], bypass: bool, sample_rate: u32, keep: &[u32]) -> Self {
        Self::new_keyed(effects, bypass, sample_rate, keep, &KeyMap::default())
    }

    /// Like [`Chain::new`], with sidechain keys resolved to mixer slots.
    pub fn new_keyed(effects: &[Effect], bypass: bool, sample_rate: u32, keep: &[u32], keys: &KeyMap) -> Self {
        let mut slots = Vec::with_capacity(MAX_EFFECTS);
        for e in effects.iter().take(MAX_EFFECTS) {
            let on = if e.enabled { e.mix } else { 0.0 };
            let takes_key = e.kind.effect_type().takes_key();
            slots.push(FxSlot {
                id: e.id,
                enabled: e.enabled,
                mix: e.mix,
                params: FxParams::from_kind(&e.kind),
                wet: GainSmoother::new(on, sample_rate, FADE_MS),
                dsp: if keep.contains(&e.id) { None } else { Some(FxDsp::new(&e.kind, sample_rate)) },
                key: if takes_key { e.key.and_then(|k| keys.owner(k)) } else { None },
                key_buf: if takes_key { vec![0.0; MAX_BLOCK * 2] } else { Vec::new() },
            });
        }
        Chain { slots, bypass, dry: vec![0.0; MAX_BLOCK * 2] }
    }

    /// Key slots used by this chain's effects.
    pub fn keys(&self) -> impl Iterator<Item = Owner> + '_ {
        self.slots.iter().filter_map(|s| s.key)
    }

    /// Ids in order.
    pub fn ids(&self) -> Vec<u32> {
        self.slots.iter().map(|s| s.id).collect()
    }

    /// Audio thread: take the DSP of kept effects from `old` (moves only, no
    /// allocation) with their fade state, then apply this chain's settings
    /// to them (parameter messages sent meanwhile may have missed them).
    pub fn adopt(&mut self, old: &mut Chain) {
        for s in self.slots.iter_mut().filter(|s| s.dsp.is_none()) {
            if let Some(o) = old.slots.iter_mut().find(|o| o.id == s.id) {
                let was_active = o.active();
                s.dsp = o.dsp.take();
                s.wet = o.wet.clone();
                let (enabled, mix, params) = (s.enabled, s.mix, s.params);
                s.enabled = was_active;
                s.apply(enabled, mix, &params);
            }
        }
    }

    /// New parameters for the effect at `index`, if it is still `id`.
    pub fn set(&mut self, index: usize, id: u32, enabled: bool, mix: f32, p: &FxParams, key: Option<Owner>) {
        if let Some(s) = self.slots.get_mut(index).filter(|s| s.id == id) {
            s.apply(enabled, mix, p);
            s.key = if s.key_buf.is_empty() { None } else { key };
        }
    }

    /// Run the chain over `buf` (interleaved stereo), with no sidechain keys.
    pub fn process(&mut self, buf: &mut [f32]) -> ChainReport {
        self.process_keyed(buf, &KeyBank::EMPTY)
    }

    /// Run the chain over `buf`; keyed effects read their key from `keys`.
    pub fn process_keyed(&mut self, buf: &mut [f32], keys: &KeyBank) -> ChainReport {
        let mut report = ChainReport::default();
        if self.bypass {
            return report;
        }
        let dry = &mut self.dry[..buf.len()];
        for s in self.slots.iter_mut() {
            if !s.active() {
                continue;
            }
            let Some(d) = s.dsp.as_mut() else { continue };
            let key: Option<&[f32]> = match s.key {
                Some(o) if s.key_buf.len() >= buf.len() => {
                    let k = &mut s.key_buf[..buf.len()];
                    keys.read(o, k);
                    Some(k)
                }
                _ => None,
            };
            if s.wet.is_settled() && s.wet.current() == 1.0 {
                d.process(buf, key);
            } else {
                // Partly wet, or fading: blend with the unprocessed signal.
                dry.copy_from_slice(buf);
                d.process(buf, key);
                for (w, x) in buf.chunks_exact_mut(2).zip(dry.chunks_exact(2)) {
                    let g = s.wet.next();
                    w[0] = x[0] + (w[0] - x[0]) * g;
                    w[1] = x[1] + (w[1] - x[1]) * g;
                }
            }
            if let FxDsp::Gate(g) = d {
                report.gate_open |= s.enabled && g.is_open();
            }
            report.reduction_db = report.reduction_db.min(d.take_reduction_db());
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tidepool_proto::effects::EffectType;

    fn fx(id: u32, t: EffectType, enabled: bool) -> Effect {
        Effect { enabled, ..Effect::new(id, t.default_kind()) }
    }

    fn eq_gain(id: u32, db: f32) -> Effect {
        let mut e = fx(id, EffectType::Eq, true);
        // A flat +db high shelf from 10 Hz: a plain gain for test signals.
        e.kind.set_param("b1.on", 1.0).unwrap();
        e.kind.set_param("b1.kind", 2.0).unwrap();
        e.kind.set_param("b1.freq", 10.0).unwrap();
        e.kind.set_param("b1.gain", db).unwrap();
        for b in 2..=5 {
            e.kind.set_param(&format!("b{b}.on"), 0.0).unwrap();
        }
        e
    }

    fn run(c: &mut Chain, level: f32, blocks: usize) -> f32 {
        let mut peak = 0.0f32;
        for k in 0..blocks {
            let mut buf: Vec<f32> = (0..960).map(|i| ((i / 2) as f32 * 0.0654).sin() * level).collect();
            c.process(&mut buf);
            if k == blocks - 1 {
                peak = buf.iter().fold(0.0, |m, x| m.max(x.abs()));
            }
        }
        peak
    }

    #[test]
    fn order_bypass_and_disabled_effects() {
        // +6 dB EQ then a hard compressor at -20 dB: the order matters.
        let mut comp = fx(2, EffectType::Compressor, true);
        comp.kind.set_param("threshold", -20.0).unwrap();
        comp.kind.set_param("ratio", 20.0).unwrap();
        comp.kind.set_param("knee", 0.0).unwrap();
        let mut c = Chain::new(&[eq_gain(1, 6.0), comp.clone()], false, 48_000, &[]);
        let eq_first = run(&mut c, 0.05, 200); // -26 dB in, +6 -> -20: at threshold
        let mut c = Chain::new(&[comp.clone(), eq_gain(1, 6.0)], false, 48_000, &[]);
        let comp_first = run(&mut c, 0.05, 200); // -26 dB: below threshold, then +6
        assert!((eq_first - 0.1).abs() < 0.01 && (comp_first - 0.1).abs() < 0.01, "{eq_first} {comp_first}");
        let mut c = Chain::new(&[comp.clone(), eq_gain(1, 6.0)], false, 48_000, &[]);
        let loud_comp_first = run(&mut c, 0.5, 200); // -6 dB in: compressed to ~-19, then +6
        let mut c = Chain::new(&[eq_gain(1, 6.0), comp.clone()], false, 48_000, &[]);
        let loud_eq_first = run(&mut c, 0.5, 200); // +6 -> 0 dB, compressed to ~-19
        assert!(loud_comp_first > loud_eq_first * 1.5, "order changes the result: {loud_comp_first} vs {loud_eq_first}");
        // Bypass: untouched.
        let mut c = Chain::new(&[eq_gain(1, 6.0)], true, 48_000, &[]);
        assert!((run(&mut c, 0.25, 10) - 0.25).abs() < 1e-3);
        // Disabled: untouched, and no processing at all.
        let mut c = Chain::new(&[Effect { enabled: false, ..eq_gain(1, 6.0) }], false, 48_000, &[]);
        assert!((run(&mut c, 0.25, 10) - 0.25).abs() < 1e-3);
        assert!(!c.slots[0].active());
    }

    #[test]
    fn wet_dry_and_fades() {
        // A +6 dB EQ at 50 % wet: halfway between 1x and 2x.
        let mut e = eq_gain(1, 6.0206);
        e.mix = 0.5;
        let mut c = Chain::new(&[e.clone()], false, 48_000, &[]);
        assert!((run(&mut c, 0.2, 50) - 0.3).abs() < 0.005);
        // Switching off fades out (no jump), then stops processing.
        let p = FxParams::from_kind(&e.kind);
        c.set(0, 1, false, 0.5, &p, None);
        let mut buf = vec![0.2f32; 960];
        c.process(&mut buf);
        assert!(buf[0] > 0.29 && buf[958] < buf[0], "fades from the wet level: {} -> {}", buf[0], buf[958]);
        run(&mut c, 0.2, 10);
        assert!(!c.slots[0].active());
        // A message for an id that moved is ignored.
        c.set(0, 99, true, 1.0, &p, None);
        assert!(!c.slots[0].enabled);
    }

    #[test]
    fn rebuilt_chain_keeps_effect_state() {
        let mut comp = fx(2, EffectType::Compressor, true);
        comp.kind.set_param("threshold", -30.0).unwrap();
        comp.kind.set_param("release", 2000.0).unwrap();
        let mut old = Chain::new(&[comp.clone()], false, 48_000, &[]);
        run(&mut old, 0.8, 50); // the compressor is now reducing hard
        // Add an EQ in front; keep the compressor.
        let mut new = Chain::new(&[eq_gain(1, 0.0), comp.clone()], false, 48_000, &[2]);
        assert!(new.slots[1].dsp.is_none());
        new.adopt(&mut old);
        assert!(new.slots[1].dsp.is_some() && old.slots[0].dsp.is_none(), "moved, not copied");
        // Quiet input right after: still reduced (slow release), unlike a fresh compressor.
        let kept = run(&mut new, 0.05, 1);
        let mut fresh = Chain::new(&[comp], false, 48_000, &[]);
        let fresh_out = run(&mut fresh, 0.05, 1);
        assert!(kept < fresh_out * 0.8, "state carried over: {kept} vs fresh {fresh_out}");
    }

    /// Chain overhead against calling the same processors directly
    /// (`cargo test --release -p tidepool-engine chain_overhead -- --nocapture`).
    #[test]
    fn chain_overhead() {
        use tidepool_dsp::{Compressor, NoiseGate, ParametricEq};
        let effects = [fx(1, EffectType::Gate, true), fx(2, EffectType::Eq, true), fx(3, EffectType::Compressor, true)];
        let mut chains: Vec<Chain> = (0..128).map(|_| Chain::new(&effects, false, 48_000, &[])).collect();
        let mut direct: Vec<(NoiseGate, ParametricEq, Compressor)> = (0..128)
            .map(|_| {
                let mut eq = ParametricEq::new(48_000);
                if let EffectKind::Eq { bands } = &effects[1].kind {
                    eq.set_bands(bands);
                }
                (NoiseGate::new(48_000, Default::default()), eq, Compressor::new(48_000, Default::default()))
            })
            .collect();
        let src: Vec<f32> = (0..960).map(|i| ((i / 2) as f32 * 0.05).sin() * 0.3).collect();
        let mut buf = src.clone();
        let time = |f: &mut dyn FnMut()| {
            let t = std::time::Instant::now();
            for _ in 0..200 {
                f();
            }
            t.elapsed().as_secs_f64() * 1e3
        };
        let mut run_chain = || {
            for c in chains.iter_mut() {
                buf.copy_from_slice(&src);
                c.process(&mut buf);
            }
        };
        let chain_ms = (time(&mut run_chain), time(&mut run_chain)).1;
        let mut buf2 = src.clone();
        let mut run_direct = || {
            for (g, eq, c) in direct.iter_mut() {
                buf2.copy_from_slice(&src);
                g.process_stereo(&mut buf2);
                if !eq.is_transparent() {
                    eq.process_stereo(&mut buf2);
                }
                c.process_stereo(&mut buf2);
            }
        };
        let direct_ms = (time(&mut run_direct), time(&mut run_direct)).1;
        eprintln!("128 x (gate, EQ, compressor), 2 s of audio: chain {chain_ms:.1} ms, direct {direct_ms:.1} ms");
    }

    /// Every effect type, at three sample rates, with default, minimum and
    /// maximum parameters: output stays finite and bounded. Prints each
    /// type's cost at defaults
    /// (`cargo test --release -p tidepool-engine every_effect -- --nocapture`).
    #[test]
    fn every_effect_type_is_stable_and_cheap() {
        // Noise plus a loud sine burst and silence: exercises dynamics.
        let mut seed = 0x1234_5678u32;
        let mut src = Vec::with_capacity(96_000 * 2);
        for i in 0..96_000usize {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0;
            let v = match i / 24_000 {
                0 => noise * 0.3,
                1 => (i as f32 * 0.05).sin() * 1.5,
                2 => 0.0,
                _ => noise * 0.05,
            };
            src.push(v);
            src.push(-v * 0.7);
        }
        for t in EffectType::ALL {
            let base = t.default_kind();
            let mut lo = base.clone();
            let mut hi = base.clone();
            for (info, _) in base.params() {
                lo.set_param(&info.key, info.min).unwrap();
                hi.set_param(&info.key, info.max).unwrap();
            }
            for sr in [44_100, 48_000, 96_000] {
                for kind in [&base, &lo, &hi] {
                    let mut c = Chain::new(&[Effect::new(1, kind.clone())], false, sr, &[]);
                    let mut peak = 0.0f32;
                    for block in src.chunks(960) {
                        let mut b = block.to_vec();
                        c.process(&mut b);
                        assert!(b.iter().all(|x| x.is_finite()), "{t:?} at {sr} Hz: not finite");
                        peak = b.iter().fold(peak, |m, x| m.max(x.abs()));
                    }
                    assert!(peak < 64.0, "{t:?} at {sr} Hz: runaway output {peak}");
                }
            }
            // Cost at defaults, 48 kHz: 2 s of audio.
            let mut c = Chain::new(&[Effect::new(1, base.clone())], false, 48_000, &[]);
            let mut b = vec![0.0f32; 960];
            let start = std::time::Instant::now();
            for block in src.chunks(960) {
                b.copy_from_slice(block);
                c.process(&mut b);
            }
            let pct = start.elapsed().as_secs_f64() / 2.0 * 100.0;
            eprintln!("{:<22} {:6.3} % of one core", t.label(), pct);
        }
    }

    /// Keyed effects read their key from the bank: a ducker and a sidechain
    /// compressor turn a quiet signal down only while the key is loud, and
    /// what that costs (`-- --nocapture` prints it).
    #[test]
    fn keyed_effects_follow_their_key() {
        use crate::keys::KeyBank;
        use tidepool_proto::model::Target;
        let map_ids = [10u32, 11];
        let map = KeyMap { strips: &map_ids, buses: &[] };
        for t in [EffectType::Ducker, EffectType::Compressor] {
            let e = Effect { key: Some(Target::Strip(11)), ..Effect::new(1, t.default_kind()) };
            let mut c = Chain::new_keyed(std::slice::from_ref(&e), false, 48_000, &[], &map);
            assert_eq!(c.keys().collect::<Vec<_>>(), vec![Owner::Strip(1)]);
            let mut bank = KeyBank::new(2, 0, [Owner::Strip(1)]);
            let level = |c: &mut Chain, bank: &mut KeyBank, key: f32| {
                let mut out = 0.0;
                for _ in 0..100 {
                    bank.tap_mut(Owner::Strip(1)).unwrap().write(&vec![key; 960]);
                    let mut b = vec![0.05f32; 960];
                    c.process_keyed(&mut b, bank);
                    out = b[958];
                }
                out
            };
            let quiet_key = level(&mut c, &mut bank, 0.0);
            assert!((quiet_key - 0.05).abs() < 1e-4, "{t:?}: silent key, untouched: {quiet_key}");
            let loud_key = level(&mut c, &mut bank, 0.5);
            assert!(loud_key < 0.05 * 0.5, "{t:?}: loud key turns it down: {loud_key}");
            // Without a key the compressor follows its own (quiet) input.
            let mut plain = Chain::new(&[Effect::new(1, t.default_kind())], false, 48_000, &[]);
            assert!((level(&mut plain, &mut bank, 0.5) - 0.05).abs() < 1e-4, "{t:?}: no key, the bank is ignored");
            // Cost with a key: 2 s at 48 kHz.
            let start = std::time::Instant::now();
            let mut b = vec![0.05f32; 960];
            let key = vec![0.3f32; 960];
            for _ in 0..200 {
                bank.tap_mut(Owner::Strip(1)).unwrap().write(&key);
                c.process_keyed(&mut b, &bank);
            }
            eprintln!("{:<22} keyed {:6.3} % of one core", t.label(), start.elapsed().as_secs_f64() / 2.0 * 100.0);
        }
    }
}
