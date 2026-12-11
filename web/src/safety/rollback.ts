/**
 * Snapshot restore — vision-full-custom.md §4.2 "multi-section restore
 * partial failure → journal + rollback plan" and §4.4 recovery types
 * (restore point; undo ≠ factory reset).
 *
 * `restoreSnapshot` writes a stored snapshot's sections back through the
 * session's existing write APIs — the same read-back-verified methods the
 * pages use (`writeKeymap`, `writeLightData`, `writeCustomLightColors`,
 * `writeMacroRegion`, `writeProfile`). Writes go through
 * `runTransaction`, so policy approval, sequential execution, stop-on-
 * failure and the honest journal all apply. A section that fails is
 * reported per-section; nothing claims full success on a partial restore.
 */

import { hexToBytes } from './validation.ts';
import { guardKeymapBase, systemKeymapSkipReason } from '../keymap-guard.ts';
import { LIGHT_DATA_BYTES, PROFILE_BYTES } from '../proto/khub916.ts';
import { MACRO_REGION_BYTES, parseMacroRegion } from '../proto/macro916.ts';
import { ADV_BLOB_BYTES } from '../proto/advkey916.ts';
import {
  runTransaction,
  type PlannedOp,
  type TransactionOptions,
  type TransactionResult,
  type WriteOutcomeLike,
} from './transaction.ts';
import {
  SnapshotStore,
  snapshotIdentityMismatch,
  type SnapshotIdentity,
  type DeviceSnapshot,
  type SnapshotRgb,
  type SnapshotSectionName,
  type SnapshotSections,
} from './snapshots.ts';

/**
 * Write side of a khub916 session — satisfied structurally by
 * `Khub916Session` (hid.ts). All methods optional so partial writers
 * (e.g. tests, future sessions) degrade to honest per-section failures.
 */
export interface RestoreWriter {
  writeKeymap?(
    layer: number,
    system: number,
    values: readonly number[],
  ): Promise<WriteOutcomeLike>;
  writeLightData?(data: Uint8Array): Promise<WriteOutcomeLike>;
  writeCustomLightColors?(colors: readonly SnapshotRgb[]): Promise<WriteOutcomeLike>;
  writeMacroRegion?(data: Uint8Array): Promise<WriteOutcomeLike>;
  writeProfile?(blob: Uint8Array): Promise<WriteOutcomeLike>;
  writeKeyConfiguration?(values: readonly number[]): Promise<WriteOutcomeLike>;
  writeAdvKeyConfig?(blob: Uint8Array): Promise<WriteOutcomeLike>;
}

export interface RestoreOptions extends TransactionOptions {
  /** The connected session's write methods. */
  writer: RestoreWriter;
  /** Connected device identity — a snapshot from a different model is refused. */
  identity?: SnapshotIdentity;
  /** Explicit override for a different-model restore (user warned). */
  allowDifferentModel?: boolean;
  /**
   * Sections to restore; default = every section present in the
   * snapshot. Order is fixed: keymap → lighting → macro → profile → advkey.
   */
  sections?: readonly SnapshotSectionName[];
}

export interface SectionResult {
  section: SnapshotSectionName;
  result: 'success' | 'failed' | 'unverified' | 'skipped';
  detail?: string;
}

export interface RestoreResult {
  snapshotId: string;
  label: string;
  sections: SectionResult[];
  /** Explicit skip report (system keymap args 4–7, invalid stored data). */
  skipped: string[];
  warnings?: string[];
  tx: TransactionResult;
}

/**
 * Skip report for a snapshot restore: system keymap args 4–7 present in
 * an old snapshot are never written (garbled reads) and are reported
 * here, as are stored keymap sets that are not complete tables.
 */
export function restoreSkipped(
  snapshot: DeviceSnapshot,
  sections?: readonly SnapshotSectionName[],
): string[] {
  const wanted = new Set<SnapshotSectionName>(sections ?? SECTION_ORDER);
  const out: string[] = [...(snapshot.skipped ?? [])];
  if (wanted.has('keymap') && snapshot.sections.keymap) {
    for (const argStr of Object.keys(snapshot.sections.keymap)) {
      const arg = Number(argStr);
      if (Number.isInteger(arg) && arg >= 4 && arg <= 7) {
        const reason = systemKeymapSkipReason(arg);
        if (!out.includes(reason)) out.push(reason);
      }
    }
  }
  return out;
}

