//! Real-time safe stereo lookahead brickwall limiter.
//!
//! Pre-allocates all delay and peak-detection buffers at construction time so
//! `prepare`, `reset`, and `process_planar` perform zero heap allocations.

/// Fixed lookahead window in milliseconds for transparent transient limiting.
pub use equaform_common::LIMITER_LOOKAHEAD_MS;

/// Maximum pre-allocated lookahead samples (covers 5 ms up to 384 kHz).
pub use equaform_common::LIMITER_MAX_LOOKAHEAD_SAMPLES as MAX_LOOKAHEAD_SAMPLES;

const DEFAULT_RELEASE_MS: f32 = 80.0;
const BYPASS_CROSSFADE_MS: f64 = 15.0;

/// Runtime parameters for [`LookaheadLimiter`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LimiterSettings {
    /// Whether the limiter is active. When `false`, processing is a bit-exact bypass.
    pub enabled: bool,
    /// Input drive before detection in dB (`-24.0..=24.0`).
    pub pre_gain_db: f32,
    /// Gain-reduction detection threshold in dB (`-30.0..=0.0`).
    pub threshold_db: f32,
    /// Brickwall output ceiling in dB (`-24.0..=0.0`).
    pub ceiling_db: f32,
}

impl Default for LimiterSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            pre_gain_db: 0.0,
            threshold_db: -1.0,
            ceiling_db: -0.3,
        }
    }
}

/// Stereo-linked lookahead brickwall limiter with zero audio-thread allocations.
#[derive(Clone, Debug)]
pub struct LookaheadLimiter {
    left: Box<[f32]>,
    right: Box<[f32]>,
    deque_val: Box<[f32]>,
    deque_idx: Box<[u64]>,
    deque_head: usize,
    deque_len: usize,
    sample_counter: u64,
    write_pos: usize,
    lookahead_samples: usize,
    envelope_gain: f32,
    smoothed_pre_gain: f32,
    attack_coeff: f32,
    release_coeff: f32,
    mix: f32,
    fade_step: f32,
    active: bool,
    primed_samples: usize,
}

impl Default for LookaheadLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl LookaheadLimiter {
    /// Construct a new limiter with pre-allocated fixed-size ring buffers.
    pub fn new() -> Self {
        Self {
            left: vec![0.0; MAX_LOOKAHEAD_SAMPLES].into_boxed_slice(),
            right: vec![0.0; MAX_LOOKAHEAD_SAMPLES].into_boxed_slice(),
            deque_val: vec![0.0; MAX_LOOKAHEAD_SAMPLES].into_boxed_slice(),
            deque_idx: vec![0; MAX_LOOKAHEAD_SAMPLES].into_boxed_slice(),
            deque_head: 0,
            deque_len: 0,
            sample_counter: 0,
            write_pos: 0,
            lookahead_samples: 1,
            envelope_gain: 1.0,
            smoothed_pre_gain: 1.0,
            attack_coeff: 1.0,
            release_coeff: 1.0,
            mix: 0.0,
            fade_step: 1.0 / 720.0,
            active: false,
            primed_samples: 0,
        }
    }

    /// Configure lookahead and envelope coefficients for `sample_rate` and clear state.
    pub fn prepare(&mut self, sample_rate: f64) {
        let sr = if sample_rate.is_finite() && sample_rate > 0.0 {
            sample_rate
        } else {
            48_000.0
        };
        let lookahead_samples = Self::latency_samples_for_rate(sr) as usize;
        self.lookahead_samples = lookahead_samples;
        self.attack_coeff = 1.0 - (-3.0 / lookahead_samples as f32).exp();
        self.release_coeff = (-1.0 / (sr * (DEFAULT_RELEASE_MS as f64) / 1000.0)).exp() as f32;
        self.fade_step = 1.0 / ((sr * BYPASS_CROSSFADE_MS / 1000.0).round().max(1.0) as f32);
        self.reset();
    }

    /// Clear delay lines and reset gain/smoothing envelopes without allocating.
    pub fn reset(&mut self) {
        self.left.fill(0.0);
        self.right.fill(0.0);
        self.deque_head = 0;
        self.deque_len = 0;
        self.sample_counter = 0;
        self.write_pos = 0;
        self.envelope_gain = 1.0;
        self.smoothed_pre_gain = 1.0;
        self.mix = 0.0;
        self.active = false;
        self.primed_samples = 0;
    }

