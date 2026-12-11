/**
 * Keymap slice of the shared application state — layer selection and
 * per-layer decoded-keymap cache (`app.snapshot.keymaps`).
 */

import { app, emit, setStatus, type KeyEntry } from './core.ts';
import { assertTrustedKeymapArg, guardKeymapBase } from '../keymap-guard.ts';

// ── Keymap ─────────────────────────────────────────────────────────────

/** Fetch + cache the decoded keymap for one arg. No-op when cached. */
export async function ensureKeymap(arg: number): Promise<KeyEntry[]> {
  const snap = app.snapshot;
  if (!snap || !app.connected) return [];
  const cached = snap.keymaps.get(arg);
  if (cached) return cached;
  const keys = await app.connected.session.keymap(arg);
  snap.keymaps.set(arg, keys);
  emit();
  return keys;
}

/**
 * Keymap values for a read-modify-write, or throw — never a guessed base.
 *
 * AGENTS.md §Safety 6: a whole-table write must not be built on a short or
 * empty read. `writeKeymap`'s own length check only rejects an empty list,
 * so a *short* read (say 60 of 126 slots) sails through and the tail is
 * padded with zeros — silently wiping it while the read-back verify still
 * passes, because the device stored exactly what was sent.
 *
 * The device reports one fixed slot count per model for every arg (K1 Pro:
 * 126), so a differing count across args means a partial read. The base is
 * cross-checked against a sibling trusted arg (0–3): a cached sibling if
 * present, otherwise a fresh sibling read — the first read of a session
 * is never trusted on its own. System args 4–7 are refused outright
 * (garbled byte-rotated reads, keymap-guard.ts).
 */
export async function keymapBase(arg: number): Promise<number[]> {
  assertTrustedKeymapArg(arg);
  const values = (await ensureKeymap(arg)).map((e) => e.value);
  // Reject empty/short/corrupt before spending a sibling read.
  guardKeymapBase(values, { arg });
  let reference = [...(app.snapshot?.keymaps ?? new Map())]
    .filter(([a]) => a !== arg && a >= 0 && a <= 3)
    .map(([, entries]) => entries.length)
    .find((n) => n > 0);
  if (reference === undefined) {
    const sibling = arg ^ 1; // another trusted arg 0–3
    reference = (await ensureKeymap(sibling)).length;
  }
  // §Safety 6/7 — length mismatch vs the sibling reference or corrupt
  // slots abort here, before any write is built on the base. Unknown-tag
  // slots pass through as opaque u32s (see keymap-guard.ts).
  return guardKeymapBase(values, { arg, expectedLen: reference });
}

export async function setLayer(layer: number): Promise<void> {
  app.layer = layer & 3;
  emit();
  try {
    await ensureKeymap(app.layer);
  } catch (e) {
    setStatus(`Could not read the keymap: ${e instanceof Error ? e.message : String(e)}`, true);
  }
}
