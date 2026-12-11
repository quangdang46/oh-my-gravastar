/**
 * Batch 8 web-safety tests (issues #35/#39): session serialization,
 * pre-confirm backup gate, rollback touched-incl-failed, snapshot
 * identity/version/prune/corrupt/cross-tab, profile-history cross-tab,
 * unknown lighting mode, opaque macro bind. All mocked — no device.
 */
declare const process: { exit(code?: number): never };

import { Khub916Session } from '../src/hid.ts';
import {
  SnapshotStore, memoryStorage, snapshotIdentity, validateSnapshot,
  SNAPSHOT_VERSION, type SnapshotSource,
} from '../src/safety/snapshots.ts';
import { captureRequiredBackup, touchedSectionsFromJournal, assertSessionStillCurrent } from '../src/safety/backup.ts';
import { runTransaction, type PlannedOp } from '../src/safety/transaction.ts';
import { restoreSnapshot } from '../src/safety/rollback.ts';
import { ProfileHistory, memoryProfileStorage, PROFILE_HISTORY_KEY } from '../src/profile-history.ts';
import { configToOps, type ConfigSession } from '../src/config-apply.ts';
import { parseSceneConfig } from '../src/lighting-scenes.ts';
import { executePlan, planFromOps, type AgentSession } from '../src/agent/index.ts';

let failures = 0;
function check(name: string, cond: unknown, extra = ''): void {
  if (cond) console.log(`  ok  ${name}`);
  else { failures++; console.error(`FAIL  ${name} ${extra}`); }
}
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

// ── fixtures ──────────────────────────────────────────────────────────
function profileRaw(mode = 2): Uint8Array {
  const raw = new Uint8Array(128);
  raw[9] = (mode >> 8) & 0xff; raw[10] = mode & 0xff;
  raw[20] = 0xff; raw[21] = 0xff;
  raw[126] = 0x5a; raw[127] = 0xa5;
  return raw;
}
const source = (over: Partial<SnapshotSource> = {}): SnapshotSource => ({
  keyValues: async () => new Array(126).fill(4),
  lightColorData: async () => new Uint8Array(483),
  customLightColors: async () => Array.from({ length: 126 }, () => ({ r: 0, g: 0, b: 0 })),
  profile: async () => ({ raw: profileRaw() }),
  macroRegion: async () => new Uint8Array(512),
  ...over,
});

