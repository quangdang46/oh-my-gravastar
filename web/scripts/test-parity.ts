/**
 * Rust<->TS identity/catalog/layout parity (issue #27).
 *
 * Both sides assert against the shared fixture
 * `schemas/fixtures/identity-catalog-layout.json`: Rust tests in
 * `crates/hid/src/devices.rs` + `crates/proto-khub916/src/lib.rs`, this
 * script for the web tables (including the duplicated tables in
 * `core/device-model.ts`). A table change must update the fixture in
 * the same commit or one side fails.
 */
declare const process: { exit(code?: number): never };

import { readFileSync } from 'node:fs';
import { KHUB916_WIRED, KHUB916_WIRELESS, KHUB916_USAGE_PAGE_MIN } from '../src/hid.ts';
import { HE_VIDS, HE_PIDS, HE_USAGE_PAGE } from '../src/proto/he.ts';
import { MOUSE_VID, MOUSE_PIDS, MOUSE_USAGE_PAGE } from '../src/proto/mouse.ts';
import { CATALOG } from '../src/proto/khub916.ts';
import { MODEL_LAYOUT, LAYOUT_TABLES } from '../src/layout-tables.ts';
import {
  DEVICE_MODEL_TABLES,
  KHUB916_SCREEN_VID,
  KHUB916_SCREEN_PID,
} from '../src/core/device-model.ts';

let failures = 0;
function check(name: string, cond: unknown, extra = ''): void {
  if (cond) console.log(`  ok  ${name}`);
  else {
    failures++;
    console.error(`FAIL  ${name} ${extra}`);
  }
}
const eq = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

const fx = JSON.parse(
  readFileSync(new URL('../../schemas/fixtures/identity-catalog-layout.json', import.meta.url), 'utf8'),
);

// Identity tables — canonical web copies.
check('he vids', eq([...HE_VIDS], fx.he.vids));
check('he pids', eq([...HE_PIDS], fx.he.pids));
check('he usage page', HE_USAGE_PAGE === fx.he.usage_page);
check('mouse vid/pids/page', MOUSE_VID === fx.mouse.vid && eq([...MOUSE_PIDS], fx.mouse.pids) && MOUSE_USAGE_PAGE === fx.mouse.usage_page);
check('khub916 wired', eq(KHUB916_WIRED.map((p) => [...p]), fx.khub916.wired));
check('khub916 wireless', eq(KHUB916_WIRELESS.map((p) => [...p]), fx.khub916.wireless));
check('khub916 screen', eq([[KHUB916_SCREEN_VID, KHUB916_SCREEN_PID]], fx.khub916.screen));
check('khub916 usage page min', KHUB916_USAGE_PAGE_MIN === fx.khub916.usage_page_min);

// Duplicated tables in core/device-model.ts must not drift either.
const dm = DEVICE_MODEL_TABLES;
check('device-model khub916 wired', eq(dm.khub916Wired.map((p) => [...p]), fx.khub916.wired));
check('device-model khub916 wireless', eq(dm.khub916Wireless.map((p) => [...p]), fx.khub916.wireless));
check('device-model usage page min', dm.khub916UsagePageMin === fx.khub916.usage_page_min);
check('device-model he', eq([...dm.heVids], fx.he.vids) && eq([...dm.hePids], fx.he.pids) && dm.heUsagePage === fx.he.usage_page);
check('device-model mouse', dm.mouseVid === fx.mouse.vid && eq([...dm.mousePids], fx.mouse.pids) && dm.mouseUsagePage === fx.mouse.usage_page);

// Catalog.
check(
  'catalog entries',
  eq(
    CATALOG.map((e) => ({ model: e.model, name: e.name, uuid: e.uuidHex, key_type: e.keyType })),
    fx.catalog,
  ),
);

// Layout: model mapping covers exactly the catalog; every table has the
// pinned slot count / display count / pos sequence.
check('model_layout mapping', eq({ ...MODEL_LAYOUT }, fx.layout.model_layout));
check(
  'model_layout covers catalog models',
  eq(Object.keys(MODEL_LAYOUT).sort(), fx.catalog.map((e: { model: string }) => e.model).sort()),
);
for (const [id, want] of Object.entries(fx.layout.tables) as [string, { rows: number; display: number; pos: number[] }][]) {
  const rows = LAYOUT_TABLES[id];
  check(`layout ${id} exists`, rows !== undefined);
  if (!rows) continue;
  check(`layout ${id} rows=${fx.layout.slots}`, rows.length === want.rows && want.rows === fx.layout.slots);
  check(`layout ${id} display`, rows.filter((r) => r[5] === 1).length === want.display);
  check(`layout ${id} pos sequence`, eq(rows.map((r) => r[6]), want.pos));
}
check(
  'no extra layout tables',
  eq(Object.keys(LAYOUT_TABLES).sort(), Object.keys(fx.layout.tables).sort()),
);

if (failures) {
  console.error(`${failures} failure(s)`);
  process.exit(1);
}
console.log('test-parity: all ok');