    /// Return the active lookahead latency in samples (`0` when `enabled` is `false`).
    #[inline]
    pub const fn latency_samples(&self, enabled: bool) -> u32 {
        if enabled {
            self.lookahead_samples as u32
        } else {
            0
        }
    }

    /// Compute lookahead latency in samples for an arbitrary `sample_rate`.
    #[inline]
    pub fn latency_samples_for_rate(sample_rate: f64) -> u32 {
        equaform_common::limiter_latency_samples_for_rate(sample_rate)
    }

    /// Process a mono (`right: None`) or stereo (`right: Some(...)`) planar block in place.
    pub fn process_planar(
        &mut self,
        left: &mut [f32],
        mut right: Option<&mut [f32]>,
        settings: LimiterSettings,
    ) {
        if !settings.enabled && !self.active {
            return;
        }
        if settings.enabled && !self.active {
            self.reset();
            self.active = true;
        }

        let target_mix = if settings.enabled { 1.0_f32 } else { 0.0_f32 };

        let n = match right.as_deref() {
            Some(r) => left.len().min(r.len()),
            None => left.len(),
        };

        let target_pre_gain = db_to_linear(if settings.pre_gain_db.is_finite() {
            settings.pre_gain_db.clamp(-24.0, 24.0)
        } else {
            0.0
        });
        let threshold_linear = db_to_linear(if settings.threshold_db.is_finite() {
            settings.threshold_db.clamp(-30.0, 0.0)
        } else {
            -1.0
        });
        let ceiling_linear = db_to_linear(if settings.ceiling_db.is_finite() {
            settings.ceiling_db.clamp(-24.0, 0.0)
        } else {
            -0.3
        });
        let effective_thresh = threshold_linear.min(ceiling_linear);

        let lookahead = self.lookahead_samples.clamp(1, MAX_LOOKAHEAD_SAMPLES - 1);
        let mut write_pos = self.write_pos % lookahead;
        let mut deque_head = self.deque_head;
        let mut deque_len = self.deque_len;
        let mut sample_counter = self.sample_counter;

        for i in 0..n {
            let in_l = if left[i].is_finite() { left[i] } else { 0.0 };
            let in_r = match right.as_deref() {
                Some(r) if r[i].is_finite() => r[i],
                _ => 0.0,
            };

            self.smoothed_pre_gain +=
                (target_pre_gain - self.smoothed_pre_gain) * self.attack_coeff;

            let delayed_l = self.left[write_pos];
            let delayed_r = self.right[write_pos];

            let pre_gained_l = in_l * self.smoothed_pre_gain;
            let pre_gained_r = in_r * self.smoothed_pre_gain;

            self.left[write_pos] = pre_gained_l;
            self.right[write_pos] = pre_gained_r;

            let sample_peak = pre_gained_l.abs().max(pre_gained_r.abs());
            let sample_idx = sample_counter;

            while deque_len > 0
                && sample_idx.wrapping_sub(self.deque_idx[deque_head]) >= lookahead as u64
            {
                deque_head = (deque_head + 1) % MAX_LOOKAHEAD_SAMPLES;
                deque_len -= 1;
            }

            while deque_len > 0 {
                let back = (deque_head + deque_len - 1) % MAX_LOOKAHEAD_SAMPLES;
                if self.deque_val[back] <= sample_peak {
                    deque_len -= 1;
                } else {
                    break;
                }
            }

            if deque_len < MAX_LOOKAHEAD_SAMPLES {
                let push_pos = (deque_head + deque_len) % MAX_LOOKAHEAD_SAMPLES;
                self.deque_val[push_pos] = sample_peak;
                self.deque_idx[push_pos] = sample_idx;
                deque_len += 1;
            }

            let window_peak = if deque_len > 0 {
                self.deque_val[deque_head]
            } else {
                0.0
            };
            sample_counter = sample_counter.wrapping_add(1);

            let target_gain = if window_peak > effective_thresh {
                effective_thresh / window_peak
            } else {
                1.0
            };

            if target_gain < self.envelope_gain {
                self.envelope_gain += (target_gain - self.envelope_gain) * self.attack_coeff;
            } else {
                self.envelope_gain =
                    target_gain + (self.envelope_gain - target_gain) * self.release_coeff;
            }

            if self.primed_samples < lookahead {
                self.primed_samples += 1;
            } else if self.mix < target_mix {
                self.mix = (self.mix + self.fade_step).min(target_mix);
            } else if self.mix > target_mix {
                self.mix = (self.mix - self.fade_step).max(target_mix);
            }

            let wet_l = (delayed_l * self.envelope_gain).clamp(-ceiling_linear, ceiling_linear);
            left[i] = in_l * (1.0 - self.mix) + wet_l * self.mix;
            if let Some(r) = right.as_deref_mut() {
                let wet_r = (delayed_r * self.envelope_gain).clamp(-ceiling_linear, ceiling_linear);
                r[i] = in_r * (1.0 - self.mix) + wet_r * self.mix;
            }

            write_pos = (write_pos + 1) % lookahead;
        }

        self.write_pos = write_pos;
        self.deque_head = deque_head;
        self.deque_len = deque_len;
        self.sample_counter = sample_counter;
        if !settings.enabled && self.mix <= 0.0 {
            self.reset();
        }
    }
}