const SECTION_ORDER: readonly SnapshotSectionName[] = ['keymap', 'lighting', 'macro', 'profile', 'advkey'];

function needWriter<T>(fn: T | undefined, name: string): T {
  if (fn === undefined) {
    throw new Error(`restore: no ${name} write path on this session`);
  }
  return fn;
}

function hexOp(
  hex: string | undefined,
  maxBytes: number,
  what: string,
): Uint8Array {
  const bytes = hex !== undefined ? hexToBytes(hex) : null;
  if (bytes === null || bytes.length === 0 || bytes.length > maxBytes) {
    throw new Error(`restore: stored ${what} is missing or has an invalid size`);
  }
  return bytes;
}

function hexExact(hex: string | undefined, bytes: number, what: string): Uint8Array {
  const out = hexOp(hex, bytes, what);
  if (out.length !== bytes) {
    throw new Error(
      `restore: stored ${what} is ${out.length} bytes, expected exactly ${bytes} — nothing was sent`,
    );
  }
  return out;
}

function hexMacro(hex: string | undefined): Uint8Array {
  const out = hexExact(hex, MACRO_REGION_BYTES, 'macro region');
  parseMacroRegion(out); // malformed stored region aborts before the write
  return out;
}

/**
 * Build the planned write ops for a snapshot (or a subset of its
 * sections) WITHOUT executing them — feed to `dryRun()` for a preview or
 * to `runTransaction()` directly.
 */
export function planRestore(
  snapshot: DeviceSnapshot,
  writer: RestoreWriter,
  sections?: readonly SnapshotSectionName[],
): PlannedOp[] {
  const wanted = new Set<SnapshotSectionName>(sections ?? SECTION_ORDER);
  const ops: PlannedOp[] = [];
  const s: SnapshotSections = snapshot.sections;

  if (wanted.has('keymap') && s.keymap) {
    // Only trusted args 0–3 are ever written; args 4–7 in an old
    // snapshot are skipped (reported via restoreSkipped), and every
    // stored set must be a complete table of one agreed length — a
    // short stored set would zero-pad the tail on the wire.
    const jobs: { arg: number; values: number[] }[] = [];
    let expectedLen: number | undefined;
    let keymapError: string | null = null;
    for (const argStr of Object.keys(s.keymap).sort((a, b) => Number(a) - Number(b))) {
      const arg = Number(argStr);
      const values = s.keymap[argStr];
      if (!Number.isInteger(arg) || arg < 0 || arg > 7 || !Array.isArray(values)) {
        keymapError = `stored keymap set '${argStr}' is unreadable — nothing was sent`;
        break;
      }
      if (arg >= 4) continue; // system arg — skipped, never written
      try {
        const table = guardKeymapBase(values, { arg, expectedLen });
        expectedLen = table.length;
        jobs.push({ arg, values: table });
      } catch (e) {
        keymapError = e instanceof Error ? e.message : String(e);
        break;
      }
    }
    if (keymapError !== null) {
      ops.push({
        type: 'keymap_write',
        section: 'keymap',
        label: 'keymap (stored snapshot is not a trustworthy base)',
        apply: async () => {
          throw new Error(keymapError as string);
        },
      });
    } else {
      for (const { arg, values } of jobs) {
        ops.push({
          type: 'keymap_write',
          section: 'keymap',
          label: `keymap set ${arg} (${values.length} keys)`,
          payload: { arg, count: values.length },
          apply: async () => {
            const w = needWriter(writer.writeKeymap, 'keymap');
            return w.call(writer, arg & 3, 0, values);
          },
        });
      }
    }
  }

  if (wanted.has('lighting') && s.lighting) {
    const light = s.lighting;
    if (light.lightData !== undefined) {
      ops.push({
        type: 'light_write',
        section: 'lighting',
        label: 'lighting effect data',
        apply: async () => {
          const w = needWriter(writer.writeLightData, 'light-data');
          return w.call(writer, hexExact(light.lightData, LIGHT_DATA_BYTES, 'light data'));
        },
      });
    }
    if (light.colors !== undefined) {
      ops.push({
        type: 'light_write',
        section: 'lighting',
        label: `per-key colours (${light.colors.length} slots)`,
        payload: { count: light.colors.length },
        apply: async () => {
          if (light.colors!.length !== 126) {
            throw new Error(
              `restore: stored per-key colours have ${light.colors!.length} slots, expected exactly 126 — nothing was sent`,
            );
          }
          const w = needWriter(writer.writeCustomLightColors, 'custom-light-colours');
          return w.call(writer, light.colors as SnapshotRgb[]);
        },
      });
    }
  }

  if (wanted.has('macro') && s.macro !== undefined) {
    ops.push({
      type: 'macro_write',
      section: 'macro',
      label: 'macro region',
      apply: async () => {
        const w = needWriter(writer.writeMacroRegion, 'macro-region');
        return w.call(writer, hexMacro(s.macro));
      },
    });
  }

  if (wanted.has('profile') && s.profile !== undefined) {
    ops.push({
      type: 'settings_write',
      section: 'profile',
      label: 'profile blob',
      apply: async () => {
        const w = needWriter(writer.writeProfile, 'profile');
        return w.call(writer, hexExact(s.profile, PROFILE_BYTES, 'profile blob'));
      },
    });
  }

  if (wanted.has('advkey') && s.advkey !== undefined) {
    // Vendor order for adv state: arg-0 keymap bindings first (cmd 3
    // 0/2 channel), then the history blob (cmd 18). The keymap half
    // comes from the snapshot's arg-0 table; without it the history
    // alone cannot restore bindings, so fail honestly pre-write.
    ops.push({
      type: 'adv_write',
      section: 'advkey',
      label: 'advanced-key bindings + history blob',
      apply: async () => {
        const blob = hexExact(s.advkey, ADV_BLOB_BYTES, 'advanced-key history');
        const arg0 = s.keymap?.['0'];
        if (!arg0) {
          throw new Error('restore: snapshot has no arg-0 keymap table for advanced-key bindings — nothing was sent');
        }
        const table = guardKeymapBase(arg0, { arg: 0 });
        const writeKm = needWriter(writer.writeKeyConfiguration, 'key-configuration');
        const km = await writeKm.call(writer, table);
        if (km.verified === false) return km;
        const writeBlob = needWriter(writer.writeAdvKeyConfig, 'adv-key-config');
        return writeBlob.call(writer, blob);
      },
    });
  }

  return ops;
}

