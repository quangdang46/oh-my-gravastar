/**
 * Keys remap page — clone of the vendor `BasicChangeKeyCode` page
 * (docs/research/khub-webapp/BasicChangeKeyCode-BSkx5gVB.js +
 * KeyCode-C-iQBa5f.js + the `Ca[]` pool table in index-M8-m9qFR.deob.js).
 *
 * Vendor flow: click a key on the keyboard visual → the bottom "pool" of
 * assignable key values → click a pool entry → the key is rebound.
 * Differences for this build:
 * - assignments are staged as pending edits (dirty outline + label swap)
 *   and only sent after an explicit Apply + confirm dialog — the web UI
 *   has no `--yes` flag, so the confirm IS the opt-in (plan §2 spirit);
 * - writes are whole-table read-modify-write through
 *   `Khub916Session.writeKeymap` (cmd 3, tags 248/1, 512-byte payload,
 *   `5A A5` marker, cmd-131 read-back verify) — the same path as
 *   `omg kb916 set key|keymap --yes`;
 * - staged edits live in `StagedEdits` (./remap-edit.ts): per-arg pending
 *   map + undo/redo history, layer copy/reset, all staged-only;
 * - keymap args are `layer | system<<2` (0–3 user "key sets", 4–7 the
 *   system-bit variants — spec §6); the page edits args 0–3 only. The
 *   System-keys toggle is DISABLED: args 4–7 read back a garbled,
 *   differently-framed payload on the K1 Pro (see keymap-guard.ts
 *   `SYSTEM_KEYMAP_ARGS_TRUSTED`), so they are not editable until the
 *   read shape is understood (bead nw5);
 * - opaque slots (values decoding to an unknown tag — the tag-0x08
 *   Fn-layer firmware actions, §Safety 7) render with an `· opaque`
 *   label suffix, cannot be selected, and refuse pool assignment —
 *   the vendor UI cannot express them either (docs/protocol-khub916.md
 *   "Tag 0x08");
 * - an arg whose cached read fails the keymap-base guard is locked
 *   entirely: no staging, no pool picks, no copy source/destination;
 * - the vendor Win/Mac `modelList` selector and macro-binding tab are
 *   out of scope (macro binding is bead ae3's UI).
 */

import { app, ensureKeymap, keymapBase, setLayer, setStatus, subscribe, type KeyEntry } from './state.ts';
import {
  K1_PRO_BLOCKS,
  K1_PRO_LAYOUT_MODELS,
  keyIndexOf,
  type KeyBlock,
} from './k1pro-layout.ts';
import { KeyboardView } from './keyboard.ts';
import { decodeKeyValue, keyValueLabel, keyValueLabelOf } from './proto/khub916.ts';
import {
  KEY_POOL,
  POOL_GROUPS,
  POOL_UNASSIGN,
  poolNameFor,
  type PoolEntry,
  type PoolGroup,
} from './keypool.ts';
import { StagedEdits } from './remap-edit.ts';
import {
  SYSTEM_ARG_LOCK_REASON,
  SYSTEM_KEYMAP_ARGS_TRUSTED,
  isOpaqueKeymapValue,
  isSystemKeymapArg,
  keymapReadError,
  opaqueKeymapSlots,
} from './keymap-guard.ts';
import { BehaviorEditor } from './behavior-editor.ts';
import {
  buildKeymapDiff,
  diffSummary,
  diffValueLabel,
  keymapArgLabel,
  type KeymapDiff,
} from './keymap-diff.ts';
import { confirmDialog } from './modal.ts';
import { captureRequiredBackup, identityOf, assertSessionStillCurrent } from './safety/backup.ts';
import { snapshotIsComplete, type DeviceSnapshot as SafetySnapshot } from './safety/snapshots.ts';
import { rollbackSections } from './safety/rollback.ts';
import { createEditBar, syncEditBar } from './edit-model.ts';
import './remap.css';

/** Layout for the connected model (same rule as pages.ts `blocksForModel`). */
function blocksForModel(): { blocks: readonly KeyBlock[]; note: string | null } {
  const model = app.snapshot?.info.catalogModel;
  if (!model || K1_PRO_LAYOUT_MODELS.includes(model)) {
    return {
      blocks: K1_PRO_BLOCKS,
      note: model ? null : 'Model unknown — showing the K1 Pro reference layout.',
    };
  }
  return {
    blocks: K1_PRO_BLOCKS,
    note: `Layout table for ${model} is not ported yet — showing the K1 Pro reference layout.`,
  };
}

// ── Page state (module-level: survives the per-emit page rebuilds) ─────

/** Currently selected keymap slot (picker target), null = none. */
let selected: number | null = null;
/** Multi-select set on the visualizer (Ctrl/Shift/Cmd+click toggles). */
const selSet = new Set<number>();
/** Set by the holder capture listener when the last click was a toggle. */
let multiToggle = false;
/** Active pool tab + search query (persist across rebuilds). */
let activeTab: PoolGroup = 'basic';
let query = '';
let searchHadFocus = false;
/** System-bit keymap variant (arg bit 2): false = user key sets 0–3. */
let systemMode = false;
/** True while a write is in flight (buttons disabled). */
let busy = false;
/** Whether the "Review changes" diff panel is expanded (survives rebuilds). */
let diffOpen = false;
/** Whether the per-key "Configure key" behavior panel is open (bead vzx). */
let configureOpen = false;
/** Singleton editor — its form/adv-cache state survives page rebuilds. */
const behaviorEditor = new BehaviorEditor();

let keysView: KeyboardView | null = null;
let keysUnsub: (() => void) | null = null;
/** Set by renderKeysPage; invoked by module-level mutators. */
let syncPage: (() => void) | null = null;
/** Document keydown handler for Ctrl+Z / Ctrl+Shift+Z / Ctrl+Y. */
let undoKeyHandler: ((e: KeyboardEvent) => void) | null = null;

/** Keymap arg being edited: `layer | system<<2` (spec §6). */
function currentArg(): number {
  return app.layer | (systemMode ? 4 : 0);
}

