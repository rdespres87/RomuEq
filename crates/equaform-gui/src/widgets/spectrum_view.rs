//! Real-time FFT spectrum analyzer widget.

use crate::AnalysisSnapshot;
use crate::i18n::{Language, Translations};
use crate::widgets::{log_freq_axis_formatter, log_freq_grid_spacer};
use egui_plot::{Line, LineStyle, Plot};

/// Selectable decay and fade-out reactivity for the spectrum peak-hold envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PeakHoldSpeed {
    Off,
    Fast,
    #[default]
    Medium,
    Slow,
}

impl PeakHoldSpeed {
    /// All selectable peak-hold speed modes in UI display order.
    pub const ALL: [Self; 4] = [Self::Off, Self::Fast, Self::Medium, Self::Slow];

    /// Zero-based index matching `Translations::peak_hold_speeds`.
    pub const fn index(self) -> usize {
        match self {
            Self::Off => 0,
            Self::Fast => 1,
            Self::Medium => 2,
            Self::Slow => 3,
        }
    }

    /// Returns `(hold_secs, decay_db_per_sec, fade_slew_per_sec)`.
    pub const fn timings(self) -> (f64, f64, f32) {
        match self {
            Self::Off => (0.0, 0.0, 0.0),
            Self::Fast => (0.15, 48.0, 6.0),
            Self::Medium => (0.35, 26.0, 3.5),
            Self::Slow => (0.60, 12.0, 2.0),
        }
    }
}

/// Frame-rate-independent peak-hold envelope with smooth decay and fade-out.
#[derive(Debug, Default)]
pub struct SpectrumPeakHold {
    pub speed: PeakHoldSpeed,
    peaks_db: Vec<f64>,
    hold_timers: Vec<f64>,
    fade_alpha: f32,
    scratch_pts: Vec<[f64; 2]>,
}

impl SpectrumPeakHold {
    /// Updates peak-hold values from `bars` and returns a slice into the internal scratch buffer.
    pub fn update(&mut self, bars: &[[f64; 2]], dt_secs: f64) -> &[[f64; 2]] {
        let n = bars.len();
        if self.peaks_db.len() != n {
            self.peaks_db = vec![-90.0; n];
            self.hold_timers = vec![0.0; n];
        }
        if self.speed == PeakHoldSpeed::Off {
            self.fade_alpha = 0.0;
            self.peaks_db.fill(-90.0);
            self.hold_timers.fill(0.0);
            self.scratch_pts.clear();
            return &[];
        }

        let dt = dt_secs.clamp(0.0, 0.1);
        let (hold_secs, decay_db_per_sec, fade_slew_per_sec) = self.speed.timings();

        for (i, &[_x, cur_db]) in bars.iter().enumerate() {
            if cur_db >= self.peaks_db[i] {
                self.peaks_db[i] = cur_db;
                self.hold_timers[i] = hold_secs;
            } else if self.hold_timers[i] > 0.0 {
                self.hold_timers[i] = (self.hold_timers[i] - dt).max(0.0);
            } else {
                self.peaks_db[i] = (self.peaks_db[i] - decay_db_per_sec * dt).max(cur_db);
            }
        }

        let max_diff = bars
            .iter()
            .enumerate()
            .map(|(i, b)| (self.peaks_db[i] - b[1]).max(0.0))
            .fold(0.0_f64, f64::max);
        let any_above_floor = self.peaks_db.iter().any(|&p| p > -89.5);

        let target = if any_above_floor && max_diff > 0.25 {
            1.0_f32
        } else {
            0.0_f32
        };
        let slew = fade_slew_per_sec * dt as f32;
        if self.fade_alpha < target {
            self.fade_alpha = (self.fade_alpha + slew).min(target);
        } else {
            self.fade_alpha = (self.fade_alpha - slew).max(target);
        }

        self.scratch_pts.clear();
        self.scratch_pts.extend(
            bars.iter()
                .enumerate()
                .map(|(i, b)| [b[0], self.peaks_db[i]]),
        );
        &self.scratch_pts
    }

    /// Returns the most recently computed peak-hold points.
    pub fn points(&self) -> &[[f64; 2]] {
        &self.scratch_pts
    }

