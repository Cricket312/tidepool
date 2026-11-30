//! In-process USB/IP client that streams through a loopback cable the way a
//! USB host does, to benchmark Tidepool's side of the transport without any
//! driver: throughput, pacing, transport latency and bit-exactness.

use std::collections::{HashSet, VecDeque};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Instant;

use tidepool_usbip::proto::*;
use tidepool_usbip::uac1;

fn submit(seq: u32, dir: u32, ep: u32, setup: [u8; 8], len: u32, iso: &[(u32, u32)], data: &[u8]) -> Vec<u8> {
    let mut m = Vec::new();
    for v in [CMD_SUBMIT, seq, 0x0001_0001, dir, ep, 0, len] {
        m.extend_from_slice(&v.to_be_bytes());
    }
    m.extend_from_slice(&0i32.to_be_bytes());
    let npk = if iso.is_empty() { u32::MAX } else { iso.len() as u32 };
    m.extend_from_slice(&npk.to_be_bytes());
    m.extend_from_slice(&1i32.to_be_bytes());
    m.extend_from_slice(&setup);
    m.extend_from_slice(data);
    for &(o, l) in iso {
        for v in [o, l, 0, 0] {
            m.extend_from_slice(&v.to_be_bytes());
        }
    }
    m
}

pub struct Report {
    pub seconds: f64,
    pub out_packets_per_s: f64,
    pub in_packets_per_s: f64,
    pub latency_ms: Vec<f64>,
    pub mismatches: u64,
    pub compared: u64,
}

const WRAP: i32 = 1 << 20;

fn pattern(counter: u64) -> i32 {
    (counter % WRAP as u64) as i32 - WRAP / 2
}

/// Stream for `secs` with `per_urb` packets per URB and `in_flight` URBs
/// queued per direction (like a host driver's ring of URBs).
pub fn run(addr: SocketAddr, secs: f64, per_urb: u32, in_flight: u32) -> std::io::Result<Report> {
    let mut w = TcpStream::connect(addr)?;
    w.set_nodelay(true)?;
    let mut r = w.try_clone()?;
    let mut req = Vec::new();
    req.extend_from_slice(&VERSION.to_be_bytes());
    req.extend_from_slice(&OP_REQ_IMPORT.to_be_bytes());
    req.extend_from_slice(&0u32.to_be_bytes());
    let mut busid = [0u8; 32];
    busid[..3].copy_from_slice(b"1-1");
    req.extend_from_slice(&busid);
    w.write_all(&req)?;
    let mut rep = vec![0u8; 8 + 312];
    r.read_exact(&mut rep)?;
    for (seq, setup) in [(1u32, [0x00, 9, 1, 0, 0, 0, 0, 0]), (2, [0x01, 11, 1, 0, 1, 0, 0, 0]), (3, [0x01, 11, 1, 0, 2, 0, 0, 0])] {
        w.write_all(&submit(seq, DIR_OUT, 0, setup, 0, &[], &[]))?;
        let mut h = [0u8; 48];
        r.read_exact(&mut h)?;
    }

    let frames_per_urb = per_urb as usize * uac1::FRAMES_PER_PACKET;
    let mut seq = 100u32;
    let mut counter: u64 = 0;
    // First pattern value of each OUT URB and when it was submitted.
    let mut marks: VecDeque<(i32, Instant)> = VecDeque::new();
    let mut out_seqs = HashSet::new();

    let send_out = |w: &mut TcpStream, seq: u32, counter: &mut u64, marks: &mut VecDeque<(i32, Instant)>| -> std::io::Result<()> {
        let mut samples = Vec::with_capacity(frames_per_urb * 2);
        marks.push_back((pattern(*counter), Instant::now()));
        for _ in 0..frames_per_urb {
            let v = pattern(*counter) as f32 / 8_388_608.0;
            samples.push(v);
            samples.push(v);
            *counter += 1;
        }
        let mut pcm = Vec::new();
        uac1::encode_s24(&samples, &mut pcm);
        let iso: Vec<(u32, u32)> = (0..per_urb).map(|i| (i * 288, 288)).collect();
        w.write_all(&submit(seq, DIR_OUT, uac1::EP_PLAYBACK, [0; 8], pcm.len() as u32, &iso, &pcm))
    };
    let send_in = |w: &mut TcpStream, seq: u32| -> std::io::Result<()> {
        let mp = uac1::MAX_PACKET as u32;
        let iso: Vec<(u32, u32)> = (0..per_urb).map(|i| (i * mp, mp)).collect();
        w.write_all(&submit(seq, DIR_IN, uac1::EP_RECORD, [0; 8], per_urb * mp, &iso, &[]))
    };

    for _ in 0..in_flight {
        seq += 1;
        out_seqs.insert(seq);
        send_out(&mut w, seq, &mut counter, &mut marks)?;
        seq += 1;
        send_in(&mut w, seq)?;
    }

    let start = Instant::now();
    let (mut out_pk, mut in_pk) = (0u64, 0u64);
    let mut latencies = Vec::new();
    let (mut mismatches, mut compared) = (0u64, 0u64);
    let mut expect: Option<i32> = None;
    while start.elapsed().as_secs_f64() < secs {
        let mut h = [0u8; 48];
        r.read_exact(&mut h)?;
        let g = |i: usize| u32::from_be_bytes(h[i..i + 4].try_into().unwrap());
        let (rseq, actual, npk) = (g(4), g(24) as usize, g(32));
        if out_seqs.remove(&rseq) {
            let mut d = vec![0u8; npk as usize * 16];
            r.read_exact(&mut d)?;
            out_pk += npk as u64;
            seq += 1;
            out_seqs.insert(seq);
            send_out(&mut w, seq, &mut counter, &mut marks)?;
            continue;
        }
        let mut data = vec![0u8; actual];
        r.read_exact(&mut data)?;
        let mut d = vec![0u8; npk as usize * 16];
        r.read_exact(&mut d)?;
        let now = Instant::now();
        in_pk += npk as u64;
        let mut back = Vec::new();
        uac1::decode_s24(&data, &mut back);
        for fr in back.chunks_exact(2) {
            let v = (fr[0] * 8_388_608.0).round() as i32;
            if expect.is_none() && v != pattern(0) {
                continue; // priming silence before the stream starts
            }
            if let Some((mark, t)) = marks.front().copied() {
                if mark == v {
                    latencies.push(now.duration_since(t).as_secs_f64() * 1000.0);
                    marks.pop_front();
                }
            }
            if let Some(e) = expect {
                compared += 1;
                if v != e || fr[1] != fr[0] {
                    mismatches += 1;
                }
            }
            let next = v + 1;
            expect = Some(if next >= WRAP / 2 { -WRAP / 2 } else { next });
        }
        while marks.len() > 256 {
            marks.pop_front();
        }
        seq += 1;
        send_in(&mut w, seq)?;
    }
    let el = start.elapsed().as_secs_f64();
    Ok(Report {
        seconds: el,
        out_packets_per_s: out_pk as f64 / el,
        in_packets_per_s: in_pk as f64 / el,
        latency_ms: latencies,
        mismatches,
        compared,
    })
}
