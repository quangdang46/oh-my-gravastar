/**
 * Desired-state config → web apply lowering (docs/device-config-schema.md).
 *
 * Layer 2/3 for the Custom config page: takes a document that already
 * passed `validateDeviceConfig` (layer 1, shared AJV artifact) plus the
 * connected khub916 session and produces:
 *
 *   - `planConfigSections` — the same capability gate the Rust CLI's
 *     `plan_sections` applies (semantic layer, per implementation);
 *   - `configSemanticErrors` — the doc-internal checks the schema cannot
 *     express (keymap slot conflicts, duplicates);
 *   - `configToOps` — `PlannedOp[]` for `runTransaction`, so every write
 *     goes through policy classification + approval + journal + stop-on-
 *     first-failure, with a `SnapshotStore` restore point captured by the
 *     caller before the transaction starts.
 *
 * Only the khub916 wired subset is lowered in the web app (keymap
 * patch/replace, macros + binds, settings.sleep_seconds, lighting,
 * advanced_keys). Compx mouse and he-v2 sections are applied by the
 * Rust CLI but have no session in Custom config here, so they report
 * `not_applied` with that explicit web-specific reason — never a
 * silent skip. (The Compx mouse codec exists in proto/mouse.ts and is
 * mock-tested, but its live WebHID session is gated off — issue #20.)
 */

import type { PlannedOp, WriteOutcomeLike } from './safety/transaction.ts';
import type { DeviceSnapshot, SnapshotSectionName } from './safety/snapshots.ts';
import {
  parseMacroRegion,
  buildMacroRegion,
  MACRO_REGION_BYTES,
  parseStepsJson,
  macroKeyValue,
  type MacroEntry,
  type StepKind,
} from './proto/macro916.ts';
import {
  LIGHT_DATA_BYTES,
  PROFILE_BYTES,
  profileWithSleepSeconds,
  decodeKeyValue,
} from './proto/khub916.ts';
import { guardKeymapBase, systemKeymapSkipReason } from './keymap-guard.ts';
import {
  bindingPayload,
  normalizeBlob,
  planMt,
  planSocd,
  planTgl,
  scanAdvBindings,
} from './proto/advkey916.ts';
import {
  COLOR_MODEL,
  CUSTOM_LIGHT_SLOTS,
  buildCustomColors,
  colorsEqual,
  decodeLightState,
  lightModeInfo,
  parseColor,
  withGroupColor,
  withLightMode,
  type Rgb,
} from './proto/light.ts';

/** Structural subset of `Khub916Session` this module needs (hid.ts). */
export interface ConfigSession {
  keyValues(arg: number): Promise<number[]>;
  writeKeymap(layer: number, system: number, values: readonly number[]): Promise<WriteOutcomeLike>;
  macroRegion(): Promise<Uint8Array>;
  writeMacroRegion(data: Uint8Array): Promise<WriteOutcomeLike>;
  profile(): Promise<{ raw: Uint8Array }>;
  writeProfile(profile: Uint8Array): Promise<WriteOutcomeLike>;
  lightColorData(): Promise<Uint8Array>;
  customLightColors(): Promise<readonly Rgb[]>;
  writeCustomLightColors(colors: readonly Rgb[]): Promise<WriteOutcomeLike>;
  writeLightData(data: Uint8Array): Promise<WriteOutcomeLike>;
  advKeyConfig(): Promise<Uint8Array>;
  writeKeyConfiguration(values: readonly number[]): Promise<WriteOutcomeLike>;
  writeAdvKeyConfig(blob: Uint8Array): Promise<WriteOutcomeLike>;
}

export interface ConfigSectionPlan {
  name: string;
  status: 'planned' | 'not_applied';
  detail: string;
}

const SECTION_KEYS = ['keymap', 'lighting', 'settings', 'macros', 'advanced_keys'] as const;

function keymapArg(layer: number, system: number): number {
  return (layer & 3) | ((system & 1) << 2);
}

/**
 * Capability gate — mirrors `plan_sections` in crates/omg/src/config.rs.
 * `protocol` is the document's `device.protocol`; the connected-device
 * check is the caller's job (protocol + vid/pid already validated
 * structurally, matched here against the live device).
 */
