//! VBAN: audio over UDP on the local network (VB-Audio's open protocol, as
//! Voicemeeter and many apps speak it). Off unless switched on; streams
//! only to and from private (LAN), link-local or loopback addresses.
//!
//! A packet: a 28-byte header ("VBAN", sample-rate index, samples per
//! packet − 1, channels − 1, data type, 16-byte stream name, frame counter)
//! and up to 1436 bytes of interleaved samples.

use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

/// VBAN's standard UDP port.
pub const DEFAULT_PORT: u16 = 6980;
pub const HEADER_BYTES: usize = 28;
pub const MAX_PAYLOAD: usize = 1436;
/// Most incoming or outgoing streams.
pub const MAX_STREAMS: usize = 16;

/// Sample rates by their index in the header.
pub const RATES: [u32; 21] = [
    6000, 12000, 24000, 48000, 96000, 192000, 384000, 8000, 16000, 32000, 64000, 128000, 256000, 512000, 11025, 22050, 44100, 88200, 176400, 352800, 705600,
];

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum VbanFormat {
    #[default]
    Int16,
    Int24,
    Float32,
}

impl VbanFormat {
    pub const ALL: [VbanFormat; 3] = [VbanFormat::Int16, VbanFormat::Int24, VbanFormat::Float32];

    pub fn bytes(self) -> usize {
        match self {
            VbanFormat::Int16 => 2,
            VbanFormat::Int24 => 3,
            VbanFormat::Float32 => 4,
        }
    }

    fn code(self) -> u8 {
        match self {
            VbanFormat::Int16 => 1,
            VbanFormat::Int24 => 2,
            VbanFormat::Float32 => 4,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            VbanFormat::Int16 => "16-bit",
            VbanFormat::Int24 => "24-bit",
            VbanFormat::Float32 => "32-bit float",
        }
    }
}

/// Data types a received packet may have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataType {
    U8,
    I16,
    I24,
    I32,
    F32,
    F64,
}

impl DataType {
    fn from_code(c: u8) -> Option<DataType> {
        Some(match c & 0x07 {
            0 => DataType::U8,
            1 => DataType::I16,
            2 => DataType::I24,
            3 => DataType::I32,
            4 => DataType::F32,
            5 => DataType::F64,
            _ => return None,
        })
    }

    pub fn bytes(self) -> usize {
        match self {
            DataType::U8 => 1,
            DataType::I16 => 2,
            DataType::I24 => 3,
            DataType::I32 | DataType::F32 => 4,
            DataType::F64 => 8,
        }
    }
}

/// A stream someone on the network sends to Tidepool.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct VbanIncoming {
    pub id: u32,
    /// The stream name the sender uses (up to 16 characters).
    pub name: String,
    /// The sender's address (IPv4, on the local network).
    pub from: String,
    #[serde(default = "default_port")]
    pub port: u16,
}

/// A stream Tidepool sends (a bus plays into it).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct VbanOutgoing {
    pub id: u32,
    pub name: String,
    /// Where to (IPv4, on the local network).
    pub to: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub format: VbanFormat,
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

/// Network audio settings. Nothing is sent or received unless `enabled`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct VbanSettings {
    pub enabled: bool,
    pub incoming: Vec<VbanIncoming>,
    pub outgoing: Vec<VbanOutgoing>,
}

/// An address VBAN may use: IPv4 on the local network (private,
/// link-local) or this PC (loopback). Never the internet.
pub fn check_address(addr: &str) -> Result<Ipv4Addr, String> {
    let ip: Ipv4Addr = addr.trim().parse().map_err(|_| format!("\"{}\" isn't an IPv4 address (like 192.168.1.20)", addr.trim()))?;
    if ip.is_private() || ip.is_link_local() || ip.is_loopback() {
        Ok(ip)
    } else {
        Err(format!("{ip} isn't on the local network: Tidepool only uses VBAN on private addresses (192.168.x.x, 10.x.x.x, 172.16–31.x.x)"))
    }
}

