//! The Windows sound settings Tidepool's cables touch, for the uninstaller.
//!
//! Windows makes a cable its default device when it first appears, and the
//! user may also choose a cable as a default or send apps to one. Removing
//! Tidepool takes the cables away (the engine detaches them as it closes),
//! and Windows then picks some other device by itself. So the installer
//! records the default devices as they were before Tidepool (never a
//! cable), and the uninstaller puts those back, but only for the defaults
//! that were a cable, so a choice the user made since stays. Apps that were
//! sent to a cable go back to following the default (those running; for
//! the others Windows uses the default once the cable is gone).

use serde::{Deserialize, Serialize};
use tidepool_engine::win::devices;
use tidepool_engine::win::policy::{self, DefaultRole};
use tidepool_proto::ipc::{DeviceInfo, Flow};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Normal,
    Communications,
}

impl Role {
    fn policy(self) -> DefaultRole {
        match self {
            Role::Normal => DefaultRole::Normal,
            Role::Communications => DefaultRole::Communications,
        }
    }
}

pub const SLOTS: [(Flow, Role); 4] = [(Flow::Render, Role::Normal), (Flow::Render, Role::Communications), (Flow::Capture, Role::Normal), (Flow::Capture, Role::Communications)];

/// A default device as it was before Tidepool.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SavedDefault {
    pub flow: Flow,
    pub role: Role,
    pub id: String,
    pub name: String,
}

/// One of Tidepool's cables: a USB device with pid.codes' vendor id and a
/// serial number "TP" + six digits (the engine's `usb_serial`).
pub fn is_cable(d: &DeviceInfo) -> bool {
    d.usb.as_ref().is_some_and(|u| {
        let s = u.serial.as_bytes();
        u.vid == 0x1209 && s.len() >= 8 && s[..2].eq_ignore_ascii_case(b"TP") && s[2..8].iter().all(u8::is_ascii_digit)
    })
}

/// The devices and the four default slots now.
pub struct Now {
    pub devices: Vec<DeviceInfo>,
    /// Per slot of `SLOTS`: the default device's id.
    pub defaults: [Option<String>; 4],
}

pub fn now() -> Result<Now, String> {
    let en = devices::enumerator().map_err(|e| format!("couldn't read the sound devices: {e}"))?;
    let devices = devices::list(&en).map_err(|e| format!("couldn't read the sound devices: {e}"))?;
    let mut defaults: [Option<String>; 4] = Default::default();
    for (i, (flow, role)) in SLOTS.iter().enumerate() {
        defaults[i] = devices::default_id_for(&en, *flow, role.policy().erole());
    }
    Ok(Now { devices, defaults })
}

/// The defaults worth recording before Tidepool: those that aren't cables.
pub fn to_record(now: &Now) -> Vec<SavedDefault> {
    SLOTS
        .iter()
        .zip(&now.defaults)
        .filter_map(|((flow, role), id)| {
            let d = now.devices.iter().find(|d| Some(&d.id) == id.as_ref())?;
            (!is_cable(d)).then(|| SavedDefault { flow: *flow, role: *role, id: d.id.clone(), name: d.name.clone() })
        })
        .collect()
}

/// A default that is a cable now, and what it goes back to (None: Windows
/// picks one, as nothing from before is present).
#[derive(Clone, Debug, PartialEq)]
pub struct Fix {
    pub flow: Flow,
    pub role: Role,
    pub cable: String,
    pub back_to: Option<SavedDefault>,
}

pub fn fixes(now: &Now, before: &[SavedDefault]) -> Vec<Fix> {
    let mut out = Vec::new();
    for ((flow, role), id) in SLOTS.iter().zip(&now.defaults) {
        let Some(cur) = now.devices.iter().find(|d| Some(&d.id) == id.as_ref()) else { continue };
        if !is_cable(cur) {
            continue;
        }
        let back_to = before
            .iter()
            .find(|s| s.flow == *flow && s.role == *role)
            .filter(|s| now.devices.iter().any(|d| d.id == s.id && !is_cable(d)))
            .cloned();
        out.push(Fix { flow: *flow, role: *role, cable: cur.name.clone(), back_to });
    }
    out
}

/// What the uninstaller says about a fix.
pub fn describe(f: &Fix) -> String {
    let what = match (f.flow, f.role) {
        (Flow::Render, Role::Normal) => "default playback device",
        (Flow::Render, Role::Communications) => "default playback device for calls",
        (Flow::Capture, Role::Normal) => "default recording device",
        (Flow::Capture, Role::Communications) => "default recording device for calls",
    };
    match &f.back_to {
        Some(b) => format!("Your {what} is {} (a Tidepool cable); it goes back to {}.", f.cable, b.name),
        None => format!("Your {what} is {} (a Tidepool cable); Windows picks another once it's gone.", f.cable),
    }
}

/// Put the defaults back (after the cables are gone); a line per fix.
pub fn apply(fixes: &[Fix]) -> Vec<String> {
    fixes
        .iter()
        .filter_map(|f| {
            let b = f.back_to.as_ref()?;
            Some(match policy::set_default_for(&b.id, f.role.policy()) {
                Ok(()) => format!("Default device back to {}", b.name),
                Err(e) => format!("Couldn't set {} back as the default: {e}", b.name),
            })
        })
        .collect()
}

/// An app Windows sends to one of the cables.
#[derive(Clone, Debug, PartialEq)]
pub struct AppOnCable {
    pub pid: u32,
    pub name: String,
    pub flow: Flow,
}

