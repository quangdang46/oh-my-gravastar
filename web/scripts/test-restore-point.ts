/**
 * Batch 9 web tests (issue #37): cmd-8 pacing floor >=34 ms (<=30 fps)
 * enforced in the HID layer, and the persisted restore point
 * save/load/validate/clear contract. All mocked — no device.
 */
declare const process: { exit(code?: number): never };

import { Khub916Session } from '../src/hid.ts';
import { GIF_FRAME_PERIOD_MS } from '../src/proto/music.ts';
import {
  clearRestorePoint,
  loadRestorePoint,
  saveRestorePoint,
  RESTORE_POINT_KEY,
  type KeyValueStorage,
} from '../src/restore-point.ts';

let failures = 0;
function check(name: string, cond: unknown, extra = ''): void {
  if (cond) console.log(`  ok  ${name}`);
  else {
    failures++;
    console.error(`FAIL  ${name} ${extra}`);
  }
}

function memoryStorage(): KeyValueStorage & { map: Map<string, string> } {
  const map = new Map<string, string>();
  return {
    map,
    getItem: (k) => map.get(k) ?? null,
    setItem: (k, v) => void map.set(k, v),
    removeItem: (k) => void map.delete(k),
  };
}

function profileRaw(): Uint8Array {
  const raw = new Uint8Array(128);
  raw[126] = 0x5a;
  raw[127] = 0xa5;
  return raw;
}

// ── pacing constant ───────────────────────────────────────────────────
check('GIF_FRAME_PERIOD_MS >= 34 (<=30 fps)', GIF_FRAME_PERIOD_MS >= 34);

// ── HID layer enforces start-to-start pacing ──────────────────────────
{
  const sends: number[] = [];
  const device = {
    vendorId: 0x258a,
    productId: 0x010c,
    sendFeatureReport: async (_reportId: number, data: Uint8Array) => {
      // Only cmd-8 frames count toward pacing; the unknown-model gate
      // first sends a device-info query (cmd 0x82).
      if (data[0] === 8) sends.push(performance.now());
    },
    receiveFeatureReport: async () => {
      // Device-info reply: echo header + known K1 Pro UUID (live fixture).
      const buf = new Uint8Array(520);
      buf.set([0x82, 0x01, 0x00, 0x01, 0x00, 0x0a, 0x00], 0);
      buf.set([0x03, 0x00, 0x00, 0x00, 0x01, 0x97, 0x01, 0x00, 0x00], 7);
      return new DataView(buf.buffer);
    },
  };
  const session = new Khub916Session(device as never, 6);
  const frame = new Uint8Array(378);
  // Fire three frames back-to-back with no caller pacing.
  await Promise.all([
    session.writeGifFrame(frame),
    session.writeGifFrame(frame),
    session.writeGifFrame(frame),
  ]);
  check('three frames sent', sends.length === 3);
  const gaps = [sends[1] - sends[0], sends[2] - sends[1]];
  check(
    'start-to-start gaps >= 33 ms (timer slop)',
    gaps.every((g) => g >= 33),
    `gaps=${gaps.map((g) => g.toFixed(1)).join(',')}`,
  );
}

// ── restore point roundtrip ───────────────────────────────────────────
{
  const storage = memoryStorage();
  const point = {
    vid: 0x258a,
    pid: 0x010c,
    savedAt: 1700000000000,
    profile: profileRaw(),
    lightData: new Uint8Array(483).fill(7),
  };
  check('save ok', saveRestorePoint(point, storage));
  const loaded = loadRestorePoint(storage);
  check('load roundtrip identity', loaded?.vid === 0x258a && loaded?.pid === 0x010c);
  check(
    'load roundtrip bytes',
    loaded !== null &&
      loaded.profile.length === 128 &&
      loaded.profile[126] === 0x5a &&
      loaded.lightData.length === 483 &&
      loaded.lightData[0] === 7,
  );
  clearRestorePoint(storage);
  check('clear removes', loadRestorePoint(storage) === null);
}

// ── fail-closed validation ────────────────────────────────────────────
{
  const storage = memoryStorage();
  const bad = {
    vid: 0x258a,
    pid: 0x010c,
    savedAt: 1,
    profile: new Uint8Array(128), // no 5A A5 marker
    lightData: new Uint8Array(483),
  };
  check('save rejects marker-less profile', !saveRestorePoint(bad, storage));
  check(
    'save rejects short light data',
    !saveRestorePoint({ ...bad, profile: profileRaw(), lightData: new Uint8Array(10) }, storage),
  );
  // Corrupt stored record is removed, reported absent.
  storage.setItem(RESTORE_POINT_KEY, '{"version":1,"vid":"x"}');
  check('corrupt record loads as null', loadRestorePoint(storage) === null);
  check('corrupt record removed', !storage.map.has(RESTORE_POINT_KEY));
  storage.setItem(RESTORE_POINT_KEY, 'not json');
  check('non-JSON loads as null', loadRestorePoint(storage) === null);
}

if (failures) {
  console.error(`${failures} failure(s)`);
  process.exit(1);
}
console.log('test-restore-point: all ok');
