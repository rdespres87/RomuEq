# Equaform-8 (RomuEq) - Agent Handoff

Date: 2026-12-07 | Branch: `main` (ahead of `origin/main`) | Workspace: 9-crate Rust

## Current State

- `v1.1.1` ("Reliability & Polish") is published on GitHub Releases (`c468823`).
- `v1.2.0` ("Musical Control & Workflow") is complete locally (maturity audit **9.4/10**, **0 P0s, 0 P1s**):
  - Dual-mode Auto-Gain (`Perceptual` & musical `HeadroomSafe` Anti-Clip, 60 DAW params, `67b3d5f`)
  - `WgpuSurfaceConfig` refactor eliminating the last `#[allow(clippy::too_many_arguments)]` (`9b34825`)
  - Bounded 64-step Undo/Redo stack (`Cmd/Ctrl+Z`, `Cmd/Ctrl+Shift+Z`/`Ctrl+Y`, gesture coalescing, Bypass/Solo excluded) + tofu glyph fixes (`88b40a7`, `fdcb42c`)
  - Monolith splits: `equaform-plugin/src/processor.rs` & `equaform-gui/src/standalone/engine_client.rs` (100% prod files < 1,000 LOC, `fdd74bc`)
  - P2 cleanup: 0 stale comment refs, `~/.equaform` docstrings, atomic PID-scoped `.pkg` write with escaping & readiness polling (`3e9f3e0`)
- `v1.3.0` ("Linear-Phase FIR EQ") is implemented and verified locally (`565` tests passed, `92.12%` core line coverage, `auval` PASS):
  - 3-mode `ProcessingMode` (`Zero Latency` 0 smp, `Linear Low` 2048 taps / 1024 smp, `Linear High` 4096 taps / 2048 smp)
  - Zero-alloc UPOLS stereo/M-S convolver (`equaform-dsp/src/linear_phase/`) + latency-aligned dry bypass & 10 ms mode crossfade (`equaform-engine`)
  - 61 DAW params (`ParamId(4)` `Processing Mode`) + `CLAP_EXT_LATENCY` PDC reporting (`equaform-plugin`)
  - Master bar 3-mode selector, live latency tooltips, Undo/Redo, A/B Compare, EN/FR/DE/ES i18n, and `README.md` diagram
- `v1.4.1` ("macOS Audio & Installer Hardening") is ready for release (maturity audit **9.8/10**, **0 P0s/P1s/P2s**): macOS HAL/TCC/uninstaller hardening (`f0158cb`), `README.md` CoreAudio troubleshooting (`b66fefc`), GA packaging branding, `cargo fmt` CI fix, and `v1.4.1` version bump.
- Unstaged artifact `crates/equaform-standalone/resources/EquaformDriver.pkg` may appear after `cargo test`; keep unstaged.

## Verified Metrics

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | PASS |
| `cargo clippy --workspace --all-targets -- -D warnings -D clippy::undocumented_unsafe_blocks` | 0 warnings |
| `cargo test --workspace` | 594 passed, 0 failed, 2 ignored |
| `cargo deny check` | PASS (`advisories/bans/licenses/sources ok`) |
| `cargo llvm-cov` (core crates) | 92.06% lines / 92.72% regions (>= 90% CI gate) |
| `cargo check --target x86_64-pc-windows-msvc -p equaform-plugin` | PASS |
| `auval -v aufx Eqf8 Eqfm` | `AU VALIDATION SUCCEEDED` |

## Operational Invariants

- **Gate A (commit):** Stage, verify, commit locally. Never auto-push.
- **Gate B (push):** Push only on explicit instruction to preserve CI runner quota.
- 100% English repository; no em-dashes in commit messages; zero ticket/phase/audit/ADR references in comments.
- Keep `EquaformDriver.pkg` unstaged; it is a build artifact, not source.

## Next Logical Actions

1. Rebuild macOS DMG (`./scripts/package-distribution-plugins.sh 1.4.1`) if distributing locally, commit `v1.4.1` release bump (`Gate A`), and push `main` + tag `v1.4.1` to `origin` (`Gate B`) to turn GitHub CI green and trigger `.github/workflows/release.yml`.
