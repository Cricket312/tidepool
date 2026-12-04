//! Windows' standard Open and Save dialogs, for preset files.
//!
//! Each dialog runs on a thread of its own (with COM initialised for it),
//! owned by the Tidepool window, and its answer comes back to the UI thread
//! through `slint::invoke_from_event_loop`. The UI thread never blocks in a
//! dialog's message loop, so nothing re-enters the app state meanwhile.

use std::path::PathBuf;

/// The window that owns dialogs (the active Tidepool window), as a raw
/// handle that can cross threads; 0 if none.
pub fn owner() -> isize {
    #[cfg(windows)]
    unsafe {
        windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow().0 as isize
    }
    #[cfg(not(windows))]
    0
}

/// Ask for a file to open, then call `done` on the UI thread with it (or
/// nothing if cancelled).
pub fn open(title: &'static str, done: impl FnOnce(Option<PathBuf>) + Send + 'static) {
    let owner = owner();
    std::thread::spawn(move || {
        let path = imp::dialog(owner, title, None);
        let _ = slint::invoke_from_event_loop(move || done(path));
    });
}

/// Ask where to save, suggesting `name`, then call `done` on the UI thread.
pub fn save(title: &'static str, name: impl Into<String>, done: impl FnOnce(Option<PathBuf>) + Send + 'static) {
    let owner = owner();
    let name: String = name.into();
    std::thread::spawn(move || {
        let path = imp::dialog(owner, title, Some(&name));
        let _ = slint::invoke_from_event_loop(move || done(path));
    });
}


/// Ask for a folder, then call `done` on the UI thread.
pub fn pick_folder(title: &'static str, done: impl FnOnce(Option<PathBuf>) + Send + 'static) {
    let owner = owner();
    std::thread::spawn(move || {
        let path = imp::folder_dialog(owner, title);
        let _ = slint::invoke_from_event_loop(move || done(path));
    });
}
#[cfg(windows)]
mod imp {
    use std::path::PathBuf;

    use windows::core::{w, Interface, HSTRING};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{FileOpenDialog, FileSaveDialog, IFileDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_PICKFOLDERS, SIGDN_FILESYSPATH};

    /// `save_name`: a Save dialog suggesting that name; None: an Open dialog.
    pub fn dialog(owner: isize, title: &str, save_name: Option<&str>) -> Option<PathBuf> {
        unsafe {
            let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
            let path = show(owner, title, save_name);
            if init {
                CoUninitialize();
            }
            path
        }
    }

    unsafe fn show(owner: isize, title: &str, save_name: Option<&str>) -> Option<PathBuf> {
        let d: IFileDialog = match save_name {
            Some(_) => CoCreateInstance::<_, windows::Win32::UI::Shell::IFileSaveDialog>(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?.cast().ok()?,
            None => CoCreateInstance::<_, windows::Win32::UI::Shell::IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?.cast().ok()?,
        };
        let filters = [
            COMDLG_FILTERSPEC { pszName: w!("Tidepool presets (*.json)"), pszSpec: w!("*.json") },
            COMDLG_FILTERSPEC { pszName: w!("All files (*.*)"), pszSpec: w!("*.*") },
        ];
        d.SetFileTypes(&filters).ok()?;
        d.SetTitle(&HSTRING::from(title)).ok()?;
        let opts = d.GetOptions().ok()?;
        let extra = if save_name.is_some() { FOS_OVERWRITEPROMPT } else { FOS_FILEMUSTEXIST };
        d.SetOptions(opts | FOS_FORCEFILESYSTEM | extra).ok()?;
        if let Some(name) = save_name {
            d.SetFileName(&HSTRING::from(name)).ok()?;
            d.SetDefaultExtension(w!("json")).ok()?;
        }
        // Cancel comes back as an error.
        d.Show(Some(HWND(owner as *mut _))).ok()?;
        let item = d.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }

    /// A folder picker.
    pub fn folder_dialog(owner: isize, title: &str) -> Option<PathBuf> {
        unsafe {
            let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
            let path = show_folder(owner, title);
            if init {
                CoUninitialize();
            }
            path
        }
    }

    unsafe fn show_folder(owner: isize, title: &str) -> Option<PathBuf> {
        let d: IFileDialog = CoCreateInstance::<_, windows::Win32::UI::Shell::IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?.cast().ok()?;
        d.SetTitle(&HSTRING::from(title)).ok()?;
        let opts = d.GetOptions().ok()?;
        d.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        d.Show(Some(HWND(owner as *mut _))).ok()?;
        let item = d.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn folder_dialog(_owner: isize, _title: &str) -> Option<std::path::PathBuf> {
        None
    }

    pub fn dialog(_owner: isize, _title: &str, _save_name: Option<&str>) -> Option<std::path::PathBuf> {
        None
    }
}
