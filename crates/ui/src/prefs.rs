//! Interface preferences (stored next to the engine config, separately from
//! it, because they don't affect audio).

use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Prefs {
    /// Settings → Appearance.
    pub look: crate::look::Look,
    /// Settings → Interface: mode, sidebar, widths, window places.
    pub view: crate::layout::View,
    pub meter_hz: u32,
    /// Patchbay boxes moved by hand: node key ("i:3", "b:1", "o:default"...)
    /// to canvas position. Boxes not listed are placed automatically.
    pub patchbay: HashMap<String, (f32, f32)>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self { look: Default::default(), view: Default::default(), meter_hz: 30, patchbay: HashMap::new() }
    }
}

fn path(data_dir: Option<&str>) -> PathBuf {
    let dir = match data_dir {
        Some(d) => PathBuf::from(d),
        None => std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".")).join("Tidepool"),
    };
    dir.join("ui.json")
}

impl Prefs {
    pub fn load(data_dir: Option<&str>) -> Self {
        std::fs::read_to_string(path(data_dir)).map(|t| Self::parse(&t)).unwrap_or_default()
    }

    /// Read preferences from JSON, keeping defaults for anything missing or invalid.
    pub fn parse(text: &str) -> Self {
        let mut p = Prefs::default();
        let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else { return p };
        p.look = crate::look::Look::from_json(&v);
        p.view = crate::layout::View::from_json(&v);
        if let Some(m) = v.get("meter_hz").and_then(|x| x.as_u64()) {
            p.meter_hz = (m as u32).clamp(5, 60);
        }
        if let Some(obj) = v.get("patchbay").and_then(|x| x.as_object()) {
            for (k, pos) in obj {
                let xy = pos.as_array().and_then(|a| Some((a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32)));
                if let Some((x, y)) = xy.filter(|(x, y)| x.is_finite() && y.is_finite()) {
                    p.patchbay.insert(k.clone(), (x.clamp(0.0, 20_000.0), y.clamp(0.0, 20_000.0)));
                }
            }
        }
        p
    }

    pub fn save(&self, data_dir: Option<&str>) {
        let p = path(data_dir);
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(p, self.to_json());
    }

    pub fn to_json(&self) -> String {
        let patchbay: serde_json::Map<String, serde_json::Value> = self.patchbay.iter().map(|(k, (x, y))| (k.clone(), serde_json::json!([x, y]))).collect();
        let mut obj = serde_json::Map::new();
        self.look.to_json(&mut obj);
        self.view.to_json(&mut obj);
        obj.insert("meter_hz".into(), serde_json::json!(self.meter_hz));
        obj.insert("patchbay".into(), serde_json::Value::Object(patchbay));
        let v = serde_json::Value::Object(obj);
        serde_json::to_string_pretty(&v).unwrap_or_default()
    }
}

/// (working set, private bytes) of this window's process.
#[cfg(windows)]
pub fn own_memory() -> (u64, u64) {
    use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
    use windows::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let mut c = PROCESS_MEMORY_COUNTERS_EX { cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS, c.cb).as_bool() {
            (c.WorkingSetSize as u64, c.PrivateUsage as u64)
        } else {
            (0, 0)
        }
    }
}

#[cfg(not(windows))]
pub fn own_memory() -> (u64, u64) {
    (0, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patchbay_positions_round_trip() {
        let mut p = Prefs::default();
        p.patchbay.insert("b:2".into(), (412.0, 96.0));
        p.patchbay.insert("o:dev:{0.0.0.00000000}.{abc}".into(), (900.0, 24.0));
        let back = Prefs::parse(&p.to_json());
        assert_eq!(back.patchbay, p.patchbay);
        // Older files without positions, and junk values, are fine.
        assert!(Prefs::parse(r#"{"dark":false}"#).patchbay.is_empty());
        let junk = Prefs::parse(r#"{"patchbay":{"i:3":[1],"i:4":"x","i:5":[-50,99999]}}"#);
        assert_eq!(junk.patchbay.get("i:5"), Some(&(0.0, 20_000.0)), "clamped");
        assert_eq!(junk.patchbay.len(), 1);
    }
}
