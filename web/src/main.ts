/**
 * oh-my-gravastar web UI — khub916 wired configurator shell.
 *
 * Vendor-clone layout (docs/research/khub-webapp/MainLayout): collapsible
 * sidebar + topbar + routed pages. Writes go through the safety layer
 * (confirm dialog + snapshot + read-back verify); capability gating in
 * `core/` hides features the connected hardware does not support.
 */

import { mountShell } from './shell.ts';

const app = document.getElementById('app');
if (!app) throw new Error('missing #app');
mountShell(app);

if ('serviceWorker' in navigator && import.meta.env.PROD) {
  navigator.serviceWorker.register('./sw.js').catch(() => {
    /* offline cache is best-effort */
  });
}
