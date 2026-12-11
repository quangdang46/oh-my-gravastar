/**
 * Pre-write snapshots — vision-full-custom.md §4 layer 5 (recovery) and
 * §4.2 risk "multi-section restore partial failure → journal + rollback".
 *
 * `SnapshotStore` keeps restore points in Web Storage under the
 * `omg.snap.` prefix. A snapshot captures every writable section the
 * khub916 session can read — keymap layers (trusted args 0–3 only;
 * system args 4–7 read garbled and are recorded in `skipped`, never
 * captured as writable), the per-mode lighting blob + 126 custom
 * colours, the macro region, the profile blob and the advanced-key
 * history blob — hex-encoded so the
 * JSON stays storage-safe. Every captured section is length-pinned:
 * a short/garbled read fails that section instead of being stored as
 * a restorable whole-table base (§Safety 6).
 *
 * Reads go through the small `SnapshotSource` interface, which
 * `Khub916Session` satisfies structurally (`profile()` returns
 * `ProfileInfo` — we keep `.raw`). Writes are *not* here; see
 * rollback.ts, which restores sections through the session's write
 * methods.
 */

import { hexToBytes, toHex } from './validation.ts';
import { guardKeymapBase, systemKeymapSkipReason } from '../keymap-guard.ts';
import { LIGHT_DATA_BYTES, PROFILE_BYTES } from '../proto/khub916.ts';
import { MACRO_REGION_BYTES, parseMacroRegion } from '../proto/macro916.ts';
import { ADV_BLOB_BYTES, normalizeBlob } from '../proto/advkey916.ts';

export const SNAPSHOT_PREFIX = 'omg.snap.';

/** Minimal storage contract (localStorage in the app, memory in tests). */
export interface KeyValueStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
  /** localStorage-compatible enumeration (used to rebuild a corrupt index). */
  readonly length?: number;
  key?(index: number): string | null;
}

/** In-memory storage for tests / non-DOM contexts. */
export function memoryStorage(): KeyValueStorage {
  const map = new Map<string, string>();
  return {
    getItem: (k) => map.get(k) ?? null,
    setItem: (k, v) => void map.set(k, v),
    removeItem: (k) => void map.delete(k),
    get length() { return map.size; },
    key: (i) => [...map.keys()][i] ?? null,
  };
}

function defaultStorage(): KeyValueStorage {
  try {
    if (typeof localStorage !== 'undefined') return localStorage;
  } catch {
    // access can throw in opaque origins
  }
  return memoryStorage();
}

// ── Snapshot shape ─────────────────────────────────────────────────────

/** Trusted keymap args captured per snapshot (args 0–3, system bit 0).
 *  Args 4–7 are never captured/written — see `DeviceSnapshot.skipped`. */
export const SNAPSHOT_KEYMAP_ARGS = 4;

export interface SnapshotRgb {
  r: number;
  g: number;
  b: number;
}

export interface SnapshotSections {
  /** arg ("0".."3") → u32 key values (complete 126..128-slot tables). */
  keymap?: Record<string, number[]>;
  /** Per-mode light blob (hex) + custom 126-slot colours. */
  lighting?: {
    lightData?: string;
    colors?: SnapshotRgb[];
  };
  /** Macro region (hex, ≤512 bytes decoded). */
  macro?: string;
  /** Profile/config blob (hex). */
  profile?: string;
  /** Advanced-key history blob (hex, exactly 512 bytes). */
  advkey?: string;
}

export type SnapshotSectionName = 'keymap' | 'lighting' | 'macro' | 'profile' | 'advkey';

export const SNAPSHOT_VERSION = 2;
export const SNAPSHOT_MAX_COUNT = 20;
export const SNAPSHOT_MAX_AGE_MS = 30 * 24 * 60 * 60 * 1000;

/**
 * Device identity recorded with a snapshot. Deliberately carries NO raw
 * UUID/serial (§Safety 5): vid/pid + catalog model/name, plus an
 * optional one-way fingerprint of the UUID so same-model/different-unit
 * restores can warn without storing the identifier itself.
 */
