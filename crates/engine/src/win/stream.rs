//! WASAPI shared-mode streams (event-driven, 32-bit float).
//!
//! Opening strategy, best first:
//! 1. The device's mix format is float32 at the engine rate: use it directly
//!    (no conversion). With `low_latency`, ask IAudioClient3 for a ~5 ms
//!    period (aligned to the device's fundamental period).
//! 2. Otherwise: request float32 stereo at the engine rate and let Windows
//!    convert (AUTOCONVERTPCM + SRC_DEFAULT_QUALITY) at the default period.
//!
//! Exclusive mode (outputs that ask for it): the device alone, at the engine
//! rate, in the first format it accepts (float, 32-, 24- or 16-bit), at its
//! shortest period; samples are converted on the way out.

use std::ptr;

use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    IAudioClient, IAudioClient3, IMMDevice, AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED, AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
    WAVEFORMATEXTENSIBLE_0,
};
use windows::Win32::Media::KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, SPEAKER_FRONT_LEFT, SPEAKER_FRONT_RIGHT, WAVE_FORMAT_EXTENSIBLE};
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::{CoTaskMemFree, CLSCTX_ALL};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use super::Result;

pub struct OwnedEvent(pub HANDLE);

impl Drop for OwnedEvent {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

// Event handles are thread-agnostic kernel objects.
unsafe impl Send for OwnedEvent {}

pub struct Stream {
    pub client: IAudioClient,
    pub event: OwnedEvent,
    /// Rate of the samples exchanged with this stream.
    pub sample_rate: u32,
    /// Interleaved float32 channels in the device buffer.
    pub channels: usize,
    pub buffer_frames: u32,
    pub period_frames: u32,
    pub latency_ms: f32,
    pub low_latency: bool,
    pub converted: bool,
    /// Exclusive mode, and the device's sample format then (shared streams
    /// are always float32).
    pub exclusive: Option<SampleFormat>,
}

/// Sample formats an exclusive-mode device may want, best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleFormat {
    F32,
    I32,
    /// 24 valid bits in a 32-bit container.
    I24In32,
    /// Packed 3-byte samples.
    I24,
    I16,
}

impl SampleFormat {
    pub const ALL: [SampleFormat; 5] = [SampleFormat::F32, SampleFormat::I32, SampleFormat::I24In32, SampleFormat::I24, SampleFormat::I16];

    /// Bytes per sample.
    pub fn bytes(self) -> usize {
        match self {
            SampleFormat::F32 | SampleFormat::I32 | SampleFormat::I24In32 => 4,
            SampleFormat::I24 => 3,
            SampleFormat::I16 => 2,
        }
    }

    fn valid_bits(self) -> u16 {
        match self {
            SampleFormat::F32 | SampleFormat::I32 => 32,
            SampleFormat::I24In32 | SampleFormat::I24 => 24,
            SampleFormat::I16 => 16,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SampleFormat::F32 => "32-bit float",
            SampleFormat::I32 => "32-bit",
            SampleFormat::I24In32 | SampleFormat::I24 => "24-bit",
            SampleFormat::I16 => "16-bit",
        }
    }

    /// The format block for `channels` at `rate` (speaker `mask`).
    pub fn wave_format(self, rate: u32, channels: u16, mask: u32) -> WAVEFORMATEXTENSIBLE {
        let block = self.bytes() as u16 * channels;
        WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
                nChannels: channels,
                nSamplesPerSec: rate,
                nAvgBytesPerSec: rate * block as u32,
                nBlockAlign: block,
                wBitsPerSample: self.bytes() as u16 * 8,
                cbSize: 22,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: self.valid_bits() },
            dwChannelMask: mask,
            SubFormat: if self == SampleFormat::F32 { KSDATAFORMAT_SUBTYPE_IEEE_FLOAT } else { KSDATAFORMAT_SUBTYPE_PCM },
        }
    }
}

