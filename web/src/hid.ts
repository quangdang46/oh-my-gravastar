/**
 * WebHID transport for the khub916 wired protocol.
 *
 * Mirrors the vendor web driver's `Ht` engine class and the Rust
 * `omg_proto_khub916::Khub916` session:
 *
 * - device filter tables from `docs/research/khub-webapp/index.js`
 *   (`916` wired + `916_wireLess`), same as `crates/hid/src/devices.rs`;
 * - collection pick: wired = `featureReports>0 && inputReports>0 &&
 *   usagePage >= 0xFF00`; wireless = `outputReports>0 && inputReports>0`
 *   (spec §1);
 * - `reportId = featureReports[0].reportId` with a 6 → 1..32 probe fallback
 *   like `probe_report_id` (only the read-only cmd-130 query is ever sent);
 * - feature-report transact with 3 s timeout + 3 attempts and echo check;
 * - fire-and-forget config writes (cmd 3/4/5/6/10) followed by read-back
 *   verify — port of `Khub916::write_keymap` / `write_profile` /
 *   `write_macro_region` / `write_custom_light_colors` /
 *   `light::write_light_data`.
 */

import {
  CMD,
  FEATURE_PAYLOAD_BYTES,
  HEADER_LEN,
  buildPacket,
  echoMatches,
  parseCustomLightColors,
  parseDeviceInfo,
  parseKeyValues,
  parseLightColorData,
  parseMacroRegion,
  keymapWritePacket,
  macroWritePacket,
  KEYMAP_ENTRIES,
  parsePower,
  parseProfile,
  queryPacket,
  responsePayload,
  type DeviceInfo,
  type KeyValue,
  type LightColor,
  type PowerInfo,
  type ProfileInfo,
} from './proto/khub916.ts';
import { decodeKeyValue, keyValueLabel } from './proto/khub916.ts';
import {
  ADV_BLOB_BYTES,
  advKeyWritePacket,
  keyConfigurationWritePacket,
} from './proto/advkey916.ts';
import { buildLightDataPacket, CUSTOM_LIGHT_SLOTS, type Rgb } from './proto/light.ts';
import { guardKeymapBase, systemKeymapSkipReason } from './keymap-guard.ts';
import { parseMacroRegion as parseMacroEntries } from './proto/macro916.ts';
import { LIGHT_DATA_BYTES, PROFILE_BYTES } from './proto/khub916.ts';
import { GIF_FRAME_BYTES, GIF_FRAME_PERIOD_MS, gifFramePacket } from './proto/music.ts';

// ── Device identity tables (spec §1, `Ts` table) ───────────────────────

/** Wired `916` VID/PID pairs (VID 0x258A = 9610, VID 0x379A = 14234). */
export const KHUB916_WIRED: readonly (readonly [number, number])[] = [
  [0x258a, 0x010c], // K1 Pro — "Gaming Keyboard" / "BY Tech"
  [0x258a, 0x019d],
  [0x258a, 0x0297],
  [0x258a, 0x02a5],
  [0x258a, 0x0296],
  [0x258a, 0x02dd],
  [0x258a, 0x02e9],
  [0x258a, 0x0293],
  [0x258a, 0x0294],
  [0x258a, 0x0295],
  [0x379a, 0xa001],
  [0x379a, 0xa000],
  [0x379a, 0xa004],
  [0x379a, 0xa008],
  [0x379a, 0xa005],
] as const;

/** Wireless `916_wireLess` VID/PID pairs (duplicates removed). */
export const KHUB916_WIRELESS: readonly (readonly [number, number])[] = [
  [0x3554, 0xfa09],
  [0x258a, 0x0150],
  [0x379a, 0xa002],
  [0x379a, 0xa009],
  [0x379a, 0xa006],
] as const;

/** Wired vendor collection minimum usage page (0xFF00). */
export const KHUB916_USAGE_PAGE_MIN = 0xff00;

export type KhubKind = 'wired' | 'wireless';

export function kindOf(vid: number, pid: number): KhubKind | null {
  if (KHUB916_WIRED.some(([v, p]) => v === vid && p === pid)) return 'wired';
  if (KHUB916_WIRELESS.some(([v, p]) => v === vid && p === pid)) return 'wireless';
  return null;
}

/** One HIDDeviceFilter per VID:PID pair (requestDevice ORs the list). */
export function deviceFilters(): HIDDeviceFilter[] {
  const filters: HIDDeviceFilter[] = [];
  for (const [vendorId, productId] of [...KHUB916_WIRED, ...KHUB916_WIRELESS]) {
    filters.push({ vendorId, productId });
  }
  return filters;
}

