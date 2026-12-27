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

// LP-A-05 / MO-A-02: hide the Android bottom tab bar only while the soft
// keyboard (IME) is actually open, driven by visualViewport instead of raw
// focus so hardware keyboards keep the bar. A 60ms focusout grace prevents
// flicker when moving between fields (e.g. Email -> Password).
const IME_THRESHOLD = 120;
const IME_GRACE_MS = 60;
let editableFocused = false;
let imeGraceTimer = 0;
let imeBaseHeight = window.innerHeight || 0;
let imeWasOpen = false;
let focusRevealTimer = 0;

function isEditableNode(node) {
  return !!(node && node.matches && node.matches('input, textarea, [contenteditable]'));
}

function syncImeOpen() {
  const vv = window.visualViewport;
  const zoomed = !!(vv && vv.scale > 1.01);
  const visible = vv && !zoomed ? Math.min(window.innerHeight, vv.height) : window.innerHeight;
  // visualViewport may shrink while innerHeight stays (visual-viewport IME),
  // or innerHeight itself shrinks under adjustResize; detect both.
  const gap = vv && !zoomed ? Math.max(0, window.innerHeight - vv.height) : 0;
  const shrunk = imeBaseHeight > 0 && imeBaseHeight - visible > IME_THRESHOLD;
  const open = gap > IME_THRESHOLD || (editableFocused && shrunk);
  const wasOpen = imeWasOpen;
  imeWasOpen = open;
  document.body.classList.toggle('ime-open', open);
  if (open && !wasOpen && isEditableNode(document.activeElement)) {
    revealFocusedField(document.activeElement, 120);
  }
  if (!open) imeBaseHeight = window.innerHeight || visible;
}

function revealFocusedField(target, delay = 250) {
  clearTimeout(focusRevealTimer);
  if (!target || !target.closest || !target.closest('.modal, #viewport')) return;
  focusRevealTimer = setTimeout(() => {
    if (!target.isConnected || document.activeElement !== target) return;
    // Hardware keyboards keep layout; only reveal when the IME is open.
    if (!document.body.classList.contains('ime-open')) return;
    const reduced = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
    target.scrollIntoView({ block: 'center', behavior: reduced ? 'auto' : 'smooth' });
  }, delay);
}

document.addEventListener('focusin', (e) => {
  const target = e.target;
  if (!isEditableNode(target)) return;
  clearTimeout(imeGraceTimer);
  editableFocused = true;
  document.body.classList.add('input-focused');
  syncImeOpen();
  revealFocusedField(target);
});
document.addEventListener('focusout', (e) => {
  const next = e.relatedTarget;
  if (isEditableNode(next)) return;
  clearTimeout(imeGraceTimer);
  imeGraceTimer = setTimeout(() => {
    if (isEditableNode(document.activeElement)) return;
    editableFocused = false;
    document.body.classList.remove('input-focused');
    syncImeOpen();
  }, IME_GRACE_MS);
});
if (window.visualViewport) {
  window.visualViewport.addEventListener('resize', syncImeOpen);
}
window.addEventListener('resize', syncImeOpen);

// UI-39 (VD-W-09): inline stroke-SVG icon family (matches .tab-icon).
// Direction-aware chevron (mirrored in RTL locales like fa).
const SVG_NS = 'http://www.w3.org/2000/svg';
function iconSvg(paths, size = 14, viewBox = '0 0 24 24') {
  const svg = document.createElementNS(SVG_NS, 'svg');
  svg.setAttribute('viewBox', viewBox);
  svg.setAttribute('width', String(size));
  svg.setAttribute('height', String(size));
  svg.setAttribute('fill', 'none');
  svg.setAttribute('stroke', 'currentColor');
  svg.setAttribute('stroke-width', '1.75');
  svg.setAttribute('stroke-linecap', 'round');
  svg.setAttribute('stroke-linejoin', 'round');
  svg.setAttribute('aria-hidden', 'true');
  for (const d of [].concat(paths)) {
    const p = document.createElementNS(SVG_NS, 'path');
    p.setAttribute('d', d);
    svg.append(p);
  }
  return svg;
}
const closeIcon = (size = 14) => iconSvg('M5 5l14 14M19 5L5 19', size);
const chevronIcon = (size = 13) => iconSvg(
  document.documentElement.dir === 'rtl' ? 'M14.5 5.5L8 12l6.5 6.5' : 'M9.5 5.5L16 12l-6.5 6.5', size);
const disclosureIcon = (size = 13) => iconSvg('M6 9.5l6 6 6-6', size);
function starIcon(fav) {
  const svg = iconSvg('M12 3.5l2.6 5.4 5.9.8-4.3 4.1 1 5.9L12 16.9l-5.2 2.8 1-5.9L3.5 9.7l5.9-.8z', 16);
  if (fav) svg.setAttribute('fill', 'currentColor');
  return svg;
}
// UI-55 (LP-A-08): eye / eye-off icons for the password visibility toggle.
function eyeIcon(show) {
  const paths = [
    'M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z',
    'M15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0z',
  ];
  if (!show) paths.push('M4 4l16 16');
  return iconSvg(paths, 18);
}
// Geometric fox-head brand mark (matches the topbar inline copy in index.html).
function foxMark(size = 18) {
  const svg = iconSvg([
    'M6 4l5 4.5h10L26 4l2 9.5c0 7-5.5 12-12 14.5C10.5 25.5 5 20.5 5 13.5z',
    'M9.5 7.8L12 11M22.5 7.8L20 11',
    'M11 16.5h.01M21 16.5h.01',
    'M13.8 21.2h4.4L16 24z',
  ], size, '0 0 32 32');
  svg.setAttribute('class', 'brand-mark');
  return svg;
}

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

function segTabStop(wrap, preferred = null) {
  const buttons = [...wrap.children];
  const active = preferred || buttons.find((b) => b.getAttribute('aria-pressed') === 'true' && !b.disabled) || buttons.find((b) => !b.disabled);
  for (const b of buttons) b.tabIndex = b === active ? 0 : -1;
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
        segTabStop(wrap, b);
        onChange(val);
      },
    });
    wrap.append(b);
  }
  segTabStop(wrap);
  // A11Y-W-07: roving focus with mirrored horizontal arrows in RTL.
  wrap.addEventListener('keydown', (e) => {
    if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(e.key)) return;
    const items = [...wrap.children].filter((b) => !b.disabled);
    const current = items.indexOf(e.target.closest('button'));
    if (current < 0) return;
    e.preventDefault();
    let next = current;
    if (e.key === 'Home') next = 0;
    else if (e.key === 'End') next = items.length - 1;
    else {
      const rtl = document.documentElement.dir === 'rtl';
      const forward = rtl ? e.key === 'ArrowLeft' : e.key === 'ArrowRight';
      next = (current + (forward ? 1 : -1) + items.length) % items.length;
    }
    segTabStop(wrap, items[next]);
    items[next].focus();
  });
  return wrap;
}

function segSet(wrap, value) {
  for (const b of wrap.children) b.setAttribute('aria-pressed', String(b.dataset.value === value));
  if (!wrap.contains(document.activeElement)) segTabStop(wrap);
}

function setText(node, value) {
  if (node && node.textContent !== value) node.textContent = value;
}

// UI-09: isolate numeric+unit runs inside RTL text without forcing the whole
// block to LTR (which broke alignment in Persian metrics).
function setLtrText(node, value) {
  let bdi = node.firstElementChild;
  if (!bdi || bdi.tagName !== 'BDI') {
    node.replaceChildren();
    bdi = el('bdi', { dir: 'ltr' });
    node.append(bdi);
  }
  setText(bdi, value);
}

function setLtrTemplate(node, template, vars) {
  const sig = `${template}|${JSON.stringify(vars || {})}`;
  if (node._bidiSig === sig) return;
  node._bidiSig = sig;
  const parts = [];
  for (const token of template.split(/(\{\w+\})/)) {
    if (!token) continue;
    const m = /^\{(\w+)\}$/.exec(token);
    if (m && vars && Object.prototype.hasOwnProperty.call(vars, m[1])) {
      parts.push(el('bdi', { dir: 'ltr', text: String(vars[m[1]]) }));
    } else {
      parts.push(document.createTextNode(token));
    }
  }
  node.replaceChildren(...parts);
}

function ccBadge(code) {
  const cc = String(code || '').toUpperCase();
  return el('span', { class: 'cc-badge', 'aria-hidden': 'true', text: !cc || cc === 'REC' ? t('loc.autoBadge') : cc });
}

function haptic(kind = 'tick') {
  try {
    const bridge = androidBridge();
    if (!bridge) return;
    if (kind === 'tick') bridge.haptic?.();
    else bridge.hapticKind?.(kind);
  } catch { /* ignore */ }
}

function dismissToast(item) {
  if (!item.isConnected || item.classList.contains('is-leaving')) return;
  item.classList.add('is-leaving');
  let removed = false;
  const remove = () => { if (removed) return; removed = true; item.remove(); };
  item.addEventListener('transitionend', remove, { once: true });
  setTimeout(remove, 260); // safety fallback if transitions are interrupted
}

function toast(msg, kind = '') {
  const host = document.getElementById('toastHost');
  // UI-50 (MO-W-10): cap at 3 visible toasts, evicting the oldest.
  while (host.querySelectorAll('.toast:not(.is-leaving)').length >= 3) {
    const oldest = host.querySelector('.toast:not(.is-leaving)');
    if (!oldest) break;
    dismissToast(oldest);
  }
  const item = el('div', {
    class: `toast ${kind ? `is-${kind}` : ''}`.trim(),
    role: kind === 'error' ? 'alert' : 'status',
    text: msg,
  });
  host.append(item);
  let dismissTimer = 0;
  const schedule = (ms) => {
    clearTimeout(dismissTimer);
    dismissTimer = setTimeout(() => {
      if (document.hidden) { schedule(800); return; }
      dismissToast(item);
    }, ms);
  };
  // UI-81 (A11Y-A-11): give error toasts longer reading time (5s vs 2.4s).
  schedule(kind === 'error' ? 5000 : 2400);
  // Hovering (or a hidden tab) pauses auto-dismiss instead of losing it.
  item.addEventListener('pointerenter', () => clearTimeout(dismissTimer));
  item.addEventListener('pointerleave', () => schedule(1600));
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) clearTimeout(dismissTimer);
    else if (item.isConnected && !item.classList.contains('is-leaving')) schedule(1600);
  });
}

/* ---------------- modal system ---------------- */

const modalStack = [];
let modalSeq = 0;
let commandPaletteClose = null;

function setBackgroundInert(on) {
  // A11Y-W-05: bannerHost stays live so urgent kill-switch/offline alerts
  // still reach assistive tech while a modal is open (it has no focusable
  // controls, so focus cannot escape the dialog into it).
  for (const id of ['topbar', 'viewport']) {
    const node = document.getElementById(id);
    if (node) node.inert = on;
  }
}

