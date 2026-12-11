# Feature Inventory

Every checklist from `docs/archive/vision-full-custom.md` (archived origin
doc), annotated with **actual repo state**. Reconciled 2026-12-11 against
the code (batches 1-16: keylux safety/diagnose/effects, profile import,
config completeness, release/completions/man/MCP, Rhai scripts, foreground
profiles). Where this file and `docs/CAPABILITY-MATRIX.md` disagree on
verification, the matrix wins; see `docs/README.md`. Status legend:

- `[shipped]` — implemented and (where applicable) live-verified; evidence cited.
- `[partial]` — implemented subset only; gap stated.
- `[missing]` — no code.
- `[blocked-by-hardware]` — code path exists or is spec'd, but cannot be
  verified without hardware we do not have.

Verification levels used throughout: **live-verified** (K1 Pro, 2026-11-24,
per `docs/protocol-khub916.md` §5 write log), **code-verified** (ported/
reversed, transport proven, no device), **code-tested** (unit/synthetic only),
**unverified** (spec exists, impl uncertain). The only device with
live-verified writes is the **K1 Pro over wired khub916**
(`VID 0x258A:0x010C`). HE v2, Compx mouse and SparkPlayJoy have **no hardware**;
everything below marked `[blocked-by-hardware]` for them is expected to be
code-tested only.

---

## A. Key remapping & keycodes (P0, 51 items)

### A1 — basic mapping (10)

| # | Item | Status | Evidence |
|---|------|--------|----------|
| 1 | Remap any key | [shipped] | `omg kb916 set key/set keymap` (`crates/omg`); web keys page `web/src/remap.ts` |
| 2 | Unassign a key | [partial] | khub916 key values are u32 encodings; "unassign" = writing the unassigned value via `set key` — no dedicated UI affordance |
| 3 | Swap two keys | [missing] | no dedicated swap operation found in `remap.ts`; manual two-step staged edit only |
| 4 | Copy/paste key binding | [missing] | — |
| 5 | Multi-select keys | [shipped] | multi-toggle selection in `web/src/remap.ts`; one staged value applies to all selected keys as one undoable edit |
| 6 | Drag & drop on visual keyboard | [missing] | `keyboard.ts` renders; no drag |
| 7 | Undo/redo (staged edits) | [shipped] | staged-edit undo/redo stack in `web/src/remap.ts` + `edit-model.ts` (bead `c8y`, closed) |
| 8 | Reset key to default | [partial] | CLI `kb keys default r c` (HE only, `03 06`); khub916 has no per-key reset — whole-table rewrite only |
| 9 | Reset whole layer | [partial] | same as above; khub916 = full keymap file rewrite |
| 10 | Search key by name + HID usage | [shipped] | pool search by name/usage/code in `web/src/remap.ts` (bead `c8y`, closed) |

### A2 — extended keycodes (15)

khub916 key values are a u32 firmware encoding decoded by
`decodeKeyValue`/`keyValueLabel` (`web/src/proto/khub916.ts`,
`crates/proto-khub916/src/lib.rs`). The 217-entry pool
(`web/src/keypool.ts`) covers the vendor's key set. Granular coverage of
the 15 sub-items (F1–F24, nav, numpad, L/R modifiers, media, volume/mute,
brightness, browser, power, consumer HID, mouse buttons/wheel, intl keys,
custom firmware codes) is **[partial]** — whatever the pool encodes is
shipped for khub916; HE v2 keycodes are code-tested only
(`crates/proto-he`, blacklist `0xF200/0xF203` enforced, `keycode_blacklisted`
`lib.rs:350`). Mouse buttons exist as *mouse* config
(`omg mouse set button`), not as keyboard-emitted keycodes.

### A3 — modifier combos (10)

All [missing] for keyboard output. There is no chord/combination engine in
any protocol crate. Closest existing primitive: khub916 MT/SOCD/TGL
advanced keys (`crates/proto-khub916/src/advkey.rs`, `web/src/advkeys.ts`) —
those are firmware-level tap behaviors, not host-side combos.

### A4 — key behavior (16)

| Sub-family | Status | Evidence |
|---|---|---|
| tap/hold, tap-hold threshold | [partial] | khub916 MT (Mod-Tap) via advkey cmd 18 — keymap binding ✅, history blob **does not persist on K1 Pro** (`docs/advkeys-schema.md`, README row "Advanced keys") |
| double/triple tap, tap dance | [missing] | no codec support found |
| long press | [partial] | same MT primitive |
| sticky / one-shot modifier or layer | [missing] | — |
| key repeat | [missing] | — |
| Caps Word, Grave Escape, Mod-Morph, Key Override | [missing] | — |

