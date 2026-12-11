/**
 * Node smoke test for the pure khub916 protocol functions.
 *
 * Mirrors the fixtures in `crates/proto-khub916/src/lib.rs` tests and
 * `docs/protocol-khub916.md` §5 (live-verified on K1 Pro). Run:
 *   npm run smoke   (node >= 22.18, native TS type stripping)
 */

declare const process: { exit(code?: number): never };

import {
  CMD,
  CUSTOM_LIGHT_ENTRIES,
  FEATURE_PAYLOAD_BYTES,
  HEADER_LEN,
  buildPacket,
  catalogLookup,
  decodeKeyValue,
  echoMatches,
  hidUsageLabel,
  keyValueLabel,
  keyValueLabelOf,
  parseCustomLightColors,
  parseDeviceInfo,
  parseKeyValues,
  parsePower,
  parseProfile,
  queryPacket,
  responsePayload,
  uuidHex,
} from '../src/proto/khub916.ts';
import {
  COLOR_MODEL,
  COLOR_SUPPORT,
  CUSTOM_LIGHT_SLOTS,
  LIGHT_GROUP_STRIDE,
  LIGHT_MODES,
  LIGHT_SPECIAL_MODES,
  buildLightDataPacket,
  buildPresetColors,
  colorsEqual,
  decodeLightData,
  decodeLightState,
  findSecond255Index,
  groupColor,
  hsvToRgb,
  lightModeInfo,
  parseColor,
  rgbToHex,
  rgbToHsv,
  withGroupColor,
  withLightMode,
} from '../src/proto/light.ts';

import {
  buildMacroRegion,
  decodeStep,
  encodeStep,
  macroFreeSpace,
  macroKeyValue,
  macroNameForUsage,
  macroSpaceNeeded,
  macroUsageForName,
  defaultKindForName,
  padMacroRegion,
  parseMacroRegion,
  parseStepsJson,
  MACRO_REGION_BYTES,
  MAX_STEP_DURATION,
  type MacroEntry,
  type MacroStep,
  type StepKind,
} from '../src/proto/macro916.ts';
import { keymapWritePacket, keymapWritePayload, macroWritePacket } from '../src/proto/khub916.ts';
import { KEY_POOL, POOL_GROUPS, POOL_UNASSIGN, poolNameFor } from '../src/keypool.ts';
import {
  ADV_BLOB_BYTES,
  MT_BASE,
  SOCD_BASE,
  TGL_BASE,
  advKeyWritePacket,
  bindingPayload,
  decodeAdvBinding,
  historyEntries,
  keyConfigurationWritePacket,
  normalizeBlob,
  planMt,
  planSocd,
  planTgl,
  scanAdvBindings,
} from '../src/proto/advkey916.ts';
import {
  GIF_FRAME_BYTES,
  GIF_FRAME_PREFIX,
  KEY_SLOTS,
  MusicAnalyzer,
  SpectrumViz,
  gifFramePacket,
  silentBands,
} from '../src/proto/music.ts';
import { PixelArt, gridGeometry } from '../src/proto/pixelart.ts';

let failures = 0;
function check(name: string, cond: boolean, extra = ''): void {
  if (cond) {
    console.log(`  ok  ${name}`);
  } else {
    failures++;
    console.error(`FAIL  ${name} ${extra}`);
  }
}
function eq<T>(a: T, b: T): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

// ── Packet layout (spec §2, live fixture headers §5) ───────────────────

const INFO_HEADER = [0x82, 0x01, 0x00, 0x01, 0x00, 0x0a, 0x00];
{
  const pkt = queryPacket(CMD.deviceInfo, 0x01, 0x0a, 0x00);
  check('packet is 519 bytes', pkt.length === FEATURE_PAYLOAD_BYTES);
  check('device-info header matches live fixture', eq([...pkt.slice(0, 7)], INFO_HEADER));
  check('packet tail zero-padded', pkt.slice(7).every((b) => b === 0));

  const p2 = buildPacket(0x03, 0x00, 0xf8, 0x01, new Uint8Array([1, 2, 3]));
  check(
    'keymap-write header',
    eq([...p2.slice(0, 7)], [0x03, 0x00, 0x00, 0x01, 0x00, 0xf8, 0x01]),
  );
  check('payload at offset 7', eq([...p2.slice(7, 10)], [1, 2, 3]));

  let threw = false;
  try {
    buildPacket(3, 0, 0xf8, 0x01, new Uint8Array(600));
  } catch {
    threw = true;
  }
  check('oversize payload refused', threw);
}

// ── Device info (live K1 Pro fixture §5) ───────────────────────────────

{
  const resp = new Uint8Array([
    ...INFO_HEADER,
    0x03, 0x00, 0x00, 0x00, 0x01, 0x97, // uuid
    0x01, 0x00, // version 0x0100
    0x00, // screen size
  ]);
  const payload = responsePayload(resp);
  check('echo matches', echoMatches(queryPacket(CMD.deviceInfo, 0x01, 0x0a, 0x00), resp));
  const info = parseDeviceInfo(payload);
  check('uuid', info.uuid === '0x030000000197', info.uuid);
  check('version', info.version === 0x0100);
  check('screen none', info.screen === null && info.screenSize === 0);
  check('catalog model', info.catalogModel === '916_K1_PRO');
  check('catalog name', info.catalogName === 'GravaStar Mercury K1 PRO');

  const unknown = parseDeviceInfo(
    new Uint8Array([0xde, 0xad, 0xbe, 0xef, 0x00, 0x01, 0x02, 0x00, 0x04]),
  );
  check('unknown uuid no catalog', unknown.catalogModel === null);
  check('screen size 4 → 240×240', eq(unknown.screen, [240, 240]));
}

// ── Power (live fixture §5) ────────────────────────────────────────────

{
  const power = parsePower(new Uint8Array([0x64, 0x11]));
  check('power 100%', power.percent === 100 && power.flags === 0x11);
}

// ── Keymap decode (live prefix §5 + tag cases) ─────────────────────────

{
  const raw = new Uint8Array();
  const vals = Array.from({ length: 126 }, (_, i) => [0x29, 0x35, 0x2b, 0x39][i] ?? 0);
  const bytes = new Uint8Array(vals.length * 4);
  vals.forEach((v, i) => bytes.set([(v >>> 24) & 0xff, (v >>> 16) & 0xff, (v >>> 8) & 0xff, v & 0xff], i * 4));
  void raw;
  const keys = parseKeyValues(bytes);
  check('keymap u32 count', keys.length === 126);
  check('keymap labels', eq(keys.slice(0, 4).map(keyValueLabelOf), ['Esc', '`', 'Tab', 'Caps']), keys.slice(0,4).map(keyValueLabelOf).join(','));

  let shortThrew = false;
  try { parseKeyValues(new Uint8Array(16)); } catch { shortThrew = true; }
  check('short keymap payload rejected (not zero-grown)', shortThrew);
  const labels: [number, string][] = [
    [0x00000000, ''],
    [0x0002001e, 'Shift+1'],
    [0x00040029, 'Alt+Esc'],
    [0x0d000000, 'Fn'],
    [0x0d010000, 'Fn1'],
    [0x03011234, 'Macro(1,18,52)'],
    [0x20deadbe, 'SOCD'],
    [0x21000001, 'MT'],
    [0x22000002, 'TGL'],
    [0xdeadbeef, '0xDEADBEEF'],
  ];
  for (const [v, want] of labels) {
    check(`label 0x${v.toString(16)}`, keyValueLabelOf(v) === want, `got "${keyValueLabelOf(v)}"`);
  }
  const kv = decodeKeyValue(0x0002001e);
  check('decode normal+shift', kv.kind === 'normal' && kv.shift && kv.usage === 0x1e);
}