/// Float samples (-1..1) into a device buffer of `fmt` (little-endian),
/// clipped. `dst` holds `src.len() * fmt.bytes()` bytes.
pub fn write_samples(src: &[f32], dst: &mut [u8], fmt: SampleFormat) {
    let clip = |x: f32| if x.is_nan() { 0.0 } else { x.clamp(-1.0, 1.0) };
    match fmt {
        SampleFormat::F32 => {
            for (d, s) in dst.chunks_exact_mut(4).zip(src) {
                d.copy_from_slice(&s.to_le_bytes());
            }
        }
        SampleFormat::I32 => {
            for (d, s) in dst.chunks_exact_mut(4).zip(src) {
                d.copy_from_slice(&((clip(*s) as f64 * 2_147_483_647.0).round() as i32).to_le_bytes());
            }
        }
        SampleFormat::I24In32 => {
            for (d, s) in dst.chunks_exact_mut(4).zip(src) {
                let v = (clip(*s) * 8_388_607.0).round() as i32;
                d.copy_from_slice(&(v << 8).to_le_bytes());
            }
        }
        SampleFormat::I24 => {
            for (d, s) in dst.chunks_exact_mut(3).zip(src) {
                let v = (clip(*s) * 8_388_607.0).round() as i32;
                d.copy_from_slice(&v.to_le_bytes()[..3]);
            }
        }
        SampleFormat::I16 => {
            for (d, s) in dst.chunks_exact_mut(2).zip(src) {
                d.copy_from_slice(&((clip(*s) * 32_767.0).round() as i16).to_le_bytes());
            }
        }
    }
}

/// The first format the device takes in exclusive mode at `rate`: all its
/// channels first, then stereo. A query only: nothing is opened.
pub unsafe fn exclusive_format(client: &IAudioClient, rate: u32) -> Option<(SampleFormat, u16, u32)> {
    let mix = client.GetMixFormat().ok()?;
    let m: WAVEFORMATEX = ptr::read_unaligned(mix);
    let mask = channel_mask(mix);
    CoTaskMemFree(Some(mix as _));
    let mut layouts = vec![(m.nChannels.max(1), mask)];
    if m.nChannels != 2 {
        layouts.push((2, SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT));
    }
    for (ch, mask) in layouts {
        for f in SampleFormat::ALL {
            let w = f.wave_format(rate, ch, mask);
            if client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &w.Format, None) == windows::Win32::Foundation::S_OK {
                return Some((f, ch, mask));
            }
        }
    }
    None
}

/// Open `dev` in exclusive mode at `rate` (event-driven, its shortest
/// period, at least 3 ms).
pub fn open_exclusive(dev: &IMMDevice, rate: u32) -> Result<Stream> {
    unsafe {
        let mut client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let Some((fmt, ch, mask)) = exclusive_format(&client, rate) else {
            return Err(windows::core::Error::new(windows::core::HRESULT(0x8000_4005_u32 as i32), format!("the device can't run exclusively at {} kHz (in any format)", rate as f32 / 1000.0)));
        };
        let w = fmt.wave_format(rate, ch, mask);
        let (mut def, mut min) = (0i64, 0i64);
        client.GetDevicePeriod(Some(&mut def), Some(&mut min))?;
        let mut period = min.max(30_000);
        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
        if let Err(e) = client.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, flags, period, period, &w.Format, None) {
            if e.code() != AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED {
                return Err(e);
            }
            // The period that fits the device's buffer alignment.
            let frames = client.GetBufferSize()? as i64;
            period = (10_000_000 * frames + rate as i64 / 2) / rate as i64;
            client = dev.Activate(CLSCTX_ALL, None)?;
            client.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, flags, period, period, &w.Format, None)?;
        }
        let frames = ((period as u64 * rate as u64) / 10_000_000) as u32;
        let mut s = finish(client, ch as usize, rate, Some(frames), false)?;
        s.exclusive = Some(fmt);
        s.low_latency = true;
        Ok(s)
    }
}


pub(crate) unsafe fn is_float32(fmt: *const WAVEFORMATEX) -> bool {
    let f: WAVEFORMATEX = ptr::read_unaligned(fmt);
    if f.wBitsPerSample != 32 {
        return false;
    }
    if f.wFormatTag as u32 == WAVE_FORMAT_IEEE_FLOAT {
        return true;
    }
    if f.wFormatTag as u32 == WAVE_FORMAT_EXTENSIBLE && f.cbSize >= 22 {
        let ext: WAVEFORMATEXTENSIBLE = ptr::read_unaligned(fmt as *const WAVEFORMATEXTENSIBLE);
        let sub = ext.SubFormat;
        return sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
    }
    false
}

