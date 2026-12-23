// Todnet minimal UI — lightweight, fast, zero-bloat vanilla ES module.

import { endpoints } from './api.js';
import { setFlagBackground, pauseFlagTemporarily } from './flagbg.js';
import {
  setLocale, getLocale, t, countryName,
  formatBytes, formatDuration, collapseCountries, preferredLocation, describeError,
} from './i18n.js';

const THEME_KEY = 'todnet.theme';
const LANG_KEY = 'todnet.lang';
const FAV_KEY = 'todnet.favorites';
const RECENT_KEY = 'todnet.recent';
const TRAY_KEY = 'todnet.trayHinted';

const shellParams = new URLSearchParams(location.search);
if (shellParams.has('native') || !!(window.chrome && window.chrome.webview)) {
  document.body.classList.add('native-shell');
  // Windows 10 has no rounded-corner window shape; `?rounded=1` is only
  // appended on builds that support it. Fall back to a 1px hairline border.
  if (shellParams.get('rounded') !== '1') {
    document.body.classList.add('no-rounded');
  }
}
// Android WebView: mark from the UA (or the injected JS bridge) at boot so
// phone rules (no window chrome, touch targets) apply from first paint.
if (/android/i.test(navigator.userAgent || '') || !!window.TodnetAndroid) {
  document.body.classList.add('is-android');
}

// Hide the bottom tab bar while a text field is focused (Android soft
// keyboard would otherwise push it above the IME with adjustResize).
document.addEventListener('focusin', (e) => {
  if (e.target && e.target.matches && e.target.matches('input, textarea, [contenteditable]')) {
    document.body.classList.add('input-focused');
  }
});
document.addEventListener('focusout', (e) => {
  const next = e.relatedTarget;
  if (!next || !next.matches || !next.matches('input, textarea, [contenteditable]')) {
    document.body.classList.remove('input-focused');
  }
});

// Direction-aware disclosure chevron (mirrored in RTL locales like fa).
const chevron = () => (document.documentElement.dir === 'rtl' ? '‹' : '›');

/* ---------------- safe DOM helpers ---------------- */

function el(tag, attrs = {}, children = []) {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v == null || v === false) continue;
    if (k === 'class') node.className = v;
    else if (k === 'text') node.textContent = v;
    else if (k === 'onClick') node.addEventListener('click', v);
    else if (k.startsWith('data-')) node.setAttribute(k, String(v));
    else if (k === 'disabled' || k === 'hidden' || k === 'inert') node[k] = !!v;
    else node.setAttribute(k, v === true ? '' : String(v));
  }
  for (const child of Array.isArray(children) ? children : [children]) {
    if (child != null && child !== false) node.append(child);
  }
  return node;
}

function btn(label, { variant = '', size = '', onClick, type = 'button', cls = '' } = {}) {
  const classes = ['btn', variant && `is-${variant}`, size && `is-${size}`, cls].filter(Boolean).join(' ');
  return el('button', { class: classes, type, text: label, onClick });
}

function sw(checked, label, onChange) {
  const b = el('button', {
    class: 'switch',
    type: 'button',
    role: 'switch',
    'aria-checked': String(!!checked),
    'aria-label': label,
  });
  b.addEventListener('click', () => {
    if (b.disabled) return;
    haptic();
    const next = b.getAttribute('aria-checked') !== 'true';
    b.setAttribute('aria-checked', String(next));
    onChange(next, b);
  });
  return b;
}

function seg(options, value, label, onChange) {
  const wrap = el('div', { class: 'seg', role: 'group', 'aria-label': label });
  for (const [val, text] of options) {
    const b = el('button', {
      type: 'button',
      'data-value': val,
      'aria-pressed': String(val === value),
      text,
      onClick: () => {
        if (b.disabled) return;
        haptic();
        for (const child of wrap.children) child.setAttribute('aria-pressed', String(child === b));
        onChange(val);
      },
    });
    wrap.append(b);
  }
  return wrap;
}

function segSet(wrap, value) {
  for (const b of wrap.children) b.setAttribute('aria-pressed', String(b.dataset.value === value));
}

function setText(node, value) {
  if (node && node.textContent !== value) node.textContent = value;
}

function ccBadge(code) {
  const cc = String(code || '').toUpperCase();
  return el('span', { class: 'cc-badge', text: !cc || cc === 'REC' ? 'AUTO' : cc });
}

function haptic() {
  try { window.TodnetAndroid?.haptic?.(); } catch { /* ignore */ }
}

function toast(msg, kind = '') {
  const host = document.getElementById('toastHost');
  const item = el('div', { class: `toast ${kind ? `is-${kind}` : ''}`.trim(), text: msg });
  host.append(item);
  setTimeout(() => {
    item.classList.add('is-leaving');
    setTimeout(() => item.remove(), 220);
  }, 2400);
}

/* ---------------- modal system ---------------- */

const modalStack = [];
let modalSeq = 0;

function setBackgroundInert(on) {
  for (const id of ['topbar', 'bannerHost', 'viewport']) {
    const node = document.getElementById(id);
    if (node) node.inert = on;
  }
}

function openModal({ title, body, onClose, wide = false } = {}) {
  const host = document.getElementById('modalHost');
  const prevFocus = document.activeElement;
  const close = () => {
    const idx = modalStack.indexOf(entry);
    if (idx >= 0) modalStack.splice(idx, 1);
    backdrop.remove();
    if (!modalStack.length) setBackgroundInert(false);
    if (onClose) onClose();
    if (prevFocus instanceof HTMLElement && prevFocus.isConnected) prevFocus.focus();
  };
  const closeBtn = btn('×', { variant: 'ghost', size: 'sm', onClick: close });
  closeBtn.setAttribute('aria-label', t('common.close'));
  const titleId = `modal-title-${++modalSeq}`;
  const box = el('div', {
    class: 'modal',
    role: 'dialog',
    'aria-modal': 'true',
    'aria-labelledby': titleId,
    style: wide ? 'max-width:480px' : null,
  }, [
    el('div', { class: 'modal-head' }, [el('h2', { class: 'modal-title', id: titleId, text: title }), closeBtn]),
    body,
  ]);
  // Keep Tab inside the dialog while it is open.
  box.addEventListener('keydown', (e) => {
    if (e.key !== 'Tab') return;
    const focusable = [...box.querySelectorAll('button:not([disabled]), input:not([disabled]), [href], [tabindex]:not([tabindex="-1"])')]
      .filter((n) => n.offsetParent !== null || n === document.activeElement);
    if (!focusable.length) return;
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    if (e.shiftKey && document.activeElement === first) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && document.activeElement === last) {
      e.preventDefault();
      first.focus();
    }
  });
  const backdrop = el('div', { class: 'backdrop' }, [box]);
  backdrop.addEventListener('click', (e) => { if (e.target === backdrop) close(); });
  const entry = { close };
  if (!modalStack.length) setBackgroundInert(true);
  modalStack.push(entry);
  host.append(backdrop);
  requestAnimationFrame(() => {
    const target = box.querySelector('input:not([disabled])') || box.querySelector('button:not([disabled])');
    if (target) target.focus();
  });
  return close;
}

function openConfirmModal({ title, text, confirmLabel, danger = false, onConfirm }) {
  const confirmBtn = btn(confirmLabel, {
    variant: danger ? 'danger' : 'primary',
    onClick: async () => {
      close();
      try { await onConfirm(); }
      catch (err) { toast((err && err.message) || t('err.generic'), 'error'); }
    },
  });
  const body = el('div', { class: 'form-stack' }, [
    el('p', { class: 'row-sub', text }),
    el('div', { class: 'notice-actions', style: 'justify-content:flex-end' }, [
      btn(t('common.cancel'), { variant: 'ghost', onClick: () => close() }),
      confirmBtn,
    ]),
  ]);
  const close = openModal({ title, body });
  requestAnimationFrame(() => confirmBtn.focus());
}

function authErrorText(err) {
  switch (err && err.code) {
    case 'invalid-credentials': return t('login.err.invalidCredentials');
    case 'account-locked': return t('login.err.locked');
    case 'too-many-attempts': return t('login.err.tooMany');
    case 'anti-bot':
    case 'wrong-captcha': return t('login.err.antiBot');
    default: return (err && err.message) || t('err.generic');
  }
}

/* ---------------- shared state & storage ---------------- */

function readList(key) {
  try {
    const raw = JSON.parse(localStorage.getItem(key) || '[]');
    return Array.isArray(raw) ? raw : [];
  } catch { return []; }
}
function writeList(key, arr) {
  try { localStorage.setItem(key, JSON.stringify(arr)); } catch { /* ignore */ }
}

let favorites = readList(FAV_KEY);
let recent = readList(RECENT_KEY);

let state = {
  status: { state: 'disconnected', activeConns: 0, bytesUp: 0, bytesDown: 0 },
  settings: {},
  user: { signedIn: false },
  accounts: [],
  locations: [],
  elevated: false,
  maximized: false,
  version: '',
  platform: '',
};
let offline = false;
// UX-W-08: until the first successful poll settles, identity/state are
// unknown — show a booting surface, never the signed-out gate or defaults.
let booting = true;
let lastGoodAt = 0;
let activeView = 'vpn';
let views = {};
let rateSample = null;
let rateUp = 0;
let rateDown = 0;
let cancelling = false;

