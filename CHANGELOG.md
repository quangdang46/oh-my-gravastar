# Changelog

All notable changes to oh-my-gravastar are documented here.
Format follows [Keep a Changelog](https://keepachangelog.com/);
versions follow the workspace version in `Cargo.toml`.

## [Unreleased]

### Added

- `omg diagnose`: enumeration-only diagnostics for
  unsupported/unknown variants (no handle opened, no path/serial in
  the report), plus an unsupported-device issue template.
- Effect compositions: ParamSpec registry, layered/keyframe JSON
  with blend/opacity/mask/ease, channel-gain colour balance, offline
  `kb916 light effect validate|render|list|play`.
- Desired-state config completeness for Compx mouse, khub916
  adv-keys and HE v2; section-wise verified khub916 whole-profile
  import.
- Release packaging: tag-driven release workflow (Linux/macOS/
  Windows archives, SHA256SUMS, draft release, packaged-binary
  smoke), Windows per-user installer, Nix flake + NixOS module,
  `packaging/70-gravastar.rules` udev rules.
- `omg completions <shell>`, `omg man [--output DIR]`, and
  `omg mcp-manifest` (committed copy: `docs/mcp-manifest.json`).
- Photosensitivity flash limiter for cmd-8 streams:
  `--flash-limit <units/s>` / `--reduced-motion`.
- Runnable `examples/` (desired-state, lighting, effect
  composition), validated by tests.
- CONTRIBUTING.md, SECURITY.md, dependabot, MSRV (1.85) and
  `cargo audit` CI jobs.

### Changed

- cmd-8 streaming is hard-capped at 30 fps (was: warning above 30,
  allowed up to 240).
- Profile/config writes are fail-closed: the blob must be exactly
  128 bytes ending `5A A5` before any packet is sent.
- CI runs with `contents: read`; only the release workflow can write.

### Fixed

- Honest `verified` reporting across reset/profile/plan/config
  paths; rollback snapshots are atomic and taken before writes.
- Trustworthy read-modify-write bases: no short-base zero-padding,
  strict macro parsing, HE short-reply errors.
- Runtime sessions restore lighting on SIGTERM and panic; atomic
  state writes; reply authentication for mouse writes.
- Stream frame suppression, config-repaint settle, unknown-UUID
  write gate, wireless chunk pacing with no whole-write resend.
- `--dry-run` never mutates; exit-code/JSON contract hardening.

### Known limitations

- khub916 wireless, HE, Compx mouse and SparkPlayJoy paths still
  need live hardware verification (synthetic-tested only).
- Release binaries are unsigned; the Nix flake and Windows installer
  are not yet verified on their native platforms.
- `omg-tui` is frozen and not at CLI parity.