/// Float32 with `channels` channels at `sample_rate` (speaker `mask`).
pub(crate) fn float_format(sample_rate: u32, channels: u16, mask: u32) -> WAVEFORMATEXTENSIBLE {
    let block = 4 * channels as u32;
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: channels,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: sample_rate * block,
            nBlockAlign: block as u16,
            wBitsPerSample: 32,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
        dwChannelMask: mask,
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    }
}

/// The speaker mask of a mix format (0 if it has none).
unsafe fn channel_mask(fmt: *const WAVEFORMATEX) -> u32 {
    let f: WAVEFORMATEX = ptr::read_unaligned(fmt);
    if f.wFormatTag as u32 == WAVE_FORMAT_EXTENSIBLE && f.cbSize >= 22 {
        ptr::read_unaligned(fmt as *const WAVEFORMATEXTENSIBLE).dwChannelMask
    } else {
        0
    }
}

pub(crate) fn float_stereo_format(sample_rate: u32) -> WAVEFORMATEXTENSIBLE {
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: 2,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: sample_rate * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
        dwChannelMask: SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT,
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    }
}

/// Pick a period near 5 ms that the device allows.
fn low_latency_period(sample_rate: u32, fundamental: u32, min: u32, max: u32) -> u32 {
    let want = sample_rate / 200; // 5 ms
    let fund = fundamental.max(1);
    let p = want.div_ceil(fund) * fund;
    p.clamp(min, max)
}

/// Open at the device's own mix format and rate (no Windows conversion).
/// Falls back to asking Windows for float32 at the mix rate if the mix
/// format isn't float32.
pub fn open_native_rate(dev: &IMMDevice, want_low_latency: bool) -> Result<Stream> {
    unsafe {
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let mix = client.GetMixFormat()?;
        let mix_val: WAVEFORMATEX = ptr::read_unaligned(mix);
        let rate = mix_val.nSamplesPerSec;
        let r = if is_float32(mix) {
            open_native(dev, client, mix, mix_val.nChannels as usize, rate, want_low_latency)
        } else {
            open_converted(dev, client, rate, mix)
        };
        CoTaskMemFree(Some(mix as _));
        r
    }
}

pub fn open(dev: &IMMDevice, sample_rate: u32, want_low_latency: bool) -> Result<Stream> {
    unsafe {
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let mix = client.GetMixFormat()?;
        let mix_val: WAVEFORMATEX = ptr::read_unaligned(mix);
        let native = is_float32(mix) && mix_val.nSamplesPerSec == sample_rate;
        let r = if native {
            open_native(dev, client, mix, mix_val.nChannels as usize, sample_rate, want_low_latency)
        } else {
            open_converted(dev, client, sample_rate, mix)
        };
        CoTaskMemFree(Some(mix as _));
        r
    }
}

unsafe fn open_native(
    dev: &IMMDevice,
    mut client: IAudioClient,
    mix: *const WAVEFORMATEX,
    channels: usize,
    sample_rate: u32,
    want_low_latency: bool,
) -> Result<Stream> {
    if want_low_latency {
        if let Ok(c3) = client.cast::<IAudioClient3>() {
            let (mut def, mut fund, mut min, mut max) = (0u32, 0u32, 0u32, 0u32);
            if c3.GetSharedModeEnginePeriod(mix, &mut def, &mut fund, &mut min, &mut max).is_ok() && min < def {
                let period = low_latency_period(sample_rate, fund, min, max);
                if c3.InitializeSharedAudioStream(AUDCLNT_STREAMFLAGS_EVENTCALLBACK, period, mix, None).is_ok() {
                    return finish(client, channels, sample_rate, Some(period), false);
                }
                // A failed Initialize can leave the client unusable; start over.
                client = dev.Activate(CLSCTX_ALL, None)?;
            }
        }
    }
    client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, 0, 0, mix, None)?;
    finish(client, channels, sample_rate, None, false)
}

