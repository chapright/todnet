// Lightweight control-plane API client for Todnet.

import { t } from './i18n.js';

function readToken() {
  // SEC-A-06: the token no longer lives in the DOM — the server sets it as
  // an httpOnly cookie on the boot-authorized page and same-origin fetches
  // carry it automatically. The meta read remains as a fallback for a
  // cached older HTML shell (header credential still accepted).
  const el = document.querySelector('meta[name="todnet-api-token"]');
  return el ? el.getAttribute('content') || '' : '';
}

export class ApiError extends Error {
  constructor(message, { status = 0, code = '' } = {}) {
    super(message);
    this.status = status;
    this.code = code;
  }
}

async function req(path, opts = {}, expectText = false) {
  const { timeoutMs = 10000, ...rest } = opts;
  const ctrl = new AbortController();
  let timedOut = false;
  const timer = setTimeout(() => { timedOut = true; ctrl.abort(); }, timeoutMs);
  const headers = { ...(rest.headers || {}) };
  const token = readToken();
  if (token) headers['X-Todnet-Token'] = token;
  if (rest.body && !headers['Content-Type']) headers['Content-Type'] = 'application/json';

  try {
    const res = await fetch(path, { ...rest, headers, signal: ctrl.signal, cache: 'no-store', credentials: 'same-origin' });
    if (expectText) {
      if (!res.ok) throw new ApiError(`Request failed (${res.status})`, { status: res.status });
      return { data: await res.text(), headers: res.headers };
    }
    const text = await res.text();
    let json = null;
    if (text) {
      try {
        json = JSON.parse(text);
      } catch {
        // A successful status with a non-JSON body is a broken service
        // (proxy page, half-written response), not an empty answer.
        // Treating it as null made callers act as if the request had
        // succeeded — a malformed sign-in answer closed the sheet as if
        // the user were signed in.
        throw new ApiError(`Request failed (${res.status})`, { status: res.status });
      }
    }
    if (!res.ok) {
      const code = (json && json.code) || '';
      let message = (json && json.error) || `Request failed (${res.status})`;
      // UX-W-02: a stable server code localises the message (err.code.*);
      // unmapped codes keep the server's (English, diagnostic) text.
      if (code) {
        const key = `err.code.${code}`;
        const localized = t(key);
        if (localized !== key) message = localized;
      }
      throw new ApiError(message, { status: res.status, code });
    }
    return { data: json, headers: res.headers };
  } catch (err) {
    if (timedOut) throw new ApiError('Local service did not answer in time', { code: 'request-timeout' });
    throw err;
  } finally {
    clearTimeout(timer);
  }
}

export const api = (path, opts) => req(path, opts, false).then((r) => r.data);
export const apiText = (path, opts) => req(path, opts, true).then((r) => r.data);

export const endpoints = {
  // RES-W-02: presenting the held locations revision lets the server omit
  // the unchanged list from the 1 Hz poll body.
  state: (rev) => api('/api/state' + (rev != null ? '?rev=' + encodeURIComponent(rev) : ''), { timeoutMs: 5000 }),
  connect: (body = {}) => api('/api/connect', { method: 'POST', body: JSON.stringify(body), timeoutMs: 120000 }),
  cancel: () => api('/api/cancel', { method: 'POST', timeoutMs: 5000 }),
  disconnect: () => api('/api/disconnect', { method: 'POST', timeoutMs: 30000 }),
  openURL: (url) => api('/api/open-url', { method: 'POST', body: JSON.stringify({ url }), timeoutMs: 5000 }),
  settings: (patch) => api('/api/settings', { method: 'POST', body: JSON.stringify(patch), timeoutMs: 10000 }),
  processes: () => api('/api/processes', { timeoutMs: 15000 }),
  processIcons: (paths) => api('/api/processes/icons', { method: 'POST', body: JSON.stringify({ paths }), timeoutMs: 10000 }),
  browseExe: () => api('/api/processes/browse', { method: 'POST', timeoutMs: 120000 }),
  locations: async (force) => {
    // UX-W-05: align client timeout with the server's 45 s fetch cap.
    const r = await req('/api/locations' + (force ? '?refresh=1' : ''), { timeoutMs: 46000 }, false);
    const rev = Number(r.headers.get('x-locations-revision'));
    return { data: r.data, revision: Number.isSafeInteger(rev) ? rev : null };
  },
  logs: (since) => api('/api/logs?since=' + encodeURIComponent(since), { timeoutMs: 10000 }),
  diagnostics: () => apiText('/api/diagnostics', { timeoutMs: 10000 }),
  login: (email, password) => api('/api/login', { method: 'POST', body: JSON.stringify({ email, password }), timeoutMs: 60000 }),
  loginCaptcha: (email, password, answer) => api('/api/login/captcha', { method: 'POST', body: JSON.stringify({ email, password, answer }), timeoutMs: 60000 }),
  verify: (code) => api('/api/verify', { method: 'POST', body: JSON.stringify({ code }), timeoutMs: 30000 }),
  verifyContinue: () => api('/api/verify/continue', { method: 'POST', timeoutMs: 30000 }),
  logout: () => api('/api/logout', { method: 'POST', timeoutMs: 10000 }),
  switchAccount: (email) => api('/api/accounts/switch', { method: 'POST', body: JSON.stringify({ email }), timeoutMs: 30000 }),
  removeAccount: (email) => api('/api/accounts/remove', { method: 'POST', body: JSON.stringify({ email }), timeoutMs: 30000 }),
  checkAccounts: () => api('/api/accounts/check', { method: 'POST', timeoutMs: 30000 }),
  elevate: () => api('/api/elevate', { method: 'POST', timeoutMs: 10000 }),
  ready: () => api('/api/ready', { method: 'POST', timeoutMs: 5000 }),
  windowAction: (action, extra) => api('/api/window', { method: 'POST', body: JSON.stringify({ action, ...(extra || {}) }), timeoutMs: 5000 }),
  trayNotice: (title, text) => api('/api/tray-notice', { method: 'POST', body: JSON.stringify({ title, text }), timeoutMs: 5000 }),
};