function readViewFromHash() {
  const h = location.hash.replace(/^#\/?/, '').trim();
  return ['vpn', 'locations', 'settings', 'logs'].includes(h) ? h : 'vpn';
}

function applyTheme(mode) {
  const root = document.documentElement;
  if (mode === 'light' || mode === 'dark') root.setAttribute('data-theme', mode);
  else root.removeAttribute('data-theme');
  try { localStorage.setItem(THEME_KEY, mode || 'system'); } catch { /* ignore */ }
  const isLight = mode === 'light' || (mode !== 'dark' && window.matchMedia && window.matchMedia('(prefers-color-scheme: light)').matches);
  try { window.TodnetAndroid?.setLightSystemBars?.(isLight); } catch { /* ignore */ }
}

function applyLang(code, { rebuild = false } = {}) {
  const prev = getLocale();
  setLocale(code || 'en');
  try { localStorage.setItem(LANG_KEY, getLocale()); } catch { /* ignore */ }
  // No tray notice here: applyLang runs on every boot/language change and
  // would overwrite the tray tooltip each time. The one-time hint is posted
  // from the CloseRequested path instead (gated by TRAY_KEY).
  updateTopbar();
  if (rebuild && prev !== getLocale()) {
    mountAllViews();
    showView(activeView);
  }
}

async function copyText(text, okMsg) {
  try {
    await navigator.clipboard.writeText(text);
    if (okMsg) toast(okMsg, 'ok');
    return true;
  } catch {
    return false;
  }
}

async function saveSetting(patch) {
  const next = await endpoints.settings(patch);
  if (next) state.settings = next;
  // REL-W-12: structural changes only take effect on the next connect —
  // say so instead of a bare "Saved".
  if (next && next.requireReconnect) toast(t('set.reconnectRequired'));
  if (patch.theme) applyTheme(next.theme);
  if (patch.language) applyLang(next.language, { rebuild: true });
  syncViews();
  return next;
}

let pollInFlight = false;
let firstStateLoaded = false;
let lastAnnounced = '';

/// Country code for the flag backdrop: the live location first, then the
/// saved selection, then the exit-probe country name matched against the
/// loaded location list. Empty unless actually connected.
function connectedCountryCode(status) {
  if (!status || status.state !== 'connected') return '';
  const two = (v) => {
    const cc = String(v || '').toUpperCase();
    return /^[A-Z]{2}$/.test(cc) ? cc : '';
  };
  const fromLocation = two(status.location && status.location.countryCode);
  if (fromLocation) return fromLocation;
  const fromSettings = two(state.settings && state.settings.countryCode);
  if (fromSettings) return fromSettings;
  const exitName = String(status.exitCountry || '').trim().toLowerCase();
  if (exitName && Array.isArray(state.locations)) {
    const hit = state.locations.find(
      (l) => String(l.countryName || '').trim().toLowerCase() === exitName,
    );
    if (hit) return two(hit.countryCode);
  }
  return '';
}

let lastAppliedTheme = '';
let disconnectInFlight = false;

async function refreshState() {
  // One poll at a time: the endpoint timeout (5s) exceeds the 1s cadence,
  // so without this guard a slow service stacks concurrent polls that can
  // apply out of order.
  if (pollInFlight) return;
  pollInFlight = true;
  try {
    const prevLocations = state.locations;
    const fresh = await endpoints.state(state.locationsRevision ?? null);
    if (!fresh) return;
    offline = false;
    booting = false;
    lastGoodAt = Date.now();
    const prevLang = getLocale();
    const prevStatus = state.status && state.status.state;
    state = { ...fresh, settings: fresh.settings || {} };
    // RES-W-02: an omitted list means "your copy is still current".
    if (fresh.locationsOmitted && Array.isArray(prevLocations)) {
      state.locations = prevLocations;
    }
    document.body.classList.toggle('is-android', state.platform === 'android');
    if (state.settings.theme && state.settings.theme !== lastAppliedTheme) {
      lastAppliedTheme = state.settings.theme;
      applyTheme(state.settings.theme);
    }
    if (state.settings.language && state.settings.language !== prevLang) {
      applyLang(state.settings.language, { rebuild: true });
    }
    updateRate(state.status);
    updateTopbar();
    syncViews();
    // Flag backdrop follows the connected country; no-op when unchanged.
    void setFlagBackground(connectedCountryCode(state.status));

    // Announce connection-state transitions to assistive tech.
    const st = state.status || {};
    const s = st.state || 'disconnected';
    const blocked = !!st.blocked;
    const verifying = s === 'connected' && !!st.verifying;
    const exitErr = s === 'connected' && typeof st.exitError === 'string' && !!st.exitError.trim();
    const connErr = s === 'connected' && typeof st.error === 'string' && !!st.error.trim();
    const reconnecting = s === 'connecting' && !!st.reconnecting;
    const annKey = `${s}:${blocked}:${verifying}:${exitErr}:${connErr}:${reconnecting}:${!!st.unprotected}`;
    if (annKey !== lastAnnounced) {
      lastAnnounced = annKey;
      const lr = document.getElementById('liveRegion');
      if (lr && prevStatus !== undefined) {
        if (blocked) lr.textContent = t('state.blocked');
        else if (verifying) lr.textContent = t('state.verifying');
        else if (st.unprotected) lr.textContent = t('state.unprotected');
        else if (reconnecting) lr.textContent = t('state.reconnecting');
        else if (exitErr || connErr) lr.textContent = t('state.degraded');
        else lr.textContent = t(`state.${s}`);
      }
    }

    const signedIn = !!(state.user && state.user.signedIn);
    if (!firstStateLoaded) {
      firstStateLoaded = true;
      // Restore a boot deep link now that the signed-in state is known
      // (showView at boot gated on the signed-out default).
      const hv = readViewFromHash();
      if (hv !== activeView) navigate(hv);
    } else if (!signedIn && (activeView === 'settings' || activeView === 'logs')) {
      // Signed out (here or elsewhere): protected views are no longer
      // reachable.
      navigate('vpn');
    }
    // REL-A-12: continue a permission-gated connect once state is known.
    resumeConnectAfterPerm();
  } catch {
    offline = true;
    updateTopbar();
    syncViews();
  } finally {
    pollInFlight = false;
  }
}

function updateRate(st) {
  if (!st || st.state !== 'connected') {
    rateSample = null;
    rateUp = 0;
    rateDown = 0;
    return;
  }
  const now = Date.now();
  const up = Math.max(0, Number(st.bytesUp) || 0);
  const down = Math.max(0, Number(st.bytesDown) || 0);
  if (rateSample && now > rateSample.at) {
    const dt = (now - rateSample.at) / 1000;
    rateUp = Math.max(0, Math.round((up - rateSample.up) / dt));
    rateDown = Math.max(0, Math.round((down - rateSample.down) / dt));
  }
  rateSample = { up, down, at: now };
}

let connectInFlight = false;
let pendingConnectAfterPerm = false;

function clearAndroidPendingConnect() {
  try { window.TodnetAndroid?.clearPendingConnect?.(); } catch { /* ignore */ }
}

// REL-A-12: the pending-connect intent persists in Java SharedPreferences
// across Activity/WebView recreation. Once the resumed page has state (and
// is signed in), continue exactly once; if a connect already started or
// finished, or the user signed out, just consume the stored intent.
function resumeConnectAfterPerm() {
  if (!pendingConnectAfterPerm || !firstStateLoaded) return;
  const status = (state.status && state.status.state) || 'disconnected';
  if (!(state.user && state.user.signedIn)) {
    pendingConnectAfterPerm = false;
    clearAndroidPendingConnect();
    return;
  }
  if (connectInFlight || disconnectInFlight
      || status === 'connected' || status === 'connecting' || status === 'disconnecting') {
    pendingConnectAfterPerm = false;
    clearAndroidPendingConnect();
    return;
  }
  pendingConnectAfterPerm = false;
  doConnect();
}

function queueConnectAfterPermission() {
  pendingConnectAfterPerm = true;
  resumeConnectAfterPerm();
}

window.__todnetOnVpnPermission = (granted) => {
  if (granted) {
    // Only reported after the permission flow a connect tap armed. Also
    // fires for a recreated page whose volatile JS flag was lost.
    queueConnectAfterPermission();
  } else {
    const wasPending = pendingConnectAfterPerm;
    pendingConnectAfterPerm = false;
    // PLT-A-07/UX-A-02: denial used to be a 2 s native Toast only, leaving
    // an unchanged screen. Surface a localised, persistent-enough notice.
    if (!granted && wasPending) toast(t('err.vpnDenied'), 'error');
  }
};

window.__todnetResumePendingConnect = () => {
  queueConnectAfterPermission();
};

window.__todnetHandleBack = () => {
  if (modalStack.length) {
    modalStack[modalStack.length - 1].close();
    return true;
  }
  // Inline pickers (process picker in Settings) are not modals: close the
  // visible one instead of backgrounding the app.
  const picker = document.querySelector('[data-proc-picker]:not([hidden])');
  if (picker) {
    picker.hidden = true;
    return true;
  }
  // Any non-home tab goes back to the VPN tab first; only a back press on
  // the home tab backgrounds the app. Use navigate() so location.hash stays
  // in sync with WebView history (UX-A-06).
  if (activeView !== 'vpn') {
    navigate('vpn');
    return true;
  }
  return false;
};

async function doConnect() {
  haptic();
  // Synchronous busy flag: the CTA only disables itself on the next poll,
  // so a double-click within that window would otherwise post two
  // connects (and stack two TUN dialogs on the admin path).
  if (connectInFlight) return;
  const cfg = state.settings || {};
  // On Android, ask for VPN permission on demand when starting TUN.
  if (cfg.tunMode && window.TodnetAndroid && typeof window.TodnetAndroid.ensureVpnPermission === 'function') {
    // PLT-A-07 priming (once per page load): the system dialog that may
    // follow is expected, not a surprise.
    if (!window.__todnetPrimedForPerm) {
      window.__todnetPrimedForPerm = true;
      toast(t('err.vpnPriming'));
    }
    if (!window.TodnetAndroid.ensureVpnPermission()) {
      pendingConnectAfterPerm = true;
      return;
    }
  }
  // REL-A-12: permission is settled and this connect attempt (or its
  // proxy-mode equivalent) consumes the stored pending intent.
  clearAndroidPendingConnect();
  connectInFlight = true;
  syncViews();
  try {
    await endpoints.connect({
      tunMode: !!cfg.tunMode,
      countryCode: cfg.countryCode || '',
      cityCode: cfg.cityCode || '',
    });
  } catch (err) {
    if (err && err.code === 'tun-needs-admin') {
      openTunDialog();
    } else if (err && err.message && !String(err.message).toLowerCase().includes('cancel')) {
      toast(err.message, 'error');
    }
  } finally {
    connectInFlight = false;
    syncViews();
    refreshState();
  }
}

async function doDisconnect() {
  haptic();
  if (disconnectInFlight) return;
  disconnectInFlight = true;
  syncViews();
  try { await endpoints.disconnect(); }
  catch (err) { toast((err && err.message) || t('err.generic'), 'error'); }
  finally {
    disconnectInFlight = false;
    syncViews();
    refreshState();
  }
}

async function doCancel() {
  cancelling = true;
  syncViews();
  try { await endpoints.cancel(); }
  catch (err) { toast((err && err.message) || t('err.generic'), 'error'); }
  finally {
    cancelling = false;
    refreshState();
  }
}

async function selectLocation(loc) {
  haptic();
  const raw = String((loc && loc.countryCode) || '').toUpperCase();
  const isRec = !raw || raw === 'REC';
  const cc = isRec ? '' : raw;
  const city = isRec ? '' : String(loc.cityCode || '');
  if (!isRec) {
    recent = [cc, ...recent.filter((x) => x !== cc)].slice(0, 6);
    writeList(RECENT_KEY, recent);
  }
  const wasConnected = state.status && state.status.state === 'connected';
  try {
    await saveSetting({ countryCode: cc, cityCode: city });
  } catch (err) {
    toast((err && err.message) || t('set.saveFailed'), 'error');
    return;
  }
  if (wasConnected) {
    const label = cc ? (countryName(cc) || loc.countryName || cc) : t('loc.auto');
    navigate('vpn');
    toast(t('loc.reconnecting', { country: label }));
    // Reconnect on the new location even if the disconnect call itself
    // failed (the old tunnel may already be down); never strand the user
    // silently disconnected on the new country.
    try { await endpoints.disconnect(); }
    catch (err) { toast((err && err.message) || t('err.generic'), 'error'); }
    await doConnect();
  } else {
    navigate('vpn');
    toast(cc ? (countryName(cc) || loc.countryName || cc) : t('loc.auto'), 'ok');
  }
}

function toggleFav(cc) {
  const code = String(cc || '').toUpperCase();
  if (!code) return;
  favorites = favorites.includes(code) ? favorites.filter((x) => x !== code) : [code, ...favorites];
  writeList(FAV_KEY, favorites);
  syncViews();
}

function openTunDialog() {
  const isAndroid = state.platform === 'android';
  const proxyLabel = isAndroid ? t('mode.proxyAndroid') : t('mode.proxy');
  const actions = [
    btn(proxyLabel, {
      onClick: async () => {
        close();
        try { await saveSetting({ tunMode: false }); }
        catch (e) { toast(e.message || t('set.saveFailed'), 'error'); return; }
        doConnect();
      },
    }),
  ];
  if (!isAndroid) {
    actions.push(btn(t('mode.elevate'), {
      variant: 'primary',
      onClick: async () => {
        close();
        try { await endpoints.elevate(); } catch (e) { toast(e.message || t('set.saveFailed'), 'error'); }
      },
    }));
  }
  const body = el('div', { class: 'form-stack' }, [
    el('p', { class: 'row-sub', text: isAndroid ? t('mode.vpnPerm') : t('err.tun') }),
    el('div', { class: 'notice-actions', style: 'justify-content:flex-end' }, actions),
  ]);
  const close = openModal({ title: isAndroid ? t('mode.tun') : t('mode.elevate'), body });
}

/* ---------------- auth, account & quick modals ---------------- */

function openLoginModal({ add = false } = {}) {
  const emailIn = el('input', { class: 'input', type: 'email', placeholder: 'name@example.com', autocomplete: 'username' });
  const pwIn = el('input', { class: 'input', type: 'password', placeholder: '••••••••', autocomplete: 'current-password' });
  const pwToggle = el('button', {
    class: 'pw-toggle',
    type: 'button',
    text: t('acct.showPw'),
    'aria-pressed': 'false',
    onClick: () => {
      const show = pwIn.type === 'password';
      pwIn.type = show ? 'text' : 'password';
      pwToggle.textContent = show ? t('acct.hidePw') : t('acct.showPw');
      pwToggle.setAttribute('aria-pressed', String(show));
    },
  });
  const errEl = el('div', { class: 'err-text', hidden: true });
  const submitBtn = btn(t('acct.submit'), { variant: 'primary', type: 'submit', cls: 'cta is-primary' });

  const form = el('form', { class: 'form-stack' }, [
    el('label', {}, [el('span', { class: 'field-label', text: t('acct.email') }), emailIn]),
    el('label', {}, [
      el('span', { class: 'field-label', text: t('acct.password') }),
      el('div', { class: 'input-wrap' }, [pwIn, pwToggle]),
    ]),
    errEl,
    submitBtn,
    el('div', { class: 'link-row' }, [
      el('button', { class: 'link-btn', type: 'button', text: t('acct.forgot'), onClick: () => endpoints.openURL('https://accounts.firefox.com/reset_password').catch(() => {}) }),
      el('button', { class: 'link-btn', type: 'button', text: t('acct.create'), onClick: () => endpoints.openURL('https://accounts.firefox.com/signup').catch(() => {}) }),
    ]),
  ]);
  const close = openModal({ title: add ? t('acct.add') : t('acct.signin'), body: form });
  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    const email = emailIn.value.trim();
    const password = pwIn.value;
    if (!email || !password) {
      errEl.hidden = false;
      errEl.textContent = t('err.required');
      return;
    }
    submitBtn.disabled = true;
    errEl.hidden = true;
    try {
      const res = await endpoints.login(email, password);
      if (res && res.needsCaptcha) { close(); openCaptchaModal(email, password, res.captchaImage); return; }
      if (res && res.needsVerification) { close(); openVerifyModal(email); return; }
      close();
      await refreshState();
    } catch (err) {
      errEl.hidden = false;
      errEl.textContent = authErrorText(err);
    } finally {
      submitBtn.disabled = false;
    }
  });
  requestAnimationFrame(() => emailIn.focus());
}