// ── Profile / custom light (spec §6) ───────────────────────────────────

{
  const prof = new Uint8Array(128);
  prof[9] = 0x01;
  prof[10] = 0x02;
  prof[24] = 30;
  const p = parseProfile(prof);
  check('profile light mode', p.lightMode === 0x0102, String(p.lightMode));
  check('profile sleep', p.sleepSeconds === 30);

  const payload = new Uint8Array(CUSTOM_LIGHT_ENTRIES * 3);
  payload[0] = 0x11;
  payload[CUSTOM_LIGHT_ENTRIES] = 0x22;
  payload[2 * CUSTOM_LIGHT_ENTRIES] = 0x33;
  payload[1] = 0x44;
  payload[CUSTOM_LIGHT_ENTRIES + 1] = 0x55;
  payload[2 * CUSTOM_LIGHT_ENTRIES + 1] = 0x66;
  const colors = parseCustomLightColors(payload);
  check('light count', colors.length === CUSTOM_LIGHT_ENTRIES);
  check(
    'light planes',
    colors[0]?.r === 0x11 && colors[0]?.g === 0x22 && colors[0]?.b === 0x33 && colors[0]?.pos === 8,
  );
  check(
    'light entry 1',
    colors[1]?.pos === 12 && colors[1]?.r === 0x44 && colors[1]?.g === 0x55 && colors[1]?.b === 0x66,
  );
}

// ── Catalog ────────────────────────────────────────────────────────────

{
  check('catalog K1 Pro', catalogLookup('0x030000000197')?.model === '916_K1_PRO');
  check('catalog case-insensitive', catalogLookup('0x0300000001B4')?.name === 'GravaStar Mercury K1');
  check('catalog miss', catalogLookup('0xdeadbeef0001') === undefined);
  check('uuidHex', uuidHex(new Uint8Array([0x03, 0, 0, 0, 0x01, 0x97])) === '0x030000000197');
  check('usage label fallback', hidUsageLabel(0x999) === '999');
}

// ── Macro region codec (port of crates/proto-khub916/src/macro916.rs) ──

function step(action: number, delay: number, usage: number, kind: StepKind): MacroStep {
  return { action, delayMs: delay, usage, kind };
}

{
  // Exact wire bytes — mirrors the Rust `single_macro_wire_bytes` test.
  const entries: MacroEntry[] = [
    { name: 'A', steps: [step(0, 8, 4, 'key'), step(1, 0, 4, 'key')] },
  ];
  const region = buildMacroRegion(entries);
  const want = [
    0x04, 0x00, 0x0a, 0x00, 0x01, 0x41, 0x00, 0x00, 0x08, 0x04, 0x80, 0x00, 0x00, 0x04,
  ];
  check('macro region wire bytes', eq([...region], want), [...region].join(','));
  check('macro region length', region.length === 14);

  const parsed = parseMacroRegion(padMacroRegion(region));
  check('macro parse count', parsed.length === 1);
  check('macro parse name', parsed[0]?.name === 'A');
  check('macro parse steps', parsed[0]?.steps.length === 2);
  check(
    'macro step roundtrip',
    eq(parsed[0]?.steps[0], step(0, 8, 4, 'key')),
    JSON.stringify(parsed[0]?.steps[0]),
  );
}

{
  // Multi-entry offsets — mirrors `multi_entry_offsets`.
  const entries: MacroEntry[] = [
    { name: 'a', steps: [step(0, 1, 1, 'key')] },
    { name: 'bb', steps: [] },
  ];
  const region = buildMacroRegion(entries);
  const u16 = (i: number) => (region[i] ?? 0) | ((region[i + 1] ?? 0) << 8);
  check('multi offsets h0', u16(0) === 8 && u16(2) === 6);
  check('multi offsets h1', u16(4) === 14 && u16(6) === 3);
  const parsed = parseMacroRegion(padMacroRegion(region));
  check('multi parse', parsed.length === 2 && parsed[1]?.name === 'bb' && parsed[1]?.steps.length === 0);
}

{
  // Kind nibbles + unknown nibble preservation — mirrors `modifier_and_mouse_nibbles`.
  check('modifier down nibble', (encodeStep(step(0, 0, 225, 'modifier'))[0] ?? 0) >> 4 === 1);
  check('modifier up nibble', (encodeStep(step(1, 0, 225, 'modifier'))[0] ?? 0) >> 4 === 9);
  check('mouse down nibble', (encodeStep(step(0, 0, 1, 'mouse'))[0] ?? 0) >> 4 === 2);
  check('mouse up nibble', (encodeStep(step(1, 0, 1, 'mouse'))[0] ?? 0) >> 4 === 10);
  const s = decodeStep(new Uint8Array([0xb0, 0, 0, 7]));
  check('other nibble decode', s.kind === 11 && s.action === 0);
  const rt = encodeStep({ ...s, action: 1 });
  check('other nibble roundtrip', (rt[0] ?? 0) >> 4 === 11);
  const sm = decodeStep(new Uint8Array([0x10, 0, 0, 225]));
  check('modifier decode', sm.action === 0 && sm.kind === 'modifier');
}

{
  // 20-bit duration — mirrors `duration_is_20bit`.
  const b = encodeStep(step(0, 0xabcde, 30, 'key'));
  check('duration hi nibble', ((b[0] ?? 0) & 0x0f) === 0xa);
  check('duration mid', b[1] === 0xbc && b[2] === 0xde);
  check('duration decode', decodeStep(b).delayMs === 0xabcde);
  let overMax = false;
  try {
    encodeStep(step(0, MAX_STEP_DURATION + 1, 1, 'key'));
  } catch {
    overMax = true;
  }
  check('duration over 20-bit rejected', overMax);

  // Oversize region / long name rejected — mirrors `build_rejects_oversize`.
  const big: MacroEntry = { name: 'x', steps: Array.from({ length: 120 }, () => step(0, 0, 1, 'key')) };
  let threw = false;
  try {
    buildMacroRegion([big, big]);
  } catch {
    threw = true;
  }
  check('oversize region rejected', threw);
  threw = false;
  try {
    buildMacroRegion([{ name: 'n'.repeat(256), steps: [] }]);
  } catch {
    threw = true;
  }
  check('long name rejected', threw);
}

