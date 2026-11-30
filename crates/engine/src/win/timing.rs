//! Silent one-way latency measurement for physical devices.
//!
//! - **Playback**: writes *silence* exactly like the engine's clock thread
//!   does, and after every write asks Windows (`IAudioClock::GetPosition`)
//!   where the device's presentation point is. The time from handing a frame
//!   to WASAPI until the device presents it follows from the position, its
//!   timestamp and the number of frames written. This covers WASAPI's queue,
//!   the audio engine and whatever delay the driver reports; it can't see
//!   delay the driver doesn't report (DAC filters, typically under 1 ms).
//! - **Recording**: every packet carries the time its first frame was
//!   recorded (`GetBuffer`'s QPC position, from the driver). The difference to
//!   the moment the packet is handed to us is the capture latency.
//!
//! Neither direction produces sound.

use windows::Win32::Media::Audio::{
    IAudioCaptureClient, IAudioClock, IAudioRenderClient, IMMDevice, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR,
};

use super::{now_ns, stream, Result};

#[derive(Clone, Copy, Debug, Default)]
pub struct Summary {
    pub n: usize,
    pub min: f64,
    pub median: f64,
    pub p95: f64,
    pub max: f64,
}

impl Summary {
    pub fn of(values: &[f64]) -> Summary {
        let mut v: Vec<f64> = values.iter().copied().filter(|x| x.is_finite()).collect();
        if v.is_empty() {
            return Summary::default();
        }
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let pick = |p: f64| v[((v.len() - 1) as f64 * p).round() as usize];
        Summary { n: v.len(), min: v[0], median: pick(0.5), p95: pick(0.95), max: v[v.len() - 1] }
    }
}

impl std::fmt::Display for Summary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.n == 0 {
            return write!(f, "no data");
        }
        write!(f, "median {:.1} ms (min {:.1}, p95 {:.1}, max {:.1}; n={})", self.median, self.min, self.p95, self.max, self.n)
    }
}

pub struct StreamTiming {
    pub latency: Summary,
    pub period_frames: u32,
    pub buffer_frames: u32,
    /// What WASAPI's GetStreamLatency + one period predict, for comparison.
    pub reported_ms: f32,
    pub low_latency: bool,
    pub converted: bool,
    pub glitches: u32,
}

const WARMUP_NS: i64 = 500_000_000;

/// One-way playback latency of `dev` with the engine's stream settings.
pub fn render_one_way(dev: &IMMDevice, sample_rate: u32, low_latency: bool, queue: stream::OutputQueue, secs: f32) -> Result<StreamTiming> {
    let s = stream::open(dev, sample_rate, low_latency)?;
    let sr = s.sample_rate as f64;
    let mut samples = Vec::new();
    let mut glitches = 0;
    unsafe {
        let render: IAudioRenderClient = s.client.GetService()?;
        let clock: IAudioClock = s.client.GetService()?;
        let freq = clock.GetFrequency()? as f64;
        render.GetBuffer(s.buffer_frames)?;
        render.ReleaseBuffer(s.buffer_frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
        let mut written = s.buffer_frames as u64;
        s.client.Start()?;
        let start = now_ns();
        let end = start + (secs as f64 * 1e9) as i64;
        let mut first = true;
        while now_ns() < end {
            if !s.wait(2000) {
                break;
            }
            let padding = s.client.GetCurrentPadding()?;
            if padding == 0 && !first {
                glitches += 1;
            }
            first = false;
            let avail = stream::frames_to_write(s.buffer_frames, padding, s.period_frames, queue);
            if avail == 0 {
                continue;
            }
            render.GetBuffer(avail)?;
            render.ReleaseBuffer(avail, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
            let t_write = now_ns();
            let first_new = written;
            written += avail as u64;
            let (mut pos, mut qpc) = (0u64, 0u64);
            clock.GetPosition(&mut pos, Some(&mut qpc))?;
            if t_write - start < WARMUP_NS || qpc == 0 {
                continue;
            }
            let pos_frames = pos as f64 / freq * sr;
            let present_ns = qpc as f64 * 100.0 + (first_new as f64 - pos_frames) / sr * 1e9;
            samples.push((present_ns - t_write as f64) / 1e6);
        }
        let _ = s.client.Stop();
    }
    Ok(StreamTiming {
        latency: Summary::of(&samples),
        period_frames: s.period_frames,
        buffer_frames: s.buffer_frames,
        reported_ms: s.latency_ms,
        low_latency: s.low_latency,
        converted: s.converted,
        glitches,
    })
}

/// One-way capture latency of `dev` with the engine's stream settings: the
/// age of the average sample in each packet when it is handed over.
///
/// Two estimates: from the packet's driver timestamp (`latency`), and from
/// the device position clock (`by_position`: how far the device's recording
/// position has moved past the packet's frames). Drivers differ in which one
/// they report accurately; a negative age means the timestamp is unusable.
pub fn capture_one_way(dev: &IMMDevice, sample_rate: u32, low_latency: bool, secs: f32) -> Result<(StreamTiming, Summary)> {
    let s = stream::open(dev, sample_rate, low_latency)?;
    let sr = s.sample_rate as f64;
    let mut samples = Vec::new();
    let mut by_pos = Vec::new();
    let mut glitches = 0;
    unsafe {
        let cap: IAudioCaptureClient = s.client.GetService()?;
        let clock: IAudioClock = s.client.GetService()?;
        let freq = clock.GetFrequency()? as f64;
        s.client.Start()?;
        let start = now_ns();
        let end = start + (secs as f64 * 1e9) as i64;
        while now_ns() < end {
            if !s.wait(2000) {
                break;
            }
            while cap.GetNextPacketSize()? > 0 {
                let mut data: *mut u8 = std::ptr::null_mut();
                let (mut frames, mut flags, mut devpos, mut qpc) = (0u32, 0u32, 0u64, 0u64);
                cap.GetBuffer(&mut data, &mut frames, &mut flags, Some(&mut devpos), Some(&mut qpc))?;
                let now = now_ns();
                cap.ReleaseBuffer(frames)?;
                if flags & (AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32) != 0 || qpc == 0 {
                    glitches += 1;
                    continue;
                }
                if now - start < WARMUP_NS {
                    continue;
                }
                let first_frame_age = (now as f64 - qpc as f64 * 100.0) / 1e6;
                samples.push(first_frame_age - (frames as f64 / 2.0) / sr * 1000.0);
                let (mut p, mut q) = (0u64, 0u64);
                if clock.GetPosition(&mut p, Some(&mut q)).is_ok() && q != 0 {
                    let pos_frames = p as f64 / freq * sr;
                    let age = (pos_frames - devpos as f64) / sr * 1000.0 + (now as f64 - q as f64 * 100.0) / 1e6;
                    by_pos.push(age - (frames as f64 / 2.0) / sr * 1000.0);
                }
            }
        }
        let _ = s.client.Stop();
    }
    Ok((
        StreamTiming {
            latency: Summary::of(&samples),
            period_frames: s.period_frames,
            buffer_frames: s.buffer_frames,
            reported_ms: s.latency_ms,
            low_latency: s.low_latency,
            converted: s.converted,
            glitches,
        },
        Summary::of(&by_pos),
    ))
}
