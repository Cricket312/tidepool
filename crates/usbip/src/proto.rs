//! USB/IP protocol 1.1.1 wire format (all integers big-endian).
//!
//! Connection flow: the client sends an operation request (`OP_REQ_DEVLIST`
//! or `OP_REQ_IMPORT`). After a successful import, the same TCP connection
//! carries URB traffic: `CMD_SUBMIT`/`RET_SUBMIT` and `CMD_UNLINK`/
//! `RET_UNLINK`, each with a 48-byte header.

use std::io::{self, Read};

pub const VERSION: u16 = 0x0111;
pub const OP_REQ_DEVLIST: u16 = 0x8005;
pub const OP_REP_DEVLIST: u16 = 0x0005;
pub const OP_REQ_IMPORT: u16 = 0x8003;
pub const OP_REP_IMPORT: u16 = 0x0003;

pub const CMD_SUBMIT: u32 = 1;
pub const CMD_UNLINK: u32 = 2;
pub const RET_SUBMIT: u32 = 3;
pub const RET_UNLINK: u32 = 4;

pub const DIR_OUT: u32 = 0;
pub const DIR_IN: u32 = 1;

pub const SPEED_FULL: u32 = 2;
pub const SPEED_HIGH: u32 = 3;

/// Linux errno values used in URB status fields.
pub const EPIPE: i32 = -32; // stall
pub const ECONNRESET: i32 = -104; // unlinked

/// Exported-device record (312 bytes, plus 4 bytes per interface in device lists).
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceRecord {
    pub path: String,
    pub busid: String,
    pub busnum: u32,
    pub devnum: u32,
    pub speed: u32,
    pub vendor: u16,
    pub product: u16,
    pub bcd_device: u16,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    pub config_value: u8,
    pub num_configs: u8,
    /// (class, subclass, protocol) per interface.
    pub interfaces: Vec<(u8, u8, u8)>,
}

fn put_fixed_str(buf: &mut Vec<u8>, s: &str, len: usize) {
    let b = s.as_bytes();
    let n = b.len().min(len - 1);
    buf.extend_from_slice(&b[..n]);
    buf.resize(buf.len() + (len - n), 0);
}

impl DeviceRecord {
    pub fn devid(&self) -> u32 {
        (self.busnum << 16) | self.devnum
    }

    pub fn write(&self, buf: &mut Vec<u8>, with_interfaces: bool) {
        put_fixed_str(buf, &self.path, 256);
        put_fixed_str(buf, &self.busid, 32);
        buf.extend_from_slice(&self.busnum.to_be_bytes());
        buf.extend_from_slice(&self.devnum.to_be_bytes());
        buf.extend_from_slice(&self.speed.to_be_bytes());
        buf.extend_from_slice(&self.vendor.to_be_bytes());
        buf.extend_from_slice(&self.product.to_be_bytes());
        buf.extend_from_slice(&self.bcd_device.to_be_bytes());
        buf.extend_from_slice(&[
            self.class,
            self.subclass,
            self.protocol,
            self.config_value,
            self.num_configs,
            self.interfaces.len() as u8,
        ]);
        if with_interfaces {
            for &(c, s, p) in &self.interfaces {
                buf.extend_from_slice(&[c, s, p, 0]);
            }
        }
    }
}

pub fn op_header(code: u16, status: u32) -> Vec<u8> {
    let mut b = Vec::with_capacity(8);
    b.extend_from_slice(&VERSION.to_be_bytes());
    b.extend_from_slice(&code.to_be_bytes());
    b.extend_from_slice(&status.to_be_bytes());
    b
}

pub fn read_u16(r: &mut impl Read) -> io::Result<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_be_bytes(b))
}

pub fn read_u32(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_be_bytes(b))
}

fn read_i32(r: &mut impl Read) -> io::Result<i32> {
    Ok(read_u32(r)? as i32)
}