function aggregateSection(
  section: SnapshotSectionName,
  entries: TransactionResult['journal'],
  transactionStopped: boolean,
): SectionResult {
  const mine = entries.filter((e) => e.section === section);
  if (mine.length === 0) {
    // No journal entries: either nothing was planned for the section, or
    // the transaction stopped before reaching it — say which honestly.
    return transactionStopped
      ? { section, result: 'skipped', detail: 'not reached — an earlier section failed' }
      : { section, result: 'skipped', detail: 'no ops planned for this section' };
  }
  if (mine.some((e) => e.result === 'failed')) {
    const first = mine.find((e) => e.result === 'failed');
    return { section, result: 'failed', detail: first?.error };
  }
  if (mine.some((e) => e.result === 'unverified')) {
    return { section, result: 'unverified', detail: 'sent but read-back did not confirm' };
  }
  return { section, result: 'success' };
}

/**
 * Restore `snapshotId` from the store. Returns per-section results plus
 * the full transaction journal — check `tx.ok`/`tx.completed` for the
 * honest overall outcome.
 */
export async function restoreSnapshot(
  store: SnapshotStore,
  snapshotId: string,
  opts: RestoreOptions,
): Promise<RestoreResult> {
  const snap = store.get(snapshotId);
  if (!snap) {
    throw new Error(`no snapshot '${snapshotId}' — it may have been pruned or quarantined as corrupt`);
  }
  const mismatch = snapshotIdentityMismatch(snap, opts.identity);
  if (mismatch && 'refuse' in mismatch && !opts.allowDifferentModel) {
    throw new Error(`refusing to restore: ${mismatch.refuse} — restore to a different model needs an explicit override`);
  }
  const warnings: string[] = [];
  if (mismatch && 'warn' in mismatch) warnings.push(mismatch.warn);
  if (mismatch && 'refuse' in mismatch && opts.allowDifferentModel) {
    warnings.push(`different-model restore explicitly overridden: ${mismatch.refuse}`);
  }
  if (!snap.identity && opts.identity) {
    warnings.push('snapshot has no recorded device identity (legacy) — model match could not be verified');
  }
  const wanted = opts.sections ?? SECTION_ORDER;
  const ops = planRestore(snap, opts.writer, wanted);
  const tx = await runTransaction(ops, {
    approve: opts.approve,
    audit: opts.audit,
    session: opts.session,
  });

  // Sections that were requested but absent from the snapshot are
  // reported skipped; present sections aggregate their journal entries.
  const present = new Set(
    (Object.keys(snap.sections) as SnapshotSectionName[]).filter(
      (s) => snap.sections[s] !== undefined,
    ),
  );
  const sections: SectionResult[] = wanted.map((name) => {
    if (!present.has(name)) {
      return { section: name, result: 'skipped', detail: 'not present in this snapshot' };
    }
    return aggregateSection(name, tx.journal, !tx.completed);
  });

  return { snapshotId: snap.id, label: snap.label, sections, skipped: restoreSkipped(snap, wanted), ...(warnings.length ? { warnings } : {}), tx };
}