---

## B. Layers (20 items)

| Item group | Status | Evidence |
|---|---|---|
| 4 known layers, read + write | [shipped] | `kb916 keys --layer N --system N` (cmd 3/131), web `remap.ts` layer tabs |
| Create/rename/delete/clone layers | [missing] | firmware exposes exactly the layer slots in the u32 key encoding; no layer-management commands known (`docs/protocol-khub916.md` §6) |
| Import/export layers | [partial] | full keymap JSON lives inside `omg profile export` (schema v1); web layer copy/reset is staged-only (`remap.ts`) — no standalone layer file |
| Fn switching, MO/TG/TO/LT semantics | [partial] | layer bits are encoded in key values; explicit MO/TG/TO/LT op names not surfaced in UI |
| One-shot/sticky/conditional layers | [missing] | — |
| Activation indicator, priority/transparent key, conflict detector | [missing] | — |

Capability note: layer count is **firmware-fixed at 4** for khub916; HE v2
layer support is firmware-dependent and code-tested only.

## C. Advanced behaviors (14)

Per-protocol verdicts with wire evidence: `docs/protocol-behaviors.md`
(bead `oh-my-gravastar-0is`). Summary: **no protocol supports tap dance,
one-shot, caps word, auto shift, leader, repeat, mod-morph, or conditional
layers**; khub916 and HE v2 both have firmware mod-tap + toggle + SOCD.

| Behavior | Status | Evidence |
|---|---|---|
| Mod-Tap (MT) | [partial] | khub916 tag `0x21` + MT history slot — codec + UI + keymap bind shipped; **history write unverified on K1 Pro** (`docs/advkeys-schema.md`, `crates/proto-khub916/src/advkey.rs`). HE v2 HK mode 3 (`kcs[2]`+`time`) — code-tested only (`crates/proto-he`, `docs/protocol-behaviors.md` §2) |
| Tap-Hold | [partial] | same MT primitive on both protocols (khub916 persistence caveat above) |
| SOCD | [partial] | khub916 tag `0x20` + 8 B history slots — same caveat; HE v2 HK mode 6 two-packet cross-linked pair — code-tested |
| TGL / toggle-trigger | [partial] | khub916 tag `0x22` — same caveat; HE v2 HK mode 4 — code-tested. Closest existing primitive to **Sticky** (toggle = continuous trigger; one-shot vs latch semantics unconfirmed on both) |
| Layer-Tap | [missing] | khub916 tag `0x07` "secondary-layer" exists in decoder but write path/semantics unobserved; HE has 4 layers + `0xF100–0xF103` switch keys but hold-vs-toggle undocumented — **unknown**, not proven absent (`docs/protocol-behaviors.md` §1.2/§2) |
| Combo | [missing] | **[protocol-verified absence of detection]** — khub916 "combo key" is a static chord *output* (tag-0 `mods<<16\|usage`, no history, no multi-key trigger — vendor `setKeyboardComboKey`, `docs/protocol-behaviors.md` §1.3); HE has no combo mode (SOCD/RS are strictly 2-key) |
| Key Override | [missing] | HE END mode (mode 5) sends a different key *on release* — not a press-time override; no press-remap encoding on any protocol |
| One-Shot, Sticky (as specced), Caps Word, Auto Shift, Leader, Repeat, Mod-Morph, Conditional Layer | [missing] | no protocol evidence in any `docs/protocol-*.md`; see `docs/protocol-behaviors.md` verdict tables |
| Macro Behavior (as a key behavior) | [partial] | khub916 macros bound to keys via tag-3 (`omg kb916 macro bind`, `docs/macro-schema.md`) — live-verified write path; HE `kb macro` (cat 7, `repNum`+4 modes) code-tested only |
| (HE-only extras) DKS / MPT / RS | [blocked-by-hardware] | HK modes 1/2/7 — analog press-depth multi-output and two-key depth-priority; no khub916/mouse equivalent (`docs/protocol-behaviors.md` §2) |

## D. Combo & shortcut engine

