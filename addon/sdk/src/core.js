/* Protocol v1 client: the handshake, one MessagePort per load, a request queue until the port arrives, and diag reporting. */
const AB = 1;
let uid = 0;
const MAX_REQUEST = 320 * 1024;

class HaError extends Error {
  constructor(code, message) { super(message); this.name = 'HaError'; this.code = code; }
}

const core = { port: null, queue: [], nextId: 1, pending: new Map(), events: new Map(), session: null, ctx: null, ctxCbs: new Set(), readyOk: null, readyFail: null, diagCount: 0 };
const ready = new Promise((res, rej) => { core.readyOk = res; core.readyFail = rej; });
ready.catch(() => {});

function post(msg) { if (core.port) core.port.postMessage(msg); else core.queue.push(msg); }

function request(op, args) {
  const msg = { id: 0, op, args: args || {} };
  let size = 0;
  try { size = JSON.stringify(msg).length; } catch (e) { return Promise.reject(new HaError('invalid', `${op}: the request is not JSON data.`)); }
  if (size > MAX_REQUEST) return Promise.reject(new HaError('too_large', `${op}: the request is larger than 320 KiB.`));
  return new Promise((resolve, reject) => {
    msg.id = core.nextId++;
    core.pending.set(msg.id, { resolve, reject });
    post(msg);
  });
}

/* A subscription request: its handler is registered before the post, so no event is missed, and kept until unsubscribe(id). */
function requestSub(op, args, onEvent, onPost) {
  const id = core.nextId++;
  core.events.set(id, onEvent);
  return new Promise((resolve, reject) => {
    core.pending.set(id, { resolve: result => resolve({ id, result }), reject });
    post({ id, op, args: args || {} });
    if (onPost) onPost(id);
  });
}

/* Ends a subscription, answered or not: one still queued is never sent, its waiter gets `cancelled`, later answers and
   events are ignored, and the panel closes one Home Assistant has not answered yet when the answer lands. */
function unsubscribe(id) {
  const queued = core.queue.findIndex(m => m.id === id);
  if (queued >= 0) core.queue.splice(queued, 1);
  else post({ id: core.nextId++, op: 'unsubscribe', args: { sub: id } });
  const p = core.pending.get(id);
  core.pending.delete(id); core.events.delete(id);
  if (p) p.reject(new HaError('cancelled', 'The subscription was closed.'));
}

function onPortMessage(ev) {
  const d = ev.data;
  if (!d || typeof d !== 'object') return;
  if (d.event) {
    if (d.event === 'ctx') { setCtx(d.ctx); return; }
    if (d.event === 'connection') { onConnection(d); return; }
    const h = core.events.get(d.sub);
    if (h) { try { h(d); } catch (e) { diag('error', `event handler: ${e && e.message}`, e && e.stack); } }
    return;
  }
  const p = core.pending.get(d.id);
  if (!p) return;
  core.pending.delete(d.id);
  if (d.ok) p.resolve(d.result);
  else p.reject(new HaError((d.error && d.error.code) || 'error', (d.error && d.error.message) || 'The request failed.'));
}

function adopt(port, init) {
  core.port = port;
  core.session = init.session || null;
  port.onmessage = onPortMessage;
  setCtx(init.ctx || {}, true);
  for (const m of core.queue.splice(0)) port.postMessage(m);
  core.readyOk(core.ctx);
}

function handshake() {
  let tries = 0, timer = 0;
  const hello = () => { try { window.parent.postMessage({ ab: AB, type: 'hello' }, '*'); } catch (e) { /* no parent */ } };
  const onMsg = e => {
    const d = e.data;
    if (e.source !== window.parent || !d || d.ab !== AB || d.type !== 'init' || !e.ports || !e.ports[0]) return;
    window.removeEventListener('message', onMsg);
    clearInterval(timer);
    adopt(e.ports[0], d);
  };
  window.addEventListener('message', onMsg);
  hello();
  // The panel hands out one port per load; a repeated hello is ignored once it has.
  timer = setInterval(() => {
    if (core.port) { clearInterval(timer); return; }
    if (++tries > 40) {
      clearInterval(timer);
      window.removeEventListener('message', onMsg);
      core.readyFail(new HaError('no_panel', 'This app runs inside its Home Assistant panel and did not get a connection.'));
      return;
    }
    hello();
  }, 250);
}

/* diag: errors reach the check harness; a runaway loop is capped. */
function diag(level, message, stack) {
  if (core.diagCount >= 50) return;
  core.diagCount++;
  post({ id: core.nextId++, op: 'diag', args: { level, message: String(message).slice(0, 2000), stack: stack ? String(stack).slice(0, 4000) : '' } });
}

function installDiagHooks() {
  window.addEventListener('error', e => diag('error', e.message || 'Script error', e.error && e.error.stack));
  window.addEventListener('unhandledrejection', e => { const r = e.reason; diag('error', `Unhandled rejection: ${(r && r.message) || r}`, r && r.stack); });
  const orig = console.error.bind(console);
  let busy = false;
  console.error = (...args) => {
    orig(...args);
    if (busy) return;
    busy = true;
    try { diag('error', args.map(a => (a instanceof Error ? a.message : typeof a === 'string' ? a : JSON.stringify(a))).join(' ')); } catch (e) { /* unserialisable argument */ } finally { busy = false; }
  };
}
