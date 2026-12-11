/**
 * Offline service worker for the oh-my-gravastar PWA.
 *
 * `__BUILD_VERSION__` is stamped at build time by vite.config.ts
 * (package version + content hash of the web sources), so every
 * deploy gets a fresh cache name and browsers detect the new worker.
 * The new worker does NOT skipWaiting on its own: the page shows a
 * reload prompt and posts SKIP_WAITING when the user accepts, so an
 * update never swaps code mid-session.
 *
 * Strategy: network-first with cache fallback for same-origin GETs.
 */
const BUILD = '__BUILD_VERSION__';
const CACHE = `omg-web-${BUILD}`;

self.addEventListener('install', () => {
  // Wait for the page's reload prompt (SKIP_WAITING) instead of
  // activating immediately under a live session.
});

self.addEventListener('message', (event) => {
  if (event.data && event.data.type === 'SKIP_WAITING') {
    self.skipWaiting();
  }
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    caches
      .keys()
      // Prune only our own old caches, never other apps' on this origin.
      .then((keys) =>
        Promise.all(
          keys
            .filter((k) => k.startsWith('omg-web-') && k !== CACHE)
            .map((k) => caches.delete(k)),
        ),
      )
      .then(() => self.clients.claim()),
  );
});

self.addEventListener('fetch', (event) => {
  const req = event.request;
  if (req.method !== 'GET') return;
  const url = new URL(req.url);
  if (url.origin !== self.location.origin) return;
  event.respondWith(
    fetch(req)
      .then((res) => {
        if (res.ok) {
          const copy = res.clone();
          event.waitUntil(
            caches.open(CACHE).then((cache) => cache.put(req, copy)),
          );
        }
        return res;
      })
      .catch(() =>
        caches
          .match(req, { cacheName: CACHE })
          .then((hit) => hit || Response.error()),
      ),
  );
});