export function planConfigSections(doc: Record<string, unknown>): ConfigSectionPlan[] {
  const protocol = (doc.device as Record<string, unknown> | undefined)?.protocol;
  const out: ConfigSectionPlan[] = [];
  for (const key of SECTION_KEYS) {
    const section = doc[key];
    if (section === undefined || section === null || typeof section !== 'object') continue;
    const mode = (section as Record<string, unknown>).mode;
    const modeStr = typeof mode === 'string' ? mode : '';
    let ok = false;
    let why = 'no apply path for this section/protocol';
    if (protocol === 'khub916') {
      if (key === 'keymap' && (modeStr === 'patch' || modeStr === 'replace')) {
        ok = true;
      } else if (key === 'macros' && modeStr === '') {
        ok = true;
      } else if (key === 'settings' && modeStr === '') {
        ok = true;
      } else if (key === 'lighting') {
        // khub916 lighting IS the `kb916 light apply` schema (always a
        // patch — `lighting.mode` inside the section is the effect id).
        ok = true;
      } else if (key === 'advanced_keys' && Array.isArray(section)) {
        // Chained planMt/planSocd/planTgl + vendor write pair; cmd-18
        // history persistence unconfirmed (bead dd0) — planned is not
        // verified, unverified stops the transaction honestly.
        ok = true;
      } else {
        why = 'no apply path for this section/protocol';
      }
    } else if (protocol === 'compx') {
      why = 'Compx mouse codec is mock-tested in web but the live WebHID session is gated off (not enabled in Custom config); use `omg config apply` (patch is read-merge there)';
    } else if (protocol === 'he-v2') {
      why =
        key === 'settings' || key === 'lighting'
          ? 'web app has no HE session in Custom config; `omg config apply` lowers he-v2 settings/lighting/perf'
          : key === 'keymap'
            ? 'he-v2 keymap config lowering not implemented (proto row writes are hardware-unverified)'
            : 'no apply path for this section/protocol';
    } else if (protocol === 'sparkplayjoy') {
      why = 'sparkplayjoy is read-only';
    }
    out.push({ name: key, status: ok ? 'planned' : 'not_applied', detail: ok ? 'supported' : why });
  }
  return out;
}

/**
 * Doc-internal semantic checks the schema cannot express — mirrors
 * `semantic_errors` in config.rs: duplicate patch indices, duplicate
 * macro indices, and (arg, slot) conflicts between every implicit
 * keymap writer — `keymap.entries`/`keymap.values` (replace),
 * `macros[].bind`, and `advanced_keys` (always arg 0).
 */
export function configSemanticErrors(doc: Record<string, unknown>): string[] {
  const errs: string[] = [];
  const protocol = (doc.device as Record<string, unknown> | undefined)?.protocol;
  if (
    protocol === 'sparkplayjoy' &&
    ['keymap', 'lighting', 'settings', 'macros', 'advanced_keys'].some((k) => k in doc)
  ) {
    errs.push('sparkplayjoy has no writable config sections');
  }
  const targets = new Map<string, string>();
  const claim = (arg: number, slot: number, who: string): void => {
    const k = `${arg}|${slot}`;
    const prev = targets.get(k);
    if (prev !== undefined) {
      errs.push(`keymap slot conflict: ${who} and ${prev} both target arg ${arg} slot ${slot}`);
    }
    targets.set(k, who);
  };
  const km = doc.keymap as Record<string, unknown> | undefined;
  if (km && typeof km === 'object') {
    const layer = typeof km.layer === 'number' ? km.layer : 0;
    const system = typeof km.system === 'number' ? km.system : 0;
    if (system !== 0) errs.push(`keymap: ${systemKeymapSkipReason(keymapArg(layer, system))}`);
    const arg = keymapArg(layer, system);
    const entries = km.entries;
    if (Array.isArray(entries)) {
      const seen = new Set<number>();
      for (const e of entries) {
        const idx = (e as Record<string, unknown>).index;
        if (typeof idx === 'number') {
          if (seen.has(idx)) errs.push(`keymap patch: duplicate index ${idx}`);
          seen.add(idx);
          claim(arg, idx, 'keymap.entries');
        }
      }
    }
    // Replace writes the whole table — every position is a target.
    if (km.mode === 'replace' && Array.isArray(km.values)) {
      for (let slot = 0; slot < km.values.length; slot++) {
        claim(arg, slot, 'keymap.values');
      }
    }
  }
  const macros = doc.macros;
  if (Array.isArray(macros)) {
    // Two entries resolving to the same region slot would overwrite each
    // other — explicit numeric duplicates are detectable here; "next"
    // collisions depend on the live region and are rejected in applyMacros.
    const idxSeen = new Set<number>();
    macros.forEach((m, i) => {
      const rec = m as Record<string, unknown>;
      const idx = rec.index;
      if (typeof idx === 'number' && Number.isInteger(idx)) {
        if (idxSeen.has(idx)) errs.push(`macros: duplicate index ${idx}`);
        idxSeen.add(idx);
      }
      const b = rec.bind as Record<string, unknown> | undefined;
      if (b && typeof b === 'object') {
        const layer = typeof b.layer === 'number' ? b.layer : 0;
        const system = typeof b.system === 'number' ? b.system : 0;
        if (system !== 0) {
          errs.push(`macros[${i}].bind: ${systemKeymapSkipReason(keymapArg(layer, system))}`);
        }
        const key = typeof b.key === 'number' ? b.key : Number.MAX_SAFE_INTEGER;
        claim(keymapArg(layer, system), key, `macros[${i}].bind`);
      }
    });
  }
  if (protocol === 'he-v2') {
    const lighting = doc.lighting as Record<string, unknown> | undefined;
    if (lighting && Array.isArray(lighting.areas)) {
      const seen = new Set<number>();
      lighting.areas.forEach((a, i) => {
        const rec = a as Record<string, unknown>;
        if (typeof rec.area === 'number') {
          if (seen.has(rec.area)) errs.push(`lighting.areas: duplicate area ${rec.area}`);
          seen.add(rec.area);
        }
        if (Array.isArray(rec.palette) && rec.palette.length !== 8) {
          errs.push(`lighting.areas[${i}].palette has ${rec.palette.length} colours, want exactly 8`);
        }
      });
    }
    const settings = doc.settings as Record<string, unknown> | undefined;
    const perf = settings?.perf as Record<string, unknown> | undefined;
    if (perf && Array.isArray(perf.overrides)) {
      const seen = new Set<string>();
      for (const o of perf.overrides) {
        const rec = o as Record<string, unknown>;
        const k = `${String(rec.row)},${String(rec.col)}`;
        if (seen.has(k)) errs.push(`settings.perf.overrides: duplicate override (${k})`);
        seen.add(k);
      }
    }
  }
  // advanced_keys entries implicitly write keymap arg 0 at their slot(s)
  // (D7): mt→key, socd→key_a+key_b, tgl→key+toggle.
  if (Array.isArray(doc.advanced_keys)) {
    doc.advanced_keys.forEach((e, i) => {
      const rec = e as Record<string, unknown>;
      const fields: Record<string, string[]> = {
        mt: ['key'],
        tgl: ['key', 'toggle'],
        socd: ['key_a', 'key_b'],
      };
      for (const f of fields[String(rec.kind)] ?? []) {
        const slot = rec[f];
        if (typeof slot === 'number') claim(0, slot, `advanced_keys[${i}]`);
      }
    });
  }
  return errs;
}