/** Human label for a keymap arg (copy pickers, dialogs, status). */
function argLabel(arg: number): string {
  return arg < 4 ? `Key set ${arg + 1}` : `System key set ${arg - 3}`;
}

function sync(): void {
  syncPage?.();
}

// ── Staged-edit store ──────────────────────────────────────────────────

/** Committed (device-read) value for a slot, 0 when unknown/empty. */
function committedValue(arg: number, index: number): number {
  return app.snapshot?.keymaps.get(arg)?.[index]?.value ?? 0;
}

const edits = new StagedEdits(committedValue);

/** Effective value = pending override else committed. */
function effectiveValue(arg: number, index: number): number {
  return edits.effective(arg, index);
}

// ── Edit locks (bead nw5) ─────────────────────────────────────────────

/**
 * Why `arg` must not be edited, or null when it may. Two independent
 * locks:
 * - system-bit args 4–7 are never trusted (`SYSTEM_KEYMAP_ARGS_TRUSTED`);
 * - any arg whose *cached* read fails the keymap-base guard (empty,
 *   short-vs-sibling, corrupt slot) is locked — the same check
 *   `keymapBase` applies at write time, surfaced here so the UI can
 *   refuse edits before a write is ever attempted.
 * An arg with no cached read yet returns null (nothing to distrust;
 * the read itself is still pending).
 */
function argEditLock(arg: number): string | null {
  if (!SYSTEM_KEYMAP_ARGS_TRUSTED && isSystemKeymapArg(arg)) {
    return `Key set arg ${arg}: ${SYSTEM_ARG_LOCK_REASON}`;
  }
  const snap = app.snapshot;
  const entries = snap?.keymaps.get(arg);
  if (!entries) return null;
  const siblings = [...(snap?.keymaps ?? new Map())]
    .filter(([a]) => a !== arg)
    .map(([, e]) => e.length);
  return keymapReadError(arg, entries.map((e) => e.value), siblings);
}

/** Committed slot value decodes to an unknown tag — opaque (§Safety 7). */
function isSlotOpaque(arg: number, index: number): boolean {
  return isOpaqueKeymapValue(committedValue(arg, index));
}

/** Count of opaque slots in `arg`'s committed read (0 when unread). */
function argOpaqueCount(arg: number): number {
  return opaqueKeymapSlots(
    (app.snapshot?.keymaps.get(arg) ?? []).map((e) => e.value),
  ).length;
}

/** Status-line explanation for a refused opaque-slot edit. */
function opaqueRefusal(arg: number, index: number): string {
  return (
    `Key ${index} on ${argLabel(arg)} holds an opaque firmware value ` +
    `(${hex8(committedValue(arg, index))}) — the configurator cannot name ` +
    'or safely rebind it, so nothing was changed.'
  );
}

// ── DOM helpers (same style as pages.ts) ───────────────────────────────

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className = '',
  text = '',
): HTMLElementTagNameMap[K] {
  const e = document.createElement(tag);
  if (className) e.className = className;
  if (text) e.textContent = text;
  return e;
}

function card(title: string): { card: HTMLElement; body: HTMLElement } {
  const c = el('section', 'card');
  c.append(el('h2', '', title));
  const body = el('div', 'card-body');
  c.append(body);
  return { card: c, body };
}

function hex8(v: number): string {
  return `0x${(v >>> 0).toString(16).toUpperCase().padStart(8, '0')}`;
}

function labelOfValue(v: number): string {
  // Decoded label first; exotic dual encodings the decoder can't name
  // (e.g. `0x80700`) fall back to the vendor pool name.
  return keyValueLabelOf(v) || poolNameFor(v) || '';
}

// ── Key index → physical block name ────────────────────────────────────

/** Key index → physical block name for warnings/dialogs ('' when unnamed). */
function blockNameFor(blocks: readonly KeyBlock[], index: number): string {
  for (const b of blocks) {
    if (b.display && keyIndexOf(b.pos) === index) return b.name || '';
  }
  return '';
}

// ── Stage / revert / undo ──────────────────────────────────────────────

/**
 * Stage one value on every index in `indices` as ONE undoable edit.
 * `value === null` reverts the slots to their device-read values
 * ("reset key(s) to device value"). Picking the committed value also
 * reverts — `StagedEdits.stage` collapses it.
 */
function stageIndices(indices: Iterable<number>, value: number | null): void {
  if (busy) return;
  const arg = currentArg();
  // Whole-arg lock: an untrusted read (or a system arg) is never a
  // staging base — refuse before anything reaches StagedEdits.
  const lock = argEditLock(arg);
  if (lock) {
    setStatus(`Cannot edit ${argLabel(arg)}: ${lock}`, true);
    return;
  }
  const idx = [...indices];
  if (value !== null) {
    // Opaque slots (§Safety 7): a new value would destroy a firmware
    // action the configurator cannot express or restore. Reverts
    // (value === null) stay allowed — they only drop pending edits.
    const opaque = idx.filter((i) => isSlotOpaque(arg, i));
    if (opaque.length > 0) {
      setStatus(opaqueRefusal(arg, opaque[0] ?? 0), true);
      return;
    }
  }
  const changes = new Map<number, number | null>();
  for (const i of idx) {
    if (Number.isInteger(i) && i >= 0 && i < 128) changes.set(i, value);
  }
  if (changes.size > 0) edits.stage(arg, changes);
  sync();
}

/** Primary index = most recently added member of the selection set. */
function primaryOf(): number | null {
  let last: number | null = null;
  for (const i of selSet) last = i;
  return last;
}

/** Stage `value` on every selected key as ONE undoable edit. */
function assignToSelection(value: number): void {
  stageIndices(selSet, value);
}

/** Other slots in this arg already effectively bound to `value`. */
function duplicateSlots(arg: number, index: number, value: number): number[] {
  if (value === 0) return [];
  const out: number[] = [];
  const committed = app.snapshot?.keymaps.get(arg) ?? [];
  const pending = edits.pendingView(arg);
  const seen = new Set<number>([...committed.keys()]);
  for (const i of pending.keys()) seen.add(i);
  for (const i of seen) {
    if (i === index) continue;
    if (effectiveValue(arg, i) === value) out.push(i);
  }
  return out.sort((a, b) => a - b);
}

