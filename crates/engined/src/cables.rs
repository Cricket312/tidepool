//! Virtual cable management: exports each configured cable from the
//! in-process USB/IP server (127.0.0.1 only), attaches it with usbip-win2,
//! finds the Windows endpoints it produces, and detaches on exit.
//!
//! usbip.exe calls take a few hundred milliseconds, so they run on worker
//! threads and report back as `Ctl::Cable` messages.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tidepool_engine::cables::{CablePort, PortIo};
use tidepool_proto::ipc::{CableStatus, DeviceInfo, Flow};
use tidepool_proto::model::{CableConfig, CableModel, UsbipReceive, VirtualDevices};
use tidepool_usbip::model::{Format, Model};
use tidepool_usbip::uac1;
use tidepool_usbip::server::{CableSpec, CableStats, Server, ServerHandle};
use std::sync::atomic::Ordering;

use crate::server::Ctl;
use crate::usbipctl::{self, ReceiveMode};
use crate::{info, warn};

#[derive(Debug)]
pub enum CableEvent {
    Attached { id: u32, gen: u64, hub: u8 },
    AttachFailed { id: u32, gen: u64, error: String },
}

struct Cable {
    /// The configuration this export was made from.
    cfg: CableConfig,
    port: Arc<CablePort>,
    stats: Arc<CableStats>,
    hub: Option<u8>,
    attaching: bool,
    error: Option<String>,
    /// Bumped on every (re)export so late replies from an old attach are ignored.
    gen: u64,
    retries: u32,
    retry_at: Option<Instant>,
    /// Its USB/IP connection was seen up since it was last attached.
    link_seen: bool,
    /// When its connection ended without Tidepool detaching it (last minute).
    drops: Vec<Instant>,
}

/// After a cable's connection ends on its own, how long Windows gets to
/// remove the old device before it's attached again.
const REATTACH_AFTER: Duration = Duration::from_secs(2);
/// Attached again soon at most this often a minute; after that, once the
/// oldest of them is a minute old.
const MAX_REATTACH: usize = 3;
const REATTACH_PER: Duration = Duration::from_secs(60);

/// Whether an attached cable's connection has ended: it was seen up since the
/// attach (`seen` remembers that) and isn't now.
fn link_dropped(up: bool, seen: &mut bool) -> bool {
    if up {
        *seen = true;
        return false;
    }
    std::mem::take(seen)
}

/// When to attach a cable again whose connection just ended: in
/// `REATTACH_AFTER`, unless that happened `MAX_REATTACH` times in the last
/// minute; then when the oldest of those leaves the minute (`false`: not
/// soon). Records the drop.
fn reattach_at(drops: &mut Vec<Instant>, now: Instant) -> (Instant, bool) {
    drops.retain(|&t| now.duration_since(t) < REATTACH_PER);
    let soon = drops.len() < MAX_REATTACH;
    let at = if soon { now + REATTACH_AFTER } else { (drops[0] + REATTACH_PER).max(now + REATTACH_AFTER) };
    drops.push(now);
    (at, soon)
}

pub struct CableManager {
    server: Option<ServerHandle>,
    unavailable: Option<String>,
    tcp_port: u16,
    receive: ReceiveMode,
    cables: HashMap<u32, Cable>,
    ctl: Sender<Ctl>,
    gen: u64,
}

fn model(m: CableModel) -> Model {
    match m {
        CableModel::Uac1 => Model::Uac1,
        CableModel::Uac2 => Model::Uac2,
    }
}

fn receive_mode(vd: &VirtualDevices) -> ReceiveMode {
    match vd.usbip_receive {
        UsbipReceive::ZeroCopy => ReceiveMode::ZeroCopy,
        UsbipReceive::LowLatency => ReceiveMode::LowLatency,
    }
}

fn busid(id: u32) -> String {
    format!("1-{id}")
}

/// Does `cfg` export the same USB device as `other` (same name, model)?
fn same_device(a: &CableConfig, b: &CableConfig) -> bool {
    a.name == b.name && a.model == b.model && a.serial_rev == b.serial_rev && a.rate == b.rate && a.channels == b.channels
}