/// A clean stream name (1–16 ASCII characters).
pub fn check_name(name: &str) -> Result<String, String> {
    let n = name.trim();
    if n.is_empty() || n.len() > 16 || !n.is_ascii() {
        return Err("a VBAN stream name is 1–16 plain characters".into());
    }
    Ok(n.to_string())
}

/// The parts of a packet header Tidepool uses.
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    pub rate: u32,
    pub frames: usize,
    pub channels: usize,
    pub data: DataType,
    pub name: String,
    pub counter: u32,
}

/// Parse a packet: its header and its audio data. Only audio packets of a
/// known rate, type and size (and the PCM codec).
pub fn parse(packet: &[u8]) -> Option<(Header, &[u8])> {
    if packet.len() < HEADER_BYTES || &packet[..4] != b"VBAN" {
        return None;
    }
    let sr = packet[4];
    if sr & 0xE0 != 0 {
        return None; // not audio (serial, text, service)
    }
    let rate = *RATES.get((sr & 0x1F) as usize)?;
    let frames = packet[5] as usize + 1;
    let channels = packet[6] as usize + 1;
    let bit = packet[7];
    if bit & 0xF0 != 0 {
        return None; // a compressed codec
    }
    let data = DataType::from_code(bit)?;
    let end = packet[8..24].iter().position(|&b| b == 0).unwrap_or(16);
    let name = String::from_utf8_lossy(&packet[8..8 + end]).into_owned();
    let counter = u32::from_le_bytes([packet[24], packet[25], packet[26], packet[27]]);
    let need = frames * channels * data.bytes();
    let body = packet.get(HEADER_BYTES..HEADER_BYTES + need)?;
    Some((Header { rate, frames, channels, data, name, counter }, body))
}

/// Frames per packet for `channels` in `format` (as many as fit, ≤ 256).
pub fn frames_per_packet(channels: usize, format: VbanFormat) -> usize {
    (MAX_PAYLOAD / (channels.max(1) * format.bytes())).min(256)
}

/// Write a packet for `frames` interleaved stereo floats into `out`
/// (cleared first). False if the rate has no VBAN index.
pub fn encode(stereo: &[f32], rate: u32, format: VbanFormat, name: &str, counter: u32, out: &mut Vec<u8>) -> bool {
    let Some(sr) = RATES.iter().position(|&r| r == rate) else { return false };
    let frames = stereo.len() / 2;
    if frames == 0 || frames > 256 {
        return false;
    }
    out.clear();
    out.extend_from_slice(b"VBAN");
    out.push(sr as u8);
    out.push((frames - 1) as u8);
    out.push(1); // two channels
    out.push(format.code());
    let mut n = [0u8; 16];
    for (d, s) in n.iter_mut().zip(name.bytes()) {
        *d = s;
    }
    out.extend_from_slice(&n);
    out.extend_from_slice(&counter.to_le_bytes());
    for &x in stereo {
        let x = if x.is_finite() { x.clamp(-1.0, 1.0) } else { 0.0 };
        match format {
            VbanFormat::Int16 => out.extend_from_slice(&((x * 32_767.0).round() as i16).to_le_bytes()),
            VbanFormat::Int24 => out.extend_from_slice(&((x * 8_388_607.0).round() as i32).to_le_bytes()[..3]),
            VbanFormat::Float32 => out.extend_from_slice(&x.to_le_bytes()),
        }
    }
    true
}

