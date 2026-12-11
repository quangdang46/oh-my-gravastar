/**
 * oh-my-gravastar web UI — khub916 wired configurator shell.
 *
 * Vendor-clone layout (docs/research/khub-webapp/MainLayout): collapsible
 * sidebar + topbar + routed pages. Writes go through the safety layer
 * (confirm dialog + snapshot + read-back verify); capability gating in
 * `core/` hides features the connected hardware does not support.
 */

import { mountShell } from './shell.ts';
import { t } from './i18n/index.ts';

const app = document.getElementById('app');
if (!app) throw new Error('missing #app');
mountShell(app);

// Service worker: build-stamped cache (vite.config.ts). A new worker
// waits instead of activating mid-session; we prompt, and only on
// accept post SKIP_WAITING — controllerchange then reloads once.
if ('serviceWorker' in navigator && import.meta.env.PROD) {
  const hadController = !!navigator.serviceWorker.controller;
  let reloading = false;
  navigator.serviceWorker.addEventListener('controllerchange', () => {
    // First install claims the page too — that is not an update.
    if (!hadController || reloading) return;
    reloading = true;
    window.location.reload();
  });
  const promptUpdate = (worker: ServiceWorker): void => {
    if (document.querySelector('.update-banner')) return;
    const banner = document.createElement('div');
    banner.className = 'update-banner';
    banner.setAttribute('role', 'status');
    const text = document.createElement('span');
    text.textContent = `${t('shell.updateAvailable')} (${__BUILD_VERSION__})`;
    const reloadBtn = document.createElement('button');
    reloadBtn.type = 'button';
    reloadBtn.className = 'primary';
    reloadBtn.textContent = t('shell.updateReload');
    reloadBtn.addEventListener('click', () => {
      worker.postMessage({ type: 'SKIP_WAITING' });
    });
    const laterBtn = document.createElement('button');
    laterBtn.type = 'button';
    laterBtn.textContent = t('shell.updateLater');
    laterBtn.addEventListener('click', () => banner.remove());
    banner.append(text, reloadBtn, laterBtn);
    document.body.append(banner);
  };
  navigator.serviceWorker
    .register('./sw.js')
    .then((reg) => {
      // Long-lived PWA sessions: check for a new build hourly and
      // whenever the tab becomes visible again.
      const check = (): void => {
        reg.update().catch(() => {});
      };
      window.setInterval(check, 60 * 60 * 1000);
      document.addEventListener('visibilitychange', () => {
        if (document.visibilityState === 'visible') check();
      });
      if (reg.waiting && navigator.serviceWorker.controller) {
        promptUpdate(reg.waiting);
      }
      reg.addEventListener('updatefound', () => {
        const installing = reg.installing;
        if (!installing) return;
        installing.addEventListener('statechange', () => {
          if (
            installing.state === 'installed' &&
            navigator.serviceWorker.controller
          ) {
            promptUpdate(installing);
          }
        });
      });
    })
    .catch(() => {
      /* offline cache is best-effort */
    });
}
