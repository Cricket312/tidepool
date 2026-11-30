//! Silent test helpers for virtual cables: play a quiet tone *into* a
//! cable like an app would, or record *from* a cable like an app would and
//! report level and dropouts. Both refuse any endpoint that isn't a Tidepool
//! cable, so they can never play through real speakers.

use tidepool_engine::win::{self, devices, now_ns, stream, ComGuard, MmcssGuard};
use tidepool_proto::ipc::Flow;
use windows::Win32::Media::Audio::{
    IAudioCaptureClient, IAudioRenderClient, IMMDevice, AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
};

const SR: u32 = 48_000;

fn cable_device(flow: Flow, id: &str) -> Result<(IMMDevice, String), String> {
    let en = devices::enumerator().map_err(|e| e.to_string())?;
    let dev = devices::find(&en, flow, Some(id)).map_err(|e| win::describe(&e))?;
    let name = devices::friendly_name(&dev);
    if !name.contains("Tidepool") {
        return Err(format!("{name} isn't a Tidepool virtual cable; refusing (this tool must stay silent)"));
    }
    Ok((dev, name))
}

/// Open a cable endpoint at its own rate and channel count, so Windows
/// neither resamples nor remixes (multichannel cables keep every channel).
fn open_native(dev: &IMMDevice) -> win::Result<stream::Stream> {
    let rate = devices::mix_format(dev).map(|(_, r)| r).unwrap_or(SR);
    stream::open(dev, rate, false)
}

/// `--play-into ENDPOINT_ID SECONDS [LEVEL_DB] [CHANNEL]`: 440 Hz tone
/// (default -60 dBFS) into a cable's playback side: into every channel, or
/// only into CHANNEL (1-based).
pub fn play_into(args: &[String]) {
    let (Some(id), Some(secs)) = (args.first(), args.get(1).and_then(|s| s.parse::<f64>().ok())) else {
        println!("usage: tidepool-engine --play-into CABLE_PLAYBACK_ENDPOINT_ID SECONDS [LEVEL_DB (default -60)] [CHANNEL]");
        return;
    };
    let level_db: f32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(-60.0f32).clamp(-90.0, -20.0);
    let only: Option<usize> = args.get(3).and_then(|s| s.parse::<usize>().ok()).filter(|&c| c >= 1).map(|c| c - 1);
    let _com = ComGuard::init().expect("COM");
    // Like a well-behaved audio app, so a starved helper isn't mistaken for
    // a Tidepool dropout under load.
    let _mmcss = MmcssGuard::pro_audio();
    let (dev, name) = match cable_device(Flow::Render, id) {
        Ok(d) => d,
        Err(e) => return println!("{e}"),
    };
    let s = match open_native(&dev) {
        Ok(s) => s,
        Err(e) => return println!("open failed: {}", win::describe(&e)),
    };
    let target = only.map(|c| format!("channel {}", c + 1)).unwrap_or_else(|| "every channel".into());
    println!("playing 440 Hz at {level_db} dBFS into {name} ({} ch, {} Hz), {target}, for {secs} s", s.channels, s.sample_rate);
    let amp = 10f32.powf(level_db / 20.0);
    let inc = std::f32::consts::TAU * 440.0 / s.sample_rate as f32;
    let mut phase = 0.0f32;
    let end = now_ns() + (secs * 1e9) as i64;
    unsafe {
        let render: IAudioRenderClient = s.client.GetService().expect("render client");
        s.client.Start().expect("start");
        while now_ns() < end {
            if !s.wait(1000) {
                println!("stream stalled");
                break;
            }
            let padding = s.client.GetCurrentPadding().unwrap_or(s.buffer_frames);
            let n = (s.buffer_frames - padding) as usize;
            if n == 0 {
                continue;
            }
            let Ok(ptr) = render.GetBuffer(n as u32) else { break };
            let dst = std::slice::from_raw_parts_mut(ptr as *mut f32, n * s.channels);
            for f in dst.chunks_exact_mut(s.channels) {
                let v = phase.sin() * amp;
                match only {
                    Some(c) => {
                        f.fill(0.0);
                        if let Some(x) = f.get_mut(c) {
                            *x = v;
                        }
                    }
                    None => f.fill(v),
                }
                phase = (phase + inc) % std::f32::consts::TAU;
            }
            let _ = render.ReleaseBuffer(n as u32, 0);
        }
        let _ = s.client.Stop();
    }
    println!("done");
}

