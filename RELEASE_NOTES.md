# Equaform-8 v1.4.0 ("Lookahead Limiter & Precision Workflow")

## New Features

- **RT-Safe Lookahead Brickwall Limiter**: Stereo-linked 5 ms lookahead brickwall limiter (`Pre-Gain` `-24..+24 dB`, `Threshold` `-30..0 dB`, `Ceiling` `-24..0 dB`) with `O(1)` monotonic deque peak detection, click-free crossfade, DAW PDC latency reporting (`CLAP_EXT_LATENCY` bridged to VST3 and AUv2), **65** automatable parameters, and full `EN`/`FR`/`DE`/`ES` localization.
- **Continuous EQ Zoom & Gain Range Refinement**: Continuous EQ plot zoom and output/band gain range capped at `+6 dB`.
- **Spectrum Peak-Hold Fade-Out & Decay Speed Selector**: Smooth spectrum peak-hold fade-out with selectable decay speed (`Off`, `Fast`, `Med`, `Slow`) across `EN`, `FR`, `DE`, and `ES`.

## Improvements & Hardening

- **Zero-Allocation `SpectrumPeakHold::update`**: Reuses a pre-allocated scratch buffer in the GUI spectrum analyzer.
- **Fixed `1180×485` Standalone Window**: Locks standalone window dimensions to `1180×485` matching the DAW plugin editors.
- **macOS Standalone Audio & TCC Hardening**: Pre-flights macOS Microphone TCC authorization before opening CPAL streams, prevents output-switch mute lockups, surfaces missing HAL driver diagnostics cleanly across `EN`/`FR`/`DE`/`ES`, and provides a complete macOS uninstaller (`Uninstall-Equaform-Plugins.command`).
- **Supply-Chain CI Hardening**: Pins all third-party GitHub Actions to immutable 40-character commit SHAs across all workflows.
- **Maturity & Verification (`9.8 / 10`)**: **594** workspace tests passing, **92.45%** core line coverage (`92.96%` regions), `0` clippy warnings, and `cargo deny` clean.

## Installation

| File | Description |
|------|-------------|
| `Equaform-8-v1.4.0.dmg` | macOS installer (AUv2, VST3, CLAP plugins + `Equaform-8.app` standalone + 15 factory presets, Apple Silicon) |
| `Equaform-8-v1.4.0.dmg.sha256` | SHA-256 checksum for the macOS DMG |
| `Equaform-8-Plugins-Windows-v1.4.0.exe` | Windows x64 installer (VST3, CLAP plugins + 15 factory presets) |
| `Equaform-8-Plugins-Windows-v1.4.0.exe.sha256` | SHA-256 checksum for the Windows installer |

**Requirements:** macOS 12.0+ (Apple Silicon) or Windows 10/11 (x64).

```bash
# Verify macOS download integrity
shasum -a 256 -c Equaform-8-v1.4.0.dmg.sha256
```

## Notes

`v1.4.0` is 100% backward-compatible with `v1.0.0`, `v1.1.0`, `v1.1.1`, `v1.2.0`, and `v1.3.0` presets and DAW project states (new limiter parameters default to disabled/`0.0 dB` when absent from legacy states).