/**
 * Snapshot sections each planned op needs for a proven rollback. A
 * desired-state apply must NOT proceed when any of these is missing or
 * failed to capture — the user was promised a restore point.
 */
export const NEEDED_SNAPSHOT: Record<string, SnapshotSectionName[]> = {
  keymap: ['keymap'],
  // macros writes the region AND tag-3 bind slots inside keymap tables.
  macros: ['macro', 'keymap'],
  // settings.sleep_seconds rewrites the profile blob.
  settings: ['profile'],
  // lighting writes custom colours (cmd 6), the profile blob (cmd 4)
  // and the light-data blob (cmd 10).
  lighting: ['lighting', 'profile'],
  // advanced_keys rewrites arg-0 bindings AND the history blob.
  advanced_keys: ['keymap', 'advkey'],
};

/** Deterministic JSON: object keys sorted recursively (arrays keep order). */
function canonicalJson(v: unknown): string {
  if (v === null || typeof v !== 'object') return JSON.stringify(v);
  if (Array.isArray(v)) return `[${v.map(canonicalJson).join(',')}]`;
  const o = v as Record<string, unknown>;
  return `{${Object.keys(o)
    .sort()
    .map((k) => `${JSON.stringify(k)}:${canonicalJson(o[k])}`)
    .join(',')}}`;
}

/**
 * sha256 (hex) of the canonical apply plan — the web counterpart of
 * `plan_hash` in crates/omg/src/config.rs. Binds the confirm-dialog
 * approval to exactly the previewed document, section plan and device
 * identity; any change produces a different hash.
 */
export async function configPlanHash(
  doc: Record<string, unknown>,
  plans: readonly ConfigSectionPlan[],
  device?: { vendorId?: number; productId?: number; usagePage?: number },
): Promise<string> {
  const payload = canonicalJson({
    doc,
    device: device ?? null,
    sections: plans.map((p) => ({ name: p.name, status: p.status, detail: p.detail })),
  });
  const digest = await crypto.subtle.digest(
    'SHA-256',
    new TextEncoder().encode(payload),
  );
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, '0')).join('');
}

/**
 * Sections the ops require that the snapshot failed to capture —
 * non-empty means abort before any write. Pure so the gate is smoke-
 * testable without a DOM.
 */
export function missingSnapshotSections(
  ops: readonly PlannedOp[],
  snap: Pick<DeviceSnapshot, 'sections' | 'errors'>,
): SnapshotSectionName[] {
  const needed = new Set<SnapshotSectionName>();
  for (const op of ops) {
    for (const s of NEEDED_SNAPSHOT[op.section ?? ''] ?? []) needed.add(s);
  }
  return [...needed].filter(
    (s) => snap.sections[s] === undefined || snap.errors?.[s] !== undefined,
  );
}

// ── Lowering ────────────────────────────────────────────────────────────

