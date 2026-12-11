# Testing

## Running

```sh
cargo test --workspace          # all unit + property tests
cargo test -p omg-proto-he      # one crate
cargo fmt --check               # formatting (enforced by CI)
cargo clippy --workspace --all-targets -- -D warnings
```

CI (`.github/workflows/ci.yml`) runs fmt, clippy and the test suite on
ubuntu-latest, macos-latest and windows-latest with the stable toolchain,
plus device-config JSON Schema, web (typecheck/build/tests/smoke/
smoke-he), MSRV (Rust 1.85), cargo-audit and docs-consistency
(`python3 scripts/docs-check.py`) jobs. Run the docs check locally after
editing any Markdown.

## Layout

- Unit tests live in `#[cfg(test)]` modules inside each crate's `src/`
  (e.g. `crates/proto-he/src/lib.rs`). Protocol crates keep their packet
  builders/parsers crate-private, so tests sit next to the code they cover.
- `mod prop_tests` in the model and proto-he/proto-mouse/
  proto-sparkplayjoy crates holds proptest properties: encode/decode
  roundtrips, bounds, and — most importantly — that every frame/payload
  parser is total (arbitrary bytes in, `Ok`/`Err` out, never a panic).
  `proto-khub916` has parsers/decoders but **no `prop_tests` yet — a
  coverage gap**, not an intentional exclusion; it is covered by mock-Link
  unit tests next to the code (packet builders, fail-closed profile
  validation, wireless reassembly).

## Fixtures

There is no captured-packet fixture directory yet (no `tests/` tree):
packet tests embed hex inline, and shared JSON fixtures live in
`schemas/fixtures/`. If captured packets are added, put them under the
owning crate (e.g. `crates/<crate>/tests/fixtures/<scenario>.hex`) and
reference them via `env!("CARGO_MANIFEST_DIR")` or `include_bytes!`.
