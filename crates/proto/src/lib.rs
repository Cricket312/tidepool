//! Shared types for the engine, the UI, and external clients (macro pad,
//! Aqua Glass, scripts).
//!
//! - [`model`]: the mixer configuration (strips, buses, routes, effects) and
//!   the single reducer, [`model::MixerConfig::apply`], that every component
//!   uses to change it. The mixer view, routing matrix, and patchbay all edit
//!   this one model through the same commands, so they can't diverge.
//! - [`ipc`]: messages exchanged over the engine's local named pipe.
//! - [`access`]: which apps may use it, and how much.
//! - [`summary`]: a compact view of the mix for small controllers.

pub mod access;
pub mod effects;
pub mod features;
pub mod ipc;
pub mod macros;
pub mod midi;
pub mod model;
pub mod presets;
pub mod profiles;
pub mod recording;
pub mod summary;
pub mod surround;
pub mod vban;
#[cfg(windows)]
pub mod pipe;

pub use tidepool_dsp::{CompressorParams, EqBand, FilterKind, NoiseGateParams};
