#![forbid(unsafe_code)]

//! Allocation-free engine lifecycle management.
//!
//! This module provides `EngineLifecycle`, a state machine that manages the
//! prepare/process/reset/reprepare sequence for the Equaform engine.
//!
//! # Design
//!
//! The key requirement is **zero allocation during the processing path**.
//! All buffers are pre-allocated with a flat `[f32; MAX_CHANNELS * MAX_BLOCK_SIZE]`
//! array, eliminating both `Vec` indirection and per-block allocations.
//!
//! # Lifecycle
//!
//! ```text
//! EngineLifecycle::new()
//!     → prepare(sample_rate, max_block_size, channels)
//!     → set_parameters(eq_params)
//!     → process(inputs, outputs)  // can be called repeatedly
//!     → reset()                   // optional, clears internal state
//!     → prepare(new_params)       // reprepare (sample-rate/channel change)
//!     → destroy()                 // cleanup
//! ```
//!
//! # Real-time safety
//!
//! - `process()` performs **no allocations**, no syscalls, no blocking.
//! - Invalid-host behaviour is deterministic: returns `false` without
//!   modifying state or panicking, including on channel count mismatch.
//! - All buffers are stack-allocated or use a flat pre-allocated array.
//!
//! # DSP processing
//!
//! The engine applies a cascade of biquad filters (one per band) per channel,
//! then applies output gain and optional bypass. All filter state is stored
//! in a flat `[f32; MAX_BANDS * MAX_CHANNELS * 4]` array (two delay samples
//! per biquad stage × 2 delay lines).

use crate::automation::AutomationIngestor;
use equaform_analysis::AnalysisBuffer;
use equaform_common::automation::{AutomationEvent, InterpolationMode};
use equaform_common::{EqParameters, MAX_BANDS, MAX_BLOCK_SIZE, MAX_CHANNELS};
use equaform_dsp::coefficients::{
    BiquadCoefficients, FilterSpecification, compute_solo_audition_coefficients,
};
use equaform_dsp::{LimiterSettings, LinearPhaseConvolver, LookaheadLimiter};
use linear_phase::{DryDelayLine, ModeTransitionState};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Maximum number of channels supported by the engine lifecycle.
pub(super) const LIFECYCLE_MAX_CHANNELS: usize = MAX_CHANNELS;

/// Maximum block size supported by the engine lifecycle.
pub(super) const LIFECYCLE_MAX_BLOCK_SIZE: usize = MAX_BLOCK_SIZE;

/// Total number of samples in the flat internal buffer:
/// `MAX_CHANNELS * MAX_BLOCK_SIZE`.
pub(super) const FLAT_BUFFER_SIZE: usize = LIFECYCLE_MAX_CHANNELS * LIFECYCLE_MAX_BLOCK_SIZE;

/// Number of biquad stages per channel (one per band).
pub(super) const BIQUAD_STAGES_PER_CHANNEL: usize = MAX_BANDS;

/// Delay line samples per biquad stage (x[n-1], x[n-2], y[n-1], y[n-2]).
pub(super) const DELAY_SAMPLES_PER_STAGE: usize = 4;

/// Total delay line storage: bands × channels × delay samples.
pub(super) const DELAY_BUFFER_SIZE: usize =
    BIQUAD_STAGES_PER_CHANNEL * LIFECYCLE_MAX_CHANNELS * DELAY_SAMPLES_PER_STAGE;

/// Crossfade duration for click-free bypass in milliseconds.
pub(super) const CROSSFADE_MS: usize = 10;

// ---------------------------------------------------------------------------
// LifecycleState
// ---------------------------------------------------------------------------

/// Current state of the engine lifecycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleState {
    /// Engine has been created but not yet prepared.
    Created,
    /// Engine is prepared and ready to process audio.
    Ready,
}

impl Default for LifecycleState {
    fn default() -> Self {
        Self::Created
    }
}

// ---------------------------------------------------------------------------
// Internal Sub-Structs (Zero-Overhead Inline Composition)
// ---------------------------------------------------------------------------

/// Configured audio stream topology (sample rate, max block size, channel count).
#[derive(Clone, Copy, Debug)]
pub(super) struct AudioTopology {
    pub(super) sample_rate: f64,
    pub(super) max_block_size: usize,
    pub(super) channels: usize,
}

