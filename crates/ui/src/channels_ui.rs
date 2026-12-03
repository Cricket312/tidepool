//! Channel remapping on the Audio page: which device channels an input
//! strip takes (a channel, a pair, a sum, or any channels per side) and
//! which ones an output bus plays into (a pair, or any channels per side).
//! "Custom…" opens a grid of left/right switches, one column per channel.

use slint::{ComponentHandle, ModelRc, VecModel};
use tidepool_proto::ipc::Flow;
use tidepool_proto::model::{BusOutput, Command, InputChannels, OutputChannels, StripSource};

use crate::{with_app, App, ChanCell, Store};

/// "1+2" for a channel bit mask.
pub fn mask_label(mask: u32) -> String {
    let v: Vec<String> = (0..32).filter(|c| mask >> c & 1 != 0).map(|c| (c + 1).to_string()).collect();
    if v.is_empty() {
        "none".into()
    } else {
        v.join("+")
    }
}

/// Input choices for a device with `n` channels; `None` is "Custom…".
pub fn input_choices(n: u16) -> Vec<(String, Option<InputChannels>)> {
    let mut v = vec![("Auto".to_string(), Some(InputChannels::Auto))];
    for c in 0..n {
        v.push((format!("Mono · input {}", c + 1), Some(InputChannels::Mono { ch: c })));
    }
    let mut c = 0;
    while c + 1 < n {
        v.push((format!("Stereo · {}/{}", c + 1, c + 2), Some(InputChannels::Stereo { left: c, right: c + 1 })));
        c += 2;
    }
    let mut c = 0;
    while c + 1 < n && c < 31 {
        let m = 0b11 << c;
        v.push((format!("Mono · {}+{} mixed", c + 1, c + 2), Some(InputChannels::Mix { left: m, right: m })));
        c += 2;
    }
    v.push(("Custom…".into(), None));
    v
}

/// Output choices for a device with `n` channels (none for stereo or mono
/// devices: there's nothing to choose); `None` is "Custom…".
pub fn output_choices(n: u16) -> Vec<(String, Option<OutputChannels>)> {
    if n <= 2 {
        return Vec::new();
    }
    let mut v = vec![("Channels 1/2".to_string(), Some(OutputChannels::Auto))];
    let mut c = 2;
    while c + 1 < n {
        v.push((format!("Channels {}/{}", c + 1, c + 2), Some(OutputChannels::Pair { first: c })));
        c += 2;
    }
    v.push(("Custom…".into(), None));
    v
}

/// Where a choice list should point for `value`: its entry, else "Custom…".
pub fn index_of<T: PartialEq>(choices: &[(String, Option<T>)], value: &T) -> i32 {
    choices.iter().position(|(_, c)| c.as_ref() == Some(value)).or_else(|| choices.iter().position(|(_, c)| c.is_none())).map_or(-1, |i| i as i32)
}

/// The masks an input map amounts to, on a device with `n` channels.
pub fn input_masks(c: InputChannels, n: u16) -> (u32, u32) {
    let bit = |ch: u16| 1u32 << ch.min(31);
    match c {
        InputChannels::Auto if n <= 1 => (1, 1),
        InputChannels::Auto => (0b01, 0b10),
        InputChannels::Mono { ch } => (bit(ch), bit(ch)),
        InputChannels::Stereo { left, right } => (bit(left), bit(right)),
        InputChannels::Mix { left, right } => (left, right),
    }
}

pub fn output_masks(c: OutputChannels) -> (u32, u32) {
    match c {
        OutputChannels::Auto => (0b01, 0b10),
        OutputChannels::Pair { first } => (1 << first.min(30), 1 << (first.min(30) + 1)),
        OutputChannels::Map { left, right } => (left, right),
    }
}

/// The open "Custom…" grid: an input (strip) or an output (bus).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChanEdit {
    Strip(u32),
    Bus(u32),
}

impl App {
    pub(crate) fn device_channels_for(&self, flow: Flow, id: Option<&str>) -> u16 {
        match id {
            Some(id) => self.devices.iter().find(|d| d.id == id).map(|d| d.channels),
            None => self.devices.iter().find(|d| d.flow == flow && d.is_default).map(|d| d.channels),
        }
        .unwrap_or(2)
        .max(1)
    }

