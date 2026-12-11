/**
 * Batch-5 part B: whole-table RMW trustworthy-base regressions.
 * Mock short/garbled reads must abort apply paths with ZERO write calls;
 * system keymap args 4–7 must be skipped with an explicit report, never
 * written; malformed macro regions and short adv blobs fail closed.
 *
 *   node scripts/test-rmw-trust.ts
 */

declare const process: { exit(code?: number): never };

import { executePlan, planFromOps, type AgentSession } from '../src/agent/index.ts';
import { configSemanticErrors, configToOps, type ConfigSession } from '../src/config-apply.ts';
import { planProfileImport } from '../src/profile-import.ts';
import { Khub916Session } from '../src/hid.ts';
import { buildMacroRegion, padMacroRegion } from '../src/proto/macro916.ts';
import type { WriteOutcomeLike } from '../src/safety/transaction.ts';

let failures = 0;
function check(name: string, cond: unknown, extra = ''): void {
  if (cond) console.log(`  ok  ${name}`);
  else {
    failures++;
    console.error(`FAIL  ${name} ${extra}`);
  }
}
function section(title: string): void {
  console.log(`\n== ${title}`);
}

const TABLE = Array.from({ length: 126 }, () => 4);
const SHORT = TABLE.slice(0, 60);

function agentSession(over: Partial<AgentSession> = {}): {
  session: AgentSession;
  writes: string[];
} {
  const writes: string[] = [];
  const rec =
    (name: string) =>
    (..._args: unknown[]) => {
      writes.push(name);
      return Promise.resolve<WriteOutcomeLike>({ verified: true });
    };
  const session: AgentSession = {
    keyValues: async () => TABLE.slice(),
    customLightColors: async () =>
      Array.from({ length: 126 }, () => ({ r: 0, g: 0, b: 0 })),
    lightColorData: async () => new Uint8Array(483),
    profile: async () => ({ raw: new Uint8Array(128), lightMode: 0, sleepSeconds: 0 }) as never,
    macroRegion: async () => new Uint8Array(512),
    advKeyConfig: async () => new Uint8Array(512),
    keyConfiguration: async () => TABLE.slice(),
    writeKeymap: rec('writeKeymap') as AgentSession['writeKeymap'],
    writeKeyConfiguration: rec('writeKeyConfiguration') as AgentSession['writeKeyConfiguration'],
    writeProfile: rec('writeProfile') as AgentSession['writeProfile'],
    writeLightData: rec('writeLightData') as AgentSession['writeLightData'],
    writeCustomLightColors: rec('writeCustomLightColors') as AgentSession['writeCustomLightColors'],
    writeMacroRegion: rec('writeMacroRegion') as AgentSession['writeMacroRegion'],
    writeAdvKeyConfig: rec('writeAdvKeyConfig') as AgentSession['writeAdvKeyConfig'],
    ...over,
  };
  return { session, writes };
}

async function runOp(op: Record<string, unknown>, over: Partial<AgentSession> = {}) {
  const { session, writes } = agentSession(over);
  const plan = planFromOps([{ device_selector: 'auto', ...op } as never]);
  const res = await executePlan(plan, { session, approve: () => true });
  return { res, writes };
}

section('executor — short/garbled bases abort with zero writes');
{
  const { res, writes } = await runOp(
    { op: 'set_keymap', layer: 0, entries: [{ index: 3, value: 30 }] },
    { keyValues: async () => SHORT.slice() },
  );
  check('short keymap base: no writes', writes.length === 0, writes.join(','));
  check('short keymap base: plan failed', res.ok === false);
}
{
  // Sibling cross-check: arg 0 = 126, arg 1 = 127.
  const { writes } = await runOp(
    { op: 'set_keymap', layer: 0, entries: [{ index: 3, value: 30 }] },
    { keyValues: async (arg: number) => (arg === 0 ? TABLE.slice() : [...TABLE, 0]) },
  );
  check('sibling length mismatch: no writes', writes.length === 0, writes.join(','));
}
{
  const { res, writes } = await runOp({
    op: 'set_keymap',
    layer: 0,
    system: 1,
    entries: [{ index: 3, value: 30 }],
  });
  check('system arg set_keymap: no writes', writes.length === 0, writes.join(','));
  check(
    'system arg set_keymap: rejected with reason',
    res.ok === false &&
      [...res.errors, ...res.validation.errors, res.failed ?? ''].some((e) =>
        e.includes('system'),
      ),
    `${res.errors.join(';')} ${res.failed ?? ''}`,
  );
}
{
  // Patch index past the guarded base must not zero-grow the table.
  const { writes } = await runOp({
    op: 'set_keymap',
    layer: 0,
    entries: [{ index: 127, value: 30 }],
  });
  check('patch past base: no writes (no zero-grow)', writes.length === 0, writes.join(','));
}
{
  const garbled = new Uint8Array(512).fill(9);
  const { writes } = await runOp(
    {
      op: 'set_macro',
      name: 'x',
      steps: [{ action: 'down', key: 'KeyA', delay_ms: 0 }],
      bind_key: 5,
    },
    { macroRegion: async () => garbled },
  );
  check('malformed macro region: no writes', writes.length === 0, writes.join(','));
}
{
  const { writes } = await runOp(
    { op: 'set_macro', name: 'x', steps: [{ action: 'down', key: 'KeyA', delay_ms: 0 }] },
    { macroRegion: async () => padMacroRegion(buildMacroRegion([])).subarray(0, 100) },
  );
  check('short macro region: no writes', writes.length === 0, writes.join(','));
}
{
  const { writes } = await runOp(
    { op: 'set_adv', mode: 'mt', key: 3, tap: 4, hold: 30 },
    { advKeyConfig: async () => new Uint8Array(100) },
  );
  check('short adv blob: no writes', writes.length === 0, writes.join(','));
}
{
  const { writes } = await runOp(
    { op: 'set_light', config: { keys: { entries: [{ index: 1, color: '#ff0000' }] } } },
    { customLightColors: async () => Array.from({ length: 60 }, () => ({ r: 0, g: 0, b: 0 })) },
  );
  check('short colour table: no writes (no zero-pad)', writes.length === 0, writes.join(','));
}