    /// Returns the current fade-out alpha (`0..=180`) for the peak-hold stroke.
    pub fn alpha_u8(&self) -> u8 {
        (self.fade_alpha.clamp(0.0, 1.0) * 180.0).round() as u8
    }
}

// ---------------------------------------------------------------------------
// Spectrum analyzer widget
// ---------------------------------------------------------------------------

/// Renders a real-time spectrum analyzer from analysis data (English default).
///
/// Displays the latest FFT magnitude data as a log-scaled bar chart.
/// Uses `analysis.spectrum_data` (a Vec of [freq_hz, magnitude_db] pairs)
/// when available; falls back to a flat line at -90 dB when no data exists.
pub fn render_spectrum_analyzer(
    ui: &mut egui::Ui,
    analysis: &AnalysisSnapshot,
    sample_rate: f32,
    num_bars: usize,
) {
    render_spectrum_analyzer_localized(
        ui,
        analysis,
        sample_rate,
        num_bars,
        Translations::for_language(Language::English),
    );
}

/// Renders a real-time spectrum analyzer using the provided translation catalog.
pub fn render_spectrum_analyzer_localized(
    ui: &mut egui::Ui,
    analysis: &AnalysisSnapshot,
    sample_rate: f32,
    num_bars: usize,
    t: &'static Translations,
) {
    render_spectrum_analyzer_inner(ui, analysis, sample_rate, num_bars, t, None);
}

/// Renders a real-time spectrum analyzer with a dotted peak-hold envelope that fades out smoothly.
pub fn render_spectrum_analyzer_with_peak_hold(
    ui: &mut egui::Ui,
    analysis: &AnalysisSnapshot,
    sample_rate: f32,
    num_bars: usize,
    t: &'static Translations,
    peak_hold: &mut SpectrumPeakHold,
) {
    render_spectrum_analyzer_inner(ui, analysis, sample_rate, num_bars, t, Some(peak_hold));
}

fn render_spectrum_analyzer_inner(
    ui: &mut egui::Ui,
    analysis: &AnalysisSnapshot,
    sample_rate: f32,
    num_bars: usize,
    t: &'static Translations,
    peak_hold: Option<&mut SpectrumPeakHold>,
) {
    let log_min = 16.0_f64.log10();
    let log_max = (f64::from(sample_rate * 0.5)).min(24_000.0).log10();
    let bars = build_spectrum_bars(&analysis.spectrum_data, num_bars, log_min, log_max);

    let peak_overlay = peak_hold.and_then(|ph| {
        let dt = f64::from(ui.ctx().input(|i| i.stable_dt));
        let has_pts = !ph.update(&bars, dt).is_empty();
        let alpha = ph.alpha_u8();
        if alpha > 0 && has_pts {
            Some((ph.points().to_vec(), alpha))
        } else {
            None
        }
    });

    let bar_chart = Line::new(bars)
        .color(egui::Color32::from_rgb(0, 230, 180))
        .stroke(egui::Stroke::new(1.8, egui::Color32::from_rgb(0, 230, 180)))
        .fill(-90.0)
        .name(t.spectrum_series);

    let freq_short = t.tooltip_freq_short;
    let level_short = t.tooltip_level_short;
    ui.scope(|ui| {
        ui.visuals_mut().widgets.noninteractive.bg_stroke = egui::Stroke::new(
            0.5,
            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 16),
        );

        let _ = Plot::new("spectrum")
            .include_x(log_min)
            .include_x(log_max)
            .include_y(-90.0)
            .include_y(0.0)
            .height(143.0)
            .allow_drag(false)
            .allow_zoom(false)
            .allow_scroll(false)
            .allow_boxed_zoom(false)
            .allow_double_click_reset(false)
            .x_axis_formatter(log_freq_axis_formatter)
            .x_grid_spacer(log_freq_grid_spacer)
            .label_formatter(move |_name, val| {
                let freq = 10.0_f64.powf(val.x);
                format!(
                    "{freq_short}: {freq:.0} Hz\n{level_short}: {:+.1} dBFS",
                    val.y
                )
            })
            .show(ui, |plot_ui| {
                plot_ui.set_auto_bounds(egui::Vec2b::FALSE);
                plot_ui.set_plot_bounds(egui_plot::PlotBounds::from_min_max(
                    [log_min, -90.0],
                    [log_max, 0.0],
                ));
                plot_ui.line(bar_chart);
                if let Some((peak_pts, alpha)) = peak_overlay {
                    let peak_color = egui::Color32::from_rgba_unmultiplied(0, 230, 180, alpha);
                    plot_ui.line(
                        Line::new(peak_pts)
                            .color(peak_color)
                            .stroke(egui::Stroke::new(1.1, peak_color))
                            .style(LineStyle::Dotted { spacing: 4.0 }),
                    );
                }
            });
    });
}