// ── Collection selection (spec §1) ─────────────────────────────────────

interface CollectionMatch {
  collection: HIDCollection;
  kind: KhubKind;
  depth: number;
}

function* walkCollections(c: HIDCollection, depth: number): Generator<[HIDCollection, number]> {
  yield [c, depth];
  for (const child of c.children) yield* walkCollections(child, depth + 1);
}

/**
 * Find the khub916 collection on an opened device. Wired predicate:
 * `featureReports>0 && inputReports>0 && usagePage>=0xFF00`. Wireless
 * predicate: `outputReports>0 && inputReports>0` (no usagePage check).
 * Prefers the shallowest match, wired over wireless on ties.
 */
export function pickCollection(device: HIDDevice): CollectionMatch | null {
  const matches: CollectionMatch[] = [];
  for (const top of device.collections) {
    for (const [c, depth] of walkCollections(top, 0)) {
      const kind = kindOf(device.vendorId, device.productId);
      if (kind === 'wired') {
        if (
          c.featureReports.length > 0 &&
          c.inputReports.length > 0 &&
          c.usagePage >= KHUB916_USAGE_PAGE_MIN
        ) {
          matches.push({ collection: c, kind, depth });
        }
      } else if (kind === 'wireless') {
        if (c.outputReports.length > 0 && c.inputReports.length > 0) {
          matches.push({ collection: c, kind, depth });
        }
      }
    }
  }
  if (matches.length === 0) return null;
  matches.sort((a, b) => a.depth - b.depth || (a.kind === 'wired' ? -1 : 1));
  return matches[0] ?? null;
}

// ── Session ────────────────────────────────────────────────────────────

const TRANSPORT_TIMEOUT_MS = 3000;
const MAX_ATTEMPTS = 3;
/** Settle delay between a fire-and-forget config write and its read-back. */
const WRITE_SETTLE_MS = 150;

/**
 * One open khub916 wired session. Feature-report reads are async; a
 * transport or framing error poisons the session (close and reopen).
 */
export class Khub916Session {
  /** Promise tail serializing EVERY transact/write (one at a time). */
  private tail: Promise<unknown> = Promise.resolve();
  /**
   * Single outstanding receiveFeatureReport promise, kept across
   * timeout aborts (like HeSession.rx): a timed-out wait is reused by
   * the next attempt instead of leaking a consumer that would eat the
   * next response.
   */
  private rx: Promise<DataView> | null = null;
  private readonly timeoutMs: number;
  private readonly writeSettleMs: number;
  private poisoned = false;
  private poisonReason = '';
  /**
   * When true, every write path (`configWrite`, `writeGifFrame`) rejects
   * before any bytes are sent. Set by the app after a SILENT reconnect —
   * auto-connect on page load or poison recovery in `refresh()` — so
   * nothing queued before the reconnect can be applied until the user
   * re-approves by connecting manually (SAFETY-SPEC R6). Reads are
   * unaffected.
   */
  writesBlocked = false;
  /**
   * Unknown-model gate (separate from writesBlocked): writes require
   * a catalog-known UUID (16-entry GravaStar mirror; same VID:PID is
   * shared with sibling-brand boards) unless the user explicitly
   * allows an unknown model. enableEditing must NOT clear this.
   */
  allowUnknownModel = false;
  private identityKnown: boolean | null = null;

  get unknownModelBlocked(): boolean {
    return this.identityKnown === false && !this.allowUnknownModel;
  }

  private async ensureWritesAllowedRaw(): Promise<void> {
    if (this.allowUnknownModel || this.identityKnown === true) return;
    if (this.identityKnown === null) {
      const info = parseDeviceInfo(
        await this.queryRaw(CMD.deviceInfo, 0x01, 0x0a, 0x00),
      );
      this.identityKnown = info.catalogModel !== null;
      if (this.identityKnown) return;
    }
    throw new Error(
      'write refused: this keyboard UUID is not in the 16-entry GravaStar catalog ' +
        '(catalog mirror is incomplete; reads still work). Use "Allow unknown model" ' +
        'in the banner if this is your board.',
    );
  }
  /** performance.now() of the last cmd-8 frame send (pacing floor). */
  private lastGifFrameAt = 0;

  private readonly device: HIDDevice;
  private readonly reportId: number;