/// Ask Windows to convert to float32 at `sample_rate`. A device with more
/// than two channels keeps them all (so any of its channels can be picked),
/// falling back to stereo if Windows won't convert that layout.
unsafe fn open_converted(dev: &IMMDevice, mut client: IAudioClient, sample_rate: u32, mix: *const WAVEFORMATEX) -> Result<Stream> {
    let m: WAVEFORMATEX = ptr::read_unaligned(mix);
    if m.nChannels > 2 {
        let fmt = float_format(sample_rate, m.nChannels, channel_mask(mix));
        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        if client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 0, 0, &fmt.Format, None).is_ok() {
            return finish(client, m.nChannels as usize, sample_rate, None, true);
        }
        client = dev.Activate(CLSCTX_ALL, None)?;
    }
    let fmt = float_stereo_format(sample_rate);
    client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
        0,
        0,
        &fmt.Format,
        None,
    )?;
    finish(client, 2, sample_rate, None, true)
}

pub(crate) unsafe fn finish(
    client: IAudioClient,
    channels: usize,
    sample_rate: u32,
    low_latency_period: Option<u32>,
    converted: bool,
) -> Result<Stream> {
    let event = OwnedEvent(CreateEventW(None, false, false, PCWSTR::null())?);
    client.SetEventHandle(event.0)?;
    let buffer_frames = client.GetBufferSize()?;
    let latency_hns = client.GetStreamLatency().unwrap_or(0);
    let period_frames = match low_latency_period {
        Some(p) => p,
        None => {
            // Process-loopback clients don't implement GetDevicePeriod;
            // Windows' engine runs them at its standard 10 ms.
            let mut def = 100_000i64;
            if client.GetDevicePeriod(Some(&mut def), None).is_err() {
                def = 100_000;
            }
            ((def as u64 * sample_rate as u64) / 10_000_000) as u32
        }
    };
    Ok(Stream {
        client,
        event,
        sample_rate,
        channels: channels.max(1),
        buffer_frames,
        period_frames,
        latency_ms: latency_hns as f32 / 10_000.0 + period_frames as f32 * 1000.0 / sample_rate as f32,
        low_latency: low_latency_period.is_some(),
        converted,
        exclusive: None,
    })
}

impl Stream {
    /// Wait for the device's buffer event. False on timeout (device stalled).
    pub fn wait(&self, timeout_ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.event.0, timeout_ms) == WAIT_OBJECT_0 }
    }
}

/// Copy engine stereo into a device buffer with `channels` channels.
/// Mono devices get the L/R average; extra channels are silenced.
pub fn stereo_to_device(stereo: &[f32], dst: &mut [f32], channels: usize) {
    match channels {
        1 => {
            for (d, s) in dst.iter_mut().zip(stereo.chunks_exact(2)) {
                *d = 0.5 * (s[0] + s[1]);
            }
        }
        2 => dst.copy_from_slice(&stereo[..dst.len()]),
        n => {
            for (d, s) in dst.chunks_exact_mut(n).zip(stereo.chunks_exact(2)) {
                d[0] = s[0];
                d[1] = s[1];
                d[2..].fill(0.0);
            }
        }
    }
}

/// A bus's `bus_ch`-channel output into a device buffer of `dev_ch` channels.
/// Stereo follows the bus's channel map; a surround bus goes to the device's
/// first channels in Windows' speaker order, or folds to stereo when the
/// device has fewer channels.
pub fn bus_to_device(src: &[f32], bus_ch: usize, dst: &mut [f32], dev_ch: usize, map: tidepool_proto::model::OutputChannels) {
    use tidepool_proto::surround::{downmix_matrix, BusLayout};
    if bus_ch == 2 {
        return stereo_to_device_map(src, dst, dev_ch, map);
    }
    if dev_ch >= bus_ch {
        for (d, s) in dst.chunks_exact_mut(dev_ch).zip(src.chunks_exact(bus_ch)) {
            d[..bus_ch].copy_from_slice(s);
            d[bus_ch..].fill(0.0);
        }
        return;
    }
    let layout = BusLayout::ALL.into_iter().find(|l| l.channels() == bus_ch).unwrap_or_default();
    let m = downmix_matrix(layout);
    for (d, s) in dst.chunks_exact_mut(dev_ch).zip(src.chunks_exact(bus_ch)) {
        let (mut l, mut r) = (0.0, 0.0);
        for (c, v) in s.iter().enumerate() {
            l += m[c][0] * v;
            r += m[c][1] * v;
        }
        stereo_to_device_map(&[l, r], d, dev_ch, map);
    }
}