// ── session serialization + timeout receive reuse ─────────────────────
{
  const events: string[] = [];
  let pending: ((dv: DataView) => void) | null = null;
  let lastPkt: Uint8Array | null = null;
  const device = {
    vendorId: 0x258a, productId: 0x010c,
    sendFeatureReport: async (_id: number, pkt: Uint8Array) => {
      events.push(`send:${pkt[0]}`); lastPkt = pkt.slice();
      const cmd = pkt[0]!;
      const payloadLen = cmd === 132 ? 128 : cmd === 138 ? 483 : 0;
      setTimeout(() => {
        if (!pending) return;
        const resp = new Uint8Array(7 + payloadLen);
        resp.set(lastPkt!.slice(0, 7), 0);
        if (cmd === 132) resp.set(profileRaw(), 7);
        const resolve = pending; pending = null;
        events.push(`recv:${cmd}`);
        resolve(new DataView(resp.buffer));
      }, cmd === 132 ? 30 : 0);
    },
    receiveFeatureReport: async () => new Promise<DataView>((r) => { pending = r; }),
  };
  const session = new Khub916Session(device as never, 6, { timeoutMs: 1000, writeSettleMs: 0 });
  const [prof, light] = await Promise.all([session.profile(), session.lightColorData()]);
  check('concurrent reads both resolve', prof.raw.length === 128 && light.length === 483);
  check('reads serialized send/recv/send/recv',
    events.join(',') === 'send:132,recv:132,send:138,recv:138', events.join(','));
}
{
  // Timeout must not leak a receive consumer that eats the next response.
  let sends = 0; let receives = 0;
  const device = {
    vendorId: 0x258a, productId: 0x010c,
    sendFeatureReport: async () => { sends++; },
    receiveFeatureReport: async () => {
      receives++;
      await sleep(25);
      const resp = new Uint8Array(7 + 128);
      // echo header of a profile query: cmd132 arg0 tag 0x80 0x00, byte3=1
      resp[0] = 132; resp[3] = 1; resp[5] = 0x80;
      resp.set(profileRaw(), 7);
      return new DataView(resp.buffer);
    },
  };
  const session = new Khub916Session(device as never, 6, { timeoutMs: 10, writeSettleMs: 0 });
  const prof = await session.profile();
  check('timeout retry reuses single receive', receives === 1 && sends >= 2, `sends=${sends} receives=${receives}`);
  check('timeout retry still gets response', prof.raw.length === 128);
}
{
  // Write + read-back must not interleave with a queued read.
  const cmds: number[] = [];
  let table = new Array(126).fill(4);
  let pending: ((dv: DataView) => void) | null = null;
  let lastPkt: Uint8Array | null = null;
  const device = {
    vendorId: 0x258a, productId: 0x010c,
    sendFeatureReport: async (_id: number, pkt: Uint8Array) => {
      cmds.push(pkt[0]!); lastPkt = pkt.slice();
      if (pkt[0] === 3) {
        table = Array.from({ length: 126 }, (_, i) => {
          const o = 7 + i * 4;
          return ((pkt[o]! << 24) | (pkt[o + 1]! << 16) | (pkt[o + 2]! << 8) | pkt[o + 3]!) >>> 0;
        });
        return;
      }
      setTimeout(() => {
        if (!pending) return;
        const cmd = lastPkt![0]!;
        const payloadLen = cmd === 131 ? 504 : cmd === 130 ? 9 : 128;
        const resp = new Uint8Array(7 + payloadLen);
        resp.set(lastPkt!.slice(0, 7), 0);
        if (cmd === 130) resp.set([0x03, 0, 0, 0, 0x01, 0x97, 0x01, 0x00, 0x00], 7);
        else if (cmd === 131) table.forEach((v, i) => {
          const o = 7 + i * 4;
          resp[o] = v >>> 24; resp[o + 1] = v >>> 16; resp[o + 2] = v >>> 8; resp[o + 3] = v;
        });
        else resp.set(profileRaw(), 7);
        const r = pending; pending = null; r(new DataView(resp.buffer));
      }, 0);
    },
    receiveFeatureReport: async () => new Promise<DataView>((r) => { pending = r; }),
  };
  const session = new Khub916Session(device as never, 6, { timeoutMs: 1000, writeSettleMs: 0 });
  const next = new Array(126).fill(4); next[0] = 30;
  await Promise.all([session.writeKeymap(0, 0, next), session.profile()]);
  check('write+readback before queued read', cmds.join(',') === '130,3,131,132', cmds.join(','));
}

// ── backup gate + touched incl. failed ────────────────────────────────
{
  const store = new SnapshotStore(memoryStorage());
  let threw = false;
  try {
    await captureRequiredBackup(source({ profile: async () => { throw new Error('boom'); } }),
      't', ['profile'], undefined, store);
  } catch (e) { threw = /backup incomplete/.test(String(e)); }
  check('partial backup refuses before confirm/write', threw);
  const ok = await captureRequiredBackup(
    source({ profile: async () => { throw new Error('boom'); } }), 't', ['keymap'], undefined, store);
  check('backup complete for required section passes', ok.sections.keymap !== undefined);

  const ops: PlannedOp[] = [
    { type: 'keymap_write', section: 'keymap', apply: async () => ({ verified: true }) },
    { type: 'light_write', section: 'lighting', apply: async () => { throw new Error('mid-write fail'); } },
    { type: 'macro_write', section: 'macro', apply: async () => ({ verified: true }) },
  ];
  const tx = await runTransaction(ops, { approve: () => true });
  const touched = touchedSectionsFromJournal(tx.journal, (e) => e.section as never);
  check('touched includes failed entered section', touched.join(',') === 'keymap,lighting', touched.join(','));
  const denied = await runTransaction(ops.slice(0, 1), { approve: () => false });
  check('approval refusal not touched',
    touchedSectionsFromJournal(denied.journal, (e) => e.section as never).length === 0);

  let recheckThrew = false;
  try { assertSessionStillCurrent({ a: 1 }, { session: { a: 1 } }); } catch { recheckThrew = true; }
  check('session change after confirm refused', recheckThrew);
  recheckThrew = false;
  const sess = { writesBlocked: true };
  try { assertSessionStillCurrent(sess, { session: sess }); } catch { recheckThrew = true; }
  check('writesBlocked after confirm refused', recheckThrew);
}