{
  // Free space + key value + name table — mirrors the remaining Rust tests.
  const r = new Uint8Array([1, 2, 3, 4, ...new Array(100).fill(0)]);
  check('free space run', macroFreeSpace(r) === 100);
  check('free space none', macroFreeSpace(new Uint8Array([1, 2, 3, 0, 1, 2, 3, 0])) === 0);
  check('free space all zero', macroFreeSpace(new Uint8Array(MACRO_REGION_BYTES)) === MACRO_REGION_BYTES);
  check('key value', macroKeyValue(1, 1, 0) === 0x03010100 && macroKeyValue(1, 2, 255) === 0x030102ff);
  check('space needed', macroSpaceNeeded('jump', 4) === 5 + 4 + 16);
  check('usage for name', macroUsageForName('KeyA') === 4 && macroUsageForName('MouseLeft') === 1);
  check('name for usage', macroNameForUsage(4, 'key') === 'KeyA');
  check('mouse special', macroNameForUsage(8, 'mouse') === 'MouseForward' && macroNameForUsage(8, 'key') === 'KeyE');
  check('kind defaults', defaultKindForName('ShiftLeft') === 'modifier' && defaultKindForName('MouseRight') === 'mouse' && defaultKindForName('KeyA') === 'key');

  // Strict parse (§Safety 6): only all-zero is empty; malformed throws.
  const macroThrows = (r: Uint8Array): boolean => {
    try { parseMacroRegion(r); return false; } catch { return true; }
  };
  check('empty read throws (malformed != empty)', macroThrows(new Uint8Array(0)));
  check('zero region parses empty', parseMacroRegion(new Uint8Array(MACRO_REGION_BYTES)).length === 0);
  check('zero assembled table parses empty', parseMacroRegion(new Uint8Array(4)).length === 0);
  check('short r region throws', macroThrows(new Uint8Array([2, 0, 0, 0])));
  check('odd r region throws', macroThrows(new Uint8Array([3, 0, 0, 0, 0, 0, 0, 0])));
  check('garbled region throws', macroThrows(new Uint8Array(512).fill(9)));
  // Name with a zero byte / invalid UTF-8 / truncated steps must throw.
  const badName = buildMacroRegion([{ name: 'ab', steps: [step(0, 0, 4, 'key')] }]);
  badName[6] = 0; // second name byte -> zero (header 4 + nameLen 1 + 'a')
  check('zero byte in name throws (no stripping)', macroThrows(padMacroRegion(badName)));
  const badUtf8 = buildMacroRegion([{ name: 'ab', steps: [] }]);
  badUtf8[5] = 0xff;
  check('invalid UTF-8 name throws (no lossy decode)', macroThrows(padMacroRegion(badUtf8)));
  const truncSteps = buildMacroRegion([{ name: 'a', steps: [step(0, 0, 4, 'key')] }]).subarray(0, 9);
  check('truncated step tail throws', macroThrows(new Uint8Array(truncSteps)));
  // Untouched entries round-trip lossless incl. unknown step nibble.
  const untouched: MacroEntry[] = [
    { name: 'keep-me', steps: [step(0, 7, 9, 11), step(1, 3, 4, 'key')] },
    { name: 'second', steps: [] },
  ];
  const rtBytes = padMacroRegion(buildMacroRegion(untouched));
  check(
    'untouched entries round-trip byte-identical',
    eq([...padMacroRegion(buildMacroRegion(parseMacroRegion(rtBytes)))], [...rtBytes]),
  );

  // Full roundtrip incl. modifier + mouse steps.
  const entries2: MacroEntry[] = [
    {
      name: 'hello',
      steps: [
        step(0, 8, 4, 'key'),
        step(1, 120, 4, 'key'),
        step(0, 0, 225, 'modifier'),
        step(1, 0, 1, 'mouse'),
      ],
    },
    { name: 'second', steps: [step(0, 1000, 30, 'key')] },
  ];
  const rt = parseMacroRegion(padMacroRegion(buildMacroRegion(entries2)));
  check(
    'full roundtrip',
    rt.length === 2 &&
      rt[0]?.name === 'hello' &&
      rt[0]?.steps.length === 4 &&
      rt[0]?.steps[2]?.kind === 'modifier' &&
      rt[0]?.steps[3]?.kind === 'mouse' &&
      rt[1]?.steps[0]?.delayMs === 1000,
    JSON.stringify(rt),
  );

  // Steps JSON import (docs/macro-schema.md).
  const imported = parseStepsJson(
    '{"name":"jump","steps":[{"action":"down","key":"ShiftLeft","delay_ms":8},{"action":"down","key":"KeyB","delay_ms":0},{"action":"up","key":"KeyB","delay_ms":50},{"action":"up","key":"ShiftLeft","delay_ms":0}]}',
  );
  check('json import name', imported.name === 'jump');
  check(
    'json import steps',
    imported.steps.length === 4 &&
      imported.steps[0]?.usage === 225 &&
      imported.steps[0]?.kind === 'modifier' &&
      imported.steps[1]?.usage === 5 &&
      imported.steps[2]?.action === 1 &&
      imported.steps[2]?.delayMs === 50,
    JSON.stringify(imported.steps),
  );
  const bare = parseStepsJson('[{"action":"press","key":"0x04","delay_ms":8}]');
  check('json bare array + hex key', bare.name === null && bare.steps[0]?.usage === 4 && bare.steps[0]?.action === 0);
  let bad = false;
  try {
    parseStepsJson('{"steps":[{"action":"down","key":"Fn"}]}');
  } catch {
    bad = true;
  }
  check('json Fn rejected', bad);
}

{
  // Write packets — mirror `write_keymap` / `write_macro_region` layout.
  const kp = keymapWritePacket(1, 0, [0x03010100, 0x00000029]);
  check('keymap write header', eq([...kp.slice(0, 7)], [3, 1, 0, 1, 0, 0xf8, 0x01]));
  check('keymap write be u32', kp[7] === 0x03 && kp[8] === 0x01 && kp[9] === 0x01 && kp[10] === 0x00 && kp[11] === 0x00 && kp[14] === 0x29);
  const kpl = keymapWritePayload([0x03010100]);
  check('keymap payload 512', kpl.length === 512 && kpl[510] === 0x5a && kpl[511] === 0xa5);
  const mp = macroWritePacket(new Uint8Array([1, 2, 3]));
  check('macro write header', eq([...mp.slice(0, 7)], [5, 0, 0, 1, 0, 0, 0]));
  check('macro write payload', mp.length === 519 && mp[7] === 1 && mp[9] === 3 && mp[10] === 0);
}

// ── Lighting codec (proto/light.ts — port of light.rs tests) ───────────

// K1 Pro live profile shape: FF FF at 56-57 → table base 58,
// mode 15 → bright record at 86, packed at 87.
function liveProfile(): Uint8Array {
  const raw = new Uint8Array(128);
  raw[56] = 0xff;
  raw[57] = 0xff;
  raw[10] = 15;
  raw[86] = 10;
  raw[87] = 0x47; // speed 4 << 4 | type 7 → mixing
  raw[126] = 0x5a;
  raw[127] = 0xa5;
  return raw;
}

