// Every URL is built from the ingress base: a <base href> the server injects, else the directory of location.pathname.
export const BASE = (() => {
  const b = document.querySelector('base[href]');
  let p = b ? new URL(b.href, location.href).pathname : location.pathname;
  if (!p.endsWith('/')) p = p.replace(/[^/]*$/, '');
  return p;
})();
export const url = path => BASE + String(path).replace(/^\//, '');

export class ApiError extends Error {
  constructor(e) {
    super(e.message || 'The builder could not do that.');
    this.code = e.code || 'error';
    this.action = e.action || null;
  }
}
const NETWORK = { code: 'network', message: 'The builder did not answer.', action: { label: 'Reload', op: 'reload' } };

export async function api(method, path, body, raw) {
  const mut = method !== 'GET';
  let res;
  try {
    res = await fetch(url(path), {
      method,
      headers: { Accept: raw ? '*/*' : 'application/json', ...(mut ? { 'X-Requested-With': 'app-builder', 'Content-Type': 'application/json' } : {}) },
      body: mut && body !== undefined ? JSON.stringify(body) : undefined
    });
  } catch {
    throw new ApiError(NETWORK);
  }
  if (!res.ok) {
    let e = null;
    try { e = (await res.json()).error; } catch { /* not JSON */ }
    throw new ApiError(e || { code: `http_${res.status}`, message: 'The builder could not do that.', action: { label: 'Try again', op: 'retry' } });
  }
  if (raw) return res.text();
  const text = await res.text();
  return text ? JSON.parse(text) : {};
}
export const get = p => api('GET', p);
export const post = (p, b = {}) => api('POST', p, b);
export const put = (p, b = {}) => api('PUT', p, b);
export const getText = p => api('GET', p, undefined, true);

// handlers: {eventName: fn(data)}; returns the EventSource. The browser resends Last-Event-ID on reconnect.
export function sse(path, handlers, onError) {
  const es = new EventSource(url(path));
  for (const [name, fn] of Object.entries(handlers)) {
    es.addEventListener(name, e => { let d = null; try { d = JSON.parse(e.data); } catch { /* ignore a malformed frame */ } fn(d); });
  }
  if (onError) es.onerror = () => onError(es);
  return es;
}
export function wsUrl(path) {
  const p = path.startsWith(BASE) ? path : url(path);
  return `${location.protocol === 'https:' ? 'wss:' : 'ws:'}//${location.host}${p}`;
}
export function socket(path) {
  const ws = new WebSocket(wsUrl(path));
  ws.binaryType = 'arraybuffer';
  return ws;
}