/** `parse_kb916_key_value` port: 0x hex / decimal / none|empty|- → u32. */
function parseKeyValue(s: string): number {
  const t = s.trim();
  if (t === 'none' || t === 'empty' || t === '-') return 0;
  const hex = t.startsWith('0x') || t.startsWith('0X') ? t.slice(2) : null;
  const n = Number.parseInt(hex ?? t, hex !== null ? 16 : 10);
  if (Number.isNaN(n) || n < 0 || n > 0xffff_ffff || !Number.isInteger(n)) {
    throw new Error(`bad key value '${s}' (want 0x hex, decimal, or 'none')`);
  }
  return n >>> 0;
}

function keymapLayerSystem(km: Record<string, unknown>): { layer: number; system: number } {
  return {
    layer: typeof km.layer === 'number' ? km.layer : 0,
    system: typeof km.system === 'number' ? km.system : 0,
  };
}

/**
 * Guarded whole-table keymap base (§Safety 6): trusted arg 0–3 only,
 * complete 126..128 slots, exact length cross-checked against a
 * sibling trusted arg. Short/garbled reads throw before any write.
 */
async function guardedKeymapBase(
  session: ConfigSession,
  layer: number,
  system: number,
): Promise<number[]> {
  const arg = keymapArg(layer, system);
  if ((system & 1) !== 0) throw new Error(systemKeymapSkipReason(arg));
  const values = guardKeymapBase(await session.keyValues(arg), { arg });
  const reference = (await session.keyValues(arg ^ 1)).length;
  return guardKeymapBase(values, { arg, expectedLen: reference });
}

/** Steps that cannot survive a region rebuild — mirrors the Rust
 *  `check_region_preservable` guard (StepKind::Other = numeric kind). */
function hasOpaqueSteps(e: MacroEntry): string | null {
  for (let i = 0; i < e.steps.length; i++) {
    const k: StepKind = e.steps[i]!.kind;
    if (typeof k === 'number') return `entry "${e.name}" step ${i} (kind ${k})`;
  }
  return null;
}

/** §Safety 7 gate (mirrors the Rust `write_keymap_rmw` unknown-tag
 *  gate): a changed slot must hold a known-tag value today and take a
 *  known-tag value tomorrow. Unchanged opaque slots pass through
 *  byte-identical; an *edit* of an opaque slot — or writing an
 *  undocumented encoding into a known slot — aborts before any byte
 *  is sent. */
function assertKeymapSlotEditable(old: number, next: number, idx: number): void {
  if ((old >>> 0) === (next >>> 0)) return;
  if (old !== 0 && decodeKeyValue(old >>> 0).kind === 'unknown') {
    throw new Error(
      `keymap slot ${idx} holds opaque value 0x${(old >>> 0).toString(16)} (unknown tag) — ` +
        'refusing to overwrite it; opaque slots are preserved byte-identical (§Safety 7)',
    );
  }
  if (next !== 0 && decodeKeyValue(next >>> 0).kind === 'unknown') {
    throw new Error(
      `keymap slot ${idx}: new value 0x${(next >>> 0).toString(16)} has an unknown tag — ` +
        'refusing to write an undocumented encoding (§Safety 7)',
    );
  }
}

async function applyKeymapPatch(
  session: ConfigSession,
  km: Record<string, unknown>,
): Promise<WriteOutcomeLike> {
  const { layer, system } = keymapLayerSystem(km);
  const arg = keymapArg(layer, system);
  const edits = new Map<number, number>();
  for (const e of (km.entries as Record<string, unknown>[] | undefined) ?? []) {
    const idx = e.index as number;
    edits.set(idx, parseKeyValue(String(e.value)));
  }
  const base = await guardedKeymapBase(session, layer, system);
  const values = base.slice();
  for (const [idx, v] of edits) {
    if (idx >= values.length) {
      throw new Error(`keymap index ${idx} out of range: arg has ${values.length} slots`);
    }
    assertKeymapSlotEditable(base[idx] ?? 0, v, idx);
    values[idx] = v;
  }
  return session.writeKeymap(layer, system, values);
}

async function applyKeymapReplace(
  session: ConfigSession,
  km: Record<string, unknown>,
): Promise<WriteOutcomeLike> {
  const { layer, system } = keymapLayerSystem(km);
  const arg = keymapArg(layer, system);
  const wants = ((km.values as unknown[] | undefined) ?? []).map((v) =>
    parseKeyValue(String(v)),
  );
  const base = await guardedKeymapBase(session, layer, system);
  if (wants.length !== base.length) {
    throw new Error(
      `keymap replace: config has ${wants.length} values but device reports ${base.length} slots`,
    );
  }
  // §Safety 7: a replace doc must not overwrite/zero opaque slots
  // (unknown tag, e.g. tag 0x08 on the Fn layer) — they are preserved
  // byte-identical; a desired value differing there aborts the apply.
  for (let i = 0; i < base.length; i++) {
    assertKeymapSlotEditable(base[i] ?? 0, wants[i] ?? 0, i);
  }
  return session.writeKeymap(layer, system, wants);
}

