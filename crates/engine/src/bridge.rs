//! Clock bridge: moves audio between two threads driven by different
//! hardware clocks, optionally at different sample rates.
//!
//! The producer pushes interleaved stereo frames whenever its device delivers
//! them and stamps the time. The consumer pulls exactly the number of frames
//! its own device wants, through a resampler whose ratio is steered to keep
//! the buffer at a target fill. That target is the minimum safe latency: one
//! producer packet + one consumer block + a margin.
//!
//! Same rates: a cubic interpolator; the ratio only corrects drift (±0.5 %),
//! where its error is far below audibility. Different rates (a 48 kHz virtual
//! cable and a 44.1 or 96 kHz engine): a 64-tap windowed-sinc resampler
//! (`tidepool_dsp::sinc`), whose ratio is the nominal ratio × the drift
//! correction. It adds 32 producer frames of delay (0.67 ms at 48 kHz).
//!
//! Fill and target are counted in producer frames.
//!
//! Both sides are wait-free (rtrb ring buffer + atomics).

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use rtrb::{Consumer, Producer, RingBuffer};
use tidepool_dsp::resample::{interpolated_fill, DriftController, DriftResampler};
use tidepool_dsp::sinc::SincResampler;

/// Shared between both ends.
#[derive(Debug)]
pub struct BridgeShared {
    /// Monotonic clock reading (nanoseconds) of the last producer write.
    last_write_ns: AtomicI64,
    /// Frames in the producer's most recent write (its packet size).
    packet_frames: AtomicU32,
    pub underruns: AtomicU64,
    pub overruns: AtomicU64,
    /// Producer is running. Cleared when its device stops or fails, so the
    /// consumer outputs silence instead of waiting to prime.
    pub producer_alive: AtomicBool,
    /// Producer's sample rate (the unit of `target_frames`).
    pub rate: u32,
    /// Consumer's sample rate.
    pub out_rate: u32,
    /// Current target fill in producer frames (for status: this bridge's
    /// latency, together with `resampler_frames`).
    pub target_frames: AtomicU32,
    /// The resampler's own delay in producer frames (0 for the cubic one).
    pub resampler_frames: u32,
    /// Clock reading of the consumer's last pull (0 = never).
    last_pull_ns: AtomicI64,
}

impl BridgeShared {
    /// This bridge's latency in milliseconds.
    pub fn latency_ms(&self) -> f32 {
        (self.target_frames.load(Ordering::Relaxed) + self.resampler_frames) as f32 * 1000.0 / self.rate as f32
    }
}

/// Monotonic time source. Injected so tests can simulate clocks.
pub type ClockFn = fn() -> i64;

pub struct BridgeProducer {
    prod: Producer<f32>,
    shared: Arc<BridgeShared>,
    clock: ClockFn,
}

enum Interp {
    Cubic(DriftResampler),
    Sinc(Box<SincResampler>),
}

impl Interp {
    fn reset(&mut self) {
        match self {
            Interp::Cubic(r) => r.reset(),
            Interp::Sinc(r) => r.reset(),
        }
    }

    fn process(&mut self, out: &mut [f32], ratio: f64, pull: impl FnMut() -> Option<[f32; 2]>) -> usize {
        match self {
            Interp::Cubic(r) => r.process(out, ratio, pull),
            Interp::Sinc(r) => r.process(out, ratio, pull),
        }
    }
}

pub struct BridgeConsumer {
    cons: Consumer<f32>,
    shared: Arc<BridgeShared>,
    clock: ClockFn,
    rs: Interp,
    /// Nominal ratio: producer frames per consumer frame.
    nominal: f64,
    /// Drift controller, working in consumer frames.
    ctl: DriftController,
    primed: bool,
    /// Frames of safety margin on top of producer packet + consumer block.
    margin: usize,
    base_margin: usize,
    /// Consumer frames pulled since the last underrun (for shrinking the margin).
    clean_frames: usize,
    target: usize,
    /// Largest producer packet and consumer block seen since priming. Both
    /// can vary (e.g. the Low output queue writes 1 period ± jitter), and the
    /// target must cover the largest, or the bridge underruns until it
    /// re-primes (seen in the first stability run).
    max_packet: usize,
    max_block: usize,
}

