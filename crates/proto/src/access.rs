//! Which apps may use the local API, and how much (Settings → Other apps).
//!
//! Tidepool's own window can do everything. Another app is asked about
//! once, by its program file, and then has the access the user gave it:
//! everything, only its own channels, watching, or nothing. Approving apps
//! and Windows permissions are left to the window.
//!
//! This keeps unrelated programs from changing the mix. It isn't a wall
//! between programs of the same user: those can also edit Tidepool's
//! files.

use serde::{Deserialize, Serialize};

use crate::ipc::Request;
use crate::model::{Command, MixerConfig, StripSource, Target};

/// Most apps remembered.
pub const MAX_APPS: usize = 64;

/// What an app may do.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "level", rename_all = "snake_case")]
pub enum ApiAccess {
    /// Everything but approving apps and Windows permissions.
    Full,
    /// Only these inputs and outputs: their level, mute, pan, EQ, effects
    /// and routes, plus watching.
    Channels { targets: Vec<Target> },
    /// Names, states and meters; no changes.
    Watch,
    /// Turned away when it connects.
    Blocked,
}

/// An app the user has answered about.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ApiApp {
    /// Its program file, as Windows reports it.
    pub path: String,
    /// What it calls itself (`hello`), for showing.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub access: ApiAccess,
}

/// An app waiting for the user's answer (`api_requests`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct ApiRequest {
    pub path: String,
    /// What it calls itself, once it has said hello.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
}

/// What a request needs.
#[derive(Clone, Debug, PartialEq)]
pub enum Need {
    Watch,
    /// Changes to these inputs and outputs only.
    Channels(Vec<Target>),
    Full,
    /// Only Tidepool's own window.
    Window,
}

