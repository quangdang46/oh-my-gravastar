/**
 * Unit tests for `src/proto/mouse.ts` (issue #20) — Compx mouse codec
 * ported from `crates/proto-mouse`, exercised against a mock flash
 * transport. No device, no DOM, no network.
 *
 *   npm test        (node scripts/test-mouse.ts)
 */

declare const process: { exit(code?: number): never };

import {
  CompxMouseSession,
  MOUSE_BLACKLISTED_COMMANDS,
  MOUSE_BUTTON_DPI,
  MOUSE_BUTTON_MOUSE,
  MOUSE_CMD,
  MOUSE_CONFIG_BYTES,
  MOUSE_SENSOR_PAW3950,
  MOUSE_WEBHID_SESSION_ENABLED,
  assertWritableMouseRange,
  clampMouseDpi,
  decodeMouseDpi,
  encodeMouseButton,
  encodeMouseDpiRecord,
  encodeMouseFlag,
  encodeMouseLight,
  encodeMousePair,
  encodeMouseRecord,
  encodeMouseReportRate,
  encodeMouseSleep,
  isWritableMouseRange,
  matchesMouseDevice,
  mouseChecksumOk,
  mousePacket,
  mouseReplyMatches,
  mouseVoltageToPercent,
  parseMouseConfig,
  type MouseSend,
  type MouseReceive,
} from '../src/proto/mouse.ts';
import { CAPABILITY_KEYS, getCapabilities } from '../src/core/capabilities.ts';
import { describeFeature, isFeatureId } from '../src/core/feature-registry.ts';

let failures = 0;
function check(name: string, cond: unknown, extra = ''): void {
  if (cond) {
    console.log(`  ok  ${name}`);
  } else {
    failures++;
    console.error(`FAIL  ${name} ${extra}`);
  }
}
function section(title: string): void {
  console.log(`\n== ${title}`);
}
function throws(name: string, fn: () => unknown): void {
  try {
    fn();
    check(name, false, 'did not throw');
  } catch {
    check(name, true);
  }
}
async function rejects(name: string, fn: () => Promise<unknown>, match?: RegExp): Promise<void> {
  try {
    await fn();
    check(name, false, 'did not reject');
  } catch (e) {
    const msg = e instanceof Error ? e.message : String(e);
    check(name, match === undefined || match.test(msg), msg);
  }
}
const eq = (a: readonly number[] | Uint8Array, b: readonly number[]): boolean =>
  a.length === b.length && b.every((v, i) => a[i] === v);

// ── Packet codec ───────────────────────────────────────────────────────

section('packet codec');
{
  // Captured bytes from the Rust tests.
  check('battery packet checksum 0x49', mousePacket(MOUSE_CMD.battery, 0, 0)[15] === 0x49);
  const p = mousePacket(MOUSE_CMD.write, 0, 2, encodeMousePair(1));
  check('1000 Hz write header', eq(p.subarray(0, 7), [0x07, 0, 0, 0, 2, 0x01, 0x54]));
  check('1000 Hz write checksum 0xef', p[15] === 0xef);
  for (const [cmd, len, data] of [
    [MOUSE_CMD.info, 8, [1, 2, 3, 4, 5, 6, 7, 8]],
    [MOUSE_CMD.online, 0, []],
    [MOUSE_CMD.battery, 0, []],
    [MOUSE_CMD.write, 3, [1, 2, 3]],
    [MOUSE_CMD.read, 3, []],
    [MOUSE_CMD.mouseFw, 0, []],
    [MOUSE_CMD.dongleFw, 0, []],
  ] as const) {
    check(`checksum invariant cmd 0x${cmd.toString(16)}`, mouseChecksumOk(mousePacket(cmd, 0x1234, len, data)));
  }
  // Fail-closed shapes — no silent truncation.
  throws('write len 11 rejected', () => mousePacket(MOUSE_CMD.write, 0, 11, new Array(11).fill(0)));
  throws('write len!=data rejected', () => mousePacket(MOUSE_CMD.write, 0, 3, [1, 2]));
  throws('read with data rejected', () => mousePacket(MOUSE_CMD.read, 0, 3, [1, 2, 3]));
  throws('info short challenge rejected', () => mousePacket(MOUSE_CMD.info, 0, 4, [1, 2, 3, 4]));
  throws('online with len rejected', () => mousePacket(MOUSE_CMD.online, 0, 1, [1]));
  throws('address overflow rejected', () => mousePacket(MOUSE_CMD.read, 0x10000, 1));
  throws('non-byte data rejected', () => mousePacket(MOUSE_CMD.write, 0, 1, [256]));
}