section('config-apply — short/system/malformed abort with zero writes');
function configSession(over: Partial<ConfigSession> = {}): {
  session: ConfigSession;
  writes: string[];
} {
  const writes: string[] = [];
  const session: ConfigSession = {
    keyValues: async () => TABLE.slice(),
    writeKeymap: async () => {
      writes.push('writeKeymap');
      return { verified: true };
    },
    macroRegion: async () => new Uint8Array(512),
    writeMacroRegion: async () => {
      writes.push('writeMacroRegion');
      return { verified: true };
    },
    profile: async () => ({ raw: new Uint8Array(128) }),
    writeProfile: async () => {
      writes.push('writeProfile');
      return { verified: true };
    },
    lightColorData: async () => new Uint8Array(483),
    customLightColors: async () =>
      Array.from({ length: 126 }, () => ({ r: 0, g: 0, b: 0 })),
    writeCustomLightColors: async () => {
      writes.push('writeCustomLightColors');
      return { verified: true };
    },
    writeLightData: async () => {
      writes.push('writeLightData');
      return { verified: true };
    },
    advKeyConfig: async () => new Uint8Array(512),
    writeKeyConfiguration: async () => {
      writes.push('writeKeyConfiguration');
      return { verified: true };
    },
    writeAdvKeyConfig: async () => {
      writes.push('writeAdvKeyConfig');
      return { verified: true };
    },
    ...over,
  };
  return { session, writes };
}
function doc(extra: Record<string, unknown>): Record<string, unknown> {
  return {
    schema_version: 1,
    device: { protocol: 'khub916', vid: 9610, pid: 268 },
    ...extra,
  };
}
async function applyDoc(
  d: Record<string, unknown>,
  over: Partial<ConfigSession> = {},
): Promise<{ writes: string[]; error: string }> {
  const { session, writes } = configSession(over);
  let error = '';
  try {
    for (const op of configToOps(d, session)) await op.apply();
  } catch (e) {
    error = e instanceof Error ? e.message : String(e);
  }
  return { writes, error };
}
{
  const { writes, error } = await applyDoc(
    doc({ keymap: { mode: 'patch', layer: 0, system: 0, entries: [{ index: 1, value: '0x1' }] } }),
    { keyValues: async () => SHORT.slice() },
  );
  check('config patch short base: no writes', writes.length === 0 && error.includes('126'), error);
}
{
  const d = doc({
    keymap: { mode: 'patch', layer: 0, system: 1, entries: [{ index: 1, value: '0x1' }] },
  });
  check(
    'config system keymap: semantic error',
    configSemanticErrors(d).some((e) => e.includes('system')),
  );
  const { writes } = await applyDoc(d);
  check('config system keymap: no writes', writes.length === 0, writes.join(','));
}
{
  const { writes } = await applyDoc(
    doc({ macros: [{ index: 'next', name: 'x', steps: [{ action: 'down', key: 'KeyA' }] }] }),
    { macroRegion: async () => new Uint8Array(512).fill(9) },
  );
  check('config malformed macro: no writes', writes.length === 0, writes.join(','));
}
{
  const d = doc({
    macros: [
      {
        index: 'next',
        name: 'x',
        steps: [{ action: 'down', key: 'KeyA' }],
        bind: { layer: 0, system: 1, key: 2, macro_type: 1, loop_count: 1 },
      },
    ],
  });
  check(
    'config macro bind system: semantic error',
    configSemanticErrors(d).some((e) => e.includes('system')),
  );
  const { writes } = await applyDoc(d);
  check('config macro bind system: no writes', writes.length === 0, writes.join(','));
}