/// Two program paths are the same file (Windows ignores case).
pub fn same_path(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// "aquaglass.exe" from its path.
pub fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// What a request needs. Every request is listed, so a new one has to be
/// placed here.
pub fn need_of(req: &Request) -> Need {
    match req {
        Request::Hello { .. }
        | Request::GetState
        | Request::SubscribeMeters { .. }
        | Request::ListDevices
        | Request::ListSessions
        | Request::GetStats
        | Request::ListFactoryPresets
        | Request::ListPlugins
        | Request::GetSummary
        | Request::SubscribeSummary { .. } => Need::Watch,
        Request::Command { command } => need_of_command(command),
        Request::SetProfileUi { .. } => Need::Window,
        Request::SetSessionVolume { .. }
        | Request::SetSessionMute { .. }
        | Request::SetAppDevice { .. }
        | Request::StartRecording
        | Request::StopRecording
        | Request::ScanPlugins
        | Request::OpenPluginEditor { .. }
        | Request::RestartPlugin { .. }
        | Request::RunMacro { .. }
        | Request::PressMacro { .. }
        | Request::GetCosts
        | Request::SaveProfile { .. }
        | Request::LoadProfile { .. }
        | Request::DeleteProfile { .. }
        | Request::ExportProfile { .. }
        | Request::ImportProfile { .. }
        | Request::ListBackups
        | Request::BackUpNow
        | Request::RestoreBackup { .. }
        | Request::RestartAudio
        | Request::Shutdown
        | Request::ListMidi
        | Request::MidiLearn { .. } => Need::Full,
    }
}

/// What a command needs. Every command is listed.
pub fn need_of_command(cmd: &Command) -> Need {
    use Command::*;
    let strip = |id| Need::Channels(vec![Target::Strip(id)]);
    let bus = |id| Need::Channels(vec![Target::Bus(id)]);
    let on = |t: &Target| Need::Channels(vec![*t]);
    match cmd {
        // An input's own controls, and where it goes.
        SetStripName { strip: s, .. }
        | SetStripColor { strip: s, .. }
        | SetGain { strip: s, .. }
        | SetFader { strip: s, .. }
        | SetPan { strip: s, .. }
        | SetMute { strip: s, .. }
        | SetSolo { strip: s, .. }
        | SetMono { strip: s, .. }
        | SetInvert { strip: s, .. }
        | SetGate { strip: s, .. }
        | SetComp { strip: s, .. }
        | SetRoute { strip: s, .. }
        | SetRouteDelay { strip: s, .. }
        | SetRouteOptions { strip: s, .. }
        | SetRoutePosition { strip: s, .. } => strip(*s),
        // An output's own controls, and its sends to other outputs.
        SetBusName { bus: b, .. }
        | SetBusColor { bus: b, .. }
        | SetBusFader { bus: b, .. }
        | SetBusMute { bus: b, .. }
        | SetBusLimiter { bus: b, .. }
        | SetBusMono { bus: b, .. }
        | SetBusDelay { bus: b, .. }
        | SetBusAlign { bus: b, .. }
        | SetBusSend { from: b, .. } => bus(*b),
        // Effects and EQ on either.
        SetEq { target, .. }
        | SetEqBand { target, .. }
        | SetEqEnabled { target, .. }
        | AddEffect { target, .. }
        | AddPlugin { target, .. }
        | RemoveEffect { target, .. }
        | MoveEffect { target, .. }
        | DuplicateEffect { target, .. }
        | SetEffectEnabled { target, .. }
        | SetEffectMix { target, .. }
        | SetEffectParam { target, .. }
        | SetEffect { target, .. }
        | SetChainBypass { target, .. }
        | LoadEffectPreset { target, .. }
        | AddEffectFromPreset { target, .. }
        | LoadChainPreset { target, .. } => on(target),
        // A sidechain key listens to another channel: that one too.
        SetEffectKey { target, key, .. } => Need::Channels(std::iter::once(*target).chain(*key).collect()),
        // The user's own decisions.
        SetDefaultsPermission { .. } | SetAppDevicesPermission { .. } | SetApiAccess { .. } | ForgetApiApp { .. } => Need::Window,
        // What an input hears, devices, structure, shared libraries, the
        // engine, cables, profiles, macros, MIDI, features.
        AddStrip { .. }
        | RemoveStrip { .. }
        | MoveStrip { .. }
        | SetStripSource { .. }
        | SaveEffectPreset { .. }
        | SaveChainPreset { .. }
        | RenamePreset { .. }
        | DeletePreset { .. }
        | ImportPresets { .. }
        | SetRecordTracks { .. }
        | SetRecordFolder { .. }
        | SetRecordFormat { .. }
        | SetPluginFolders { .. }
        | AddMacro { .. }
        | SetMacro { .. }
        | RemoveMacro { .. }
        | MoveMacro { .. }
        | AddMidiMapping { .. }
        | SetMidiMapping { .. }
        | RemoveMidiMapping { .. }
        | SetVbanEnabled { .. }
        | SetFeature { .. }
        | SetProfileName { .. }
        | SetProfileAuto { .. }
        | SetProfileHotkey { .. }
        | AddVbanIncoming { .. }
        | AddVbanOutgoing { .. }
        | RemoveVbanStream { .. }
        | AddBus { .. }
        | RemoveBus { .. }
        | MoveBus { .. }
        | SetBusOutput { .. }
        | SetBusExclusive { .. }
        | SetBusLayout { .. }
        | SetEngine { .. }
        | AddCable { .. }
        | RemoveCable { .. }
        | SetCableName { .. }
        | SetCableModel { .. }
        | SetCableFormat { .. }
        | SetCableTap { .. }
        | SetCableEnabled { .. }
        | SetPreserveDefaults { .. }
        | SetUsbipReceive { .. }
        | SetMixMinus { .. } => Need::Full,
    }
}

impl ApiAccess {
    pub fn allows(&self, need: &Need) -> bool {
        match (self, need) {
            (_, Need::Window) | (ApiAccess::Blocked, _) => false,
            (ApiAccess::Full, _) => true,
            (_, Need::Watch) => true,
            (ApiAccess::Channels { targets }, Need::Channels(want)) => want.iter().all(|t| targets.contains(t)),
            _ => false,
        }
    }

    pub fn watches(&self) -> bool {
        !matches!(self, ApiAccess::Blocked)
    }

    /// Why a request is refused, for the app.
    pub fn refusal(&self, need: &Need, config: &MixerConfig) -> String {
        if *need == Need::Window {
            return "only Tidepool's own window can do that".into();
        }
        match self {
            ApiAccess::Full => String::new(),
            ApiAccess::Watch => "this app may only watch (Tidepool → Settings → Other apps)".into(),
            ApiAccess::Blocked => "this app is blocked (Tidepool → Settings → Other apps)".into(),
            ApiAccess::Channels { targets } => {
                let names: Vec<String> = targets.iter().map(|t| target_name(config, *t)).collect();
                let own = if names.is_empty() { "none chosen".to_string() } else { names.join(", ") };
                format!("this app may only change its own channels ({own}; Tidepool → Settings → Other apps)")
            }
        }
    }
}

/// An input's or output's name.
pub fn target_name(config: &MixerConfig, t: Target) -> String {
    match t {
        Target::Strip(id) => config.strip(id).map_or_else(|| format!("input {id}, removed"), |s| s.name.clone()),
        Target::Bus(id) => config.bus(id).map_or_else(|| format!("output {id}, removed"), |b| b.name.clone()),
    }
}

/// The inputs that play this program (their source is the app): its
/// likely channel.
pub fn channels_of(config: &MixerConfig, path: &str) -> Vec<Target> {
    let name = file_name(path);
    let stem = name.strip_suffix(".exe").or_else(|| name.strip_suffix(".EXE")).unwrap_or(name);
    config
        .strips
        .iter()
        .filter(|s| matches!(&s.source, StripSource::App { process } if process.trim_end_matches(".exe").eq_ignore_ascii_case(stem)))
        .map(|s| Target::Strip(s.id))
        .collect()
}

/// Apps loaded from a file: unique paths, at most [`MAX_APPS`].
pub(crate) fn sanitize(list: &mut Vec<ApiApp>) {
    let mut seen: Vec<String> = Vec::new();
    list.retain(|a| {
        let key = a.path.to_ascii_lowercase();
        let keep = !a.path.trim().is_empty() && !seen.contains(&key);
        seen.push(key);
        keep
    });
    list.truncate(MAX_APPS);
    for a in list.iter_mut() {
        if let ApiAccess::Channels { targets } = &mut a.access {
            targets.dedup();
            targets.truncate(64);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Command;

    #[test]
    fn what_each_level_allows() {
        let cfg = MixerConfig::default_layout();
        let (mic, music, a1) = (cfg.strips[0].id, cfg.strips[1].id, cfg.buses[0].id);
        let fader = |s| need_of_command(&Command::SetFader { strip: s, db: -6.0 });
        let own = ApiAccess::Channels { targets: vec![Target::Strip(music)] };
        // Watching.
        for a in [ApiAccess::Full, own.clone(), ApiAccess::Watch] {
            assert!(a.allows(&need_of(&Request::GetState)) && a.allows(&need_of(&Request::SubscribeMeters { hz: 30 })));
        }
        assert!(!ApiAccess::Blocked.allows(&Need::Watch));
        // Its own channel: its controls and routes, nothing else.
        assert!(own.allows(&fader(music)));
        assert!(!own.allows(&fader(mic)), "another input");
        assert!(own.allows(&need_of_command(&Command::SetRoute { strip: music, bus: a1, on: true, level_db: None })));
        assert!(own.allows(&need_of_command(&Command::SetEqEnabled { target: Target::Strip(music), on: true })));
        assert!(!own.allows(&need_of_command(&Command::SetBusFader { bus: a1, db: 0.0 })), "an output that isn't its own");
        assert!(!own.allows(&need_of_command(&Command::SetStripSource { strip: music, source: StripSource::None })), "what it hears");
        let key = |k| need_of_command(&Command::SetEffectKey { target: Target::Strip(music), effect: 1, key: k });
        assert!(own.allows(&key(None)));
        assert!(!own.allows(&key(Some(Target::Strip(mic)))), "listening to the microphone");
        assert!(!own.allows(&need_of(&Request::RunMacro { id: 1 })));
        assert!(!ApiAccess::Watch.allows(&fader(music)));
        // Full: everything but the user's own decisions.
        assert!(ApiAccess::Full.allows(&need_of(&Request::Shutdown)));
        assert!(ApiAccess::Full.allows(&need_of_command(&Command::AddBus { name: None, output: None })));
        let approve = Command::SetApiAccess { path: "C:\\x.exe".into(), name: None, access: ApiAccess::Full };
        assert!(!ApiAccess::Full.allows(&need_of_command(&approve)));
        assert!(!ApiAccess::Full.allows(&need_of_command(&Command::SetDefaultsPermission { permission: crate::model::Permission::Granted })));
        assert!(!ApiAccess::Full.allows(&need_of(&Request::SetProfileUi { ui: serde_json::Value::Null })));
        // Reasons.
        assert_eq!(own.refusal(&fader(mic), &cfg), format!("this app may only change its own channels ({}; Tidepool → Settings → Other apps)", cfg.strips[1].name));
        assert_eq!(ApiAccess::Full.refusal(&need_of_command(&approve), &cfg), "only Tidepool's own window can do that");
    }

    #[test]
    fn approving_apps() {
        let mut cfg = MixerConfig::default_layout();
        let path = "C:\\Apps\\AquaGlass\\aquaglass.exe";
        cfg.apply(&Command::AddStrip { name: Some("Aqua Glass".into()), source: Some(StripSource::App { process: "AquaGlass".into() }) }).unwrap();
        let strip = cfg.strips.last().unwrap().id;
        assert_eq!(file_name(path), "aquaglass.exe");
        assert_eq!(channels_of(&cfg, path), [Target::Strip(strip)], "the input that plays it");
        let access = ApiAccess::Channels { targets: vec![Target::Strip(strip)] };
        cfg.apply(&Command::SetApiAccess { path: path.into(), name: Some("Aqua Glass".into()), access: access.clone() }).unwrap();
        assert_eq!(cfg.api_apps, [ApiApp { path: path.into(), name: "Aqua Glass".into(), access }]);
        // The same program in other case: the same app, changed.
        cfg.apply(&Command::SetApiAccess { path: path.to_uppercase(), name: None, access: ApiAccess::Watch }).unwrap();
        assert_eq!(cfg.api_apps.len(), 1);
        assert_eq!((cfg.api_apps[0].access.clone(), cfg.api_apps[0].name.as_str()), (ApiAccess::Watch, "Aqua Glass"), "the name stays");
        assert!(cfg.apply(&Command::SetApiAccess { path: " ".into(), name: None, access: ApiAccess::Full }).is_err());
        assert!(cfg.apply(&Command::SetApiAccess { path: "C:\\b.exe".into(), name: None, access: ApiAccess::Channels { targets: vec![Target::Strip(999)] } }).is_err());
        cfg.apply(&Command::ForgetApiApp { path: path.into() }).unwrap();
        assert!(cfg.api_apps.is_empty());
        assert!(cfg.apply(&Command::ForgetApiApp { path: path.into() }).is_err());
        // Shared by every profile: not part of a setup.
        cfg.apply(&Command::SetApiAccess { path: path.into(), name: None, access: ApiAccess::Full }).unwrap();
        assert!(cfg.setup().api_apps.is_empty());
        assert_eq!(MixerConfig::default_layout().with_setup(&cfg.setup()).api_apps, []);
        assert_eq!(cfg.with_setup(&MixerConfig::default_layout().setup()).api_apps, cfg.api_apps);
        // JSON.
        let j = serde_json::to_string(&cfg.api_apps[0]).unwrap();
        assert_eq!(j, r#"{"path":"C:\\Apps\\AquaGlass\\aquaglass.exe","access":{"level":"full"}}"#);
        let mut list: Vec<ApiApp> = serde_json::from_str(&format!("[{j},{j}]")).unwrap();
        sanitize(&mut list);
        assert_eq!(list.len(), 1, "one entry per program");
    }
}
