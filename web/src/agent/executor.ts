/**
 * Plan executor — `docs/archive/AGENT-ARCHITECTURE.md` §1/§4 and SAFETY-SPEC §4.
 *
 * HARD RULE (vision "Strategic rules" #1): agents never call HID writes
 * directly. `executePlan()` lowers each validated `AgentOp` into
 * `PlannedOp`s whose `apply()` closures call the session's existing
 * read-back-verified write methods, then runs them through
 * `safety/transaction.ts::runTransaction` — policy approval, sequential
 * execution, stop-on-first-failure and the honest journal all apply.
 *
 * `dryRun: true` returns the plan + validation + a `dryRun()` preview and
 * NEVER invokes `apply` — safe for "what would this do?".
 *
 * The session contract (`AgentSession`) is structural: `Khub916Session`
 * (hid.ts) satisfies it; tests inject mocks. Every write method is
 * optional — a missing path fails honestly inside the transaction
 * instead of being silently skipped.
 */

import { parseStepsJson } from '../proto/macro916.ts';
import {
  buildMacroRegion,
  macroKeyValue,
  parseMacroRegion,
  type MacroEntry,
} from '../proto/macro916.ts';
import {
  COLOR_MODEL,
  CUSTOM_LIGHT_SLOTS,
  decodeLightState,
  lightModeInfo,
  parseColor,
  withGroupColor,
  withLightMode,
  type Rgb,
} from '../proto/light.ts';
import { normalizeBlob, planMt, planSocd, planTgl, type AdvPlan } from '../proto/advkey916.ts';
import { LIGHT_DATA_BYTES, PROFILE_BYTES, decodeKeyValue, profileWithSleepSeconds } from '../proto/khub916.ts';
import { MACRO_REGION_BYTES } from '../proto/macro916.ts';
import { guardKeymapBase, systemKeymapSkipReason } from '../keymap-guard.ts';
import { planRestore, restoreSkipped, type RestoreWriter } from '../safety/rollback.ts';
import { snapshotIdentityMismatch, type SnapshotIdentity, type SnapshotStore } from '../safety/snapshots.ts';
import {
  dryRun as txDryRun,
  runTransaction,
  type DryRunPlan,
  type PlannedOp,
  type TransactionOptions,
  type TransactionResult,
  type WriteOutcomeLike,
} from '../safety/transaction.ts';
import type { AgentOp } from './action-schema.ts';
import type { DeviceContext, DeviceReader } from './device-context.ts';
import type { AgentPlan, AgentPlanOp } from './planner.ts';
import { validatePlanAgainstContext, type PlanValidation } from './validator.ts';

// ── Session contract ───────────────────────────────────────────────────

/**
 * Everything the executor may call on a device session. Read methods
 * come from `DeviceReader` (device-context.ts); write methods mirror
 * `RestoreWriter` (safety/rollback.ts) plus the adv-key and
 * key-configuration channels. All optional — lowering fails honestly
 * when a path is absent.
 */
export interface AgentSession extends DeviceReader, RestoreWriter {
  snapshotIdentity?(): SnapshotIdentity | Promise<SnapshotIdentity>;
  writeKeymap?(layer: number, system: number, values: readonly number[]): Promise<WriteOutcomeLike>;
  writeKeyConfiguration?(values: readonly number[]): Promise<WriteOutcomeLike>;
  writeProfile?(blob: Uint8Array): Promise<WriteOutcomeLike>;
  writeLightData?(data: Uint8Array): Promise<WriteOutcomeLike>;
  writeCustomLightColors?(colors: readonly Rgb[]): Promise<WriteOutcomeLike>;
  writeMacroRegion?(data: Uint8Array): Promise<WriteOutcomeLike>;
  writeAdvKeyConfig?(blob: Uint8Array): Promise<WriteOutcomeLike>;
}

