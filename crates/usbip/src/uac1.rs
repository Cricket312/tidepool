//! Emulated USB Audio Class 1.0 device: one virtual cable with a playback
//! side and a recording side.
//!
//! - Full speed, 1 ms frames. 48 kHz, stereo, 24-bit PCM (3-byte subframes).
//! - Interface 0: AudioControl. Terminals: USB streaming in → speaker out
//!   (the playback endpoint); microphone in → USB streaming out (recording).
//! - Interface 1: playback streaming. Isochronous OUT 0x01, adaptive.
//! - Interface 2: recording streaming. Isochronous IN 0x82, asynchronous
//!   (packets of 47–49 frames track the buffer).
//!
//! VID 0x1209 / PID 0x0001 is pid.codes' test pair for development; a
//! released build needs its own PID.

pub const VID: u16 = 0x1209;
pub const PID: u16 = 0x0001;
pub const RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
pub const SUBFRAME: usize = 3;
pub const FRAME_BYTES: usize = CHANNELS * SUBFRAME;
/// Nominal frames per 1 ms packet.
pub const FRAMES_PER_PACKET: usize = (RATE / 1000) as usize;
/// Room for one extra frame per packet (rate adaptation).
pub const MAX_PACKET: usize = (FRAMES_PER_PACKET + 1) * FRAME_BYTES;

pub const EP_PLAYBACK: u32 = 1; // OUT 0x01
pub const EP_RECORD: u32 = 2; // IN 0x82
pub const IF_PLAYBACK: u16 = 1;
pub const IF_RECORD: u16 = 2;

pub fn device_descriptor() -> Vec<u8> {
    let mut d = vec![18, 1, 0x00, 0x02, 0, 0, 0, 64];
    d.extend_from_slice(&VID.to_le_bytes());
    d.extend_from_slice(&PID.to_le_bytes());
    d.extend_from_slice(&0x0100u16.to_le_bytes());
    d.extend_from_slice(&[1, 2, 3, 1]);
    d
}

fn streaming_interface(num: u8, terminal: u8, ep_addr: u8, ep_attrs: u8) -> Vec<u8> {
    let mut d = Vec::new();
    // Alt 0: zero bandwidth.
    d.extend_from_slice(&[9, 4, num, 0, 0, 1, 2, 0, 0]);
    // Alt 1: one isochronous endpoint.
    d.extend_from_slice(&[9, 4, num, 1, 1, 1, 2, 0, 0]);
    // Class-specific AS general: terminal link, delay 1 frame, PCM.
    d.extend_from_slice(&[7, 0x24, 1, terminal, 1, 0x01, 0x00]);
    // Format type I: 2 ch, 3-byte subframes, 24 bits, one discrete rate.
    let r = RATE.to_le_bytes();
    d.extend_from_slice(&[11, 0x24, 2, 1, CHANNELS as u8, SUBFRAME as u8, 24, 1, r[0], r[1], r[2]]);
    // Standard audio endpoint (9 bytes in UAC1).
    let mp = (MAX_PACKET as u16).to_le_bytes();
    d.extend_from_slice(&[9, 5, ep_addr, ep_attrs, mp[0], mp[1], 1, 0, 0]);
    // Class-specific endpoint: sampling-frequency control supported.
    d.extend_from_slice(&[7, 0x25, 1, 0x01, 0, 0, 0]);
    d
}

pub fn configuration_descriptor() -> Vec<u8> {
    // Class-specific AudioControl descriptors.
    let mut ac = Vec::new();
    // Input terminal 1: USB streaming (what apps play), stereo L/R.
    ac.extend_from_slice(&[12, 0x24, 2, 1, 0x01, 0x01, 0, 2, 0x03, 0x00, 0, 0]);
    // Output terminal 2: speaker, fed by terminal 1.
    ac.extend_from_slice(&[9, 0x24, 3, 2, 0x01, 0x03, 0, 1, 0]);
    // Input terminal 3: microphone (what apps record), stereo.
    ac.extend_from_slice(&[12, 0x24, 2, 3, 0x01, 0x02, 0, 2, 0x03, 0x00, 0, 0]);
    // Output terminal 4: USB streaming, fed by terminal 3.
    ac.extend_from_slice(&[9, 0x24, 3, 4, 0x01, 0x01, 0, 3, 0]);
    let ac_total = (10 + ac.len()) as u16;
    let mut header = vec![10, 0x24, 1, 0x00, 0x01];
    header.extend_from_slice(&ac_total.to_le_bytes());
    header.extend_from_slice(&[2, IF_PLAYBACK as u8, IF_RECORD as u8]);

    let mut body = Vec::new();
    body.extend_from_slice(&[9, 4, 0, 0, 0, 1, 1, 0, 0]); // AudioControl interface
    body.extend_from_slice(&header);
    body.extend_from_slice(&ac);
    body.extend(streaming_interface(IF_PLAYBACK as u8, 1, EP_PLAYBACK as u8, 0x09)); // iso, adaptive
    body.extend(streaming_interface(IF_RECORD as u8, 4, 0x80 | EP_RECORD as u8, 0x05)); // iso, async

    let total = (9 + body.len()) as u16;
    let mut d = vec![9, 2];
    d.extend_from_slice(&total.to_le_bytes());
    d.extend_from_slice(&[3, 1, 0, 0x80, 50]);
    d.extend(body);
    d
}

pub fn string_descriptor(index: u8, product: &str, serial: &str) -> Option<Vec<u8>> {
    let s = match index {
        0 => return Some(vec![4, 3, 0x09, 0x04]), // English (US)
        1 => "Tidepool",
        2 => product,
        3 => serial,
        _ => return None,
    };
    let units: Vec<u16> = s.encode_utf16().take(126).collect();
    let mut d = vec![(2 + units.len() * 2) as u8, 3];
    for u in units {
        d.extend_from_slice(&u.to_le_bytes());
    }
    Some(d)
}

