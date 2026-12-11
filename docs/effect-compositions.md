# Effect compositions — `omg kb916 light effect`

Layered, user-authored lighting animations as fail-closed JSON, plus a
self-describing generator registry. Pure logic lives in
`crates/music/src/effects.rs` (`omg-music::effects`); no device access
happens in that crate.

**Provenance:** the architecture — effects self-declaring typed
parameters so controls are generated from one declaration, layered
compositions with blend/opacity/key-mask/easing, and per-channel
colour gain at the output stage — is adapted from
[SibteProf/keylux](https://github.com/SibteProf/keylux) (MIT OR
Apache-2.0; see `docs/research/keylux-lessons.md`). The logic here is
reimplemented for gravastar's 126-slot geometry and safety contract;
no keylux code or UI was copied.

**Verification:** synthetic-tested only (unit tests + offline CLI).
`play` reuses the existing cmd-8 snapshot/restore pump
(`FrameStream::pump`, fps hard-capped at 30) but this surface has not
been live-verified on hardware.

## Commands

```sh
omg kb916 light effect list --json                 # generator registry + ParamSpecs
omg kb916 light effect validate comp.json --json   # offline, fail-closed
omg kb916 light effect render comp.json --at 1.5 --json   # one frame, hex colours
omg kb916 light effect play comp.json --yes        # cmd-8 stream + restore (126 leds)
```

`validate`/`render`/`list` never touch a device and need no `--yes`.
They live under `kb916 light` because compositions target the
126-slot khub916 frame; the format itself is device-agnostic
(`leds` is declared per document). `render` uses fallback grid
geometry; `play` uses real keymap geometry when available.
A runnable example is `examples/effect-composition.json`.

## Document format (schema 1)

```json
{
  "schema": 1,
  "name": "demo",
  "leds": 4,
  "duration": 2.0,
  "loops": true,
  "color_balance": { "r": 100, "g": 92, "b": 85 },
  "layers": [
    {
      "name": "base",
      "blend": "normal",
      "opacity": 1.0,
      "enabled": true,
      "keys": null,
      "content": {
        "type": "keyframes",
        "keyframes": [
          { "t": 0, "colors": ["#000000", "#000000", "#000000", "#000000"], "ease": "hold" },
          { "t": 1, "colors": ["#ffffff", "#ff0000", "#00ff00", "#0000ff"], "ease": "linear" }
        ]
      }
    },
    {
      "name": "wave overlay",
      "blend": "screen",
      "opacity": 0.5,
      "keys": [0, 1],
      "content": {
        "type": "generator",
        "generator": "wave",
        "params": { "color": "#0080ff", "speed": 2, "direction": "left" }
      }
    }
  ]
}
```

- `leds` — slot count every keyframe table and mask is checked
  against (1..=1024). `play` requires exactly 126.
- `duration` — loop length in seconds, finite, in (0, 3600].
  `loops: false` clamps time at the end (last frame holds) instead of
  wrapping; `play` then defaults to one duration.
- `color_balance` — per-channel output gain in percent, 0..=200,
  default 100/100/100 (identity). Applied **only** when a frame is
  rendered/packed for output; source colours in the document are
  unmodified. Use it to compensate tinted LEDs/keycaps (e.g. reduce
  `b` for a blue-tinted white). Named colour *balance*, not
  calibration — that word already means HE sensor calibration here.
- `layers` — bottom-to-top, 1..=64. Each layer:
  - `blend`: `normal` (default) | `add` | `screen` | `multiply` |
    `max`. `opacity` (0..=1, default 1) is the layer alpha.
    `multiply` over the initial black base stays black — put a base
    layer under it.
  - `keys`: key mask of slot indices. `null`/absent = all LEDs,
    `[]` = no LEDs, `[i, …]` = only those slots. Masked-out keys are
    transparent in every blend mode (e.g. keep WASD static while the
    rest animates). Indices are gravastar slot indices, not key
    names.
  - `enabled: false` skips the layer.
  - `content.type: "keyframes"` — keyframes `{t, colors, ease}`.
    First `t` must be 0, times strictly increasing within
    `0..=duration`, every `colors` table exactly `leds` `#rrggbb`
    entries. `ease` (`linear` default, `ease_in`, `ease_out`,
    `ease_in_out`, `hold`) shapes the segment *starting* at that
    keyframe; when looping, the last segment interpolates back to the
    first frame across the wrap.
  - `content.type: "generator"` — a built-in generator plus
    parameter values. Generators: `sweep`, `wave`, `gradient`,
    `ripple`, `rainbow`. Run `effect list --json` for each one's
    declared parameters (kind, bounds, default) — that registry is
    the contract a UI/agent generates controls from. `speed` is
    cycles per composition loop. Generator positions come from board
    geometry (normalised x/y), not slot order.

## Fail-closed rules

Unlike keylux's tolerant parsing, invalid input rejects the whole
document — nothing is silently repaired or defaulted (AGENTS.md
Safety §6/§7):

- unknown fields anywhere (`deny_unknown_fields`), unknown generator,
  unknown parameter id;
- bad hex (must be `#rrggbb`) — never a black default;
- keyframe colour count ≠ `leds`, mask index out of range or
  duplicated;
- empty layers/keyframes, first keyframe `t ≠ 0`, non-increasing or
  out-of-duration times;
- opacity outside 0..=1, `color_balance` outside 0..=200, parameter
  values out of bounds / wrong type / non-finite;
- schema ≠ 1, empty name, `leds`/`duration` out of range.

## Follow-ups (not in this batch)

- Scriptable effects (Rhai) on top of the registry, with sandbox
  budgets and last-good-frame error surfacing.
- Per-device persisted `color_balance` (settings store) and applying
  gain to music/gif/stream output paths, not just compositions.
- Timeline/paint editor in the web PWA generating controls from
  `effect list` ParamSpecs; GIF/image import → composition export.
- Photosensitivity/flash limiter at the same output boundary.
