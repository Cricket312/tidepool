//! Time-based effects: delay (echo), reverb and pitch shifting. Delay and
//! reverb output only the effect ("wet"): the effect chain's wet/dry mix
//! blends them with the original. Allocation only in `new`.

use crate::flush_denormal;

// ---------------- Delay ----------------

pub const MAX_DELAY_MS: f32 = 2000.0;

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct DelayParams {
    pub time_ms: f32,
    /// Share of each echo fed back into the next (0..95 %).
    pub feedback_pct: f32,
    /// Echoes get darker: a low-pass in the feedback path.
    pub high_cut_hz: f32,
    /// Echoes alternate between left and right.
    pub ping_pong: bool,
}

impl Default for DelayParams {
    fn default() -> Self {
        Self { time_ms: 300.0, feedback_pct: 35.0, high_cut_hz: 8000.0, ping_pong: false }
    }
}

#[derive(Debug, Clone)]
pub struct Echo {
    sr: f32,
    buf: Vec<[f32; 2]>,
    pos: usize,
    d: usize,
    fb: f32,
    lp_a: f32,
    lp: [f32; 2],
    ping_pong: bool,
}

impl Echo {
    pub fn new(sample_rate: u32, p: DelayParams) -> Self {
        let cap = (MAX_DELAY_MS * 0.001 * sample_rate as f32).ceil() as usize + 1;
        let mut e = Self { sr: sample_rate as f32, buf: vec![[0.0; 2]; cap], pos: 0, d: 1, fb: 0.0, lp_a: 1.0, lp: [0.0; 2], ping_pong: false };
        e.set_params(p);
        e
    }

    pub fn set_params(&mut self, p: DelayParams) {
        self.d = ((p.time_ms.clamp(1.0, MAX_DELAY_MS) * 0.001 * self.sr).round() as usize).clamp(1, self.buf.len() - 1);
        self.fb = p.feedback_pct.clamp(0.0, 95.0) / 100.0;
        let fc = p.high_cut_hz.clamp(200.0, self.sr * 0.45);
        self.lp_a = 1.0 - (-std::f32::consts::TAU * fc / self.sr).exp();
        self.ping_pong = p.ping_pong;
    }

    pub fn process_stereo(&mut self, io: &mut [f32]) {
        let n = self.buf.len();
        for f in io.chunks_exact_mut(2) {
            let tap = self.buf[(self.pos + n - self.d) % n];
            for c in 0..2 {
                self.lp[c] += self.lp_a * (tap[c] - self.lp[c]);
                self.lp[c] = flush_denormal(self.lp[c] as f64) as f32;
            }
            let write = if self.ping_pong {
                // Input enters on the left; each echo crosses to the other side.
                [0.5 * (f[0] + f[1]) + self.fb * self.lp[1], self.fb * self.lp[0]]
            } else {
                [f[0] + self.fb * self.lp[0], f[1] + self.fb * self.lp[1]]
            };
            self.buf[self.pos] = write;
            self.pos = (self.pos + 1) % n;
            f[0] = tap[0];
            f[1] = tap[1];
        }
    }

    pub fn reset(&mut self) {
        self.buf.iter_mut().for_each(|x| *x = [0.0; 2]);
        self.lp = [0.0; 2];
    }
}

// ---------------- Reverb ----------------

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct ReverbParams {
    /// Room size, 0..100 %.
    pub size_pct: f32,
    /// High-frequency damping, 0..100 %.
    pub damping_pct: f32,
    /// Stereo width of the reverb, 0..100 %.
    pub width_pct: f32,
    pub pre_delay_ms: f32,
}

impl Default for ReverbParams {
    fn default() -> Self {
        Self { size_pct: 60.0, damping_pct: 40.0, width_pct: 100.0, pre_delay_ms: 10.0 }
    }
}

const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASSES: [usize; 4] = [556, 441, 341, 225];
const SPREAD: usize = 23;
pub const MAX_PRE_DELAY_MS: f32 = 100.0;

