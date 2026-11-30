//! Tone and utility effects: filter, 10-band graphic EQ, stereo width and
//! phase adjustment. Allocation only in `new`.

use crate::biquad::{Biquad, BiquadCoeffs, FilterKind};
use crate::smooth::GainSmoother;

// ---------------- Filter ----------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum FilterMode {
    #[default]
    HighPass,
    LowPass,
    BandPass,
    Notch,
}

impl FilterMode {
    pub const ALL: [FilterMode; 4] = [FilterMode::HighPass, FilterMode::LowPass, FilterMode::BandPass, FilterMode::Notch];
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct FilterParams {
    pub mode: FilterMode,
    pub freq_hz: f32,
    pub q: f32,
    /// 24 dB/octave (two stages; high/low-pass are then Butterworth and
    /// ignore `q`) instead of 12.
    pub steep: bool,
}

impl Default for FilterParams {
    fn default() -> Self {
        Self { mode: FilterMode::HighPass, freq_hz: 80.0, q: 0.707, steep: false }
    }
}

#[derive(Debug, Clone)]
pub struct FilterFx {
    sr: f64,
    stages: [Biquad; 2],
    n: usize,
}

impl FilterFx {
    pub fn new(sample_rate: u32, p: FilterParams) -> Self {
        let mut f = Self { sr: sample_rate as f64, stages: [Biquad::default(), Biquad::default()], n: 1 };
        f.set_params(p);
        f
    }

    /// Coefficients of each stage (for response plots and tests).
    pub fn stage_coeffs(sample_rate: f64, p: FilterParams) -> Vec<BiquadCoeffs> {
        let kind = match p.mode {
            FilterMode::HighPass => FilterKind::HighPass,
            FilterMode::LowPass => FilterKind::LowPass,
            FilterMode::BandPass => FilterKind::BandPass,
            FilterMode::Notch => FilterKind::Notch,
        };
        let f = (p.freq_hz as f64).clamp(10.0, sample_rate * 0.45);
        let q = (p.q as f64).clamp(0.1, 20.0);
        match (p.steep, p.mode) {
            // 4th-order Butterworth: Q 0.5412 and 1.3066.
            (true, FilterMode::HighPass | FilterMode::LowPass) => {
                vec![BiquadCoeffs::new(kind, sample_rate, f, 0.541_196_1, 0.0), BiquadCoeffs::new(kind, sample_rate, f, 1.306_563, 0.0)]
            }
            (true, _) => vec![BiquadCoeffs::new(kind, sample_rate, f, q, 0.0); 2],
            (false, _) => vec![BiquadCoeffs::new(kind, sample_rate, f, q, 0.0)],
        }
    }

    pub fn set_params(&mut self, p: FilterParams) {
        let c = Self::stage_coeffs(self.sr, p);
        self.n = c.len();
        for (s, c) in self.stages.iter_mut().zip(c) {
            s.set_coeffs(c);
        }
    }

    pub fn process_stereo(&mut self, buf: &mut [f32]) {
        for s in &mut self.stages[..self.n] {
            s.process_stereo(buf);
        }
    }

    pub fn reset(&mut self) {
        for s in &mut self.stages {
            s.reset();
        }
    }
}

// ---------------- Graphic EQ ----------------

/// ISO octave band centres.
pub const GRAPHIC_BANDS: [f32; 10] = [31.5, 63.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];

#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct GraphicEqParams {
    pub gains_db: [f32; 10],
}

#[derive(Debug, Clone)]
pub struct GraphicEq {
    sr: f64,
    bands: [Biquad; 10],
    active: [bool; 10],
}

impl GraphicEq {
    /// One-octave peaking bands.
    const Q: f64 = 1.41;

    pub fn new(sample_rate: u32, p: GraphicEqParams) -> Self {
        let mut g = Self { sr: sample_rate as f64, bands: Default::default(), active: [false; 10] };
        g.set_params(p);
        g
    }

