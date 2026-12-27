// Regression guards for the minimal vanilla-JS UI (ui/). No npm
// dependencies: run with `node --test ui/tests/*.test.mjs` (Node 18+).
//
// These mirror the guards the previous web/ bundle carried (now superseded
// by ui/), adapted to this tree's module shape: i18n tables are not
// exported, so parity/literal-key checks scan the source. Behavioral tests
// cover the bug classes that motivated them ($-literal interpolation,
// non-JSON success bodies, keyed banners, stuck switches).

import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

// i18n.setLocale touches document.documentElement; stub the minimum before
// importing so the module runs under Node.
globalThis.document = {
  documentElement: { lang: '', dir: '' },
  querySelector: () => null,
};

const { t, setLocale, getLocale, collapseCountries, describeError } = await import('../js/i18n.js');
const { endpoints } = await import('../js/api.js');

const uiRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const source = (relative) => readFileSync(resolve(uiRoot, relative), 'utf8');

test.beforeEach(() => setLocale('en'));

test('setLocale switches language and direction', () => {
  setLocale('fa');
  assert.equal(getLocale(), 'fa');
  assert.equal(globalThis.document.documentElement.lang, 'fa');
  assert.equal(globalThis.document.documentElement.dir, 'rtl');
  setLocale('en');
  assert.equal(globalThis.document.documentElement.dir, 'ltr');
});

test('i18n interpolation substitutes ordinary values', () => {
  assert.equal(t('metrics.total', { val: '3 GB' }), '3 GB total');
  assert.equal(t('banner.settingsError', { error: 'disk gone' }), 'Your saved settings could not be read and defaults are in use: disk gone');
});

test('i18n interpolation preserves $ sequences in values', () => {
  assert.equal(
    t('acct.verifyHint', { email: 'a$&b@example.com' }),
    'Enter the 6-digit code sent to a$&b@example.com.',
  );
  assert.equal(
    t('banner.settingsError', { error: 'x$1y' }),
    'Your saved settings could not be read and defaults are in use: x$1y',
  );
});

function localeKeys() {
  const raw = source('js/i18n.js');
  const tables = { en: [], fa: [] };
  let current = '';
  for (const line of raw.split(/\r?\n/)) {
    if (/^const en = \{/.test(line)) current = 'en';
    else if (/^const fa = \{/.test(line)) current = 'fa';
    else if (/^\};/.test(line)) current = '';
    const m = current && /^\s+'([^']+)':/.exec(line);
    if (m) tables[current].push(m[1]);
  }
  return tables;
}

test('i18n tables have parity and no duplicate keys', () => {
  const { en, fa } = localeKeys();
  for (const [name, keys] of [['en', en], ['fa', fa]]) {
    const dupes = keys.filter((k, i) => keys.indexOf(k) !== i);
    assert.deepEqual([...new Set(dupes)], [], `duplicate keys in ${name}`);
  }
  const enSet = new Set(en);
  const faSet = new Set(fa);
  assert.deepEqual(en.filter((k) => !faSet.has(k)), [], 'keys missing from fa');
  assert.deepEqual(fa.filter((k) => !enSet.has(k)), [], 'keys missing from en');
});

test('every literal translation key exists in both locales', () => {
  const { en, fa } = localeKeys();
  const enSet = new Set(en);
  const faSet = new Set(fa);
  const files = readdirSync(resolve(uiRoot, 'js')).filter((f) => f.endsWith('.js'));
  const missing = [];
  for (const file of files) {
    for (const match of source(`js/${file}`).matchAll(/\bt\(\s*'([^']+)'/g)) {
      if (match[1].endsWith('.')) continue; // runtime-composed prefix
      if (!enSet.has(match[1])) missing.push(`en:${file}:${match[1]}`);
      if (!faSet.has(match[1])) missing.push(`fa:${file}:${match[1]}`);
    }
  }
  assert.deepEqual(missing, [], 'literal t() keys missing from a locale table');
});

test('a non-JSON success body is an error, not an empty answer', async () => {
  const originalFetch = globalThis.fetch;
  globalThis.fetch = async () => ({
    ok: true,
    status: 200,
    text: async () => '<html>proxy error page</html>',
    headers: new Headers(),
  });
  try {
    await assert.rejects(
      () => endpoints.state(),
      /Request failed \(200\)/,
      'a 200 with an HTML body must not look like a successful sign-in/state answer',
    );
  } finally {
    globalThis.fetch = originalFetch;
  }
});

test('the safety banner is keyed and not rebuilt on every poll', () => {
  const app = source('js/app.js');
  assert.match(app, /if \(key !== bannerKey\)/, 'renderBanner must only rebuild when the banner key changes');
  assert.match(app, /st\.ipv6Unprotected/, 'the IPv6-unprotected warning must be surfaced');
  assert.match(app, /state\.settingsError/, 'settingsError must be surfaced');
});

test('failed settings saves revert controls from server state', () => {
  const app = source('js/app.js');
  // The settings save() path must force a re-render past the signature
  // guard, or an optimistically flipped kill-switch switch stays wrong.
  assert.match(app, /lastSig = '';\s*\n\s*update\(\);/, 'save() failure must reset the signature guard');
});

test('device-local storage keys use the todnet namespace', () => {
  const app = source('js/app.js');
  const keys = [...app.matchAll(/const \w+_KEY = '([^']+)'/g)].map((m) => m[1]);
  assert.ok(keys.length >= 3, 'expected the storage key constants');
  assert.deepEqual(keys.filter((k) => !k.startsWith('todnet.')), [], 'un-namespaced localStorage keys');
});

test('no markup-parsing sinks in the UI scripts', () => {
  for (const file of readdirSync(resolve(uiRoot, 'js')).filter((f) => f.endsWith('.js'))) {
    assert.doesNotMatch(source(`js/${file}`), /innerHTML|insertAdjacentHTML|document\.write/, `${file} must render via textContent`);
  }
});

test('accessibility media fallbacks are present', () => {
  const css = source('app.css');
  assert.match(css, /@media \(prefers-reduced-motion: reduce\)/);
  assert.match(css, /:focus-visible\s*\{/);
});

test('CSS uses logical directional properties', () => {
  const css = source('app.css');
  // UI-10: .tabs-indicator is deliberately anchored at physical left: 0 so
  // JS can translate it from getBoundingClientRect() identically in LTR/RTL.
  const scan = css.replace(/^\.tabs-indicator \{[^}]*\}/m, '');
  assert.match(css, /^\.tabs-indicator \{[^}]*left: 0;/m);
  assert.match(css, /^\.tabs-indicator \{[^}]*inset-inline-start: auto;/m);
  const offenders = [...scan.matchAll(/\b(?:margin|padding|border)-(?:left|right)\s*:|\b(?:left|right)\s*:/g)].map((m) => m[0].trim());
  assert.deepEqual(offenders, [], 'use inset-inline-* / margin-inline-* instead');
});

test('collapseCountries deduplicates by country and picks fastest latency', () => {
  const collapsed = collapseCountries([
    { countryCode: 'REC', countryName: 'Recommended', host: 'rec' },
    { countryCode: 'de', countryName: 'Germany', cityCode: 'fra', host: 'de1', latencyMs: 90 },
    { countryCode: 'DE', countryName: 'Germany', cityCode: 'ber', host: 'de2', latencyMs: 32 },
    { countryCode: 'US', countryName: 'United States', cityCode: 'nyc', host: 'us1', latencyMs: null },
  ]);
  assert.equal(collapsed.length, 2);
  const de = collapsed.find((c) => c.countryCode === 'DE');
  assert.equal(de.cityCode, 'ber');
});

const {
  normalizeCountryCode, dotSpacingFor, fitTransform, waveDisplacement, shadeRgb,
  FLAG_OPACITY, SCRIM_OPACITY, SHADE_AMOUNT, SATURATION_BOOST, DOT_FILL_RATIO,
} = await import('../js/flagbg.js');

test('flag background helpers validate codes and grid sizing', () => {
  assert.equal(normalizeCountryCode('de'), 'DE');
  assert.equal(normalizeCountryCode(' US '), 'US');
  assert.equal(normalizeCountryCode('REC'), '');
  assert.equal(normalizeCountryCode(''), '');
  assert.equal(normalizeCountryCode(null), '');

  assert.ok(dotSpacingFor(1920, 1080) >= 9 && dotSpacingFor(1920, 1080) <= 10);
  assert.equal(dotSpacingFor(320, 240), 9);
  assert.equal(dotSpacingFor(0, 0), 9);

  // Landscape: symmetric cover capped at 1.35x contain (FG-W-03).
  const wide = fitTransform(1600, 900);
  const wideContain = Math.min(1600 / 256, 900 / 192);
  const wideCover = Math.max(1600 / 256, 900 / 192);
  assert.ok(Math.abs(wide.scale - Math.min(wideCover, wideContain * 1.35)) < 1e-9);
  assert.equal(wide.rotated, false);
  assert.ok(wide.oy < 0);
  // Portrait phone: keep every flag upright at full width with zero cropping,
  // its middle band centered in the showcase gap below the topbar (FG-A-03).
  const tall = fitTransform(500, 1000);
  assert.equal(tall.rotated, false);
  assert.equal(tall.portrait, true);
  assert.equal(tall.fw, 256);
  assert.equal(tall.fh, 192);
  assert.ok(Math.abs(tall.scale - 500 / 256) < 1e-9);
  assert.equal(tall.ox, 0);
  assert.ok(Math.abs(tall.oy + (192 * tall.scale) / 2 - 94) < 1);
  // Emblem flags also stay upright in portrait.
  const tallEs = fitTransform(500, 1000, 256, 192, 'ES');
  assert.equal(tallEs.rotated, false);
  const tallAr = fitTransform(500, 1000, 256, 192, 'AR');
  assert.equal(tallAr.rotated, false);

  // Animated wave moves and shades; reduced-motion is a neutral static dot.
  const a = waveDisplacement(100, 50, 1.25);
  const b = waveDisplacement(100, 50, 2.5);
  assert.notDeepEqual(a, b);
  assert.deepEqual(waveDisplacement(100, 50, 1.25, false), { dx: 0, dy: 0, crest: 0.5 });
});

test('flag colors stay vivid: full opacity, subtle shade, saturation lift', () => {
  assert.equal(FLAG_OPACITY, 1);
  assert.equal(SCRIM_OPACITY, 0.22);
  assert.ok(SHADE_AMOUNT >= 0.08 && SHADE_AMOUNT <= 0.12);
  assert.ok(SATURATION_BOOST >= 1.1 && SATURATION_BOOST <= 1.2);
  assert.ok(DOT_FILL_RATIO >= 0.55 && DOT_FILL_RATIO <= 0.7);

  // Pure white bands stay clean white; black stays black.
  assert.deepEqual(shadeRgb(255, 255, 255, 0.5), [255, 255, 255]);
  assert.deepEqual(shadeRgb(0, 0, 0, 0.5), [0, 0, 0]);
  // Saturation increases on a mid color (spread grows, hue preserved-ish).
  const [r, g, b] = shadeRgb(120, 90, 70, 0.5);
  assert.ok(Math.max(r, g, b) - Math.min(r, g, b) > 120 - 70);
  // Crests are brighter than troughs, but troughs stay close to base.
  const trough = shadeRgb(120, 90, 70, 0)[1];
  const crest = shadeRgb(120, 90, 70, 1)[1];
  assert.ok(crest > trough);
  assert.ok(trough >= 90 * 0.85, `trough ${trough} too dark vs base 90`);
});