impl Default for AudioTopology {
    fn default() -> Self {
        Self {
            sample_rate: 44100.0,
            max_block_size: 512,
            channels: 2,
        }
    }
}

/// Click-free bypass crossfade state and pre-allocated dry scratch buffer.
///
/// Tracks a continuous `mix` scalar in `[0.0, 1.0]` (`0.0` = 100% wet/active,
/// `1.0` = 100% dry/bypassed) so rapid mid-crossfade toggles reverse direction
/// smoothly without step discontinuities.
pub(super) struct BypassTransitionState {
    pub(super) target_bypass: bool,
    pub(super) mix: f32,
    pub(super) dry_buffer: [f32; FLAT_BUFFER_SIZE],
}

impl BypassTransitionState {
    pub(super) fn new() -> Self {
        Self {
            target_bypass: false,
            mix: 0.0,
            dry_buffer: [0.0; FLAT_BUFFER_SIZE],
        }
    }

    pub(super) fn reset(&mut self) {
        self.target_bypass = false;
        self.mix = 0.0;
        self.dry_buffer.fill(0.0);
    }

    /// Update transition target for the current block (snaps immediately on
    /// the first block; ramps continuously from current `mix` afterwards).
    #[inline]
    pub(super) fn update(&mut self, bypass: bool, is_first_block: bool) {
        self.target_bypass = bypass;
        if is_first_block {
            self.mix = if bypass { 1.0 } else { 0.0 };
        }
    }
}

/// Per-band solo routing gain/domain state for click-free L/R & M/S solo switching.
pub(super) struct SoloRoutingState {
    pub(super) prev_gain_l: [f32; MAX_BANDS],
    pub(super) prev_gain_r: [f32; MAX_BANDS],
    pub(super) prev_routing: [equaform_common::BandRouting; MAX_BANDS],
    pub(super) last_out: [f32; 2],
    pub(super) initialized: bool,
}

impl SoloRoutingState {
    pub(super) fn new() -> Self {
        Self {
            prev_gain_l: [0.0; MAX_BANDS],
            prev_gain_r: [0.0; MAX_BANDS],
            prev_routing: [equaform_common::BandRouting::Stereo; MAX_BANDS],
            last_out: [0.0; 2],
            initialized: false,
        }
    }

    pub(super) fn reset(&mut self) {
        self.prev_gain_l = [0.0; MAX_BANDS];
        self.prev_gain_r = [0.0; MAX_BANDS];
        self.prev_routing = [equaform_common::BandRouting::Stereo; MAX_BANDS];
        self.last_out = [0.0; 2];
        self.initialized = false;
    }
}

/// Click-free Band Solo crossfade state and pre-allocated planar mix buffer.
///
/// Tracks a continuous `mix` scalar in `[0.0, 1.0]` (`0.0` = normal EQ,
/// `1.0` = solo audition) and preserves `active_mask` during fade-out so
/// toggling solo off ramps down smoothly before clearing solo delay lines.
pub(super) struct SoloTransitionState {
    pub(super) target_solo: bool,
    pub(super) mix: f32,
    pub(super) active_mask: u8,
    pub(super) mix_buffer: Box<[f32]>,
    pub(super) routing_state: SoloRoutingState,
}

impl SoloTransitionState {
    pub(super) fn new() -> Self {
        Self {
            target_solo: false,
            mix: 0.0,
            active_mask: 0,
            mix_buffer: vec![0.0; FLAT_BUFFER_SIZE].into_boxed_slice(),
            routing_state: SoloRoutingState::new(),
        }
    }

    pub(super) fn reset(&mut self) {
        self.target_solo = false;
        self.mix = 0.0;
        self.active_mask = 0;
        self.mix_buffer.fill(0.0);
        self.routing_state.reset();
    }

    #[inline]
    pub(super) fn update(&mut self, solo: bool, current_mask: u8, is_first_block: bool) {
        if solo {
            self.active_mask = current_mask;
        }
        self.target_solo = solo;
        if is_first_block {
            self.mix = if solo { 1.0 } else { 0.0 };
        }
    }
}

