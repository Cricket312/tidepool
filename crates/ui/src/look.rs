//! Settings → Appearance: theme, accent colour, text size, density, corner
//! rounding, interface scale, font and animations. Saved with the window's
//! preferences (ui.json, never the mix) and applied to the `Theme` global,
//! so every screen restyles at once (DESIGN.md).

use std::sync::atomic::{AtomicBool, Ordering};

use slint::{Color, ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{with_app, App, Appearance, Theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
    /// Whatever Windows' "app mode" is, also when it changes.
    System,
}

impl ThemeMode {
    pub const ALL: [ThemeMode; 3] = [ThemeMode::Dark, ThemeMode::Light, ThemeMode::System];

    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::Dark => "Dark",
            ThemeMode::Light => "Light",
            ThemeMode::System => "Match Windows",
        }
    }

    fn key(self) -> &'static str {
        match self {
            ThemeMode::Dark => "dark",
            ThemeMode::Light => "light",
            ThemeMode::System => "system",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Accent {
    /// "#rrggbb".
    Color(String),
    /// Windows' accent colour.
    System,
}

/// The appearance settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub theme: ThemeMode,
    pub accent: Accent,
    pub text_scale: f32,
    pub density: f32,
    pub rounding: f32,
    /// On top of Windows' display scaling; taken when the window opens.
    pub ui_scale: f32,
    /// A font family ("" = the system font, Segoe UI).
    pub font: String,
    pub animations: bool,
}

pub const DEFAULT_ACCENT: &str = "#3ddbb5";

impl Default for Look {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Dark,
            accent: Accent::Color(DEFAULT_ACCENT.into()),
            text_scale: 1.0,
            density: 1.0,
            rounding: 1.0,
            ui_scale: 1.0,
            font: String::new(),
            animations: true,
        }
    }
}

pub const SWATCHES: [&str; 6] = ["#3ddbb5", "#4cb8f5", "#b48cf2", "#f2a65a", "#f27a8c", "#e8d36a"];
pub const TEXT_SIZES: [(&str, f32); 4] = [("Small", 0.9), ("Default", 1.0), ("Large", 1.12), ("Larger", 1.25)];
pub const DENSITIES: [(&str, f32); 3] = [("Compact", 0.75), ("Comfortable", 1.0), ("Spacious", 1.25)];
pub const ROUNDINGS: [(&str, f32); 4] = [("Square", 0.25), ("Subtle", 0.6), ("Rounded", 1.0), ("Round", 1.4)];
pub const SCALES: [(&str, f32); 6] = [("80 %", 0.8), ("90 %", 0.9), ("100 %", 1.0), ("110 %", 1.1), ("125 %", 1.25), ("150 %", 1.5)];
/// Fonts that come with Windows 10 and 11 (label, family). Only those
/// installed are offered.
pub const FONTS: [(&str, &str); 10] = [
    ("Segoe UI (default)", ""),
    ("Segoe UI Variable", "Segoe UI Variable Text"),
    ("Bahnschrift", "Bahnschrift"),
    ("Calibri", "Calibri"),
    ("Candara", "Candara"),
    ("Corbel", "Corbel"),
    ("Arial", "Arial"),
    ("Verdana", "Verdana"),
    ("Tahoma", "Tahoma"),
    ("Trebuchet MS", "Trebuchet MS"),
];

/// The option closest to `v`.
pub fn nearest(options: &[(&str, f32)], v: f32) -> usize {
    options
        .iter()
        .enumerate()
        .min_by(|a, b| (a.1 .1 - v).abs().total_cmp(&(b.1 .1 - v).abs()))
        .map_or(0, |(i, _)| i)
}

