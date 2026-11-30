//! Peak and RMS metering.
//!
//! The audio thread accumulates block statistics with `StereoMeter::process`.
//! A reader (another thread) periodically takes a `MeterReading`. Ballistics
//! (peak hold, fall-off) are applied by the UI at its own refresh rate, so the
//! audio thread does no per-frame display work.

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MeterReading {
    /// Highest absolute sample per channel since the last reading (linear).
    pub peak: [f32; 2],
    /// RMS per channel over an exponential window of ~300 ms (linear).
    pub rms: [f32; 2],
    /// True if any sample reached or exceeded full scale since the last reading.
    pub clipped: bool,
}

#[derive(Debug, Clone)]
pub struct StereoMeter {
    peak: [f32; 2],
    ms: [f64; 2],
    clipped: bool,
    rms_coeff: f64,
}

impl StereoMeter {
    pub fn new(sample_rate: u32) -> Self {
        let window_s = 0.3;
        Self { peak: [0.0; 2], ms: [0.0; 2], clipped: false, rms_coeff: (-1.0 / (window_s * sample_rate as f64)).exp() }
    }

    pub fn process(&mut self, buf: &[f32]) {
        let k = self.rms_coeff;
        let [mut pl, mut pr] = self.peak;
        let [mut ml, mut mr] = self.ms;
        for frame in buf.chunks_exact(2) {
            let (l, r) = (frame[0], frame[1]);
            pl = pl.max(l.abs());
            pr = pr.max(r.abs());
            ml = (l as f64) * (l as f64) + k * (ml - (l as f64) * (l as f64));
            mr = (r as f64) * (r as f64) + k * (mr - (r as f64) * (r as f64));
        }
        if pl >= 1.0 || pr >= 1.0 {
            self.clipped = true;
        }
        self.peak = [pl, pr];
        self.ms = [crate::flush_denormal(ml), crate::flush_denormal(mr)];
    }

    /// Record silence (used when a source is muted or absent), letting RMS decay.
    pub fn process_silence(&mut self, frames: usize) {
        let decay = self.rms_coeff.powi(frames as i32);
        self.ms = [crate::flush_denormal(self.ms[0] * decay), crate::flush_denormal(self.ms[1] * decay)];
    }

    /// Read and reset the peak/clip accumulators.
    pub fn take(&mut self) -> MeterReading {
        let r = MeterReading {
            peak: self.peak,
            rms: [self.ms[0].sqrt() as f32, self.ms[1].sqrt() as f32],
            clipped: self.clipped,
        };
        self.peak = [0.0; 2];
        self.clipped = false;
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sine_rms_is_peak_over_sqrt2() {
        let mut m = StereoMeter::new(48_000);
        let buf: Vec<f32> = (0..96_000)
            .flat_map(|i| {
                let v = (i as f32 * 2.0 * std::f32::consts::PI * 1000.0 / 48_000.0).sin() * 0.5;
                [v, -v]
            })
            .collect();
        m.process(&buf);
        let r = m.take();
        assert!((r.peak[0] - 0.5).abs() < 1e-3);
        assert!((r.rms[0] - 0.5 / 2f32.sqrt()).abs() < 5e-3);
        assert!(!r.clipped);
        assert_eq!(m.take().peak, [0.0, 0.0]);
    }

    #[test]
    fn clip_detected() {
        let mut m = StereoMeter::new(48_000);
        m.process(&[0.1, 1.2, 0.0, 0.0]);
        assert!(m.take().clipped);
    }
}