  constructor(
    device: HIDDevice,
    reportId: number,
    opts?: { timeoutMs?: number; writeSettleMs?: number },
  ) {
    this.device = device;
    this.reportId = reportId;
    this.timeoutMs = opts?.timeoutMs ?? TRANSPORT_TIMEOUT_MS;
    this.writeSettleMs = opts?.writeSettleMs ?? WRITE_SETTLE_MS;
  }

  /** Identity for snapshot records — vid/pid only, never a serial. */
  snapshotIdentity(): { vid: number; pid: number } {
    return { vid: this.device.vendorId, pid: this.device.productId };
  }

  private enqueue<T>(fn: () => Promise<T>): Promise<T> {
    const run = this.tail.then(fn);
    this.tail = run.then(
      () => undefined,
      () => undefined,
    );
    return run;
  }

  get isPoisoned(): boolean {
    return this.poisoned;
  }

  /** Root cause captured when the session was poisoned (for status UI). */
  get poisonMessage(): string {
    return this.poisonReason;
  }

  /**
   * Send one 519-byte feature report and return the response payload
   * (bytes after the echoed 7-byte header). Retries on no-answer / echo
   * mismatch; transport errors poison the session.
   */
  private async transactRaw(pkt: Uint8Array): Promise<Uint8Array> {
    if (this.poisoned) {
      throw new Error(`the keyboard connection was interrupted (${this.poisonReason || 'transfer error'}) — reconnect and try again`);
    }
    if (pkt.length !== FEATURE_PAYLOAD_BYTES) {
      throw new Error(`unexpected reply size from the keyboard (${pkt.length} bytes)`);
    }
    let lastErr = new Error('khub916: no attempt made');
    for (let attempt = 0; attempt < MAX_ATTEMPTS; attempt++) {
      try {
        await this.device.sendFeatureReport(this.reportId, pkt);
        const resp = await this.receiveWithTimeout();
        // Chrome may or may not include the report-id byte at offset 0;
        // the vendor JS unconditionally drops it (`shift()`).
        const bytes = stripReportId(resp, this.reportId);
        if (bytes.length < HEADER_LEN) {
          lastErr = new Error(`khub916 short response: ${bytes.length} bytes`);
          continue;
        }
        if (!echoMatches(pkt, bytes)) {
          lastErr = new Error(
            `khub916 echo mismatch: sent [${hex(bytes.slice(0, HEADER_LEN))}] expected [${hex(pkt.slice(0, HEADER_LEN))}]`,
          );
          continue;
        }
        return responsePayload(bytes);
      } catch (e) {
        // Timeout / device errors are retryable; sendFeatureReport
        // rejections also land here.
        lastErr = e instanceof Error ? e : new Error(String(e));
      }
    }
    this.poisoned = true;
    this.poisonReason = `command failed after ${MAX_ATTEMPTS} attempts: ${lastErr.message}`;
    throw new Error(`the keyboard connection was interrupted (${this.poisonReason})`);
  }

  /** Next feature report, creating the receive call lazily and reusing
   *  an abandoned (timed-out) wait so ordering is preserved. */
  private pull(): Promise<DataView> {
    let p = this.rx;
    if (p === null) {
      p = this.device.receiveFeatureReport(this.reportId).finally(() => {
        this.rx = null;
      });
      p.catch(() => {}); // abandoned waits must not reject unhandled
      this.rx = p;
    }
    return p;
  }

  /** receiveFeatureReport raced against our own timeout. On timeout the
   *  underlying receive stays outstanding in `rx` for the next attempt —
   *  it is NOT abandoned to eat the next response. */
  private async receiveWithTimeout(): Promise<Uint8Array> {
    const dv = await Promise.race([
      this.pull(),
      new Promise<never>((_, reject) =>
        setTimeout(() => reject(new Error('khub916: no answer (timeout)')), this.timeoutMs),
      ),
    ]);
    return new Uint8Array(dv.buffer, dv.byteOffset, dv.byteLength);
  }

  /** Header-only query helper. */
  private query(cmd: number, arg: number, tagA: number, tagB: number): Promise<Uint8Array> {
    return this.enqueue(() => this.queryRaw(cmd, arg, tagA, tagB));
  }

  private queryRaw(cmd: number, arg: number, tagA: number, tagB: number): Promise<Uint8Array> {
    return this.transactRaw(queryPacket(cmd, arg, tagA, tagB));
  }

  // ── Reads (all live-verified query commands, spec §5/§6) ─────────────