{
  check('mode table has 18 ids', LIGHT_MODES.length === 18);
  check(
    'mode 277 = custom',
    lightModeInfo(277)?.name === 'custom' &&
      lightModeInfo(277)?.colorSupport === COLOR_SUPPORT.CUSTOM,
  );
  check('mode 15 = windmill', lightModeInfo(15)?.name === 'windmill');
  check('mode 14/18 not in table', lightModeInfo(14) === undefined && lightModeInfo(18) === undefined);
  check('special modes', eq([...LIGHT_SPECIAL_MODES], [0, 19, 275, 277]));

  const s = decodeLightState(liveProfile());
  check('light state mode', s?.mode === 15);
  check(
    'light state speed/bright/model',
    s?.speed === 4 && s?.brightness === 10 && s?.colorModel === COLOR_MODEL.MIXING,
  );

  const mono = liveProfile();
  mono[87] = 0x40;
  check('monochrome packed nibble 0', decodeLightState(mono)?.colorModel === COLOR_MODEL.MONOCHROME);

  const off = liveProfile();
  off[10] = 0;
  const s0 = decodeLightState(off);
  check('special mode forces 0/0/1', s0?.speed === 0 && s0?.brightness === 0 && s0?.colorModel === 1);

  const always = liveProfile();
  always[10] = 1;
  always[58] = 7;
  always[59] = 0x45;
  const s1 = decodeLightState(always);
  check('mode 1 speed forced 0', s1?.speed === 0 && s1?.brightness === 7);

  check('short profile → null', decodeLightState(new Uint8Array(10)) === null);
  check('findSecond255Index', findSecond255Index(liveProfile()) === 58);

  // with_light_mode layout (lightType 1 → packed type 0, else 7).
  const v = withLightMode(liveProfile(), 15, 4, 10, 1);
  check('withLightMode mode bytes', v[9] === 0 && v[10] === 15);
  check('withLightMode bright', v[86] === 10);
  check('withLightMode packed mono', v[87] === 0x40, `got 0x${(v[87] ?? 0).toString(16)}`);
  const v7 = withLightMode(liveProfile(), 15, 20, 20, 2);
  check('withLightMode packed mixing', v7[87] === (((20 & 15) << 4) | 7));
  // Special mode: no record write.
  const v0 = withLightMode(liveProfile(), 0, 9, 9, 2);
  check('special mode no record', v0[86] === 10 && v0[87] === 0x47);
  // Out-of-range mode throws.
  let threw = false;
  try {
    withLightMode(liveProfile(), 40, 1, 1, 2);
  } catch {
    threw = true;
  }
  check('out-of-range mode refused', threw);
  threw = false;
  try {
    withLightMode(liveProfile(), 15, 21, 0, 2);
  } catch {
    threw = true;
  }
  check('speed > 20 refused', threw);
}

// ── Light data blob (cmd 138) ──────────────────────────────────────────

{
  const blob = new Uint8Array(483);
  for (let i = 0; i < blob.length; i += LIGHT_GROUP_STRIDE) {
    blob[i] = 0xff;
    blob[i + 1] = 0x00;
    blob[i + 2] = 0x00;
  }
  const d = decodeLightData(blob);
  check('light data groups', d.groups.length === 23 && d.tailLen === 0 && d.bytes === 483);
  check(
    'group 15 offset/color',
    d.groups[15]?.offset === 315 && d.groups[15]?.color.r === 255,
  );
  check(
    'group_color bounds',
    groupColor(blob, 22) !== null && groupColor(blob, 23) === null && groupColor(blob, 277) === null,
  );

  const c = { r: 1, g: 2, b: 3 };
  const out = withGroupColor(blob, 7, c);
  check(
    'withGroupColor applied',
    out !== null && groupColor(out, 7)?.r === 1 && groupColor(out, 7)?.g === 2 && groupColor(out, 7)?.b === 3,
  );
  check('withGroupColor untouched', out !== null && groupColor(out, 0)?.r === 255);
  check('withGroupColor oob', withGroupColor(blob, 23, c) === null);
}

// ── Colours / presets / cmd-10 packet ──────────────────────────────────

{
  const want = { r: 0x12, g: 0x34, b: 0xab };
  check('parseColor hex', eq(parseColor('#1234ab'), want));
  check('parseColor rgb', eq(parseColor('18,52,171'), want));
  check('parseColor obj', eq(parseColor({ r: 18, g: 52, b: 171 }), want));
  let threw = false;
  try {
    parseColor('#12345');
  } catch {
    threw = true;
  }
  check('parseColor rejects bad', threw);
  check('rgbToHex', rgbToHex(want) === '#1234ab');

  const hsv = rgbToHsv({ r: 255, g: 0, b: 0 });
  check('rgbToHsv red', Math.abs(hsv.h) < 1 && hsv.s === 1 && Math.abs(hsv.v - 1) < 0.01);
  check('hsvToRgb red', eq(hsvToRgb(0, 1, 1), { r: 255, g: 0, b: 0 }));
  const blue = hsvToRgb(240, 1, 1);
  check('hsvToRgb blue', blue.b === 255 && blue.r === 0);

  const solid = buildPresetColors({ preset: 'solid', color: '#ff0000' });
  check(
    'preset solid',
    solid.length === CUSTOM_LIGHT_SLOTS && solid.every((c) => c.r === 255 && c.g === 0 && c.b === 0),
  );
  const grad = buildPresetColors({ preset: 'gradient', color: '#ff0000', to: '#0000ff' });
  check('preset gradient ends', eq(grad[0], { r: 255, g: 0, b: 0 }) && eq(grad[125], { r: 0, g: 0, b: 255 }));
  const rain = buildPresetColors({ preset: 'rainbow' });
  check('preset rainbow', rain.length === CUSTOM_LIGHT_SLOTS && rain[0]?.r === 255 && rain[0]?.g === 0);
  check('colorsEqual', colorsEqual(solid, solid) && !colorsEqual(solid, grad));

  // cmd-10 packet layout (Rust write_light_data).
  const data = new Uint8Array(483);
  data[0] = 0x12;
  const pkt = buildLightDataPacket(data);
  check('cmd10 packet 519', pkt.length === FEATURE_PAYLOAD_BYTES);
  check(
    'cmd10 header',
    eq([...pkt.slice(0, 7)], [10, 0, 0, 0, 0, 0, 2]),
    [...pkt.slice(0, 7)].join(','),
  );
  check('cmd10 payload at 7', pkt[7] === 0x12 && pkt[8] === 0);
  check('cmd10 5A A5 pinned', pkt[513] === 0x5a && pkt[514] === 0xa5);
  threw = false;
  try {
    buildLightDataPacket(new Uint8Array(600));
  } catch {
    threw = true;
  }
  check('cmd10 oversize refused', threw);
}

// ── Keymap write arg packing + padding (bead 28d) ─────────────────────