/** Resolve `"next"` indices in document order (appends), like config.rs. */
function resolveMacroIndices(macros: Record<string, unknown>[], count: number): number[] {
  let next = count;
  return macros.map((m) => {
    const idx = m.index;
    if (idx === 'next') {
      const s = next;
      next += 1;
      return s;
    }
    if (typeof idx === 'number' && Number.isInteger(idx)) return idx;
    throw new Error('macros[]: bad index');
  });
}

async function applyMacros(
  session: ConfigSession,
  macros: Record<string, unknown>[],
): Promise<WriteOutcomeLike> {
  const raw = await session.macroRegion();
  if (raw.length !== MACRO_REGION_BYTES) {
    throw new Error(
      `macro region read ${raw.length} bytes, expected exactly ${MACRO_REGION_BYTES} — refusing to rebuild on a short base`,
    );
  }
  const entries = parseMacroRegion(raw); // strict: malformed aborts pre-write
  const slots = resolveMacroIndices(macros, entries.length);

  // Two doc entries resolving to the same slot would overwrite each
  // other in order — reject instead of silently picking a winner.
  if (new Set(slots).size !== slots.length) {
    throw new Error('macros: duplicate resolved index — entries would overwrite each other');
  }

  // Fail closed: untouched entries must be preservable (no opaque steps).
  const replaced = new Set(slots.filter((s) => s < entries.length));
  for (let i = 0; i < entries.length; i++) {
    if (replaced.has(i)) continue;
    const bad = hasOpaqueSteps(entries[i]!);
    if (bad) {
      throw new Error(
        `refusing to rebuild macro region: ${bad} uses an unrecognised step kind ` +
          'that cannot round-trip — edit it in the Macro Studio or leave it untouched',
      );
    }
  }

  for (let i = 0; i < macros.length; i++) {
    const m = macros[i]!;
    const slot = slots[i]!;
    const payload = { name: m.name, steps: m.steps };
    const input = parseStepsJson(JSON.stringify(payload));
    const name =
      (typeof m.name === 'string' ? m.name : null) ??
      input.name ??
      (slot < entries.length ? entries[slot]!.name : `macro${slot}`);
    if (slot === entries.length) {
      entries.push({ name, steps: input.steps });
    } else if (slot > entries.length) {
      throw new Error(`macros[${i}]: index ${slot} out of range (${entries.length} entries)`);
    } else {
      entries[slot] = { name, steps: input.steps };
    }
  }

  // Bind preflight — BEFORE the region write (mirrors config.rs): every
  // condition that can fail must pass while nothing has been written,
  // so a bad bind can never leave a rewritten region behind a failed op.
  interface BindPlan {
    layer: number;
    system: number;
    key: number;
    value: number;
  }
  const bindPlans: BindPlan[] = [];
  {
    const argCache = new Map<number, number[]>();
    for (let i = 0; i < macros.length; i++) {
      const b = macros[i]!.bind as Record<string, unknown> | undefined;
      if (!b || typeof b !== 'object') continue;
      const slot = slots[i]!;
      if (slot > 0xff) {
        throw new Error(`macros[${i}]: index ${slot} does not fit the tag-3 u8 field`);
      }
      const layer = typeof b.layer === 'number' ? b.layer : 0;
      const system = typeof b.system === 'number' ? b.system : 0;
      const key = typeof b.key === 'number' ? b.key : Number.MAX_SAFE_INTEGER;
      const mtype = typeof b.macro_type === 'number' ? b.macro_type : 0;
      const loops = typeof b.loop_count === 'number' ? b.loop_count : 0;
      if (loops < 1) throw new Error(`macros[${i}].bind: loop_count must be >= 1`);
      const arg = keymapArg(layer, system);
      if (!argCache.has(arg)) {
        argCache.set(arg, await guardedKeymapBase(session, layer, system));
      }
      const base = argCache.get(arg)!;
      if (key >= base.length) {
        throw new Error(`macros[${i}].bind: key slot ${key} out of range`);
      }
      // §Safety 7: never overwrite an opaque (unknown-tag) slot.
      assertKeymapSlotEditable(base[key] ?? 0, macroKeyValue(mtype, loops, slot), key);
      bindPlans.push({ layer, system, key, value: macroKeyValue(mtype, loops, slot) });
    }
  }

  const region = buildMacroRegion(entries);
  const out = await session.writeMacroRegion(region);
  // An unverified region write must not be followed by bind writes —
  // the transaction records `unverified` and (stopOnUnverified) halts.
  if (out.verified === false) {
    return out;
  }

  // binds: tag-3 keymap writes (macroKeyValue port of the vendor bind).
  for (const bp of bindPlans) {
    const base = await guardedKeymapBase(session, bp.layer, bp.system);
    if (bp.key >= base.length) {
      throw new Error(`macro bind key slot ${bp.key} out of range — nothing was sent`);
    }
    assertKeymapSlotEditable(base[bp.key] ?? 0, bp.value, bp.key);
    const values = base.slice();
    values[bp.key] = bp.value;
    await session.writeKeymap(bp.layer, bp.system, values);
  }
  return out;
}

