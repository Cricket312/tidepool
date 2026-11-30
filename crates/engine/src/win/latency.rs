//! Round-trip latency measurement.
//!
//! Plays short, quiet clicks on an output device and listens for them on an
//! input that hears that output: a loopback cable, or an interface's
//! built-in loopback channels (the Scarlett Solo 4th Gen exposes them as
//! inputs 3/4). Reports, per click, the time from handing the click to
//! WASAPI to receiving it back from the input: everything a mixer's
//! input→output path adds except its own buffering.
//!
//! **This makes sound.** Callers must get the user's agreement first.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{IAudioCaptureClient, IAudioRenderClient, IMMDevice, AUDCLNT_BUFFERFLAGS_SILENT};
use windows::Win32::System::Threading::WaitForMultipleObjects;

use super::{now_ns, stream, Result};

pub struct LatencyReport {
    /// Round trip per detected click, milliseconds.
    pub round_trips_ms: Vec<f64>,
    pub clicks_sent: usize,
    pub render_period: u32,
    pub capture_period: u32,
    pub render_latency_ms: f32,
    pub capture_latency_ms: f32,
    pub noise_floor_db: f32,
}

/// `in_channel` is 0-based. `level_db` is the click level (keep it low).
pub fn measure_round_trip(
    out_dev: &IMMDevice,
    in_dev: &IMMDevice,
    in_channel: usize,
    sample_rate: u32,
    low_latency: bool,
    clicks: usize,
    level_db: f32,
) -> Result<LatencyReport> {
    let _ = sample_rate;
    let out = stream::open_native_rate(out_dev, low_latency)?;
    let inp = stream::open_native_rate(in_dev, low_latency)?;
    unsafe {
        let render: IAudioRenderClient = out.client.GetService()?;
        let cap: IAudioCaptureClient = inp.client.GetService()?;
        render.GetBuffer(out.buffer_frames)?;
        render.ReleaseBuffer(out.buffer_frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
        out.client.Start()?;
        inp.client.Start()?;

        let amp = 10f32.powf(level_db.clamp(-60.0, -12.0) / 20.0);
        // 1 ms half-sine burst: short, but survives DAC/ADC filtering.
        let burst: Vec<f32> = {
            let n = (out.sample_rate / 1000).max(8) as usize;
            (0..n).map(|i| (std::f32::consts::PI * i as f32 / n as f32).sin() * amp).collect()
        };
        let ch_out = out.channels;
        let ch_in = inp.channels;
        let in_ch = in_channel.min(ch_in - 1);
        let events: [HANDLE; 2] = [out.event.0, inp.event.0];

        let start = Instant::now();
        let warmup = Duration::from_millis(400);
        let gap = Duration::from_millis(350);
        let mut next_click = start + warmup;
        let mut sent = 0usize;
        let mut burst_pos: Option<usize> = None;
        // Time the click's buffer was handed to WASAPI, awaiting detection.
        let mut pending: Option<i64> = None;
        let mut noise_peak = 0.0f32;
        let mut threshold = f32::MAX;
        let mut results = Vec::new();
        let deadline = start + warmup + gap * (clicks as u32 + 2);

        while Instant::now() < deadline {
            let w = WaitForMultipleObjects(&events, false, 200);
            if w == WAIT_OBJECT_0 {
                let padding = out.client.GetCurrentPadding()?;
                let avail = (out.buffer_frames - padding) as usize;
                if avail == 0 {
                    continue;
                }
                let ptr = render.GetBuffer(avail as u32)? as *mut f32;
                let dst = std::slice::from_raw_parts_mut(ptr, avail * ch_out);
                dst.fill(0.0);
                let mut wrote_click_start = false;
                if burst_pos.is_none() && pending.is_none() && sent < clicks && Instant::now() >= next_click {
                    burst_pos = Some(0);
                    wrote_click_start = true;
                }
                if let Some(p) = burst_pos.as_mut() {
                    let n = (burst.len() - *p).min(avail);
                    for i in 0..n {
                        for c in 0..ch_out.min(2) {
                            dst[i * ch_out + c] = burst[*p + i];
                        }
                    }
                    *p += n;
                    if *p >= burst.len() {
                        burst_pos = None;
                    }
                }
                render.ReleaseBuffer(avail as u32, 0)?;
                if wrote_click_start {
                    pending = Some(now_ns());
                    sent += 1;
                    next_click = Instant::now() + gap;
                }
            } else if w.0 == WAIT_OBJECT_0.0 + 1 {
                while cap.GetNextPacketSize()? > 0 {
                    let mut data: *mut u8 = std::ptr::null_mut();
                    let (mut frames, mut flags) = (0u32, 0u32);
                    cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                    let received = now_ns();
                    let silent = flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null();
                    let peak = if silent {
                        0.0
                    } else {
                        let src = std::slice::from_raw_parts(data as *const f32, frames as usize * ch_in);
                        src.chunks_exact(ch_in).fold(0.0f32, |m, f| m.max(f[in_ch].abs()))
                    };
                    cap.ReleaseBuffer(frames)?;
                    if Instant::now() < start + warmup {
                        noise_peak = noise_peak.max(peak);
                        // Detection threshold: well above the noise, well below the click.
                        threshold = (noise_peak * 8.0).max(amp * 0.2);
                    } else if let Some(t0) = pending {
                        if peak >= threshold {
                            results.push((received - t0) as f64 / 1e6);
                            pending = None;
                        } else if (received - t0) as f64 / 1e6 > 300.0 {
                            pending = None; // lost; try the next click
                        }
                    }
                }
            }
        }
        let _ = out.client.Stop();
        let _ = inp.client.Stop();
        Ok(LatencyReport {
            round_trips_ms: results,
            clicks_sent: sent,
            render_period: out.period_frames,
            capture_period: inp.period_frames,
            render_latency_ms: out.latency_ms,
            capture_latency_ms: inp.latency_ms,
            noise_floor_db: if noise_peak > 1e-7 { 20.0 * noise_peak.log10() } else { -140.0 },
        })
    }
}