{
  // arg = layer & 3 | (system & 1) << 2 (spec §6, same as Rust write_keymap).
  check('keymap arg layer', keymapWritePacket(2, 0, [1])[1] === 2);
  check('keymap arg system', keymapWritePacket(1, 1, [1])[1] === 5);
  check('keymap arg masks', keymapWritePacket(7, 3, [1])[1] === 7);

  // Short value lists zero-pad to the full 512-byte payload: slot 126/127
  // area stays zero except the 5A A5 marker at bytes 510/511.
  const one = keymapWritePayload([0x00000004]);
  check('keymap pad zeros', one[8] === 0 && one[509] === 0);
  check('keymap marker pos', one[510] === 0x5a && one[511] === 0xa5);
  check('keymap be order', one[0] === 0 && one[1] === 0 && one[2] === 0 && one[3] === 0x04);

  // Exact verify (writeKeymap): same length + same values; a short
  // read-back never zero-pads into a match.
  const written = Array.from({ length: 126 }, (_, i) => (i === 0 ? 0x29 : 0));
  const exactMatch = (a: number[], b: number[]): boolean =>
    a.length === b.length && a.every((v, i) => v === b[i]);
  check('read-back exact verify', exactMatch(written, written.slice()));
  check('short read-back does not verify', !exactMatch(written, written.slice(0, 60)));
  const mismatch = written.map((v, i) => (i === 5 ? v ^ 1 : v));
  check('read-back mismatch detected', !exactMatch(written, mismatch));
}

// ── Key pool table (bead 28d — vendor Ca[] port) ───────────────────────

{
  check('pool size', KEY_POOL.length === 217, `got ${KEY_POOL.length}`);
  check('pool groups', POOL_GROUPS.length === 5);
  check('pool has mouse', KEY_POOL.some((e) => e.name === 'mouse-left' && e.value === 0x1010100));
  check('pool has media', KEY_POOL.some((e) => e.name === 'volume-up'));
  check('pool has Fn', KEY_POOL.some((e) => e.name === 'Fn' && e.value === 0xd000000));
  check('pool has Fn1', KEY_POOL.some((e) => e.name === 'Fn1' && e.value === 0xd010000));
  check('pool unassign', POOL_UNASSIGN.value === 0);
  check('pool name lookup', poolNameFor(0x20000e9) === 'volume-up');
  check('pool name miss', poolNameFor(0xdeadbeef) === null);
}


// ── Advanced keys codec (proto/advkey916.ts — port of advkey.rs tests) ──

{
  const zeros = (n: number) => new Uint8Array(n);

  // plan_socd_writes_history_and_keymap
  {
    const km = new Array<number>(64).fill(0);
    km[10] = 0x0000_0004;
    km[20] = 0x0000_0005;
    const plan = planSocd(zeros(ADV_BLOB_BYTES), km, 10, 20, 1);
    check('socd keymap A', plan.keymap[10] === SOCD_BASE + 1, hex(plan.keymap[10] ?? 0));
    check('socd keymap B', plan.keymap[20] === SOCD_BASE + 256 + 1);
    check(
      'socd history entry',
      eq([...plan.blob.slice(0, 8)], [0, 0, 0, 4, 0, 0, 0, 5]),
    );
    check('socd tgl footer cleared', plan.blob[510] === 0 && plan.blob[511] === 0);
    const entries = historyEntries(plan.blob);
    check('socd one entry', entries.length === 1 && entries[0]?.kind === 'socd' && entries[0]?.slot === 0);
    check('socd entry values', eq(entries[0]?.values, [4, 5]));
    const bindings = scanAdvBindings(plan.keymap);
    check('socd two bindings', bindings.length === 2);
    check(
      'socd binding detail',
      bindings[0]?.detail.kind === 'socd' &&
        bindings[0]?.detail.direction === 1 &&
        bindings[0]?.detail.keyB === false &&
        bindings[1]?.detail.kind === 'socd' &&
        bindings[1]?.detail.keyB === true,
    );
    check('socd payload', eq(bindingPayload(plan.blob, bindings[0]!), [4, 5]));
  }

  // plan_mt_stores_tap_then_hold
  {
    const km = new Array<number>(64).fill(0);
    km[3] = 0x1d;
    const plan = planMt(zeros(ADV_BLOB_BYTES), km, 3, 4, 5, 50);
    check('mt keymap', plan.keymap[3] === MT_BASE + 50);
    check('mt history at 200', eq([...plan.blob.slice(200, 208)], [0, 0, 0, 4, 0, 0, 0, 5]));
    const entries = historyEntries(plan.blob);
    check('mt entry', entries.length === 1 && entries[0]?.kind === 'mt' && eq(entries[0]?.values, [4, 5]));
    const b = scanAdvBindings(plan.keymap);
    check('mt detail', b[0]?.detail.kind === 'mt' && b[0]?.detail.time === 50);
  }

  // plan_tgl_stores_toggle_value
  {
    const km = new Array<number>(64).fill(0);
    km[7] = 0x15;
    km[9] = 0x0002_001e;
    const plan = planTgl(zeros(ADV_BLOB_BYTES), km, 7, 9);
    check('tgl keymap exact base', plan.keymap[7] === TGL_BASE);
    check('tgl history at 400', eq([...plan.blob.slice(400, 404)], [0x00, 0x02, 0x00, 0x1e]));
    const b = scanAdvBindings(plan.keymap);
    check('tgl detail', b[0]?.detail.kind === 'tgl');
    check('tgl payload', eq(bindingPayload(plan.blob, b[0]!), [0x0002_001e]));
  }

  // second_entry_gets_next_slot (base_address nonzero-group count)
  {
    const blob = zeros(ADV_BLOB_BYTES);
    blob.set([0, 0, 0, 4, 0, 0, 0, 5], 0);
    const km = [1, 2];
    const plan = planSocd(blob, km, 0, 1, 0);
    check('socd slot1 keymap A', plan.keymap[0] === SOCD_BASE + 0x1_0000);
    check('socd slot1 keymap B', plan.keymap[1] === SOCD_BASE + 0x1_0000 + 256);
    check('socd slot1 entry at 8', eq([...plan.blob.slice(8, 16)], [0, 0, 0, 1, 0, 0, 0, 2]));
  }

  // plan_rejects_bound_and_missing_positions
  {
    const blob = zeros(ADV_BLOB_BYTES);
    const km = new Array<number>(8).fill(0);
    km[1] = 0x20_00_00_01;
    check('reject bound socd', throws(() => planSocd(blob, km, 1, 2, 0)));
    check('reject oob socd', throws(() => planSocd(blob, km, 1, 99, 0)));
    check('reject oob mt', throws(() => planMt(blob, km, 99, 1, 2, 50)));
    check('reject oob tgl', throws(() => planTgl(blob, km, 1, 99)));
    check('reject same key', throws(() => planSocd(blob, [1, 2, 3, 4], 2, 2, 0)));
    check('reject bad direction', throws(() => planSocd(blob, [1, 2, 3, 4], 2, 3, 4)));
    check('reject full socd region', throws(() => {
      const full = zeros(ADV_BLOB_BYTES);
      for (let i = 0; i < 200; i++) full[i] = (i % 4) + 1;
      planSocd(full, [1, 2], 0, 1, 0);
    }));
  }

  // decode_adv_binding_fields
  {
    check('decode non-adv', decodeAdvBinding(0x29) === null);
    const d1 = decodeAdvBinding(SOCD_BASE + 2);
    check('decode socd', d1?.kind === 'socd' && d1.slot === 0 && d1.detail.kind === 'socd' && d1.detail.direction === 2 && d1.detail.keyB === false);
    const d2 = decodeAdvBinding(SOCD_BASE + 0x100 + 3);
    check('decode socd keyB', d2?.detail.kind === 'socd' && d2.detail.direction === 3 && d2.detail.keyB === true);
    const d3 = decodeAdvBinding(MT_BASE + (5 << 16) + 42);
    check('decode mt', d3?.kind === 'mt' && d3.slot === 5 && d3.detail.kind === 'mt' && d3.detail.time === 42);
    const d4 = decodeAdvBinding(TGL_BASE + (7 << 16));
    check('decode tgl', d4?.kind === 'tgl' && d4.slot === 7 && d4.detail.kind === 'tgl');
  }

  // normalizeBlob rejects short/long reads (§Safety 6 — no zero-pad base)
  {
    const exact = new Uint8Array(512).fill(0xab);
    check('normalize exact copy', normalizeBlob(exact).length === 512 && normalizeBlob(exact) !== exact);
    let shortThrew = false;
    try { normalizeBlob(new Uint8Array(100)); } catch { shortThrew = true; }
    check('normalize short throws', shortThrew);
    let longThrew = false;
    try { normalizeBlob(new Uint8Array(600)); } catch { longThrew = true; }
    check('normalize long throws', longThrew);
    let planThrew = false;
    try { planMt(new Uint8Array(100), Array.from({ length: 126 }, () => 4), 3, 4, 30, 50); } catch { planThrew = true; }
    check('adv plan on short blob throws pre-write', planThrew);
  }

  // Write packets: cmd 18 history + cmd 3 0/2 key-configuration.
  {
    const blob = zeros(ADV_BLOB_BYTES);
    blob[0] = 0x11;
    const wp = advKeyWritePacket(blob);
    check('adv write packet 519', wp.length === 519);
    check('adv write header', eq([...wp.slice(0, 7)], [18, 0, 0, 1, 0, 0, 2]));
    check('adv write payload', wp[7] === 0x11);
    let threw = false;
    try {
      advKeyWritePacket(new Uint8Array(100));
    } catch {
      threw = true;
    }
    check('adv write bad length refused', threw);

    const kp = keyConfigurationWritePacket([0x21000032, 0x00000004]);
    check('keyconf write header', eq([...kp.slice(0, 7)], [3, 0, 0, 1, 0, 0, 2]));
    check('keyconf payload 512', kp.length === 519);
    check('keyconf be u32', kp[7] === 0x21 && kp[8] === 0x00 && kp[10] === 0x32 && kp[14] === 0x04);
    check('keyconf 5A A5 marker', kp[517] === 0x5a && kp[518] === 0xa5);
  }
}

