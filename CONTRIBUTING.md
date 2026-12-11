# Contributing to oh-my-gravastar

Thanks for helping. This project configures real hardware over
reverse-engineered protocols, so the bar is: **never guess bytes at a
device**. The rules below are the short version; [AGENTS.md](AGENTS.md)
and [docs/plan.md](docs/plan.md) are authoritative.

## Safety contract (non-negotiable)

1. **Read-only by default.** Every write requires `--yes` and prints
   the exact change first. `config apply` additionally requires
   `--approve <plan_hash>` from a dry run.
2. **Blacklisted commands stay unimplemented** (factory reset,
   firmware update, wipe, pairing, bootloader ranges — full list in
   AGENTS.md §Safety 2). Do not add them "behind a flag".
3. **Write → read-back verify**, and report `verified` honestly. A
   missing/unverified read-back is reported as unverified, never as
   success.
4. **Whole-table writes need a trustworthy base.** If a base read is
   short, empty, failed, or contains an unknown tag, abort — never
   substitute defaults or zeros. Unknown values are opaque and
   byte-preserved.
5. **No serial numbers, tokens or credentials** in logs, JSON,
   fixtures or issue reports. `omg diagnose` output is safe to share
   by design; raw HID paths are not.
6. **cmd-8 streams** are hard-capped at 30 fps, must restore the
   pre-stream lighting on Ctrl-C/SIGTERM, and must never be
   force-killed in tests or docs. See the incident log in AGENTS.md.

## Hardware verification levels

Every hardware claim in code, docs and PRs must state its level:

- **code-verified** — logic reviewed against a documented spec/vendor
  source, no test executed it;
- **synthetic-tested** — unit/mock tests with captured or generated
  packets (this is what CI proves);
- **live-verified** — run on real hardware; name the exact model,
  connection (wired/2.4 GHz) and what was observed (including typing
  during/after streaming for lighting changes).

Do not upgrade a claim's level without the corresponding evidence.
In particular, khub916 wireless, HE keyboards, Compx mice and
SparkPlayJoy still need live passes on their target devices.

## Reporting an unsupported device

Run `omg diagnose --output diagnose.txt` and attach it to the
"unsupported device" issue template. Never identify unknown hardware
by trying writes at it.

## Development

Rust 1.85+ (MSRV, enforced by the `msrv` CI job), edition 2021,
`unsafe_code = "forbid"` workspace-wide. On Ubuntu:
`sudo apt-get install -y libudev-dev libasound2-dev pkg-config`.
Nix users: `nix develop`.

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix web run build   # if you touched web/
npm --prefix web test
npm --prefix web run smoke
python3 scripts/docs-check.py   # if you touched docs/
```

Conventions that CI or tests will enforce:

- Every data command supports `--json`; exit codes are
  `0` ok / `1` error / `2` no device / `3` unsupported.
- A new leaf command needs a `cli-schema` entry (device family +
  output note in `crates/omg/src/schema.rs`), and
  `docs/mcp-manifest.json` must be regenerated
  (`omg mcp-manifest > docs/mcp-manifest.json`) — a test checks
  freshness.
- Examples in `examples/` are validated by tests; keep them runnable.
- Protocol specs live in `docs/protocol-*.md` with provenance. The
  vendor JS mirror under `docs/research/` is read-only reference.
- New device identities go in `crates/hid/src/devices.rs` with a
  comment citing the source, and `packaging/70-gravastar.rules` must
  stay in sync (a test asserts this).

## TUI status

`omg-tui` is **frozen**: it builds and is covered by workspace checks,
but it is not at parity with the CLI and new features land in the CLI
(and WebHID PWA) first. Bug fixes that keep it building are welcome;
parity work should start with an issue agreeing the scope, so the TUI
does not silently diverge from the CLI safety contract.

## Releases

Maintainer-only, tag-driven: bump `[workspace.package] version`,
update CHANGELOG.md, tag `v<version>`. The release workflow verifies
tag == version, builds Linux/macOS/Windows archives plus the Windows
per-user installer, smoke-tests each packaged binary offline, and
attaches everything with SHA256SUMS to a **draft** release for review.
Binaries are currently unsigned (no code-signing/notarization yet) —
say so in the release notes. The Nix flake has no committed
`flake.lock` yet; the first `nix build` generates it and that file
should be committed.
