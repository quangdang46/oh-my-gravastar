# omg: oh-my-gravastar

<div align="center">
  <img src="docs/demo-music-lighting.webp" alt="omg drives per-key music-reactive lighting on a GravaStar keyboard">
</div>

*Demo: per-key RGB lighting driven by live music (`omg kb916 light music`) — keys flash on the beat and go dark between hits.*

<div align="center">

![Platform](https://img.shields.io/badge/platform-macOS%20%7C%20Linux%20%7C%20Windows-lightgrey.svg)
![Rust](https://img.shields.io/badge/Rust-1.85%2B-orange.svg)
![License](https://img.shields.io/badge/license-MIT-blue.svg)
[![CI](https://github.com/quangdang46/oh-my-gravastar/actions/workflows/ci.yml/badge.svg)](https://github.com/quangdang46/oh-my-gravastar/actions/workflows/ci.yml)

</div>

**Configure GravaStar keyboards and mice from a local CLI, with JSON output for scripts and agents.** `omg` reads device state by default. Mutations require explicit approval and are verified by read-back where the protocol allows it.

```sh
git clone https://github.com/quangdang46/oh-my-gravastar.git
cd oh-my-gravastar
cargo install --path crates/omg
```

## Agent quickstart

`omg` exposes JSON commands for discovery, inspection, configuration planning, and device reads. Start with read-only commands; `config apply` prints its plan and approval hash before it can write.

```sh
omg devices --json
omg probe --json
omg kb916 info --json
omg kb916 light get --json
omg config schema
omg config get > current.json
omg config validate desired.json
omg config apply desired.json
omg config apply desired.json --yes --approve <plan_hash>
```

The final command is a write. Use only the `plan_hash` printed by the preceding dry run. Do not launch a bare interactive TUI from an agent session. Use the JSON CLI instead.

| Agent contract | Behavior |
| --- | --- |
| Data | `--json` output goes to stdout |
| Errors | Failures are written to stderr; command results go to stdout |
| Exit status | `0` success, `1` command error or differences, `2` no device, `3` unsupported |
| Writes | Require `--yes`; `config apply` also requires `--approve <plan_hash>` |
| Device selection | `--device` accepts a HID path, VID:PID, or a unique product/manufacturer substring |

For project-specific agent rules, read [AGENTS.md](AGENTS.md). It defines the protocol safety contract, opaque-value handling, and hardware verification requirements.

## What it does

### The problem

Device setup often lives behind vendor applications and protocol-specific screens. That makes repeatable backups, scripted inspection, and configuration review awkward. A full-table write is also risky when a device returns a short read or an unknown key tag.

### The solution

`omg` provides one Rust CLI for GravaStar K1/K98 keyboards, HE keyboards, and Compx mice. It can read state as JSON, validate desired-state documents offline, preview supported writes, back up before profile imports, and check mutations with device read-back. The companion WebHID PWA provides a browser-based configuration surface.

### Why `omg`

| Need | What `omg` provides |
| --- | --- |
| Inspect devices | `omg devices --json` and `omg probe --json` |
| Drive from scripts | JSON output and a per-command schema via `omg cli-schema` |
| Review before writing | `--yes` gates mutations; `config apply` binds approval to a preview hash |
| Preserve device state | Whole-table edits require a valid base; unknown key tags remain opaque |
| Confirm writes | Mutations use read-back verification where supported |
| Move settings | `omg profile export` and supported profile imports |
| Check configs offline | `omg config validate <file>` uses the shared JSON Schema |
| Inspect analog travel | `omg kb travel-matrix --json` reads SparkPlayJoy data without a write path |

### Design principles

| Principle | How it appears in the CLI |
| --- | --- |
| Read first | Device commands inspect state without changing it |
| Require approval | Writes need `--yes`; config apply also binds approval to a dry-run hash |
| Preserve unknown state | Unknown tags remain opaque and whole-table edits require a trustworthy base |
| Verify changes | The CLI reads values back after mutations where the protocol supports it |

### How it compares

| Tool | Interface and scope | Choose it when |
| --- | --- | --- |
| `omg` | Rust CLI and WebHID PWA; K1/K98, HE keyboard, and Compx mouse paths | You need repeatable reads, JSON, configuration plans, or supported writes with safety checks |
| GravaStar Web HubX | Vendor browser app using WebHID for supported devices; see [the protocol notes](docs/plan.md#1a-mercury-k1--k1-pro--k98-pro--mechanical-tri-mode-this-users-kb) | You want the vendor's browser workflow and can use a supported browser/device connection |
| `orbit-gravastar` | Rust configurator and upstream protocol reference for HE keyboards and Compx mice | You are working with those upstream device paths; this project ports protocol logic and adds the K1/K98 `khub916` path |

`omg` is an independent project, not a replacement for the vendor's official configurator. Device and feature support differs by model and protocol; check the table below before relying on a write path.

## Quick example

These commands are read-only unless marked as a write. A connected device is required for hardware reads.

```sh
omg devices --json                         # list supported devices that are connected
omg probe --deep --json                    # inspect devices, including a SparkPlayJoy travel read
omg kb916 info --json                      # read K1/K98 wired device information
omg kb916 keys --layer 1 --json             # read a K1/K98 keymap layer
omg kb916 light get --json                 # decode current lighting settings
omg kb travel-matrix --json                # read the HE keyboard analog matrix
omg config get > current.json              # export readable device state (khub916/compx/he-v2) as desired-state JSON
omg config validate desired.json           # validate a desired-state file offline
omg config apply desired.json              # print a plan and approval hash, no writes
omg config apply desired.json --yes --approve <plan_hash>  # apply the approved plan
omg profile export backup.json             # export connected device settings
```

## Supported devices and verification

“Implemented” means the code path exists. It does not imply live verification on every model. Synthetic tests use captured or generated packets through mock links. See each linked protocol document for details.

| Device family | CLI surface | Current evidence and limits |
| --- | --- | --- |
| Mercury K1 / K1 Pro / K1 Lite / K98 Pro / NP series, wired USB | `omg kb916` | Reads and selected writes are live-verified on a K1 Pro. Screen writes are unavailable. See [khub916 protocol notes](docs/protocol-khub916.md). |
| K1/K98 wireless dongle | None for normal use | Transport code exists, but no hardware verification. |
| Mercury HE keyboards, including V60/V75 variants | `omg kb` | Protocol and CLI paths are implemented and tested; live verification on HE hardware is pending. See [HE protocol notes](docs/protocol-he-v2.md). |
| HE analog interface, SparkPlayJoy 6×21 | `omg kb travel-matrix` | Read-only implementation; live board verification is pending. See [SparkPlayJoy protocol notes](docs/protocol-sparkplayjoy.md). |
| Mercury M/X mice with Compx chipset | `omg mouse` | Protocol and config paths are implemented and tested; live mouse verification is pending. See [Compx mouse protocol notes](docs/protocol-compx-mouse.md). |

`omg devices` reports detected supported HID devices. Use `--device <selector>` to choose a device explicitly when more than one matches.

## Install and build

Release archives for Linux, macOS and Windows (plus a Windows
per-user installer) are built by the tag-driven release workflow and
attached to draft GitHub Releases with `SHA256SUMS-*.txt` checksums;
binaries are currently unsigned, so verify the checksum. Each archive
contains the `omg` binary, license, this README, platform notes, the
Linux udev rules, examples, shell completions and man pages.

Nix/NixOS: `nix build`, `nix run . -- --help`, or enable the module
(`programs.oh-my-gravastar.enable = true;`) for the CLI + udev rules.
The flake has no committed `flake.lock` yet and is build-unverified.

Or install from a checkout with Rust 1.85 or newer:

```sh
git clone https://github.com/quangdang46/oh-my-gravastar.git
cd oh-my-gravastar
cargo install --path crates/omg
```

To build without installing into `PATH`:

```sh
cargo build --release -p omg
./target/release/omg --help
```

On Ubuntu, CI installs the native libraries used by the Rust workspace before building:

```sh
sudo apt-get update
sudo apt-get install -y libudev-dev libasound2-dev pkg-config
```

The HID backend and OS-specific permissions vary. Read [Platform notes](docs/platforms.md) before connecting a device.

## Command reference

Run `omg --help` or append `--help` to any command for its options. The main surfaces are:

| Command | Use |
| --- | --- |
| `omg devices` | List detected GravaStar devices |
| `omg diagnose` | Enumerate every HID collection with a supported/unsupported/near-miss verdict; opens nothing, omits paths/serials. `--device VID:PID` filters, `--output FILE` saves the report |
| `omg probe` | Run a read-only diagnostic probe; `--deep` adds a SparkPlayJoy read |
| `omg kb` | Read and configure Mercury HE keyboards |
| `omg kb916` | Read and configure supported wired K1/K98 devices |
| `omg mouse` | Read and configure supported Compx mice |
| `omg profile` | Backup/restore snapshot export/import as schema-v1 JSON (not the config language) |
| `omg config` | Primary config surface: get, validate, diff, verify, plan, and apply desired-state JSON |
| `omg plan` | Create, validate, apply, and roll back multi-step plans |
| `omg cli-schema` | Print the JSON schema for a command's arguments and output |
| `omg device` | Inspect device catalogs, capabilities, and connection status |
| `omg completions <shell>` | Print shell completions (bash/zsh/fish/powershell/elvish), offline |
| `omg man [--output DIR]` | Print or write man pages generated from the CLI, offline |
| `omg mcp-manifest` | Print the MCP-style tool manifest generated from `cli-schema`, offline |

| `omg runtime` | Start/stop live lighting sessions; `runtime foreground` per-app lighting profiles |

Global stream safety flags: `--flash-limit <units/s>` caps
whole-board mean-luminance slew on cmd-8 streams (photosensitivity
guard), and `--reduced-motion` is the conservative preset.

### Device selection

`--device` accepts a HID path, a VID:PID selector, or a unique case-insensitive substring of the product or manufacturer string. Hex IDs may include `0x`; all-digit values are treated as decimal. If exactly one supported device matches, `omg` selects it automatically.

```sh
omg devices --json
omg kb916 info --device 0x258A:0x010C --json
omg probe --device "Gaming Keyboard" --json
```

### Desired-state configuration

`omg config` is the primary configuration surface (decision recorded in
[docs/README.md](docs/README.md)): declarative desired state with offline
validation, diff/verify, and plan-hash-approved apply. `omg profile`
below is the backup/restore snapshot surface, not a second config
language.

The `config` workflow uses [the shared device-config schema](docs/device-config-schema.md) and `schemas/device-config.schema.json`. It keeps validation separate from hardware access:

```sh
omg config schema                         # print the Draft 2020-12 schema
omg config get > current.json             # read supported state from a connected config-capable device
omg config validate desired.json          # validate locally; no HID access
omg config diff desired.json              # compare the document with live state
omg config verify desired.json             # validate coverage and compare with live state
omg config apply desired.json              # dry run: plan plus plan_hash, no writes
omg config apply desired.json --yes --approve <plan_hash>
omg config rollback <snapshot-id> --yes   # restore the saved pre-apply snapshot
```

`config apply` writes only sections with implemented support (khub916 incl. `advanced_keys`, compx settings/lighting patch+replace, he-v2 settings/lighting/perf; he-v2 keymap stays `not_applied`). It reports unsupported sections as `not_applied`. Before the first write, it saves a rollback snapshot. The approval hash must match the dry-run plan. `config get`, `diff`, and `verify` dispatch by protocol (khub916/compx/he-v2).

### Keyboard and mouse examples

The HE keyboard commands below require a supported HE device. A write example is shown with `--yes` so it cannot be mistaken for a read-only operation.

```sh
omg kb info --json
omg kb layout --json
omg kb live 1 --json
omg kb perf get 1 2 --json
omg kb light get 0 --json
omg kb travel-matrix --watch
omg kb keys set 1 2 0x1E --yes --json
```

K1/K98 wired commands include keymap, lighting, macro, and diagnostics surfaces:

```sh
omg kb916 info --json
omg kb916 keys --layer 1 --json
omg kb916 profile get --json
omg kb916 light get --json
omg kb916 macro list --json
omg kb916 doctor fn --json
omg kb916 light gif anim.gif --yes
omg kb916 light music --yes
omg kb916 light effect validate examples/effect-composition.json --json  # offline
omg kb916 light effect play examples/effect-composition.json --yes
omg kb916 light script validate examples/effect-script.rhai --json  # offline, sandboxed Rhai
omg kb916 light script play examples/effect-script.rhai --yes       # hot reload on edit
omg runtime foreground --config examples/foreground-profiles.json          # plan only
omg runtime foreground --config examples/foreground-profiles.json --yes    # per-app lighting
```

Scriptable effects ([docs/effect-scripts.md](docs/effect-scripts.md)) run in a
sandboxed Rhai engine — no filesystem/network/process/import/eval/print access,
hard operation limits, exactly-126-RGB output validated fail-closed; a runtime
error stops the stream and restores lighting. Foreground profiles
([docs/foreground-profiles.md](docs/foreground-profiles.md)) match the frontmost
app's executable exactly (Windows/X11/macOS; Wayland unsupported) with debounced
switching between compositions/scripts. Both are synthetic-tested only, not
live-verified on hardware.

Compx mouse examples:

```sh
omg mouse info --json
omg mouse battery --json
omg mouse config --json
omg mouse set polling 1000 --yes --json
```

Use each command's `--help` for complete arguments. Image and music lighting streams are long-lived writes. They require `--yes`, restore the previous lighting state on normal exit or Ctrl-C, and must not be force-killed. See the incident guidance in [AGENTS.md](AGENTS.md) before using these paths.

### Profiles (backup / restore snapshots)

Profiles capture raw readable state for backup and section-wise restore;
for editing settings declaratively use `omg config` above.

```sh
omg profile export backup.json
omg profile export backup.json --full
omg profile import backup.json --dry-run
omg profile import backup.json --yes
```

Profile import validates the document, matches the device by protocol and identity fields, saves a complete pre-import backup, then applies supported changes section-by-section with read-back verification. khub916 wired entries restore keymap layers 0-3, the profile blob, custom colours and — from a `--full` export — light data, the macro region and adv-key history; system keymap args 4-7 are compared but never written, malformed or opaque sections abort that section and report partial (exit 1), and an unknown-UUID board needs `--allow-unknown-model` in addition to `--yes`. khub916 wireless/screen and SparkPlayJoy entries are skipped as unsupported (exit 3 when nothing else applies).

## Safety model

The write safeguards are enforced in code. They are not a substitute for checking the exact device and planned change.

| Rule | What the CLI does |
| --- | --- |
| Opt-in writes | Mutations require `--yes`; desired-state apply also requires its dry-run approval hash |
| Read-back | Mutations verify by reading values back where the device protocol allows it |
| Range checks | Performance values, palette indices, and writable mouse flash ranges are validated before sending |
| Trustworthy base | Full-table edits stop if the initial read is empty, short, failed, or contains values that cannot safely be edited |
| Unknown values | Unknown keymap tags remain opaque and byte-preserved; they are not offered as editable values |
| Blacklisted commands | Dangerous reset, firmware, pairing, RF, bootloader, and unsupported khub916 writes are not implemented |
| Device privacy | Serial numbers are not emitted in normal output |

`kb polling set` is a documented verification exception: the keyboard restarts and may leave the bus before read-back. The CLI reports that result as unverified instead of treating it as a verified write.

## Architecture

The workspace keeps device discovery separate from protocol commands. Protocol crates accept injected links so packet tests do not need a live keyboard or mouse.

| Crate | Responsibility |
| --- | --- |
| `omg-hid` | HID discovery, device identity, and link transport |
| `omg-proto-he` | HE keyboard v2 protocol |
| `omg-proto-khub916` | K1/K98 wired protocol and documented wireless transport path |
| `omg-proto-mouse` | Compx mouse protocol |
| `omg-proto-sparkplayjoy` | Read-only 6×21 analog protocol |
| `omg-model` | Key labels, layouts, and model data |
| `omg-music` | Audio analysis and lighting frames for the CLI runtime |
| `omg` | CLI, JSON output, plans, profiles, and device workflows |
| `omg-tui` | Separate terminal interface crate; **frozen**, not at CLI parity (see Limitations) |
| `web/` | Vite/WebHID PWA with confirmation and snapshot safeguards |

The dependency direction is `omg` → protocol/model crates → `omg-hid`. The HID crate does not issue protocol commands. See [AGENTS.md](AGENTS.md) for the full layout and rules.

## Platform notes

| OS | HID path | Notes |
| --- | --- | --- |
| macOS | hidapi / IOHIDManager | Terminal or app permissions may be required; details in [docs/platforms.md](docs/platforms.md). |
| Linux | hidraw | A udev `uaccess` rule is recommended for non-root access. |
| Windows | HIDClass through hidapi | No vendor driver is required for the documented device paths. |

The web PWA uses WebHID and therefore requires a supported Chromium-based browser. Native CLI access and browser access use separate permission systems.

## Troubleshooting

| Symptom | Likely cause | What to try |
| --- | --- | --- |
| `omg devices` finds nothing | Device permission, cable, interface, or unsupported model | Check the USB connection and [OS permission notes](docs/platforms.md); run `omg diagnose --output diagnose.txt` and see "Reporting an unsupported variant" below; run `omg probe --json` after discovery works |
| A write stops before sending | Missing `--yes`, invalid range, unsupported command, or unsafe table base | Read the error, inspect the current state, and do not replace an unreadable table with defaults |
| `config apply` says approval is missing or stale | The submitted hash does not match the current dry-run plan | Re-run `omg config apply <file>`, review the new plan, and approve its exact hash |
| A write is reported unverified | The device restarted or its protocol does not provide a usable read-back | Treat the result as unverified; do not claim the value persisted |
| A K1/K98 wireless device is unsupported | Wireless transport lacks live hardware verification | Connect a supported wired device; wireless verification is still pending |
| WebHID cannot connect | Browser or OS does not expose the selected HID interface | Use a supported Chromium browser and review the Web PWA's connection state |
| A stream was interrupted forcefully | The lighting restore handler may not have run | Do not force-kill stream commands; if state looks wrong, follow the recovery notes in [AGENTS.md](AGENTS.md) |

## Reporting an unsupported variant

If your board is not detected, or `omg` says it is unsupported, run:

```sh
omg diagnose --output diagnose.txt
# or, if you know the USB identity (hex VID:PID):
omg diagnose --device 258a:010c --output diagnose.txt
```

`diagnose` is enumeration-only: it lists every HID collection the OS
exposes with a supported / unsupported / near-miss / unknown verdict,
opens no device handle, and sends no protocol commands — so it is safe
to run on hardware `omg` does not understand yet, and it never tries to
identify a board by writing to it. The report omits HID paths and
serial numbers by design; product/manufacturer strings, VID:PID, usage
page/usage, interface and release numbers are included because those
are what identify a variant. Attach `diagnose.txt` (or the `--json`
output) to your issue, along with the exact model name, how it is
connected (wired USB or 2.4 GHz receiver), and your OS. Exit status:
`0` a supported collection matched, `2` no matching device, `3` matched
only unsupported/near-miss collections. The report file is written
even when nothing matches.

## Limitations

- K1/K98 screen writes and unsupported khub916 mutations remain unavailable.
- K1/K98 wireless transport has no live hardware verification.
- HE keyboard and Compx mouse paths need live hardware verification on their target devices.
- SparkPlayJoy support is read-only; live verification on a V75-family board is pending.
- Profile import support differs by protocol. khub916 wired import is section-wise: system keymap args 4-7 are never written (a differing system layer reports partial), a non-`--full` export cannot restore light data/macros/adv history, and cmd-18 adv-history persistence is unconfirmed on K1 Pro, so an unverified adv section reports partial. khub916 wireless/screen and SparkPlayJoy entries are skipped.
- `omg-tui` is frozen: it builds and is covered by workspace checks,
  but new features land in the CLI/PWA first and parity is not
  maintained. Agent workflows should use the CLI. See
  [CONTRIBUTING.md](CONTRIBUTING.md) for the TUI decision.
- The WebHID PWA requires browser support and does not replace native HID permissions.

Hardware claims in this README distinguish code-verified, synthetic-tested, and live-verified behavior. Consult the linked protocol documents for evidence details.

## FAQ

### Does `omg` write settings automatically?

No. Read commands do not write. Mutations require `--yes`; `config apply` also requires the hash from a dry run.

### Can an agent use `omg` without a connected device?

Yes for offline commands such as `omg config schema`, `omg config validate`, and `omg cli-schema`. Device reads and writes require a supported connected device.

### Does `--json` work for every command?

Data-emitting commands support `--json`. `omg cli-schema` always emits JSON. Use `omg <command> --help` to check command-specific flags.

### Can I restore an exported profile on any GravaStar device?

No. Import support depends on the protocol and implemented write paths. khub916 wired, HE and mouse profiles import; khub916 wireless/screen and SparkPlayJoy entries are skipped as unsupported.

### Is K1/K98 wireless supported?

The transport code exists, but it has not been verified on wireless hardware. The verified K1 Pro path is wired USB.

### Which devices have been tested live?

Selected K1 Pro reads and writes, plus one still-image and check-pattern LED run, have live verification. HE keyboards, SparkPlayJoy travel, and Compx mouse behavior still need hardware verification. See the protocol documents for details.

## Development

Run the same checks used by CI from the repository root:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
python -m pip install -r schemas/requirements.txt
python schemas/test_schema.py
npm --prefix web ci
npm --prefix web run build
npm --prefix web test
npm --prefix web run smoke
python3 scripts/docs-check.py
```

The CI workflow is [`.github/workflows/ci.yml`](.github/workflows/ci.yml). Protocol behavior should be tested with captured or synthetic packets through mock links, not a live device. Read [docs/README.md](docs/README.md) (which doc wins per topic), [docs/plan.md](docs/plan.md) and [AGENTS.md](AGENTS.md) before changing device behavior. Docs edits must pass `python3 scripts/docs-check.py`.

## Project notes

`omg` is not affiliated with GravaStar. “GravaStar” is a trademark of its owner. This project reimplements documented or publicly observable device protocols and does not redistribute vendor software, firmware, or artwork.
