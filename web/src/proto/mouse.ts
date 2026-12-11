/**
 * Compx mouse codec — TypeScript port of `crates/proto-mouse/src/lib.rs`
 * (issue #20). DOM-free and transport-free so `scripts/test-mouse.ts`
 * can exercise it under plain Node with a mock transport.
 *
 * Wire format: output/input report 8, 16-byte payload
 * `[cmd, 0/status, addrHi, addrLo, len, data × 10, checksum]` where
 * `(8 + sum of all 16 bytes) & 0xFF == 0x55`. Settings live in a
 * 190-byte flash map read with 0x08 and written with 0x07; scalars are
 * `[value, 0x55 - value]` pairs and longer records end in a check byte
 * that makes the record sum to 0x55.
 *
 * **Safety (mirrors the Rust crate, non-negotiable):**
 * - Command whitelist only: info 0x01, online 0x03, battery 0x04,
 *   write 0x07, read 0x08, mouse fw 0x12, dongle fw 0x1d. Pairing
 *   (0x05/0x06), factory reset (0x09), RF channel (0x31) and the
 *   bootloader range (0xB0–0xB7) can never be constructed — every
 *   other command byte throws in {@link mousePacket}.
 * - Writes are restricted to {@link MOUSE_WRITABLE_RANGES}; any other
 *   flash range is refused before a packet is built.
 * - Replies are authenticated ({@link mouseReplyMatches}): exact
 *   16 bytes, command echo, address/length echo for read/write, data
 *   echo for successful writes, and the wire checksum invariant.
 * - Session writes check the mouse is online first and read back the
 *   written range, comparing byte-for-byte, before reporting success.
 *
 * **Gating:** this codec is mock-tested only. It is deliberately NOT
 * wired into the live WebHID UI write path — no page constructs a
 * session over a real device. {@link CompxMouseSession} additionally
 * requires an explicit `{ experimental: true }` opt-in so a future
 * wiring cannot happen by accident. Until hardware verification, the
 * supported path is the Rust CLI (`omg mouse …` / `omg config apply`).
 */

// ── Constants ──────────────────────────────────────────────────────────

export const MOUSE_VID = 0x3554;
export const MOUSE_PIDS: readonly number[] = [0xf54b, 0xf575, 0xf548, 0xf577, 0xf576, 0xf549];
export const MOUSE_USAGE_PAGE = 0xff02;
export const MOUSE_REPORT_ID = 8;
export const MOUSE_PACKET_BYTES = 16;
export const MOUSE_CONFIG_BYTES = 190;
export const MOUSE_MAX_STAGES = 8;
export const MOUSE_BUTTON_SLOTS = 6;

/** The only commands this codec can construct. */
export const MOUSE_CMD = {
  info: 0x01,
  online: 0x03,
  battery: 0x04,
  write: 0x07,
  read: 0x08,
  mouseFw: 0x12,
  dongleFw: 0x1d,
} as const;

/**
 * Commands that must never be emitted (pairing / factory reset / RF
 * channel / bootloader). Listed for tests and documentation only —
 * {@link mousePacket} rejects them (and every other non-whitelisted
 * byte) by construction.
 */
export const MOUSE_BLACKLISTED_COMMANDS: readonly number[] = [
  0x05, 0x06, 0x09, 0x31, 0xb0, 0xb1, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7,
];

/** Flash addresses in the 190-byte config map. */
export const MOUSE_ADDR = {
  reportRate: 0,
  stageCount: 2,
  currentStage: 4,
  lod: 10,
  dpi: 12,
  dpiColor: 44,
  buttons: 96,
  light: 160,
  lightState: 167,
  debounce: 169,
  motionSync: 171,
  sleep: 173,
  angleSnap: 175,
  ripple: 177,
  lightOffMoving: 179,
  sensorMode: 185,
} as const;

/** Only these `[start, size]` flash ranges are ever written. */
export const MOUSE_WRITABLE_RANGES: readonly (readonly [number, number])[] = [
  [MOUSE_ADDR.reportRate, 2],
  [MOUSE_ADDR.stageCount, 2],
  [MOUSE_ADDR.currentStage, 2],
  [MOUSE_ADDR.lod, 2],
  [MOUSE_ADDR.dpi, 4 * MOUSE_MAX_STAGES],
  [MOUSE_ADDR.dpiColor, 4 * MOUSE_MAX_STAGES],
  [MOUSE_ADDR.buttons, 4 * MOUSE_BUTTON_SLOTS],
  [MOUSE_ADDR.light, 9],
  [MOUSE_ADDR.debounce, 2],
  [MOUSE_ADDR.motionSync, 2],
  [MOUSE_ADDR.sleep, 2],
  [MOUSE_ADDR.angleSnap, 2],
  [MOUSE_ADDR.ripple, 2],
  [MOUSE_ADDR.lightOffMoving, 2],
  [MOUSE_ADDR.sensorMode, 2],
];

