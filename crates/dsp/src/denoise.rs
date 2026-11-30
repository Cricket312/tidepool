//! Noise suppression, two ways:
//! - **Voice**: RNNoise (Xiph.Org's recurrent neural network, `tidepool-rnnoise`)
//!   for speech. 48 kHz, 10 ms frames, works on the mono mix of both channels
//!   (it is made for a voice). It removes keyboard, fan and room noise
//!   between and under words.
//! - **Steady noise**: a classic spectral suppressor for stationary noise
//!   (hiss, hum, fans) on any source and at any rate, in stereo. It tracks the
//!   noise floor per frequency bin and applies a Wiener gain from a
//!   decision-directed SNR estimate (Ephraim-Malah), which keeps "musical
//!   noise" down.
//!
//! Both process fixed frames, so blocks are re-cut ([`Framing`]): the added
//! delay is the frame's own delay plus as little buffering as the block size
//! allows (none when blocks are a multiple of the frame). `latency_frames`
//! gives the current delay. "Most reduction" limits how far noise is turned
//! down: the processed signal is blended with the original, aligned in time.

use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use tidepool_rnnoise::{DenoiseState, FRAME_SIZE as VOICE_FRAME};

use crate::smooth::db_to_lin;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum DenoiseMode {
    /// RNNoise, for a voice (48 kHz only).
    #[default]
    Voice,
    /// Spectral, for stationary noise; any source, any rate.
    Steady,
}

impl DenoiseMode {
    pub const ALL: [DenoiseMode; 2] = [DenoiseMode::Voice, DenoiseMode::Steady];
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct DenoiseParams {
    pub mode: DenoiseMode,
    /// Most the noise is turned down, in dB.
    pub reduction_db: f32,
}

impl Default for DenoiseParams {
    fn default() -> Self {
        Self { mode: DenoiseMode::Voice, reduction_db: 30.0 }
    }
}

/// The only rate RNNoise works at.
pub const VOICE_RATE: u32 = 48_000;

/// Longest block handled in one piece (longer ones are split).
const MAX_CHUNK: usize = 2048;

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// Re-cuts variable blocks (interleaved stereo) into fixed hops for a frame
/// processor, and back.
#[derive(Debug, Clone)]
struct Framing {
    hop: usize,
    /// Input collected towards the next hop.
    acc: Vec<f32>,
    acc_len: usize,
    /// Processed output waiting to go out (ring, stereo frames).
    ring: Vec<f32>,
    cap: usize,
    read: usize,
    len: usize,
    /// Buffering delay added so blocks never run dry, frames.
    prefill: usize,
    primed: bool,
    out_hop: Vec<f32>,
}

impl Framing {
    fn new(hop: usize) -> Self {
        let cap = MAX_CHUNK + 3 * hop;
        Self { hop, acc: vec![0.0; hop * 2], acc_len: 0, ring: vec![0.0; cap * 2], cap, read: 0, len: 0, prefill: 0, primed: false, out_hop: vec![0.0; hop * 2] }
    }

    fn reset(&mut self) {
        self.acc_len = 0;
        self.read = 0;
        self.len = 0;
        self.prefill = 0;
        self.primed = false;
    }

    fn push_zeros(&mut self, frames: usize) {
        for _ in 0..frames {
            let w = (self.read + self.len) % self.cap;
            self.ring[w * 2] = 0.0;
            self.ring[w * 2 + 1] = 0.0;
            self.len += 1;
        }
    }

    fn push_hop(&mut self) {
        for i in 0..self.hop {
            let w = (self.read + self.len) % self.cap;
            self.ring[w * 2] = self.out_hop[i * 2];
            self.ring[w * 2 + 1] = self.out_hop[i * 2 + 1];
            self.len += 1;
        }
    }