impl Look {
    /// Read from ui.json's object, keeping defaults for anything missing or
    /// invalid. Older files have only "dark" and "accent".
    pub fn from_json(v: &serde_json::Value) -> Look {
        let mut l = Look::default();
        match v.get("theme").and_then(|x| x.as_str()) {
            Some(k) => l.theme = ThemeMode::ALL.into_iter().find(|m| m.key() == k).unwrap_or_default(),
            None => {
                if v.get("dark").and_then(|x| x.as_bool()) == Some(false) {
                    l.theme = ThemeMode::Light;
                }
            }
        }
        match v.get("accent").and_then(|x| x.as_str()) {
            Some("system") => l.accent = Accent::System,
            Some(a) => {
                if let Some(rgb) = parse_hex(a) {
                    l.accent = Accent::Color(hex(rgb));
                }
            }
            None => {}
        }
        let pick = |key: &str, options: &[(&str, f32)], default: f32| {
            v.get(key).and_then(|x| x.as_f64()).map_or(default, |x| options[nearest(options, x as f32)].1)
        };
        l.text_scale = pick("text_scale", &TEXT_SIZES, 1.0);
        l.density = pick("density", &DENSITIES, 1.0);
        l.rounding = pick("rounding", &ROUNDINGS, 1.0);
        l.ui_scale = pick("ui_scale", &SCALES, 1.0);
        if let Some(f) = v.get("font").and_then(|x| x.as_str()) {
            if FONTS.iter().any(|(_, fam)| *fam == f) {
                l.font = f.to_string();
            }
        }
        if let Some(a) = v.get("animations").and_then(|x| x.as_bool()) {
            l.animations = a;
        }
        l
    }

    pub fn to_json(&self, obj: &mut serde_json::Map<String, serde_json::Value>) {
        use serde_json::json;
        obj.insert("theme".into(), json!(self.theme.key()));
        // Kept for older versions of the window.
        obj.insert("dark".into(), json!(self.theme != ThemeMode::Light));
        obj.insert(
            "accent".into(),
            json!(match &self.accent {
                Accent::Color(c) => c.as_str(),
                Accent::System => "system",
            }),
        );
        // Two decimals, so the file reads 1.1 rather than 1.100000023841858.
        let tidy = |x: f32| ((x as f64) * 100.0).round() / 100.0;
        obj.insert("text_scale".into(), json!(tidy(self.text_scale)));
        obj.insert("density".into(), json!(tidy(self.density)));
        obj.insert("rounding".into(), json!(tidy(self.rounding)));
        obj.insert("ui_scale".into(), json!(tidy(self.ui_scale)));
        obj.insert("font".into(), json!(self.font));
        obj.insert("animations".into(), json!(self.animations));
    }

    pub fn dark(&self, sys: &System) -> bool {
        match self.theme {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::System => sys.dark,
        }
    }

    /// The accent picked, before it's adjusted for readability.
    pub fn chosen_accent(&self, sys: &System) -> [u8; 3] {
        let fallback = parse_hex(DEFAULT_ACCENT).unwrap_or([61, 219, 181]);
        match &self.accent {
            Accent::Color(c) => parse_hex(c).unwrap_or(fallback),
            Accent::System => sys.accent.unwrap_or(fallback),
        }
    }
}

// ---------- colour ----------

/// "#rrggbb" or "rrggbb" (also "#rgb"), case and spaces ignored.
pub fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let t = s.trim().trim_start_matches('#');
    let full: String = match t.len() {
        3 => t.chars().flat_map(|c| [c, c]).collect(),
        6 => t.to_string(),
        _ => return None,
    };
    let n = u32::from_str_radix(&full, 16).ok()?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

pub fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

pub fn color(c: [u8; 3]) -> Color {
    Color::from_rgb_u8(c[0], c[1], c[2])
}

fn from_color(c: Color) -> [u8; 3] {
    [c.red(), c.green(), c.blue()]
}