test('bundled flag SVGs cover the server-list countries offline', () => {
  const files = readdirSync(resolve(uiRoot, 'flags'));
  const svgs = files.filter((f) => f.endsWith('.svg'));
  assert.ok(svgs.length >= 33, `expected >=33 bundled flags, got ${svgs.length}`);
  for (const code of ['de', 'us', 'gb', 'jp', 'se', 'ie']) {
    assert.ok(svgs.includes(`${code}.svg`), `missing ${code}.svg`);
    assert.match(source(`flags/${code}.svg`), /^<svg /);
  }
  // The flag module must not fetch flags from the network.
  const flagbg = source('js/flagbg.js');
  assert.doesNotMatch(flagbg, /https?:\/\//);
  assert.match(flagbg, /\/flags\/\$\{code\.toLowerCase\(\)\}\.svg/);
});

test('bundled Persian font is referenced for fa', () => {
  const css = source('app.css');
  assert.match(css, /@font-face\s*\{[^}]*Vazirmatn/s);
  assert.match(css, /html\[lang="fa"\]/);
});

test('Android CSS hides Windows-only rows from first paint and uses lighter blur', () => {
  const css = source('app.css');
  assert.match(css, /body\.is-android\s+\.win-only/);
  assert.match(css, /--blur-android:\s*blur\(8px\) saturate\(125%\);/);
  assert.match(css, /body\.is-android\.flag-active \.card,[\s\S]*?backdrop-filter:\s*var\(--blur-android\);/);
  assert.match(css, /body\.is-android\.flag-active \.topbar::before/);
  assert.match(css, /body\.flag-active \.topbar::before\s*\{/);
  assert.doesNotMatch(css, /body\.flag-active \.topbar\s*\{[^}]*backdrop-filter:/);
  assert.match(css, /\.topbar\s*\{\s*position:\s*relative;\s*z-index:\s*30;/);
  assert.match(css, /-webkit-tap-highlight-color:\s*transparent/);
  // UX-A-14 supersedes the old overscroll-behavior: contain expectation
  // (see the dedicated overscroll/PTR guard below).
});

test('connected-with-error renders degraded, never Protected (UX-W-01)', () => {
  const app = source('js/app.js');
  // A non-empty st.error while Connected must feed the degraded tone, the
  // hint text, a warn notice, and the live-region announcement.
  assert.match(app, /const connErr = connected && typeof st\.error === 'string'/);
  assert.match(app, /const degraded = connected && \(!!exitErr \|\| !!connErr \|\| unprotected\)/);
  assert.match(app, /connerr:\$\{st\.error\}/);
  assert.match(app, /s === 'connected' && typeof st\.error === 'string'/);
});

test('flag animation is capped and shade cache keys are integers (RES-W-01)', () => {
  const flagbg = source('js/flagbg.js');
  assert.match(flagbg, /const FRAME_MS = 83;/);
  assert.match(flagbg, /const key = \(\(\(r << 16\) \| \(g << 8\) \| b\) << 3\) \| level;/);
  assert.doesNotMatch(flagbg, /const key = `\$\{r\},\$\{g\}/);
  // One DPR source: drawFrame must use the canvas DPR set by sizeCanvas.
  assert.match(flagbg, /const dpr = canvasDpr \|\|/);
  const css = source('app.css');
  // UI-07: base glass panels carry no live backdrop-filter; blur is scoped
  // to static/reduced-motion frames.
  assert.doesNotMatch(css, /\.card,\s*\n\.status-card,\s*\n\.metrics-grid,[^{]*\{[^}]*backdrop-filter:/);
});

test('signed-out protected tabs are locked and explain themselves (UX-W-15)', () => {
  const app = source('js/app.js');
  assert.match(app, /b\.classList\.toggle\('is-locked', locked\)/);
  assert.match(app, /gateView\(name\) !== name\) \{\s*toast\(t\('nav\.signinRequired'\)\)/);
  const i18n = source('js/i18n.js');
  assert.equal(i18n.split("'nav.signinRequired'").length - 1, 2); // en + fa
});

test('vpn denial surfaces an in-UI notice and connect primes the dialog (PLT-A-07)', () => {
  const app = source('js/app.js');
  assert.match(app, /if \(!granted && wasPending\) toast\(t\('err\.vpnDenied'\), 'error'\)/);
  assert.match(app, /__todnetPrimedForPerm[\s\S]*toast\(t\('err\.vpnPriming'\)\)/);
  const i18n = source('js/i18n.js');
  assert.equal(i18n.split("'err.vpnDenied'").length - 1, 2); // en + fa
  assert.equal(i18n.split("'err.vpnPriming'").length - 1, 2);
});

test('Android service poller is change-gated and backs off (RES-A-02)', () => {
  const java = readFileSync(
    resolve(uiRoot, '../apps/android/java/org/todnet/rust/TodnetVpnService.java'),
    'utf8',
  );
  assert.match(java, /isForeground && normTitle\.equals\(lastNotifTitle\)\s*\n\s*&& normText\.equals\(lastNotifText\)/);
  assert.match(java, /POLL_CONNECTED_MS = 15_000/);
  assert.match(java, /POLL_TRANSITION_MS = 5_000/);
  assert.match(java, /POLL_IDLE_MS = 30_000/);
  assert.match(java, /cachedTokenPort == port/);
  assert.match(java, /waitBeforeNextPoll\(nextPollDelay\)/);
  assert.doesNotMatch(java, /Thread\.sleep\(1000\)/);
});

test('pending connect survives Activity recreation and resumes once (REL-A-12)', () => {
  const app = source('js/app.js');
  assert.match(app, /function clearAndroidPendingConnect\(\)/);
  assert.match(app, /function resumeConnectAfterPerm\(\)/);
  assert.match(app, /window\.__todnetResumePendingConnect = \(\) =>/);
  assert.match(app, /resumeConnectAfterPerm\(\);\s*\n\s*\} catch \{/);
  assert.match(app, /clearAndroidPendingConnect\(\);\s*\n\s*connectInFlight = true;/);
  const java = readFileSync(
    resolve(uiRoot, '../apps/android/java/org/todnet/rust/MainActivity.java'),
    'utf8',
  );
  assert.match(java, /KEY_PENDING_CONNECT = "pending_connect"/);
  assert.match(java, /setPendingConnect\(true\);\s*\n\s*runOnUiThread\(\(\) ->/);
  assert.match(java, /public void clearPendingConnect\(\)/);
  assert.match(java, /void onPageFinished\(WebView v, String url\)[\s\S]*maybeResumePendingConnect\(\)/);
  assert.match(java, /window\.__todnetResumePendingConnect/);
  assert.match(java, /setPendingConnect\(false\);/);
});

test('font-scale/locale changes do not recreate; WebView state survives (PLT-A-11)', () => {
  const manifest = readFileSync(
    resolve(uiRoot, '../apps/android/AndroidManifest.xml'),
    'utf8',
  );
  for (const flag of ['fontScale', 'layoutDirection', 'keyboard', 'navigation', 'colorMode']) {
    assert.match(manifest, new RegExp(`configChanges="[^"]*${flag}`), `configChanges must include ${flag}`);
  }
  const java = readFileSync(
    resolve(uiRoot, '../apps/android/java/org/todnet/rust/MainActivity.java'),
    'utf8',
  );
  assert.match(java, /void onSaveInstanceState\(android\.os\.Bundle outState\)/);
  assert.match(java, /webView\.saveState\(state\)/);
  assert.match(java, /webView\.restoreState\(state\)/);
  // A restored page is reused only when it names the live loopback server.
  assert.match(java, /restoredWebView && urlPort\(view\.getUrl\(\)\) == port/);
});

test('Android Private DNS mode is surfaced as a Settings hint (PLT-A-13)', () => {
  const java = readFileSync(
    resolve(uiRoot, '../apps/android/java/org/todnet/rust/MainActivity.java'),
    'utf8',
  );
  assert.match(java, /public String privateDnsMode\(\)/);
  assert.match(java, /"private_dns_mode"/);
  assert.match(java, /return "strict"/);
  assert.match(java, /Build\.VERSION\.SDK_INT < 28/);
  const app = source('js/app.js');
  assert.match(app, /privateDnsMode === 'strict'/);
  assert.match(app, /privateDnsRow\.hidden = !isAndroid/);
  const i18n = source('js/i18n.js');
  assert.match(i18n, /'set\.privateDnsStrictSub'/);
  assert.match(i18n, /'set\.privateDnsOppSub'/);
});

test('close-to-tray setting gates every OS close path (PLT-W-13)', () => {
  const app = source('js/app.js');
  assert.match(app, /save\(\{ closeToTray: v \}\)/);
  assert.match(app, /closeToTrayRow\.hidden = isAndroid/);
  assert.match(app, /cfg\.closeToTray !== false/);
  const win32 = readFileSync(
    resolve(uiRoot, '../apps/windows/src/win32.rs'),
    'utf8',
  );
  // SC_CLOSE is routed into the same WM_CLOSE path; the HTML close action
  // posts WM_CLOSE instead of hiding directly.
  assert.match(win32, /msg == WM_SYSCOMMAND/);
  assert.match(win32, /CloseAction::Quit/);
  assert.match(win32, /state_arc\.settings\.get\(\)\.close_to_tray/);
});

test('installer WebView2 gate matches the app pv check and offers the download (PLT-W-15)', () => {
  const iss = readFileSync(
    resolve(uiRoot, '../installer/Todnet.iss'),
    'utf8',
  );
  // Same predicate as win32.rs webview2_pv_acceptable, in all four hives.
  assert.match(iss, /RegQueryStringValue\(Root, Key, 'pv', Version\)/);
  assert.match(iss, /'0\.0\.0\.0'/);
  assert.match(iss, /WebView2VersionOK\(HKLM, WebView2Key\)/);
  assert.match(iss, /WebView2VersionOK\(HKCU, WebView2KeyWow64\)/);
  assert.doesNotMatch(iss, /RegKeyExists\(HKLM, WebView2Key\)/);
  // Refusal offers to open the download page instead of a bare URL to type.
  assert.match(iss, /MB_YESNO\) = IDYES/);
  assert.match(iss, /ShellExec\('open', 'https:\/\/developer\.microsoft\.com\/microsoft-edge\/webview2\/'/);
});

test('installer waits for old process exit and warns on downgrade (PLT-W-16)', () => {
  const iss = readFileSync(
    resolve(uiRoot, '../installer/Todnet.iss'),
    'utf8',
  );
  // Polls the single-instance mutex with a bounded wait (+abort), not a
  // fixed 1 s sleep against the app's 8 s quit teardown.
  assert.match(iss, /OpenMutexW@kernel32\.dll stdcall/);
  assert.match(iss, /while SingleInstanceHeld and \(WaitedMs < 12000\)/);
  assert.match(iss, /did not quit in time/);
  assert.doesNotMatch(iss, /^\s*Sleep\(1000\);/m);
  // Downgrade warning via installed DisplayVersion compare.
  assert.match(iss, /CompareDottedVersion/);
  assert.match(iss, /already installed\. This installer is version/);
  assert.match(iss, /MB_YESNO\) = IDNO/);
  const ci = readFileSync(
    resolve(uiRoot, '../.github/workflows/ci.yml'),
    'utf8',
  );
  assert.match(ci, /autostart Run value remains after uninstall/);
  assert.match(ci, /NRPT TodnetDnsAll rule remains after uninstall/);
});

test('API credential rides the httpOnly boot cookie, not the DOM (SEC-A-06)', () => {
  const api = source('js/api.js');
  assert.match(api, /credentials: 'same-origin'/);
  const server = readFileSync(
    resolve(uiRoot, '../crates/tod-api/src/server.rs'),
    'utf8',
  );
  assert.match(server, /pub const BOOT_COOKIE: &str = "todnet_boot"/);
  assert.match(server, /HttpOnly; SameSite=Strict/);
  assert.match(server, /fn rotate_api_token/);
  assert.match(server, /let token = rotate_api_token\(&s\);/);
  // Token is no longer injected into served HTML.
  assert.doesNotMatch(server, /inject_api_token/);
  assert.doesNotMatch(server, /todnet-api-token\\"/);
});

test('Android window is FLAG_SECURE and logs copy shows its row count (SEC-A-08)', () => {
  const java = readFileSync(
    resolve(uiRoot, '../apps/android/java/org/todnet/rust/MainActivity.java'),
    'utf8',
  );
  assert.match(java, /FLAG_SECURE/);
  assert.match(java, /setFilterTouchesWhenObscured\(true\)/);
  const app = source('js/app.js');
  assert.match(app, /function syncCopyBtn\(\)/);
  assert.match(app, /copyBtn\.textContent = `\$\{t\('common\.copy'\)\} \(\$\{n\}\)`;/);
  assert.match(app, /copyBtn\.disabled = n === 0/);
  assert.match(app, /visibleRecords\(\)\.map\(\(r\) => `\$\{r\.entry\.time\}/);
});

test('JS bridge attaches only on the trusted loopback origin (SEC-A-10)', () => {
  const java = readFileSync(
    resolve(uiRoot, '../apps/android/java/org/todnet/rust/MainActivity.java'),
    'utf8',
  );
  // Not attached at creation; attached from onPageFinished via syncBridge.
  assert.doesNotMatch(java, /webView\.addJavascriptInterface\(new TodnetBridge\(\), "TodnetAndroid"\);\s*\n\s*final WebView view/);
  assert.match(java, /v\.addJavascriptInterface\(new TodnetBridge\(\), "TodnetAndroid"\)/);
  assert.match(java, /v\.removeJavascriptInterface\("TodnetAndroid"\)/);
  assert.match(java, /private void syncBridge\(WebView v, String url\)/);
  assert.match(java, /isTrustedLoopbackUrl\(url\)/);
  assert.match(java, /uri\.getPort\(\) == serverPort/);
  // Error pages detach before loadData; page-finish syncs by URL.
  assert.match(java, /detachBridge\(v\);/);
  assert.match(java, /syncBridge\(v, url\);/);
});

test('legacy secrets migrate, appdir DACL hardened, logout revokes at FxA (SEC-W-10)', () => {
  const secrets = readFileSync(
    resolve(uiRoot, '../crates/tod-core/src/secrets.rs'),
    'utf8',
  );
  assert.match(secrets, /legacy_blob \|\| from_legacy_file/);
  assert.match(secrets, /appdir::restrict_path/);
  const appdir = readFileSync(
    resolve(uiRoot, '../crates/tod-core/src/appdir.rs'),
    'utf8',
  );
  assert.match(appdir, /pub fn restrict_path/);
  assert.match(appdir, /D:P\(A;;FA;;;/);
  const fxa = readFileSync(
    resolve(uiRoot, '../crates/tod-auth/src/fxa.rs'),
    'utf8',
  );
  assert.match(fxa, /pub async fn fxa_revoke_refresh_token/);
  assert.match(fxa, /"token_type_hint": "refresh_token"/);
  const server = readFileSync(
    resolve(uiRoot, '../crates/tod-api/src/server.rs'),
    'utf8',
  );
  assert.match(server, /revoke_refresh_tokens_best_effort\(revoke_tokens\)\.await/);
});

test('router has an explicit body limit and login backoff (SEC-W-12)', () => {
  const server = readFileSync(
    resolve(uiRoot, '../crates/tod-api/src/server.rs'),
    'utf8',
  );
  assert.match(server, /DefaultBodyLimit::max\(256 \* 1024\)/);
  assert.match(server, /struct LoginThrottle/);
  assert.match(server, /Too many sign-in attempts; try again in/);
  assert.match(server, /"too-many-attempts"/);
});

test('overscroll glow restored and Locations supports pull-to-refresh (UX-A-14)', () => {
  const java = readFileSync(
    resolve(uiRoot, '../apps/android/java/org/todnet/rust/MainActivity.java'),
    'utf8',
  );
  assert.doesNotMatch(java, /OVER_SCROLL_NEVER/);
  const css = source('app.css');
  assert.doesNotMatch(css, /overscroll-behavior:/);
  const app = source('js/app.js');
  assert.match(app, /pull-to-refresh/);
  assert.match(app, /activeView === 'locations' && listEl\.scrollTop <= 0/);
  assert.match(app, /if \(dy > 72 .*\) loadLocations\(true\)/);
});

test('cold-start theme shows the branded splash, not a blank screen (UX-A-15)', () => {
  const day = readFileSync(resolve(uiRoot, '../apps/android/res/values/styles.xml'), 'utf8');
  const night = readFileSync(resolve(uiRoot, '../apps/android/res/values-night/styles.xml'), 'utf8');
  assert.match(day, /android:windowBackground">@drawable\/splash_background</);
  assert.match(night, /android:windowBackground">@drawable\/splash_background_night</);
  const splash = readFileSync(
    resolve(uiRoot, '../apps/android/res/drawable/splash_background.xml'),
    'utf8',
  );
  assert.match(splash, /<layer-list/);
  assert.match(splash, /@drawable\/ic_launcher_foreground/);
  assert.match(splash, /@color\/todnet_bg_light/);
  const splashNight = readFileSync(
    resolve(uiRoot, '../apps/android/res/drawable/splash_background_night.xml'),
    'utf8',
  );
  assert.match(splashNight, /@color\/todnet_bg_dark/);
});

test('narrow desktop widths reflow the topbar instead of clipping controls (UX-W-19)', () => {
  const css = source('app.css');
  assert.match(css, /@media \(max-width: 860px\) and \(min-width: 601px\)/);
  assert.match(css, /\.tab-label \{ display: none; \}/);
  assert.match(css, /\.tab-icon \{ display: block; \}/);
  assert.match(css, /\.acct-pill \{\s*\n\s*max-width: 190px;\s*\n\s*min-width: 0;\s*\n\s*flex: 0 1 auto;/);
  assert.match(css, /\.win-controls \{[^}]*flex: 0 0 auto;/s);
  assert.match(css, /\.brand \{\s*\n\s*display: inline-flex;\s*\n\s*align-items: center;\s*\n\s*min-width: 0;/);
});

test('service GlobalRef is cloned out from under the lock before JNI calls (CQ-A-14)', () => {
  const lib = readFileSync(
    resolve(uiRoot, '../apps/android/src/lib.rs'),
    'utf8',
  );
  assert.match(lib, /static SERVICE: std::sync::Mutex<Option<Arc<jni::objects::GlobalRef>>>/);
  assert.match(lib, /fn service_ref\(\)/);
  assert.match(lib, /let service = service_ref\(\)\?;/);
  assert.match(lib, /Some\(Arc::new\(global\)\)/);
  assert.doesNotMatch(lib, /let guard = SERVICE\.lock\(\)\.unwrap_or_else\(\|e\| e\.into_inner\(\)\);\s*\n\s*let service = guard\.as_ref\(\)\?;/);
});

test('transport picker no longer offers unimplementable HTTP/3 (CQ-W-12)', () => {
  const app = source('js/app.js');
  assert.doesNotMatch(app, /\['h3', 'HTTP\/3'\]/);
  assert.match(app, /no HTTP\/3 option — this build is HTTP\/2-only/);
});

test('DPAPI output slices are null/zero guarded (CQ-W-15)', () => {
  const secrets = readFileSync(
    resolve(uiRoot, '../crates/tod-core/src/secrets.rs'),
    'utf8',
  );
  assert.match(secrets, /fn dpapi_output_bytes/);
  assert.match(secrets, /pb_data\.is_null\(\) \|\| cb_data == 0/);
  assert.match(secrets, /dpapi_output_bytes\(output\.pbData, output\.cbData\)/);
});

test('windows crate declared once in workspace deps; rebuild helpers extracted (CQ-W-16)', () => {
  const root = readFileSync(resolve(uiRoot, '../Cargo.toml'), 'utf8');
  assert.match(root, /windows = \{ version = "0\.62", features = \[/);
  for (const p of ['../crates/tod-core/Cargo.toml', '../crates/tod-net/Cargo.toml', '../crates/tod-api/Cargo.toml', '../apps/windows/Cargo.toml']) {
    const m = readFileSync(resolve(uiRoot, p), 'utf8');
    assert.match(m, /windows\.workspace = true/, p);
    assert.doesNotMatch(m, /windows = \{ version/, p);
  }
  const rebuild = readFileSync(
    resolve(uiRoot, '../crates/tod-net/src/engine/rebuild.rs'),
    'utf8',
  );
  assert.match(rebuild, /pub\(crate\) const REBUILD_BUDGET/);
  assert.match(rebuild, /pub\(crate\) fn jittered_rebuild_delay/);
  assert.match(rebuild, /pub\(crate\) fn next_renewal_at/);
});

test('coded API errors are localised by err.code.* keys (UX-W-02)', async () => {
  const { endpoints } = await import('../js/api.js');
  // A coded error message must be replaced by its localised text; the
  // server code itself rides along on the ApiError for specific flows.
  globalThis.fetch = async () => ({
    ok: false,
    status: 409,
    text: async () => JSON.stringify({ error: 'quota exceeded (HTTP 429)', code: 'quota' }),
  });
  await assert.rejects(endpoints.connect(), (err) => {
    assert.equal(err.code, 'quota');
    assert.equal(err.message, 'Monthly data allowance reached. Switch or top up account.');
    return true;
  });
  setLocale('fa');
  await assert.rejects(endpoints.connect(), (err) => {
    assert.equal(err.code, 'quota');
    assert.match(err.message, /سهمیه/);
    return true;
  });
  setLocale('en');
  // Unmapped codes keep the server message.
  globalThis.fetch = async () => ({
    ok: false,
    status: 500,
    text: async () => JSON.stringify({ error: 'weird failure', code: 'no-such-code' }),
  });
  await assert.rejects(endpoints.connect(), (err) => {
    assert.equal(err.code, 'no-such-code');
    assert.equal(err.message, 'weird failure');
    return true;
  });
});

test('connecting shows phase, elapsed, reconnecting state (UX-W-04)', () => {
  const app = source('js/app.js');
  assert.match(app, /st\.connectingSince/);
  assert.match(app, /state\.reconnecting/);
  assert.match(app, /hint\.phase\.\$\{st\.phase\}/);
  assert.match(app, /hint\.stillTrying/);
  assert.match(app, /is-urgent/);
  const i18n = source('js/i18n.js');
  for (const key of ['state.reconnecting', 'hint.phase.resolving', 'hint.phase.authorizing', 'hint.phase.dialing', 'hint.phase.starting', 'hint.stillTrying']) {
    assert.equal(i18n.split(`'${key}'`).length - 1, 2, key);
  }
});

test('android bypass controls are manual package entry, not hidden (REL-A-08)', () => {
  const app = source('js/app.js');
  assert.match(app, /bypassDomainsBlock\.hidden = false;/);
  assert.match(app, /pkgRow\.hidden = !isAndroid;/);
  assert.match(app, /chooseAppsBtn\.hidden = isAndroid;/);
  assert.match(app, /set\.pkgInvalid/);
});

test('Android bypass blocks are not hidden by win-only-block (UI-03)', () => {
  const app = source('js/app.js');
  assert.match(app, /\/\/ UI-03: bypass controls are available on Android too/);
  assert.doesNotMatch(app, /const bypassDomainsBlock = el\('div', \{ class: 'win-only-block' \}/);
  assert.doesNotMatch(app, /const bypassAppsBlock = el\('div', \{ class: 'win-only-block' \}/);
  const i18n = source('js/i18n.js');
  assert.match(i18n, /'set\.sec\.advancedAndroid': 'Bypass & advanced'/);
});

test('android settings show battery guidance row (PLT-A-09)', () => {
  const app = source('js/app.js');
  assert.match(app, /batteryRow\.hidden = !isAndroid;/);
  assert.match(app, /openBatterySettings/);
  const i18n = source('js/i18n.js');
  assert.equal(i18n.split("'set.battery'").length - 1, 2); // en + fa
});

test('direct-fallback egress surfaces as unprotected (SEC-W-05)', () => {
  const app = source('js/app.js');
  assert.match(app, /const unprotected = !!st\.unprotected/);
  assert.match(app, /state\.unprotected/);
  assert.match(app, /hint\.unprotected/);
  const i18n = source('js/i18n.js');
  assert.equal(i18n.split("'state.unprotected'").length - 1, 2); // en + fa
  assert.equal(i18n.split("'hint.unprotected'").length - 1, 2);
});

test('boot shows a booting surface, never the signed-out gate on unknown identity (UX-W-08)', () => {
  const app = source('js/app.js');
  assert.match(app, /let booting = true;/);
  assert.match(app, /booting = false;/);
  assert.match(app, /bootBox\.hidden = !booting;/);
  assert.match(app, /signOutBox\.hidden = signedIn \|\| booting;/);
  assert.match(app, /shell\.hidden = !signedIn \|\| booting;/);
  assert.match(app, /state\.lastChecked/);
  assert.match(app, /disabled = cancelling \|\| offline/);
  assert.match(app, /disabled = disconnectInFlight \|\| offline/);
  const i18n = source('js/i18n.js');
  for (const key of ['state.booting', 'state.lastChecked', 'err.unreachable']) {
    assert.equal(i18n.split(`'${key}'`).length - 1, 2, `${key} must exist in en + fa`);
  }
});

test('flag canvas CSS box matches the viewport (UI-01)', () => {
  const css = source('app.css');
  assert.match(css, /\.flagbg-canvas,\s*\n\.flagbg-shade\s*\{[^}]*width:\s*100%;[^}]*height:\s*100%;/s);
  const flagbg = source('js/flagbg.js');
  assert.match(flagbg, /canvas\.style\.width = `\$\{w\}px`;/);
  assert.match(flagbg, /canvas\.style\.height = `\$\{h\}px`;/);
});

test('Android Back replaces history instead of looping (UI-02)', () => {
  const app = source('js/app.js');
  assert.match(app, /if \(activeView !== 'vpn'\) \{\s*\n\s*history\.replaceState\(null, '', '#\/vpn'\);\s*\n\s*showView\('vpn'\);/, '__todnetHandleBack must replaceState + showView, not push');
  assert.match(app, /function navigate\(name\)[\s\S]*?history\.replaceState\(null, '', `#\/\$\{next\}`\);\s*\n\s*showView\(next\);/);
  assert.doesNotMatch(app, /location\.hash = `\/\$\{next\}`/);
});

test('quota and auth errors route to Accounts and Sign in (UI-04)', () => {
  assert.equal(describeError('Free monthly data allowance exceeded').code, 'allowance');
  assert.equal(describeError('quota exhausted').code, 'allowance');
  assert.equal(describeError('Not signed in').code, 'auth');
  assert.equal(describeError('HTTP 401 unauthorized').code, 'auth');
  const app = source('js/app.js');
  assert.match(app, /info\.code === 'allowance' \|\| info\.code === 'quota'/);
  assert.match(app, /onClick: \(\) => openAccountModal\(\)/);
  assert.match(app, /info\.code === 'auth'[\s\S]*?onClick: \(\) => openLoginModal\(\)/);
  assert.doesNotMatch(app, /openAccountsModal/);
});

test('all ten settings, search, picker and command inputs have accessible labels (UI-05)', () => {
  const app = source('js/app.js');
  const names = ['socksIn', 'httpIn', 'dohIn', 'bypassIn', 'pkgIn', 'procSearch', 'qIn', 'searchIn'];
  const bad = [];
  for (const m of app.matchAll(/const (\w+) = el\('input',\s*\{([\s\S]*?)\}\);/g)) {
    if (!names.includes(m[1])) continue;
    if (!m[2].includes("'aria-label':")) bad.push(m[0].split(/\r?\n/)[0].trim());
  }
  assert.deepEqual(bad, [], 'every unlabeled input needs aria-label');
  // qIn (locations + command), searchIn (locations + app picker + logs).
  assert.equal((app.match(/const qIn = el\('input', \{[^\n]*'aria-label'/g) || []).length, 2);
  assert.equal((app.match(/const searchIn = el\('input',[\s\S]*?'aria-label':/g) || []).length, 3);
});

test('captcha modal offers new image and browser fallback (UI-06)', () => {
  const app = source('js/app.js');
  assert.match(app, /const newImgBtn = btn\(t\('acct\.captchaNewImage'\)/);
  assert.match(app, /const browserBtn = btn\(t\('acct\.captchaBrowser'\)/);
  assert.match(app, /openURL\('https:\/\/accounts\.firefox\.com\/signin'\)/);
  assert.match(app, /'aria-describedby': hintId/);
  const i18n = source('js/i18n.js');
  for (const key of ['acct.captchaNewImage', 'acct.captchaBrowser']) {
    assert.equal(i18n.split(`'${key}'`).length - 1, 2, key);
  }
});

test('unified glass material, scoped blur and no diagonal sheen (UI-07)', () => {
  const css = source('app.css');
  // High-opacity tint + raised scrim per Direction A.
  assert.match(css, /--glass-tint: rgba\(13, 16, 26, \.82\);/);
  assert.match(css, /--glass-tint-hover: rgba\(13, 16, 26, \.87\);/);
  assert.match(css, /--glass-tint: rgba\(248, 249, 252, \.88\);/);
  assert.match(css, /--glass-tint-hover: rgba\(248, 249, 252, \.93\);/);
  assert.match(css, /--flag-scrim-opacity: \.22;/);
  assert.match(css, /--flag-scrim-opacity: \.16;/);
  assert.match(css, /--glass-highlight: rgba\(255, 255, 255, \.045\);/);
  assert.match(css, /--glass-highlight: rgba\(255, 255, 255, \.25\);/);
  // No 16% diagonal sheen anywhere.
  assert.doesNotMatch(css, /linear-gradient\(135deg/);
  // One canonical material rule covers all six panels.
  assert.match(css, /\.card,\s*\n\.status-card,\s*\n\.metrics-grid,\s*\n\.view-head,\s*\n\.container > \.toolbar,\s*\n\.loc-list \{[^}]*background: var\(--glass-tint\);[^}]*inset 0 1px 0 var\(--glass-highlight\);/s);
  // Each component is declared once (no duplicate override blocks).
  for (const sel of ['.status-card {', '.card {', '.metrics-grid {', '.view-head {', '.container > .toolbar {', '.loc-item {', '.notice {']) {
    const re = new RegExp(`^${sel.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}`, 'gm');
    assert.equal((css.match(re) || []).length, 1, `${sel} should appear once`);
  }
  // .loc-list and .modal also have responsive size-only overrides; only one
  // canonical block each may set a background.
  assert.equal((css.match(/^\.loc-list \{[^}]*background:/gm) || []).length, 1);
  assert.equal((css.match(/^\.modal \{[^}]*background:/gm) || []).length, 1);
  // No live blur on the six flag-overlapping panels...
  for (const sel of ['.metrics-grid', '.view-head', '.container > .toolbar', '.loc-list', '.banner', '.notice']) {
    const re = new RegExp(`^${sel.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')} \\{[^}]*backdrop-filter:`, 'm');
    assert.doesNotMatch(css, re, `${sel} must not blur a live flag`);
  }
  // ...but reduced-motion static frames enable the unified blur.
  assert.match(css, /@media \(prefers-reduced-motion: reduce\) \{[^}]*body\.flag-active \.topbar::before,[\s\S]*?backdrop-filter: var\(--glass-blur\);/s);
  assert.match(css, /--glass-blur: blur\(14px\) saturate\(135%\);/);
  // The flag module leaves the themed scrim opacity to CSS.
  const flagbg = source('js/flagbg.js');
  assert.doesNotMatch(flagbg, /shade\.style\.setProperty\('--flag-scrim-opacity'/);
});

test('modals are solid surfaces and backdrop uses themed scrim (UI-08)', () => {
  const css = source('app.css');
  assert.match(css, /--scrim: rgba\(5, 6, 10, \.70\);/);
  assert.match(css, /--scrim: rgba\(15, 23, 42, \.45\);/);
  assert.match(css, /--shadow-modal: 0 20px 50px rgba\(0, 0, 0, \.55\);/);
  assert.match(css, /--shadow-modal: 0 20px 50px rgba\(15, 23, 42, \.22\);/);
  const backdrop = css.match(/^\.backdrop \{[^}]*\}/m)?.[0] || '';
  assert.match(backdrop, /background: var\(--scrim\);/);
  assert.match(backdrop, /backdrop-filter: blur\(4px\);/);
  const modal = css.match(/^\.modal \{[^}]*\}/m)?.[0] || '';
  assert.match(modal, /border-radius: var\(--r-md\);/);
  assert.match(modal, /background: var\(--surface\);/);
  assert.match(modal, /box-shadow: var\(--shadow-modal\);/);
  assert.doesNotMatch(modal, /linear-gradient|var\(--glass-tint\)/);
  // Solid modals never need the Android glass blur.
  assert.doesNotMatch(css, /body\.is-android \.modal,/);
});

test('contrast tokens meet WCAG AA for hover, placeholders and errors (UI-16)', () => {
  const css = source('app.css');
  assert.match(css, /--accent: #c2410c;\r?\n  --accent-hover: #9a3412;\r?\n  --focus-ring: #ea580c;/);
  assert.match(css, /--danger: #f87171;/);
  assert.match(css, /--warn: #92400e;/);
  assert.match(css, /--danger: #b91c1c;/);
  assert.match(css, /\.input::placeholder \{ color: var\(--text-3\); opacity: 1; \}/);
  assert.match(css, /:focus-visible \{\r?\n  outline: 2px solid var\(--focus-ring\);/);
  assert.match(css, /\.input:focus \{ border-color: var\(--focus-ring\); \}/);
  // Hover text on primary buttons uses the darkened rust token.
  assert.match(css, /\.cta\.is-primary:hover:not\(:disabled\) \{ background: var\(--accent-hover\); \}/);
  assert.match(css, /\.btn\.is-primary:hover:not\(:disabled\) \{ background: var\(--accent-hover\); \}/);

  const hex = (h) => [0, 2, 4].map((i) => parseInt(h.replace('#', '').slice(i, i + 2), 16));
  const lin = (c) => { c /= 255; return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; };
  const lum = (rgb) => 0.2126 * lin(rgb[0]) + 0.7152 * lin(rgb[1]) + 0.0722 * lin(rgb[2]);
  const ratio = (a, b) => (Math.max(lum(a), lum(b)) + 0.05) / (Math.min(lum(a), lum(b)) + 0.05);
  assert.ok(ratio([255, 255, 255], hex('#9a3412')) >= 4.5, 'primary hover text');
  assert.ok(ratio([255, 255, 255], hex('#9a320a')) >= 4.5, 'light primary hover text');
  assert.ok(ratio(hex('#949ba8'), hex('#1c1e25')) >= 4.5, 'dark placeholder');
  assert.ok(ratio(hex('#4f5664'), hex('#f0f1f4')) >= 4.5, 'light placeholder');
  assert.ok(ratio(hex('#f87171'), hex('#1c1e25')) >= 4.5, 'dark error text');
  assert.ok(ratio(hex('#b91c1c'), hex('#f0f1f4')) >= 4.5, 'light error text');
  assert.ok(ratio(hex('#92400e'), [248, 238, 230]) >= 4.5, 'light exit error pill');
  assert.ok(ratio(hex('#ea580c'), hex('#15161b')) >= 3, 'dark focus ring');
  assert.ok(ratio(hex('#b83c0c'), hex('#f6f6f8')) >= 3, 'light focus ring');
});

test('interactive control boundaries meet 3:1 non-text contrast (UI-17)', () => {
  const css = source('app.css');
  assert.match(css, /--border-control: rgba\(255, 255, 255, \.34\);/);
  assert.equal((css.match(/--border-control: rgba\(15, 23, 42, \.48\);/g) || []).length, 2, 'light token in media + data-theme');

  for (const sel of ['\\.input', '\\.switch', '\\.icon-btn', '\\.btn']) {
    const re = new RegExp(`^${sel} \\{[^}]*border: 1px solid var\\(--border-control\\);`, 'm');
    assert.match(css, re, `${sel} must use --border-control`);
  }
  assert.match(css, /^\.cta\.is-secondary \{[^}]*border: 1px solid var\(--border-control\); \}/m);
  assert.match(css, /^\.cta\.is-ok \{[^}]*border: 1px solid var\(--border-control\); \}/m);
  // Primary/ghost buttons stay borderless; danger keeps its semantic border.
  assert.match(css, /^\.btn\.is-primary \{ border-color: transparent;/m);
  assert.match(css, /^\.btn\.is-ghost \{ border-color: transparent;/m);
  assert.match(css, /^\.btn\.is-danger \{ border-color: var\(--danger-border\);/m);

  // Blend the alpha border over the real surfaces and measure WCAG 1.4.11.
  const lin = (c) => { c /= 255; return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; };
  const lum = (rgb) => 0.2126 * lin(rgb[0]) + 0.7152 * lin(rgb[1]) + 0.0722 * lin(rgb[2]);
  const ratio = (a, b) => (Math.max(lum(a), lum(b)) + 0.05) / (Math.min(lum(a), lum(b)) + 0.05);
  const blend = (fg, bg, a) => fg.map((v, i) => v * a + bg[i] * (1 - a));
  for (const bg of [[21, 22, 27], [28, 30, 37]]) {
    const border = blend([255, 255, 255], bg, 0.34);
    assert.ok(ratio(border, bg) >= 3, `dark control border on ${bg}: ${ratio(border, bg).toFixed(2)}`);
  }
  for (const bg of [[255, 255, 255], [240, 241, 244]]) {
    const border = blend([15, 23, 42], bg, 0.48);
    assert.ok(ratio(border, bg) >= 3, `light control border on ${bg}: ${ratio(border, bg).toFixed(2)}`);
  }
});

test('Persian RTL metrics, locations and exit pill isolate numeric runs (UI-09)', () => {
  const app = source('js/app.js');
  // Metric cells follow document direction; only numeric+unit tokens are bdi-isolated.
  assert.doesNotMatch(app, /metric-(?:val|sub)[^']*\bltr\b/);
  assert.match(app, /function setLtrText\(node, value\)/);
  assert.match(app, /function setLtrTemplate\(node, template, vars\)/);
  assert.match(app, /parts\.push\(el\('bdi', \{ dir: 'ltr', text: String\(vars\[m\[1\]\]\) \}\)\)/);
  assert.match(app, /setLtrText\(downVal, `\$\{formatBytes\(rateDown\)\}\/s`\);/);
  assert.match(app, /setLtrTemplate\(downTot, t\('metrics\.total'\), \{ val: formatBytes\(st\.bytesDown \|\| 0\) \}\);/);
  assert.match(app, /setLtrText\(upVal, `\$\{formatBytes\(rateUp\)\}\/s`\);/);
  assert.match(app, /setLtrTemplate\(upTot, t\('metrics\.total'\), \{ val: formatBytes\(st\.bytesUp \|\| 0\) \}\);/);
  assert.match(app, /setLtrText\(quotaVal, max > 0 \? formatBytes\(left\) : '\u2014'\);/);
  assert.match(app, /setLtrTemplate\(quotaTot, t\('metrics\.of'\), \{ total: formatBytes\(max\) \}\);/);
  // Locations latency keeps "NN ms" LTR inside RTL rows (list + picker).
  const msRenders = app.match(/el\('bdi', \{ class: [^,]*, dir: 'ltr', text: ` ?\$\{loc\.latencyMs\} ms` \}\)/g) || [];
  assert.equal(msRenders.length, 2, 'list and picker latencies are bdi-isolated');
  // Account modal quota run.
  assert.match(app, /el\('bdi', \{ dir: 'ltr', text: `\$\{formatBytes\(acc\.quotaLeft \|\| 0\)\} \/ \$\{formatBytes\(acc\.quotaMax\)\}` \}\)/);
  // Exit pill: localized country, no whole-pill .ltr, isolated IP + latency, Copy outside isolation.
  assert.doesNotMatch(app, /exit-pill ltr/);
  assert.match(app, /function exitCountryLabel\(status\)/);
  assert.match(app, /return countryName\(hit\.countryCode\) \|\| status\.exitCountry \|\| hit\.countryCode;/);
  assert.match(app, /const country = exitCountryLabel\(st\);/);
  assert.match(app, /kids\.push\(el\('bdi', \{ dir: 'ltr', text: shownIp \}\)\);/);
  assert.match(app, /kids\.push\(document\.createTextNode\(' \u00b7 '\), el\('bdi', \{ dir: 'ltr', text: `\$\{st\.exitLatencyMs\} ms` \}\)\);/);
  assert.match(app, /kids\.push\(document\.createTextNode\(` \u00b7 \$\{t\('common\.copy'\)\}`\)\);/);
});

test('bottom-nav indicator uses active-tab geometry and snaps on mount/dir flip (UI-10)', () => {
  const css = source('app.css');
  const app = source('js/app.js');
  const indicator = css.match(/^\.tabs-indicator \{[^}]*\}/m)?.[0] || '';
  assert.match(indicator, /left: 0;/);
  assert.match(indicator, /inset-inline-start: auto;/);
  assert.match(indicator, /transition: none;/);
  assert.doesNotMatch(indicator, /inset-inline-start: 8px/);
  // Phone bottom bar clips any stale indicator and is a positioning context.
  assert.match(css, /@media \(max-width: 600px\) \{[\s\S]*?\.tabs \{[^}]*position: fixed;[\s\S]*?overflow: hidden;/);
  assert.match(css, /^\.tabs \{[^}]*position: relative;/m);
  // Icon lift settles with the pill instead of springing past it.
  assert.match(css, /^\.tab-icon \{[^}]*transition: transform var\(--dur-base\) var\(--ease-out\);/m);

  // Geometry from real rects; no dir-sign / percentage index math.
  assert.match(app, /function positionTabsIndicator\(activeBtn, animate\)/);
  assert.match(app, /const navRect = nav\.getBoundingClientRect\(\);/);
  assert.match(app, /const btnRect = activeBtn\.getBoundingClientRect\(\);/);
  assert.match(app, /const x = Math\.round\(btnRect\.left - navRect\.left\);/);
  assert.match(app, /translate3d\(\$\{x\}px, 0, 0\)/);
  assert.doesNotMatch(app, /activeIdx/);
  assert.doesNotMatch(app, /translateX\(\$\{dir \* activeIdx/);
  // Transition only on an actual tab click; mount/resize/lang updates snap.
  assert.match(app, /indicator\.style\.transition = shouldAnimate \? 'transform 180ms cubic-bezier\(0\.23, 1, 0\.32, 1\)' : 'none';/);
  assert.match(app, /const shouldAnimate = !!\(animate && !reduced && tabsIndicatorReady && tabsIndicatorSig && sig !== tabsIndicatorSig\);/);
  assert.match(app, /const animateIndicator = tabsIndicatorAnimateNext;\r?\n  tabsIndicatorAnimateNext = false;\r?\n  positionTabsIndicator\(activeBtn, animateIndicator\);/);
  assert.match(app, /tabsIndicatorAnimateNext = true;\r?\n      navigate\(b\.dataset\.view\);/);
});

test('phone metrics use 2-up rates and full-width allowance row (UI-11)', () => {
  const css = source('app.css');
  const app = source('js/app.js');
  assert.match(css, /@media \(max-width: 600px\) \{[\s\S]*?\.metrics-grid \{ grid-template-columns: repeat\(2, minmax\(0, 1fr\)\); \}/);
  assert.match(css, /\.metric-cell\.metric-cell-quota \{[^}]*grid-column: 1 \/ -1;[^}]*display: flex;[^}]*justify-content: space-between;[^}]*border-inline-start: 0;[^}]*border-top: 1px solid var\(--glass-border\);/);
  assert.match(css, /\.metric-cell-quota \.metric-vals \{ text-align: end; \}/);
  assert.match(app, /el\('div', \{ class: 'metric-cell metric-cell-quota' \}, \[\s*el\('div', \{ class: 'metric-label', text: t\('metrics\.quota'\) \}\),\s*el\('div', \{ class: 'metric-vals' \}, \[quotaVal, quotaTot\]\),/);
});

test('Locations phone toolbar stacks search above filter and refresh (UI-12)', () => {
  const css = source('app.css');
  const app = source('js/app.js');
  assert.match(app, /el\('div', \{ class: 'toolbar toolbar-locations' \}, \[searchIn, filterSeg, refreshBtn\]\)/);
  assert.doesNotMatch(app, /style: 'flex:1 1 200px'/);
  assert.match(css, /^\.toolbar-locations \.input \{ flex: 1 1 200px; \}/m);
  assert.match(css, /@media \(max-width: 600px\) \{[\s\S]*?#viewport \.toolbar:not\(\.toolbar-locations\) \.input \{ flex: 1 1 120px !important; \}[\s\S]*?\.toolbar-locations \.input \{ flex: 1 1 100%; width: 100%; min-height: var\(--h-touch\); \}[\s\S]*?\.toolbar-locations \.seg \{ flex: 1 1 auto; min-width: 0; \}[\s\S]*?\.toolbar-locations \.seg button \{ flex: 1 1 0; \}[\s\S]*?\.toolbar-locations \.btn \{ flex: 0 0 auto; min-height: var\(--h-touch\); \}/);
});

test('command palette is compact, keyboard-driven, gated and instant (UI-13)', () => {
  const css = source('app.css');
  const app = source('js/app.js');
  const i18n = source('js/i18n.js');
  for (const key of ['cmd.actions', 'cmd.switchMode', 'cmd.refreshLocations', 'cmd.themeDark', 'cmd.themeLight', 'cmd.themeSystem', 'cmd.noResults']) {
    assert.equal(i18n.split(`'${key}'`).length - 1, 2, key);
  }
  // MO-W-01: normal modals animate out; instant variant skips animation.
  assert.match(css, /\.backdrop \{[^}]*animation: fade-in var\(--dur-base\) var\(--ease-out\);[^}]*transition: opacity var\(--dur-fast\) var\(--ease-out\);/);
  assert.match(css, /\.backdrop\.is-closing \{ opacity: 0; pointer-events: none; \}/);
  assert.match(css, /\.backdrop\.is-instant,\s*\.backdrop\.is-instant \.modal \{ animation: none; transition: none; \}/);
  assert.match(css, /\.modal \{[^}]*animation: modal-in var\(--dur-slow\) var\(--ease-out\);[^}]*transition: opacity var\(--dur-fast\) var\(--ease-out\), transform var\(--dur-fast\) var\(--ease-out\);/);
  assert.match(css, /\.backdrop\.is-closing \.modal \{ opacity: 0; transform: scale\(\.96\) translateY\(4px\); \}/);
  assert.match(app, /function openModal\(\{ title, body, onClose, wide = false, instant = false, cls = '' \} = \{\}\)/);
  assert.match(app, /let closing = false;/);
  assert.match(app, /if \(closing\) return;/);
  assert.match(app, /backdrop\.classList\.add\('is-closing'\);/);
  assert.match(app, /const safetyTimer = setTimeout\(finish, 220\);/);
  assert.match(app, /backdrop\.addEventListener\('transitionend', onEnd\);/);
  // VD-W-03: compact palette layout.
  assert.match(css, /\.backdrop\.is-command \.modal \{ max-width: 480px; padding: 14px; gap: 8px; \}/);
  assert.match(css, /\.cmd-input \{ height: 38px; font-size: var\(--fs-md\); \}/);
  assert.match(css, /\.cmd-list \{ display: flex; flex-direction: column; gap: 2px;[^}]*max-height: 46vh;[^}]*overflow-y: auto; \}/);
  assert.match(css, /\.cmd-row \{[^}]*height: 36px;[^}]*padding: 0 10px;[^}]*border-radius: var\(--r-sm\);[^}]*font-size: var\(--fs-base\);/);
  assert.match(css, /^\.cmd-row\.is-active \{ background: var\(--surface-2\); \}/m);
  assert.match(css, /@media \(hover: hover\) and \(pointer: fine\) \{\s*\n\s*\.cmd-row:hover \{ background: var\(--surface-2\); \}/);
  assert.match(css, /\.cmd-row-hint \{[^}]*font-family: var\(--mono\);/);
  assert.match(css, /\.cmd-section \{[^}]*font-size: var\(--fs-xs\);[^}]*text-transform: uppercase;/);
  // XF-W-02: combobox + options, arrow/Home/End/Enter, instant open, Ctrl+K toggle.
  assert.match(app, /class: 'cmd-list', id: 'cmdList', role: 'listbox'/);
  assert.match(app, /const qIn = el\('input', \{[^\n]*role: 'combobox'[^\n]*'aria-controls': 'cmdList'/);
  assert.match(app, /if \(e\.key === 'ArrowDown'\) \{ e\.preventDefault\(\); setActive\(cmdActive \+ 1\); \}/);
  assert.match(app, /else if \(e\.key === 'ArrowUp'\)/);
  assert.match(app, /else if \(e\.key === 'Home'\)/);
  assert.match(app, /else if \(e\.key === 'End'\)/);
  assert.match(app, /else if \(e\.key === 'Enter' && hits\.length && cmdActive >= 0\)/);
  assert.match(app, /instant: true,\s*cls: 'is-command'/);
  assert.match(app, /if \(commandPaletteClose\) commandPaletteClose\(\);\s*else if \(!modalStack\.length\) openCommandModal\(\);/);
  // While connecting, the palette offers Cancel rather than Connect.
  assert.match(app, /const connecting = st\.state === 'connecting';/);
  assert.match(app, /connecting\s*\? \{ name: t\('cta\.cancel'\), run: \(\) => doCancel\(\) \}/);
  // Signed-out users see no countries list; search matches codes, English/localized names and aliases; no 12-row cap.
  assert.match(app, /const countries = signedIn \? collapseCountries\(state\.locations \|\| \[\]\)\.map/);
  assert.match(app, /function englishCountryName\(code\)/);
  assert.match(app, /cc === 'GB' \? ' uk britain england' : \(cc === 'US' \? ' usa america' : ''\)/);
  assert.doesNotMatch(app, /\.slice\(0, 12\)/);
  assert.match(app, /return q\.split\(\/\\s\+\/\)\.filter\(Boolean\)\.every\(\(token\) => words\.some\(\(w\) => w\.startsWith\(token\)\)\);/);
  // Favorites → recent → latency sort and section count hint.
  assert.match(app, /const af = favorites\.includes\(a\.cc\) \? favorites\.indexOf\(a\.cc\) : 999;/);
  assert.match(app, /if \(ar !== br\) return ar - br;/);
  assert.match(app, /return \(a\.latencyMs \|\| 99999\) - \(b\.latencyMs \|\| 99999\);/);
  assert.match(app, /addSection\(`\$\{t\('nav\.locations'\)\} \(\$\{countryHits\.length\}\)`, countryHits\);/);
  // Shortcut hints and new commands.
  assert.match(app, /navCmd\('nav\.vpn', 'Ctrl\+1', 'vpn'\)/);
  for (const needle of ["t('acct.title')", "t('cmd.switchMode')", "t('cmd.refreshLocations')", "t('cmd.themeDark')", "t('cmd.themeLight')", "t('cmd.themeSystem')", 'views.locations.refresh()']) {
    assert.ok(app.includes(needle), needle);
  }
  assert.match(app, /refresh: \(\) => loadLocations\(true\),/);
});

test('Windows caption buttons stretch full-height, keep SVG icons and RTL scrollbar hit-test (UI-14)', () => {
  const css = source('app.css');
  const app = source('js/app.js');
  // LP-W-01: definite topbar height + stretched topbar-right / win-controls.
  assert.match(css, /^\.topbar \{[^}]*height: 44px;[^}]*min-height: 44px;[^}]*flex: 0 0 44px;/m);
  assert.match(css, /^\.topbar-right \{[^}]*align-self: stretch;[^}]*\}/m);
  assert.doesNotMatch(css.match(/^\.topbar-right \{[^}]*\}/m)?.[0] || '', /height: 100%/);
  assert.match(css, /^\.win-controls \{[^}]*align-items: stretch;[^}]*align-self: stretch;[^}]*flex: 0 0 auto;/m);
  assert.match(css, /^\.win-btn \{[^}]*width: 46px;[^}]*height: 100%;/m);
  // LP-W-03: toggle crisp SVGs in place, never overwrite with text glyphs.
  const html = source('index.html');
  assert.match(html, /id="tbMax"[^>]*><svg class="icon-maximize"[^>]*><rect x="1\.5" y="1\.5" width="7" height="7"\/><\/svg><svg class="icon-restore"[^>]*><path d="M3\.5 1\.5h5v5"\/><rect x="1\.5" y="3\.5" width="5" height="5"\/><\/svg><\/button>/);
  assert.match(css, /\.win-btn \.icon-restore \{ display: none; \}/);
  assert.match(css, /\.win-btn\.is-maximized \.icon-restore \{ display: block; \}/);
  assert.match(css, /\.win-btn\.is-maximized \.icon-maximize \{ display: none; \}/);
  assert.match(app, /maxBtn\.classList\.toggle\('is-maximized', !!state\.maximized\);/);
  assert.doesNotMatch(app, /maxBtn\.(textContent|innerHTML) =/);
  // LP-W-02: RTL scrollbar hit-testing uses the node's computed direction.
  assert.match(app, /const isRtl = getComputedStyle\(node\)\.direction === 'rtl';/);
  assert.match(app, /const onBar = isRtl\s*\?\s*e\.clientX >= rect\.left && e\.clientX <= rect\.left \+ 16\s*:\s*e\.clientX >= rect\.right - 16 && e\.clientX <= rect\.right;/);
});

test('phone layout is Android-scoped and Windows zoom keeps the desktop topbar (UI-15)', () => {
  const css = source('app.css');
  const lines = css.split(/\r?\n/);
  const start = lines.findIndex((l) => l.trim() === '@media (max-width: 600px) {');
  const end = lines.indexOf('}', start);
  assert.ok(start > 0 && end > start, 'phone media block');
  const phone = lines.slice(start + 1, end);
  let inComment = false;
  let depth = 0;
  const selectors = [];
  for (const line of phone) {
    const trimmed = line.trim();
    if (inComment) { if (trimmed.includes('*/')) inComment = false; continue; }
    if (trimmed.startsWith('/*')) { if (!trimmed.includes('*/')) inComment = true; continue; }
    if (!trimmed) continue;
    if (depth === 0) selectors.push(trimmed);
    depth += (line.match(/\{/g) || []).length - (line.match(/\}/g) || []).length;
  }
  assert.ok(selectors.length >= 30, `expected phone rules, got ${selectors.length}`); // UI-24 moved shared Android touch rules out of this block
  for (const selector of selectors) {
    assert.ok(selector.includes('body.is-android'), `phone selector must be Android-scoped: ${selector}`);
  }
  assert.ok(phone.some((l) => l.trim() === ':where(body.is-android) .tabs {'));
  assert.ok(phone.some((l) => l.trim() === ':where(body.is-android) .viewport { padding: 14px 14px calc(84px + 0.75em); }'));
  assert.doesNotMatch(css, /\n\s*\.tabs \{\s*\n\s*position: fixed;/);
  // Windows/WebView2 zoom fallback: compact single-row desktop topbar, no phone chrome.
  assert.match(css, /@media \(max-width: 600px\) \{\s*\n\s*body:not\(\.is-android\) \.tab-icon \{ display: block; \}/);
  assert.match(css, /body:not\(\.is-android\) \.tab-label \{ display: none; \}/);
  assert.match(css, /body:not\(\.is-android\) \.tab \{ padding-inline: 8px; \}/);
  assert.match(css, /body:not\(\.is-android\) #cmdBtn \{ padding-inline: 5px; \}/);
  assert.match(css, /body:not\(\.is-android\) \.brand-name \{ display: none; \}/);
  assert.match(css, /body:not\(\.is-android\) \.acct-pill \{ max-width: 110px;/);
  // IME tab-hiding is Android-only and driven by body.ime-open (UI-26).
  assert.doesNotMatch(css, /body\.is-android\.input-focused \.tabs/);
  assert.doesNotMatch(css, /(^|\n)body\.input-focused \.tabs/);
});

test('forced-colors active segment selector and interaction states exist (UI-18)', () => {
  const css = source('app.css');
  assert.doesNotMatch(css, /\.seg button\.is-active/);
  assert.match(css, /@media \(forced-colors: active\) \{[\s\S]*?\.tab\.is-active, \.seg button\[aria-pressed="true"\], \.cta\.is-primary \{\s*\n\s*border: 2px solid Highlight;/);
  assert.match(css, /\.seg button:hover:not\(:disabled\):not\(\[aria-pressed="true"\]\) \{ color: var\(--text\); \}/);
  assert.match(css, /\.seg button:disabled \{ opacity: \.45; cursor: not-allowed; \}/);
  assert.match(css, /\.switch:hover:not\(:disabled\) \{ border-color: var\(--text-3\); \}/);
  assert.match(css, /\.input:disabled \{ opacity: \.5; cursor: not-allowed; \}/);
  assert.match(css, /\.input\[aria-invalid="true"\] \{ border-color: var\(--danger\); \}/);
  assert.match(css, /\.icon-btn:active, \.row-btn:active, \.loc-item:active \{ transform: scale\(\.97\); \}/);
  assert.match(css, /^\.details-box\[open\] summary \{ color: var\(--text\); \}/m);
  assert.match(css, /@media \(hover: hover\) and \(pointer: fine\) \{\s*\n\s*\.details-box summary:hover \{ color: var\(--text\); \}/);
  assert.match(css, /\.star-btn:hover \{ color: var\(--text\); \}/);
  assert.match(css, /\.star-btn\.is-fav:hover \{ color: var\(--warn\); opacity: \.85; \}/);
  assert.match(css, /\.chip button:hover \{ color: var\(--danger\); \}/);
  assert.match(css, /\.link-btn:hover \{ color: var\(--text\); \}/);
  assert.match(css, /\.pw-toggle\[aria-pressed="true"\] \{ background: var\(--surface-hover\); color: var\(--text\); font-weight: 600; \}/);
});

test('Locations rows expose full names, pressed state and distinct star labels (UI-19)', () => {
  const app = source('js/app.js');
  const i18n = source('js/i18n.js');
  assert.match(app, /return el\('span', \{ class: 'cc-badge', 'aria-hidden': 'true', text: /);
  const locMain = app.match(/el\('button', \{\s*class: 'loc-main',[\s\S]*?\}, \[/);
  assert.ok(locMain, 'loc-main button block');
  assert.doesNotMatch(locMain[0], /aria-label/);
  assert.match(locMain[0], /'aria-pressed': String\(loc\.countryCode === chosenCc\),/);
  assert.match(app, /'aria-label': t\('loc\.favorite', \{ country: name \}\),/);
  // Leading space keeps the accessible name "Germany 31 ms" (AX tree otherwise concatenates "Germany31 ms").
  assert.equal(app.split("text: ` ${loc.latencyMs} ms`").length - 1, 2);
  assert.equal(i18n.split("'loc.favorite'").length - 1, 2, 'loc.favorite in both locales');
  assert.match(i18n, /'loc\.favorite': 'Favorite \{country\}',/);
  assert.ok(i18n.includes("'loc.favorite': 'افزودن {country} به علاقه‌مندی‌ها',"));
  assert.doesNotMatch(app, /'aria-label': name,/);
});

test('auth errors are announced and linked; banner alerts stay live under modals (UI-20)', () => {
  const app = source('js/app.js');
  const i18n = source('js/i18n.js');
  // Banner host is a role=alert live region and must not be inerted by modals.
  assert.match(app, /for \(const id of \['topbar', 'viewport'\]\)/);
  assert.doesNotMatch(app, /for \(const id of \[[^\]]*bannerHost/);
  assert.match(app, /function setFieldInvalid\(input, errId, on\) \{[\s\S]*?input\.setAttribute\('aria-invalid', 'true'\);[\s\S]*?input\.setAttribute\('aria-describedby', next\.join\(' '\)\);/);
  const login = app.slice(app.indexOf('function openLoginModal'), app.indexOf('function openCaptchaModal'));
  assert.match(login, /const errId = 'login-err';/);
  assert.match(login, /const errEl = el\('div', \{ class: 'err-text', id: errId, role: 'alert', hidden: true \}\);/);
  assert.match(login, /setFieldInvalid\(emailIn, errId, !email\);/);
  assert.match(login, /setFieldInvalid\(pwIn, errId, !password\);/);
  assert.match(login, /setFieldInvalid\(emailIn, errId, true\);/);
  assert.match(login, /setFieldInvalid\(pwIn, errId, true\);/);
  const captcha = app.slice(app.indexOf('function openCaptchaModal'), app.indexOf('function openVerifyModal'));
  assert.match(captcha, /const errId = `captcha-err-\$\{seq\}`;/);
  assert.match(captcha, /const errEl = el\('div', \{ class: 'err-text', id: errId, role: 'alert', hidden: true \}\);/);
  assert.match(captcha, /setFieldInvalid\(ansIn, errId, true\);/);
  assert.match(captcha, /setFieldInvalid\(ansIn, errId, false\);/);
  assert.match(captcha, /showErr\(t\('err\.captchaRequired'\)\);/);
  const verify = app.slice(app.indexOf('function openVerifyModal'), app.indexOf('function openAccountModal'));
  assert.match(verify, /const errId = `verify-err-\$\{\+\+modalSeq\}`;/);
  assert.match(verify, /const errEl = el\('div', \{ class: 'err-text', id: errId, role: 'alert', hidden: true \}\);/);
  assert.match(verify, /setFieldInvalid\(codeIn, errId, true\);/);
  assert.match(verify, /setFieldInvalid\(codeIn, errId, false\);/);
  // Connection failure announcements include the actionable reason.
  assert.match(app, /function statusErrorDetail\(raw\)/);
  assert.match(app, /const annKey = .*?\(s === 'error' \|\| connErr\) \? errRaw : ''/);
  assert.match(app, /lr\.textContent = detail \? `\$\{t\('state\.error'\)\}: \$\{detail\}` : t\('state\.error'\);/);
  assert.match(app, /noticeBox\.replaceChildren\(\s*\n\s*el\('div', \{ class: 'notice-actions' \}, actions\),\s*\n\s*\);/);
  assert.equal(i18n.split("'err.captchaRequired'").length - 1, 2, 'err.captchaRequired in both locales');
});

test('skip link, Settings h2 headings and Locations region exist (UI-21)', () => {
  const html = source('index.html');
  const css = source('app.css');
  const app = source('js/app.js');
  const i18n = source('js/i18n.js');
  assert.match(html, /<body>\s*\n\s*<a class="skip-link" href="#viewport">Skip to main content<\/a>\s*\n\s*<header class="topbar"/);
  assert.match(html, /<main class="viewport" id="viewport" tabindex="-1"><\/main>/);
  assert.match(css, /\.skip-link \{[^}]*position: fixed;[^}]*inset-block-start: 8px;[^}]*inset-inline-start: 12px;[^}]*z-index: 70;[^}]*transform: translateY\(calc\(-100% - 14px\)\);/s);
  assert.match(css, /\.skip-link:focus-visible \{\s*\n\s*transform: translateY\(0\);\s*\n\s*outline: 2px solid var\(--focus-ring\);/);
  assert.match(app, /skipLink\.addEventListener\('click', \(e\) => \{\s*\n\s*e\.preventDefault\(\);\s*\n\s*viewport\.focus\(\{ preventScroll: true \}\);\s*\n\s*viewport\.scrollIntoView\(\{ block: 'start' \}\);/);
  assert.match(app, /if \(skipLink\) setText\(skipLink, t\('skip\.link'\)\);/);
  assert.equal((app.match(/el\('h2', \{ class: 'section-label'/g) || []).length, 4); // UI-25 adds the Account heading
  assert.doesNotMatch(app, /el\('div', \{ class: 'section-label'/);
  assert.match(app, /const listEl = el\('div', \{ class: 'loc-list', role: 'region', 'aria-label': t\('nav\.locations'\) \}\);/);
  assert.equal(i18n.split("'skip.link'").length - 1, 2, 'skip.link in both locales');
});

test('process picker focus/Escape, logs keyboard scroll and seg arrow keys (UI-22)', () => {
  const app = source('js/app.js');
  // Segmented controls: roving tab stop + mirrored horizontal arrow keys.
  assert.match(app, /function segTabStop\(wrap, preferred = null\)/);
  assert.match(app, /for \(const b of buttons\) b\.tabIndex = b === active \? 0 : -1;/);
  assert.match(app, /if \(!\[[^\]]*'ArrowLeft', 'ArrowRight', 'Home', 'End'\]\.includes\(e\.key\)\) return;/);
  assert.match(app, /const rtl = document\.documentElement\.dir === 'rtl';/);
  assert.match(app, /const forward = rtl \? e\.key === 'ArrowLeft' : e\.key === 'ArrowRight';/);
  assert.match(app, /next = \(current \+ \(forward \? 1 : -1\) \+ items\.length\) % items\.length;/);
  assert.match(app, /segTabStop\(wrap, items\[next\]\);\s*\n\s*items\[next\]\.focus\(\);/);
  assert.match(app, /if \(!wrap\.contains\(document\.activeElement\)\) segTabStop\(wrap\);/);
  // Process picker: modal dialog focuses search on open, Escape closes and restores focus.
  assert.match(app, /openModal\(\{\s*\n\s*title: t\('set\.addAppBtn'\),\s*\n\s*body,\s*\n\s*cls: 'is-app-picker',\s*\n\s*\}\);\s*\n\s*renderList\(\);\s*\n\s*loadApps\(\);\s*\n\s*requestAnimationFrame\(\(\) => searchIn\.focus\(\)\);/);
  assert.match(app, /if \(prevFocus instanceof HTMLElement && prevFocus\.isConnected\) prevFocus\.focus\(\);/);
  assert.match(app, /if \(e\.key === 'Escape' && modalStack\.length\) \{\s*\n\s*e\.preventDefault\(\);\s*\n\s*modalStack\[modalStack\.length - 1\]\.close\(\);/);
  assert.match(app, /document\.querySelector\('\[aria-controls="proc-picker"\]'\)\?\.setAttribute\('aria-expanded', 'false'\);/);
  // Logs container is keyboard-scrollable but not a live region.
  assert.match(app, /const box = el\('div', \{\s*\n\s*class: 'logs-box',\s*\n\s*tabindex: '0',\s*\n\s*role: 'log',\s*\n\s*'aria-live': 'off',\s*\n\s*'aria-label': t\('nav\.logs'\),\s*\n\s*\}\);/);
});

test('theme colors are tokenized in CSS and native Android resources (UI-23)', () => {
  const css = source('app.css');
  // Token aliases exist in dark + both light blocks.
  assert.equal((css.match(/--ok-border: color-mix\(in srgb, var\(--ok\) 36%, transparent\);/g) || []).length, 3);
  assert.equal((css.match(/--warn-border: color-mix\(in srgb, var\(--warn\) 38%, transparent\);/g) || []).length, 3);
  assert.equal((css.match(/--danger-border: color-mix\(in srgb, var\(--danger\) 42%, transparent\);/g) || []).length, 3);
  assert.equal((css.match(/--scrollbar-thumb: rgba\(255, 255, 255, \.18\);/g) || []).length, 1);
  assert.equal((css.match(/--scrollbar-thumb: rgba\(15, 23, 42, \.20\);/g) || []).length, 2);
  assert.equal((css.match(/--shadow-sm: 0 1px 2px rgba\(0, 0, 0, \.18\);/g) || []).length, 1);
  assert.equal((css.match(/--shadow-sm: 0 1px 2px rgba\(15, 23, 42, \.10\);/g) || []).length, 2);
  assert.match(css, /scrollbar-color: var\(--scrollbar-thumb\) transparent;/);
  assert.match(css, /::-webkit-scrollbar-thumb \{ background: var\(--scrollbar-thumb\); border-radius: var\(--r-xs\); \}/);
  // No theme-dependent color literals remain outside the :root token section.
  const marker = '*, *::before, *::after { box-sizing: border-box; }';
  const afterTokens = css.slice(css.indexOf(marker) + marker.length);
  assert.doesNotMatch(afterTokens, /#[0-9a-fA-F]{3,8}\b|rgba?\(|hsla?\(/);
  assert.match(css, /\.status-card\[data-tone="ok"\] \{ border-color: var\(--ok-border\); \}/);
  assert.match(css, /\.status-card\[data-tone="busy"\] \{ border-color: var\(--warn-border\); \}/);
  assert.match(css, /\.status-card\[data-tone="error"\] \{ border-color: var\(--danger-border\); \}/);
  assert.match(css, /\.exit-pill\.is-error \{ border-color: var\(--warn-border\);/);
  assert.match(css, /\.notice\.is-warn \{ border-color: var\(--warn-border\);/);
  assert.match(css, /\.notice\.is-error \{ border-color: var\(--danger-border\);/);
  assert.match(css, /\.btn\.is-danger \{ border-color: var\(--danger-border\);/);
  assert.match(css, /\.win-btn\.is-close:hover \{ background: var\(--danger\); color: var\(--on-accent\); \}/);
  assert.match(css, /\.switch\[aria-checked="true"\]::after \{\s*\n\s*transform: translateX\(16px\);\s*\n\s*background: var\(--on-accent\);/);
  assert.match(css, /\.seg button\[aria-pressed="true"\] \{\s*\n\s*background: var\(--surface\);\s*\n\s*color: var\(--text\);\s*\n\s*box-shadow: var\(--shadow-sm\);/);
  assert.match(css, /\.captcha-img \{[^}]*background: var\(--on-accent\);/);
  assert.match(css, /\.toast\.is-ok \{ border-color: var\(--ok-border\); \}/);
  assert.match(css, /\.toast\.is-error \{ border-color: var\(--danger-border\); color: var\(--danger\); \}/);
  // Native parity: one colors.xml, referenced by drawables/styles/Java.
  const resRoot = resolve(uiRoot, '../apps/android/res');
  const colors = readFileSync(resolve(resRoot, 'values/colors.xml'), 'utf8');
  for (const [name, value] of Object.entries({
    todnet_bg_light: '#f6f6f8', todnet_bg_dark: '#0e0e11', todnet_surface_dark: '#15161b',
    todnet_text_light: '#111827', todnet_text_dark: '#f3f4f6', todnet_accent: '#b83c0c',
    todnet_accent_dark: '#c2410c', todnet_on_accent: '#ffffff',
  })) {
    assert.match(colors, new RegExp(`<color name="${name}">${value}</color>`));
  }
  const xmlFiles = [
    'drawable/splash_background.xml', 'drawable/splash_background_night.xml',
    'drawable/ic_launcher_background.xml', 'drawable/ic_vpn_notification.xml',
    'drawable/ic_launcher_monochrome.xml', 'values/styles.xml', 'values-night/styles.xml',
  ];
  for (const rel of xmlFiles) {
    const xml = readFileSync(resolve(resRoot, rel), 'utf8');
    assert.doesNotMatch(xml, /#[0-9a-fA-F]{3,8}\b/, `${rel} must use @color tokens, not hex`);
  }
  assert.match(readFileSync(resolve(resRoot, 'drawable/splash_background.xml'), 'utf8'), /@color\/todnet_bg_light/);
  assert.match(readFileSync(resolve(resRoot, 'drawable/splash_background_night.xml'), 'utf8'), /@color\/todnet_bg_dark/);
  assert.match(readFileSync(resolve(resRoot, 'drawable/ic_launcher_background.xml'), 'utf8'), /@color\/todnet_surface_dark/);
  assert.match(readFileSync(resolve(resRoot, 'drawable/ic_vpn_notification.xml'), 'utf8'), /@color\/todnet_on_accent/);
  assert.match(readFileSync(resolve(resRoot, 'drawable/ic_launcher_monochrome.xml'), 'utf8'), /@color\/todnet_on_accent/);
  for (const rel of ['values/styles.xml', 'values-night/styles.xml']) {
    const xml = readFileSync(resolve(resRoot, rel), 'utf8');
    assert.match(xml, /@color\/todnet_/);
    assert.match(xml, /android:colorAccent">@color\/todnet_accent/);
  }
  assert.match(readFileSync(resolve(resRoot, 'values/styles.xml'), 'utf8'), /android:statusBarColor">@color\/todnet_bg_light/);
  assert.match(readFileSync(resolve(resRoot, 'values/styles.xml'), 'utf8'), /android:windowLightStatusBar">true/);
  assert.match(readFileSync(resolve(resRoot, 'values-night/styles.xml'), 'utf8'), /android:statusBarColor">@color\/todnet_bg_dark/);
  // Native shell reads tokens and respects the boot theme for bars + error pages.
  const java = readFileSync(resolve(uiRoot, '../apps/android/java/org/todnet/rust/MainActivity.java'), 'utf8');
  assert.doesNotMatch(java, /#[0-9a-fA-F]{3,8}\b/);
  assert.doesNotMatch(java, /0xFF[0-9A-Fa-f]{6}/);
  assert.doesNotMatch(java, /Color\.parseColor/);
  assert.match(java, /webView\.setBackgroundColor\(getColor\(night \? R\.color\.todnet_bg_dark : R\.color\.todnet_bg_light\)\);/);
  assert.match(java, /applySystemBarAppearance\(!night\);/);
  assert.doesNotMatch(java, /applySystemBarAppearance\(false\);/);
  assert.match(java, /int bg = getColor\(light \? R\.color\.todnet_bg_light : R\.color\.todnet_bg_dark\);/);
  assert.equal((java.match(/themeHtmlDocument\(/g) || []).length, 3); // 2 pages + definition
  assert.match(java, /R\.color\.todnet_text_light : R\.color\.todnet_text_dark/);
});

test('Android touch sizing is unified and all hover/active states are gated (UI-24)', () => {
  const css = source('app.css');
  assert.match(css, /--h-touch: 48px;/); // UI-25 raised the Android Material target to 48dp

  // Every :hover rule must be inside a fine-pointer media query (no sticky hover on touch).
  let outsideHoverGate = '';
  let i = 0;
  const gate = '@media (hover: hover) and (pointer: fine) {';
  while (i < css.length) {
    const start = css.indexOf(gate, i);
    if (start === -1) { outsideHoverGate += css.slice(i); break; }
    outsideHoverGate += css.slice(i, start);
    let j = start + gate.length;
    let depth = 1;
    while (j < css.length && depth > 0) {
      if (css[j] === '{') depth++;
      else if (css[j] === '}') depth--;
      j++;
    }
    i = j;
  }
  assert.doesNotMatch(outsideHoverGate, /:hover\b/, 'every hover rule must be pointer-fine gated');
  assert.ok((css.match(/@media \(hover: hover\) and \(pointer: fine\)/g) || []).length >= 15);
  assert.match(css, /\.cmd-row\.is-active \{ background: var\(--surface-2\); \}/);
  assert.match(css, /\.details-box\[open\] summary \{ color: var\(--text\); \}/);

  // Consistent press feedback for controls that previously had none.
  assert.match(css, /\.brand:active, \.exit-pill:active, \.star-btn:active, \.chip button:active, \.pw-toggle:active, \.link-btn:active \{\s*\n\s*transform: scale\(\.96\);\s*\n\s*opacity: \.82;/);
  assert.match(css, /\.row-btn:active, \.details-box summary:active \{ background: var\(--surface-hover\); \}/);
  assert.match(css, /\.loc-item:active \{ border-color: var\(--glass-border-hover\); background: var\(--glass-tint-hover\); \}/);
  assert.match(css, /\.seg button:active:not\(:disabled\) \{ transform: scale\(\.96\); \}/);
  assert.match(css, /\.switch:active:not\(:disabled\)::after \{ transform: scale\(\.92\); \}/);
  assert.match(css, /\.switch\[aria-checked="true"\]:active:not\(:disabled\)::after \{ transform: translateX\(16px\) scale\(\.92\); \}/);
  assert.match(css, /\[dir="rtl"\] \.switch\[aria-checked="true"\]:active:not\(:disabled\)::after \{ transform: translateX\(-16px\) scale\(\.92\); \}/);

  // Phone portrait owns only phone layout; conflicting target sizes were removed.
  const phoneBlock = css.slice(css.indexOf('@media (max-width: 600px) {'), css.indexOf('/* LP-W-04: WebView2 zoom'));
  assert.ok(phoneBlock.length > 1000);
  assert.doesNotMatch(phoneBlock, /\.switch\b/);
  assert.doesNotMatch(phoneBlock, /min-height: (?:36|38|40|44)px/);
  assert.doesNotMatch(phoneBlock, /height: (?:42|50)px/);
  assert.match(phoneBlock, /:where\(body\.is-android\) \.tab \{[^}]*min-height: 48px;[^}]*padding: 6px 4px;/);
  assert.match(phoneBlock, /:where\(body\.is-android\) \.toolbar-locations \.input \{[^}]*height: var\(--h-touch\);/);
  assert.match(phoneBlock, /:where\(body\.is-android\) \.toolbar-locations \.btn \{[^}]*min-height: var\(--h-touch\);/);
  assert.match(phoneBlock, /:where\(body\.is-android\) \.logs-toolbar \.seg button \{[^}]*min-height: var\(--h-touch\);/);

  // Shared Android touch sizing applies to portrait and landscape/tablet alike.
  assert.match(css, /body\.is-android \.btn \{\s*\n\s*min-height: var\(--h-touch\);\s*\n\s*min-width: var\(--h-touch\);\s*\n\}/);
  assert.match(css, /body\.is-android \.btn\.is-sm \{\s*\n\s*position: relative;\s*\n\s*height: 32px;\s*\n\s*min-height: 32px;\s*\n\s*min-width: var\(--h-touch\);\s*\n\s*padding-inline: 9px;\s*\n\}/);
  assert.match(css, /body\.is-android \.btn\.is-sm::after \{\s*\n\s*content: "";\s*\n\s*position: absolute;\s*\n\s*inset: -8px 0;\s*\n\}/);
  assert.equal((css.match(/body\.is-android \.input,/g) || []).length, 1, 'one merged Android input rule');
  assert.match(css, /body\.is-android \.input,\s*\nbody\.is-android textarea,\s*\nbody\.is-android select \{\s*\n\s*font-size: 16px;\s*\n\s*min-height: var\(--h-touch\);\s*\n\}/);
  assert.match(css, /@media \(min-width: 601px\) \{\s*\n\s*body\.is-android \.tab \{ min-height: var\(--h-touch\); padding-inline: 12px; \}\s*\n\}/);
  assert.match(css, /body\.is-android \.tab \{ min-width: var\(--h-touch\); \}/);
  assert.match(css, /body\.is-android \.acct-pill \{\s*\n\s*position: relative;\s*\n\s*height: 34px;\s*\n\s*min-height: 34px;\s*\n\}/);
  assert.match(css, /body\.is-android \.acct-pill::after \{\s*\n\s*content: "";\s*\n\s*position: absolute;\s*\n\s*inset: -7px -6px;\s*\n\}/);
  assert.match(css, /body\.is-android \.brand \{ min-height: var\(--h-touch\); \}/);
  assert.match(css, /body\.is-android \.exit-pill \{ min-height: var\(--h-touch\); padding: 8px 12px; \}/);
  assert.match(css, /body\.is-android \.cta \{ min-height: var\(--h-touch\); \}/);
  assert.match(css, /body\.is-android \.switch \{ width: 48px; height: 28px; \}/);
  assert.match(css, /body\.is-android \.switch::before \{\s*\n\s*content: "";\s*\n\s*position: absolute;\s*\n\s*inset: -10px -6px;\s*\n\}/);
  assert.match(css, /body\.is-android \.switch::after \{ width: 22px; height: 22px; \}/);
  assert.match(css, /body\.is-android \.switch\[aria-checked="true"\]::after \{ transform: translateX\(20px\); \}/);
  assert.match(css, /\[dir="rtl"\] body\.is-android \.switch\[aria-checked="true"\]::after \{ transform: translateX\(-20px\); \}/);
  assert.match(css, /body\.is-android \.switch\[aria-checked="true"\]:active:not\(:disabled\)::after \{ transform: translateX\(20px\) scale\(\.92\); \}/);
  assert.match(css, /\[dir="rtl"\] body\.is-android \.switch\[aria-checked="true"\]:active:not\(:disabled\)::after \{ transform: translateX\(-20px\) scale\(\.92\); \}/);
  assert.match(css, /body\.is-android \.seg button \{ min-height: var\(--h-touch\); min-width: var\(--h-touch\); \}/);
  assert.match(css, /body\.is-android \.star-btn \{[^}]*min-width: var\(--h-touch\);[^}]*min-height: var\(--h-touch\);[^}]*display: inline-grid;[^}]*place-items: center;/);
  assert.match(css, /body\.is-android \.chip button \{[^}]*min-width: var\(--h-touch\);[^}]*min-height: var\(--h-touch\);[^}]*display: inline-grid;[^}]*place-items: center;/);
  assert.match(css, /body\.is-android \.pw-toggle \{ min-width: var\(--h-touch\); min-height: var\(--h-touch\); \}/);
  assert.match(css, /body\.is-android \.link-btn \{ min-width: var\(--h-touch\); min-height: var\(--h-touch\); display: inline-flex; align-items: center; justify-content: center; \}/);
});

test('48dp Android targets, compact hit-area expansion and Settings Account card (UI-25)', () => {
  const css = source('app.css');
  const html = source('index.html');
  const app = source('js/app.js');
  const i18n = source('js/i18n.js');

  // Actual layout targets reach 48dp on Android across widths.
  assert.match(css, /--h-touch: 48px;/);
  assert.match(css, /body\.is-android \.topbar \{\s*\n\s*height: var\(--h-touch\);\s*\n\s*min-height: var\(--h-touch\);\s*\n\s*flex-basis: var\(--h-touch\);/);
  assert.match(css, /body\.is-android \.row-btn \{ min-height: var\(--h-touch\); \}/);
  assert.match(css, /body\.is-android \.details-box summary \{\s*\n\s*min-height: var\(--h-touch\);\s*\n\s*display: flex;\s*\n\s*align-items: center;\s*\n\}/);
  assert.match(css, /body\.is-android \.loc-main \{ min-height: var\(--h-touch\); \}/);
  assert.match(css, /body\.is-android \.seg button \{ min-height: var\(--h-touch\); min-width: var\(--h-touch\); \}/);
  assert.match(css, /body\.is-android \.tab \{ min-width: var\(--h-touch\); \}/);
  assert.match(css, /body\.is-android \.input,\s*\nbody\.is-android textarea,\s*\nbody\.is-android select \{\s*\n\s*font-size: 16px;\s*\n\s*min-height: var\(--h-touch\);\s*\n\}/);
  assert.match(css, /body\.is-android \.logs-toolbar \{ row-gap: 12px; \}/);

  // Compact visual heights (34px pill, 32px small button, 28px switch track)
  // get invisible >= 48dp hit-area expansion.
  assert.match(css, /body\.is-android \.btn\.is-sm::after \{[^}]*inset: -8px 0;/);
  assert.match(css, /body\.is-android \.acct-pill::after \{[^}]*inset: -7px -6px;/);
  assert.match(css, /body\.is-android \.switch::before \{[^}]*inset: -10px -6px;/);
  assert.match(css, /\.acct-pill-label \{\s*\n\s*display: block;\s*\n\s*min-width: 0;\s*\n\s*overflow: hidden;\s*\n\s*text-overflow: ellipsis;\s*\n\s*white-space: nowrap;\s*\n\}/);
  assert.match(html, /<button class="acct-pill" id="acctBtn" type="button"><span class="acct-pill-label"><\/span><\/button>/);
  assert.match(app, /setText\(acct\.querySelector\('\.acct-pill-label'\) \|\| acct, acctLabel\);/);
  assert.match(css, /\.account-actions \{ flex-wrap: wrap; row-gap: 8px; \}/);

  // Settings Account card gives one-handed access to active email, allowance,
  // Switch account / Sign out and Sign in without the topbar pill.
  assert.match(app, /function accountQuotaDetail\(acc\) \{\s*\n\s*if \(!acc\) return null;\s*\n\s*if \(acc\.quotaUnlimited\) return el\('span', \{ text: t\('quota\.unlimited'\) \}\);\s*\n\s*if \(acc\.exhausted\) return el\('span', \{ text: t\('acct\.exhausted'\) \}\);\s*\n\s*if \(acc\.quotaMax\) return el\('bdi', \{ dir: 'ltr', text: `\$\{formatBytes\(acc\.quotaLeft \|\| 0\)\} \/ \$\{formatBytes\(acc\.quotaMax\)\}` \}\);\s*\n\s*if \(acc\.subscribed\) return el\('span', \{ text: t\('acct\.subscribed'\) \}\);\s*\n\s*return null;\s*\n\}/);
  assert.match(app, /el\('h2', \{ class: 'section-label', text: t\('set\.sec\.account'\) \}\),\s*\n\s*el\('div', \{ class: 'card' \}, \[\s*\n\s*el\('div', \{ class: 'setting-row' \}, \[\s*\n\s*el\('div', \{ class: 'row-main' \}, \[acctEmailEl, acctSubEl\]\),\s*\n\s*acctActions,/);
  assert.match(app, /const acctManageBtn = btn\(t\('acct\.title'\), \{ onClick: \(\) => openAccountModal\(\) \}\);/);
  assert.match(app, /const acctSignoutBtn = btn\(t\('acct\.signout'\), \{ variant: 'danger', onClick: \(\) => confirmSignOut\(\) \}\);/);
  assert.match(app, /const acctSigninBtn = btn\(t\('cta\.signin'\), \{ variant: 'primary', onClick: \(\) => openLoginModal\(\) \}\);/);
  assert.match(app, /function confirmSignOut\(\) \{\s*\n\s*openConfirmModal\(\{\s*\n\s*title: t\('acct\.signoutConfirm'\),/);
  assert.match(app, /acctManageBtn\.hidden = !signedIn;\s*\n\s*acctSignoutBtn\.hidden = !signedIn;\s*\n\s*acctSigninBtn\.hidden = signedIn;/);
  assert.match(app, /setText\(acctEmailEl, signedIn \? acctEmail : t\('set\.accountSignedOut'\)\);/);
  assert.match(app, /accountQuotaDetail\(activeAcc\)/);
  assert.match(app, /signedIn, acctEmail, activeAcc\.exhausted, activeAcc\.quotaLeft, activeAcc\.quotaMax, activeAcc\.subscribed/);
  for (const key of ['set.sec.account', 'set.accountSignedOut']) {
    assert.equal(i18n.split(`'${key}'`).length - 1, 2, `${key} in both locales`);
  }
});

test('Android safe areas use decor padding only and IME hides tabs smoothly (UI-26)', () => {
  const css = source('app.css');
  const app = source('js/app.js');
  const java = readFileSync(resolve(uiRoot, '../apps/android/java/org/todnet/rust/MainActivity.java'), 'utf8');

  // LP-A-02 Option A: decor padding owns system bars/cutouts; CSS has no env().
  assert.doesNotMatch(css, /env\(\s*safe-area-inset/);
  assert.match(css, /\.tabs-indicator \{\s*\n\s*display: none;[\s\S]*?bottom: 8px;/);
  assert.match(css, /:where\(body\.is-android\) \.tabs \{[^}]*padding: 8px 10px;/);
  assert.match(css, /:where\(body\.is-android\) \.toasts \{\s*\n\s*bottom: 74px;/);
  assert.match(css, /:where\(body\.is-android\) \.viewport \{ padding: 14px 14px calc\(84px \+ 0\.75em\); \}/);
  assert.match(java, /LP-A-02 Option A/);
  assert.match(java, /v\.setPadding\(bars\.left, bars\.top, bars\.right, bars\.bottom\);/);
  assert.match(java, /v\.setPadding\(left, top, right, bottom\);/);

  // MO-A-02: slide the tabs away while the IME is open; no display snap.
  assert.doesNotMatch(css, /body\.is-android\.input-focused \.tabs/);
  assert.doesNotMatch(css, /body\.is-android(?:\.input-focused)? \.tabs \{[^}]*display: none;/);
  assert.match(css, /body\.is-android \.tabs \{\s*\n\s*transition: transform var\(--dur-base\) var\(--ease-out\), opacity var\(--dur-fast\) var\(--ease-out\);\s*\n\s*will-change: auto;\s*\n\}/);
  assert.match(css, /@media \(max-width: 600px\) \{\s*\n\s*body\.is-android\.ime-open \.tabs \{\s*\n\s*transform: translate3d\(0, 100%, 0\);\s*\n\s*opacity: 0;\s*\n\s*pointer-events: none;\s*\n\s*\}\s*\n\s*body\.is-android\.ime-open \.viewport \{ padding-bottom: 14px; \}\s*\n\}/);
  // LP-A-05: reclaim the 84px tab-bar padding while the IME is open.
  assert.match(css, /body\.is-android\.ime-open \.viewport \{ padding-bottom: 14px; \}/);

  // IME state is driven by visualViewport + a grace timer, not by focus alone.
  assert.match(app, /const IME_THRESHOLD = 120;/);
  assert.match(app, /const IME_GRACE_MS = 60;/);
  assert.match(app, /window\.visualViewport\.addEventListener\('resize', syncImeOpen\);/);
  assert.match(app, /window\.addEventListener\('resize', syncImeOpen\);/);
  assert.match(app, /const open = gap > IME_THRESHOLD \|\| \(editableFocused && shrunk\);/);
  assert.match(app, /document\.body\.classList\.toggle\('ime-open', open\);/);
  assert.match(app, /const zoomed = !!\(vv && vv\.scale > 1\.01\);/);
  assert.match(app, /imeGraceTimer = setTimeout\(\(\) => \{[\s\S]*?editableFocused = false;[\s\S]*?\}, IME_GRACE_MS\);/);
  // Focus reveals fields inside modals/viewport gently, respecting reduced motion.
  assert.match(app, /function revealFocusedField\(target, delay = 250\) \{[\s\S]*?target\.closest\('\.modal, #viewport'\)/);
  assert.match(app, /if \(!document\.body\.classList\.contains\('ime-open'\)\) return;/);
  assert.match(app, /if \(open && !wasOpen && isEditableNode\(document\.activeElement\)\) \{\s*\n\s*revealFocusedField\(document\.activeElement, 120\);/);
  assert.match(app, /if \(!open\) imeBaseHeight = window\.innerHeight \|\| visible;/);
  assert.match(app, /target\.scrollIntoView\(\{ block: 'center', behavior: reduced \? 'auto' : 'smooth' \}\);/);
  assert.match(app, /prefers-reduced-motion: reduce/);
  assert.match(app, /revealFocusedField\(target\);/);
});

test('Android mode dialog does not offer Restart as Admin', () => {
  const app = source('js/app.js');
  assert.match(app, /function openTunDialog\(\)[\s\S]*state\.platform === 'android'/);
  assert.match(app, /window\.__todnetHandleBack/);
  assert.match(app, /document\.hidden\)\s*return;/);
});

test('Android portrait modals are bottom sheets with transitionend close (UI-27)', () => {
  const css = source('app.css');
  const app = source('js/app.js');
  assert.match(css, /--ease-drawer: cubic-bezier\(\.32, \.72, 0, 1\);/);
  assert.match(css, /@keyframes sheet-in \{\s*\n\s*from \{ transform: translate3d\(0, 100%, 0\); \}\s*\n\s*to \{ transform: translate3d\(0, 0, 0\); \}/);
  // Android portrait bottom sheet; command palette keeps its desktop presentation.
  assert.match(css, /@media \(max-width: 600px\) \{\s*\n\s*body\.is-android \.backdrop:not\(\.is-command\) \{\s*\n\s*align-items: end;\s*\n\s*justify-items: stretch;\s*\n\s*padding: 0;\s*\n\s*\}/);
  assert.match(css, /body\.is-android \.backdrop:not\(\.is-command\) \.modal \{\s*\n\s*max-width: 100%;\s*\n\s*max-height: 90vh;\s*\n\s*max-height: 90dvh;\s*\n\s*border-radius: var\(--r-lg\) var\(--r-lg\) 0 0;\s*\n\s*border-bottom: 0;\s*\n\s*padding-bottom: 18px;\s*\n\s*animation: sheet-in var\(--dur-slow\) var\(--ease-drawer\);\s*\n\s*transition: transform var\(--dur-base\) var\(--ease-out\);\s*\n\s*\}/);
  assert.match(css, /body\.is-android \.backdrop\.is-closing:not\(\.is-command\) \.modal \{\s*\n\s*opacity: 1;\s*\n\s*transform: translate3d\(0, 100%, 0\);\s*\n\s*\}/);
  assert.match(css, /body\.is-android \.backdrop:not\(\.is-command\) \.modal::before \{\s*\n\s*content: "";\s*\n\s*align-self: center;\s*\n\s*width: 36px;\s*\n\s*height: 4px;\s*\n\s*border-radius: var\(--r-full\);\s*\n\s*background: var\(--border-strong\);\s*\n\s*margin-bottom: -4px;\s*\n\s*\}/);
  // Width-only: IME adjustResize must not flip the sheet back to centered mid-typing.
  assert.doesNotMatch(css, /@media \(max-width: 600px\) and \(min-height: 500px\)/);
  // Never leak the phone sheet onto narrow Windows WebView2 windows.
  assert.doesNotMatch(css, /@media \(max-width: 600px\) \{\s*\n\s*\.backdrop \{/);
  // Safe areas stay with Android decor padding (UI-26).
  assert.doesNotMatch(css, /padding-bottom: calc\(18px \+ env/);
  // Exit waits for the modal transition (transform/opacity) with a 220ms safety timer.
  assert.match(app, /let finished = false;[\s\S]*?const onEnd = \(e\) => \{\s*\n\s*if \(e\.target !== box\) return;\s*\n\s*if \(e\.propertyName !== 'transform' && e\.propertyName !== 'opacity'\) return;\s*\n\s*finish\(\);\s*\n\s*\};/);
  assert.match(app, /backdrop\.classList\.add\('is-closing'\);[\s\S]*?const safetyTimer = setTimeout\(finish, 220\);[\s\S]*?backdrop\.addEventListener\('transitionend', onEnd\);/);
  assert.match(app, /if \(instant\) \{\s*\n\s*backdrop\.remove\(\);\s*\n\s*return;\s*\n\s*\}/);
});

test('Connect surfaces enter gently, view animations cancel, reduced motion preserves fades (UI-28)', () => {
  const css = source('app.css');
  const app = source('js/app.js');
  const flagbg = source('js/flagbg.js');

  // MO-W-02: state-dependent Home surfaces cascade in instead of snapping.
  assert.match(css, /@keyframes surface-in \{\s*\n\s*from \{ opacity: 0; transform: translate3d\(0, 6px, 0\); \}\s*\n\s*to \{ opacity: 1; transform: translate3d\(0, 0, 0\); \}\s*\n\}/);
  assert.match(css, /@keyframes banner-in \{\s*\n\s*from \{ opacity: 0; transform: translate3d\(0, -100%, 0\); \}\s*\n\s*to \{ opacity: 1; transform: translate3d\(0, 0, 0\); \}\s*\n\}/);
  assert.match(css, /^\.exit-pill:not\(\[hidden\]\) \{ animation: surface-in var\(--dur-base\) var\(--ease-out\) both; \}$/m);
  assert.match(css, /^\.metrics-grid:not\(\[hidden\]\) \{ animation: surface-in var\(--dur-slow\) var\(--ease-out\) 45ms both; \}$/m);
  assert.match(css, /^\.details-box:not\(\[hidden\]\) \{ animation: surface-in var\(--dur-slow\) var\(--ease-out\) 90ms both; \}$/m);
  assert.match(css, /^\.notice:not\(\[hidden\]\) \{ animation: surface-in var\(--dur-base\) var\(--ease-out\) both; \}$/m);
  assert.match(css, /^\.banner:not\(\[hidden\]\) \{ animation: banner-in var\(--dur-base\) var\(--ease-out\) both; \}$/m);

  // MO-W-03: cancel the previous WAAPI view animation and soften the new one.
  assert.match(app, /let activeViewAnim = null;/);
  assert.match(app, /if \(activeViewAnim\) \{\s*\n\s*activeViewAnim\.cancel\(\);\s*\n\s*activeViewAnim = null;\s*\n\s*\}/);
  assert.match(app, /pauseFlagTemporarily\(isAndroid \? 140 : 180\);/);
  assert.match(app, /\? \[\{ opacity: 0\.68 \}, \{ opacity: 1 \}\]/);
  assert.match(app, /\{ opacity: 0\.72, transform: `translate3d\(\$\{dir \* rtl \* 8\}px, 0, 0\)` \}/);
  assert.match(app, /duration: isAndroid \? 130 : 160,/);
  assert.match(app, /activeViewAnim = nextRoot\.animate\(frames, \{/);

  // MO-W-04: remove movement/pulses, not every transition.
  assert.doesNotMatch(css, /\*, \*::before, \*::after \{ animation: none !important; transition: none !important; \}/);
  assert.match(css, /\/\* MO-W-04 \/ UI-28:[\s\S]*?@media \(prefers-reduced-motion: reduce\) \{\s*\n\s*\.brand-dot,\s*\n\s*\.state-dot \{ animation: none !important; \}/);
  assert.match(css, /\.backdrop \{\s*\n\s*animation: fade-in var\(--dur-fast\) ease-out !important;\s*\n\s*transition: opacity var\(--dur-fast\) ease-out !important;\s*\n\s*\}/);
  assert.match(css, /body\.is-android \.backdrop\.is-closing:not\(\.is-command\) \.modal \{\s*\n\s*opacity: 0 !important;\s*\n\s*transform: none !important;\s*\n\s*\}/);
  assert.match(css, /\.toast \{\s*\n\s*animation: fade-in var\(--dur-fast\) ease-out !important;\s*\n\s*transition: opacity var\(--dur-fast\) ease-out !important;\s*\n\s*\}/);
  assert.match(css, /\.exit-pill:not\(\[hidden\]\),\s*\n\s*\.metrics-grid:not\(\[hidden\]\),\s*\n\s*\.details-box:not\(\[hidden\]\),\s*\n\s*\.notice:not\(\[hidden\]\),\s*\n\s*\.banner:not\(\[hidden\]\) \{ animation: fade-in var\(--dur-fast\) ease-out both !important; \}/);
  assert.match(css, /body\.is-android \.tabs \{ transition: opacity var\(--dur-fast\) ease-out !important; \}/);
  assert.match(css, /\.backdrop\.is-instant,\s*\n\s*\.backdrop\.is-instant \.modal \{ animation: none !important; transition: none !important; \}/);
  // Reduced motion closes modals via the 120ms CSS fade, not synchronously.
  assert.match(app, /if \(instant\) \{\s*\n\s*backdrop\.remove\(\);\s*\n\s*return;\s*\n\s*\}/);

  // Flag canvas keeps a static frame during the 150ms reduced-motion fade.
  assert.match(css, /\.flagbg-canvas \{ transition: opacity var\(--dur-fast\) var\(--ease-out\) !important; \}/);
  assert.match(css, /body:not\(\.flag-active\) \.flagbg-canvas \{ opacity: 0; \}/);
  assert.match(flagbg, /const REDUCED_FADE_MS = 150;/);
  assert.match(flagbg, /if \(!code && layers\.length\) \{[\s\S]*?reducedClearTimer = setTimeout\(\(\) => \{[\s\S]*?drawFrame\(0\);[\s\S]*?\}, REDUCED_FADE_MS\);\s*\n\s*return;\s*\n\s*\}/);
});

test('flag fit is symmetric with ambient bleed, 2x sampling and portrait showcase (UI-29)', () => {
  const css = source('app.css');
  const flagbg = source('js/flagbg.js');

  // FG-W-03 / VD-W-04: no +5% horizontal offset; symmetric edges at every size.
  const std = fitTransform(1000, 680);
  assert.ok(Math.abs(std.ox) < 1e-9, `1000x680 ox=${std.ox}`);
  assert.ok(Math.abs(std.fw * std.scale - 1000) < 1e-9);
  const min = fitTransform(760, 560);
  assert.ok(Math.abs(min.ox) < 1e-9, `760x560 ox=${min.ox}`);
  assert.ok(Math.abs(min.fw * min.scale - 760) < 1e-9);
  const hd = fitTransform(1920, 1080);
  assert.ok(Math.abs(hd.ox) < 1e-9, `1920x1080 ox=${hd.ox}`);
  assert.ok(Math.abs(hd.fw * hd.scale - 1920) < 1e-9);
  // Very wide aspect ratios stay symmetric and leave equal ambient margins.
  for (const [w, h] of [[844, 390], [2560, 1080]]) {
    const t = fitTransform(w, h);
    const contain = Math.min(w / 256, h / 192);
    const cover = Math.max(w / 256, h / 192);
    assert.ok(Math.abs(t.scale - Math.min(cover, contain * 1.35)) < 1e-9);
    assert.ok(t.ox > 0, `${w}x${h} expected ambient margin`);
    assert.ok(Math.abs(t.ox - (w - 256 * t.scale) / 2) < 1e-9);
    assert.ok(t.fw * t.scale + 2 * t.ox > w - 1e-9);
  }
  assert.doesNotMatch(flagbg, /winW \* 0\.05/);

  // FG-A-05: landscape margins get ambient bleed instead of a hard cutoff.
  assert.doesNotMatch(flagbg, /if \(!portrait && \(x < ox \| x > right\)\) continue;/);
  assert.match(flagbg, /const ambient = portrait \? outsideTop \|\| outsideBottom : outsideLeft \|\| outsideRight;/);
  assert.match(flagbg, /maxDist = outsideLeft \? Math\.max\(1, ox\) : Math\.max\(1, w - right\);/);

  // FG-W-04: 2x raster sample buffer and a slightly finer 9-10px grid.
  assert.match(flagbg, /const SAMPLE_SCALE = 2;/);
  assert.match(flagbg, /const SAMPLE_W = FLAG_W \* SAMPLE_SCALE;/);
  assert.match(flagbg, /const SAMPLE_H = FLAG_H \* SAMPLE_SCALE;/);
  assert.match(flagbg, /off\.width = SAMPLE_W;/);
  assert.match(flagbg, /off\.height = SAMPLE_H;/);
  assert.match(flagbg, /octx\.drawImage\(img, 0, 0, SAMPLE_W, SAMPLE_H\);/);
  assert.match(flagbg, /return octx\.getImageData\(0, 0, SAMPLE_W, SAMPLE_H\)\.data;/);
  assert.match(flagbg, /const idx = \(fy \* SAMPLE_W \+ fx\) \* 4;/);
  assert.match(flagbg, /return Math\.max\(9, Math\.min\(10, s \|\| 9\)\);/);

  // FG-A-03: portrait flag centers its middle band in the showcase gap just
  // below the 48px topbar; Android phone Home reserves an 88px gap above the
  // cards while the flag is active (deviation from the report's oy=48 anchor:
  // oy=48 leaves the AR sun / GB cross / DE middle stripe behind the card).
  const portrait = fitTransform(390, 844);
  assert.equal(portrait.oy, -52);
  const flagCenter = portrait.oy + (192 * portrait.scale) / 2;
  assert.ok(flagCenter > 48 && flagCenter < 140, `flag center ${flagCenter} outside showcase gap`);
  assert.match(flagbg, /const PORTRAIT_CENTER_Y = 94;/);
  assert.match(flagbg, /oy: Math\.round\(PORTRAIT_CENTER_Y - \(flagH \* scale\) \/ 2\)/);
  assert.match(css, /body\.is-android\.flag-active \.viewport \{ padding-top: 88px; \}/);
  // The leading rule inside the phone media block still scopes to Android.
  const m = css.match(/@media \(max-width: 600px\) \{([\s\S]*?)\n\}/);
  assert.ok(m && m[1].includes('body.is-android.flag-active .viewport'));
});

test('Android glass blur is flag-scoped, tabs solid off-flag and WebView pauses (UI-30)', () => {
  const css = source('app.css');

  // FG-A-02: one Android blur token, applied only while the flag canvas is
  // actually drawn behind the panels.
  assert.match(css, /--blur-android: blur\(8px\) saturate\(125%\);/);
  const panelBlur = css.match(/body\.is-android\.flag-active \.card,[\s\S]*?\{[^}]*\}/);
  assert.ok(panelBlur, 'scoped Android panel blur block');
  for (const sel of ['.status-card', '.metrics-grid', '.view-head', '.container > .toolbar', '.loc-list', '.topbar::before']) {
    assert.ok(panelBlur[0].includes(`body.is-android.flag-active ${sel}`), `${sel} must be flag-scoped`);
  }
  assert.match(panelBlur[0], /-webkit-backdrop-filter: var\(--blur-android\);/);
  assert.match(panelBlur[0], /backdrop-filter: var\(--blur-android\);/);
  // No unscoped Android panel blur remains.
  assert.doesNotMatch(css, /body\.is-android \.(?:card|status-card|metrics-grid|view-head|loc-list)\b/);
  assert.doesNotMatch(css, /body\.is-android \.container > \.toolbar\b/);

  // FG-A-06: tab bar is solid without a flag and shares the token with the
  // panels when flag-active; the old blur(12px) recipe is gone.
  const tabsPhone = css.match(/:where\(body\.is-android\) \.tabs \{[^}]*\}/)?.[0] || '';
  assert.match(tabsPhone, /background: var\(--surface\);/);
  assert.doesNotMatch(tabsPhone, /backdrop-filter:/);
  assert.doesNotMatch(css, /backdrop-filter:\s*blur\(12px\)/);
  assert.match(
    css,
    /body\.is-android\.flag-active \.tabs \{\s*\n\s*background: color-mix\(in srgb, var\(--surface\) 92%, transparent\);\s*\n\s*-webkit-backdrop-filter: var\(--blur-android\);\s*\n\s*backdrop-filter: var\(--blur-android\);\s*\n\s*\}/,
  );

  // FG-A-02 lifecycle: backgrounding pauses WebView; the VPN service stays up.
  const java = readFileSync(
    resolve(uiRoot, '../apps/android/java/org/todnet/rust/MainActivity.java'),
    'utf8',
  );
  assert.match(
    java,
    /protected void onPause\(\) \{\s*\n\s*super\.onPause\(\);\s*\n\s*if \(webView != null\) \{\s*\n\s*webView\.onPause\(\);\s*\n\s*\}\s*\n\s*\}/,
  );
  assert.match(
    java,
    /protected void onResume\(\) \{\s*\n\s*super\.onResume\(\);\s*\n\s*if \(webView != null\) \{\s*\n\s*webView\.onResume\(\);\s*\n\s*\}\s*\n\s*\}/,
  );
});

test('bypass controls are a visible card with a rule-count pill (UI-31)', () => {
  const app = source('js/app.js');
  const i18n = source('js/i18n.js');
  const css = source('app.css');
  // XF-W-03: bypass domains/apps sit in their own visible card under the
  // advanced section, not buried inside the collapsed Transport details.
  assert.match(app, /const bypassCount = el\('span', \{ class: 'count-pill', hidden: true \}\);/);
  assert.match(app, /const bypassCard = el\('div', \{ class: 'card' \}, \[\s*\n\s*el\('div', \{ class: 'setting-row' \}, \[\s*\n\s*el\('div', \{ class: 'row-main' \}, \[el\('div', \{ class: 'row-title', text: t\('set\.bypassTitle'\) \}\)\]\),\s*\n\s*bypassCount,\s*\n\s*\]\),\s*\n\s*el\('div', \{ class: 'bypass-body' \}, \[\s*\n\s*bypassDomainsBlock,\s*\n\s*bypassAppsBlock,\s*\n\s*\]\),\s*\n\s*\]\);/);
  assert.match(app, /bypassCard,\s*\n\s*el\('details', \{ class: 'card details-box u-mt-12' \}, \[\s*\n\s*el\('summary', \{\}, \[document\.createTextNode\(`\$\{t\('set\.advancedDetails'\)\} `\), disclosureIcon\(13\)\]\),/);
  assert.doesNotMatch(app, /\$\{t\('set\.transport'\)\} · \$\{t\('set\.doh'\)\} ▾/);
  // Pill is hidden until rules exist and counts domains + apps together.
  assert.match(app, /const ruleCount = domains\.length \+ apps\.length;\s*\n\s*bypassCount\.hidden = ruleCount === 0;\s*\n\s*setText\(bypassCount, t\('set\.bypassRules', \{ n: ruleCount \}\)\);/);
  assert.match(css, /\.count-pill \{[\s\S]*?display: inline-flex;[\s\S]*?border-radius: var\(--r-full\);/);
  assert.match(css, /\.bypass-body \{ padding: 0 14px 14px; \}/);
  for (const key of ['set.bypassTitle', 'set.bypassRules', 'set.advancedDetails']) {
    assert.equal(i18n.split(`'${key}'`).length - 1, 2, key);
  }
});

test('location switches skip no-op reconnect, warn while connected and offer switch-back (UI-31)', () => {
  const app = source('js/app.js');
  const i18n = source('js/i18n.js');
  const css = source('app.css');
  const sel = app.slice(app.indexOf('async function selectLocation'), app.indexOf('// UI-31 (XF-W-04): one-click rollback'));
  // XF-W-04: same-location guard runs before recent/settings/disconnect work.
  const guard = sel.indexOf('if (wasConnected && cc === prevCc && city === prevCity)');
  assert.ok(guard > 0, 'same-location guard exists');
  assert.ok(guard < sel.indexOf('writeList(RECENT_KEY, recent)'), 'guard before recent write');
  assert.ok(guard < sel.indexOf('await saveSetting({ countryCode: cc, cityCode: city })'), 'guard before saveSetting');
  assert.match(sel, /if \(wasConnected && cc === prevCc && city === prevCity\) \{\s*\n\s*navigate\('vpn'\);\s*\n\s*return;\s*\n\s*\}/);
  assert.match(sel, /lastLocationSwitch = \{\s*\n\s*fromCc: prevCc,\s*\n\s*fromCity: prevCity,/);
  assert.match(app, /async function switchBackLocation\(\) \{[\s\S]*?await saveSetting\(\{ countryCode: cc, cityCode: city \}\);/);
  assert.match(app, /if \(swBack\) \{\s*\n\s*actions\.push\(btn\(t\('loc\.switchBack', \{ country: swBack\.fromLabel \}\), \{\s*\n\s*size: 'sm',\s*\n\s*onClick: switchBackLocation,/);
  assert.match(app, /noticeBox\.className = swBack \? 'notice is-error is-switch' : 'notice is-error is-actions';/);
  assert.match(css, /\.notice\.is-switch \{ flex-direction: column; align-items: stretch; gap: 8px; \}/);
  assert.match(app, /const swKey = swBack \? `\$\{swBack\.fromCc\}\/\$\{swBack\.fromCity\}` : '';/);
  assert.match(app, /connected \? el\('div', \{ class: 'picker-note', text: t\('loc\.reconnectNote'\) \}\) : null,/);
  assert.match(css, /\.picker-note \{ margin: -2px 2px 0; font-size: var\(--fs-sm\); color: var\(--text-2\); \}/);
  for (const key of ['loc.reconnectNote', 'loc.switchBack', 'loc.recent']) {
    assert.equal(i18n.split(`'${key}'`).length - 1, 2, key);
  }
});

test('Recent chips, Favorites groups and modal star parity are wired (UI-31)', () => {
  const app = source('js/app.js');
  const css = source('app.css');
  // XF-W-05: recent chips resolve codes, skip favorites and cap at four.
  assert.match(app, /function recentLocations\(countries\) \{[\s\S]*?if \(!loc \|\| favorites\.includes\(cc\)\) continue;[\s\S]*?if \(out\.length >= 4\) break;/);
  assert.match(app, /const recentRow = buildRecentRow\(recentLocations\(list\), \(loc\) => \{ close\(\); selectLocation\(loc\); \}\);/);
  assert.match(app, /const recentRow = buildRecentRow\(recentLocations\(countries\), \(loc\) => selectLocation\(loc\)\);/);
  assert.match(app, /rows\.append\(el\('div', \{ class: 'loc-group-label', text: t\('loc\.favs'\) \}\)\);/);
  assert.match(app, /listEl\.append\(el\('div', \{ class: 'loc-group-label', text: t\('loc\.favs'\) \}\)\);/);
  // Modal rows now match Locations view: wrapper with real loc-main button
  // and a sibling star button (no nested buttons).
  const modal = app.slice(app.indexOf('function openLocationModal'), app.indexOf('function openCommandModal'));
  assert.match(modal, /el\('div', \{\s*\n\s*class: `loc-item \$\{loc\.countryCode === chosenCc \? 'is-selected' : ''\}`,\s*\n\s*\}, \[\s*\n\s*el\('button', \{\s*\n\s*class: 'loc-main',/);
  assert.match(modal, /'aria-label': t\('loc\.favorite', \{ country: name \}\),/);
  assert.match(css, /\.recent-chip \{[\s\S]*?border-radius: var\(--r-full\);/);
  assert.match(css, /body\.is-android \.recent-chip \{ min-height: var\(--h-touch\); min-width: var\(--h-touch\); padding-inline: 12px; \}/);
  assert.match(css, /\.recent-chip:active \{ transform: scale\(\.97\); \}/);
  assert.match(css, /\.loc-group-label \{[\s\S]*?grid-column: 1 \/ -1;/);
  assert.equal((css.match(/\.recent-row \{/g) || []).length, 1);
});

test('Android copy/share bridge, diagnostics error handling and OTP paste normalization (UI-32)', () => {
  const app = source('js/app.js');
  const i18n = source('js/i18n.js');
  const java = readFileSync(
    resolve(uiRoot, '../apps/android/java/org/todnet/rust/MainActivity.java'),
    'utf8',
  );

  // XF-A-03: native Android clipboard fallback + ACTION_SEND share sheet.
  assert.match(java, /import android\.content\.ClipData;/);
  assert.match(java, /import android\.content\.ClipboardManager;/);
  assert.match(java, /import android\.content\.Context;/);
  assert.match(java, /@JavascriptInterface\s*\n\s*public boolean copyText\(String text\) \{[\s\S]*?clipboard\.setPrimaryClip\(ClipData\.newPlainText\("Todnet", text\)\);/);
  assert.match(java, /@JavascriptInterface\s*\n\s*public void shareText\(String title, String text\) \{[\s\S]*?new Intent\(Intent\.ACTION_SEND\)[\s\S]*?send\.setType\("text\/plain"\)[\s\S]*?send\.putExtra\(Intent\.EXTRA_TEXT, text\)[\s\S]*?Intent\.createChooser\(send,/);

  const copy = app.slice(app.indexOf('function androidBridge'), app.indexOf('function shareText'));
  assert.match(copy, /const bridge = androidBridge\(\);\s*\n\s*if \(bridge && typeof bridge\.copyText === 'function'\) ok = !!bridge\.copyText\(value\);/);
  assert.ok(copy.indexOf('bridge.copyText(value)') < copy.indexOf('navigator.clipboard.writeText(value)'));
  assert.match(copy, /toast\(t\('common\.copyFailed'\), 'error'\)/);

  const share = app.slice(app.indexOf('function shareText'), app.indexOf('async function copyDiagnostics'));
  assert.match(share, /bridge\.shareText\(String\(title \|\| ''\), text == null \? '' : String\(text\)\);/);
  assert.match(share, /toast\(t\('common\.shareFailed'\), 'error'\)/);

  // Every diagnostics() call goes through one guarded helper.
  assert.equal((app.match(/endpoints\.diagnostics\(\)/g) || []).length, 2);
  assert.doesNotMatch(app, /copyText\(await endpoints\.diagnostics\(\)/);
  assert.match(app, /async function copyDiagnostics\(\) \{\s*\n\s*try \{\s*\n\s*const diag = await endpoints\.diagnostics\(\);\s*\n\s*await copyText\(diag, t\('set\.diagCopied'\)\);\s*\n\s*\} catch \(err\) \{\s*\n\s*toast\(/);
  assert.match(app, /async function shareDiagnostics\(\) \{\s*\n\s*try \{\s*\n\s*const diag = await endpoints\.diagnostics\(\);\s*\n\s*shareText\(t\('set\.diagShareTitle'\), diag\);\s*\n\s*\} catch \(err\) \{\s*\n\s*toast\(/);
  assert.match(app, /const diagShareBtn = btn\(t\('common\.share'\), \{ onClick: shareDiagnostics \}\);\s*\n\s*diagShareBtn\.hidden = true;/);
  assert.match(app, /diagShareBtn\.hidden = !isAndroid;/);
  assert.match(app, /function summaryActions\(\) \{[\s\S]*?if \(state\.platform === 'android'\) \{\s*\n\s*actions\.push\(btn\(t\('common\.share'\), \{ size: 'sm', onClick: shareDiagnostics \}\)\);\s*\n\s*\}/);

  // XF-A-04: no maxlength truncation; spaced/hyphenated pasted codes
  // normalize to six digits on input and submit; Change email returns to
  // Sign-in with the address prefilled.
  const verify = app.slice(app.indexOf('function openVerifyModal'), app.indexOf('function openAccountModal'));
  assert.doesNotMatch(verify, /maxlength:/);
  assert.match(verify, /const normalizeCode = \(\) => codeIn\.value\.replace\(\/\\D\/g, ''\)\.slice\(0, 6\);/);
  assert.match(verify, /codeIn\.addEventListener\('input', \(\) => \{\s*\n\s*const clean = normalizeCode\(\);\s*\n\s*if \(codeIn\.value !== clean\) codeIn\.value = clean;\s*\n\s*\}\);/);
  assert.match(verify, /const code = normalizeCode\(\);\s*\n\s*if \(codeIn\.value !== code\) codeIn\.value = code;\s*\n\s*if \(!\/\^\\d\{6\}\$\/\.test\(code\)\)/);
  assert.match(verify, /btn\(t\('acct\.verifyChangeEmail'\), \{\s*\n\s*variant: 'ghost',\s*\n\s*onClick: \(\) => \{ close\(\); openLoginModal\(\{ prefillEmail: email \}\); \},\s*\n\s*\}\)/);
  assert.match(app, /function openLoginModal\(\{ add = false, prefillEmail = '' \} = \{\}\) \{[\s\S]*?if \(prefillEmail\) emailIn\.value = prefillEmail;/);
  for (const key of ['common.copyFailed', 'common.share', 'common.shareFailed', 'set.diagShareTitle', 'acct.verifyChangeEmail']) {
    assert.equal(i18n.split(`'${key}'`).length - 1, 2, key);
  }
});

test('QUIC guidance is truthful and FA terminology/error parity is unified (UI-33)', () => {
  const i18n = source('js/i18n.js');

  // CT-W-01: no stale HTTP/3 guidance; transport toggle is HTTP/2-only.
  assert.doesNotMatch(i18n, /HTTP\/3/);
  assert.doesNotMatch(i18n, /try Transport: Auto/);
  assert.doesNotMatch(i18n, /switching Transport to Auto/);
  assert.match(i18n, /'logs\.quicIssue': 'UDP\/QUIC traffic failed\. This build uses HTTP\/2 — try another location or check your firewall\.',/);
  assert.match(i18n, /'err\.quic': 'Your network blocked this connection \(QUIC\/UDP\)\. Try another location or check your firewall\.',/);
  assert.match(i18n, /'logs\.quicIssue': 'اتصال UDP\/QUIC ناموفق بود\. این نسخه از HTTP\/2 استفاده می‌کند — موقعیت دیگری را امتحان کنید یا فایروال را بررسی کنید\.',/);
  assert.match(i18n, /'err\.quic': 'شبکه شما این اتصال \(QUIC\/UDP\) را مسدود کرده است\. موقعیت دیگری را امتحان کنید یا فایروال را بررسی کنید\.',/);

  // CT-W-04: every actionable error states cause + next step, EN/FA parity.
  assert.equal(i18n.split("'Could not start the VPN tunnel. Try another location or copy diagnostics.'").length - 1, 2);
  assert.equal(i18n.split("'برقراری تونل VPN ناموفق بود. موقعیت دیگری را امتحان کنید یا اطلاعات عیب‌یابی را کپی کنید.'").length - 1, 2);
  assert.equal(i18n.split('Unlock it on Mozilla’s website and try again.').length - 1, 2);
  assert.equal(i18n.split('قفل آن را در وب‌سایت Mozilla باز کنید و دوباره تلاش کنید.').length - 1, 2);
  assert.match(i18n, /'err\.code\.already-running': 'A connection attempt is already in progress\. Wait a moment or cancel it first\.',/);
  assert.match(i18n, /'err\.code\.already-running': 'تلاش اتصال دیگری در جریان است\. کمی صبر کنید یا ابتدا آن را لغو کنید\.',/);
  assert.match(i18n, /'err\.code\.invalid-settings': 'That setting value is not valid\. Check Advanced options and try again\.',/);
  assert.match(i18n, /'err\.code\.invalid-settings': 'این مقدار تنظیم معتبر نیست\. گزینه‌های پیشرفته را بررسی کنید و دوباره تلاش کنید\.',/);
  assert.equal(i18n.split("'سهمیه ماهانه تمام شده است. حساب را تغییر دهید یا آن را تمدید کنید.'").length - 1, 2);

  // CT-W-03: one canonical FA term per concept, zero stray variants.
  assert.equal(i18n.split('پراکسی').length - 1, 0);
  assert.equal(i18n.split('پروکسی').length - 1, 5);
  assert.equal(i18n.split('کلید اضطراری').length - 1, 0);
  assert.ok(i18n.split('کلید قطع اضطراری').length - 1 >= 6);
  assert.equal(i18n.split('رمز عبور').length - 1, 0);
  assert.equal(i18n.split('فایرفاکس').length - 1, 0);
  assert.equal(i18n.split('تمام‌برنامه').length - 1, 0);
  assert.equal(i18n.split('حالت همه برنامه‌ها').length - 1, 6);
  assert.equal(i18n.split('جستجوی').length - 1, 0);
  assert.equal(i18n.split('جست‌وجوی').length - 1, 2);
  assert.equal(i18n.split('تایید').length - 1, 0);
  assert.equal(i18n.split('تأیید').length - 1, 4);
  assert.match(i18n, /'err\.code\.invalid-credentials': 'ایمیل یا گذرواژه نادرست است\.',/);
  assert.match(i18n, /'acct\.forgot': 'فراموشی گذرواژه؟',/);
  assert.match(i18n, /'err\.code\.anti-bot': 'بررسی ضد ربات Firefox به تصویر دیگری نیاز دارد\.',/);
});

test('native error pages, QS tile and lockscreen notification are localized and honest (UI-34)', () => {
  const rust = (f) => readFileSync(resolve(uiRoot, '../apps/android/java/org/todnet/rust', f), 'utf8');
  const main = rust('MainActivity.java');
  const tile = rust('TodnetTileService.java');
  const vpn = rust('TodnetVpnService.java');
  const en = readFileSync(resolve(uiRoot, '../apps/android/res/values/strings.xml'), 'utf8');
  const fa = readFileSync(resolve(uiRoot, '../apps/android/res/values-fa/strings.xml'), 'utf8');

  // CT-A-01: no hardcoded English error copy left in MainActivity.
  for (const lit of ['Cannot load Todnet', 'Unknown error', 'Reopen the app; if this persists', 'Its local service failed', 'could not start its local service']) {
    assert.ok(!main.includes(lit), lit);
  }
  for (const key of ['err_load_title', 'err_load_unknown', 'err_load_hint', 'err_start_title', 'err_start_text', 'err_start_toast']) {
    assert.match(main, new RegExp(`R\\.string\\.${key}`));
    assert.equal(en.split(`name="${key}"`).length - 1, 1, key);
    assert.equal(fa.split(`name="${key}"`).length - 1, 1, key);
  }
  assert.match(main, /TextUtils\.getLayoutDirectionFromLocale\(java\.util\.Locale\.getDefault\(\)\)\s*\n\s*== View\.LAYOUT_DIRECTION_RTL/);
  assert.match(main, /<!doctype html><html lang=\\""/);

  // CT-A-02 + A11Y-A-03: short tile subtitles + TalkBack descriptions.
  for (const key of ['tile_sub_protected', 'tile_sub_connecting', 'tile_sub_blocked', 'tile_sub_error']) {
    assert.match(tile, new RegExp(`R\\.string\\.${key}`));
    assert.equal(en.split(`name="${key}"`).length - 1, 1, key);
    assert.equal(fa.split(`name="${key}"`).length - 1, 1, key);
  }
  assert.doesNotMatch(tile, /setSubtitle\(getString\(R\.string\.notif_text_/);
  assert.match(tile, /tile\.setStateDescription\(stateText\);/);
  assert.match(tile, /tile\.setContentDescription\(getString\(R\.string\.tile_cd_format,/);
  assert.match(tile, /if \(Build\.VERSION\.SDK_INT >= 30\) \{\s*\n\s*tile\.setStateDescription\(stateText\);/);
  assert.match(tile, /stateText = getString\(R\.string\.notif_title_blocked\);/);

  // A11Y-A-04: lockscreen public version carries the real state text.
  assert.match(vpn, /private Notification buildNotification\(String title, String text, String publicText,\s*\n\s*long connectedAtMs, boolean showActions\) \{/);
  const pub = vpn.slice(vpn.indexOf('builder.setPublicVersion'), vpn.indexOf('.build());', vpn.indexOf('builder.setPublicVersion')));
  assert.match(pub, /\.setContentText\(publicText != null && !publicText\.isEmpty\(\) \? publicText/);
  assert.match(vpn, /getString\(R\.string\.notif_title_connected_country, country\)/);
  assert.match(vpn, /getString\(R\.string\.notif_text_error\),\s*\n\s*getString\(R\.string\.notif_text_error\), 0L, false\)/);

  // CT-A-03: FA native strings fixed (no "Todnet was blocked", no EN Kill Switch).
  assert.match(fa, /<string name="notif_title">Todnet متصل است<\/string>/);
  assert.match(fa, /<string name="notif_title_blocked">ترافیک توسط Todnet مسدود است<\/string>/);
  assert.match(fa, /<string name="notif_text_blocked">کلید قطع اضطراری فعال است — برای اتصال مجدد لمس کنید<\/string>/);
  assert.match(fa, /<string name="vpn_denied">مجوز VPN رد شد — تونل سراسری در دسترس نیست\. هر زمان می‌توانید آن را از تنظیمات سیستم ← VPN فعال کنید\.<\/string>/);
  assert.ok(!fa.includes('Todnet مسدود شد'));
  assert.ok(!fa.includes('(Kill Switch)'));
  assert.ok(!fa.includes('&gt; VPN'));
});

test('controls grow with 200% text instead of fixed-height clipping (UI-35)', () => {
  const css = source('app.css');
  const block = (sel) => css.match(new RegExp(sel.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + ' \\{[^}]*\\}'))?.[0] || '';

  // Fixed heights that clipped enlarged text are now min-heights.
  assert.match(block('.cta'), /min-height: 44px;/);
  assert.match(block('.cta'), /padding-block: 10px;/);
  assert.doesNotMatch(block('.cta'), /(^|[\s;])height:/);
  assert.match(block('.input'), /min-height: var\(--h-ctrl\);/);
  assert.match(block('.input'), /padding-block: 5px;/);
  assert.doesNotMatch(block('.input'), /(^|[\s;])height:/);
  assert.match(block('.btn'), /min-height: var\(--h-ctrl\);/);
  assert.match(css, /\.btn\.is-sm \{ min-height: var\(--h-ctrl\);/);
  assert.match(block('.seg button'), /min-height: 26px;/);
  assert.match(block('.tab'), /min-height: 28px;/);
  assert.match(block('.tab'), /line-height: 1\.15;/);

  // Phone tab bar: auto height, labels wrap instead of overflowing cells.
  const tabs = block(':where(body.is-android) .tabs');
  assert.match(tabs, /height: auto;/);
  assert.match(tabs, /max-height: none;/);
  const tab = block(':where(body.is-android) .tab');
  assert.match(tab, /overflow-wrap: anywhere;/);
  assert.match(tab, /text-align: center;/);

  // Logs filter segments wrap at content width instead of a rigid 5-col grid.
  assert.doesNotMatch(css, /grid-template-columns: repeat\(5, minmax\(0, 1fr\)\)/);
  assert.match(css, /:where\(body\.is-android\) \.logs-toolbar \.seg \{ width: 100%; display: flex; flex-wrap: wrap; \}/);
  assert.match(css, /:where\(body\.is-android\) \.logs-toolbar \.seg button \{ flex: 1 0 auto; min-width: min-content;/);

  // Locations search keeps its full-width first row but can grow vertically.
  assert.match(css, /:where\(body\.is-android\) \.toolbar-locations \.input \{ flex: 1 1 100%; width: 100%; min-height: var\(--h-touch\); \}/);
});

test('view heads and locations list are flat without a flag, glassy with one (UI-36)', () => {
  const css = source('app.css');
  // VD-W-05: softer inset highlight (UI-07 values superseded here).
  assert.match(css, /--glass-highlight: rgba\(255, 255, 255, \.045\);/);
  assert.equal(css.split('--glass-highlight: rgba(255, 255, 255, .25);').length - 1, 2);
  assert.doesNotMatch(css, /linear-gradient\(135deg/);

  // Unboxed typographic headers/list when no flag is behind them.
  assert.match(css, /body:not\(\.flag-active\) \.view-head \{\s*\n\s*background: transparent;\s*\n\s*border-color: transparent;\s*\n\s*box-shadow: none;\s*\n\s*padding: 0 2px 2px;\s*\n\s*margin-bottom: 12px;\s*\n\}/);
  assert.match(css, /body:not\(\.flag-active\) \.loc-list \{\s*\n\s*background: transparent;\s*\n\s*border-color: transparent;\s*\n\s*box-shadow: none;\s*\n\s*padding: 0;\s*\n\}/);
  assert.match(css, /body:not\(\.flag-active\) \.loc-item \{\s*\n\s*border-color: transparent;\s*\n\}/);
  // Selected rows keep the accent border; hover reveal stays pointer-fine gated.
  assert.match(css, /body:not\(\.flag-active\) \.loc-item\.is-selected \{\s*\n\s*border-color: var\(--accent\);\s*\n\}/);
  assert.match(css, /@media \(hover: hover\) and \(pointer: fine\) \{\s*\n\s*body:not\(\.flag-active\) \.loc-item:hover \{\s*\n\s*border-color: var\(--glass-border-hover\);\s*\n\s*\}\s*\n\}/);

  // DS-W-08 leftovers already tokenized: light hairline + shadow-sm usage.
  assert.match(css, /--glass-border: rgba\(15, 23, 42, \.11\);/);
  assert.match(css, /\.tab\.is-active \{ background: var\(--surface\); color: var\(--text\); box-shadow: var\(--shadow-sm\); \}/);
  assert.match(css, /\.seg button\[aria-pressed="true"\] \{[^}]*box-shadow: var\(--shadow-sm\);/);
});

test('Home failure messages appear once with an action-only notice strip (UI-37)', () => {
  const app = source('js/app.js');
  const css = source('app.css');
  const home = app.slice(app.indexOf('const noticeBox'), app.indexOf('function renderSummary'));

  // Offline: no mid-page duplicate notice; the global banner carries it.
  assert.doesNotMatch(home, /common\.offlineText/);
  assert.match(home, /const nKey = err \? `err:\$\{st\.error\}:\$\{swKey\}` : \(connErr \? `connerr:\$\{st\.error\}` : \(unprotected \? 'unprotected' : ''\)\);/);
  assert.match(app, /text = `\$\{t\('common\.offline'\)\} — \$\{offlineHint\}`;/);

  // Error/degraded: status card states the cause; notice holds actions only.
  assert.match(home, /noticeBox\.className = swBack \? 'notice is-error is-switch' : 'notice is-error is-actions';/);
  assert.match(home, /noticeBox\.className = 'notice is-warn is-actions';/);
  const errBranch = home.slice(home.indexOf('notice is-error is-switch'));
  assert.doesNotMatch(errBranch, /notice-title/);
  assert.doesNotMatch(errBranch, /notice-text/);
  assert.match(css, /\.notice\.is-actions \{ align-items: center; justify-content: flex-end; padding: 8px 10px; \}/);
  assert.match(css, /\.notice \.btn\.is-ghost \{[^}]*min-height: 40px;/);
  assert.match(css, /\.notice \.btn\.is-ghost \{[^}]*border: 1px solid color-mix\(in srgb, currentColor 35%, transparent\);/);

  // The actionable reason still reaches assistive tech via the live region.
  assert.match(app, /const detail = statusErrorDetail\(st\.error \|\| ''\);/);
});

test('radius/type/motion tokens unify the scale and toolbar controls align at 32px (UI-38)', () => {
  const css = source('app.css');
  for (const [tok, val] of [['--r-xs', '6px'], ['--r-lg', '16px'], ['--h-ctrl', '32px'], ['--fs-xs', '11px'], ['--fs-sm', '12px'], ['--fs-base', '13px'], ['--fs-md', '14px'], ['--fs-lg', '18px'], ['--fs-xl', '24px'], ['--dur-fast', '140ms'], ['--dur-base', '180ms'], ['--dur-slow', '220ms']]) {
    assert.match(css, new RegExp(`${tok.replace('-', '\\-')}: ${val.replace('.', '\\.')};`), tok);
  }
  // No hardcoded px radii remain (0 and 50% are deliberate non-scale values).
  const radii = [...css.matchAll(/border-radius:\s*([^;]+);/g)].map((m) => m[1].trim());
  for (const r of radii) {
    assert.ok(r === '0' || r === '50%' || r.startsWith('var(--r-') || r === 'var(--r-lg) var(--r-lg) 0 0', `radius ${r}`);
  }
  // Concentric nesting: loc-list (--r-lg, 8px pad) -> loc-item (--r-sm).
  assert.match(css, /\.loc-list \{[^}]*padding: 8px;[^}]*border-radius: var\(--r-lg\);/);
  assert.match(css, /\.loc-item \{[^}]*border-radius: var\(--r-sm\);/);
  assert.match(css, /\.modal \{[^}]*border-radius: var\(--r-md\);/);
  assert.match(css, /\.btn \{[^}]*border-radius: var\(--r-sm\);/);
  assert.match(css, /\.input \{[^}]*border-radius: var\(--r-sm\);/);

  // Unified desktop toolbar height + 28px topbar pills.
  assert.match(css, /\.input \{\s*\n\s*min-height: var\(--h-ctrl\);/);
  assert.match(css, /\.btn \{[^}]*min-height: var\(--h-ctrl\);/);
  assert.match(css, /\.seg button \{[^}]*min-height: 26px;/);
  assert.match(css, /\.tab \{\s*\n\s*position: relative;[^}]*min-height: 28px;/s);
  assert.match(css, /\.acct-pill \{[^}]*min-height: 28px;/);
  assert.match(css, /\.icon-btn \{\s*\n\s*min-height: 28px;/);

  // Font sizes snapped to the 6-step scale (Android input 16px floor exempt).
  const sizes = [...css.matchAll(/font-size:\s*([^;]+);/g)].map((m) => m[1].trim());
  for (const f of sizes) assert.ok(f.startsWith('var(--fs-') || f === '16px', `font-size ${f}`);
  assert.equal(sizes.filter((f) => f === '16px').length, 1);
  // Durations snapped to 3 steps (45/90ms are surface-in stagger delays).
  const durs = [...css.matchAll(/(\d+)ms/g)].map((m) => m[1]);
  for (const d of ['120', '150', '160', '190', '200', '210', '240']) assert.ok(!durs.includes(d), `stray ${d}ms`);
});

test('fox brand mark and stroke-SVG icons replace Unicode glyphs (UI-39)', () => {
  const app = source('js/app.js');
  const css = source('app.css');
  const html = source('index.html');

  // Fox mark: topbar (static) + signed-out hero (JS), same geometry.
  assert.match(html, /class="brand-mark" viewBox="0 0 32 32" width="18"/);
  assert.match(app, /function foxMark\(size = 18\)/);
  assert.match(app, /el\('div', \{ class: 'hero-mark', 'aria-hidden': 'true' \}, \[foxMark\(40\)\]\)/);
  assert.match(css, /\.brand-mark \{ display: block; flex: 0 0 auto; color: var\(--accent\); \}/);
  assert.match(css, /\.hero-mark \{ display: flex; justify-content: center; color: var\(--accent\); margin-bottom: 10px; \}/);

  // Unified stroke family.
  assert.equal((html.match(/stroke-width="1\.75"/g) || []).length, 5);
  assert.doesNotMatch(html, /stroke-width="1\.9"/);
  assert.match(app, /function iconSvg\(paths, size = 14, viewBox = '0 0 24 24'\)/);
  assert.match(app, /svg\.setAttribute\('stroke-width', '1\.75'\);/);

  // No bare Unicode glyphs left in JS icon slots.
  for (const glyph of ['★', '☆', '×', '▾', '›', '‹']) {
    assert.ok(!app.includes(glyph), `glyph ${glyph} still in app.js`);
  }
  assert.match(app, /starBtn\.replaceChildren\(starIcon\(nowFav\)\);/);
  assert.equal((app.match(/\[starIcon\(fav\)\]/g) || []).length, 2);
  assert.match(app, /const closeBtn = el\('button', \{\s*\n\s*class: 'btn is-ghost is-sm modal-close',/);
  assert.match(app, /\}, \[closeIcon\(14\)\]\);/);
  assert.equal((app.match(/closeIcon\(12\)/g) || []).length, 2);
  assert.equal((app.match(/disclosureIcon\(13\)/g) || []).length, 2);
  assert.equal((app.match(/chevronIcon\(13\)/g) || []).length, 2);
  assert.match(css, /\.btn\.is-sm\.modal-close \{[^}]*height: 28px;/);
  assert.match(css, /body\.is-android \.btn\.is-sm\.modal-close \{ min-width: var\(--h-touch\); min-height: var\(--h-touch\); \}/);
});

test('phone Home anchors to top, tab indicator softened, showcase already in place (UI-40)', () => {
  const css = source('app.css');
  const app = source('js/app.js');

  // VD-A-05: no centered void on phone; card anchor is stable across states.
  assert.match(css, /:where\(body\.is-android\) \.container\.is-narrow \{ margin-block: 8px auto; \}/);
  assert.match(css, /\.container\.is-narrow \{\s*\n\s*max-width: 440px;\s*\n\s*margin-block: auto;\s*\n\}/);
  assert.match(app, /\[foxMark\(40\)\]/);

  // VD-A-04: soft borderless indicator pill (full-cell geometry kept for JS).
  const indicator = css.match(/^\.tabs-indicator \{[^}]*\}/m)?.[0] || '';
  assert.match(indicator, /background: color-mix\(in srgb, var\(--accent\) 14%, transparent\);/);
  assert.match(indicator, /border: 0;/);
  assert.match(indicator, /top: 8px;\s*\n\s*bottom: 8px;/);
  assert.match(css, /:where\(body\.is-android\) \.tabs \{[^}]*padding: 8px 10px;/);

  // VD-A-04 acct-pill already 34px visual + expander (UI-25); topbar stays 48px.
  assert.match(css, /body\.is-android \.topbar \{\s*\n\s*height: var\(--h-touch\);/);
  assert.match(css, /body\.is-android \.acct-pill \{\s*\n\s*position: relative;\s*\n\s*height: 34px;/);

  // VD-A-06 showcase band already shipped by UI-29.
  assert.match(css, /body\.is-android\.flag-active \.viewport \{ padding-top: 88px; \}/);
  assert.match(css, /--glass-border: rgba\(15, 23, 42, \.11\);/);
});

test('phone logs use 2-line rows, aligned toolbar and honest Follow/Clear states (UI-41)', () => {
  const app = source('js/app.js');
  const css = source('app.css');
  const i18n = source('js/i18n.js');

  // 2-line phone log rows: meta line, full-width message line.
  assert.match(css, /:where\(body\.is-android\) \.log-row \{[^}]*grid-template-columns: auto 1fr;/);
  assert.match(css, /:where\(body\.is-android\) \.log-row \.log-msg \{[^}]*grid-column: 1 \/ -1;[^}]*font-size: var\(--fs-sm\);/);

  // Filter full-width row; actions share the row beneath with one chrome.
  assert.match(css, /:where\(body\.is-android\) #viewport \.toolbar\.logs-toolbar \.input \{ flex: 1 1 100% !important; \}/);
  assert.match(css, /:where\(body\.is-android\) \.logs-toolbar \.btn \{ flex: 1 1 0; \}/);
  assert.match(css, /\.btn\.is-following \{ background: var\(--accent-soft\);/);
  assert.doesNotMatch(app, /variant: 'primary', size: 'sm', onClick: \(\) => \{ follow = !follow;/);

  // Follow: pressed state + Following/Paused label; Clear disabled at empty.
  assert.match(app, /followBtn\.textContent = follow \? t\('logs\.following'\) : t\('logs\.paused'\);/);
  assert.match(app, /followBtn\.setAttribute\('aria-pressed', String\(follow\)\);/);
  assert.match(app, /const clearBtn = btn\(t\('logs\.clear'\), \{\s*\n\s*size: 'sm',/);
  assert.match(app, /function syncClearBtn\(\) \{\s*\n\s*clearBtn\.disabled = !records\.length;\s*\n\s*\}/);
  assert.match(app, /syncCopyBtn\(\);\s*\n\s*syncClearBtn\(\);/);
  for (const key of ['logs.following', 'logs.paused']) {
    assert.equal(i18n.split(`'${key}'`).length - 1, 2, key);
  }

  // Issue summary stacks on phones with single-line equal action buttons.
  assert.match(css, /:where\(body\.is-android\) \.container\.is-wide \.notice \{ flex-direction: column; align-items: stretch; gap: 8px; \}/);
  assert.match(css, /:where\(body\.is-android\) \.container\.is-wide \.notice \.notice-actions \.btn \{ flex: 1 1 0; white-space: nowrap; \}/);
});

test('static inline styles moved to classes; light blocks kept in sync (UI-42)', () => {
  const app = source('js/app.js');
  const css = source('app.css');

  // Only legitimately dynamic runtime styles remain in app.js.
  assert.doesNotMatch(app, /style: '/);
  assert.doesNotMatch(app, /\.style\.color/);
  assert.equal((app.match(/\.style\./g) || []).length, 4);
  assert.match(app, /indicator\.style\.transform = /);
  assert.match(app, /document\.documentElement\.style\.cursor = /);

  // Named classes replace the former inline styles.
  assert.equal((app.match(/notice-actions is-end/g) || []).length, 2);
  assert.match(app, /notice-actions is-between/);
  assert.match(app, /class: 'form-stack modal-scroll'/);
  assert.match(app, /quotaVal\.classList\.toggle\('is-danger', lowQuota\);/);
  assert.match(app, /class: 'input logs-filter-input'/);
  assert.match(app, /class: 'row-sub empty-row'/);
  assert.equal((app.match(/u-toolbar-gap/g) || []).length, 3);
  assert.equal((app.match(/toolbar-grow/g) || []).length, 2);
  for (const cls of ['.notice-actions.is-end', '.notice-actions.is-between', '.modal-scroll', '.toolbar-grow', '.u-mt-6', '.u-mt-12', '.u-mb-10', '.u-toolbar-gap', '.details-pad', '.doh-field', '.logs-filter-input', '.empty-row', '.proc-list', '.metric-val.is-danger']) {
    assert.ok(css.includes(cls), cls);
  }

  // DS-W-04: the two light blocks carry identical tokens + sync comment;
  // the WebKit scrollbar thumb already follows the shared token.
  const lightMedia = css.slice(css.indexOf('@media (prefers-color-scheme: light)'), css.indexOf(':root[data-theme="light"]'));
  const lightAttr = css.slice(css.indexOf(':root[data-theme="light"]'), css.indexOf('*, *::before'));
  const toks = (s) => [...s.matchAll(/--([\w-]+):\s*([^;]+);/g)].map((m) => `${m[1]}=${m[2].trim()}`).sort();
  assert.deepEqual(toks(lightMedia), toks(lightAttr));
  assert.match(css, /UI-42 \(DS-W-04\): keep in sync with the prefers-color-scheme light block/);
  assert.match(css, /::-webkit-scrollbar-thumb \{ background: var\(--scrollbar-thumb\);/);
});

test('Android has one blur recipe; banner/notice skip the pass (UI-43)', () => {
  const css = source('app.css');

  // No stray blur radii remain outside the two tokens + modal scrim.
  assert.doesNotMatch(css, /blur\(12px\)/);
  assert.doesNotMatch(css, /blur\(20px\)/);
  assert.match(css, /--blur-android: blur\(8px\) saturate\(125%\);/);
  assert.match(css, /--glass-blur: blur\(14px\) saturate\(135%\);/);

  // Panels + tabs share the Android token, flag-active scoped (UI-30).
  assert.match(css, /body\.is-android\.flag-active \.card,[\s\S]*?body\.is-android\.flag-active \.topbar::before \{\s*\n\s*-webkit-backdrop-filter: var\(--blur-android\);/);
  assert.match(css, /body\.is-android\.flag-active \.tabs \{\s*\n\s*background: color-mix\(in srgb, var\(--surface\) 92%, transparent\);\s*\n\s*-webkit-backdrop-filter: var\(--blur-android\);/);
  assert.match(css, /:where\(body\.is-android\) \.tabs \{[^}]*background: var\(--surface\);/);

  // Banner/notice: explicit opt-out placed after the reduced-motion block
  // so it wins at equal specificity on Android in every motion state.
  const optOut = css.indexOf('body.is-android .banner,');
  const reducedMotion = css.indexOf('@media (prefers-reduced-motion: reduce)');
  assert.ok(optOut > reducedMotion, 'opt-out must follow the reduced-motion block');
  assert.match(css.slice(optOut, optOut + 220), /body\.is-android \.notice \{\s*\n\s*-webkit-backdrop-filter: none;\s*\n\s*backdrop-filter: none;\s*\n\}/);
  // Desktop reduced-motion still frosts banner/notice over the static flag.
  assert.match(css.slice(reducedMotion, reducedMotion + 600), /body\.flag-active \.banner,\s*\n\s*body\.flag-active \.notice \{\s*\n\s*-webkit-backdrop-filter: var\(--glass-blur\);/);
});

test('starting theme carries bars+accent in both modes; error pages are semantic (UI-44)', () => {
  const main = readFileSync(resolve(uiRoot, '../apps/android/java/org/todnet/rust/MainActivity.java'), 'utf8');
  const light = readFileSync(resolve(uiRoot, '../apps/android/res/values/styles.xml'), 'utf8');
  const night = readFileSync(resolve(uiRoot, '../apps/android/res/values-night/styles.xml'), 'utf8');

  // DS-A-07: light already carried bars+accent (UI-23); night now mirrors explicitly.
  for (const item of ['android:statusBarColor">', 'android:navigationBarColor">', 'android:colorAccent">']) {
    assert.ok(light.includes(item), `light ${item}`);
    assert.ok(night.includes(item), `night ${item}`);
  }
  assert.match(light, /android:windowLightStatusBar">true</);
  assert.match(light, /android:windowLightNavigationBar">true</);
  assert.match(night, /android:windowLightStatusBar">false</);
  assert.match(night, /android:windowLightNavigationBar">false</);
  assert.match(light, /@color\/todnet_bg_light/);
  assert.match(night, /@color\/todnet_bg_dark/);
  assert.match(light, /@color\/todnet_accent</);
  assert.match(night, /@color\/todnet_accent_dark</);

  // A11Y-A-09 semantics on the shared error document helper.
  assert.match(main, /"<!doctype html><html lang=\\"/);
  assert.match(main, /<meta charset=\\"utf-8\\"><meta name=\\"viewport\\" content=\\"width=device-width,initial-scale=1\\">/);
  assert.match(main, /<main role=\\"alert\\">" \+ innerHtml \+ "<\/main>/);
  assert.equal((main.match(/themeHtmlDocument\("<h1>"/g) || []).length, 2);
  assert.doesNotMatch(main, /themeHtmlDocument\("<h2>"/);
});

test('Iran flag bundled, near-black dots lifted on dark bases, topbar wash denser (UI-45)', () => {
  const fb = source('js/flagbg.js');
  const css = source('app.css');
  const ir = readFileSync(resolve(uiRoot, 'flags/ir.svg'), 'utf8');

  // FG-W-08: bundled IR flag in the same 4:3 flag-icons format.
  assert.match(ir, /id="flag-icons-ir" viewBox="0 0 640 480"/);
  assert.match(ir, /fill="#239f40"/);
  assert.match(ir, /fill="#ffffff"/);
  assert.match(ir, /fill="#da0000"/);
  assert.match(fb, /console\.debug\('flagbg: missing flag', code\)/);
  assert.match(fb, /missingFlagCodes/);

  // FG-W-06: near-black samples lift to charcoal on dark bases only.
  assert.match(fb, /Math\.max\(baseRgb\[0\], baseRgb\[1\], baseRgb\[2\]\) < 64 && Math\.max\(r, g, b\) < 28/);
  assert.match(fb, /r = 34; g = 37; b = 46;/);

  // FG-W-07: denser flag-active topbar wash + full-strength captions.
  assert.match(css, /body\.flag-active \.topbar::before \{\s*\n\s*background: color-mix\(in srgb, var\(--surface\) 90%, transparent\);\s*\n\}/);
  assert.match(css, /body\.flag-active \.win-btn \{ color: var\(--text\); \}/);
});

test('forced-colors hides the flag, increased contrast solidifies glass, theme redraws (UI-46)', () => {
  const css = source('app.css');
  const fb = source('js/flagbg.js');

  // FG-W-05/FG-A-07 CSS halves.
  assert.match(css, /@media \(forced-colors: active\) \{\s*\n\s*\/\* UI-46 \(FG-W-05\/FG-A-07\): no decorative flag behind forced colors\. \*\/\s*\n\s*\.flagbg-canvas, \.flagbg-shade \{ display: none; \}/);
  assert.match(css, /@media \(prefers-contrast: more\) \{\s*\n\s*:root \{\s*\n\s*--flag-scrim-opacity: \.42;\s*\n\s*--glass-tint: var\(--glass-tint-hc\);/);
  assert.match(css, /@media \(prefers-color-scheme: light\) and \(prefers-contrast: more\) \{/);
  assert.match(css, /--glass-tint-hc: #0d101a;/);
  assert.equal((css.match(/--glass-tint-hc: #ffffff;/g) || []).length, 2);

  // FG-W-09: reduced-motion theme toggle redraws edge-fade dots now.
  assert.match(fb, /if \(reducedMotion && layers\.length\) drawFrame\(0\);/);

  // Forced-colors: loop never runs behind display:none.
  assert.match(fb, /let forcedColors = false;/);
  assert.match(fb, /forcedColors = window\.matchMedia\('\(forced-colors: active\)'\)\.matches;/);
  assert.match(fb, /if \(document\.hidden \|\| reducedMotion \|\| forcedColors\) return;/);
  assert.match(fb, /if \(reducedMotion \|\| forcedColors \|\| raf \|\| rafTimer \|\| document\.hidden\) return;/);

  // Pause decoupling: alpha keeps stepping on frozen wave time.
  assert.match(fb, /if \(now > pauseUntil\) pauseWaveT = lastFrame \? lastFrame \/ 1000 : 0;/);
  assert.match(fb, /stepLayers\(lastFrame \? ts - lastFrame : FRAME_MS\);[\s\S]*?drawFrame\(pauseWaveT\);/);
});

test('warn tone dots render amber, pulses sync, CTA spins while busy (UI-48)', () => {
  const css = source('app.css');
  const app = source('js/app.js');

  // MO-W-05: warn tone styled + one shared pulse period/timing.
  assert.match(css, /\.brand-dot\[data-tone="warn"\] \{ background: var\(--warn\); \}/);
  assert.match(css, /\.status-card\[data-tone="warn"\] \{ border-color: var\(--warn-border\); \}/);
  assert.match(css, /\.status-card\[data-tone="warn"\] \.state-dot \{ background: var\(--warn\); \}/);
  assert.equal((css.match(/animation: pulse 1\.2s var\(--ease\) infinite;/g) || []).length, 2);
  assert.doesNotMatch(css, /pulse 1\.1s/);
  assert.match(css, /\.state-dot \{[^}]*transition: background-color var\(--dur-base\) var\(--ease\);/);

  // MO-W-06: spinning ring on every busy CTA branch, static under reduced motion.
  assert.match(css, /@keyframes spin \{ to \{ transform: rotate\(360deg\); \} \}/);
  assert.match(css, /\.cta\.is-busy::before \{[^}]*animation: spin 650ms linear infinite;/);
  assert.match(css, /\.cta\.is-busy::before \{ animation: none; \}/);
  assert.match(app, /ctaBtn\.className = 'cta is-secondary is-busy' \+ \(connectingElapsedMs > 10000 \? ' is-urgent' : ''\);/);
  assert.match(app, /ctaBtn\.className = 'cta is-ok' \+ \(disconnectInFlight \? ' is-busy' : ''\);/);
  assert.equal((app.match(/cta is-secondary is-busy/g) || []).length, 3);
});

test('secondary controls transition and press; touch-action removes tap delay (UI-49)', () => {
  const css = source('app.css');

  // MO-W-07: the two transition-less controls gain transitions; caption
  // buttons fade instead of scaling (removed from the scale group).
  assert.match(css, /\.icon-btn \{[^}]*transition: background-color var\(--dur-fast\) var\(--ease-out\), border-color var\(--dur-fast\) var\(--ease-out\), color var\(--dur-fast\) var\(--ease-out\), transform var\(--dur-fast\) var\(--ease-out\);/);
  assert.match(css, /\.win-btn \{[^}]*transition: background-color 100ms var\(--ease-out\), color 100ms var\(--ease-out\);/);
  assert.match(css, /\.icon-btn:active, \.row-btn:active, \.loc-item:active \{ transform: scale\(\.97\); \}/);
  assert.doesNotMatch(css, /\.win-btn:active \{ transform: scale/);

  // MO-W-08: seg pressed state transitions instead of snapping; switch
  // squish already ships (scale .92, RTL-aware) — pinned here as-is.
  assert.match(css, /\.seg button \{[^}]*background-color var\(--dur-base\) var\(--ease-out\), box-shadow var\(--dur-base\) var\(--ease-out\);/);
  assert.match(css, /\.switch:active:not\(:disabled\)::after \{ transform: scale\(\.92\); \}/);

  // MO-A-04: touch-action manipulation on controls; fast Android press-in.
  assert.match(css, /button, a, summary, \.loc-item, \.row-btn, \.tab, \.btn, \.cta, \.seg button, \.switch, \.star-btn, \.acct-pill, \.exit-pill, \.icon-btn, \.win-btn, \.brand, \.link-btn, \.pw-toggle, \.chip button, \.recent-chip \{\s*\n\s*touch-action: manipulation;\s*\n\}/);
  assert.match(css, /body\.is-android :is\(\.btn, \.cta, \.tab, \.acct-pill, \.exit-pill, \.seg button\):active:not\(:disabled\) \{\s*\n\s*transition-duration: 50ms;\s*\n\}/);
});

test('favorite toggles update in place with pop; toasts cap and pause (UI-50)', () => {
  const app = source('js/app.js');
  const css = source('app.css');

  // MO-W-09: in-place star update + pop; fav-filter removal still redraws.
  assert.match(app, /function toggleFav\(cc, starBtn = null\) \{/);
  assert.match(app, /starBtn\.classList\.toggle\('is-fav', nowFav\);/);
  assert.match(app, /starBtn\.classList\.add\('is-popping'\);/);
  assert.match(app, /const nowFav = toggleFav\(loc\.countryCode, starBtn\);\s*\n\s*if \(filter === 'fav' && !nowFav\) draw\(true\);/);
  const computeSig = app.slice(app.indexOf('const computeSig'), app.indexOf('const draw = (force'));
  assert.match(computeSig, /favSigSync = \(\) => \{ lastSig = computeSig\(\); \};/);
  assert.match(css, /@keyframes star-pop \{/);
  assert.match(css, /\.star-btn\.is-popping \{ animation: star-pop var\(--dur-slow\) var\(--ease-out\); \}/);
  assert.match(css, /\.star-btn\.is-popping \{ animation: none !important; \}/);

  // MO-W-10: capped, hover/hidden-paused, transition-driven toast dismissal.
  assert.match(app, /function dismissToast\(item\) \{/);
  assert.match(app, /host\.querySelectorAll\('\.toast:not\(\.is-leaving\)'\)\.length >= 3/);
  assert.match(app, /item\.addEventListener\('transitionend', remove, \{ once: true \}\);/);
  assert.match(app, /item\.addEventListener\('pointerenter', \(\) => clearTimeout\(dismissTimer\)\);/);
  assert.match(app, /exitPill\.onclick = async \(\) => \{/);
  assert.match(app, /exitCopiedUntil = Date\.now\(\) \+ 1400;/);
});

test('IME height-only resizes never realloc the flag canvas (UI-47)', () => {
  const fb = source('js/flagbg.js');
  assert.match(fb, /let lastCanvasW = 0;\s*\nlet lastCanvasH = 0;/);
  assert.match(fb, /lastCanvasW = w;\s*\n\s*lastCanvasH = h;/);
  assert.match(fb, /const heightOnlyIme = document\.body\.classList\.contains\('input-focused'\)/);
  assert.match(fb, /Math\.abs\(w - lastCanvasW\) <= 2\s*\n\s*&& Math\.abs\(h - lastCanvasH\) > 2;\s*\n\s*if \(heightOnlyIme\) return;/);
  // Frames draw at the anchored box, not the live (IME-shrunken) viewport.
  assert.match(fb, /const \{ w, h \} = lastCanvasW > 0 \? \{ w: lastCanvasW, h: lastCanvasH \} : viewportSize\(\);/);
});

test('haptic kinds fire on outcomes, not optimistic presses (UI-51)', () => {
  const app = source('js/app.js');
  const java = readFileSync(resolve(uiRoot, '../apps/android/java/org/todnet/rust/MainActivity.java'), 'utf8');

  // DS-A-05: kind vocabulary on both sides of the bridge.
  assert.match(java, /public void hapticKind\(String kind\) \{/);
  assert.match(java, /HapticFeedbackConstants\.CONFIRM/);
  assert.match(java, /HapticFeedbackConstants\.REJECT/);
  assert.match(java, /HapticFeedbackConstants\.VIRTUAL_KEY/);
  assert.match(java, /HapticFeedbackConstants\.LONG_PRESS/);
  assert.match(app, /function haptic\(kind = 'tick'\) \{/);
  assert.match(app, /else bridge\.hapticKind\?\.\(kind\);/);

  // MO-A-05: no optimistic buzz in connect/disconnect/select paths.
  assert.doesNotMatch(app, /async function doConnect\(\) \{\s*\n\s*haptic\(\);/);
  assert.doesNotMatch(app, /async function doDisconnect\(\) \{\s*\n\s*haptic\(\);/);
  assert.match(app, /await endpoints\.connect\(\{[\s\S]*?\}\);\s*\n\s*haptic\('confirm'\);/);
  assert.match(app, /try \{ await endpoints\.disconnect\(\); haptic\('confirm'\); \}/);
  assert.match(app, /haptic\('confirm'\);\s*\n\s*toast\(cc \? \(countryName\(cc\)/);

  // Immediate controls tick; copies and destructive confirms confirm.
  assert.match(app, /haptic\(\);\s*\n\s*const next = b\.getAttribute\('aria-checked'\)/);
  assert.match(app, /writeList\(FAV_KEY, favorites\);\s*\n\s*haptic\('tick'\);/);
  assert.match(app, /if \(ok\) \{\s*\n\s*haptic\('confirm'\);/);
  assert.equal((app.match(/haptic\('confirm'\)/g) || []).length >= 6, true);

  // MO-A-06: pause length tracks the view transition per platform.
  assert.match(app, /pauseFlagTemporarily\(isAndroid \? 140 : 180\);/);
  assert.match(app, /\[\{ opacity: 0\.68 \}, \{ opacity: 1 \}\]/);
  assert.match(app, /duration: isAndroid \? 130 : 160,/);
  assert.match(app, /activeViewAnim\.cancel\(\);/);

  // MO-A-07 already shipped (UI-30): WebView lifecycle pause/resume.
  assert.match(java, /protected void onPause\(\) \{[\s\S]*?webView\.onPause\(\);/);
  assert.match(java, /protected void onResume\(\) \{[\s\S]*?webView\.onResume\(\);/);
});

test('scrollbar gutter stable, wide views breathe, short windows compact (UI-52)', () => {
  const css = source('app.css');
  const app = source('js/app.js');
  const win32 = readFileSync(resolve(uiRoot, '../apps/windows/src/win32.rs'), 'utf8');

  // LP-W-05: gutter reserved on both scroll regions.
  assert.match(css, /\.viewport \{[^}]*scrollbar-gutter: stable;/);
  assert.match(css, /\.logs-box \{[^}]*scrollbar-gutter: stable;/);

  // LP-W-07: wide-window caps only above 1200px; defaults unchanged.
  assert.match(css, /\.container \{\s*\n\s*width: 100%;\s*\n\s*max-width: 680px;/);
  assert.match(css, /@media \(min-width: 1200px\) \{\s*\n\s*\.container\.is-locations \{ max-width: 980px; \}\s*\n\s*\.container\.is-wide \{ max-width: 1120px; \}\s*\n\}/);
  assert.match(app, /const wrap = el\('div', \{ class: 'container is-locations' \}\);/);

  // LP-W-08: short-window compact Home + physical/logical floor documented.
  assert.match(css, /@media \(max-height: 620px\) \{\s*\n\s*\.viewport \{ padding: 14px 20px; \}\s*\n\s*\.vpn-shell \{ gap: 10px; \}\s*\n\s*\.status-card \{ padding: 16px 18px; gap: 10px; \}\s*\n\s*\.cta \{ min-height: 40px; \}\s*\n\}/);
  assert.match(win32, /PHYSICAL pixels from[\s\S]*?480x360 floor is only a sanity bound/);
});

test('Locations toolbar stays pinned over the scrolling list (UI-53)', () => {
  const css = source('app.css');
  const app = source('js/app.js');

  // Option A: flex column like Logs, list scrolls internally.
  assert.match(css, /\.container\.is-locations \{\s*\n\s*display: flex;\s*\n\s*flex-direction: column;\s*\n\s*height: 100%;\s*\n\}/);
  assert.match(css, /\.container\.is-locations \.loc-list \{\s*\n\s*flex: 1 1 auto;\s*\n\s*min-height: 0;\s*\n\s*overflow-y: auto;\s*\n\}/);
  assert.match(app, /const wrap = el\('div', \{ class: 'container is-locations' \}\);/);

  // Pull-to-refresh retargeted to the inner scroller (UX-A-14 preserved).
  assert.match(app, /pullStartY = \(activeView === 'locations' && listEl\.scrollTop <= 0 && e\.touches\.length === 1\)/);
  assert.match(app, /if \(dy > 72 && listEl\.scrollTop <= 0\) loadLocations\(true\);/);
});

test('shortcuts are discoverable and Alt+Space opens the system menu (UI-54)', () => {
  const app = source('js/app.js');
  const win32 = readFileSync(resolve(uiRoot, '../apps/windows/src/win32.rs'), 'utf8');
  const server = readFileSync(resolve(uiRoot, '../crates/tod-api/src/server.rs'), 'utf8');

  // Tab tooltips carry Ctrl+1..4 (localized labels set in updateTopbar).
  assert.match(app, /b\.title = `\$\{t\(`nav\.\$\{b\.dataset\.view\}`\)\} \(Ctrl\+\$\{viewIdx \+ 1\}\)`;/);
  // Search inputs advertise Ctrl+F.
  assert.equal((app.match(/title: 'Ctrl\+F'/g) || []).length, 2);
  // Palette rows already render mono hints (Ctrl+1..4 nav commands).
  assert.match(app, /navCmd\('nav\.locations', 'Ctrl\+2', 'locations'\)/);
  assert.match(app, /class: 'cmd-row-hint', text: c\.hint/);

  // Alt+Space: JS fallback + native subclass intercept + shared popup.
  assert.match(app, /if \(e\.altKey && e\.key === ' '\) \{[\s\S]*?endpoints\.windowAction\('system-menu'\)/);
  assert.match(server, /SystemMenu,/);
  assert.match(server, /Self::Drag \| Self::Resize \| Self::SystemMenu/);
  assert.match(win32, /WindowAction::SystemMenu => show_system_menu\(hwnd\)/);
  assert.match(win32, /fn show_system_menu\(hwnd: HWND\) \{/);
  assert.match(win32, /TrackPopupMenu\(/);
  assert.match(win32, /WM_SYSKEYDOWN/);
  // Snap Layouts stays a documented trade-off (no HTMAXBUTTON claim).
  assert.match(win32, /Snap Layouts \(HTMAXBUTTON hover flyout\) still cannot work/);
});

test('short-height modals fit, Android tab icons persist, password eye is an icon (UI-55)', () => {
  const css = source('app.css');
  const app = source('js/app.js');

  // LP-A-06: short-height modal budget + Android icons at every width.
  assert.match(css, /@media \(max-height: 460px\) \{\s*\n\s*\.backdrop \{ padding: 8px 16px; \}\s*\n\s*\.modal \{\s*\n\s*max-height: 94vh;\s*\n\s*max-height: 94dvh;\s*\n\s*padding: 12px 16px;\s*\n\s*gap: 8px;\s*\n\s*\}\s*\n\}/);
  assert.match(css, /body\.is-android \.tab-icon \{ display: block; \}/);

  // LP-A-08: icon-only password toggle; input reserves just the icon width.
  assert.match(app, /function eyeIcon\(show\) \{/);
  assert.match(app, /pwToggle\.replaceChildren\(eyeIcon\(show\)\);/);
  assert.match(app, /'aria-label': t\('acct\.showPw'\),/);
  assert.match(css, /\.input-wrap \.input \{ padding-inline-end: 48px; \}/);
  assert.doesNotMatch(app, /pwToggle\.textContent = show/);
});

test('predictive back callback registers only while Back stays in-app (UI-56)', () => {
  const app = source('js/app.js');
  const java = readFileSync(resolve(uiRoot, '../apps/android/java/org/todnet/rust/MainActivity.java'), 'utf8');
  const manifest = readFileSync(resolve(uiRoot, '../apps/android/AndroidManifest.xml'), 'utf8');

  // Manifest opts into system predictive back animations.
  assert.match(manifest, /android:enableOnBackInvokedCallback="true"/);

  // JS mirrors capability at every state transition.
  assert.match(app, /function syncBackCapability\(\) \{/);
  assert.match(app, /const canHandle = !!\(modalStack\.length \|\| picker \|\| activeView !== 'vpn'\);/);
  assert.match(app, /bridge\.setCanHandleBack\(canHandle\);/);
  assert.equal((app.match(/syncBackCapability\(\);/g) || []).length, 4);

  // Java registers/unregisters conditionally, never unconditionally at boot.
  assert.match(java, /public void setCanHandleBack\(boolean canHandle\) \{/);
  assert.match(java, /private void updateBackCallbackRegistration\(\) \{/);
  assert.match(java, /getOnBackInvokedDispatcher\(\)\.registerOnBackInvokedCallback\(/);
  assert.match(java, /getOnBackInvokedDispatcher\(\)\.unregisterOnBackInvokedCallback\(backCallback\);/);
  assert.match(java, /if \(canHandleBack && !backCallbackRegistered\)/);
  assert.match(java, /if \(Build\.VERSION\.SDK_INT < 33 \|\| backCallback == null\) \{\s*\r?\n\s*return;\s*\r?\n\s*\}/);
});

test('auth, settings and logs flow polish (UI-57, UI-58, UI-59)', () => {
  const app = source('js/app.js');
  const i18n = source('js/i18n.js');
  const java = readFileSync(resolve(uiRoot, '../apps/android/java/org/todnet/rust/MainActivity.java'), 'utf8');

  // UI-57: signed-out states VPN prerequisite; account modal checks allowance & uses verb confirm.
  assert.match(i18n, /Mozilla VPN \(50 GB/);
  assert.match(app, /endpoints\.checkAccounts\(\)/);
  assert.match(app, /confirmLabel: t\('acct\.removeBtn'\)/);

  // UI-58: disabled system proxy explains TUN mode; Android Private DNS opens network settings.
  assert.match(app, /sysProxySub\.hidden = !cfg\.tunMode;/);
  assert.match(app, /openNetworkSettings\(\)/);
  assert.match(java, /public void openNetworkSettings\(\)/);

  // UI-59: clearing logs dismisses stale error summary until a new error/undo arrives.
  assert.match(app, /clearedErrorHidden = true;/);
  assert.match(app, /if \(\(st\.state === 'error' && !clearedErrorHidden\) \|\| errRec\)/);
});

test('localized AUTO/log pills, platform offline copy, LTR inputs and close aria-label (UI-60..62, UI-78, UI-79)', () => {
  const app = source('js/app.js');
  const i18n = source('js/i18n.js');

  assert.doesNotMatch(app, /'AUTO'/);
  assert.match(app, /t\('loc\.autoBadge'\)/);
  assert.match(i18n, /'common\.offlineTextAndroid':/);
  assert.match(app, /common\.offlineTextAndroid/);
  assert.match(app, /t\('logs\.lvlInfo'\)/);
  assert.match(app, /bypassIn = el\('input', \{ class: 'input', type: 'text', dir: 'ltr'/);
  assert.match(app, /dohIn = el\('input', \{ class: 'input mono', type: 'text', dir: 'ltr'/);
  assert.match(app, /pkgIn = el\('input', \{ class: 'input mono', type: 'text', dir: 'ltr'/);
  assert.match(i18n, /تنظیمات سیستم ← VPN/);
  assert.match(app, /closesToTray \? t\('win\.close'\) : t\('win\.quit'\)/);
});

test('forced-colors switches/dots, full acct aria-label, safe confirm focus and error toast timing (UI-63, UI-65, UI-80, UI-81)', () => {
  const app = source('js/app.js');
  const css = source('app.css');

  assert.match(css, /\.switch::after, \.brand-dot, \.state-dot/);
  assert.match(css, /\.switch\[aria-checked="true"\]/);
  assert.match(app, /acct\.setAttribute\('aria-label', fullAcctLabel\);/);
  assert.match(app, /requestAnimationFrame\(\(\) => \(danger \? cancelBtn : confirmBtn\)\.focus\(\)\);/);
  assert.match(app, /schedule\(kind === 'error' \? 5000 : 2400\);/);
  assert.match(app, /role: kind === 'error' \? 'alert' : 'status'/);
});

test('details values are selectable for copying (UI-75)', () => {
  const css = source('app.css');
  assert.match(css, /\.details-dl dd \{[^}]*user-select: text;/);
});

test('deferred polish: form fonts, IME toast offset, Ctrl+F on Settings, status badge, dead export removed (UI-68..71, UI-73, UI-76)', () => {
  const app = source('js/app.js');
  const css = source('app.css');
  const flag = source('js/flagbg.js');

  assert.doesNotMatch(css, /@media \(max-width: 480px\)/);
  assert.match(css, /button, input, textarea, select \{ font-family: inherit; \}/);
  assert.match(css, /body\.is-android \.input,\s*\r?\nbody\.is-android textarea,\s*\r?\nbody\.is-android select \{\s*\r?\n\s*font-size: 16px;/);
  assert.match(css, /body\.is-android\.ime-open \.toast-host \{ bottom: 14px; \}/);
  assert.match(css, /\.cc-badge\.is-status/);
  assert.match(app, /cc-badge is-status/);
  assert.match(app, /else if \(activeView === 'settings'\)/);
  assert.doesNotMatch(flag, /export const NO_ROTATE_FLAGS/);
});

test('bypass domain validator accepts TLD wildcards like *.ir', () => {
  const app = source('js/app.js');
  const m = app.match(/const validDomain = (\/.+\/)\.test\(tok\);/);
  assert.ok(m, 'validDomain regex present');
  const re = new RegExp(m[1].slice(1, -1));
  for (const ok of ['*.ir', 'example.com', '*.example.com', 'a.b.ir']) {
    assert.equal(re.test(ok), true, `should accept ${ok}`);
  }
  for (const bad of ['*', '*.', 'ir', '.ir', '-a.ir', 'http://a.ir']) {
    assert.equal(re.test(bad), false, `should reject ${bad}`);
  }
});