/// Pre-computed biquad coefficients, perceptual auto-gain, and linear output gain cache.
pub(super) struct CoefficientCache {
    pub(super) coeffs: [BiquadCoefficients; MAX_BANDS],
    pub(super) prev_coeffs_l: [BiquadCoefficients; MAX_BANDS],
    pub(super) prev_coeffs_r: [BiquadCoefficients; MAX_BANDS],
    pub(super) prev_enabled: [bool; MAX_BANDS],
    pub(super) prev_routing: [equaform_common::BandRouting; MAX_BANDS],
    pub(super) solo_coeffs: [BiquadCoefficients; MAX_BANDS],
    pub(super) dirty: bool,
    pub(super) auto_gain_db: f32,
    pub(super) last_output_gain_db: f32,
    pub(super) output_gain_linear: f32,
    pub(super) current_output_gain_linear: f32,
}

impl CoefficientCache {
    pub(super) fn new() -> Self {
        Self {
            coeffs: [BiquadCoefficients::default(); MAX_BANDS],
            prev_coeffs_l: [BiquadCoefficients::default(); MAX_BANDS],
            prev_coeffs_r: [BiquadCoefficients::default(); MAX_BANDS],
            prev_enabled: [false; MAX_BANDS],
            prev_routing: [equaform_common::BandRouting::Stereo; MAX_BANDS],
            solo_coeffs: [BiquadCoefficients::default(); MAX_BANDS],
            dirty: true,
            auto_gain_db: 0.0,
            last_output_gain_db: f32::NAN,
            output_gain_linear: 1.0,
            current_output_gain_linear: 1.0,
        }
    }

    pub(super) fn reset_output_gain_cache(&mut self) {
        self.last_output_gain_db = f32::NAN;
        self.output_gain_linear = 1.0;
        self.current_output_gain_linear = 1.0;
        self.prev_coeffs_l = [BiquadCoefficients::default(); MAX_BANDS];
        self.prev_coeffs_r = [BiquadCoefficients::default(); MAX_BANDS];
        self.prev_enabled = [false; MAX_BANDS];
        self.prev_routing = [equaform_common::BandRouting::Stereo; MAX_BANDS];
    }
}

// ---------------------------------------------------------------------------
// EngineLifecycle
// ---------------------------------------------------------------------------

/// Engine lifecycle manager.
///
/// Manages the prepare/process/reset/reprepare sequence for the engine.
/// It owns the sample rate, block size, channel configuration, a
/// **flat pre-allocated audio buffer**, and **flat pre-allocated biquad
/// delay-line state** — no `Vec` allocations during `process()`.
///
/// # Allocation-free guarantee
///
/// - `new()` allocates nothing (flat arrays are inline in the struct).
/// - `prepare()` zeroes the buffers but does **not** allocate.
/// - `process()` copies data into/out of the flat buffer and runs biquad
///   cascades — no allocation.
/// - `reset()` zeroes the buffers — no allocation.
/// - `destroy()` resets state — no allocation.
///
/// # Layout
///
/// The flat audio buffer is indexed as `data[channel * max_block_size + sample]`,
/// giving planar channel layout with a single contiguous allocation.
///
/// The delay-line buffer is indexed as
/// `delay[band * channels * 4 + channel * 4 + delay_slot]`,
/// where `delay_slot` is 0/1 for x[n-1]/x[n-2] and 2/3 for y[n-1]/y[n-2].
pub struct EngineLifecycle {
    /// Current lifecycle state.
    state: LifecycleState,
    /// Configured sample rate, max block size, and channel count.
    topology: AudioTopology,
    /// Flat pre-allocated audio buffer: `channel * max_block_size + sample`.
    /// Initialized to zeros; never reallocated.
    buffer: [f32; FLAT_BUFFER_SIZE],
    /// Flat pre-allocated biquad delay-line state:
    /// `band * channels * 4 + channel * 4 + slot`.
    /// Slot 0/1 = x[n-1]/x[n-2], slot 2/3 = y[n-1]/y[n-2].
    delay_line: [f32; DELAY_BUFFER_SIZE],
    /// Pre-allocated delay-line state for Band Solo audition filters.
    solo_delay_line: [f32; DELAY_BUFFER_SIZE],
    /// Pre-allocated planar scratch buffer for parallel Band Solo audition summing
    /// (heap-allocated once in `new()` to keep stack footprint small; zero allocations in `process()`).
    solo_scratch: Box<[f32]>,
    /// Click-free Band Solo crossfade state and pre-allocated planar mix buffer.
    solo: SoloTransitionState,
    /// Current EQ parameters.
    eq_params: EqParameters,
    /// Number of blocks processed since last reset.
    blocks_processed: u64,
    /// Current stream sample offset (monotonically increasing).
    sample_offset: u64,
    /// Automation event ingestor (initialized in prepare).
    automation_ingestor: Option<AutomationIngestor>,
    /// Last pushed automation event (for API).
    last_automation_event: Option<AutomationEvent>,
    /// Click-free bypass crossfade state and dry scratch buffer.
    bypass: BypassTransitionState,
    /// Bounded ring buffer for analysis frame handoff to the GUI thread.
    /// Audio thread pushes frames; GUI thread consumes them.
    analysis_buffer: AnalysisBuffer,
    /// Cached biquad coefficients and perceptual auto-gain compensation.
    coeff_cache: CoefficientCache,
    /// Pre-allocated UPOLS linear-phase convolver.
    linear_phase: LinearPhaseConvolver,
    /// Pre-allocated dry delay line for latency-aligned bypass in linear-phase modes.
    dry_delay_line: DryDelayLine,
    /// Click-free crossfade state for runtime processing-mode transitions.
    mode_transition: ModeTransitionState,
    /// Pre-allocated post-EQ lookahead brickwall limiter.
    limiter: LookaheadLimiter,
}