fn build_spectrum_bars(
    spectrum: &[[f64; 2]],
    num_bars: usize,
    log_min: f64,
    log_max: f64,
) -> Vec<[f64; 2]> {
    let mut bars = Vec::with_capacity(num_bars);
    for i in 0..num_bars {
        let ratio = if num_bars == 1 {
            0.5_f64
        } else {
            i as f64 / (num_bars - 1) as f64
        };
        let log_freq = log_min + ratio * (log_max - log_min);
        let mag_db = if spectrum.is_empty() {
            -90.0
        } else {
            interpolate_spectrum_db(spectrum, 10.0_f64.powf(log_freq)).clamp(-90.0, 0.0)
        };
        bars.push([log_freq, mag_db]);
    }
    bars
}

fn interpolate_spectrum_db(spectrum: &[[f64; 2]], target_freq: f64) -> f64 {
    let (lower_idx, upper_idx) = if spectrum.len() > 1 {
        let idx = spectrum.partition_point(|pt| pt[0] < target_freq);
        if idx == 0 {
            (0, 1)
        } else if idx >= spectrum.len() {
            (spectrum.len() - 1, spectrum.len() - 1)
        } else {
            (idx - 1, idx)
        }
    } else {
        (0, 0)
    };

    let lo = spectrum[lower_idx];
    let hi = spectrum[upper_idx];
    if lo[0] == hi[0] {
        lo[1]
    } else {
        let frac = (target_freq - lo[0]) / (hi[0] - lo[0]);
        lo[1] + frac * (hi[1] - lo[1])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_peak_hold_captures_and_holds() {
        let mut sp = SpectrumPeakHold::default();
        let bars = vec![[0.0, -20.0], [1.0, -30.0]];
        let out = sp.update(&bars, 0.016);
        assert!((out[0][1] - (-20.0)).abs() < 1e-9);
        assert!((out[1][1] - (-30.0)).abs() < 1e-9);

        let bars2 = vec![[0.0, -25.0], [1.0, -35.0]];
        let out2 = sp.update(&bars2, 0.016);
        assert!((out2[0][1] - (-20.0)).abs() < 1e-9);
        assert!((out2[1][1] - (-30.0)).abs() < 1e-9);
    }

    #[test]
    fn test_peak_hold_decays_and_fades_out() {
        let mut sp = SpectrumPeakHold::default();
        let bars = vec![[0.0, -20.0]];
        sp.update(&bars, 0.016);

        let low = vec![[0.0, -80.0]];
        for _ in 0..350 {
            sp.update(&low, 0.016);
        }
        assert!(sp.peaks_db[0] < -20.0);
        assert!(sp.fade_alpha < 0.01);
        assert_eq!(sp.alpha_u8(), 0);
    }

    #[test]
    fn test_peak_hold_speed_off_and_fast_vs_slow() {
        let mut off = SpectrumPeakHold {
            speed: PeakHoldSpeed::Off,
            ..Default::default()
        };
        let out = off.update(&[[0.0, -10.0]], 0.016);
        assert!(out.is_empty());
        assert_eq!(off.alpha_u8(), 0);

        let mut fast = SpectrumPeakHold {
            speed: PeakHoldSpeed::Fast,
            ..Default::default()
        };
        let mut slow = SpectrumPeakHold {
            speed: PeakHoldSpeed::Slow,
            ..Default::default()
        };
        fast.update(&[[0.0, -10.0]], 0.016);
        slow.update(&[[0.0, -10.0]], 0.016);

        let quiet = [[0.0, -80.0]];
        for _ in 0..40 {
            fast.update(&quiet, 0.02);
            slow.update(&quiet, 0.02);
        }
        assert!(fast.peaks_db[0] < slow.peaks_db[0]);
    }
}
