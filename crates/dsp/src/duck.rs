//! Ducking: turn a signal down while a key signal (another strip or bus) is
//! active, e.g. music under the microphone. Unlike sidechain compression the
//! cut is a fixed amount, and a hold time bridges the pauses between words so
//! the music doesn't pump.

use crate::dynamics::time_coeff;
use crate::smooth::db_to_lin;

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct DuckerParams {
    /// The key counts as active above this level (peak, dBFS).
    pub threshold_db: f32,
    /// How far the signal is turned down while the key is active.
    pub amount_db: f32,
    pub attack_ms: f32,
    /// Stays down this long after the key drops below the threshold.
    pub hold_ms: f32,
    pub release_ms: f32,
}

impl Default for DuckerParams {
    fn default() -> Self {
        Self { threshold_db: -40.0, amount_db: 12.0, attack_ms: 20.0, hold_ms: 300.0, release_ms: 800.0 }
    }
}

/// Decay of the key's peak detector: short, so the hold time (not the
/// detector) decides how long the cut lasts.
const DETECTOR_MS: f32 = 10.0;

#[derive(Debug, Clone)]
pub struct Ducker {
    p: DuckerParams,
    sr: f32,
    /// Key peak envelope, linear.
    env: f32,
    env_rel: f32,
    threshold: f32,
    att: f32,
    rel: f32,
    hold: u32,
    hold_left: u32,
    gain_db: f32,
    gain_lin: f32,
    max_red_db: f32,
    /// Loudest key level since the last read (meters).
    max_key: f32,
}

impl Ducker {
    pub fn new(sample_rate: u32, p: DuckerParams) -> Self {
        let sr = sample_rate as f32;
        let mut d = Self {
            p,
            sr,
            env: 0.0,
            env_rel: time_coeff(DETECTOR_MS, sr),
            threshold: 0.0,
            att: 0.0,
            rel: 0.0,
            hold: 0,
            hold_left: 0,
            gain_db: 0.0,
            gain_lin: 1.0,
            max_red_db: 0.0,
            max_key: 0.0,
        };
        d.set_params(p);
        d
    }

    pub fn set_params(&mut self, p: DuckerParams) {
        let p = DuckerParams {
            threshold_db: p.threshold_db.clamp(-90.0, 0.0),
            amount_db: p.amount_db.abs().min(60.0),
            attack_ms: p.attack_ms.clamp(0.0, 1000.0),
            hold_ms: p.hold_ms.clamp(0.0, 10_000.0),
            release_ms: p.release_ms.clamp(1.0, 10_000.0),
        };
        self.p = p;
        self.threshold = db_to_lin(p.threshold_db);
        self.att = time_coeff(p.attack_ms, self.sr);
        self.rel = time_coeff(p.release_ms, self.sr);
        self.hold = (p.hold_ms * 0.001 * self.sr) as u32;
    }

    /// Process `io` with `key` (interleaved stereo, at least as long as
    /// `io`). No key counts as silence: the signal comes back up.
    pub fn process_stereo_keyed(&mut self, io: &mut [f32], key: Option<&[f32]>) {
        if key.is_none() && self.gain_db == 0.0 {
            self.env = 0.0;
            self.hold_left = 0;
            return;
        }
        let depth = -self.p.amount_db;
        for (i, f) in io.chunks_exact_mut(2).enumerate() {
            let k = key.map_or(0.0, |k| k[2 * i].abs().max(k[2 * i + 1].abs()));
            self.env = if k > self.env { k } else { k + self.env_rel * (self.env - k) };
            self.max_key = self.max_key.max(self.env);
            let target = if self.env > self.threshold {
                self.hold_left = self.hold;
                depth
            } else if self.hold_left > 0 {
                self.hold_left -= 1;
                depth
            } else {
                0.0
            };
            if self.gain_db != target {
                let c = if target < self.gain_db { self.att } else { self.rel };
                self.gain_db = target + c * (self.gain_db - target);
                if (self.gain_db - target).abs() < 1e-3 {
                    self.gain_db = target;
                }
                self.gain_lin = db_to_lin(self.gain_db);
                self.max_red_db = self.max_red_db.min(self.gain_db);
            }
            f[0] *= self.gain_lin;
            f[1] *= self.gain_lin;
        }
    }

