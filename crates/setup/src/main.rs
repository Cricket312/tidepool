//! Tidepool's installer and uninstaller (SPEC §21, ROADMAP Phase 8 step 6).
//!
//! - `tidepool-setup` (with files packed in): install or update, with a
//!   window. `--quiet` installs with the defaults and no window;
//!   `--autostart` and `--desktop-shortcut` add those two choices to it.
//! - `tidepool-setup --uninstall [--quiet]`: remove (the copy kept in the
//!   install folder; Settings → Apps runs it).
//! - `tidepool-setup --pack DIR OUT.exe`: make an installer from the files
//!   in DIR (tools/package.ps1).
//! - `--test-root DIR` with any of them: install into DIR, with the
//!   registry in a file there and Windows' sound settings untouched.
//!
//! Per user, no administrator rights. usbip-win2 (the cables' driver) only
//! when the user asks for it, after checking the download (usbip.rs).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod close;
mod install;
mod payload;
mod places;
mod reg;
mod shortcut;
mod uninstall;
mod usbip;
mod verify;
// The window's title-bar and taskbar icons, the same code as Tidepool's window.
#[path = "../../ui/src/window_icon.rs"]
mod window_icon;
#[cfg(test)]
mod tests;

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use payload::Payload;
use places::Places;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

slint::include_modules!();

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn attach_parent_console() {
    use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn places(args: &[String]) -> Result<Places, String> {
    match arg_value(args, "--test-root") {
        Some(root) => Ok(Places::test(Path::new(&root))),
        None => Places::user(),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let quiet = args.iter().any(|a| a == "--quiet");
    if quiet || args.first().is_some_and(|a| a == "--pack") {
        attach_parent_console();
    }
    let code = if args.first().is_some_and(|a| a == "--pack") {
        match (args.get(1), args.get(2)) {
            (Some(dir), Some(out)) => report(pack(Path::new(dir), Path::new(out))),
            _ => report(Err("usage: tidepool-setup --pack DIR OUT.exe".into())),
        }
    } else if args.iter().any(|a| a == "--uninstall") {
        match places(&args) {
            Ok(p) if quiet => report(uninstall_quiet(p)),
            Ok(p) => ui_result(run_window(p, None, dev_page(&args))),
            Err(e) => report(Err(e)),
        }
    } else {
        let payload = std::env::current_exe().map_err(|e| e.to_string()).and_then(|exe| std::fs::read(exe).map_err(|e| e.to_string())).and_then(Payload::read);
        match (places(&args), payload) {
            (Err(e), _) | (_, Err(e)) => fail(quiet, e),
            (Ok(_), Ok(None)) => fail(quiet, "This copy of the setup has no Tidepool files packed in. To remove Tidepool, use Settings → Apps.".into()),
            (Ok(p), Ok(Some(payload))) if quiet => report(install_quiet(p, &payload, &args)),
            (Ok(p), Ok(Some(payload))) => ui_result(run_window(p, Some(payload), dev_page(&args))),
        }
    };
    std::process::exit(code);
}

fn report(r: Result<(), String>) -> i32 {
    match r {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("tidepool-setup: {e}");
            1
        }
    }
}

fn fail(quiet: bool, e: String) -> i32 {
    if !quiet {
        message_box(&e);
    }
    report(Err(e))
}

fn ui_result(r: Result<(), slint::PlatformError>) -> i32 {
    match r {
        Ok(()) => 0,
        Err(e) => fail(false, format!("couldn't open the setup window: {e}")),
    }
}

fn message_box(text: &str) {
    use windows::core::HSTRING;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), &HSTRING::from("Tidepool setup"), MB_OK | MB_ICONERROR);
    }
}

/// `--pack DIR OUT`: this program plus every file directly in DIR.
fn pack(dir: &Path, out: &Path) -> Result<(), String> {
    let me = std::fs::read(std::env::current_exe().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    if Payload::read(me.clone())?.is_some() {
        return Err("pack with the plain setup program, not an installer".into());
    }
    let mut files = Vec::new();
    let mut entries: Vec<_> = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        if e.file_type().map(|t| t.is_file()).unwrap_or(false) {
            let name = e.file_name().to_string_lossy().into_owned();
            let data = std::fs::read(e.path()).map_err(|e| format!("{name}: {e}"))?;
            files.push((name, data));
        }
    }
    for needed in [places::WINDOW_EXE, places::ENGINE_EXE, places::PLUGIN_EXE] {
        if !files.iter().any(|(n, _)| n.eq_ignore_ascii_case(needed)) {
            return Err(format!("{} has no {needed}", dir.display()));
        }
    }
    let bytes = payload::pack(&me, &files, VERSION)?;
    std::fs::write(out, &bytes).map_err(|e| format!("{}: {e}", out.display()))?;
    println!("{}: Tidepool {VERSION}, {} files, {:.1} MB", out.display(), files.len(), bytes.len() as f64 / 1e6);
    Ok(())
}