#[derive(Debug, Clone)]
struct Comb {
    buf: Vec<f32>,
    i: usize,
    store: f32,
}

impl Comb {
    #[inline]
    fn tick(&mut self, x: f32, feedback: f32, damp: f32) -> f32 {
        let out = self.buf[self.i];
        self.store = flush_denormal((out * (1.0 - damp) + self.store * damp) as f64) as f32;
        self.buf[self.i] = x + self.store * feedback;
        self.i = (self.i + 1) % self.buf.len();
        out
    }
}

#[derive(Debug, Clone)]
struct Allpass {
    buf: Vec<f32>,
    i: usize,
}

impl Allpass {
    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let b = self.buf[self.i];
        self.buf[self.i] = flush_denormal((x + b * 0.5) as f64) as f32;
        self.i = (self.i + 1) % self.buf.len();
        b - x
    }
}

/// Schroeder-Moorer reverb in the Freeverb layout (8 parallel damped combs,
/// 4 series all-passes per side, the right side's lengths offset), with the
/// delay lengths scaled to the sample rate. Output is wet only.
#[derive(Debug, Clone)]
pub struct Reverb {
    sr: f32,
    combs: [Vec<Comb>; 2],
    allpasses: [Vec<Allpass>; 2],
    feedback: f32,
    damp: f32,
    wet1: f32,
    wet2: f32,
    pre: Vec<f32>,
    pre_pos: usize,
    pre_d: usize,
}

impl Reverb {
    pub fn new(sample_rate: u32, p: ReverbParams) -> Self {
        let sr = sample_rate as f32;
        let scale = |n: usize| ((n as f32 * sr / 44_100.0).round() as usize).max(1);
        let combs = [0, SPREAD].map(|off| COMBS.iter().map(|&n| Comb { buf: vec![0.0; scale(n + off)], i: 0, store: 0.0 }).collect());
        let allpasses = [0, SPREAD].map(|off| ALLPASSES.iter().map(|&n| Allpass { buf: vec![0.0; scale(n + off)], i: 0 }).collect());
        let pre = vec![0.0; (MAX_PRE_DELAY_MS * 0.001 * sr).ceil() as usize + 1];
        let mut r = Self { sr, combs, allpasses, feedback: 0.0, damp: 0.0, wet1: 0.0, wet2: 0.0, pre, pre_pos: 0, pre_d: 0 };
        r.set_params(p);
        r
    }

    pub fn set_params(&mut self, p: ReverbParams) {
        self.feedback = 0.7 + 0.28 * p.size_pct.clamp(0.0, 100.0) / 100.0;
        self.damp = 0.4 * p.damping_pct.clamp(0.0, 100.0) / 100.0;
        let w = p.width_pct.clamp(0.0, 100.0) / 100.0;
        self.wet1 = w / 2.0 + 0.5;
        self.wet2 = (1.0 - w) / 2.0;
        self.pre_d = ((p.pre_delay_ms.clamp(0.0, MAX_PRE_DELAY_MS) * 0.001 * self.sr).round() as usize).min(self.pre.len() - 1);
    }

    pub fn process_stereo(&mut self, io: &mut [f32]) {
        let n = self.pre.len();
        for f in io.chunks_exact_mut(2) {
            self.pre[self.pre_pos] = (f[0] + f[1]) * 0.015;
            let x = self.pre[(self.pre_pos + n - self.pre_d) % n];
            self.pre_pos = (self.pre_pos + 1) % n;
            let mut out = [0.0f32; 2];
            for side in 0..2 {
                let mut acc = 0.0;
                for c in self.combs[side].iter_mut() {
                    acc += c.tick(x, self.feedback, self.damp);
                }
                for a in self.allpasses[side].iter_mut() {
                    acc = a.tick(acc);
                }
                out[side] = acc;
            }
            f[0] = out[0] * self.wet1 + out[1] * self.wet2;
            f[1] = out[1] * self.wet1 + out[0] * self.wet2;
        }
    }