/// One isochronous packet descriptor (16 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IsoDesc {
    pub offset: u32,
    pub length: u32,
    pub actual_length: u32,
    pub status: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Submit {
    pub seqnum: u32,
    pub devid: u32,
    pub direction: u32,
    pub ep: u32,
    pub transfer_flags: u32,
    pub transfer_buffer_length: u32,
    pub start_frame: i32,
    /// Number of isochronous packets; `None` for non-isochronous transfers.
    pub iso_packets: Option<u32>,
    pub interval: i32,
    pub setup: [u8; 8],
    /// OUT payload (empty for IN).
    pub data: Vec<u8>,
    pub iso: Vec<IsoDesc>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    Submit(Submit),
    Unlink { seqnum: u32, unlink_seqnum: u32 },
}

/// Upper bounds that protect the server from malformed or hostile input.
const MAX_TRANSFER: u32 = 1 << 20;
const MAX_ISO_PACKETS: u32 = 1024;

pub fn read_incoming(r: &mut impl Read) -> io::Result<Incoming> {
    let command = read_u32(r)?;
    let seqnum = read_u32(r)?;
    let devid = read_u32(r)?;
    let direction = read_u32(r)?;
    let ep = read_u32(r)?;
    match command {
        CMD_SUBMIT => {
            let transfer_flags = read_u32(r)?;
            let transfer_buffer_length = read_u32(r)?;
            let start_frame = read_i32(r)?;
            let npk = read_u32(r)?;
            let interval = read_i32(r)?;
            let mut setup = [0u8; 8];
            r.read_exact(&mut setup)?;
            if transfer_buffer_length > MAX_TRANSFER {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "transfer too large"));
            }
            // Non-isochronous transfers use 0 or 0xFFFFFFFF here.
            let iso_packets = (npk != 0 && npk != u32::MAX).then_some(npk);
            if iso_packets.is_some_and(|n| n > MAX_ISO_PACKETS) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "too many iso packets"));
            }
            let mut data = Vec::new();
            if direction == DIR_OUT && transfer_buffer_length > 0 {
                data.resize(transfer_buffer_length as usize, 0);
                r.read_exact(&mut data)?;
            }
            let mut iso = Vec::new();
            if let Some(n) = iso_packets {
                for _ in 0..n {
                    iso.push(IsoDesc {
                        offset: read_u32(r)?,
                        length: read_u32(r)?,
                        actual_length: read_u32(r)?,
                        status: read_i32(r)?,
                    });
                }
            }
            Ok(Incoming::Submit(Submit {
                seqnum,
                devid,
                direction,
                ep,
                transfer_flags,
                transfer_buffer_length,
                start_frame,
                iso_packets,
                interval,
                setup,
                data,
                iso,
            }))
        }
        CMD_UNLINK => {
            let unlink_seqnum = read_u32(r)?;
            let mut pad = [0u8; 24];
            r.read_exact(&mut pad)?;
            Ok(Incoming::Unlink { seqnum, unlink_seqnum })
        }
        other => Err(io::Error::new(io::ErrorKind::InvalidData, format!("unknown USB/IP command {other:#x}"))),
    }
}

/// Encode a RET_SUBMIT. As in the Linux reference server, the basic-header
/// devid/direction/ep are zero (the client matches replies by seqnum), and
/// isochronous IN data is sent packed (each packet's `actual_length` bytes in
/// order), followed by the packet descriptors.
pub fn ret_submit(seqnum: u32, status: i32, actual_length: u32, start_frame: i32, data: &[u8], iso: Option<&[IsoDesc]>) -> Vec<u8> {
    let mut b = Vec::with_capacity(48 + data.len() + iso.map_or(0, |d| d.len() * 16));
    for v in [RET_SUBMIT, seqnum, 0, 0, 0] {
        b.extend_from_slice(&v.to_be_bytes());
    }
    b.extend_from_slice(&status.to_be_bytes());
    b.extend_from_slice(&actual_length.to_be_bytes());
    b.extend_from_slice(&start_frame.to_be_bytes());
    let npk: u32 = iso.map_or(u32::MAX, |d| d.len() as u32);
    b.extend_from_slice(&npk.to_be_bytes());
    let errors = iso.map_or(0, |d| d.iter().filter(|p| p.status != 0).count() as u32);
    b.extend_from_slice(&errors.to_be_bytes());
    b.extend_from_slice(&[0u8; 8]);
    b.extend_from_slice(data);
    if let Some(descs) = iso {
        for d in descs {
            b.extend_from_slice(&d.offset.to_be_bytes());
            b.extend_from_slice(&d.length.to_be_bytes());
            b.extend_from_slice(&d.actual_length.to_be_bytes());
            b.extend_from_slice(&d.status.to_be_bytes());
        }
    }
    b
}