export interface ExecuteOptions {
  /** The resolved device session (writes go through its verified methods). */
  session: AgentSession;
  /**
   * Approval gate forwarded to `runTransaction`. `true` approves every
   * gated op; a function is called per L2/L3 op; omitted/false denies —
   * the safety-first default.
   */
  approve?: boolean | TransactionOptions['approve'];
  /** When true, return plan + validation + preview; nothing is sent. */
  dryRun?: boolean;
  /** Device context for the validator; strongly recommended. */
  context?: DeviceContext;
  /** SnapshotStore for restore_snapshot ops. */
  snapshots?: SnapshotStore;
  /** Audit sink forwarded to the transaction. */
  audit?: TransactionOptions['audit'];
}

export interface ExecuteResult {
  ok: boolean;
  dryRun: boolean;
  plan: AgentPlan;
  validation: PlanValidation;
  /** Policy preview — present on dry runs (and real runs, harmless). */
  preview?: DryRunPlan;
  /** Full transaction journal — present on real runs. */
  tx?: TransactionResult;
  /** Labels of ops that applied successfully. */
  applied: string[];
  /** First failure description, when the run stopped early. */
  failed?: string;
  /** True when every applied op verified its read-back. */
  verified: boolean;
  errors: string[];
  /** Explicit skip report (e.g. system keymap args 4–7 in a restore). */
  skipped?: string[];
}

// ── Lowering helpers ───────────────────────────────────────────────────