    pub fn reset(&mut self) {
        for side in 0..2 {
            for c in &mut self.combs[side] {
                c.buf.iter_mut().for_each(|x| *x = 0.0);
                c.store = 0.0;
            }
            for a in &mut self.allpasses[side] {
                a.buf.iter_mut().for_each(|x| *x = 0.0);
            }
        }
        self.pre.iter_mut().for_each(|x| *x = 0.0);
    }
}

// ---------------- Pitch shifting ----------------

pub const MAX_PITCH_WINDOW_MS: f32 = 100.0;

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct PitchParams {
    /// -12..+12 semitones (fractions allowed).
    pub semitones: f32,
    /// Grain length: longer is smoother for steady sounds, shorter for speech.
    pub window_ms: f32,
}

impl Default for PitchParams {
    fn default() -> Self {
        Self { semitones: 0.0, window_ms: 50.0 }
    }
}

/// Delay-line pitch shifter: two read taps sweep through a short delay at
/// the pitch ratio, cross-faded with complementary sin² windows. Adds about
/// half a window of delay.
#[derive(Debug, Clone)]
pub struct PitchShifter {
    sr: f32,
    buf: Vec<[f32; 2]>,
    pos: usize,
    w: f32,
    phase: f32,
    step: f32,
}

impl PitchShifter {
    pub fn new(sample_rate: u32, p: PitchParams) -> Self {
        let cap = (MAX_PITCH_WINDOW_MS * 0.001 * sample_rate as f32).ceil() as usize + 4;
        let mut s = Self { sr: sample_rate as f32, buf: vec![[0.0; 2]; cap], pos: 0, w: 1.0, phase: 0.0, step: 0.0 };
        s.set_params(p);
        s
    }

    pub fn set_params(&mut self, p: PitchParams) {
        let ratio = 2f32.powf(p.semitones.clamp(-12.0, 12.0) / 12.0);
        self.w = (p.window_ms.clamp(10.0, MAX_PITCH_WINDOW_MS) * 0.001 * self.sr).min((self.buf.len() - 3) as f32);
        self.step = (1.0 - ratio) / self.w;
    }

    pub fn latency_frames(&self) -> usize {
        (self.w / 2.0) as usize
    }

    #[inline]
    fn read(&self, delay: f32) -> [f32; 2] {
        let n = self.buf.len();
        let d = delay.max(0.0);
        let i = d.floor();
        let frac = d - i;
        let a = self.buf[(self.pos + n - i as usize) % n];
        let b = self.buf[(self.pos + n - i as usize - 1) % n];
        [a[0] + (b[0] - a[0]) * frac, a[1] + (b[1] - a[1]) * frac]
    }

    pub fn process_stereo(&mut self, io: &mut [f32]) {
        let n = self.buf.len();
        for f in io.chunks_exact_mut(2) {
            self.buf[self.pos] = [f[0], f[1]];
            let p2 = (self.phase + 0.5).fract();
            let (a, b) = (self.read(self.phase * self.w), self.read(p2 * self.w));
            let g1 = (std::f32::consts::PI * self.phase).sin().powi(2);
            let g2 = 1.0 - g1;
            f[0] = a[0] * g1 + b[0] * g2;
            f[1] = a[1] * g1 + b[1] * g2;
            self.phase = (self.phase + self.step).rem_euclid(1.0);
            self.pos = (self.pos + 1) % n;
        }
    }