function openModal({ title, body, onClose, wide = false, instant = false, cls = '' } = {}) {
  const host = document.getElementById('modalHost');
  const prevFocus = document.activeElement;
  let closing = false;
  const close = () => {
    // MO-W-01/MO-W-04: guard double-close, restore keyboard focus immediately,
    // then let the exit transition finish (instant for Ctrl+K; 120ms reduced-
    // motion fade or sheet slide/fade otherwise, 220ms safety).
    if (closing) return;
    closing = true;
    const idx = modalStack.indexOf(entry);
    if (idx >= 0) modalStack.splice(idx, 1);
    if (!modalStack.length) setBackgroundInert(false);
    syncBackCapability();
    if (onClose) onClose();
    if (prevFocus instanceof HTMLElement && prevFocus.isConnected) prevFocus.focus();
    // MO-W-04: reduced motion keeps the calm 120ms CSS fade, so only the
    // keyboard command palette's instant path removes the backdrop now.
    if (instant) {
      backdrop.remove();
      return;
    }
    backdrop.classList.add('is-closing');
    // MO-A-03: wait for the sheet slide-down (or desktop modal fade/scale),
    // with a 220ms safety timer if transitionend never fires.
    let finished = false;
    const finish = () => {
      if (finished) return;
      finished = true;
      clearTimeout(safetyTimer);
      backdrop.removeEventListener('transitionend', onEnd);
      backdrop.remove();
    };
    const onEnd = (e) => {
      if (e.target !== box) return;
      if (e.propertyName !== 'transform' && e.propertyName !== 'opacity') return;
      finish();
    };
    const safetyTimer = setTimeout(finish, 220);
    backdrop.addEventListener('transitionend', onEnd);
  };
  const closeBtn = el('button', {
    class: 'btn is-ghost is-sm modal-close',
    type: 'button',
    'aria-label': t('common.close'),
    onClick: close,
  }, [closeIcon(14)]);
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
  const backdrop = el('div', { class: `backdrop ${cls}${instant ? ' is-instant' : ''}`.trim() }, [box]);
  backdrop.addEventListener('click', (e) => { if (e.target === backdrop) close(); });
  const entry = { close };
  if (!modalStack.length) setBackgroundInert(true);
  modalStack.push(entry);
  syncBackCapability();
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
  const cancelBtn = btn(t('common.cancel'), { variant: 'ghost', onClick: () => close() });
  const body = el('div', { class: 'form-stack' }, [
    el('p', { class: 'row-sub', text }),
    el('div', { class: 'notice-actions is-end' }, [
      cancelBtn,
      confirmBtn,
    ]),
  ]);
  const close = openModal({ title, body });
  // UI-80 (A11Y-W-11): destructive confirms focus Cancel by default.
  requestAnimationFrame(() => (danger ? cancelBtn : confirmBtn).focus());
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

// A11Y-W-05: link a failing field to its alert so screen readers announce both
// the invalid state and the error text. Preserves any existing describedby
// tokens (e.g. the captcha hint).
function setFieldInvalid(input, errId, on) {
  if (!input) return;
  const ids = (input.getAttribute('aria-describedby') || '').split(/\s+/).filter(Boolean);
  const next = ids.filter((id) => id !== errId);
  if (on) {
    if (!next.includes(errId)) next.push(errId);
    input.setAttribute('aria-invalid', 'true');
  } else {
    input.removeAttribute('aria-invalid');
  }
  if (next.length) input.setAttribute('aria-describedby', next.join(' '));
  else input.removeAttribute('aria-describedby');
}

function statusErrorDetail(raw) {
  const info = describeError(raw || '');
  return (info.code === 'tun' && state.platform === 'android') ? t('mode.vpnPerm') : info.text;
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
// UI-31 (XF-W-04): previous location remembered across a live switch so a
// failed reconnect can offer a one-click rollback.
let lastLocationSwitch = null;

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

function androidBridge() {
  try {
    return window.TodnetAndroid || null;
  } catch { return null; }
}

async function copyText(text, okMsg) {
  const value = text == null ? '' : String(text);
  let ok = false;
  // XF-A-03: on Android try the native ClipboardManager bridge first; the
  // WebView Clipboard API is the fallback when the bridge is absent/fails.
  try {
    const bridge = androidBridge();
    if (bridge && typeof bridge.copyText === 'function') ok = !!bridge.copyText(value);
  } catch { ok = false; }
  if (!ok) {
    try {
      await navigator.clipboard.writeText(value);
      ok = true;
    } catch { ok = false; }
  }
  if (ok) {
    haptic('confirm');
    if (okMsg) toast(okMsg, 'ok');
  } else {
    toast(t('common.copyFailed'), 'error');
  }
  return ok;
}

function shareText(title, text) {
  try {
    const bridge = androidBridge();
    if (bridge && typeof bridge.shareText === 'function') {
      bridge.shareText(String(title || ''), text == null ? '' : String(text));
      return true;
    }
  } catch { /* fall through */ }
  toast(t('common.shareFailed'), 'error');
  return false;
}

async function copyDiagnostics() {
  try {
    const diag = await endpoints.diagnostics();
    await copyText(diag, t('set.diagCopied'));
  } catch (err) {
    toast((err && err.message) || t('err.generic'), 'error');
  }
}

async function shareDiagnostics() {
  try {
    const diag = await endpoints.diagnostics();
    shareText(t('set.diagShareTitle'), diag);
  } catch (err) {
    toast((err && err.message) || t('err.generic'), 'error');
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

// UI-09: exit-pill shows the localized country name, matching Locations.
function exitCountryLabel(status) {
  const code = String(status.exitCountryCode || '').toUpperCase();
  if (/^[A-Z]{2}$/.test(code)) return countryName(code) || status.exitCountry || code;
  const name = String(status.exitCountry || '').trim().toLowerCase();
  if (name && Array.isArray(state.locations)) {
    const hit = state.locations.find((l) => String(l.countryName || '').trim().toLowerCase() === name);
    if (hit) return countryName(hit.countryCode) || status.exitCountry || hit.countryCode;
  }
  return status.exitCountry || '';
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
    // UI-31 (XF-W-04): clear the switch-back offer once the new tunnel is
    // actually up. Ignore a stale connected poll from before disconnect
    // (same connectedAt) until a non-connected state has been observed.
    if (lastLocationSwitch) {
      const sst = state.status || {};
      if (sst.state === 'connected') {
        if (lastLocationSwitch.sawNonConnected
            || (sst.connectedAt && sst.connectedAt !== lastLocationSwitch.baseConnectedAt)) {
          lastLocationSwitch = null;
        }
      } else {
        lastLocationSwitch.sawNonConnected = true;
      }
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
    const errRaw = typeof st.error === 'string' ? st.error.trim() : '';
    // A11Y-W-05: include the error reason in the announcement key and text.
    // A connection failure must announce the actionable cause, not just
    // "Connection failed".
    const annKey = `${s}:${blocked}:${verifying}:${exitErr}:${connErr}:${reconnecting}:${!!st.unprotected}:${(s === 'error' || connErr) ? errRaw : ''}`;
    if (annKey !== lastAnnounced) {
      lastAnnounced = annKey;
      const lr = document.getElementById('liveRegion');
      if (lr && prevStatus !== undefined) {
        if (blocked) lr.textContent = t('state.blocked');
        else if (verifying) lr.textContent = t('state.verifying');
        else if (st.unprotected) lr.textContent = t('state.unprotected');
        else if (reconnecting) lr.textContent = t('state.reconnecting');
        else if (exitErr || connErr) {
          const detail = connErr ? statusErrorDetail(st.error || '') : '';
          lr.textContent = detail ? `${t('state.degraded')}: ${detail}` : t('state.degraded');
        } else if (s === 'error') {
          const detail = statusErrorDetail(st.error || '');
          lr.textContent = detail ? `${t('state.error')}: ${detail}` : t('state.error');
        } else {
          lr.textContent = t(`state.${s}`);
        }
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

let lastCanHandleBack = null;

// UI-56 (LP-A-07): mirror Back capability to the native shell so the
// predictive-back callback registers only while Back stays in-app
// (modal open, inline picker visible, or a non-root tab). On the VPN root
// Android then shows its native back-to-home preview during the gesture.
function syncBackCapability() {
  try {
    const bridge = androidBridge();
    if (!bridge || typeof bridge.setCanHandleBack !== 'function') return;
    const picker = document.querySelector('[data-proc-picker]:not([hidden])');
    const canHandle = !!(modalStack.length || picker || activeView !== 'vpn');
    if (canHandle === lastCanHandleBack) return;
    lastCanHandleBack = canHandle;
    bridge.setCanHandleBack(canHandle);
  } catch { /* ignore */ }
}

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
    document.querySelector('[aria-controls="proc-picker"]')?.setAttribute('aria-expanded', 'false');
    syncBackCapability();
    return true;
  }
  // UI-02: Back from a non-home tab returns to VPN by *replacing* the
  // current history entry. Using navigate() here pushed a fresh #/vpn
  // entry, so a second Back popped to Settings again (infinite loop).
  if (activeView !== 'vpn') {
    history.replaceState(null, '', '#/vpn');
    showView('vpn');
    return true;
  }
  return false;
};

async function doConnect() {
  // UI-51 (MO-A-05): no optimistic buzz — confirm/reject fire on outcome.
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
    haptic('confirm');
  } catch (err) {
    if (err && err.code === 'tun-needs-admin') {
      haptic('reject');
      openTunDialog();
    } else if (err && err.message && !String(err.message).toLowerCase().includes('cancel')) {
      haptic('reject');
      toast(err.message, 'error');
    }
  } finally {
    connectInFlight = false;
    syncViews();
    refreshState();
  }
}

async function doDisconnect() {
  lastLocationSwitch = null;
  if (disconnectInFlight) return;
  disconnectInFlight = true;
  syncViews();
  try { await endpoints.disconnect(); haptic('confirm'); }
  catch (err) { haptic('reject'); toast((err && err.message) || t('err.generic'), 'error'); }
  finally {
    disconnectInFlight = false;
    syncViews();
    refreshState();
  }
}

async function doCancel() {
  cancelling = true;
  lastLocationSwitch = null;
  syncViews();
  try { await endpoints.cancel(); }
  catch (err) { toast((err && err.message) || t('err.generic'), 'error'); }
  finally {
    cancelling = false;
    refreshState();
  }
}

async function selectLocation(loc) {
  const raw = String((loc && loc.countryCode) || '').toUpperCase();
  const isRec = !raw || raw === 'REC';
  const cc = isRec ? '' : raw;
  const city = isRec ? '' : String(loc.cityCode || '');
  const prevCc = String((state.settings && state.settings.countryCode) || '').toUpperCase();
  const prevCity = String((state.settings && state.settings.cityCode) || '');
  const wasConnected = state.status && state.status.state === 'connected';
  // UI-31 (XF-W-04): re-selecting the active location while connected is a
  // no-op; never tear down the live tunnel to reconnect to the same server.
  if (wasConnected && cc === prevCc && city === prevCity) {
    navigate('vpn');
    return;
  }
  if (!isRec) {
    recent = [cc, ...recent.filter((x) => x !== cc)].slice(0, 6);
    writeList(RECENT_KEY, recent);
  }
  const baseConnectedAt = wasConnected && state.status ? (state.status.connectedAt || '') : '';
  try {
    await saveSetting({ countryCode: cc, cityCode: city });
  } catch (err) {
    haptic('reject');
    toast((err && err.message) || t('set.saveFailed'), 'error');
    return;
  }
  if (wasConnected) {
    // UI-31 (XF-W-04): remember where we came from so a failed switch can
    // offer "Switch back to {previous}" in the error notice.
    lastLocationSwitch = {
      fromCc: prevCc,
      fromCity: prevCity,
      fromLabel: prevCc ? (countryName(prevCc) || prevCc) : t('loc.auto'),
      baseConnectedAt,
      sawNonConnected: false,
    };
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
    lastLocationSwitch = null;
    navigate('vpn');
    haptic('confirm');
    toast(cc ? (countryName(cc) || loc.countryName || cc) : t('loc.auto'), 'ok');
  }
}

// UI-31 (XF-W-04): one-click rollback after a location switch failed to
// connect. Restore the previous setting, record it as recent, and reconnect.
async function switchBackLocation() {
  const sw = lastLocationSwitch;
  if (!sw) return;
  const cc = sw.fromCc;
  const city = sw.fromCity;
  const label = sw.fromLabel;
  try {
    await saveSetting({ countryCode: cc, cityCode: city });
  } catch (err) {
    haptic('reject');
    toast((err && err.message) || t('set.saveFailed'), 'error');
    return;
  }
  lastLocationSwitch = null;
  if (cc) {
    recent = [cc, ...recent.filter((x) => x !== cc)].slice(0, 6);
    writeList(RECENT_KEY, recent);
  }
  navigate('vpn');
  toast(t('loc.reconnecting', { country: label }));
  try { await endpoints.disconnect(); }
  catch (err) { toast((err && err.message) || t('err.generic'), 'error'); }
  await doConnect();
}

// UI-50 (MO-W-09): when a star button is passed, update it in place
// (focus + pop preserved) instead of rebuilding every list via syncViews.
let favSigSync = null;

function toggleFav(cc, starBtn = null) {
  const code = String(cc || '').toUpperCase();
  if (!code) return false;
  const nowFav = !favorites.includes(code);
  favorites = nowFav ? [code, ...favorites] : favorites.filter((x) => x !== code);
  writeList(FAV_KEY, favorites);
  haptic('tick');
  if (starBtn) {
    starBtn.classList.toggle('is-fav', nowFav);
    starBtn.replaceChildren(starIcon(nowFav));
    starBtn.setAttribute('aria-pressed', String(nowFav));
    starBtn.classList.remove('is-popping');
    void starBtn.offsetWidth;
    starBtn.classList.add('is-popping');
    if (favSigSync) favSigSync();
    return nowFav;
  }
  syncViews();
  return nowFav;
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
    el('div', { class: 'notice-actions is-end' }, actions),
  ]);
  const close = openModal({ title: isAndroid ? t('mode.tun') : t('mode.elevate'), body });
}

/* ---------------- auth, account & quick modals ---------------- */

function openLoginModal({ add = false, prefillEmail = '' } = {}) {
  const emailIn = el('input', { class: 'input', type: 'email', placeholder: 'name@example.com', autocomplete: 'username' });
  if (prefillEmail) emailIn.value = prefillEmail;
  const pwIn = el('input', { class: 'input', type: 'password', placeholder: '••••••••', autocomplete: 'current-password' });
  const pwToggle = el('button', {
    class: 'pw-toggle',
    type: 'button',
    'aria-label': t('acct.showPw'),
    'aria-pressed': 'false',
    onClick: () => {
      const show = pwIn.type === 'password';
      pwIn.type = show ? 'text' : 'password';
      pwToggle.replaceChildren(eyeIcon(show));
      pwToggle.setAttribute('aria-label', show ? t('acct.hidePw') : t('acct.showPw'));
      pwToggle.setAttribute('aria-pressed', String(show));
    },
  }, [eyeIcon(false)]);
  const errId = 'login-err';
  const errEl = el('div', { class: 'err-text', id: errId, role: 'alert', hidden: true });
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
      errEl.textContent = t('err.required');
      errEl.hidden = false;
      setFieldInvalid(emailIn, errId, !email);
      setFieldInvalid(pwIn, errId, !password);
      (email ? pwIn : emailIn).focus();
      return;
    }
    setFieldInvalid(emailIn, errId, false);
    setFieldInvalid(pwIn, errId, false);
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
      setFieldInvalid(emailIn, errId, true);
      setFieldInvalid(pwIn, errId, true);
    } finally {
      submitBtn.disabled = false;
    }
  });
  requestAnimationFrame(() => emailIn.focus());
}

