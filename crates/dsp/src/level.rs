//! Automatic level: a gain rider (AGC) on RMS, and loudness normalisation
//! on short-term loudness (ITU-R BS.1770 K-weighting, LUFS). Both move the
//! gain slowly towards a target and hold it during silence.

use crate::biquad::{Biquad, BiquadCoeffs, FilterKind};
use crate::smooth::db_to_lin;

/// Gain is recomputed every this many frames (it changes slowly).
const STEP: usize = 16;

fn ms_coeff(seconds: f32, sr: f32) -> f32 {
    1.0 - (-1.0 / (seconds.max(1e-3) * sr)).exp()
}

// ---------------- AGC ----------------

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct AgcParams {
    /// Target RMS level, dBFS.
    pub target_db: f32,
    pub max_gain_db: f32,
    pub max_cut_db: f32,
    /// How fast the gain follows (time constant).
    pub speed_ms: f32,
    /// Below this level the gain holds (doesn't pull up noise).
    pub gate_db: f32,
}

impl Default for AgcParams {
    fn default() -> Self {
        Self { target_db: -20.0, max_gain_db: 12.0, max_cut_db: 12.0, speed_ms: 1500.0, gate_db: -55.0 }
    }
}

#[derive(Debug, Clone)]
pub struct Agc {
    p: AgcParams,
    sr: f32,
    ms: f32,
    ms_a: f32,
    gain_db: f32,
    gain_a: f32,
    gain_lin: f32,
}

impl Agc {
    pub fn new(sample_rate: u32, p: AgcParams) -> Self {
        let sr = sample_rate as f32;
        let mut a = Self { p, sr, ms: 0.0, ms_a: ms_coeff(0.3, sr), gain_db: 0.0, gain_a: 0.0, gain_lin: 1.0 };
        a.set_params(p);
        a
    }

    pub fn set_params(&mut self, p: AgcParams) {
        self.p = p;
        self.gain_a = 1.0 - (-(STEP as f32) / (p.speed_ms.max(10.0) * 0.001 * self.sr)).exp();
    }

    pub fn gain_db(&self) -> f32 {
        self.gain_db
    }

    pub fn process_stereo(&mut self, io: &mut [f32]) {
        for block in io.chunks_mut(STEP * 2) {
            for f in block.chunks_exact(2) {
                let x = 0.5 * (f[0] * f[0] + f[1] * f[1]);
                self.ms += self.ms_a * (x - self.ms);
            }
            let level = 10.0 * self.ms.max(1e-12).log10();
            if level > self.p.gate_db {
                let want = (self.p.target_db - level).clamp(-self.p.max_cut_db.abs(), self.p.max_gain_db.abs());
                self.gain_db += self.gain_a * (want - self.gain_db);
            }
            // Ramp across the block to the new gain.
            let target = db_to_lin(self.gain_db);
            let frames = (block.len() / 2).max(1) as f32;
            let step = (target - self.gain_lin) / frames;
            for f in block.chunks_exact_mut(2) {
                self.gain_lin += step;
                f[0] *= self.gain_lin;
                f[1] *= self.gain_lin;
            }
            self.gain_lin = target;
        }
    }

    pub fn reset(&mut self) {
        self.ms = 0.0;
    }
}

// ---------------- Loudness normalisation ----------------

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct LoudnessParams {
    /// Target short-term loudness, LUFS.
    pub target_lufs: f32,
    pub max_gain_db: f32,
    pub max_cut_db: f32,
    /// How fast the gain follows, seconds.
    pub speed_s: f32,
}

impl Default for LoudnessParams {
    fn default() -> Self {
        Self { target_lufs: -16.0, max_gain_db: 12.0, max_cut_db: 12.0, speed_s: 3.0 }
    }
}

/// Short-term loudness meter (BS.1770 K-weighting: a +4 dB high shelf at
/// ~1.7 kHz and a high-pass at 38 Hz; mean square over ~3 s).
#[derive(Debug, Clone)]
pub struct LoudnessMeter {
    shelf: Biquad,
    hp: Biquad,
    ms: f64,
    a: f64,
}

impl LoudnessMeter {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate as f64;
        Self {
            shelf: Biquad::new(BiquadCoeffs::new(FilterKind::HighShelf, sr, 1681.97, 0.7072, 4.0)),
            hp: Biquad::new(BiquadCoeffs::new(FilterKind::HighPass, sr, 38.135, 0.5003, 0.0)),
            ms: 0.0,
            a: ms_coeff(1.5, sample_rate as f32) as f64,
        }
    }

    /// Feed audio (not modified).
    pub fn feed(&mut self, buf: &[f32], scratch: &mut [f32]) {
        let k = &mut scratch[..buf.len()];
        k.copy_from_slice(buf);
        self.shelf.process_stereo(k);
        self.hp.process_stereo(k);
        for f in k.chunks_exact(2) {
            // Sum of the channels' mean squares.
            let x = (f[0] * f[0] + f[1] * f[1]) as f64;
            self.ms += self.a * (x - self.ms);
        }
    }

    pub fn lufs(&self) -> f32 {
        (-0.691 + 10.0 * self.ms.max(1e-15).log10()) as f32
    }

    pub fn reset(&mut self) {
        self.shelf.reset();
        self.hp.reset();
        self.ms = 0.0;
    }
}