[missing] — **[protocol-verified]**: no protocol exposes N-key combo
detection. khub916's vendor "combo key" emits a fixed modifier+key chord
from one bound key (tag-0 encoding, `docs/protocol-behaviors.md` §1.3);
HE v2 HigherKey has only 2-key SOCD/RS pairs. Any combo engine must be
host-side (web/CLI), which conflicts with offline keyboard operation —
flag as a design constraint, not just a missing feature. HE `hk`
advanced keys (`crates/proto-he`, `omg kb hk`) include DKS/MPT/SOCD/RS
modes but not arbitrary combos; code-tested only.

## E. Macro Studio (28 items)

| Item | Status | Evidence |
|---|---|---|
| Record from keyboard input | [missing] | no input-report capture in web; `crates` has no recorder |
| Record host keys / mouse | [missing] | — |
| Down/up, modifiers, delays | [shipped] | `delay:keycode[:up]` action grammar — `omg kb916 macro set`, `web/src/macro.ts` step editor, `docs/macro-schema.md` |
| Text sequences | [partial] | expressible as keycode sequences; no text→keys helper |
| Mouse move/wheel | [missing] | not in khub916 macro spec; Compx mouse macros are a separate flash feature (`omg mouse` config) — code-tested |
| Repeat N / ∞ | [missing] | macro region is a fixed ≤512 B action table (`docs/protocol-khub916.md` §6) |
| Nested macros | [missing] | — |
| Layer/combo triggers | [partial] | key *binds* exist (tag-3); layer triggers [missing] |
| Library, templates | [missing] | — |
| Import/export | [partial] | macro region hex rides inside `omg profile export --full`; no standalone macro file format |
| Duplicate | [missing] | — |
| Timeline preview, simulator | [partial] | web macro timeline view shipped (`web/src/macro.ts`, bead `uol` closed); no execution simulator |
| Validator (missing release, stuck modifier, overlong delay, storage overflow, unsupported keycode) | [partial] | `validateMacroSteps` + storage-fit panel in `web/src/macro-studio.ts`/`macro.ts` (`uol` closed); exact rule coverage per that code |
| Storage usage display | [partial] | `kb916 macro list` shows region usage (≤512 B) |
| Undo/redo steps, search/replace, batch bind | [partial] | step search/filter shipped (`macro.ts`); undo/redo steps, search/replace and batch bind not found |

khub916 macro read/write/bind/delete: **live-verified** on K1 Pro (README
checklist). HE `kb macro` (paged actions): code-tested only.

## F. Lighting Studio

### F1 — color (15)

| Item | Status | Evidence |
|---|---|---|
| Per-key RGB | [shipped] | `light-color`/`light apply`, cmd 134/6 + 138/10, live-verified (`docs/protocol-khub916.md` §6) |
| Global color | [partial] | single-colour modes via mode+color slots |
| Palette | [partial] | 8-colour palette concept exists in HE lighting (`kb light get` zones, code-tested); khub916 uses per-key RGB not palettes |
| Position/row/col gradients, rainbow | [shipped] | `light apply` JSON schema — `docs/lighting-schema.md`, `web/src/lighting.ts`, CLI `kb916 light apply` |
| Random | [missing] | — |
| HSV/RGB/HEX picker | [shipped] | `ColorPicker` in `web/src/lighting.ts:74` |
| Eyedropper | [missing] | — |
| Copy/paste color, history, favorites | [missing] | — |
| Presets | [partial] | lighting JSON presets via import/export file; no named preset store |
| Export/import | [shipped] | lighting JSON + `omg profile export` |

### F2 — effects (18)

| Item | Status | Evidence |
|---|---|---|
| 18 lighting modes | [shipped] | `LIGHT_MODES` table (`web/src/lighting.ts`), `omg kb916 set light-mode`, live-verified |
| Speed, brightness | [shipped] | mode params in cmd profile write |
| Static/breathing/wave…(named modes) | [shipped] | whatever the 18-mode table exposes — names in `model` crate / `lightModeInfo` |
| Custom animation / direction / intensity beyond mode params | [partial] | cmd-8 live RGB stream (`omg kb916 light stream`/`light music`, web Music page `web/src/music.ts`) gives arbitrary frames; CLI effect compositions (`omg kb916 light effect validate/render/list/play`, `docs/effect-compositions.md`) and sandboxed Rhai scripts (`omg kb916 light script …`, `docs/effect-scripts.md`) are synthetic-tested only. Direction/intensity beyond composition/script params: no firmware knob |
| Per-effect speed/direction params | [partial] | speed+brightness exposed; direction/intensity not |