export interface SnapshotIdentity {
  vid?: number;
  pid?: number;
  catalogModel?: string | number | null;
  catalogName?: string | null;
  fingerprint?: string;
}

/** Build a SnapshotIdentity, hashing (never storing) any UUID supplied. */
export function snapshotIdentity(input: {
  vid?: number; pid?: number;
  catalogModel?: string | number | null; catalogName?: string | null;
  uuid?: string | null;
}): SnapshotIdentity {
  const out: SnapshotIdentity = {};
  if (input.vid !== undefined) out.vid = input.vid;
  if (input.pid !== undefined) out.pid = input.pid;
  if (input.catalogModel !== undefined) out.catalogModel = input.catalogModel;
  if (input.catalogName !== undefined) out.catalogName = input.catalogName;
  if (input.uuid) {
    // cyrb53 — a fingerprint for equality checks, not a credential store.
    let h1 = 0xdeadbeef, h2 = 0x41c6ce57;
    for (let i = 0; i < input.uuid.length; i++) {
      const ch = input.uuid.charCodeAt(i);
      h1 = Math.imul(h1 ^ ch, 2654435761);
      h2 = Math.imul(h2 ^ ch, 1597334677);
    }
    h1 = Math.imul(h1 ^ (h1 >>> 16), 2246822507) ^ Math.imul(h2 ^ (h2 >>> 13), 3266489909);
    h2 = Math.imul(h2 ^ (h2 >>> 16), 2246822507) ^ Math.imul(h1 ^ (h1 >>> 13), 3266489909);
    out.fingerprint = (h2 >>> 0).toString(16).padStart(8, '0') + (h1 >>> 0).toString(16).padStart(8, '0');
  }
  return out;
}

export interface DeviceSnapshot {
  /** Schema version; absent in legacy (v1) snapshots. */
  version?: number;
  identity?: SnapshotIdentity;
  id: string;
  label: string;
  /** ISO-8601 capture time. */
  ts: string;
  sections: SnapshotSections;
  /** Section → read error, when a capture read failed (snapshot is partial). */
  errors?: Partial<Record<SnapshotSectionName, string>>;
  /** Explicit skip report (e.g. system keymap args 4–7) — never silent. */
  skipped?: string[];
}

export interface SnapshotMeta {
  identity?: SnapshotIdentity;
  id: string;
  label: string;
  ts: string;
  /** Sections successfully captured. */
  sections: SnapshotSectionName[];
  /** True when at least one section read failed during capture. */
  partial: boolean;
}

/**
 * Read side of a khub916 session — satisfied structurally by
 * `Khub916Session` (see hid.ts). All reads are sequential; concurrent
 * feature reports poison the session on this firmware.
 */
export interface SnapshotSource {
  keyValues(arg: number): Promise<number[]>;
  lightColorData(): Promise<Uint8Array>;
  customLightColors(): Promise<readonly SnapshotRgb[]>;
  profile(): Promise<{ raw: Uint8Array }>;
  macroRegion(): Promise<Uint8Array>;
  /** Advanced-key history blob; optional for legacy/test sources. When
   *  absent the section is skipped (recorded), never invented. */
  advKeyConfig?(): Promise<Uint8Array>;
  /** Optional identity provider (vid/pid/catalog; UUID is hashed). */
  snapshotIdentity?(): SnapshotIdentity | Promise<SnapshotIdentity>;
}

function msg(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}


// ── Load validation ────────────────────────────────────────────────────