    /// The grid for the open "Custom…" (or none).
    pub(crate) fn refresh_chan_edit(&mut self) {
        let Some(ui) = self.ui() else { return };
        let store = ui.global::<Store>();
        let Some(cfg) = self.config.as_ref() else { return };
        let found = match self.chan_edit {
            Some(ChanEdit::Strip(id)) => cfg.strip(id).and_then(|s| match &s.source {
                StripSource::Input { device_id, channels } => {
                    let n = self.device_channels_for(Flow::Capture, device_id.as_deref());
                    Some((1, s.name.clone(), n, input_masks(*channels, n)))
                }
                _ => None,
            }),
            Some(ChanEdit::Bus(id)) => cfg.bus(id).and_then(|b| match &b.output {
                BusOutput::Device { device_id, channels } => {
                    let n = self.device_channels_for(Flow::Render, device_id.as_deref());
                    Some((2, b.name.clone(), n, output_masks(*channels)))
                }
                _ => None,
            }),
            None => None,
        };
        let Some((kind, name, n, (l, r))) = found else {
            self.chan_edit = None;
            store.set_chan_edit_kind(0);
            return;
        };
        store.set_chan_edit_kind(kind);
        store.set_chan_edit_title(if kind == 1 { format!("{name}: channels it takes") } else { format!("{name}: channels it plays into") }.into());
        store.set_chan_edit_note(
            if kind == 1 {
                "Each side is the sum of the channels switched on for it. The same channels on both sides make a mono source."
            } else {
                "Left plays into the channels switched on for L, right into those for R; a channel with both gets the two mixed."
            }
            .into(),
        );
        let cells: Vec<ChanCell> = (0..n.min(32)).map(|c| ChanCell { label: (c + 1).to_string().into(), l: l >> c & 1 != 0, r: r >> c & 1 != 0 }).collect();
        store.set_chan_cells(ModelRc::new(VecModel::from(cells)));
    }
}

pub fn connect(store: &Store) {
    store.on_chan_toggle(|c, right| {
        with_app(|a| {
            let Some(cfg) = a.config.as_ref() else { return };
            let flip = |(l, r): (u32, u32)| if right { (l, r ^ (1 << c)) } else { (l ^ (1 << c), r) };
            let cmd = match a.chan_edit {
                Some(ChanEdit::Strip(id)) => match cfg.strip(id).map(|s| s.source.clone()) {
                    Some(StripSource::Input { device_id, channels }) => {
                        let n = a.device_channels_for(Flow::Capture, device_id.as_deref());
                        let (left, right) = flip(input_masks(channels, n));
                        (left | right != 0).then(|| Command::SetStripSource { strip: id, source: StripSource::Input { device_id, channels: InputChannels::Mix { left, right } } })
                    }
                    _ => None,
                },
                Some(ChanEdit::Bus(id)) => match cfg.bus(id).map(|b| b.output.clone()) {
                    Some(BusOutput::Device { device_id, channels }) => {
                        let (left, right) = flip(output_masks(channels));
                        (left | right != 0).then(|| Command::SetBusOutput { bus: id, output: BusOutput::Device { device_id, channels: OutputChannels::Map { left, right } } })
                    }
                    _ => None,
                },
                None => None,
            };
            if let Some(cmd) = cmd {
                a.cmd(cmd);
            }
        });
    });
    store.on_chan_edit_close(|| {
        with_app(|a| {
            a.chan_edit = None;
            a.refresh_chan_edit();
        });
    });
    store.on_bus_channels(|id, idx| {
        with_app(|a| {
            if a.asio_bus_channels(id as u32, idx) {
                return;
            }
            let Some(BusOutput::Device { device_id, channels }) = a.config.as_ref().and_then(|c| c.bus(id as u32)).map(|b| b.output.clone()) else { return };
            let n = a.device_channels_for(Flow::Render, device_id.as_deref());
            match output_choices(n).get(idx.max(0) as usize) {
                Some((_, Some(ch))) => {
                    a.chan_edit = None;
                    a.cmd(Command::SetBusOutput { bus: id as u32, output: BusOutput::Device { device_id, channels: *ch } });
                }
                Some((_, None)) => {
                    // Custom: start from what it plays into now.
                    a.chan_edit = Some(ChanEdit::Bus(id as u32));
                    let (left, right) = output_masks(channels);
                    a.cmd(Command::SetBusOutput { bus: id as u32, output: BusOutput::Device { device_id, channels: OutputChannels::Map { left, right } } });
                    a.refresh_chan_edit();
                }
                None => {}
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_and_masks() {
        let ins = input_choices(4);
        let labels: Vec<&str> = ins.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, ["Auto", "Mono · input 1", "Mono · input 2", "Mono · input 3", "Mono · input 4", "Stereo · 1/2", "Stereo · 3/4", "Mono · 1+2 mixed", "Mono · 3+4 mixed", "Custom…"]);
        assert_eq!(index_of(&ins, &InputChannels::Mix { left: 0b11, right: 0b11 }), 7);
        assert_eq!(index_of(&ins, &InputChannels::Mix { left: 0b1, right: 0b1000 }), 9, "anything else is Custom");
        assert!(output_choices(2).is_empty(), "nothing to choose on a stereo device");
        let outs = output_choices(6);
        assert_eq!(outs.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(), ["Channels 1/2", "Channels 3/4", "Channels 5/6", "Custom…"]);
        assert_eq!(index_of(&outs, &OutputChannels::Pair { first: 4 }), 2);
        assert_eq!(input_masks(InputChannels::Stereo { left: 2, right: 3 }, 4), (0b0100, 0b1000));
        assert_eq!(input_masks(InputChannels::Auto, 1), (1, 1), "a mono device on both sides");
        assert_eq!(output_masks(OutputChannels::Pair { first: 2 }), (0b0100, 0b1000));
        assert_eq!(mask_label(0b1011), "1+2+4");
        assert_eq!(mask_label(0), "none");
    }
}
