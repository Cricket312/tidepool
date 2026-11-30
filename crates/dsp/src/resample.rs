//! Drift-compensating fractional resampler.
//!
//! Each audio device runs on its own hardware clock. Even at the same nominal
//! rate (say 48 kHz), a USB mic and a sound card drift apart by tens of ppm,
//! which makes a ring buffer between them slowly overflow or run dry. This
//! module reads from such a ring buffer at a ratio very close to 1.0 that a
//! controller adjusts to keep the buffer at its target fill level.
//!
//! Interpolation is 4-point cubic (Catmull-Rom/Hermite). At ratios within
//! ±0.5 % of unity its error is far below audibility. Real rate changes
//! (e.g. a 48 kHz cable and a 44.1 kHz engine) use the windowed-sinc
//! resampler in `sinc.rs` instead; see ARCHITECTURE.md.

/// Proportional-integral controller turning buffer fill error into a ratio.
///
/// Loop model, in units of frames: the fill error `e` changes at
/// `drift - dev`, and `dev = kp*e + ki*∫e`. That gives `e'' + kp*e' + ki*e = 0`,
/// a second-order system with natural frequency `sqrt(ki)` and damping
/// `kp / (2*sqrt(ki))`. Gains are chosen for critical damping at a slow loop
/// frequency so that period-sized fill jitter (capture devices deliver audio
/// in ~10 ms packets) turns into an inaudibly small, slow ratio wobble.
#[derive(Debug, Clone)]
pub struct DriftController {
    target_fill: f64,
    integral: f64,
    kp: f64,
    ki: f64,
    max_dev: f64,
    integral_limit: f64,
    smoothed_fill: f64,
    /// Fill smoothing time constant, in frames.
    fill_tau: f64,
}

impl DriftController {
    /// Loop natural frequency in rad/s (~21 s period).
    const LOOP_RAD_PER_S: f64 = 0.3;
    /// Fill smoothing time constant in seconds (10x faster than the loop).
    const FILL_TAU_S: f64 = 0.3;

    /// `target_fill` in frames. The ratio stays within 1 ± 0.5 %.
    pub fn new(target_fill: usize, sample_rate: u32) -> Self {
        let sr = sample_rate as f64;
        let w = Self::LOOP_RAD_PER_S / sr; // rad per frame
        let ki = w * w;
        let max_dev = 0.005;
        Self {
            target_fill: target_fill as f64,
            integral: 0.0,
            kp: 2.0 * w,
            ki,
            max_dev,
            integral_limit: max_dev / ki,
            smoothed_fill: target_fill as f64,
            fill_tau: Self::FILL_TAU_S * sr,
        }
    }

    pub fn target_fill(&self) -> usize {
        self.target_fill as usize
    }

    pub fn set_target_fill(&mut self, frames: usize) {
        self.target_fill = frames as f64;
        self.integral = 0.0;
    }

    /// Call once per output block with the buffer fill and return the read
    /// ratio: > 1 consumes input faster (buffer too full), < 1 slower.
    ///
    /// `fill_frames` should be the *time-interpolated* fill (see
    /// [`interpolated_fill`]), not the raw ring buffer length. The raw length
    /// jumps by a whole capture packet whenever a packet lands, and sampling
    /// those jumps at the output block rate aliases into slow beat patterns
    /// that no reasonable filter removes.
    pub fn update(&mut self, fill_frames: f64, block_frames: usize) -> f64 {
        // Residual jitter (timestamp noise, scheduling) is smoothed first.
        let a = (block_frames as f64 / self.fill_tau).min(1.0);
        self.smoothed_fill += a * (fill_frames - self.smoothed_fill);
        let err = self.smoothed_fill - self.target_fill;
        self.integral =
            (self.integral + err * block_frames as f64).clamp(-self.integral_limit, self.integral_limit);
        let dev = (self.kp * err + self.ki * self.integral).clamp(-self.max_dev, self.max_dev);
        1.0 + dev
    }

    pub fn reset(&mut self) {
        self.integral = 0.0;
        self.smoothed_fill = self.target_fill;
    }
}

/// Estimate a ring buffer's fill as if the producer wrote continuously.
///
/// - `raw_fill`: frames currently in the buffer.
/// - `secs_since_write`: time since the producer's last write landed.
/// - `producer_rate`: the producer's nominal sample rate.
/// - `max_extrapolate`: cap, normally one capture packet, so a stalled
///   device doesn't make the buffer look ever fuller.
pub fn interpolated_fill(raw_fill: usize, secs_since_write: f64, producer_rate: f64, max_extrapolate: f64) -> f64 {
    raw_fill as f64 + (secs_since_write.max(0.0) * producer_rate).min(max_extrapolate)
}

/// Stereo cubic interpolator that pulls frames on demand from a source.
#[derive(Debug, Clone)]
pub struct DriftResampler {
    /// Last four input frames: history[0] is oldest.
    history: [[f32; 2]; 4],
    /// Fractional read position between history[1] and history[2], in [0, 1).
    frac: f64,
}

impl Default for DriftResampler {
    fn default() -> Self {
        Self::new()
    }
}

