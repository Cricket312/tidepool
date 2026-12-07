//! Settings → Other apps: what each app may do through the local API, and
//! the question shown when a new one wants to use it.

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use tidepool_proto::access::{channels_of, file_name, same_path, target_name, ApiAccess, ApiApp, ApiRequest};
use tidepool_proto::model::{Command, MixerConfig, Target};

use crate::{with_app, ApiAppRow, ApiApps, App, AppWindow};

/// The access menu, in order.
const LEVELS: [&str; 4] = ["Full control", "Its own channel", "Watch only", "Blocked"];

/// The window's own state for other apps.
#[derive(Default)]
pub struct AppsUi {
    /// Apps waiting for an answer (from the engine).
    asking: Vec<ApiRequest>,
    /// Those put off with "Not now" (until the window is reopened).
    later: Vec<String>,
}

fn level_of(a: &ApiAccess) -> usize {
    match a {
        ApiAccess::Full => 0,
        ApiAccess::Channels { .. } => 1,
        ApiAccess::Watch => 2,
        ApiAccess::Blocked => 3,
    }
}

/// Every input, then every output.
fn channel_list(cfg: &MixerConfig) -> Vec<(String, Target)> {
    cfg.strips
        .iter()
        .map(|s| (format!("Input: {}", s.name), Target::Strip(s.id)))
        .chain(cfg.buses.iter().map(|b| (format!("Output: {}", b.name), Target::Bus(b.id))))
        .collect()
}

/// "Aqua Glass · aquaglass.exe", or the file name alone.
fn shown_name(name: &str, path: &str) -> String {
    let file = file_name(path);
    if name.is_empty() || name.eq_ignore_ascii_case(file) {
        file.to_string()
    } else {
        format!("{name} · {file}")
    }
}

/// The channel an app gets when it's limited to its own: the input that
/// plays it, else the first input.
fn own_channels(cfg: &MixerConfig, path: &str) -> Vec<Target> {
    let mine = channels_of(cfg, path);
    if !mine.is_empty() {
        return mine;
    }
    cfg.strips.first().map(|s| vec![Target::Strip(s.id)]).unwrap_or_default()
}

/// What an answer to the question gives (None: not now).
fn answer_access(cfg: &MixerConfig, path: &str, answer: i32) -> Option<ApiAccess> {
    Some(match answer {
        1 => ApiAccess::Full,
        2 => ApiAccess::Channels { targets: own_channels(cfg, path) },
        3 => ApiAccess::Watch,
        4 => ApiAccess::Blocked,
        _ => return None,
    })
}

fn strings(v: Vec<String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(v.into_iter().map(SharedString::from).collect::<Vec<_>>()))
}

impl App {
    pub(crate) fn refresh_apps(&mut self) {
        let Some(ui) = self.ui() else { return };
        let g = ui.global::<ApiApps>();
        let Some(cfg) = self.config.as_ref() else { return };
        let channels = channel_list(cfg);
        let rows: Vec<ApiAppRow> = cfg
            .api_apps
            .iter()
            .map(|a: &ApiApp| {
                let channel = match &a.access {
                    ApiAccess::Channels { targets } => targets.first().and_then(|t| channels.iter().position(|(_, c)| c == t)).unwrap_or(0),
                    _ => 0,
                };
                let more = match &a.access {
                    ApiAccess::Channels { targets } if targets.len() > 1 => {
                        format!(" · also {}", targets[1..].iter().map(|t| target_name(cfg, *t)).collect::<Vec<_>>().join(", "))
                    }
                    _ => String::new(),
                };
                ApiAppRow {
                    path: a.path.clone().into(),
                    name: shown_name(&a.name, &a.path).into(),
                    detail: format!("{}{more}", a.path).into(),
                    level: level_of(&a.access) as i32,
                    channel: channel as i32,
                }
            })
            .collect();
        g.set_rows(crate::reuse_model(g.get_rows(), rows));
        g.set_channels(strings(channels.into_iter().map(|(n, _)| n).collect()));
        g.set_levels(strings(LEVELS.iter().map(|l| l.to_string()).collect()));
        g.set_enabled(cfg.features.api_clients);
        // The question: the first app not put off.
        let waiting: Vec<&ApiRequest> = self.au.asking.iter().filter(|r| !self.au.later.iter().any(|p| same_path(p, &r.path))).collect();
        match waiting.first() {
            Some(r) => {
                g.set_ask_path(r.path.clone().into());
                g.set_ask_name(shown_name(&r.name, &r.path).into());
                let mine = channels_of(cfg, &r.path);
                g.set_ask_channel(mine.first().map(|t| target_name(cfg, *t)).unwrap_or_default().into());
                g.set_ask_more(waiting.len() as i32 - 1);
            }
            None => {
                g.set_ask_path("".into());
                g.set_ask_name("".into());
                g.set_ask_channel("".into());
                g.set_ask_more(0);
            }
        }
    }

