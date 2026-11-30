//! Loopback capture: hear what Windows plays.
//!
//! - **Endpoint loopback** taps a playback endpoint inside Windows' audio
//!   engine, after it mixes the apps playing there and before the audio goes
//!   to the device's driver. For a USB/IP virtual cable this skips the whole
//!   USB path on the playback side (see DRIVER.md, "Hybrid transport").
//! - **Process loopback** (Windows 10 2004+) hears only what one process tree
//!   plays, whichever endpoint it plays to. This is the native route to
//!   per-app capture.

use std::mem::ManuallyDrop;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::time::Duration;

use windows::core::{implement, Interface, IUnknown, HRESULT};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Media::Audio::{
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioClient, IMMDevice, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CoTaskMemFree, IAgileObject, IAgileObject_Impl, BLOB, CLSCTX_ALL};
use windows::Win32::System::Variant::VT_BLOB;

use super::stream::{finish, float_stereo_format, is_float32, Stream};
use super::Result;

/// Capture what Windows plays to the render endpoint `dev`.
///
/// Note: Windows only delivers loopback packets while something is playing
/// to the endpoint. Callers that need a continuous clock keep a silent
/// stream open on the same endpoint (see `engine::cable_tap_thread`).
pub fn open_endpoint(dev: &IMMDevice, sample_rate: u32) -> Result<Stream> {
    unsafe {
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let mix = client.GetMixFormat()?;
        let mix_val: WAVEFORMATEX = std::ptr::read_unaligned(mix);
        let r = if is_float32(mix) && mix_val.nSamplesPerSec == sample_rate {
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    0,
                    0,
                    mix,
                    None,
                )
                .and_then(|_| finish(client, mix_val.nChannels as usize, sample_rate, None, false))
        } else {
            let fmt = float_stereo_format(sample_rate);
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK
                        | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    0,
                    0,
                    &fmt.Format,
                    None,
                )
                .and_then(|_| finish(client, 2, sample_rate, None, true))
        };
        CoTaskMemFree(Some(mix as _));
        r
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct ActivateDone(SyncSender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for ActivateDone_Impl {
    fn ActivateCompleted(&self, _op: windows::core::Ref<IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        let _ = self.0.try_send(());
        Ok(())
    }
}

/// Which audio a process-loopback stream hears.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessScope {
    /// Only this process and its children.
    Include,
    /// Everything except this process and its children.
    Exclude,
}

/// Capture what process `pid` (and its children) plays, or everything except
/// it. Delivered as float32 stereo at `sample_rate`; Windows converts.
pub fn open_process(pid: u32, scope: ProcessScope, sample_rate: u32) -> Result<Stream> {
    let params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: match scope {
                    ProcessScope::Include => PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                    ProcessScope::Exclude => PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
                },
            },
        },
    };
    unsafe {
        // ManuallyDrop: the windows crate's Drop for PROPVARIANT calls
        // PropVariantClear, which would CoTaskMemFree the blob pointer, i.e.
        // `params` on our stack (heap corruption, found the hard way).
        let mut pv = ManuallyDrop::new(PROPVARIANT::default());
        {
            let inner = &mut *pv.Anonymous.Anonymous;
            inner.vt = VT_BLOB;
            inner.Anonymous.blob = BLOB {
                cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                pBlobData: &params as *const _ as *mut u8,
            };
        }
        let (tx, rx) = sync_channel(1);
        let handler: IActivateAudioInterfaceCompletionHandler = ActivateDone(tx).into();
        let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&*pv), &handler)?;
        // `params` and `pv` must outlive the activation.
        rx.recv_timeout(Duration::from_secs(5)).map_err(|_| windows::core::Error::from(E_FAIL))?;
        let mut hr = HRESULT(0);
        let mut unk: Option<IUnknown> = None;
        op.GetActivateResult(&mut hr, &mut unk)?;
        hr.ok()?;
        let client: IAudioClient = unk.ok_or_else(|| windows::core::Error::from(E_FAIL))?.cast()?;
        let fmt = float_stereo_format(sample_rate);
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
            0,
            0,
            &fmt.Format,
            None,
        )?;
        let _ = &params; // keep alive until here
        // GetDevicePeriod isn't implemented for process loopback; `finish`
        // falls back to Windows' standard 10 ms engine period.
        finish(client, 2, sample_rate, None, true)
    }
}

impl IAgileObject_Impl for ActivateDone_Impl {}