fn com() -> Option<tidepool_engine::win::ComGuard> {
    tidepool_engine::win::ComGuard::init_sta().ok()
}

fn install_quiet(mut p: Places, payload: &Payload, args: &[String]) -> Result<(), String> {
    let _com = com();
    let flag = |name: &str| args.iter().any(|a| a == name);
    // An update keeps *Start with Windows* as it was.
    let autostart = flag("--autostart") || p.reg.get(reg::RUN_KEY, reg::RUN_VALUE).is_some_and(|c| p.is_ours(&c));
    let opts = install::Options { desktop_shortcut: flag("--desktop-shortcut"), autostart };
    let out = install::install(&mut p, payload, &opts, &mut |l| println!("{l}"))?;
    println!("Tidepool is installed");
    for n in out.notes {
        println!("{n}");
    }
    Ok(())
}

fn uninstall_quiet(mut p: Places) -> Result<(), String> {
    let _com = com();
    let plan = uninstall::plan(&p);
    let opts = uninstall::Options { restore_sound: true, delete_settings: false, remove_usbip: false };
    let out = uninstall::uninstall(&mut p, &plan, &opts, &mut |l| println!("{l}"))?;
    for n in out.notes {
        println!("{n}");
    }
    if out.removes_itself {
        uninstall::remove_after_exit(&p)?;
    }
    Ok(())
}

// ----- the window -----

thread_local! {
    /// The UI thread's places, lent to the worker while it runs.
    static PLACES: std::cell::RefCell<Option<Places>> = const { std::cell::RefCell::new(None) };
    /// The finished uninstaller removes itself once its window has closed.
    static REMOVES_ITSELF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn line(text: impl Into<SharedString>, kind: i32) -> LogLine {
    LogLine { text: text.into(), kind }
}

fn shell_open(target: &str) {
    use windows::core::{w, HSTRING};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(target), None, None, SW_SHOWNORMAL);
    }
}

fn run_window(p: Places, payload: Option<Payload>, dev_page: Option<i32>) -> Result<(), slint::PlatformError> {
    let ui = SetupWindow::new()?;
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    {
        use slint::winit_030::{EventResult, WinitWindowAccessor};
        ui.window().on_winit_window_event(|win, _| {
            win.with_winit_window(window_icon::ensure);
            EventResult::Propagate
        });
    }
    let log = Rc::new(VecModel::<LogLine>::default());
    ui.set_log(ModelRc::from(log.clone()));
    match &payload {
        Some(payload) => setup_install_page(&ui, &p, payload),
        None => setup_uninstall_page(&ui, &p),
    }
    if let Some(n) = dev_page {
        show_sample(&ui, &log, n);
    }
    PLACES.with(|s| *s.borrow_mut() = Some(p));
    let payload = Arc::new(payload);

    ui.on_restore_point(|| {
        let sys = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        shell_open(&format!(r"{sys}\System32\SystemPropertiesProtection.exe"));
    });
    ui.on_open_link(|url| shell_open(&url));

    let weak = ui.as_weak();
    let pl = payload.clone();
    ui.on_secondary(move || {
        let Some(ui) = weak.upgrade() else { return };
        if ui.get_page() == 1 {
            // Skip cables: install without them.
            start_work(&ui, pl.clone(), false);
        } else {
            let _ = slint::quit_event_loop();
        }
    });
    let weak = ui.as_weak();
    ui.on_primary(move || {
        let Some(ui) = weak.upgrade() else { return };
        match ui.get_page() {
            0 if !ui.get_uninstall() && ui.get_cables() => ui.set_page(1),
            0 => start_work(&ui, payload.clone(), false),
            1 => start_work(&ui, payload.clone(), true),
            3 => {
                if ui.get_start_offered() && ui.get_start_after() {
                    PLACES.with(|s| {
                        if let Some(p) = s.borrow().as_ref() {
                            if let Err(e) = install::start(p, false) {
                                message_box(&e);
                            }
                        }
                    });
                }
                let _ = slint::quit_event_loop();
            }
            _ => {}
        }
    });

    ui.run()?;
    if REMOVES_ITSELF.with(|r| r.get()) {
        PLACES.with(|s| {
            if let Some(p) = s.borrow().as_ref() {
                if let Err(e) = uninstall::remove_after_exit(p) {
                    message_box(&e);
                }
            }
        });
    }
    Ok(())
}