function openCaptchaModal(email, password, image) {
  const safeImg = typeof image === 'string' && image.startsWith('data:image/') ? image : '';
  const imgEl = el('img', { class: 'captcha-img', src: safeImg, alt: t('acct.captchaAlt') });
  const ansIn = el('input', { class: 'input', type: 'text', autocomplete: 'off', enterkeyhint: 'done', 'aria-label': t('acct.captchaTitle') });
  const errEl = el('div', { class: 'err-text', role: 'alert', hidden: true });
  const goBtn = btn(t('acct.captchaSubmit'), { variant: 'primary', type: 'submit', cls: 'cta is-primary' });
  const form = el('form', { class: 'form-stack' }, [
    el('p', { class: 'row-sub', text: t('acct.captchaHint') }),
    imgEl,
    ansIn,
    errEl,
    goBtn,
  ]);
  const close = openModal({ title: t('acct.captchaTitle'), body: form });
  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    const answer = ansIn.value.trim();
    if (!answer) return;
    goBtn.disabled = true;
    errEl.hidden = true;
    try {
      const res = await endpoints.loginCaptcha(email, password, answer);
      if (res && res.needsCaptcha) {
        imgEl.src = typeof res.captchaImage === 'string' && res.captchaImage.startsWith('data:image/') ? res.captchaImage : '';
        ansIn.value = '';
        // UX-A-11: tell the user their previous answer was not accepted.
        errEl.hidden = false;
        errEl.textContent = t('err.captchaRetry');
        return;
      }
      if (res && res.needsVerification) { close(); openVerifyModal(email); return; }
      close();
      await refreshState();
    } catch (err) {
      errEl.hidden = false;
      errEl.textContent = authErrorText(err);
    } finally {
      goBtn.disabled = false;
    }
  });
  requestAnimationFrame(() => ansIn.focus());
}

function openVerifyModal(email) {
  const codeIn = el('input', { class: 'input num', type: 'text', inputmode: 'numeric', autocomplete: 'one-time-code', enterkeyhint: 'done', maxlength: '6', placeholder: '000000', 'aria-label': t('acct.verifyTitle') });
  const errEl = el('div', { class: 'err-text', role: 'alert', hidden: true });
  const goBtn = btn(t('acct.verifySubmit'), { variant: 'primary', type: 'submit', cls: 'cta is-primary' });
  const form = el('form', { class: 'form-stack' }, [
    el('p', { class: 'row-sub', text: t('acct.verifyHint', { email }) }),
    codeIn,
    errEl,
    goBtn,
    btn(t('acct.verifyBrowser'), {
      variant: 'ghost',
      onClick: async () => {
        try { await endpoints.verifyContinue(); close(); await refreshState(); }
        catch (err) { errEl.hidden = false; errEl.textContent = authErrorText(err); }
      },
    }),
  ]);
  const close = openModal({ title: t('acct.verifyTitle'), body: form });
  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    const code = codeIn.value.trim();
    if (!/^\d{6}$/.test(code)) {
      errEl.hidden = false;
      errEl.textContent = t('err.invalidCode');
      codeIn.focus();
      return;
    }
    goBtn.disabled = true;
    errEl.hidden = true;
    try {
      await endpoints.verify(code);
      close();
      await refreshState();
    } catch (err) {
      errEl.hidden = false;
      errEl.textContent = authErrorText(err);
    } finally {
      goBtn.disabled = false;
    }
  });
  requestAnimationFrame(() => codeIn.focus());
}

function openAccountModal() {
  const listEl = el('div', { class: 'form-stack' });
  const render = () => {
    listEl.replaceChildren();
    const accounts = state.accounts || [];
    for (const acc of accounts) {
      const quotaText = acc.exhausted
        ? t('acct.exhausted')
        : acc.quotaMax ? `${formatBytes(acc.quotaLeft || 0)} / ${formatBytes(acc.quotaMax)}` : (acc.subscribed ? t('acct.subscribed') : '');
      const row = el('div', { class: 'card', style: acc.active ? 'border-color:var(--accent)' : null }, [
        el('div', { class: 'setting-row' }, [
          el('div', { class: 'row-main' }, [
            el('div', { class: 'row-title truncate', text: acc.email }),
            quotaText ? el('div', { class: 'row-sub num', text: quotaText }) : null,
          ]),
          el('div', { class: 'row-end' }, [
            !acc.active ? btn(t('acct.use'), {
              size: 'sm',
              onClick: async () => {
                try { await endpoints.switchAccount(acc.email); }
                catch (err) { toast((err && err.message) || t('err.generic'), 'error'); return; }
                await refreshState();
                render();
              },
            }) : el('span', { class: 'cc-badge', text: t('acct.active') }),
            accounts.length > 1 ? (() => {
              const removeBtn = btn('×', {
                variant: 'ghost',
                size: 'sm',
                onClick: () => openConfirmModal({
                  title: t('acct.removeConfirm', { email: acc.email }),
                  text: t('acct.removeConfirmText'),
                  confirmLabel: t('acct.removeConfirm', { email: acc.email }),
                  danger: true,
                  onConfirm: async () => {
                    await endpoints.removeAccount(acc.email);
                    await refreshState();
                    render();
                  },
                }),
              });
              removeBtn.setAttribute('aria-label', t('acct.remove', { email: acc.email }));
              return removeBtn;
            })() : null,
          ]),
        ]),
      ]);
      listEl.append(row);
    }
  };
  render();
  const body = el('div', { class: 'form-stack' }, [
    listEl,
    el('div', { class: 'notice-actions', style: 'justify-content:space-between' }, [
      btn(t('acct.add'), { variant: 'primary', onClick: () => { close(); openLoginModal({ add: true }); } }),
      state.user && state.user.signedIn ? btn(t('acct.signout'), {
        variant: 'danger',
        onClick: () => {
          close();
          openConfirmModal({
            title: t('acct.signoutConfirm'),
            text: t('acct.signoutConfirmText'),
            confirmLabel: t('acct.signout'),
            danger: true,
            onConfirm: async () => {
              await endpoints.logout();
              await refreshState();
            },
          });
        },
      }) : null,
    ]),
  ]);
  const close = openModal({ title: t('acct.title'), body });
}

function openLocationModal() {
  const list = collapseCountries(state.locations || []);
  const qIn = el('input', { class: 'input', type: 'search', placeholder: t('loc.search') });
  const rows = el('div', { class: 'form-stack', style: 'max-height:50vh;overflow-y:auto' });
  const chosenCc = String((state.settings && state.settings.countryCode) || '').toUpperCase();

  const draw = () => {
    const q = qIn.value.trim().toLowerCase();
    rows.replaceChildren();
    const recBtn = el('button', {
      class: `loc-item ${!chosenCc ? 'is-selected' : ''}`,
      type: 'button',
      onClick: () => { close(); selectLocation({ countryCode: '', cityCode: '' }); },
    }, [
      ccBadge('REC'),
      el('span', { class: 'row-main' }, [
        el('div', { class: 'row-title', text: t('loc.auto') }),
        el('div', { class: 'row-sub', text: t('loc.fastest') }),
      ]),
    ]);
    if (!q) rows.append(recBtn);

    // No arbitrary slice: with ~33 countries a truncated pool silently
    // makes the slowest unfiltered country unselectable from this modal.
    const pool = list
      .filter((l) => !q || `${l.countryCode} ${countryName(l.countryCode)} ${l.countryName}`.toLowerCase().includes(q))
      .sort((a, b) => {
        const af = favorites.includes(a.countryCode) ? 0 : 1;
        const bf = favorites.includes(b.countryCode) ? 0 : 1;
        if (af !== bf && !q) return af - bf;
        return (a.latencyMs || 99999) - (b.latencyMs || 99999);
      });

    for (const loc of pool) {
      const name = countryName(loc.countryCode) || loc.countryName || loc.countryCode;
      rows.append(el('button', {
        class: `loc-item ${loc.countryCode === chosenCc ? 'is-selected' : ''}`,
        type: 'button',
        onClick: () => { close(); selectLocation(loc); },
      }, [
        ccBadge(loc.countryCode),
        el('span', { class: 'row-main truncate', text: name }),
        loc.latencyMs ? el('span', { class: 'loc-ms num', text: `${loc.latencyMs}ms` }) : null,
      ]));
    }
    if (!rows.children.length) rows.append(el('div', { class: 'row-sub', text: t('loc.noMatch') }));
  };
  qIn.addEventListener('input', draw);
  draw();
  const body = el('div', { class: 'form-stack' }, [qIn, rows]);
  const close = openModal({ title: t('nav.locations'), body, wide: true });
  requestAnimationFrame(() => qIn.focus());
}

function openCommandModal() {
  const qIn = el('input', { class: 'input', type: 'search', placeholder: t('cmd.ph') });
  const rows = el('div', { class: 'form-stack', style: 'max-height:46vh;overflow-y:auto' });
  const st = state.status || {};
  const connected = st.state === 'connected';
  const signedIn = !!(state.user && state.user.signedIn);
  // Signed-out users get the sign-in gate, not protected-view commands
  // that would fail with a raw server 401.
  const baseCmds = signedIn ? [
    { name: connected ? t('cta.disconnect') : t('cta.connect'), run: () => (connected ? doDisconnect() : doConnect()) },
    { name: t('nav.vpn'), run: () => navigate('vpn') },
    { name: t('nav.locations'), run: () => navigate('locations') },
    { name: t('nav.settings'), run: () => navigate('settings') },
    { name: t('nav.logs'), run: () => navigate('logs') },
    { name: t('set.diag'), run: async () => copyText(await endpoints.diagnostics(), t('set.diagCopied')) },
  ] : [
    { name: t('acct.signin'), run: () => openLoginModal() },
    { name: t('nav.vpn'), run: () => navigate('vpn') },
    { name: t('nav.locations'), run: () => navigate('locations') },
  ];
  const countries = collapseCountries(state.locations || []).map((loc) => ({
    name: `${t('nav.locations')}: ${countryName(loc.countryCode) || loc.countryName || loc.countryCode}`,
    meta: loc.latencyMs ? `${loc.latencyMs}ms` : loc.countryCode,
    run: () => selectLocation(loc),
  }));
  const draw = () => {
    const q = qIn.value.trim().toLowerCase();
    const hits = [...baseCmds, ...countries].filter((c) => !q || c.name.toLowerCase().includes(q)).slice(0, 12);
    rows.replaceChildren(...hits.map((c) => el('button', {
      class: 'row-btn',
      type: 'button',
      onClick: () => { close(); c.run(); },
    }, [
      el('span', { class: 'row-title', text: c.name }),
      c.meta ? el('span', { class: 'row-end num', text: c.meta }) : null,
    ])));
  };
  qIn.addEventListener('input', draw);
  draw();
  const close = openModal({ title: t('cmd.title'), body: el('div', { class: 'form-stack' }, [qIn, rows]), wide: true });
  requestAnimationFrame(() => qIn.focus());
}

/* ---------------- Views ---------------- */