    pub(crate) fn on_api_requests(&mut self, apps: Vec<ApiRequest>) {
        self.au.asking = apps;
        self.refresh_apps();
    }

    fn answer_app(&mut self, answer: i32) {
        let Some(ui) = self.ui() else { return };
        let path = ui.global::<ApiApps>().get_ask_path().to_string();
        if path.is_empty() {
            return;
        }
        let Some(cfg) = self.config.as_ref() else { return };
        match answer_access(cfg, &path, answer) {
            Some(access) => {
                let name = self.au.asking.iter().find(|r| same_path(&r.path, &path)).map(|r| r.name.clone()).filter(|n| !n.is_empty());
                self.cmd(Command::SetApiAccess { path, name, access });
            }
            None => self.au.later.push(path),
        }
    }

    fn set_app_level(&mut self, path: &str, level: usize) {
        let Some(cfg) = self.config.as_ref() else { return };
        let Some(app) = cfg.api_apps.iter().find(|a| same_path(&a.path, path)) else { return };
        if level_of(&app.access) == level {
            return;
        }
        let access = match level {
            0 => ApiAccess::Full,
            1 => ApiAccess::Channels { targets: own_channels(cfg, path) },
            2 => ApiAccess::Watch,
            _ => ApiAccess::Blocked,
        };
        self.cmd(Command::SetApiAccess { path: path.to_string(), name: None, access });
    }

    fn set_app_channel(&mut self, path: &str, index: usize) {
        let Some(cfg) = self.config.as_ref() else { return };
        let Some((_, target)) = channel_list(cfg).into_iter().nth(index) else { return };
        let access = ApiAccess::Channels { targets: vec![target] };
        if cfg.api_apps.iter().any(|a| same_path(&a.path, path) && a.access != access) {
            self.cmd(Command::SetApiAccess { path: path.to_string(), name: None, access });
        }
    }
}

fn with_apps(f: impl FnOnce(&mut App)) {
    with_app(|a| {
        f(a);
        a.refresh_apps();
    });
}

pub fn connect(ui: &AppWindow) {
    let g = ui.global::<ApiApps>();
    g.on_answer(|i| with_apps(|a| a.answer_app(i)));
    g.on_level_set(|path, i| with_apps(|a| a.set_app_level(&path, i.max(0) as usize)));
    g.on_channel_set(|path, i| with_apps(|a| a.set_app_channel(&path, i.max(0) as usize)));
    g.on_forget(|path| with_apps(|a| a.cmd(Command::ForgetApiApp { path: path.to_string() })));
}

#[cfg(test)]
mod tests {
    use super::*;
    use tidepool_proto::model::StripSource;

    #[test]
    fn names_channels_and_answers() {
        let mut cfg = MixerConfig::default_layout();
        let path = "C:\\Apps\\Aqua Glass\\AquaGlass.exe";
        assert_eq!(shown_name("", path), "AquaGlass.exe");
        assert_eq!(shown_name("Aqua Glass", path), "Aqua Glass · AquaGlass.exe");
        assert_eq!(shown_name("aquaglass.EXE", path), "AquaGlass.exe", "no need to say it twice");
        let list = channel_list(&cfg);
        assert_eq!(list.len(), cfg.strips.len() + cfg.buses.len());
        assert_eq!(list[0], (format!("Input: {}", cfg.strips[0].name), Target::Strip(cfg.strips[0].id)));
        // No input plays it: its own channel is the first input until the user picks.
        assert_eq!(own_channels(&cfg, path), [Target::Strip(cfg.strips[0].id)]);
        cfg.apply(&Command::AddStrip { name: Some("Music".into()), source: Some(StripSource::App { process: "aquaglass".into() }) }).unwrap();
        let music = cfg.strips.last().unwrap().id;
        assert_eq!(own_channels(&cfg, path), [Target::Strip(music)], "the input that plays it");
        assert_eq!(answer_access(&cfg, path, 2), Some(ApiAccess::Channels { targets: vec![Target::Strip(music)] }));
        assert_eq!(answer_access(&cfg, path, 1), Some(ApiAccess::Full));
        assert_eq!(answer_access(&cfg, path, 4), Some(ApiAccess::Blocked));
        assert_eq!(answer_access(&cfg, path, 0), None, "not now");
        for (i, a) in [ApiAccess::Full, ApiAccess::Channels { targets: vec![] }, ApiAccess::Watch, ApiAccess::Blocked].iter().enumerate() {
            assert_eq!(level_of(a), i, "{}", LEVELS[i]);
        }
    }
}