export const MOUSE_REPORT_RATES: readonly number[] = [125, 250, 500, 1000, 2000, 4000, 8000];
/** Sleep timeouts in units of 10 s. */
export const MOUSE_SLEEP_TIMES: readonly number[] = [1, 3, 6, 12, 18, 30, 60, 90];

export const MOUSE_BUTTON_DISABLED = 0;
export const MOUSE_BUTTON_MOUSE = 1;
export const MOUSE_BUTTON_DPI = 2;

/**
 * Live WebHID mouse sessions are NOT enabled in the web UI (codec is
 * mock-tested only, no hardware verification). Capability copy and
 * config-apply reasons key off this flag's meaning; flipping it is a
 * deliberate, reviewed change after hardware verification.
 */
export const MOUSE_WEBHID_SESSION_ENABLED = false;

// ── Types ──────────────────────────────────────────────────────────────

export interface MouseSensor {
  name: string;
  maxDpi: number;
  /** Highest DPI reachable without the ×2 range flag. */
  baseMax: number;
  /** `(raw value, human label)` lift-off distance options. */
  lod: readonly (readonly [number, string])[];
}

export const MOUSE_SENSOR_PAW3395: MouseSensor = {
  name: 'PAW3395',
  maxDpi: 26000,
  baseMax: 26000,
  lod: [
    [1, '1 mm'],
    [2, '2 mm'],
  ],
};
export const MOUSE_SENSOR_PAW3950: MouseSensor = {
  name: 'PAW3950',
  maxDpi: 32000,
  baseMax: 30000,
  lod: [
    [3, '0.7 mm'],
    [1, '1 mm'],
    [2, '2 mm'],
  ],
};

export interface MouseIdentity {
  cid: number;
  mid: number;
  /** `true` over the cable, `false` via the receiver. */
  wired: boolean;
  /** Highest polling rate the current link supports. */
  maxRate: number;
  sensor: MouseSensor;
  model: string | null;
}

export interface MouseBattery {
  level: number;
  charging: boolean;
  millivolts: number;
}

export interface MouseRgb {
  r: number;
  g: number;
  b: number;
}

export interface MouseLight {
  on: boolean;
  mode: number;
  color: MouseRgb;
  speed: number;
  brightness: number;
}

export interface MouseButton {
  kind: number;
  /**
   * `0x0100` left, `0x0200` right, `0x0400` middle, `0x0800` back,
   * `0x1000` forward for kind {@link MOUSE_BUTTON_MOUSE}; stage index
   * for {@link MOUSE_BUTTON_DPI}.
   */
  param: number;
}

export interface MouseConfig {
  reportRate: number;
  stageCount: number;
  currentStage: number;
  dpi: number[];
  dpiColors: MouseRgb[];
  lod: number;
  light: MouseLight;
  debounce: number;
  motionSync: boolean;
  sleep: number;
  angleSnap: boolean;
  ripple: boolean;
  lightOffMoving: boolean;
  sensorMode: number;
  buttons: MouseButton[];
}

/** One encoded flash write: bytes to store at `address`. */
export interface MouseWrite {
  address: number;
  bytes: Uint8Array;
}

export interface MouseWriteResult extends MouseWrite {
  /** Always `true` on success — read-back matched byte-for-byte. */
  verified: true;
}

// ── Validation helpers (fail-closed, no silent truncation) ────────────

function intIn(name: string, v: number, lo: number, hi: number): number {
  if (!Number.isInteger(v) || v < lo || v > hi) {
    throw new Error(`invalid mouse ${name} ${v} (${lo}..=${hi})`);
  }
  return v;
}

function byte(name: string, v: number): number {
  return intIn(name, v, 0, 0xff);
}

function bytesOf(name: string, data: readonly number[] | Uint8Array): Uint8Array {
  const out = new Uint8Array(data.length);
  for (let i = 0; i < data.length; i++) out[i] = byte(`${name}[${i}]`, data[i]!);
  return out;
}

function rgbBytes(c: MouseRgb): [number, number, number] {
  return [byte('color.r', c.r), byte('color.g', c.g), byte('color.b', c.b)];
}

// ── Packet codec ───────────────────────────────────────────────────────