function buildVpnView() {
  const wrap = el('div', { class: 'container is-narrow' });

  // Signed-out gate
  const signinBtn = btn(t('acct.signin'), { variant: 'primary', cls: 'cta is-primary', onClick: () => openLoginModal() });
  // Only the server-confirmed language is applied (saveSetting does that);
  // on failure revert the segment instead of flipping locally — the next
  // poll would rebuild back and discard view state.
  const langSeg = seg([['en', 'English'], ['fa', 'فارسی']], getLocale(), t('set.lang'), (v) => saveSetting({ language: v }).catch(() => segSet(langSeg, getLocale())));
  // UX-W-08: booting surface until the first poll settles.
  const bootSubEl = el('p', { class: 'hero-sub', text: t('state.booting') });
  const bootBox = el('div', { class: 'status-card', 'data-tone': 'busy', hidden: true }, [
    el('h1', { class: 'hero-title', text: 'Todnet' }),
    bootSubEl,
  ]);

  const signOutBox = el('div', { class: 'status-card', 'data-tone': 'idle', hidden: true }, [
    el('h1', { class: 'hero-title', text: 'Todnet' }),
    el('p', { class: 'hero-sub', text: t('hint.signedOut') }),
    signinBtn,
    el('div', { class: 'row-sep' }),
    el('div', { class: 'signin-foot' }, [
      el('button', { class: 'link-btn', type: 'button', text: t('acct.create'), onClick: () => endpoints.openURL('https://accounts.firefox.com/signup').catch(() => {}) }),
      langSeg,
    ]),
  ]);

  // Signed-in VPN shell
  const badgeText = el('span');
  const timerEl = el('span', { class: 'timer num' });
  const titleEl = el('h1', { class: 'hero-title' });
  const subEl = el('p', { class: 'hero-sub' });
  const exitPill = el('button', { class: 'exit-pill ltr', type: 'button', hidden: true });
  const ctaBtn = el('button', { class: 'cta is-primary', type: 'button', text: t('cta.connect') });
  const unblockBtn = el('button', { class: 'cta is-secondary', type: 'button', text: t('cta.disconnect'), hidden: true, onClick: doDisconnect });

  const statusCard = el('div', { class: 'status-card', 'data-tone': 'idle' }, [
    el('div', { class: 'status-row' }, [
      el('span', { class: 'state-badge' }, [el('span', { class: 'state-dot' }), badgeText]),
      timerEl,
    ]),
    el('div', {}, [titleEl, subEl]),
    exitPill,
    ctaBtn,
    unblockBtn,
  ]);

  const locBadge = ccBadge('REC');
  const locName = el('span', { class: 'row-title', text: t('loc.auto') });
  const locMeta = el('span', { class: 'row-end num', text: t('loc.change') });
  const locBtn = el('button', { class: 'row-btn', type: 'button', onClick: openLocationModal }, [
    locBadge,
    el('span', { class: 'row-main' }, [locName]),
    locMeta,
  ]);

  const isAndroidBoot = document.body.classList.contains('is-android') || state.platform === 'android';
  const modeSeg = seg([['proxy', isAndroidBoot ? t('mode.proxyAndroid') : t('mode.proxy')], ['tun', t('mode.tun')]], 'proxy', t('mode.label'), async (v) => {
    try { await saveSetting({ tunMode: v === 'tun' }); }
    catch {
      toast(t('set.saveFailed'), 'error');
      segSet(modeSeg, (state.settings && state.settings.tunMode) ? 'tun' : 'proxy');
    }
  });
  const modeHint = el('div', { class: 'inline-hint', hidden: true });
  const ctrlCard = el('div', { class: 'card' }, [
    locBtn,
    el('div', { class: 'row-sep' }),
    el('div', { class: 'setting-row' }, [
      el('div', { class: 'row-main' }, [el('div', { class: 'row-title', text: t('mode.label') })]),
      modeSeg,
    ]),
    modeHint,
  ]);

  const noticeBox = el('div', { class: 'notice', hidden: true });

  const downVal = el('div', { class: 'metric-val num ltr', text: '0 B/s' });
  const downTot = el('div', { class: 'metric-sub num ltr' });
  const upVal = el('div', { class: 'metric-val num ltr', text: '0 B/s' });
  const upTot = el('div', { class: 'metric-sub num ltr' });
  const quotaVal = el('div', { class: 'metric-val num', text: '—' });
  const quotaTot = el('div', { class: 'metric-sub num' });
  const metricsGrid = el('div', { class: 'metrics-grid', hidden: true }, [
    el('div', { class: 'metric-cell' }, [el('div', { class: 'metric-label', text: t('metrics.down') }), downVal, downTot]),
    el('div', { class: 'metric-cell' }, [el('div', { class: 'metric-label', text: t('metrics.up') }), upVal, upTot]),
    el('div', { class: 'metric-cell' }, [el('div', { class: 'metric-label', text: t('metrics.quota') }), quotaVal, quotaTot]),
  ]);

  const detailsDl = el('dl', { class: 'details-dl' });
  const detailsBox = el('details', { class: 'card details-box', hidden: true }, [
    el('summary', { text: `${t('details.toggle')} ▾` }),
    detailsDl,
  ]);

  const shell = el('div', { class: 'vpn-shell' }, [statusCard, ctrlCard, noticeBox, metricsGrid, detailsBox]);
  wrap.append(bootBox, signOutBox, shell);

  let modeHintKey = '';
  let noticeKey = '';
  let lastDetailsSig = '';

  const update = () => {
    const signedIn = !!(state.user && state.user.signedIn);
    // UX-W-08: booting (or unreachable-at-boot) shows the boot surface —
    // never the signed-out gate on unknown identity.
    bootBox.hidden = !booting;
    if (booting) {
      setText(bootSubEl, offline ? t('err.unreachable') : t('state.booting'));
    }
    signOutBox.hidden = signedIn || booting;
    shell.hidden = !signedIn || booting;
    if (!signedIn || booting) return;

    const st = state.status || {};
    const cfg = state.settings || {};
    const s = st.state || 'disconnected';
    const connected = s === 'connected';
    const verifying = connected && !!st.verifying;
    const exitErr = typeof st.exitError === 'string' && st.exitError.trim();
    // UX-W-01: an engine error recorded while staying Connected (e.g. a
    // protection step failed) must degrade the presentation exactly like
    // an exit-probe failure — never a green "Protected".
    const connErr = connected && typeof st.error === 'string' && !!st.error.trim();
    // SEC-W-05: direct fallback actually egressed physically this session.
    const unprotected = !!st.unprotected && (connected || s === 'connecting');
    const degraded = connected && (!!exitErr || !!connErr || unprotected);
    const busy = s === 'connecting' || s === 'disconnecting' || connectInFlight || disconnectInFlight;
    const err = s === 'error';
    const tone = st.blocked
      ? 'warn'
      : (connected ? (verifying ? 'busy' : (degraded ? 'warn' : 'ok')) : (busy ? 'busy' : (err ? 'error' : 'idle')));
    statusCard.setAttribute('data-tone', tone);

    const loc = st.location || preferredLocation(cfg, state.locations);
    const locTitle = loc ? (countryName(loc.countryCode) || loc.countryName || loc.countryCode) : t('loc.auto');

    // UX-W-04: elapsed connecting time drives the timer (instead of a
    // blank clock), the escalating hint, and the emphasised Cancel.
    const connectingElapsedMs = s === 'connecting' && st.connectingSince
      ? Math.max(0, Date.now() - new Date(st.connectingSince).getTime())
      : 0;
    const stateLabel = st.blocked
      ? t('state.blocked')
      : (verifying ? t('state.verifying')
        : (unprotected ? t('state.unprotected')
          : (s === 'connecting' && st.reconnecting ? t('state.reconnecting')
            : (degraded ? t('state.degraded') : t(`state.${s}`)))));
    // UX-W-08: offline renders last-known state as such, never as live.
    const shownLabel = offline && lastGoodAt
      ? `${stateLabel} · ${t('state.lastChecked')} ${formatDuration(Date.now() - lastGoodAt)}`
      : stateLabel;
    setText(badgeText, shownLabel);
    setText(titleEl, shownLabel);
    setText(timerEl, connected && st.connectedAt
      ? formatDuration(Date.now() - new Date(st.connectedAt).getTime())
      : (connectingElapsedMs ? formatDuration(connectingElapsedMs) : ''));

    let hint = t('hint.disconnected');
    if (s === 'connecting') {
      hint = st.reconnecting
        ? t('loc.reconnecting', { country: locTitle })
        : t('hint.connecting', { country: locTitle });
      const phaseKey = st.phase ? `hint.phase.${st.phase}` : '';
      const phaseText = phaseKey ? t(phaseKey) : '';
      if (phaseText && phaseText !== phaseKey) hint += ` · ${phaseText}`;
      if (unprotected) hint += ` · ${t('hint.unprotected')}`;
      if (connectingElapsedMs > 10000) hint += ` · ${t('hint.stillTrying')}`;
    }
    else if (connected) {
      hint = st.verifying
        ? t('hint.verifying')
        : (degraded
          ? (exitErr ? t('exit.failedText')
            : (connErr ? describeError(st.error || '').text : t('hint.unprotected')))
          : (st.mode === 'tun' ? t('hint.tun') : (state.platform === 'android' ? t('hint.proxyAndroid') : t('hint.proxy'))));
    } else if (err) hint = describeError(st.error || '').text;
    setText(subEl, hint);

    // Exit pill
    if (connected && exitErr) {
      exitPill.hidden = false;
      exitPill.className = 'exit-pill is-error';
      setText(exitPill, `${t('exit.failed')} · ${t('nav.locations')} ${chevron()}`);
      exitPill.onclick = openLocationModal;
    } else if (connected && st.exitIp) {
      exitPill.hidden = false;
      exitPill.className = 'exit-pill ltr';
      // SPD-W-08: exitLatencyMs is a full HTTPS check through the tunnel,
      // not bare edge RTT — surface a clear tooltip distinguishing it.
      exitPill.title = st.exitLatencyMs ? t('exit.checkTip') : '';
      const ms = st.exitLatencyMs ? ` · ${st.exitLatencyMs}ms` : '';
      const cc = st.exitCountry ? ` · ${st.exitCountry}` : '';
      // Middle-truncate long IPv6 exits so country/latency/Copy stay visible.
      const ip = String(st.exitIp);
      const shownIp = ip.length > 22 ? `${ip.slice(0, 10)}…${ip.slice(-9)}` : ip;
      setText(exitPill, `${shownIp}${cc}${ms} · ${t('common.copy')}`);
      exitPill.onclick = () => copyText(st.exitIp, t('common.copied'));
    } else {
      exitPill.title = '';
      exitPill.hidden = true;
    }

    // CTA button
    if (s === 'connecting') {
      ctaBtn.textContent = cancelling ? t('cta.cancelling') : t('cta.cancel');
      ctaBtn.className = 'cta is-secondary' + (connectingElapsedMs > 10000 ? ' is-urgent' : '');
      ctaBtn.disabled = cancelling || offline;
      ctaBtn.onclick = doCancel;
    } else if (connected) {
      ctaBtn.textContent = disconnectInFlight ? t('state.disconnecting') : t('cta.disconnect');
      ctaBtn.className = 'cta is-ok';
      ctaBtn.disabled = disconnectInFlight || offline;
      ctaBtn.onclick = doDisconnect;
    } else if (s === 'disconnecting' || disconnectInFlight) {
      ctaBtn.textContent = t('state.disconnecting');
      ctaBtn.className = 'cta is-secondary';
      ctaBtn.disabled = true;
      ctaBtn.onclick = null;
    } else if (connectInFlight) {
      ctaBtn.textContent = t('state.connecting');
      ctaBtn.className = 'cta is-secondary';
      ctaBtn.disabled = true;
      ctaBtn.onclick = null;
    } else {
      ctaBtn.textContent = err ? t('cta.retry') : t('cta.connect');
      ctaBtn.className = 'cta is-primary';
      ctaBtn.disabled = false;
      ctaBtn.onclick = doConnect;
    }
    // Always offer a Disconnect escape hatch when kill switch is blocking
    // outside the Connected state (e.g. Error / Disconnected after drop).
    unblockBtn.hidden = !(st.blocked && !connected && s !== 'disconnecting' && !disconnectInFlight);
    unblockBtn.disabled = disconnectInFlight;

    // Location & mode controls
    const cc = (loc && loc.countryCode) ? String(loc.countryCode).toUpperCase() : 'REC';
    setText(locBadge, cc === 'REC' ? 'AUTO' : cc);
    setText(locName, locTitle);
    setText(locMeta, loc && loc.latencyMs ? `${loc.latencyMs}ms ${chevron()}` : `${t('loc.change')} ${chevron()}`);
    const proxyBtn = modeSeg.querySelector('[data-value="proxy"]');
    if (proxyBtn) setText(proxyBtn, state.platform === 'android' ? t('mode.proxyAndroid') : t('mode.proxy'));
    segSet(modeSeg, cfg.tunMode ? 'tun' : 'proxy');

    const needAdmin = state.platform !== 'android' && !!cfg.tunMode && !state.elevated;
    const pendingSwitch = connected && (!!cfg.tunMode !== (st.mode === 'tun'));
    const mKey = needAdmin ? 'admin' : (pendingSwitch ? 'switch' : '');
    if (mKey !== modeHintKey) {
      modeHintKey = mKey;
      modeHint.hidden = !mKey;
      if (mKey === 'admin') {
        modeHint.replaceChildren(
          el('span', { text: t('mode.admin') }),
          btn(t('mode.elevate'), { size: 'sm', onClick: () => endpoints.elevate().catch((e) => toast(e.message, 'error')) }),
        );
      } else if (mKey === 'switch') {
        modeHint.replaceChildren(
          el('span', { text: t('mode.next') }),
          btn(t('mode.reconnect'), {
            size: 'sm',
            onClick: async () => {
              try { await endpoints.disconnect(); }
              catch (err) { toast((err && err.message) || t('err.generic'), 'error'); }
              doConnect();
            },
          }),
        );
      }
    }

    // Notices (only on error / blocked / offline)
    const nKey = offline ? 'offline' : (err ? `err:${st.error}` : (connErr ? `connerr:${st.error}` : (unprotected ? 'unprotected' : '')));
    if (nKey !== noticeKey) {
      noticeKey = nKey;
      noticeBox.hidden = !nKey;
      if (offline) {
        noticeBox.className = 'notice is-warn';
        noticeBox.replaceChildren(
          el('div', {}, [el('div', { class: 'notice-title', text: t('common.offline') }), el('div', { class: 'notice-text', text: t('common.offlineText') })]),
        );
      } else if (err) {
        const info = describeError(st.error || '');
        noticeBox.className = 'notice is-error';
        const actions = [];
        if (info.code === 'tun') {
          actions.push(btn(state.platform === 'android' ? t('mode.proxyAndroid') : t('mode.proxy'), {
            size: 'sm',
            onClick: async () => {
              try { await saveSetting({ tunMode: false }); }
              catch (e) { toast(e.message || t('set.saveFailed'), 'error'); return; }
              doConnect();
            },
          }));
          if (state.platform !== 'android') {
            actions.push(btn(t('mode.elevate'), { variant: 'primary', size: 'sm', onClick: () => endpoints.elevate().catch(() => {}) }));
          }
        } else if (info.code === 'quota' || info.code === 'auth') {
          // UX-W-07: quota/auth errors belong in Accounts, not Locations.
          actions.push(btn(t('acct.title'), { variant: 'primary', size: 'sm', onClick: openAccountsModal }));
          actions.push(btn(t('set.diag'), { variant: 'ghost', size: 'sm', onClick: async () => copyText(await endpoints.diagnostics(), t('set.diagCopied')) }));
        } else {
          actions.push(btn(t('nav.locations'), { size: 'sm', onClick: () => navigate('locations') }));
          actions.push(btn(t('set.diag'), { variant: 'ghost', size: 'sm', onClick: async () => copyText(await endpoints.diagnostics(), t('set.diagCopied')) }));
        }
        const errText = (info.code === 'tun' && state.platform === 'android') ? t('mode.vpnPerm') : info.text;
        noticeBox.replaceChildren(
          el('div', {}, [el('div', { class: 'notice-title', text: t('state.error') }), el('div', { class: 'notice-text', text: errText })]),
          el('div', { class: 'notice-actions' }, actions),
        );
      } else if (connErr || unprotected) {
        // UX-W-01/SEC-W-05: Connected but degraded/unprotected — warn in
        // place (never the green Protected treatment), reason visible.
        noticeBox.className = 'notice is-warn';
        noticeBox.replaceChildren(
          el('div', {}, [
            el('div', { class: 'notice-title', text: unprotected && !connErr ? t('state.unprotected') : t('state.degraded') }),
            el('div', { class: 'notice-text', text: connErr ? describeError(st.error || '').text : t('hint.unprotected') }),
          ]),
          el('div', { class: 'notice-actions' }, [
            btn(t('set.diag'), { variant: 'ghost', size: 'sm', onClick: async () => copyText(await endpoints.diagnostics(), t('set.diagCopied')) }),
          ]),
        );
      }
    }

    // Telemetry strip (only when connected!)
    metricsGrid.hidden = !connected;
    detailsBox.hidden = !connected;
    if (connected) {
      setText(downVal, `${formatBytes(rateDown)}/s`);
      setText(downTot, t('metrics.total', { val: formatBytes(st.bytesDown || 0) }));
      setText(upVal, `${formatBytes(rateUp)}/s`);
      setText(upTot, t('metrics.total', { val: formatBytes(st.bytesUp || 0) }));
      const acc = (state.accounts || []).find((a) => a.active) || {};
      const max = Number(st.quotaMax) || Number(acc.quotaMax) || 0;
      const left = Number.isFinite(Number(st.quotaLeft)) && max > 0 ? Number(st.quotaLeft) : (Number(acc.quotaLeft) || 0);
      setText(quotaVal, max > 0 ? formatBytes(left) : '—');
      // UX-W-11: flag low quota (<10% remaining) visually before the user hits 0.
      const lowQuota = max > 0 && left / max < 0.1;
      quotaVal.style.color = lowQuota ? 'var(--danger)' : '';
      setText(quotaTot, max > 0 ? t('metrics.of', { total: formatBytes(max) }) : '');

      const rows = [
        st.transport && [t('details.protocol'), st.transport.toUpperCase()],
        st.location && [t('details.server'), st.location.host],
        [t('details.mode'), st.mode === 'tun' ? t('mode.tun') : (state.platform === 'android' ? t('mode.proxyAndroid') : t('mode.proxy'))],
        [t('details.kill'), (typeof st.killSwitch === 'boolean' ? st.killSwitch : cfg.killSwitch) ? t('common.on') : t('common.off')],
        ...(st.routeEvents || []).slice(0, 2).map((r) => [t('details.route'), `${r.route} · ${r.target}`]),
      ].filter(Boolean);
      const detailsSig = JSON.stringify(rows);
      if (detailsSig !== lastDetailsSig) {
        lastDetailsSig = detailsSig;
        detailsDl.replaceChildren(...rows.flatMap(([k, v]) => [el('dt', { text: k }), el('dd', { class: 'ltr', text: v })]));
      }
    }
  };

  // RES-W-02: the session clock renders from the 1 Hz state poll (update()
  // above sets timerEl from status.connectedAt) — the former second 1 s
  // interval only duplicated it.

  return { root: wrap, update, dispose: () => {} };
}