function doUndo(): void {
  if (busy || !edits.canUndo()) return;
  edits.undo();
  sync();
}

function doRedo(): void {
  if (busy || !edits.canRedo()) return;
  edits.redo();
  sync();
}

// ── Layer tools (copy / reset-to-read) ─────────────────────────────────

/**
 * Stage a copy of `src`'s effective values onto `dst` as pending edits.
 * Confirmed first — nothing is sent until the user presses Save, and the
 * staged copy is itself undoable.
 */
async function copyLayer(src: number, dst: number): Promise<void> {
  if (busy || src === dst) return;
  // Neither side may be locked, and neither may hold opaque slots: a
  // whole-table copy would overwrite dst's firmware-resident values
  // (or write src's into the wrong layer) — §Safety 7.
  const srcLock = argEditLock(src);
  const dstLock = argEditLock(dst);
  if (srcLock || dstLock) {
    setStatus(
      `Cannot copy between key sets: ${srcLock ?? dstLock}`,
      true,
    );
    return;
  }
  // Both tables must have been read — copying from an unread arg would
  // stage zeros over the destination (§Safety 6).
  const maps = app.snapshot?.keymaps;
  if (!maps?.has(src) || !maps.has(dst)) {
    setStatus(
      `Cannot copy between key sets: ${argLabel(src)} or ${argLabel(dst)} ` +
        'has not been read from the keyboard yet — switch to that key set first.',
      true,
    );
    return;
  }
  const srcOpaque = argOpaqueCount(src);
  const dstOpaque = argOpaqueCount(dst);
  if (srcOpaque > 0 || dstOpaque > 0) {
    const which = srcOpaque > 0 && dstOpaque > 0 ? 'either' : srcOpaque > 0 ? argLabel(src) : argLabel(dst);
    setStatus(
      `Cannot copy ${argLabel(src)} → ${argLabel(dst)}: ${which} holds ` +
        `${Math.max(srcOpaque, dstOpaque)} opaque firmware value(s) a ` +
        'whole-table copy cannot preserve safely.',
      true,
    );
    return;
  }
  const plan = edits.planCopy(src, dst);
  if (!plan) return;
  if (plan.size === 0) {
    setStatus(`${argLabel(dst)} already matches ${argLabel(src)} — nothing to stage.`);
    return;
  }
  const ok = await confirmDialog({
    title: `Copy ${argLabel(src)} to ${argLabel(dst)}?`,
    details: [
      `Stage ${plan.size} key change(s) on ${argLabel(dst)} from ${argLabel(src)}.`,
      'Keys are copied as they currently appear, including unsaved edits.',
    ],
    hint: 'This only stages the copy — press Save to send it to the keyboard.',
    confirmLabel: 'Stage copy',
  });
  if (!ok || busy) return;
  const n = edits.copyLayer(src, dst);
  if (n > 0) {
    setStatus(`Staged ${n} key change(s): ${argLabel(src)} → ${argLabel(dst)}.`);
  }
  sync();
}

/** Reset one key set to its device-read values (staged, undoable). */
function resetLayerToRead(arg: number): void {
  if (busy) return;
  if (edits.clearLayer(arg)) {
    setStatus(`Reset ${argLabel(arg)} to the values read from the keyboard (unsaved until Save).`);
  } else {
    setStatus(`${argLabel(arg)} has no unsaved changes.`);
  }
  sync();
}

// ── Write path ─────────────────────────────────────────────────────────

interface PendingChange {
  index: number;
  oldValue: number;
  newValue: number;
}

function describeChange(c: PendingChange, blocks: readonly KeyBlock[]): string {
  const name = blockNameFor(blocks, c.index);
  return `Key ${c.index}${name ? ` (${name})` : ''}: ${labelOfValue(c.oldValue) || 'nothing'} → ${labelOfValue(c.newValue) || 'nothing'}`;
}

/**
 * Confirm dialog — the web equivalent of the CLI's `--yes` gate. Returns
 * true only when the user explicitly confirms the listed changes.
 * Thin wrapper over the shared modal (./modal.ts).
 */
async function confirmWrite(
  title: string,
  lines: string[],
  confirmLabel: string,
): Promise<SafetySnapshot | null> {
  if (!app.connected || !app.snapshot) return null;
  const session = app.connected.session;
  // Capture + completeness gate BEFORE the dialog claims a backup.
  const backupSnap = await captureRequiredBackup(
    session,
    'Key remap save',
    ['keymap'],
    identityOf(app.connected.device, app.snapshot.info),
  );
  const ok = await confirmDialog({
    title,
    details: lines,
    impact: {
      affected: ['Key assignments on the edited layer(s)'],
      persistent: true,
      backupCaptured: snapshotIsComplete(backupSnap, ['keymap']),
      rollback: 'full',
      restartRisk: false,
    },
    hint:
      'Only the keys listed above change — everything else stays the same. ' +
      'The keyboard checks each change was saved.',
    confirmLabel,
  });
  if (!ok) return null;
  assertSessionStillCurrent(session, app.connected, app.reconnectedSilently);
  return backupSnap;
}

/** Max rows rendered per key set in the diff panel (rest summarised). */
const DIFF_ROW_CAP = 60;

/**
 * Render the full-system staged-changes diff (bead xbp) into `body`:
 * one section per keymap arg with staged edits, each row
 * "Key N (name): old → new". Rebuilt from live `StagedEdits` state on
 * every sync, so stage/undo/redo/clear are always reflected.
 */