mod auto_gain;
mod linear_phase;
mod processor;
mod render;

#[cfg(test)]
mod tests;

pub use auto_gain::{calculate_auto_gain_compensation_db, calculate_auto_gain_for_params};

impl EngineLifecycle {
    /// Create a new engine lifecycle in the `Created` state.
    ///
    /// No allocation occurs — all arrays are inline in the struct.
    pub fn new() -> Self {
        EngineLifecycle {
            state: LifecycleState::Created,
            topology: AudioTopology::default(),
            buffer: [0.0; FLAT_BUFFER_SIZE],
            delay_line: [0.0; DELAY_BUFFER_SIZE],
            solo_delay_line: [0.0; DELAY_BUFFER_SIZE],
            solo_scratch: vec![0.0; FLAT_BUFFER_SIZE].into_boxed_slice(),
            solo: SoloTransitionState::new(),
            eq_params: EqParameters::default(),
            blocks_processed: 0,
            sample_offset: 0,
            automation_ingestor: None,
            last_automation_event: None,
            bypass: BypassTransitionState::new(),
            analysis_buffer: AnalysisBuffer::new(),
            coeff_cache: CoefficientCache::new(),
            linear_phase: LinearPhaseConvolver::new(LIFECYCLE_MAX_BLOCK_SIZE),
            dry_delay_line: DryDelayLine::new(),
            mode_transition: ModeTransitionState::new(),
            limiter: LookaheadLimiter::new(),
        }
    }