fn setup_install_page(ui: &SetupWindow, p: &Places, payload: &Payload) {
    let old = install::read_record(p);
    let heading = match &old {
        Some(o) if o.version == payload.index.version => format!("Reinstall Tidepool {}", payload.index.version),
        Some(o) => format!("Update Tidepool {} to {}", o.version, payload.index.version),
        None => format!("Install Tidepool {}", payload.index.version),
    };
    let mut intro = format!("Tidepool is installed for you only, in {}. It doesn't need administrator rights.", p.install_dir.display());
    let running = close::find();
    if running.iter().any(|r| r.in_dir(&p.install_dir)) {
        intro += " Tidepool is running: setup closes it first (it saves your mix), and can start it again.";
    }
    if let Some(o) = running.iter().find(|r| r.is_engine() && !r.in_dir(&p.install_dir)) {
        intro += &format!(" Another copy of Tidepool is running ({}); close it before starting this one.", o.path.display());
    }
    if p.test_root.is_some() {
        intro += " (A test install: the registry goes to a file, and Windows' sound settings are left alone.)";
    }
    ui.set_heading(heading.into());
    ui.set_intro(intro.into());
    ui.set_desktop(old.as_ref().is_some_and(|o| o.shortcuts.contains(&p.desktop_shortcut())));
    ui.set_autostart(p.reg.get(reg::RUN_KEY, reg::RUN_VALUE).is_some_and(|c| p.is_ours(&c)));
    ui.set_cables_offered(!usbip::installed() && p.test_root.is_none());
    ui.set_cables_status(
        if p.test_root.is_some() {
            "A test install never installs usbip-win2.".to_string()
        } else {
            format!("Virtual cables: usbip-win2 {} is installed.", usbip::installed_version().unwrap_or_default()).replace("  ", " ")
        }
        .into(),
    );
}

fn setup_uninstall_page(ui: &SetupWindow, p: &Places) {
    let _com = com();
    let plan = uninstall::plan(p);
    let version = plan.record.as_ref().map(|r| r.version.clone()).unwrap_or_default();
    ui.set_uninstall(true);
    ui.set_heading(format!("Remove Tidepool {version}").trim().to_string().into());
    let mut intro = format!(
        "This removes Tidepool's programs from {}, its shortcuts and Start with Windows. Your recordings are kept.",
        p.install_dir.display()
    );
    if plan.running {
        intro += " Tidepool is running: it's closed first (it saves your mix and removes its cables).";
    }
    ui.set_intro(intro.into());
    let mut lines: Vec<SharedString> = plan.fixes.iter().map(|f| audio::describe(f).into()).collect();
    if !plan.apps.is_empty() {
        lines.push(format!("{} app(s) sent to a cable go back to the default device.", plan.apps.len()).into());
    }
    ui.set_sound_lines(ModelRc::new(VecModel::from(lines)));
    ui.set_settings_detail(
        if plan.has_settings {
            format!("Your mixes, profiles, presets and logs in {}. Kept unless you switch this on, so a new install finds them again.", p.data_dir.display())
        } else {
            "None were found.".to_string()
        }
        .into(),
    );
    ui.set_usbip_offered(plan.usbip);
}