### F3 — advanced

| Item | Status | Evidence |
|---|---|---|
| Per-layer/state/CapsLock/game/profile/time/battery lighting | [missing] | firmware modes only; no conditional engine |
| Zones | [partial] | HE lighting areas (`kb lighting-areas`, 3 zones) — code-tested; khub916 = whole-keyboard |
| Per-key timeline | [missing] | — |
| Music/sound reactive | [partial] | `crates/music` + `omg kb916 light music` — **live-verified on K1 Pro** (CLI); web Music page shipped (`web/src/music.ts`, mic-only via getUserMedia, bead `8r8` closed) — web path synthetic/smoke-tested, not separately live-verified |
| Named scenes save/load | [shipped] | localStorage scenes + JSON export/import (`web/src/lighting-scenes.ts`, bead `nha` closed); global only, no per-zone/conditional scenes |

## G. Analog / HE / Rapid Trigger — **HE devices only**

| Item | Status | Evidence |
|---|---|---|
| Actuation, RT, per-key actuation/RT | [blocked-by-hardware] | `omg kb perf get/set` (`crates/proto-he` cat 4) — code-tested |
| Press/release sensitivity, top/bottom deadzone | [blocked-by-hardware] | same |
| DKS, MPT, Mod-Tap, SOCD, snap-tap/LIP | [blocked-by-hardware] | `omg kb hk` advanced keys — code-tested |
| Analog output, travel monitor | [blocked-by-hardware] | `04 03` live travel (`omg kb live`); SparkPlayJoy 6×21 `omg kb travel-matrix` — code-verified transport, hardware pending (`docs/protocol-sparkplayjoy.md`) |
| Calibration | [blocked-by-hardware] | `omg kb calibration` — requires `--yes`, may be unverified read-back |
| Travel viz, per-key perf presets | [partial] | HE Performance Studio web page shipped (`web/src/perf.ts` + `web/src/he.ts`, bead `xp0` closed): actuation/RT/deadzone/DKS-MPT editors, live travel monitor, calibration entry — capability-gated, **code-verified/synthetic only, no HE hardware** (bead `0oc` open). SparkPlayJoy 6×21 web/TUI heatmap still missing (bead `urr` open) |

**Must not appear for K1 Pro** — the capability registry
(`web/src/core/capabilities.ts` + `feature-registry.ts`) enforces this:
the Performance nav item is gated on the `actuation` capability
(`performanceNavVisible()` in `web/src/pages.ts`) and dashboard actions
on `isFeatureAvailable`.

## H. Device config (P1/P2)

| Item | Status | Evidence |
|---|---|---|
| Polling | [partial] | `omg kb polling get/set` (HE, code-tested); khub916 polling **unconfirmed** — no command known |
| Link status | [partial] | `omg mouse info` link type; `omg devices` enumeration |
| OS mode | [partial] | `omg kb os set` (HE) code-tested |
| Battery/charging | [shipped] | `kb916 power`, `omg mouse battery` (mouse code-tested) |
| Sleep timer | [shipped] | `kb916 set sleep`, `profile get`, web setting page — live-verified |
| Desired-state JSON config | [partial] | `omg config schema/get/validate/diff/verify/apply/rollback` (Draft 2020-12 artifact shared with Web AJV validator, per-section snapshot+journal). CLI apply covers khub916 incl. `advanced_keys`, compx `settings`/`lighting` patch+replace, he-v2 settings/lighting/perf (he-v2 keymap `not_applied`); `get`/`diff`/`verify` dispatch khub916/compx/he-v2. Web Custom config applies the khub916 subset only; compx/he-v2 report `not_applied` there (`web/src/config-apply.ts`, `docs/device-config-schema.md`). Synthetic/mock-tested; no live apply evidence claimed for the newest sections |
| Power saving | [partial] | sleep covers part of it |
| Debounce | [missing] | no protocol evidence |
| NKRO/6KRO | [missing] | — |
| Key repeat | [missing] | — |
| Switch/firmware/hw rev info | [shipped] | `kb916 info` (UUID, catalog model, firmware), `kb info`, `mouse fw` |
| Diagnostics | [partial] | CLI: `omg diagnose` (enumeration-only, opens nothing, omits paths/serials), `omg probe [--deep]`, `omg kb916 doctor fn`. Web: Diagnostics page shipped (`web/src/diagnostics.ts`, bead `oq2` closed) — read-only connection/input-report/key-test/Fn-doctor/chatter-cadence views. No protocol-level latency/matrix telemetry exists to measure |
| Latency / matrix / chatter / response / rollover tests | [partial] | Web Diagnostics derives chatter/cadence/rollover from passive boot-keyboard input reports + a read-only round-trip probe (`web/src/diag-core.ts`, bead `7l0` closed); no firmware timing telemetry, so these are host-side observations, not device measurements |
| Connection quality | [partial] | Web Diagnostics shows transport/session state (poison reason, write gate, reconnect) + manual round-trip probe; CLI `omg device status`/`diagnose` cover enumeration state |

