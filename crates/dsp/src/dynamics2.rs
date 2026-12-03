//! More dynamics: downward expander, lookahead limiter, de-esser and a
//! 3-band compressor. Allocation only in `new`.

use crate::biquad::{Biquad, BiquadCoeffs, FilterKind};
use crate::dynamics::{time_coeff, Compressor, CompressorParams};
use crate::smooth::{db_to_lin, lin_to_db};

// ---------------- Expander ----------------

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct ExpanderParams {
    pub threshold_db: f32,
    /// Below the threshold, each dB down becomes `ratio` dB down.
    pub ratio: f32,
    /// Most attenuation, in dB (positive).
    pub range_db: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
}

impl Default for ExpanderParams {
    fn default() -> Self {
        Self { threshold_db: -40.0, ratio: 2.0, range_db: 20.0, attack_ms: 2.0, release_ms: 150.0 }
    }
}

/// Downward expander: a gentler gate that turns quiet sound down by a ratio.
#[derive(Debug, Clone)]
pub struct Expander {
    p: ExpanderParams,
    sr: f32,
    att: f32,
    rel: f32,
    /// Peak envelope (20 ms decay) so the gain doesn't follow each cycle.
    env: f32,
    env_rel: f32,
    gain_db: f32,
    /// Loudest detector level and deepest gain since the last read (meters).
    max_level: f32,
    min_gain_db: f32,
}

impl Expander {
    pub fn new(sample_rate: u32, p: ExpanderParams) -> Self {
        let sr = sample_rate as f32;
        let mut e = Self { p, sr, att: 0.0, rel: 0.0, env: 0.0, env_rel: time_coeff(20.0, sr), gain_db: 0.0, max_level: 0.0, min_gain_db: 0.0 };
        e.set_params(p);
        e
    }

    pub fn set_params(&mut self, p: ExpanderParams) {
        self.p = p;
        self.att = time_coeff(p.attack_ms.max(0.0), self.sr);
        self.rel = time_coeff(p.release_ms.max(1.0), self.sr);
    }

    /// Static curve: gain in dB for a level in dB.
    pub fn gain_computer(&self, level_db: f32) -> f32 {
        let under = self.p.threshold_db - level_db;
        if under <= 0.0 {
            0.0
        } else {
            (-under * (self.p.ratio.max(1.0) - 1.0)).max(-self.p.range_db.abs())
        }
    }

    pub fn process_stereo(&mut self, buf: &mut [f32]) {
        for f in buf.chunks_exact_mut(2) {
            let peak = f[0].abs().max(f[1].abs());
            self.env = if peak > self.env { peak } else { peak + self.env_rel * (self.env - peak) };
            let target = self.gain_computer(lin_to_db(self.env));
            // Opening (gain rising) is the attack; closing is the release.
            let k = if target > self.gain_db { self.att } else { self.rel };
            self.gain_db = target + k * (self.gain_db - target);
            self.max_level = self.max_level.max(self.env);
            self.min_gain_db = self.min_gain_db.min(self.gain_db);
            let g = db_to_lin(self.gain_db);
            f[0] *= g;
            f[1] *= g;
        }
    }

    /// Loudest detector level since the last call (dBFS), then reset.
    pub fn take_level_db(&mut self) -> f32 {
        let v = lin_to_db(self.max_level);
        self.max_level = 0.0;
        v
    }

    /// Deepest attenuation since the last call (dB, at most 0), then reset.
    pub fn take_reduction_db(&mut self) -> f32 {
        let v = self.min_gain_db;
        self.min_gain_db = self.gain_db;
        v
    }

    pub fn reset(&mut self) {
        self.env = 0.0;
        self.gain_db = 0.0;
    }
}

// ---------------- Lookahead limiter ----------------

/// Longest lookahead.
pub const MAX_LOOKAHEAD_MS: f32 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct LimiterParams {
    pub ceiling_db: f32,
    pub release_ms: f32,
    /// Delay that lets the gain come down before a peak arrives (0..=5 ms).
    pub lookahead_ms: f32,
}

impl Default for LimiterParams {
    fn default() -> Self {
        Self { ceiling_db: -1.0, release_ms: 60.0, lookahead_ms: 1.5 }
    }
}