/** Checksum byte making `(8 + sum of all 16 bytes) & 0xFF == 0x55`. */
export function mouseChecksumByte(first15: readonly number[] | Uint8Array): number {
  if (first15.length !== 15) {
    throw new Error(`mouse checksum needs the first 15 bytes, got ${first15.length}`);
  }
  let sum = 0;
  for (const b of first15) sum = (sum + byte('packet byte', b)) & 0xff;
  return (0x55 - MOUSE_REPORT_ID - sum) & 0xff;
}

/** Does a 16-byte report satisfy the wire checksum invariant? */
export function mouseChecksumOk(report: readonly number[] | Uint8Array): boolean {
  if (report.length !== MOUSE_PACKET_BYTES) return false;
  let sum = MOUSE_REPORT_ID;
  for (const b of report) {
    if (!Number.isInteger(b) || b < 0 || b > 0xff) return false;
    sum += b;
  }
  return (sum & 0xff) === 0x55;
}

/**
 * Build a 16-byte request packet. Command whitelist + exact shape per
 * command, mirroring the Rust `packet()`: info carries 8 challenge
 * bytes, online/battery/fw carry none, read carries none with
 * `len` = bytes wanted (1..=10), write carries exactly `len` bytes.
 * Blacklisted/unknown commands throw — they cannot be constructed.
 */
export function mousePacket(
  cmd: number,
  address: number,
  len: number,
  data: readonly number[] | Uint8Array = [],
): Uint8Array {
  byte('cmd', cmd);
  intIn('address', address, 0, 0xffff);
  intIn('len', len, 0, 0xff);
  const payload = bytesOf('data', data);
  const shapeOk =
    cmd === MOUSE_CMD.info
      ? len === 8 && payload.length === 8
      : cmd === MOUSE_CMD.online ||
          cmd === MOUSE_CMD.battery ||
          cmd === MOUSE_CMD.mouseFw ||
          cmd === MOUSE_CMD.dongleFw
        ? len === 0 && payload.length === 0
        : cmd === MOUSE_CMD.read
          ? len >= 1 && len <= 10 && payload.length === 0
          : cmd === MOUSE_CMD.write
            ? len >= 1 && len <= 10 && payload.length === len
            : false;
  if (!shapeOk) {
    throw new Error(
      `invalid mouse packet cmd 0x${cmd.toString(16).padStart(2, '0')} len ${len} data ${payload.length} bytes`,
    );
  }
  const p = new Uint8Array(MOUSE_PACKET_BYTES);
  p[0] = cmd;
  p[2] = (address >> 8) & 0xff;
  p[3] = address & 0xff;
  p[4] = len;
  p.set(payload, 5);
  p[15] = mouseChecksumByte(p.subarray(0, 15));
  return p;
}

/**
 * Does `reply` answer request `pkt`? Exact 16-byte report, command
 * echo, flash address/length echo for read/write, data echo for
 * successful writes, and the wire checksum invariant — a stale,
 * truncated or corrupt report is never parsed as an answer.
 */
export function mouseReplyMatches(
  pkt: readonly number[] | Uint8Array,
  reply: readonly number[] | Uint8Array,
): boolean {
  if (pkt.length !== MOUSE_PACKET_BYTES || reply.length !== MOUSE_PACKET_BYTES) return false;
  if (reply[0] !== pkt[0]) return false;
  if (!mouseChecksumOk(reply)) return false;
  if (pkt[0] === MOUSE_CMD.read || pkt[0] === MOUSE_CMD.write) {
    if (reply[2] !== pkt[2] || reply[3] !== pkt[3] || reply[4] !== pkt[4]) return false;
    const len = pkt[4]!;
    if (pkt[0] === MOUSE_CMD.write && reply[1] === 0) {
      if (len > 10) return false;
      for (let i = 0; i < len; i++) {
        if (reply[5 + i] !== pkt[5 + i]) return false;
      }
    }
  }
  return true;
}

// ── Record encoding ────────────────────────────────────────────────────

/** Scalar pair `[v, 0x55 - v]`. */
export function encodeMousePair(v: number): Uint8Array {
  const value = byte('value', v);
  return new Uint8Array([value, (0x55 - value) & 0xff]);
}

/** Record + check byte so the whole record sums to 0x55. */
export function encodeMouseRecord(bytes: readonly number[] | Uint8Array): Uint8Array {
  const body = bytesOf('record', bytes);
  let sum = 0;
  for (const b of body) sum = (sum + b) & 0xff;
  const out = new Uint8Array(body.length + 1);
  out.set(body);
  out[body.length] = (0x55 - sum) & 0xff;
  return out;
}

