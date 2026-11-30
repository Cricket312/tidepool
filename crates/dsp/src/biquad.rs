//! Second-order IIR filters using the RBJ Audio EQ Cookbook formulas,
//! processed in transposed direct form II with f64 state.

use std::f64::consts::PI;

use crate::flush_denormal;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum FilterKind {
    Peak,
    LowShelf,
    HighShelf,
    LowPass,
    HighPass,
    BandPass,
    Notch,
    AllPass,
}

impl FilterKind {
    pub const ALL: [FilterKind; 8] = [
        FilterKind::Peak,
        FilterKind::LowShelf,
        FilterKind::HighShelf,
        FilterKind::LowPass,
        FilterKind::HighPass,
        FilterKind::BandPass,
        FilterKind::Notch,
        FilterKind::AllPass,
    ];

    /// Whether the gain parameter changes this filter's response.
    pub fn uses_gain(self) -> bool {
        matches!(self, FilterKind::Peak | FilterKind::LowShelf | FilterKind::HighShelf)
    }
}

/// Normalized biquad coefficients (a0 == 1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BiquadCoeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl BiquadCoeffs {
    pub const IDENTITY: Self = Self { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 };

    /// Compute coefficients. `freq` is clamped to (10 Hz, 0.49 * sample rate)
    /// and `q` to (0.05, 40) so bad input can never produce an unstable filter.
    pub fn new(kind: FilterKind, sample_rate: f64, freq: f64, q: f64, gain_db: f64) -> Self {
        let freq = freq.clamp(10.0, sample_rate * 0.49);
        let q = q.clamp(0.05, 40.0);
        let a = 10f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq / sample_rate;
        let (sin_w0, cos_w0) = w0.sin_cos();
        let alpha = sin_w0 / (2.0 * q);

        let (b0, b1, b2, a0, a1, a2) = match kind {
            FilterKind::Peak => (
                1.0 + alpha * a,
                -2.0 * cos_w0,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cos_w0,
                1.0 - alpha / a,
            ),
            FilterKind::LowShelf => {
                let sq = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos_w0 + sq),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0),
                    a * ((a + 1.0) - (a - 1.0) * cos_w0 - sq),
                    (a + 1.0) + (a - 1.0) * cos_w0 + sq,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0),
                    (a + 1.0) + (a - 1.0) * cos_w0 - sq,
                )
            }
            FilterKind::HighShelf => {
                let sq = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos_w0 + sq),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0),
                    a * ((a + 1.0) + (a - 1.0) * cos_w0 - sq),
                    (a + 1.0) - (a - 1.0) * cos_w0 + sq,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos_w0),
                    (a + 1.0) - (a - 1.0) * cos_w0 - sq,
                )
            }
            FilterKind::LowPass => (
                (1.0 - cos_w0) / 2.0,
                1.0 - cos_w0,
                (1.0 - cos_w0) / 2.0,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            ),
            FilterKind::HighPass => (
                (1.0 + cos_w0) / 2.0,
                -(1.0 + cos_w0),
                (1.0 + cos_w0) / 2.0,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            ),
            // Constant 0 dB peak gain variant.
            FilterKind::BandPass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos_w0, 1.0 - alpha),
            FilterKind::Notch => (1.0, -2.0 * cos_w0, 1.0, 1.0 + alpha, -2.0 * cos_w0, 1.0 - alpha),
            FilterKind::AllPass => (
                1.0 - alpha,
                -2.0 * cos_w0,
                1.0 + alpha,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            ),
        };

        Self { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
    }

    /// Magnitude response in dB at `freq`. Used to draw EQ curves; not real-time.
    pub fn magnitude_db(&self, sample_rate: f64, freq: f64) -> f64 {
        let w = 2.0 * PI * freq / sample_rate;
        let (s1, c1) = w.sin_cos();
        let (s2, c2) = (2.0 * w).sin_cos();
        // H(e^jw) = (b0 + b1 e^-jw + b2 e^-2jw) / (1 + a1 e^-jw + a2 e^-2jw)
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = -(self.b1 * s1 + self.b2 * s2);
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = -(self.a1 * s1 + self.a2 * s2);
        let num = nr * nr + ni * ni;
        let den = dr * dr + di * di;
        10.0 * (num / den.max(1e-30)).max(1e-30).log10()
    }
}

/// Stereo biquad with independent state per channel.
#[derive(Debug, Clone)]
pub struct Biquad {
    c: BiquadCoeffs,
    // TDF-II state: [z1, z2] per channel.
    s: [[f64; 2]; 2],
}

