import { createHash } from 'node:crypto';
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { defineConfig, type Plugin } from 'vite';

// Build stamp: package version + content hash of the web sources, so
// every deploy changes the service-worker cache name (update prompt)
// and the version shown in the shell. Deterministic for identical
// sources — no timestamp churn.
function buildVersion(): string {
  const pkg = JSON.parse(readFileSync('package.json', 'utf8')) as { version: string };
  const hash = createHash('sha256');
  const walk = (dir: string): void => {
    for (const name of readdirSync(dir).sort()) {
      const p = join(dir, name);
      if (statSync(p).isDirectory()) walk(p);
      else hash.update(p).update(readFileSync(p));
    }
  };
  walk('src');
  hash.update(readFileSync('index.html'));
  hash.update(readFileSync('sw.js'));
  return `${pkg.version}+${hash.digest('hex').slice(0, 8)}`;
}

const BUILD_VERSION = buildVersion();

// Emit dist/sw.js from the sw.js template with the build stamp.
function serviceWorkerPlugin(): Plugin {
  return {
    name: 'omg-service-worker',
    generateBundle() {
      const source = readFileSync('sw.js', 'utf8').replaceAll(
        '__BUILD_VERSION__',
        BUILD_VERSION,
      );
      this.emitFile({ type: 'asset', fileName: 'sw.js', source });
    },
  };
}

// Relative base so the built PWA also works from any static host / subpath.
export default defineConfig({
  base: './',
  define: {
    __BUILD_VERSION__: JSON.stringify(BUILD_VERSION),
  },
  plugins: [serviceWorkerPlugin()],
  build: {
    target: 'es2022',
    outDir: 'dist',
  },
});