impl CableManager {
    pub fn new(vd: &VirtualDevices, ctl: Sender<Ctl>) -> Self {
        let mut m = CableManager { server: None, unavailable: None, tcp_port: vd.tcp_port, receive: receive_mode(vd), cables: HashMap::new(), ctl, gen: 0 };
        if usbipctl::exe().is_none() {
            m.unavailable = Some("usbip-win2 isn't installed (needed for virtual cables; see DRIVER.md)".into());
            return m;
        }
        let addr: SocketAddr = ([127, 0, 0, 1], vd.tcp_port).into();
        match Server::bind(addr, Vec::new()) {
            Ok(server) => {
                m.server = Some(server.handle());
                // The pacer completes a USB packet every 1 ms; without this the
                // waits overshoot by 2-3 ms (measured). Per-process since
                // Windows 10 2004.
                unsafe {
                    windows::Win32::Media::timeBeginPeriod(1);
                }
                std::thread::Builder::new().name("tp-usbip".into()).spawn(move || server.run()).expect("usbip server thread");
                info!("USB/IP server listening on {addr}");
            }
            Err(e) => {
                warn!("USB/IP server can't listen on {addr}: {e}");
                m.unavailable = Some(format!("can't listen on {addr}: {e}"));
            }
        }
        m
    }

    pub fn unavailable(&self) -> Option<String> {
        self.unavailable.clone()
    }

    /// Engine sides of every exported cable, by cable id.
    pub fn ports(&self) -> HashMap<u32, Arc<CablePort>> {
        self.cables.iter().map(|(id, c)| (*id, c.port.clone())).collect()
    }

    /// Bring exports and attachments in line with the configuration.
    /// Returns true if any cable is being attached (callers snapshot
    /// Windows' default devices first).
    pub fn sync(&mut self, vd: &VirtualDevices) -> bool {
        let Some(server) = self.server.clone() else { return false };
        let mode = receive_mode(vd);
        // A new receive mode only takes effect on attach: re-attach everything.
        let mode_changed = mode != self.receive;
        self.receive = mode;
        let wanted: Vec<&CableConfig> = vd.cables.iter().filter(|c| c.enabled).collect();
        // Remove cables that are gone, disabled, or now a different device.
        let stale: Vec<u32> = self
            .cables
            .iter()
            .filter(|(id, c)| mode_changed || !wanted.iter().any(|w| w.id == **id && same_device(w, &c.cfg)))
            .map(|(id, _)| *id)
            .collect();
        // Cables whose old device is (or is about to be) in Windows.
        let mut replaced = Vec::new();
        for id in stale {
            if let Some(c) = self.cables.remove(&id) {
                server.unexport(id);
                if c.hub.is_some() || c.attaching {
                    replaced.push(id);
                }
                if let Some(hub) = c.hub {
                    info!("detaching cable '{}' (hub port {hub})", c.cfg.name);
                    std::thread::spawn(move || {
                        if let Err(e) = usbipctl::detach(hub) {
                            warn!("detach of hub port {hub} failed: {e}");
                        }
                    });
                }
            }
        }
        let mut started = false;
        for w in wanted {
            if let Some(c) = self.cables.get_mut(&w.id) {
                c.cfg.tap = w.tap; // tap changes don't touch the USB device
                continue;
            }
            self.gen += 1;
            let port = CablePort::new(w.id, w.rate, w.channels as usize, w.model == CableModel::Uac2);
            let format = Format { rate: w.rate, channels: w.channels };
            let spec = CableSpec { name: w.device_name(), serial: w.usb_serial(), model: model(w.model), format, number: w.id };
            let stats = server.export(spec, Box::new(PortIo(port.clone())));
            self.cables.insert(
                w.id,
                Cable {
                    cfg: w.clone(),
                    port,
                    stats,
                    hub: None,
                    attaching: false,
                    error: None,
                    gen: self.gen,
                    retries: 0,
                    retry_at: None,
                    link_seen: false,
                    drops: Vec::new(),
                },
            );
            if replaced.contains(&w.id) {
                // The same cable re-attached (renamed, new format or model):
                // let Windows finish removing the old device first; attaching
                // meanwhile can fail and retry.
                if let Some(c) = self.cables.get_mut(&w.id) {
                    c.retry_at = Some(Instant::now() + Duration::from_secs(3));
                }
            } else {
                self.start_attach(w.id);
                started = true;
            }
        }
        started
    }