function openCaptchaModal(email, password, image) {
  const safeImg = typeof image === 'string' && image.startsWith('data:image/') ? image : '';
  const imgEl = el('img', { class: 'captcha-img', src: safeImg, alt: t('acct.captchaAlt') });
  const seq = ++modalSeq;
  const hintId = `captcha-hint-${seq}`;
  const errId = `captcha-err-${seq}`;
  const ansIn = el('input', {
    class: 'input', type: 'text', autocomplete: 'off', enterkeyhint: 'done',
    'aria-label': t('acct.captchaTitle'), 'aria-describedby': hintId,
  });
  const errEl = el('div', { class: 'err-text', id: errId, role: 'alert', hidden: true });
  const showErr = (msg) => {
    errEl.textContent = msg;
    errEl.hidden = false;
    setFieldInvalid(ansIn, errId, true);
  };
  const clearErr = () => {
    errEl.hidden = true;
    setFieldInvalid(ansIn, errId, false);
  };
  const goBtn = btn(t('acct.captchaSubmit'), { variant: 'primary', type: 'submit', cls: 'cta is-primary' });
  const newImgBtn = btn(t('acct.captchaNewImage'), {
    variant: 'ghost',
    onClick: async () => {
      if (newImgBtn.disabled) return;
      newImgBtn.disabled = true;
      clearErr();
      try {
        // UI-06: re-request the sign-in challenge to get a fresh image.
        const res = await endpoints.login(email, password);
        if (res && res.needsCaptcha) {
          imgEl.src = typeof res.captchaImage === 'string' && res.captchaImage.startsWith('data:image/') ? res.captchaImage : '';
          ansIn.value = '';
          ansIn.focus();
        } else if (res && res.needsVerification) {
          close();
          openVerifyModal(email);
        } else {
          close();
          await refreshState();
        }
      } catch (err) {
        showErr(authErrorText(err));
      } finally {
        newImgBtn.disabled = false;
      }
    },
  });
  const browserBtn = btn(t('acct.captchaBrowser'), {
    variant: 'ghost',
    onClick: () => endpoints.openURL('https://accounts.firefox.com/signin').catch(() => {
      showErr(t('err.generic'));
    }),
  });
  const form = el('form', { class: 'form-stack' }, [
    el('p', { class: 'row-sub', id: hintId, text: t('acct.captchaHint') }),
    imgEl,
    ansIn,
    errEl,
    goBtn,
    el('div', { class: 'link-row' }, [newImgBtn, browserBtn]),
  ]);
  const close = openModal({ title: t('acct.captchaTitle'), body: form });
  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    const answer = ansIn.value.trim();
    if (!answer) {
      showErr(t('err.captchaRequired'));
      ansIn.focus();
      return;
    }
    clearErr();
    goBtn.disabled = true;
    try {
      const res = await endpoints.loginCaptcha(email, password, answer);
      if (res && res.needsCaptcha) {
        imgEl.src = typeof res.captchaImage === 'string' && res.captchaImage.startsWith('data:image/') ? res.captchaImage : '';
        ansIn.value = '';
        // UX-A-11: tell the user their previous answer was not accepted.
        showErr(t('err.captchaRetry'));
        ansIn.focus();
        return;
      }
      if (res && res.needsVerification) { close(); openVerifyModal(email); return; }
      close();
      await refreshState();
    } catch (err) {
      showErr(authErrorText(err));
    } finally {
      goBtn.disabled = false;
    }
  });
  requestAnimationFrame(() => ansIn.focus());
}

function openVerifyModal(email) {
  // XF-A-04: no maxlength cap — normalize pasted codes like "123 456" or
  // "123-456" to six digits instead of silently truncating them.
  const codeIn = el('input', { class: 'input num', type: 'text', inputmode: 'numeric', autocomplete: 'one-time-code', enterkeyhint: 'done', placeholder: '000000', 'aria-label': t('acct.verifyTitle') });
  const normalizeCode = () => codeIn.value.replace(/\D/g, '').slice(0, 6);
  codeIn.addEventListener('input', () => {
    const clean = normalizeCode();
    if (codeIn.value !== clean) codeIn.value = clean;
  });
  const errId = `verify-err-${++modalSeq}`;
  const errEl = el('div', { class: 'err-text', id: errId, role: 'alert', hidden: true });
  const showErr = (msg) => {
    errEl.textContent = msg;
    errEl.hidden = false;
    setFieldInvalid(codeIn, errId, true);
  };
  const clearErr = () => {
    errEl.hidden = true;
    setFieldInvalid(codeIn, errId, false);
  };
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
        catch (err) { showErr(authErrorText(err)); }
      },
    }),
    btn(t('acct.verifyChangeEmail'), {
      variant: 'ghost',
      onClick: () => { close(); openLoginModal({ prefillEmail: email }); },
    }),
  ]);
  const close = openModal({ title: t('acct.verifyTitle'), body: form });
  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    const code = normalizeCode();
    if (codeIn.value !== code) codeIn.value = code;
    if (!/^\d{6}$/.test(code)) {
      showErr(t('err.invalidCode'));
      codeIn.focus();
      return;
    }
    clearErr();
    goBtn.disabled = true;
    try {
      await endpoints.verify(code);
      close();
      await refreshState();
    } catch (err) {
      showErr(authErrorText(err));
    } finally {
      goBtn.disabled = false;
    }
  });
  requestAnimationFrame(() => codeIn.focus());
}

// UI-09: keep the numeric quota run isolated, never the whole row.
// LP-A-04: shared by the Accounts modal and the Settings Account card.
function accountQuotaDetail(acc) {
  if (!acc) return null;
  if (acc.quotaUnlimited) return el('span', { text: t('quota.unlimited') });
  if (acc.exhausted) return el('span', { text: t('acct.exhausted') });
  if (acc.quotaMax) return el('bdi', { dir: 'ltr', text: `${formatBytes(acc.quotaLeft || 0)} / ${formatBytes(acc.quotaMax)}` });
  if (acc.subscribed) return el('span', { text: t('acct.subscribed') });
  return null;
}