  /** Device info (cmd 130): UUID, firmware version, screen geometry. */
  deviceInfo(): Promise<DeviceInfo> {
    return this.query(CMD.deviceInfo, 0x01, 0x0a, 0x00)
      .then(parseDeviceInfo)
      .then((info) => {
        this.identityKnown = info.catalogModel !== null;
        return info;
      });
  }

  /** Keymap u32 values for one layer/system arg (cmd 131). */
  async keyValues(arg: number): Promise<number[]> {
    return parseKeyValues(await this.query(CMD.keymapRead, arg, 0xf8, 0x01));
  }

  /** Keymap decoded to labelled entries (see proto/khub916.ts). */
  async keymap(arg: number): Promise<{ value: number; kv: KeyValue; label: string }[]> {
    const values = await this.keyValues(arg);
    return values.map((value) => {
      const kv = decodeKeyValue(value);
      return { value, kv, label: keyValueLabel(kv) };
    });
  }

  /** Profile/config blob (cmd 132, ~128 B). */
  profile(): Promise<ProfileInfo> {
    return this.query(CMD.profileRead, 0x00, 0x80, 0x00).then(parseProfile);
  }

  /** Power/battery (cmd 135): `[level, flags]`. */
  power(): Promise<PowerInfo> {
    return this.query(CMD.powerRead, 0x00, 0x02, 0x00).then(parsePower);
  }

  /** Custom light colours (cmd 134): 126 RGB entries. */
  customLightColors(): Promise<LightColor[]> {
    return this.query(CMD.customLightRead, 0x00, 0x7a, 0x01).then(parseCustomLightColors);
  }

  /** Per-mode light colour/effect blob (cmd 138, ~480 B) — raw. */
  lightColorData(): Promise<Uint8Array> {
    return this.query(CMD.lightDataRead, 0x00, 0xe3, 0x01).then(parseLightColorData);
  }

  /** Macro region (cmd 133, ≤512 B) — raw; decode with proto/macro916.ts. */
  macroRegion(): Promise<Uint8Array> {
    return this.query(CMD.macroRead, 0x00, 0x00, 0x02).then(parseMacroRegion);
  }

  // ── Writes (port of `config_write` + the verified write_* methods) ──

  /**
   * Fire-and-forget config write. The vendor JS never reads a reply to
   * write commands — only `sendFeatureReport` — so this bypasses the
   * echo-checked `transact`. A transport error poisons the session.
   */
  private async configWriteRaw(pkt: Uint8Array): Promise<void> {
    if (this.writesBlocked) {
      throw new Error(
        'changes are paused after an automatic reconnect — press Disconnect, then Connect, to re-approve this device',
      );
    }
    if (this.poisoned) {
      throw new Error(`the keyboard connection was interrupted (${this.poisonReason || 'transfer error'}) — reconnect and try again`);
    }
    await this.ensureWritesAllowedRaw();
    if (pkt.length !== FEATURE_PAYLOAD_BYTES) {
      throw new Error(`unexpected reply size from the keyboard (${pkt.length} bytes)`);
    }
    try {
      await this.device.sendFeatureReport(this.reportId, pkt);
      // Let the firmware commit before the verify read (vendor spacing is
      // ~30 ms/command, debounce 100 ms; Rust uses 150 ms).
      await new Promise((r) => setTimeout(r, this.writeSettleMs));
    } catch (e) {
      this.poisoned = true;
      this.poisonReason = `config write failed: ${e instanceof Error ? e.message : String(e)}`;
      throw new Error(`the keyboard connection was interrupted (${this.poisonReason})`);
    }
  }

  /**
   * Write the keymap (cmd 3, tags 248/1) for a trusted arg 0–3.
   * `values` must be a complete 126..128-slot table; system args 4–7
   * and short tables are refused before any byte is sent. Verify:
   * cmd-131 read-back must match exactly (same length, same values).
   */
  writeKeymap(layer: number, system: number, values: readonly number[]): Promise<WriteOutcome> {
    return this.enqueue(() => this.writeKeymapInner(layer, system, values));
  }

  private async writeKeymapInner(layer: number, system: number, values: readonly number[]): Promise<WriteOutcome> {
    const arg = (layer & 3) | ((system & 1) << 2);
    if ((system & 1) !== 0) {
      // Args 4–7 read back garbled (byte-rotated) — never write them.
      throw new Error(systemKeymapSkipReason(arg));
    }
    // Whole-table write: only a complete 126..128-slot table may be sent;
    // a short list would zero-pad the tail on the wire (§Safety 6).
    const table = guardKeymapBase(values, { arg });
    await this.configWriteRaw(keymapWritePacket(layer, system, table));
    const back = parseKeyValues(await this.queryRaw(CMD.keymapRead, arg, 0xf8, 0x01));
    // Exact verify — no zero-padding either side before comparing: a
    // short read-back is a failed verify, not a match.
    if (back.length !== table.length || back.some((v, i) => v !== table[i])) {
      throw new Error('the key change was not saved — the keyboard did not confirm it');
    }
    return { command: CMD.keymapWrite, verified: true };
  }