/**
 * Restore the most recent snapshot (newest in the store index).
 * Returns null when the store is empty.
 */
export async function restoreLast(
  store: SnapshotStore,
  opts: RestoreOptions,
): Promise<RestoreResult | null> {
  const newest = store.list()[0];
  if (!newest) return null;
  return restoreSnapshot(store, newest.id, opts);
}

// ── Partial-failure rollback (SAFETY-SPEC §5 R2) ───────────────────────

export interface RollbackUnavailable {
  section: SnapshotSectionName;
  detail: string;
}

export interface RollbackOutcome {
  /** Requested sections, deduped into canonical write order. */
  requested: SnapshotSectionName[];
  /**
   * Requested sections with no payload in the snapshot — there is
   * nothing to write back, so they are listed, never silently skipped.
   */
  unavailable: RollbackUnavailable[];
  /** Per-section aggregate of the rollback transaction. */
  sections: SectionResult[];
  tx: TransactionResult;
  /** Sections whose prior values were written back (success or sent-unverified). */
  rolledBack: number;
  /** Sections whose rollback write failed. */
  failed: number;
  /** Explicit skip report (system keymap args 4–7). */
  skipped: string[];
}

/**
 * Best-effort rollback of `sections` from `snapshot` — the R2 fix for a
 * multi-section write that stopped part-way: write the pre-write values
 * back for exactly the sections that were touched. Runs through
 * `runTransaction`, so it stops on the first rollback failure and
 * journals honestly; callers MUST report `rolledBack`/`failed`/
 * `unavailable` — never claim the device is fully restored when it is
 * not.
 *
 * `opts.approve` should normally be `() => true`: the rollback is part
 * of the same user-approved operation that just failed.
 */
export async function rollbackSections(
  snapshot: DeviceSnapshot,
  writer: RestoreWriter,
  sections: readonly SnapshotSectionName[],
  opts: TransactionOptions = {},
): Promise<RollbackOutcome> {
  // Per-section validation happens in planRestore: a corrupt section
  // fails honestly with zero writes for that section, without blocking
  // rollback of the sections that are intact.
  const wanted = SECTION_ORDER.filter((s) => sections.includes(s));
  const present = new Set(
    (Object.keys(snapshot.sections) as SnapshotSectionName[]).filter(
      (s) => snapshot.sections[s] !== undefined,
    ),
  );
  const unavailable: RollbackUnavailable[] = wanted
    .filter((s) => !present.has(s))
    .map((s) => ({
      section: s,
      detail: 'no data captured in the pre-write snapshot',
    }));
  const restorable = wanted.filter((s) => present.has(s));

  const ops = planRestore(snapshot, writer, restorable);
  const tx = await runTransaction(ops, {
    approve: opts.approve,
    audit: opts.audit,
    session: opts.session,
  });
  const results: SectionResult[] = restorable.map((name) =>
    aggregateSection(name, tx.journal, !tx.completed),
  );
  return {
    requested: wanted,
    unavailable,
    sections: results,
    tx,
    rolledBack: results.filter(
      (r) => r.result === 'success' || r.result === 'unverified',
    ).length,
    failed: results.filter((r) => r.result === 'failed').length,
    skipped: restoreSkipped(snapshot, wanted),
  };
}