    /// Current cut in dB (negative or zero).
    pub fn gain_db(&self) -> f32 {
        self.gain_db
    }

    /// Loudest key level since the last call (dBFS), then reset.
    pub fn take_key_db(&mut self) -> f32 {
        let v = crate::smooth::lin_to_db(self.max_key);
        self.max_key = 0.0;
        v
    }

    /// Deepest cut since the last call, for the gain-reduction meter.
    pub fn take_reduction_db(&mut self) -> f32 {
        let v = self.max_red_db;
        self.max_red_db = self.gain_db;
        v
    }

    pub fn reset(&mut self) {
        self.env = 0.0;
        self.hold_left = 0;
        self.gain_db = 0.0;
        self.gain_lin = 1.0;
        self.max_red_db = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smooth::lin_to_db;

    fn tone(amp: f32, frames: usize) -> Vec<f32> {
        (0..frames).flat_map(|i| { let v = (std::f32::consts::TAU * 300.0 * i as f32 / 48_000.0).sin() * amp; [v, v] }).collect()
    }

    /// Gain applied to a constant signal at frame `i`.
    fn gain_at(out: &[f32], i: usize) -> f32 {
        lin_to_db(out[2 * i] / 0.5)
    }

    #[test]
    fn ducks_by_the_amount_while_the_key_is_active_then_holds_and_releases() {
        let p = DuckerParams::default(); // -40 dB threshold, 12 dB, 20 ms attack, 300 ms hold, 800 ms release
        let mut d = Ducker::new(48_000, p);
        // 1 s of key at -20 dBFS, then 4 s of silence.
        let mut key = tone(0.1, 48_000);
        key.resize(2 * 48_000 * 5, 0.0);
        let mut io = vec![0.5f32; key.len()];
        d.process_stereo_keyed(&mut io, Some(&key));
        assert!(gain_at(&io, 0) > -0.1, "starts at unity");
        assert!((gain_at(&io, 960) + 12.0 * (1.0 - (-1.0f32).exp())).abs() < 0.3, "one attack time in: {}", gain_at(&io, 960));
        assert!((gain_at(&io, 9_600) + 12.0).abs() < 0.01, "down 12 dB after 200 ms: {}", gain_at(&io, 9_600));
        assert!((gain_at(&io, 47_000) + 12.0).abs() < 0.01, "stays down while the key is active");
        // The key stops at 1 s: held for 300 ms (plus the detector's decay).
        assert!((gain_at(&io, 48_000 + 13_000) + 12.0).abs() < 0.01, "still down 270 ms after: {}", gain_at(&io, 61_000));
        assert!(gain_at(&io, 48_000 + 48_000) > -6.0, "coming back 1 s after");
        assert!(gain_at(&io, io.len() / 2 - 1) > -0.2, "nearly back to unity 4 s after: {}", gain_at(&io, io.len() / 2 - 1));
        assert!(d.take_reduction_db() < -11.9);
    }

    #[test]
    fn a_quiet_key_or_no_key_leaves_the_signal_alone() {
        let mut d = Ducker::new(48_000, DuckerParams::default());
        let key = tone(db_to_lin(-50.0), 24_000);
        let mut io = vec![0.5f32; key.len()];
        d.process_stereo_keyed(&mut io, Some(&key));
        assert!(io.iter().all(|&x| x == 0.5), "below the threshold: untouched");
        let mut io = vec![0.5f32; 2000];
        d.process_stereo_keyed(&mut io, None);
        assert!(io.iter().all(|&x| x == 0.5));
        assert_eq!(d.take_reduction_db(), 0.0);
    }

    #[test]
    fn losing_the_key_while_ducked_comes_back_smoothly() {
        let mut d = Ducker::new(48_000, DuckerParams { hold_ms: 0.0, release_ms: 100.0, ..Default::default() });
        let key = tone(0.5, 4_800);
        let mut io = vec![0.5f32; key.len()];
        d.process_stereo_keyed(&mut io, Some(&key));
        assert!(d.gain_db() < -11.0);
        let mut io = vec![0.5f32; 2 * 48_000];
        d.process_stereo_keyed(&mut io, None);
        let steps = io.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(steps < 0.01, "no jump: {steps}");
        assert!(gain_at(&io, 47_999) > -0.01);
    }
}