  /**
   * Write the macro region (cmd 5). `data` is the assembled region
   * (see `buildMacroRegion`); it is strict-parsed before sending and
   * zero-padded to the vendor's fixed 512-byte wire payload. Verify:
   * cmd-133 read-back must equal the sent 512-byte payload exactly.
   */
  writeMacroRegion(data: Uint8Array): Promise<WriteOutcome> {
    return this.enqueue(() => this.writeMacroRegionInner(data));
  }

  private async writeMacroRegionInner(data: Uint8Array): Promise<WriteOutcome> {
    if (data.length === 0 || data.length > 512) {
      throw new Error(`the macro data has an invalid size (${data.length} bytes)`);
    }
    // Strict parse before any byte is sent: malformed != empty (§Safety 6).
    parseMacroEntries(data);
    const payload = new Uint8Array(512);
    payload.set(data);
    await this.configWriteRaw(macroWritePacket(data));
    const back = parseMacroRegion(await this.queryRaw(CMD.macroRead, 0x00, 0x00, 0x02));
    // Exact verify against the full 512-byte wire payload — the read-back
    // is never zero-padded/truncated into a match (macroRegion() itself
    // pins the read to exactly 512 bytes).
    if (!bytesEqual(back, payload)) {
      throw new Error('the macros were not saved — the keyboard did not confirm it');
    }
    return { command: CMD.macroWrite, verified: true };
  }

  /**
   * Write the profile/config blob (cmd 4, tags 128/0). `profile` is the
   * ~128-byte blob as returned by `profile()`, optionally modified via
   * `withLightMode` (proto/light.ts) or `profileWithSleepSeconds`
   * (proto/khub916.ts). Verify: cmd-132 read-back must
   * equal the sent bytes.
   */
  writeProfile(profile: Uint8Array): Promise<WriteOutcome> {
    return this.enqueue(() => this.writeProfileInner(profile));
  }

  private async writeProfileInner(profile: Uint8Array): Promise<WriteOutcome> {
    if (profile.length !== PROFILE_BYTES) {
      throw new Error(
        `the saved settings have an invalid size (${profile.length} bytes, expected ${PROFILE_BYTES})`,
      );
    }
    await this.configWriteRaw(buildPacket(CMD.profileWrite, 0x00, 0x80, 0x00, profile));
    const back = parseProfile(await this.queryRaw(CMD.profileRead, 0x00, 0x80, 0x00));
    if (!bytesEqual(back.raw, profile)) {
      throw new Error('the settings were not saved — the keyboard did not confirm it');
    }
    return { command: CMD.profileWrite, verified: true };
  }

  /**
   * Write custom light colours (cmd 6, tags 122/1). `colors` must have
   * exactly 126 entries; the 378-byte payload is `[R×126][G×126][B×126]`.
   * Verify: cmd-134 read-back planes must reproduce the same colours.
   */
  writeCustomLightColors(colors: readonly Rgb[]): Promise<WriteOutcome> {
    return this.enqueue(() => this.writeCustomLightColorsInner(colors));
  }

  private async writeCustomLightColorsInner(colors: readonly Rgb[]): Promise<WriteOutcome> {
    if (colors.length !== CUSTOM_LIGHT_SLOTS) {
      throw new Error(
        `per-key colours need exactly ${CUSTOM_LIGHT_SLOTS} entries, got ${colors.length}`,
      );
    }
    const payload = new Uint8Array(CUSTOM_LIGHT_SLOTS * 3);
    colors.forEach((c, i) => {
      payload[i] = c.r & 0xff;
      payload[CUSTOM_LIGHT_SLOTS + i] = c.g & 0xff;
      payload[2 * CUSTOM_LIGHT_SLOTS + i] = c.b & 0xff;
    });
    await this.configWriteRaw(buildPacket(CMD.customLightWrite, 0x00, 0x7a, 0x01, payload));
    const back = parseCustomLightColors(await this.queryRaw(CMD.customLightRead, 0x00, 0x7a, 0x01));
    const matches =
      back.length === colors.length &&
      back.every((b, i) => b.r === colors[i]?.r && b.g === colors[i]?.g && b.b === colors[i]?.b);
    if (!matches) {
      throw new Error('the per-key colours were not saved — the keyboard did not confirm it');
    }
    return { command: CMD.customLightWrite, verified: true };
  }