// ── snapshot identity / version / prune / corrupt / cross-tab ─────────
{
  const storage = memoryStorage();
  const store = new SnapshotStore(storage);
  const identity = snapshotIdentity({
    vid: 0x258a, pid: 0x010c, catalogModel: 'K1', catalogName: 'K1 Pro', uuid: 'secret-uuid-123',
  });
  const snap = await store.capture(source(), 'id-test', identity);
  check('snapshot version recorded', snap.version === SNAPSHOT_VERSION);
  check('identity fingerprint hashed', !!snap.identity?.fingerprint && snap.identity.fingerprint !== 'secret-uuid-123');
  const rawStored = storage.getItem(`omg.snap.${snap.id}`) ?? '';
  check('raw UUID never stored', !rawStored.includes('secret-uuid-123'));
  check('validate rejects raw uuid identity',
    validateSnapshot({ ...snap, identity: { uuid: 'x' } }) === null);
  check('validate rejects future version', validateSnapshot({ ...snap, version: 99 }) === null);
  check('validate rejects tampered short profile',
    validateSnapshot({ ...snap, sections: { profile: 'aabb' } }) === null);

  // prune on capture
  let lastId = '';
  for (let i = 0; i < 22; i++) lastId = (await store.capture(source(), `p${i}`)).id;
  const listed = store.list();
  check('prune on capture bounds store', listed.length <= 20, `n=${listed.length}`);
  check('newest snapshot kept', listed.some((m) => m.id === lastId));

  // corrupt index quarantined + recovered
  const storage2 = memoryStorage();
  const a = new SnapshotStore(storage2);
  const s1 = await a.capture(source(), 'keep-me');
  storage2.setItem('omg.snap.index', '{corrupt');
  const b = new SnapshotStore(storage2);
  check('corrupt index recovers snapshots', b.list().some((m) => m.id === s1.id));
  let quarantined = false;
  for (let i = 0; i < (storage2.length ?? 0); i++) {
    if ((storage2.key?.(i) ?? '').includes('.corrupt-')) quarantined = true;
  }
  check('corrupt index quarantined', quarantined);

  // corrupt entry quarantined
  const storage3 = memoryStorage();
  const c = new SnapshotStore(storage3);
  const s2 = await c.capture(source(), 'tamper');
  const tampered = JSON.parse(storage3.getItem(`omg.snap.${s2.id}`)!);
  tampered.sections.profile = 'aabb';
  storage3.setItem(`omg.snap.${s2.id}`, JSON.stringify(tampered));
  check('corrupt entry get returns null', c.get(s2.id) === null);
  check('corrupt entry removed from list', c.list().length === 0);

  // cross-tab capture merge
  const storage4 = memoryStorage();
  const tabA = new SnapshotStore(storage4);
  const tabB = new SnapshotStore(storage4);
  await tabA.capture(source(), 'A');
  await tabB.capture(source(), 'B');
  check('cross-tab captures both kept', tabA.list().length === 2, `n=${tabA.list().length}`);

  // restore different model refuses; override warns; diff unit warns
  const storage5 = memoryStorage();
  const store5 = new SnapshotStore(storage5);
  const snap5 = await store5.capture(source(), 'model-a',
    snapshotIdentity({ vid: 1, pid: 2, catalogModel: 'A', uuid: 'u1' }));
  let writes = 0;
  const writer = { writeProfile: async () => { writes++; return { verified: true }; } };
  let refused = false;
  try {
    await restoreSnapshot(store5, snap5.id, {
      writer, approve: () => true, sections: ['profile'],
      identity: snapshotIdentity({ vid: 1, pid: 2, catalogModel: 'B', uuid: 'u1' }),
    });
  } catch { refused = true; }
  check('different-model restore refused, zero writes', refused && writes === 0);
  const overridden = await restoreSnapshot(store5, snap5.id, {
    writer, approve: () => true, sections: ['profile'], allowDifferentModel: true,
    identity: snapshotIdentity({ vid: 1, pid: 2, catalogModel: 'B', uuid: 'u1' }),
  });
  check('different-model override warns + writes',
    writes === 1 && (overridden.warnings ?? []).some((w) => /overridden/.test(w)));
  const diffUnit = await restoreSnapshot(store5, snap5.id, {
    writer, approve: () => true, sections: ['profile'],
    identity: snapshotIdentity({ vid: 1, pid: 2, catalogModel: 'A', uuid: 'u2' }),
  });
  check('same-model different unit warns',
    (diffUnit.warnings ?? []).some((w) => /different unit/.test(w)));
}