section('blacklist — never constructible');
{
  const whitelist = new Set<number>(Object.values(MOUSE_CMD));
  let allRejected = true;
  for (let cmd = 0; cmd <= 0xff; cmd++) {
    if (whitelist.has(cmd)) continue;
    for (const [len, data] of [[0, []], [2, [1, 2]], [8, [1, 2, 3, 4, 5, 6, 7, 8]]] as const) {
      try {
        mousePacket(cmd, 0, len, data);
        allRejected = false;
      } catch {
        /* expected */
      }
    }
  }
  check('every non-whitelisted command byte throws', allRejected);
  for (const cmd of MOUSE_BLACKLISTED_COMMANDS) {
    throws(`blacklisted 0x${cmd.toString(16)} throws`, () => mousePacket(cmd, 0, 0));
  }
}

// ── Reply authentication ───────────────────────────────────────────────

function replyFor(pkt: Uint8Array, status = 0, fill?: (r: Uint8Array) => void): Uint8Array {
  const r = new Uint8Array(16);
  r[0] = pkt[0]!;
  r[1] = status;
  r[2] = pkt[2]!;
  r[3] = pkt[3]!;
  r[4] = pkt[4]!;
  r.set(pkt.subarray(5, 15), 5);
  fill?.(r);
  let sum = 0;
  for (let i = 0; i < 15; i++) sum = (sum + r[i]!) & 0xff;
  r[15] = (0x55 - 8 - sum) & 0xff;
  return r;
}

section('reply authentication');
{
  const pkt = mousePacket(MOUSE_CMD.read, 160, 9);
  const good = replyFor(pkt);
  check('good reply matches', mouseReplyMatches(pkt, good));
  check('truncated reply rejected', !mouseReplyMatches(pkt, good.subarray(0, 15)));
  check('padded reply rejected', !mouseReplyMatches(pkt, [...good, 0]));
  const corrupt = Uint8Array.from(good);
  corrupt[5] = corrupt[5]! ^ 0xff;
  check('corrupt checksum rejected', !mouseReplyMatches(pkt, corrupt));
  const other = mousePacket(MOUSE_CMD.read, 161, 9);
  check('wrong address echo rejected', !mouseReplyMatches(pkt, replyFor(other)));
  const batt = mousePacket(MOUSE_CMD.battery, 0, 0);
  check('wrong command echo rejected', !mouseReplyMatches(pkt, replyFor(batt)));
  const wpkt = mousePacket(MOUSE_CMD.write, 160, 3, [1, 2, 3]);
  check('write echo matches', mouseReplyMatches(wpkt, replyFor(wpkt)));
  const badEcho = replyFor(wpkt, 0, (r) => {
    r[5] = 9;
  });
  check('write data echo mismatch rejected', !mouseReplyMatches(wpkt, badEcho));
  const rejected = replyFor(wpkt, 1, (r) => {
    r[5] = 9;
  });
  check('rejected write need not echo data', mouseReplyMatches(wpkt, rejected));
}

// ── Writable ranges + encoders ─────────────────────────────────────────

section('writable ranges');
{
  check('report rate range writable', isWritableMouseRange(0, 2));
  check('dpi range writable', isWritableMouseRange(12, 32));
  check('light record writable', isWritableMouseRange(160, 9));
  check('gap 6..8 refused', !isWritableMouseRange(6, 2));
  check('gap byte 9 refused', !isWritableMouseRange(9, 1));
  check('bootloader 0xb0 refused', !isWritableMouseRange(0xb0, 2));
  check('past dpi range refused', !isWritableMouseRange(12, 33));
  check('past config refused', !isWritableMouseRange(190, 2));
  check('overflow refused', !isWritableMouseRange(0xfffe, 10));
  check('empty refused', !isWritableMouseRange(0, 0));
  throws('assertWritable throws outside ranges', () => assertWritableMouseRange(0x80, 2));
}