  /**
   * Write the per-mode light colour blob (wired cmd 10). `data` must
   * be the full 483-byte blob from `lightColorData()`. Verify: cmd-138
   * read-back must equal `data` exactly (no prefix/pad tolerance).
   */
  writeLightData(data: Uint8Array): Promise<WriteOutcome> {
    return this.enqueue(() => this.writeLightDataInner(data));
  }

  private async writeLightDataInner(data: Uint8Array): Promise<WriteOutcome> {
    if (data.length !== LIGHT_DATA_BYTES) {
      throw new Error(
        `the lighting data has an invalid size (${data.length} bytes, expected ${LIGHT_DATA_BYTES})`,
      );
    }
    await this.configWriteRaw(buildLightDataPacket(data));
    const back = parseLightColorData(await this.queryRaw(CMD.lightDataRead, 0x00, 0xe3, 0x01));
    if (!bytesEqual(back, data)) {
      throw new Error('the lighting settings were not saved — the keyboard did not confirm it');
    }
    return { command: CMD.lightDataWrite, verified: true };
  }

  /**
   * Send one cmd-8 GIF light frame (music-reactive streaming). `frame`
   * is up to 378 bytes of planar `[R×126][G×126][B×126]`; it is wrapped
   * in the vendor `[8,0,0,1,0,122,1]` prefix packet
   * (`proto/music.ts::gifFramePacket`, port of `gif_frame_packet`).
   *
   * Fire-and-forget like every write, but with **no settle delay** —
   * streaming is paced to >=34 ms start-to-start (<=30 fps) in this layer
   * (port of `Khub916::write_gif_frame`). A transport error poisons the
   * session just like `configWrite`.
   */
  writeGifFrame(frame: Uint8Array): Promise<void> {
    return this.enqueue(() => this.writeGifFrameInner(frame));
  }

  private async writeGifFrameInner(frame: Uint8Array): Promise<void> {
    if (frame.length > GIF_FRAME_BYTES) {
      throw new Error(`gif frame needs ≤ ${GIF_FRAME_BYTES} bytes, got ${frame.length}`);
    }
    if (this.writesBlocked) {
      throw new Error(
        'changes are paused after an automatic reconnect — press Disconnect, then Connect, to re-approve this device',
      );
    }
    if (this.poisoned) {
      throw new Error(`the keyboard connection was interrupted (${this.poisonReason || 'transfer error'}) — reconnect and try again`);
    }
    await this.ensureWritesAllowedRaw();
    // Pacing floor enforced here, not just by callers: start-to-start
    // >= GIF_FRAME_PERIOD_MS (34 ms, <=30 fps verified ceiling) even
    // after a slow write — never burst to catch up.
    if (this.lastGifFrameAt > 0) {
      // Loop: timers may fire early relative to performance.now().
      let waitMs = this.lastGifFrameAt + GIF_FRAME_PERIOD_MS - performance.now();
      while (waitMs > 0) {
        await new Promise((r) => setTimeout(r, waitMs));
        waitMs = this.lastGifFrameAt + GIF_FRAME_PERIOD_MS - performance.now();
      }
    }
    const pkt = gifFramePacket(frame);
    this.lastGifFrameAt = performance.now();
    try {
      await this.device.sendFeatureReport(this.reportId, pkt);
    } catch (e) {
      this.poisoned = true;
      this.poisonReason = `gif frame write failed: ${e instanceof Error ? e.message : String(e)}`;
      throw new Error(`the keyboard connection was interrupted (${this.poisonReason})`);
    }
  }

  // ── Advanced keys (SOCD/MT/TGL — proto/advkey916.ts) ─────────────────

  /**
   * Keymap values on the vendor `sendKeyConfiguration` channel:
   * cmd 131 arg 0, tags 0/2 — the read counterpart of
   * `writeKeyConfiguration` (distinct from `keyValues`' 248/1
   * layer/system channel, which is what the adv planners read via
   * `getKeyboardKeys({layer:0})`). The vendor JS never reads this
   * channel back; this read exists so writes can be verified.
   */
  async keyConfiguration(): Promise<number[]> {
    return parseKeyValues(await this.query(CMD.keymapRead, 0x00, 0x00, 0x02));
  }