/// Create a bridge holding up to `capacity_frames` of stereo audio, at the
/// same rate on both ends.
pub fn bridge(rate: u32, capacity_frames: usize, margin_frames: usize, clock: ClockFn) -> (BridgeProducer, BridgeConsumer) {
    bridge_rates(rate, rate, capacity_frames, margin_frames, clock)
}

/// Create a bridge from a producer at `in_rate` to a consumer at `out_rate`.
/// `capacity_frames` and `margin_frames` are producer frames.
pub fn bridge_rates(in_rate: u32, out_rate: u32, capacity_frames: usize, margin_frames: usize, clock: ClockFn) -> (BridgeProducer, BridgeConsumer) {
    let (prod, cons) = RingBuffer::new(capacity_frames * 2);
    let nominal = in_rate as f64 / out_rate as f64;
    let (rs, resampler_frames) = if in_rate == out_rate {
        (Interp::Cubic(DriftResampler::new()), 0)
    } else {
        (Interp::Sinc(Box::new(SincResampler::new(nominal))), SincResampler::delay_frames() as u32)
    };
    let shared = Arc::new(BridgeShared {
        last_write_ns: AtomicI64::new(clock()),
        packet_frames: AtomicU32::new(0),
        underruns: AtomicU64::new(0),
        overruns: AtomicU64::new(0),
        producer_alive: AtomicBool::new(true),
        rate: in_rate,
        out_rate,
        target_frames: AtomicU32::new(0),
        resampler_frames,
        last_pull_ns: AtomicI64::new(0),
    });
    (
        BridgeProducer { prod, shared: shared.clone(), clock },
        BridgeConsumer {
            cons,
            shared,
            clock,
            rs,
            nominal,
            ctl: DriftController::new(1, out_rate),
            primed: false,
            margin: margin_frames,
            base_margin: margin_frames,
            clean_frames: 0,
            target: 0,
            max_packet: 0,
            max_block: 0,
        },
    )
}

impl BridgeProducer {
    pub fn shared(&self) -> &Arc<BridgeShared> {
        &self.shared
    }

    /// Push interleaved stereo frames. Drops what doesn't fit (counted as an
    /// overrun) rather than blocking.
    pub fn push(&mut self, interleaved: &[f32]) {
        let want = interleaved.len() & !1;
        let n = want.min(self.prod.slots() & !1);
        if n > 0 {
            if let Ok(mut chunk) = self.prod.write_chunk_uninit(n) {
                let (a, b) = chunk.as_mut_slices();
                let (src_a, src_b) = interleaved[..n].split_at(a.len());
                for (d, s) in a.iter_mut().zip(src_a) {
                    d.write(*s);
                }
                for (d, s) in b.iter_mut().zip(src_b) {
                    d.write(*s);
                }
                unsafe { chunk.commit_all() };
            }
        }
        // A full ring only counts as an overrun while the consumer is pulling.
        // An idle consumer (e.g. no app records the cable this bus feeds)
        // just means the audio has nowhere to go yet.
        let last_pull = self.shared.last_pull_ns.load(Ordering::Relaxed);
        let consumer_active = last_pull != 0 && (self.clock)() - last_pull < 200_000_000;
        if n < want && consumer_active {
            self.shared.overruns.fetch_add(1, Ordering::Relaxed);
        }
        self.shared.packet_frames.store((want / 2) as u32, Ordering::Relaxed);
        self.shared.last_write_ns.store((self.clock)(), Ordering::Release);
    }

    pub fn set_alive(&self, alive: bool) {
        self.shared.producer_alive.store(alive, Ordering::Release);
    }
}

impl Drop for BridgeProducer {
    fn drop(&mut self) {
        self.set_alive(false);
    }
}

impl BridgeConsumer {
    pub fn shared(&self) -> &Arc<BridgeShared> {
        &self.shared
    }

    pub fn target_frames(&self) -> usize {
        self.target
    }

    /// One producer packet + one consumer block (in producer frames) + margin.
    fn retarget(&mut self) {
        let block = (self.max_block as f64 * self.nominal - 1e-6).ceil() as usize;
        self.target = self.max_packet + block + self.margin;
        self.shared.target_frames.store(self.target as u32, Ordering::Relaxed);
    }

    /// The controller works in consumer frames.
    fn to_consumer(&self, producer_frames: f64) -> f64 {
        producer_frames / self.nominal
    }

    fn set_ctl_target(&mut self) {
        let t = self.to_consumer(self.target as f64).round() as usize;
        self.ctl.set_target_fill(t);
    }