/// WCAG relative luminance.
fn luminance(c: [u8; 3]) -> f32 {
    let lin = |v: u8| {
        let s = v as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
}

/// WCAG contrast ratio (1 to 21).
pub fn contrast(a: [u8; 3], b: [u8; 3]) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// The lightest surface accent-coloured text sits on in the dark theme
/// (`raised`), and the lightest in the light theme (`card`).
const DARK_SURFACE: [u8; 3] = [0x1c, 0x2e, 0x34];
const LIGHT_SURFACE: [u8; 3] = [0xff, 0xff, 0xff];
/// What accent-coloured text, icons and outlines need against those (WCAG's
/// minimum for interface graphics and large text).
const MIN_CONTRAST: f32 = 3.0;

/// The accent, lightened (dark theme) or darkened (light theme) just enough
/// to stand out from the surfaces it's drawn on.
pub fn readable(c: [u8; 3], dark: bool) -> [u8; 3] {
    let (surface, toward) = if dark { (DARK_SURFACE, 255.0) } else { (LIGHT_SURFACE, 0.0) };
    let mut out = c;
    for step in 0..=20 {
        if contrast(out, surface) >= MIN_CONTRAST {
            break;
        }
        let t = (step + 1) as f32 / 20.0;
        out = [0, 1, 2].map(|i| (c[i] as f32 + (toward - c[i] as f32) * t).round() as u8);
    }
    out
}

/// Text on the accent: the theme's dark ink or white, whichever reads better.
pub fn on_accent(accent: [u8; 3]) -> [u8; 3] {
    const INK: [u8; 3] = [0x04, 0x20, 0x1a];
    const WHITE: [u8; 3] = [0xff, 0xff, 0xff];
    if contrast(accent, INK) >= contrast(accent, WHITE) {
        INK
    } else {
        WHITE
    }
}

// ---------- what Windows says ----------

/// Windows' light/dark app mode and accent colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct System {
    pub dark: bool,
    pub accent: Option<[u8; 3]>,
}

impl Default for System {
    fn default() -> Self {
        Self { dark: true, accent: None }
    }
}

#[cfg(windows)]
pub fn system() -> System {
    use windows::core::w;
    use windows::Win32::Graphics::Dwm::DwmGetColorizationColor;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let mut light = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut light as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    let dark = read.is_err() || light == 0;
    let mut argb = 0u32;
    let mut opaque = windows::core::BOOL::default();
    let accent = unsafe { DwmGetColorizationColor(&mut argb, &mut opaque) }
        .ok()
        .map(|_| [(argb >> 16) as u8, (argb >> 8) as u8, argb as u8]);
    System { dark, accent }
}

#[cfg(not(windows))]
pub fn system() -> System {
    System::default()
}

/// Whether a font family is installed (DirectWrite's system collection).
#[cfg(windows)]
pub fn font_installed(family: &str) -> bool {
    use windows::core::HSTRING;
    use windows::Win32::Graphics::DirectWrite::{DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED};
    if family.is_empty() {
        return true;
    }
    unsafe {
        let Ok(factory) = DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED) else { return false };
        let mut fonts = None;
        if factory.GetSystemFontCollection(&mut fonts, false).is_err() {
            return false;
        }
        let Some(fonts) = fonts else { return false };
        let mut index = 0u32;
        let mut exists = windows::core::BOOL::default();
        fonts.FindFamilyName(&HSTRING::from(family), &mut index, &mut exists).is_ok() && exists.as_bool()
    }
}

#[cfg(not(windows))]
pub fn font_installed(family: &str) -> bool {
    family.is_empty()
}

// ---------- interface scale ----------

/// The window's smallest size in logical pixels (app.slint).
pub const MIN_WINDOW: (f32, f32) = (960.0, 640.0);

/// Set when this process set `SLINT_SCALE_FACTOR` itself, so a reopened
/// window doesn't inherit it.
static SCALE_SET_HERE: AtomicBool = AtomicBool::new(false);

/// Before the window exists: if a scale other than 100 % is picked (and
/// `SLINT_SCALE_FACTOR` isn't set already), set Slint's scale factor to
/// Windows' display scale times it, kept small enough that the smallest
/// window still fits the screen. Returns the factor set.
#[cfg(windows)]
pub fn apply_launch_scale(look: &Look) -> Option<f32> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::HiDpi::{GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
    use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
    if (look.ui_scale - 1.0).abs() < 0.01 || std::env::var_os("SLINT_SCALE_FACTOR").is_some() {
        return None;
    }
    // The same awareness winit asks for, so the numbers below are real pixels.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let system = unsafe { GetDpiForSystem() } as f32 / 96.0;
    let mut f = system * look.ui_scale;
    let mut area = RECT::default();
    let ok = unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut area as *mut RECT as *mut core::ffi::c_void), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
    if ok.is_ok() {
        let (w, h) = ((area.right - area.left) as f32, (area.bottom - area.top) as f32);
        f = f.min(w / MIN_WINDOW.0).min(h / MIN_WINDOW.1);
    }
    let f = (f.max(0.5) * 100.0).round() / 100.0;
    std::env::set_var("SLINT_SCALE_FACTOR", f.to_string());
    SCALE_SET_HERE.store(true, Ordering::Relaxed);
    Some(f)
}

