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

const { t, setLocale, getLocale, collapseCountries } = await import('../js/i18n.js');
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
  const offenders = [...css.matchAll(/\b(?:margin|padding|border)-(?:left|right)\s*:|\b(?:left|right)\s*:/g)].map((m) => m[0].trim());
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

  assert.ok(dotSpacingFor(1920, 1080) >= 10 && dotSpacingFor(1920, 1080) <= 12);
  assert.equal(dotSpacingFor(320, 240), 10);
  assert.equal(dotSpacingFor(0, 0), 10);

  // Landscape: cover capped at 1.25x contain (~20% crop), nudged right.
  const wide = fitTransform(1600, 900);
  assert.ok(Math.abs(wide.scale - Math.min(1600 / 256, 900 / 192) * 1.25) < 1e-9);
  assert.equal(wide.rotated, false);
  assert.ok(wide.oy < 0);
  // Portrait phone: keep every flag upright at full width with zero cropping.
  const tall = fitTransform(500, 1000);
  assert.equal(tall.rotated, false);
  assert.equal(tall.portrait, true);
  assert.equal(tall.fw, 256);
  assert.equal(tall.fh, 192);
  assert.ok(Math.abs(tall.scale - 500 / 256) < 1e-9);
  assert.equal(tall.ox, 0);
  assert.ok(tall.oy > 0);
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
  assert.ok(SCRIM_OPACITY >= 0.1 && SCRIM_OPACITY <= 0.15);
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
  assert.match(css, /body\.is-android[\s\S]*backdrop-filter:\s*blur\(8px\)/);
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
  assert.doesNotMatch(css, /body\.flag-active \.card,[\s\S]*?backdrop-filter:/);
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
    resolve(uiRoot, '../../.github/workflows/ci.yml'),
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
  assert.match(app, /activeView === 'locations' && vp && vp\.scrollTop <= 0/);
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
  assert.match(splash, /#f6f6f8/);
  const splashNight = readFileSync(
    resolve(uiRoot, '../apps/android/res/drawable/splash_background_night.xml'),
    'utf8',
  );
  assert.match(splashNight, /#0e0e11/);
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

test('Android mode dialog does not offer Restart as Admin', () => {
  const app = source('js/app.js');
  assert.match(app, /function openTunDialog\(\)[\s\S]*state\.platform === 'android'/);
  assert.match(app, /window\.__todnetHandleBack/);
  assert.match(app, /document\.hidden\)\s*return;/);
});