    /// Fill `out` (interleaved stereo) with resampled audio. Outputs silence
    /// while priming or when the producer is gone.
    pub fn pull(&mut self, out: &mut [f32]) {
        let frames = out.len() / 2;
        self.shared.last_pull_ns.store((self.clock)(), Ordering::Relaxed);
        let raw = self.cons.slots() / 2;
        if !self.shared.producer_alive.load(Ordering::Acquire) {
            out.fill(0.0);
            self.discard(raw);
            self.primed = false;
            return;
        }
        if !self.primed {
            let packet = self.shared.packet_frames.load(Ordering::Relaxed) as usize;
            if packet == 0 {
                out.fill(0.0);
                return;
            }
            // The largest packet and block are remembered across re-primes.
            self.max_packet = self.max_packet.max(packet);
            self.max_block = self.max_block.max(frames);
            self.retarget();
            if raw < self.target {
                out.fill(0.0);
                return;
            }
            // Start exactly at target so the controller starts near zero error.
            self.discard(raw - self.target);
            self.set_ctl_target();
            self.ctl.reset();
            self.rs.reset();
            self.primed = true;
        }

        // A larger packet or block than seen so far: raise the target so it
        // still covers one of each. The controller then fills up gently.
        let packet = self.shared.packet_frames.load(Ordering::Relaxed) as usize;
        if packet > self.max_packet || frames > self.max_block {
            self.max_packet = self.max_packet.max(packet);
            self.max_block = self.max_block.max(frames);
            self.retarget();
            self.set_ctl_target();
        }

        // Gross overflow (e.g. the consumer stalled): jump back to target.
        let raw = self.cons.slots() / 2;
        if raw > self.target * 4 + packet {
            self.discard(raw - self.target);
            self.shared.overruns.fetch_add(1, Ordering::Relaxed);
            self.ctl.reset();
        }

        let now = (self.clock)();
        let last = self.shared.last_write_ns.load(Ordering::Acquire);
        let since_s = (now - last) as f64 * 1e-9;
        let fill = interpolated_fill(self.cons.slots() / 2, since_s, self.shared.rate as f64, packet as f64);
        let ratio = self.nominal * self.ctl.update(self.to_consumer(fill), frames);

        let cons = &mut self.cons;
        let mut ran_dry = false;
        self.rs.process(out, ratio, || {
            if cons.slots() >= 2 {
                let l = cons.pop().unwrap_or(0.0);
                let r = cons.pop().unwrap_or(0.0);
                Some([l, r])
            } else {
                ran_dry = true;
                None
            }
        });
        if ran_dry {
            self.shared.underruns.fetch_add(1, Ordering::Relaxed);
            // Re-prime so we rebuild a safe cushion instead of crackling.
            self.primed = false;
            // Adaptive jitter margin: this producer or consumer is less
            // regular than one packet + one block + margin allows (e.g. a
            // loopback tap whose 10 ms packets bunch up). Grow the margin by
            // 2 ms per underrun, up to +20 ms, so the bridge settles at the
            // smallest cushion that works for this pair.
            let step = self.shared.rate as usize / 500;
            if self.margin < self.base_margin + 10 * step {
                self.margin += step;
            }
            self.clean_frames = 0;
            self.retarget();
        } else if self.margin > self.base_margin {
            // ...and shrink by 1 ms per clean minute, so a burst of load (a
            // game loading, a compile) doesn't keep the latency up for good.
            self.clean_frames += frames;
            if self.clean_frames >= self.shared.out_rate as usize * 60 {
                self.clean_frames = 0;
                self.margin = (self.margin - self.shared.rate as usize / 1000).max(self.base_margin);
                self.retarget();
                self.set_ctl_target();
            }
        }
    }

