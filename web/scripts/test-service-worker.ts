/**
 * Service-worker invariants (batch 11 / issue #42): build-stamped
 * cache, no unconditional skipWaiting, SKIP_WAITING message handling,
 * prune only own caches; page prompts + controllerchange reload;
 * build version shown in shell.
 */
import { readFileSync } from 'node:fs';
import assert from 'node:assert/strict';

const sw = readFileSync(new URL('../sw.js', import.meta.url), 'utf8');
assert.ok(sw.includes('__BUILD_VERSION__'), 'cache name is build-stamped');
assert.ok(sw.includes('omg-web-${BUILD}'), 'cache derives from build');
assert.ok(!/addEventListener\('install'[^}]*skipWaiting/.test(sw),
  'install must not skipWaiting unconditionally');
assert.ok(sw.includes("'SKIP_WAITING'"), 'handles SKIP_WAITING message');
assert.ok(sw.includes("startsWith('omg-web-')"), 'prunes only own caches');

const vite = readFileSync(new URL('../vite.config.ts', import.meta.url), 'utf8');
assert.ok(vite.includes('createHash'), 'build stamp is a content hash');
assert.ok(vite.includes('__BUILD_VERSION__'), 'defines build version');
assert.ok(vite.includes("fileName: 'sw.js'"), 'emits stamped sw.js');

const main = readFileSync(new URL('../src/main.ts', import.meta.url), 'utf8');
assert.ok(main.includes('controllerchange'), 'reloads on controllerchange');
assert.ok(main.includes('updatefound'), 'detects waiting worker');
assert.ok(main.includes('shell.updateAvailable'), 'prompts before reload');

const shell = readFileSync(new URL('../src/shell.ts', import.meta.url), 'utf8');
assert.ok(shell.includes('__BUILD_VERSION__'), 'shell shows build version');

console.log('test-service-worker: ok');
