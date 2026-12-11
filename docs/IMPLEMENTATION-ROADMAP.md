# Implementation Roadmap

Maps `docs/archive/vision-full-custom.md` §8 phases to beads. Ordering is
P0-first; dependencies noted as `→`. Reconciled 2026-12-11: most Phase 0-5
rows below have **landed** (bead closed) — the tables are kept as the
phase map, with a Status column note where the original text went stale.
Bead status in `.beads/issues.jsonl` wins over this prose (see
`docs/README.md`).

Status snapshot (2026-12-11): only wired khub916 (K1 Pro) is
live-verified, and only for selected paths. HE v2, Compx, SparkPlayJoy,
wireless and K98 screen are code-verified/synthetic-tested at best —
every phase that touches them stays behind the capability registry so
unverified features are gated, never faked. Batches 1-16 additionally
landed keylux safety/diagnose/effects, audit fixes, profile import (#16),
config completeness (#17), release/Nix/installer/completions/man/MCP,
Rhai effect scripts and foreground profiles — all synthetic/mock-tested
except the earlier K1 Pro wired live work.

**Open beads:** `dd0` (cmd-18 adv-history persistence), `urr`
(SparkPlayJoy web/TUI heatmap), `0oc` (HE hardware verify), `w80`
(wireless verify), `9he` (K98 screen), `85z` (mouse hardware verify),
`0l4` (opt-in cloud sync). **In progress:** `2c7` (beat motion engine
v2, pending visual verify).

**`ra1` note:** bead `ra1` (khub916-profile-import) is closed with the
vague close_reason `done`; it was effectively closed before the work was
demonstrated. The actual delivery is batch 13 / issue #16: section-wise
khub916 wired profile import (keymap 0-3, profile blob, custom colours,
full-export light/macro/adv; system args 4-7 never written;
wireless/screen skipped), synthetic/mock-tested only. Do not cite `ra1`'s
closure as verification evidence. (`br` is not installed in every
environment; this note is the record until the bead close_reason is
amended with the tracker CLI.)

## Phase 0 — Safety & Architecture (P0/P1)

_Landed:_ `zlb`, `sid`, `sfa`, `y6s` and the risk-fix rows are closed
beads; the table below is the original phase map.

Foundation everything else stands on. No user-visible features except the
modal swap and validation hardening.

| Bead | Title | Deps | Notes |
|---|---|---|---|
| `zlb` | capability registry + device model + feature gating | — | `web/src/core/*`; export `getCapabilities(device)` + tests; page gating follow-up |
| `sid` | validation + policy + snapshots + transaction + journal | `zlb` | `web/src/safety/*`; L0–L4 per SAFETY-SPEC §3 |
| `sfa` | styled confirm/preview modal replacing native dialogs | — | can land before `sid`; modal shell reused by transaction preview later |
| `y6s` | harden profile import validation | `sid` (or minimal local validators first) | fixes §4.2 R1 |
| *(new)* `snp-full` | multi-section restore: journal + partial-failure rollback | `sid` | §4.2 R2 |
| *(new)* `light-abort` | lighting multi-write stop-on-failure + partial report | `sid` | §4.2 R4 |
| *(new)* `reconnect-ux` | show reconnected device, drop queued writes | — | §4.2 R6 |

Exit criteria: every web write flows through transaction executor;
import validation rejects bad profiles before planning; `cargo test` +
`npm build` clean.

## Phase 1 — Core Customization (P0/P1)

_Landed:_ `c8y`, `uol`, `nha`, `th0`, `8r8`, keymap-diff, layout-editor
and profile import (batch 13) are closed/delivered; see inventory.

| Bead | Title | Deps | Notes |
|---|---|---|---|
| `c8y` | keymap studio: layer manager + undo/redo + keycode search | `sid` (snapshots for undo) | remap.ts/keypool.ts only; no new protocol writes |
| `uol` | macro studio: timeline + validator | — | UI+logic on existing codec |
| `nha` | lighting studio: named scenes | — | localStorage scenes |
| `th0` | profiles: version history + diff + auto-snapshot | `sid` | depends on snapshots.ts |
| `8r8` | music-reactive lighting web page | — | **done** — `web/src/music.ts` (mic FFT → cmd-8, ≤30 fps, snapshot restore); synthetic/smoke-tested |
| *(new)* `keymap-diff` | system-level change preview/diff before Apply | `sid` | vision "top UX problem #2" |
| *(new)* `layout-editor` | physical/visual/mapping separation + layout JSON | `c8y` | vision problem #3; I-section items |
| `ra1` | whole-profile import mapping for khub916 | `y6s`, protocol work | **done in batch 13 (#16)**, synthetic only — see the `ra1` note above; khub916 import is section-wise, not whole-profile atomic |

## Phase 2 — Advanced Behaviors (P1)

_Landed:_ combo research (`0is`, protocol-verified absence) and
behavior-editor (`vzx`) closed. _Open:_ `dd0` cmd-18 persistence.

| Bead | Title | Deps | Notes |
|---|---|---|---|
| *(new)* `combo-engine` | combo/shortcut detection spec + feasibility | protocol research first | no codec support exists — start with docs/protocol evidence, may be `[missing]`-forever for khub916 |
| *(new)* `behavior-editor` | per-key "Configure key" easy/advanced flow | `c8y`, capability flags | covers C-section; MT/SOCD/TGL reuse `advkeys.ts` |
| *(new)* `advkey-verify` | resolve cmd-18 persistence on K1 Pro | hardware session | decides `verified` flag (risk R5) |

## Phase 3 — HE Performance (P1)

_Landed (synthetic only):_ `xp0` Performance Studio + HE WebHID transport.
_Open:_ `urr`, `0oc`.

All gated by capability registry; **blocked-by-hardware** for verification.

| Bead | Title | Deps | Notes |
|---|---|---|---|
| `xp0` | HE performance studio web UI | `zlb`, HE WebHID transport (`0xFFB0` in hid.ts) | actuation/RT/deadzone/DKS/MPT, travel monitor, calibration wizard |
| *(new)* `he-web-transport` | WebHID feature-report transport for HE v2 | — | prerequisite for `xp0`; mirror `crates/proto-he` |
| *(new)* `sparkplayjoy-feed` | 6×21 travel → web/TUI heatmap | hardware | roadmap item in README |
| *(new)* `he-hw-verify` | HE keyboard hardware verification pass | hardware | unblocks all 🟡 → ✅ |

## Phase 4 — Agent-first (P1/P2)

_Landed:_ `ak2`, agent-validator, `7js` Assistant, simulator, `oe4`,
desired-state config (partial coverage, see row).

| Bead | Title | Deps | Notes |
|---|---|---|---|
| `ak2` | action schema + dry-run plan/execute API | `zlb`, `sid` | `web/src/agent/*`; ops per archive/AGENT-ARCHITECTURE.md §3 |
| *(new)* `agent-validator` | validator: schema+capability+policy+conflicts | `ak2`, `sid` | planner may emit, validator decides |
| `7js` | NL→plan assistant + "Explain my keyboard" | `ak2`, `zlb` | rule-based first, P4 |
| *(new)* `simulator` | config simulator (preview effects without write) | `ak2` | differentiator; agent foundation |
| `oe4` | `docs/agent-api.md` (op vocabulary, lifecycle, policy, examples) | `ak2` | **done** — schema v1 documented; MCP manifest shipped separately (`omg mcp-manifest`, `docs/mcp-manifest.json`, generated from `cli-schema`) |
| *(new)* `desired-state-config` | schema-first desired-state JSON config (Rust `omg config` + Web Custom config) | `sid`, `ak2` | **partial** — CLI `get/diff/verify` dispatch khub916/compx/he-v2; apply covers khub916 incl. `advanced_keys`, compx patch+replace, he-v2 settings/lighting/perf (he-v2 keymap `not_applied`); Web applies khub916 subset only, compx/he `not_applied` there. Snapshot+journal+rollback shipped (`docs/device-config-schema.md`) |

## Phase 5 — Advanced Product (P2)

_Open:_ `0l4` cloud-sync, `w80` wireless-verify, `9he` k98-screen,
`85z` mouse-hw-verify. The rest landed as noted in their rows.

| Bead | Title | Deps | Notes |
|---|---|---|---|
| `0hl` + CLI | per-game/app/OS profile switching | `th0` | **partial/done** — Web manual profile switcher (browser cannot see foreground app); CLI `omg runtime foreground` (per-app lighting, Win/X11/macOS) + `omg profile watch` (HE profile, macOS). Synthetic-tested |
| `mja` | template/community presets | `nha` scenes | local presets/scenes shipped; no marketplace/community sync |
| `yib` | multi-device plans + per-device context | `ak2`, `zlb` | **done** (plan JSON device_selector); synthetic-tested |
| `7l0` | latency/matrix/chatter/rollover tests | `oq2` | **done, host-side only** — derived from passive input reports in Web Diagnostics; no firmware telemetry |
| *(new)* `cloud-sync` | opt-in sync | explicit opt-in design + privacy review | deferred; offline-first stands |
| *(new)* `wireless-verify` | khub916_wireLess live verification | hardware (dongle) | transport code done (`wireless.rs`) |
| *(new)* `k98-screen` | K98 screen GIF editor | K98 Pro hardware + `protocol-khub916-screen.md` | info/plan stubbed only |
| *(new)* `mouse-hw-verify` | Compx mouse hardware pass | hardware | all mouse features 🟡 today |

## Cross-cutting (any phase)

| Bead | Title | Notes |
|---|---|---|
| `utk` | dashboard | **done** (`web/src/dashboard.ts`) |
| `oq2` | diagnostics page | **done** (`web/src/diagnostics.ts`); L0 read-only |
| `px4` | TUI feature parity | parity pass done, then TUI **frozen** by decision (README/CONTRIBUTING) — do not claim ongoing parity |
| `e3q` | `state.ts` → device/draft/execution | **done** (`web/src/state/`) |

## Dependency graph (critical path)

```
zlb ──→ sid ──→ y6s ──→ th0 ──→ game-profiles
 │        │
 │        ├──→ c8y ──→ behavior-editor ──→ combo-engine(research)
 │        ├──→ light-abort, snp-full, reconnect-ux (risk fixes)
 │        └──→ ak2 ──→ agent-validator ──→ 7js ──→ simulator
sfa ─────┘ (independent, do early — pure UI)
8r8, nha, uol ── independent feature beads (anytime Phase 1)
xp0 ← he-web-transport ← zlb; verification blocked on hardware
```

## Ordering rules

1. `sfa` + `zlb` + `sid` first — everything else consumes them.
2. Risk fixes R1–R6 (`y6s`, `snp-full`, `light-abort`, `reconnect-ux`,
   `advkey-verify`) before or alongside Phase 1 feature work — they are
   P1 safety debt, not optional polish.
3. Never gate shipped khub916 features behind unverified HE/mouse paths;
   capability registry hides, not blocks.
4. Hardware-blocked items (`xp0` verify, `he-hw-verify`, `mouse-hw-verify`,
   `wireless-verify`, `k98-screen`, `sparkplayjoy-feed`) stay code-tested
   and flagged until a device session happens.