function buildLocationsView() {
  const wrap = el('div', { class: 'container' });
  let filter = 'all';
  let lastSig = '';
  let refreshing = false;

  const searchIn = el('input', { class: 'input', style: 'flex:1 1 200px', type: 'search', placeholder: t('loc.search') });
  const filterSeg = seg([['all', t('loc.all')], ['fav', t('loc.favs')]], 'all', t('nav.locations'), (v) => { filter = v; draw(true); });
  const loadLocations = async (force) => {
    if (refreshing) return;
    refreshing = true;
    refreshBtn.disabled = true;
    // UX-W-05: show loading state instead of rendering an empty list.
    if (!(state.locations || []).length) {
      listEl.replaceChildren(el('div', { class: 'empty-row', text: t('state.connecting') }));
    }
    try {
      const res = await endpoints.locations(force);
      if (res && Array.isArray(res.data)) state.locations = res.data;
      if (res && res.revision != null) state.locationsRevision = res.revision;
      draw(true);
    } catch (e) { if (force) toast((e && e.message) || t('loc.empty'), 'error'); }
    finally { refreshing = false; refreshBtn.disabled = false; }
  };
  const refreshBtn = btn(t('loc.refresh'), { onClick: () => loadLocations(true) });
  const listEl = el('div', { class: 'loc-list' });
  wrap.append(
    el('div', { class: 'view-head' }, [el('h1', { class: 'view-title', text: t('nav.locations') })]),
    el('div', { class: 'toolbar' }, [searchIn, filterSeg, refreshBtn]),
    listEl,
  );
  searchIn.addEventListener('input', () => draw(true));

  // UX-A-14: pull-to-refresh — a downward pull starting at the very top of
  // the viewport while Locations is showing force-refreshes the list
  // (the reflexive gesture previously did nothing and read as a hang).
  let pullStartY = null;
  wrap.addEventListener('touchstart', (e) => {
    const vp = document.querySelector('.viewport');
    pullStartY = (activeView === 'locations' && vp && vp.scrollTop <= 0 && e.touches.length === 1)
      ? e.touches[0].clientY
      : null;
  }, { passive: true });
  wrap.addEventListener('touchend', (e) => {
    if (pullStartY == null) return;
    const dy = e.changedTouches[0].clientY - pullStartY;
    pullStartY = null;
    const vp = document.querySelector('.viewport');
    if (dy > 72 && (!vp || vp.scrollTop <= 0)) loadLocations(true);
  }, { passive: true });

  const draw = (force = false) => {
    const countries = collapseCountries(state.locations || []);
    const chosenCc = String((state.settings && state.settings.countryCode) || '').toUpperCase();
    const sig = `${countries.map((c) => `${c.countryCode}:${c.latencyMs || ''}`).join(',')}|${chosenCc}|${favorites.join(',')}`;
    if (!force && sig === lastSig) return;
    lastSig = sig;

    const q = searchIn.value.trim().toLowerCase();
    listEl.replaceChildren();
    if (filter === 'all' && !q) {
      listEl.append(el('button', {
        class: `loc-item ${!chosenCc ? 'is-selected' : ''}`,
        type: 'button',
        'aria-pressed': String(!chosenCc),
        onClick: () => selectLocation({ countryCode: '', cityCode: '' }),
      }, [
        ccBadge('REC'),
        el('div', { class: 'row-main' }, [
          el('div', { class: 'row-title', text: t('loc.auto') }),
          el('div', { class: 'row-sub', text: t('loc.fastest') }),
        ]),
      ]));
    }

    const pool = countries
      .filter((l) => filter !== 'fav' || favorites.includes(l.countryCode))
      .filter((l) => !q || `${l.countryCode} ${countryName(l.countryCode)} ${l.countryName}`.toLowerCase().includes(q))
      .sort((a, b) => (a.latencyMs || 99999) - (b.latencyMs || 99999));

    for (const loc of pool) {
      const name = countryName(loc.countryCode) || loc.countryName || loc.countryCode;
      const fav = favorites.includes(loc.countryCode);
      const msCls = loc.latencyMs > 180 ? 'is-slow' : (loc.latencyMs > 90 ? 'is-mid' : '');
      // The row itself is a real button (keyboard-selectable); the star is
      // a sibling button, not nested inside it.
      const card = el('div', {
        class: `loc-item ${loc.countryCode === chosenCc ? 'is-selected' : ''}`,
      }, [
        el('button', {
          class: 'loc-main',
          type: 'button',
          'aria-label': name,
          onClick: () => selectLocation(loc),
        }, [
          ccBadge(loc.countryCode),
          el('span', { class: 'row-main' }, [
            el('span', { class: 'row-title truncate', text: name }),
            loc.latencyMs ? el('span', { class: `loc-ms num ${msCls}`, text: `${loc.latencyMs} ms` }) : null,
          ]),
        ]),
        el('button', {
          class: `star-btn ${fav ? 'is-fav' : ''}`,
          type: 'button',
          text: fav ? '★' : '☆',
          'aria-label': name,
          'aria-pressed': String(fav),
          onClick: () => toggleFav(loc.countryCode),
        }),
      ]);
      listEl.append(card);
    }
    if (!listEl.children.length) listEl.append(el('p', { class: 'row-sub', text: q ? t('loc.noMatch') : t('loc.empty') }));
  };

  return {
    root: wrap,
    update: () => draw(false),
    onEnter: () => { if (!(state.locations || []).length) loadLocations(false); },
    focusSearch: () => searchIn.focus(),
  };
}

