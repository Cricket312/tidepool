//! ASIO on the Audio page: the driver that clocks the engine (an optional
//! GPLv3 module; builds without it say so), its buffer size, and channel
//! choices for strips and buses that use its inputs and outputs.

use slint::{ComponentHandle, SharedString};
use tidepool_proto::model::{AsioSettings, BusOutput, Command, InputChannels, OutputChannels, StripSource};

use crate::channels_ui;
use crate::{with_app, App, Store};

/// Buffer sizes offered (None: the driver's preferred).
pub const BUFFERS: [Option<u32>; 7] = [None, Some(32), Some(64), Some(128), Some(256), Some(512), Some(1024)];

/// Channel choices for ASIO inputs (no "Custom…" grid for ASIO yet).
pub fn input_choices(n: u16) -> Vec<(String, InputChannels)> {
    channels_ui::input_choices(n).into_iter().filter_map(|(l, c)| c.map(|c| (l, c))).collect()
}

/// Output choices for ASIO outputs: pairs (a stereo driver gets just one).
pub fn output_choices(n: u16) -> Vec<(String, OutputChannels)> {
    let v: Vec<(String, OutputChannels)> = channels_ui::output_choices(n).into_iter().filter_map(|(l, c)| c.map(|c| (l, c))).collect();
    if v.is_empty() {
        vec![("Outputs 1/2".to_string(), OutputChannels::Auto)]
    } else {
        v
    }
}

/// The note under "ASIO driver".
pub fn note(built: bool, settings: Option<&AsioSettings>, st: Option<&tidepool_proto::ipc::AsioStatus>, rate: u32) -> String {
    if !built {
        return "Not in this build. ASIO support is an optional module under the GPLv3 licence: build Tidepool with `--features asio` to include it.".into();
    }
    let Some(set) = settings else {
        return "Off: Windows devices run the engine. A driver makes the device the engine's clock (lowest latency), and its inputs and outputs can be picked above. ASIO usually takes the device for itself.".into();
    };
    match st {
        Some(s) if s.running.is_some() => {
            let ms = s.buffer_frames as f32 * 1000.0 / rate.max(1) as f32;
            format!("Running: {} frames ({ms:.1} ms), {}; {:.1} ms through the driver. Inputs: {}; outputs: {}.", s.buffer_frames, s.sample_format, s.latency_ms, s.inputs.len(), s.outputs.len())
        }
        Some(s) if s.error.is_some() => format!("Not running: {}.", s.error.clone().unwrap_or_default()),
        _ => format!("Starting {}…", set.driver),
    }
}

impl App {
    /// The running ASIO driver's input (or output) count, 2 if unknown.
    pub(crate) fn asio_channels(&self, input: bool) -> u16 {
        let n = self.status.asio.as_ref().map(|a| if input { a.inputs.len() } else { a.outputs.len() }).unwrap_or(0);
        if n == 0 {
            2
        } else {
            n as u16
        }
    }

    pub(crate) fn refresh_asio(&self) {
        let Some(ui) = self.ui() else { return };
        let store = ui.global::<Store>();
        let st = self.status.asio.as_ref();
        let built = st.is_some_and(|s| s.built);
        let settings = self.config.as_ref().and_then(|c| c.engine.asio.as_ref());
        let mut drivers: Vec<String> = st.map(|s| s.drivers.clone()).unwrap_or_default();
        if let Some(s) = settings {
            if !drivers.contains(&s.driver) {
                drivers.push(s.driver.clone());
            }
        }
        let mut items = vec![SharedString::from("Off")];
        items.extend(drivers.iter().map(|d| SharedString::from(d.as_str())));
        store.set_asio_built(built);
        store.set_asio_items(crate::reuse_model(store.get_asio_items(), items));
        store.set_asio_current(settings.and_then(|s| drivers.iter().position(|d| *d == s.driver)).map_or(0, |i| i as i32 + 1));
        let rate = if self.status.sample_rate > 0 { self.status.sample_rate } else { 48_000 };
        let buffers: Vec<SharedString> = BUFFERS
            .iter()
            .map(|b| match b {
                None => "Driver's buffer size".into(),
                Some(f) => format!("{f} frames ({:.1} ms)", *f as f32 * 1000.0 / rate as f32).into(),
            })
            .collect();
        store.set_asio_buffer_items(crate::reuse_model(store.get_asio_buffer_items(), buffers));
        store.set_asio_buffer_current(BUFFERS.iter().position(|b| *b == settings.and_then(|s| s.buffer_frames)).unwrap_or(0) as i32);
        store.set_asio_note(note(built, settings, st, rate).into());
    }