/// Brickwall limiter with lookahead: the output never exceeds the ceiling,
/// and gain changes are spread over the lookahead (no clicks). Adds
/// `latency_frames` of delay.
#[derive(Debug, Clone)]
pub struct LookaheadLimiter {
    sr: f32,
    ceiling: f32,
    rel: f32,
    l: usize,
    cap: usize,
    /// Delayed audio.
    delay: Vec<[f32; 2]>,
    pos: usize,
    /// Sliding minimum of the needed gain over the last l + 1 samples:
    /// a monotonic queue of (sample index, gain).
    q: Vec<(u64, f32)>,
    q_head: usize,
    q_len: usize,
    n: u64,
    env: f32,
    /// Moving average of the gain over l + 1 samples (smooth attack).
    avg: Vec<f32>,
    avg_sum: f64,
    min_gain: f32,
    /// Loudest input peak since the last read (meters).
    max_level: f32,
}

impl LookaheadLimiter {
    pub fn new(sample_rate: u32, p: LimiterParams) -> Self {
        let sr = sample_rate as f32;
        let cap = (MAX_LOOKAHEAD_MS * 0.001 * sr).ceil() as usize + 2;
        let mut l = Self {
            sr,
            ceiling: 1.0,
            rel: 0.0,
            l: 0,
            cap,
            delay: vec![[0.0; 2]; cap],
            pos: 0,
            q: vec![(0, 1.0); cap],
            q_head: 0,
            q_len: 0,
            n: 0,
            env: 1.0,
            avg: vec![1.0; cap],
            avg_sum: 0.0,
            min_gain: 1.0,
            max_level: 0.0,
        };
        l.set_params(p);
        l
    }

    pub fn set_params(&mut self, p: LimiterParams) {
        self.ceiling = db_to_lin(p.ceiling_db.clamp(-40.0, 0.0));
        self.rel = time_coeff(p.release_ms.max(1.0), self.sr);
        let l = ((p.lookahead_ms.clamp(0.0, MAX_LOOKAHEAD_MS) * 0.001 * self.sr).round() as usize).min(self.cap - 2);
        if l != self.l {
            self.l = l;
            self.reset();
        }
    }

    pub fn latency_frames(&self) -> usize {
        self.l
    }

    pub fn reset(&mut self) {
        self.delay.iter_mut().for_each(|x| *x = [0.0; 2]);
        self.q_len = 0;
        self.env = 1.0;
        self.avg.iter_mut().for_each(|x| *x = 1.0);
        self.avg_sum = (self.l + 1) as f64;
    }

    pub fn process_stereo(&mut self, buf: &mut [f32]) {
        let (l, cap) = (self.l, self.cap);
        let w = (l + 1) as f64;
        for f in buf.chunks_exact_mut(2) {
            let peak = f[0].abs().max(f[1].abs());
            self.max_level = self.max_level.max(peak);
            let need = if peak > self.ceiling { self.ceiling / peak } else { 1.0 };
            // Sliding minimum over the last l + 1 needs.
            while self.q_len > 0 && self.q[(self.q_head + self.q_len - 1) % cap].1 >= need {
                self.q_len -= 1;
            }
            self.q[(self.q_head + self.q_len) % cap] = (self.n, need);
            self.q_len += 1;
            while self.n - self.q[self.q_head].0 > l as u64 {
                self.q_head = (self.q_head + 1) % cap;
                self.q_len -= 1;
            }
            let h = self.q[self.q_head].1;
            // Instant down, smooth release up.
            self.env = h.min(1.0 + self.rel * (self.env - 1.0));
            // Average over l + 1 samples: reaches the minimum just as the peak leaves the delay.
            let slot = (self.n % (l as u64 + 1)) as usize;
            self.avg_sum += (self.env - self.avg[slot]) as f64;
            self.avg[slot] = self.env;
            let g = if l == 0 { self.env } else { (self.avg_sum / w) as f32 };
            // Delay the audio by l.
            self.delay[self.pos] = [f[0], f[1]];
            let out = self.delay[(self.pos + cap - l) % cap];
            self.pos = (self.pos + 1) % cap;
            self.n += 1;
            self.min_gain = self.min_gain.min(g);
            let c = self.ceiling;
            f[0] = (out[0] * g).clamp(-c, c);
            f[1] = (out[1] * g).clamp(-c, c);
        }
    }