/// Engine stereo to a device buffer of `channels` channels, as a bus's
/// channel map says. A pair past the device's channels uses its last two.
pub fn stereo_to_device_map(stereo: &[f32], dst: &mut [f32], channels: usize, map: tidepool_proto::model::OutputChannels) {
    use tidepool_proto::model::OutputChannels;
    match map {
        OutputChannels::Auto => stereo_to_device(stereo, dst, channels),
        _ if channels < 2 => stereo_to_device(stereo, dst, channels),
        OutputChannels::Pair { first } => {
            let first = (first as usize).min(channels - 2);
            for (d, s) in dst.chunks_exact_mut(channels).zip(stereo.chunks_exact(2)) {
                d.fill(0.0);
                d[first] = s[0];
                d[first + 1] = s[1];
            }
        }
        OutputChannels::Map { left, right } => {
            let n = channels.min(32);
            for (d, s) in dst.chunks_exact_mut(channels).zip(stereo.chunks_exact(2)) {
                d.fill(0.0);
                for (c, x) in d[..n].iter_mut().enumerate() {
                    *x = match (left >> c & 1 != 0, right >> c & 1 != 0) {
                        (true, true) => 0.5 * (s[0] + s[1]),
                        (true, false) => s[0],
                        (false, true) => s[1],
                        _ => 0.0,
                    };
                }
            }
        }
    }
}