    pub fn reset(&mut self) {
        self.buf.iter_mut().for_each(|x| *x = [0.0; 2]);
        self.phase = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_repeats_at_the_set_time_and_decays() {
        let mut e = Echo::new(48_000, DelayParams { time_ms: 100.0, feedback_pct: 50.0, high_cut_hz: 20_000.0, ping_pong: false });
        let mut buf = vec![0.0f32; 2 * 48_000];
        buf[0] = 1.0;
        buf[1] = 1.0;
        e.process_stereo(&mut buf);
        let at = |ms: usize| buf[2 * ms * 48].abs();
        assert!(at(100) > 0.9, "first echo at 100 ms: {}", at(100));
        assert!((at(200) - 0.5).abs() < 0.08, "second at half: {}", at(200));
        assert!(buf[2 * 4800 + 2..2 * 9600 - 2].iter().all(|x| x.abs() < 1e-3), "nothing in between");
        // Ping-pong: the first echo is left only, the second right only.
        let mut e = Echo::new(48_000, DelayParams { time_ms: 100.0, feedback_pct: 80.0, high_cut_hz: 20_000.0, ping_pong: true });
        let mut buf = vec![0.0f32; 2 * 30_000];
        buf[0] = 1.0;
        buf[1] = 1.0;
        e.process_stereo(&mut buf);
        let (l1, r1) = (buf[2 * 4800], buf[2 * 4800 + 1]);
        let (l2, r2) = (buf[2 * 9600], buf[2 * 9600 + 1]);
        assert!(l1 > 0.5 && r1.abs() < 1e-3 && r2 > 0.3 && l2.abs() < 1e-3, "{l1} {r1} {l2} {r2}");
    }

    #[test]
    fn reverb_tail_grows_with_size_and_dies_away() {
        let tail = |size: f32| {
            let mut r = Reverb::new(48_000, ReverbParams { size_pct: size, pre_delay_ms: 0.0, ..Default::default() });
            let mut buf = vec![0.0f32; 2 * 48_000 * 3];
            buf[0] = 1.0;
            buf[1] = 1.0;
            r.process_stereo(&mut buf);
            let energy = |a: usize, b: usize| buf[2 * a..2 * b].iter().map(|x| x * x).sum::<f32>();
            (energy(4800, 9600), energy(48_000, 52_800), energy(134_400, 139_200), buf.iter().all(|x| x.is_finite()))
        };
        let (small_early, small_1s, _, ok) = tail(20.0);
        let (big_early, big_1s, big_late, ok2) = tail(90.0);
        assert!(ok && ok2);
        assert!(small_early > 0.0 && big_early > 0.0);
        assert!(big_1s > small_1s * 10.0, "a big room rings longer: {big_1s} vs {small_1s}");
        assert!(big_late < big_1s * 0.2, "and still dies away: {big_late} vs {big_1s}");
    }

    #[test]
    fn pitch_shift_moves_the_frequency() {
        // A 440 Hz tone up 12 semitones: the strongest frequency becomes ~880 Hz.
        let mut s = PitchShifter::new(48_000, PitchParams { semitones: 12.0, window_ms: 50.0 });
        let mut buf: Vec<f32> = (0..96_000).flat_map(|i| { let v = (std::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin() * 0.5; [v, v] }).collect();
        s.process_stereo(&mut buf);
        let tail: Vec<f32> = buf[96_000..].iter().step_by(2).copied().collect();
        let mag = |f: f32| {
            let (a, b) = tail.iter().enumerate().fold((0.0f32, 0.0f32), |(a, b), (i, x)| {
                let t = std::f32::consts::TAU * f * i as f32 / 48_000.0;
                (a + x * t.sin(), b + x * t.cos())
            });
            (a * a + b * b).sqrt()
        };
        assert!(mag(880.0) > mag(440.0) * 4.0, "880 Hz dominates: {} vs {}", mag(880.0), mag(440.0));
        // 0 semitones: a plain delay of half a window.
        let mut s = PitchShifter::new(48_000, PitchParams { semitones: 0.0, window_ms: 50.0 });
        assert_eq!(s.latency_frames(), 1200);
        let mut b = vec![0.3f32; 2 * 4000];
        s.process_stereo(&mut b);
        assert!((b[2 * 3999] - 0.3).abs() < 1e-4, "steady input passes at unity");
    }
}
