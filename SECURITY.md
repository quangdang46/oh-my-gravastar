# Security policy

## Reporting a vulnerability

Please report security issues privately via GitHub's
[private vulnerability reporting](https://github.com/quangdang46/oh-my-gravastar/security/advisories/new)
for this repository, rather than a public issue. Include the `omg`
version (`omg --version`), OS, device model/connection, and a minimal
reproduction. **Never include GitHub tokens, device serial numbers,
or raw HID paths** — `omg diagnose` output is designed to be safe to
share and is usually enough for device-identification problems.

## What counts as a security issue here

`omg` writes to keyboards and mice over reverse-engineered protocols,
so the safety contract is part of the security surface. Reports we
especially want:

- a write path that sends bytes without `--yes` (or without the
  `config apply` plan-hash approval), or that bypasses the
  unknown-model gate;
- a whole-table write that proceeds on a short/failed/unknown-tag
  base read, or that defaults unknown values instead of preserving
  them byte-identical;
- any way to reach a blacklisted command (factory reset, firmware
  update, wipe, pairing, bootloader ranges — see AGENTS.md);
- serial numbers, tokens or credentials leaking into logs/JSON;
- path traversal or unsafe file handling in profile/plan/config
  import, snapshots or rollback;
- a stream path that can wedge a device (rate, restore-on-signal,
  unchanged-frame handling).

## Supported versions

Only the latest release (and `main`) receive fixes. There are no
backports; please upgrade before reporting if you can.

## Dependencies

Dependabot proposes weekly cargo/npm/GitHub-Actions updates and CI
runs `cargo audit`. Release binaries are currently **unsigned**;
verify downloads against the published `SHA256SUMS-*.txt` files.