pub fn apps_on_cables(now: &Now) -> Vec<AppOnCable> {
    let Ok(en) = devices::enumerator() else { return Vec::new() };
    let Ok(sessions) = tidepool_engine::win::sessions::list(&en) else { return Vec::new() };
    let mut out: Vec<AppOnCable> = Vec::new();
    for s in sessions.iter().filter(|s| s.pid != 0 && !s.is_system_sounds) {
        for flow in [Flow::Render, Flow::Capture] {
            let Some(id) = tidepool_engine::win::approuting::app_device(s.pid, flow) else { continue };
            if now.devices.iter().any(|d| d.id == id && is_cable(d)) && !out.iter().any(|a| a.pid == s.pid && a.flow == flow) {
                out.push(AppOnCable { pid: s.pid, name: s.display_name.clone(), flow });
            }
        }
    }
    out
}

pub fn reset_apps(apps: &[AppOnCable]) -> Vec<String> {
    apps.iter()
        .map(|a| match tidepool_engine::win::approuting::set_app_device(a.pid, a.flow, None) {
            Ok(()) => format!("{} follows the default device again", a.name),
            Err(e) => format!("Couldn't send {} back to the default device: {e}", a.name),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tidepool_proto::ipc::UsbId;

    fn dev(id: &str, name: &str, flow: Flow, usb: Option<(u16, &str)>) -> DeviceInfo {
        DeviceInfo {
            id: id.into(),
            name: name.into(),
            flow,
            is_default: false,
            channels: 2,
            sample_rate: 48000,
            cable: None,
            usb: usb.map(|(vid, serial)| UsbId { vid, pid: 1, serial: serial.into() }),
        }
    }

    fn devices() -> Vec<DeviceInfo> {
        vec![
            dev("hp", "Headphones", Flow::Render, None),
            dev("mic", "Microphone (Scarlett)", Flow::Capture, Some((0x1235, "Y7XXXX"))),
            dev("game", "Speakers (Tidepool Game)", Flow::Render, Some((0x1209, "TP000005"))),
            dev("chat", "Microphone (Tidepool Chat)", Flow::Capture, Some((0x1209, "TP000006R2"))),
            dev("other", "Another pid.codes device", Flow::Render, Some((0x1209, "ABC"))),
        ]
    }

    #[test]
    fn cables_are_known_by_vendor_and_serial() {
        let d = devices();
        let cables: Vec<bool> = d.iter().map(is_cable).collect();
        assert_eq!(cables, [false, false, true, true, false]);
    }

    #[test]
    fn the_record_leaves_out_cables() {
        let now = Now { devices: devices(), defaults: [Some("game".into()), Some("hp".into()), Some("mic".into()), None] };
        let r = to_record(&now);
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].flow, r[0].role, r[0].name.as_str()), (Flow::Render, Role::Communications, "Headphones"));
        assert_eq!((r[1].flow, r[1].role, r[1].name.as_str()), (Flow::Capture, Role::Normal, "Microphone (Scarlett)"));
    }

    #[test]
    fn only_defaults_on_a_cable_go_back() {
        let before = vec![
            SavedDefault { flow: Flow::Render, role: Role::Normal, id: "hp".into(), name: "Headphones".into() },
            SavedDefault { flow: Flow::Capture, role: Role::Normal, id: "gone".into(), name: "An old USB mic".into() },
            SavedDefault { flow: Flow::Capture, role: Role::Communications, id: "mic".into(), name: "Microphone (Scarlett)".into() },
        ];
        // Playback on a cable, calls playback chosen by the user since,
        // recording on a cable whose old device is gone, calls recording on
        // a cable.
        let now = Now { devices: devices(), defaults: [Some("game".into()), Some("other".into()), Some("chat".into()), Some("chat".into())] };
        let f = fixes(&now, &before);
        assert_eq!(f.len(), 3, "the user's own choice stays");
        assert_eq!(f[0].back_to.as_ref().map(|b| b.name.as_str()), Some("Headphones"));
        assert_eq!((f[1].flow, f[1].role, f[1].back_to.is_none()), (Flow::Capture, Role::Normal, true), "nothing to go back to");
        assert_eq!(f[2].back_to.as_ref().map(|b| b.id.as_str()), Some("mic"));
        assert_eq!(describe(&f[0]), "Your default playback device is Speakers (Tidepool Game) (a Tidepool cable); it goes back to Headphones.");
        assert!(describe(&f[1]).ends_with("Windows picks another once it's gone."));
        // No record (installed before Tidepool had one): nothing to put back.
        assert!(fixes(&now, &[]).iter().all(|f| f.back_to.is_none()));
    }
}

/// Reads this PC's sound devices and defaults (changes nothing):
/// `cargo test -p tidepool-setup -- --ignored --nocapture sound_settings`.
#[cfg(test)]
#[test]
#[ignore]
fn reads_this_pcs_sound_settings() {
    let _com = tidepool_engine::win::ComGuard::init_sta();
    let n = now().unwrap();
    let cables = n.devices.iter().filter(|d| is_cable(d)).count();
    println!("{} devices, {cables} of them Tidepool cables", n.devices.len());
    for s in to_record(&n) {
        println!("would record: {:?} {:?} {}", s.flow, s.role, s.name);
    }
    for f in fixes(&n, &to_record(&n)) {
        println!("would fix: {}", describe(&f));
    }
    for a in apps_on_cables(&n) {
        println!("app on a cable: {} ({:?})", a.name, a.flow);
    }
}