    /// Deepest reduction since the last call (dB, <= 0).
    pub fn take_reduction_db(&mut self) -> f32 {
        let v = lin_to_db(self.min_gain);
        self.min_gain = 1.0;
        v
    }

    /// Loudest input since the last call (dBFS), then reset.
    pub fn take_level_db(&mut self) -> f32 {
        let v = lin_to_db(self.max_level);
        self.max_level = 0.0;
        v
    }
}

// ---------------- De-esser ----------------

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct DeEsserParams {
    /// Where sibilance starts (the band above is detected and turned down).
    pub freq_hz: f32,
    pub threshold_db: f32,
    /// Most reduction of the high band, in dB.
    pub range_db: f32,
}

impl Default for DeEsserParams {
    fn default() -> Self {
        Self { freq_hz: 6000.0, threshold_db: -30.0, range_db: 10.0 }
    }
}

/// De-esser as a dynamic high shelf: the band above `freq_hz` is detected,
/// and while it is louder than the threshold a high shelf turns it down.
/// With no reduction the shelf is flat, so the output equals the input.
#[derive(Debug, Clone)]
pub struct DeEsser {
    p: DeEsserParams,
    sr: f64,
    detect: Biquad,
    shelf: Biquad,
    shelf_db: f32,
    env: f32,
    att: f32,
    rel: f32,
    gain_db: f32,
    max_red: f32,
}

/// The shelf is recomputed every this many frames.
const DEESS_STEP: usize = 16;

impl DeEsser {
    pub fn new(sample_rate: u32, p: DeEsserParams) -> Self {
        let sr = sample_rate as f32;
        let mut d = Self {
            p,
            sr: sample_rate as f64,
            detect: Biquad::default(),
            shelf: Biquad::default(),
            shelf_db: 0.0,
            env: 0.0,
            att: time_coeff(0.5, sr),
            rel: time_coeff(60.0, sr),
            gain_db: 0.0,
            max_red: 0.0,
        };
        d.set_params(p);
        d
    }

    fn freq(&self) -> f64 {
        (self.p.freq_hz as f64).clamp(1000.0, self.sr * 0.45)
    }

    pub fn set_params(&mut self, p: DeEsserParams) {
        self.p = p;
        self.detect.set_coeffs(BiquadCoeffs::new(FilterKind::HighPass, self.sr, self.freq(), std::f64::consts::FRAC_1_SQRT_2, 0.0));
        self.set_shelf(self.shelf_db);
    }

    fn set_shelf(&mut self, db: f32) {
        self.shelf_db = db;
        self.shelf.set_coeffs(BiquadCoeffs::new(FilterKind::HighShelf, self.sr, self.freq(), std::f64::consts::FRAC_1_SQRT_2, db as f64));
    }

    pub fn process_stereo(&mut self, buf: &mut [f32]) {
        for block in buf.chunks_mut(DEESS_STEP * 2) {
            for f in block.chunks_exact(2) {
                let mut d = [f[0], f[1]];
                self.detect.process_stereo(&mut d);
                let lvl = d[0].abs().max(d[1].abs());
                let k = if lvl > self.env { self.att } else { self.rel };
                self.env = lvl + k * (self.env - lvl);
            }
            let over = lin_to_db(self.env) - self.p.threshold_db;
            let target = if over > 0.0 { -(over * 0.75).min(self.p.range_db.abs()) } else { 0.0 };
            self.gain_db = target + 0.5 * (self.gain_db - target);
            if (self.gain_db - self.shelf_db).abs() > 0.05 || (self.gain_db == 0.0 && self.shelf_db != 0.0) {
                let g = if self.gain_db > -0.05 { 0.0 } else { self.gain_db };
                self.set_shelf(g);
            }
            self.max_red = self.max_red.min(self.shelf_db);
            if self.shelf_db != 0.0 {
                self.shelf.process_stereo(block);
            }
        }
    }

    pub fn take_reduction_db(&mut self) -> f32 {
        let v = self.max_red;
        self.max_red = 0.0;
        v
    }

    pub fn reset(&mut self) {
        self.detect.reset();
        self.shelf.reset();
        self.env = 0.0;
        self.gain_db = 0.0;
        self.set_shelf(0.0);
    }
}

