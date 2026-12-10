//! Checking files: SHA-256 (Windows' own CNG) and Authenticode signatures
//! (WinVerifyTrust, then the signer's name from its certificate).

use std::path::Path;

/// SHA-256 as lowercase hex.
pub fn sha256_hex(data: &[u8]) -> String {
    use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
    let mut out = [0u8; 32];
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) };
    assert!(status.is_ok(), "BCryptHash failed: {status:?}");
    out.iter().map(|b| format!("{b:02x}")).collect()
}

/// The file's valid Authenticode signer (the name on the signing
/// certificate), or why it has none.
pub fn signer(path: &Path) -> Result<String, String> {
    use windows::core::{GUID, PCWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Security::Cryptography::{CertGetNameStringW, CERT_NAME_SIMPLE_DISPLAY_TYPE};
    use windows::Win32::Security::WinTrust::{
        WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2,
        WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO, WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE,
        WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    };

    let wide: Vec<u16> = path.as_os_str().encode_wide_z();
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        // The file's SHA-256 is pinned too; revocation lists would need
        // more network access for little more.
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        ..Default::default()
    };
    let mut action: GUID = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    unsafe {
        let status = WinVerifyTrust(HWND(-1isize as _), &mut action, &mut data as *mut _ as *mut _);
        let name = if status == 0 {
            let prov = WTHelperProvDataFromStateData(data.hWVTStateData);
            let sgnr = if prov.is_null() { std::ptr::null_mut() } else { WTHelperGetProvSignerFromChain(prov, 0, false, 0) };
            if sgnr.is_null() || (*sgnr).csCertChain == 0 || (*sgnr).pasCertChain.is_null() {
                Err("its signature has no certificate".to_string())
            } else {
                let cert = (*(*sgnr).pasCertChain).pCert;
                let mut buf = [0u16; 256];
                let n = CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, Some(&mut buf)) as usize;
                Ok(String::from_utf16_lossy(&buf[..n.saturating_sub(1)]))
            }
        } else {
            Err(match status as u32 {
                0x800B0100 => "it isn't signed".to_string(),
                0x80096010 => "its signature doesn't match its contents (it was changed after signing)".to_string(),
                0x800B0109 => "it's signed by a certificate Windows doesn't trust".to_string(),
                c => format!("Windows doesn't trust its signature (error {c:#x})"),
            })
        };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        let _ = WinVerifyTrust(HWND(-1isize as _), &mut action, &mut data as *mut _ as *mut _);
        name
    }
}

trait WideZ {
    fn encode_wide_z(&self) -> Vec<u16>;
}

impl WideZ for std::ffi::OsStr {
    fn encode_wide_z(&self) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        self.encode_wide().chain(std::iter::once(0)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_of_known_input() {
        assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn an_unsigned_file_has_no_signer() {
        let dir = std::env::temp_dir().join(format!("tp-setup-verify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("unsigned.exe");
        std::fs::write(&f, b"MZ not really a program").unwrap();
        assert!(signer(&f).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The usbip-win2 installer checked when it was installed on the dev PC
    /// (kept, not committed, in `.downloads`); skipped where it's absent.
    #[test]
    fn the_usbip_installer_is_signed_by_its_publisher() {
        let f = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.downloads/usbip-win2/USBip-0.9.8.1-x64.exe");
        let Ok(bytes) = std::fs::read(&f) else { return };
        assert_eq!(sha256_hex(&bytes), crate::usbip::SHA256);
        assert_eq!(signer(&f).unwrap(), crate::usbip::SIGNER);
    }
}