// ── profile-history cross-tab + corrupt ───────────────────────────────
{
  const storage = memoryProfileStorage();
  const entry = (id: string) => ({ id, ts: new Date().toISOString(), name: id, hash: id, doc: {} });
  const tabA = new ProfileHistory(storage);
  const tabB = new ProfileHistory(storage);
  tabA.add(entry('a'));
  tabB.add(entry('b'));
  check('profile-history cross-tab merge', tabA.list().length === 2);
  tabA.remove('a');
  check('profile-history cross-tab remove', tabB.list().map((e) => e.id).join(',') === 'b');
  storage.setItem(PROFILE_HISTORY_KEY, '{nope');
  check('corrupt profile-history lists empty', tabA.list().length === 0);
  tabA.add(entry('c'));
  check('profile-history recovers after corrupt', tabA.list().length === 1);
}

// ── unknown lighting mode + opaque macro bind ─────────────────────────
function configSession(mode: number, keymapFill = 4): { session: ConfigSession; writes: string[] } {
  const writes: string[] = [];
  const rec = (n: string) => async () => { writes.push(n); return { verified: true }; };
  return {
    writes,
    session: {
      keyValues: async () => new Array(126).fill(keymapFill),
      writeKeymap: rec('writeKeymap'),
      macroRegion: async () => new Uint8Array(512),
      writeMacroRegion: rec('writeMacroRegion'),
      profile: async () => ({ raw: profileRaw(mode) }),
      writeProfile: rec('writeProfile'),
      lightColorData: async () => new Uint8Array(483),
      customLightColors: async () => Array.from({ length: 126 }, () => ({ r: 0, g: 0, b: 0 })),
      writeCustomLightColors: rec('writeCustomLightColors'),
      writeLightData: rec('writeLightData'),
      advKeyConfig: async () => new Uint8Array(512),
      writeKeyConfiguration: rec('writeKeyConfiguration'),
      writeAdvKeyConfig: rec('writeAdvKeyConfig'),
    },
  };
}
const doc = (sections: Record<string, unknown>) => ({
  schema_version: 1, device: { protocol: 'khub916', vid: 0x258a, pid: 0x010c }, ...sections,
});
{
  const { session, writes } = configSession(2);
  const ops = configToOps(doc({ lighting: { mode: 999 } }), session);
  let threw = false;
  try { await ops[0]!.apply(); } catch { threw = true; }
  check('config-apply rejects desired unknown mode, zero writes', threw && writes.length === 0);
}
{
  // Unknown current mode 14 (absent from LIGHT_MODES, still decodable): speed edit refused.
  const { session, writes } = configSession(14);
  const ops = configToOps(doc({ lighting: { speed: 5 } }), session);
  let threw = false;
  try { await ops[0]!.apply(); } catch { threw = true; }
  check('config-apply refuses editing unknown current mode', threw && writes.length === 0);
}
{
  // Keys-only change keeps unknown mode unchanged: no profile rewrite.
  const { session, writes } = configSession(14);
  const colors = Array.from({ length: 126 }, () => '#ff0000');
  const ops = configToOps(doc({ lighting: { keys: { colors } } }), session);
  await ops[0]!.apply();
  check('keys-only keeps unknown mode, profile not rewritten',
    writes.includes('writeCustomLightColors') && !writes.includes('writeProfile'), writes.join(','));
}
{
  let threw = false;
  try { parseSceneConfig({ schema: 1, mode: 999, speed: 0, brightness: 0 }); } catch { threw = true; }
  check('scene parse rejects unknown mode', threw);
}
{
  // Macro bind onto opaque slot refused before region/keymap writes.
  const { session, writes } = configSession(2, 0x08030100);
  const ops = configToOps(doc({
    macros: [{
      index: 'next', steps: [{ action: 'down', key: 'KeyA' }],
      bind: { layer: 0, system: 0, key: 5, macro_type: 1, loop_count: 1 },
    }],
  }), session);
  let threw = false;
  try { await ops[0]!.apply(); } catch { threw = true; }
  check('macro bind refuses opaque slot, zero writes', threw && writes.length === 0, writes.join(','));
}
{
  // Executor set_light with undecodable profile aborts, no default 0.
  const writes: string[] = [];
  const session = {
    profile: async () => ({ raw: new Uint8Array(128), lightMode: 0, sleepSeconds: 0 }),
    lightColorData: async () => new Uint8Array(483),
    writeProfile: async () => { writes.push('writeProfile'); return { verified: true }; },
    writeLightData: async () => { writes.push('writeLightData'); return { verified: true }; },
    writeCustomLightColors: async () => { writes.push('writeCustomLightColors'); return { verified: true }; },
  } as unknown as AgentSession;
  const plan = planFromOps(
    [{ op: 'set_light', device_selector: 'auto', config: { speed: 5 } }], undefined);
  const res = await executePlan(plan, { session, approve: () => true });
  check('executor set_light undecodable profile aborts, zero writes',
    !res.ok && writes.length === 0, res.errors.join(';'));
}

