// Thin client for the local control plane. Every route here already existed
// before the redesign; nothing is renamed or removed.

// The control server injects a per-process token into the page it serves.
// Sending it back on every call is what keeps the loopback API private to
// this page and the native shell; a foreign origin cannot read the token.
const LOCAL_TOKEN = (() => {
  try {
    return document.querySelector('meta[name="todnet-api-token"]')?.content || '';
  } catch {
    return '';
  }
})();

export class ApiError extends Error {
  constructor(message, { status = 0, code = '' } = {}) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.code = code;
  }
}

async function parse(res) {
  const text = await res.text();
  let data = null;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      // A successful status with a body that is not JSON is a broken
      // service, not an empty answer: a proxy page, a half-written
      // response, a crash mid-send. Silently treating it as null made the
      // caller act as if the request had succeeded — a malformed sign-in
      // answer closed the sheet as if the account were signed in.
      throw new ApiError(`Request failed (${res.status})`, { status: res.status });
    }
  }
  if (!res.ok) {
    const msg = (data && (data.error || data.message)) || `Request failed (${res.status})`;
    throw new ApiError(msg, { status: res.status, code: (data && data.code) || '' });
  }
  return data;
}

function request(path, opts = {}) {
  const { timeoutMs = 0, ...fetchOptions } = opts;
  const headers = new Headers(fetchOptions.headers || {});
  if (fetchOptions.body && !headers.has('Content-Type')) {
    headers.set('Content-Type', 'application/json');
  }
  if (LOCAL_TOKEN) headers.set('X-Todnet-Token', LOCAL_TOKEN);
  const options = {
    ...fetchOptions,
    headers,
    cache: 'no-store',
  };
  if (!timeoutMs) {
    return { options, cleanup: () => {}, timedOut: () => false };
  }

  // Local control-plane reads must not wait forever. A native window is
  // shown from the first painted frame, so a stalled state response can no
  // longer keep that frame hidden.
  const controller = new AbortController();
  const externalSignal = fetchOptions.signal;
  let timedOut = false;
  const abortFromCaller = () => controller.abort();
  if (externalSignal) {
    if (externalSignal.aborted) controller.abort();
    else externalSignal.addEventListener('abort', abortFromCaller, { once: true });
  }
  options.signal = controller.signal;
  const timer = setTimeout(() => {
    timedOut = true;
    controller.abort();
  }, timeoutMs);
  return {
    options,
    cleanup: () => {
      clearTimeout(timer);
      if (externalSignal) externalSignal.removeEventListener('abort', abortFromCaller);
    },
    timedOut: () => timedOut,
  };
}

async function fetchRequest(path, opts = {}) {
  const pending = request(path, opts);
  try {
    return await fetch(path, pending.options);
  } catch (err) {
    if (pending.timedOut()) {
      throw new ApiError('The local service did not answer in time', {
        status: 0,
        code: 'request-timeout',
      });
    }
    throw err;
  } finally {
    pending.cleanup();
  }
}

export async function api(path, opts = {}) {
  const res = await fetchRequest(path, opts);
  return parse(res);
}

async function apiWithRevision(path, opts = {}) {
  const res = await fetchRequest(path, opts);
  const data = await parse(res);
  const rawHeader = res.headers.get('x-locations-revision');
  const raw = rawHeader === null ? Number.NaN : Number(rawHeader);
  return {
    data,
    revision: Number.isSafeInteger(raw) && raw >= 0 ? raw : null,
  };
}

export async function apiText(path, opts = {}) {
  // Use the same abort/timeout plumbing as JSON calls: a hanging diagnostics
  // endpoint used to block the Copy diagnostics button forever.
  const pending = request(path, opts);
  try {
    const res = await fetch(path, pending.options);
    if (!res.ok) throw new ApiError(`Request failed (${res.status})`, { status: res.status });
    return await res.text();
  } catch (err) {
    if (pending.timedOut()) {
      throw new ApiError('The local service did not answer in time', {
        status: 0,
        code: 'request-timeout',
      });
    }
    throw err;
  } finally {
    pending.cleanup();
  }
}

// Every call gets a deadline. A hung control service must never strand the
// UI in "connecting" with no way out: Cancel is only useful if it can be
// sent, and the diagnostics button must not wait forever either.
export const endpoints = {
  state: () => api('/api/state', { timeoutMs: 5000 }),
  connect: (body = {}) => api('/api/connect', {
    method: 'POST', body: JSON.stringify(body), timeoutMs: 120000,
  }),
  // Cancel abandons a connection attempt that is still running. It is a
  // separate request because the connect request is still in flight while
  // the attempt is in progress.
  cancel: () => api('/api/cancel', { method: 'POST', timeoutMs: 5000 }),
  disconnect: () => api('/api/disconnect', { method: 'POST', timeoutMs: 30000 }),
  openURL: (url) => api('/api/open-url', {
    method: 'POST', body: JSON.stringify({ url }), timeoutMs: 5000,
  }),
  settings: (next) => api('/api/settings', {
    method: 'POST', body: JSON.stringify(next), timeoutMs: 10000,
  }),
  locations: (force) => apiWithRevision(
    '/api/locations' + (force ? '?refresh=1' : ''),
    { timeoutMs: 20000 },
  ),
  logs: (since) => api('/api/logs?since=' + encodeURIComponent(since), { timeoutMs: 10000 }),
  diagnostics: () => apiText('/api/diagnostics', { timeoutMs: 10000 }),
  login: (email, password) => api('/api/login', {
    method: 'POST', body: JSON.stringify({ email, password }), timeoutMs: 60000,
  }),
  loginCaptcha: (email, password, answer) => api('/api/login/captcha', {
    method: 'POST', body: JSON.stringify({ email, password, answer }), timeoutMs: 60000,
  }),
  verify: (code) => api('/api/verify', {
    method: 'POST', body: JSON.stringify({ code }), timeoutMs: 30000,
  }),
  verifyContinue: () => api('/api/verify/continue', { method: 'POST', timeoutMs: 30000 }),
  logout: () => api('/api/logout', { method: 'POST', timeoutMs: 10000 }),
  switchAccount: (email) => api('/api/accounts/switch', {
    method: 'POST', body: JSON.stringify({ email }), timeoutMs: 30000,
  }),
  removeAccount: (email) => api('/api/accounts/remove', {
    method: 'POST', body: JSON.stringify({ email }), timeoutMs: 30000,
  }),
  checkAccounts: () => api('/api/accounts/check', { method: 'POST', timeoutMs: 30000 }),
  elevate: () => api('/api/elevate', { method: 'POST', timeoutMs: 10000 }),
  // ready tells the native host that the first frame is painted. The window
  // is created hidden and only shown after this, so launch never flashes an
  // empty frame. It is a no-op when the interface runs in a browser.
  ready: () => api('/api/ready', { method: 'POST', timeoutMs: 5000 }),
  // windowAction drives the app's own title bar: minimise, maximise,
  // restore, toggle-maximize, drag, close, and resize from an edge.
  windowAction: (action, extra) => api('/api/window', {
    method: 'POST', body: JSON.stringify({ action, ...(extra || {}) }), timeoutMs: 5000,
  }),
  // trayNotice carries the words of the balloon Windows draws when the
  // window is closed to the notification area. The balloon is not part of
  // the page, so the interface has to hand the text over.
  trayNotice: (title, text) => api('/api/tray-notice', {
    method: 'POST', body: JSON.stringify({ title, text }), timeoutMs: 5000,
  }),
};
