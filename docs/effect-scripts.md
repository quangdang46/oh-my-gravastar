# Effect scripts — `omg kb916 light script` (Rhai)

User-authored lighting animations as sandboxed
[Rhai](https://rhai.rs) scripts (issue #10, keylux lesson — see
`docs/research/keylux-lessons.md`). Pure logic lives in
`crates/music/src/script.rs` (`omg-music::EffectScript`); no device
access happens in that crate.

**Verification:** synthetic-tested only (unit tests + offline CLI).
`play` reuses the existing cmd-8 snapshot/restore pump in its
fallible form (fps hard-capped at 30, global
`--flash-limit`/`--reduced-motion` and the unknown-model gate
apply), but this surface has not been live-verified on hardware.

## Commands

```sh
omg kb916 light script validate effect.rhai --json   # offline compile + sample
omg kb916 light script render effect.rhai --at 1.5 --json  # one frame, hex colours
omg kb916 light script play effect.rhai --yes        # cmd-8 stream + restore, hot reload
omg kb916 light script play effect.rhai --yes --no-hot-reload
```

`validate`/`render` never touch a device and need no `--yes`.
`render` uses fallback grid geometry; `play` uses real keymap
geometry when available. A runnable example is
`examples/effect-script.rhai`.

## Script contract

Define **exactly one** entry point:

```rhai
// Whole frame: return an array of exactly `leds` (126) colours.
fn frame(t, leds) {
    let f = [];
    for i in 0..leds { f.push(hsv(fract(i.to_float() / leds.to_float() + t * 0.1), 0.9, 0.8)); }
    f
}

// — or — per key: i = slot index, x/y = normalised position 0..1.
fn key(t, i, x, y) {
    hsv(fract(x - t * 0.2), 0.85, 0.4 + 0.6 * wave(t, 0.5, x))
}
```

`t` is seconds since the stream opened (finite, ≥ 0). A colour is
`[r, g, b]` with numeric channels, each finite and within `0..=255`
(integers or floats). Anything else — wrong frame length, channel
out of range, NaN, a string where a colour belongs — is an error,
never a silent black/default frame (fail-closed, AGENTS.md Safety
§6/§7). During `play`, a runtime error **stops the stream**, is
reported as `stream_error` in the JSON report, and the pre-stream
lighting is still restored.

### Helpers

| Helper | Meaning |
|---|---|
| `color(r, g, b)` | Colour from channels `0..=255` (validated). |
| `hsv(h, s, v)` | Colour from hue (wraps), saturation/value `0..=1`. |
| `gradient(c1, c2, t)` | Linear blend of two colours, `t` clamped `0..=1`. |
| `wave(t, freq, phase)` | Sine wave in `0..=1`. |
| `noise(seed, x, y)` | Deterministic hash noise in `0..=1`; same seed/inputs → same value, every run. |
| `clamp(x, lo, hi)`, `lerp(a, b, t)`, `fract(x)` | Scalar helpers. |

Basic arithmetic/logic/math/array/iterator functions from Rhai's
core packages are available (`sin`, `floor`, `push`, `len`, ranges,
closures, …). There is no randomness other than seeded `noise`, so
a script renders identically offline and on the keyboard.

## Sandbox

Scripts are untrusted input and run in a locked-down engine
(`Engine::new_raw` + only the arithmetic/logic/basic-math/
basic-array/basic-iterator packages):

- **No filesystem, network or process access** — no file/module
  resolver is installed, and the `no_module` Rhai feature removes
  `import`/`export` entirely.
- **No `eval`, `print` or `debug`** — the symbols are disabled and
  the print/debug callbacks discard output, so a script cannot
  write to the terminal or corrupt `--json` stdout.
- **No `sleep`/time** — the language-core package (which carries
  `sleep`) is not registered.
- **Hard limits** per call: operations, call levels (recursion),
  variables, functions, expression depth, string/array/map sizes,
  and a cap on script source size. An infinite loop hits the
  operation limit and errors instead of hanging the stream.

## Hot reload

`play` polls the script file's mtime/size every frame. An edited
file is compiled and sample-validated first; only then does it swap
in atomically. A broken edit keeps the **last good** script playing
and is counted in the report (`hot_reload_errors`,
`last_hot_reload_error`) — reported once per edit, not once per
frame. `--no-hot-reload` (or reading from stdin with `-`) disables
this.
