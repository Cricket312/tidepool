//! Device change notifications (plugged/unplugged, default device changed).
//!
//! Windows calls these on its own threads; the callbacks only forward a small
//! event to the control side and return immediately.

use windows::core::{implement, PCWSTR};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, EDataFlow, ERole, IMMDeviceEnumerator, IMMNotificationClient,
    IMMNotificationClient_Impl, DEVICE_STATE,
};

use tidepool_proto::ipc::Flow;

use super::Result;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceChange {
    DefaultChanged(Flow),
    Added,
    Removed,
    StateChanged,
}

type Callback = Box<dyn Fn(DeviceChange) + Send + Sync>;

#[implement(IMMNotificationClient)]
struct Notifier {
    cb: Callback,
}

impl IMMNotificationClient_Impl for Notifier_Impl {
    fn OnDeviceStateChanged(&self, _id: &PCWSTR, _state: DEVICE_STATE) -> windows::core::Result<()> {
        (self.cb)(DeviceChange::StateChanged);
        Ok(())
    }

    fn OnDeviceAdded(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        (self.cb)(DeviceChange::Added);
        Ok(())
    }

    fn OnDeviceRemoved(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        (self.cb)(DeviceChange::Removed);
        Ok(())
    }

    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _id: &PCWSTR) -> windows::core::Result<()> {
        // We follow the "console" default; ignore the other roles' duplicates.
        if role == eConsole {
            if flow == eRender {
                (self.cb)(DeviceChange::DefaultChanged(Flow::Render));
            } else if flow == eCapture {
                (self.cb)(DeviceChange::DefaultChanged(Flow::Capture));
            }
        }
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _id: &PCWSTR, _key: &PROPERTYKEY) -> windows::core::Result<()> {
        // Fires constantly (e.g. volume, jack sensing); not useful here.
        Ok(())
    }
}

/// Keeps the notification registration alive; unregisters on drop.
pub struct DeviceWatcher {
    en: IMMDeviceEnumerator,
    client: IMMNotificationClient,
}

impl DeviceWatcher {
    pub fn new(en: IMMDeviceEnumerator, cb: impl Fn(DeviceChange) + Send + Sync + 'static) -> Result<Self> {
        let client: IMMNotificationClient = Notifier { cb: Box::new(cb) }.into();
        unsafe { en.RegisterEndpointNotificationCallback(&client)? };
        Ok(Self { en, client })
    }
}

impl Drop for DeviceWatcher {
    fn drop(&mut self) {
        unsafe {
            let _ = self.en.UnregisterEndpointNotificationCallback(&self.client);
        }
    }
}
