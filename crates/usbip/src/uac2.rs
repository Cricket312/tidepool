//! Emulated USB Audio Class 2.0 device (high speed), so Windows uses its
//! UAC2 driver (`usbaudio2.sys`) instead of the UAC1 driver.
//!
//! Same cable shape as [`crate::uac1`]: interface 0 AudioControl, interface 1
//! playback streaming (isochronous OUT 0x01, adaptive), interface 2 recording
//! streaming (isochronous IN 0x82, asynchronous). One format for both sides
//! (see [`crate::model::Format`]): 2, 4, 6 or 8 channels (stereo, quad, 5.1,
//! 7.1 speaker layouts), 44.1 to 192 kHz, 24-bit samples in 4-byte subslots
//! (MSB-aligned). One internal fixed clock (ID 0x10). Packets every 1 ms
//! (bInterval 4), or every 125 µs microframe (bInterval 1) for formats that
//! don't fit 1 ms in 1024 bytes.

use crate::model::{Format, Model};
use crate::uac1::{ControlEffect, EP_PLAYBACK, EP_RECORD, IF_PLAYBACK, IF_RECORD, VID};

pub const PID: u16 = 0x0002;
pub const SUBSLOT: usize = 4;
const CLOCK_ID: u8 = 0x10;

/// Speaker layout (bmChannelConfig) of the playback side: apps (games) can
/// play surround into it.
pub fn channel_config(channels: u16) -> u32 {
    match channels {
        4 => 0x33,  // FL FR BL BR
        6 => 0x3F,  // FL FR FC LFE BL BR (5.1)
        8 => 0x63F, // FL FR FC LFE BL BR SL SR (7.1)
        _ => 0x03,  // FL FR
    }
}

pub fn device_descriptor() -> Vec<u8> {
    // Miscellaneous class + IAD: required for UAC2 functions.
    let mut d = vec![18, 1, 0x00, 0x02, 0xEF, 0x02, 0x01, 64];
    d.extend_from_slice(&VID.to_le_bytes());
    d.extend_from_slice(&PID.to_le_bytes());
    d.extend_from_slice(&0x0200u16.to_le_bytes());
    d.extend_from_slice(&[1, 2, 3, 1]);
    d
}

pub fn device_qualifier() -> Vec<u8> {
    vec![10, 6, 0x00, 0x02, 0xEF, 0x02, 0x01, 64, 1, 0]
}

/// Channel layout of the recording side: discrete channels (no speaker
/// positions) above stereo, like a multichannel audio interface's inputs.
/// With speaker positions, Windows' default capture processing downmixed a
/// 7.1 / 96 kHz cable microphone to stereo 48 kHz (measured); interfaces
/// with discrete inputs (e.g. the Scarlett's 4 channels) keep every channel.
pub fn record_channel_config(channels: u16) -> u32 {
    if channels > 2 { 0 } else { channel_config(channels) }
}

/// USB terminal type of the recording side: a line connector, so Windows
/// shows "Line (name)" and applies no microphone processing (its default
/// capture processing for microphones downmixed a 7.1 cable to stereo
/// 48 kHz; measured). The same for every format, so a format change never
/// changes the kind of input Windows sees. (UAC1 cables stay microphones.)
pub const RECORD_TERMINAL_TYPE: u16 = 0x0603;

fn streaming_interface(f: Format, num: u8, terminal: u8, ep_addr: u8, ep_attrs: u8, layout: u32) -> Vec<u8> {
    let mut d = Vec::new();
    d.extend_from_slice(&[9, 4, num, 0, 0, 1, 2, 0x20, 0]); // alt 0: zero bandwidth
    d.extend_from_slice(&[9, 4, num, 1, 1, 1, 2, 0x20, 0]); // alt 1: streaming
    // CS AS general: terminal link, no controls, format type I, PCM.
    d.extend_from_slice(&[16, 0x24, 0x01, terminal, 0x00, 0x01]);
    d.extend_from_slice(&1u32.to_le_bytes()); // bmFormats: PCM
    d.push(f.channels as u8);
    d.extend_from_slice(&layout.to_le_bytes());
    d.push(0);
    // Format type I: 4-byte subslots, 24 valid bits.
    d.extend_from_slice(&[6, 0x24, 0x02, 0x01, SUBSLOT as u8, 24]);
    // Standard endpoint (7 bytes in UAC2). At high speed, bInterval 4 =
    // every 8 microframes = 1 ms; bInterval 1 = every microframe.
    let mp = (Model::Uac2.max_packet(f) as u16).to_le_bytes();
    let interval = if Model::Uac2.packet_us(f) == 125 { 1 } else { 4 };
    d.extend_from_slice(&[7, 5, ep_addr, ep_attrs, mp[0], mp[1], interval]);
    // CS isochronous endpoint: no controls, no lock delay.
    d.extend_from_slice(&[8, 0x25, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]);
    d
}

