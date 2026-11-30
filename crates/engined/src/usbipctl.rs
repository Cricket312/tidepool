//! Driving usbip-win2's command-line client: attach and detach Tidepool's
//! virtual cables (USB/IP devices served by this process on 127.0.0.1).

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// How usbip-win2 receives data from the server. `LowLatency` trades a
/// little CPU for fewer buffered bytes (see DRIVER.md measurements).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiveMode {
    ZeroCopy,
    LowLatency,
}

impl ReceiveMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ReceiveMode::ZeroCopy => "zero-copy",
            ReceiveMode::LowLatency => "low-latency",
        }
    }
}

/// Path of usbip.exe if usbip-win2 is installed.
pub fn exe() -> Option<PathBuf> {
    let pf = std::env::var_os("ProgramFiles").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    let p = pf.join("USBip").join("usbip.exe");
    p.exists().then_some(p)
}

fn run(args: &[&str]) -> Result<String, String> {
    let exe = exe().ok_or_else(|| "usbip-win2 is not installed".to_string())?;
    let out = Command::new(exe)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("can't run usbip.exe: {e}"))?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if out.status.success() {
        Ok(text)
    } else {
        Err(text.trim().to_string())
    }
}

/// Attach `busid` from the server on 127.0.0.1:`tcp_port`. Returns the
/// virtual hub port Windows plugged it into (needed to detach).
pub fn attach(tcp_port: u16, busid: &str, mode: ReceiveMode) -> Result<u8, String> {
    let port = tcp_port.to_string();
    let text = run(&[
        "--tcp-port",
        &port,
        "attach",
        "--remote",
        "127.0.0.1",
        "--bus-id",
        busid,
        "--once",
        "--terse",
        "--receive-mode",
        mode.as_str(),
    ])?;
    text.lines()
        .rev()
        .find_map(|l| l.trim().parse::<u8>().ok())
        .ok_or_else(|| format!("unexpected output from usbip attach: {}", text.trim()))
}

pub fn detach(hub_port: u8) -> Result<(), String> {
    run(&["detach", "--port", &hub_port.to_string()]).map(|_| ())
}