/** True iff `[address, address+len)` lies inside one writable range. */
export function isWritableMouseRange(address: number, len: number): boolean {
  if (!Number.isInteger(address) || !Number.isInteger(len) || address < 0 || len < 1) {
    return false;
  }
  const end = address + len;
  if (end > 0x10000) return false;
  return MOUSE_WRITABLE_RANGES.some(
    ([start, size]) => address >= start && end <= start + size,
  );
}

/** Throw unless the range is writable — checked before any packet. */
export function assertWritableMouseRange(address: number, len: number): void {
  if (len === 0 || !isWritableMouseRange(address, len)) {
    throw new Error(`refusing to write mouse flash ${address}+${len} (outside writable ranges)`);
  }
}

function writeAt(address: number, bytes: Uint8Array): MouseWrite {
  assertWritableMouseRange(address, bytes.length);
  return { address, bytes };
}

// ── DPI ────────────────────────────────────────────────────────────────

export function decodeMouseDpi(rec: readonly number[] | Uint8Array): number {
  if (rec.length < 3) throw new Error(`mouse DPI record needs 3+ bytes, got ${rec.length}`);
  const raw = rec[0]! | (((rec[2]! >> 2) & 3) << 8);
  let dpi = (raw + 1) * 50;
  if (rec[2]! & 1) dpi *= 2;
  if (rec[2]! & 2) dpi *= 2;
  return dpi;
}

/** Round a requested DPI to what the sensor can store. */
export function clampMouseDpi(dpi: number, sensor: MouseSensor = MOUSE_SENSOR_PAW3395): number {
  if (!Number.isFinite(dpi)) throw new Error(`invalid mouse DPI ${dpi}`);
  const step = dpi > sensor.baseMax ? 100 : 50;
  const rounded = Math.round(dpi / step) * step;
  return Math.min(sensor.maxDpi, Math.max(50, rounded));
}

/** Encode a DPI (clamped to the sensor first) into its 4-byte record. */
export function encodeMouseDpiRecord(
  dpi: number,
  sensor: MouseSensor = MOUSE_SENSOR_PAW3395,
): Uint8Array {
  const clamped = clampMouseDpi(dpi, sensor);
  const high = clamped > sensor.baseMax;
  const raw = Math.min(1023, Math.max(0, Math.floor(clamped / (high ? 100 : 50)) - 1));
  const lo = raw & 0xff;
  const hi = (raw >> 8) & 3;
  const flags = high ? 1 : 0;
  return encodeMouseRecord([lo, lo, (hi << 2) | (hi << 6) | flags | (flags << 4)]);
}

// ── Config parse (fail-closed: exact 190 bytes) ────────────────────────

/**
 * Parse the 190-byte flash config map. Anything other than exactly
 * {@link MOUSE_CONFIG_BYTES} bytes throws — a short/failed read must
 * never be padded into a plausible-looking config.
 */
export function parseMouseConfig(flash: readonly number[] | Uint8Array): MouseConfig {
  if (flash.length !== MOUSE_CONFIG_BYTES) {
    throw new Error(
      `mouse config flash must be exactly ${MOUSE_CONFIG_BYTES} bytes, got ${flash.length}`,
    );
  }
  const f = bytesOf('flash', flash);
  const rgb = (a: number): MouseRgb => ({ r: f[a]!, g: f[a + 1]!, b: f[a + 2]! });
  const light = MOUSE_ADDR.light;
  return {
    reportRate: f[0]! >= 16 ? Math.floor(f[0]! / 16) * 2000 : Math.floor(1000 / Math.max(1, f[0]!)),
    stageCount: Math.min(MOUSE_MAX_STAGES, Math.max(1, f[MOUSE_ADDR.stageCount]!)),
    currentStage: f[MOUSE_ADDR.currentStage]!,
    dpi: Array.from({ length: MOUSE_MAX_STAGES }, (_, i) =>
      decodeMouseDpi(f.subarray(MOUSE_ADDR.dpi + 4 * i, MOUSE_ADDR.dpi + 4 * i + 4)),
    ),
    dpiColors: Array.from({ length: MOUSE_MAX_STAGES }, (_, i) =>
      rgb(MOUSE_ADDR.dpiColor + 4 * i),
    ),
    lod: f[MOUSE_ADDR.lod]!,
    light: {
      on: f[MOUSE_ADDR.lightState] === 1,
      mode: f[light]!,
      color: rgb(light + 1),
      speed: Math.min(9, f[light + 4]!),
      brightness: Math.min(9, f[light + 5]!),
    },
    debounce: f[MOUSE_ADDR.debounce]!,
    motionSync: f[MOUSE_ADDR.motionSync] === 1,
    sleep: f[MOUSE_ADDR.sleep]!,
    angleSnap: f[MOUSE_ADDR.angleSnap] === 1,
    ripple: f[MOUSE_ADDR.ripple] === 1,
    lightOffMoving: f[MOUSE_ADDR.lightOffMoving] === 1,
    sensorMode: f[MOUSE_ADDR.sensorMode]!,
    buttons: Array.from({ length: MOUSE_BUTTON_SLOTS }, (_, i) => {
      const a = MOUSE_ADDR.buttons + 4 * i;
      return { kind: f[a]!, param: (f[a + 1]! << 8) | f[a + 2]! };
    }),
  };
}

