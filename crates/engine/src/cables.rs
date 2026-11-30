//! Virtual cable ports: the engine's side of a USB/IP virtual cable.
//!
//! A port lives as long as its cable exists, across engine rebuilds. The
//! USB/IP server's pacer thread calls into it once per packet (1 ms, or
//! 125 µs for large UAC2 formats), and each engine build connects fresh clock
//! bridges to it:
//!
//! - **Playback side** (apps play into the cable): either Windows' endpoint
//!   loopback tap (see `engine::cable_tap_thread`, the default: measured
//!   20 ms vs 34 ms) or the USB/IP packets themselves, pushed here into the
//!   strips' bridges. Each strip takes its own channels (`InputChannels`).
//! - **Recording side** (apps record from the cable): each bus feeding the
//!   cable fills one channel pair. Buses are pulled here, one packet at a
//!   time, through drift-compensating bridges (the cable's clock is this
//!   PC's QPC, the mixer runs on the main output device's clock). Channels
//!   no bus feeds are silent.
//!
//! The cable's rate can differ from the engine's: the bridges convert.
//!
//! The pacer never waits for the control side: if a rebuild holds the lock,
//! that packet carries silence.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tidepool_proto::model::InputChannels;
use tidepool_usbip::server::CableIo;

use crate::bridge::{BridgeConsumer, BridgeProducer};
use crate::win::stream::map_to_stereo;

/// Largest packet the pacer hands over, in frames (1 ms at 192 kHz + 1).
const MAX_PACKET_FRAMES: usize = 193;

#[derive(Default)]
struct Link {
    /// Strips reading the playback side through USB/IP, with their channels.
    to_strips: Vec<(BridgeProducer, InputChannels)>,
    /// Buses feeding the recording side, by first channel of their pair.
    from_buses: Vec<(u16, BridgeConsumer)>,
    /// Stereo scratch for one packet.
    stereo: Vec<f32>,
}

#[derive(Default)]
struct Endpoints {
    playback: Option<String>,
    recording: Option<String>,
}

#[derive(Default)]
pub struct CablePort {
    pub id: u32,
    pub rate: u32,
    pub channels: usize,
    /// Windows shows the recording side as "Line (name)" (UAC2) rather
    /// than "Microphone (name)" (UAC1).
    pub line_input: bool,
    link: Mutex<Link>,
    endpoints: Mutex<Endpoints>,
    /// Windows is streaming the playback / recording side.
    pub playing: AtomicBool,
    pub recording: AtomicBool,
}

impl CablePort {
    pub fn new(id: u32, rate: u32, channels: usize, line_input: bool) -> Arc<Self> {
        let link = Link { stereo: vec![0.0; MAX_PACKET_FRAMES * 2], ..Default::default() };
        Arc::new(CablePort { id, rate, channels, line_input, link: Mutex::new(link), ..Default::default() })
    }

    /// A 48 kHz stereo port (UAC1 cables, tests).
    pub fn stereo_48k(id: u32) -> Arc<Self> {
        Self::new(id, 48_000, 2, false)
    }

    /// What Windows calls the recording side (see
    /// `tidepool_usbip::uac2::RECORD_TERMINAL_TYPE`).
    pub fn recording_label(&self) -> &'static str {
        if self.line_input { "Line" } else { "Microphone" }
    }

    /// Frames per 1 ms (for status).
    pub fn frames_per_ms(&self) -> u32 {
        self.rate.div_ceil(1000)
    }

    /// Record the Windows endpoint IDs of the cable's sides. Returns true if
    /// they changed.
    pub fn set_endpoints(&self, playback: Option<String>, recording: Option<String>) -> bool {
        let mut e = self.endpoints.lock().unwrap();
        let changed = e.playback != playback || e.recording != recording;
        e.playback = playback;
        e.recording = recording;
        changed
    }

    /// The "Speakers (cable)" endpoint apps play into.
    pub fn playback_endpoint(&self) -> Option<String> {
        self.endpoints.lock().unwrap().playback.clone()
    }

    /// The "Microphone (cable)" endpoint apps record from.
    pub fn recording_endpoint(&self) -> Option<String> {
        self.endpoints.lock().unwrap().recording.clone()
    }

    pub(crate) fn connect(&self, to_strips: Vec<(BridgeProducer, InputChannels)>, from_buses: Vec<(u16, BridgeConsumer)>) {
        let mut l = self.link.lock().unwrap();
        l.to_strips = to_strips;
        l.from_buses = from_buses;
    }

    pub(crate) fn disconnect(&self) {
        self.connect(Vec::new(), Vec::new());
    }
}