// ── unknown-model write gate ──────────────────────────────────────────
{
  const cmds: number[] = [];
  let pending: ((dv: DataView) => void) | null = null;
  let lastPkt: Uint8Array | null = null;
  const device = {
    vendorId: 0x258a, productId: 0x010c,
    sendFeatureReport: async (_id: number, pkt: Uint8Array) => {
      cmds.push(pkt[0]!); lastPkt = pkt.slice();
      if (pkt[0] === 8 || pkt[0] === 4) return; // fire-and-forget writes
      setTimeout(() => {
        if (!pending) return;
        const cmd = lastPkt![0]!;
        const resp = new Uint8Array(7 + (cmd === 130 ? 9 : 128));
        resp.set(lastPkt!.slice(0, 7), 0);
        if (cmd === 130) resp.set([0xde, 0xad, 0xbe, 0xef, 0, 1, 1, 0, 0], 7);
        else resp.set(profileRaw(), 7);
        const r = pending; pending = null; r(new DataView(resp.buffer));
      }, 0);
    },
    receiveFeatureReport: async () => new Promise<DataView>((r) => { pending = r; }),
  };
  const session = new Khub916Session(device as never, 6, { timeoutMs: 1000, writeSettleMs: 0 });
  let threw = '';
  try { await session.writeProfile(profileRaw()); } catch (e) { threw = e instanceof Error ? e.message : String(e); }
  check('unknown UUID write refused, zero write packets',
    threw.includes('not in the 16-entry') && cmds.join(',') === '130', `${threw} cmds=${cmds}`);
  check('unknownModelBlocked reported', session.unknownModelBlocked === true);
  // Reads still work on unknown model.
  const prof = await session.profile();
  check('unknown UUID reads still work', prof.raw.length === 128);
  // Explicit override allows the write; identity not re-read.
  session.allowUnknownModel = true;
  await session.writeProfile(profileRaw());
  check('allowUnknownModel override writes', cmds.includes(4), cmds.join(','));
}

if (failures > 0) { console.error(`\n${failures} batch8 check(s) FAILED`); process.exit(1); }
console.log('\nall web-safety batch8 checks passed');
