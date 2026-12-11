/**
 * Page renderers for the khub916 configurator shell.
 *
 * Route map mirrors the vendor 1khub menu order subset we ship:
 *   dashboard · lighting · keys · macro · advanced · device
 * (vendor: lightingEffect, basicChangeKeyCode, macroConfiguration,
 *  advancedKey, basicFunctions, deviceOverview, … — see
 *  docs/archive/web-ui-plan.md §2).
 */

import { app, subscribe, type KeyEntry } from './state.ts';
import { renderDashboard } from './dashboard.ts';
import { renderLightingPage, destroyLightingPage } from './lighting.ts';
import { MacroPage } from './macro.ts';
import { AdvPage } from './advkeys.ts';
import { renderKeysPage, destroyKeysPage } from './remap.ts';
import { renderMusicPage, destroyMusicPage } from './music.ts';
import { SECONDARY_PAGES, SECONDARY_RENDERERS, snapshotToJson } from './pages-secondary.ts';
import { renderDiagnostics, destroyDiagnostics } from './diagnostics.ts';
import { renderPerfPage, destroyPerfPage } from './perf.ts';
import { renderAssistantPage, destroyAssistantPage } from './assistant.ts';
import { formatVidPid } from './hid.ts';
import { t } from './i18n/index.ts';
import { getCapabilities } from './core/capabilities.ts';
import { isFeatureAvailable } from './core/feature-registry.ts';
import type { DeviceLike } from './core/device-model.ts';

export type PageId =
  | 'dashboard'
  | 'lighting'
  | 'keys'
  | 'macro'
  | 'advanced'
  | 'music'
  | 'performance'
  | 'assistant'
  | 'device'
  | 'diagnostics'
  | 'basic'
  | 'config'
  | 'rhythm'
  | 'setting'
  | 'customconfig';

/**
 * Full route table — every hash route keeps working (deep links),
 * including the rarely-used secondary pages. `NAV_PAGES` below is the
 * slim sidebar subset; secondary pages are reached from the Device page.
 */
export const PAGES: readonly { id: PageId; path: string; title: string }[] = [
  // W0 IA (spec §3): the primary nav is Home / Lighting / Keys / Macros /
  // Device (+ conditional Performance). Home keeps the `dashboard` page
  // id for minimal churn; its canonical path is now `/home`.
  { id: 'dashboard', path: '/home', title: 'Home' },
  { id: 'lighting', path: '/lighting', title: 'Lighting' },
  { id: 'keys', path: '/keys', title: 'Keys' },
  { id: 'macro', path: '/macro', title: 'Macros' },
  { id: 'device', path: '/device', title: 'Device' },
  // Performance Studio (bead xp0): HE-only actuation/RT/DKS-MPT page —
  // renders honest unsupported states on khub916 devices. In the W0 IA
  // it is a CONDITIONAL nav destination: `performanceNavVisible()` in
  // pages.ts gates the sidebar item on Hall-effect capabilities.
  { id: 'performance', path: '/performance', title: 'Performance' },
  // Contextual/secondary destinations — reachable by route and from
  // Home/Device links, but NOT permanent sidebar items (spec §3).
  { id: 'advanced', path: '/advanced', title: 'Advanced' },
  { id: 'music', path: '/music', title: 'Music' },
  { id: 'assistant', path: '/assistant', title: 'Assistant' },
  { id: 'diagnostics', path: '/diagnostics', title: 'Diagnostics' },
  // Secondary pages (bead jwb): vendor basicFunctions / configurationManagement
  // / rhythm / setting — implemented in pages-secondary.ts, surfaced
  // under Device.
  ...SECONDARY_PAGES,
] as const;

/**
 * Primary navigation — at most five user-goal destinations (spec §3/§11).
 * Performance is intentionally absent: it is appended by the shell only
 * when `performanceNavVisible()` says the connected device has
 * Hall-effect capabilities.
 */
export const NAV_PAGES: readonly { id: PageId; path: string; title: string }[] = [
  { id: 'dashboard', path: '/home', title: 'Home' },
  { id: 'lighting', path: '/lighting', title: 'Lighting' },
  { id: 'keys', path: '/keys', title: 'Keys' },
  { id: 'macro', path: '/macro', title: 'Macros' },
  { id: 'device', path: '/device', title: 'Device' },
];

/** The conditional sixth destination — Hall-effect devices only. */
export const PERFORMANCE_NAV = {
  id: 'performance',
  path: '/performance',
  title: 'Performance',
} as const;

/**
 * Route aliases — old hash routes keep resolving (spec §3: "Existing
 * hash routes must continue to resolve during migration"). `/dashboard`
 * was the pre-W0 landing path; it now redirects to `/home`.
 */
