/**
 * i18n + accessibility checks (issue #21).
 *
 *   npm test        (node scripts/test-i18n-a11y.ts)
 *
 * - en/vi key parity, placeholder parity, no empty strings;
 * - `t()` fallback + interpolation behaviour;
 * - static a11y checks over index.html / shell / pages / modal /
 *   keyboard sources (lang, viewport, aria labels, live regions,
 *   aria-current, skip link, focus trap, keyboard-operable key grid);
 * - WCAG contrast ratios computed from the hex custom properties in
 *   style.css for the main text/background/accent pairs (>= 4.5).
 */

declare const process: { exit(code?: number): never };

import { readFileSync } from 'node:fs';
import { en } from '../src/i18n/en.ts';
import { vi } from '../src/i18n/vi.ts';
import { getLanguage, setLanguage, t } from '../src/i18n/index.ts';

let failures = 0;
function check(name: string, cond: unknown, extra = ''): void {
  if (cond) {
    console.log(`  ok  ${name}`);
  } else {
    failures++;
    console.error(`FAIL  ${name} ${extra}`);
  }
}
function section(title: string): void {
  console.log(`\n== ${title}`);
}
const read = (rel: string): string => readFileSync(new URL(rel, import.meta.url), 'utf8');

// ── Bundle parity ──────────────────────────────────────────────────────

section('en/vi bundle parity');
{
  const enKeys = Object.keys(en).sort();
  const viKeys = Object.keys(vi).sort();
  check('same key count', enKeys.length === viKeys.length, `${enKeys.length} vs ${viKeys.length}`);
  check(
    'identical key sets',
    enKeys.every((k, i) => k === viKeys[i]),
    `en-only: ${enKeys.filter((k) => !(k in vi)).join(',')} vi-only: ${viKeys.filter((k) => !(k in en)).join(',')}`,
  );
  const placeholders = (s: string): string[] =>
    [...s.matchAll(/\{(\w+)\}/g)].map((m) => m[1]!).sort();
  let placeholderOk = true;
  let emptyOk = true;
  for (const k of enKeys as (keyof typeof en)[]) {
    if (placeholders(en[k]).join(',') !== placeholders(vi[k]).join(',')) {
      placeholderOk = false;
      console.error(`  placeholder mismatch ${k}: en=${en[k]} vi=${vi[k]}`);
    }
    if (en[k].trim() === '' || vi[k].trim() === '') {
      emptyOk = false;
      console.error(`  empty string ${k}`);
    }
  }
  check('placeholder parity per key', placeholderOk);
  check('no empty strings', emptyOk);
  // The #21 migrated surfaces exist in both bundles.
  for (const k of [
    'shell.skipToContent',
    'dash.unknownModel',
    'dash.layerOf',
    'dash.actuationBlurb',
    'device.about',
    'sec.layoutTitle',
    'sec.backupTitle',
    'sec.sleepTitle',
    'modal.exactSettings',
  ] as const) {
    check(`key ${k} present en+vi`, k in en && k in vi && en[k] !== vi[k]);
  }
}

// ── t() behaviour ──────────────────────────────────────────────────────

section('t() fallback + interpolation');
{
  const before = getLanguage();
  setLanguage('en');
  check('en lookup', t('nav.home') === en['nav.home']);
  check(
    'interpolation',
    t('dash.layerOf', { layer: '2', total: '4' }) === 'Layer 2 of 4',
    t('dash.layerOf', { layer: '2', total: '4' }),
  );
  check(
    'missing var leaves placeholder visible',
    t('dash.layerOf', { layer: '2' }).includes('{total}'),
  );
  check('unknown key falls back to key', t('no.such.key') === 'no.such.key');
  setLanguage('vi');
  check('vi lookup', t('nav.home') === vi['nav.home']);
  check(
    'vi interpolation keeps placeholders',
    t('dash.layerOf', { layer: '2', total: '4' }) === vi['dash.layerOf'].replace('{layer}', '2').replace('{total}', '4'),
  );
  setLanguage(before);
}

// ── Static a11y checks ─────────────────────────────────────────────────

section('index.html');
{
  const html = read('../index.html');
  check('html lang attribute', /<html lang="[a-z-]+">/.test(html));
  check('viewport meta', /name="viewport"[^>]*width=device-width/.test(html));
  check('title present', /<title>[^<]+<\/title>/.test(html));
}

section('shell a11y');
{
  const shell = read('../src/shell.ts');
  check('skip link rendered', shell.includes('skip-link') && shell.includes("t('shell.skipToContent')"));
  check('skip target main#main-content', shell.includes("page.id = 'main-content'"));
  check('nav aria-label', shell.includes("nav.setAttribute('aria-label', t('shell.navLabel'))"));
  check('status live region', shell.includes("statusEl.setAttribute('role', 'status')") && shell.includes("'aria-live', 'polite'"));
  check('banners are status regions', (shell.match(/setAttribute\('role', 'status'\)/g) ?? []).length >= 4);
  check('collapse button aria-label+expanded',
    shell.includes("collapseBtn.setAttribute('aria-label'") && shell.includes("'aria-expanded'"));
  check('language select aria-label', shell.includes("langSelect.setAttribute('aria-label', t('shell.langLabel'))"));
  check('decorative icons aria-hidden', (shell.match(/aria-hidden/g) ?? []).length >= 3);
  const pages = read('../src/pages.ts');
  check('nav aria-current managed', pages.includes("setAttribute('aria-current', 'page')") && pages.includes("removeAttribute('aria-current')"));
}