section('setter encoders');
{
  check('pair sums to 0x55', eq(encodeMousePair(1), [1, 0x54]));
  const rec = encodeMouseRecord([3, 1, 2, 3, 4, 5]);
  check('record sums to 0x55', rec.reduce((a, b) => (a + b) & 0xff, 0) === 0x55);
  const rate = encodeMouseReportRate(1000);
  check('1000 Hz at addr 0 pair(1)', rate.address === 0 && eq(rate.bytes, [1, 0x54]));
  check('8000 Hz pair(64)', eq(encodeMouseReportRate(8000).bytes, [64, 0x55 - 64]));
  throws('bad report rate rejected', () => encodeMouseReportRate(333));
  throws('bad sleep rejected', () => encodeMouseSleep(2));
  check('sleep 30 ok', encodeMouseSleep(30).address === 173);
  const light = encodeMouseLight({
    on: false,
    mode: 3,
    color: { r: 1, g: 2, b: 3 },
    speed: 4,
    brightness: 5,
  });
  check('light off still writes full 9B record', light.address === 160 && light.bytes.length === 9);
  check('light record fields preserved', eq(light.bytes.subarray(0, 6), [3, 1, 2, 3, 4, 5]));
  check('light off state pair(0)', eq(light.bytes.subarray(7, 9), [0, 0x55]));
  const lightOn = encodeMouseLight({
    on: true,
    mode: 0,
    color: { r: 0, g: 0, b: 0 },
    speed: 0,
    brightness: 0,
  });
  check('light mode 0 forces state off', eq(lightOn.bytes.subarray(7, 9), [0, 0x55]));
  throws('light brightness 200 rejected', () =>
    encodeMouseLight({ on: true, mode: 1, color: { r: 0, g: 0, b: 0 }, speed: 1, brightness: 200 }),
  );
  throws('flag name validated', () =>
    encodeMouseFlag('nope' as never, true),
  );
  check('motionSync flag addr', encodeMouseFlag('motionSync', true).address === 171);
  const btn = encodeMouseButton(0, { kind: MOUSE_BUTTON_MOUSE, param: 0x0100 });
  check('button record', btn.address === 96 && eq(btn.bytes.subarray(0, 3), [1, 0x01, 0x00]));
  throws('button slot rejected', () => encodeMouseButton(6, { kind: 1, param: 0 }));
  throws('button param rejected', () => encodeMouseButton(0, { kind: 1, param: 0x10000 }));
}

section('dpi encode/decode');
{
  check('captured 1600 record decodes', decodeMouseDpi([0x1f, 0x1f, 0x00, 0x17]) === 1600);
  check('1600 encodes to captured record', eq(encodeMouseDpiRecord(1600), [0x1f, 0x1f, 0x00, 0x17]));
  check('PAW3950 30000 roundtrip', decodeMouseDpi(encodeMouseDpiRecord(30000, MOUSE_SENSOR_PAW3950)) === 30000);
  check('PAW3950 31000 roundtrip', decodeMouseDpi(encodeMouseDpiRecord(31000, MOUSE_SENSOR_PAW3950)) === 31000);
  check('clamp to PAW3395 max', clampMouseDpi(50000) === 26000);
  check('clamp rounds to step', clampMouseDpi(1234) === 1250);
  let roundtrip = true;
  for (let dpi = 50; dpi <= 26000; dpi += 50) {
    if (decodeMouseDpi(encodeMouseDpiRecord(dpi)) !== dpi) roundtrip = false;
  }
  check('all PAW3395 steps roundtrip', roundtrip);
}

// ── Config parse ───────────────────────────────────────────────────────