// ---------------- 3-band compressor ----------------

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct BandComp {
    pub threshold_db: f32,
    pub ratio: f32,
    /// Make-up gain of the band.
    pub gain_db: f32,
}

impl Default for BandComp {
    fn default() -> Self {
        Self { threshold_db: -24.0, ratio: 2.0, gain_db: 0.0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct MultibandParams {
    pub low_hz: f32,
    pub high_hz: f32,
    pub low: BandComp,
    pub mid: BandComp,
    pub high: BandComp,
    pub attack_ms: f32,
    pub release_ms: f32,
}

impl Default for MultibandParams {
    fn default() -> Self {
        Self { low_hz: 200.0, high_hz: 2500.0, low: BandComp::default(), mid: BandComp::default(), high: BandComp::default(), attack_ms: 10.0, release_ms: 150.0 }
    }
}

/// Linkwitz-Riley 4th-order crossover half: two identical Butterworth stages.
#[derive(Debug, Clone, Default)]
struct Lr4 {
    a: Biquad,
    b: Biquad,
}

impl Lr4 {
    fn set(&mut self, kind: FilterKind, sr: f64, f: f64) {
        let c = BiquadCoeffs::new(kind, sr, f, std::f64::consts::FRAC_1_SQRT_2, 0.0);
        self.a.set_coeffs(c);
        self.b.set_coeffs(c);
    }
    fn run(&mut self, buf: &mut [f32]) {
        self.a.process_stereo(buf);
        self.b.process_stereo(buf);
    }
    fn reset(&mut self) {
        self.a.reset();
        self.b.reset();
    }
}

/// Splits into low / mid / high with Linkwitz-Riley crossovers (the bands
/// sum back flat), compresses each, and sums them.
#[derive(Debug, Clone)]
pub struct MultibandCompressor {
    sr: f64,
    lp1: Lr4,
    hp1: Lr4,
    lp2: Lr4,
    hp2: Lr4,
    /// Phase-matches the low band to the mid/high split (LP + HP at f2).
    ap_lp: Lr4,
    ap_hp: Lr4,
    comps: [Compressor; 3],
    gains: [f32; 3],
    bufs: Vec<f32>,
}

const MB_CHUNK: usize = 2048;

impl MultibandCompressor {
    pub fn new(sample_rate: u32, p: MultibandParams) -> Self {
        let c = Compressor::new(sample_rate, CompressorParams::default());
        let mut m = Self {
            sr: sample_rate as f64,
            lp1: Lr4::default(),
            hp1: Lr4::default(),
            lp2: Lr4::default(),
            hp2: Lr4::default(),
            ap_lp: Lr4::default(),
            ap_hp: Lr4::default(),
            comps: [c.clone(), c.clone(), c],
            gains: [1.0; 3],
            bufs: vec![0.0; MB_CHUNK * 2 * 4],
        };
        m.set_params(p);
        m
    }

    pub fn set_params(&mut self, p: MultibandParams) {
        let f1 = (p.low_hz as f64).clamp(20.0, self.sr * 0.2);
        let f2 = (p.high_hz as f64).clamp(f1 * 1.5, self.sr * 0.45);
        self.lp1.set(FilterKind::LowPass, self.sr, f1);
        self.hp1.set(FilterKind::HighPass, self.sr, f1);
        self.lp2.set(FilterKind::LowPass, self.sr, f2);
        self.hp2.set(FilterKind::HighPass, self.sr, f2);
        self.ap_lp.set(FilterKind::LowPass, self.sr, f2);
        self.ap_hp.set(FilterKind::HighPass, self.sr, f2);
        for (i, b) in [p.low, p.mid, p.high].into_iter().enumerate() {
            self.comps[i].set_params(CompressorParams {
                threshold_db: b.threshold_db,
                ratio: b.ratio,
                knee_db: 6.0,
                attack_ms: p.attack_ms,
                release_ms: p.release_ms,
                makeup_db: 0.0,
            });
            self.gains[i] = db_to_lin(b.gain_db);
        }
    }

    pub fn process_stereo(&mut self, buf: &mut [f32]) {
        for chunk in buf.chunks_mut(MB_CHUNK * 2) {
            let n = chunk.len();
            let (low, rest) = self.bufs.split_at_mut(MB_CHUNK * 2);
            let (mid, rest) = rest.split_at_mut(MB_CHUNK * 2);
            let (high, tmp) = rest.split_at_mut(MB_CHUNK * 2);
            let (low, mid, high, tmp) = (&mut low[..n], &mut mid[..n], &mut high[..n], &mut tmp[..n]);
            low.copy_from_slice(chunk);
            self.lp1.run(low);
            mid.copy_from_slice(chunk);
            self.hp1.run(mid); // the rest, split again
            high.copy_from_slice(mid);
            self.lp2.run(mid);
            self.hp2.run(high);
            // Low band through the same phase shift as mid + high.
            tmp.copy_from_slice(low);
            self.ap_lp.run(low);
            self.ap_hp.run(tmp);
            for (a, b) in low.iter_mut().zip(tmp.iter()) {
                *a += b;
            }
            for (i, band) in [low, mid, high].into_iter().enumerate() {
                self.comps[i].process_stereo(band);
            }
            let (low, rest) = self.bufs.split_at(MB_CHUNK * 2);
            let (mid, rest) = rest.split_at(MB_CHUNK * 2);
            let high = &rest[..MB_CHUNK * 2];
            let g = self.gains;
            for (j, o) in chunk.iter_mut().enumerate() {
                *o = low[j] * g[0] + mid[j] * g[1] + high[j] * g[2];
            }
        }
    }

    /// Deepest reduction of any band since the last call.
    pub fn take_reduction_db(&mut self) -> f32 {
        self.comps.iter_mut().map(|c| c.take_max_reduction()).fold(0.0, f32::min)
    }

    pub fn reset(&mut self) {
        for x in [&mut self.lp1, &mut self.hp1, &mut self.lp2, &mut self.hp2, &mut self.ap_lp, &mut self.ap_hp] {
            x.reset();
        }
        self.comps.iter_mut().for_each(|c| c.reset());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, amp: f32, frames: usize) -> Vec<f32> {
        (0..frames).flat_map(|i| { let v = (std::f32::consts::TAU * freq * i as f32 / 48_000.0).sin() * amp; [v, v] }).collect()
    }
    fn peak(b: &[f32]) -> f32 {
        b.iter().fold(0.0, |m, x| m.max(x.abs()))
    }
    fn rms_db(b: &[f32]) -> f32 {
        lin_to_db((b.iter().map(|x| x * x).sum::<f32>() / b.len() as f32).sqrt())
    }

    #[test]
    fn expander_turns_quiet_sound_down_by_the_ratio() {
        let e = Expander::new(48_000, ExpanderParams { threshold_db: -40.0, ratio: 2.0, range_db: 30.0, ..Default::default() });
        assert_eq!(e.gain_computer(-30.0), 0.0);
        assert_eq!(e.gain_computer(-50.0), -10.0, "10 dB under at 2:1 -> 10 dB more");
        assert_eq!(e.gain_computer(-90.0), -30.0, "limited by the range");
        let mut e = Expander::new(48_000, ExpanderParams { threshold_db: -40.0, ratio: 2.0, range_db: 30.0, ..Default::default() });
        let mut quiet = sine(1000.0, db_to_lin(-50.0), 48_000);
        e.process_stereo(&mut quiet);
        assert!((lin_to_db(peak(&quiet[72_000..])) + 60.0).abs() < 1.0, "-50 dB in -> -60 dB out, once the 150 ms release has settled");
    }

    #[test]
    fn limiter_holds_the_ceiling_and_delays_by_the_lookahead() {
        let p = LimiterParams { ceiling_db: -6.0, release_ms: 50.0, lookahead_ms: 1.5 };
        let mut l = LookaheadLimiter::new(48_000, p);
        assert_eq!(l.latency_frames(), 72);
        // Bursts up to +6 dBFS, including single-sample spikes.
        let mut buf: Vec<f32> = (0..48_000).flat_map(|i| {
            let v = (i as f32 * 0.07).sin() * if (i / 4000) % 2 == 0 { 2.0 } else { 0.1 };
            let v = if i % 997 == 0 { 2.0 } else { v };
            [v, -v * 0.5]
        }).collect();
        l.process_stereo(&mut buf);
        let c = db_to_lin(-6.0);
        assert!(buf.iter().all(|x| x.abs() <= c + 1e-6), "never over the ceiling");
        assert!(l.take_reduction_db() < -10.0);
        // Quiet audio passes unchanged, just delayed.
        let mut l = LookaheadLimiter::new(48_000, p);
        let mut q = vec![0.0f32; 400];
        q[0] = 0.25;
        q[1] = 0.25;
        l.process_stereo(&mut q);
        assert_eq!(q[2 * 72], 0.25, "an impulse comes out 72 frames later, unchanged");
    }

    #[test]
    fn limiter_is_smooth_not_clipping() {
        // A loud sine: the limited output must stay a clean sine (gain moves
        // slowly), not a clipped one: little energy at the 3rd harmonic.
        let mut l = LookaheadLimiter::new(48_000, LimiterParams { ceiling_db: -6.0, release_ms: 200.0, lookahead_ms: 3.0 });
        let mut buf = sine(500.0, 1.0, 48_000);
        l.process_stereo(&mut buf);
        let tail: Vec<f32> = buf[48_000..].iter().step_by(2).copied().collect();
        let h = |f: f32| {
            let (s, c) = tail.iter().enumerate().fold((0.0f32, 0.0f32), |(s, c), (i, x)| {
                let t = std::f32::consts::TAU * f * i as f32 / 48_000.0;
                (s + x * t.sin(), c + x * t.cos())
            });
            (s * s + c * c).sqrt()
        };
        assert!(h(1500.0) < h(500.0) * 0.01, "3rd harmonic under -40 dB: {}", h(1500.0) / h(500.0));
    }

    #[test]
    fn deesser_cuts_only_loud_highs() {
        let mut d = DeEsser::new(48_000, DeEsserParams { freq_hz: 5000.0, threshold_db: -30.0, range_db: 12.0 });
        let mut low = sine(300.0, 0.5, 24_000);
        let before = rms_db(&low);
        d.process_stereo(&mut low);
        assert!((rms_db(&low[24_000..]) - before).abs() < 0.3, "low content untouched");
        let mut ess = sine(8000.0, 0.5, 24_000);
        let before = rms_db(&ess);
        d.process_stereo(&mut ess);
        let cut = before - rms_db(&ess[24_000..]);
        assert!(cut > 8.0 && cut < 13.0, "loud 8 kHz turned down by up to the range: {cut}");
        let mut quiet = sine(8000.0, db_to_lin(-50.0), 24_000);
        let before = rms_db(&quiet);
        d.process_stereo(&mut quiet);
        assert!((rms_db(&quiet[24_000..]) - before).abs() < 0.3, "quiet highs untouched");
    }

    #[test]
    fn multiband_sums_flat_and_compresses_one_band() {
        // Ratio 1 everywhere: the split sums back flat at any frequency.
        let flat = MultibandParams {
            low: BandComp { ratio: 1.0, ..Default::default() },
            mid: BandComp { ratio: 1.0, ..Default::default() },
            high: BandComp { ratio: 1.0, ..Default::default() },
            ..Default::default()
        };
        for f in [60.0, 200.0, 800.0, 2500.0, 9000.0] {
            let mut m = MultibandCompressor::new(48_000, flat);
            let mut buf = sine(f, 0.25, 24_000);
            m.process_stereo(&mut buf);
            assert!((rms_db(&buf[24_000..]) - rms_db(&sine(f, 0.25, 1000))).abs() < 0.2, "{f} Hz flat");
        }
        // A loud low tone is compressed by the low band; a high tone isn't.
        let p = MultibandParams { low: BandComp { threshold_db: -30.0, ratio: 4.0, gain_db: 0.0 }, ..flat };
        let mut m = MultibandCompressor::new(48_000, p);
        let mut lo = sine(80.0, 0.5, 48_000);
        m.process_stereo(&mut lo);
        assert!(rms_db(&lo[48_000..]) < rms_db(&sine(80.0, 0.5, 1000)) - 10.0);
        let mut m = MultibandCompressor::new(48_000, p);
        let mut hi = sine(6000.0, 0.5, 48_000);
        m.process_stereo(&mut hi);
        assert!((rms_db(&hi[48_000..]) - rms_db(&sine(6000.0, 0.5, 1000))).abs() < 0.3);
    }
}
