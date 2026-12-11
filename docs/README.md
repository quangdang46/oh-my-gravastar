# Documentation index — which doc wins

This file ([README.md](README.md)) is the index itself.

When two docs disagree, the **winning doc** in this table is normative;
the other is history or input and must be updated to match (or archived).
Code wins over all docs for *what exists*; protocol docs win for *wire
facts* until a capture disproves them. Run `python3 scripts/docs-check.py`
after editing docs — CI runs it too.

## Topic → winning doc

| Topic | Winning doc | Notes / subordinate docs |
|---|---|---|
| Current shipped state, install, CLI examples | [../README.md](../README.md) | `omg --help` / `omg cli-schema` win for exact flags |
| Feature-by-feature status | [FEATURE-INVENTORY.md](FEATURE-INVENTORY.md) | Origin checklist: [archive/vision-full-custom.md](archive/vision-full-custom.md) |
| Open work, phase ordering, beads | [IMPLEMENTATION-ROADMAP.md](IMPLEMENTATION-ROADMAP.md) + `.beads/issues.jsonl` | Bead status wins over roadmap prose |
| Device × feature verification | [CAPABILITY-MATRIX.md](CAPABILITY-MATRIX.md) | Per-property metadata: `schemas/device-config.schema.json` wins over the matrix |
| Safety contract (blacklists, `--yes`, verify) | [../AGENTS.md](../AGENTS.md) + [plan.md](plan.md) §2 | [SAFETY-SPEC.md](SAFETY-SPEC.md) extends it (L0–L4, transactions); it does not weaken AGENTS.md |
| Scope / protocol map / milestones | [plan.md](plan.md) | §2–§3 are partly historical; the banner there says what still binds |
| khub916 wire protocol (K1/K98 wired+wireless) | [protocol-khub916.md](protocol-khub916.md) | Screen: [protocol-khub916-screen.md](protocol-khub916-screen.md) |
| HE v2 wire protocol | [protocol-he-v2.md](protocol-he-v2.md) | Research input: [research/he-macros-research.md](research/he-macros-research.md) |
| Compx mouse wire protocol | [protocol-compx-mouse.md](protocol-compx-mouse.md) | [protocol-mouse.md](protocol-mouse.md) is only a redirect stub |
| SparkPlayJoy analog protocol | [protocol-sparkplayjoy.md](protocol-sparkplayjoy.md) | Read-only; no write path |
| Advanced-behavior verdicts (MT/SOCD/combo…) | [protocol-behaviors.md](protocol-behaviors.md) | Summary rows in FEATURE-INVENTORY §C/D |
| Desired-state config (`omg config`) | [device-config-schema.md](device-config-schema.md) + `schemas/device-config.schema.json` | Input analysis: [specs/schema-coverage-and-reset-decision.md](specs/schema-coverage-and-reset-decision.md) (surface refs there are stale) |
| Web agent op contract | [agent-api.md](agent-api.md) | Rationale only: [archive/AGENT-ARCHITECTURE.md](archive/AGENT-ARCHITECTURE.md) |
| CLI plan JSON (`omg plan`) | [plan-json.md](plan-json.md) | Distinct from desired-state config and Web agent ops |
| MCP tool manifest | [mcp-manifest.json](mcp-manifest.json) (generated: `omg mcp-manifest`) | Never hand-edit; a test checks freshness |
| Lighting JSON / effect compositions | [lighting-schema.md](lighting-schema.md), [effect-compositions.md](effect-compositions.md) | |
| Rhai effect scripts | [effect-scripts.md](effect-scripts.md) | Sandbox limits there are normative |
| Foreground-app profiles | [foreground-profiles.md](foreground-profiles.md) | CLI `omg runtime foreground`; Web switching is manual only |
| Macro / adv-key schemas | [macro-schema.md](macro-schema.md), [advkeys-schema.md](advkeys-schema.md) | cmd-18 persistence caveat lives in advkeys-schema.md |
| Web UI direction | [specs/web-uiux-improvement-spec.md](specs/web-uiux-improvement-spec.md) | [UIUX-SPEC.md](UIUX-SPEC.md) remains reference for Simple/Expert detail where the spec is silent; [archive/web-ui-plan.md](archive/web-ui-plan.md) is history |
| Platforms / permissions | [platforms.md](platforms.md) | |
| Testing / CI | [testing.md](testing.md) + `.github/workflows/ci.yml` | The workflow file wins for what CI actually runs |
| CLI flag inventory | `omg cli-schema` (generated) | [archive/cli-flag-inventory.md](archive/cli-flag-inventory.md) is a 2026-11-26 snapshot |

