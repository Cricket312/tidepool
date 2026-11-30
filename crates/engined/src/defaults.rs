//! Keeping the user's default devices when a virtual cable attaches.
//!
//! Windows makes a newly attached USB audio device its default playback and
//! recording device. Right before Tidepool attaches cables it remembers the
//! current defaults; if, shortly after, a default switches to one of
//! Tidepool's cables, it switches that default back, but only if the
//! "keep my default devices" setting is on and the user has given
//! permission. Without permission it asks once (a `PermissionRequest` event)
//! and changes nothing until the answer arrives.
//!
//! Switches outside that short window are the user's own choice and are left
//! alone.

use std::time::{Duration, Instant};

use tidepool_engine::win::devices::{self, Enumerator};
use tidepool_engine::win::policy::{self, DefaultRole};
use tidepool_proto::ipc::Flow;
use tidepool_proto::model::{Permission, VirtualDevices};

use crate::{info, warn};

const SLOTS: [(Flow, DefaultRole); 4] = [
    (Flow::Render, DefaultRole::Normal),
    (Flow::Render, DefaultRole::Communications),
    (Flow::Capture, DefaultRole::Normal),
    (Flow::Capture, DefaultRole::Communications),
];

/// How long after an attach a switch to a cable counts as Windows' doing.
const WINDOW: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct DefaultsGuard {
    saved: [Option<String>; 4],
    until: Option<Instant>,
    /// Restores waiting for permission: (flow, role, device to restore).
    pending: Vec<(Flow, DefaultRole, String)>,
    asked: bool,
}

pub enum Outcome {
    Nothing,
    Restored(Vec<String>),
    NeedPermission(String),
}

impl DefaultsGuard {
    /// Call right before attaching cables.
    pub fn before_attach(&mut self, en: &Enumerator, is_cable: &dyn Fn(&str) -> bool) {
        let now = Instant::now();
        // Within an open window keep the earlier snapshot: it predates the
        // first cable, the current defaults may already be cables.
        if self.until.is_none_or(|t| now >= t) {
            for (i, (flow, role)) in SLOTS.iter().enumerate() {
                self.saved[i] = devices::default_id_for(en, *flow, role.erole()).filter(|id| !is_cable(id));
            }
            self.asked = false;
        }
        self.until = Some(now + WINDOW);
    }

    fn collect(&mut self, en: &Enumerator, is_cable: &dyn Fn(&str) -> bool) {
        self.pending.clear();
        for (i, (flow, role)) in SLOTS.iter().enumerate() {
            if let (Some(cur), Some(saved)) = (devices::default_id_for(en, *flow, role.erole()), &self.saved[i]) {
                if is_cable(&cur) && &cur != saved {
                    self.pending.push((*flow, *role, saved.clone()));
                }
            }
        }
    }

    /// Call after device changes.
    pub fn check(&mut self, en: &Enumerator, vd: &VirtualDevices, is_cable: &dyn Fn(&str) -> bool, name: &dyn Fn(&str) -> String) -> Outcome {
        let in_window = self.until.is_some_and(|t| Instant::now() < t);
        if !vd.preserve_defaults || (!in_window && self.pending.is_empty()) {
            return Outcome::Nothing;
        }
        self.collect(en, is_cable);
        if self.pending.is_empty() {
            return Outcome::Nothing;
        }
        match vd.defaults_permission {
            Permission::Granted => self.restore(name),
            Permission::Denied => {
                self.pending.clear();
                Outcome::Nothing
            }
            Permission::Ask if self.asked => Outcome::Nothing,
            Permission::Ask => {
                self.asked = true;
                let mut targets: Vec<String> = self.pending.iter().map(|(_, _, id)| name(id)).collect();
                targets.dedup();
                Outcome::NeedPermission(format!(
                    "Windows switched your default devices to a Tidepool virtual cable when it was connected. \
                     Allow Tidepool to switch them back to {} now and whenever this happens? \
                     Tidepool only does this right after connecting a cable; defaults you choose yourself are left alone.",
                    targets.join(" and ")
                ))
            }
        }
    }

    /// The user just granted permission: restore what's still switched.
    pub fn granted(&mut self, en: &Enumerator, is_cable: &dyn Fn(&str) -> bool, name: &dyn Fn(&str) -> String) -> Outcome {
        if self.pending.is_empty() {
            return Outcome::Nothing;
        }
        self.collect(en, is_cable);
        self.restore(name)
    }

    fn restore(&mut self, name: &dyn Fn(&str) -> String) -> Outcome {
        let mut done = Vec::new();
        for (flow, role, id) in self.pending.drain(..) {
            match policy::set_default_for(&id, role) {
                Ok(()) => {
                    info!("restored default {flow:?} {role:?} device: {}", name(&id));
                    done.push(name(&id));
                }
                Err(e) => warn!("restoring default {flow:?} {role:?} device failed: {e}"),
            }
        }
        done.dedup();
        Outcome::Restored(done)
    }

    /// The defaults remembered before the last attach (render, capture), for
    /// streams that follow "the default device" while Windows points it at a
    /// cable.
    pub fn saved_normal(&self) -> (Option<String>, Option<String>) {
        (self.saved[0].clone(), self.saved[2].clone())
    }
}
