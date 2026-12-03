import { S, ui } from './state.js';
import { getText, socket } from './api.js';
import { $, esc } from './util.js';
import { isHello, outerDoc } from './frame.js';

// The builder is the panel for a preview: the page runs in the same outer frame as in Home Assistant
// (frame.js), and the builder answers its hello with a port and relays port messages over the preview websocket.
let cur = null;

export function unmountPreview() {
  if (!cur) return;
  try { cur.ws.close(); } catch { /* already closed */ }
  try { cur.port && cur.port.close(); } catch { /* already closed */ }
  window.removeEventListener('message', cur.onHello);
  cur = null;
}

function ctxOf(session) {
  const cfg = session.config || {};
  return {
    user: session.user, app: session.app,
    locale: { language: navigator.language || 'en', number_format: 'language', time_format: 'language', date_format: 'language', first_weekday: 'language', time_zone: 'local' },
    time_zone: Intl.DateTimeFormat().resolvedOptions().timeZone || cfg.time_zone || 'UTC',
    units: cfg.units || {}, currency: cfg.currency || 'USD', country: cfg.country || '',
    theme: { mode: S.theme, tokens: {} }, reduced_motion: matchMedia('(prefers-reduced-motion: reduce)').matches
  };
}

const lost = id => ({ id, ok: false, error: { code: 'connection_lost', message: 'The preview lost its connection. Open the preview again.' } });

export async function mountPreview(appId, n, host) {
  unmountPreview();
  host.innerHTML = '<div class="placeholder">Loading the preview</div>';
  S.calls = []; renderCalls();
  let page;
  try { page = await getText(`/api/apps/${appId}/versions/${n}/page`); } catch { host.innerHTML = '<div class="placeholder">The preview page could not be loaded.</div>'; return; }
  const frame = document.createElement('iframe');
  frame.setAttribute('sandbox', 'allow-scripts');
  frame.setAttribute('referrerpolicy', 'no-referrer');
  frame.title = `Preview of ${S.app ? S.app.name : 'the app'}`;
  frame.className = 'pframe';
  const ws = socket(`/api/apps/${appId}/versions/${n}/preview`);
  const state = { ws, port: null, queue: [], open: false, session: null, frame, gotHello: false, pending: new Set() };
  cur = state;
  const fallbackSession = () => ({ app: { id: appId, name: S.app ? S.app.name : appId, version: n }, user: S.session.user, config: {} });
  const init = () => {
    if (!state.gotHello || !state.open || state.port) return;
    const ch = new MessageChannel();
    state.port = ch.port1;
    // Every request gets an answer: one the socket has not answered when it closes, or one made after, gets an error.
    ch.port1.onmessage = m => {
      const d = m.data, id = d && Number.isInteger(d.id) ? d.id : null;
      if (!state.open) { if (id !== null) ch.port1.postMessage(lost(id)); return; }
      if (id !== null) state.pending.add(id);
      ws.send(JSON.stringify(d));
    };
    frame.contentWindow.postMessage({ ab: 1, type: 'init', session: state.session || fallbackSession(), ctx: ctxOf(state.session || fallbackSession()) }, '*', [ch.port2]);
  };
  state.onHello = e => {
    if (state.gotHello || state.port || !isHello(e, frame)) return;
    state.gotHello = true;
    if (state.open) setTimeout(init, state.session ? 0 : 400); // the server may send the session just after open
  };
  window.addEventListener('message', state.onHello);
  ws.onopen = () => { state.open = true; init(); };
  ws.onmessage = e => {
    let d; try { d = JSON.parse(e.data); } catch { return; }
    if (d.event === 'session') { state.session = d.session; return; }
    if (d.event === 'call') { S.calls.unshift(d); S.calls = S.calls.slice(0, 6); renderCalls(); return; }
    if (Number.isInteger(d.id)) state.pending.delete(d.id);
    if (state.port) state.port.postMessage(d);
  };
  ws.onclose = () => {
    state.open = false;
    if (state.port) for (const id of state.pending) state.port.postMessage(lost(id));
    state.pending.clear();
  };
  // A second load means the page navigated its frame; the preview stops, as the panel does.
  let loads = 0;
  frame.addEventListener('load', () => {
    if (++loads > 1 && cur === state) {
      unmountPreview();
      host.innerHTML = '<div class="placeholder">The app tried to leave its page and was stopped.</div>';
    }
  });
  frame.srcdoc = outerDoc(page);
  host.innerHTML = '';
  host.appendChild(frame);
}

const callLabel = c => c.call || (c.domain ? `${c.domain}.${c.service}` : c.service || 'call');
const callTarget = c => { const t = c.target; if (!t) return ''; if (typeof t === 'string') return t; if (Array.isArray(t)) return t.join(', '); return Object.values(t).flat().join(', '); };
export function renderCalls() {
  const el = $('calllog'); if (!el) return;
  el.innerHTML = `<span>Service calls from this preview</span>${S.calls.length ? S.calls.map(c => {
    const t = callTarget(c), data = c.data && Object.keys(c.data).length ? JSON.stringify(c.data) : '';
    return `<div class="c"><svg class="ic sm" viewBox="0 0 24 24" aria-hidden="true"><path d="M5 12.5l4.5 4.5L19 7.5"/></svg><span>${esc(callLabel(c))}${t ? ` → ${esc(t)}` : ''}${data ? ` <span class="faint">${esc(data)}</span>` : ''}</span></div>`;
  }).join('') : '<span class="faint">None yet. Every call a button makes is listed here and not sent to your home.</span>'}`;
}
export const previewKey = () => (cur ? cur.key : '');
export function pushTheme() {
  if (cur && cur.port) cur.port.postMessage({ event: 'ctx', ctx: ctxOf(cur.session || { app: { id: S.appId }, user: S.session.user, config: {} }) });
}