    pub fn set_params(&mut self, p: GraphicEqParams) {
        for i in 0..10 {
            let f = GRAPHIC_BANDS[i] as f64;
            let gain = p.gains_db[i].clamp(-12.0, 12.0) as f64;
            self.active[i] = gain.abs() >= 0.05 && f < self.sr * 0.45;
            if self.active[i] {
                self.bands[i].set_coeffs(BiquadCoeffs::new(FilterKind::Peak, self.sr, f, Self::Q, gain));
            }
        }
    }

    pub fn process_stereo(&mut self, buf: &mut [f32]) {
        for (b, on) in self.bands.iter_mut().zip(self.active) {
            if on {
                b.process_stereo(buf);
            }
        }
    }

    pub fn reset(&mut self) {
        for b in &mut self.bands {
            b.reset();
        }
    }
}

// ---------------- Stereo width ----------------

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct WidthParams {
    /// 0 = mono, 100 = unchanged, 200 = twice as wide.
    pub width_pct: f32,
}

impl Default for WidthParams {
    fn default() -> Self {
        Self { width_pct: 100.0 }
    }
}

#[derive(Debug, Clone)]
pub struct StereoWidth {
    side: GainSmoother,
}

impl StereoWidth {
    pub fn new(sample_rate: u32, p: WidthParams) -> Self {
        Self { side: GainSmoother::new(p.width_pct.clamp(0.0, 200.0) / 100.0, sample_rate, 20.0) }
    }

    pub fn set_params(&mut self, p: WidthParams) {
        self.side.set_target(p.width_pct.clamp(0.0, 200.0) / 100.0);
    }

    /// Mid/side: the side signal scaled by the width.
    pub fn process_stereo(&mut self, buf: &mut [f32]) {
        for f in buf.chunks_exact_mut(2) {
            let w = self.side.next();
            let m = 0.5 * (f[0] + f[1]);
            let s = 0.5 * (f[0] - f[1]) * w;
            f[0] = m + s;
            f[1] = m - s;
        }
    }
}

// ---------------- Phase adjustment ----------------

/// Longest per-channel delay for phase alignment.
pub const MAX_PHASE_DELAY_MS: f32 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct PhaseParams {
    pub invert_left: bool,
    pub invert_right: bool,
    /// Per-channel delay, e.g. to align two microphones (0..=20 ms).
    pub delay_left_ms: f32,
    pub delay_right_ms: f32,
}

#[derive(Debug, Clone)]
pub struct PhaseAdjust {
    sr: f32,
    p: PhaseParams,
    buf: Vec<[f32; 2]>,
    pos: usize,
    d: [usize; 2],
}

impl PhaseAdjust {
    pub fn new(sample_rate: u32, p: PhaseParams) -> Self {
        let cap = (MAX_PHASE_DELAY_MS * 0.001 * sample_rate as f32).ceil() as usize + 1;
        let mut a = Self { sr: sample_rate as f32, p, buf: vec![[0.0; 2]; cap], pos: 0, d: [0; 2] };
        a.set_params(p);
        a
    }

    pub fn set_params(&mut self, p: PhaseParams) {
        let frames = |ms: f32| ((ms.clamp(0.0, MAX_PHASE_DELAY_MS) * 0.001 * self.sr).round() as usize).min(self.buf.len() - 1);
        self.d = [frames(p.delay_left_ms), frames(p.delay_right_ms)];
        self.p = p;
    }

    /// Latency it adds (the shorter of the two delays: the other is an offset).
    pub fn latency_frames(&self) -> usize {
        self.d[0].min(self.d[1])
    }

    pub fn process_stereo(&mut self, buf: &mut [f32]) {
        let sign = [if self.p.invert_left { -1.0 } else { 1.0 }, if self.p.invert_right { -1.0 } else { 1.0 }];
        if self.d == [0, 0] {
            if sign != [1.0, 1.0] {
                for f in buf.chunks_exact_mut(2) {
                    f[0] *= sign[0];
                    f[1] *= sign[1];
                }
            }
            return;
        }
        let n = self.buf.len();
        for f in buf.chunks_exact_mut(2) {
            self.buf[self.pos] = [f[0], f[1]];
            for c in 0..2 {
                f[c] = self.buf[(self.pos + n - self.d[c]) % n][c] * sign[c];
            }
            self.pos = (self.pos + 1) % n;
        }
    }