    /// Run `io` through `hop_fn` (input hop, output hop), in place.
    fn process(&mut self, io: &mut [f32], hop_fn: &mut impl FnMut(&[f32], &mut [f32])) {
        for chunk in io.chunks_mut(MAX_CHUNK * 2) {
            let b = chunk.len() / 2;
            if !self.primed {
                // With blocks of b frames, at most hop - gcd(b, hop) frames
                // are ever missing when a block goes out.
                self.prefill = self.hop - gcd(b, self.hop);
                self.push_zeros(self.prefill);
                self.primed = true;
            }
            // A block that would run dry (its size changed): add delay once.
            let ready = self.len + (self.acc_len + b) / self.hop * self.hop;
            if ready < b {
                let extra = b - ready;
                self.push_zeros(extra);
                self.prefill += extra;
            }
            for f in chunk.chunks_exact(2) {
                self.acc[self.acc_len * 2] = f[0];
                self.acc[self.acc_len * 2 + 1] = f[1];
                self.acc_len += 1;
                if self.acc_len == self.hop {
                    hop_fn(&self.acc, &mut self.out_hop);
                    self.push_hop();
                    self.acc_len = 0;
                }
            }
            for f in chunk.chunks_exact_mut(2) {
                f[0] = self.ring[self.read * 2];
                f[1] = self.ring[self.read * 2 + 1];
                self.read = (self.read + 1) % self.cap;
                self.len -= 1;
            }
        }
    }
}

// ---------------- Voice (RNNoise) ----------------

#[derive(Clone)]
struct Voice {
    state: Box<DenoiseState<'static>>,
    input: [f32; VOICE_FRAME],
    output: [f32; VOICE_FRAME],
    /// The previous frame's input: RNNoise's output lags one frame.
    prev: [f32; VOICE_FRAME],
    vad: f32,
}

impl Voice {
    fn new() -> Self {
        Self { state: DenoiseState::new(), input: [0.0; VOICE_FRAME], output: [0.0; VOICE_FRAME], prev: [0.0; VOICE_FRAME], vad: 0.0 }
    }

    fn reset(&mut self) {
        self.state.reset();
        self.prev = [0.0; VOICE_FRAME];
        self.vad = 0.0;
    }

    /// One 10 ms hop: mono mix in, the same out on both channels.
    fn hop(&mut self, inp: &[f32], out: &mut [f32], floor: f32) {
        // RNNoise works on the 16-bit scale.
        for (i, f) in inp.chunks_exact(2).enumerate() {
            self.input[i] = 0.5 * (f[0] + f[1]) * 32768.0;
        }
        self.vad = self.state.process_frame(&mut self.output, &self.input);
        for (i, o) in out.chunks_exact_mut(2).enumerate() {
            let wet = self.output[i];
            let v = (wet + floor * (self.prev[i] - wet)) * (1.0 / 32768.0);
            o[0] = v;
            o[1] = v;
        }
        self.prev = self.input;
    }
}

// ---------------- Steady noise (spectral) ----------------

/// Decision-directed smoothing of the a priori SNR.
const DD_ALPHA: f32 = 0.98;
/// The tracked minimum under-reads the mean noise power; scale it up.
const NOISE_BIAS: f32 = 2.0;
/// How fast the noise floor may rise, dB per second (it falls at once).
const NOISE_RISE_DB_S: f32 = 4.0;

#[derive(Clone)]
struct Steady {
    n: usize,
    hop: usize,
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    fwd_scratch: Vec<Complex32>,
    inv_scratch: Vec<Complex32>,
    /// sqrt-Hann (periodic): analysis and synthesis together give Hann,
    /// which sums to one at 50 % overlap.
    win: Vec<f32>,
    hist: [Vec<f32>; 2],
    ola: [Vec<f32>; 2],
    time: Vec<f32>,
    spec: [Vec<Complex32>; 2],
    /// Smoothed power, noise floor, last gain and last SNR, per bin.
    smooth: Vec<f32>,
    noise: Vec<f32>,
    gain: Vec<f32>,
    prev_gain: Vec<f32>,
    prev_snr: Vec<f32>,
    rise: f32,
    started: bool,
}

impl Steady {
    fn new(sample_rate: u32) -> Self {
        // About 10.7 ms frames at 48 kHz (twice as many samples at 96 kHz).
        let n = if sample_rate > 64_000 { 1024 } else { 512 };
        let hop = n / 2;
        let bins = n / 2 + 1;
        let mut planner = RealFftPlanner::<f32>::new();
        let forward = planner.plan_fft_forward(n);
        let inverse = planner.plan_fft_inverse(n);
        let win = (0..n).map(|i| (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos()).sqrt()).collect();
        let hops_per_s = sample_rate as f32 / hop as f32;
        Self {
            n,
            hop,
            fwd_scratch: forward.make_scratch_vec(),
            inv_scratch: inverse.make_scratch_vec(),
            forward,
            inverse,
            win,
            hist: [vec![0.0; n], vec![0.0; n]],
            ola: [vec![0.0; n], vec![0.0; n]],
            time: vec![0.0; n],
            spec: [vec![Complex32::default(); bins], vec![Complex32::default(); bins]],
            smooth: vec![0.0; bins],
            noise: vec![0.0; bins],
            gain: vec![1.0; bins],
            prev_gain: vec![1.0; bins],
            prev_snr: vec![0.0; bins],
            rise: 10f32.powf(NOISE_RISE_DB_S / 10.0 / hops_per_s),
            started: false,
        }
    }