## Decisions: config vs profile vs plan; TUI (issue #28)

- **Desired-state config (`omg config`) is the primary configuration
  surface.** New configuration features land there first: a declarative
  document, offline validation, diff/verify against live state, and a
  plan-hash-approved apply with rollback snapshot. When docs or help
  say "configure the device", they mean `omg config`.
- **Profile (`omg profile export|import`) is the backup/restore
  snapshot surface**, not a second config language. It captures raw
  readable state (including `--full` blobs config cannot express) and
  restores it section-wise. It is not deprecated and keeps working, but
  it does not grow desired-state semantics (no patch/merge/diff
  language); overlapping settings should be edited via `omg config`
  and merely backed up via `omg profile`.
- **`omg plan`** is a third, distinct surface: multi-step command plans
  with journal/rollback ([plan-json.md](plan-json.md)). It orchestrates
  CLI commands; it is neither desired-state nor a snapshot.
- **TUI (`omg-tui`) is frozen** (decided in batch 15): it builds and is
  covered by workspace checks, but new features land in CLI/PWA first
  and parity is not maintained. See [../CONTRIBUTING.md](../CONTRIBUTING.md)
  and README Limitations.

## Verification levels (use exactly these words)

- **live-verified** — exercised on real hardware; name model, connection
  (wired/2.4 GHz) and what was observed. Today that is only selected
  K1 Pro wired khub916 paths (see CAPABILITY-MATRIX.md).
- **code-verified** — logic reviewed against a documented spec/vendor
  source or captured trace; no device attached.
- **synthetic-tested** (a.k.a. code-tested) — unit/mock tests with
  captured or generated packets; this is what CI proves.
- **unverified** — spec or partial implementation exists; semantics
  uncertain (e.g. khub916 cmd-18 adv-history persistence, bead `dd0`).

Never upgrade a claim's level without the corresponding evidence, and
never mark HE / Compx mouse / SparkPlayJoy / wireless / K98-screen
behavior live-verified until a hardware session on that family happens
(open beads `0oc`, `85z`, `urr`, `w80`, `9he`).

## Archive and research provenance rules

- `docs/archive/` holds superseded docs. Each carries an ARCHIVED banner
  naming its winning doc. Do not implement from archived files; do not
  delete them (they are provenance). Archived today:
  [archive/vision-full-custom.md](archive/vision-full-custom.md),
  [archive/web-ui-plan.md](archive/web-ui-plan.md),
  [archive/AGENT-ARCHITECTURE.md](archive/AGENT-ARCHITECTURE.md),
  [archive/cli-flag-inventory.md](archive/cli-flag-inventory.md),
  [archive/ADR-full-desired-state-config.md](archive/ADR-full-desired-state-config.md),
  [archive/rust-cli-config-migration-spec.md](archive/rust-cli-config-migration-spec.md),
  [archive/next-features.md](archive/next-features.md).
  Superseded vendor bundles live in
  [archive/vendor/](archive/vendor/README.md) (he-webapp v1 + its
  2025-11 Wayback snapshot; provenance only, issue #25).
- `docs/research/` is evidence, not spec: vendor-bundle mirrors
  (`research/khub-webapp/`, `research/he-webapp/v2/`) are read-only
  provenance — never edit or delete them; superseded bundles are moved
  to `archive/vendor/` with a provenance note instead of deleted. Research notes
  ([research/keylux-lessons.md](research/keylux-lessons.md),
  [research/khub916-notes.md](research/khub916-notes.md),
  [research/aula-hub-teardown.md](research/aula-hub-teardown.md),
  [research/aula-music-engine.md](research/aula-music-engine.md),
  [research/music-reactive-feasibility.md](research/music-reactive-feasibility.md),
  [research/os-profile-mapping.md](research/os-profile-mapping.md),
  [research/reset-coverage.md](research/reset-coverage.md),
  [research/he-macros-research.md](research/he-macros-research.md))
  feed the protocol/schema docs; when a research note and a protocol
  doc disagree, the protocol doc wins and the note should say so.
- Normative protocol/safety/schema docs stay in `docs/` (not archived)
  even when partly stale — fix them in place so code comments pointing
  at them stay valid.
- New doc? Add it to the table above in the same change.
  `scripts/docs-check.py` fails if a `docs/*.md`, `docs/specs/*.md`,
  `docs/research/*.md` or `docs/archive/*.md` file is not listed here,
  if an internal Markdown link breaks, or if a known stale claim
  reappears outside `docs/archive/` and `docs/research/`.