function msg(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

function need<T>(fn: T | undefined, name: string): T {
  if (fn === undefined) {
    throw new Error(`no ${name} path on this session`);
  }
  return fn;
}

/** arg = layer | system<<2 — same packing as hid.ts writeKeymap. */
function keymapArg(layer: number, system: number): number {
  return (layer & 3) | ((system & 1) << 2);
}

async function rawKeymapValues(session: AgentSession, arg: number): Promise<number[]> {
  if (session.keyValues) {
    return (await session.keyValues(arg)).map((v) => v >>> 0);
  }
  if (session.keymap) {
    const decoded = await session.keymap(arg);
    return decoded.map((e) => e.value >>> 0);
  }
  throw new Error('no keymap read path on this session');
}

/**
 * Read the current u32 table for a trusted layer (system 0 only) as a
 * whole-table write base (§Safety 6): complete 126..128 slots, exact
 * length cross-checked against a sibling trusted arg. Short/garbled
 * reads throw before any write is built — never zero-grown.
 */
async function readKeymapValues(
  session: AgentSession,
  layer: number,
  system: number,
): Promise<number[]> {
  const arg = keymapArg(layer, system);
  if ((system & 1) !== 0) throw new Error(systemKeymapSkipReason(arg));
  const values = guardKeymapBase(await rawKeymapValues(session, arg), { arg });
  const sibling = arg ^ 1;
  const reference = (await rawKeymapValues(session, sibling)).length;
  return guardKeymapBase(values, { arg, expectedLen: reference });
}

/** Patch `values` with sparse entries — indices must already exist in
 *  the guarded base; the table is never zero-grown to fit an index. */
function patchValues(
  values: readonly number[],
  entries: readonly { index: number; value: number }[],
): number[] {
  const out = guardKeymapBase(values, {});
  for (const e of entries) {
    if (!Number.isInteger(e.index) || e.index < 0 || e.index >= out.length) {
      throw new Error(
        `keymap index ${e.index} out of range: the guarded base has ${out.length} slots — nothing was sent`,
      );
    }
    const old = out[e.index] ?? 0;
    const next = e.value >>> 0;
    if (old !== next && old !== 0 && decodeKeyValue(old).kind === 'unknown') {
      throw new Error(
        `keymap slot ${e.index} holds opaque value 0x${old.toString(16)} (unknown tag) — refusing to overwrite it; nothing was sent`,
      );
    }
    if (old !== next && next !== 0 && decodeKeyValue(next).kind === 'unknown') {
      throw new Error(
        `keymap slot ${e.index}: new value 0x${next.toString(16)} has an unknown tag — refusing to write an undocumented encoding; nothing was sent`,
      );
    }
    out[e.index] = next;
  }
  return out;
}

// ── Per-op lowering ────────────────────────────────────────────────────

function lowerSetKeymap(pop: AgentPlanOp, session: AgentSession): PlannedOp[] {
  const op = pop.op as Extract<AgentOp, { op: 'set_keymap' }>;
  const layer = op.layer;
  const system = op.system ?? 0;
  return [
    {
      type: 'keymap_write',
      section: 'keymap',
      label: pop.diff,
      payload: { layer, system, entries: op.entries },
      apply: async () => {
        const current = await readKeymapValues(session, layer, system);
        const values = patchValues(current, op.entries);
        const w = need(session.writeKeymap, 'keymap');
        return w.call(session, layer, system, values);
      },
    },
  ];
}

function lowerSetLight(pop: AgentPlanOp, session: AgentSession): PlannedOp[] {
  const op = pop.op as Extract<AgentOp, { op: 'set_light' }>;
  const cfg = (typeof op.config === 'object' && op.config !== null
    ? op.config
    : {}) as Record<string, unknown>;
  const keys = (typeof cfg.keys === 'object' && cfg.keys !== null
    ? cfg.keys
    : {}) as Record<string, unknown>;
  const ops: PlannedOp[] = [];

  const hasProfileFields =
    cfg.mode !== undefined ||
    cfg.speed !== undefined ||
    cfg.brightness !== undefined ||
    cfg.color_model !== undefined;

  if (hasProfileFields) {
    ops.push({
      type: 'settings_write',
      section: 'lighting',
      label: `${pop.diff} (mode/speed/brightness)`,
      payload: { mode: cfg.mode, speed: cfg.speed, brightness: cfg.brightness, color_model: cfg.color_model },
      apply: async () => {
        const readProfile = need(session.profile?.bind(session), 'profile');
        const writeProfile = need(session.writeProfile, 'profile');
        const profile = await readProfile();
        if (profile.raw.length !== PROFILE_BYTES) {
          throw new Error(
            `profile read ${profile.raw.length} bytes, expected exactly ${PROFILE_BYTES} — nothing was sent`,
          );
        }
        const cur = decodeLightState(profile.raw);
        if (cur === null) {
          throw new Error('set_light: profile is undecodable — aborting instead of defaulting mode/speed/brightness to 0; nothing was sent');
        }
        if (typeof cfg.mode === 'number' && !lightModeInfo(cfg.mode)) {
          throw new Error(`set_light: mode ${cfg.mode} is not a known lighting mode — refusing to write it`);
        }
        if (typeof cfg.mode !== 'number' && !lightModeInfo(cur.mode)) {
          throw new Error(`set_light: current mode ${cur.mode} is unknown — it may only be kept unchanged, not edited`);
        }
        const mode = typeof cfg.mode === 'number' ? cfg.mode : cur.mode;
        const speed = typeof cfg.speed === 'number' ? cfg.speed : cur.speed;
        const bright = typeof cfg.brightness === 'number' ? cfg.brightness : cur.brightness;
        const colorModel =
          typeof cfg.color_model === 'number' ? cfg.color_model : cur.colorModel;
        const blob = withLightMode(profile.raw, mode, speed, bright, colorModel);
        return writeProfile.call(session, blob);
      },
    });
  }

  // Group colour for the active mode (top-level `color` or `keys.color`).
  const groupColorInput = cfg.color ?? keys.color;
  if (groupColorInput !== undefined) {
    ops.push({
      type: 'light_write',
      section: 'lighting',
      label: `${pop.diff} (group colour)`,
      apply: async () => {
        const readData = need(session.lightColorData?.bind(session), 'light-data');
        const writeData = need(session.writeLightData, 'light-data');
        const readProfile = session.profile?.bind(session);
        let mode: number;
        if (typeof cfg.mode === 'number') {
          if (!lightModeInfo(cfg.mode)) {
            throw new Error(`set_light: mode ${cfg.mode} is not a known lighting mode — refusing to write it`);
          }
          mode = cfg.mode;
        } else if (readProfile) {
          const profile = await readProfile();
          const cur = decodeLightState(profile.raw);
          if (cur === null) {
            throw new Error('set_light: profile is undecodable — aborting instead of defaulting the mode to 0; nothing was sent');
          }
          if (!lightModeInfo(cur.mode)) {
            throw new Error(`set_light: current mode ${cur.mode} is unknown — group colour for an unknown mode is refused`);
          }
          mode = cur.mode;
        } else {
          throw new Error('set_light: no mode given and no profile read path — refusing to default the mode to 0');
        }
        const blob = await readData();
        if (blob.length !== LIGHT_DATA_BYTES) {
          throw new Error(
            `light data read ${blob.length} bytes, expected exactly ${LIGHT_DATA_BYTES} — nothing was sent`,
          );
        }
        const next = withGroupColor(blob, mode, parseColor(groupColorInput, 'set_light colour'));
        if (next === null) {
          throw new Error(`light mode ${mode} has no colour slot in the device blob`);
        }
        return writeData.call(session, next);
      },
    });
  }

  // Full 126-slot custom colour table.
  if (Array.isArray(keys.colors)) {
    ops.push({
      type: 'light_write',
      section: 'lighting',
      label: `${pop.diff} (126 custom colours)`,
      apply: async () => {
        const write = need(session.writeCustomLightColors, 'custom-light-colours');
        const colors = (keys.colors as unknown[]).map((c) => parseColor(c, 'set_light keys.colors'));
        return write.call(session, colors);
      },
    });
  }

  // Sparse per-slot colour entries → read-modify-write the 126 table.
  if (Array.isArray(keys.entries)) {
    ops.push({
      type: 'light_write',
      section: 'lighting',
      label: `${pop.diff} (${(keys.entries as unknown[]).length} colour slot(s))`,
      apply: async () => {
        const readColors = need(session.customLightColors?.bind(session), 'custom-light-colours');
        const write = need(session.writeCustomLightColors, 'custom-light-colours');
        const current = await readColors();
        if (current.length !== CUSTOM_LIGHT_SLOTS) {
          throw new Error(
            `custom colours read ${current.length} slots, expected exactly ${CUSTOM_LIGHT_SLOTS} — refusing to zero-pad a short table`,
          );
        }
        const table: Rgb[] = current.map((c) => ({ r: c.r & 0xff, g: c.g & 0xff, b: c.b & 0xff }));
        for (const [i, e] of (keys.entries as unknown[]).entries()) {
          if (typeof e !== 'object' || e === null) {
            throw new Error(`set_light keys.entries[${i}] is not an object`);
          }
          const entry = e as Record<string, unknown>;
          // `index`/`pos` are the 0..125 colour slot (same range the
          // safety validator enforces — see validateLightConfig).
          const index = entry.index ?? entry.pos;
          if (typeof index !== 'number' || !Number.isInteger(index) || index < 0 || index >= CUSTOM_LIGHT_SLOTS) {
            throw new Error(`set_light keys.entries[${i}]: index/pos must be an integer 0..${CUSTOM_LIGHT_SLOTS - 1}`);
          }
          table[index] = parseColor(entry.color, `set_light keys.entries[${i}].color`);
        }
        return write.call(session, table);
      },
    });
  }

  if (ops.length === 0) {
    // validateLightConfig guarantees ≥1 field; anything unmapped lands here.
    throw new Error('set_light config has no mapped device write (preset/gradient fields are rejected at validation)');
  }
  return ops;
}

function lowerSetMacro(pop: AgentPlanOp, session: AgentSession): PlannedOp[] {
  const op = pop.op as Extract<AgentOp, { op: 'set_macro' }>;
  // Pre-parse steps OUTSIDE apply: conversion errors become plan errors,
  // not mid-transaction failures.
  const stepsInput = op.delete
    ? null
    : parseStepsJson(JSON.stringify(op.steps ?? { steps: [] }));
  let boundIndex = -1;

  const regionOp: PlannedOp = {
    type: 'macro_write',
    section: 'macro',
    label: pop.diff,
    payload: { name: op.name, index: op.index, delete: op.delete === true },
    apply: async () => {
      const readRegion = need(session.macroRegion?.bind(session), 'macro-region');
      const writeRegion = need(session.writeMacroRegion, 'macro-region');
      const region = await readRegion();
      if (region.length !== MACRO_REGION_BYTES) {
        throw new Error(
          `macro region read ${region.length} bytes, expected exactly ${MACRO_REGION_BYTES} — refusing to rebuild on a short base`,
        );
      }
      const entries = parseMacroRegion(region); // strict: malformed aborts pre-write

      let target = -1;
      if (op.name !== undefined) {
        const want = op.name.toLowerCase();
        target = entries.findIndex((e) => e.name.toLowerCase() === want);
      } else if (op.index !== undefined) {
        target = op.index < entries.length ? op.index : -1;
      }

      if (op.delete) {
        if (target < 0) {
          throw new Error(`no macro '${op.name ?? `#${op.index}`}' to delete`);
        }
        entries.splice(target, 1);
        boundIndex = -1;
      } else {
        const name =
          op.name ??
          stepsInput?.name ??
          (target >= 0 ? entries[target]?.name : undefined) ??
          `macro-${entries.length}`;
        const entry: MacroEntry = { name, steps: stepsInput?.steps ?? [] };
        if (target >= 0) {
          entries[target] = entry;
          boundIndex = target;
        } else {
          entries.push(entry);
          boundIndex = entries.length - 1;
        }
      }

      const next = buildMacroRegion(entries);
      return writeRegion.call(session, next);
    },
  };

  const ops: PlannedOp[] = [regionOp];

  if (!op.delete && op.bind_key !== undefined) {
    ops.push({
      type: 'keymap_write',
      section: 'keymap',
      label: `${pop.diff} (key bind)`,
      payload: { bind_key: op.bind_key, bind_layer: op.bind_layer ?? 0 },
      apply: async () => {
        if (boundIndex < 0) {
          throw new Error('macro bind: the macro write did not produce an entry index');
        }
        const layer = op.bind_layer ?? 0;
        const current = await readKeymapValues(session, layer, 0);
        const values = patchValues(current, [
          {
            index: op.bind_key as number,
            value: macroKeyValue(op.macro_type ?? 1, op.loop ?? 1, boundIndex),
          },
        ]);
        const w = need(session.writeKeymap, 'keymap');
        return w.call(session, layer, 0, values);
      },
    });
  }
  return ops;
}

function lowerSetAdv(pop: AgentPlanOp, session: AgentSession): PlannedOp[] {
  const op = pop.op as Extract<AgentOp, { op: 'set_adv' }>;
  // Key refs must already be numeric — the planner resolves layout names.
  const num = (v: number | string | undefined, what: string): number => {
    if (typeof v !== 'number' || !Number.isInteger(v)) {
      throw new Error(`set_adv ${what} was not resolved to a keymap index`);
    }
    return v;
  };
  const tap = typeof op.tap === 'number' ? op.tap : null;
  const hold = typeof op.hold === 'number' ? op.hold : null;

  return [
    {
      type: 'adv_write',
      section: 'advkeys',
      label: pop.diff,
      payload: { mode: op.mode },
      apply: async () => {
        const readBlob = need(session.advKeyConfig?.bind(session), 'adv-key-config');
        const writeKm = need(session.writeKeyConfiguration, 'key-configuration');
        const writeBlob = need(session.writeAdvKeyConfig, 'adv-key-config');

        const blob = normalizeBlob(await readBlob()); // throws on short — pre-write
        // keyConfiguration() is the vendor 0/2 arg-0 channel the adv
        // planners rewrite; keyValues(0) is the fallback read.
        const km = session.keyConfiguration
          ? await session.keyConfiguration()
          : session.keyValues
            ? await session.keyValues(0)
            : (() => {
                throw new Error('no keymap read path for adv keys');
              })();

        const kmBase = guardKeymapBase(km, { arg: 0 });
        let plan: AdvPlan;
        if (op.mode === 'mt') {
          if (tap === null || hold === null) throw new Error('set_adv mt: tap/hold missing');
          const time = Math.min(0xffff, Math.max(0, Math.round((op.hold_ms ?? 200) / 10)));
          plan = planMt(blob, kmBase, num(op.key, 'key'), tap, hold, time);
        } else if (op.mode === 'socd') {
          plan = planSocd(
            blob,
            kmBase,
            num(op.key_a, 'key_a'),
            num(op.key_b, 'key_b'),
            op.direction ?? 0,
          );
        } else {
          plan = planTgl(blob, kmBase, num(op.key, 'key'), num(op.toggle, 'toggle'));
        }

        // Vendor order: keymap channel first, then the history blob
        // (advkeys.ts::set — same two writes).
        const kmOut = await writeKm.call(session, plan.keymap);
        const blobOut = await writeBlob.call(session, plan.blob);
        return { verified: kmOut.verified !== false && blobOut.verified !== false };
      },
    },
  ];
}

function lowerRestoreSnapshot(
  pop: AgentPlanOp,
  session: AgentSession,
  snapshots: SnapshotStore | undefined,
): PlannedOp[] {
  const op = pop.op as Extract<AgentOp, { op: 'restore_snapshot' }>;
  if (!snapshots) {
    throw new Error('restore_snapshot needs a SnapshotStore — none supplied');
  }
  const snap = snapshots.get(op.id);
  if (!snap) {
    throw new Error(`no snapshot '${op.id}' — it may have been pruned`);
  }
  // planRestore produces policy-typed PlannedOps bound to the session's
  // verified write methods — the same path the UI restore uses.
  const ops = planRestore(snap, session, op.sections);
  if (!session.snapshotIdentity || ops.length === 0) return ops;
  // Identity gate runs inside the first op's apply(), before any write:
  // a snapshot from a different model is refused, never silently applied.
  const first = ops[0]!;
  const origApply = first.apply;
  let checked = false;
  first.apply = async () => {
    if (!checked) {
      checked = true;
      const current = await session.snapshotIdentity!();
      const mismatch = snapshotIdentityMismatch(snap, current);
      if (mismatch && 'refuse' in mismatch) {
        throw new Error(
          `refusing to restore snapshot: ${mismatch.refuse} — restore to a different model needs an explicit override; nothing was sent`,
        );
      }
    }
    return origApply();
  };
  return ops;
}

function lowerSetProfileSection(pop: AgentPlanOp, session: AgentSession): PlannedOp[] {
  const op = pop.op as Extract<AgentOp, { op: 'set_profile_section' }>;
  return [
    {
      type: 'settings_write',
      section: 'profile',
      label: pop.diff,
      payload: { section: op.section, value: op.value },
      apply: async () => {
        const readProfile = need(session.profile?.bind(session), 'profile');
        const writeProfile = need(session.writeProfile, 'profile');
        const profile = await readProfile();
        if (profile.raw.length !== PROFILE_BYTES) {
          throw new Error(
            `profile read ${profile.raw.length} bytes, expected exactly ${PROFILE_BYTES} — nothing was sent`,
          );
        }
        let blob: Uint8Array;
        if (op.section === 'sleep_seconds') {
          blob = profileWithSleepSeconds(profile.raw, op.value);
        } else {
          throw new Error(`unsupported profile section '${op.section}'`);
        }
        return writeProfile.call(session, blob);
      },
    },
  ];
}

function lowerOp(
  pop: AgentPlanOp,
  session: AgentSession,
  snapshots: SnapshotStore | undefined,
): PlannedOp[] {
  switch (pop.op.op) {
    case 'set_keymap':
      return lowerSetKeymap(pop, session);
    case 'set_light':
      return lowerSetLight(pop, session);
    case 'set_macro':
      return lowerSetMacro(pop, session);
    case 'set_adv':
      return lowerSetAdv(pop, session);
    case 'restore_snapshot':
      return lowerRestoreSnapshot(pop, session, snapshots);
    case 'set_profile_section':
      return lowerSetProfileSection(pop, session);
    default:
      throw new Error(`unknown op kind '${String((pop.op as AgentOp).op)}'`);
  }
}

// ── Public API ─────────────────────────────────────────────────────────

/**
 * Execute a plan. Order of gates:
 *
 *   schema (plan.valid) → context validation → lowering → dry-run preview
 *   or `runTransaction`.
 *
 * A plan that fails any gate returns `ok:false` with `errors` and NEVER
 * touches the device. `dryRun:true` additionally skips `runTransaction`
 * entirely — `apply` closures are built but never invoked.
 */
export async function executePlan(
  plan: AgentPlan,
  opts: ExecuteOptions,
): Promise<ExecuteResult> {
  const dry = opts.dryRun === true;
  const base: ExecuteResult = {
    ok: false,
    dryRun: dry,
    plan,
    validation: { ok: false, errors: [], warnings: [] },
    applied: [],
    verified: false,
    errors: [],
  };

  // 1–2. Schema + context gates (context optional but recommended).
  const validation: PlanValidation = opts.context
    ? validatePlanAgainstContext(plan, opts.context)
    : plan.valid
      ? { ok: true, errors: [], warnings: plan.warnings }
      : { ok: false, errors: [...plan.errors], warnings: plan.warnings };
  base.validation = validation;
  base.errors.push(...validation.errors);

  // 3. Lower ops → PlannedOps. Lowering is pure (closures not invoked);
  //    failures become plan errors, not transaction entries.
  const planned: PlannedOp[] = [];
  const skipped: string[] = [];
  for (const pop of plan.ops) {
    if (pop.op.op === 'restore_snapshot' && opts.snapshots) {
      const snap = opts.snapshots.get(pop.op.id);
      if (snap) skipped.push(...restoreSkipped(snap, pop.op.sections));
    }
    try {
      planned.push(...lowerOp(pop, opts.session, opts.snapshots));
    } catch (e) {
      base.errors.push(`${pop.diff}: ${msg(e)}`);
    }
  }
  if (skipped.length) base.skipped = skipped;
  base.preview = txDryRun(planned);

  if (!plan.valid || !validation.ok || base.errors.length > 0) {
    return base;
  }

  if (dry) {
    base.ok = true;
    base.verified = true; // nothing was written — nothing to verify
    return base;
  }

  // 4. Real run — the ONLY path to device writes.
  const approve =
    opts.approve === true
      ? () => true
      : typeof opts.approve === 'function'
        ? opts.approve
        : undefined;

  const tx = await runTransaction(planned, {
    approve,
    audit: opts.audit,
    session: opts.session,
  });
  base.tx = tx;
  base.applied = tx.journal.filter((j) => j.result !== 'failed').map((j) => j.label ?? j.op);
  const firstFail = tx.journal.find((j) => j.result === 'failed');
  if (firstFail) base.failed = firstFail.error;
  base.verified = tx.journal.every((j) => j.result !== 'unverified' && j.result !== 'failed');
  base.ok = tx.ok && tx.completed;
  return base;
}
