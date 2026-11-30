//! Band-limited sample-rate conversion: a windowed-sinc interpolator with an
//! arbitrary, slowly varying ratio, for clock bridges between streams at
//! different rates (e.g. a 48 kHz virtual cable and a 44.1 or 96 kHz engine).
//!
//! - 64 taps (32 each side of the read position), Kaiser window (beta 8.0):
//!   about 0.67 ms of delay at 48 kHz, about 80 dB of stopband rejection,
//!   and a transition band of about 3.7 kHz.
//! - The kernel is tabulated at 128 phases; the coefficients for the exact
//!   read position are interpolated linearly between neighbouring phases.
//! - The cutoff is 0.9 of the lower Nyquist frequency of the two rates, so
//!   downsampling doesn't alias and upsampling doesn't image.
//! - Each phase row is normalised to unit sum, so DC passes exactly.
//!
//! Allocation happens only in `new`; `process` is real-time safe.

const HALF: usize = 32;
const TAPS: usize = 2 * HALF;
const PHASES: usize = 128;

pub struct SincResampler {
    /// (PHASES + 1) rows of TAPS coefficients.
    table: Vec<f32>,
    /// The last TAPS input frames; hist[HALF - 1] is the frame at or before
    /// the read position, hist[HALF] the one after it.
    hist: [[f32; 2]; TAPS],
    /// Fractional read position past hist[HALF - 1], in [0, 1).
    frac: f64,
    row: [f32; TAPS],
}

/// Zeroth-order modified Bessel function of the first kind (series).
fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let y = x * x / 4.0;
    for k in 1..50 {
        term *= y / (k * k) as f64;
        sum += term;
        if term < 1e-12 * sum {
            break;
        }
    }
    sum
}

impl SincResampler {
    /// `nominal_ratio` = input frames per output frame (input rate / output
    /// rate). It sets the anti-aliasing cutoff; `process` may vary the ratio
    /// around it (drift correction).
    pub fn new(nominal_ratio: f64) -> Self {
        // Cutoff in cycles per input sample.
        let fc = 0.5 * 0.9 * (1.0 / nominal_ratio.max(1e-6)).min(1.0);
        let beta = 8.0;
        let i0b = bessel_i0(beta);
        let mut table = vec![0.0f32; (PHASES + 1) * TAPS];
        for p in 0..=PHASES {
            let t = p as f64 / PHASES as f64;
            let row = &mut table[p * TAPS..(p + 1) * TAPS];
            let mut sum = 0.0;
            let mut vals = [0.0f64; TAPS];
            for (j, v) in vals.iter_mut().enumerate() {
                // Distance from the read position to tap j.
                let d = j as f64 - (HALF as f64 - 1.0) - t;
                let x = 2.0 * fc * d;
                let sinc = if x.abs() < 1e-12 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
                let r = d / HALF as f64;
                let w = if r.abs() >= 1.0 { 0.0 } else { bessel_i0(beta * (1.0 - r * r).sqrt()) / i0b };
                *v = 2.0 * fc * sinc * w;
                sum += *v;
            }
            for (dst, v) in row.iter_mut().zip(vals) {
                *dst = (v / sum) as f32;
            }
        }
        Self { table, hist: [[0.0; 2]; TAPS], frac: 1.0, row: [0.0; TAPS] }
    }

    pub fn reset(&mut self) {
        self.hist = [[0.0; 2]; TAPS];
        self.frac = 1.0;
    }

    /// Delay in input frames (where an impulse comes out).
    pub fn delay_frames() -> f64 {
        HALF as f64
    }

