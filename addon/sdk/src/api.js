/* The public surface: the frozen global `ha`. */
function cleanSpec(o) { const r = {}; for (const [k, v] of Object.entries(o)) if (v !== undefined) r[k] = v; return r; }

function renderApi(el, spec, options) {
  if (!(el instanceof Element)) throw new HaError('invalid', 'ha.ui.render needs an element to draw into.');
  el.classList.add('ab-root');
  const scope = createScope(el, spec, options);
  return { update: next => scope.setSpec(next), destroy: () => scope.destroy() };
}

function widgetConstructor(type) {
  return (config, extra) => {
    const host = document.createElement('div');
    host.className = 'ab-root ab-w';
    let cfg = { ...(config || {}) };
    const x = extra || {};
    const specOf = () => cleanSpec({ state: x.state, tick: x.tick, cards: [{ widgets: [{ type, ...cfg }] }] });
    const scope = createScope(host, specOf(), { bare: true });
    host.update = partial => { cfg = { ...cfg, ...(partial || {}) }; scope.setSpec(specOf()); };
    host.destroy = () => scope.destroy();
    return host;
  };
}

function cardApi(config) {
  const c = config || {};
  const el = document.createElement('section');
  el.className = 'ab-pcard';
  const title = document.createElement('h4');
  el.appendChild(title);
  const kids = [];
  const setTitle = t => { title.textContent = t || ''; title.hidden = !t; };
  setTitle(c.title);
  for (const w of c.widgets || []) {
    const node = w instanceof Node ? w : widgetConstructor(w.type)(w);
    if (typeof node.destroy === 'function') kids.push(node);
    el.appendChild(node);
  }
  el.update = partial => { if (partial && 'title' in partial) setTitle(partial.title); };
  el.destroy = () => { for (const k of kids) k.destroy(); el.remove(); };
  return el;
}

function defaultsApi(type, config) {
  if (!WIDGETS[type]) throw new HaError('invalid', `ha.ui.defaults: "${type}" is not a widget type. Use one of ${Object.keys(WIDGETS).join(', ')}.`);
  uiDefaults[type] = { ...(uiDefaults[type] || {}), ...(config || {}) };
}

function optionsApi(o) {
  for (const [k, v] of Object.entries(o || {})) {
    if (!(k in uiOpts)) throw new HaError('invalid', `ha.ui.options: "${k}" is not an option. Use undo, confirm, sliderLive.`);
    uiOpts[k] = !!v;
  }
  return { ...uiOpts };
}

function schemaApi(type) {
  const d = WIDGETS[type];
  if (!d) throw new HaError('invalid', `ha.ui.schema: "${type}" is not a widget type.`);
  return { fields: Object.keys(d.fields), extra: Object.keys({ ...COMMON, ...(d.extra || {}) }) };
}

async function fetchApi(url, o) {
  const opts = o || {};
  if (opts.body !== undefined && typeof opts.body !== 'string') throw new HaError('invalid', 'ha.fetch: body must be a string.');
  const args = { url, method: opts.method || 'GET', headers: opts.headers || {} };
  if (opts.body !== undefined) args.body = opts.body;
  const res = await request('fetch', args);
  const raw = () => {
    if (res.encoding === 'base64') { const bin = atob(res.body || ''); return new TextDecoder().decode(Uint8Array.from(bin, ch => ch.charCodeAt(0))); }
    return res.body || '';
  };
  return { status: res.status, ok: res.status >= 200 && res.status < 300, headers: { 'content-type': res.content_type || '' }, truncated: !!res.truncated, text: async () => raw(), json: async () => JSON.parse(raw()) };
}

function buildApi() {
  const ctors = {};
  for (const t of Object.keys(WIDGETS)) ctors[t] = widgetConstructor(t);
  const ui = Object.freeze({
    ...ctors,
    render: renderApi, card: cardApi, defaults: defaultsApi, options: optionsApi, dialog: dialogApi, toast: toastApi, icon: iconApi,
    registerIcons, schema: schemaApi, types: Object.freeze(Object.keys(WIDGETS)),
  });
  const store = Object.freeze({
    get: async what => { const r = await request('store_get', { what }); return r && r.value !== undefined ? r.value : null; },
    set: async (what, value) => { await request('store_set', { what, value }); },
  });
  const api = {
    ready, onCtx, entities: entitiesApi, history: historyApi, ui, states: statesApi, state: stateApi, subscribe: subscribeApi, call: callApi, store, fetch: fetchApi, HaError,
  };
  Object.defineProperty(api, 'ctx', { enumerable: true, get: () => core.ctx });
  return Object.freeze(api);
}

installDiagHooks();
installTips();
Object.defineProperty(window, 'ha', { value: buildApi(), enumerable: true });
handshake();