// ── Setter encoders (pure; each returns a writable-range-checked write) ─

export function encodeMouseReportRate(hz: number): MouseWrite {
  if (!MOUSE_REPORT_RATES.includes(hz)) {
    throw new Error(`invalid mouse report rate ${hz} Hz (valid: ${MOUSE_REPORT_RATES.join('/')})`);
  }
  const v = hz <= 1000 ? 1000 / hz : (hz / 2000) * 16;
  return writeAt(MOUSE_ADDR.reportRate, encodeMousePair(v));
}

export function encodeMouseStageCount(n: number): MouseWrite {
  intIn('stage count', n, 1, MOUSE_MAX_STAGES);
  return writeAt(MOUSE_ADDR.stageCount, encodeMousePair(n));
}

export function encodeMouseCurrentStage(i: number): MouseWrite {
  intIn('stage', i, 0, MOUSE_MAX_STAGES - 1);
  return writeAt(MOUSE_ADDR.currentStage, encodeMousePair(i));
}

export function encodeMouseLod(v: number): MouseWrite {
  return writeAt(MOUSE_ADDR.lod, encodeMousePair(byte('lod', v)));
}

export function encodeMouseDpiStage(
  stage: number,
  dpi: number,
  sensor: MouseSensor = MOUSE_SENSOR_PAW3395,
): MouseWrite {
  intIn('DPI stage', stage, 0, MOUSE_MAX_STAGES - 1);
  return writeAt(MOUSE_ADDR.dpi + 4 * stage, encodeMouseDpiRecord(dpi, sensor));
}

export function encodeMouseDpiColor(stage: number, c: MouseRgb): MouseWrite {
  intIn('DPI stage', stage, 0, MOUSE_MAX_STAGES - 1);
  return writeAt(MOUSE_ADDR.dpiColor + 4 * stage, encodeMouseRecord(rgbBytes(c)));
}

/**
 * Full 9-byte lighting record — including when turning off, so a
 * later "light on" restores the requested mode/colour/speed/
 * brightness instead of stale values (mirrors Rust `set_light`).
 * Speed/brightness wire range is 0..=9; mode 0..=6.
 */
export function encodeMouseLight(l: MouseLight): MouseWrite {
  intIn('light mode', l.mode, 0, 6);
  intIn('light speed', l.speed, 0, 9);
  intIn('light brightness', l.brightness, 0, 9);
  const [r, g, b] = rgbBytes(l.color);
  const record = encodeMouseRecord([l.mode, r, g, b, l.speed, l.brightness]);
  const state = encodeMousePair(l.on && l.mode !== 0 ? 1 : 0);
  const bytes = new Uint8Array(record.length + state.length);
  bytes.set(record);
  bytes.set(state, record.length);
  return writeAt(MOUSE_ADDR.light, bytes);
}

export function encodeMouseDebounce(ms: number): MouseWrite {
  intIn('debounce', ms, 0, 15);
  return writeAt(MOUSE_ADDR.debounce, encodeMousePair(ms));
}

export type MouseFlagName = 'motionSync' | 'angleSnap' | 'ripple' | 'lightOffMoving';

const FLAG_ADDR: Record<MouseFlagName, number> = {
  motionSync: MOUSE_ADDR.motionSync,
  angleSnap: MOUSE_ADDR.angleSnap,
  ripple: MOUSE_ADDR.ripple,
  lightOffMoving: MOUSE_ADDR.lightOffMoving,
};

/** Pair flag write — only the four known flag addresses exist here. */
export function encodeMouseFlag(flag: MouseFlagName, on: boolean): MouseWrite {
  const address = FLAG_ADDR[flag];
  if (address === undefined) throw new Error(`not a mouse flag: ${String(flag)}`);
  return writeAt(address, encodeMousePair(on ? 1 : 0));
}

export function encodeMouseSleep(v: number): MouseWrite {
  if (!MOUSE_SLEEP_TIMES.includes(v)) {
    throw new Error(`invalid mouse sleep timeout ${v} (valid: ${MOUSE_SLEEP_TIMES.join('/')})`);
  }
  return writeAt(MOUSE_ADDR.sleep, encodeMousePair(v));
}