/// Convert a device capture buffer to engine stereo. Mono is duplicated to
/// both sides; with more channels the first two are used.
pub fn device_to_stereo(src: &[f32], channels: usize, stereo: &mut [f32]) {
    match channels {
        1 => {
            for (d, s) in stereo.chunks_exact_mut(2).zip(src.iter()) {
                d[0] = *s;
                d[1] = *s;
            }
        }
        2 => stereo[..src.len()].copy_from_slice(src),
        n => {
            for (d, s) in stereo.chunks_exact_mut(2).zip(src.chunks_exact(n)) {
                d[0] = s[0];
                d[1] = s[1];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn period_choice() {
        // 48 kHz device: fundamental 48 frames (1 ms), min 128? -> ~240.
        assert_eq!(low_latency_period(48_000, 48, 48, 480), 240);
        // Fundamental that doesn't divide 240: round up to a multiple.
        assert_eq!(low_latency_period(48_000, 128, 128, 480), 256);
        // Device minimum above 5 ms wins.
        assert_eq!(low_latency_period(48_000, 32, 288, 480), 288);
    }

    #[test]
    fn channel_mapping() {
        let stereo = [0.2, 0.4, 0.6, 0.8];
        let mut mono = [0.0; 2];
        stereo_to_device(&stereo, &mut mono, 1);
        assert!((mono[0] - 0.3).abs() < 1e-6 && (mono[1] - 0.7).abs() < 1e-6);
        let mut six = [9.0; 12];
        stereo_to_device(&stereo, &mut six, 6);
        assert_eq!(six, [0.2, 0.4, 0.0, 0.0, 0.0, 0.0, 0.6, 0.8, 0.0, 0.0, 0.0, 0.0]);
        let mut back = [0.0; 4];
        device_to_stereo(&[0.5, 0.25], 1, &mut back);
        assert_eq!(back, [0.5, 0.5, 0.25, 0.25]);
    }
}

/// Diagnostic: capture from a device for `secs` and summarize what Windows
/// delivered (packet count, silent-flagged packets, per-channel peaks).
pub fn probe_capture(dev: &IMMDevice, sample_rate: u32, secs: f32) -> Result<String> {
    use windows::Win32::Media::Audio::{IAudioCaptureClient, AUDCLNT_BUFFERFLAGS_SILENT};
    let s = open(dev, sample_rate, false)?;
    unsafe {
        let cap: IAudioCaptureClient = s.client.GetService()?;
        s.client.Start()?;
        let (mut packets, mut silent, mut frames_total) = (0u32, 0u32, 0u64);
        let mut peak = vec![0.0f32; s.channels];
        let end = std::time::Instant::now() + std::time::Duration::from_secs_f32(secs);
        while std::time::Instant::now() < end {
            if !s.wait(500) {
                break;
            }
            while cap.GetNextPacketSize()? > 0 {
                let mut data: *mut u8 = std::ptr::null_mut();
                let (mut frames, mut flags) = (0u32, 0u32);
                cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                packets += 1;
                frames_total += frames as u64;
                if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 {
                    silent += 1;
                } else if !data.is_null() {
                    let src = std::slice::from_raw_parts(data as *const f32, frames as usize * s.channels);
                    for f in src.chunks_exact(s.channels) {
                        for (p, x) in peak.iter_mut().zip(f) {
                            *p = p.max(x.abs());
                        }
                    }
                }
                cap.ReleaseBuffer(frames)?;
            }
        }
        let _ = s.client.Stop();
        let peaks: Vec<String> = peak
            .iter()
            .enumerate()
            .map(|(i, p)| format!("ch{}: {:.1} dB", i + 1, if *p > 1e-7 { 20.0 * p.log10() } else { -140.0 }))
            .collect();
        Ok(format!(
            "{} channels, {} packets ({} flagged silent), {} frames, period {} frames, converted={}\n  peaks: {}",
            s.channels, packets, silent, frames_total, s.period_frames, s.converted, peaks.join(", ")
        ))
    }
}

/// Convert a capture buffer to engine stereo using the strip's channel map.
/// Out-of-range channels are clamped to the device's last channel.
pub fn map_to_stereo(src: &[f32], channels: usize, map: tidepool_proto::model::InputChannels, stereo: &mut [f32]) {
    use tidepool_proto::model::InputChannels;
    let last = channels.saturating_sub(1);
    match map {
        InputChannels::Auto => device_to_stereo(src, channels, stereo),
        InputChannels::Mono { ch } => {
            let c = (ch as usize).min(last);
            for (d, f) in stereo.chunks_exact_mut(2).zip(src.chunks_exact(channels)) {
                d[0] = f[c];
                d[1] = f[c];
            }
        }
        InputChannels::Stereo { left, right } => {
            let (l, r) = ((left as usize).min(last), (right as usize).min(last));
            for (d, f) in stereo.chunks_exact_mut(2).zip(src.chunks_exact(channels)) {
                d[0] = f[l];
                d[1] = f[r];
            }
        }
        InputChannels::Mix { left, right } => {
            let n = channels.min(32);
            for (d, f) in stereo.chunks_exact_mut(2).zip(src.chunks_exact(channels)) {
                let (mut l, mut r) = (0.0, 0.0);
                for (c, x) in f[..n].iter().enumerate() {
                    if left >> c & 1 != 0 {
                        l += x;
                    }
                    if right >> c & 1 != 0 {
                        r += x;
                    }
                }
                d[0] = l;
                d[1] = r;
            }
        }
    }
}

#[cfg(test)]
mod map_tests {
    use super::*;
    use tidepool_proto::model::InputChannels;

    #[test]
    fn mono_and_pair_selection() {
        // 4-channel frames: [mic, inst, loopL, loopR]
        let src = [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8];
        let mut out = [0.0; 4];
        map_to_stereo(&src, 4, InputChannels::Mono { ch: 0 }, &mut out);
        assert_eq!(out, [0.1, 0.1, 0.5, 0.5]);
        map_to_stereo(&src, 4, InputChannels::Stereo { left: 2, right: 3 }, &mut out);
        assert_eq!(out, [0.3, 0.4, 0.7, 0.8]);
        map_to_stereo(&src, 4, InputChannels::Mono { ch: 9 }, &mut out);
        assert_eq!(out, [0.4, 0.4, 0.8, 0.8]);
        // Inputs 1 and 2 summed as one mono source; 3 left, 1+4 right.
        map_to_stereo(&src, 4, InputChannels::Mix { left: 0b0011, right: 0b0011 }, &mut out);
        assert!(out.iter().zip([0.3, 0.3, 1.1, 1.1]).all(|(a, b)| (a - b).abs() < 1e-6), "{out:?}");
        map_to_stereo(&src, 4, InputChannels::Mix { left: 0b0100, right: 0b1001 }, &mut out);
        assert!(out.iter().zip([0.3, 0.5, 0.7, 1.3]).all(|(a, b)| (a - b).abs() < 1e-6), "{out:?}");
    }

    #[test]
    fn exclusive_sample_formats() {
        let src = [0.0f32, 1.0, -1.0, 0.5, 2.0, f32::NAN];
        let mut b = vec![0u8; src.len() * 2];
        write_samples(&src, &mut b, SampleFormat::I16);
        let v: Vec<i16> = b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!(v, [0, 32767, -32767, 16384, 32767, 0], "clipped, NaN silent");
        let mut b = vec![0u8; src.len() * 3];
        write_samples(&src, &mut b, SampleFormat::I24);
        let v: Vec<i32> = b.chunks_exact(3).map(|c| i32::from_le_bytes([0, c[0], c[1], c[2]]) >> 8).collect();
        assert_eq!(v, [0, 8_388_607, -8_388_607, 4_194_304, 8_388_607, 0]);
        let mut b = vec![0u8; src.len() * 4];
        write_samples(&src, &mut b, SampleFormat::I24In32);
        let v: Vec<i32> = b.chunks_exact(4).map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        assert_eq!(v[1], 8_388_607 << 8, "24 bits at the top of the container");
        assert_eq!(v[0] & 0xFF, 0);
        write_samples(&src, &mut b, SampleFormat::I32);
        let v: Vec<i32> = b.chunks_exact(4).map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        assert_eq!((v[1], v[2]), (i32::MAX, -i32::MAX));
        write_samples(&src[..4], &mut b[..16], SampleFormat::F32);
        assert_eq!(f32::from_le_bytes([b[12], b[13], b[14], b[15]]), 0.5);
        let w = SampleFormat::I24.wave_format(48_000, 2, 3);
        let fmt = w.Format;
        assert_eq!((fmt.nBlockAlign, fmt.wBitsPerSample, fmt.nAvgBytesPerSec), (6, 24, 288_000));
        assert_eq!(unsafe { w.Samples.wValidBitsPerSample }, 24);
        let w = SampleFormat::I24In32.wave_format(96_000, 8, 0x63F);
        assert_eq!((w.Format.nBlockAlign, w.Format.wBitsPerSample, unsafe { w.Samples.wValidBitsPerSample }), (32, 32, 24));
    }

    #[test]
    fn output_maps() {
        use tidepool_proto::model::OutputChannels;
        let st = [0.5, -0.5, 0.25, 0.75];
        let mut four = [9.0f32; 8];
        stereo_to_device_map(&st, &mut four, 4, OutputChannels::Pair { first: 2 });
        assert_eq!(four, [0.0, 0.0, 0.5, -0.5, 0.0, 0.0, 0.25, 0.75]);
        // A pair past the end: the last two channels.
        stereo_to_device_map(&st, &mut four, 4, OutputChannels::Pair { first: 6 });
        assert_eq!(four, [0.0, 0.0, 0.5, -0.5, 0.0, 0.0, 0.25, 0.75]);
        // Left to 1 and 3, right to 2 and 3: channel 3 gets the mono mix.
        stereo_to_device_map(&st, &mut four, 4, OutputChannels::Map { left: 0b0101, right: 0b0110 });
        assert_eq!(four, [0.5, -0.5, 0.0, 0.0, 0.25, 0.75, 0.5, 0.0]);
        let mut two = [0.0f32; 4];
        stereo_to_device_map(&st, &mut two, 2, OutputChannels::Auto);
        assert_eq!(two, st);
        let mut mono = [0.0f32; 2];
        stereo_to_device_map(&st, &mut mono, 1, OutputChannels::Pair { first: 0 });
        assert_eq!(mono, [0.0, 0.5]);
        // A 5.1 bus: straight into an 8-channel device (the rest silent), or
        // folded to stereo for a stereo one.
        let six = [0.5, 0.25, 0.4, 0.9, 0.2, 0.1];
        let mut eight = [9.0f32; 8];
        bus_to_device(&six, 6, &mut eight, 8, OutputChannels::Auto);
        assert_eq!(eight, [0.5, 0.25, 0.4, 0.9, 0.2, 0.1, 0.0, 0.0]);
        let mut two = [0.0f32; 2];
        bus_to_device(&six, 6, &mut two, 2, OutputChannels::Auto);
        let h = std::f32::consts::FRAC_1_SQRT_2;
        assert!((two[0] - (0.5 + h * 0.4 + h * 0.2)).abs() < 1e-6 && (two[1] - (0.25 + h * 0.4 + h * 0.1)).abs() < 1e-6, "{two:?}");
    }
}

/// Diagnostic: try the ways a render stream can be opened on `dev` and report
/// which succeed. Streams are initialised but never started (silent).
pub fn probe_render_formats(dev: &IMMDevice, sample_rate: u32) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let attempt = |label: &str, f: &dyn Fn(&IAudioClient) -> Result<()>| -> String {
            match dev.Activate::<IAudioClient>(CLSCTX_ALL, None) {
                Ok(c) => match f(&c) {
                    Ok(()) => format!("OK    {label}"),
                    Err(e) => format!("FAIL  {label}: {e}"),
                },
                Err(e) => format!("FAIL  {label}: activate: {e}"),
            }
        };
        if let Ok(c) = dev.Activate::<IAudioClient>(CLSCTX_ALL, None) {
            if let Ok(mix) = c.GetMixFormat() {
                let m: WAVEFORMATEX = ptr::read_unaligned(mix);
                out.push(format!(
                    "mix format: tag {:#x}, {} ch, {} Hz, {} bit, float32={}",
                    { m.wFormatTag }, { m.nChannels }, { m.nSamplesPerSec }, { m.wBitsPerSample }, is_float32(mix)
                ));
                CoTaskMemFree(Some(mix as _));
            }
        }
        let ext = float_stereo_format(sample_rate);
        let plain = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
            nChannels: 2,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: sample_rate * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let conv = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        out.push(attempt("native mix format, event-driven", &|c| {
            let mix = c.GetMixFormat()?;
            let r = c.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, 0, 0, mix, None);
            CoTaskMemFree(Some(mix as _));
            r
        }));
        out.push(attempt("native mix format, timer-driven, buffer 20 ms", &|c| {
            let mix = c.GetMixFormat()?;
            let r = c.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 200_000, 0, mix, None);
            CoTaskMemFree(Some(mix as _));
            r
        }));
        out.push(attempt("IAudioClient3 low-latency, native mix format", &|c| {
            let c3: IAudioClient3 = c.cast()?;
            let mix = c.GetMixFormat()?;
            let (mut d, mut f, mut mn, mut mx) = (0u32, 0u32, 0u32, 0u32);
            c3.GetSharedModeEnginePeriod(mix, &mut d, &mut f, &mut mn, &mut mx)?;
            println!("  engine periods (frames): default {d}, fundamental {f}, min {mn}, max {mx}");
            let r = c3.InitializeSharedAudioStream(AUDCLNT_STREAMFLAGS_EVENTCALLBACK, mn, mix, None);
            CoTaskMemFree(Some(mix as _));
            r
        }));
        out.push(attempt("extensible float, autoconvert, buffer 0", &|c| c.Initialize(AUDCLNT_SHAREMODE_SHARED, conv, 0, 0, &ext.Format, None)));
        out.push(attempt("extensible float, autoconvert, buffer 20 ms", &|c| c.Initialize(AUDCLNT_SHAREMODE_SHARED, conv, 200_000, 0, &ext.Format, None)));
        out.push(attempt("plain float, autoconvert, buffer 0", &|c| c.Initialize(AUDCLNT_SHAREMODE_SHARED, conv, 0, 0, &plain, None)));
        out.push(attempt("plain float, autoconvert, buffer 20 ms", &|c| c.Initialize(AUDCLNT_SHAREMODE_SHARED, conv, 200_000, 0, &plain, None)));
        out.push(attempt("extensible float, autoconvert without SRC_DEFAULT_QUALITY", &|c| {
            c.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, 0, 0, &ext.Format, None)
        }));
    }
    out
}

/// How much audio a render stream keeps queued in WASAPI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputQueue {
    /// Fill the whole buffer every wakeup (WASAPI's usual pattern; about
    /// 2.2 periods queued with IAudioClient3). Tolerates a wakeup up to about
    /// one extra period late.
    Full,
    /// Keep one period plus `cushion` frames queued. Lower latency; a wakeup
    /// more than about one period late glitches.
    Low { cushion: u32 },
}

/// Frames to write at a wakeup given the current padding.
pub fn frames_to_write(buffer: u32, padding: u32, period: u32, queue: OutputQueue) -> u32 {
    let room = buffer.saturating_sub(padding);
    match queue {
        OutputQueue::Full => room,
        OutputQueue::Low { cushion } => (period + cushion).saturating_sub(padding).min(room),
    }
}