export const ROUTE_ALIASES: Readonly<Record<string, string>> = {
  '/dashboard': '/home',
};

/**
 * Performance nav visibility (W0 IA, spec §3): the destination appears
 * ONLY while a connected device reports Hall-effect capabilities —
 * `actuation` in the feature registry is the headline HE feature and
 * every Performance Studio section shares the same verdict. With no
 * device connected the item is hidden (the page itself still offers an
 * HE picker when reached by route); mechanical khub916 / Compx /
 * SparkPlayJoy devices never see it.
 */
export function performanceNavVisible(): boolean {
  if (!app.connected || !app.snapshot) return false;
  const like: DeviceLike = {
    vendorId: app.connected.device.vendorId,
    productId: app.connected.device.productId,
    productName: app.connected.device.productName ?? null,
    uuid: app.snapshot.info.uuid,
    catalogModel: app.snapshot.info.catalogModel,
    catalogName: app.snapshot.info.catalogName,
    screenSize: app.snapshot.info.screenSize ?? 0,
  };
  const caps = getCapabilities(like);
  return isFeatureAvailable(caps, 'actuation');
}

/** Which sidebar item should look active for a given route. */
export function navIdFor(page: PageId): PageId {
  // Diagnostics, profiles/history and the rarely-used secondary pages
  // live under Device in the mental model (spec §3).
  if (
    page === 'basic' ||
    page === 'config' ||
    page === 'rhythm' ||
    page === 'setting' ||
    page === 'diagnostics'
  ) {
    return 'device';
  }
  // Feature pages that lost their nav slot highlight their parent goal.
  if (page === 'advanced') return 'keys';
  if (page === 'music') return 'lighting';
  if (page === 'assistant') return 'dashboard';
  return page;
}

export function pageFromHash(hash: string): PageId {
  const p = hash.replace(/^#\/?/, '');
  // Resolve aliases first so `#/dashboard` lands on Home.
  const path = ROUTE_ALIASES[`/${p}`] ?? `/${p}`;
  // The Dashboard is the landing page: empty, `#/home` and unknown
  // hashes all land there.
  return (PAGES.find((pg) => pg.path === path)?.id ?? 'dashboard') as PageId;
}

// ── DOM helpers ────────────────────────────────────────────────────────

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className = '',
  text = '',
): HTMLElementTagNameMap[K] {
  const e = document.createElement(tag);
  if (className) e.className = className;
  if (text) e.textContent = text;
  return e;
}

function card(title: string): { card: HTMLElement; body: HTMLElement } {
  const c = el('section', 'card');
  c.append(el('h2', '', title));
  const body = el('div', 'card-body');
  c.append(body);
  return { card: c, body };
}

function kv(dl: HTMLElement, key: string, value: string): void {
  const dt = el('dt', '', key);
  dt.dataset.k = key.toLowerCase().replace(/\s+/g, '-');
  dl.append(dt, el('dd', '', value));
}

function comingSoon(title: string, blurb: string, facts: string[] = []): HTMLElement {
  const { card: c, body } = card(title);
  body.append(el('p', 'coming-soon', t('page.comingSoon')));
  body.append(el('p', 'hint', blurb));
  if (facts.length) {
    const ul = el('ul', 'fact-list');
    for (const f of facts) ul.append(el('li', '', f));
    body.append(ul);
  }
  return c;
}

// ── Keys (keyboard visualizer k00 + remap page 28d → remap.ts) ────────

function renderKeys(root: HTMLElement): void {
  renderKeysPage(root);
}

// ── Device (overview + raw regions) ────────────────────────────────────