    fn start_attach(&mut self, id: u32) {
        let Some(c) = self.cables.get_mut(&id) else { return };
        c.attaching = true;
        c.retry_at = None;
        let (gen, tcp, ctl, name, mode) = (c.gen, self.tcp_port, self.ctl.clone(), c.cfg.name.clone(), self.receive);
        info!("attaching cable '{name}' ({})", busid(id));
        std::thread::spawn(move || {
            let ev = match usbipctl::attach(tcp, &busid(id), mode) {
                Ok(hub) => CableEvent::Attached { id, gen, hub },
                Err(error) => CableEvent::AttachFailed { id, gen, error },
            };
            let _ = ctl.send(Ctl::Cable(ev));
        });
    }

    pub fn on_event(&mut self, ev: CableEvent) {
        match ev {
            CableEvent::Attached { id, gen, hub } => {
                let Some(c) = self.cables.get_mut(&id).filter(|c| c.gen == gen) else {
                    // Removed meanwhile: undo.
                    std::thread::spawn(move || usbipctl::detach(hub));
                    return;
                };
                info!("cable '{}' attached on hub port {hub}", c.cfg.name);
                c.hub = Some(hub);
                c.attaching = false;
                c.error = None;
                c.retries = 0;
                c.link_seen = c.stats.attached.load(Ordering::SeqCst);
            }
            CableEvent::AttachFailed { id, gen, error } => {
                let Some(c) = self.cables.get_mut(&id).filter(|c| c.gen == gen) else { return };
                c.attaching = false;
                warn!("attaching cable '{}' failed: {error}", c.cfg.name);
                c.error = Some(error);
                // Typical cause: Windows is still removing the previous
                // instance of this device. Try again shortly.
                if c.retries < 3 {
                    c.retries += 1;
                    c.retry_at = Some(Instant::now() + Duration::from_secs(2));
                }
            }
        }
    }

    /// Notice cables whose connection ended without Tidepool detaching them
    /// (`usbip detach`, a driver reset), and run due attaches. Returns true if
    /// an attach started.
    pub fn tick(&mut self) -> bool {
        let now = Instant::now();
        for c in self.cables.values_mut() {
            if c.hub.is_none() || c.attaching || !link_dropped(c.stats.attached.load(Ordering::SeqCst), &mut c.link_seen) {
                continue;
            }
            c.hub = None;
            c.retries = 0;
            let (at, soon) = reattach_at(&mut c.drops, now);
            c.retry_at = Some(at);
            if soon {
                warn!("cable '{}' was detached outside Tidepool (its connection ended); attaching it again", c.cfg.name);
                c.error = Some("it was detached outside Tidepool; attaching it again".into());
            } else {
                warn!("cable '{}' keeps being detached outside Tidepool ({} times within a minute); attaching it again in a minute", c.cfg.name, MAX_REATTACH + 1);
                c.error = Some("it keeps being detached outside Tidepool; attaching it again in a minute".into());
            }
        }
        let due: Vec<u32> = self.cables.iter().filter(|(_, c)| c.retry_at.is_some_and(|t| now >= t)).map(|(id, _)| *id).collect();
        for id in &due {
            self.start_attach(*id);
        }
        !due.is_empty()
    }

    pub fn next_wake(&self) -> Option<Instant> {
        self.cables.values().filter_map(|c| c.retry_at).min()
    }