function sampleFlash(): Uint8Array {
  const f = new Uint8Array(MOUSE_CONFIG_BYTES);
  f[0] = 1; // 1000 Hz
  f[2] = 4; // stage count
  f[4] = 1; // current stage
  f[10] = 1; // lod
  f.set(encodeMouseDpiRecord(1600), 12);
  f.set([255, 0, 128, 0], 44); // dpi colour stage 0 (+check byte slot)
  f.set(encodeMouseButton(0, { kind: MOUSE_BUTTON_MOUSE, param: 0x0100 }).bytes, 96);
  f.set(encodeMouseButton(5, { kind: MOUSE_BUTTON_DPI, param: 2 }).bytes, 96 + 20);
  f.set(
    encodeMouseLight({ on: true, mode: 2, color: { r: 10, g: 20, b: 30 }, speed: 5, brightness: 9 })
      .bytes,
    160,
  );
  f[169] = 3; // debounce
  f[171] = 1; // motion sync
  f[173] = 30; // sleep
  f[175] = 1; // angle snap
  f[185] = 1; // sensor mode HP
  return f;
}

section('config parse (fail-closed)');
{
  const cfg = parseMouseConfig(sampleFlash());
  check('report rate', cfg.reportRate === 1000);
  check('stage count/current', cfg.stageCount === 4 && cfg.currentStage === 1);
  check('dpi stage 0', cfg.dpi[0] === 1600);
  check('dpi colour', cfg.dpiColors[0]!.r === 255 && cfg.dpiColors[0]!.b === 128);
  check('light', cfg.light.on && cfg.light.mode === 2 && cfg.light.brightness === 9);
  check('flags', cfg.motionSync && cfg.angleSnap && !cfg.ripple && !cfg.lightOffMoving);
  check('buttons', cfg.buttons[0]!.param === 0x0100 && cfg.buttons[5]!.kind === MOUSE_BUTTON_DPI);
  check('sleep/debounce/sensor', cfg.sleep === 30 && cfg.debounce === 3 && cfg.sensorMode === 1);
  throws('189-byte flash rejected', () => parseMouseConfig(new Uint8Array(189)));
  throws('191-byte flash rejected', () => parseMouseConfig(new Uint8Array(191)));
  throws('empty flash rejected', () => parseMouseConfig([]));
  const zero = parseMouseConfig(new Uint8Array(MOUSE_CONFIG_BYTES));
  check('zero flash: stage count clamped to 1', zero.stageCount === 1);
  check('zero flash: report rate 1000', zero.reportRate === 1000);
  check('battery curve 3900mV', mouseVoltageToPercent(3900, false) === 53);
  check('battery curve charging cap', mouseVoltageToPercent(4200, true) === 99);
  check('matchesMouseDevice', matchesMouseDevice(0x3554, 0xf54b, 0xff02));
  check('matchesMouseDevice rejects keyboard usage', !matchesMouseDevice(0x3554, 0xf54b, 0xff00));
}

// ── Mock transport session ─────────────────────────────────────────────

class MockMouse {
  flash = sampleFlash();
  sent: Uint8Array[] = [];
  onlineFlag = true;
  /** Queue of extra reports injected before the real reply. */
  inject: Uint8Array[] = [];
  statusOverride: number | null = null;
  corruptReadBack = false;
  private queue: Uint8Array[] = [];