/// Run the install or removal on a worker thread; its lines come back to
/// the window as they happen, and the places come back when it's done.
fn start_work(ui: &SetupWindow, payload: Arc<Option<Payload>>, with_cables: bool) {
    let Some(mut p) = PLACES.with(|s| s.borrow_mut().take()) else { return };
    ui.set_page(2);
    let weak = ui.as_weak();
    let uninstall = ui.get_uninstall();
    let install_opts = install::Options { desktop_shortcut: ui.get_desktop(), autostart: ui.get_autostart() };
    let remove_opts = uninstall::Options {
        restore_sound: ui.get_restore_sound(),
        delete_settings: ui.get_delete_settings(),
        remove_usbip: ui.get_remove_usbip(),
    };
    std::thread::spawn(move || {
        let _com = com();
        let send = |l: LogLine| {
            let w = weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = w.upgrade() {
                    let m = ui.get_log();
                    if let Some(v) = m.as_any().downcast_ref::<VecModel<LogLine>>() {
                        v.push(l);
                    }
                }
            });
        };
        let mut lines = |s: String| send(line(s, 1));
        let (mut done_text, mut failed, mut start_offered, mut removes_itself) = (String::new(), false, false, false);
        if uninstall {
            let plan = uninstall::plan(&p);
            match uninstall::uninstall(&mut p, &plan, &remove_opts, &mut lines) {
                Ok(out) => {
                    for n in &out.notes {
                        send(line(n.clone(), 2));
                    }
                    removes_itself = out.removes_itself;
                    done_text = "Tidepool has been removed.".into();
                }
                Err(e) => {
                    send(line(e, 3));
                    failed = true;
                    done_text = "Tidepool wasn't removed completely: the step above failed, and the steps after it didn't run.".into();
                }
            }
        } else if let Some(pl) = payload.as_ref() {
            match install::install(&mut p, pl, &install_opts, &mut lines) {
                Ok(out) => {
                    for n in &out.notes {
                        send(line(n.clone(), 2));
                    }
                    done_text = match with_cables.then(|| cables(&p, &send)) {
                        Some(Ok(())) => "Tidepool is installed. Restart Windows before using virtual cables.".into(),
                        Some(Err(_)) => "Tidepool is installed, without virtual cables for now (run setup again to add them).".into(),
                        None => "Tidepool is installed.".into(),
                    };
                    start_offered = p.test_root.is_none() && install::can_start(&p);
                    if out.engine_was_running && start_offered {
                        done_text += " It was running before; it can start again now.";
                    }
                }
                Err(e) => {
                    send(line(e, 3));
                    failed = true;
                    done_text = "Tidepool wasn't installed. What was there before is unchanged.".into();
                }
            }
        }
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_failed(failed);
                ui.set_done_text(done_text.into());
                ui.set_start_offered(start_offered);
                ui.set_page(3);
            }
            REMOVES_ITSELF.with(|r| r.set(removes_itself));
            PLACES.with(|s| *s.borrow_mut() = Some(p));
        });
    });
}

/// usbip-win2: download, check, install. A failure is reported and leaves
/// Tidepool installed.
fn cables(p: &Places, send: &dyn Fn(LogLine)) -> Result<(), String> {
    if p.test_root.is_some() {
        send(line("A test install never installs usbip-win2", 2));
        return Err("a test install".into());
    }
    send(line(format!("Downloading usbip-win2 {} from GitHub…", usbip::VERSION), 0));
    let r = (|| {
        let file = usbip::download(&p.downloads)?;
        usbip::check(&file)?;
        send(line(format!("Checked: the reviewed file (SHA-256), signed by {}", usbip::SIGNER), 1));
        send(line("Opening usbip-win2's installer (Windows asks for permission)…", 0));
        usbip::install(&file)
    })();
    let _ = std::fs::remove_dir_all(&p.downloads);
    match &r {
        Ok(()) => send(line("usbip-win2 is installed", 1)),
        Err(e) => send(line(format!("usbip-win2 wasn't installed: {e}"), 2)),
    }
    r
}

/// `--dev-page N` (screenshots of a test install): open on page N with
/// sample contents; nothing it shows has happened.
fn dev_page(args: &[String]) -> Option<i32> {
    let n = arg_value(args, "--dev-page")?.parse().ok()?;
    args.iter().any(|a| a == "--test-root").then_some(n)
}

fn show_sample(ui: &SetupWindow, log: &VecModel<LogLine>, page: i32) {
    ui.set_page(page);
    if ui.get_uninstall() {
        ui.set_sound_lines(ModelRc::new(VecModel::from(vec![SharedString::from(
            "Your default playback device is Speakers (Tidepool Game) (a Tidepool cable); it goes back to Headphones.",
        )])));
        ui.set_usbip_offered(true);
    } else {
        ui.set_cables_offered(true);
        ui.set_cables(true);
    }
    if page >= 2 {
        for (t, k) in [
            ("Closing Tidepool…", 1),
            ("Copying Tidepool 0.1.0 to the install folder", 1),
            ("Added Tidepool to the Start menu", 1),
            ("Downloading usbip-win2 0.9.8.1 from GitHub…", 0),
            ("Checked: the reviewed file (SHA-256), signed by Cloudyne Systems (Scheibling Consulting AB)", 1),
            ("usbip-win2 wasn't installed: Windows' administrator prompt was declined", 2),
        ] {
            log.push(line(t, k));
        }
    }
    if page == 3 {
        ui.set_done_text("Tidepool is installed, without virtual cables for now (run setup again to add them).".into());
        ui.set_start_offered(true);
    }
}
