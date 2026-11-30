//! Which USB Audio Class a virtual cable emulates, and its stream format.
//!
//! Both classes share the cable shape (interfaces, endpoint addresses, one
//! format used by both directions) and differ in descriptors, class
//! requests, USB speed and sample packing:
//!
//! - UAC1 (full speed): 48 kHz stereo, 24-bit, 1 ms packets. Measured
//!   lowest latency; the default.
//! - UAC2 (high speed): 2, 4, 6 or 8 channels at 44.1 to 192 kHz, 24-bit in
//!   4-byte slots. A format whose 1 ms packet would exceed 1024 bytes uses a
//!   packet every high-speed microframe (125 µs) instead, like real UAC2
//!   interfaces do.

use crate::proto::{SPEED_FULL, SPEED_HIGH};
use crate::uac1::{self, ControlEffect};
use crate::uac2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    /// USB Audio 1.0, full speed: Windows' `usbaudio.sys`.
    Uac1,
    /// USB Audio 2.0, high speed: Windows' `usbaudio2.sys`.
    Uac2,
}

/// A cable's stream format (the same for playback and recording).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub rate: u32,
    pub channels: u16,
}

impl Format {
    pub const STEREO_48K: Format = Format { rate: 48_000, channels: 2 };
}

impl Default for Format {
    fn default() -> Self {
        Format::STEREO_48K
    }
}

/// Sample rates a UAC2 cable can run at.
pub const UAC2_RATES: [u32; 6] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000];
/// Channel counts a UAC2 cable can have.
pub const UAC2_CHANNELS: [u16; 4] = [2, 4, 6, 8];
/// Largest isochronous packet without high-bandwidth transactions.
const MAX_ISO_PACKET: usize = 1024;

impl Model {
    pub fn product_id(self) -> u16 {
        match self {
            Model::Uac1 => uac1::PID,
            Model::Uac2 => uac2::PID,
        }
    }
    pub fn speed(self) -> u32 {
        match self {
            Model::Uac1 => SPEED_FULL,
            Model::Uac2 => SPEED_HIGH,
        }
    }
    pub fn device_class(self) -> (u8, u8, u8) {
        match self {
            Model::Uac1 => (0, 0, 0),
            Model::Uac2 => (0xEF, 0x02, 0x01),
        }
    }
    pub fn interfaces(self) -> Vec<(u8, u8, u8)> {
        let p = match self {
            Model::Uac1 => 0x00,
            Model::Uac2 => 0x20,
        };
        vec![(1, 1, p), (1, 2, p), (1, 2, p)]
    }

    /// Whether this class can carry `f`.
    pub fn supports(self, f: Format) -> bool {
        match self {
            Model::Uac1 => f == Format::STEREO_48K,
            Model::Uac2 => UAC2_RATES.contains(&f.rate) && UAC2_CHANNELS.contains(&f.channels),
        }
    }

    fn subslot(self) -> usize {
        match self {
            Model::Uac1 => uac1::SUBFRAME,
            Model::Uac2 => uac2::SUBSLOT,
        }
    }

    /// Bytes per frame (all channels).
    pub fn frame_bytes(self, f: Format) -> usize {
        f.channels as usize * self.subslot()
    }

    /// Most frames in one packet: the nominal count rounded up, plus one for
    /// rate adaptation.
    pub fn max_frames(self, f: Format) -> usize {
        (f.rate as u64 * self.packet_us(f) as u64).div_ceil(1_000_000) as usize + 1
    }

    /// Packet interval in microseconds: 1 ms, or 125 µs (one per high-speed
    /// microframe) when a 1 ms packet wouldn't fit in 1024 bytes.
    pub fn packet_us(self, f: Format) -> u32 {
        let frames_1ms = (f.rate as usize).div_ceil(1000) + 1;
        match self {
            Model::Uac2 if frames_1ms * self.frame_bytes(f) > MAX_ISO_PACKET => 125,
            _ => 1000,
        }
    }

    /// wMaxPacketSize of the streaming endpoints.
    pub fn max_packet(self, f: Format) -> usize {
        self.max_frames(f) * self.frame_bytes(f)
    }

    pub fn decode(self, f: Format, bytes: &[u8], out: &mut Vec<f32>) {
        let usable = bytes.len() - bytes.len() % self.frame_bytes(f);
        match self {
            Model::Uac1 => uac1::decode_s24(&bytes[..usable], out),
            Model::Uac2 => uac2::decode(&bytes[..usable], out),
        }
    }
    pub fn encode(self, samples: &[f32], out: &mut Vec<u8>) {
        match self {
            Model::Uac1 => uac1::encode_s24(samples, out),
            Model::Uac2 => uac2::encode(samples, out),
        }
    }
    pub fn control(
        self,
        f: Format,
        setup: [u8; 8],
        configured: &mut bool,
        alts: &mut [u16; 3],
        product: &str,
        serial: &str,
    ) -> (Result<Vec<u8>, ()>, ControlEffect) {
        match self {
            Model::Uac1 => uac1::control(setup, configured, alts, product, serial),
            Model::Uac2 => uac2::control(f, setup, configured, alts, product, serial),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_sizes_fit_and_pick_the_interval() {
        // UAC1 and stereo 48 kHz UAC2 keep the measured 1 ms packets.
        assert_eq!(Model::Uac1.packet_us(Format::STEREO_48K), 1000);
        assert_eq!(Model::Uac1.max_packet(Format::STEREO_48K), uac1::MAX_PACKET);
        assert_eq!(Model::Uac2.packet_us(Format::STEREO_48K), 1000);
        assert_eq!(Model::Uac2.max_packet(Format::STEREO_48K), 49 * 8);
        // 4 channels at 48 kHz still fit 1 ms (784 bytes); 6 don't.
        assert_eq!(Model::Uac2.packet_us(Format { rate: 48_000, channels: 4 }), 1000);
        assert_eq!(Model::Uac2.packet_us(Format { rate: 48_000, channels: 6 }), 125);
        // Every UAC2 format fits one packet of at most 1024 bytes.
        for rate in UAC2_RATES {
            for channels in UAC2_CHANNELS {
                let f = Format { rate, channels };
                assert!(Model::Uac2.max_packet(f) <= 1024, "{f:?}: {} bytes", Model::Uac2.max_packet(f));
                let nominal = rate as f64 * Model::Uac2.packet_us(f) as f64 / 1e6;
                assert!(Model::Uac2.max_frames(f) as f64 >= nominal + 1.0, "{f:?}");
            }
        }
        // 192 kHz, 8 channels: 24 frames per microframe, 25 max, 800 bytes.
        assert_eq!(Model::Uac2.max_frames(Format { rate: 192_000, channels: 8 }), 25);
        // 44.1 kHz: 5.5125 frames per microframe -> 7 max.
        assert_eq!(Model::Uac2.max_frames(Format { rate: 44_100, channels: 8 }), 7);
    }

    #[test]
    fn supported_formats() {
        assert!(Model::Uac1.supports(Format::STEREO_48K));
        assert!(!Model::Uac1.supports(Format { rate: 96_000, channels: 2 }));
        assert!(!Model::Uac1.supports(Format { rate: 48_000, channels: 8 }));
        assert!(Model::Uac2.supports(Format { rate: 192_000, channels: 8 }));
        assert!(!Model::Uac2.supports(Format { rate: 32_000, channels: 2 }));
        assert!(!Model::Uac2.supports(Format { rate: 48_000, channels: 3 }));
    }
}