    fn asio_drivers(&self) -> Vec<String> {
        let mut d: Vec<String> = self.status.asio.as_ref().map(|s| s.drivers.clone()).unwrap_or_default();
        if let Some(s) = self.config.as_ref().and_then(|c| c.engine.asio.as_ref()) {
            if !d.contains(&s.driver) {
                d.push(s.driver.clone());
            }
        }
        d
    }
}

pub fn connect(store: &Store) {
    store.on_asio_selected(|i| {
        with_app(|a| {
            let drivers = a.asio_drivers();
            let keep = a.config.as_ref().and_then(|c| c.engine.asio.as_ref()).and_then(|s| s.buffer_frames);
            let asio = (i > 0).then(|| drivers.get(i as usize - 1).cloned()).flatten().map(|driver| AsioSettings { driver, buffer_frames: keep });
            a.set_engine(|e| e.asio = asio);
        });
    });
    store.on_asio_buffer_selected(|i| {
        with_app(|a| {
            let b = BUFFERS.get(i.max(0) as usize).copied().flatten();
            a.set_engine(|e| {
                if let Some(s) = e.asio.as_mut() {
                    s.buffer_frames = b;
                }
            });
        });
    });
}

impl App {
    /// A strip's channel pick when it takes ASIO inputs (true if handled).
    pub(crate) fn asio_strip_channels(&self, id: u32, idx: i32) -> bool {
        if !matches!(self.config.as_ref().and_then(|c| c.strip(id)).map(|s| &s.source), Some(StripSource::Asio { .. })) {
            return false;
        }
        if let Some((_, ch)) = input_choices(self.asio_channels(true)).get(idx.max(0) as usize) {
            self.cmd(Command::SetStripSource { strip: id, source: StripSource::Asio { channels: *ch } });
        }
        true
    }

    /// A bus's channel pick when it plays into ASIO outputs (true if handled).
    pub(crate) fn asio_bus_channels(&self, id: u32, idx: i32) -> bool {
        if !matches!(self.config.as_ref().and_then(|c| c.bus(id)).map(|b| &b.output), Some(BusOutput::Asio { .. })) {
            return false;
        }
        if let Some((_, ch)) = output_choices(self.asio_channels(false)).get(idx.max(0) as usize) {
            self.cmd(Command::SetBusOutput { bus: id, output: BusOutput::Asio { channels: *ch } });
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tidepool_proto::ipc::AsioStatus;

    #[test]
    fn notes_and_choices() {
        assert!(note(false, None, None, 48_000).starts_with("Not in this build"));
        assert!(note(true, None, None, 48_000).starts_with("Off:"));
        let set = AsioSettings { driver: "Focusrite USB ASIO".into(), buffer_frames: None };
        let st = AsioStatus { built: true, running: Some("Focusrite USB ASIO".into()), buffer_frames: 64, sample_format: "24-bit".into(), latency_ms: 4.2, inputs: vec!["In 1".into(); 4], outputs: vec!["Out 1".into(); 2], ..Default::default() };
        assert_eq!(note(true, Some(&set), Some(&st), 48_000), "Running: 64 frames (1.3 ms), 24-bit; 4.2 ms through the driver. Inputs: 4; outputs: 2.");
        let err = AsioStatus { built: true, error: Some("the device is in use".into()), ..Default::default() };
        assert_eq!(note(true, Some(&set), Some(&err), 48_000), "Not running: the device is in use.");
        assert!(input_choices(4).iter().all(|(l, _)| l != "Custom…"));
        assert_eq!(output_choices(2), vec![("Outputs 1/2".to_string(), OutputChannels::Auto)]);
        assert_eq!(output_choices(4).len(), 2, "1/2 and 3/4");
    }
}