pub fn ret_unlink(seqnum: u32, status: i32) -> Vec<u8> {
    let mut b = Vec::with_capacity(48);
    for v in [RET_UNLINK, seqnum, 0, 0, 0] {
        b.extend_from_slice(&v.to_be_bytes());
    }
    b.extend_from_slice(&status.to_be_bytes());
    b.extend_from_slice(&[0u8; 24]);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_record_sizes() {
        let d = DeviceRecord {
            path: "/tidepool/1".into(),
            busid: "1-1".into(),
            busnum: 1,
            devnum: 1,
            speed: SPEED_FULL,
            vendor: 0x1209,
            product: 1,
            bcd_device: 0x100,
            class: 0,
            subclass: 0,
            protocol: 0,
            config_value: 1,
            num_configs: 1,
            interfaces: vec![(1, 1, 0), (1, 2, 0), (1, 2, 0)],
        };
        let mut a = Vec::new();
        d.write(&mut a, false);
        assert_eq!(a.len(), 312);
        let mut b = Vec::new();
        d.write(&mut b, true);
        assert_eq!(b.len(), 312 + 12);
        assert_eq!(d.devid(), 0x0001_0001);
    }

    #[test]
    fn submit_round_trip_with_iso_out() {
        // Build a CMD_SUBMIT for 2 iso OUT packets of 6 bytes each.
        let mut m = Vec::new();
        for v in [CMD_SUBMIT, 7, 0x0001_0001, DIR_OUT, 1, 0, 12] {
            m.extend_from_slice(&v.to_be_bytes());
        }
        m.extend_from_slice(&0i32.to_be_bytes()); // start_frame
        m.extend_from_slice(&2u32.to_be_bytes()); // packets
        m.extend_from_slice(&1i32.to_be_bytes()); // interval
        m.extend_from_slice(&[0u8; 8]);
        m.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
        for (off, len) in [(0u32, 6u32), (6, 6)] {
            for v in [off, len, 0, 0] {
                m.extend_from_slice(&v.to_be_bytes());
            }
        }
        let Incoming::Submit(s) = read_incoming(&mut &m[..]).unwrap() else { panic!() };
        assert_eq!(s.seqnum, 7);
        assert_eq!(s.iso_packets, Some(2));
        assert_eq!(s.data.len(), 12);
        assert_eq!(s.iso[1], IsoDesc { offset: 6, length: 6, actual_length: 0, status: 0 });
    }

    #[test]
    fn ret_submit_layout() {
        let iso = [IsoDesc { offset: 0, length: 294, actual_length: 288, status: 0 }];
        let b = ret_submit(9, 0, 288, 0, &[0u8; 288], Some(&iso));
        assert_eq!(b.len(), 48 + 288 + 16);
        assert_eq!(u32::from_be_bytes(b[0..4].try_into().unwrap()), RET_SUBMIT);
        assert_eq!(u32::from_be_bytes(b[4..8].try_into().unwrap()), 9);
        assert_eq!(u32::from_be_bytes(b[32..36].try_into().unwrap()), 1); // packets
        let u = ret_unlink(3, ECONNRESET);
        assert_eq!(u.len(), 48);
    }

    #[test]
    fn rejects_oversized_transfers() {
        let mut m = Vec::new();
        for v in [CMD_SUBMIT, 1, 0, DIR_IN, 2, 0, MAX_TRANSFER + 1, 0, 0, 0] {
            m.extend_from_slice(&v.to_be_bytes());
        }
        m.extend_from_slice(&[0u8; 8]);
        assert!(read_incoming(&mut &m[..]).is_err());
    }
}