  send: MouseSend = async (reportId, pkt) => {
    if (reportId !== 8) throw new Error(`bad report id ${reportId}`);
    this.sent.push(Uint8Array.from(pkt));
    this.queue.push(...this.inject.splice(0));
    const cmd = pkt[0]!;
    const addr = (pkt[2]! << 8) | pkt[3]!;
    const len = pkt[4]!;
    const status = this.statusOverride ?? 0;
    const reply = replyFor(pkt, status, (r) => {
      if (cmd === MOUSE_CMD.info) {
        r[9] = 18; // cid
        r[10] = 3; // mid → Mercury X Pro / PAW3950
        r[11] = 5; // wireless 8000
      } else if (cmd === MOUSE_CMD.online) {
        r[5] = this.onlineFlag ? 1 : 0;
      } else if (cmd === MOUSE_CMD.battery) {
        r[6] = 0;
        r[7] = 0x0f;
        r[8] = 0x3c; // 3900 mV
        r[9] = 0;
      } else if (cmd === MOUSE_CMD.mouseFw) {
        r[5] = 2;
        r[6] = 0x1a;
      } else if (cmd === MOUSE_CMD.dongleFw) {
        r[5] = 1;
        r[6] = 0x03;
      } else if (cmd === MOUSE_CMD.read) {
        for (let i = 0; i < len; i++) {
          r[5 + i] = this.flash[addr + i] ?? 0;
          if (this.corruptReadBack && i === 0) r[5 + i] = r[5 + i]! ^ 0xff;
        }
      } else if (cmd === MOUSE_CMD.write && status === 0) {
        for (let i = 0; i < len; i++) this.flash[addr + i] = pkt[5 + i]!;
      }
    });
    this.queue.push(reply);
  };

  receive: MouseReceive = async () => this.queue.shift() ?? null;

  session(): CompxMouseSession {
    return new CompxMouseSession(this.send, this.receive, { experimental: true });
  }
}

section('session gating');
{
  check('live WebHID session flag off', MOUSE_WEBHID_SESSION_ENABLED === false);
  const mock = new MockMouse();
  throws('constructor without experimental opt-in throws', () =>
    new CompxMouseSession(mock.send, mock.receive, {} as never),
  );
}

section('session over mock transport');
{
  const mock = new MockMouse();
  const s = mock.session();
  const id = await s.identify([1, 2, 3, 4]);
  check('identify model', id.model === 'Mercury X Pro' && id.cid === 18);
  check('identify link/sensor', !id.wired && id.maxRate === 8000 && id.sensor.name === 'PAW3950');
  check('online', (await s.online()) === true);
  const batt = await s.battery();
  check('battery from voltage', batt.millivolts === 3900 && batt.level === 53 && !batt.charging);
  const fw = await s.firmware();
  check('firmware', fw.mouse === 'v2.1a' && fw.dongle === 'v1.03');
  const cfg = await s.readConfig();
  check('readConfig over mock', cfg.reportRate === 1000 && cfg.dpi[0] === 1600);
  check('currentStage', (await s.currentStage()) === 1);

  // Write path: online check → write → read-back verify.
  const before = mock.sent.length;
  const res = await s.setReportRate(2000);
  check('setReportRate verified', res.verified && mock.flash[0] === 16);
  const writePkts = mock.sent.slice(before);
  check(
    'write flow = online, write, read-back',
    writePkts.map((p) => p[0]).join(',') === `${MOUSE_CMD.online},${MOUSE_CMD.write},${MOUSE_CMD.read}`,
    writePkts.map((p) => p[0]).join(','),
  );
  const lightRes = await s.setLight({
    on: false,
    mode: 3,
    color: { r: 1, g: 2, b: 3 },
    speed: 4,
    brightness: 5,
  });
  check('setLight verified + full record in flash',
    lightRes.verified && mock.flash[160] === 3 && mock.flash[167] === 0 && mock.flash[168] === 0x55);
  await s.setDpi(0, 31000); // PAW3950 via identity
  check('setDpi high range lands', parseMouseConfig(mock.flash).dpi[0] === 31000);
  await s.setButton(1, { kind: MOUSE_BUTTON_MOUSE, param: 0x0200 });
  check('setButton lands', parseMouseConfig(mock.flash).buttons[1]!.param === 0x0200);
  check(
    'no blacklisted command ever sent',
    mock.sent.every((p) => !MOUSE_BLACKLISTED_COMMANDS.includes(p[0]!)),
  );
}