pub fn configuration_descriptor(f: Format) -> Vec<u8> {
    let ch = f.channels as u8;
    let (play, rec) = (channel_config(f.channels), record_channel_config(f.channels));
    let mut ac = Vec::new();
    // Clock source: internal fixed clock, sampling-frequency control read-only.
    ac.extend_from_slice(&[8, 0x24, 0x0A, CLOCK_ID, 0x01, 0x01, 0, 0]);
    // Input terminal 1: USB streaming (what apps play).
    ac.extend_from_slice(&[17, 0x24, 0x02, 1, 0x01, 0x01, 0, CLOCK_ID, ch]);
    ac.extend_from_slice(&play.to_le_bytes());
    ac.extend_from_slice(&[0, 0, 0, 0]);
    // Output terminal 2: speaker, fed by 1.
    ac.extend_from_slice(&[12, 0x24, 0x03, 2, 0x01, 0x03, 0, 1, CLOCK_ID, 0, 0, 0]);
    // Input terminal 3: what apps record (a line input, see
    // RECORD_TERMINAL_TYPE).
    let rec_type = RECORD_TERMINAL_TYPE.to_le_bytes();
    ac.extend_from_slice(&[17, 0x24, 0x02, 3, rec_type[0], rec_type[1], 0, CLOCK_ID, ch]);
    ac.extend_from_slice(&rec.to_le_bytes());
    ac.extend_from_slice(&[0, 0, 0, 0]);
    // Output terminal 4: USB streaming, fed by 3.
    ac.extend_from_slice(&[12, 0x24, 0x03, 4, 0x01, 0x01, 0, 3, CLOCK_ID, 0, 0, 0]);
    let ac_total = (9 + ac.len()) as u16;
    let mut header = vec![9, 0x24, 0x01, 0x00, 0x02, 0x08];
    header.extend_from_slice(&ac_total.to_le_bytes());
    header.push(0x00);

    let mut body = Vec::new();
    // Interface association: 3 interfaces, audio function, UAC2.
    body.extend_from_slice(&[8, 0x0B, 0, 3, 0x01, 0x00, 0x20, 0]);
    body.extend_from_slice(&[9, 4, 0, 0, 0, 1, 1, 0x20, 0]); // AudioControl
    body.extend_from_slice(&header);
    body.extend_from_slice(&ac);
    body.extend(streaming_interface(f, IF_PLAYBACK as u8, 1, EP_PLAYBACK as u8, 0x09, play)); // adaptive OUT
    body.extend(streaming_interface(f, IF_RECORD as u8, 4, 0x80 | EP_RECORD as u8, 0x05, rec)); // async IN

    let total = (9 + body.len()) as u16;
    let mut d = vec![9, 2];
    d.extend_from_slice(&total.to_le_bytes());
    d.extend_from_slice(&[3, 1, 0, 0x80, 50]);
    d.extend(body);
    d
}