/** Sensor mode: 0 = LP, 1 = HP. */
export function encodeMouseSensorMode(v: number): MouseWrite {
  intIn('sensor mode', v, 0, 1);
  return writeAt(MOUSE_ADDR.sensorMode, encodeMousePair(v));
}

export function encodeMouseButton(slot: number, b: MouseButton): MouseWrite {
  intIn('button slot', slot, 0, MOUSE_BUTTON_SLOTS - 1);
  const kind = byte('button kind', b.kind);
  const param = intIn('button param', b.param, 0, 0xffff);
  return writeAt(
    MOUSE_ADDR.buttons + 4 * slot,
    encodeMouseRecord([kind, (param >> 8) & 0xff, param & 0xff]),
  );
}

// ── Reply parsers ──────────────────────────────────────────────────────

/** GravaStar model ids (customer id 18), as named by the official driver. */
export function mouseModelName(mid: number): string | null {
  switch (mid) {
    case 1:
      return 'Mercury M1';
    case 2:
      return 'Mercury M2';
    case 3:
      return 'Mercury X Pro';
    case 4:
      return 'Mercury X';
    case 5:
      return 'Mercury X Air';
    default:
      return null;
  }
}

function replyData(name: string, reply: readonly number[] | Uint8Array): Uint8Array {
  if (reply.length !== MOUSE_PACKET_BYTES) {
    throw new Error(`mouse ${name} reply must be ${MOUSE_PACKET_BYTES} bytes, got ${reply.length}`);
  }
  return bytesOf(name, reply);
}

/** Parse an info (0x01) reply; throws when the mouse reports offline. */
export function parseMouseIdentity(reply: readonly number[] | Uint8Array): MouseIdentity {
  const d = replyData('info', reply);
  if (d[9] === 0 || d[10] === 0) throw new Error('mouse offline');
  let wired = false;
  let maxRate = 1000;
  switch (d[11]) {
    case 1:
      wired = false;
      maxRate = 4000;
      break;
    case 4:
      wired = false;
      maxRate = 2000;
      break;
    case 5:
      wired = false;
      maxRate = 8000;
      break;
    case 2:
      wired = true;
      maxRate = 1000;
      break;
    case 3:
      wired = true;
      maxRate = 8000;
      break;
    default:
      wired = false;
      maxRate = 1000;
  }
  const sensor = d[10]! >= 3 && d[10]! <= 5 ? MOUSE_SENSOR_PAW3950 : MOUSE_SENSOR_PAW3395;
  return {
    cid: d[9]!,
    mid: d[10]!,
    wired,
    maxRate,
    sensor,
    model: d[9] === 18 ? mouseModelName(d[10]!) : null,
  };
}

const VOLTAGE_TABLE: readonly number[] = [
  3050, 3420, 3480, 3540, 3600, 3660, 3720, 3760, 3800, 3840, 3880, 3920, 3940, 3960, 3980,
  4000, 4020, 4040, 4060, 4080, 4110,
];

/** Battery percentage from cell voltage, as the official driver computes it. */
export function mouseVoltageToPercent(mv: number, charging: boolean): number {
  if (mv >= VOLTAGE_TABLE[20]!) return charging ? 99 : 100;
  if (mv <= VOLTAGE_TABLE[0]!) return 0;
  let i = VOLTAGE_TABLE.findIndex((v) => v > mv);
  if (i < 0) i = 20;
  const lo = VOLTAGE_TABLE[i - 1]!;
  const hi = VOLTAGE_TABLE[i]!;
  return Math.round((mv - lo) / ((hi - lo) / 5) + (i - 1) * 5);
}

export function parseMouseBattery(reply: readonly number[] | Uint8Array): MouseBattery {
  const d = replyData('battery', reply);
  const charging = d[6] === 1;
  const millivolts = (d[7]! << 8) | d[8]!;
  const level =
    d[9] === 1 ? d[10]! : millivolts > 0 ? mouseVoltageToPercent(millivolts, charging) : d[5]!;
  return { level: Math.min(100, level), charging, millivolts };
}

export function parseMouseOnline(reply: readonly number[] | Uint8Array): boolean {
  return replyData('online', reply)[5] === 1;
}

export function parseMouseFirmware(reply: readonly number[] | Uint8Array): string {
  const d = replyData('firmware', reply);
  return `v${d[5]}.${d[6]!.toString(16).padStart(2, '0')}`;
}

export function matchesMouseDevice(vid: number, pid: number, usagePage: number): boolean {
  return vid === MOUSE_VID && MOUSE_PIDS.includes(pid) && usagePage === MOUSE_USAGE_PAGE;
}