/// What a control request does to device state, besides its reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlEffect {
    None,
    /// A streaming interface changed alt setting (1 = streaming, 0 = idle).
    Interface { iface: u16, alt: u16 },
}

/// Handle a control request. `Ok(reply)` for success (reply data for IN
/// requests, empty for OUT), `Err(())` to stall.
pub fn control(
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
    match (request_type, request) {
        // GET_DESCRIPTOR
        (0x80, 6) => match (value >> 8) as u8 {
            1 => ok(trim(device_descriptor())),
            2 => ok(trim(configuration_descriptor())),
            3 => match string_descriptor(value as u8, product, serial) {
                Some(s) => ok(trim(s)),
                None => (Err(()), ControlEffect::None),
            },
            // Device qualifier / BOS / other-speed: not a high-speed device.
            _ => (Err(()), ControlEffect::None),
        },
        (0x00, 5) => ok(vec![]), // SET_ADDRESS
        (0x00, 9) => {
            *configured = value != 0;
            if !*configured {
                *alts = [0; 3];
            }
            ok(vec![])
        }
        (0x80, 8) => ok(trim(vec![*configured as u8])), // GET_CONFIGURATION
        (0x80, 0) | (0x81, 0) | (0x82, 0) => ok(trim(vec![0, 0])), // GET_STATUS
        (0x02, 1) | (0x00, 1) => ok(vec![]), // CLEAR_FEATURE (e.g. endpoint halt)
        // SET_INTERFACE
        (0x01, 11) => {
            if (index as usize) < alts.len() && value <= 1 && (index != 0 || value == 0) {
                alts[index as usize] = value;
                (Ok(vec![]), ControlEffect::Interface { iface: index, alt: value })
            } else {
                (Err(()), ControlEffect::None)
            }
        }
        // GET_INTERFACE
        (0x81, 10) => match alts.get(index as usize) {
            Some(a) => ok(trim(vec![*a as u8])),
            None => (Err(()), ControlEffect::None),
        },
        // Endpoint SET_CUR sampling frequency: one fixed rate; accept.
        (0x22, 0x01) if value >> 8 == 0x01 => ok(vec![]),
        // Endpoint GET_CUR/MIN/MAX/RES sampling frequency.
        (0xA2, 0x81..=0x84) if value >> 8 == 0x01 => {
            let r = RATE.to_le_bytes();
            ok(trim(vec![r[0], r[1], r[2]]))
        }
        _ => (Err(()), ControlEffect::None),
    }
}

/// Decode 24-bit little-endian PCM into interleaved f32.
pub fn decode_s24(bytes: &[u8], out: &mut Vec<f32>) {
    for s in bytes.chunks_exact(3) {
        let v = (i32::from_le_bytes([0, s[0], s[1], s[2]])) >> 8;
        out.push(v as f32 / 8_388_608.0);
    }
}

/// Encode interleaved f32 into 24-bit little-endian PCM (clamped).
pub fn encode_s24(samples: &[f32], out: &mut Vec<u8>) {
    for &x in samples {
        // Same scale as decode_s24, so k / 2^23 values survive exactly.
        let v = ((x * 8_388_608.0).round() as i32).clamp(-8_388_608, 8_388_607);
        let b = v.to_le_bytes();
        out.extend_from_slice(&b[..3]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_lengths_are_consistent() {
        let dev = device_descriptor();
        assert_eq!(dev.len(), 18);
        let cfg = configuration_descriptor();
        assert_eq!(u16::from_le_bytes([cfg[2], cfg[3]]) as usize, cfg.len());
        // Walk descriptors: each bLength must stay inside the buffer.
        let mut i = 0;
        let mut count = 0;
        while i < cfg.len() {
            let l = cfg[i] as usize;
            assert!(l >= 2 && i + l <= cfg.len(), "bad descriptor at {i}");
            i += l;
            count += 1;
        }
        assert_eq!(i, cfg.len());
        assert_eq!(count, 1 + 1 + 5 + 2 * 6);
        assert_eq!(cfg.len(), 174);
    }

    #[test]
    fn get_descriptor_and_interfaces() {
        let (mut conf, mut alts) = (false, [0u16; 3]);
        let (r, _) = control([0x80, 6, 0, 1, 0, 0, 18, 0], &mut conf, &mut alts, "Cable", "1");
        assert_eq!(r.unwrap()[8..10], VID.to_le_bytes());
        let (r, _) = control([0x80, 6, 0, 2, 0, 0, 9, 0], &mut conf, &mut alts, "Cable", "1");
        assert_eq!(r.unwrap().len(), 9);
        let (r, _) = control([0x80, 6, 0, 6, 0, 0, 10, 0], &mut conf, &mut alts, "Cable", "1");
        assert!(r.is_err(), "device qualifier must stall on a full-speed device");
        let (_, e) = control([0x01, 11, 1, 0, 2, 0, 0, 0], &mut conf, &mut alts, "Cable", "1");
        assert_eq!(e, ControlEffect::Interface { iface: 2, alt: 1 });
        assert_eq!(alts, [0, 0, 1]);
    }

    #[test]
    fn pcm24_round_trip_is_bit_exact() {
        let src: Vec<f32> = (-8i32..8).map(|i| i as f32 * 1234.0 / 8_388_608.0).collect();
        let mut bytes = Vec::new();
        encode_s24(&src, &mut bytes);
        let mut back = Vec::new();
        decode_s24(&bytes, &mut back);
        for (a, b) in src.iter().zip(&back) {
            assert_eq!((a * 8_388_608.0).round(), (b * 8_388_608.0).round());
        }
    }
}
