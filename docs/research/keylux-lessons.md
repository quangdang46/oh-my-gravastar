# Keylux lessons — what oh-my-gravastar ported, and what is staged next

Research note, 2026-12. Reference: [SibteProf/keylux](https://github.com/SibteProf/keylux)
(MIT OR Apache-2.0), an open-source per-key RGB controller for the AULA F75
plus an OpenRGB backend. Ideas and hardware-failure evidence were ported;
no UI or code was copied wholesale. Verification levels follow AGENTS.md:
items below are code-verified / synthetic-tested unless marked
live-verified, and nothing in this note claims new hardware verification.

## Why keylux evidence applies here: same protocol family

These are not merely similar keyboards — the same Sinowealth/Compx
protocol family sits under both projects, with board-specific layouts:

- **Wired:** both use VID:PID `258a:010c`, report ID `0x06`, 520-byte
  feature reports (gravastar `crates/hid/src/devices.rs`,
  `docs/protocol-khub916.md`; keylux `crates/aula-protocol/src/f75/protocol.rs`).
  Note this also means an AULA F75 and a GravaStar K1 Pro are
  indistinguishable by VID:PID alone — see the unknown-UUID gate below.
- **Commands align as write/read pairs:** profile/config `4/132`,
  custom/static light `6/134`, stream `8`, keymap `3/131`
  (gravastar `docs/protocol-khub916.md` §6; keylux `docs/PROTOCOL.md`).
- **126 slots × 3 = 378 bytes; cmd 6 planar, cmd 8 interleaved.**
  Gravastar live-verified interleaved cmd 8 on the K1 Pro; keylux
  independently proves the same split on the F75.
- **Wireless:** both use the `3554:fa09` receiver, 14-byte chunks,
  additive checksum, cmd 4 config and cmd 9 light-data
  (gravastar `crates/proto-khub916/src/wireless.rs`; keylux
  `docs/PROTOCOL.md`). Keylux additionally decoded a `0x88`
  group-lighting command that gravastar wireless does not have — see
  the do-not-copy list before touching it.

Shared transport does **not** imply shared matrix, mode semantics or
byte values. Every number below that comes from keylux is a hypothesis
for K1 hardware until live-verified here.

## Implemented in this batch (synthetic-tested, no hardware)

1. **Profile blob fail-closed validation.** Keylux found busy firmware
   returns truncated, mostly-zero config buffers; accepting one as a
   read-modify-write base and writing it back zeroes the config
   (keylux `docs/PROTOCOL.md`, `crates/aula-protocol/src/f75/`).
   Gravastar's profile RMW accepted any length/content, violating
   AGENTS.md Safety §6. Now `validate_profile_blob`
   (`crates/proto-khub916/src/lib.rs`) requires exactly 128 bytes
   ending `5A A5` (live K1 Pro reply + `docs/protocol-khub916.md`)
   before any packet in `with_sleep_seconds`, `with_light_mode`, and
   both wired and wireless `write_profile`. The read path still
   returns the raw blob for diagnostics/unknown models.
2. **Cmd-8 FPS hard cap at 30.** Stream/gif/music previously allowed
   `--fps` up to 240 with a warning, despite AGENTS.md calling 30 fps
   the verified ceiling and documenting a cmd-8 wedge. Keylux measured
   vendor streaming at ~21 fps and dropped/doubled keypresses at
   25 fps on sibling hardware. Rates above 30 are now refused
   (`validate_cmd8_fps`, `crates/omg/src/kb916_light.rs`); warnings
   above 10 fps remain. Lowering below 30 needs typing-integrity
   testing on K1 hardware.
3. **Linux udev packaging.** `packaging/70-gravastar.rules` covers all
   73 VID:PID pairs `classify()` accepts (`known_vid_pids()` in
   `crates/hid/src/devices.rs`, anti-drift unit test), hidraw-only,
   `TAG+="uaccess"` only, no `MODE=`. The `70-` prefix matters: the
   rule must sort before systemd's `73-seat-late.rules` or the
   `uaccess` tag is applied too late and the device stays root-only
   (keylux commit "Rename udev rule to 70-aula.rules so uaccess takes
   effect"). The file header documents the keystroke-visibility
   caveat (udev cannot filter by usage page). SparkPlayJoy is
   excluded — no sourced VID:PID table exists.
4. **`omg diagnose` enumeration-only export** (batch 2,
   `feat/keylux-diagnose`). `list_all_collections()` in
   `crates/hid/src/diagnose.rs` enumerates *all* HID collections —
   not just classified ones — opening no handle and reading no path
   or serial; pure assessment annotates supported / unsupported
   (khub916 wireless + screen, hardware-unverified) / near-miss
   (known VID unknown PID, known VID:PID on the wrong usage page,
   family usage page with unknown identity) / unknown, including
   the shared-identity warnings for `258a:010c` (also AULA F75) and
   `3554:fa09` (keylux's `0xFF04` trap collection vs `0xFF02` output
   collection, hypothesis until live-verified on a K1 dongle).
   CLI: `omg diagnose [--device VID:PID] [--output FILE] [--json]`,
   report written even on no match, exit 0 supported matched / 2 no
   match / 3 only unsupported or near-miss. Synthetic-tested only;
   no hardware claim. A sourced shared-identity registry is included;
   no unsupported-variant entries were invented without a source.

5. **Effect registry + layered compositions + channel gain**
   (batch 3, `feat/keylux-effect-compositions`). `omg-music::effects`
   implements self-declared `ParamSpec`s (float/int/bool/colour/
   text/choice with bounds; unknown ids and out-of-range/NaN values
   reject), five built-in generators (`sweep/wave/gradient/ripple/
   rainbow`) exposed as a registry, keyframe animation with easing,
   and layered composition JSON (blend normal/add/screen/multiply/
   max, opacity, per-layer key mask) parsed **fail-closed** — bad
   hex errors instead of keylux's black default. `ChannelGain`
   (`color_balance`, 0..=200% per channel) applies only at the
   pack/output boundary. CLI: `omg kb916 light effect
   validate|render|list` offline (no device, no `--yes`) and `play`
   via the existing `FrameStream` snapshot/restore pump (fps ≤ 30,
   126 leds, `--yes`). Synthetic-tested only; `play` is
   hardware-unverified. Format: `docs/effect-compositions.md`,
   example: `examples/effect-composition.json`.

6. **Stream suppression + wireless/identity gates** (batch 12,
   `fix/stream-suppression-wireless-gate`, issues #8/#9).
   Unchanged cmd-8 frames are suppressed in both pumps
   (`run_stream`, `FrameStream::pump`) with a 2 s keepalive;
   `frames_suppressed` is reported and `--frames` counts generated
   frames. A named 400 ms config-repaint settle
   (`CONFIG_REPAINT_SETTLE`, keylux-measured on F75,
   **hardware-unverified on K1**) is waited out before the first
   cmd-8 frame after a config write and before restore config
   writes after streaming. Wired writes are gated on a
   catalog-known UUID at all three proto write funnels (config /
   screen / gif) plus the web funnels; `--allow-unknown-model`
   (CLI global, threaded through plan apply/rollback argv) and the
   web "Allow unknown model" banner are the explicit overrides,
   distinct from `--yes` / Enable-editing; the 16-entry catalog
   mirror caveat is in every message. Wireless (still CLI-disabled,
   no `0x88`): 13 ms start-to-start chunk pacing (hypothesis,
   unverified), 37-chunk write budget, single-attempt writes —
   ambiguous verify is reported and the table is never resent
   (verify reads may still retry), `3554:FA09` only classifies on
   the `0xFF02` output collection (`0xFF04` trap = diagnose
   near-miss), wireless reads strip the report-id byte, and the
   report-id probe requires a parseable device-info reply with a
   plausible UUID. Synthetic/mock-tested only.

## Staged follow-ups (not in this batch)

Ordered roughly by safety value; each needs its own issue/PR and,
where marked, hardware verification.

- **Effect follow-ups:** per-device persisted `color_balance`
  (settings store), channel gain on music/gif/stream output, web
  timeline editor generating controls from the ParamSpec registry,
  GIF/image import → composition export.
- **Rhai scriptable effects** with hot reload, sandbox budgets, and
  runtime errors surfaced while keeping the last good frame — only
  on top of the registry above, with stricter output validation than
  keylux (exact slot count, finite, in range; never silent-default).
- **Foreground-app profiles** beyond macOS HE profile index: Windows
  exe / Linux X11 `WM_CLASS` exact match, lighting presets by
  identity, default fallback, hold/debounce. Wayland: report
  unsupported explicitly.
- **Distribution:** tag-triggered release workflow (Linux/Windows/
  macOS archives + checksums + packaged-binary smoke tests + draft
  release), Windows per-user installer, Nix flake + NixOS module
  (udev rules via `services.udev.packages`). Signing/notarization is
  a maintainer decision.
- **State persistence:** one paths module (XDG/APPDATA/Library +
  env overrides), atomic write-temp-fsync-rename for
  snapshots/journals/backups (a crash mid-write must not corrupt the
  rollback record), legacy-root migration, corrupt-state quarantine
  instead of silent defaults.
- **Runtime/watch lifecycle:** atomic lockfile + session nonce in a
  per-user state dir (not shared temp), SIGINT **and** SIGTERM
  restore (verify the `ctrlc` `termination` feature), watch
  reconnect/backoff; autostart units (systemd user / XDG / launchd /
  Windows Run) only once a resident service command is defined.
  Tray only if a resident GUI mode is productised.
- **Photosensitivity/flash limiter** for LED output (neither repo has
  one): cap board-wide luminance-flash rate, `--reduced-motion` /
  `--flash-limit`, honour `prefers-reduced-motion` in web preview
  beyond CSS transitions. Pure logic, synthetic-frame tests.

## Do not copy

- **F75 LED indices/layout, mode bytes, `PER_KEY_CONFIG`, solid cmd
  `0x0a`, staging-address behaviour, OpenRGB catalog data.** Shared
  transport ≠ shared matrix or mode semantics.
- **Wireless `0x88` group lighting** until K1 firmware acceptance is
  live-verified; gravastar's vendor path uses cmd 2 / cmd 9.
- **Forcing wireless config from the wired blob.** Keylux did the
  equivalent and stopped the keyboard typing; recovery required a
  firmware reflash. Wired/wireless blocks differ in link-state bytes.
- **Silent-default parsing** (bad hex → black, missing channel → 0,
  short output → truncate, corrupt settings → defaults). Gravastar
  is fail-closed (Safety §6/§7): reject, or keep the last good frame
  and surface the error.
- **Identifying hardware by trying writes**, and treating read-back
  equality as rendered-state or typing-safety proof. Keylux's worst
  failures were visible only by looking at the board and typing
  during/after streaming.