// ── Session over injected transport (mock-tested; NOT wired to WebHID) ─

/** Send one 16-byte packet as output report {@link MOUSE_REPORT_ID}. */
export type MouseSend = (reportId: number, packet: Uint8Array) => Promise<void>;
/**
 * Return the next input report (16 bytes, report id stripped), or
 * `null` on timeout. Non-matching reports are discarded by the
 * session and the wait continues within the same attempt.
 */
export type MouseReceive = () => Promise<Uint8Array | readonly number[] | null>;

export interface CompxMouseSessionOptions {
  /**
   * Required explicit opt-in: the web mouse session is experimental
   * and hardware-unverified. Without it the constructor throws, so
   * live wiring cannot happen by accident.
   */
  experimental: true;
  /** Send attempts per request before giving up (default 5, as Rust). */
  attempts?: number;
  /** Non-matching reports discarded per attempt (default 16). */
  maxDiscardedPerAttempt?: number;
}

/**
 * Compx mouse session over injected send/receive functions.
 *
 * Every request authenticates its reply ({@link mouseReplyMatches})
 * and checks the status byte (0 ok, 1 rejected, anything else is an
 * error). Writes refuse non-writable ranges, require the mouse to be
 * online, and read back + byte-compare before resolving.
 */
export class CompxMouseSession {
  identity: MouseIdentity | null = null;
  private readonly send: MouseSend;
  private readonly receive: MouseReceive;
  private readonly attempts: number;
  private readonly maxDiscarded: number;

  constructor(send: MouseSend, receive: MouseReceive, opts: CompxMouseSessionOptions) {
    if (!opts || opts.experimental !== true) {
      throw new Error(
        'Compx mouse web session is experimental and not enabled — pass { experimental: true } ' +
          'only from mock tests or a reviewed hardware-verification build; use `omg mouse` meanwhile',
      );
    }
    this.send = send;
    this.receive = receive;
    this.attempts = intIn('attempts', opts.attempts ?? 5, 1, 20);
    this.maxDiscarded = intIn('maxDiscardedPerAttempt', opts.maxDiscardedPerAttempt ?? 16, 0, 256);
  }

  private async request(pkt: Uint8Array): Promise<Uint8Array> {
    for (let attempt = 0; attempt < this.attempts; attempt++) {
      await this.send(MOUSE_REPORT_ID, pkt);
      for (let discarded = 0; discarded <= this.maxDiscarded; discarded++) {
        const reply = await this.receive();
        if (reply === null) break; // timeout → resend
        if (!mouseReplyMatches(pkt, reply)) continue; // stale/corrupt → keep waiting
        const r = bytesOf('reply', reply);
        if (r[1] === 1) {
          throw new Error(`command 0x${pkt[0]!.toString(16).padStart(2, '0')} rejected by the mouse`);
        }
        if (r[1] !== 0) {
          throw new Error(
            `command 0x${pkt[0]!.toString(16).padStart(2, '0')}: unknown mouse status byte ${r[1]}`,
          );
        }
        return r;
      }
    }
    throw new Error(`mouse command 0x${pkt[0]!.toString(16).padStart(2, '0')}: no answer`);
  }

  /** Identify the mouse. `challenge` is 4 bytes (random by default). */
  async identify(challenge?: readonly number[] | Uint8Array): Promise<MouseIdentity> {
    let seed: number[];
    if (challenge !== undefined) {
      if (challenge.length !== 4) {
        throw new Error(`mouse info challenge must be 4 bytes, got ${challenge.length}`);
      }
      seed = [...bytesOf('challenge', challenge)];
    } else if (typeof globalThis.crypto?.getRandomValues === 'function') {
      seed = [...globalThis.crypto.getRandomValues(new Uint8Array(4))];
    } else {
      const now = Date.now();
      seed = [now & 0xff, (now >> 8) & 0xff, (now >> 16) & 0xff, (now >> 24) & 0xff];
    }
    const reply = await this.request(mousePacket(MOUSE_CMD.info, 0, 8, [...seed, 0, 0, 0, 0]));
    this.identity = parseMouseIdentity(reply);
    return this.identity;
  }

  async online(): Promise<boolean> {
    return parseMouseOnline(await this.request(mousePacket(MOUSE_CMD.online, 0, 0)));
  }

  async battery(): Promise<MouseBattery> {
    return parseMouseBattery(await this.request(mousePacket(MOUSE_CMD.battery, 0, 0)));
  }