#[inline]
fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_limiter_disabled_is_bit_exact_and_zero_latency() {
        let mut limiter = LookaheadLimiter::new();
        limiter.prepare(48_000.0);

        let mut left = vec![0.5, -0.5, 0.1, -0.1];
        let mut right = vec![0.25, -0.25, 0.05, -0.05];
        let orig_l = left.clone();
        let orig_r = right.clone();

        let settings = LimiterSettings {
            enabled: false,
            pre_gain_db: 12.0,
            ..Default::default()
        };

        limiter.process_planar(&mut left, Some(&mut right), settings);
        assert_eq!(left, orig_l);
        assert_eq!(right, orig_r);
        assert_eq!(limiter.latency_samples(false), 0);
    }

    #[test]
    fn test_limiter_latency_matches_5ms_at_48khz() {
        let mut limiter = LookaheadLimiter::new();
        limiter.prepare(48_000.0);
        assert_eq!(limiter.latency_samples(true), 240);
        assert_eq!(LookaheadLimiter::latency_samples_for_rate(48_000.0), 240);
    }

    #[test]
    fn test_limiter_never_exceeds_ceiling_on_hot_transient_with_pre_gain() {
        let mut limiter = LookaheadLimiter::new();
        limiter.prepare(48_000.0);

        let settings = LimiterSettings {
            enabled: true,
            pre_gain_db: 12.0,
            threshold_db: -1.0,
            ceiling_db: -0.3,
        };
        let ceiling_linear = db_to_linear(-0.3);

        let mut left = vec![0.0_f32; 2048];
        let mut right = vec![0.0_f32; 2048];
        for i in 1200..1350 {
            left[i] = 0.9;
            right[i] = -0.85;
        }

        limiter.process_planar(&mut left, Some(&mut right), settings);
        for (&l, &r) in left[1000..].iter().zip(right[1000..].iter()) {
            assert!(
                l.abs() <= ceiling_linear + 1e-6,
                "left peak {} exceeded ceiling {}",
                l.abs(),
                ceiling_linear
            );
            assert!(
                r.abs() <= ceiling_linear + 1e-6,
                "right peak {} exceeded ceiling {}",
                r.abs(),
                ceiling_linear
            );
        }
    }

    #[test]
    fn test_limiter_preserves_stereo_balance() {
        let mut limiter = LookaheadLimiter::new();
        limiter.prepare(48_000.0);

        let settings = LimiterSettings {
            enabled: true,
            pre_gain_db: 0.0,
            threshold_db: -6.0,
            ceiling_db: -1.0,
        };

        let mut left = vec![0.8_f32; 1400];
        let mut right = vec![0.4_f32; 1400];
        limiter.process_planar(&mut left, Some(&mut right), settings);

        // After lookahead priming and crossfade settle, stereo L:R ratio (2:1) is preserved by linked gain.
        let l_val = left[1350];
        let r_val = right[1350];
        assert!((l_val / r_val - 2.0).abs() < 1e-4, "L={l_val}, R={r_val}");
    }

    #[test]
    fn test_limiter_reset_clears_delay_tail() {
        let mut limiter = LookaheadLimiter::new();
        limiter.prepare(48_000.0);

        let settings = LimiterSettings {
            enabled: true,
            ..Default::default()
        };

        let mut left = vec![0.5_f32; 128];
        limiter.process_planar(&mut left, None, settings);
        limiter.reset();

        let mut silence = vec![0.0_f32; 300];
        limiter.process_planar(&mut silence, None, settings);
        assert!(silence.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn test_limiter_handles_nan_and_inf_safely() {
        let mut limiter = LookaheadLimiter::new();
        limiter.prepare(48_000.0);

        let settings = LimiterSettings {
            enabled: true,
            ..Default::default()
        };

        let mut left = vec![f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.2];
        let mut right = vec![0.1, f32::NAN, 0.3, f32::INFINITY];
        limiter.process_planar(&mut left, Some(&mut right), settings);
        assert!(left.iter().all(|s| s.is_finite()));
        assert!(right.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn test_limiter_enable_disable_crossfades_without_step_discontinuity() {
        let mut limiter = LookaheadLimiter::new();
        limiter.prepare(48_000.0);

        let enabled = LimiterSettings {
            enabled: true,
            ..Default::default()
        };
        let disabled = LimiterSettings {
            enabled: false,
            ..Default::default()
        };

        // Enable on a steady DC-like 0.5 signal: first sample must fade smoothly from 0.5, not drop to 0.
        let mut buf = vec![0.5_f32; 64];
        limiter.process_planar(&mut buf, None, enabled);
        assert!(
            (buf[0] - 0.5).abs() < 0.01,
            "expected smooth fade-in from 0.5, got {}",
            buf[0]
        );

        // Settle, then disable: first sample after disable must stay continuous, not jump.
        let mut settle = vec![0.5_f32; 512];
        limiter.process_planar(&mut settle, None, enabled);
        let prev = settle[511];

        let mut tail = vec![0.5_f32; 64];
        limiter.process_planar(&mut tail, None, disabled);
        assert!(
            (tail[0] - prev).abs() < 0.01,
            "expected smooth fade-out from {prev}, got {}",
            tail[0]
        );
    }

    #[test]
    fn test_limiter_zero_plop_on_sine_wave_toggle() {
        let mut limiter = LookaheadLimiter::new();
        limiter.prepare(48_000.0);

        let enabled = LimiterSettings {
            enabled: true,
            ..Default::default()
        };
        let disabled = LimiterSettings {
            enabled: false,
            ..Default::default()
        };

        // 440 Hz sine wave, amplitude 0.5 (below threshold -> no gain reduction, pure toggle test).
        let omega = 2.0 * std::f32::consts::PI * 440.0 / 48_000.0;
        let max_sine_step = 0.5 * omega;

        let mut prev = 0.0_f32;
        for block_idx in 0..8 {
            let mut block: Vec<f32> = (0..256)
                .map(|i| 0.5 * (omega * (block_idx * 256 + i) as f32).sin())
                .collect();
            let settings = if block_idx < 4 { enabled } else { disabled };
            limiter.process_planar(&mut block, None, settings);

            for (i, &s) in block.iter().enumerate() {
                if block_idx > 0 || i > 0 {
                    let diff = (s - prev).abs();
                    assert!(
                        diff <= max_sine_step * 1.5 + 0.005,
                        "step discontinuity (plop) at block {block_idx} sample {i}: diff={diff}"
                    );
                }
                prev = s;
            }
        }
    }

    #[test]
    fn test_monotonic_deque_matches_naive_window_max() {
        let mut limiter = LookaheadLimiter::new();
        limiter.prepare(48_000.0);
        let lookahead = limiter.latency_samples(true) as usize;
        assert!(lookahead > 1);

        let settings = LimiterSettings {
            enabled: true,
            pre_gain_db: 0.0,
            threshold_db: -6.0,
            ceiling_db: -0.3,
        };

        let total = lookahead * 4 + 37;
        let mut peaks = Vec::with_capacity(total);
        let mut l_buf = [0.0_f32; 1];
        let mut r_buf = [0.0_f32; 1];

        for i in 0..total {
            let (in_l, in_r) = if i % 67 == 0 {
                (0.95, -0.4)
            } else if i % 67 < 12 {
                (0.25, 0.35)
            } else if i % 67 < 25 {
                (0.0, 0.0)
            } else {
                (
                    0.15 * ((i as f32) * 0.31).sin(),
                    0.18 * ((i as f32) * 0.17).cos(),
                )
            };
            peaks.push(in_l.abs().max(in_r.abs()));
            l_buf[0] = in_l;
            r_buf[0] = in_r;
            limiter.process_planar(&mut l_buf, Some(&mut r_buf), settings);

            let start = (i + 1).saturating_sub(lookahead);
            let expected = peaks[start..=i].iter().copied().fold(0.0_f32, f32::max);
            let actual = if limiter.deque_len > 0 {
                limiter.deque_val[limiter.deque_head]
            } else {
                0.0
            };
            assert_eq!(
                actual.to_bits(),
                expected.to_bits(),
                "window_peak mismatch at sample {i}: deque={actual} vs naive={expected}"
            );
        }
    }
}