/// `--record-from ENDPOINT_ID SECONDS`: record a cable's recording side and
/// report, every 10 s, the level and dropouts (1 ms windows below -80 dBFS
/// once signal has started).
pub fn record_from(args: &[String]) {
    let (Some(id), Some(secs)) = (args.first(), args.get(1).and_then(|s| s.parse::<f64>().ok())) else {
        println!("usage: tidepool-engine --record-from CABLE_RECORDING_ENDPOINT_ID SECONDS");
        return;
    };
    let _com = ComGuard::init().expect("COM");
    // Like a well-behaved audio app, so a starved helper isn't mistaken for
    // a Tidepool dropout under load.
    let _mmcss = MmcssGuard::pro_audio();
    let (dev, name) = match cable_device(Flow::Capture, id) {
        Ok(d) => d,
        Err(e) => return println!("{e}"),
    };
    let s = match open_native(&dev) {
        Ok(s) => s,
        Err(e) => return println!("open failed: {}", win::describe(&e)),
    };
    println!("recording from {name} ({} ch, {} Hz) for {secs} s", s.channels, s.sample_rate);
    // Per-channel level over the whole run.
    let mut ch_sq = vec![0.0f64; s.channels];
    let mut ch_n = 0u64;
    let win_len = (s.sample_rate / 1000) as usize;
    let thresh = 10f32.powf(-80.0 / 20.0);
    let (mut acc, mut acc_n) = (0.0f64, 0usize);
    let mut started = false;
    let (mut dropouts, mut total_dropouts, mut discont, mut windows) = (0u64, 0u64, 0u64, 0u64);
    let (mut sum_sq, mut sum_n) = (0.0f64, 0u64);
    let start = now_ns();
    let end = start + (secs * 1e9) as i64;
    let mut next_report = start + 10_000_000_000;
    unsafe {
        let cap: IAudioCaptureClient = s.client.GetService().expect("capture client");
        s.client.Start().expect("start");
        while now_ns() < end {
            if !s.wait(1000) {
                println!("{:>6.0} s  stream stalled (no packets for 1 s)", (now_ns() - start) as f64 / 1e9);
                dropouts += 1000;
                continue;
            }
            while cap.GetNextPacketSize().unwrap_or(0) > 0 {
                let mut data: *mut u8 = std::ptr::null_mut();
                let (mut frames, mut flags) = (0u32, 0u32);
                if cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None).is_err() {
                    break;
                }
                if started && flags & (AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32) != 0 {
                    discont += 1;
                }
                let silent = flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null();
                for i in 0..frames as usize {
                    // Dropouts: the loudest channel of each frame.
                    let mut x = 0.0f32;
                    if !silent {
                        for (c, sq) in ch_sq.iter_mut().enumerate() {
                            let v = *(data as *const f32).add(i * s.channels + c);
                            *sq += (v * v) as f64;
                            x = if v.abs() > x.abs() { v } else { x };
                        }
                    }
                    ch_n += 1;
                    acc += (x * x) as f64;
                    acc_n += 1;
                    if acc_n == win_len {
                        let rms = (acc / acc_n as f64).sqrt() as f32;
                        if rms >= thresh {
                            started = true;
                        } else if started {
                            dropouts += 1;
                        }
                        if started {
                            sum_sq += acc;
                            sum_n += acc_n as u64;
                            windows += 1;
                        }
                        acc = 0.0;
                        acc_n = 0;
                    }
                }
                let _ = cap.ReleaseBuffer(frames);
            }
            if now_ns() >= next_report {
                let rms_db = if sum_n > 0 { 10.0 * (sum_sq / sum_n as f64).log10() } else { -200.0 };
                total_dropouts += dropouts;
                println!(
                    "{:>6.0} s  level {:>6.1} dBFS  dropout ms {:>4} (total {})  discontinuities {}",
                    (now_ns() - start) as f64 / 1e9,
                    rms_db,
                    dropouts,
                    total_dropouts,
                    discont
                );
                dropouts = 0;
                sum_sq = 0.0;
                sum_n = 0;
                next_report += 10_000_000_000;
            }
        }
        let _ = s.client.Stop();
    }
    total_dropouts += dropouts;
    let levels: Vec<String> = ch_sq
        .iter()
        .enumerate()
        .map(|(c, sq)| {
            let db = if *sq > 0.0 && ch_n > 0 { 10.0 * (sq / ch_n as f64).log10() } else { f64::NEG_INFINITY };
            if db.is_finite() { format!("ch{} {db:.1}", c + 1) } else { format!("ch{} silent", c + 1) }
        })
        .collect();
    println!("channel levels (dBFS RMS): {}", levels.join(", "));
    println!("summary: {windows} ms with signal, {total_dropouts} ms of dropouts, {discont} discontinuities");
}

/// `--dump-endpoint ID`: print every property of an audio endpoint
/// (diagnostic, read-only).
pub fn dump_endpoint(args: &[String]) {
    use windows::Win32::System::Com::STGM_READ;
    let Some(id) = args.first() else {
        println!("usage: tidepool-engine --dump-endpoint ENDPOINT_ID");
        return;
    };
    let _com = ComGuard::init().expect("COM");
    let en = devices::enumerator().expect("enumerator");
    let flow = if id.starts_with("{0.0.1") { Flow::Capture } else { Flow::Render };
    let dev = match devices::find(&en, flow, Some(id)) {
        Ok(d) => d,
        Err(e) => return println!("not found: {}", win::describe(&e)),
    };
    unsafe {
        let Ok(store) = dev.OpenPropertyStore(STGM_READ) else { return println!("can't open property store") };
        let n = store.GetCount().unwrap_or(0);
        for i in 0..n {
            let mut key = windows::Win32::Foundation::PROPERTYKEY::default();
            if store.GetAt(i, &mut key).is_err() {
                continue;
            }
            let value = store.GetValue(&key).map(|v| v.to_string()).unwrap_or_else(|e| format!("<{e}>"));
            println!("{{{:?}}},{:<3} {}", key.fmtid, key.pid, value.chars().take(160).collect::<String>());
        }
    }
}