function openAccountModal() {
  const listEl = el('div', { class: 'form-stack' });
  const render = () => {
    listEl.replaceChildren();
    const accounts = state.accounts || [];
    for (const acc of accounts) {
      // UI-09: keep the numeric quota run isolated, never the whole row.
      const quotaDetail = accountQuotaDetail(acc);
      const quotaRow = quotaDetail ? el('div', { class: 'row-sub num' }, [quotaDetail]) : null;
      const row = el('div', { class: 'card', style: acc.active ? 'border-color:var(--accent)' : null }, [
        el('div', { class: 'setting-row' }, [
          el('div', { class: 'row-main' }, [
            el('div', { class: 'row-title truncate', text: acc.email }),
            quotaRow,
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
            }) : el('span', { class: 'cc-badge is-status', text: t('acct.active') }),
            accounts.length > 1 ? (() => {
              const removeBtn = btn('', {
                variant: 'ghost',
                size: 'sm',
                onClick: () => openConfirmModal({
                  title: t('acct.removeConfirm', { email: acc.email }),
                  text: t('acct.removeConfirmText'),
                  confirmLabel: t('acct.removeBtn'),
                  danger: true,
                  onConfirm: async () => {
                    await endpoints.removeAccount(acc.email);
                    await refreshState();
                    render();
                    haptic('confirm');
                  },
                }),
              });
              removeBtn.replaceChildren(closeIcon(12));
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
  const checkBtn = btn(t('acct.check'), {
    onClick: async () => {
      checkBtn.disabled = true;
      checkBtn.textContent = t('acct.checking');
      try {
        await endpoints.checkAccounts();
        await refreshState();
        render();
        toast(t('acct.checked'));
      } catch (err) {
        toast((err && err.message) || t('err.generic'), 'error');
      } finally {
        checkBtn.disabled = false;
        checkBtn.textContent = t('acct.check');
      }
    },
  });
  const body = el('div', { class: 'form-stack' }, [
    listEl,
    el('div', { class: 'notice-actions is-between' }, [
      el('div', { class: 'notice-actions' }, [
        btn(t('acct.add'), { variant: 'primary', onClick: () => { close(); openLoginModal({ add: true }); } }),
        (state.accounts || []).length ? checkBtn : null,
      ]),
      state.user && state.user.signedIn ? btn(t('acct.signout'), {
        variant: 'danger',
        onClick: () => {
          close();
          confirmSignOut();
        },
      }) : null,
    ]),
  ]);
  const close = openModal({ title: t('acct.title'), body });
}

function confirmSignOut() {
  openConfirmModal({
    title: t('acct.signoutConfirm'),
    text: t('acct.signoutConfirmText'),
    confirmLabel: t('acct.signout'),
    danger: true,
    onConfirm: async () => {
      await endpoints.logout();
      await refreshState();
      haptic('confirm');
    },
  });
}

// UI-31 (XF-W-05): recent countries are stored as codes; resolve them against
// the available locations, omit favorites (grouped separately) and cap the
// quick-pick row at four chips.
function recentLocations(countries) {
  const byCc = new Map((countries || []).map((l) => [String(l.countryCode || '').toUpperCase(), l]));
  const out = [];
  for (const raw of recent) {
    const cc = String(raw || '').toUpperCase();
    const loc = byCc.get(cc);
    if (!loc || favorites.includes(cc)) continue;
    if (out.some((x) => String(x.countryCode || '').toUpperCase() === cc)) continue;
    out.push(loc);
    if (out.length >= 4) break;
  }
  return out;
}

function buildRecentRow(locs, onPick) {
  if (!locs.length) return null;
  return el('div', { class: 'recent-row', role: 'group', 'aria-label': t('loc.recent') }, [
    el('span', { class: 'recent-label', text: t('loc.recent') }),
    ...locs.map((loc) => {
      const cc = String(loc.countryCode || '').toUpperCase();
      const name = countryName(cc) || loc.countryName || cc;
      return el('button', {
        class: 'recent-chip',
        type: 'button',
        onClick: () => onPick(loc),
      }, [
        ccBadge(cc),
        el('span', { class: 'truncate', text: name }),
      ]);
    }),
  ]);
}

window.__todnetOpenLocations = openLocationModal;
function openLocationModal() {
  const list = collapseCountries(state.locations || []);
  const qIn = el('input', { class: 'input', type: 'search', placeholder: t('loc.search'), 'aria-label': t('loc.search') });
  const rows = el('div', { class: 'form-stack modal-scroll' });
  const chosenCc = String((state.settings && state.settings.countryCode) || '').toUpperCase();
  const connected = !!(state.status && state.status.state === 'connected');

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
    if (!q) {
      const recentRow = buildRecentRow(recentLocations(list), (loc) => { close(); selectLocation(loc); });
      if (recentRow) rows.append(recentRow);
      rows.append(recBtn);
    }

    // No arbitrary slice: with ~33 countries a truncated pool silently
    // makes the slowest unfiltered country unselectable from this modal.
    const pool = list
      .filter((l) => !q || `${l.countryCode} ${countryName(l.countryCode)} ${l.countryName}`.toLowerCase().includes(q))
      .sort((a, b) => (a.latencyMs || 99999) - (b.latencyMs || 99999));

    const appendLoc = (loc) => {
      const name = countryName(loc.countryCode) || loc.countryName || loc.countryCode;
      const fav = favorites.includes(loc.countryCode);
      const starBtn = el('button', {
        class: `star-btn ${fav ? 'is-fav' : ''}`,
        type: 'button',
        'aria-label': t('loc.favorite', { country: name }),
        'aria-pressed': String(fav),
        onClick: () => { toggleFav(loc.countryCode, starBtn); },
      }, [starIcon(fav)]);
      rows.append(el('div', {
        class: `loc-item ${loc.countryCode === chosenCc ? 'is-selected' : ''}`,
      }, [
        el('button', {
          class: 'loc-main',
          type: 'button',
          'aria-pressed': String(loc.countryCode === chosenCc),
          onClick: () => { close(); selectLocation(loc); },
        }, [
          ccBadge(loc.countryCode),
          el('span', { class: 'row-main' }, [
            el('span', { class: 'row-title truncate', text: name }),
            loc.latencyMs ? el('bdi', { class: 'loc-ms num', dir: 'ltr', text: ` ${loc.latencyMs} ms` }) : null,
          ]),
        ]),
        starBtn,
      ]));
    };

    // UI-31 (XF-W-05): group starred countries under a Favorites label when
    // browsing (not searching); the rest stay latency-sorted below.
    if (!q) {
      const favPool = pool.filter((l) => favorites.includes(l.countryCode));
      const restPool = pool.filter((l) => !favorites.includes(l.countryCode));
      if (favPool.length) {
        rows.append(el('div', { class: 'loc-group-label', text: t('loc.favs') }));
        favPool.forEach(appendLoc);
      }
      restPool.forEach(appendLoc);
    } else {
      pool.forEach(appendLoc);
    }
    if (!rows.children.length) rows.append(el('div', { class: 'row-sub', text: t('loc.noMatch') }));
  };
  qIn.addEventListener('input', draw);
  draw();
  const body = el('div', { class: 'form-stack' }, [
    qIn,
    connected ? el('div', { class: 'picker-note', text: t('loc.reconnectNote') }) : null,
    rows,
  ]);
  const close = openModal({ title: t('nav.locations'), body, wide: true });
  requestAnimationFrame(() => qIn.focus());
}

let enRegionNames;
function englishCountryName(code) {
  const cc = String(code || '').toUpperCase();
  if (!cc || cc === 'REC') return '';
  try {
    enRegionNames = enRegionNames || new Intl.DisplayNames(['en'], { type: 'region' });
    return enRegionNames.of(cc) || '';
  } catch {
    return '';
  }
}

function openCommandModal() {
  const qIn = el('input', { class: 'input cmd-input', type: 'search', placeholder: t('cmd.ph'), 'aria-label': t('cmd.ph'), role: 'combobox', 'aria-expanded': 'true', 'aria-autocomplete': 'list', 'aria-controls': 'cmdList', autocomplete: 'off' });
  const list = el('div', { class: 'cmd-list', id: 'cmdList', role: 'listbox', 'aria-label': t('cmd.title') });
  const st = state.status || {};
  const connected = st.state === 'connected';
  const connecting = st.state === 'connecting';
  const signedIn = !!(state.user && state.user.signedIn);
  const cfg = state.settings || {};
  const saveCmdSetting = (patch) => saveSetting(patch).catch((err) => toast((err && err.message) || t('set.saveFailed'), 'error'));
  const navCmd = (key, hint, view) => ({ name: t(key), hint, run: () => navigate(view) });
  // XF-W-02: signed-out users get the sign-in gate, not protected-view
  // commands or countries that would fail with a raw server 401.
  const baseCmds = signedIn ? [
    connecting
      ? { name: t('cta.cancel'), run: () => doCancel() }
      : { name: connected ? t('cta.disconnect') : t('cta.connect'), run: () => (connected ? doDisconnect() : doConnect()) },
    navCmd('nav.vpn', 'Ctrl+1', 'vpn'),
    navCmd('nav.locations', 'Ctrl+2', 'locations'),
    navCmd('nav.settings', 'Ctrl+3', 'settings'),
    navCmd('nav.logs', 'Ctrl+4', 'logs'),
    { name: t('acct.title'), run: () => openAccountModal() },
    {
      name: t('cmd.switchMode'),
      hint: cfg.tunMode ? t('mode.proxy') : t('mode.tun'),
      keywords: 'mode tun proxy protection',
      run: () => { saveCmdSetting({ tunMode: !cfg.tunMode }); },
    },
    {
      name: t('cmd.refreshLocations'),
      keywords: 'reload refresh servers',
      run: () => { if (views.locations && views.locations.refresh) views.locations.refresh(); },
    },
    { name: t('cmd.themeDark'), keywords: 'theme appearance dark', run: () => { saveCmdSetting({ theme: 'dark' }); } },
    { name: t('cmd.themeLight'), keywords: 'theme appearance light', run: () => { saveCmdSetting({ theme: 'light' }); } },
    { name: t('cmd.themeSystem'), keywords: 'theme appearance system auto', run: () => { saveCmdSetting({ theme: 'system' }); } },
    { name: t('set.diag'), run: copyDiagnostics },
  ] : [
    { name: t('acct.signin'), run: () => openLoginModal() },
    navCmd('nav.vpn', 'Ctrl+1', 'vpn'),
    navCmd('nav.locations', 'Ctrl+2', 'locations'),
  ];
  // XF-W-02: match localized + English names, country code and common aliases
  // (uk -> GB, usa -> US); favorites first, then recent, then fastest.
  const countries = signedIn ? collapseCountries(state.locations || []).map((loc) => {
    const cc = String(loc.countryCode || '').toUpperCase();
    const local = countryName(cc) || loc.countryName || cc;
    const english = englishCountryName(cc) || loc.countryName || cc;
    const aliases = cc === 'GB' ? ' uk britain england' : (cc === 'US' ? ' usa america' : '');
    return {
      cc,
      latencyMs: loc.latencyMs,
      name: local,
      hint: loc.latencyMs ? `${cc} · ${loc.latencyMs} ms` : cc,
      search: `${local} ${english} ${cc} ${loc.countryName || ''} ${loc.cityCode || ''}${aliases}`.toLowerCase(),
      run: () => selectLocation(loc),
    };
  }).sort((a, b) => {
    const af = favorites.includes(a.cc) ? favorites.indexOf(a.cc) : 999;
    const bf = favorites.includes(b.cc) ? favorites.indexOf(b.cc) : 999;
    if (af !== bf) return af - bf;
    const ar = recent.includes(a.cc) ? recent.indexOf(a.cc) : 999;
    const br = recent.includes(b.cc) ? recent.indexOf(b.cc) : 999;
    if (ar !== br) return ar - br;
    return (a.latencyMs || 99999) - (b.latencyMs || 99999);
  }) : [];
  let hits = [];
  let cmdActive = 0;
  let close = () => {};
  const setActive = (idx) => {
    if (!hits.length) {
      cmdActive = -1;
      qIn.removeAttribute('aria-activedescendant');
      return;
    }
    cmdActive = Math.max(0, Math.min(hits.length - 1, idx));
    const rows = list.querySelectorAll('.cmd-row');
    rows.forEach((row, i) => {
      const on = i === cmdActive;
      row.classList.toggle('is-active', on);
      row.setAttribute('aria-selected', String(on));
    });
    const row = rows[cmdActive];
    if (row) {
      qIn.setAttribute('aria-activedescendant', row.id);
      if (row.scrollIntoView) row.scrollIntoView({ block: 'nearest' });
    }
  };
  const run = (c) => { if (!c) return; close(); c.run(); };
  const matches = (c, q) => {
    if (!q) return true;
    const words = `${c.name || ''} ${c.keywords || ''} ${c.search || ''}`.toLowerCase().split(/\s+/).filter(Boolean);
    return q.split(/\s+/).filter(Boolean).every((token) => words.some((w) => w.startsWith(token)));
  };
  const draw = () => {
    const q = qIn.value.trim().toLowerCase();
    const actionHits = baseCmds.filter((c) => matches(c, q));
    const countryHits = countries.filter((c) => matches(c, q));
    hits = [];
    list.replaceChildren();
    const addSection = (label, items) => {
      if (!items.length) return;
      list.append(el('div', { class: 'cmd-section', role: 'presentation', text: label }));
      for (const c of items) {
        const idx = hits.length;
        hits.push(c);
        list.append(el('button', {
          class: 'cmd-row',
          type: 'button',
          id: `cmd-opt-${idx}`,
          role: 'option',
          'aria-selected': 'false',
          tabindex: '-1',
          onClick: () => run(c),
        }, [
          el('span', { class: 'cmd-row-name', text: c.name }),
          c.hint ? el('span', { class: 'cmd-row-hint', text: c.hint }) : null,
        ]));
      }
    };
    addSection(t('cmd.actions'), actionHits);
    addSection(`${t('nav.locations')} (${countryHits.length})`, countryHits);
    if (!hits.length) list.append(el('div', { class: 'cmd-empty', text: t('cmd.noResults') }));
    setActive(0);
  };
  qIn.addEventListener('input', draw);
  qIn.addEventListener('keydown', (e) => {
    if (e.key === 'ArrowDown') { e.preventDefault(); setActive(cmdActive + 1); }
    else if (e.key === 'ArrowUp') { e.preventDefault(); setActive(cmdActive - 1); }
    else if (e.key === 'Home') { e.preventDefault(); setActive(0); }
    else if (e.key === 'End') { e.preventDefault(); setActive(hits.length - 1); }
    else if (e.key === 'Enter' && hits.length && cmdActive >= 0) { e.preventDefault(); run(hits[cmdActive]); }
  });
  close = openModal({
    title: t('cmd.title'),
    body: el('div', { class: 'cmd-body' }, [el('div', { class: 'cmd-head' }, [qIn]), list]),
    wide: true,
    instant: true,
    cls: 'is-command',
    onClose: () => { commandPaletteClose = null; },
  });
  commandPaletteClose = close;
  draw();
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
    el('div', { class: 'hero-mark', 'aria-hidden': 'true' }, [foxMark(40)]),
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
  const exitPill = el('button', { class: 'exit-pill', type: 'button', hidden: true });
  let exitCopiedUntil = 0;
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

  // UI-09: block cells follow document direction; only the numeric+unit
  // token is isolated inside a <bdi dir="ltr"> child.
  const downVal = el('div', { class: 'metric-val num' });
  setLtrText(downVal, '0 B/s');
  const downTot = el('div', { class: 'metric-sub num' });
  const upVal = el('div', { class: 'metric-val num' });
  setLtrText(upVal, '0 B/s');
  const upTot = el('div', { class: 'metric-sub num' });
  const quotaVal = el('div', { class: 'metric-val num' });
  setLtrText(quotaVal, '—');
  const quotaTot = el('div', { class: 'metric-sub num' });
  // UI-11: quota cell wraps its value+sub so phones can show it as a compact
  // horizontal row (label at start, value+sub at end) under the 2-up rates.
  const metricsGrid = el('div', { class: 'metrics-grid', hidden: true }, [
    el('div', { class: 'metric-cell' }, [el('div', { class: 'metric-label', text: t('metrics.down') }), downVal, downTot]),
    el('div', { class: 'metric-cell' }, [el('div', { class: 'metric-label', text: t('metrics.up') }), upVal, upTot]),
    el('div', { class: 'metric-cell metric-cell-quota' }, [
      el('div', { class: 'metric-label', text: t('metrics.quota') }),
      el('div', { class: 'metric-vals' }, [quotaVal, quotaTot]),
    ]),
  ]);

  const detailsDl = el('dl', { class: 'details-dl' });
  const detailsBox = el('details', { class: 'card details-box', hidden: true }, [
    el('summary', {}, [document.createTextNode(`${t('details.toggle')} `), disclosureIcon(13)]),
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
      exitPill._sig = '';
      exitPill.replaceChildren(document.createTextNode(`${t('exit.failed')} · ${t('nav.locations')} `), chevronIcon(13));
      exitPill.onclick = openLocationModal;
    } else if (connected && st.exitIp) {
      exitPill.hidden = false;
      exitPill.className = 'exit-pill';
      // SPD-W-08: exitLatencyMs is a full HTTPS check through the tunnel,
      // not bare edge RTT — surface a clear tooltip distinguishing it.
      exitPill.title = st.exitLatencyMs ? t('exit.checkTip') : '';
      const ip = String(st.exitIp);
      // Middle-truncate long IPv6 exits so country/latency/Copy stay visible.
      const shownIp = ip.length > 22 ? `${ip.slice(0, 10)}…${ip.slice(-9)}` : ip;
      const country = exitCountryLabel(st);
      const pillSig = Date.now() < exitCopiedUntil
        ? 'copied'
        : `${getLocale()}|${country}|${shownIp}|${st.exitLatencyMs || ''}`;
      if (exitPill._sig !== pillSig) {
        exitPill._sig = pillSig;
        if (pillSig === 'copied') {
          // UI-50 (MO-W-10): confirm in place under the cursor; toast stays
          // as the screen-reader backup (copyText already fired it).
          exitPill.replaceChildren(document.createTextNode(`${t('common.copied')} ✓`));
        } else {
          const kids = [];
          if (country) kids.push(document.createTextNode(`${country} · `));
          kids.push(el('bdi', { dir: 'ltr', text: shownIp }));
          if (st.exitLatencyMs) kids.push(document.createTextNode(' · '), el('bdi', { dir: 'ltr', text: `${st.exitLatencyMs} ms` }));
          kids.push(document.createTextNode(` · ${t('common.copy')}`));
          exitPill.replaceChildren(...kids);
        }
      }
      exitPill.onclick = async () => {
        const ok = await copyText(st.exitIp, t('common.copied'));
        if (ok) {
          exitCopiedUntil = Date.now() + 1400;
          exitPill._sig = '';
          update();
          setTimeout(() => { exitPill._sig = ''; update(); }, 1450);
        }
      };
    } else {
      exitPill.title = '';
      exitPill.hidden = true;
    }

    // CTA button
    if (s === 'connecting') {
      ctaBtn.textContent = cancelling ? t('cta.cancelling') : t('cta.cancel');
      ctaBtn.className = 'cta is-secondary is-busy' + (connectingElapsedMs > 10000 ? ' is-urgent' : '');
      ctaBtn.disabled = cancelling || offline;
      ctaBtn.onclick = doCancel;
    } else if (connected) {
      ctaBtn.textContent = disconnectInFlight ? t('state.disconnecting') : t('cta.disconnect');
      ctaBtn.className = 'cta is-ok' + (disconnectInFlight ? ' is-busy' : '');
      ctaBtn.disabled = disconnectInFlight || offline;
      ctaBtn.onclick = doDisconnect;
    } else if (s === 'disconnecting' || disconnectInFlight) {
      ctaBtn.textContent = t('state.disconnecting');
      ctaBtn.className = 'cta is-secondary is-busy';
      ctaBtn.disabled = true;
      ctaBtn.onclick = null;
    } else if (connectInFlight) {
      ctaBtn.textContent = t('state.connecting');
      ctaBtn.className = 'cta is-secondary is-busy';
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
    setText(locBadge, cc === 'REC' ? t('loc.autoBadge') : cc);
    setText(locName, locTitle);
    locMeta.replaceChildren(document.createTextNode(loc && loc.latencyMs ? `${loc.latencyMs}ms ` : `${t('loc.change')} `), chevronIcon(13));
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

    // Notices (only on error / blocked / degraded). UI-37 (VD-W-06/
    // VD-A-07): the status card already states the cause, so the error
    // notice is an action-only strip (no repeated title/body), and the
    // offline state shows no mid-page notice at all — the global top
    // banner plus the status card's "last checked" badge carry it.
    // UI-31 (XF-W-04): a switch-back offer changes the notice actions,
    // so include it in the key.
    const swBack = lastLocationSwitch;
    const swKey = swBack ? `${swBack.fromCc}/${swBack.fromCity}` : '';
    const nKey = err ? `err:${st.error}:${swKey}` : (connErr ? `connerr:${st.error}` : (unprotected ? 'unprotected' : ''));
    if (nKey !== noticeKey) {
      noticeKey = nKey;
      noticeBox.hidden = !nKey;
      if (err) {
        const info = describeError(st.error || '');
        noticeBox.className = swBack ? 'notice is-error is-switch' : 'notice is-error is-actions';
        const actions = [];
        if (swBack) {
          actions.push(btn(t('loc.switchBack', { country: swBack.fromLabel }), {
            size: 'sm',
            onClick: switchBackLocation,
          }));
        }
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
        } else if (info.code === 'allowance' || info.code === 'quota') {
          // UX-W-07/UI-04: quota errors belong in Accounts (singular modal
          // name), not Locations.
          actions.push(btn(t('acct.title'), { variant: 'primary', size: 'sm', onClick: () => openAccountModal() }));
          actions.push(btn(t('set.diag'), { variant: 'ghost', size: 'sm', onClick: copyDiagnostics }));
        } else if (info.code === 'auth') {
          actions.push(btn(t('acct.signin'), { variant: 'primary', size: 'sm', onClick: () => openLoginModal() }));
          actions.push(btn(t('set.diag'), { variant: 'ghost', size: 'sm', onClick: copyDiagnostics }));
        } else {
          actions.push(btn(t('nav.locations'), { size: 'sm', onClick: () => navigate('locations') }));
          actions.push(btn(t('set.diag'), { variant: 'ghost', size: 'sm', onClick: copyDiagnostics }));
        }
        noticeBox.replaceChildren(
          el('div', { class: 'notice-actions' }, actions),
        );
      } else if (connErr || unprotected) {
        // UX-W-01/SEC-W-05: Connected but degraded/unprotected — warn in
        // place (never the green Protected treatment), reason visible.
        // UI-37: status card already states the reason; action strip only.
        noticeBox.className = 'notice is-warn is-actions';
        noticeBox.replaceChildren(
          el('div', { class: 'notice-actions' }, [
            btn(t('set.diag'), { variant: 'ghost', size: 'sm', onClick: copyDiagnostics }),
          ]),
        );
      }
    }

    // Telemetry strip (only when connected!)
    metricsGrid.hidden = !connected;
    detailsBox.hidden = !connected;
    if (connected) {
      setLtrText(downVal, `${formatBytes(rateDown)}/s`);
      setLtrTemplate(downTot, t('metrics.total'), { val: formatBytes(st.bytesDown || 0) });
      setLtrText(upVal, `${formatBytes(rateUp)}/s`);
      setLtrTemplate(upTot, t('metrics.total'), { val: formatBytes(st.bytesUp || 0) });
      const acc = (state.accounts || []).find((a) => a.active) || {};
      const unlimited = Boolean(st.quotaUnlimited);
      if (unlimited) {
        setText(quotaVal, t('quota.unlimited'));
        quotaVal.classList.remove('is-danger');
        quotaTot.replaceChildren();
        quotaTot._bidiSig = '';
      } else {
        const max = Number(st.quotaMax) || Number(acc.quotaMax) || 0;
        const left = Number.isFinite(Number(st.quotaLeft)) && max > 0 ? Number(st.quotaLeft) : (Number(acc.quotaLeft) || 0);
        setLtrText(quotaVal, max > 0 ? formatBytes(left) : '—');
        // UX-W-11: flag low quota (<10% remaining) visually before the user hits 0.
        const lowQuota = max > 0 && left / max < 0.1;
        quotaVal.classList.toggle('is-danger', lowQuota);
        if (max > 0) {
          setLtrTemplate(quotaTot, t('metrics.of'), { total: formatBytes(max) });
        } else {
          quotaTot.replaceChildren();
          quotaTot._bidiSig = '';
        }
      }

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
  const wrap = el('div', { class: 'container is-locations' });
  let filter = 'all';
  let lastSig = '';
  let refreshing = false;

  const searchIn = el('input', { class: 'input', type: 'search', placeholder: t('loc.search'), 'aria-label': t('loc.search'), title: 'Ctrl+F' });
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
  const listEl = el('div', { class: 'loc-list', role: 'region', 'aria-label': t('nav.locations') });
  wrap.append(
    el('div', { class: 'view-head' }, [el('h1', { class: 'view-title', text: t('nav.locations') })]),
    el('div', { class: 'toolbar toolbar-locations' }, [searchIn, filterSeg, refreshBtn]),
    listEl,
  );
  searchIn.addEventListener('input', () => draw(true));

  // UX-A-14 / UI-53: pull-to-refresh — a downward pull starting at the very
  // top of the (now internally scrolling) list force-refreshes it.
  let pullStartY = null;
  wrap.addEventListener('touchstart', (e) => {
    pullStartY = (activeView === 'locations' && listEl.scrollTop <= 0 && e.touches.length === 1)
      ? e.touches[0].clientY
      : null;
  }, { passive: true });
  wrap.addEventListener('touchend', (e) => {
    if (pullStartY == null) return;
    const dy = e.changedTouches[0].clientY - pullStartY;
    pullStartY = null;
    if (dy > 72 && listEl.scrollTop <= 0) loadLocations(true);
  }, { passive: true });

  // UI-50 (MO-W-09): in-place favorite toggles keep lastSig current so the
  // next poll's draw(false) does not rebuild the list (and steal focus).
  const computeSig = () => {
    const countries = collapseCountries(state.locations || []);
    const chosenCc = String((state.settings && state.settings.countryCode) || '').toUpperCase();
    return `${countries.map((c) => `${c.countryCode}:${c.latencyMs || ''}`).join(',')}|${chosenCc}|${favorites.join(',')}|${recent.join(',')}`;
  };
  favSigSync = () => { lastSig = computeSig(); };

  const draw = (force = false) => {
    const countries = collapseCountries(state.locations || []);
    const chosenCc = String((state.settings && state.settings.countryCode) || '').toUpperCase();
    const sig = computeSig();
    if (!force && sig === lastSig) return;
    lastSig = sig;

    const q = searchIn.value.trim().toLowerCase();
    listEl.replaceChildren();
    if (filter === 'all' && !q) {
      // UI-31 (XF-W-05): recent quick-pick chips sit above the full list.
      const recentRow = buildRecentRow(recentLocations(countries), (loc) => selectLocation(loc));
      if (recentRow) listEl.append(recentRow);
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

    const appendLoc = (loc) => {
      const name = countryName(loc.countryCode) || loc.countryName || loc.countryCode;
      const fav = favorites.includes(loc.countryCode);
      const msCls = loc.latencyMs > 180 ? 'is-slow' : (loc.latencyMs > 90 ? 'is-mid' : '');
      // The row itself is a real button (keyboard-selectable); the star is
      // a sibling button, not nested inside it. UI-50: in-place toggle.
      const starBtn = el('button', {
        class: `star-btn ${fav ? 'is-fav' : ''}`,
        type: 'button',
        'aria-label': t('loc.favorite', { country: name }),
        'aria-pressed': String(fav),
        onClick: () => {
          const nowFav = toggleFav(loc.countryCode, starBtn);
          if (filter === 'fav' && !nowFav) draw(true);
        },
      }, [starIcon(fav)]);
      const card = el('div', {
        class: `loc-item ${loc.countryCode === chosenCc ? 'is-selected' : ''}`,
      }, [
        el('button', {
          class: 'loc-main',
          type: 'button',
          'aria-pressed': String(loc.countryCode === chosenCc),
          onClick: () => selectLocation(loc),
        }, [
          ccBadge(loc.countryCode),
          el('span', { class: 'row-main' }, [
            el('span', { class: 'row-title truncate', text: name }),
            loc.latencyMs ? el('bdi', { class: `loc-ms num ${msCls}`, dir: 'ltr', text: ` ${loc.latencyMs} ms` }) : null,
          ]),
        ]),
        starBtn,
      ]);
      listEl.append(card);
    };

    // UI-31 (XF-W-05): Favorites get their own labeled group at the top of
    // the All list instead of silently mixing with latency-sorted rows.
    if (!q && filter === 'all') {
      const favPool = pool.filter((l) => favorites.includes(l.countryCode));
      const restPool = pool.filter((l) => !favorites.includes(l.countryCode));
      if (favPool.length) {
        listEl.append(el('div', { class: 'loc-group-label', text: t('loc.favs') }));
        favPool.forEach(appendLoc);
      }
      restPool.forEach(appendLoc);
    } else {
      pool.forEach(appendLoc);
    }
    if (!listEl.children.length) listEl.append(el('p', { class: 'row-sub', text: q ? t('loc.noMatch') : t('loc.empty') }));
  };

  return {
    root: wrap,
    update: () => draw(false),
    onEnter: () => { if (!(state.locations || []).length) loadLocations(false); },
    focusSearch: () => searchIn.focus(),
    refresh: () => loadLocations(true),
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

  const bypassIn = el('input', { class: 'input', type: 'text', dir: 'ltr', placeholder: t('set.bypassPh'), 'aria-label': t('set.bypass') });
  const bypassChips = el('div', { class: 'chips' });
  const addBypass = () => {
    // Accept pasted lists (whitespace/comma separated), validate each
    // token, and skip case-insensitive duplicates with feedback.
    const tokens = bypassIn.value.split(/[\s,]+/).map((s) => s.trim()).filter(Boolean);
    if (!tokens.length) return;
    const cur = [...((state.settings && state.settings.bypassDomains) || [])];
    const added = [];
    for (const tok of tokens) {
      // Allow both domain patterns (example.com, *.example.com) and TLD
      // wildcards (*.ir) — matches backend clean_bypass_domains().
      const validDomain = /^(\*\.[a-zA-Z0-9]([a-zA-Z0-9-]*[a-zA-Z0-9])?(\.[a-zA-Z0-9]([a-zA-Z0-9-]*[a-zA-Z0-9])?)*|[a-zA-Z0-9]([a-zA-Z0-9-]*[a-zA-Z0-9])?(\.[a-zA-Z0-9]([a-zA-Z0-9-]*[a-zA-Z0-9])?)+)$/.test(tok);
      if (tok.length > 253 || !validDomain) {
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

  // Per-app bypass: keeps stored format `string[]` (full exe paths on Windows,
  // package names on Android). UI shows Bypassed apps (N) rows first and opens
  // a solid modal/bottom-sheet picker with search, system toggle, helper
  // grouping, and Browse for .exe (no inline nested list).
  const procKey = (p) => String(p || '').replace(/\//g, '\\').toLowerCase();
  const procBase = (p) => String(p || '').split(/[\\/]/).filter(Boolean).pop() || String(p || '');
  const procFriendly = (p) => {
    const base = procBase(p).replace(/\.exe$/i, '').trim();
    if (!base) return String(p || '');
    return base.split(/[-_]+/).filter(Boolean).map((w) => w.charAt(0).toUpperCase() + w.slice(1)).join(' ');
  };
  const truncateMiddle = (s, max = 52) => {
    const text = String(s || '');
    if (text.length <= max) return text;
    const head = Math.floor((max - 3) / 2);
    const tail = max - 3 - head;
    return `${text.slice(0, head)}…${text.slice(text.length - tail)}`;
  };
  const appInitial = (label) => String(label || '?').trim().charAt(0).toUpperCase() || '?';
  let bypassNeedsReconnect = false;
  let procCache = [];
  const iconCache = new Map();
  let iconFetchInFlight = false;

  const makeIconEl = (iconUri, friendly) => {
    if (iconUri) {
      const img = el('img', { class: 'app-icon-badge', src: iconUri, alt: '', width: 32, height: 32 });
      img.addEventListener('error', () => {
        img.replaceWith(el('span', { class: 'app-icon-badge', 'aria-hidden': 'true', text: appInitial(friendly) }));
      }, { once: true });
      return img;
    }
    return el('span', { class: 'app-icon-badge', 'aria-hidden': 'true', text: appInitial(friendly) });
  };

  const renderBypassRows = (apps) => {
    setText(bypassAppsTitle, t('set.bypassedCount', { n: apps.length }));
    bypassEmptyEl.hidden = apps.length > 0;
    bypassRowsEl.hidden = apps.length === 0;
    bypassRowsEl.replaceChildren(...apps.map((p) => {
      const friendly = procFriendly(p);
      const removeBtn = btn(t('common.remove') || 'Remove', {
        size: 'sm',
        onClick: () => setBypassList(apps.filter((x) => procKey(x) !== procKey(p))),
      });
      removeBtn.setAttribute('aria-label', t('set.removeApp', { name: friendly }));
      return el('div', { class: 'bypass-row', title: truncateMiddle(p, 68) }, [
        makeIconEl(iconCache.get(procKey(p)) || '', friendly),
        el('div', { class: 'row-main' }, [
          el('div', { class: 'row-title truncate', text: friendly }),
          el('div', { class: 'row-sub mono truncate', dir: 'ltr', text: procBase(p) }),
        ]),
        removeBtn,
      ]);
    }));

    const isAndroidHere = document.body.classList.contains('is-android') || state.platform === 'android';
    if (!isAndroidHere && !iconFetchInFlight && apps.length > 0 && typeof endpoints.processIcons === 'function') {
      const missing = apps.filter((p) => !iconCache.has(procKey(p)));
      if (missing.length > 0) {
        iconFetchInFlight = true;
        endpoints.processIcons(missing)
          .then((res) => {
            const icons = (res && res.icons) || {};
            for (const p of missing) {
              iconCache.set(procKey(p), icons[p] || null);
            }
            const latest = (state.settings && Array.isArray(state.settings.bypassProcesses))
              ? state.settings.bypassProcesses
              : apps;
            renderBypassRows(latest);
          })
          .catch(() => {
            for (const p of missing) {
              iconCache.set(procKey(p), null);
            }
          })
          .finally(() => {
            iconFetchInFlight = false;
          });
      }
    }
  };

  const bypassAppsTitle = el('div', { class: 'row-title', text: t('set.bypassedCount', { n: 0 }) });
  const bypassRowsEl = el('div', { class: 'bypass-rows' });
  const bypassEmptyEl = el('div', { class: 'bypass-empty', text: t('set.bypassEmpty') });
  const reconnectNowBtn = btn(t('set.reconnectNow'), {
    size: 'sm',
    onClick: async () => {
      try {
        await endpoints.disconnect();
        await endpoints.connect({});
        bypassNeedsReconnect = false;
        updateBypassReconnect();
      } catch (err) {
        toast((err && err.message) || t('err.generic'), 'error');
      }
    },
  });
  const bypassReconnectBar = el('div', { class: 'bypass-reconnect-bar', hidden: true, role: 'status' }, [
    el('span', { text: t('set.reconnectNeeded') }),
    reconnectNowBtn,
  ]);
  const updateBypassReconnect = () => {
    const connected = state.status && state.status.state === 'connected';
    bypassReconnectBar.hidden = !(connected && bypassNeedsReconnect);
  };
  const setBypassList = (nextPaths) => {
    const connected = state.status && state.status.state === 'connected';
    if (connected) bypassNeedsReconnect = true;
    save({ bypassProcesses: nextPaths });
    updateBypassReconnect();
  };

  const openBypassAppModal = () => {
    const searchIn = el('input', {
      class: 'input',
      type: 'search',
      placeholder: t('set.appSearch'),
      'aria-label': t('set.appSearch'),
    });
    const showSysCheck = el('input', { type: 'checkbox' });
    const showSysLabel = el('label', { class: 'app-picker-toggle' }, [
      showSysCheck,
      el('span', { text: t('set.showSystem') }),
    ]);
    const listEl = el('div', { class: 'app-picker-list', role: 'list' });
    const helpersBox = el('div', { class: 'bypass-helpers-box', hidden: true });
    let pendingHelperApp = null;
    let helperChecks = [];

    const isAndroidNow = document.body.classList.contains('is-android') || state.platform === 'android';

    const browseBtn = !isAndroidNow ? btn(t('set.browseExe'), {
      size: 'sm',
      onClick: async () => {
        let chosen = '';
        try {
          const res = await endpoints.browseExe();
          chosen = String((res && res.path) || '').trim();
        } catch (_err) {
          const entered = window.prompt(t('set.browseExePrompt'), '');
          chosen = String(entered || '').trim();
        }
        const clean = chosen.replace(/^"+|"+$/g, '');
        if (!clean) return;
        const cur = [...((state.settings && state.settings.bypassProcesses) || [])];
        if (!cur.some((p) => procKey(p) === procKey(clean))) {
          setBypassList([...cur, clean]);
        }
        renderList();
      },
    }) : null;

    const renderHelpers = () => {
      if (!pendingHelperApp) {
        helpersBox.hidden = true;
        helpersBox.replaceChildren();
        return;
      }
      const { primary, helpers } = pendingHelperApp;
      helperChecks = helpers.map((h) => {
        const cb = el('input', { type: 'checkbox', checked: true });
        return { cb, path: h.path };
      });
      helpersBox.hidden = false;
      helpersBox.replaceChildren(
        el('div', { class: 'row-title', text: t('set.includeHelpers') }),
        el('div', { class: 'row-sub', text: truncateMiddle(primary.groupDir || '', 56), title: primary.groupDir || '' }),
        ...helperChecks.map(({ cb, path }) => el('label', { class: 'bypass-helper-item' }, [
          cb,
          el('span', { class: 'mono', text: procBase(path), title: truncateMiddle(path, 64) }),
        ])),
        el('div', { class: 'toolbar u-toolbar-gap' }, [
          btn(t('set.addSelected'), {
            size: 'sm',
            onClick: () => {
              const cur = [...((state.settings && state.settings.bypassProcesses) || [])];
              const seen = new Set(cur.map(procKey));
              const addPaths = [primary.path, ...helperChecks.filter((x) => x.cb.checked).map((x) => x.path)];
              for (const p of addPaths) {
                if (!seen.has(procKey(p))) {
                  seen.add(procKey(p));
                  cur.push(p);
                }
              }
              setBypassList(cur);
              pendingHelperApp = null;
              renderHelpers();
              renderList();
            },
          }),
          btn(t('common.cancel'), {
            size: 'sm',
            onClick: () => {
              pendingHelperApp = null;
              renderHelpers();
            },
          }),
        ]),
      );
    };

    const renderList = () => {
      const q = searchIn.value.trim().toLowerCase();
      const showSys = showSysCheck.checked;
      const selected = new Set((((state.settings || {}).bypassProcesses) || []).map(procKey));
      const visible = procCache.filter((p) => {
        // When searching, include background/system helpers so they stay searchable and addable.
        if (!q && !showSys && p.isSystem) return false;
        if (!q) return true;
        const friendly = (p.friendlyName || procFriendly(p.path)).toLowerCase();
        return friendly.includes(q)
          || String(p.name || '').toLowerCase().includes(q)
          || String(p.path || '').toLowerCase().includes(q);
      });
      visible.sort((a, b) => {
        const aWin = a.hasWindow ? 0 : 1;
        const bWin = b.hasWindow ? 0 : 1;
        if (aWin !== bWin) return aWin - bWin;
        const aSys = a.isSystem ? 1 : 0;
        const bSys = b.isSystem ? 1 : 0;
        if (aSys !== bSys) return aSys - bSys;
        return (a.friendlyName || a.name || '').localeCompare(b.friendlyName || b.name || '');
      });
      if (!visible.length) {
        listEl.replaceChildren(el('div', { class: 'bypass-empty', text: t('set.bypassEmpty') }));
        return;
      }
      listEl.replaceChildren(...visible.slice(0, 200).map((p) => {
        const isSel = selected.has(procKey(p.path));
        const friendly = p.friendlyName || procFriendly(p.path);
        const rowBtn = el('button', {
          type: 'button',
          class: `app-picker-row${isSel ? ' is-added' : ''}`,
          role: 'listitem',
          'aria-pressed': String(isSel),
          title: truncateMiddle(p.path, 68),
          onClick: () => {
            const cur = [...((state.settings && state.settings.bypassProcesses) || [])];
            const key = procKey(p.path);
            if (isSel) {
              setBypassList(cur.filter((x) => procKey(x) !== key));
              renderList();
              return;
            }
            const helpers = p.groupDir
              ? procCache.filter((other) => other.groupDir && procKey(other.groupDir) === procKey(p.groupDir) && procKey(other.path) !== key && !selected.has(procKey(other.path)))
              : [];
            if (helpers.length > 0) {
              pendingHelperApp = { primary: p, helpers };
              renderHelpers();
              return;
            }
            setBypassList([...cur, p.path]);
            renderList();
          },
        }, [
          p.icon
            ? el('img', { class: 'app-icon-badge', src: p.icon, alt: '', width: 32, height: 32 })
            : el('span', { class: 'app-icon-badge', 'aria-hidden': 'true', text: appInitial(friendly) }),
          el('div', { class: 'row-main' }, [
            el('div', { class: 'row-title truncate', text: `${friendly}${p.count > 1 ? ` (${p.count})` : ''}` }),
            el('div', { class: 'row-sub mono truncate', dir: 'ltr', text: p.name || procBase(p.path) }),
          ]),
          el('span', { class: 'app-picker-pill', text: isSel ? t('set.added') : t('set.add') }),
        ]);
        return rowBtn;
      }));
    };

    const loadApps = () => {
      if (isAndroidNow && window.TodnetAndroid && typeof window.TodnetAndroid.listInstalledApps === 'function') {
        try {
          const parsed = JSON.parse(window.TodnetAndroid.listInstalledApps(showSysCheck.checked) || '[]');
          procCache = Array.isArray(parsed) ? parsed : [];
        } catch (_err) {
          procCache = [];
        }
        renderList();
        return;
      }
      endpoints.processes()
        .then((items) => {
          procCache = Array.isArray(items) ? items : [];
          for (const p of procCache) {
            if (p && p.path && p.icon) iconCache.set(procKey(p.path), p.icon);
          }
          renderList();
        })
        .catch((err) => { toast((err && err.message) || t('set.appsFailed'), 'error'); });
    };

    searchIn.addEventListener('input', renderList);
    showSysCheck.addEventListener('change', () => {
      if (isAndroidNow) loadApps();
      else renderList();
    });

    const body = el('div', { class: 'form-stack' }, [
      el('div', { class: 'bypass-warn', text: isAndroidNow ? t('set.bypassRealIpWarnAndroid') : t('set.bypassRealIpWarn') }),
      searchIn,
      el('div', { class: 'app-picker-controls' }, [showSysLabel, browseBtn]),
      helpersBox,
      listEl,
    ]);

    openModal({
      title: t('set.addAppBtn'),
      body,
      cls: 'is-app-picker',
    });
    renderList();
    loadApps();
    requestAnimationFrame(() => searchIn.focus());
  };

  // CQ-W-12: no HTTP/3 option — this build is HTTP/2-only (auto == h2).
  const transportSeg = seg([['auto', t('transport.auto')], ['h2', 'HTTP/2']], 'auto', t('set.transport'), (v) => save({ transport: v }));
  const socksIn = el('input', { class: 'input input-sm num', type: 'number', min: '1', max: '65535', 'aria-label': t('set.socks') });
  const httpIn = el('input', { class: 'input input-sm num', type: 'number', min: '1', max: '65535', 'aria-label': t('set.http') });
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
  const dohIn = el('input', { class: 'input mono', type: 'text', dir: 'ltr', placeholder: 'mozilla.cloudflare-dns.com', 'aria-label': t('set.doh') });
  dohIn.addEventListener('change', () => save({ dohEndpoint: dohIn.value.trim() }));
  const saveLogs = sw(true, t('set.saveLogs'), (v) => save({ saveLogsToFile: v }));
  const verboseLogs = sw(false, t('set.verbose'), (v) => save({ verboseLogs: v }));
  const portHint = el('div', { class: 'inline-hint', hidden: true });
  const verEl = el('div', { class: 'row-sub num' });
  const diagShareBtn = btn(t('common.share'), { onClick: shareDiagnostics });
  diagShareBtn.hidden = true;

  // LP-A-04: bring account switching/sign-out into the Settings tab reach
  // zone with the active email and remaining allowance.
  const acctEmailEl = el('div', { class: 'row-title truncate' });
  const acctSubEl = el('div', { class: 'row-sub num' });
  const acctManageBtn = btn(t('acct.title'), { onClick: () => openAccountModal() });
  const acctSignoutBtn = btn(t('acct.signout'), { variant: 'danger', onClick: () => confirmSignOut() });
  const acctSigninBtn = btn(t('cta.signin'), { variant: 'primary', onClick: () => openLoginModal() });
  const acctActions = el('div', { class: 'row-end account-actions' }, [acctManageBtn, acctSignoutBtn, acctSigninBtn]);

  const row = (title, control, sub = null) => el('div', { class: 'setting-row' }, [
    el('div', { class: 'row-main' }, [el('div', { class: 'row-title', text: title }), sub]),
    control,
  ]);
  // Windows-only rows (hidden on Android via body.is-android CSS from first paint).
  const sysProxySub = el('div', { class: 'row-sub', text: t('set.sysProxyDisabledTun'), hidden: true });
  const sysProxyRow = row(t('set.sysProxy'), sysProxy, sysProxySub);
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
  const privateDnsRow = row(t('set.privateDns'), btn(t('set.privateDnsOpen'), {
    size: 'sm',
    onClick: () => {
      if (window.TodnetAndroid && window.TodnetAndroid.openNetworkSettings) {
        window.TodnetAndroid.openNetworkSettings();
      }
    },
  }), privateDnsSub);
  // Bypass controls: desktop uses route pins / owner-PID matching; Android
  // uses pinned IPs (domains) and Builder package exclusion (apps) —
  // both apply at connect time (REL-A-08).
  // UI-03: bypass controls are available on Android too (no win-only-block).
  const bypassDomainsBlock = el('div', {}, [
    el('div', { class: 'row-sub', text: t('set.bypass') }),
    el('div', { class: 'toolbar u-toolbar-gap' }, [
      el('div', { class: 'toolbar-grow' }, [bypassIn]),
      btn(t('set.add'), { onClick: addBypass }),
    ]),
    bypassChips,
  ]);
  // REL-A-08: on Android there is no process picker (and no per-flow
  // attribution) — apps are excluded at the Builder level by package
  // name, entered manually here and applied at (re)establish.
  const pkgIn = el('input', { class: 'input mono', type: 'text', dir: 'ltr', placeholder: 'com.example.app', 'aria-label': t('set.bypassApps') });
  const addPkg = () => {
    const v = pkgIn.value.trim();
    if (!/^[A-Za-z][\w]*(\.[\w]+)+$/.test(v)) { toast(t('set.pkgInvalid'), 'error'); return; }
    const cur = [...((state.settings && state.settings.bypassProcesses) || [])];
    if (!cur.some((p) => procKey(p) === procKey(v))) save({ bypassProcesses: [...cur, v] });
    pkgIn.value = '';
  };
  pkgIn.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); addPkg(); } });
  const pkgRow = el('div', { class: 'toolbar u-toolbar-gap' }, [
    el('div', { class: 'toolbar-grow' }, [pkgIn]),
    btn(t('set.add'), { onClick: addPkg }),
  ]);
  const chooseAppsBtn = btn(t('set.addAppBtn'), { onClick: openBypassAppModal });
  const isAndroidApps = document.body.classList.contains('is-android') || state.platform === 'android';
  const bypassAppsBlock = el('div', {}, [
    el('div', { class: 'bypass-apps-head' }, [
      bypassAppsTitle,
      chooseAppsBtn,
    ]),
    el('div', { class: 'bypass-warn', text: isAndroidApps ? t('set.bypassRealIpWarnAndroid') : t('set.bypassRealIpWarn') }),
    bypassReconnectBar,
    bypassEmptyEl,
    bypassRowsEl,
    pkgRow,
  ]);

  const bypassCount = el('span', { class: 'count-pill', hidden: true });
  const bypassCard = el('div', { class: 'card' }, [
    el('div', { class: 'setting-row' }, [
      el('div', { class: 'row-main' }, [el('div', { class: 'row-title', text: t('set.bypassTitle') })]),
      bypassCount,
    ]),
    el('div', { class: 'bypass-body' }, [
      bypassDomainsBlock,
      bypassAppsBlock,
    ]),
  ]);

  const isAndroidBoot = document.body.classList.contains('is-android') || state.platform === 'android';
  wrap.append(
    el('div', { class: 'view-head' }, [el('h1', { class: 'view-title', text: t('nav.settings') })]),
    el('h2', { class: 'section-label', text: t('set.sec.account') }),
    el('div', { class: 'card' }, [
      el('div', { class: 'setting-row' }, [
        el('div', { class: 'row-main' }, [acctEmailEl, acctSubEl]),
        acctActions,
      ]),
    ]),
    el('h2', { class: 'section-label', text: isAndroidBoot ? t('set.sec.protectionAndroid') : t('set.sec.protection') }),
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
    el('h2', { class: 'section-label', text: t('set.sec.appearance') }),
    el('div', { class: 'card' }, [
      row(t('set.theme'), themeSeg),
      el('div', { class: 'row-sep' }),
      row(t('set.lang'), langSeg),
    ]),
    el('h2', { class: 'section-label', text: isAndroidBoot ? t('set.sec.advancedAndroid') : t('set.sec.advanced') }),
    bypassCard,
    el('details', { class: 'card details-box u-mt-12' }, [
      el('summary', {}, [document.createTextNode(`${t('set.advancedDetails')} `), disclosureIcon(13)]),
      el('div', { class: 'details-pad' }, [
        row(t('set.transport'), transportSeg),
        row(t('set.socks'), socksIn),
        row(t('set.http'), httpIn),
        portHint,
        row(t('set.doh'), el('div', { class: 'doh-field' }, [dohIn])),
        row(t('set.saveLogs'), saveLogs),
        row(t('set.verbose'), verboseLogs),
      ]),
    ]),
    el('div', { class: 'card u-mt-12' }, [
      el('div', { class: 'setting-row' }, [
        verEl,
        el('div', { class: 'notice-actions' }, [
          btn(t('set.diag'), { onClick: copyDiagnostics }),
          diagShareBtn,
        ]),
      ]),
    ]),
  );

  const update = () => {
    const cfg = state.settings || {};
    const connected = state.status && state.status.state === 'connected';
    const signedIn = !!(state.user && state.user.signedIn);
    const activeAcc = (state.accounts || []).find((a) => a.active) || {};
    const acctEmail = signedIn ? (state.user.email || activeAcc.email || '') : '';
    const sig = JSON.stringify([cfg, connected, state.version, state.platform, signedIn, acctEmail, activeAcc.exhausted, activeAcc.quotaLeft, activeAcc.quotaMax, activeAcc.subscribed]);
    if (sig === lastSig) return;
    lastSig = sig;

    setText(acctEmailEl, signedIn ? acctEmail : t('set.accountSignedOut'));
    acctSubEl.replaceChildren();
    const quotaDetail = signedIn ? accountQuotaDetail(activeAcc) : null;
    if (quotaDetail) acctSubEl.append(quotaDetail);
    acctSubEl.hidden = !quotaDetail;
    acctManageBtn.hidden = !signedIn;
    acctSignoutBtn.hidden = !signedIn;
    acctSigninBtn.hidden = signedIn;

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
    sysProxySub.hidden = !cfg.tunMode;
    // Windows-only rows have no meaning in the Android app.
    const isAndroid = state.platform === 'android';
    diagShareBtn.hidden = !isAndroid;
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
        onClick: () => save({ bypassDomains: domains.filter((x) => x !== d) }),
      }, [closeIcon(12)]);
      removeBtn.setAttribute('aria-label', t('acct.remove', { email: d }));
      return el('span', { class: 'chip' }, [el('span', { text: d }), removeBtn]);
    }));

    const apps = Array.isArray(cfg.bypassProcesses) ? cfg.bypassProcesses : [];
    renderBypassRows(apps);
    const ruleCount = domains.length + apps.length;
    bypassCount.hidden = ruleCount === 0;
    setText(bypassCount, t('set.bypassRules', { n: ruleCount }));
    updateBypassReconnect();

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
  let programmaticScrollUntil = 0;

  const summary = el('div', { class: 'notice u-mb-10', hidden: true });
  const searchIn = el('input', { class: 'input logs-filter-input', type: 'search', placeholder: t('logs.filter'), 'aria-label': t('logs.filter'), title: 'Ctrl+F' });
  const lvlSeg = seg([['ALL', t('logs.all')], ['INFO', t('logs.lvlInfo')], ['DEBUG', t('logs.lvlDebug')], ['WARN', t('logs.lvlWarn')], ['ERROR', t('logs.lvlError')]], 'ALL', t('logs.level'), (v) => { lvl = v; rebuild(); });
  const followBtn = btn(t('logs.following'), { size: 'sm', onClick: () => { follow = !follow; syncFollowBtns(); if (follow) { programmaticScrollUntil = Date.now() + 300; box.scrollTop = box.scrollHeight; } } });
  const jumpBtn = btn(t('logs.jump'), { size: 'sm', onClick: () => { follow = true; syncFollowBtns(); programmaticScrollUntil = Date.now() + 300; box.scrollTop = box.scrollHeight; } });
  jumpBtn.hidden = true;
  const undoBtn = btn(t('logs.undo'), { size: 'sm', onClick: undoClear });
  undoBtn.hidden = true;
  const box = el('div', {
    class: 'logs-box',
    tabindex: '0',
    role: 'log',
    'aria-live': 'off',
    'aria-label': t('nav.logs'),
  });
  // Scrolling up pauses follow (previously every poll yanked the reader
  // back to the bottom); Jump returns to the live tail.
  box.addEventListener('scroll', () => {
    if (!follow) return;
    if (Date.now() < programmaticScrollUntil) return;
    const nearBottom = box.scrollTop + box.clientHeight >= box.scrollHeight - 8;
    if (!nearBottom) {
      follow = false;
      syncFollowBtns();
    }
  }, { passive: true });
  function syncFollowBtns() {
    followBtn.className = `btn is-sm ${follow ? 'is-following' : ''}`;
    followBtn.textContent = follow ? t('logs.following') : t('logs.paused');
    followBtn.setAttribute('aria-pressed', String(follow));
    jumpBtn.hidden = follow;
  }
  syncFollowBtns();
  let clearedStash = null;
  let clearedErrorHidden = false;
  function undoClear() {
    if (!clearedStash) return;
    records = [...clearedStash.records, ...records];
    clearedStash = null;
    clearedErrorHidden = false;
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
  // UI-41 (XF-A-07/XF-W-10): Clear shares the bordered button chrome and
  // is disabled while there is nothing to clear.
  const clearBtn = btn(t('logs.clear'), {
    size: 'sm',
    onClick: () => {
      if (!records.length) return;
      clearedStash = { records };
      records = [];
      clearedErrorHidden = true;
      undoBtn.hidden = false;
      rebuild();
      haptic('confirm');
      toast(t('logs.cleared'));
    },
  });
  function syncClearBtn() {
    clearBtn.disabled = !records.length;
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
      clearBtn,
    ]),
    box,
  );
  searchIn.addEventListener('input', rebuild);

  function summaryActions() {
    const actions = [btn(t('set.diag'), { size: 'sm', onClick: copyDiagnostics })];
    if (state.platform === 'android') {
      actions.push(btn(t('common.share'), { size: 'sm', onClick: shareDiagnostics }));
    }
    return el('div', { class: 'notice-actions' }, actions);
  }

  function renderSummary() {
    const st = state.status || {};
    const errRec = [...records].reverse().find((r) => String(r.entry.level).toUpperCase() === 'ERROR');
    // Expected sinkhole refusals are not warnings worth alarming about.
    const warnRec = [...records].reverse().find(
      (r) => String(r.entry.level).toUpperCase() === 'WARN'
        && !String(r.entry.message).includes('(sinkhole)'),
    );
    if ((st.state === 'error' && !clearedErrorHidden) || errRec) {
      clearedErrorHidden = false;
      const msg = (st.error || (errRec && errRec.entry.message) || '');
      const info = describeError(msg);
      summary.hidden = false;
      summary.className = 'notice is-error';
      const tunIssueText = state.platform === 'android' ? t('mode.vpnPerm') : t('logs.tunIssue');
      summary.replaceChildren(
        el('div', {}, [el('div', { class: 'notice-title', text: t('logs.issueTitle') }), el('div', { class: 'notice-text', text: info.code === 'tun' ? tunIssueText : (info.code === 'quic' ? t('logs.quicIssue') : info.text) })]),
        summaryActions(),
      );
    } else if (warnRec) {
      summary.hidden = false;
      summary.className = 'notice is-warn';
      summary.replaceChildren(
        el('div', {}, [el('div', { class: 'notice-title', text: t('logs.warnTitle') }), el('div', { class: 'notice-text', text: t('logs.warnText') })]),
        summaryActions(),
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
    box.replaceChildren(...(list.length ? list.map(renderRow) : [el('div', { class: 'row-sub empty-row', text: t('logs.empty') })]));
    if (follow) { programmaticScrollUntil = Date.now() + 300; box.scrollTop = box.scrollHeight; }
    syncCopyBtn();
    syncClearBtn();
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
        if (follow) { programmaticScrollUntil = Date.now() + 300; box.scrollTop = box.scrollHeight; }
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
    const offlineHint = state.platform === 'android' ? t('common.offlineTextAndroid') : t('common.offlineText');
    text = `${t('common.offline')} — ${offlineHint}`;
  }
  if (key !== bannerKey) {
    bannerKey = key;
    host.hidden = !key;
    host.className = `banner ${isError ? 'is-error' : ''}`.trim();
    host.textContent = text;
  }
}

// UI-10 / MO-A-01: place the mobile active pill from the active tab's real
// geometry (physical left origin) so RTL and LTR need no sign math. Snap on
// first paint, resize and locale flips; animate only on user tab taps.
function positionTabsIndicator(activeBtn, animate) {
  const indicator = document.getElementById('tabsIndicator');
  const nav = document.getElementById('navTabs');
  if (!indicator || !nav || !activeBtn) return;
  const navRect = nav.getBoundingClientRect();
  const btnRect = activeBtn.getBoundingClientRect();
  if (!navRect.width || !btnRect.width) return;
  const x = Math.round(btnRect.left - navRect.left);
  const w = Math.round(btnRect.width);
  const sig = `${x}:${w}`;
  const reduced = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  const shouldAnimate = !!(animate && !reduced && tabsIndicatorReady && tabsIndicatorSig && sig !== tabsIndicatorSig);
  indicator.style.transition = shouldAnimate ? 'transform 180ms cubic-bezier(0.23, 1, 0.32, 1)' : 'none';
  indicator.style.width = `${w}px`;
  indicator.style.transform = `translate3d(${x}px, 0, 0)`;
  tabsIndicatorSig = sig;
  tabsIndicatorReady = true;
}

function updateTopbar() {
  const signedIn = !!(state.user && state.user.signedIn);
  const tabs = document.querySelectorAll('#navTabs .tab');
  let activeBtn = null;
  for (const b of tabs) {
    const label = b.querySelector('.tab-label');
    setText(label || b, t(`nav.${b.dataset.view}`));
    // UI-54 (LP-W-09): surface the Ctrl+1..4 tab shortcuts on hover.
    const viewIdx = ['vpn', 'locations', 'settings', 'logs'].indexOf(b.dataset.view);
    if (viewIdx >= 0) b.title = `${t(`nav.${b.dataset.view}`)} (Ctrl+${viewIdx + 1})`;
    const isActive = b.dataset.view === activeView;
    b.classList.toggle('is-active', isActive);
    if (isActive) {
      activeBtn = b;
      b.setAttribute('aria-current', 'page');
    } else b.removeAttribute('aria-current');
    // UX-W-15: protected tabs are visibly locked while signed out (a click
    // explains itself via navigate() instead of silently bouncing).
    const locked = !signedIn && (b.dataset.view === 'settings' || b.dataset.view === 'logs');
    b.classList.toggle('is-locked', locked);
    if (locked) b.setAttribute('aria-disabled', 'true');
    else b.removeAttribute('aria-disabled');
  }
  const animateIndicator = tabsIndicatorAnimateNext;
  tabsIndicatorAnimateNext = false;
  positionTabsIndicator(activeBtn, animateIndicator);
  const nav = document.getElementById('navTabs');
  if (nav) nav.setAttribute('aria-label', t('win.views'));
  const cmdBtn = document.getElementById('cmdBtn');
  if (cmdBtn) cmdBtn.setAttribute('aria-label', t('win.commands'));
  const skipLink = document.querySelector('.skip-link');
  if (skipLink) setText(skipLink, t('skip.link'));
  const dot = document.getElementById('brandDot');
  const s = (state.status && state.status.state) || 'disconnected';
  // Blocked must never read as a green "protected" dot. UI-48 (MO-W-05):
  // degraded/unprotected mirror the status-card warn tone here too.
  if (dot) {
    const st2 = state.status || {};
    const degraded2 = s === 'connected' && (!!st2.exitError || !!(typeof st2.error === 'string' && st2.error.trim()) || !!st2.unprotected);
    dot.dataset.tone = st2.blocked ? 'warn' : (s === 'connected' ? (st2.verifying ? 'busy' : (degraded2 ? 'warn' : 'ok')) : (s === 'connecting' || s === 'disconnecting' ? 'busy' : (s === 'error' ? 'error' : 'idle')));
  }

  const acct = document.getElementById('acctBtn');
  // With bottom navigation on phone widths there is room for a truncated
  // email address in the top bar (full menu stays on tap).
  const narrow = window.innerWidth < 360;
  const acctLabel = signedIn
    ? (narrow ? String(state.user.email || '?').charAt(0).toUpperCase()
              : (state.user.email || t('acct.title')))
    : t('cta.signin');
  const fullAcctLabel = signedIn ? (state.user.email || t('acct.title')) : t('cta.signin');
  setText(acct.querySelector('.acct-pill-label') || acct, acctLabel);
  // UI-65 (A11Y-A-07): keep the full accessible name when truncated to 1 letter.
  acct.setAttribute('aria-label', fullAcctLabel);
  acct.onclick = () => (signedIn ? openAccountModal() : openLoginModal());

  const maxBtn = document.getElementById('tbMax');
  if (maxBtn) {
    // LP-W-03: toggle the two crisp inline SVGs instead of font-drawn glyphs.
    maxBtn.classList.toggle('is-maximized', !!state.maximized);
    maxBtn.setAttribute('aria-label', state.maximized ? t('win.restore') : t('win.maximize'));
  }
  const minBtn = document.getElementById('tbMin');
  if (minBtn) minBtn.setAttribute('aria-label', t('win.minimize'));
  const closeBtnEl = document.getElementById('tbClose');
  if (closeBtnEl) {
    const closesToTray = !state.settings || state.settings.closeToTray !== false;
    closeBtnEl.setAttribute('aria-label', closesToTray ? t('win.close') : t('win.quit'));
  }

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
let activeViewAnim = null;
let tabsIndicatorSig = '';
let tabsIndicatorReady = false;
let tabsIndicatorAnimateNext = false;

function showView(name) {
  const order = ['vpn', 'locations', 'settings', 'logs'];
  const prevName = activeView;
  const prev = views[prevName];
  const next = gateView(views[name] ? name : 'vpn');
  if (prev && prev.onLeave && prevName !== next) prev.onLeave();
  activeView = next;
  syncBackCapability();
  const vp = document.getElementById('viewport');
  const nextRoot = views[activeView].root;
  // MO-W-03: cancel any in-flight view animation before swapping roots so
  // rapid tab clicks never leave an old WAAPI animation driving the new DOM.
  if (activeViewAnim) {
    activeViewAnim.cancel();
    activeViewAnim = null;
  }
  vp.replaceChildren(nextRoot);
  if (views[activeView].onEnter) views[activeView].onEnter();
  views[activeView].update();
  updateTopbar();

  // Crisp, zero-flash tab transition: pause the flag canvas briefly so
  // the GPU isn't re-blurring a live 30fps canvas while switching views.
  const reduced = window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  if (hasMountedView && prevName !== next && !navFromKeyboard && !reduced && typeof nextRoot.animate === 'function') {
    const isAndroid = document.body.classList.contains('is-android');
    // UI-51 (MO-A-06): pause length tracks the transition (130ms Android).
    pauseFlagTemporarily(isAndroid ? 140 : 180);
    const fromIdx = order.indexOf(prevName);
    const toIdx = order.indexOf(next);
    const rtl = document.documentElement.dir === 'rtl' ? -1 : 1;
    const dir = toIdx > fromIdx ? 1 : -1;
    const frames = isAndroid
      ? [{ opacity: 0.68 }, { opacity: 1 }]
      : [
          { opacity: 0.72, transform: `translate3d(${dir * rtl * 8}px, 0, 0)` },
          { opacity: 1, transform: 'translate3d(0, 0, 0)' },
        ];
    activeViewAnim = nextRoot.animate(frames, {
      duration: isAndroid ? 130 : 160,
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
  // UI-02: peer tabs share one history entry (Material 3 single-root).
  // Pushing per-tab entries let Android's Back pop straight back into the
  // view the user just left; replaceState + showView keeps Back predictable.
  if (`#/${next}` !== location.hash) history.replaceState(null, '', `#/${next}`);
  showView(next);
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
        // LP-W-02: RTL scrollbars sit on the left edge; check each node's
        // computed direction so LTR panes inside RTL still test the right.
        const isRtl = getComputedStyle(node).direction === 'rtl';
        const onBar = isRtl
          ? e.clientX >= rect.left && e.clientX <= rect.left + 16
          : e.clientX >= rect.right - 16 && e.clientX <= rect.right;
        if (onBar) return true;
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
      tabsIndicatorAnimateNext = true;
      navigate(b.dataset.view);
    }
  });
  document.getElementById('brandBtn').addEventListener('click', () => navigate('vpn'));
  document.getElementById('cmdBtn').addEventListener('click', openCommandModal);
  // A11Y-W-06: move focus to main without changing the SPA route hash.
  const skipLink = document.querySelector('.skip-link');
  const viewport = document.getElementById('viewport');
  if (skipLink && viewport) {
    skipLink.addEventListener('click', (e) => {
      e.preventDefault();
      viewport.focus({ preventScroll: true });
      viewport.scrollIntoView({ block: 'start' });
    });
  }

  document.addEventListener('keydown', (e) => {
    // UI-54 (LP-W-09): Alt+Space fallback to the native system menu when
    // the keystroke reaches the WebView instead of the host subclass.
    if (e.altKey && e.key === ' ') {
      e.preventDefault();
      endpoints.windowAction('system-menu').catch(() => {});
      return;
    }
    if (e.key === 'Escape' && modalStack.length) {
      e.preventDefault();
      modalStack[modalStack.length - 1].close();
      return;
    }
    // XF-W-02: Ctrl+K toggles the palette closed; it does not stack on other modals.
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
      e.preventDefault();
      if (commandPaletteClose) commandPaletteClose();
      else if (!modalStack.length) openCommandModal();
      return;
    }
    if (modalStack.length) return;
    if ((e.ctrlKey || e.metaKey) && ['1', '2', '3', '4'].includes(e.key)) {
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
      else if (activeView === 'settings') {
        const firstInput = views.settings.root.querySelector('input:not([disabled]):not([hidden])');
        if (firstInput) firstInput.focus();
      } else { navigate('locations'); requestAnimationFrame(() => views.locations.focusSearch()); }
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