function renderDiffPanel(
  body: HTMLElement,
  diff: KeymapDiff,
  blocks: readonly KeyBlock[],
): void {
  body.replaceChildren();
  if (diff.totalChanges === 0) {
    body.append(el('p', 'hint', 'No unsaved key changes — the keyboard matches what is shown.'));
    return;
  }
  body.append(
    el(
      'p',
      'hint',
      `${diffSummary(diff)} will be written when you press Save on that key set. ` +
        'Only the key set shown on the tabs is written at a time — switch tabs to review and save the others.',
    ),
  );
  for (const group of diff.groups) {
    const section = el('div', 'keydiff-group');
    const head = el(
      'p',
      'keydiff-head',
      `${keymapArgLabel(group.arg)} — ${group.changes.length} change${group.changes.length === 1 ? '' : 's'}`,
    );
    section.append(head);
    const list = el('ul', 'keydiff-list');
    const shown = group.changes.slice(0, DIFF_ROW_CAP);
    for (const c of shown) {
      const name = blockNameFor(blocks, c.index);
      const li = el('li', 'keydiff-line');
      li.append(
        el('span', 'keydiff-key', `Key ${c.index}${name ? ` (${name})` : ''}`),
        el('span', 'keydiff-old', diffValueLabel(c.oldValue) || 'nothing'),
        el('span', 'keydiff-arrow', '→'),
        el('span', 'keydiff-new', diffValueLabel(c.newValue) || 'nothing'),
      );
      li.title = `${hex8(c.oldValue)} → ${hex8(c.newValue)}`;
      list.append(li);
    }
    if (group.changes.length > shown.length) {
      list.append(
        el('li', 'keydiff-line keydiff-more', `…and ${group.changes.length - shown.length} more`),
      );
    }
    section.append(list);
    body.append(section);
  }
}

/**
 * Read-modify-write `changes` into the current arg's keymap and verify.
 * Only the listed slots are taken from pending — other pending edits stay
 * staged. On success the snapshot cache is refreshed with the sent values
 * (the session already verified them by read-back) and the undo history
 * is cleared: committed values changed underneath it.
 */
async function writeChanges(changes: ReadonlyMap<number, number>, backupSnap?: SafetySnapshot): Promise<void> {
  if (busy || changes.size === 0 || !app.connected || !app.snapshot) return;
  const arg = currentArg();
  // Last-line defence (bead nw5): never build a whole-table write on an
  // arg whose read is untrusted — `keymapBase` would throw anyway, but
  // refuse here with the lock reason before touching the session.
  const lock = argEditLock(arg);
  if (lock) {
    setStatus(`Cannot save ${argLabel(arg)}: ${lock}`, true);
    return;
  }
  const layer = arg & 3;
  const system = (arg >> 2) & 1;
  const session = app.connected.session;
  let entered = false;
  busy = true;
  sync();
  try {
    // AGENTS.md §Safety 6 — abort on a short/empty base read instead of
    // zero-filling the tail of the table (keymapBase throws).
    const values = await keymapBase(arg);
    for (const [index, v] of changes) {
      if (index >= values.length) {
        throw new Error(
          `key slot ${index} is past the ${values.length} keys this keyboard ` +
            'reports — nothing was sent',
        );
      }
      values[index] = v >>> 0;
    }
    entered = true;
    try {
      await session.writeKeymap(layer, system, values);
    } finally {
      // Behavior editor caches arg-0 as a write base — any entered
      // remap write (landed or failed) invalidates it.
      behaviorEditor.invalidateAdvCache();
    }
    const decoded: KeyEntry[] = values.map((v) => {
      const kv = decodeKeyValue(v);
      return { value: v, kv, label: keyValueLabel(kv) };
    });
    app.snapshot?.keymaps.set(arg, decoded);
    edits.dropWritten(arg, changes.keys());
    edits.clearHistory();
    setStatus(
      `Saved ${changes.size} key change(s) — checked on the keyboard.`,
    );
  } catch (e) {
    if (entered && backupSnap) {
      await rollbackSections(backupSnap, session, ['keymap'], { approve: () => true }).catch(() => null);
      app.snapshot?.keymaps.delete(arg);
    }
    setStatus(`Could not save the key changes: ${e instanceof Error ? e.message : String(e)}`, true);
  } finally {
    busy = false;
    sync();
  }
}

async function applyAll(): Promise<void> {
  const arg = currentArg();
  const pending = edits.pendingView(arg);
  if (pending.size === 0 || busy) return;
  const { blocks } = blocksForModel();
  const changes: PendingChange[] = [...pending.entries()].map(([index, newValue]) => ({
    index,
    oldValue: committedValue(arg, index),
    newValue,
  }));
  // System-level preview (bead xbp): summary of ALL staged edits across
  // every key set, generated from the same diff the Review panel shows.
  const diff = buildKeymapDiff(edits, committedValue);
  const scopeLines =
    diff.affectedArgs > 1
      ? [
          `This Save writes only ${keymapArgLabel(arg)} — the changes on the other key sets stay staged.`,
        ]
      : [];
  let backupSnap: SafetySnapshot | null;
  try {
    backupSnap = await confirmWrite(
    `Save ${changes.length} key change(s)?`,
    [
      `Pending overall: ${diffSummary(diff)}.`,
      ...scopeLines,
      ...changes.map((c) => describeChange(c, blocks)),
    ],
    'Save to keyboard',
    );
  } catch (e) {
    setStatus(`Could not save the key changes: ${e instanceof Error ? e.message : String(e)}`, true);
    return;
  }
  if (backupSnap) await writeChanges(pending, backupSnap);
}

async function applyOne(index: number): Promise<void> {
  const arg = currentArg();
  const newValue = edits.pendingView(arg).get(index);
  if (newValue === undefined || busy) return;
  const { blocks } = blocksForModel();
  const c: PendingChange = { index, oldValue: committedValue(arg, index), newValue };
  const diff = buildKeymapDiff(edits, committedValue);
  let backupSnap: SafetySnapshot | null;
  try {
    backupSnap = await confirmWrite(
    `Change key ${index}${blockNameFor(blocks, index) ? ` (${blockNameFor(blocks, index)})` : ''}?`,
    [
      `Pending overall: ${diffSummary(diff)}.`,
      describeChange(c, blocks),
    ],
    'Save to keyboard',
    );
  } catch (e) {
    setStatus(`Could not save the key changes: ${e instanceof Error ? e.message : String(e)}`, true);
    return;
  }
  if (backupSnap) await writeChanges(new Map([[index, newValue]]), backupSnap);
}