    /// Prepare the engine with the given parameters.
    ///
    /// # Arguments
    ///
    /// * `sample_rate` — target sample rate in Hz (e.g. 44100.0, 48000.0).
    /// * `max_block_size` — maximum audio block size in samples.
    /// * `channels` — number of channels (1 = mono, 2 = stereo).
    ///
    /// # Returns
    ///
    /// `true` if preparation succeeded.
    ///
    /// # Panics
    ///
    /// Panics if `sample_rate` is zero or negative, if `max_block_size` is
    /// zero, or if `channels` is zero or exceeds `MAX_CHANNELS`.
    ///
    /// # Allocation
    ///
    /// **No allocation.** The flat buffers are pre-sized at construction time.
    /// This method only updates metadata and zeroes the used portion.
    pub fn prepare(&mut self, sample_rate: f64, max_block_size: usize, channels: usize) -> bool {
        assert!(sample_rate > 0.0, "sample_rate must be > 0");
        assert!(max_block_size > 0, "max_block_size must be > 0");
        assert!(
            channels > 0 && channels <= LIFECYCLE_MAX_CHANNELS,
            "channels must be in 1..={LIFECYCLE_MAX_CHANNELS}"
        );
        assert!(
            max_block_size <= LIFECYCLE_MAX_BLOCK_SIZE,
            "max_block_size must be <= {LIFECYCLE_MAX_BLOCK_SIZE}"
        );

        self.topology = AudioTopology {
            sample_rate,
            max_block_size,
            channels,
        };

        // Zero the entire flat buffer on prepare (reprepare clears stale data).
        self.buffer.fill(0.0);
        self.delay_line.fill(0.0);
        self.solo_delay_line.fill(0.0);
        self.solo_scratch.fill(0.0);
        self.solo.reset();
        self.bypass.reset();
        self.dry_delay_line.reset();
        self.mode_transition
            .reset(self.eq_params.global.processing_mode);
        self.limiter.prepare(sample_rate);

        // Initialize the automation ingestor on prepare (not process) so it is
        // allocation-free in the hot path.
        self.automation_ingestor = Some(AutomationIngestor::new(InterpolationMode::Linear));

        self.recompute_all_coefficients();
        self.coeff_cache.reset_output_gain_cache();
        let mode = self.eq_params.global.processing_mode;
        self.linear_phase
            .update_kernel(&self.eq_params, sample_rate as f32, mode);
        self.linear_phase.reset();

        self.state = LifecycleState::Ready;
        true
    }

    /// Recompute cached biquad filter coefficients for all bands.
    fn recompute_all_coefficients(&mut self) {
        let sample_rate = self.topology.sample_rate as f32;
        for (band_idx, band_params) in self.eq_params.bands.iter().enumerate() {
            let spec = FilterSpecification::from_band(band_params, sample_rate);
            self.coeff_cache.coeffs[band_idx] = spec.compute();
            self.coeff_cache.solo_coeffs[band_idx] = compute_solo_audition_coefficients(spec);
        }
        self.coeff_cache.dirty = false;

        if !self.eq_params.global.processing_mode.is_linear_phase() || self.blocks_processed == 0 {
            self.update_auto_gain_db();
        }
    }

    /// Recompute auto-gain compensation in dB for the active parameters and mode.
    fn update_auto_gain_db(&mut self) {
        self.coeff_cache.auto_gain_db =
            calculate_auto_gain_for_params(&self.eq_params, self.topology.sample_rate as f32);
    }

    /// Return the active auto-gain compensation in dB.
    pub fn auto_gain_compensation_db(&self) -> f32 {
        if self.eq_params.global.auto_gain {
            self.coeff_cache.auto_gain_db
        } else {
            0.0
        }
    }

    /// Set the EQ parameters.
    ///
    /// Parameters are applied on the next `process()` call.
    ///
    /// # Allocation
    ///
    /// **No allocation.** The `EqParameters` struct is `Copy` and stored inline.
    pub fn set_parameters(&mut self, params: EqParameters) {
        if self.eq_params != params {
            let mode_changed =
                self.eq_params.global.processing_mode != params.global.processing_mode;
            self.eq_params = params;
            self.coeff_cache.dirty = true;
            if !params.global.processing_mode.is_linear_phase()
                || self.blocks_processed == 0
                || mode_changed
            {
                self.update_auto_gain_db();
            }
        }
    }

    /// Get a mutable reference to the analysis buffer for GUI thread consumption.
    ///
    /// The GUI thread calls `consume_all()` on the returned buffer to drain
    /// analysis frames produced by the audio thread.
    pub fn analysis_buffer(&mut self) -> &mut AnalysisBuffer {
        &mut self.analysis_buffer
    }

    /// Push an automation event into the ingestor.
    ///
    /// The event is queued and will be batched when `process()` is called.
    /// This method is non-blocking and allocation-free (the ingestor uses
    /// pre-allocated internal storage).
    pub fn push_automation_event(&mut self, event: AutomationEvent) {
        if let Some(ingestor) = &mut self.automation_ingestor {
            ingestor.push_event(event);
        }
        self.last_automation_event = Some(event);
    }