## I. Layout editor (17 items)

| Item | Status | Evidence |
|---|---|---|
| Physical layout select (K1 Pro 87-key) | [shipped] | `web/src/k1pro-layout.ts` — physical geometry is hardware truth |
| ANSI/ISO/JIS, other models | [partial] | physical layout tables in `web/src/layout-tables.ts`/`layout-model.ts`; coverage is whatever those tables encode — not a general ANSI/ISO/JIS editor |
| Position/size/gap/rotation editing | [partial] | visual-layout editor shipped (`web/src/layout-editor.ts`, bead `aur` closed): per-key position/size/rotation, localStorage only, **no HID writes** — visual layer only, firmware mapping untouched |
| Hidden + virtual keys | [partial] | hidden keycaps in the visual editor; virtual (non-physical) keys not found |
| Custom legends | [partial] | custom legends in the visual editor (`layout-editor.ts`); mapping labels still come from `keyValueLabel` |
| Multi-layer view | [partial] | layer switch exists in `remap.ts`; no overlay compare |
| Pressed/selected highlight | [partial] | selected highlight yes; live pressed state no (no input reports read in web) |
| HID usage display | [partial] | decoded labels shown; raw HID usage not surfaced |
| Layout JSON import/export | [partial] | visual-layout JSON (`visualLayoutToJson`, `layout-model.ts`); physical layout itself is fixed data |
| Validation, theme | [partial] | theme = vendor dark/lime CSS (`style.css`); no validation |

Physical vs visual vs mapping separation: **partially** — `k1pro-layout.ts`
is physical truth and `keypool.ts`/`remap.ts` is mapping, but there is no
separate editable *visual* layout layer.

## J. Profile / preset management (24 items)

| Item | Status | Evidence |
|---|---|---|
| Multi-profile CRUD, switch | [partial] | khub916 firmware has a fixed profile blob (cmd 132/4), no known profile slots; Web saved profiles = named history snapshots with manual switch (`web/src/profile-switcher.ts`). HE profile slots exist via `omg kb` / `omg profile watch` (code-tested) |
| Per game/app/OS/user/work profiles | [partial] | CLI: `omg runtime foreground` switches khub916 **lighting** (compositions/scripts) by frontmost app — Windows/X11/macOS, Wayland unsupported, synthetic-tested (`docs/foreground-profiles.md`); `omg profile watch` auto-switches HE profile index by app (macOS, code-tested). Web: manual profile switch only — a browser page cannot detect the foreground app. No OS/user/work profile model |
| Full + section backup/restore | [partial] | `omg profile export/import` schema v1 — HE/mouse + khub916 wired section-wise import; wireless/screen/spark skipped (`crates/omg/src/profile.rs`, README) |
| Compare, version history | [shipped] | Web version history + per-section diff + restore (`web/src/profiles.ts`, `profile-history.ts`, bead `th0` closed); CLI config snapshot/rollback |
| Auto-snapshot before write | [partial] | CLI `profile import`/`config apply` snapshot before writing; Web writes go through `snapshotBeforeWrite` + transaction journal (`web/src/safety/`, beads `sid`/`th0` closed). Coverage is per-path — a path that bypasses the transaction layer would bypass the snapshot |
| Import/export file | [shipped] | CLI + web config page (`snapshotToJson`, `pages-secondary.ts:97`) |
| Compatibility validation, migration | [partial] | import matches by protocol+identity, section-wise with read-back; khub916 system args 4-7 never written, wireless/screen/SparkPlayJoy skipped, unknown-UUID board needs `--allow-unknown-model` (README §Profiles). No schema-version migration path beyond v1 |
| Opt-in cloud sync | [missing] | — (offline-first; would need explicit opt-in design) |
| Template library | [missing] | — |

