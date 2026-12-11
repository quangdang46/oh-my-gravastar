/**
 * Pre-confirm backup gate — the honest half of `backupCaptured`.
 *
 * A confirm dialog may only claim "a backup was captured" when the
 * capture already happened AND every section the write touches was
 * captured without error. `captureRequiredBackup` enforces that before
 * the dialog is shown; `touchedSectionsFromJournal` computes rollback
 * coverage from what was actually entered (including a section whose
 * write failed mid-send — it may have partially landed).
 */
import {
  SnapshotStore,
  snapshotMissingSections,
  type DeviceSnapshot,
  type SnapshotIdentity,
  type SnapshotSectionName,
  type SnapshotSource,
} from './snapshots.ts';
import type { JournalEntry } from './transaction.ts';

/**
 * Capture a restore point and require completeness for `required`.
 * Throws (before any confirm/write) listing the missing sections when
 * the snapshot is partial — callers must surface that, never proceed
 * silently or claim a backup exists.
 */
export async function captureRequiredBackup(
  source: SnapshotSource,
  label: string,
  required: readonly SnapshotSectionName[],
  identity?: SnapshotIdentity,
  store: SnapshotStore = new SnapshotStore(),
): Promise<DeviceSnapshot> {
  const snap = await store.capture(source, label, identity);
  const missing = snapshotMissingSections(snap, required);
  if (missing.length > 0) {
    const why = missing
      .map((s) => (snap.errors?.[s] ? `${s} (${snap.errors[s]})` : s))
      .join(', ');
    throw new Error(
      `backup incomplete — could not capture ${why}; refusing to write without a proven restore point`,
    );
  }
  return snap;
}

/**
 * Snapshot sections a transaction actually entered, in journal order.
 * Includes `failed` entries whose apply() was entered (entered=true):
 * a mid-send/verify failure may have partially landed, so rollback
 * must rewrite the captured prior value. Policy/approval refusals
 * (never entered) are excluded.
 */
export function touchedSectionsFromJournal<S extends SnapshotSectionName>(
  journal: readonly JournalEntry[],
  snapSectionOf: (entry: JournalEntry, index: number) => S | undefined,
): S[] {
  const out: S[] = [];
  journal.forEach((entry, i) => {
    if (!entry.entered) return;
    const s = snapSectionOf(entry, i);
    if (s && !out.includes(s)) out.push(s);
  });
  return out;
}

/**
 * R6 recheck after a confirm dialog: the session the user approved
 * must still be the connected session and its write gate must still
 * be open. Throws with a user-facing reason otherwise.
 */
export function assertSessionStillCurrent(
  captured: unknown,
  current: { session: unknown; writesBlocked?: boolean } | null | undefined,
  reconnectedSilently = false,
): void {
  if (!current || current.session !== captured) {
    throw new Error('the keyboard connection changed while confirming — nothing was written; review and try again');
  }
  const blocked =
    reconnectedSilently ||
    current.writesBlocked === true ||
    (current.session as { writesBlocked?: boolean } | null)?.writesBlocked === true;
  if (blocked) {
    throw new Error('changes are paused after an automatic reconnect — press Disconnect, then Connect, to re-approve this device');
  }
}

/**
 * Capture+gate BEFORE confirm, then recheck session identity/write
 * gate AFTER confirm. Returns the proven snapshot, or null when the
 * user cancels. The confirm callback receives the snapshot so its
 * impact block can derive `backupCaptured` from actual completeness
 * instead of a hardcoded claim.
 */
export async function confirmWithRequiredBackup(opts: {
  session: SnapshotSource & { writesBlocked?: boolean };
  current: () => { session: unknown; writesBlocked?: boolean } | null | undefined;
  reconnectedSilently?: () => boolean;
  label: string;
  required: readonly SnapshotSectionName[];
  identity?: SnapshotIdentity;
  confirm: (snap: DeviceSnapshot) => Promise<boolean>;
}): Promise<DeviceSnapshot | null> {
  const snap = await captureRequiredBackup(
    opts.session,
    opts.label,
    opts.required,
    opts.identity,
  );
  const ok = await opts.confirm(snap);
  if (!ok) return null;
  assertSessionStillCurrent(opts.session, opts.current(), opts.reconnectedSilently?.() ?? false);
  return snap;
}

import { snapshotIdentity } from './snapshots.ts';

/** Snapshot identity from a connected device + cmd-130 info (UUID hashed). */
export function identityOf(
  device: { vendorId: number; productId: number } | null | undefined,
  info: { uuid?: string | null; catalogModel?: string | number | null; catalogName?: string | null } | null | undefined,
): SnapshotIdentity | undefined {
  if (!device && !info) return undefined;
  return snapshotIdentity({
    vid: device?.vendorId,
    pid: device?.productId,
    catalogModel: info?.catalogModel,
    catalogName: info?.catalogName,
    uuid: info?.uuid,
  });
}
