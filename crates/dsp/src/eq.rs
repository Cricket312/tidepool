//! Multi-band parametric equalizer.

use crate::biquad::{Biquad, BiquadCoeffs, FilterKind};

pub const MAX_EQ_BANDS: usize = 12;

/// One EQ band's settings. Plain data so it can be sent across threads and
/// serialized by other crates.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct EqBand {
    pub enabled: bool,
    pub kind: FilterKind,
    pub freq: f32,
    pub gain_db: f32,
    pub q: f32,
}

impl Default for EqBand {
    fn default() -> Self {
        Self { enabled: false, kind: FilterKind::Peak, freq: 1000.0, gain_db: 0.0, q: 0.707 }
    }
}

impl EqBand {
    pub fn coeffs(&self, sample_rate: f64) -> BiquadCoeffs {
        BiquadCoeffs::new(self.kind, sample_rate, self.freq as f64, self.q as f64, self.gain_db as f64)
    }

    /// A band that is enabled but has no audible effect (e.g. a 0 dB peak) is
    /// skipped during processing.
    pub fn is_active(&self) -> bool {
        self.enabled && !(self.kind.uses_gain() && self.gain_db.abs() < 0.01)
    }
}

/// Default 5-band layout used for new channels: low shelf, three peaks, high shelf.
pub fn default_bands() -> [EqBand; MAX_EQ_BANDS] {
    let mut b = [EqBand::default(); MAX_EQ_BANDS];
    b[0] = EqBand { enabled: true, kind: FilterKind::LowShelf, freq: 100.0, gain_db: 0.0, q: 0.707 };
    b[1] = EqBand { enabled: true, kind: FilterKind::Peak, freq: 400.0, gain_db: 0.0, q: 1.0 };
    b[2] = EqBand { enabled: true, kind: FilterKind::Peak, freq: 1500.0, gain_db: 0.0, q: 1.0 };
    b[3] = EqBand { enabled: true, kind: FilterKind::Peak, freq: 5000.0, gain_db: 0.0, q: 1.0 };
    b[4] = EqBand { enabled: true, kind: FilterKind::HighShelf, freq: 10000.0, gain_db: 0.0, q: 0.707 };
    b
}

#[derive(Debug, Clone)]
pub struct ParametricEq {
    sample_rate: f64,
    bands: [EqBand; MAX_EQ_BANDS],
    filters: [Biquad; MAX_EQ_BANDS],
    /// Indices of active bands, so processing touches only what matters.
    active: [u8; MAX_EQ_BANDS],
    n_active: usize,
}

impl ParametricEq {
    pub fn new(sample_rate: u32) -> Self {
        let mut eq = Self {
            sample_rate: sample_rate as f64,
            bands: [EqBand::default(); MAX_EQ_BANDS],
            filters: Default::default(),
            active: [0; MAX_EQ_BANDS],
            n_active: 0,
        };
        eq.set_bands(&default_bands());
        eq
    }

    pub fn bands(&self) -> &[EqBand; MAX_EQ_BANDS] {
        &self.bands
    }

    pub fn set_band(&mut self, index: usize, band: EqBand) {
        if index >= MAX_EQ_BANDS {
            return;
        }
        let was_active = self.bands[index].is_active();
        self.bands[index] = band;
        self.filters[index].set_coeffs(band.coeffs(self.sample_rate));
        if !was_active && band.is_active() {
            // Start from silence-state so an old tail can't pop in.
            self.filters[index].reset();
        }
        self.rebuild_active();
    }

    pub fn set_bands(&mut self, bands: &[EqBand]) {
        for (i, b) in bands.iter().take(MAX_EQ_BANDS).enumerate() {
            self.bands[i] = *b;
            self.filters[i].set_coeffs(b.coeffs(self.sample_rate));
        }
        self.rebuild_active();
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate as f64;
        for i in 0..MAX_EQ_BANDS {
            self.filters[i].set_coeffs(self.bands[i].coeffs(self.sample_rate));
            self.filters[i].reset();
        }
    }

    fn rebuild_active(&mut self) {
        self.n_active = 0;
        for (i, b) in self.bands.iter().enumerate() {
            if b.is_active() {
                self.active[self.n_active] = i as u8;
                self.n_active += 1;
            }
        }
    }

    /// True when every band is flat or disabled; callers can skip `process`.
    pub fn is_transparent(&self) -> bool {
        self.n_active == 0
    }

    pub fn process_stereo(&mut self, buf: &mut [f32]) {
        for &i in &self.active[..self.n_active] {
            self.filters[i as usize].process_stereo(buf);
        }
    }

    pub fn reset(&mut self) {
        for f in &mut self.filters {
            f.reset();
        }
    }

    /// Combined magnitude response of all active bands at `freq`, in dB.
    pub fn response_db(&self, freq: f64) -> f64 {
        response_db(&self.bands, self.sample_rate, freq)
    }
}

/// Combined response of a set of bands. Shared with the UI so it can draw the
/// curve from the same math the engine uses, without asking the engine.
pub fn response_db(bands: &[EqBand], sample_rate: f64, freq: f64) -> f64 {
    bands
        .iter()
        .filter(|b| b.is_active())
        .map(|b| b.coeffs(sample_rate).magnitude_db(sample_rate, freq))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_eq_is_transparent() {
        let eq = ParametricEq::new(48_000);
        assert!(eq.is_transparent());
        assert!(eq.response_db(1000.0).abs() < 1e-9);
    }

    #[test]
    fn bands_sum_in_db() {
        let mut eq = ParametricEq::new(48_000);
        eq.set_band(1, EqBand { enabled: true, kind: FilterKind::Peak, freq: 1000.0, gain_db: 3.0, q: 1.0 });
        eq.set_band(2, EqBand { enabled: true, kind: FilterKind::Peak, freq: 1000.0, gain_db: 3.0, q: 1.0 });
        assert!((eq.response_db(1000.0) - 6.0).abs() < 0.01);
        assert!(!eq.is_transparent());
    }

    #[test]
    fn disabled_band_has_no_effect() {
        let mut eq = ParametricEq::new(48_000);
        eq.set_band(0, EqBand { enabled: false, kind: FilterKind::HighPass, freq: 5000.0, gain_db: 0.0, q: 0.7 });
        let mut buf = vec![0.5f32; 256];
        eq.process_stereo(&mut buf);
        assert!(buf.iter().all(|&x| x == 0.5));
    }
}