## Agent checklist (62 items, 6 categories)

The agent layer exists: `web/src/agent/` (action-schema, device-context,
planner, validator, simulator, dry-run, executor, intent) behind the Web
Assistant page (`web/src/assistant.ts`), plus the CLI agent surface
(`--json`, `omg cli-schema`, `omg device`, `omg config`, `omg plan`,
`omg mcp-manifest`, `omg completions`, `omg man`). All of it is
synthetic/smoke-tested; no agent path has separate live-hardware
verification beyond the underlying khub916 writes. Status by category:

| Category | Items | Status |
|---|---|---|
| Device intelligence (10) | enumerate, identify model/protocol/firmware, capability query, battery, link state, supported-feature list, version compat, diagnostics summary, explain device, health | [partial] — `omg devices/diagnose/probe/device list\|inspect\|capabilities\|status --json`, capability registry (`web/src/core/`), `buildDeviceContext` (`web/src/agent/device-context.ts`), Web Diagnostics page. No single "explain my keyboard" report beyond capability/context dumps |
| Natural-language customization (10) | parse requests → keymap/lighting/macro/profile ops | [partial] — rule-based intent parser + Assistant page (`web/src/agent/intent.ts`, `assistant.ts`, bead `7js` closed); coverage is the op vocabulary in `docs/agent-api.md`, not open-ended NL |
| Planning (10) | op list, diff preview, conflict detection, dependency ordering, dry-run, cost/impact estimate, rollback plan, capability check, multi-device plan, partial apply | [partial] — planner/validator/simulator/dry-run (`web/src/agent/`), CLI `omg plan` + `config apply` plan-hash dry run. Multi-device plans exist in plan JSON (bead `yib` closed); cost/impact estimation is preview/diff only |
| Execution (10) | approve gate, transaction, verify, journal, timeout/retry, abort, progress, partial-failure report, idempotency, audit | [partial] — Web transaction executor + journal + audit log (`web/src/safety/`, `agent/executor.ts`); CLI `--yes` (+ `--approve <plan_hash>`) + read-back verify + snapshot rollback. Idempotency is not a documented guarantee |
| Learning/assistance (10) | presets, suggestions, unused-key analysis, layout generator, troubleshooting hints, migration help, profile generation, simulator | [partial] — simulator (`agent/simulator.ts`), lighting scenes/presets, Fn doctor + diagnostics hints. No unused-key analysis, layout generator or profile generation found |
| Tools & interoperability (12) | CLI `--json`, WebHID transport, profile JSON schema, MCP/tool manifest, batch ops, scripting hooks, export formats, event stream, remote trigger (opt-in), SDK surface, docs for agents, versioned API | [partial] — CLI `--json` + `cli-schema` + generated MCP manifest (`omg mcp-manifest`, `docs/mcp-manifest.json`) + completions/man pages + profile/config/plan JSON + Rhai effect scripts + foreground profiles shipped. No event stream, remote trigger or SDK package; API versioning is schema-version fields only |

## Safety levels L0–L4 (current enforcement)

| Level | Definition | Current state |
|---|---|---|
| L0 read-only | automatic | [shipped] — all reads need no flag; `omg probe`, web page loads |
| L1 draft/preview | automatic | [partial] — staged edits (`remap.ts`/`macro.ts`), keymap diff preview (`keymap-diff.ts`), agent dry-run/simulator, `profile import --dry-run`, `config apply` plan+hash. Preview shapes differ per surface; no single unified diff format |
| L2 remap/lighting/macro | approval before write | [partial] — CLI: `--yes` + printed change + read-back verify (selected paths live-verified on K1 Pro). Web: styled confirm/preview modal (`web/src/modal.ts`, bead `sfa` closed) + transaction executor; native `window.confirm` is gone from the write paths checked |
| L3 polling/calibration | separate confirmation + impact | [partial] — CLI requires `--yes`; polling restart documented; **no dedicated impact-explanation UX**; calibration is HE-only code-tested |
| L4 factory reset/firmware/bootloader | never for agent | [shipped as omission] — blacklists enforced in `crates/proto-he/src/lib.rs:21`, `crates/proto-mouse/src/lib.rs:13,65` (`WRITABLE` ranges), `crates/proto-khub916/src/lib.rs:50`, `wireless.rs:26`; no code path exists |
