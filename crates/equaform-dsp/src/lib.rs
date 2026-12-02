#![forbid(unsafe_code)]

//! Equaform DSP — digital signal processing primitives.
//!
//! This crate provides biquad filter coefficient generation for the MVP
//! filter types (Bell, LowShelf, HighShelf, HighPass, LowPass) as defined
//! in the Audio EQ Cookbook (BJD, 2020).
//!
//! # Modules
//!
//! - [`coefficients`] — biquad coefficient generation for all MVP filter types
//!
//! # Example
//!
//! ```
//! use equaform_dsp::coefficients::{compute_coefficients, BiquadCoefficients};
//! use equaform_common::{FilterType, Slope};
//!
//! let coeffs = compute_coefficients(
//!     FilterType::LowPass,
//!     1000.0,   // Hz
//!     0.0,      // dB (ignored for pass filters)
//!     0.707,    // Q (Butterworth)
//!     Slope::Db12,
//!     48000.0,  // sample rate
//! );
//! assert!(coeffs.is_finite());
//! ```

pub mod coefficients;
pub mod filter;
pub mod frequency_response;
pub mod linear_phase;
pub mod lookahead_limiter;
pub mod simd;

// Re-export the main API for convenience.
pub use coefficients::{
    BiquadCoefficients, FilterSpecification, compute_coefficients, compute_coefficients_from_spec,
};
pub use filter::{BiquadFilter, BiquadState};
pub use frequency_response::{ResponsePoint, biquad_response_at_frequency, compute_response};
pub use linear_phase::{
    LINEAR_HIGH_FFT_SIZE, LINEAR_LOW_FFT_SIZE, LinearPhaseConvolver, UPOLS_BLOCK_SIZE,
};
pub use lookahead_limiter::{
    LIMITER_LOOKAHEAD_MS, LimiterSettings, LookaheadLimiter, MAX_LOOKAHEAD_SAMPLES,
};
pub use simd::{
    RampedBiquadCoeffs, lr_to_ms_in_place, ms_to_lr_in_place, process_mono_in_place,
    process_mono_in_place_ramped, process_stereo_interleaved, process_stereo_planar_in_place,
    process_stereo_planar_in_place_ramped,
};
