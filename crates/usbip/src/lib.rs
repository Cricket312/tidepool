//! Driver-free virtual audio devices: a USB/IP server that emulates USB Audio
//! Class devices. A USB/IP client driver (usbip-win2, Microsoft-signed)
//! attaches them over 127.0.0.1, and Windows' built-in USB audio driver then
//! creates standard playback/recording endpoints. See DRIVER.md.
//!
//! - [`proto`]: USB/IP 1.1.1 wire format.
//! - [`uac1`]: the emulated USB Audio Class 1.0 device (descriptors, control
//!   requests, PCM packing).
//! - [`server`]: TCP server, per-device URB handling, and the real-time pacer
//!   that makes this server the device's clock.

pub mod proto;
pub mod server;
pub mod model;
pub mod uac1;
pub mod uac2;