// ── Picker pool ────────────────────────────────────────────────────────

/** Does the pool query match this entry's name, codes or HID usage? */
function poolMatch(e: PoolEntry, q: string): boolean {
  if (e.name.toLowerCase().includes(q)) return true;
  const hex = hex8(e.value).toLowerCase();
  if (hex.includes(q)) return true;
  // Raw decimal value (vendor pool values are large; decimal search helps).
  if (e.value !== 0 && String(e.value).includes(q)) return true;
  if (e.usage !== null) {
    const u = e.usage;
    // HID usage as decimal ("4"), bare hex ("04"/"4") or 0x-prefixed hex.
    if (String(u) === q) return true;
    const uhex = u.toString(16).toLowerCase();
    if (q === uhex || q === `0x${uhex}` || q === `0x${u.toString(16).padStart(2, '0').toLowerCase()}`) {
      return true;
    }
    if (e.usageLabel && e.usageLabel.toLowerCase().includes(q)) return true;
  }
  return false;
}

function filteredPool(): PoolEntry[] {
  const q = query.trim().toLowerCase();
  const items = KEY_POOL.filter((e) => e.group === activeTab);
  if (!q) return items;
  return items.filter((e) => poolMatch(e, q));
}

// ── Page render ────────────────────────────────────────────────────────

