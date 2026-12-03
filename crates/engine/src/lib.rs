//! Tidepool real-time audio engine.
//!
//! Thread layout (see ARCHITECTURE.md):
//! - **Clock thread**: owns the main output device (the first bus with a
//!   device). Woken by that device's WASAPI event, it pulls every input,
//!   runs the mixer, and writes the main output. MMCSS "Pro Audio" priority.
//! - **Capture threads**: one per input strip, event-driven, pushing audio
//!   into a lock-free [`bridge`] towards the clock thread.
//! - **Secondary output threads**: one per extra output device, pulling from
//!   a bridge fed by the clock thread.
//! - **Control side** ([`engine::Engine`]): never touches audio. Sends
//!   parameter changes over a lock-free queue and reads meters/statistics
//!   from atomics, so the audio threads never wait for anything.

pub mod bridge;
pub mod cables;
pub mod delay;
pub mod fx;
pub mod keys;
pub mod recorder;
pub mod meters;
pub mod mixer;
pub mod plugins;
pub mod rt;
pub mod vban;


#[cfg(windows)]
pub mod engine;

#[cfg(windows)]
pub mod win;

/// Largest block the mixer processes at once. Device callbacks asking for
/// more are split into several blocks.
pub const MAX_BLOCK: usize = 2048;
