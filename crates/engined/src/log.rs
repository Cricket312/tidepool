//! Minimal file + stderr logger for control-side code. Never used on the
//! audio threads (they report through atomics and events instead).

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

static LOG: Mutex<Option<File>> = Mutex::new(None);
const MAX_BYTES: u64 = 1 << 20;

pub fn init(dir: &Path) {
    let path = dir.join("engine.log");
    // Simple rotation: keep one previous log.
    if std::fs::metadata(&path).map(|m| m.len() > MAX_BYTES).unwrap_or(false) {
        let _ = std::fs::rename(&path, dir.join("engine.log.1"));
    }
    open(dir);
}

/// Append to the log without rotating it: the engine's guard, which writes
/// beside a running engine (appends from both land whole).
pub fn open(dir: &Path) {
    if let Ok(f) = OpenOptions::new().create(true).append(true).open(dir.join("engine.log")) {
        *LOG.lock().unwrap() = Some(f);
    }
}

pub fn write(level: &str, msg: std::fmt::Arguments) {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let line = format!("{secs:.3} {level} {msg}\n");
    eprint!("{line}");
    if let Ok(mut g) = LOG.lock() {
        if let Some(f) = g.as_mut() {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

#[macro_export]
macro_rules! info { ($($t:tt)*) => { $crate::log::write("INFO", format_args!($($t)*)) } }
#[macro_export]
macro_rules! warn { ($($t:tt)*) => { $crate::log::write("WARN", format_args!($($t)*)) } }
