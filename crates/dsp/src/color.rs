//! Harmonic colour: bass enhancement and exciter. Both add generated
//! harmonics to the original (the output is the full signal).

use crate::biquad::{Biquad, BiquadCoeffs, FilterKind};
use crate::smooth::db_to_lin;

const CHUNK: usize = 1024;

fn coeffs(kind: FilterKind, sr: f64, f: f64) -> BiquadCoeffs {
    BiquadCoeffs::new(kind, sr, f.clamp(10.0, sr * 0.45), std::f64::consts::FRAC_1_SQRT_2, 0.0)
}

// ---------------- Bass enhancement ----------------

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct BassParams {
    /// Bass below this is used to generate harmonics.
    pub freq_hz: f32,
    /// How hard the bass is driven into the harmonic generator.
    pub drive_db: f32,
    /// How much of the harmonics is added, 0..100 %.
    pub amount_pct: f32,
}

impl Default for BassParams {
    fn default() -> Self {
        Self { freq_hz: 100.0, drive_db: 12.0, amount_pct: 40.0 }
    }
}

/// Psychoacoustic bass: harmonics of the low end (2nd, 3rd...) make bass
/// audible on small speakers and headphones that can't reproduce the
/// fundamental.
#[derive(Debug, Clone)]
pub struct BassEnhancer {
    sr: f64,
    lp: Biquad,
    hp: Biquad,
    lp_out: Biquad,
    drive: f32,
    amount: f32,
    tmp: Vec<f32>,
}

impl BassEnhancer {
    pub fn new(sample_rate: u32, p: BassParams) -> Self {
        let mut b = Self { sr: sample_rate as f64, lp: Biquad::default(), hp: Biquad::default(), lp_out: Biquad::default(), drive: 1.0, amount: 0.0, tmp: vec![0.0; CHUNK * 2] };
        b.set_params(p);
        b
    }

    pub fn set_params(&mut self, p: BassParams) {
        let f = p.freq_hz.clamp(30.0, 300.0) as f64;
        self.lp.set_coeffs(coeffs(FilterKind::LowPass, self.sr, f));
        // Harmonics only: drop DC and the fundamental region, keep up to ~5x.
        self.hp.set_coeffs(coeffs(FilterKind::HighPass, self.sr, f * 1.5));
        self.lp_out.set_coeffs(coeffs(FilterKind::LowPass, self.sr, f * 5.0));
        self.drive = db_to_lin(p.drive_db.clamp(0.0, 24.0));
        self.amount = p.amount_pct.clamp(0.0, 100.0) / 100.0;
    }

    pub fn process_stereo(&mut self, io: &mut [f32]) {
        for chunk in io.chunks_mut(CHUNK * 2) {
            let h = &mut self.tmp[..chunk.len()];
            h.copy_from_slice(chunk);
            self.lp.process_stereo(h);
            let d = self.drive;
            let norm = 1.0 / d.tanh().max(1e-3);
            for x in h.iter_mut() {
                // Odd harmonics (tanh) plus even ones (the squared term).
                let t = (d * *x).tanh() * norm;
                *x = t + 0.5 * t * t;
            }
            self.hp.process_stereo(h);
            self.lp_out.process_stereo(h);
            for (o, x) in chunk.iter_mut().zip(h.iter()) {
                *o += self.amount * x;
            }
        }
    }

    pub fn reset(&mut self) {
        self.lp.reset();
        self.hp.reset();
        self.lp_out.reset();
    }
}

// ---------------- Exciter ----------------

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct ExciterParams {
    /// The band above this is excited.
    pub freq_hz: f32,
    pub drive_db: f32,
    pub amount_pct: f32,
}

impl Default for ExciterParams {
    fn default() -> Self {
        Self { freq_hz: 3000.0, drive_db: 12.0, amount_pct: 25.0 }
    }
}

/// Adds harmonics to the high end for presence and air.
#[derive(Debug, Clone)]
pub struct Exciter {
    sr: f64,
    hp_in: Biquad,
    hp_out: Biquad,
    drive: f32,
    amount: f32,
    tmp: Vec<f32>,
}

