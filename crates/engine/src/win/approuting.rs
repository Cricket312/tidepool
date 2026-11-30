#![allow(non_snake_case)] // vtable method names mirror the Windows interface
//! Choosing which device an app plays to (or records from), the same
//! setting as Windows' "App volume and device preferences" page.
//!
//! Windows has no public API for this. Settings, EarTrumpet and others use
//! the internal WinRT factory `Windows.Media.Internal.AudioPolicyConfig`
//! (`IAudioPolicyConfigFactory`). Windows keeps the choice per app, across
//! restarts, until it's reset. Tidepool only changes it when the user asks
//! for a specific app, and only with their permission (it's a Windows
//! setting).

use std::ffi::c_void;

use windows::core::{HRESULT, HSTRING};
use windows::Win32::Media::Audio::{eCapture, eConsole, eMultimedia, eRender, EDataFlow, ERole};
use windows::Win32::System::WinRT::RoGetActivationFactory;
use windows_core::{interface, IUnknown, IUnknown_Vtbl};

use tidepool_proto::ipc::Flow;

use super::Result;

/// Only the positions of the last three methods matter; the earlier ones
/// are declared so the vtable slots line up and are never called.
/// IID for Windows 10 21H2 and later (all of Windows 11).
#[interface("ab3d4648-e242-459f-b02f-541c70306324")]
unsafe trait IAudioPolicyConfigFactory: IUnknown {
    // IInspectable's three methods (same vtable layout as declaring it
    // as the parent, which windows-core's macro doesn't support).
    fn GetIids(&self) -> HRESULT;
    fn GetRuntimeClassName(&self) -> HRESULT;
    fn GetTrustLevel(&self) -> HRESULT;
    fn add_CtxVolumeChange(&self) -> HRESULT;
    fn remove_CtxVolumeChanged(&self) -> HRESULT;
    fn add_RingerVibrateStateChanged(&self) -> HRESULT;
    fn remove_RingerVibrateStateChange(&self) -> HRESULT;
    fn SetVolumeGroupGainForId(&self) -> HRESULT;
    fn GetVolumeGroupGainForId(&self) -> HRESULT;
    fn GetActiveVolumeGroupForEndpointId(&self) -> HRESULT;
    fn GetVolumeGroupsForEndpoint(&self) -> HRESULT;
    fn GetCurrentVolumeContext(&self) -> HRESULT;
    fn SetVolumeGroupMuteForId(&self) -> HRESULT;
    fn GetVolumeGroupMuteForId(&self) -> HRESULT;
    fn SetRingerVibrateState(&self) -> HRESULT;
    fn GetRingerVibrateState(&self) -> HRESULT;
    fn SetPreferredChatApplication(&self) -> HRESULT;
    fn ResetPreferredChatApplication(&self) -> HRESULT;
    fn GetPreferredChatApplication(&self) -> HRESULT;
    fn GetCurrentChatApplications(&self) -> HRESULT;
    fn add_ChatContextChanged(&self) -> HRESULT;
    fn remove_ChatContextChanged(&self) -> HRESULT;
    fn SetPersistedDefaultAudioEndpoint(&self, process_id: u32, flow: EDataFlow, role: ERole, device_id: *mut c_void) -> HRESULT;
    fn GetPersistedDefaultAudioEndpoint(&self, process_id: u32, flow: EDataFlow, role: ERole, device_id: *mut *mut c_void) -> HRESULT;
    fn ClearAllPersistedApplicationDefaultEndpoints(&self) -> HRESULT;
}

const RENDER_INTERFACE: &str = "{e6327cad-dcec-4949-ae8a-991e976a79d2}";
const CAPTURE_INTERFACE: &str = "{2eef81be-33fa-4800-9670-1cd474972c3f}";

fn factory() -> Result<IAudioPolicyConfigFactory> {
    unsafe { RoGetActivationFactory(&HSTRING::from("Windows.Media.Internal.AudioPolicyConfig")) }
}

/// Endpoint ID ("{0.0.0.00000000}.{guid}") -> the device interface path this
/// interface expects.
fn interface_path(endpoint_id: &str, flow: Flow) -> String {
    let class = match flow {
        Flow::Render => RENDER_INTERFACE,
        Flow::Capture => CAPTURE_INTERFACE,
    };
    format!(r"\\?\SWD#MMDEVAPI#{endpoint_id}#{class}")
}

fn data_flow(flow: Flow) -> EDataFlow {
    match flow {
        Flow::Render => eRender,
        Flow::Capture => eCapture,
    }
}

/// Make the app running as `pid` play to (or record from) `endpoint_id`, or
/// follow the Windows default again with `None`. Applies to the app's
/// normal and multimedia roles, like the Settings page.
pub fn set_app_device(pid: u32, flow: Flow, endpoint_id: Option<&str>) -> Result<()> {
    let f = factory()?;
    let path = endpoint_id.map(|id| HSTRING::from(interface_path(id, flow)));
    for role in [eConsole, eMultimedia] {
        let raw: *mut c_void = match &path {
            Some(h) => unsafe { std::mem::transmute_copy::<HSTRING, *mut c_void>(h) },
            None => std::ptr::null_mut(),
        };
        unsafe { f.SetPersistedDefaultAudioEndpoint(pid, data_flow(flow), role, raw).ok()? };
    }
    Ok(())
}

/// The device Windows has on record for this app, if it isn't following the
/// default (endpoint ID form).
pub fn app_device(pid: u32, flow: Flow) -> Option<String> {
    let f = factory().ok()?;
    let mut raw: *mut c_void = std::ptr::null_mut();
    unsafe { f.GetPersistedDefaultAudioEndpoint(pid, data_flow(flow), eConsole, &mut raw).ok().ok()? };
    if raw.is_null() {
        return None;
    }
    // Take ownership so the string is freed.
    let h: HSTRING = unsafe { std::mem::transmute::<*mut c_void, HSTRING>(raw) };
    let s = h.to_string();
    // \\?\SWD#MMDEVAPI#{0.0.0.00000000}.{guid}#{class} -> {0.0.0.00000000}.{guid}
    s.split('#').nth(2).map(str::to_string).filter(|id| !id.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::GUID;
    use windows_core::Interface;

    #[test]
    fn interface_paths() {
        assert_eq!(
            interface_path("{0.0.0.00000000}.{ad74297f-cd8d-469b-9e7f-78cfec3f6247}", Flow::Render),
            r"\\?\SWD#MMDEVAPI#{0.0.0.00000000}.{ad74297f-cd8d-469b-9e7f-78cfec3f6247}#{e6327cad-dcec-4949-ae8a-991e976a79d2}"
        );
        let _ = GUID::zeroed();
        let _ = IAudioPolicyConfigFactory::IID;
    }
}