    pub fn reset(&mut self) {
        self.buf.iter_mut().for_each(|x| *x = [0.0; 2]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone_gain_db(f: &mut dyn FnMut(&mut [f32]), freq: f32) -> f32 {
        let n = 24_000;
        let mut buf: Vec<f32> = (0..n).flat_map(|i| { let v = (std::f32::consts::TAU * freq * i as f32 / 48_000.0).sin() * 0.25; [v, v] }).collect();
        f(&mut buf);
        let tail = &buf[buf.len() / 2..];
        let rms = (tail.iter().map(|x| x * x).sum::<f32>() / tail.len() as f32).sqrt();
        20.0 * (rms / (0.25 / 2f32.sqrt())).log10()
    }

    #[test]
    fn filters_cut_where_they_should() {
        let mut hp = FilterFx::new(48_000, FilterParams { mode: FilterMode::HighPass, freq_hz: 200.0, q: 0.707, steep: false });
        assert!(tone_gain_db(&mut |b| hp.process_stereo(b), 50.0) < -20.0, "12 dB/oct: 2 octaves below = -24 dB");
        assert!(tone_gain_db(&mut |b| hp.process_stereo(b), 2000.0).abs() < 0.2);
        let mut hp24 = FilterFx::new(48_000, FilterParams { mode: FilterMode::HighPass, freq_hz: 200.0, q: 0.707, steep: true });
        assert!(tone_gain_db(&mut |b| hp24.process_stereo(b), 50.0) < -44.0, "24 dB/oct: -48 dB");
        let c = FilterFx::stage_coeffs(48_000.0, FilterParams { mode: FilterMode::LowPass, freq_hz: 1000.0, steep: true, ..Default::default() });
        let at_fc: f64 = c.iter().map(|c| c.magnitude_db(48_000.0, 1000.0)).sum();
        assert!((at_fc + 3.01).abs() < 0.05, "4th-order Butterworth is -3 dB at the cutoff: {at_fc}");
        let mut notch = FilterFx::new(48_000, FilterParams { mode: FilterMode::Notch, freq_hz: 1000.0, q: 2.0, steep: false });
        assert!(tone_gain_db(&mut |b| notch.process_stereo(b), 1000.0) < -30.0);
    }

    #[test]
    fn graphic_eq_bands() {
        let mut p = GraphicEqParams::default();
        p.gains_db[5] = 6.0; // 1 kHz
        let mut g = GraphicEq::new(48_000, p);
        assert!((tone_gain_db(&mut |b| g.process_stereo(b), 1000.0) - 6.0).abs() < 0.3);
        assert!(tone_gain_db(&mut |b| g.process_stereo(b), 63.0).abs() < 0.3);
        let flat = GraphicEq::new(48_000, GraphicEqParams::default());
        assert!(flat.active.iter().all(|a| !a), "flat bands cost nothing");
    }

    #[test]
    fn width_and_phase() {
        let mut w = StereoWidth::new(48_000, WidthParams { width_pct: 0.0 });
        let mut buf = vec![1.0, 0.0, 0.5, -0.5];
        w.process_stereo(&mut buf);
        assert_eq!(buf, [0.5, 0.5, 0.0, 0.0], "0 % = mono");
        let mut w = StereoWidth::new(48_000, WidthParams { width_pct: 200.0 });
        let mut buf = vec![1.0, 0.0];
        w.process_stereo(&mut buf);
        assert_eq!(buf, [1.5, -0.5], "200 %: side doubled");
        let mut ph = PhaseAdjust::new(48_000, PhaseParams { invert_right: true, delay_left_ms: 1.0, ..Default::default() });
        let mut buf = vec![0.0f32; 200];
        buf[0] = 1.0;
        buf[1] = 1.0;
        ph.process_stereo(&mut buf);
        assert_eq!(buf[1], -1.0, "right inverted, not delayed");
        assert_eq!(buf[2 * 48], 1.0, "left delayed by 1 ms = 48 frames");
        assert_eq!(ph.latency_frames(), 0);
    }
}
