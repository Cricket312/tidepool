//! The Record page and the top bar's recording chip.

use slint::{ComponentHandle, SharedString};
use tidepool_proto::ipc::{RecordingStatus, Request};
use tidepool_proto::model::{Command, MixerConfig, Target};
use tidepool_proto::recording::RecordFormat;

use crate::{files, with_app, App, RecTrackRow, Store};

/// "4:05", "1:02:03".
pub fn time_text(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    let (h, m, s) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// "812 KB", "41.2 MB", "3.10 GB".
pub fn size_text(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e9 {
        format!("{:.2} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else {
        format!("{:.0} KB", b / 1e3)
    }
}

/// Every strip and bus, with whether it's a track and, while recording,
/// its file's size.
pub fn track_rows(cfg: &MixerConfig, rec: Option<&RecordingStatus>) -> Vec<RecTrackRow> {
    let tracks = &cfg.recording.tracks;
    let size = |t: Target| -> SharedString {
        // Files are in track order; only for tracks of the running recording.
        let Some(r) = rec.filter(|r| r.active) else { return SharedString::default() };
        tracks.iter().position(|x| *x == t).and_then(|i| r.files.get(i)).map(|f| size_text(f.bytes).into()).unwrap_or_default()
    };
    let strips = cfg.strips.iter().map(|s| {
        let t = Target::Strip(s.id);
        RecTrackRow { kind: 1, id: s.id as i32, name: s.name.clone().into(), what: "Input".into(), on: tracks.contains(&t), size: size(t) }
    });
    let buses = cfg.buses.iter().map(|b| {
        let t = Target::Bus(b.id);
        RecTrackRow { kind: 2, id: b.id as i32, name: b.name.clone().into(), what: "Output".into(), on: tracks.contains(&t), size: size(t) }
    });
    strips.chain(buses).collect()
}

/// The track list with `t` switched on (added at the end) or off.
pub fn toggled(tracks: &[Target], t: Target) -> Vec<Target> {
    if tracks.contains(&t) {
        tracks.iter().copied().filter(|x| *x != t).collect()
    } else {
        tracks.iter().copied().chain([t]).collect()
    }
}

/// The line under the time: what's being recorded, or how it ended.
pub fn detail_text(rec: Option<&RecordingStatus>, tracks: usize) -> String {
    match rec {
        Some(r) if r.active => {
            let total: u64 = r.files.iter().map(|f| f.bytes).sum();
            format!("{} · {}", if r.files.len() == 1 { "1 track".to_string() } else { format!("{} tracks", r.files.len()) }, size_text(total))
        }
        Some(r) if !r.folder.is_empty() => format!("Last recording: {}, {} in {}", time_text(r.seconds), if r.files.len() == 1 { "1 file".to_string() } else { format!("{} files", r.files.len()) }, r.folder),
        _ if tracks == 0 => "Switch on the inputs and outputs to record below.".into(),
        _ => "Ready.".into(),
    }
}

impl App {
    pub(crate) fn refresh_record(&mut self) {
        let Some(ui) = self.ui() else { return };
        let store = ui.global::<Store>();
        let Some(cfg) = &self.config else { return };
        let rec = self.status.recording.as_ref();
        let active = rec.is_some_and(|r| r.active);
        store.set_rec_active(active);
        store.set_rec_time(time_text(rec.filter(|_| active).map_or(0.0, |r| r.seconds)).into());
        store.set_rec_detail(detail_text(rec, cfg.recording.tracks.len()).into());
        let mut msg = rec.and_then(|r| r.message.clone()).map(|m| crate::effects::capitalized(&m)).unwrap_or_default();
        if let Some(r) = rec.filter(|r| r.lost_ms >= 1.0) {
            msg = format!("{msg} {:.0} ms of audio were lost: the disk couldn't keep up.", r.lost_ms).trim().to_string();
        }
        store.set_rec_message(msg.into());
        let folder = cfg.recording.folder.clone().unwrap_or_else(|| self.status.record_folder.clone());
        store.set_rec_folder(if folder.is_empty() { "Music\\Tidepool Recordings".into() } else { folder.into() });
        store.set_rec_folder_custom(cfg.recording.folder.is_some());
        store.set_rec_formats(crate::reuse_model(store.get_rec_formats(), RecordFormat::ALL.iter().map(|f| SharedString::from(f.label())).collect::<Vec<_>>()));
        store.set_rec_format(RecordFormat::ALL.iter().position(|f| *f == cfg.recording.format).unwrap_or(0) as i32);
        store.set_rec_tracks(crate::reuse_model(store.get_rec_tracks(), track_rows(cfg, rec)));
        store.set_rec_track_count(cfg.recording.tracks.len() as i32);
    }
}

pub fn connect(store: &Store) {
    store.on_rec_toggle(|| {
        with_app(|a| {
            if a.demo {
                return;
            }
            let active = a.status.recording.as_ref().is_some_and(|r| r.active);
            a.send(if active { Request::StopRecording } else { Request::StartRecording });
        });
    });
    store.on_rec_track(|kind, id| {
        with_app(|a| {
            let Some(cfg) = a.config.as_ref() else { return };
            let t = if kind == 1 { Target::Strip(id as u32) } else { Target::Bus(id as u32) };
            let tracks = toggled(&cfg.recording.tracks, t);
            a.cmd(Command::SetRecordTracks { tracks });
        });
    });
    store.on_rec_format_selected(|i| {
        with_app(|a| {
            if let Some(f) = RecordFormat::ALL.get(i.max(0) as usize) {
                a.cmd(Command::SetRecordFormat { format: *f });
            }
        });
    });
    store.on_rec_folder_default(|| {
        with_app(|a| a.cmd(Command::SetRecordFolder { folder: None }));
    });
    store.on_rec_folder_change(|| {
        files::pick_folder("Folder for recordings", |path| {
            if let Some(p) = path {
                with_app(|a| a.cmd(Command::SetRecordFolder { folder: Some(p.display().to_string()) }));
            }
        });
    });
    store.on_rec_open_folder(|| {
        with_app(|a| {
            // The last recording's own folder, else where recordings go.
            let last = a.status.recording.as_ref().map(|r| r.folder.clone()).filter(|f| !f.is_empty());
            let base = a.config.as_ref().and_then(|c| c.recording.folder.clone()).unwrap_or_else(|| a.status.record_folder.clone());
            let target = last.filter(|f| std::path::Path::new(f).exists()).unwrap_or(base);
            if !target.is_empty() {
                let _ = std::fs::create_dir_all(&target);
                let _ = std::process::Command::new("explorer").arg(&target).spawn();
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tidepool_proto::ipc::RecordedFile;

    #[test]
    fn texts_and_rows() {
        assert_eq!(time_text(0.0), "0:00");
        assert_eq!(time_text(245.9), "4:05");
        assert_eq!(time_text(3723.0), "1:02:03");
        assert_eq!(size_text(812_000), "812 KB");
        assert_eq!(size_text(41_234_000), "41.2 MB");
        assert_eq!(size_text(3_100_000_000), "3.10 GB");
        let mut cfg = MixerConfig::default_layout();
        let (mic, bus) = (cfg.strips[0].id, cfg.buses[0].id);
        let tracks = toggled(&[], Target::Strip(mic));
        let tracks = toggled(&tracks, Target::Bus(bus));
        assert_eq!(tracks, [Target::Strip(mic), Target::Bus(bus)]);
        assert_eq!(toggled(&tracks, Target::Strip(mic)), [Target::Bus(bus)]);
        cfg.apply(&Command::SetRecordTracks { tracks }).unwrap();
        let rec = RecordingStatus { active: true, seconds: 3.0, files: vec![RecordedFile { name: "Microphone.wav".into(), bytes: 2_000_000 }, RecordedFile { name: "A1 Main.wav".into(), bytes: 1_000_000 }], ..Default::default() };
        let rows = track_rows(&cfg, Some(&rec));
        assert_eq!(rows.len(), 4, "every strip and bus");
        assert!(rows[0].on && rows[0].size.as_str() == "2.0 MB" && rows[0].what.as_str() == "Input");
        assert!(!rows[1].on && rows[1].size.is_empty());
        assert!(rows[2].on && rows[2].size.as_str() == "1.0 MB" && rows[2].what.as_str() == "Output");
        assert_eq!(detail_text(Some(&rec), 2), "2 tracks · 3.0 MB");
        let done = RecordingStatus { active: false, seconds: 65.0, folder: "D:\\Rec\\2026-11-30 10.00.00".into(), files: rec.files.clone(), ..Default::default() };
        assert_eq!(detail_text(Some(&done), 2), "Last recording: 1:05, 2 files in D:\\Rec\\2026-11-30 10.00.00");
        assert_eq!(detail_text(None, 0), "Switch on the inputs and outputs to record below.");
    }
}