section('session failure modes');
{
  // Offline: write refused before any write packet.
  const mock = new MockMouse();
  mock.onlineFlag = false;
  const s = mock.session();
  await rejects('offline write refused', () => s.setReportRate(500), /offline/);
  check('no write packet sent while offline', mock.sent.every((p) => p[0] !== MOUSE_CMD.write));

  // Non-writable range refused before touching the transport.
  const mock2 = new MockMouse();
  const s2 = mock2.session();
  await rejects(
    'non-writable write refused',
    () => s2.writeEncoded({ address: 0x80, bytes: new Uint8Array([1, 2]) }),
    /refusing to write/,
  );
  check('transport untouched for refused write', mock2.sent.length === 0);

  // Device rejection (status 1) and unknown status.
  const mock3 = new MockMouse();
  mock3.statusOverride = 1;
  await rejects('status 1 = rejected', () => mock3.session().online(), /rejected/);
  const mock4 = new MockMouse();
  mock4.statusOverride = 7;
  await rejects('unknown status byte errors', () => mock4.session().online(), /unknown mouse status/);

  // Stale/corrupt reports are discarded; the real reply still lands.
  const mock5 = new MockMouse();
  const stale = replyFor(mousePacket(MOUSE_CMD.read, 999, 2));
  const corrupt = replyFor(mousePacket(MOUSE_CMD.online, 0, 0));
  corrupt[5] = corrupt[5]! ^ 0xff; // breaks checksum
  mock5.inject = [stale, corrupt];
  check('stale+corrupt replies discarded', (await mock5.session().online()) === true);

  // Read-back mismatch is an error, never a false success.
  const mock6 = new MockMouse();
  const origSend = mock6.send;
  const corruptingSend: MouseSend = async (rid, pkt) => {
    await origSend(rid, pkt);
    if (pkt[0] === MOUSE_CMD.write) mock6.corruptReadBack = true;
  };
  const s6 = new CompxMouseSession(corruptingSend, mock6.receive, { experimental: true });
  await rejects('read-back mismatch errors', () => s6.setDebounce(5), /read-back mismatch/);

  // No answer at all → bounded retries then error.
  let sends = 0;
  const dead = new CompxMouseSession(
    async () => {
      sends++;
    },
    async () => null,
    { experimental: true, attempts: 3 },
  );
  await rejects('no answer errors', () => dead.online(), /no answer/);
  check('retries bounded', sends === 3, String(sends));
}

// ── Capability gating (#20) ────────────────────────────────────────────

section('capability gating');
{
  const compx = getCapabilities({ vendorId: 0x3554, productId: 0xf54b, usagePage: 0xff02 });
  check('compx covers all keys', CAPABILITY_KEYS.every((k) => compx[k] !== undefined));
  for (const k of ['mouse_settings', 'mouse_lighting', 'mouse_buttons'] as const) {
    check(`compx ${k} unverified/synthetic`, compx[k]?.state === 'unverified' && compx[k]?.verified === 'synthetic');
    check(`compx ${k} reason gated`, compx[k]?.reason?.includes('live WebHID session not enabled') === true);
  }
  check('compx keymap still unsupported-hardware', compx.keymap?.state === 'unsupported-hardware');
  check('compx keymap reason kept', compx.keymap?.reason?.includes('not a keyboard') === true);
  check('mouse feature ids registered', isFeatureId('mouse-settings') && isFeatureId('mouse-lighting') && isFeatureId('mouse-buttons'));
  const d = describeFeature(compx, 'mouse-settings');
  check('describeFeature surfaces gated reason', d.includes('not fully verified') && d.includes('omg mouse'), d);

  const kb = getCapabilities({ vendorId: 0x1ca6, productId: 11272, usagePage: 0xffb0 });
  check('keyboard mouse caps unsupported-hardware', kb.mouse_settings?.state === 'unsupported-hardware');
  const unk = getCapabilities({ vendorId: 0x1234, productId: 0x5678 });
  check('unknown covers mouse keys', unk.mouse_buttons?.state === 'protocol-unknown');
  // describeFeature surfaces reason for supported too.
  const sup = describeFeature(
    { screen: { state: 'supported', verified: 'code', reason: 'geometry decoded; UI not built' } },
    'screen',
  );
  check('supported reason surfaced', sup.includes('supported') && sup.includes('UI not built'), sup);
}

console.log(failures === 0 ? '\ntest-mouse: all checks passed' : `\ntest-mouse: ${failures} FAILURES`);
if (failures > 0) process.exit(1);
