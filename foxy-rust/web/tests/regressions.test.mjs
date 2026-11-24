// Regression guards for the vanilla-JS UI. No npm dependencies: these run with
// `node --test web/tests/*.test.mjs` (Node 18+).
//
// Tests marked `skip` reproduce a known bug from the evaluation and are
// activated in the phase that fixes it. They are kept here now so the expected
// behavior is recorded and cannot be forgotten.

import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

import { t, setLocale, getLocale, has, LOCALES } from '../js/i18n.js';

const webRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const source = (relative) => readFileSync(resolve(webRoot, relative), 'utf8');

function functionBody(file, signature) {
  const text = source(file);
  const start = text.indexOf(signature);
  assert.notEqual(start, -1, `${signature} not found in ${file}`);
  // Skip default-parameter objects (e.g. `attrs = {}`) before the body brace.
  const open = text.indexOf('{', start + signature.length);
  let depth = 0;
  for (let i = open; i < text.length; i += 1) {
    if (text[i] === '{') depth += 1;
    if (text[i] === '}' && --depth === 0) return text.slice(open, i + 1);
  }
  assert.fail(`unterminated function ${signature}`);
}

test.beforeEach(() => setLocale('en'));

test('i18n interpolation substitutes ordinary values', () => {
  assert.equal(getLocale(), 'en');
  assert.equal(t('settings.bypass.remove', { domain: 'example.com' }), 'Remove example.com');
  assert.equal(t('home.session.active', { n: 3 }), '3 active');
});

test('setLocale reports whether the interface changed', () => {
  assert.equal(setLocale('en'), false);
  assert.equal(setLocale('fa'), true);
  assert.equal(setLocale('fa'), false);
  assert.equal(setLocale('en'), true);
  setLocale('en');
});

test('i18n interpolation preserves $ sequences in values', () => {
    assert.equal(
      t('settings.bypass.remove', { domain: 'a$&b.example' }),
      'Remove a$&b.example',
    );
    assert.equal(
      t('login.codeHint', { email: 'a$1b@example.com' }),
      'Enter the 6-digit code we emailed to a$1b@example.com.',
    );
  });

test('applyLocale reports whether the language changed', () => {
    const body = functionBody('js/app.js', 'function applyLocale(code)');
    assert.match(body, /return\s+true\s*;/, 'applyLocale must return true on a change');
    assert.match(body, /return\s+false\s*;/, 'applyLocale must return false when unchanged');
  });

test('the blocked banner is not rebuilt on every poll', () => {
    const body = functionBody('js/app.js', 'function checkConnectionOutcome(state, prev)');
    assert.match(
      body,
      /key:\s*['"]blocked['"]/,
      'the blocked branch must use a keyed, idempotent banner',
    );
    // The 1 Hz poll must not rebuild any keyed banner.
    const overlay = source('js/components/overlay.js');
    assert.match(overlay, /if \(key && key === bannerKey && bannerEl\) return null/);
  });

test('every literal translation key exists in both locales', () => {
  const files = [];
  const walk = (dir) => {
    for (const entry of readdirSync(resolve(webRoot, dir), { withFileTypes: true })) {
      const rel = `${dir}/${entry.name}`;
      if (entry.isDirectory()) walk(rel);
      else if (entry.name.endsWith('.js')) files.push(rel);
    }
  };
  walk('js');
  const keys = new Set();
  for (const file of files) {
    if (file.includes('/tests/')) continue;
    for (const match of source(file).matchAll(/\bt\(\s*'([^']+)'/g)) {
      // Keys ending in '.' are runtime-composed prefixes, not real keys.
      if (!match[1].endsWith('.')) keys.add(match[1]);
    }
  }
  const missing = [];
  for (const locale of Object.keys(LOCALES)) {
    setLocale(locale);
    for (const key of keys) if (!has(key)) missing.push(`${locale}:${key}`);
  }
  setLocale('en');
  assert.deepEqual(missing, [], 'keys missing from a locale table');
});

test('accessibility media fallbacks are present', () => {
  const base = source('css/base.css');
  assert.match(base, /@media \(prefers-reduced-motion: reduce\)/);
  assert.match(base, /:root\.motion-reduced/);
  assert.match(base, /@media \(prefers-contrast: more\)/);
  assert.match(base, /@media \(forced-colors: active\)/);
  assert.match(base, /:focus-visible\s*\{/);
});

test('new CSS uses logical directional properties', () => {
  const offenders = [];
  for (const file of ['base.css', 'components.css', 'tokens.css', 'views.css']) {
    const css = source(`css/${file}`);
    for (const match of css.matchAll(/\b(?:left|right)\s*:\s*[^;]+;|\bborder-(?:left|right)\s*:/g)) {
      offenders.push(`${file}: ${match[0].trim()}`);
    }
  }
  assert.deepEqual(offenders, [], 'use inset-inline-* / margin-inline-* instead');
});

test('device-local storage keys use the todnet namespace', () => {
  const keys = new Set();
  const walk = (dir) => {
    for (const entry of readdirSync(resolve(webRoot, dir), { withFileTypes: true })) {
      const rel = `${dir}/${entry.name}`;
      if (entry.isDirectory()) walk(rel);
      else if (entry.name.endsWith('.js')) {
        for (const match of source(rel).matchAll(/localStorage\.(?:getItem|setItem|removeItem)\(\s*'([^']+)'/g)) {
          keys.add(match[1]);
        }
      }
    }
  };
  walk('js');
  const bad = [...keys].filter((key) => key.startsWith('todnet.') === false);
  assert.deepEqual(bad, [], 'un-namespaced localStorage keys');
});

test('the markup primitive is an explicit trusted-only channel', () => {
  const body = functionBody('js/components/ui.js', 'function h(tag, attrs = {}, children = [])');
  assert.doesNotMatch(body, /innerHTML/, 'h() must not parse markup itself');
  assert.match(body, /k === 'trustedHtml'/, 'only the named trusted channel is accepted');
});