impl Exciter {
    pub fn new(sample_rate: u32, p: ExciterParams) -> Self {
        let mut e = Self { sr: sample_rate as f64, hp_in: Biquad::default(), hp_out: Biquad::default(), drive: 1.0, amount: 0.0, tmp: vec![0.0; CHUNK * 2] };
        e.set_params(p);
        e
    }

    pub fn set_params(&mut self, p: ExciterParams) {
        let f = p.freq_hz.clamp(500.0, 16_000.0) as f64;
        self.hp_in.set_coeffs(coeffs(FilterKind::HighPass, self.sr, f));
        self.hp_out.set_coeffs(coeffs(FilterKind::HighPass, self.sr, f));
        self.drive = db_to_lin(p.drive_db.clamp(0.0, 24.0));
        self.amount = p.amount_pct.clamp(0.0, 100.0) / 100.0;
    }

    pub fn process_stereo(&mut self, io: &mut [f32]) {
        for chunk in io.chunks_mut(CHUNK * 2) {
            let h = &mut self.tmp[..chunk.len()];
            h.copy_from_slice(chunk);
            self.hp_in.process_stereo(h);
            let d = self.drive;
            for x in h.iter_mut() {
                // The distortion products only (the input subtracted).
                *x = (d * *x).tanh() / d - *x;
            }
            self.hp_out.process_stereo(h);
            for (o, x) in chunk.iter_mut().zip(h.iter()) {
                *o -= self.amount * 4.0 * x;
            }
        }
    }

    pub fn reset(&mut self) {
        self.hp_in.reset();
        self.hp_out.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f32, amp: f32, frames: usize) -> Vec<f32> {
        (0..frames).flat_map(|i| { let v = (std::f32::consts::TAU * freq * i as f32 / 48_000.0).sin() * amp; [v, v] }).collect()
    }
    fn mag(buf: &[f32], f: f32) -> f32 {
        let (a, b) = buf.iter().step_by(2).enumerate().fold((0.0f32, 0.0f32), |(a, b), (i, x)| {
            let t = std::f32::consts::TAU * f * i as f32 / 48_000.0;
            (a + x * t.sin(), b + x * t.cos())
        });
        (a * a + b * b).sqrt() / (buf.len() / 2) as f32 * 2.0
    }

    #[test]
    fn bass_enhancer_adds_harmonics_of_the_bass_only() {
        let mut b = BassEnhancer::new(48_000, BassParams::default());
        let mut buf = tone(60.0, 0.3, 48_000);
        b.process_stereo(&mut buf);
        let tail = &buf[48_000..];
        assert!(mag(tail, 120.0) > 0.01 && mag(tail, 180.0) > 0.005, "2nd and 3rd harmonics: {} {}", mag(tail, 120.0), mag(tail, 180.0));
        assert!((mag(tail, 60.0) - 0.3).abs() < 0.05, "fundamental kept: {}", mag(tail, 60.0));
        // A high tone isn't touched.
        let mut b = BassEnhancer::new(48_000, BassParams::default());
        let mut hi = tone(2000.0, 0.3, 24_000);
        let orig = hi.clone();
        b.process_stereo(&mut hi);
        let diff = hi[24_000..].iter().zip(&orig[24_000..]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(diff < 0.01, "{diff}");
    }

    #[test]
    fn exciter_adds_high_harmonics() {
        let mut e = Exciter::new(48_000, ExciterParams { freq_hz: 2000.0, drive_db: 18.0, amount_pct: 50.0 });
        let mut buf = tone(3000.0, 0.3, 48_000);
        e.process_stereo(&mut buf);
        let tail = &buf[48_000..];
        assert!(mag(tail, 9000.0) > 0.005, "3rd harmonic: {}", mag(tail, 9000.0));
        // Low content passes.
        let mut e = Exciter::new(48_000, ExciterParams::default());
        let mut lo = tone(200.0, 0.3, 24_000);
        let orig = lo.clone();
        e.process_stereo(&mut lo);
        let diff = lo[24_000..].iter().zip(&orig[24_000..]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(diff < 0.01, "{diff}");
    }
}