section('profile import — system/short keymap sets skipped, zero writes');
{
  const writes: string[] = [];
  const table = (head: number) =>
    Array.from({ length: 126 }, (_, i) =>
      `0x${(i === 0 ? head : 0).toString(16).padStart(8, '0')}`,
    );
  const state = {
    keymap: { '4': table(1), '7': table(2) },
    macro_hex: '09090909',
  };
  const docIn = {
    schema: 1,
    devices: [
      {
        protocol: 'khub916',
        vid: 0x258a,
        pid: 0x010c,
        model: 'GravaStar Mercury K1 PRO',
        profiles: [{ name: 'current', state }],
      },
    ],
  };
  const p = planProfileImport(docIn, 'x.json', {
    device: {
      vendorId: 0x258a,
      productId: 0x010c,
      productName: 'Gaming Keyboard',
      usagePage: 0xff00,
      usage: 0,
      uuid: '0x030000000197',
      catalogModel: '916_K1_PRO',
      catalogName: 'GravaStar Mercury K1 PRO',
      screenSize: 0,
    },
    writer: {
      writeKeymap: async () => {
        writes.push('writeKeymap');
        return { verified: true };
      },
      writeMacroRegion: async () => {
        writes.push('writeMacroRegion');
        return { verified: true };
      },
    },
  });
  for (const s of p.sections) await s.apply();
  check('only system args + garbled macro: zero writes', writes.length === 0, writes.join(','));
  check(
    'skip report names args 4 and 7 and macro',
    p.skipped.some((n) => n.includes('key set 4')) &&
      p.skipped.some((n) => n.includes('key set 7')) &&
      p.skipped.some((n) => n.includes('macro')),
    p.skipped.join(' | '),
  );
}

section('hid session — packet-level refusal + exact verify');
{
  const sent: Uint8Array[] = [];
  const device = {
    sendFeatureReport: async (_id: number, pkt: Uint8Array) => {
      sent.push(pkt.slice());
    },
    receiveFeatureReport: async () => {
      const last = sent[sent.length - 1]!;
      if (last[0] === 130) {
        // Write-gate identity: catalog-known K1 Pro UUID.
        const resp = new Uint8Array(7 + 9);
        resp.set(last.subarray(0, 7));
        resp.set([0x03, 0, 0, 0, 0x01, 0x97, 0x01, 0x00, 0x00], 7);
        return new DataView(resp.buffer);
      }
      // Echo the last request header + a SHORT keymap payload (60 slots).
      const resp = new Uint8Array(7 + 60 * 4);
      resp.set(last.subarray(0, 7));
      return new DataView(resp.buffer);
    },
  };
  const session = new Khub916Session(device as never, 6);
  let threw = '';
  try {
    await session.writeKeymap(0, 1, TABLE);
  } catch (e) {
    threw = e instanceof Error ? e.message : String(e);
  }
  check('writeKeymap system arg: zero packets', sent.length === 0 && threw.includes('skipped'), threw);
  threw = '';
  try {
    await session.writeKeymap(0, 0, SHORT);
  } catch (e) {
    threw = e instanceof Error ? e.message : String(e);
  }
  check('writeKeymap short table: zero packets', sent.length === 0 && threw.includes('126'), threw);
  threw = '';
  try {
    await session.writeMacroRegion(new Uint8Array(512).fill(9));
  } catch (e) {
    threw = e instanceof Error ? e.message : String(e);
  }
  check('writeMacroRegion malformed: zero packets', sent.length === 0 && threw.includes('macro'), threw);
  threw = '';
  try {
    await session.writeAdvKeyConfig(new Uint8Array(100));
  } catch (e) {
    threw = e instanceof Error ? e.message : String(e);
  }
  check('writeAdvKeyConfig short blob: zero packets', sent.length === 0, threw);
  // Valid table, short read-back: verify must fail, not zero-pad-match.
  threw = '';
  try {
    await session.writeKeymap(0, 0, TABLE);
  } catch (e) {
    threw = e instanceof Error ? e.message : String(e);
  }
  check(
    'writeKeymap short read-back fails verify',
    sent.length === 3 && threw.includes('504'), // identity query + write packet + verify query
    threw,
  );
}

if (failures > 0) {
  console.error(`\n${failures} check(s) failed`);
  process.exit(1);
}
console.log('\nall rmw-trust checks passed');
