//! Stereo-linked dynamics processors: compressor and noise gate.
//!
//! Both work in the log domain on a stereo-linked peak detector (the louder of
//! the two channels), so the stereo image never shifts.

use crate::smooth::{db_to_lin, lin_to_db};

/// One-pole smoothing coefficient for a time constant in milliseconds.
pub(crate) fn time_coeff(ms: f32, sample_rate: f32) -> f32 {
    if ms <= 0.0 {
        0.0
    } else {
        (-1.0 / (ms * 0.001 * sample_rate)).exp()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct CompressorParams {
    pub threshold_db: f32,
    pub ratio: f32,
    pub knee_db: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub makeup_db: f32,
}

impl Default for CompressorParams {
    fn default() -> Self {
        Self { threshold_db: -18.0, ratio: 3.0, knee_db: 6.0, attack_ms: 10.0, release_ms: 120.0, makeup_db: 0.0 }
    }
}

#[derive(Debug, Clone)]
pub struct Compressor {
    p: CompressorParams,
    sample_rate: f32,
    att: f32,
    rel: f32,
    /// Smoothed gain reduction in dB (<= 0).
    gr_db: f32,
    /// Deepest gain reduction seen since the last `take_max_reduction`.
    max_gr_db: f32,
    /// Loudest detector level (linear peak) since the last `take_level_db`.
    max_level: f32,
}

impl Compressor {
    pub fn new(sample_rate: u32, p: CompressorParams) -> Self {
        let mut c = Self { p, sample_rate: sample_rate as f32, att: 0.0, rel: 0.0, gr_db: 0.0, max_gr_db: 0.0, max_level: 0.0 };
        c.set_params(p);
        c
    }

    pub fn params(&self) -> CompressorParams {
        self.p
    }

    pub fn set_params(&mut self, p: CompressorParams) {
        let p = CompressorParams {
            ratio: p.ratio.clamp(1.0, 100.0),
            knee_db: p.knee_db.clamp(0.0, 24.0),
            attack_ms: p.attack_ms.clamp(0.0, 500.0),
            release_ms: p.release_ms.clamp(1.0, 5000.0),
            ..p
        };
        self.p = p;
        self.att = time_coeff(p.attack_ms, self.sample_rate);
        self.rel = time_coeff(p.release_ms, self.sample_rate);
    }

    /// Static curve: desired gain change in dB for an input level in dB.
    pub fn gain_computer(&self, level_db: f32) -> f32 {
        let CompressorParams { threshold_db: t, ratio: r, knee_db: w, .. } = self.p;
        let over = level_db - t;
        let slope = 1.0 / r - 1.0;
        if w > 0.0 && over.abs() <= w / 2.0 {
            slope * (over + w / 2.0).powi(2) / (2.0 * w)
        } else if over > 0.0 {
            slope * over
        } else {
            0.0
        }
    }

    pub fn process_stereo(&mut self, buf: &mut [f32]) {
        self.run(buf, None);
    }

    /// Sidechain compression: the gain follows `key`'s level (another
    /// signal, interleaved stereo, at least as long as `buf`) instead of the
    /// input's own.
    pub fn process_stereo_keyed(&mut self, buf: &mut [f32], key: &[f32]) {
        self.run(buf, Some(key));
    }

    fn run(&mut self, buf: &mut [f32], key: Option<&[f32]>) {
        let makeup = db_to_lin(self.p.makeup_db);
        for (i, frame) in buf.chunks_exact_mut(2).enumerate() {
            let peak = match key {
                Some(k) => k[2 * i].abs().max(k[2 * i + 1].abs()),
                None => frame[0].abs().max(frame[1].abs()),
            };
            if peak > self.max_level {
                self.max_level = peak;
            }
            let target = self.gain_computer(lin_to_db(peak));
            // Attack when reduction deepens, release when it recovers.
            let k = if target < self.gr_db { self.att } else { self.rel };
            self.gr_db = target + k * (self.gr_db - target);
            if self.gr_db < self.max_gr_db {
                self.max_gr_db = self.gr_db;
            }
            let g = db_to_lin(self.gr_db) * makeup;
            frame[0] *= g;
            frame[1] *= g;
        }
    }

    /// Current gain reduction in dB (negative or zero).
    pub fn gain_reduction_db(&self) -> f32 {
        self.gr_db
    }

    /// Loudest detector level since the last call (dBFS), then reset.
    pub fn take_level_db(&mut self) -> f32 {
        let v = lin_to_db(self.max_level);
        self.max_level = 0.0;
        v
    }

    /// Deepest reduction since the last call, then reset. For meters.
    pub fn take_max_reduction(&mut self) -> f32 {
        let v = self.max_gr_db;
        self.max_gr_db = self.gr_db;
        v
    }

    pub fn reset(&mut self) {
        self.gr_db = 0.0;
        self.max_gr_db = 0.0;
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct NoiseGateParams {
    /// Gate opens above this level.
    pub threshold_db: f32,
    /// Closes this many dB below the threshold (prevents chattering).
    pub hysteresis_db: f32,
    /// Attenuation when closed, as a positive number of dB (e.g. 80 = -80 dB).
    pub range_db: f32,
    pub attack_ms: f32,
    pub hold_ms: f32,
    pub release_ms: f32,
}

impl Default for NoiseGateParams {
    fn default() -> Self {
        Self { threshold_db: -45.0, hysteresis_db: 6.0, range_db: 80.0, attack_ms: 1.0, hold_ms: 80.0, release_ms: 150.0 }
    }
}

#[derive(Debug, Clone)]
pub struct NoiseGate {
    p: NoiseGateParams,
    sample_rate: f32,
    open: bool,
    hold_left: u32,
    hold_len: u32,
    att: f32,
    rel: f32,
    /// Current gain, linear 0..1.
    gain: f32,
    floor: f32,
    /// Loudest detector level and lowest gain since the last read (meters).
    max_level: f32,
    min_gain: f32,
    /// Smoothed detector so single quiet samples inside a waveform don't close it.
    env: f32,
    env_rel: f32,
}

impl NoiseGate {
    pub fn new(sample_rate: u32, p: NoiseGateParams) -> Self {
        let mut g = Self {
            p,
            sample_rate: sample_rate as f32,
            open: false,
            hold_left: 0,
            hold_len: 0,
            att: 0.0,
            rel: 0.0,
            gain: 0.0,
            floor: 0.0,
            env: 0.0,
            env_rel: time_coeff(10.0, sample_rate as f32),
            max_level: 0.0,
            min_gain: 1.0,
        };
        g.set_params(p);
        g.gain = g.floor;
        g
    }

    pub fn params(&self) -> NoiseGateParams {
        self.p
    }

    pub fn set_params(&mut self, p: NoiseGateParams) {
        let p = NoiseGateParams {
            hysteresis_db: p.hysteresis_db.clamp(0.0, 24.0),
            range_db: p.range_db.clamp(0.0, 120.0),
            attack_ms: p.attack_ms.clamp(0.05, 200.0),
            hold_ms: p.hold_ms.clamp(0.0, 2000.0),
            release_ms: p.release_ms.clamp(1.0, 5000.0),
            ..p
        };
        self.p = p;
        self.att = time_coeff(p.attack_ms, self.sample_rate);
        self.rel = time_coeff(p.release_ms, self.sample_rate);
        self.hold_len = (p.hold_ms * 0.001 * self.sample_rate) as u32;
        self.floor = db_to_lin(-p.range_db);
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Current gain applied by the gate, in dB.
    pub fn gain_db(&self) -> f32 {
        lin_to_db(self.gain)
    }

    /// Loudest detector level since the last call (dBFS), then reset.
    pub fn take_level_db(&mut self) -> f32 {
        let v = lin_to_db(self.max_level);
        self.max_level = 0.0;
        v
    }

    /// Deepest attenuation since the last call (dB, at most 0), then reset.
    pub fn take_reduction_db(&mut self) -> f32 {
        let v = lin_to_db(self.min_gain).max(-120.0);
        self.min_gain = self.gain;
        v
    }

    pub fn process_stereo(&mut self, buf: &mut [f32]) {
        let open_lin = db_to_lin(self.p.threshold_db);
        let close_lin = db_to_lin(self.p.threshold_db - self.p.hysteresis_db);
        for frame in buf.chunks_exact_mut(2) {
            let peak = frame[0].abs().max(frame[1].abs());
            self.env = if peak > self.env { peak } else { peak + self.env_rel * (self.env - peak) };

            if self.env >= open_lin {
                self.open = true;
                self.hold_left = self.hold_len;
            } else if self.open && self.env < close_lin {
                if self.hold_left > 0 {
                    self.hold_left -= 1;
                } else {
                    self.open = false;
                }
            }

            let (target, k) = if self.open { (1.0, self.att) } else { (self.floor, self.rel) };
            self.gain = target + k * (self.gain - target);
            self.max_level = self.max_level.max(self.env);
            self.min_gain = self.min_gain.min(self.gain);
            frame[0] *= self.gain;
            frame[1] *= self.gain;
        }
    }

    pub fn reset(&mut self) {
        self.open = false;
        self.hold_left = 0;
        self.gain = self.floor;
        self.env = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(amp: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| {
                let v = (i as f32 * 2.0 * std::f32::consts::PI * 440.0 / 48_000.0).sin() * amp;
                [v, v]
            })
            .collect()
    }

    fn peak(buf: &[f32]) -> f32 {
        buf.iter().fold(0.0f32, |m, x| m.max(x.abs()))
    }

    #[test]
    fn compressor_static_curve() {
        let c = Compressor::new(48_000, CompressorParams { threshold_db: -20.0, ratio: 4.0, knee_db: 0.0, ..Default::default() });
        assert_eq!(c.gain_computer(-30.0), 0.0);
        assert!((c.gain_computer(-12.0) - (-6.0)).abs() < 1e-4); // 8 dB over -> 2 dB out
    }

    #[test]
    fn sidechain_follows_the_key_not_the_input() {
        let p = CompressorParams { threshold_db: -20.0, ratio: 4.0, knee_db: 0.0, attack_ms: 1.0, release_ms: 50.0, makeup_db: 0.0 };
        // Quiet input, loud key (peak -8 dBFS, 12 dB over): cut by 9 dB.
        let mut c = Compressor::new(48_000, p);
        let key = sine(db_to_lin(-8.0), 48_000);
        let mut quiet = sine(db_to_lin(-40.0), 48_000);
        c.process_stereo_keyed(&mut quiet, &key);
        let out_db = lin_to_db(peak(&quiet[48_000..]));
        assert!((out_db - (-49.0)).abs() < 0.5, "-40 dB in, keyed 9 dB down: {out_db}");
        // Loud input, silent key: untouched.
        let mut c = Compressor::new(48_000, p);
        let silent = vec![0.0f32; 48_000 * 2];
        let mut loud = sine(0.9, 48_000);
        let orig = loud.clone();
        c.process_stereo_keyed(&mut loud, &silent);
        assert_eq!(loud, orig);
    }

    #[test]
    fn compressor_reduces_loud_signal() {
        let mut c = Compressor::new(48_000, CompressorParams { threshold_db: -20.0, ratio: 4.0, knee_db: 0.0, attack_ms: 1.0, release_ms: 50.0, makeup_db: 0.0 });
        let mut buf = sine(1.0, 48_000);
        c.process_stereo(&mut buf);
        let tail_peak = peak(&buf[buf.len() / 2..]);
        // 0 dBFS in, 20 dB over threshold at 4:1 -> about -15 dBFS out.
        let out_db = lin_to_db(tail_peak);
        assert!((out_db + 15.0).abs() < 1.5, "out {out_db} dB");
        assert!(c.take_max_reduction() < -10.0);
    }

    #[test]
    fn gate_mutes_quiet_and_passes_loud() {
        let mut g = NoiseGate::new(48_000, NoiseGateParams { threshold_db: -40.0, ..Default::default() });
        let mut quiet = sine(db_to_lin(-60.0), 24_000);
        g.process_stereo(&mut quiet);
        assert!(lin_to_db(peak(&quiet[quiet.len() / 2..])) < -100.0);

        let mut loud = sine(db_to_lin(-10.0), 24_000);
        g.process_stereo(&mut loud);
        assert!((lin_to_db(peak(&loud[loud.len() / 2..])) + 10.0).abs() < 0.5);
        assert!(g.is_open());
    }
}

/// Zero-latency safety limiter for output buses.
///
/// Instant attack on a per-sample peak envelope guarantees the output never
/// exceeds `ceiling`; release is smooth. Inaudible during normal levels and
/// only acts on overs, so it's on by default to protect ears and speakers.
#[derive(Debug, Clone)]
pub struct SafetyLimiter {
    ceiling: f32,
    env: f32,
    rel: f32,
    min_gain: f32,
}

impl SafetyLimiter {
    pub fn new(sample_rate: u32) -> Self {
        Self { ceiling: db_to_lin(-0.3), env: 0.0, rel: time_coeff(80.0, sample_rate as f32), min_gain: 1.0 }
    }

    pub fn process_stereo(&mut self, buf: &mut [f32]) {
        let c = self.ceiling;
        for frame in buf.chunks_exact_mut(2) {
            let peak = frame[0].abs().max(frame[1].abs());
            self.env = if peak > self.env { peak } else { peak + self.rel * (self.env - peak) };
            if self.env > c {
                let g = c / self.env;
                self.min_gain = self.min_gain.min(g);
                frame[0] *= g;
                frame[1] *= g;
            }
        }
        if self.env < 1.0e-9 {
            self.env = 0.0;
        }
    }

    /// Deepest gain reduction since the last call, in dB (<= 0).
    pub fn take_reduction_db(&mut self) -> f32 {
        let v = lin_to_db(self.min_gain);
        self.min_gain = 1.0;
        v
    }
}

#[cfg(test)]
mod limiter_tests {
    use super::*;

    #[test]
    fn never_exceeds_ceiling_and_passes_quiet_audio() {
        let mut l = SafetyLimiter::new(48_000);
        let mut buf: Vec<f32> = (0..4800).flat_map(|i| { let v = (i as f32 * 0.05).sin() * 4.0; [v, -v] }).collect();
        l.process_stereo(&mut buf);
        assert!(buf.iter().all(|x| x.abs() <= db_to_lin(-0.3) + 1e-6));
        assert!(l.take_reduction_db() < -10.0);
        let mut quiet = vec![0.25f32; 512];
        let mut l2 = SafetyLimiter::new(48_000);
        l2.process_stereo(&mut quiet);
        assert!(quiet.iter().all(|&x| x == 0.25));
    }
}