export function renderKeysPage(root: HTMLElement): void {
  keysView?.destroy();
  keysView = null;
  keysUnsub?.();
  keysUnsub = null;
  syncPage = null;
  root.replaceChildren();

  if (!app.connected || !app.snapshot) {
    const { card: c, body } = card('Your keyboard');
    body.append(
      el(
        'p',
        'hint',
        'The keyboard visualizer and key remapping need a connected keyboard. ' +
          'Press the Connect button at the top right, then click a key, ' +
          'pick what it should do, and save.',
      ),
    );
    root.append(c);
    return;
  }

  const { blocks, note } = blocksForModel();
  const blockByIndex = new Map<number, KeyBlock>();
  for (const b of blocks) {
    if (b.display) blockByIndex.set(keyIndexOf(b.pos), b);
  }

  // ── Keyboard card ──────────────────────────────────────────────────
  const { card: kc, body: kbody } = card('Your keyboard');

  const toolbar = el('div', 'segment-bar remap-toolbar');

  // User / System mode toggle — the keymap arg's bit 2 (spec §6).
  // DISABLED (bead nw5): the arg encoding `layer&3 | system<<2` is
  // code-verified against the vendor JS, but on the K1 Pro the cmd-131
  // read for args 4–7 returns a differently-framed payload (the `5A A5`
  // write marker lands mid-table; u32s come back byte-rotated), so the
  // contents cannot be trusted as an edit base. Re-enable only after
  // the system-arg read shape is understood — see
  // keymap-guard.ts `SYSTEM_KEYMAP_ARGS_TRUSTED`.
  const modeBar = el('div', 'segment-bar remap-mode-bar');
  const userModeBtn = el('button', `segment-item${systemMode ? '' : ' active'}`, 'User keys');
  const sysModeBtn = el('button', `segment-item${systemMode ? ' active' : ''}`, 'System keys');
  userModeBtn.type = 'button';
  sysModeBtn.type = 'button';
  userModeBtn.title = 'Edit the four user key sets (args 0–3)';
  sysModeBtn.title = `Edit the four system-variant key sets (args 4–7) — disabled: ${SYSTEM_ARG_LOCK_REASON}`;
  sysModeBtn.disabled = true;
  userModeBtn.addEventListener('click', () => {
    if (systemMode) {
      systemMode = false;
      void ensureKeymap(currentArg()).catch(() => {});
      sync();
    }
  });
  // The system button is disabled, but keep the handler honest: even if
  // it were re-enabled, argEditLock() refuses edits on args 4–7.
  sysModeBtn.addEventListener('click', () => {
    if (!systemMode && SYSTEM_KEYMAP_ARGS_TRUSTED) {
      systemMode = true;
      void ensureKeymap(currentArg()).catch(() => {});
      sync();
    }
  });
  modeBar.append(userModeBtn, sysModeBtn);

  // Layer tabs 0–3 — each edits arg `i | system<<2`, shows its own
  // dirty dot, and carries a per-tab reset-to-read button.
  const layerBar = el('div', 'segment-bar remap-layer-bar');
  const layerTabRefs: { btn: HTMLElement; dot: HTMLElement; reset: HTMLButtonElement }[] = [];
  for (let layer = 0; layer < 4; layer++) {
    const wrap = el('span', 'layer-tab');
    const b = el(
      'button',
      `segment-item${app.layer === layer ? ' active' : ''}`,
      `Key set ${layer + 1}`,
    );
    b.type = 'button';
    const dot = el('span', 'remap-tab-dot');
    dot.hidden = true;
    b.append(dot);
    const reset = el('button', 'layer-tab-reset', '↺');
    reset.type = 'button';
    reset.title = `Reset ${argLabel(layer | (systemMode ? 4 : 0))} to the values read from the keyboard (staged)`;
    reset.addEventListener('click', (e) => {
      e.stopPropagation();
      resetLayerToRead(layer | (systemMode ? 4 : 0));
    });
    wrap.append(b, reset);
    layerTabRefs.push({ btn: b, dot, reset });
    b.addEventListener('click', () => {
      void setLayer(layer).then(() => ensureKeymap(currentArg()).catch(() => {}));
    });
    layerBar.append(wrap);
  }
  toolbar.append(modeBar, layerBar);

  // Shared edit bar (edit-model.ts): "N unsaved changes" badge + the
  // Review-changes diff toggle + Discard/Apply — the same Apply→Verify
  // flow every editing page uses. Apply stays scoped to the key set on
  // the tabs; the diff panel previews the other sets.
  const reviewBtn = el('button', 'btn remap-review', 'Review changes');
  reviewBtn.type = 'button';
  reviewBtn.title =
    'Show a full-system diff of every unsaved key change across all key sets (bead xbp)';
  const editBar = createEditBar({
    pending: 0,
    busy,
    extra: reviewBtn,
    applyLabel: (n, b) => (b ? 'Saving…' : n > 0 ? `Save all (${n})` : 'Save'),
    applyTitle: 'Write this key set\u2019s staged changes to the keyboard (checked on read-back)',
    discardLabel: 'Discard',
    discardTitle: 'Drop all unsaved changes on this key set (undoable)',
    onApply: () => void applyAll(),
    onDiscard: () => resetLayerToRead(currentArg()),
  });
  toolbar.append(editBar.root);
  kbody.append(toolbar);
  if (note) kbody.append(el('p', 'hint warn', note));
  // Whole-arg edit lock (bead nw5): shown when the current key set's
  // cached read fails the keymap-base guard — the layer stays
  // view-only until a trustworthy read replaces it.
  const lockNote = el('p', 'hint warn', '');
  lockNote.hidden = true;
  kbody.append(lockNote);

  // ── Staged-edit tools: undo/redo + layer copy ──────────────────────
  const tools = el('div', 'remap-tools');

  const undoBtn = el('button', 'btn remap-undo', '↶ Undo');
  undoBtn.type = 'button';
  undoBtn.title = 'Undo the last staged key change (Ctrl+Z)';
  undoBtn.addEventListener('click', doUndo);
  const redoBtn = el('button', 'btn remap-redo', '↷ Redo');
  redoBtn.type = 'button';
  redoBtn.title = 'Redo the last undone change (Ctrl+Shift+Z or Ctrl+Y)';
  redoBtn.addEventListener('click', doRedo);
  tools.append(undoBtn, redoBtn);

  const copyLabel = el('span', 'hint remap-copy-label', 'Copy key set:');
  const srcSel = el('select', 'remap-copy-select') as HTMLSelectElement;
  const dstSel = el('select', 'remap-copy-select') as HTMLSelectElement;
  // Copy pickers offer only the trusted user args 0–3 — system args
  // 4–7 are locked (untrusted reads) and argEditLock() refuses them
  // anyway (bead nw5).
  for (let arg = 0; arg < 4; arg++) {
    const so = el('option', '', argLabel(arg));
    so.value = String(arg);
    srcSel.append(so);
    const dopt = el('option', '', argLabel(arg));
    dopt.value = String(arg);
    dstSel.append(dopt);
  }
  srcSel.value = String(currentArg());
  dstSel.value = String((currentArg() + 1) % 4);
  const arrow = el('span', 'hint', '→');
  const copyBtn = el('button', 'btn remap-copy', 'Stage copy');
  copyBtn.type = 'button';
  copyBtn.title = 'Stage a copy of one key set onto another (applied on Save, undoable)';
  copyBtn.addEventListener('click', () => {
    void copyLayer(Number(srcSel.value), Number(dstSel.value));
  });
  tools.append(copyLabel, srcSel, arrow, dstSel, copyBtn);
  kbody.append(tools);

  const holder = el('div', 'kb-holder');
  kbody.append(holder);
  keysView = new KeyboardView(holder, blocks, {
    onKeyClick: (n) => {
      // Opaque slots (§Safety 7, bead nw5) are not selectable: their
      // tag-0x08 firmware values cannot be named or safely rebound.
      if (isSlotOpaque(currentArg(), n)) {
        multiToggle = false;
        setStatus(opaqueRefusal(currentArg(), n), true);
        return;
      }
      // Ctrl/Shift/Cmd+click was already handled by the capture listener
      // (multi-toggle); a plain click collapses the selection to one key.
      if (!multiToggle) {
        selSet.clear();
        selSet.add(n);
      }
      multiToggle = false;
      selected = primaryOf();
      sync();
    },
  });

  // Multi-select: KeyboardView reports only the index, so modifier state
  // is read here in the capture phase (before the key's own click
  // handler). The key element's `title` starts with `Key <n> —`.
  holder.addEventListener(
    'click',
    (e) => {
      multiToggle = false;
      if (!(e.ctrlKey || e.metaKey || e.shiftKey)) return;
      const keyEl = (e.target as HTMLElement | null)?.closest?.('.kb-key');
      const m = /^Key (\d+)\b/.exec(keyEl?.getAttribute('title') ?? '');
      if (!m) return;
      const n = Number(m[1]);
      // Opaque slots never enter the selection set (§Safety 7).
      if (isSlotOpaque(currentArg(), n)) {
        multiToggle = false;
        setStatus(opaqueRefusal(currentArg(), n), true);
        sync();
        return;
      }
      if (selSet.has(n)) selSet.delete(n);
      else selSet.add(n);
      multiToggle = true;
      // Keep `selected` = primary (most recent) member, null when empty.
      selected = primaryOf();
      sync();
    },
    true,
  );

  // ── Pool card (vendor bottom "codeList") ───────────────────────────
  const { card: pc, body: pbody } = card('Pick a new function');

  const poolToolbar = el('div', 'pool-toolbar');
  const tabs = el('div', 'pool-tabs segment-bar');
  for (const g of POOL_GROUPS) {
    const b = el('button', `segment-item pool-tab${activeTab === g.id ? ' active' : ''}`, g.label);
    b.type = 'button';
    b.addEventListener('click', () => {
      activeTab = g.id;
      sync();
    });
    tabs.append(b);
  }
  poolToolbar.append(tabs);

  const right = el('div', 'pool-toolbar-right');
  const unassignBtn = el('button', 'btn remap-unassign', 'Do nothing');
  unassignBtn.type = 'button';
  unassignBtn.title = 'Make the selected key(s) do nothing when pressed';
  unassignBtn.addEventListener('click', () => {
    assignToSelection(POOL_UNASSIGN.value);
  });
  const applyOneBtn = el('button', 'btn remap-apply-one', 'Save this key');
  applyOneBtn.type = 'button';
  applyOneBtn.addEventListener('click', () => {
    if (selected !== null && selSet.size <= 1) void applyOne(selected);
  });
  const resetKeyBtn = el('button', 'btn remap-reset-key', 'Reset key');
  resetKeyBtn.type = 'button';
  resetKeyBtn.title =
    'Stage the selected key(s) back to the value read from the keyboard (undoable)';
  resetKeyBtn.addEventListener('click', () => {
    stageIndices(selSet, null);
  });
  const configureBtn = el('button', 'btn remap-configure', 'Configure key…');
  configureBtn.type = 'button';
  configureBtn.title =
    'Per-key behavior flow — easy presets (tap/hold, opposing keys, toggle) ' +
    'and advanced parameters, gated by what this keyboard supports (bead vzx)';
  configureBtn.addEventListener('click', () => {
    configureOpen = !configureOpen;
    sync();
  });
  right.append(unassignBtn, resetKeyBtn, configureBtn, applyOneBtn);
  poolToolbar.append(right);
  pbody.append(poolToolbar);

  const searchRow = el('div', 'pool-search-row');
  const search = el('input', 'pool-search-input');
  search.type = 'search';
  search.placeholder = 'Search keys by name, usage or code…';
  search.value = query;
  search.addEventListener('input', () => {
    query = search.value;
    renderPoolItems();
  });
  search.addEventListener('focus', () => {
    searchHadFocus = true;
  });
  search.addEventListener('blur', () => {
    searchHadFocus = false;
  });
  searchRow.append(search);
  pbody.append(searchRow);

  const selInfo = el('div', 'pool-selected', '');
  pbody.append(selInfo);

  const dupWarn = el('div', 'pool-dupwarn', '');
  pbody.append(dupWarn);

  const grid = el('div', 'pool-grid');
  pbody.append(grid);

  // ── Configure-key behavior card (bead vzx) ─────────────────────────
  // Per-key Easy/Advanced flow (./behavior-editor.ts). Hidden until the
  // user opens it with exactly one key selected; content is rebuilt by
  // the editor on every sync (its widget state lives in the singleton).
  const { card: behC, body: behBody } = card('Configure key');
  behC.classList.add('beh-card');
  behC.hidden = !(configureOpen && selSet.size === 1 && selected !== null);

  // ── Review-changes diff card (bead xbp) ────────────────────────────
  // Full-system preview of every staged edit across all key sets; content
  // is rebuilt from live StagedEdits state inside syncPage.
  const { card: dc, body: dbody } = card('Pending changes');
  dc.classList.add('keydiff-card');
  dc.hidden = !diffOpen;

  root.append(kc, behC, dc, pc);

  // ── Wiring that needs the assembled DOM ────────────────────────────

  const renderPoolItems = (): void => {
    grid.replaceChildren();
    const arg = currentArg();
    // Locked arg (untrusted/system read): browse the pool but refuse picks.
    const lock = argEditLock(arg);
    for (const entry of filteredPool()) {
      const item = el('button', 'pool-item', '');
      item.type = 'button';
      item.disabled = lock !== null;
      const name = el('span', 'pool-item-name', entry.name);
      item.append(name);
      // Tooltip carries the raw value + HID usage code (bead c8y).
      item.title =
        `${entry.name} — ${hex8(entry.value)}` +
        (entry.usage !== null
          ? ` · HID usage 0x${entry.usage.toString(16).padStart(2, '0').toUpperCase()}`
          : '') +
        (lock !== null ? ` — cannot assign: ${lock}` : '');
      if (selected !== null && entry.value === effectiveValue(arg, selected)) {
        item.classList.add('pool-item--current');
      }
      item.addEventListener('click', () => {
        assignToSelection(entry.value);
      });
      grid.append(item);
    }
    if (grid.childElementCount === 0) {
      grid.append(el('p', 'hint', 'No keys match the search.'));
    }
  };

  /** Toggle the multi-select outline on rendered key caps. */
  const paintMultiSelect = (): void => {
    holder.querySelectorAll<HTMLElement>('.kb-key').forEach((k) => {
      const m = /^Key (\d+)\b/.exec(k.title);
      // Primary key keeps the solid "selected" outline instead.
      k.classList.toggle(
        'kb-key--multi',
        !!m && selSet.has(Number(m[1])) && Number(m[1]) !== selected,
      );
    });
  };

  syncPage = (): void => {
    const snap = app.snapshot;
    const arg = currentArg();
    const pending = edits.pendingView(arg);
    // Whole-arg edit lock (bead nw5): untrusted/system reads are
    // view-only — banner + disabled controls, staging refused upstream.
    const lock = argEditLock(arg);
    lockNote.hidden = lock === null;
    lockNote.textContent = lock ?? '';

    // Display copy of the keymap: opaque slots (unknown tag, §Safety 7)
    // get an `· opaque` label suffix so the raw hex reads as locked
    // firmware data, not an editable bind. The snapshot itself is
    // untouched — other pages keep the plain decode.
    const kmEntries = snap?.keymaps.get(arg);
    const displayKm =
      kmEntries?.map((e) =>
        isOpaqueKeymapValue(e.value)
          ? { ...e, label: `${e.label || hex8(e.value)} · opaque` }
          : e,
      ) ?? null;

    keysView?.setData({
      keymap: displayKm,
      colors: snap?.colors ?? null,
      pending: pending.size > 0 ? pending : null,
      selected,
    });
    paintMultiSelect();

    userModeBtn.classList.toggle('active', !systemMode);
    sysModeBtn.classList.toggle('active', systemMode);

    layerTabRefs.forEach((t, i) => {
      const tabArg = i | (systemMode ? 4 : 0);
      t.btn.classList.toggle('active', app.layer === i);
      const dirty = edits.pendingCount(tabArg) > 0;
      t.dot.hidden = !dirty;
      t.reset.disabled = busy || !dirty;
      t.reset.title = dirty
        ? `Reset ${argLabel(tabArg)} to the values read from the keyboard (staged)`
        : `${argLabel(tabArg)} has no unsaved changes`;
    });

    const count = pending.size;
    syncEditBar(editBar, {
      pending: count,
      busy,
      extra: reviewBtn,
      applyLabel: (n, b) => (b ? 'Saving…' : n > 0 ? `Save all (${n})` : 'Save'),
      applyTitle: 'Write this key set’s staged changes to the keyboard (checked on read-back)',
      // Locked arg: Apply stays disabled (Discard still works — it only
      // drops staged edits, never sends bytes).
      applyDisabled: lock !== null,
      note: lock !== null ? `Editing disabled — ${lock}` : '',
      discardLabel: 'Discard',
      discardTitle: 'Drop all unsaved changes on this key set (undoable)',
    });

    // Full-system diff preview (bead xbp) — rebuilt every sync so it
    // always reflects the current staged state (stage/undo/redo/clear).
    const diff = buildKeymapDiff(edits, committedValue);
    reviewBtn.textContent =
      diff.totalChanges > 0 ? `Review changes (${diff.totalChanges})` : 'Review changes';
    reviewBtn.disabled = busy || diff.totalChanges === 0;
    if (diffOpen) renderDiffPanel(dbody, diff, blocks);

    undoBtn.disabled = busy || !edits.canUndo();
    redoBtn.disabled = busy || !edits.canRedo();

    // Selected-key info + per-key apply. `selSet` is authoritative:
    // size 0 → nothing picked, 1 → single-key info, >1 → multi info.
    if (selSet.size > 1) {
      selInfo.className = 'pool-selected';
      selInfo.textContent =
        `${selSet.size} keys selected — picking a function applies it to all of them.`;
      applyOneBtn.disabled = true;
      dupWarn.textContent = '';
    } else if (selSet.size === 0 || selected === null) {
      selInfo.textContent = 'Click a key on the keyboard, then pick what it should do below.';
      selInfo.className = 'pool-selected hint';
      applyOneBtn.disabled = true;
      dupWarn.textContent = '';
    } else {
      const block = blockByIndex.get(selected);
      const committed = committedValue(arg, selected);
      const pend = pending.get(selected);
      selInfo.className = 'pool-selected';
      selInfo.textContent =
        `Key ${selected} (${block?.name || 'unnamed'}) — ` +
        `currently ${labelOfValue(committed) || 'nothing'}` +
        (pend !== undefined
          ? `, will become ${labelOfValue(pend) || 'nothing'}`
          : '');
      applyOneBtn.disabled = busy || pend === undefined || lock !== null;

      // Duplicate-assignment warning (tester-contract spirit): the same
      // value on two keys is legal but almost always a mistake.
      if (pend !== undefined && pend !== 0) {
        const dup = duplicateSlots(arg, selected, pend);
        dupWarn.textContent =
          dup.length > 0
            ? `Note: ${labelOfValue(pend) || 'that key'} is also assigned to ${dup
                .map((i) => `key ${i}`)
                .join(', ')}.`
            : '';
      } else {
        dupWarn.textContent = '';
      }
    }
    unassignBtn.disabled = busy || selSet.size === 0 || lock !== null;
    resetKeyBtn.disabled = busy || selSet.size === 0 || lock !== null;
    configureBtn.disabled = busy || selSet.size !== 1 || selected === null || lock !== null;
    configureBtn.textContent = configureOpen ? 'Close configure' : 'Configure key…';

    // Configure-key panel (bead vzx): rebuilt every sync; the editor
    // keeps its own widget state across these rebuilds.
    behC.hidden = !(configureOpen && selSet.size === 1 && selected !== null);
    if (!behC.hidden && selected !== null) {
      const selIdx = selected;
      const bArg = currentArg();
      behaviorEditor.render(behBody, {
        arg: bArg,
        index: selIdx,
        keyName: blockByIndex.get(selIdx)?.name || '',
        committed: committedValue(bArg, selIdx),
        effective: effectiveValue(bArg, selIdx),
        stagePlain: (v) => stageIndices([selIdx], v),
        hasStaged: (i) => edits.pendingView(0).has(i),
        stagedCount: () => edits.pendingCount(0),
        labelFor: (i) => labelOfValue(effectiveValue(0, i)) || `Key ${i}`,
        onDeviceWrite: () => edits.clearHistory(),
      });
    }

    // Pool tabs + items.
    tabs.querySelectorAll('.pool-tab').forEach((b, i) => {
      b.classList.toggle('active', POOL_GROUPS[i]?.id === activeTab);
    });
    renderPoolItems();

    if (searchHadFocus && document.activeElement !== search) search.focus();
  };

  reviewBtn.addEventListener('click', () => {
    diffOpen = !diffOpen;
    dc.hidden = !diffOpen;
    if (diffOpen) {
      renderDiffPanel(dbody, buildKeymapDiff(edits, committedValue), blocks);
    }
  });

  // Ctrl+Z / Ctrl+Shift+Z / Ctrl+Y undo-redo (skipped inside inputs).
  if (undoKeyHandler) document.removeEventListener('keydown', undoKeyHandler);
  undoKeyHandler = (e: KeyboardEvent) => {
    if (!(e.ctrlKey || e.metaKey)) return;
    const t = e.target as HTMLElement | null;
    if (t?.closest?.('input, textarea, select, [contenteditable="true"]')) return;
    const k = e.key.toLowerCase();
    if (k === 'z') {
      e.preventDefault();
      if (e.shiftKey) doRedo();
      else doUndo();
    } else if (k === 'y') {
      e.preventDefault();
      doRedo();
    }
  };
  document.addEventListener('keydown', undoKeyHandler);

  syncPage();
  keysUnsub = subscribe(() => syncPage?.());
  void ensureKeymap(currentArg()).catch(() => {});
}

/** Tear down the keys page (route change / unmount). */
export function destroyKeysPage(): void {
  keysView?.destroy();
  keysView = null;
  keysUnsub?.();
  keysUnsub = null;
  syncPage = null;
  if (undoKeyHandler) {
    document.removeEventListener('keydown', undoKeyHandler);
    undoKeyHandler = null;
  }
}