  /**
   * SOCD/MT/TGL history blob (cmd 146, tags 0/2 — vendor
   * `getKeyboardAdvancedKey`). Returns the raw payload; use
   * Callers must require exactly 512 bytes (`normalizeBlob` throws otherwise).
   */
  async advKeyConfig(): Promise<Uint8Array> {
    return this.query(CMD.advKeyRead, 0x00, 0x00, 0x02);
  }

  /**
   * Write the 512-byte SOCD/MT/TGL history blob (cmd 18, tags 0/2 —
   * vendor `sendAdvanKeyHistory`). Fire-and-forget like every config
   * write.
   *
   * Read-back verify is **best-effort**: on K1 Pro (live-tested) cmd-146
   * returns unrelated firmware-memory pages for ~60 s after the write
   * within the same session, and the write itself did not persist on
   * that unit. This polls ~2.2 s and reports `verified: false` rather
   * than throwing, so callers can surface "sent, unconfirmed" honestly.
   * Treat cmd 18 as code-verified, persistence unconfirmed (see
   * docs/advkeys-schema.md).
   */
  writeAdvKeyConfig(blob: Uint8Array): Promise<WriteOutcome> {
    return this.enqueue(() => this.writeAdvKeyConfigInner(blob));
  }

  private async writeAdvKeyConfigInner(blob: Uint8Array): Promise<WriteOutcome> {
    if (blob.length !== ADV_BLOB_BYTES) {
      throw new Error(`the advanced-key data has an invalid size (${blob.length} bytes)`);
    }
    await this.configWriteRaw(advKeyWritePacket(blob));
    let back = await this.queryRaw(CMD.advKeyRead, 0x00, 0x00, 0x02);
    for (let attempt = 0; attempt <= 10; attempt++) {
      // Full-blob compare only: a short read-back is unverified, never
      // zero-padded into a match.
      if (back.length === ADV_BLOB_BYTES && bytesEqual(back, blob)) {
        return { command: CMD.advKeyWrite, verified: true };
      }
      if (attempt === 10) break;
      await sleep(200);
      back = await this.queryRaw(CMD.advKeyRead, 0x00, 0x00, 0x02);
    }
    // Best-effort only: the write was sent vendor-identically.
    return { command: CMD.advKeyWrite, verified: false };
  }

  /**
   * Write the keymap through the vendor `sendKeyConfiguration` header
   * `[3,0,0,1,0,0,2]` — arg 0, tags 0/2 — used by every adv-key set
   * operation. `values` must be a complete 126..128-slot table.
   * Verify: cmd-131 read-back on the same 0/2 channel must match
   * exactly (same length; no zero-pad compare), polling briefly for
   * the async commit. A mismatch throws without poisoning.
   */
  writeKeyConfiguration(values: readonly number[]): Promise<WriteOutcome> {
    return this.enqueue(() => this.writeKeyConfigurationInner(values));
  }

  private async writeKeyConfigurationInner(values: readonly number[]): Promise<WriteOutcome> {
    // Whole-table write on the arg-0 channel: complete table only.
    const table = guardKeymapBase(values, { arg: 0 });
    await this.configWriteRaw(keyConfigurationWritePacket(table));
    // Expected read-back = `table` exactly, except when it fills all 128
    // slots the wire `5A A5` marker overwrites slot 127's low half.
    const want = table.slice();
    if (want.length === KEYMAP_ENTRIES) {
      want[KEYMAP_ENTRIES - 1] =
        (((want[KEYMAP_ENTRIES - 1] ?? 0) & 0xffff_0000) | 0x5aa5) >>> 0;
    }
    for (let attempt = 0; attempt <= 10; attempt++) {
      const back = parseKeyValues(await this.queryRaw(CMD.keymapRead, 0x00, 0x00, 0x02));
      if (back.length === want.length && want.every((w, i) => w === back[i])) {
        return { command: CMD.keymapWrite, verified: true };
      }
      if (attempt === 10) break;
      await sleep(50);
    }
    throw new Error('the advanced-key change was not saved — the keyboard did not confirm it');
  }
}

// ── Helpers ────────────────────────────────────────────────────────────

function hex(b: Uint8Array): string {
  return Array.from(b, (x) => x.toString(16).padStart(2, '0').toUpperCase()).join(' ');
}

/**
 * Drop the report-id byte when present. Chrome's receiveFeatureReport may
 * include it as byte 0 for numbered reports; the vendor JS always `shift()`s
 * it. Only strip when it equals the report id we asked for.
 */