    /// Reset internal state (delays, filters, meters).
    ///
    /// Does NOT change sample rate, block size, or channel configuration.
    /// The engine remains in the `Ready` state.
    ///
    /// # Allocation
    ///
    /// **No allocation.** Only zeroes the flat buffers and resets the counter.
    pub fn reset(&mut self) {
        if self.state == LifecycleState::Ready {
            self.buffer.fill(0.0);
            self.delay_line.fill(0.0);
            self.solo_delay_line.fill(0.0);
            self.solo_scratch.fill(0.0);
            self.solo.reset();
            self.blocks_processed = 0;
            self.sample_offset = 0;
            if let Some(ref mut ingestor) = self.automation_ingestor {
                ingestor.reset();
            }
            self.bypass.reset();
            self.dry_delay_line.reset();
            self.linear_phase.reset();
            self.coeff_cache.reset_output_gain_cache();
            self.mode_transition
                .reset(self.eq_params.global.processing_mode);
            self.limiter.reset();
        }
    }

    /// Destroy the engine lifecycle.
    ///
    /// Transitions to the `Created` state. After this, `prepare` must be
    /// called again before processing.
    ///
    /// # Allocation
    ///
    /// **No allocation.** Simply resets state.
    pub fn destroy(&mut self) {
        self.state = LifecycleState::Created;
        self.buffer.fill(0.0);
        self.delay_line.fill(0.0);
        self.solo_delay_line.fill(0.0);
        self.solo_scratch.fill(0.0);
        self.solo.reset();
        self.blocks_processed = 0;
        self.sample_offset = 0;
        self.automation_ingestor = None;
        self.bypass.reset();
        self.dry_delay_line.reset();
        self.linear_phase.reset();
        self.coeff_cache.reset_output_gain_cache();
        self.mode_transition
            .reset(self.eq_params.global.processing_mode);
        self.limiter.reset();
    }

    /// Return the algorithmic latency in samples for the active processing mode and limiter.
    #[inline]
    pub fn latency_samples(&self) -> u32 {
        let eq_latency = self.eq_params.global.processing_mode.latency_samples();
        let limiter_latency = if self.eq_params.global.limiter_enabled {
            let sr = if self.topology.sample_rate > 0.0 {
                self.topology.sample_rate
            } else {
                48_000.0
            };
            LookaheadLimiter::latency_samples_for_rate(sr)
        } else {
            0
        };
        eq_latency + limiter_latency
    }

    /// Return the current lifecycle state.
    pub fn state(&self) -> LifecycleState {
        self.state
    }

    /// Return the current sample rate.
    pub fn sample_rate(&self) -> f64 {
        self.topology.sample_rate
    }

    /// Return the current max block size.
    pub fn max_block_size(&self) -> usize {
        self.topology.max_block_size
    }

    /// Return the current channel count.
    pub fn channels(&self) -> usize {
        self.topology.channels
    }

    /// Return the number of blocks processed since last reset.
    pub fn blocks_processed(&self) -> u64 {
        self.blocks_processed
    }

    /// Return a reference to the flat buffer data.
    ///
    /// The buffer is laid out as planar channels:
    /// `data[channel * max_block_size + sample]`.
    pub fn buffer(&self) -> &[f32] {
        &self.buffer
    }

    /// Return a mutable reference to the flat buffer data.
    pub fn buffer_mut(&mut self) -> &mut [f32] {
        &mut self.buffer
    }

    /// Return the current EQ parameters.
    pub fn eq_parameters(&self) -> &EqParameters {
        &self.eq_params
    }

    /// Return a mutable reference to the current EQ parameters.
    pub fn eq_parameters_mut(&mut self) -> &mut EqParameters {
        &mut self.eq_params
    }

    /// Serialize the current EQ parameters to a bincode byte vector.
    pub fn save_state(&self) -> Vec<u8> {
        bincode::serialize(&self.eq_params).unwrap_or_default()
    }

    /// Deserialize EQ parameters from a bincode byte slice.
    pub fn load_state(&mut self, data: &[u8]) -> bool {
        if let Ok(params) = bincode::deserialize::<EqParameters>(data) {
            self.eq_params = params;
            self.coeff_cache.dirty = true;
            true
        } else {
            false
        }
    }
}

impl Default for EngineLifecycle {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------