function isRec(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function hexExact(v: unknown, bytes: number): boolean {
  return typeof v === 'string' && v.length === bytes * 2 && hexToBytes(v)?.length === bytes;
}

/**
 * Structural validation of a stored snapshot. A snapshot that fails is
 * corrupt/tampered and must never be restored from — callers quarantine
 * it instead of guessing. Legacy v1 snapshots (no `version`) are
 * accepted when their sections validate; unknown future versions are
 * refused rather than misread.
 */
export function validateSnapshot(v: unknown): DeviceSnapshot | null {
  if (!isRec(v)) return null;
  if (v.version !== undefined && v.version !== 1 && v.version !== SNAPSHOT_VERSION) return null;
  if (typeof v.id !== 'string' || v.id.length === 0) return null;
  if (typeof v.label !== 'string' || typeof v.ts !== 'string') return null;
  if (!Number.isFinite(Date.parse(v.ts))) return null;
  if (!isRec(v.sections)) return null;
  const sec = v.sections as Record<string, unknown>;
  for (const k of Object.keys(sec)) {
    if (!['keymap', 'lighting', 'macro', 'profile', 'advkey'].includes(k)) return null;
  }
  if (sec.keymap !== undefined) {
    if (!isRec(sec.keymap)) return null;
    let len: number | undefined;
    for (const [arg, table] of Object.entries(sec.keymap)) {
      const a = Number(arg);
      if (!Number.isInteger(a) || a < 0 || a > 7 || !Array.isArray(table)) return null;
      if (a <= 3) {
        // Trusted tables must be complete and agree on slot count.
        try { guardKeymapBase(table as number[], { arg: a, expectedLen: len }); }
        catch { return null; }
        len = (table as unknown[]).length;
      }
      if (!(table as unknown[]).every((x) => typeof x === 'number' && Number.isInteger(x) && x >= 0 && x <= 0xffff_ffff)) return null;
    }
    if (Object.keys(sec.keymap).length === 0) return null;
  }
  if (sec.lighting !== undefined) {
    if (!isRec(sec.lighting)) return null;
    const l = sec.lighting;
    if (l.lightData !== undefined && !hexExact(l.lightData, LIGHT_DATA_BYTES)) return null;
    if (l.colors !== undefined) {
      if (!Array.isArray(l.colors) || l.colors.length !== 126) return null;
      if (!l.colors.every((c) => isRec(c) && ['r','g','b'].every((k) => Number.isInteger(c[k]) && (c[k] as number) >= 0 && (c[k] as number) <= 255))) return null;
    }
    if (l.lightData === undefined && l.colors === undefined) return null;
  }
  if (sec.macro !== undefined) {
    if (!hexExact(sec.macro, MACRO_REGION_BYTES)) return null;
    try { parseMacroRegion(hexToBytes(sec.macro as string)!); } catch { return null; }
  }
  if (sec.profile !== undefined && !hexExact(sec.profile, PROFILE_BYTES)) return null;
  if (sec.advkey !== undefined && !hexExact(sec.advkey, ADV_BLOB_BYTES)) return null;
  if (v.errors !== undefined) {
    if (!isRec(v.errors)) return null;
    if (!Object.entries(v.errors).every(([k, e]) => ['keymap','lighting','macro','profile','advkey'].includes(k) && typeof e === 'string')) return null;
  }
  if (v.skipped !== undefined && !(Array.isArray(v.skipped) && v.skipped.every((x) => typeof x === 'string'))) return null;
  if (v.identity !== undefined) {
    if (!isRec(v.identity)) return null;
    const id = v.identity;
    // Raw identifiers must never be present in a stored snapshot.
    if ('uuid' in id || 'serial' in id) return null;
    if (id.vid !== undefined && !Number.isInteger(id.vid)) return null;
    if (id.pid !== undefined && !Number.isInteger(id.pid)) return null;
    if (id.catalogModel !== undefined && id.catalogModel !== null && typeof id.catalogModel !== 'string' && !Number.isInteger(id.catalogModel)) return null;
    if (id.catalogName !== undefined && id.catalogName !== null && typeof id.catalogName !== 'string') return null;
    if (id.fingerprint !== undefined && typeof id.fingerprint !== 'string') return null;
  }
  return v as unknown as DeviceSnapshot;
}

/** Sections required for a proven rollback that a snapshot lacks/failed. */
export function snapshotMissingSections(
  snap: Pick<DeviceSnapshot, 'sections' | 'errors'>,
  required: readonly SnapshotSectionName[],
): SnapshotSectionName[] {
  return [...new Set(required)].filter(
    (s) => snap.sections[s] === undefined || snap.errors?.[s] !== undefined,
  );
}

/** True only when every required section was captured without error. */
export function snapshotIsComplete(
  snap: Pick<DeviceSnapshot, 'sections' | 'errors'>,
  required: readonly SnapshotSectionName[],
): boolean {
  return snapshotMissingSections(snap, required).length === 0;
}

/**
 * Compare a snapshot's recorded identity with the connected device.
 * Returns a human reason when they clearly differ (different model or
 * vid/pid), a warning string for same-model/different-unit, or null
 * when compatible/unknown.
 */
export function snapshotIdentityMismatch(
  snap: Pick<DeviceSnapshot, 'identity'>,
  current: SnapshotIdentity | undefined,
): { refuse: string } | { warn: string } | null {
  const a = snap.identity;
  if (!a || !current) return null;
  if (a.vid !== undefined && current.vid !== undefined && a.vid !== current.vid) {
    return { refuse: `snapshot is from VID ${a.vid.toString(16)}, connected device is VID ${current.vid.toString(16)}` };
  }
  if (a.pid !== undefined && current.pid !== undefined && a.pid !== current.pid) {
    return { refuse: `snapshot is from PID ${a.pid.toString(16)}, connected device is PID ${current.pid.toString(16)}` };
  }
  if (a.catalogModel != null && current.catalogModel != null && a.catalogModel !== current.catalogModel) {
    return { refuse: `snapshot is from ${a.catalogName ?? `model ${a.catalogModel}`}, connected device is ${current.catalogName ?? `model ${current.catalogModel}`}` };
  }
  if (a.fingerprint && current.fingerprint && a.fingerprint !== current.fingerprint) {
    return { warn: 'snapshot was captured on a different unit of the same model' };
  }
  return null;
}

// ── Store ──────────────────────────────────────────────────────────────

export class SnapshotStore {
  private readonly storage: KeyValueStorage;
  private readonly prefix: string;

  constructor(storage: KeyValueStorage = defaultStorage(), prefix = SNAPSHOT_PREFIX) {
    this.storage = storage;
    this.prefix = prefix;
  }

  private snapKey(id: string): string {
    return `${this.prefix}${id}`;
  }

  private indexKey(): string {
    return `${this.prefix}index`;
  }

  /** Preserve corrupt raw data under a quarantine key (never silently drop). */
  private quarantine(key: string, raw: string): void {
    try {
      this.storage.setItem(`${key}.corrupt-${Date.now().toString(36)}`, raw);
    } catch { /* quarantine is best-effort; the original is left in place by callers that can */ }
  }

  /** Snapshot ids discoverable by scanning storage keys (index recovery). */
  private scanIds(): string[] {
    const out: { id: string; ts: number }[] = [];
    const len = this.storage.length;
    if (typeof len !== 'number' || !this.storage.key) return [];
    for (let i = 0; i < len; i++) {
      const k = this.storage.key(i);
      if (!k || !k.startsWith(this.prefix)) continue;
      const id = k.slice(this.prefix.length);
      if (id === 'index' || id.includes('.corrupt-')) continue;
      const raw = this.storage.getItem(k);
      let ts = 0;
      try { ts = Date.parse((JSON.parse(raw ?? '') as DeviceSnapshot).ts) || 0; } catch { /* keep 0 */ }
      out.push({ id, ts });
    }
    return out.sort((a, b) => b.ts - a.ts).map((x) => x.id);
  }

  private readIndex(): string[] {
    const raw = this.storage.getItem(this.indexKey());
    if (!raw) {
      // No index: recover any orphaned snapshots rather than orphaning
      // them permanently on the next write.
      const recovered = this.scanIds();
      if (recovered.length > 0) this.writeIndex(recovered);
      return recovered;
    }
    try {
      const arr = JSON.parse(raw) as unknown;
      if (!Array.isArray(arr) || !arr.every((x) => typeof x === 'string')) {
        throw new Error('snapshot index is not a string array');
      }
      return [...new Set(arr as string[])];
    } catch {
      // Corrupt index: quarantine the raw bytes and rebuild from the
      // snapshot keys themselves — never reset to [] and orphan them.
      this.quarantine(this.indexKey(), raw);
      const recovered = this.scanIds();
      this.writeIndex(recovered);
      return recovered;
    }
  }

  private writeIndex(ids: string[]): void {
    this.storage.setItem(this.indexKey(), JSON.stringify([...new Set(ids)]));
  }

  /**
   * Capture all writable sections from `source` and store them under a
   * fresh id. Section reads run sequentially; a failed section is
   * recorded in `snapshot.errors` and simply omitted — the snapshot is
   * marked `partial` rather than aborting the whole capture.
   */
  async capture(source: SnapshotSource, label: string, identity?: SnapshotIdentity): Promise<DeviceSnapshot> {
    const sections: SnapshotSections = {};
    const errors: Partial<Record<SnapshotSectionName, string>> = {};
    const failed = (name: SnapshotSectionName, e: unknown): void => {
      errors[name] = msg(e);
    };

    const skipped: string[] = [4, 5, 6, 7].map((arg) => systemKeymapSkipReason(arg));

    // Keymap layers — trusted args 0..3 only. Each read must be a
    // complete table and all args must agree on the slot count.
    try {
      const keymap: Record<string, number[]> = {};
      let expectedLen: number | undefined;
      for (let arg = 0; arg < SNAPSHOT_KEYMAP_ARGS; arg++) {
        const values = guardKeymapBase(await source.keyValues(arg), {
          arg,
          expectedLen,
        });
        expectedLen = values.length;
        keymap[String(arg)] = values;
      }
      sections.keymap = keymap;
    } catch (e) {
      failed('keymap', e);
    }

    try {
      const lightData = await source.lightColorData();
      if (lightData.length !== LIGHT_DATA_BYTES) {
        throw new Error(
          `light data read ${lightData.length} bytes, expected exactly ${LIGHT_DATA_BYTES}`,
        );
      }
      const colors = await source.customLightColors();
      if (colors.length !== 126) {
        throw new Error(`custom colours read ${colors.length} slots, expected exactly 126`);
      }
      sections.lighting = {
        lightData: toHex(lightData),
        colors: colors.map((c) => ({ r: c.r & 0xff, g: c.g & 0xff, b: c.b & 0xff })),
      };
    } catch (e) {
      failed('lighting', e);
    }

    try {
      const macro = await source.macroRegion();
      if (macro.length !== MACRO_REGION_BYTES) {
        throw new Error(
          `macro region read ${macro.length} bytes, expected exactly ${MACRO_REGION_BYTES}`,
        );
      }
      parseMacroRegion(macro); // malformed != empty — never store as restorable
      sections.macro = toHex(macro);
    } catch (e) {
      failed('macro', e);
    }

    try {
      const profile = (await source.profile()).raw;
      if (profile.length !== PROFILE_BYTES) {
        throw new Error(
          `profile read ${profile.length} bytes, expected exactly ${PROFILE_BYTES}`,
        );
      }
      sections.profile = toHex(profile);
    } catch (e) {
      failed('profile', e);
    }

    if (source.advKeyConfig) {
      try {
        // Double-read validated (§Safety 6): cmd-146 can return stale /
        // unrelated pages; two identical exact-512 reads or no section.
        const first = normalizeBlob(await source.advKeyConfig());
        const second = normalizeBlob(await source.advKeyConfig());
        if (!first.every((b, i) => b === second[i])) {
          throw new Error('advanced-key history reads disagree — refusing to store an untrusted base');
        }
        sections.advkey = toHex(first);
      } catch (e) {
        failed('advkey', e);
      }
    } else {
      skipped.push('advanced-key history not captured: source has no advKeyConfig read path');
    }

    let resolvedIdentity = identity;
    if (!resolvedIdentity && source.snapshotIdentity) {
      try { resolvedIdentity = await source.snapshotIdentity(); } catch { /* identity is best-effort */ }
    }
    const snap: DeviceSnapshot = {
      version: SNAPSHOT_VERSION,
      ...(resolvedIdentity && Object.keys(resolvedIdentity).length > 0 ? { identity: resolvedIdentity } : {}),
      id: `snap-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`,
      label,
      ts: new Date().toISOString(),
      sections,
      skipped,
      ...(Object.keys(errors).length > 0 ? { errors } : {}),
    };
    this.storage.setItem(this.snapKey(snap.id), JSON.stringify(snap));
    // Cross-tab: re-read the index immediately before persisting and
    // merge, so a snapshot captured in another tab is not clobbered.
    const ids = [snap.id, ...this.readIndex().filter((x) => x !== snap.id)];
    this.writeIndex(ids);
    // Bounded store: prune actually runs on every capture.
    this.prune({ maxCount: SNAPSHOT_MAX_COUNT, maxAgeMs: SNAPSHOT_MAX_AGE_MS });
    return snap;
  }

  /** Newest-first snapshot metadata (no section payloads). */
  list(): SnapshotMeta[] {
    const out: SnapshotMeta[] = [];
    for (const id of this.readIndex()) {
      const snap = this.get(id);
      if (!snap) continue; // dangling index entry — skip
      out.push({
        ...(snap.identity ? { identity: snap.identity } : {}),
        id: snap.id,
        label: snap.label,
        ts: snap.ts,
        sections: (Object.keys(snap.sections) as SnapshotSectionName[]).filter(
          (s) => snap.sections[s] !== undefined,
        ),
        partial: snap.errors !== undefined && Object.keys(snap.errors).length > 0,
      });
    }
    return out;
  }

  get(id: string): DeviceSnapshot | null {
    const raw = this.storage.getItem(this.snapKey(id));
    if (!raw) return null;
    let parsed: unknown;
    try { parsed = JSON.parse(raw); } catch { parsed = null; }
    const snap = validateSnapshot(parsed);
    if (!snap || snap.id !== id) {
      // Corrupt/tampered entry: quarantine the raw bytes, drop it from
      // the index (re-read first for cross-tab safety), never restore it.
      this.quarantine(this.snapKey(id), raw);
      this.storage.removeItem(this.snapKey(id));
      this.writeIndex(this.readIndex().filter((x) => x !== id));
      return null;
    }
    return snap;
  }

  remove(id: string): boolean {
    const had = this.storage.getItem(this.snapKey(id)) !== null;
    this.storage.removeItem(this.snapKey(id));
    this.writeIndex(this.readIndex().filter((x) => x !== id));
    return had;
  }

  /**
   * Drop snapshots older than `maxAgeMs` and/or beyond `maxCount`
   * (newest kept). Returns the number removed.
   */
  prune(opts: { maxAgeMs?: number; maxCount?: number } = {}): number {
    const ids = this.readIndex();
    const now = Date.now();
    const keep = new Set<string>();
    let removed = 0;
    let count = 0;
    for (const id of ids) {
      const snap = this.get(id);
      const ts = snap ? Date.parse(snap.ts) : NaN;
      const tooOld = opts.maxAgeMs !== undefined && (!Number.isFinite(ts) || now - ts > opts.maxAgeMs);
      const tooMany = opts.maxCount !== undefined && count >= opts.maxCount;
      if (snap === null || tooOld || tooMany) {
        this.storage.removeItem(this.snapKey(id));
        removed++;
      } else {
        keep.add(id);
        count++;
      }
    }
    // Cross-tab: ids added by another tab after our read are kept.
    const latest = this.readIndex();
    const known = new Set(ids);
    const merged = latest.filter((id) => keep.has(id) || !known.has(id));
    this.writeIndex(merged);
    return removed;
  }
}

/**
 * Auto-snapshot helper for write paths: capture the device state *before*
 * a mutation so a later `restoreSnapshot` can undo it. Returns the stored
 * snapshot (check `.errors` — a partial snapshot still restores what it
 * captured).
 */
export async function snapshotBeforeWrite(
  store: SnapshotStore,
  source: SnapshotSource,
  label: string,
  identity?: SnapshotIdentity,
): Promise<DeviceSnapshot> {
  return store.capture(source, label, identity);
}

/** Decode a stored hex section back to bytes (null on bad data). */
export function snapshotBytes(hex: string | undefined): Uint8Array | null {
  if (hex === undefined) return null;
  return hexToBytes(hex);
}
