// Session history — device-local only. Never sent to the control server.
// Records a session on the connected -> disconnected transition so the Home
// screen can show the last few sessions when there is no live tunnel.

const KEY = 'todnet.history';
const MAX = 30;
let current = null;

function read() {
  try {
    const value = JSON.parse(localStorage.getItem(KEY) || '[]');
    return Array.isArray(value) ? value.filter((x) => x && typeof x === 'object') : [];
  } catch {
    return [];
  }
}

function write(list) {
  try { localStorage.setItem(KEY, JSON.stringify(list.slice(0, MAX))); } catch { /* private mode */ }
}

export function noteSessionStart(status) {
  if (!status || current) return;
  current = {
    countryCode: (status.location && status.location.countryCode) || '',
    countryName: (status.location && status.location.countryName) || '',
    startedAt: Date.now(),
    bytesUp: Number(status.bytesUp) || 0,
    bytesDown: Number(status.bytesDown) || 0,
  };
}

export function noteSessionEnd(status) {
  if (!current) return;
  const up = Math.max(0, (Number(status && status.bytesUp) || 0) - current.bytesUp);
  const down = Math.max(0, (Number(status && status.bytesDown) || 0) - current.bytesDown);
  write([{
    ...current,
    endedAt: Date.now(),
    bytesUp: up,
    bytesDown: down,
  }, ...read()]);
  current = null;
}

export function recentSessions(limit = 5) {
  return read().slice(0, limit);
}

export function clearSessions() {
  current = null;
  write([]);
}