    /// Fill `out` (interleaved stereo) at `ratio` input frames per output
    /// frame; `pull` supplies input frames (None when the source is empty:
    /// the last frame is repeated, fading, so an underrun doesn't click).
    /// Returns the number of input frames consumed.
    pub fn process(&mut self, out: &mut [f32], ratio: f64, mut pull: impl FnMut() -> Option<[f32; 2]>) -> usize {
        let mut consumed = 0;
        for frame in out.chunks_exact_mut(2) {
            while self.frac >= 1.0 {
                self.frac -= 1.0;
                let next = match pull() {
                    Some(f) => {
                        consumed += 1;
                        f
                    }
                    None => {
                        let last = self.hist[TAPS - 1];
                        [last[0] * 0.9, last[1] * 0.9]
                    }
                };
                self.hist.copy_within(1.., 0);
                self.hist[TAPS - 1] = next;
            }
            let pos = self.frac * PHASES as f64;
            let p = (pos as usize).min(PHASES - 1);
            let w = (pos - p as f64) as f32;
            let (a, b) = (&self.table[p * TAPS..(p + 1) * TAPS], &self.table[(p + 1) * TAPS..(p + 2) * TAPS]);
            for ((r, x), y) in self.row.iter_mut().zip(a).zip(b) {
                *r = x + (y - x) * w;
            }
            let (mut l, mut rr) = (0.0f32, 0.0f32);
            for (c, h) in self.row.iter().zip(self.hist.iter()) {
                l += c * h[0];
                rr += c * h[1];
            }
            frame[0] = l;
            frame[1] = rr;
            self.frac += ratio;
        }
        consumed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Convert a sine from `rate_in` to `rate_out` and return (output, the
    /// ideal output) after the filter has settled.
    fn convert(freq: f64, rate_in: f64, rate_out: f64, frames_out: usize) -> (Vec<f32>, Vec<f32>) {
        let ratio = rate_in / rate_out;
        let mut rs = SincResampler::new(ratio);
        let mut n = 0u64;
        let mut out = vec![0.0f32; frames_out * 2];
        rs.process(&mut out, ratio, || {
            let v = (2.0 * std::f64::consts::PI * freq * n as f64 / rate_in).sin() as f32 * 0.5;
            n += 1;
            Some([v, v])
        });
        // Output frame k sits at input time k * ratio, delayed by HALF - 1 + 1
        // input frames (the first output pulls one frame).
        let delay = HALF as f64;
        let ideal: Vec<f32> = (0..frames_out)
            .map(|k| {
                let t_in = k as f64 * ratio - delay;
                (2.0 * std::f64::consts::PI * freq * t_in / rate_in).sin() as f32 * 0.5
            })
            .collect();
        (out.chunks_exact(2).map(|f| f[0]).collect(), ideal)
    }

    fn error_db(out: &[f32], ideal: &[f32], skip: usize) -> f64 {
        let (mut e, mut s) = (0.0f64, 0.0f64);
        for (o, i) in out.iter().zip(ideal).skip(skip) {
            e += ((o - i) as f64).powi(2);
            s += (*i as f64).powi(2);
        }
        10.0 * (e / s).log10()
    }

    #[test]
    fn converts_48k_to_44k1_cleanly() {
        let (out, ideal) = convert(1000.0, 48_000.0, 44_100.0, 8000);
        let err = error_db(&out, &ideal, 200);
        assert!(err < -70.0, "error {err:.1} dB");
    }

    #[test]
    fn converts_48k_to_96k_cleanly() {
        let (out, ideal) = convert(5000.0, 48_000.0, 96_000.0, 16000);
        let err = error_db(&out, &ideal, 400);
        assert!(err < -70.0, "error {err:.1} dB");
    }

    #[test]
    fn removes_content_above_the_new_nyquist() {
        // 21 kHz at 48 kHz has no place at 22.05 kHz Nyquist... it's below
        // it; 23 kHz isn't representable at 44.1 kHz and must be filtered.
        let ratio = 48_000.0 / 44_100.0;
        let mut rs = SincResampler::new(ratio);
        let mut n = 0u64;
        let mut out = vec![0.0f32; 8000 * 2];
        rs.process(&mut out, ratio, || {
            let v = (2.0 * std::f64::consts::PI * 23_000.0 * n as f64 / 48_000.0).sin() as f32 * 0.5;
            n += 1;
            Some([v, v])
        });
        let peak = out[400..].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        let db = 20.0 * (peak as f64 / 0.5).log10();
        assert!(db < -60.0, "23 kHz leaked at {db:.1} dB");
    }

    #[test]
    fn dc_passes_exactly_and_ratio_one_is_transparent() {
        let mut rs = SincResampler::new(1.0);
        let mut out = vec![0.0f32; 512];
        rs.process(&mut out, 1.0, || Some([0.25, -0.25]));
        assert!(out[200..].chunks_exact(2).all(|f| (f[0] - 0.25).abs() < 1e-5 && (f[1] + 0.25).abs() < 1e-5));
    }
}

#[cfg(test)]
mod cost {
    use super::*;

    /// CPU cost: 60 s of stereo audio, 48 kHz -> 44.1 kHz. Printed with
    /// `cargo test --release -p tidepool-dsp sinc_cost -- --nocapture`.
    #[test]
    fn sinc_cost() {
        let ratio = 48_000.0 / 44_100.0;
        let mut rs = SincResampler::new(ratio);
        let mut out = vec![0.0f32; 441 * 2];
        let mut n = 0u32;
        let t = std::time::Instant::now();
        for _ in 0..6000 {
            rs.process(&mut out, ratio, || {
                n = n.wrapping_add(1);
                let v = (n % 97) as f32 * 0.01;
                Some([v, -v])
            });
        }
        let s = t.elapsed().as_secs_f64();
        eprintln!("sinc: 60 s of stereo audio in {:.1} ms ({:.3} % of one core)", s * 1e3, s / 60.0 * 100.0);
        assert!(out.iter().any(|x| *x != 0.0));
    }
}