pub fn control(
    f: Format,
    setup: [u8; 8],
    configured: &mut bool,
    alts: &mut [u16; 3],
    product: &str,
    serial: &str,
) -> (Result<Vec<u8>, ()>, ControlEffect) {
    let request_type = setup[0];
    let request = setup[1];
    let value = u16::from_le_bytes([setup[2], setup[3]]);
    let index = u16::from_le_bytes([setup[4], setup[5]]);
    let length = u16::from_le_bytes([setup[6], setup[7]]) as usize;
    let trim = |mut v: Vec<u8>| {
        v.truncate(length);
        v
    };
    let ok = |v: Vec<u8>| (Ok(v), ControlEffect::None);
    let stall = || (Err(()), ControlEffect::None);
    let entity = (index >> 8) as u8;
    let selector = (value >> 8) as u8;
    match (request_type, request) {
        (0x80, 6) => match (value >> 8) as u8 {
            1 => ok(trim(device_descriptor())),
            2 => ok(trim(configuration_descriptor(f))),
            3 => match crate::uac1::string_descriptor(value as u8, product, serial) {
                Some(s) => ok(trim(s)),
                None => stall(),
            },
            6 => ok(trim(device_qualifier())),
            _ => stall(), // other-speed configuration, BOS (bcdUSB 2.00 has none)
        },
        // Clock source, AudioControl interface: sampling frequency and validity.
        (0xA1, 0x01) if entity == CLOCK_ID && selector == 0x01 => ok(trim(f.rate.to_le_bytes().to_vec())),
        (0xA1, 0x01) if entity == CLOCK_ID && selector == 0x02 => ok(trim(vec![1])),
        (0xA1, 0x02) if entity == CLOCK_ID && selector == 0x01 => {
            // RANGE: one subrange (min, max, res).
            let mut v = 1u16.to_le_bytes().to_vec();
            v.extend_from_slice(&f.rate.to_le_bytes());
            v.extend_from_slice(&f.rate.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            ok(trim(v))
        }
        (0x21, 0x01) if entity == CLOCK_ID && selector == 0x01 => ok(vec![]), // one fixed rate
        // Standard requests are the same as for the UAC1 device.
        (0x00, 5) | (0x00, 9) | (0x80, 8) | (0x80, 0) | (0x81, 0) | (0x82, 0) | (0x02, 1) | (0x00, 1) | (0x01, 11) | (0x81, 10) => {
            crate::uac1::control(setup, configured, alts, product, serial)
        }
        _ => stall(),
    }
}

/// Decode 24-in-32 (MSB-aligned) little-endian PCM into interleaved f32.
pub fn decode(bytes: &[u8], out: &mut Vec<f32>) {
    for s in bytes.chunks_exact(4) {
        let v = i32::from_le_bytes([s[0], s[1], s[2], s[3]]) >> 8;
        out.push(v as f32 / 8_388_608.0);
    }
}

/// Encode interleaved f32 into 24-in-32 (MSB-aligned) little-endian PCM.
pub fn encode(samples: &[f32], out: &mut Vec<u8>) {
    for &x in samples {
        let v = ((x * 8_388_608.0).round() as i32).clamp(-8_388_608, 8_388_607);
        out.extend_from_slice(&(v << 8).to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptors_are_consistent() {
        use crate::model::{UAC2_CHANNELS, UAC2_RATES};
        for rate in UAC2_RATES {
            for channels in UAC2_CHANNELS {
                let f = Format { rate, channels };
                let cfg = configuration_descriptor(f);
                assert_eq!(u16::from_le_bytes([cfg[2], cfg[3]]) as usize, cfg.len());
                let mut i = 0;
                let mut n = 0;
                let mut endpoints = Vec::new();
                while i < cfg.len() {
                    let l = cfg[i] as usize;
                    assert!(l >= 2 && i + l <= cfg.len(), "bad descriptor at {i}");
                    if cfg[i + 1] == 5 {
                        endpoints.push((u16::from_le_bytes([cfg[i + 4], cfg[i + 5]]), cfg[i + 6]));
                    }
                    if cfg[i + 1] == 0x24 && cfg[i + 2] == 0x01 && l == 16 {
                        // AS general: channel count and layout.
                        assert_eq!(cfg[i + 10] as u16, channels);
                        let layout = u32::from_le_bytes(cfg[i + 11..i + 15].try_into().unwrap());
                        if cfg[i + 3] == 1 {
                            assert_eq!(layout.count_ones(), channels as u32, "playback: speaker layout");
                        } else {
                            assert_eq!(layout, record_channel_config(channels), "recording: discrete above stereo");
                        }
                    }
                    i += l;
                    n += 1;
                }
                assert_eq!(i, cfg.len());
                // config, IAD, AC if, header, clock, 4 terminals, 2 x (2 ifs, general, format, ep, cs ep)
                assert_eq!(n, 1 + 1 + 1 + 1 + 1 + 4 + 2 * 6);
                // AC header wTotalLength covers header + clock + terminals.
                let hdr = 9 + 8 + 9; // config + IAD + AC interface
                let ac_total = u16::from_le_bytes([cfg[hdr + 6], cfg[hdr + 7]]) as usize;
                assert_eq!(ac_total, 9 + 8 + 17 + 12 + 17 + 12);
                // Both endpoints: the format's packet size and interval.
                let interval = if Model::Uac2.packet_us(f) == 125 { 1 } else { 4 };
                assert_eq!(endpoints, vec![(Model::Uac2.max_packet(f) as u16, interval); 2], "{f:?}");
            }
        }
    }

    #[test]
    fn clock_requests() {
        let (mut c, mut a) = (false, [0u16; 3]);
        let f = Format { rate: 96_000, channels: 8 };
        let (r, _) = control(f, [0xA1, 0x01, 0x00, 0x01, 0x00, CLOCK_ID, 4, 0], &mut c, &mut a, "x", "y");
        assert_eq!(r.unwrap(), 96_000u32.to_le_bytes().to_vec());
        let (r, _) = control(f, [0xA1, 0x02, 0x00, 0x01, 0x00, CLOCK_ID, 2, 0], &mut c, &mut a, "x", "y");
        assert_eq!(r.unwrap(), vec![1, 0], "RANGE with wLength 2 returns only the count");
        let (r, _) = control(f, [0xA1, 0x02, 0x00, 0x01, 0x00, CLOCK_ID, 14, 0], &mut c, &mut a, "x", "y");
        let r = r.unwrap();
        assert_eq!(&r[2..6], &96_000u32.to_le_bytes(), "RANGE min");
        assert_eq!(&r[6..10], &96_000u32.to_le_bytes(), "RANGE max");
        let (r, _) = control(f, [0x80, 6, 0, 6, 0, 0, 10, 0], &mut c, &mut a, "x", "y");
        assert_eq!(r.unwrap().len(), 10, "high-speed device answers device qualifier");
    }

    #[test]
    fn pcm_24in32_round_trip() {
        let src: Vec<f32> = (-5i32..5).map(|i| i as f32 * 77.0 / 8_388_608.0).collect();
        let mut b = Vec::new();
        encode(&src, &mut b);
        assert_eq!(b.len(), src.len() * 4);
        let mut back = Vec::new();
        decode(&b, &mut back);
        assert_eq!(back, src);
    }
}