#[cfg(not(windows))]
pub fn apply_launch_scale(_look: &Look) -> Option<f32> {
    None
}

/// Start a new window with the same arguments (opening on Settings) and
/// close this one. The engine keeps running, so audio is unaffected.
pub fn reopen_window() {
    // The new window opens where this one is.
    with_app(|a| {
        a.save_geometry();
        a.save_prefs();
    });
    let Ok(exe) = std::env::current_exe() else { return };
    let mut args: Vec<std::ffi::OsString> = Vec::new();
    let mut it = std::env::args_os().skip(1);
    while let Some(a) = it.next() {
        if a == "--page" || a == "--dev-page" {
            it.next();
            continue;
        }
        args.push(a);
    }
    args.push("--page".into());
    args.push(crate::PAGE_SETTINGS.to_string().into());
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args);
    if SCALE_SET_HERE.load(Ordering::Relaxed) {
        cmd.env_remove("SLINT_SCALE_FACTOR");
    }
    if cmd.spawn().is_ok() {
        let _ = slint::quit_event_loop();
    }
}

// ---------- the window ----------

/// Runtime state: what Windows says, the fonts installed, the scale the
/// window opened with.
pub struct LookState {
    pub sys: System,
    /// Indices into FONTS of the installed ones.
    pub fonts: Vec<usize>,
    pub launch_scale: f32,
    pub message: String,
}

impl LookState {
    pub fn new(look: &Look) -> Self {
        Self {
            sys: system(),
            fonts: (0..FONTS.len()).filter(|&i| font_installed(FONTS[i].1)).collect(),
            launch_scale: look.ui_scale,
            message: String::new(),
        }
    }
}

impl App {
    /// Apply the appearance settings to the Theme and the Settings page.
    pub(crate) fn apply_look(&self) {
        let Some(ui) = self.ui() else { return };
        let (look, st) = (&self.prefs.look, &self.look);
        let dark = look.dark(&st.sys);
        let chosen = look.chosen_accent(&st.sys);
        let accent = readable(chosen, dark);
        let theme = ui.global::<Theme>();
        theme.set_dark(dark);
        theme.set_accent(color(accent));
        theme.set_on_accent(color(on_accent(accent)));
        theme.set_text_scale(look.text_scale);
        theme.set_density(look.density);
        theme.set_rounding(look.rounding);
        theme.set_animations(look.animations && !self.prefs.view.performance);
        let font = if st.fonts.iter().any(|&i| FONTS[i].1 == look.font) { look.font.as_str() } else { "" };
        theme.set_font(font.into());

        let ap = ui.global::<Appearance>();
        let strings = |items: Vec<String>| ModelRc::new(VecModel::from(items.into_iter().map(SharedString::from).collect::<Vec<_>>()));
        ap.set_theme_items(strings(ThemeMode::ALL.iter().map(|m| m.label().to_string()).collect()));
        ap.set_theme(ThemeMode::ALL.iter().position(|m| *m == look.theme).unwrap_or(0) as i32);
        ap.set_swatches(crate::reuse_model(ap.get_swatches(), SWATCHES.iter().filter_map(|s| parse_hex(s)).map(color).collect::<Vec<_>>()));
        ap.set_chosen(color(chosen));
        ap.set_follow_windows(look.accent == Accent::System);
        ap.set_has_windows_accent(st.sys.accent.is_some());
        ap.set_windows_accent(color(st.sys.accent.unwrap_or([0, 0, 0])));
        ap.set_accent_message(st.message.clone().into());
        let labels = |o: &[(&str, f32)]| strings(o.iter().map(|(l, _)| l.to_string()).collect());
        ap.set_text_items(labels(&TEXT_SIZES));
        ap.set_text_size(nearest(&TEXT_SIZES, look.text_scale) as i32);
        ap.set_density_items(labels(&DENSITIES));
        ap.set_density(nearest(&DENSITIES, look.density) as i32);
        ap.set_rounding_items(labels(&ROUNDINGS));
        ap.set_rounding(nearest(&ROUNDINGS, look.rounding) as i32);
        ap.set_scale_items(labels(&SCALES));
        ap.set_scale(nearest(&SCALES, look.ui_scale) as i32);
        let note = if (look.ui_scale - st.launch_scale).abs() > 0.01 {
            format!("The window uses {} until it's reopened (the engine keeps running, so audio isn't interrupted).", SCALES[nearest(&SCALES, st.launch_scale)].0)
        } else {
            String::new()
        };
        ap.set_scale_note(note.into());
        ap.set_font_items(strings(st.fonts.iter().map(|&i| FONTS[i].0.to_string()).collect()));
        ap.set_font(st.fonts.iter().position(|&i| FONTS[i].1 == font).unwrap_or(0) as i32);
    }

