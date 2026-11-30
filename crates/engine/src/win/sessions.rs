//! Per-application audio sessions (the Windows volume mixer's data).
//!
//! Phase 1 exposes listing plus Windows-side volume and mute per app. Routing
//! and processing an app's audio (Phase 2) builds on process loopback capture.

use windows::core::{Interface, GUID, PWSTR};
use windows::Win32::Foundation::{CloseHandle, S_OK};
use windows::Win32::Media::Audio::{
    eRender, AudioSessionStateActive, AudioSessionStateExpired, IAudioSessionControl2, IAudioSessionManager2,
    IMMDeviceEnumerator, ISimpleAudioVolume, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};

use tidepool_proto::ipc::SessionInfo;

use super::devices::{device_id, friendly_name};
use super::{take_pwstr, Result};

pub fn exe_path(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        r.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// Visit every live session on every active playback device.
fn for_each_session(
    en: &IMMDeviceEnumerator,
    mut f: impl FnMut(&str, &str, &IAudioSessionControl2) -> Result<bool>,
) -> Result<()> {
    unsafe {
        let coll = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..coll.GetCount()? {
            let dev = coll.Item(i)?;
            let dev_id = device_id(&dev)?;
            let dev_name = friendly_name(&dev);
            let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let sessions = mgr.GetSessionEnumerator()?;
            for j in 0..sessions.GetCount()? {
                let ctl = sessions.GetSession(j)?;
                if ctl.GetState()? == AudioSessionStateExpired {
                    continue;
                }
                let ctl2: IAudioSessionControl2 = ctl.cast()?;
                if !f(&dev_id, &dev_name, &ctl2)? {
                    return Ok(());
                }
            }
        }
    }
    Ok(())
}

pub fn list(en: &IMMDeviceEnumerator) -> Result<Vec<SessionInfo>> {
    let mut out = Vec::new();
    for_each_session(en, |dev_id, dev_name, ctl| unsafe {
        let pid = ctl.GetProcessId().unwrap_or(0);
        let is_system = ctl.IsSystemSoundsSession() == S_OK;
        let id = take_pwstr(ctl.GetSessionInstanceIdentifier()?);
        let display = take_pwstr(ctl.GetDisplayName().unwrap_or(PWSTR::null()));
        let active = ctl.GetState()? == AudioSessionStateActive;
        let vol: ISimpleAudioVolume = ctl.cast()?;
        let path = exe_path(pid);
        let process_name = if is_system {
            "System Sounds".to_string()
        } else {
            path.as_deref()
                .and_then(|p| std::path::Path::new(p).file_stem())
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("pid {pid}"))
        };
        out.push(SessionInfo {
            id,
            pid,
            process_name,
            exe_path: path,
            // Resource-string names ("@%SystemRoot%\...") aren't readable; drop them.
            display_name: if display.starts_with('@') { String::new() } else { display },
            device_id: dev_id.to_string(),
            device_name: dev_name.to_string(),
            active,
            volume: vol.GetMasterVolume()?,
            mute: vol.GetMute()?.as_bool(),
            is_system_sounds: is_system,
        });
        Ok(true)
    })?;
    Ok(out)
}

fn with_session(en: &IMMDeviceEnumerator, id: &str, f: impl Fn(&ISimpleAudioVolume) -> Result<()>) -> Result<bool> {
    let mut found = false;
    for_each_session(en, |_, _, ctl| unsafe {
        if take_pwstr(ctl.GetSessionInstanceIdentifier()?) == id {
            f(&ctl.cast()?)?;
            found = true;
            return Ok(false);
        }
        Ok(true)
    })?;
    Ok(found)
}

pub fn set_volume(en: &IMMDeviceEnumerator, id: &str, volume: f32) -> Result<bool> {
    with_session(en, id, |v| unsafe { v.SetMasterVolume(volume.clamp(0.0, 1.0), &GUID::zeroed()) })
}

pub fn set_mute(en: &IMMDeviceEnumerator, id: &str, on: bool) -> Result<bool> {
    with_session(en, id, |v| unsafe { v.SetMute(on, &GUID::zeroed()) })
}