impl DriftResampler {
    pub fn new() -> Self {
        // frac starts at 1.0 so the very first output frame pulls an input frame.
        Self { history: [[0.0; 2]; 4], frac: 1.0 }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    #[inline(always)]
    fn cubic(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
        // Catmull-Rom spline.
        let a = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
        let b = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
        let c = -0.5 * y0 + 0.5 * y2;
        ((a * t + b) * t + c) * t + y1
    }

    /// Fill `out` (interleaved stereo) at `ratio` input frames per output frame.
    /// `pull` is called for each new input frame needed and returns `None` when
    /// the source is empty; the last frame is then held at reduced level,
    /// fading to silence so an underrun doesn't produce a hard click.
    ///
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
                        let last = self.history[3];
                        [last[0] * 0.9, last[1] * 0.9]
                    }
                };
                self.history = [self.history[1], self.history[2], self.history[3], next];
            }
            let t = self.frac as f32;
            let h = &self.history;
            frame[0] = Self::cubic(h[0][0], h[1][0], h[2][0], h[3][0], t);
            frame[1] = Self::cubic(h[0][1], h[1][1], h[2][1], h[3][1], t);
            self.frac += ratio;
        }
        consumed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unity_ratio_is_a_pure_delay() {
        let input: Vec<[f32; 2]> = (0..64).map(|i| [i as f32, -(i as f32)]).collect();
        let mut it = input.iter().copied();
        let mut r = DriftResampler::new();
        let mut out = vec![0.0f32; 2 * 60];
        let used = r.process(&mut out, 1.0, || it.next());
        assert_eq!(used, 60);
        // Output lags the input by two frames (history alignment), values exact.
        for i in 4..60 {
            assert!((out[2 * i] - (i as f32 - 2.0)).abs() < 1e-5);
        }
    }

    #[test]
    fn ratio_controls_consumption() {
        let mut r = DriftResampler::new();
        let mut out = vec![0.0f32; 2 * 10_000];
        let used = r.process(&mut out, 1.001, || Some([0.0, 0.0]));
        assert!((used as i64 - 10_010).abs() <= 2, "used {used}");
    }

    #[test]
    fn controller_pushes_towards_target() {
        let mut c = DriftController::new(480, 48_000);
        let mut ratio = 1.0;
        for _ in 0..500 {
            ratio = c.update(960.0, 480);
        }
        assert!(ratio > 1.0, "too-full buffer should be consumed faster");
        let mut c = DriftController::new(480, 48_000);
        for _ in 0..500 {
            ratio = c.update(100.0, 480);
        }
        assert!(ratio < 1.0);
    }

    /// Simulate a capture device whose clock runs `ppm` fast (or slow),
    /// delivering audio in 10 ms packets at its own (continuous) times, feeding
    /// a ring buffer that a 48 kHz output drains in 5 ms blocks through the
    /// resampler. Returns the final fill error and the ratio's peak-to-peak
    /// wobble over the last minute.
    fn simulate(ppm: f64, start_fill: usize, seconds: usize) -> (i64, f64) {
        use std::collections::VecDeque;
        let sr = 48_000u32;
        let block = 240usize; // 5 ms output blocks
        let packet = 480usize; // 10 ms capture packets
        let target = 960usize;
        let mut buf: VecDeque<[f32; 2]> = VecDeque::new();
        for _ in 0..start_fill {
            buf.push_back([0.0, 0.0]);
        }
        let mut ctl = DriftController::new(target, sr);
        let mut rs = DriftResampler::new();
        let mut out = vec![0.0f32; block * 2];
        // Real time between capture packets as seen by the output clock.
        let packet_period = packet as f64 / (sr as f64 * (1.0 + ppm * 1e-6));
        let mut next_packet = packet_period;
        let mut last_write = 0.0;
        let blocks = seconds * sr as usize / block;
        let last_minute = blocks.saturating_sub(60 * sr as usize / block);
        let (mut lo, mut hi) = (f64::MAX, f64::MIN);
        for i in 0..blocks {
            let now = (i * block) as f64 / sr as f64;
            while next_packet <= now {
                for _ in 0..packet {
                    buf.push_back([0.1, 0.1]);
                }
                last_write = next_packet;
                next_packet += packet_period;
            }
            let fill = interpolated_fill(buf.len(), now - last_write, sr as f64, packet as f64);
            let ratio = ctl.update(fill, block);
            rs.process(&mut out, ratio, || buf.pop_front());
            if i >= last_minute {
                lo = lo.min(ratio);
                hi = hi.max(ratio);
            }
        }
        (buf.len() as i64 - target as i64, hi - lo)
    }

    /// The fill level must settle near the target instead of drifting without
    /// bound, for clocks that are fast or slow, starting from a bad fill.
    #[test]
    fn closed_loop_tracks_clock_drift() {
        for (ppm, start) in [(60.0, 960), (-80.0, 960), (100.0, 200), (-100.0, 2000)] {
            let (err, wobble) = simulate(ppm, start, 300);
            // Packets add up to one packet (480 frames) of sawtooth to the fill.
            assert!(err.abs() <= 600, "ppm {ppm} start {start}: fill error {err}");
            // Wobble of 1e-3 would be ~1.7 cents of slow pitch movement; aim lower.
            assert!(wobble < 5e-4, "ppm {ppm}: ratio wobble {wobble}");
        }
    }
}
