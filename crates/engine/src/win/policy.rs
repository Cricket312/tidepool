#![allow(non_snake_case)] // vtable method names mirror the Windows interface
//! Setting the Windows default playback/recording device.
//!
//! Windows has no public API for this. Like EarTrumpet, SoundSwitch and the
//! Sound control panel itself, this uses the undocumented `IPolicyConfig`
//! interface of `CPolicyConfigClient`.
//!
//! Tidepool only changes defaults when the user asks it to, or to undo
//! Windows' automatic switch to a Tidepool virtual cable when one is
//! attached (restoring the user's previous choice).

use windows::core::{GUID, HRESULT, PCWSTR};
use windows::Win32::Media::Audio::{eCommunications, eConsole, eMultimedia, ERole};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows_core::{interface, IUnknown, IUnknown_Vtbl};

use super::Result;

/// Only the vtable position of `SetDefaultEndpoint` matters; the methods
/// before it are declared so the slots line up and are never called.
#[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    fn GetMixFormat(&self) -> HRESULT;
    fn GetDeviceFormat(&self) -> HRESULT;
    fn ResetDeviceFormat(&self) -> HRESULT;
    fn SetDeviceFormat(&self) -> HRESULT;
    fn GetProcessingPeriod(&self) -> HRESULT;
    fn SetProcessingPeriod(&self) -> HRESULT;
    fn GetShareMode(&self) -> HRESULT;
    fn SetShareMode(&self) -> HRESULT;
    fn GetPropertyValue(&self) -> HRESULT;
    fn SetPropertyValue(&self) -> HRESULT;
    fn SetDefaultEndpoint(&self, device_id: PCWSTR, role: ERole) -> HRESULT;
    fn SetEndpointVisibility(&self) -> HRESULT;
}

const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

/// Make `device_id` the default for all three roles (console, multimedia,
/// communications). The flow (playback vs recording) follows from the device.
pub fn set_default_device(device_id: &str) -> Result<()> {
    let wide: Vec<u16> = device_id.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let pc: IPolicyConfig = CoCreateInstance(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)?;
        for role in [eConsole, eMultimedia, eCommunications] {
            pc.SetDefaultEndpoint(PCWSTR(wide.as_ptr()), role).ok()?;
        }
    }
    Ok(())
}

/// Which default a setting applies to. Windows keeps two per direction:
/// the normal default (console + multimedia roles) and the default
/// communications device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefaultRole {
    Normal,
    Communications,
}

impl DefaultRole {
    pub fn erole(self) -> ERole {
        match self {
            DefaultRole::Normal => eConsole,
            DefaultRole::Communications => eCommunications,
        }
    }
}

/// Make `device_id` the default for one role only.
pub fn set_default_for(device_id: &str, role: DefaultRole) -> Result<()> {
    let wide: Vec<u16> = device_id.encode_utf16().chain(std::iter::once(0)).collect();
    let roles: &[ERole] = match role {
        DefaultRole::Normal => &[eConsole, eMultimedia],
        DefaultRole::Communications => &[eCommunications],
    };
    unsafe {
        let pc: IPolicyConfig = CoCreateInstance(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)?;
        for &r in roles {
            pc.SetDefaultEndpoint(PCWSTR(wide.as_ptr()), r).ok()?;
        }
    }
    Ok(())
}