function buildSettingsView() {
  const wrap = el('div', { class: 'container' });
  let lastSig = '';

  const save = async (patch) => {
    try { await saveSetting(patch); toast(t('set.saved'), 'ok'); }
    catch (err) {
      toast((err && err.message) || t('set.saveFailed'), 'error');
      // Controls flip optimistically; after a failed save the settings
      // signature is unchanged, so update() would early-return and leave
      // e.g. the kill-switch switch showing ON while the server has it
      // off. Force a re-render from server state.
      lastSig = '';
      update();
    }
  };

  const presetSeg = seg([
    ['balanced', t('set.preset.balanced')],
    ['strict', t('set.preset.strict')],
    ['custom', t('set.preset.custom')],
  ], 'balanced', t('set.preset'), (v) => {
    if (v === 'strict') save({ tunMode: true, killSwitch: true, directFallback: false, verifyExit: true });
    else if (v === 'balanced') save({ tunMode: false, killSwitch: false, directFallback: false, verifyExit: true });
  });
  const customBtn = presetSeg.querySelector('[data-value="custom"]');
  if (customBtn) customBtn.disabled = true;

  const autoConnect = sw(false, t('set.autoConnect'), (v) => save({ autoConnect: v }));
  const verifyExit = sw(true, t('set.verifyExit'), (v) => save({ verifyExit: v }));
  const killSwitch = sw(false, t('set.killSwitch'), (v) => save({ killSwitch: v }));
  const directFallback = sw(false, t('set.directFallback'), (v) => save({ directFallback: v }));
  const directSub = el('div', { class: 'row-sub', text: t('set.directFallbackSub') });
  const startup = sw(false, t('set.startup'), (v) => save({ launchAtStartup: v }));
  const minimized = sw(false, t('set.minimized'), (v) => save({ startMinimized: v }));
  const closeToTray = sw(true, t('set.closeToTray'), (v) => save({ closeToTray: v }));
  const sysProxy = sw(true, t('set.sysProxy'), (v) => save({ setSystemProxy: v }));

  const themeSeg = seg([['system', t('set.theme.system')], ['light', t('set.theme.light')], ['dark', t('set.theme.dark')]], 'system', t('set.theme'), (v) => save({ theme: v }));
  const langSeg = seg([['en', 'English'], ['fa', 'فارسی']], getLocale(), t('set.lang'), (v) => save({ language: v }));

  const bypassIn = el('input', { class: 'input', type: 'text', placeholder: t('set.bypassPh') });
  const bypassChips = el('div', { class: 'chips' });
  const addBypass = () => {
    // Accept pasted lists (whitespace/comma separated), validate each
    // token, and skip case-insensitive duplicates with feedback.
    const tokens = bypassIn.value.split(/[\s,]+/).map((s) => s.trim()).filter(Boolean);
    if (!tokens.length) return;
    const cur = [...((state.settings && state.settings.bypassDomains) || [])];
    const added = [];
    for (const tok of tokens) {
      if (tok.length > 253 || !/^\*?\.?[a-zA-Z0-9-]+(\.[a-zA-Z0-9-]+)+$/.test(tok)) {
        toast(t('set.bypassInvalid'), 'error');
        return;
      }
      if (cur.some((d) => d.toLowerCase() === tok.toLowerCase())) {
        toast(t('set.bypassDup'), 'error');
        continue;
      }
      cur.push(tok);
      added.push(tok);
    }
    if (added.length) save({ bypassDomains: cur });
    bypassIn.value = '';
  };
  bypassIn.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); addBypass(); } });

  // Per-app bypass: pick from the running processes. The stored value is
  // the full exe path; the engine matches it case-insensitively per flow.
  const procKey = (p) => String(p || '').replace(/\//g, '\\').toLowerCase();
  const procBase = (p) => String(p || '').split(/[\\/]/).filter(Boolean).pop() || String(p || '');
  const procChips = el('div', { class: 'chips' });
  const procSearch = el('input', { class: 'input', type: 'search', placeholder: t('set.appSearch') });
  const procList = el('div', { style: 'max-height:240px;overflow:auto;margin-top:6px' });
  const procPicker = el('div', { hidden: true, 'data-proc-picker': '', style: 'margin-top:6px' }, [procSearch, procList]);
  let procCache = [];
  const toggleProc = (path) => {
    const cur = [...((state.settings && state.settings.bypassProcesses) || [])];
    const key = procKey(path);
    const exists = cur.some((p) => procKey(p) === key);
    save({ bypassProcesses: exists ? cur.filter((p) => procKey(p) !== key) : [...cur, path] });
  };
  const renderProcList = () => {
    const q = procSearch.value.trim().toLowerCase();
    const selected = new Set((((state.settings || {}).bypassProcesses) || []).map(procKey));
    const rows = procCache.filter((p) => !q || p.name.toLowerCase().includes(q) || p.path.toLowerCase().includes(q));
    procList.replaceChildren(...rows.slice(0, 200).map((p) => {
      const isSel = selected.has(procKey(p.path));
      const toggleBtn = btn(isSel ? '✓' : '+', {
        size: 'sm',
        onClick: () => toggleProc(p.path),
      });
      toggleBtn.setAttribute('aria-label', isSel ? t('set.removeApp', { name: p.name }) : t('set.addApp', { name: p.name }));
      return el('div', { class: 'setting-row' }, [
        el('div', { class: 'row-main' }, [
          el('div', { class: 'row-title', text: `${p.name}${p.count > 1 ? ` (${p.count})` : ''}` }),
          el('div', { class: 'row-sub', text: p.path }),
        ]),
        toggleBtn,
      ]);
    }));
  };
  procSearch.addEventListener('input', renderProcList);
  const toggleProcPicker = async () => {
    procPicker.hidden = !procPicker.hidden;
    if (procPicker.hidden) return;
    try { procCache = await endpoints.processes(); }
    catch (err) { toast((err && err.message) || t('set.appsFailed'), 'error'); procCache = []; }
    renderProcList();
  };

  // CQ-W-12: no HTTP/3 option — this build is HTTP/2-only (auto == h2).
  const transportSeg = seg([['auto', t('transport.auto')], ['h2', 'HTTP/2']], 'auto', t('set.transport'), (v) => save({ transport: v }));
  const socksIn = el('input', { class: 'input input-sm num', type: 'number', min: '1', max: '65535' });
  const httpIn = el('input', { class: 'input input-sm num', type: 'number', min: '1', max: '65535' });
  const commitPorts = () => {
    const sp = Number(socksIn.value);
    const hp = Number(httpIn.value);
    if (!(Number.isInteger(sp) && Number.isInteger(hp) && sp >= 1 && hp >= 1 && sp <= 65535 && hp <= 65535 && sp !== hp)) {
      toast(t('set.portInvalid'), 'error');
      const cfg = state.settings || {};
      socksIn.value = String(cfg.socksPort || 1080);
      httpIn.value = String(cfg.httpPort || 8080);
      return;
    }
    save({ socksPort: sp, httpPort: hp });
  };
  socksIn.addEventListener('change', commitPorts);
  httpIn.addEventListener('change', commitPorts);
  const dohIn = el('input', { class: 'input mono', type: 'text', placeholder: 'mozilla.cloudflare-dns.com' });
  dohIn.addEventListener('change', () => save({ dohEndpoint: dohIn.value.trim() }));
  const saveLogs = sw(true, t('set.saveLogs'), (v) => save({ saveLogsToFile: v }));
  const verboseLogs = sw(false, t('set.verbose'), (v) => save({ verboseLogs: v }));
  const portHint = el('div', { class: 'inline-hint', hidden: true });
  const verEl = el('div', { class: 'row-sub num' });

  const row = (title, control, sub = null) => el('div', { class: 'setting-row' }, [
    el('div', { class: 'row-main' }, [el('div', { class: 'row-title', text: title }), sub]),
    control,
  ]);
  // Windows-only rows (hidden on Android via body.is-android CSS from first paint).
  const sysProxyRow = row(t('set.sysProxy'), sysProxy);
  sysProxyRow.classList.add('win-only');
  const startupRow = row(t('set.startup'), startup);
  startupRow.classList.add('win-only');
  const minimizedRow = row(t('set.minimized'), minimized);
  minimizedRow.classList.add('win-only');
  const closeToTrayRow = row(t('set.closeToTray'), closeToTray, el('div', { class: 'row-sub', text: t('set.closeToTraySub') }));
  closeToTrayRow.classList.add('win-only');
  // PLT-A-09: Android-only battery/background guidance (no exemption ask).
  const batteryRow = row(t('set.battery'), btn(t('set.batteryOpen'), {
    size: 'sm',
    onClick: () => { if (window.TodnetAndroid && window.TodnetAndroid.openBatterySettings) window.TodnetAndroid.openBatterySettings(); },
  }), el('div', { class: 'row-sub', text: t('set.batterySub') }));
  // PLT-A-13: Android-only Private DNS (DoT) hint, shown only when the
  // system setting is actually on. Strict mode's outcome is OEM-dependent
  // (fail-closed vs fallback, resolver hostname resolution through the VPN
  // DNS); this documents it in-app instead of special-casing port 853.
  // SEC-A-10/CQ-A-14 follow-up: the bridge attaches at onPageFinished,
  // which can be AFTER this view is built — read the mode lazily in
  // update() (cheap JNI) instead of snapshotting 'unknown' at build time.
  let privateDnsMode = 'unknown';
  const readPrivateDnsMode = () => {
    try {
      if (window.TodnetAndroid && window.TodnetAndroid.privateDnsMode) {
        return String(window.TodnetAndroid.privateDnsMode() || 'unknown');
      }
    } catch { /* bridge not attached yet; retry next update */ }
    return 'unknown';
  };
  const privateDnsSub = el('div', {
    class: 'row-sub',
    text: t('set.privateDnsOppSub'),
  });
  const privateDnsRow = row(t('set.privateDns'), el('span', {}), privateDnsSub);
  // Bypass controls: desktop uses route pins / owner-PID matching; Android
  // uses pinned IPs (domains) and Builder package exclusion (apps) —
  // both apply at connect time (REL-A-08).
  const bypassDomainsBlock = el('div', { class: 'win-only-block' }, [
    el('div', { class: 'row-sub', text: t('set.bypass') }),
    el('div', { class: 'toolbar', style: 'margin:6px 0 0' }, [
      el('div', { style: 'flex:1 1 auto' }, [bypassIn]),
      btn(t('set.add'), { onClick: addBypass }),
    ]),
    bypassChips,
  ]);
  // REL-A-08: on Android there is no process picker (and no per-flow
  // attribution) — apps are excluded at the Builder level by package
  // name, entered manually here and applied at (re)establish.
  const pkgIn = el('input', { class: 'input mono', type: 'text', placeholder: 'com.example.app' });
  const addPkg = () => {
    const v = pkgIn.value.trim();
    if (!/^[A-Za-z][\w]*(\.[\w]+)+$/.test(v)) { toast(t('set.pkgInvalid'), 'error'); return; }
    const cur = [...((state.settings && state.settings.bypassProcesses) || [])];
    if (!cur.some((p) => procKey(p) === procKey(v))) save({ bypassProcesses: [...cur, v] });
    pkgIn.value = '';
  };
  pkgIn.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); addPkg(); } });
  const pkgRow = el('div', { class: 'toolbar', style: 'margin:6px 0 0' }, [
    el('div', { style: 'flex:1 1 auto' }, [pkgIn]),
    btn(t('set.add'), { onClick: addPkg }),
  ]);
  const chooseAppsBtn = btn(t('set.chooseApps'), { onClick: toggleProcPicker });
  const bypassAppsBlock = el('div', { class: 'win-only-block' }, [
    el('div', { class: 'row-sub', style: 'margin-top:12px', text: t('set.bypassApps') }),
    el('div', { class: 'row-sub', text: t('set.bypassAppsHint') }),
    pkgRow,
    el('div', { class: 'toolbar', style: 'margin:6px 0 0' }, [chooseAppsBtn]),
    procPicker,
    procChips,
  ]);

  const isAndroidBoot = document.body.classList.contains('is-android') || state.platform === 'android';
  wrap.append(
    el('div', { class: 'view-head' }, [el('h1', { class: 'view-title', text: t('nav.settings') })]),
    el('div', { class: 'section-label', text: isAndroidBoot ? t('set.sec.protectionAndroid') : t('set.sec.protection') }),
    el('div', { class: 'card' }, [
      row(t('set.preset'), presetSeg),
      el('div', { class: 'row-sep' }),
      row(t('set.autoConnect'), autoConnect),
      row(t('set.verifyExit'), verifyExit),
      row(t('set.killSwitch'), killSwitch, el('div', { class: 'row-sub', text: t('set.killSwitchSub') })),
      row(t('set.directFallback'), directFallback, directSub),
      batteryRow,
      privateDnsRow,
      el('div', { class: 'row-sep' }),
      sysProxyRow,
      startupRow,
      minimizedRow,
      closeToTrayRow,
    ]),
    el('div', { class: 'section-label', text: t('set.sec.appearance') }),
    el('div', { class: 'card' }, [
      row(t('set.theme'), themeSeg),
      el('div', { class: 'row-sep' }),
      row(t('set.lang'), langSeg),
    ]),
    el('div', { class: 'section-label', text: isAndroidBoot ? t('set.sec.advancedAndroid') : t('set.sec.advanced') }),
    el('details', { class: 'card details-box' }, [
      el('summary', { text: `${t('set.transport')} · ${t('set.doh')} ▾` }),
      el('div', { class: 'win-only-block', style: 'padding:0 14px 14px' }, [
        bypassDomainsBlock,
        bypassAppsBlock,
      ]),
      el('div', { class: 'row-sep win-only-block' }),
      row(t('set.transport'), transportSeg),
      row(t('set.socks'), socksIn),
      row(t('set.http'), httpIn),
      portHint,
      row(t('set.doh'), el('div', { style: 'width:min(252px,48vw)' }, [dohIn])),
      row(t('set.saveLogs'), saveLogs),
      row(t('set.verbose'), verboseLogs),
    ]),
    el('div', { class: 'card', style: 'margin-top:12px' }, [
      el('div', { class: 'setting-row' }, [
        verEl,
        btn(t('set.diag'), {
          onClick: async () => {
            try {
              const diag = await endpoints.diagnostics();
              copyText(diag, t('set.diagCopied'));
            } catch (err) {
              toast((err && err.message) || t('err.generic'), 'error');
            }
          },
        }),
      ]),
    ]),
  );

  const update = () => {
    const cfg = state.settings || {};
    const connected = state.status && state.status.state === 'connected';
    const sig = JSON.stringify([cfg, connected, state.version, state.platform]);
    if (sig === lastSig) return;
    lastSig = sig;

    const p = cfg.tunMode && cfg.killSwitch && !cfg.directFallback && cfg.verifyExit !== false
      ? 'strict'
      : (!cfg.tunMode && !cfg.killSwitch && !cfg.directFallback && cfg.verifyExit !== false ? 'balanced' : 'custom');
    segSet(presetSeg, p);
    autoConnect.setAttribute('aria-checked', String(!!cfg.autoConnect));
    verifyExit.setAttribute('aria-checked', String(cfg.verifyExit !== false));
    killSwitch.setAttribute('aria-checked', String(!!cfg.killSwitch));
    directFallback.setAttribute('aria-checked', String(!!cfg.directFallback));
    directFallback.disabled = !!cfg.killSwitch;
    setText(directSub, cfg.killSwitch ? t('set.killBlocked') : t('set.directFallbackSub'));
    sysProxy.setAttribute('aria-checked', String(cfg.setSystemProxy !== false));
    sysProxy.disabled = !!cfg.tunMode;
    // Windows-only rows have no meaning in the Android app.
    const isAndroid = state.platform === 'android';
    sysProxyRow.hidden = isAndroid;
    startupRow.hidden = isAndroid;
    minimizedRow.hidden = isAndroid;
    closeToTrayRow.hidden = isAndroid;
    closeToTray.setAttribute('aria-checked', String(cfg.closeToTray !== false));
    // REL-A-08: domain bypass works on Android now (pinned IPs at connect);
    // per-app bypass is Builder-level package exclusion (manual entry,
    // reconnect to apply) instead of the Windows process picker.
    bypassDomainsBlock.hidden = false;
    bypassAppsBlock.hidden = false;
    pkgRow.hidden = !isAndroid;
    chooseAppsBtn.hidden = isAndroid;
    batteryRow.hidden = !isAndroid;
    privateDnsMode = readPrivateDnsMode();
    privateDnsRow.hidden = !isAndroid || (privateDnsMode !== 'strict' && privateDnsMode !== 'opportunistic');
    if (!privateDnsRow.hidden) {
      setText(privateDnsSub, privateDnsMode === 'strict' ? t('set.privateDnsStrictSub') : t('set.privateDnsOppSub'));
    }
    startup.setAttribute('aria-checked', String(!!cfg.launchAtStartup));
    minimized.setAttribute('aria-checked', String(!!cfg.startMinimized));

    segSet(themeSeg, cfg.theme || 'system');
    segSet(langSeg, cfg.language || 'en');
    segSet(transportSeg, cfg.transport || 'auto');
    if (document.activeElement !== socksIn) socksIn.value = String(cfg.socksPort || 1080);
    if (document.activeElement !== httpIn) httpIn.value = String(cfg.httpPort || 8080);
    socksIn.disabled = connected;
    httpIn.disabled = connected;
    portHint.hidden = !connected;
    if (connected) {
      portHint.replaceChildren(
        el('span', { text: t('set.portLocked') }),
        btn(t('set.disconnect'), { size: 'sm', onClick: doDisconnect }),
      );
    }
    if (document.activeElement !== dohIn) dohIn.value = cfg.dohEndpoint || '';
    saveLogs.setAttribute('aria-checked', String(cfg.saveLogsToFile !== false));
    verboseLogs.setAttribute('aria-checked', String(!!cfg.verboseLogs));

    const domains = Array.isArray(cfg.bypassDomains) ? cfg.bypassDomains : [];
    bypassChips.replaceChildren(...domains.map((d) => {
      const removeBtn = el('button', {
        type: 'button',
        text: '×',
        onClick: () => save({ bypassDomains: domains.filter((x) => x !== d) }),
      });
      removeBtn.setAttribute('aria-label', t('acct.remove', { email: d }));
      return el('span', { class: 'chip' }, [el('span', { text: d }), removeBtn]);
    }));

    const apps = Array.isArray(cfg.bypassProcesses) ? cfg.bypassProcesses : [];
    procChips.replaceChildren(...apps.map((p) => {
      const removeBtn = el('button', {
        type: 'button',
        text: '×',
        onClick: () => save({ bypassProcesses: apps.filter((x) => procKey(x) !== procKey(p)) }),
      });
      removeBtn.setAttribute('aria-label', t('set.removeApp', { name: procBase(p) }));
      const label = el('span', { text: procBase(p) });
      label.title = p;
      return el('span', { class: 'chip' }, [label, removeBtn]);
    }));
    if (!procPicker.hidden) renderProcList();

    setText(verEl, `${state.version || ''} · ${state.platform || ''}`);
  };

  return { root: wrap, update };
}