    /// Match attached cables to the endpoints Windows created for them: by
    /// USB serial number (stable), else by name ("Speakers (name)"). Returns
    /// true if any endpoint appeared, changed or disappeared.
    pub fn resolve_endpoints(&mut self, devices: &[DeviceInfo]) -> bool {
        let mut changed = false;
        for c in self.cables.values() {
            let serial = c.cfg.usb_serial();
            let suffix = format!("({})", c.cfg.device_name());
            let find = |flow: Flow| {
                let by_serial = devices
                    .iter()
                    .find(|d| d.flow == flow && d.usb.as_ref().is_some_and(|u| u.vid == uac1::VID && u.serial.eq_ignore_ascii_case(&serial)));
                by_serial.or_else(|| devices.iter().find(|d| d.flow == flow && d.usb.is_none() && d.name.ends_with(&suffix))).map(|d| d.id.clone())
            };
            let (play, rec) = if c.hub.is_some() { (find(Flow::Render), find(Flow::Capture)) } else { (None, None) };
            changed |= c.port.set_endpoints(play, rec);
        }
        changed
    }

    pub fn status(&self) -> Vec<CableStatus> {
        let mut v: Vec<CableStatus> = self
            .cables
            .iter()
            .map(|(id, c)| CableStatus {
                id: *id,
                name: c.cfg.name.clone(),
                attached: c.hub.is_some(),
                playback_endpoint: c.port.playback_endpoint(),
                recording_endpoint: c.port.recording_endpoint(),
                error: if c.attaching { None } else { c.error.clone() },
                packets: [c.stats.out_packets.load(Ordering::Relaxed), c.stats.in_packets.load(Ordering::Relaxed)],
                late_ms_max: c.stats.late_ms_max.swap(0, Ordering::Relaxed),
            })
            .collect();
        v.sort_by_key(|s| s.id);
        v
    }

    /// Detach everything (engine exit). Windows then removes the endpoints
    /// and restores whatever defaults it had before.
    pub fn shutdown(&mut self) {
        let hubs: Vec<(String, u8)> = self.cables.values().filter_map(|c| c.hub.map(|h| (c.cfg.name.clone(), h))).collect();
        for (name, hub) in hubs {
            match usbipctl::detach(hub) {
                Ok(()) => info!("detached cable '{name}'"),
                Err(e) => warn!("detaching cable '{name}' failed: {e}"),
            }
        }
        self.cables.clear();
    }
}

impl CableManager {
    /// Which cable (if any) this Windows endpoint belongs to.
    pub fn cable_for(&self, device: &DeviceInfo) -> Option<u32> {
        self.cables
            .iter()
            .find(|(_, c)| {
                let identity = match &device.usb {
                    Some(u) => u.vid == uac1::VID && u.serial.eq_ignore_ascii_case(&c.cfg.usb_serial()),
                    None => device.name.ends_with(&format!("({})", c.cfg.device_name())),
                };
                identity
                    || c.port.playback_endpoint().as_deref() == Some(device.id.as_str())
                    || c.port.recording_endpoint().as_deref() == Some(device.id.as_str())
            })
            .map(|(id, _)| *id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_drops_only_after_it_was_seen_up() {
        let mut seen = false;
        assert!(!link_dropped(false, &mut seen), "not up yet (attaching)");
        assert!(!link_dropped(true, &mut seen));
        assert!(!link_dropped(true, &mut seen));
        assert!(link_dropped(false, &mut seen), "ended");
        assert!(!link_dropped(false, &mut seen), "reported once");
    }

    #[test]
    fn three_quick_reattaches_a_minute_then_one_a_minute() {
        let t0 = Instant::now();
        let s = Duration::from_secs;
        let mut drops = Vec::new();
        for n in 0..3 {
            let now = t0 + s(n * 5);
            assert_eq!(reattach_at(&mut drops, now), (now + REATTACH_AFTER, true), "drop {n}");
        }
        // A fourth within the minute waits until the first is a minute old.
        assert_eq!(reattach_at(&mut drops, t0 + s(20)), (t0 + s(60), false));
        // Once the first ones have left the minute, soon again.
        let later = t0 + s(75);
        assert_eq!(reattach_at(&mut drops, later), (later + REATTACH_AFTER, true));
    }
}