#[derive(Debug, Clone)]
pub struct LoudnessNormalizer {
    p: LoudnessParams,
    sr: f32,
    meter: LoudnessMeter,
    scratch: Vec<f32>,
    gain_db: f32,
    gain_lin: f32,
}

impl LoudnessNormalizer {
    pub fn new(sample_rate: u32, p: LoudnessParams) -> Self {
        Self { p, sr: sample_rate as f32, meter: LoudnessMeter::new(sample_rate), scratch: vec![0.0; STEP * 2], gain_db: 0.0, gain_lin: 1.0 }
    }

    pub fn set_params(&mut self, p: LoudnessParams) {
        self.p = p;
    }

    /// Input loudness (before the gain), LUFS.
    pub fn input_lufs(&self) -> f32 {
        self.meter.lufs()
    }

    pub fn gain_db(&self) -> f32 {
        self.gain_db
    }

    pub fn process_stereo(&mut self, io: &mut [f32]) {
        let a = 1.0 - (-(STEP as f32) / (self.p.speed_s.max(0.1) * self.sr)).exp();
        for block in io.chunks_mut(STEP * 2) {
            self.meter.feed(block, &mut self.scratch);
            let l = self.meter.lufs();
            // Absolute gate (BS.1770): silence doesn't move the gain.
            if l > -70.0 {
                let want = (self.p.target_lufs - l).clamp(-self.p.max_cut_db.abs(), self.p.max_gain_db.abs());
                self.gain_db += a * (want - self.gain_db);
            }
            let target = db_to_lin(self.gain_db);
            let step = (target - self.gain_lin) / (block.len() / 2).max(1) as f32;
            for f in block.chunks_exact_mut(2) {
                self.gain_lin += step;
                f[0] *= self.gain_lin;
                f[1] *= self.gain_lin;
            }
            self.gain_lin = target;
        }
    }

    pub fn reset(&mut self) {
        self.meter.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f32, amp: f32, frames: usize) -> Vec<f32> {
        (0..frames).flat_map(|i| { let v = (std::f32::consts::TAU * freq * i as f32 / 48_000.0).sin() * amp; [v, v] }).collect()
    }
    fn rms_db(b: &[f32]) -> f32 {
        10.0 * (b.iter().map(|x| x * x).sum::<f32>() / b.len() as f32).log10()
    }

    #[test]
    fn agc_brings_quiet_and_loud_to_the_target_within_limits() {
        for in_db in [-32.0, -10.0] {
            let mut a = Agc::new(48_000, AgcParams { speed_ms: 300.0, ..Default::default() });
            let amp = db_to_lin(in_db + 3.01); // sine RMS = peak - 3 dB
            let mut buf = tone(500.0, amp, 48_000 * 6);
            a.process_stereo(&mut buf);
            let out = rms_db(&buf[buf.len() - 48_000..]);
            assert!((out + 20.0).abs() < 0.5, "{in_db} dB in -> {out} dB out");
        }
        // Too quiet to lift fully: limited by max gain (12 dB).
        let mut a = Agc::new(48_000, AgcParams { speed_ms: 300.0, ..Default::default() });
        let mut buf = tone(500.0, db_to_lin(-40.0 + 3.01), 48_000 * 6);
        a.process_stereo(&mut buf);
        assert!((rms_db(&buf[buf.len() - 48_000..]) + 28.0).abs() < 0.5);
        // Silence below the gate holds the gain.
        let g = a.gain_db();
        let mut silence = vec![0.0f32; 2 * 48_000];
        a.process_stereo(&mut silence);
        assert!((a.gain_db() - g).abs() < 0.01);
    }

    #[test]
    fn loudness_meter_and_normaliser() {
        // 1 kHz sine at -20 dBFS RMS in both channels: K-weighting is ~+0.7 dB
        // at 1 kHz, two channels add 3 dB: about -17 LUFS.
        let mut m = LoudnessMeter::new(48_000);
        let mut scratch = vec![0.0f32; 2 * 48_000];
        let buf = tone(1000.0, db_to_lin(-20.0 + 3.01), 48_000);
        for _ in 0..6 {
            m.feed(&buf, &mut scratch);
        }
        assert!((m.lufs() + 17.0).abs() < 0.7, "{} LUFS", m.lufs());
        // The normaliser brings it to -23 LUFS.
        let mut n = LoudnessNormalizer::new(48_000, LoudnessParams { target_lufs: -23.0, speed_s: 1.0, ..Default::default() });
        let mut out = tone(1000.0, db_to_lin(-20.0 + 3.01), 48_000 * 15);
        n.process_stereo(&mut out);
        let mut check = LoudnessMeter::new(48_000);
        let tail = &out[out.len() - 2 * 48_000 * 4..];
        for _ in 0..3 {
            check.feed(tail, &mut vec![0.0f32; tail.len()]);
        }
        assert!((check.lufs() + 23.0).abs() < 0.7, "{} LUFS out", check.lufs());
    }
}