function stripReportId(bytes: Uint8Array, reportId: number): Uint8Array {
  if (bytes.length > 0 && bytes[0] === reportId) {
    return bytes.slice(1);
  }
  return bytes;
}

/**
 * Probe the feature-report id like `probe_report_id`: try the collection's
 * declared feature report ids first (vendor uses `featureReports[0]`), then
 * 6, then 1..32. Only the read-only device-info query (cmd 130) is sent.
 */
export async function probeReportId(
  device: HIDDevice,
  collection: HIDCollection,
): Promise<number> {
  const declared = collection.featureReports.map((r) => r.reportId);
  const candidates = [...new Set([...declared, 6, ...range(1, 32).filter((i) => i !== 6)])];
  const pkt = queryPacket(CMD.deviceInfo, 0x01, 0x0a, 0x00);
  let lastErr = 'no reply from the keyboard';
  for (const id of candidates) {
    try {
      await device.sendFeatureReport(id, pkt);
      const dv = await Promise.race([
        device.receiveFeatureReport(id),
        new Promise<never>((_, reject) =>
          setTimeout(() => reject(new Error('timeout')), TRANSPORT_TIMEOUT_MS),
        ),
      ]);
      const bytes = stripReportId(new Uint8Array(dv.buffer, dv.byteOffset, dv.byteLength), id);
      if (bytes.length >= HEADER_LEN + 9 && echoMatches(pkt, bytes)) {
        return id;
      }
      lastErr = `channel ${id}: unexpected reply (${bytes.length} bytes)`;
    } catch (e) {
      lastErr = `channel ${id}: ${e instanceof Error ? e.message : String(e)}`;
    }
  }
  throw new Error('the keyboard did not respond — try unplugging the USB cable and plugging it in again');
}

function range(from: number, to: number): number[] {
  const out: number[] = [];
  for (let i = from; i <= to; i++) out.push(i);
  return out;
}

// ── High-level connect flow ────────────────────────────────────────────

/** Result of a verified write (port of proto `WriteOutcome`). */
export interface WriteOutcome {
  command: number;
  verified: boolean;
}

function bytesEqual(a: Uint8Array, b: Uint8Array): boolean {
  return a.length === b.length && a.every((x, i) => x === b[i]);
}

function sleep(ms: number): Promise<void> {
  return new Promise((r) => setTimeout(r, ms));
}

export interface ConnectedKhub {
  device: HIDDevice;
  kind: KhubKind;
  collection: HIDCollection;
  reportId: number;
  session: Khub916Session;
}

/**
 * Open a picked HIDDevice as a khub916 wired session. Throws on wireless
 * devices (transport not implemented) and on missing collections.
 */
export async function openKhub916(device: HIDDevice): Promise<ConnectedKhub> {
  const match = pickCollection(device);
  if (!match) {
    throw new Error('that device does not look like a supported GravaStar keyboard');
  }
  if (match.kind === 'wireless') {
    throw new Error('wireless keyboards are not supported yet — plug the keyboard in with a USB cable');
  }
  await device.open();
  try {
    const reportId = await probeReportId(device, match.collection);
    return {
      device,
      kind: match.kind,
      collection: match.collection,
      reportId,
      session: new Khub916Session(device, reportId),
    };
  } catch (e) {
    await device.close().catch(() => {});
    throw e;
  }
}

/**
 * Close and re-open an already-granted device, re-probing the report id.
 * Used to recover from a poisoned session without a user gesture (device
 * permission persists per origin).
 */
export async function reopenKhub916(device: HIDDevice): Promise<ConnectedKhub> {
  await device.close().catch(() => {});
  return openKhub916(device);
}

/**
 * Prompt the user to pick a khub916 device. Returns null when the user
 * cancels the picker.
 */
export async function requestKhubDevice(): Promise<HIDDevice | null> {
  if (!('hid' in navigator)) return null;
  const devices = await navigator.hid.requestDevice({ filters: deviceFilters() });
  return devices[0] ?? null;
}

/** Re-open a previously granted device (permissions persist per origin). */
export async function getRememberedDevices(): Promise<HIDDevice[]> {
  if (!('hid' in navigator)) return [];
  return navigator.hid.getDevices();
}

export function formatVidPid(device: HIDDevice): string {
  return `VID ${device.vendorId.toString(16).toUpperCase().padStart(4, '0')}:PID ${device.productId
    .toString(16)
    .toUpperCase()
    .padStart(4, '0')}`;
}

export { buildPacket };