function buildLogsView() {
  const wrap = el('div', { class: 'container is-wide' });
  let records = [];
  let seq = 0;
  let lvl = 'ALL';
  let follow = true;
  let timer = 0;

  const summary = el('div', { class: 'notice', style: 'margin-bottom:10px', hidden: true });
  const searchIn = el('input', { class: 'input', style: 'flex:1 1 180px', type: 'search', placeholder: t('logs.filter') });
  const lvlSeg = seg([['ALL', t('logs.all')], ['INFO', 'Info'], ['DEBUG', 'Debug'], ['WARN', 'Warn'], ['ERROR', 'Error']], 'ALL', t('logs.level'), (v) => { lvl = v; rebuild(); });
  const followBtn = btn(t('logs.follow'), { variant: 'primary', size: 'sm', onClick: () => { follow = !follow; syncFollowBtns(); if (follow) box.scrollTop = box.scrollHeight; } });
  const jumpBtn = btn(t('logs.jump'), { size: 'sm', onClick: () => { follow = true; syncFollowBtns(); box.scrollTop = box.scrollHeight; } });
  jumpBtn.hidden = true;
  const undoBtn = btn(t('logs.undo'), { size: 'sm', onClick: undoClear });
  undoBtn.hidden = true;
  const box = el('div', { class: 'logs-box' });
  // Scrolling up pauses follow (previously every poll yanked the reader
  // back to the bottom); Jump returns to the live tail.
  box.addEventListener('scroll', () => {
    if (!follow) return;
    const nearBottom = box.scrollTop + box.clientHeight >= box.scrollHeight - 8;
    if (!nearBottom) {
      follow = false;
      syncFollowBtns();
    }
  }, { passive: true });
  function syncFollowBtns() {
    followBtn.className = `btn is-sm ${follow ? 'is-primary' : ''}`;
    jumpBtn.hidden = follow;
  }
  let clearedStash = null;
  function undoClear() {
    if (!clearedStash) return;
    records = [...clearedStash.records, ...records];
    clearedStash = null;
    undoBtn.hidden = true;
    rebuild();
  }

  // SEC-A-08: bulk clipboard arming shows its scope — the label carries the
  // filtered row count (the copy itself only takes visibleRecords()).
  const copyBtn = btn(t('common.copy'), {
    size: 'sm',
    onClick: () => copyText(visibleRecords().map((r) => `${r.entry.time} ${r.entry.level} ${r.entry.message}`).join('\n'), t('common.copied')),
  });
  function syncCopyBtn() {
    const n = visibleRecords().length;
    copyBtn.textContent = `${t('common.copy')} (${n})`;
    copyBtn.disabled = n === 0;
  }

  wrap.append(
    el('div', { class: 'view-head' }, [el('h1', { class: 'view-title', text: t('nav.logs') })]),
    summary,
    el('div', { class: 'toolbar logs-toolbar' }, [
      lvlSeg,
      searchIn,
      followBtn,
      jumpBtn,
      undoBtn,
      copyBtn,
      btn(t('logs.clear'), {
        variant: 'ghost',
        size: 'sm',
        onClick: () => {
          if (!records.length) return;
          clearedStash = { records };
          records = [];
          undoBtn.hidden = false;
          rebuild();
          toast(t('logs.cleared'));
        },
      }),
    ]),
    box,
  );
  searchIn.addEventListener('input', rebuild);

  function renderSummary() {
    const st = state.status || {};
    const errRec = [...records].reverse().find((r) => String(r.entry.level).toUpperCase() === 'ERROR');
    // Expected sinkhole refusals are not warnings worth alarming about.
    const warnRec = [...records].reverse().find(
      (r) => String(r.entry.level).toUpperCase() === 'WARN'
        && !String(r.entry.message).includes('(sinkhole)'),
    );
    if (st.state === 'error' || errRec) {
      const msg = (st.error || (errRec && errRec.entry.message) || '');
      const info = describeError(msg);
      summary.hidden = false;
      summary.className = 'notice is-error';
      const tunIssueText = state.platform === 'android' ? t('mode.vpnPerm') : t('logs.tunIssue');
      summary.replaceChildren(
        el('div', {}, [el('div', { class: 'notice-title', text: t('logs.issueTitle') }), el('div', { class: 'notice-text', text: info.code === 'tun' ? tunIssueText : (info.code === 'quic' ? t('logs.quicIssue') : info.text) })]),
        btn(t('set.diag'), { size: 'sm', onClick: async () => copyText(await endpoints.diagnostics(), t('set.diagCopied')) }),
      );
    } else if (warnRec) {
      summary.hidden = false;
      summary.className = 'notice is-warn';
      summary.replaceChildren(
        el('div', {}, [el('div', { class: 'notice-title', text: t('logs.warnTitle') }), el('div', { class: 'notice-text', text: t('logs.warnText') })]),
        btn(t('set.diag'), { size: 'sm', onClick: async () => copyText(await endpoints.diagnostics(), t('set.diagCopied')) }),
      );
    } else {
      summary.hidden = true;
    }
  }

  function visibleRecords() {
    const q = searchIn.value.trim().toLowerCase();
    return records.filter((r) => (lvl === 'ALL' || String(r.entry.level).toUpperCase() === lvl) && (!q || `${r.entry.level} ${r.entry.message}`.toLowerCase().includes(q)));
  }

  function renderRow(r) {
    const l = String(r.entry.level || 'INFO').toUpperCase();
    const tm = String(r.entry.time || '').slice(11, 19) || '--:--:--';
    return el('div', { class: 'log-row' }, [
      el('span', { class: 'log-t', text: tm }),
      el('span', { class: `log-lvl ${l}`, text: l }),
      el('span', { class: 'log-msg', text: r.entry.message }),
    ]);
  }

  function rebuild() {
    const list = visibleRecords();
    box.replaceChildren(...(list.length ? list.map(renderRow) : [el('div', { class: 'row-sub', style: 'padding:12px', text: t('logs.empty') })]));
    if (follow) box.scrollTop = box.scrollHeight;
    syncCopyBtn();
    renderSummary();
  }

  async function poll() {
    if (document.hidden) return;
    try {
      const res = await endpoints.logs(seq);
      const list = (res && Array.isArray(res.logs)) ? res.logs : [];
      if (!list.length) return;
      const fresh = [];
      for (const r of list) {
        if (r && r.entry) {
          records.push(r);
          fresh.push(r);
        }
        if (r && Number.isFinite(r.seq) && r.seq > seq) seq = r.seq;
      }
      let trimmed = false;
      if (records.length > 1000) {
        records = records.slice(-1000);
        trimmed = true;
      }
      if (trimmed) {
        // The retained window moved; a full rebuild is the only correct
        // way to drop the evicted rows from the DOM.
        rebuild();
        return;
      }
      // Append-only otherwise: replacing every row on each poll destroyed
      // text selection and scroll position. Empty-placeholder is dropped
      // when the first real row arrives.
      const q = searchIn.value.trim().toLowerCase();
      const additions = fresh.filter((r) => (lvl === 'ALL' || String(r.entry.level).toUpperCase() === lvl) && (!q || `${r.entry.level} ${r.entry.message}`.toLowerCase().includes(q)));
      if (additions.length) {
        if (box.firstElementChild && box.firstElementChild.classList.contains('row-sub')) box.firstElementChild.remove();
        box.append(...additions.map(renderRow));
        while (box.children.length > 1000) box.firstElementChild.remove();
        if (follow) box.scrollTop = box.scrollHeight;
      }
      syncCopyBtn();
      renderSummary();
    } catch { /* ignore */ }
  }

  return {
    root: wrap,
    update: renderSummary,
    onEnter: () => { poll(); if (!timer) timer = setInterval(poll, 1500); },
    onLeave: () => { clearInterval(timer); timer = 0; },
    focusSearch: () => searchIn.focus(),
  };
}