// ── Music mode (proto/music.ts — port of light.rs gif_frame_packet +
//    crates/music dsp/render) ───────────────────────────────────────────
{
  // cmd-8 packet layout (light.rs gif_frame_packet): 519-byte feature
  // payload, vendor prefix, data at offset 7, zero padding, no marker.
  const frame = new Uint8Array(GIF_FRAME_BYTES);
  for (let i = 0; i < GIF_FRAME_BYTES; i++) frame[i] = i & 0xff;
  const pkt = gifFramePacket(frame);
  check('gif packet 519', pkt.length === 519);
  check('gif prefix', eq([...pkt.slice(0, 7)], [...GIF_FRAME_PREFIX]));
  check('gif data offset', pkt[7] === 0 && pkt[7 + 255] === 255 && pkt[7 + 377] === 377 % 256);
  check('gif zero pad', pkt[519 - 1] === 0 && pkt[7 + GIF_FRAME_BYTES] === 0);
  const short = gifFramePacket(new Uint8Array([1, 2, 3]));
  check('gif short frame', short[7] === 1 && short[9] === 3 && short[10] === 0);
  check('gif oversize refused', throws(() => gifFramePacket(new Uint8Array(GIF_FRAME_BYTES + 1))));

  // SpectrumViz (render.rs SpectrumViz port): silence → black, loud →
  // lit, planar R/G/B planes differ.
  const viz = new SpectrumViz();
  const black = viz.frame(silentBands(), 0);
  check('viz silence black', black.every((b) => b === 0));
  const loud = silentBands();
  loud.spectrum.fill(0.8);
  loud.bass = 0.9;
  loud.mid = 0.7;
  loud.treble = 0.5;
  loud.level = 0.8;
  loud.beat = true;
  const lit = viz.frame(loud, 0);
  check('viz frame size', lit.length === GIF_FRAME_BYTES);
  check('viz lit nonzero', lit.some((b) => b > 0));
  check(
    'viz planar planes differ',
    !eq([...lit.slice(0, KEY_SLOTS)], [...lit.slice(KEY_SLOTS, 2 * KEY_SLOTS)]) ||
      !eq([...lit.slice(KEY_SLOTS, 2 * KEY_SLOTS)], [...lit.slice(2 * KEY_SLOTS)]),
  );

  // MusicAnalyzer: byte-frequency bands → bass/mid/treble + level.
  const ana = new MusicAnalyzer(48_000, 2048);
  const freq = new Uint8Array(1025);
  // 48 kHz/2048 ≈ 23.4 Hz per bin; bass band ≈ bins 1–10.
  for (let i = 1; i <= 10; i++) freq[i] = 255;
  let last = ana.analyze(freq);
  for (let i = 0; i < 10; i++) last = ana.analyze(freq);
  check('analyzer bass dominates', last.bass > last.treble, `bass=${last.bass} treble=${last.treble}`);
  check('analyzer level nonzero', last.level > 0, `level=${last.level}`);
  check('analyzer spectrum bins', last.spectrum.length === 24);
  // Broadband input → healthy overall level.
  const loudFreq = new Uint8Array(1025).fill(128);
  let loudLast = ana.analyze(loudFreq);
  for (let i = 0; i < 10; i++) loudLast = ana.analyze(loudFreq);
  check('analyzer loud level', loudLast.level > 0.3, `level=${loudLast.level}`);
  const quiet = ana.analyze(new Uint8Array(1025));
  check('analyzer silence level decays', quiet.level < loudLast.level);
}

// ── Macro Studio helpers (bead uol) ────────────────────────────────────

import {
  formatDelay,
  macroEntryBytes,
  macroRegionUsed,
  projectRegionUsage,
  stepSearchText,
  validateMacroSteps,
} from '../src/macro-studio.ts';