function renderDevice(root: HTMLElement): void {
  root.replaceChildren();
  if (!app.connected || !app.snapshot) {
    root.append(
      comingSoon(t('nav.device'), t('device.connectHint')),
    );
    return;
  }
  const snap = app.snapshot;

  const infoCard = card(t('device.about'));
  const dl = el('dl', 'kv');
  kv(dl, t('dash.model'), snap.info.catalogName ?? t('dash.unknownModel'));
  kv(dl, t('dash.firmware'), snap.info.versionHex);
  kv(dl, t('dash.battery'), `${snap.power.percent}%`);
  kv(
    dl,
    t('device.screen'),
    snap.info.screen ? `${snap.info.screen[0]}×${snap.info.screen[1]}` : t('device.none'),
  );
  infoCard.body.append(dl);
  root.append(infoCard.card);

  // Rarely-used pages live here instead of the sidebar (W0 IA —
  // diagnostics, profiles/history and settings are Device concerns).
  // Links are capability-gated exactly like the dashboard quick actions
  // (dashboard.ts): a feature this hardware does not support is hidden,
  // never shown as usable.
  const caps = getCapabilities({
    vendorId: app.connected.device.vendorId,
    productId: app.connected.device.productId,
    productName: app.connected.device.productName ?? null,
    uuid: snap.info.uuid,
    catalogModel: snap.info.catalogModel,
    catalogName: snap.info.catalogName,
    screenSize: snap.info.screenSize ?? 0,
  });
  const more = card(t('device.moreOptions'));
  const moreLinks = el('div', 'home-links');
  for (const [path, label, feature] of [
    ['/config', t('device.backupRestore'), undefined],
    ['/customconfig', t('device.customConfig'), undefined],
    ['/basic', t('device.layoutInfo'), undefined],
    ['/diagnostics', t('nav.diagnostics'), undefined],
    ['/advanced', t('device.advancedKeys'), 'adv-keys'],
    ['/music', t('device.musicLighting'), 'music-reactive'],
    ['/assistant', t('device.aiAssistant'), undefined],
    ['/setting', t('dash.sleepTimer'), undefined],
  ] as const) {
    if (feature && !isFeatureAvailable(caps, feature)) continue;
    const a = el('a', '', label);
    a.href = `#${path}`;
    moreLinks.append(a);
  }
  more.body.append(moreLinks);
  root.append(more.card);

  // Everything below is diagnostic detail — collapsed by default.
  const adv = el('details', 'advanced');
  adv.append(el('summary', '', t('device.techDetails')));
  const body = el('div', 'advanced-body');

  const rawCard = el('section', 'card');
  rawCard.style.marginBottom = '0';
  rawCard.append(el('h2', '', t('device.connectionDetails')));
  const rawDl = el('dl', 'kv');
  kv(rawDl, t('device.modelId'), snap.info.catalogModel ?? '—');
  // AGENTS.md §Safety 5: UUID is serial-class — never displayed.
  kv(rawDl, t('device.deviceId'), '[redacted]');
  kv(rawDl, t('device.storedSettings'), t('device.bytes', { count: String(snap.profile.raw.length) }));
  kv(
    rawDl,
    t('device.lightingMode'),
    snap.profile.lightMode !== null ? `0x${snap.profile.lightMode.toString(16).padStart(4, '0')}` : '—',
  );
  kv(
    rawDl,
    t('device.sleepTime'),
    snap.profile.sleepSeconds !== null ? `${snap.profile.sleepSeconds} s` : '—',
  );
  kv(rawDl, t('device.lightingData'), t('device.bytes', { count: String(snap.lightData.length) }));
  kv(rawDl, t('device.macroData'), t('device.bytes', { count: String(snap.macro.length) }));
  kv(dl, t('device.connection'), `${formatVidPid(app.connected!.device)} · ${app.connected!.device.productName ?? app.connected!.device.manufacturerName ?? ''}`);
  rawCard.append(rawDl);
  body.append(rawCard);

  const lightCard = el('section', 'card');
  lightCard.style.marginBottom = '0';
  lightCard.append(el('h2', '', t('device.perKeyColours')));
  const grid = el('div', 'lightgrid');
  for (const col of snap.colors) {
    const sw = el('div', 'swatch');
    sw.style.background = `rgb(${col.r},${col.g},${col.b})`;
    sw.title = `${t('device.keyTitle', { index: String(col.index), label: `rgb(${col.r},${col.g},${col.b})` })}`;
    sw.setAttribute('aria-label', sw.title);
    grid.append(sw);
  }
  lightCard.append(grid);
  body.append(lightCard);

  const kmCard = el('section', 'card');
  kmCard.style.marginBottom = '0';
  kmCard.append(el('h2', '', t('device.keyAssignments', { set: String(app.layer + 1) })));
  kmCard.append(el('p', 'hint', t('device.everyKey')));
  const kgrid = el('div', 'keygrid');
  kgrid.setAttribute('role', 'list');
  kgrid.setAttribute('aria-label', t('device.keyAssignments', { set: String(app.layer + 1) }));
  const entries = snap.keymaps.get(app.layer) ?? [];
  entries.forEach((k: KeyEntry, i: number) => {
    const cell = el('div', 'key');
    cell.setAttribute('role', 'listitem');
    cell.title = t('device.keyTitle', { index: String(i), label: k.label || t('device.unnamed') });
    cell.setAttribute('aria-label', cell.title);
    cell.append(el('span', 'key-label', k.label || '·'), el('span', 'key-idx', String(i)));
    kgrid.append(cell);
  });
  kmCard.append(kgrid);
  body.append(kmCard);

  const jsonCard = el('section', 'card');
  jsonCard.style.marginBottom = '0';
  jsonCard.append(el('h2', '', t('device.allDataJson')));
  jsonCard.append(el('p', 'hint', t('device.allDataHint')));
  const pre = el('pre', 'sec-log sec-json');
  pre.textContent = snapshotToJson(snap);
  jsonCard.append(pre);
  body.append(jsonCard);

  adv.append(body);
  root.append(adv);
}

