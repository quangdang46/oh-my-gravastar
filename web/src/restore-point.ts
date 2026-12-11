/**
 * Persisted cmd-8 restore point (issue #37).
 *
 * Before a music/pixel/GIF stream starts, the pre-stream lighting
 * snapshot (128-byte profile blob + light-data blob) is persisted to
 * localStorage. If the tab closes, crashes, or the keyboard
 * disconnects mid-stream, the in-memory snapshot is gone but this
 * record survives; on reconnect the Music page offers an explicit
 * Restore (never automatic — writes after a silent reconnect stay
 * blocked until the user re-approves, SAFETY-SPEC R6).
 *
 * Validation is fail-closed and mirrors the stream-start gate:
 * exact profile length, 5A A5 marker, exact light-data length.
 * Anything else is treated as absent/corrupt, never restored.
 */

import { LIGHT_DATA_BYTES, PROFILE_BYTES } from './proto/khub916.ts';

export const RESTORE_POINT_KEY = 'omg.cmd8.restore-point.v1';

export interface RestorePoint {
  vid: number;
  pid: number;
  /** Epoch ms when the snapshot was taken. */
  savedAt: number;
  profile: Uint8Array;
  lightData: Uint8Array;
}

/** Minimal storage contract (localStorage in the app, memory in tests). */
export interface KeyValueStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

function defaultStorage(): KeyValueStorage | null {
  try {
    return typeof localStorage === 'undefined' ? null : localStorage;
  } catch {
    return null;
  }
}

function toBase64(bytes: Uint8Array): string {
  let s = '';
  for (const b of bytes) s += String.fromCharCode(b);
  return btoa(s);
}

function fromBase64(s: string): Uint8Array | null {
  try {
    const bin = atob(s);
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return out;
  } catch {
    return null;
  }
}

/** Fail-closed shape check shared by save and load. */
export function isValidRestorePoint(
  vid: unknown,
  pid: unknown,
  profile: Uint8Array | null,
  lightData: Uint8Array | null,
): boolean {
  return (
    Number.isInteger(vid) &&
    Number.isInteger(pid) &&
    (vid as number) >= 0 &&
    (vid as number) <= 0xffff &&
    (pid as number) >= 0 &&
    (pid as number) <= 0xffff &&
    profile !== null &&
    profile.length === PROFILE_BYTES &&
    profile[PROFILE_BYTES - 2] === 0x5a &&
    profile[PROFILE_BYTES - 1] === 0xa5 &&
    lightData !== null &&
    lightData.length === LIGHT_DATA_BYTES
  );
}

export function saveRestorePoint(
  point: RestorePoint,
  storage: KeyValueStorage | null = defaultStorage(),
): boolean {
  if (!storage) return false;
  if (!isValidRestorePoint(point.vid, point.pid, point.profile, point.lightData)) {
    return false;
  }
  try {
    storage.setItem(
      RESTORE_POINT_KEY,
      JSON.stringify({
        version: 1,
        vid: point.vid,
        pid: point.pid,
        savedAt: point.savedAt,
        profile: toBase64(point.profile),
        lightData: toBase64(point.lightData),
      }),
    );
    return true;
  } catch {
    return false; // private mode / quota — stream still runs, restore is best-effort
  }
}

/** Load + validate; corrupt records are removed and reported absent. */
export function loadRestorePoint(
  storage: KeyValueStorage | null = defaultStorage(),
): RestorePoint | null {
  if (!storage) return null;
  let raw: string | null;
  try {
    raw = storage.getItem(RESTORE_POINT_KEY);
  } catch {
    return null;
  }
  if (!raw) return null;
  try {
    const doc = JSON.parse(raw) as Record<string, unknown>;
    const profile = typeof doc.profile === 'string' ? fromBase64(doc.profile) : null;
    const lightData =
      typeof doc.lightData === 'string' ? fromBase64(doc.lightData) : null;
    if (
      doc.version !== 1 ||
      !isValidRestorePoint(doc.vid, doc.pid, profile, lightData) ||
      typeof doc.savedAt !== 'number' ||
      !Number.isFinite(doc.savedAt)
    ) {
      storage.removeItem(RESTORE_POINT_KEY);
      return null;
    }
    return {
      vid: doc.vid as number,
      pid: doc.pid as number,
      savedAt: doc.savedAt,
      profile: profile as Uint8Array,
      lightData: lightData as Uint8Array,
    };
  } catch {
    try {
      storage.removeItem(RESTORE_POINT_KEY);
    } catch {
      /* ignore */
    }
    return null;
  }
}

export function clearRestorePoint(
  storage: KeyValueStorage | null = defaultStorage(),
): void {
  try {
    storage?.removeItem(RESTORE_POINT_KEY);
  } catch {
    /* ignore */
  }
}