impl Default for Biquad {
    fn default() -> Self {
        Self { c: BiquadCoeffs::IDENTITY, s: [[0.0; 2]; 2] }
    }
}

impl Biquad {
    pub fn new(c: BiquadCoeffs) -> Self {
        Self { c, s: [[0.0; 2]; 2] }
    }

    /// Change coefficients while keeping state, so moving a band while audio
    /// plays does not click.
    pub fn set_coeffs(&mut self, c: BiquadCoeffs) {
        self.c = c;
    }

    pub fn coeffs(&self) -> BiquadCoeffs {
        self.c
    }

    pub fn reset(&mut self) {
        self.s = [[0.0; 2]; 2];
    }

    #[inline(always)]
    fn tick(c: &BiquadCoeffs, s: &mut [f64; 2], x: f64) -> f64 {
        let y = c.b0 * x + s[0];
        s[0] = c.b1 * x - c.a1 * y + s[1];
        s[1] = c.b2 * x - c.a2 * y;
        y
    }

    /// Process an interleaved stereo buffer in place.
    pub fn process_stereo(&mut self, buf: &mut [f32]) {
        let c = self.c;
        let [ref mut l, ref mut r] = self.s;
        for frame in buf.chunks_exact_mut(2) {
            frame[0] = Self::tick(&c, l, frame[0] as f64) as f32;
            frame[1] = Self::tick(&c, r, frame[1] as f64) as f32;
        }
        for st in [l, r] {
            st[0] = flush_denormal(st[0]);
            st[1] = flush_denormal(st[1]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f64 = 48_000.0;

    #[test]
    fn peak_gain_at_center() {
        let c = BiquadCoeffs::new(FilterKind::Peak, SR, 1000.0, 1.0, 6.0);
        assert!((c.magnitude_db(SR, 1000.0) - 6.0).abs() < 0.01);
        assert!(c.magnitude_db(SR, 20.0).abs() < 0.1);
    }

    #[test]
    fn lowpass_is_minus_3db_at_cutoff_for_butterworth_q() {
        let c = BiquadCoeffs::new(FilterKind::LowPass, SR, 2000.0, std::f64::consts::FRAC_1_SQRT_2, 0.0);
        assert!((c.magnitude_db(SR, 2000.0) + 3.01).abs() < 0.05);
        assert!(c.magnitude_db(SR, 100.0).abs() < 0.05);
        assert!(c.magnitude_db(SR, 20_000.0) < -20.0);
    }

    #[test]
    fn shelves_reach_their_gain() {
        let lo = BiquadCoeffs::new(FilterKind::LowShelf, SR, 200.0, 0.707, -9.0);
        assert!((lo.magnitude_db(SR, 20.0) + 9.0).abs() < 0.2);
        let hi = BiquadCoeffs::new(FilterKind::HighShelf, SR, 5000.0, 0.707, 4.0);
        assert!((hi.magnitude_db(SR, 20_000.0) - 4.0).abs() < 0.2);
    }

    #[test]
    fn processing_matches_analytic_response() {
        // Feed a 1 kHz sine through a +6 dB peak and measure output RMS.
        let c = BiquadCoeffs::new(FilterKind::Peak, SR, 1000.0, 1.0, 6.0);
        let mut f = Biquad::new(c);
        let n = 48_000;
        let mut buf: Vec<f32> = (0..n)
            .flat_map(|i| {
                let v = (2.0 * PI * 1000.0 * i as f64 / SR).sin() as f32 * 0.25;
                [v, v]
            })
            .collect();
        f.process_stereo(&mut buf);
        let tail = &buf[buf.len() / 2..];
        let rms_out = (tail.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / tail.len() as f64).sqrt();
        let rms_in = 0.25 / 2f64.sqrt();
        let gain_db = 20.0 * (rms_out / rms_in).log10();
        assert!((gain_db - 6.0).abs() < 0.05, "measured {gain_db}");
    }

    #[test]
    fn extreme_parameters_stay_stable() {
        let c = BiquadCoeffs::new(FilterKind::Peak, SR, 1.0e9, 1.0e9, 60.0);
        let mut f = Biquad::new(c);
        let mut buf = vec![0.0f32; 2048];
        buf[0] = 1.0;
        f.process_stereo(&mut buf);
        assert!(buf.iter().all(|x| x.is_finite()));
    }
}