{
  const keyA = 4; // KeyA
  const good: MacroStep[] = [
    { action: 0, delayMs: 0, usage: keyA, kind: 'key' },
    { action: 1, delayMs: 50, usage: keyA, kind: 'key' },
  ];
  check('validator clean macro', validateMacroSteps(good).length === 0);

  const unreleased: MacroStep[] = [
    { action: 0, delayMs: 0, usage: 225, kind: 'modifier' }, // ShiftLeft down
    { action: 0, delayMs: 0, usage: keyA, kind: 'key' },
    { action: 1, delayMs: 0, usage: keyA, kind: 'key' },
  ];
  const issues = validateMacroSteps(unreleased);
  check(
    'validator flags stuck modifier',
    issues.some((i) => i.level === 'error' && /never released/.test(i.message)),
  );

  const strayUp: MacroStep[] = [{ action: 1, delayMs: 0, usage: keyA, kind: 'key' }];
  check(
    'validator flags release-without-press',
    validateMacroSteps(strayUp).some((i) => /never pressed/.test(i.message)),
  );

  const doubleDown: MacroStep[] = [
    { action: 0, delayMs: 0, usage: keyA, kind: 'key' },
    { action: 0, delayMs: 10, usage: keyA, kind: 'key' },
    { action: 1, delayMs: 0, usage: keyA, kind: 'key' },
    { action: 1, delayMs: 0, usage: keyA, kind: 'key' },
  ];
  check(
    'validator flags double press',
    validateMacroSteps(doubleDown).some((i) => /still held/.test(i.message)),
  );

  const longDelay: MacroStep[] = [
    { action: 0, delayMs: 60_000, usage: keyA, kind: 'key' },
    { action: 1, delayMs: 0, usage: keyA, kind: 'key' },
  ];
  check(
    'validator flags over-long delay',
    validateMacroSteps(longDelay).some((i) => /unusually long pause/.test(i.message)),
  );
  const tooBig: MacroStep[] = [
    { action: 0, delayMs: MAX_STEP_DURATION + 1, usage: keyA, kind: 'key' },
    { action: 1, delayMs: 0, usage: keyA, kind: 'key' },
  ];
  check(
    'validator flags >20-bit delay as error',
    validateMacroSteps(tooBig).some((i) => i.level === 'error' && /too large/.test(i.message)),
  );

  const unknown: MacroStep[] = [
    { action: 0, delayMs: 0, usage: 200, kind: 'key' },
    { action: 1, delayMs: 0, usage: 200, kind: 'key' },
  ];
  check(
    'validator flags unnamed key code',
    validateMacroSteps(unknown).some((i) => /no name in the vendor key table/.test(i.message)),
  );

  // Storage accounting: 1 macro, 1-byte name, 2 steps → 4 + (1+1+8) = 14 B.
  const one: MacroEntry = { name: 'a', steps: good };
  check('entry bytes', macroEntryBytes(one) === 14, String(macroEntryBytes(one)));
  check('region used', macroRegionUsed([one]) === 14, String(macroRegionUsed([one])));

  // Overflow projection: many fat macros must exceed 512 B.
  const fat: MacroEntry[] = Array.from({ length: 20 }, (_, i) => ({
    name: `m${i}`,
    steps: Array.from({ length: 20 }, () => ({ action: 0, delayMs: 0, usage: keyA, kind: 'key' as StepKind })),
  }));
  const proj = projectRegionUsage(fat, fat.length, { name: 'x', steps: good });
  check('overflow projection detects >512', proj.usedBytes > MACRO_REGION_BYTES && !proj.fits);
  check('overflow problem text', proj.problem !== null && /512-byte/.test(proj.problem));

  const fits = projectRegionUsage([one], 0, { name: 'a', steps: good });
  check('in-place replace fits', fits.fits && fits.usedBytes === 14);

  check('search text finds key name', stepSearchText(good[0]!).includes('keya'));
  check('search text finds press', stepSearchText(good[0]!).includes('press'));
  check('formatDelay', formatDelay(8) === '8 ms' && formatDelay(1500) === '1.5 s');
}

function hex(v: number): string {
  return `0x${(v >>> 0).toString(16).toUpperCase().padStart(8, '0')}`;
}
function throws(fn: () => unknown): boolean {
  try {
    fn();
    return false;
  } catch {
    return true;
  }
}

// ── Profile history / diff (bead th0, src/profile-history.ts) ──────────

import {
  PROFILE_HISTORY_MAX,
  ProfileHistory,
  diffProfileStates,
  memoryProfileStorage,
  profileStateHash,
  sectionsInState,
  stateOfDoc,
  type ProfileState,
} from '../src/profile-history.ts';