async function applySleepSeconds(
  session: ConfigSession,
  st: Record<string, unknown>,
): Promise<WriteOutcomeLike> {
  const secs = st.sleep_seconds;
  if (typeof secs !== 'number' || !Number.isInteger(secs)) {
    throw new Error('settings.sleep_seconds must be an integer');
  }
  const p = await session.profile();
  const blob = profileWithSleepSeconds(p.raw, secs);
  return session.writeProfile(blob);
}

/** Apply the khub916 `lighting` section — port of the Rust
 *  `kb916_light::apply_lighting` sequence (cmd 6 → cmd 4 → cmd 10, each
 *  read-back verified by the session). The section value IS the
 *  `kb916 light apply` config (`docs/lighting-schema.md`); there is no
 *  section `mode` — `lighting.mode` here is the effect id. Field
 *  resolution errors throw before any byte is sent; a failed/unverified
 *  step throws so the transaction stops and reports honestly. */
async function applyLighting(
  session: ConfigSession,
  section: Record<string, unknown>,
): Promise<WriteOutcomeLike> {
  const has = (k: string): boolean => section[k] !== undefined;
  if (
    !has('mode') && !has('speed') && !has('brightness') &&
    !has('color_model') && !has('color') && !has('keys')
  ) {
    throw new Error('light config is empty — nothing to apply');
  }
  if (has('color_model') && section.color_model !== 1 && section.color_model !== 2) {
    throw new Error('color_model must be 1 (monochrome) or 2 (mixing)');
  }
  const profile = await session.profile();
  if (profile.raw.length !== PROFILE_BYTES) {
    throw new Error(
      `profile read ${profile.raw.length} bytes, expected exactly ${PROFILE_BYTES} — nothing was sent`,
    );
  }
  const lightBlob = await session.lightColorData();
  if (lightBlob.length !== LIGHT_DATA_BYTES) {
    throw new Error(
      `light data read ${lightBlob.length} bytes, expected exactly ${LIGHT_DATA_BYTES} — nothing was sent`,
    );
  }
  const customNow = await session.customLightColors();
  if (customNow.length !== CUSTOM_LIGHT_SLOTS) {
    throw new Error(
      `custom colours read ${customNow.length} slots, expected exactly ${CUSTOM_LIGHT_SLOTS} — nothing was sent`,
    );
  }
  const current = decodeLightState(profile.raw);
  if (current === null) {
    throw new Error('khub916 profile too short to decode light state');
  }
  const mode = has('mode') ? (section.mode as number) : current.mode;
  const modeInfo = lightModeInfo(mode);
  if (has('mode') && !modeInfo) {
    throw new Error(`lighting mode ${mode} is not a known mode (outside LIGHT_MODES) — refusing to write it; nothing was sent`);
  }
  const unknownKeeping = !has('mode') && !modeInfo;
  if (unknownKeeping && (has('speed') || has('brightness') || has('color_model') || has('color'))) {
    throw new Error(
      `current lighting mode ${current.mode} is unknown — it may only be kept unchanged; ` +
      'speed/brightness/colour edits for an unknown mode are refused (per-key colours may still change)',
    );
  }
  const speed = has('speed') ? (section.speed as number) : current.speed;
  const brightness = has('brightness') ? (section.brightness as number) : current.brightness;
  let colorModel: number;
  if (has('color_model')) colorModel = section.color_model as number;
  else if (has('color')) colorModel = COLOR_MODEL.MONOCHROME;
  else if (has('mode')) colorModel = modeInfo?.defaultColorModel ?? current.colorModel;
  else colorModel = current.colorModel;
  if (has('color') && colorModel !== COLOR_MODEL.MONOCHROME) {
    throw new Error("'color' only applies with color_model 1 (monochrome)");
  }
  if (speed > 20 || brightness > 20) {
    throw new Error('speed/brightness must be ≤ 20 (vendor limit)');
  }
  // Profile blob built BEFORE any write (bad mode fails untouched).
  // Unknown mode kept unchanged: profile record is never rewritten.
  const profileBlob = unknownKeeping
    ? profile.raw
    : withLightMode(profile.raw, mode, speed, brightness, colorModel);
  let groupBlob: Uint8Array | null = null;
  if (has('color') && colorModel === COLOR_MODEL.MONOCHROME) {
    const c = parseColor(section.color, 'color');
    groupBlob = withGroupColor(lightBlob, mode, c);
    if (groupBlob === null) {
      throw new Error(
        `mode ${mode} has no colour group in the ${lightBlob.length}-byte light blob ` +
          '(vendor: modes 0/19/275/277 and ids ≥23 carry no group)',
      );
    }
  }
  let newCustom: Rgb[] | null = null;
  let customUnchanged = false;
  if (has('keys')) {
    newCustom = buildCustomColors(
      section.keys as Parameters<typeof buildCustomColors>[0],
      customNow,
    );
    customUnchanged = colorsEqual(newCustom, customNow);
  }
  let last: WriteOutcomeLike = { verified: true };
  if (newCustom !== null && !customUnchanged) {
    last = await session.writeCustomLightColors(newCustom);
    if (last.verified === false) {
      throw new Error('lighting custom_colors write not verified by read-back');
    }
  }
  const profileUnchanged =
    profileBlob.length === profile.raw.length &&
    profileBlob.every((b, i) => b === profile.raw[i]);
  if (!profileUnchanged) {
    last = await session.writeProfile(profileBlob);
    if (last.verified === false) {
      throw new Error('lighting profile write not verified by read-back');
    }
  }
  if (groupBlob !== null) {
    last = await session.writeLightData(groupBlob);
    if (last.verified === false) {
      throw new Error('lighting group_color write not verified by read-back');
    }
  }
  return last;
}