    fn reset(&mut self) {
        for c in 0..2 {
            self.hist[c].fill(0.0);
            self.ola[c].fill(0.0);
        }
        self.smooth.fill(0.0);
        self.noise.fill(0.0);
        self.gain.fill(1.0);
        self.prev_gain.fill(1.0);
        self.prev_snr.fill(0.0);
        self.started = false;
    }

    fn hop(&mut self, inp: &[f32], out: &mut [f32], floor: f32) {
        let (n, h) = (self.n, self.hop);
        for c in 0..2 {
            self.hist[c].copy_within(h.., 0);
            for (i, f) in inp.chunks_exact(2).enumerate() {
                self.hist[c][n - h + i] = f[c];
            }
            for ((t, x), w) in self.time.iter_mut().zip(&self.hist[c]).zip(&self.win) {
                *t = x * w;
            }
            let _ = self.forward.process_with_scratch(&mut self.time, &mut self.spec[c], &mut self.fwd_scratch);
        }
        // Gains from both channels' power together (the image doesn't shift).
        let bins = self.smooth.len();
        for k in 0..bins {
            let p = self.spec[0][k].norm_sqr() + self.spec[1][k].norm_sqr();
            if !self.started {
                self.smooth[k] = p;
                self.noise[k] = p;
            } else {
                self.smooth[k] = 0.7 * self.smooth[k] + 0.3 * p;
                self.noise[k] = if self.smooth[k] < self.noise[k] { self.smooth[k] } else { self.noise[k] * self.rise };
            }
            let noise = NOISE_BIAS * self.noise[k] + 1e-12;
            let snr = p / noise; // a posteriori
            let prior = DD_ALPHA * self.prev_gain[k] * self.prev_gain[k] * self.prev_snr[k] + (1.0 - DD_ALPHA) * (snr - 1.0).max(0.0);
            let g = (prior / (1.0 + prior)).max(floor);
            self.gain[k] = g;
            self.prev_gain[k] = g;
            self.prev_snr[k] = snr;
        }
        self.started = true;
        // A little smoothing across frequency: fewer isolated "tones".
        let mut prev = self.gain[0];
        for k in 1..bins - 1 {
            let cur = self.gain[k];
            self.gain[k] = 0.25 * prev + 0.5 * cur + 0.25 * self.gain[k + 1];
            prev = cur;
        }
        let norm = 1.0 / n as f32;
        for c in 0..2 {
            for (x, g) in self.spec[c].iter_mut().zip(&self.gain) {
                *x *= *g * norm;
            }
            self.spec[c][0].im = 0.0;
            self.spec[c][bins - 1].im = 0.0;
            let _ = self.inverse.process_with_scratch(&mut self.spec[c], &mut self.time, &mut self.inv_scratch);
            for ((o, t), w) in self.ola[c].iter_mut().zip(&self.time).zip(&self.win) {
                *o += t * w;
            }
            for (i, f) in out.chunks_exact_mut(2).enumerate() {
                f[c] = self.ola[c][i];
            }
            self.ola[c].copy_within(h.., 0);
            self.ola[c][n - h..].fill(0.0);
        }
    }
}

// ---------------- The effect ----------------

#[derive(Clone)]
pub struct Denoiser {
    p: DenoiseParams,
    sample_rate: u32,
    voice: Option<Box<Voice>>,
    steady: Box<Steady>,
    voice_framing: Framing,
    steady_framing: Framing,
    /// The mode in use (Voice falls back to Steady away from 48 kHz).
    active: DenoiseMode,
    floor: f32,
}

impl Denoiser {
    pub fn new(sample_rate: u32, p: DenoiseParams) -> Self {
        let steady = Box::new(Steady::new(sample_rate));
        let steady_hop = steady.hop;
        let mut d = Self {
            p,
            sample_rate,
            // Both are built up front, so switching mode never allocates.
            voice: (sample_rate == VOICE_RATE).then(|| Box::new(Voice::new())),
            steady,
            voice_framing: Framing::new(VOICE_FRAME),
            steady_framing: Framing::new(steady_hop),
            active: DenoiseMode::Steady,
            floor: 0.0,
        };
        d.set_params(p);
        d
    }