/* ---------------- navigation, window chrome & boot ---------------- */

let bannerKey = '';

function renderBanner() {
  const host = document.getElementById('bannerHost');
  if (!host) return;
  const st = state.status || {};
  let key = '';
  let text = '';
  let isError = false;
  if (st.blocked) {
    key = 'blocked';
    text = t('banner.blocked');
  } else if (st.ipv6Unprotected) {
    key = 'ipv6';
    text = t('banner.ipv6');
  } else if (state.settingsError) {
    key = 'settingsError';
    text = t('banner.settingsError', { error: state.settingsError });
    isError = true;
  } else if (offline) {
    key = 'offline';
    text = `${t('common.offline')} — ${t('common.offlineText')}`;
  }
  if (key !== bannerKey) {
    bannerKey = key;
    host.hidden = !key;
    host.className = `banner ${isError ? 'is-error' : ''}`.trim();
    host.textContent = text;
  }
}

function updateTopbar() {
  const tabOrder = ['vpn', 'locations', 'settings', 'logs'];
  const activeIdx = Math.max(0, tabOrder.indexOf(activeView));
  const indicator = document.getElementById('tabsIndicator');
  if (indicator) {
    const dir = document.documentElement.dir === 'rtl' ? -1 : 1;
    indicator.style.transform = `translateX(${dir * activeIdx * 100}%)`;
  }
  const signedIn = !!(state.user && state.user.signedIn);
  const tabs = document.querySelectorAll('#navTabs .tab');
  for (const b of tabs) {
    const label = b.querySelector('.tab-label');
    setText(label || b, t(`nav.${b.dataset.view}`));
    const isActive = b.dataset.view === activeView;
    b.classList.toggle('is-active', isActive);
    if (isActive) b.setAttribute('aria-current', 'page');
    else b.removeAttribute('aria-current');
    // UX-W-15: protected tabs are visibly locked while signed out (a click
    // explains itself via navigate() instead of silently bouncing).
    const locked = !signedIn && (b.dataset.view === 'settings' || b.dataset.view === 'logs');
    b.classList.toggle('is-locked', locked);
    if (locked) b.setAttribute('aria-disabled', 'true');
    else b.removeAttribute('aria-disabled');
  }
  const nav = document.getElementById('navTabs');
  if (nav) nav.setAttribute('aria-label', t('win.views'));
  const cmdBtn = document.getElementById('cmdBtn');
  if (cmdBtn) cmdBtn.setAttribute('aria-label', t('win.commands'));
  const dot = document.getElementById('brandDot');
  const s = (state.status && state.status.state) || 'disconnected';
  // Blocked must never read as a green "protected" dot.
  if (dot) dot.dataset.tone = (state.status && state.status.blocked) ? 'warn' : (s === 'connected' ? 'ok' : (s === 'connecting' || s === 'disconnecting' ? 'busy' : (s === 'error' ? 'error' : 'idle')));

  const acct = document.getElementById('acctBtn');
  // With bottom navigation on phone widths there is room for a truncated
  // email address in the top bar (full menu stays on tap).
  const narrow = window.innerWidth < 360;
  const acctLabel = signedIn
    ? (narrow ? String(state.user.email || '?').charAt(0).toUpperCase()
              : (state.user.email || t('acct.title')))
    : t('cta.signin');
  setText(acct, acctLabel);
  acct.onclick = () => (signedIn ? openAccountModal() : openLoginModal());

  const maxBtn = document.getElementById('tbMax');
  if (maxBtn) {
    maxBtn.textContent = state.maximized ? '❐' : '□';
    maxBtn.setAttribute('aria-label', state.maximized ? t('win.restore') : t('win.maximize'));
  }
  const minBtn = document.getElementById('tbMin');
  if (minBtn) minBtn.setAttribute('aria-label', t('win.minimize'));
  const closeBtnEl = document.getElementById('tbClose');
  if (closeBtnEl) closeBtnEl.setAttribute('aria-label', t('win.close'));

  renderBanner();
}

function mountAllViews() {
  if (views.logs && views.logs.onLeave) views.logs.onLeave();
  for (const v of Object.values(views)) {
    if (v && v.dispose) v.dispose();
  }
  views = {
    vpn: buildVpnView(),
    locations: buildLocationsView(),
    settings: buildSettingsView(),
    logs: buildLogsView(),
  };
}

/** Signed-out users may only reach the sign-in gate and Locations. */
function gateView(name) {
  const signedIn = !!(state.user && state.user.signedIn);
  if (signedIn) return name;
  return name === 'locations' ? 'locations' : 'vpn';
}

let navFromKeyboard = false;
let hasMountedView = false;

function showView(name) {
  const order = ['vpn', 'locations', 'settings', 'logs'];
  const prevName = activeView;
  const prev = views[prevName];
  const next = gateView(views[name] ? name : 'vpn');
  if (prev && prev.onLeave && prevName !== next) prev.onLeave();
  activeView = next;
  const vp = document.getElementById('viewport');
  const nextRoot = views[activeView].root;
  vp.replaceChildren(nextRoot);
  if (views[activeView].onEnter) views[activeView].onEnter();
  views[activeView].update();
  updateTopbar();

  // Crisp, zero-flash tab transition: pause the flag canvas briefly so
  // the GPU isn't re-blurring a live 30fps canvas while switching views.
  const reduced = window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  if (hasMountedView && prevName !== next && !navFromKeyboard && !reduced && typeof nextRoot.animate === 'function') {
    pauseFlagTemporarily(220);
    const isAndroid = document.body.classList.contains('is-android');
    const fromIdx = order.indexOf(prevName);
    const toIdx = order.indexOf(next);
    const rtl = document.documentElement.dir === 'rtl' ? -1 : 1;
    const dir = toIdx > fromIdx ? 1 : -1;
    const frames = isAndroid
      ? [{ opacity: 0.45 }, { opacity: 1 }]
      : [
          { opacity: 0.4, transform: `translate3d(${dir * rtl * 12}px, 0, 0)` },
          { opacity: 1, transform: 'translate3d(0, 0, 0)' },
        ];
    nextRoot.animate(frames, {
      duration: isAndroid ? 150 : 180,
      easing: 'cubic-bezier(0.23, 1, 0.32, 1)',
      fill: 'none',
    });
  }
  navFromKeyboard = false;
  hasMountedView = true;
}

function navigate(name) {
  // UX-W-15: a gated attempt explains itself instead of silently bouncing
  // back to the VPN view (the gate itself still applies).
  if (views[name] && gateView(name) !== name) {
    toast(t('nav.signinRequired'));
  }
  const next = gateView(views[name] ? name : 'vpn');
  // Push a history entry (not replaceState) so Back/Forward move between
  // views; the hashchange handler below applies the change.
  if (`#/${next}` !== location.hash) location.hash = `/${next}`;
  else showView(next);
}

function syncViews() {
  if (views[activeView]) views[activeView].update();
}

function wireNativeWindow() {
  const bar = document.getElementById('topbar');
  let dragOrigin = null;
  const isInteractive = (elTarget) => !!elTarget.closest('button, input, .tabs');

  bar.addEventListener('mousedown', (e) => {
    if (e.button === 0 && !isInteractive(e.target)) dragOrigin = { x: e.screenX, y: e.screenY };
  });
  window.addEventListener('mousemove', (e) => {
    if (!dragOrigin) return;
    if ((e.buttons & 1) === 0) { dragOrigin = null; return; }
    if (Math.abs(e.screenX - dragOrigin.x) >= 5 || Math.abs(e.screenY - dragOrigin.y) >= 5) {
      dragOrigin = null;
      endpoints.windowAction('drag').catch(() => {});
    }
  }, { passive: true });
  window.addEventListener('mouseup', () => { dragOrigin = null; });
  bar.addEventListener('dblclick', (e) => {
    if (!isInteractive(e.target)) endpoints.windowAction('toggle-maximize').then((r) => {
      if (r && typeof r.maximized === 'boolean') { state.maximized = r.maximized; updateTopbar(); }
    }).catch(() => {});
  });

  document.getElementById('tbMin')?.addEventListener('click', () => endpoints.windowAction('minimize').catch(() => {}));
  document.getElementById('tbMax')?.addEventListener('click', () => endpoints.windowAction('toggle-maximize').then((r) => {
    if (r && typeof r.maximized === 'boolean') { state.maximized = r.maximized; updateTopbar(); }
  }).catch(() => {}));
  document.getElementById('tbClose')?.addEventListener('click', () => {
    try {
      if (localStorage.getItem(TRAY_KEY) !== '1') {
        localStorage.setItem(TRAY_KEY, '1');
        if (state.platform !== 'android') {
    endpoints.trayNotice(t('common.trayTitle'), t('common.trayText')).catch(() => {});
  }
      }
    } catch { /* ignore */ }
    endpoints.windowAction('close').catch(() => {});
  });

  // Edge resize handles for borderless window.
  const border = 6;
  // The right-edge zone overlaps the vertical scrollbar of scrollable
  // panes: a mousedown there must scroll, not start a resize. (True native
  // WM_NCHITTEST can't help here — the WebView child window eats the hit
  // test before the top-level subclass proc ever sees it.)
  const overScrollbar = (e) => {
    let node = e.target;
    for (let i = 0; node && i < 8; i++) {
      if (node.scrollHeight > node.clientHeight + 4) {
        const rect = node.getBoundingClientRect();
        if (e.clientX >= rect.right - 16 && e.clientX <= rect.right) return true;
      }
      node = node.parentElement;
    }
    return false;
  };
  const edgeAt = (e) => {
    if (overScrollbar(e)) return '';
    if (state.maximized) return '';
    const l = e.clientX < border, r = e.clientX >= innerWidth - border;
    const tp = e.clientY < border, b = e.clientY >= innerHeight - border;
    return tp && l ? 'top-left' : tp && r ? 'top-right' : b && l ? 'bottom-left' : b && r ? 'bottom-right'
      : l ? 'left' : r ? 'right' : tp ? 'top' : b ? 'bottom' : '';
  };
  const cursors = { left: 'ew-resize', right: 'ew-resize', top: 'ns-resize', bottom: 'ns-resize', 'top-left': 'nwse-resize', 'bottom-right': 'nwse-resize', 'top-right': 'nesw-resize', 'bottom-left': 'nesw-resize' };
  window.addEventListener('mousemove', (e) => {
    document.documentElement.style.cursor = cursors[edgeAt(e)] || '';
  }, { passive: true });
  window.addEventListener('mousedown', (e) => {
    const edge = e.button === 0 ? edgeAt(e) : '';
    if (edge) { e.stopPropagation(); endpoints.windowAction('resize', { edge }).catch(() => {}); }
  }, true);
}

function boot() {
  try { applyTheme(localStorage.getItem(THEME_KEY) || 'system'); } catch { /* ignore */ }
  try { setLocale(localStorage.getItem(LANG_KEY) || 'en'); } catch { setLocale('en'); }

  mountAllViews();
  showView(readViewFromHash());

  document.getElementById('navTabs').addEventListener('click', (e) => {
    const b = e.target.closest('.tab');
    if (b) {
      haptic();
      navigate(b.dataset.view);
    }
  });
  document.getElementById('brandBtn').addEventListener('click', () => navigate('vpn'));
  document.getElementById('cmdBtn').addEventListener('click', openCommandModal);

  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && modalStack.length) {
      e.preventDefault();
      modalStack[modalStack.length - 1].close();
      return;
    }
    if (modalStack.length) return;
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') { e.preventDefault(); openCommandModal(); }
    else if ((e.ctrlKey || e.metaKey) && ['1', '2', '3', '4'].includes(e.key)) {
      const target = e.target;
      if (target instanceof Element && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA')) return;
      e.preventDefault();
      navFromKeyboard = true;
      navigate(['vpn', 'locations', 'settings', 'logs'][Number(e.key) - 1]);
    } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f') {
      const target = e.target;
      if (target instanceof Element && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable)) return;
      e.preventDefault();
      if (activeView === 'locations' || activeView === 'logs') views[activeView].focusSearch();
      else { navigate('locations'); requestAnimationFrame(() => views.locations.focusSearch()); }
    }
  });

  window.addEventListener('hashchange', () => {
    const next = gateView(readViewFromHash());
    if (next !== activeView) showView(next);
  });
  window.addEventListener('resize', () => updateTopbar());

  if (!document.body.classList.contains('is-android')) {
    wireNativeWindow();
  }
  endpoints.ready().catch(() => {});
  refreshState();
  setInterval(() => { if (!document.hidden) refreshState(); }, 1000);
}

boot();