section('modal a11y');
{
  const modal = read('../src/modal.ts');
  check('role=dialog + aria-modal', modal.includes("'role', 'dialog'") && modal.includes("'aria-modal', 'true'"));
  check('aria-labelledby title', modal.includes("'aria-labelledby'"));
  check('Escape cancels', modal.includes("e.key === 'Escape'"));
  check('Tab focus trap', modal.includes("e.key !== 'Tab'") && modal.includes('.focus()'));
  check('focus restored on close', modal.includes('previouslyFocused?.focus()'));
  check('prompt label associated', modal.includes('labelEl.htmlFor') && modal.includes("input.id = 'modal-input'"));
  check('prompt error role=alert', modal.includes("error.setAttribute('role', 'alert')"));
  check('modal buttons i18n defaults', modal.includes("t('common.cancel')") && modal.includes("t('common.confirm')"));
}

section('pages/keyboard a11y + i18n migration');
{
  const pages = read('../src/pages.ts');
  const secondary = read('../src/pages-secondary.ts');
  const dashboard = read('../src/dashboard.ts');
  const keyboard = read('../src/keyboard.ts');
  check('device page headings via t()', pages.includes("t('device.about')") && pages.includes("t('device.moreOptions')"));
  check('device key grid list semantics', pages.includes("kgrid.setAttribute('role', 'list')") && pages.includes("cell.setAttribute('aria-label'"));
  check('secondary headings via t()',
    secondary.includes("t('sec.layoutTitle')") && secondary.includes("t('sec.backupTitle')") && secondary.includes("t('sec.sleepTitle')"));
  check('file input aria-label', secondary.includes("fileInput.setAttribute('aria-label', t('sec.chooseBackupFile'))"));
  check('sleep input aria-label', secondary.includes("input.setAttribute('aria-label', t('sec.sleepSecondsLabel'))"));
  check('dashboard leftovers via t()',
    dashboard.includes("t('dash.unknownModel')") && dashboard.includes("t('dash.layerOf'") && dashboard.includes("t('dash.actuationBlurb')"));
  check('no hardcoded Unknown model / Layer x of 4 in dashboard',
    !dashboard.includes("'Unknown model'") && !dashboard.includes('Layer ${'));
  check('key grid keyboard operable',
    keyboard.includes("el.setAttribute('role', 'button')") &&
      keyboard.includes("e.key === 'Enter'") &&
      keyboard.includes("e.key === ' '") &&
      keyboard.includes('tabIndex'));
  check('key grid aria-labels', keyboard.includes("el.setAttribute('aria-label', el.title)"));
  check('key detail live region', keyboard.includes("this.detail.setAttribute('aria-live', 'polite')"));
}

// ── CSS: focus-visible + contrast ──────────────────────────────────────

section('style.css focus + contrast');
{
  const css = read('../src/style.css');
  check(':focus-visible ring for interactive elements',
    /button:focus-visible/.test(css) && /a:focus-visible/.test(css) && /\[tabindex\]:focus-visible/.test(css));
  check('skip-link styles', css.includes('.skip-link') && css.includes('.skip-link:focus-visible'));

  const vars = new Map<string, string>();
  for (const m of css.matchAll(/(--[\w-]+):\s*(#[0-9a-fA-F]{6})\s*;/g)) {
    if (!vars.has(m[1]!)) vars.set(m[1]!, m[2]!);
  }
  const luminance = (hex: string): number => {
    const ch = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255);
    const lin = ch.map((c) => (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
    return 0.2126 * lin[0]! + 0.7152 * lin[1]! + 0.0722 * lin[2]!;
  };
  const ratio = (fg: string, bg: string): number => {
    const [hi, lo] = [luminance(fg), luminance(bg)].sort((a, b) => b - a);
    return (hi! + 0.05) / (lo! + 0.05);
  };
  const pairs: [string, string][] = [
    ['--fg', '--bg'],
    ['--fg', '--panel'],
    ['--fg', '--sidebar-bg'],
    ['--muted', '--bg'],
    ['--muted', '--panel'],
    ['--muted', '--sidebar-bg'],
    ['--accent', '--bg'],
    ['--accent', '--panel'],
    ['--on-accent', '--accent'],
    ['--danger', '--bg'],
    ['--error', '--bg'],
    ['--success', '--bg'],
    ['--warn', '--bg'],
  ];
  for (const [fgName, bgName] of pairs) {
    const fg = vars.get(fgName);
    const bg = vars.get(bgName);
    check(`vars ${fgName}/${bgName} are hex`, fg !== undefined && bg !== undefined);
    if (fg && bg) {
      const r = ratio(fg, bg);
      check(`contrast ${fgName} on ${bgName} >= 4.5`, r >= 4.5, r.toFixed(2));
    }
  }
}

console.log(
  failures === 0 ? '\ntest-i18n-a11y: all checks passed' : `\ntest-i18n-a11y: ${failures} FAILURES`,
);
if (failures > 0) process.exit(1);