    fn discard(&mut self, frames: usize) {
        let n = (frames * 2).min(self.cons.slots()) & !1;
        if n > 0 {
            if let Ok(chunk) = self.cons.read_chunk(n) {
                chunk.commit_all();
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::AtomicI64;

    static FAKE_NS: AtomicI64 = AtomicI64::new(0);
    fn fake_clock() -> i64 {
        FAKE_NS.load(Ordering::Relaxed)
    }

    #[test]
    fn primes_then_passes_audio_and_tracks_drift() {
        let rate = 48_000;
        let (mut p, mut c) = bridge(rate, rate as usize, 48, fake_clock);
        let packet = 480usize;
        let block = 128usize;
        let mut out = vec![0.0f32; block * 2];
        let src = vec![0.5f32; packet * 2];
        // Producer 50 ppm fast, delivering 10 ms packets; consumer pulls
        // 128-frame blocks. Simulate 120 s on the shared fake clock.
        let packet_ns = (packet as f64 / (rate as f64 * 1.00005) * 1e9) as i64;
        let block_ns = (block as f64 / rate as f64 * 1e9) as i64;
        let (mut t_prod, mut t_cons) = (0i64, 0i64);
        let mut heard = false;
        while t_cons < 120_000_000_000 {
            if t_prod <= t_cons {
                FAKE_NS.store(t_prod, Ordering::Relaxed);
                p.push(&src);
                t_prod += packet_ns;
            } else {
                FAKE_NS.store(t_cons, Ordering::Relaxed);
                c.pull(&mut out);
                heard |= out.iter().any(|&x| (x - 0.5).abs() < 1e-3);
                t_cons += block_ns;
            }
        }
        assert!(heard, "audio never came through");
        let s = c.shared();
        assert_eq!(s.underruns.load(Ordering::Relaxed), 0, "underruns");
        assert_eq!(s.overruns.load(Ordering::Relaxed), 0, "overruns");
        let fill = c.cons.slots() / 2;
        assert!(fill.abs_diff(c.target_frames()) <= packet + block, "fill {fill} target {}", c.target_frames());
    }


    #[test]
    fn varying_block_sizes_dont_underrun() {
        // Low output queue: the clock's first block can be small and later
        // ones vary (96..288 frames). 10 ms producer packets (loopback tap).
        static NS: AtomicI64 = AtomicI64::new(0);
        fn clock() -> i64 {
            NS.load(Ordering::Relaxed)
        }
        let rate = 48_000u32;
        let (mut p, mut c) = bridge(rate, rate as usize, 96, clock);
        let src = vec![0.25f32; 480 * 2];
        let blocks = [96usize, 288, 240, 192, 288, 240];
        let mut out = vec![0.0f32; 288 * 2];
        let packet_ns = 10_000_000i64;
        let (mut t_prod, mut t_cons, mut k) = (0i64, 0i64, 0usize);
        while t_cons < 60_000_000_000 {
            if t_prod <= t_cons {
                NS.store(t_prod, Ordering::Relaxed);
                p.push(&src);
                t_prod += packet_ns;
            } else {
                NS.store(t_cons, Ordering::Relaxed);
                let n = blocks[k % blocks.len()];
                c.pull(&mut out[..n * 2]);
                t_cons += (n as f64 / rate as f64 * 1e9) as i64;
                k += 1;
            }
        }
        assert_eq!(c.shared().underruns.load(Ordering::Relaxed), 0, "underruns");
        assert_eq!(c.target_frames(), 480 + 288 + 96, "target covers the largest packet and block");
    }

    #[test]
    fn bunched_producer_settles_after_a_few_underruns() {
        // A loopback tap that sometimes delivers two 10 ms packets at once
        // after a 30 ms gap. The adaptive margin must settle: a few
        // underruns at first, then none.
        static NS: AtomicI64 = AtomicI64::new(0);
        fn clock() -> i64 {
            NS.load(Ordering::Relaxed)
        }
        let rate = 48_000u32;
        let (mut p, mut c) = bridge(rate, rate as usize, 96, clock);
        let src = vec![0.25f32; 480 * 2];
        let mut out = vec![0.0f32; 240 * 2];
        let (mut t_prod, mut t_cons, mut n) = (0i64, 0i64, 0u64);
        let mut underruns_at_30s = 0;
        while t_cons < 60_000_000_000 {
            if t_prod <= t_cons {
                NS.store(t_prod, Ordering::Relaxed);
                // Every 7th period two packets are late and arrive with the next (30 ms gap).
                if n % 7 == 3 || n % 7 == 4 {
                    t_prod += 10_000_000;
                    n += 1;
                    continue;
                }
                p.push(&src);
                if n % 7 == 5 {
                    p.push(&src);
                    p.push(&src);
                }
                t_prod += 10_000_000;
                n += 1;
            } else {
                NS.store(t_cons, Ordering::Relaxed);
                c.pull(&mut out);
                t_cons += 5_000_000;
                if t_cons == 30_000_000_000 {
                    underruns_at_30s = c.shared().underruns.load(Ordering::Relaxed);
                }
            }
        }
        let total = c.shared().underruns.load(Ordering::Relaxed);
        eprintln!("bunched producer: {total} underruns, settled target {} frames", c.target_frames());
        assert!(underruns_at_30s <= 10, "settles quickly ({underruns_at_30s} underruns)");
        assert_eq!(total, underruns_at_30s, "no underruns once settled");
    }

    #[test]
    fn margin_shrinks_back_after_a_disturbance() {
        // 30 s of bunched delivery grows the margin; 6 clean minutes must
        // bring it back down without new underruns.
        static NS: AtomicI64 = AtomicI64::new(0);
        fn clock() -> i64 {
            NS.load(Ordering::Relaxed)
        }
        let rate = 48_000u32;
        let (mut p, mut c) = bridge(rate, rate as usize, 96, clock);
        let src = vec![0.25f32; 480 * 2];
        let mut out = vec![0.0f32; 240 * 2];
        let (mut t_prod, mut t_cons, mut n) = (0i64, 0i64, 0u64);
        let mut grown = 0;
        let mut underruns_after = 0;
        while t_cons < 390_000_000_000 {
            let disturbed = t_prod < 30_000_000_000;
            if t_prod <= t_cons {
                NS.store(t_prod, Ordering::Relaxed);
                if disturbed && (n % 7 == 3 || n % 7 == 4) {
                    t_prod += 10_000_000;
                    n += 1;
                    continue;
                }
                p.push(&src);
                if disturbed && n % 7 == 5 {
                    p.push(&src);
                    p.push(&src);
                }
                t_prod += 10_000_000;
                n += 1;
            } else {
                NS.store(t_cons, Ordering::Relaxed);
                c.pull(&mut out);
                t_cons += 5_000_000;
                if t_cons == 31_000_000_000 {
                    grown = c.target_frames();
                    underruns_after = c.shared().underruns.load(Ordering::Relaxed);
                }
            }
        }
        let base = 480 + 240 + 96;
        assert!(grown > base + 400, "margin grew during the disturbance ({grown})");
        assert!(c.target_frames() < grown - 200, "and shrank afterwards ({} vs {grown})", c.target_frames());
        assert!(c.target_frames() >= base);
        assert_eq!(c.shared().underruns.load(Ordering::Relaxed), underruns_after, "no underruns while shrinking");
    }
    /// Run a producer at `in_rate` (packets of `packet` frames, `ppm` fast)
    /// into a consumer at `out_rate` (blocks of `block` frames) for `secs`
    /// on a simulated clock. The producer plays a 1 kHz sine. Returns the
    /// consumer and the last `keep` output frames (left channel).
    fn run_rates(clock: ClockFn, ns: &'static AtomicI64, in_rate: u32, out_rate: u32, packet: usize, block: usize, ppm: f64, secs: f64, keep: usize) -> (BridgeConsumer, Vec<f32>) {
        let (mut p, mut c) = bridge_rates(in_rate, out_rate, in_rate as usize, in_rate as usize / 1000, clock);
        let packet_ns = packet as f64 / (in_rate as f64 * (1.0 + ppm * 1e-6)) * 1e9;
        let block_ns = block as f64 / out_rate as f64 * 1e9;
        let (mut t_prod, mut t_cons, mut n) = (0.0f64, 0.0f64, 0u64);
        let mut src = vec![0.0f32; packet * 2];
        let mut out = vec![0.0f32; block * 2];
        let mut kept: std::collections::VecDeque<f32> = std::collections::VecDeque::new();
        while t_cons < secs * 1e9 {
            if t_prod <= t_cons {
                ns.store(t_prod as i64, Ordering::Relaxed);
                for f in src.chunks_exact_mut(2) {
                    let v = (2.0 * std::f64::consts::PI * 1000.0 * n as f64 / in_rate as f64).sin() as f32 * 0.5;
                    f[0] = v;
                    f[1] = v;
                    n += 1;
                }
                p.push(&src);
                t_prod += packet_ns;
            } else {
                ns.store(t_cons as i64, Ordering::Relaxed);
                c.pull(&mut out);
                for f in out.chunks_exact(2) {
                    kept.push_back(f[0]);
                    if kept.len() > keep {
                        kept.pop_front();
                    }
                }
                t_cons += block_ns;
            }
        }
        (c, kept.into())
    }

    /// Residual after a least-squares fit of a `freq` sine (any phase and
    /// amplitude) at `rate`, relative to the signal, in dB.
    pub(crate) fn sine_residual_db(x: &[f32], freq: f64, rate: f64) -> f64 {
        let w = 2.0 * std::f64::consts::PI * freq / rate;
        let (mut ss, mut cc, mut sc, mut xs, mut xc) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for (i, &v) in x.iter().enumerate() {
            let (s, c) = ((w * i as f64).sin(), (w * i as f64).cos());
            ss += s * s;
            cc += c * c;
            sc += s * c;
            xs += v as f64 * s;
            xc += v as f64 * c;
        }
        let det = ss * cc - sc * sc;
        let a = (xs * cc - xc * sc) / det;
        let b = (xc * ss - xs * sc) / det;
        let (mut e, mut sig) = (0.0, 0.0);
        for (i, &v) in x.iter().enumerate() {
            let fit = a * (w * i as f64).sin() + b * (w * i as f64).cos();
            e += (v as f64 - fit).powi(2);
            sig += fit * fit;
        }
        10.0 * (e / sig).log10()
    }

    #[test]
    fn cable_into_a_44k1_engine() {
        // USB/IP cable: 1 ms packets at 48 kHz, 40 ppm fast; engine at
        // 44.1 kHz pulling 10 ms blocks.
        static NS: AtomicI64 = AtomicI64::new(0);
        fn clock() -> i64 {
            NS.load(Ordering::Relaxed)
        }
        let (c, out) = run_rates(clock, &NS, 48_000, 44_100, 48, 441, 40.0, 120.0, 4410);
        let s = c.shared();
        assert_eq!(s.underruns.load(Ordering::Relaxed), 0, "underruns");
        assert_eq!(s.overruns.load(Ordering::Relaxed), 0, "overruns");
        // Target: 48 + ceil(441 × 48/44.1) = 48 + 480, + 48 margin.
        assert_eq!(c.target_frames(), 48 + 480 + 48);
        let fill = c.cons.slots() / 2;
        assert!(fill.abs_diff(c.target_frames()) <= 48 + 480, "fill {fill} target {}", c.target_frames());
        // 1 kHz comes out as 1 kHz at 44.1 kHz (drift-corrected), cleanly.
        let peak = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!((peak - 0.5).abs() < 0.01, "level {peak}");
        let res = sine_residual_db(&out, 1000.0 * 1.00004, 44_100.0);
        eprintln!("48 kHz cable -> 44.1 kHz engine: residual {res:.1} dB, target {} frames", c.target_frames());
        assert!(res < -60.0, "residual {res:.1} dB");
    }

    #[test]
    fn engine_at_96k_into_a_cable() {
        // Engine at 96 kHz pushing 5 ms blocks, 30 ppm slow; USB/IP pacer
        // pulling 1 ms packets at 48 kHz.
        static NS: AtomicI64 = AtomicI64::new(0);
        fn clock() -> i64 {
            NS.load(Ordering::Relaxed)
        }
        let (c, out) = run_rates(clock, &NS, 96_000, 48_000, 480, 48, -30.0, 120.0, 4800);
        let s = c.shared();
        assert_eq!(s.underruns.load(Ordering::Relaxed), 0, "underruns");
        assert_eq!(s.overruns.load(Ordering::Relaxed), 0, "overruns");
        assert_eq!(c.target_frames(), 480 + 96 + 96);
        assert_eq!(s.resampler_frames, 32);
        let res = sine_residual_db(&out, 1000.0 * (1.0 - 30e-6), 48_000.0);
        eprintln!("96 kHz engine -> 48 kHz cable: residual {res:.1} dB, target {} frames", c.target_frames());
        assert!(res < -60.0, "residual {res:.1} dB");
    }

    #[test]
    fn same_rate_keeps_the_cubic_interpolator() {
        let (_p, c) = bridge(48_000, 4800, 48, fake_clock);
        assert!(matches!(c.rs, Interp::Cubic(_)));
        assert_eq!(c.shared().resampler_frames, 0);
    }

    #[test]
    fn dead_producer_gives_silence() {
        let (p, mut c) = bridge(48_000, 4800, 48, fake_clock);
        drop(p);
        let mut out = vec![1.0f32; 64];
        c.pull(&mut out);
        assert!(out.iter().all(|&x| x == 0.0));
    }
}
