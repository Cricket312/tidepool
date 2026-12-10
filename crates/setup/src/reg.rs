//! The per-user registry values the setup writes: the uninstall entry
//! (Settings → Apps) and "Start with Windows" (the Run key). A test install
//! keeps them in a file in its own folder instead, so tests never touch the
//! real registry.

use std::collections::BTreeMap;
use std::path::PathBuf;

pub const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Tidepool";
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// The Run value's name, the same as the engine's tray item uses.
pub const RUN_VALUE: &str = "Tidepool";

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Value {
    Str(String),
    Dword(u32),
}

pub trait Reg {
    fn get(&self, key: &str, name: &str) -> Option<String>;
    fn set(&mut self, key: &str, name: &str, value: Value) -> Result<(), String>;
    /// Missing values are fine.
    fn delete_value(&mut self, key: &str, name: &str) -> Result<(), String>;
    /// The key and its values (it has no subkeys); missing is fine.
    fn delete_key(&mut self, key: &str) -> Result<(), String>;
}

/// HKEY_CURRENT_USER.
pub struct UserReg;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

impl Reg for UserReg {
    fn get(&self, key: &str, name: &str) -> Option<String> {
        use windows::core::PCWSTR;
        use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
        let (k, n) = (wide(key), wide(name));
        let mut buf = vec![0u16; 2048];
        let mut size = (buf.len() * 2) as u32;
        let r = unsafe {
            RegGetValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size))
        };
        r.ok().ok()?;
        let len = (size as usize / 2).saturating_sub(1);
        Some(String::from_utf16_lossy(&buf[..len]))
    }

    fn set(&mut self, key: &str, name: &str, value: Value) -> Result<(), String> {
        use windows::core::PCWSTR;
        use windows::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD, REG_SZ};
        let (k, n) = (wide(key), wide(name));
        let r = unsafe {
            match &value {
                Value::Str(s) => {
                    let w = wide(s);
                    RegSetKeyValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), REG_SZ.0, Some(w.as_ptr() as *const _), (w.len() * 2) as u32)
                }
                Value::Dword(d) => RegSetKeyValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), REG_DWORD.0, Some(d as *const u32 as *const _), 4),
            }
        };
        r.ok().map_err(|e| format!("couldn't write {key}\\{name}: {e}"))
    }

    fn delete_value(&mut self, key: &str, name: &str) -> Result<(), String> {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
        use windows::Win32::System::Registry::{RegDeleteKeyValueW, HKEY_CURRENT_USER};
        let (k, n) = (wide(key), wide(name));
        let r = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr())) };
        if r == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        r.ok().map_err(|e| format!("couldn't remove {key}\\{name}: {e}"))
    }

    fn delete_key(&mut self, key: &str) -> Result<(), String> {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
        use windows::Win32::System::Registry::{RegDeleteKeyW, HKEY_CURRENT_USER};
        let k = wide(key);
        let r = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr())) };
        if r == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        r.ok().map_err(|e| format!("couldn't remove {key}: {e}"))
    }
}

/// A registry kept in a JSON file (test installs).
pub struct FileReg {
    path: PathBuf,
    keys: BTreeMap<String, BTreeMap<String, Value>>,
}

impl FileReg {
    pub fn open(path: PathBuf) -> FileReg {
        let keys = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        FileReg { path, keys }
    }

    fn save(&self) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(&self.keys).map_err(|e| e.to_string())?;
        std::fs::write(&self.path, json).map_err(|e| format!("couldn't write {}: {e}", self.path.display()))
    }

    /// Every value, for tests.
    #[cfg(test)]
    pub fn values(&self, key: &str) -> BTreeMap<String, Value> {
        self.keys.get(&key.to_lowercase()).cloned().unwrap_or_default()
    }
}

impl Reg for FileReg {
    fn get(&self, key: &str, name: &str) -> Option<String> {
        match self.keys.get(&key.to_lowercase())?.get(&name.to_lowercase())? {
            Value::Str(s) => Some(s.clone()),
            Value::Dword(_) => None,
        }
    }

    fn set(&mut self, key: &str, name: &str, value: Value) -> Result<(), String> {
        self.keys.entry(key.to_lowercase()).or_default().insert(name.to_lowercase(), value);
        self.save()
    }

    fn delete_value(&mut self, key: &str, name: &str) -> Result<(), String> {
        if let Some(k) = self.keys.get_mut(&key.to_lowercase()) {
            k.remove(&name.to_lowercase());
        }
        self.save()
    }

    fn delete_key(&mut self, key: &str) -> Result<(), String> {
        self.keys.remove(&key.to_lowercase());
        self.save()
    }
}