type AdvEntry =
  | { kind: 'mt'; key: number; tap: number; hold: number; time: number }
  | { kind: 'socd'; keyA: number; keyB: number; direction: number }
  | { kind: 'tgl'; key: number; toggle: number };

function parseDirection(v: unknown, i: number): number {
  if (typeof v === 'number' && Number.isInteger(v) && v >= 0 && v <= 3) return v;
  if (typeof v === 'string') {
    const t = v.trim().toLowerCase();
    const map: Record<string, number> = {
      '0': 0, last: 0, 'last-input': 0, lastinputpriority: 0,
      '1': 1, a: 1, 'key-a': 1, keya: 1, 'priority-a': 1, absoluteprioritykeyone: 1,
      '2': 2, b: 2, 'key-b': 2, keyb: 2, 'priority-b': 2, absoluteprioritykeytwo: 2,
      '3': 3, cancel: 3, 'all-cancel': 3, allcancel: 3,
    };
    if (t in map) return map[t]!;
  }
  throw new Error(`advanced_keys[${i}].direction: want 0..=3 or a direction name`);
}

function parseAdvEntry(e: Record<string, unknown>, i: number): AdvEntry {
  const slot = (field: string): number => {
    const v = e[field];
    if (typeof v !== 'number' || !Number.isInteger(v) || v < 0) {
      throw new Error(`advanced_keys[${i}].${field}: not a slot index`);
    }
    return v;
  };
  switch (e.kind) {
    case 'mt': {
      const timeMs = e.time_ms;
      if (typeof timeMs !== 'number' || !Number.isInteger(timeMs) || timeMs < 0 || timeMs > 1000 || timeMs % 10 !== 0) {
        throw new Error(`advanced_keys[${i}].time_ms must be 0..=1000 in 10 ms steps`);
      }
      if (typeof e.tap !== 'string' || typeof e.hold !== 'string') {
        throw new Error(`advanced_keys[${i}].tap/hold must be key-value strings`);
      }
      return { kind: 'mt', key: slot('key'), tap: parseKeyValue(e.tap), hold: parseKeyValue(e.hold), time: timeMs / 10 };
    }
    case 'socd':
      return { kind: 'socd', keyA: slot('key_a'), keyB: slot('key_b'), direction: parseDirection(e.direction, i) };
    case 'tgl':
      return { kind: 'tgl', key: slot('key'), toggle: slot('toggle') };
    default:
      throw new Error(`advanced_keys[${i}].kind '${String(e.kind)}' is not mt/socd/tgl`);
  }
}

/** Idempotent desired-state check — mirrors Rust `adv_already_applied`. */
function advAlreadyApplied(blob: Uint8Array, keymap: readonly number[], entry: AdvEntry): boolean {
  const bindings = scanAdvBindings(keymap);
  const at = (idx: number, kind: string) => bindings.find((b) => b.index === idx && b.kind === kind);
  const payloadEq = (b: ReturnType<typeof at>, want: number[]): boolean => {
    if (!b) return false;
    const p = bindingPayload(blob, b);
    return p !== null && p.length === want.length && p.every((v, i) => (v >>> 0) === (want[i]! >>> 0));
  };
  switch (entry.kind) {
    case 'mt': {
      const b = at(entry.key, 'mt');
      return !!b && b.detail.kind === 'mt' && b.detail.time === entry.time && payloadEq(b, [entry.tap, entry.hold]);
    }
    case 'socd': {
      const a = at(entry.keyA, 'socd');
      const b = at(entry.keyB, 'socd');
      return !!a && !!b && a.slot === b.slot &&
        a.detail.kind === 'socd' && a.detail.direction === entry.direction && !a.detail.keyB &&
        b.detail.kind === 'socd' && b.detail.direction === entry.direction && b.detail.keyB;
    }
    case 'tgl': {
      const want = keymap[entry.toggle];
      return want !== undefined && payloadEq(at(entry.key, 'tgl'), [want]);
    }
  }
}