    fn change_look(&mut self, f: impl FnOnce(&mut Look)) {
        f(&mut self.prefs.look);
        self.look.message.clear();
        self.save_prefs();
        self.apply_look();
    }

    /// Windows' theme or accent may have changed.
    pub(crate) fn system_look_changed(&mut self) {
        let sys = system();
        if sys != self.look.sys {
            self.look.sys = sys;
            self.apply_look();
        }
    }
}

pub fn connect(ui: &crate::AppWindow) {
    let ap = ui.global::<Appearance>();
    ap.on_theme_selected(|i| {
        with_app(|a| a.change_look(|l| l.theme = ThemeMode::ALL.get(i.max(0) as usize).copied().unwrap_or_default()));
    });
    ap.on_swatch(|c| {
        with_app(|a| a.change_look(|l| l.accent = Accent::Color(hex(from_color(c)))));
    });
    ap.on_windows_accent_picked(|| {
        with_app(|a| a.change_look(|l| l.accent = Accent::System));
    });
    ap.on_custom_accent(|text| {
        with_app(|a| match parse_hex(&text) {
            Some(rgb) => {
                a.change_look(|l| l.accent = Accent::Color(hex(rgb)));
                if let Some(ui) = a.ui() {
                    ui.global::<Appearance>().set_custom_text(hex(rgb).into());
                }
            }
            None => {
                a.look.message = format!("\"{}\" isn't a colour: type it as #rrggbb, e.g. #3ddbb5.", text.trim());
                a.apply_look();
            }
        });
    });
    ap.on_text_selected(|i| {
        with_app(|a| a.change_look(|l| l.text_scale = TEXT_SIZES.get(i.max(0) as usize).map_or(1.0, |o| o.1)));
    });
    ap.on_density_selected(|i| {
        with_app(|a| a.change_look(|l| l.density = DENSITIES.get(i.max(0) as usize).map_or(1.0, |o| o.1)));
    });
    ap.on_rounding_selected(|i| {
        with_app(|a| a.change_look(|l| l.rounding = ROUNDINGS.get(i.max(0) as usize).map_or(1.0, |o| o.1)));
    });
    ap.on_scale_selected(|i| {
        with_app(|a| a.change_look(|l| l.ui_scale = SCALES.get(i.max(0) as usize).map_or(1.0, |o| o.1)));
    });
    ap.on_font_selected(|i| {
        with_app(|a| {
            let family = a.look.fonts.get(i.max(0) as usize).map_or("", |&f| FONTS[f].1).to_string();
            a.change_look(|l| l.font = family);
        });
    });
    ap.on_animations_toggle(|| {
        with_app(|a| a.change_look(|l| l.animations = !l.animations));
    });
    ap.on_reopen(reopen_window);

    // Windows' light/dark mode changed, or the window came forward (the
    // accent colour may have changed meanwhile): check again. No polling.
    use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
    ui.window().on_winit_window_event(|win, ev| {
        if !matches!(ev, WindowEvent::CursorMoved { .. }) {
            win.with_winit_window(crate::window_icon::ensure);
        }
        match ev {
            WindowEvent::RedrawRequested => {
                crate::Laps::mark("redraw");
                if crate::Laps::on() {
                    // Runs once this event (the drawing) is done.
                    let _ = slint::invoke_from_event_loop(|| crate::Laps::mark("drawn"));
                }
            }
            WindowEvent::CursorMoved { .. } => crate::Laps::mark("cursor"),
            _ => {}
        }
        if matches!(ev, WindowEvent::ThemeChanged(_) | WindowEvent::Focused(true)) {
            let _ = slint::invoke_from_event_loop(|| {
                with_app(|a| a.system_look_changed());
            });
        }
        EventResult::Propagate
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_parse_and_stay_readable() {
        assert_eq!(parse_hex("#3DDBB5"), Some([0x3d, 0xdb, 0xb5]));
        assert_eq!(parse_hex(" 3ddbb5 "), Some([0x3d, 0xdb, 0xb5]));
        assert_eq!(parse_hex("#fa0"), Some([0xff, 0xaa, 0x00]));
        assert_eq!(parse_hex("#12345"), None);
        assert_eq!(parse_hex("teal"), None);
        // Every swatch is readable as is in the dark theme...
        for s in SWATCHES {
            let c = parse_hex(s).unwrap();
            assert_eq!(readable(c, true), c, "{s}");
        }
        // ...and gets darkened just enough for the light one.
        for s in SWATCHES {
            let c = readable(parse_hex(s).unwrap(), false);
            assert!(contrast(c, LIGHT_SURFACE) >= MIN_CONTRAST, "{s}");
            assert!(contrast(c, LIGHT_SURFACE) < MIN_CONTRAST + 1.2, "{s} not darkened more than needed");
        }
        // A dark accent is lightened for the dark theme; black and white
        // still end up usable.
        let navy = readable([0x10, 0x20, 0x60], true);
        assert!(contrast(navy, DARK_SURFACE) >= MIN_CONTRAST);
        assert!(contrast(readable([0, 0, 0], true), DARK_SURFACE) >= MIN_CONTRAST);
        assert!(contrast(readable([255, 255, 255], false), LIGHT_SURFACE) >= MIN_CONTRAST);
        // Text on the accent picks whichever ink reads better.
        assert_eq!(on_accent([0x3d, 0xdb, 0xb5]), [0x04, 0x20, 0x1a]);
        assert_eq!(on_accent([0x00, 0x50, 0xa0]), [0xff, 0xff, 0xff]);
    }

    #[test]
    fn settings_round_trip_and_old_files() {
        let l = Look {
            theme: ThemeMode::System,
            accent: Accent::System,
            text_scale: 1.12,
            density: 0.75,
            rounding: 0.25,
            ui_scale: 1.25,
            font: "Bahnschrift".into(),
            animations: false,
        };
        let mut obj = serde_json::Map::new();
        l.to_json(&mut obj);
        assert_eq!(obj["ui_scale"], serde_json::json!(1.25));
        assert_eq!(obj["text_scale"], serde_json::json!(1.12), "stored tidy");
        assert_eq!(Look::from_json(&serde_json::Value::Object(obj)), l);
        // A file from before Phase 7: only dark and accent.
        let old = Look::from_json(&serde_json::json!({ "dark": false, "accent": "#4cb8f5" }));
        assert_eq!((old.theme, old.accent.clone()), (ThemeMode::Light, Accent::Color("#4cb8f5".into())));
        assert_eq!(old.text_scale, 1.0);
        // Junk is ignored or snapped to the nearest choice.
        let junk = Look::from_json(&serde_json::json!({ "theme": "neon", "accent": "red", "density": 9, "ui_scale": 1.3, "font": "Comic Sans MS" }));
        assert_eq!(junk.theme, ThemeMode::Dark);
        assert_eq!(junk.accent, Accent::Color(DEFAULT_ACCENT.into()));
        assert_eq!(junk.density, 1.25);
        assert_eq!(junk.ui_scale, 1.25);
        assert_eq!(junk.font, "");
    }

    #[cfg(windows)]
    #[test]
    fn windows_fonts_are_found() {
        assert!(font_installed(""));
        assert!(font_installed("Arial"), "Arial comes with every Windows");
        assert!(!font_installed("No Such Font Family 12345"));
    }
}
