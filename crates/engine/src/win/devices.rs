//! Audio endpoint enumeration.

use windows::core::HSTRING;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, EDataFlow, IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, STGM_READ};

use tidepool_proto::ipc::{DeviceInfo, Flow};

use super::{take_pwstr, Result};

pub type Enumerator = IMMDeviceEnumerator;

pub fn enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

pub fn data_flow(flow: Flow) -> EDataFlow {
    match flow {
        Flow::Render => eRender,
        Flow::Capture => eCapture,
    }
}

pub fn device_id(dev: &IMMDevice) -> Result<String> {
    unsafe { Ok(take_pwstr(dev.GetId()?)) }
}

pub fn friendly_name(dev: &IMMDevice) -> String {
    unsafe {
        dev.OpenPropertyStore(STGM_READ)
            .and_then(|store| store.GetValue(&PKEY_Device_FriendlyName))
            .map(|v| v.to_string())
            .unwrap_or_else(|_| "Unknown device".into())
    }
}

/// (channels, sample rate) of the device's shared-mode mix format.
pub fn mix_format(dev: &IMMDevice) -> Result<(u16, u32)> {
    unsafe {
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let fmt = client.GetMixFormat()?;
        let r = ((*fmt).nChannels, (*fmt).nSamplesPerSec);
        CoTaskMemFree(Some(fmt as _));
        Ok(r)
    }
}

/// Resolve a device: a specific endpoint ID, or the current default.
pub fn find(en: &IMMDeviceEnumerator, flow: Flow, id: Option<&str>) -> Result<IMMDevice> {
    unsafe {
        match id {
            Some(id) => en.GetDevice(&HSTRING::from(id)),
            None => en.GetDefaultAudioEndpoint(data_flow(flow), eConsole),
        }
    }
}

pub fn default_id(en: &IMMDeviceEnumerator, flow: Flow) -> Option<String> {
    unsafe { en.GetDefaultAudioEndpoint(data_flow(flow), eConsole).ok().and_then(|d| device_id(&d).ok()) }
}

/// Every active playback and recording endpoint.
pub fn list(en: &IMMDeviceEnumerator) -> Result<Vec<DeviceInfo>> {
    let mut out = Vec::new();
    for flow in [Flow::Render, Flow::Capture] {
        let default = default_id(en, flow);
        let coll = unsafe { en.EnumAudioEndpoints(data_flow(flow), DEVICE_STATE_ACTIVE)? };
        let count = unsafe { coll.GetCount()? };
        for i in 0..count {
            let dev = unsafe { coll.Item(i)? };
            let id = device_id(&dev)?;
            let (channels, sample_rate) = mix_format(&dev).unwrap_or((0, 0));
            out.push(DeviceInfo {
                is_default: default.as_deref() == Some(id.as_str()),
                name: friendly_name(&dev),
                id,
                flow,
                channels,
                sample_rate,
                cable: None,
                usb: usb_serial(&dev).map(|(vid, pid, serial)| tidepool_proto::ipc::UsbId { vid, pid, serial }),
            });
        }
    }
    Ok(out)
}

/// Default endpoint for a flow and a specific role.
pub fn default_id_for(en: &IMMDeviceEnumerator, flow: Flow, role: windows::Win32::Media::Audio::ERole) -> Option<String> {
    unsafe { en.GetDefaultAudioEndpoint(data_flow(flow), role).ok().and_then(|d| device_id(&d).ok()) }
}

/// The USB serial number of the device behind an audio endpoint, if it is a
/// USB device that has one. Stable across renames, unlike the name: Windows
/// keeps a device's first name, so matching virtual cables by name breaks
/// once a cable is renamed.
///
/// The endpoint's `{b3f8fa53-0004-438e-9003-51a46e139bfc},2` property is the
/// audio function's device instance (e.g. `{1}.USB\VID_1209&PID_0001&MI_00\…`);
/// its parent is the USB device, whose instance ID ends in the serial
/// (`USB\VID_1209&PID_0001\TP000010`).
pub fn usb_serial(dev: &IMMDevice) -> Option<(u16, u16, String)> {
    use windows::core::{GUID, HSTRING};
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Get_Device_IDW, CM_Get_Parent, CM_Locate_DevNodeW, CM_LOCATE_DEVNODE_NORMAL, CR_SUCCESS,
    };
    use windows::Win32::Foundation::PROPERTYKEY;
    const PKEY_ENDPOINT_FUNCTION: PROPERTYKEY =
        PROPERTYKEY { fmtid: GUID::from_u128(0xb3f8fa53_0004_438e_9003_51a46e139bfc), pid: 2 };
    unsafe {
        let store = dev.OpenPropertyStore(STGM_READ).ok()?;
        let value = store.GetValue(&PKEY_ENDPOINT_FUNCTION).ok()?.to_string();
        // Strip the "{n}." prefix.
        let function = value.split_once('.').map(|(_, rest)| rest).unwrap_or(&value).to_string();
        if !function.to_ascii_uppercase().starts_with("USB\\") {
            return None;
        }
        let mut node = 0u32;
        if CM_Locate_DevNodeW(&mut node, &HSTRING::from(function.as_str()), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS {
            return None;
        }
        let mut parent = 0u32;
        if CM_Get_Parent(&mut parent, node, 0) != CR_SUCCESS {
            return None;
        }
        let mut buf = [0u16; 256];
        if CM_Get_Device_IDW(parent, &mut buf, 0) != CR_SUCCESS {
            return None;
        }
        let id = String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())]);
        // USB\VID_1209&PID_0001\TP000010
        let mut parts = id.split('\\');
        let (_, ids, serial) = (parts.next()?, parts.next()?, parts.next()?);
        let hex = |key: &str| ids.split('&').find_map(|p| p.strip_prefix(key)).and_then(|h| u16::from_str_radix(h, 16).ok());
        Some((hex("VID_")?, hex("PID_")?, serial.to_string()))
    }
}
