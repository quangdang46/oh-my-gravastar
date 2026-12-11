# Foreground-app lighting profiles — `omg runtime foreground`

Per-application lighting: watch the frontmost app and stream the
effect composition / Rhai script mapped to it (issue #11, keylux
lesson — see `docs/research/keylux-lessons.md`). Detection lives in
`crates/foreground` (`omg-foreground`); config parsing and the
stream live in `crates/omg/src/foreground.rs`.

**Verification:** synthetic/unit-tested only. The matcher, debounce
state machine and config validation are unit-tested with injected
clocks/process names; the Windows and X11 providers are
code-verified against their API signatures but were **not
live-verified** in the development VM (no Windows/X11 desktop).
`play`-side streaming reuses the existing cmd-8 snapshot/restore
pump (fps hard-capped at 30, `--flash-limit`/`--reduced-motion`
and the unknown-model gate apply).

## Command

```sh
omg runtime foreground --config profiles.json          # validated plan, nothing sent
omg runtime foreground --config profiles.json --yes    # stream until Ctrl-C / runtime stop
omg runtime foreground --config profiles.json --yes --duration 600
omg runtime stop                                       # token-bound stop, restores lighting
```

Without `--yes` the config (including every referenced composition
and script) is fully validated and the plan printed; nothing is
sent. With `--yes` the session takes the single-instance runtime
lock, so `omg runtime status`/`stop` work exactly as for music /
pixel-art sessions. Ctrl-C and SIGTERM stop the pump and restore
the pre-session lighting; SIGKILL may leave the device streamed —
recover with `omg kb916 light apply <json> --yes`.

## Config format (schema 1)

```json
{
  "schema": 1,
  "poll_ms": 250,
  "hold_ms": 500,
  "fps": 10,
  "default": { "composition": "effect-composition.json" },
  "profiles": [
    { "name": "editor", "exe": "code", "script": "effect-script.rhai" },
    { "name": "game", "exe": "game.exe", "composition": "game.json" }
  ]
}
```

A runnable example is `examples/foreground-profiles.json` (refs
resolve relative to the config file).

- `exe` is matched **exactly** against the foreground process's
  executable basename, case-insensitively — `code` does not match
  `code-insiders`, and path separators in a rule are rejected.
  On macOS the frontmost app's name is matched instead.
- Each profile (and `default`) sets exactly one of `composition`
  (docs/effect-compositions.md, must declare 126 leds) or `script`
  (docs/effect-scripts.md). Unknown fields, duplicate `exe` rules,
  out-of-range `poll_ms` (50..=5000) / `hold_ms` (0..=10000) /
  `fps` (1..=30) all reject the whole config before any device
  access.
- **Debounce:** a candidate app must stay foreground continuously
  for `hold_ms` before its profile takes over, so alt-tabbing
  through an app never flashes its lighting. Flipping between apps
  resets the timer.
- **No match:** the `default` effect plays; with no `default`, the
  board pauses black (unchanged frames are suppressed, so pausing
  sends no wire traffic). Either way the pre-session lighting is
  restored on exit — pausing never writes config state.
- A transient OS query failure keeps the current profile and
  retries next poll (`poll_errors` in the report); it never guesses
  an app. A script/composition runtime error stops the stream and
  restores lighting, reported as `stream_error`.

## Platform support

| Platform | Provider | Status |
|---|---|---|
| Windows | `GetForegroundWindow` → `QueryFullProcessImageNameW` | code-verified, live-unverified |
| Linux X11 | `_NET_ACTIVE_WINDOW` + `_NET_WM_PID` → `/proc/<pid>/exe` (WM_CLASS fallback) | code-verified, live-unverified |
| Linux Wayland | — | **unsupported, exit 3** |
| macOS | System Events frontmost process | code-verified (same mechanism as `profile watch`) |
| other | — | unsupported, exit 3 |

Wayland has no portable foreground-window query, and querying
XWayland would only see X11 windows — silently wrong for native
Wayland apps — so a Wayland session (`WAYLAND_DISPLAY` set) is
refused with a clear message even when `DISPLAY` is also present.
Use an X11 session for foreground profiles on Linux.