/// A packet's audio as stereo floats (`out` holds `frames * 2`): the first
/// two channels, or a mono stream on both sides.
pub fn decode(h: &Header, body: &[u8], out: &mut [f32]) {
    let b = h.data.bytes();
    let sample = |i: usize| -> f32 {
        let s = &body[i * b..(i + 1) * b];
        match h.data {
            DataType::U8 => (s[0] as f32 - 128.0) / 128.0,
            DataType::I16 => i16::from_le_bytes([s[0], s[1]]) as f32 / 32_768.0,
            DataType::I24 => (i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8) as f32 / 8_388_608.0,
            DataType::I32 => i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0,
            DataType::F32 => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
            DataType::F64 => f64::from_le_bytes(s.try_into().unwrap_or([0; 8])) as f32,
        }
    };
    for (f, o) in out.chunks_exact_mut(2).take(h.frames).enumerate() {
        let base = f * h.channels;
        o[0] = sample(base);
        o[1] = if h.channels > 1 { sample(base + 1) } else { o[0] };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_round_trip_in_every_format() {
        let st: Vec<f32> = (0..2 * 128).map(|i| ((i as f32) * 0.01).sin() * 0.8).collect();
        for format in VbanFormat::ALL {
            let mut p = Vec::new();
            assert!(encode(&st, 48_000, format, "Stream1", 7, &mut p));
            assert_eq!(p.len(), HEADER_BYTES + 128 * 2 * format.bytes());
            assert!(p.len() <= HEADER_BYTES + MAX_PAYLOAD);
            let (h, body) = parse(&p).unwrap();
            assert_eq!((h.rate, h.frames, h.channels, h.name.as_str(), h.counter), (48_000, 128, 2, "Stream1", 7));
            let mut back = vec![0.0f32; 256];
            decode(&h, body, &mut back);
            let tol = if format == VbanFormat::Int16 { 1e-4 } else { 1e-6 };
            assert!(back.iter().zip(&st).all(|(a, b)| (a - b).abs() < tol), "{format:?}");
        }
        assert_eq!(frames_per_packet(2, VbanFormat::Float32), 179);
        assert_eq!(frames_per_packet(2, VbanFormat::Int16), 256);
        assert!(!encode(&st, 12_345, VbanFormat::Int16, "x", 0, &mut Vec::new()), "no index for that rate");
    }

    #[test]
    fn foreign_packets_are_refused() {
        let mut p = Vec::new();
        encode(&[0.5, -0.5], 44_100, VbanFormat::Int16, "A", 0, &mut p);
        assert!(parse(&p).is_some());
        assert!(parse(&p[..20]).is_none(), "too short");
        let mut text = p.clone();
        text[4] |= 0x40;
        assert!(parse(&text).is_none(), "a text packet");
        let mut codec = p.clone();
        codec[7] |= 0x10;
        assert!(parse(&codec).is_none(), "a compressed codec");
        let mut short = p.clone();
        short.truncate(HEADER_BYTES + 2);
        assert!(parse(&short).is_none(), "less audio than the header says");
        let mut bad = p;
        bad[0] = b'X';
        assert!(parse(&bad).is_none());
    }

    #[test]
    fn mono_streams_and_addresses() {
        // A mono 16-bit packet built by hand: both sides get it.
        let mut p = b"VBAN".to_vec();
        p.extend_from_slice(&[3, 1, 0, 1]);
        p.extend_from_slice(&[b'M'; 16]);
        p.extend_from_slice(&0u32.to_le_bytes());
        p.extend_from_slice(&16_384i16.to_le_bytes());
        p.extend_from_slice(&(-16_384i16).to_le_bytes());
        let (h, body) = parse(&p).unwrap();
        assert_eq!((h.channels, h.frames, h.name.len()), (1, 2, 16));
        let mut out = [0.0f32; 4];
        decode(&h, body, &mut out);
        assert_eq!(out, [0.5, 0.5, -0.5, -0.5]);
        assert!(check_address("192.168.1.20").is_ok());
        assert!(check_address("10.0.0.5").is_ok());
        assert!(check_address("127.0.0.1").is_ok());
        assert!(check_address("169.254.3.4").is_ok());
        assert!(check_address("8.8.8.8").unwrap_err().contains("isn't on the local network"));
        assert!(check_address("example.com").is_err());
        assert!(check_name("Stream1").is_ok() && check_name("").is_err() && check_name("seventeen chars!!").is_err());
    }
}