/**
 * Apply `advanced_keys` — mirrors Rust `apply_khub_adv`: parse all,
 * double-read-validated history + guarded arg-0 keymap, plan every
 * non-converged entry in memory (opaque/already-bound aborts pre-write),
 * then ONE vendor write pair (cmd 3 keymap, cmd 18 history). Converged
 * docs write nothing. Cmd-18 persistence is unconfirmed (bead dd0):
 * an unverified history outcome is returned as-is so the transaction
 * stops and reports applied-unverified, never success.
 */
async function applyAdvancedKeys(
  session: ConfigSession,
  entries: Record<string, unknown>[],
): Promise<WriteOutcomeLike> {
  const parsed = entries.map((e, i) => parseAdvEntry(e, i));
  const first = normalizeBlob(await session.advKeyConfig());
  const second = normalizeBlob(await session.advKeyConfig());
  if (!first.every((b, i) => b === second[i])) {
    throw new Error('advanced-key history reads disagree — refusing to plan on an untrusted base; nothing was sent');
  }
  let blob: Uint8Array = first;
  let keymap = await guardedKeymapBase(session, 0, 0);
  let changed = false;
  for (const entry of parsed) {
    if (advAlreadyApplied(blob, keymap, entry)) continue;
    const plan =
      entry.kind === 'mt'
        ? planMt(blob, keymap, entry.key, entry.tap, entry.hold, entry.time)
        : entry.kind === 'socd'
          ? planSocd(blob, keymap, entry.keyA, entry.keyB, entry.direction)
          : planTgl(blob, keymap, entry.key, entry.toggle);
    blob = plan.blob;
    keymap = plan.keymap;
    changed = true;
  }
  if (!changed) return { verified: true };
  const km = await session.writeKeyConfiguration(keymap);
  if (km.verified === false) return km;
  return session.writeAdvKeyConfig(blob);
}

/**
 * Lower a validated khub916 doc into transaction ops. Order matches the
 * Rust apply: keymap → macros (incl. binds) → advanced_keys →
 * lighting → settings. Ops
 * for sections the plan marked `not_applied` are never produced — the
 * caller reports them separately.
 */
export function configToOps(
  doc: Record<string, unknown>,
  session: ConfigSession,
): PlannedOp[] {
  const protocol = (doc.device as Record<string, unknown> | undefined)?.protocol;
  if (protocol !== 'khub916') return [];
  const ops: PlannedOp[] = [];

  const km = doc.keymap as Record<string, unknown> | undefined;
  if (km && typeof km === 'object') {
    const mode = km.mode;
    ops.push({
      type: 'keymap_write',
      section: 'keymap',
      label: `keymap layer ${km.layer ?? 0} system ${km.system ?? 0} (${String(mode)})`,
      payload: km,
      apply: () =>
        mode === 'replace' ? applyKeymapReplace(session, km) : applyKeymapPatch(session, km),
    });
  }

  const macros = doc.macros;
  if (Array.isArray(macros) && macros.length > 0) {
    ops.push({
      type: 'macro_write',
      section: 'macros',
      label: `macros (${macros.length} entr${macros.length === 1 ? 'y' : 'ies'})`,
      payload: macros,
      apply: () => applyMacros(session, macros as Record<string, unknown>[]),
    });
  }

  const adv = doc.advanced_keys;
  if (Array.isArray(adv) && adv.length > 0) {
    ops.push({
      type: 'adv_write',
      section: 'advanced_keys',
      label: `advanced_keys (${adv.length} entr${adv.length === 1 ? 'y' : 'ies'})`,
      payload: adv,
      apply: () => applyAdvancedKeys(session, adv as Record<string, unknown>[]),
    });
  }

  const lighting = doc.lighting as Record<string, unknown> | undefined;
  if (lighting && typeof lighting === 'object') {
    ops.push({
      type: 'light_write',
      section: 'lighting',
      label: 'lighting (mode/colour/custom colours)',
      payload: lighting,
      apply: () => applyLighting(session, lighting),
    });
  }

  const st = doc.settings as Record<string, unknown> | undefined;
  if (st && typeof st === 'object' && st.sleep_seconds !== undefined) {
    ops.push({
      type: 'settings_write',
      section: 'settings',
      label: `settings.sleep_seconds = ${String(st.sleep_seconds)}`,
      payload: st,
      apply: () => applySleepSeconds(session, st),
    });
  }
  return ops;
}