// ── Placeholder pages ──────────────────────────────────────────────────

// ── Lighting (bead far — full page in lighting.ts) ────────────────────

function renderLighting(root: HTMLElement): void {
  renderLightingPage(root);
}

// ── Macro (bead ae3) ───────────────────────────────────────────────────
//
// The MacroPage is stateful (draft steps, selection, bind form), so it is
// created once per mount and updates itself via `subscribe` — unlike the
// stateless placeholder renderers it must NOT be rebuilt on every emit.
// `isConnected` detects navigation away (another renderer's
// `replaceChildren` detaches it) so returning to the route remounts.

let macroPage: MacroPage | null = null;

function renderMacro(root: HTMLElement): void {
  if (macroPage && macroPage.el.isConnected) return;
  macroPage?.destroy();
  macroPage = new MacroPage(root);
}

// ── Advanced keys (bead 0um) ──────────────────────────────────────────
//
// Stateful like MacroPage: created once per mount, subscribes itself,
// destroyed on navigation away (`isConnected` check + route() teardown).

let advPage: AdvPage | null = null;

function renderAdvanced(root: HTMLElement): void {
  if (advPage && advPage.el.isConnected) return;
  advPage?.destroy();
  advPage = new AdvPage(root);
}

// ── Music (bead 8r8 — mic-reactive cmd-8 streaming, music.ts) ──────────
//
// Stateful like MacroPage/AdvPage: the stream must survive state emits,
// and navigating away stops + restores via destroy().

function renderMusic(root: HTMLElement): void {
  renderMusicPage(root);
}

// ── Router ─────────────────────────────────────────────────────────────

const renderers: Record<PageId, (root: HTMLElement) => void> = {
  dashboard: renderDashboard,
  lighting: renderLighting,
  keys: renderKeys,
  macro: renderMacro,
  advanced: renderAdvanced,
  music: renderMusic,
  performance: renderPerfPage,
  assistant: renderAssistantPage,
  device: renderDevice,
  diagnostics: renderDiagnostics,
  ...SECONDARY_RENDERERS,
};

let currentPage: PageId | null = null;
let pageRoot: HTMLElement | null = null;
let navEl: HTMLElement | null = null;
let unsub: (() => void) | null = null;

export function initPages(root: HTMLElement, nav: HTMLElement): void {
  pageRoot = root;
  navEl = nav;
  unsub = subscribe(() => {
    // Re-render the visible page on every state change.
    if (currentPage) renderers[currentPage](root);
    updateNav();
  });
  window.addEventListener('hashchange', route);
  route();
}

export function destroyPages(): void {
  unsub?.();
  unsub = null;
  destroyKeysPage();
  destroyLightingPage();
  macroPage?.destroy();
  macroPage = null;
  advPage?.destroy();
  advPage = null;
  destroyMusicPage();
  destroyDiagnostics();
  // Leaving Performance stops the live-travel poll (the HE session
  // itself survives — see perf.ts).
  destroyPerfPage();
  destroyAssistantPage();
  window.removeEventListener('hashchange', route);
}

function updateNav(): void {
  if (!navEl) return;
  const navPage = navIdFor(pageFromHash(location.hash));
  navEl.querySelectorAll<HTMLElement>('.nav-item').forEach((a) => {
    const active = a.dataset.page === navPage;
    a.classList.toggle('active', active);
    if (active) a.setAttribute('aria-current', 'page');
    else a.removeAttribute('aria-current');
  });
}

function route(): void {
  const page = pageFromHash(location.hash);
  // Canonical URL: every route (including aliases like `#/dashboard`)
  // resolves to its page's canonical path — Home is `#/home`.
  const canonical = `#${PAGES.find((pg) => pg.id === page)?.path ?? '/home'}`;
  if (location.hash !== canonical) {
    history.replaceState(null, '', canonical);
  }
  currentPage = page;
  // The macro/advanced views are stateful — tear them down when
  // navigating away so they do not keep a live subscription while
  // detached.
  if (page !== 'macro' && macroPage) {
    macroPage.destroy();
    macroPage = null;
  }
  if (page !== 'advanced' && advPage) {
    advPage.destroy();
    advPage = null;
  }
  // Leaving the Music page stops the stream and restores lighting.
  if (page !== 'music') destroyMusicPage();
  // Leaving Diagnostics detaches the passive input-report listener.
  if (page !== 'diagnostics') destroyDiagnostics();
  // Leaving Performance stops the live-travel poll.
  if (page !== 'performance') destroyPerfPage();
  if (pageRoot) renderers[page](pageRoot);
  updateNav();
}