/// Adapter handed to the USB/IP server.
pub struct PortIo(pub Arc<CablePort>);

impl CableIo for PortIo {
    fn played(&mut self, samples: &[f32]) {
        let ch = self.0.channels.max(1);
        if let Ok(mut l) = self.0.link.try_lock() {
            let l = &mut *l;
            let frames = (samples.len() / ch).min(l.stereo.len() / 2);
            for (p, sel) in &mut l.to_strips {
                if ch == 2 && *sel == InputChannels::Auto {
                    p.push(&samples[..frames * 2]);
                } else {
                    let st = &mut l.stereo[..frames * 2];
                    map_to_stereo(&samples[..frames * ch], ch, *sel, st);
                    p.push(st);
                }
            }
        }
    }

    fn capture(&mut self, out: &mut [f32], nominal: usize) -> usize {
        let ch = self.0.channels.max(1);
        let n = nominal.min(out.len() / ch).min(MAX_PACKET_FRAMES);
        let buf = &mut out[..n * ch];
        buf.fill(0.0);
        if let Ok(mut l) = self.0.link.try_lock() {
            let l = &mut *l;
            for (first, c) in &mut l.from_buses {
                let first = *first as usize;
                if first + 1 >= ch {
                    continue;
                }
                if ch == 2 {
                    c.pull(buf);
                    continue;
                }
                let st = &mut l.stereo[..n * 2];
                c.pull(st);
                for (frame, s) in buf.chunks_exact_mut(ch).zip(st.chunks_exact(2)) {
                    frame[first] = s[0];
                    frame[first + 1] = s[1];
                }
            }
        }
        n
    }

    fn streaming(&mut self, playback: bool, record: bool) {
        self.0.playing.store(playback, Ordering::Relaxed);
        self.0.recording.store(record, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::bridge;

    static NS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
    fn clock() -> i64 {
        NS.load(Ordering::Relaxed)
    }

    #[test]
    fn strips_take_their_channels_and_buses_fill_their_pairs() {
        // An 8-channel cable: one strip on channels 7-8, one on Auto (1-2);
        // buses on channels 1-2 and 5-6.
        let port = CablePort::new(1, 48_000, 8, true);
        let (p78, mut c78) = bridge(48_000, 4800, 0, clock);
        let (p12, mut c12) = bridge(48_000, 4800, 0, clock);
        let (mut b12, q12) = bridge(48_000, 4800, 0, clock);
        let (mut b56, q56) = bridge(48_000, 4800, 0, clock);
        port.connect(vec![(p78, InputChannels::Stereo { left: 6, right: 7 }), (p12, InputChannels::Auto)], vec![(0, q12), (4, q56)]);
        let mut io = PortIo(port.clone());

        // Playback side: frame values = channel number. One packet in, one
        // packet out per strip, as in steady state.
        let packet: Vec<f32> = (0..48 * 8).map(|i| (i % 8) as f32).collect();
        let (mut o78, mut o12) = (vec![0.0f32; 96], vec![0.0f32; 96]);
        for _ in 0..10 {
            io.played(&packet);
            c78.pull(&mut o78);
            c12.pull(&mut o12);
        }
        assert!(o78.chunks_exact(2).all(|f| (f[0] - 6.0).abs() < 1e-3 && (f[1] - 7.0).abs() < 1e-3), "7-8: {:?}", &o78[..4]);
        assert!(o12.chunks_exact(2).all(|f| f[0].abs() < 1e-3 && (f[1] - 1.0).abs() < 1e-3), "1-2: {:?}", &o12[..4]);

        // Recording side: bus 1-2 plays 0.25/0.5, bus 5-6 plays -0.25/-0.5.
        let mut rec = vec![9.0f32; 49 * 8];
        for _ in 0..10 {
            b12.push(&[0.25, 0.5].repeat(48));
            b56.push(&[-0.25, -0.5].repeat(48));
            assert_eq!(io.capture(&mut rec, 48), 48);
        }
        let f = &rec[47 * 8..48 * 8];
        assert!((f[0] - 0.25).abs() < 1e-3 && (f[1] - 0.5).abs() < 1e-3, "{f:?}");
        assert!(f[2] == 0.0 && f[3] == 0.0 && f[6] == 0.0 && f[7] == 0.0, "unfed channels are silent: {f:?}");
        assert!((f[4] + 0.25).abs() < 1e-3 && (f[5] + 0.5).abs() < 1e-3, "{f:?}");
    }
}
