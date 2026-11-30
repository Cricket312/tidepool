//! Real-time DSP building blocks.
//!
//! Rules for everything in this crate:
//! - No heap allocation after construction. `process` methods never allocate,
//!   lock, or perform I/O, so they are safe to call from the audio thread.
//! - Audio is 32-bit float, interleaved stereo (`[L, R, L, R, ...]`) unless a
//!   function says otherwise. Filter state is kept in f64 for stability at low
//!   frequencies and high Q.
//! - Parameter setters are cheap but may recompute coefficients; call them
//!   between buffers, not per sample.

pub mod biquad;
pub mod color;
pub mod denoise;
pub mod duck;
pub mod dynamics;
pub mod dynamics2;
pub mod eq;
pub mod level;
pub mod meter;
pub mod resample;
pub mod sinc;
pub mod smooth;
pub mod time_fx;
pub mod tone;

pub use biquad::{Biquad, BiquadCoeffs, FilterKind};
pub use dynamics::{Compressor, CompressorParams, NoiseGate, NoiseGateParams, SafetyLimiter};
pub use eq::{EqBand, ParametricEq, MAX_EQ_BANDS};
pub use meter::{MeterReading, StereoMeter};
pub use smooth::{db_to_lin, lin_to_db, GainSmoother};

/// Treat values below this as silence (-120 dBFS).
pub const SILENCE: f32 = 1.0e-6;

/// Flush denormals to zero to avoid the large CPU penalty they cause on x86.
#[inline(always)]
pub fn flush_denormal(x: f64) -> f64 {
    if x.abs() < 1.0e-25 {
        0.0
    } else {
        x
    }
}
