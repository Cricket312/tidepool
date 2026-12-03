//! Gain conversion and click-free parameter smoothing.

/// Decibels to linear amplitude. Values at or below -144 dB return 0.
#[inline]
pub fn db_to_lin(db: f32) -> f32 {
    if db <= -144.0 {
        0.0
    } else {
        10.0f32.powf(db / 20.0)
    }
}

/// Linear amplitude to decibels, floored at -144 dB.
#[inline]
pub fn lin_to_db(lin: f32) -> f32 {
    if lin <= 6.3e-8 {
        -144.0
    } else {
        20.0 * lin.log10()
    }
}

/// Smooths a linear gain towards a target with a linear ramp of fixed length.
///
/// A linear ramp (rather than exponential) reaches the target exactly, so the
/// smoother can report `is_settled()` and the caller can skip per-sample work
/// once the gain stops moving.
#[derive(Debug, Clone)]
pub struct GainSmoother {
    current: f32,
    target: f32,
    step: f32,
    remaining: u32,
    ramp_len: u32,
}

impl GainSmoother {
    /// `ramp_ms` is how long a full transition takes. 10–20 ms removes zipper
    /// noise and clicks without making faders feel sluggish.
    pub fn new(initial: f32, sample_rate: u32, ramp_ms: f32) -> Self {
        let ramp_len = ((sample_rate as f32 * ramp_ms / 1000.0).round() as u32).max(1);
        Self { current: initial, target: initial, step: 0.0, remaining: 0, ramp_len }
    }

    pub fn set_target(&mut self, target: f32) {
        if (target - self.target).abs() < f32::EPSILON && self.remaining == 0 {
            return;
        }
        self.target = target;
        self.remaining = self.ramp_len;
        self.step = (target - self.current) / self.ramp_len as f32;
    }

    /// Jump straight to `value` (used when a strip is first created).
    pub fn reset(&mut self, value: f32) {
        self.current = value;
        self.target = value;
        self.remaining = 0;
        self.step = 0.0;
    }

    #[inline]
    pub fn is_settled(&self) -> bool {
        self.remaining == 0
    }

    #[inline]
    pub fn current(&self) -> f32 {
        self.current
    }

    #[inline]
    pub fn target(&self) -> f32 {
        self.target
    }

    /// Advance one sample and return the gain for it.
    #[inline]
    pub fn next(&mut self) -> f32 {
        if self.remaining > 0 {
            self.remaining -= 1;
            if self.remaining == 0 {
                self.current = self.target;
            } else {
                self.current += self.step;
            }
        }
        self.current
    }

    /// Multiply an interleaved buffer of `channels` channels by the
    /// (possibly ramping) gain.
    pub fn apply_interleaved(&mut self, buf: &mut [f32], channels: usize) {
        if channels == 2 {
            return self.apply_stereo(buf);
        }
        if self.is_settled() {
            let g = self.current;
            if g != 1.0 {
                buf.iter_mut().for_each(|s| *s *= g);
            }
            return;
        }
        for frame in buf.chunks_exact_mut(channels.max(1)) {
            let g = self.next();
            frame.iter_mut().for_each(|s| *s *= g);
        }
    }

    /// Multiply an interleaved stereo buffer by the (possibly ramping) gain.
    pub fn apply_stereo(&mut self, buf: &mut [f32]) {
        if self.is_settled() {
            let g = self.current;
            if g == 1.0 {
                return;
            }
            for s in buf.iter_mut() {
                *s *= g;
            }
            return;
        }
        for frame in buf.chunks_exact_mut(2) {
            let g = self.next();
            frame[0] *= g;
            frame[1] *= g;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_round_trip() {
        for db in [-60.0f32, -12.0, -6.0, 0.0, 6.0, 12.0] {
            assert!((lin_to_db(db_to_lin(db)) - db).abs() < 1e-3);
        }
        assert_eq!(db_to_lin(-200.0), 0.0);
    }

    #[test]
    fn smoother_reaches_target_exactly() {
        let mut s = GainSmoother::new(0.0, 48_000, 10.0);
        s.set_target(1.0);
        for _ in 0..480 {
            s.next();
        }
        assert!(s.is_settled());
        assert_eq!(s.current(), 1.0);
    }

    #[test]
    fn smoother_is_monotonic() {
        let mut s = GainSmoother::new(1.0, 48_000, 5.0);
        s.set_target(0.25);
        let mut prev = 1.0;
        while !s.is_settled() {
            let g = s.next();
            assert!(g <= prev + 1e-7);
            prev = g;
        }
    }
}