{
  const stateA: ProfileState = {
    keymap: {
      '0': ['0x00000004', '0x00000005'],
      '1': ['0x00000000'],
    },
    light_colors: [
      { index: 0, r: 255, g: 0, b: 0 },
      { index: 1, r: 0, g: 0, b: 255 },
    ],
    light_data_hex: 'aabbcc',
    macro_hex: '0011',
    profile: { sleep_seconds: 30, light_mode: 1, hex: 'ffee' },
    power: { percent: 80, flags: 0 },
  };
  const stateB: ProfileState = {
    keymap: {
      '0': ['0x00000004', '0x00000022'], // position 2 changed
      '1': ['0x00000000'],
    },
    light_colors: [
      { index: 0, r: 255, g: 0, b: 0 },
      { index: 1, r: 0, g: 255, b: 255 }, // changed
      { index: 2, r: 1, g: 2, b: 3 }, // added
    ],
    light_data_hex: 'aabbcd', // last byte differs
    macro_hex: '0011', // identical
    profile: { sleep_seconds: 60, light_mode: 1, hex: 'ffee' }, // sleep changed
    power: { percent: 80, flags: 0 },
  };

  // stateOfDoc — schema-v1 envelope extraction.
  const docA = {
    schema: 1,
    devices: [{ protocol: 'khub916', profiles: [{ name: 'current', state: stateA }] }],
  };
  check('stateOfDoc extracts state', stateOfDoc(docA) === stateA);
  check('stateOfDoc rejects junk', stateOfDoc({ schema: 1 }) === null && stateOfDoc(null) === null);

  // profileStateHash — stable + sensitive.
  check('hash stable', profileStateHash(stateA) === profileStateHash(JSON.parse(JSON.stringify(stateA))));
  check('hash differs on change', profileStateHash(stateA) !== profileStateHash(stateB));

  const sections = sectionsInState(stateA);
  check('sectionsInState finds 5', sections.length === 5, `got ${sections.length}`);

  // diffProfileStates — identical states → all sections, zero lines.
  const same = diffProfileStates(stateA, stateA);
  check('diff identical → sections present', same.length === 5, `got ${same.length}`);
  check('diff identical → no lines', same.every((s) => s.lines.length === 0));

  // diffProfileStates — changed fields surface per section.
  const d = diffProfileStates(stateA, stateB);
  const byId = new Map(d.map((s) => [s.id, s]));
  const km = byId.get('keymap');
  check('diff keymap one line', km !== undefined && km.lines.length === 1, JSON.stringify(km?.lines));
  check(
    'diff keymap path+labels',
    km?.lines[0]?.path === 'key set 0 · position 2' &&
      km.lines[0].before.includes('0x00000005') &&
      km.lines[0].after.includes('0x00000022'),
    JSON.stringify(km?.lines[0]),
  );
  const col = byId.get('colours');
  check('diff colours two lines', col !== undefined && col.lines.length === 2, JSON.stringify(col?.lines));
  check(
    'diff colour hex',
    col?.lines.some((l) => l.path === 'colour 1' && l.before === '#0000FF' && l.after === '#00FFFF') === true &&
      col.lines.some((l) => l.path === 'colour 2' && l.before === '—' && l.after === '#010203') === true,
  );
  const light = byId.get('lighting');
  check('diff lighting one blob line', light !== undefined && light.lines.length === 1);
  check(
    'diff lighting note offset',
    light?.lines[0]?.note === 'first difference at byte 2',
    light?.lines[0]?.note,
  );
  const mac = byId.get('macros');
  check('diff macros unchanged → 0 lines', mac !== undefined && mac.lines.length === 0);
  const prof = byId.get('profile');
  check(
    'diff profile sleep+blob',
    prof !== undefined &&
      prof.lines.length === 1 &&
      prof.lines[0]?.path === 'sleep timer (seconds)' &&
      prof.lines[0].before === '30' &&
      prof.lines[0].after === '60',
    JSON.stringify(prof?.lines),
  );

  // diffProfileStates — null side = everything "added".
  const fromEmpty = diffProfileStates(null, stateA);
  check('diff null→state has lines', fromEmpty.every((s) => s.lines.length > 0));
  const toEmpty = diffProfileStates(stateA, null);
  check('diff state→null reverses', toEmpty.find((s) => s.id === 'keymap')?.lines[0]?.before.includes('0x00000004') === true);

  // ProfileHistory — bound, ordering, remove, persistence.
  const store = memoryProfileStorage();
  const hist = new ProfileHistory(store);
  check('history starts empty', hist.list().length === 0);
  for (let i = 0; i < PROFILE_HISTORY_MAX + 5; i++) {
    hist.add({
      id: `e${i}`,
      ts: new Date(2026, 0, 1, 0, i).toISOString(),
      name: `snap ${i}`,
      hash: `h${i}`,
      doc: { schema: 1, devices: [{ protocol: 'khub916', profiles: [{ name: 'current', state: { keymap: { '0': [`0x${i.toString(16).padStart(8, '0')}`] } } }] }] },
    });
  }
  check('history bounded to max', hist.list().length === PROFILE_HISTORY_MAX, `got ${hist.list().length}`);
  check('history newest first', hist.list()[0]?.id === `e${PROFILE_HISTORY_MAX + 4}`);
  check('history oldest dropped', hist.list()[hist.list().length - 1]?.id === 'e5', `got ${hist.list().at(-1)?.id}`);
  check('history get', hist.get(`e${PROFILE_HISTORY_MAX + 4}`)?.name === `snap ${PROFILE_HISTORY_MAX + 4}`);
  check('history remove', hist.remove(`e${PROFILE_HISTORY_MAX + 4}`) === true && hist.get(`e${PROFILE_HISTORY_MAX + 4}`) === null);
  // Persistence: a second store over the same storage sees the entries.
  const hist2 = new ProfileHistory(store);
  check('history persists', hist2.list().length === PROFILE_HISTORY_MAX - 1, `got ${hist2.list().length}`);
}

// ── PixelArt (port of crates/music/src/pixelart.rs) ───────────────────
{
  // Static text on a cells-mode canvas lights the right slots.
  const pa = new PixelArt({
    art: { kind: 'text', text: 'HI' },
    cols: 21,
    rows: 6,
    map: 'cells',
    color: { r: 1, g: 1, b: 1 },
  });
  pa.setSlots(126);
  const f1 = pa.frame(0.016);
  check('pixelart frame length', f1.length === 126 * 3, `got ${f1.length}`);
  const lit = Array.from({ length: 126 }, (_, i) =>
    f1[i * 3]! + f1[i * 3 + 1]! + f1[i * 3 + 2]! > 0.05,
  );
  check('pixelart static lights slots', lit.some(Boolean));
  check('pixelart lit slots in canvas range',
    lit.findIndex(Boolean) >= 0 && lit.findIndex(Boolean) < 126);

  // Keys mode over grid geometry still produces a full-length frame.
  const pk = new PixelArt({
    art: { kind: 'text', text: 'HELLO' },
    cols: 21,
    rows: 6,
    map: 'keys',
  });
  pk.setGeometry(gridGeometry(126));
  const fk = pk.frame(0.016);
  check('pixelart keys frame length', fk.length === 126 * 3);
  check('pixelart keys lights slots',
    Array.from({ length: 126 }, (_, i) => fk[i * 3]! + fk[i * 3 + 1]! + fk[i * 3 + 2]!).filter((v) => v > 0.05).length > 10);

  // Scroll-left marquee shows then blanks the board (repeat on).
  const ps = new PixelArt({
    art: { kind: 'text', text: 'HI' },
    cols: 21,
    rows: 6,
    map: 'cells',
    motion: 'scroll_left',
    speed: 30,
    repeat: true,
  });
  ps.setSlots(126);
  let sawLit = false;
  let sawDark = false;
  for (let i = 0; i < 300; i++) {
    const f = ps.frame(1 / 30);
    const any = Array.from({ length: 126 }, (_, k) => f[k * 3]! + f[k * 3 + 1]! + f[k * 3 + 2]!).some((v) => v > 0.05);
    sawLit ||= any;
    sawDark ||= !any;
  }
  check('pixelart scroll shows text', sawLit);
  check('pixelart scroll blanks between passes', sawDark);

  // Non-loop scroll parks dark.
  const pn = new PixelArt({
    art: { kind: 'text', text: 'HI' },
    cols: 21,
    rows: 6,
    map: 'cells',
    motion: 'scroll_left',
    speed: 60,
    repeat: false,
  });
  pn.setSlots(126);
  let lastLit = -1;
  for (let i = 0; i < 600; i++) {
    const f = pn.frame(1 / 30);
    lastLit = Array.from({ length: 126 }, (_, k) => f[k * 3]! + f[k * 3 + 1]! + f[k * 3 + 2]!).filter((v) => v > 0.05).length;
  }
  check('pixelart non-loop ends dark', lastLit === 0, `lit=${lastLit}`);

  // Empty art renders background only.
  const pe = new PixelArt({ art: { kind: 'text', text: '' } });
  pe.setSlots(10);
  const fe = pe.frame(0.016);
  check('pixelart empty art dark', fe.every((v) => v === 0));
}

console.log(failures === 0 ? '\nAll smoke checks passed.' : `\n${failures} check(s) failed.`);
process.exit(failures === 0 ? 0 : 1);