  /** `(mouse firmware, receiver firmware)`; receiver is `null` wired/old. */
  async firmware(): Promise<{ mouse: string; dongle: string | null }> {
    const mouse = parseMouseFirmware(await this.request(mousePacket(MOUSE_CMD.mouseFw, 0, 0)));
    if (this.identity?.wired) return { mouse, dongle: null };
    try {
      const dongle = parseMouseFirmware(await this.request(mousePacket(MOUSE_CMD.dongleFw, 0, 0)));
      return { mouse, dongle };
    } catch {
      return { mouse, dongle: null }; // older receivers don't answer
    }
  }

  async readFlash(address: number, len: number): Promise<Uint8Array> {
    intIn('address', address, 0, 0xffff);
    intIn('len', len, 0, 0x10000);
    if (address + len > 0x10000) {
      throw new Error(`mouse flash read ${address}+${len} overflows address space`);
    }
    const out = new Uint8Array(len);
    for (let off = 0; off < len; off += 10) {
      const n = Math.min(10, len - off);
      const reply = await this.request(mousePacket(MOUSE_CMD.read, address + off, n));
      out.set(reply.subarray(5, 5 + n), off);
    }
    return out;
  }

  async readConfig(): Promise<MouseConfig> {
    return parseMouseConfig(await this.readFlash(0, MOUSE_CONFIG_BYTES));
  }

  /** The DPI button on the mouse changes this behind our back. */
  async currentStage(): Promise<number> {
    return (await this.readFlash(MOUSE_ADDR.currentStage, 1))[0]!;
  }

  private sensor(): MouseSensor {
    return this.identity?.sensor ?? MOUSE_SENSOR_PAW3395;
  }

  /**
   * Write an encoded record: writable-range guard, online check,
   * chunked write, then read-back byte-compare. Resolves only when
   * the bytes on the device match exactly.
   */
  async writeEncoded(write: MouseWrite): Promise<MouseWriteResult> {
    const bytes = bytesOf('write bytes', write.bytes);
    assertWritableMouseRange(write.address, bytes.length);
    if (!(await this.online())) {
      throw new Error(
        'mouse offline — if it is on the wireless receiver, move it to wake the link',
      );
    }
    for (let off = 0; off < bytes.length; off += 10) {
      const chunk = bytes.subarray(off, Math.min(bytes.length, off + 10));
      await this.request(mousePacket(MOUSE_CMD.write, write.address + off, chunk.length, chunk));
    }
    const back = await this.readFlash(write.address, bytes.length);
    for (let i = 0; i < bytes.length; i++) {
      if (back[i] !== bytes[i]) {
        throw new Error(
          `mouse write read-back mismatch at flash ${write.address + i}: ` +
            `wrote 0x${bytes[i]!.toString(16).padStart(2, '0')}, read 0x${back[i]!.toString(16).padStart(2, '0')}`,
        );
      }
    }
    return { address: write.address, bytes, verified: true };
  }

  // ── Setters (encode → guarded write → read-back verify) ────────────

  setReportRate(hz: number): Promise<MouseWriteResult> {
    return this.writeEncoded(encodeMouseReportRate(hz));
  }
  setDpi(stage: number, dpi: number): Promise<MouseWriteResult> {
    return this.writeEncoded(encodeMouseDpiStage(stage, dpi, this.sensor()));
  }
  setDpiColor(stage: number, c: MouseRgb): Promise<MouseWriteResult> {
    return this.writeEncoded(encodeMouseDpiColor(stage, c));
  }
  setStageCount(n: number): Promise<MouseWriteResult> {
    return this.writeEncoded(encodeMouseStageCount(n));
  }
  setCurrentStage(i: number): Promise<MouseWriteResult> {
    return this.writeEncoded(encodeMouseCurrentStage(i));
  }
  setLod(v: number): Promise<MouseWriteResult> {
    return this.writeEncoded(encodeMouseLod(v));
  }
  setLight(l: MouseLight): Promise<MouseWriteResult> {
    return this.writeEncoded(encodeMouseLight(l));
  }
  setDebounce(ms: number): Promise<MouseWriteResult> {
    return this.writeEncoded(encodeMouseDebounce(ms));
  }
  setFlag(flag: MouseFlagName, on: boolean): Promise<MouseWriteResult> {
    return this.writeEncoded(encodeMouseFlag(flag, on));
  }
  setSleep(v: number): Promise<MouseWriteResult> {
    return this.writeEncoded(encodeMouseSleep(v));
  }
  setSensorMode(v: number): Promise<MouseWriteResult> {
    return this.writeEncoded(encodeMouseSensorMode(v));
  }
  setButton(slot: number, b: MouseButton): Promise<MouseWriteResult> {
    return this.writeEncoded(encodeMouseButton(slot, b));
  }
}
