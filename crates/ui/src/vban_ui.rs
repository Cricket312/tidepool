//! VBAN on the Audio page: the master switch (off by default), the
//! incoming and outgoing streams, and adding them (checked here first, so
//! a mistyped address is explained before anything is sent).

use slint::{ComponentHandle, SharedString};
use tidepool_proto::model::Command;
use tidepool_proto::vban::{check_address, check_name, VbanFormat, VbanSettings};

use crate::effects::capitalized;
use crate::{with_app, App, PresetRow, Store};

/// The note under the switch.
pub fn note(v: &VbanSettings) -> String {
    if v.enabled {
        "On: Tidepool sends and receives the streams below, on your local network only (private addresses: 192.168.x.x, 10.x.x.x, 172.16–31.x.x, or this PC). UDP, port 6980 unless a stream says otherwise.".into()
    } else {
        "Off: nothing is sent or received. VBAN is VB-Audio's protocol for audio over the local network (Voicemeeter and many apps speak it). Streams you add are kept while it's off.".into()
    }
}

/// "6980" or "" for the default; an error for anything else.
pub fn port(text: &str) -> Result<Option<u16>, String> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(None);
    }
    match t.parse::<u16>() {
        Ok(p) if p > 0 => Ok(Some(p)),
        _ => Err(format!("\"{t}\" isn't a port number (1–65535)")),
    }
}

impl App {
    pub(crate) fn refresh_vban(&self) {
        let (Some(ui), Some(cfg)) = (self.ui(), self.config.as_ref()) else { return };
        let store = ui.global::<Store>();
        let v = &cfg.vban;
        store.set_vban_on(v.enabled);
        store.set_vban_note(note(v).into());
        let ins: Vec<PresetRow> = v
            .incoming
            .iter()
            .map(|s| PresetRow { id: s.id as i32, name: s.name.clone().into(), what: format!("from {}:{}", s.from, s.port).into() })
            .collect();
        let outs: Vec<PresetRow> = v
            .outgoing
            .iter()
            .map(|s| PresetRow { id: s.id as i32, name: s.name.clone().into(), what: format!("to {}:{}, {}", s.to, s.port, s.format.label()).into() })
            .collect();
        store.set_vban_in_rows(crate::reuse_model(store.get_vban_in_rows(), ins));
        store.set_vban_out_rows(crate::reuse_model(store.get_vban_out_rows(), outs));
    }
}

fn message(store: &Store, m: &str) {
    store.set_vban_message(SharedString::from(m));
}

pub fn connect(store: &Store) {
    store.on_vban_toggle(|| {
        with_app(|a| {
            if let Some(on) = a.config.as_ref().map(|c| !c.vban.enabled) {
                a.cmd(Command::SetVbanEnabled { on });
            }
        });
    });
    store.on_vban_add_in(|| {
        with_app(|a| {
            let Some(ui) = a.ui() else { return };
            let store = ui.global::<Store>();
            let (name, from, p) = (store.get_vban_in_name(), store.get_vban_in_from(), store.get_vban_in_port());
            match (check_name(&name), check_address(&from), port(&p)) {
                (Ok(name), Ok(ip), Ok(port)) => {
                    a.cmd(Command::AddVbanIncoming { name, from: ip.to_string(), port });
                    store.set_vban_in_name(SharedString::default());
                    store.set_vban_in_from(SharedString::default());
                    store.set_vban_in_port(SharedString::default());
                    message(&store, "");
                }
                (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => message(&store, &capitalized(&e)),
            }
        });
    });
    store.on_vban_add_out(|| {
        with_app(|a| {
            let Some(ui) = a.ui() else { return };
            let store = ui.global::<Store>();
            let (name, to, p) = (store.get_vban_out_name(), store.get_vban_out_to(), store.get_vban_out_port());
            let format = VbanFormat::ALL.get(store.get_vban_out_format().max(0) as usize).copied();
            match (check_name(&name), check_address(&to), port(&p)) {
                (Ok(name), Ok(ip), Ok(port)) => {
                    a.cmd(Command::AddVbanOutgoing { name, to: ip.to_string(), port, format });
                    store.set_vban_out_name(SharedString::default());
                    store.set_vban_out_to(SharedString::default());
                    store.set_vban_out_port(SharedString::default());
                    message(&store, "");
                }
                (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => message(&store, &capitalized(&e)),
            }
        });
    });
    store.on_vban_remove(|id| {
        with_app(|a| a.cmd(Command::RemoveVbanStream { id: id as u32 }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_and_notes() {
        assert_eq!(port(""), Ok(None));
        assert_eq!(port(" 6990 "), Ok(Some(6990)));
        assert!(port("0").is_err() && port("70000").is_err() && port("abc").is_err());
        assert!(note(&VbanSettings::default()).starts_with("Off: nothing is sent or received"));
        assert!(note(&VbanSettings { enabled: true, ..Default::default() }).contains("local network only"));
    }
}