    pub fn set_params(&mut self, p: DenoiseParams) {
        self.p = p;
        self.floor = db_to_lin(-p.reduction_db.clamp(0.0, 100.0));
        let active = if p.mode == DenoiseMode::Voice && self.voice.is_some() { DenoiseMode::Voice } else { DenoiseMode::Steady };
        if active != self.active {
            self.active = active;
            self.reset();
        }
    }

    /// The mode actually running (Voice needs 48 kHz).
    pub fn active_mode(&self) -> DenoiseMode {
        self.active
    }

    /// Voice mode: how likely the last frame was speech (0..1).
    pub fn voice_probability(&self) -> f32 {
        self.voice.as_ref().map_or(0.0, |v| v.vad)
    }

    /// Delay added right now, in frames (it depends on the block size, see
    /// [`Framing`]): Voice one 10 ms frame plus buffering, Steady half a
    /// frame plus buffering.
    pub fn latency_frames(&self) -> usize {
        match self.active {
            DenoiseMode::Voice => VOICE_FRAME + self.voice_framing.prefill,
            DenoiseMode::Steady => self.steady.n - self.steady.hop + self.steady_framing.prefill,
        }
    }

    /// The most this can add for any block size, in frames.
    pub fn max_latency_frames(mode: DenoiseMode, sample_rate: u32) -> usize {
        if mode == DenoiseMode::Voice && sample_rate == VOICE_RATE {
            2 * VOICE_FRAME - 1
        } else {
            let n = if sample_rate > 64_000 { 1024 } else { 512 };
            n - 1
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn process_stereo(&mut self, io: &mut [f32]) {
        let floor = self.floor;
        match (self.active, self.voice.as_deref_mut()) {
            (DenoiseMode::Voice, Some(v)) => self.voice_framing.process(io, &mut |i, o| v.hop(i, o, floor)),
            _ => {
                let s = &mut self.steady;
                self.steady_framing.process(io, &mut |i, o| s.hop(i, o, floor))
            }
        }
    }

    pub fn reset(&mut self) {
        if let Some(v) = self.voice.as_mut() {
            v.reset();
        }
        self.steady.reset();
        self.voice_framing.reset();
        self.steady_framing.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
    }

    fn rms_db(b: &[f32]) -> f32 {
        10.0 * (b.iter().map(|x| x * x).sum::<f32>() / b.len().max(1) as f32 + 1e-20).log10()
    }

    /// Run in blocks of `block` frames.
    fn run(d: &mut Denoiser, input: &[f32], block: usize) -> Vec<f32> {
        let mut out = input.to_vec();
        for b in out.chunks_mut(block * 2) {
            d.process_stereo(b);
        }
        out
    }

    #[test]
    fn framing_adds_only_the_delay_the_block_size_needs() {
        for (block, hop, prefill) in [(240, 480, 240), (480, 480, 0), (960, 480, 0), (336, 480, 432), (240, 256, 240), (512, 256, 0)] {
            let mut f = Framing::new(hop);
            let input: Vec<f32> = (0..hop * 40).flat_map(|i| [i as f32, -(i as f32)]).collect();
            let mut out = input.clone();
            for b in out.chunks_mut(block * 2) {
                f.process(b, &mut |i, o| o.copy_from_slice(i));
            }
            assert_eq!(f.prefill, prefill, "block {block}, hop {hop}");
            // A pass-through comes out exactly `prefill` frames late, no gaps.
            for (i, w) in out.chunks_exact(2).enumerate().skip(prefill) {
                assert_eq!(w[0], (i - prefill) as f32, "block {block}, hop {hop}, frame {i}");
            }
        }
        // Blocks that grow: delay is added once, then steady.
        let mut f = Framing::new(480);
        let mut n = 0;
        let mut last = 0.0f32;
        for block in [480, 480, 240, 240, 100, 700, 2000, 2000] {
            let mut b: Vec<f32> = (n..n + block).flat_map(|i| [(i + 1) as f32, 0.0]).collect();
            n += block;
            f.process(&mut b, &mut |i, o| o.copy_from_slice(i));
            for w in b.chunks_exact(2).filter(|w| w[0] > 0.0) {
                assert_eq!(w[0], last + 1.0, "continuous");
                last = w[0];
            }
        }
    }

    #[test]
    fn no_reduction_is_a_pure_delay_of_the_reported_latency() {
        for mode in DenoiseMode::ALL {
            for block in [240, 480, 336] {
                let mut d = Denoiser::new(48_000, DenoiseParams { mode, reduction_db: 0.0 });
                let mut input = vec![0.0f32; 2 * 48_000];
                let at = 10_000;
                input[2 * at] = 0.5;
                input[2 * at + 1] = 0.5;
                let out = run(&mut d, &input, block);
                let lat = d.latency_frames();
                assert!(lat <= Denoiser::max_latency_frames(mode, 48_000));
                let peak = out.chunks_exact(2).enumerate().max_by(|a, b| a.1[0].abs().total_cmp(&b.1[0].abs())).unwrap();
                assert_eq!(peak.0, at + lat, "{mode:?}, block {block}: impulse {} frames late", peak.0 - at);
                assert!((peak.1[0] - 0.5).abs() < 0.01, "{mode:?}: {}", peak.1[0]);
            }
        }
        // Voice off 48 kHz runs as Steady.
        let d = Denoiser::new(44_100, DenoiseParams::default());
        assert_eq!(d.active_mode(), DenoiseMode::Steady);
    }

    #[test]
    fn steady_removes_hiss_and_keeps_a_tone() {
        let mut d = Denoiser::new(48_000, DenoiseParams { mode: DenoiseMode::Steady, reduction_db: 20.0 });
        let mut seed = 7;
        let secs = 6;
        // Hiss at about -40 dBFS throughout; a -20 dBFS 1 kHz tone from 3 s to 4.5 s.
        let input: Vec<f32> = (0..48_000 * secs)
            .flat_map(|i| {
                let t = i as f32 / 48_000.0;
                let tone = if (3.0..4.5).contains(&t) { (std::f32::consts::TAU * 1000.0 * t).sin() * 0.1 } else { 0.0 };
                let n = lcg(&mut seed) * 0.017;
                [tone + n, tone - n * 0.5]
            })
            .collect();
        let out = run(&mut d, &input, 240);
        let lat = d.latency_frames();
        let seg = |b: &[f32], from: f32, to: f32| b[2 * (from * 48_000.0) as usize + 2 * lat..2 * (to * 48_000.0) as usize + 2 * lat].to_vec();
        let noise_in = rms_db(&seg(&input, 1.5, 2.8));
        let noise_out = rms_db(&seg(&out, 1.5, 2.8));
        assert!(noise_in - noise_out > 15.0, "hiss down by {:.1} dB", noise_in - noise_out);
        assert!(noise_in - noise_out < 21.0, "but not past the limit: {:.1} dB", noise_in - noise_out);
        // The tone (much louder than the hiss) keeps its level.
        let tone_in = rms_db(&seg(&input, 3.5, 4.4));
        let tone_out = rms_db(&seg(&out, 3.5, 4.4));
        assert!((tone_in - tone_out).abs() < 1.0, "tone {tone_in:.1} -> {tone_out:.1} dB");
        assert!(out.iter().all(|x| x.is_finite()));
    }

    #[test]
    fn voice_removes_noise_between_words_down_to_the_limit() {
        for reduction in [12.0, 30.0] {
            let mut d = Denoiser::new(48_000, DenoiseParams { mode: DenoiseMode::Voice, reduction_db: reduction });
            assert_eq!(d.active_mode(), DenoiseMode::Voice);
            let mut seed = 99;
            let input: Vec<f32> = (0..48_000 * 4).flat_map(|_| { let n = lcg(&mut seed) * 0.03; [n, n] }).collect();
            let out = run(&mut d, &input, 240);
            let cut = rms_db(&input[2 * 48_000..]) - rms_db(&out[2 * 48_000..]);
            // RNNoise takes steady white noise down by about 22 dB on its own;
            // a lower limit stops it there.
            assert!(cut > reduction.min(20.0) - 3.0 && cut < reduction + 1.0, "{reduction} dB limit: noise down {cut:.1} dB");
            assert!(d.voice_probability() < 0.5, "noise isn't speech: {}", d.voice_probability());
        }
    }

    #[test]
    fn switching_mode_and_reset_dont_allocate_and_stay_finite() {
        let mut d = Denoiser::new(48_000, DenoiseParams::default());
        let mut seed = 3;
        let mut b: Vec<f32> = (0..960).map(|_| lcg(&mut seed) * 0.5).collect();
        for i in 0..200 {
            if i % 50 == 25 {
                let mode = if d.active_mode() == DenoiseMode::Voice { DenoiseMode::Steady } else { DenoiseMode::Voice };
                d.set_params(DenoiseParams { mode, reduction_db: 30.0 });
            }
            d.process_stereo(&mut b);
            assert!(b.iter().all(|x| x.is_finite() && x.abs() < 4.0));
            for x in b.iter_mut() {
                *x = lcg(&mut seed) * 0.5;
            }
        }
    }

    #[test]
    fn cost() {
        for mode in DenoiseMode::ALL {
            let mut d = Denoiser::new(48_000, DenoiseParams { mode, reduction_db: 30.0 });
            let mut seed = 5;
            let src: Vec<f32> = (0..2 * 48_000 * 2).map(|_| lcg(&mut seed) * 0.1).collect();
            let mut b = vec![0.0f32; 480];
            let start = std::time::Instant::now();
            for chunk in src.chunks(480) {
                b.copy_from_slice(chunk);
                d.process_stereo(&mut b);
            }
            let pct = start.elapsed().as_secs_f64() / 2.0 * 100.0;
            eprintln!("noise suppression {mode:?}: {pct:.3} % of one core");
        }
    }
}
