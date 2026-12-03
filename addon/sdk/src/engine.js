/* The render engine: a scope holds a spec's state and bindings, draws widgets into a host, and redraws when anything it shows changes. */
const SPEC_KEYS = ['state', 'tick', 'cards'];
const CARD_KEYS = ['title', 'show', 'widgets'];
const LOADING = Symbol('loading');
const XF = {
  timerLeft: (raw, s) => {
    const a = s.attributes || {}, dur = parseDuration(a.duration);
    if (s.state === 'active' && a.finishes_at) return Math.max(0, Math.round((new Date(a.finishes_at).getTime() - Date.now()) / 1000));
    if (s.state === 'paused') return parseDuration(a.remaining);
    return dur;
  },
  pct255: (raw, s) => (s.state === 'off' ? 0 : Math.round(N(raw) / 2.55) || 0), pct1: raw => Math.round(N(raw) * 100) };

function parseBinding(key, v) {
  if (typeof v === 'string' && isEntityId(v)) return { kind: 'entity', entity: v, as: 'auto' };
  if (v && typeof v === 'object' && !Array.isArray(v)) {
    const keys = Object.keys(v);
    if (typeof v.entity === 'string' && keys.every(k => ['entity', 'attr', 'as'].includes(k))) return { kind: 'entity', entity: v.entity, attr: v.attr, as: v.as || 'auto' };
    if (v.query && typeof v.query === 'object' && keys.length === 1) return { kind: 'query', query: v.query };
    if (typeof v.history === 'string') { const { history, ...opts } = v; return { kind: 'history', entity: history, opts }; }
  }
  return null;
}

function coerce(raw, as, hasAttr) {
  if (raw === undefined || raw === null) return undefined;
  if (as === 'text') return String(raw);
  if (as === 'number') { const n = N(raw); return Number.isFinite(n) ? n : undefined; }
  if (as === 'bool') return typeof raw === 'string' ? ON_STATES.has(raw) : !!raw;
  if (typeof raw === 'string' && !hasAttr) {
    if (UNAVAIL.has(raw)) return undefined;
    if (ON_STATES.has(raw)) return true;
    if (OFF_STATES.has(raw)) return false;
    const n = Number(raw);
    return raw.trim() !== '' && Number.isFinite(n) ? n : raw;
  }
  return raw;
}

function createScope(host, initialSpec, opts) {
  const scope = {
    host, spec: null, opts: opts || {}, local: {}, st: {}, bindings: new Map(), lists: new Map(), hist: new Map(), remotes: new Map(), virt: new Map(),
    ui: new Map(), handlers: [], tickers: [], fast: [], dirty: false, scheduled: false, destroyed: false, holding: false, release: null,
    reported: new Set(), errors: [], bindErrors: [], listeners: [], tickTimer: 0, fastTimer: 0, stage: 0, loadingNow: false, firstDraw: false, pendingEls: new Set(),
  };

  scope.isBound = key => scope.bindings.has(key) || scope.virt.has(key) || String(key).startsWith('ev_');
  scope.report = (msg) => { scope.errors.push(msg); if (!scope.reported.has(msg)) { scope.reported.add(msg); diag('error', msg); } };

  scope.invalidate = () => {
    if (scope.destroyed) return;
    scope.dirty = true;
    if (scope.scheduled) return;
    scope.scheduled = true;
    Promise.resolve().then(() => { scope.scheduled = false; if (scope.dirty && !scope.holding) draw(); });
  };

  scope.listen = (target, type, fn, id) => {
    if (id && scope.listeners.some(l => l.id === id)) return;
    target.addEventListener(type, fn);
    scope.listeners.push({ target, type, fn, id });
  };

  scope.setLocal = (key, value) => { scope.local[key] = value; scope.st[key] = value; };

  scope.virtKey = (id, attr, as, xf) => {
    const k = `${id}|${attr || ''}|${as || ''}|${xf || ''}`;
    if (!scope.virt.has(k)) scope.virt.set(k, `ev_${scope.virt.size + 1}`);
    const name = scope.virt.get(k);
    const s = stateOf(id);
    const raw = s ? (attr ? (s.attributes || {})[attr] : s.state) : undefined;
    scope.st[name] = !s || (UNAVAIL.has(s.state) && !attr) ? undefined : xf ? XF[xf](raw, s) : coerce(raw, as || 'auto', !!attr);
    return name;
  };

  /* Remote reads (response services, history): a value, or LOADING while it is on its way. */
  scope.remote = (key, loader, entityId, refreshMs) => {
    let r = scope.remotes.get(key);
    const now = Date.now();
    const s = entityId ? stateOf(entityId) : null;
    const stamp = s ? `${s.state}|${s.last_updated || ''}` : '';
    if (!r) { r = { status: 'idle', value: undefined, at: 0, stamp, timer: 0, loader }; scope.remotes.set(key, r); }
    r.loader = loader;
    const run = () => {
      r.status = 'loading'; r.at = Date.now(); r.stamp = stamp;
      Promise.resolve().then(loader).then(v => { r.value = v; r.status = 'done'; scope.invalidate(); }, e => { r.value = e instanceof HaError ? e : new HaError('error', String(e && e.message || e)); r.status = 'failed'; scope.invalidate(); });
    };
    if (r.status === 'idle') run();
    else if (r.status === 'done' || r.status === 'failed') {
      const changed = stamp !== r.stamp, aged = now - r.at >= (refreshMs || 15 * 60 * 1000);
      if ((changed && now - r.at >= 5000) || aged) { r.status = 'refreshing'; r.stamp = stamp; Promise.resolve().then(loader).then(v => { r.value = v; r.status = 'done'; r.at = Date.now(); scope.invalidate(); }, () => { r.status = 'done'; r.at = Date.now(); }); }
      else if (changed && !r.timer) { r.timer = setTimeout(() => { r.timer = 0; scope.invalidate(); }, 5000 - (now - r.at) + 50); }
    }
    if (r.status === 'idle' || r.status === 'loading') { scope.loadingNow = true; return LOADING; }
    if (r.status === 'failed') return r.value;
    return r.value;
  };

  scope.refreshRemote = key => { const r = scope.remotes.get(key); if (r && r.loader) Promise.resolve().then(r.loader).then(v => { r.value = v; r.status = 'done'; r.at = Date.now(); scope.invalidate(); }, () => {}); };

  /* ---------- state: local keys plus bindings ---------- */
  function initSpec(spec) {
    for (const l of scope.lists.values()) l.release();
    scope.lists.clear(); scope.hist.clear(); scope.bindings.clear(); scope.bindErrors = [];
    for (const r of scope.remotes.values()) clearTimeout(r.timer);
    scope.remotes.clear();
    scope.spec = spec;
    scope.local = {};
    const st = (spec && spec.state) || {};
    for (const [k, v] of Object.entries(st)) {
      const b = parseBinding(k, v);
      if (!b) { scope.local[k] = structuredCloneSafe(v); continue; }
      scope.bindings.set(k, b);
      if (b.kind === 'query') {
        try { const l = makeEntityList(b.query); l.onChange(() => scope.invalidate()); scope.lists.set(k, l); } catch (e) { scope.bindErrors.push(`state: field "${k}": ${e.message}`); }
      }
      if (b.kind === 'history') startHistory(k, b);
    }
    if (scope.release) scope.release();
    scope.release = null;
    if (scope.dataFn) { changeCbs.delete(scope.dataFn); scope.dataFn = null; }
    const json = JSON.stringify(spec || {});
    if (scope.bindings.size || /"(entity|each)"/.test(json)) {
      scope.release = retainData();
      scope.dataFn = () => scope.invalidate();
      changeCbs.add(scope.dataFn);
    }
  }

  function startHistory(k, b) {
    const load = () => {
      let p;
      try { p = historyApi(b.entity, b.opts); } catch (e) { scope.hist.set(k, { error: e.message }); scope.invalidate(); return; }
      p.then(res => {
        scope.hist.set(k, { value: res.points });
        scope.invalidate();
        const plan = historyPlan(b.entity, b.opts), wnd = historyWindow(plan, Date.now());
        const wait = Math.max(1000, wnd.boundary - Date.now() + 500);
        const old = scope.hist.get(`${k}#t`);
        clearTimeout(old);
        if (!scope.destroyed) scope.hist.set(`${k}#t`, setTimeout(load, Math.min(wait, 2 ** 30)));
      }, e => { scope.hist.set(k, { error: (e && e.message) || 'The history is not available.' }); scope.invalidate(); });
    };
    load();
  }

  function computeState() {
    const st = { ...scope.local };
    for (const [k, b] of scope.bindings) {
      if (b.kind === 'entity') {
        const s = stateOf(b.entity);
        const raw = s ? (b.attr ? (s.attributes || {})[b.attr] : s.state) : undefined;
        st[k] = s && !b.attr && UNAVAIL.has(s.state) ? undefined : coerce(raw, b.as, !!b.attr);
      } else if (b.kind === 'query') { const l = scope.lists.get(k); st[k] = l ? l.items : []; }
      else if (b.kind === 'history') { const h = scope.hist.get(k); st[k] = h && h.value ? h.value : []; }
    }
    scope.st = st;
  }

  function stateLoading(w) {
    if (!core.ctx) return true;
    const r = widgetRefs(w);
    if (r.uses && !dataReady()) return true;
    for (const [k, b] of scope.bindings) {
      const pending = (b.kind === 'entity' && !dataReady()) || (b.kind === 'query' && !dataReady()) || (b.kind === 'history' && !scope.hist.get(k));
      if (pending && new RegExp(`\\b${k}\\b`).test(r.json)) return true;
    }
    return false;
  }

  /* ---------- drawing ---------- */
  function errorCard(msg) {
    scope.report(msg);
    return `<div class="ab-errorcard" role="alert"><span class="ab-errorcard-ic">${ic('x', 'sm')}</span><span>${esc(msg)}</span></div>`;
  }

  const SKEL = { tile: ['c', 'l', 'l'], rows: ['c', 'c', 'c'], block: ['b'], lines: ['l', 'l'] };
  function skeleton(def) {
    const kind = SKEL[def.skeleton || 'lines'];
    scope.hasSkeleton = true;
    return `<div class="ab-skel" aria-busy="true" role="status" aria-label="Loading">${kind.map(k => `<span class="ab-skel-${k}"></span>`).join('')}</div>`;
  }

  function expandEach(w) {
    const items = w.items;
    if (!items || Array.isArray(items) || typeof items !== 'object' || !('each' in items)) return w;
    const { each, ...tpl } = items;
    let list;
    if (typeof each === 'string') { const l = scope.lists.get(each); list = l ? l.items : null; if (!l) return { error: `${w.type}: field "items.each": "${each}" is not a state key bound with {"query": ...}. Bind it in state or give the query here.` }; }
    else {
      const key = `each:${JSON.stringify(each)}`;
      let l = scope.lists.get(key);
      if (!l) { try { l = makeEntityList(each); } catch (e) { return { error: `${w.type}: field "items.each": ${e.message}` }; } l.onChange(() => scope.invalidate()); scope.lists.set(key, l); }
      list = l.items;
    }
    if (w.type === 'zones') return { ...w, items: zoneItems(list, tpl) };
    const sub = (v, it) => {
      if (typeof v === 'string') return v === '$entity' ? it.entity_id : v.replace(/\{(name|state|area)\}/g, (_, k) => lit(k === 'area' ? (it.area ? it.area.name : '') : k === 'state' ? stateText(it) : it.name)).replace(/\$entity\b/g, it.entity_id);
      if (Array.isArray(v)) return v.map(x => sub(x, it));
      if (v && typeof v === 'object') return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, sub(x, it)]));
      return v;
    };
    // The substituted text carries its own braces, so it is wrapped to stay literal when drawn.
    const expanded = list.map(it => { const o = sub(tpl, it); return { entity: it.entity_id, ...o }; });
    return { ...w, items: expanded };
  }

  function mergeConfig(def, type, cfg) {
    const base = { ...(def.defaults || {}) };
    let ent = {}, item = null;
    scope.loadingNow = false;
    const helpers = scope.helpers;
    if (cfg.entity) {
      item = entityItem(cfg.entity);
      if (item && def.entity) ent = def.entity(item, helpers) || {};
    }
    const merged = { ...base, ...ent, ...(uiDefaults[type] || {}), ...cfg };
    merged._ent = item;
    for (const [lk, fn] of Object.entries(def.itemEntity || {})) {
      if (Array.isArray(merged[lk])) {
        merged[lk] = merged[lk].map(it => {
          if (!it || !it.entity) return it;
          const e = entityItem(it.entity);
          return e ? { ...fn(e, helpers), ...it, _ent: e } : it;
        });
      }
    }
    return merged;
  }

  function drawWidget(w, path) {
    if (!w || typeof w !== 'object' || typeof w.type !== 'string') return errorCard('widget: field "type": the widget needs a type. Use one of ' + Object.keys(WIDGETS).join(', ') + '.');
    const def = WIDGETS[w.type];
    if (!def) return errorCard(`${w.type}: field "type": is not a widget type. Use one of ${Object.keys(WIDGETS).join(', ')}.`);
    let cfg = expandEach(w);
    if (cfg.error) return errorCard(cfg.error);
    const bad = validateConfig(def, w.type, cfg, scope);
    if (bad) return errorCard(bad);
    for (const [id, p] of entityFields(cfg, '', [])) {
      const prob = entityProblem(id, w.type, p);
      if (prob) return errorCard(`${w.type}: ${prob}`);
    }
    if (stateLoading(cfg)) return skeleton(def);
    const m = mergeConfig(def, w.type, cfg);
    if (scope.loadingNow) return skeleton(def);
    if (m._error) return errorCard(`${w.type}: ${m._error}`);
    for (const r of def.req || []) {
      if (m[r] === undefined || m[r] === null) return errorCard(`${w.type}: field "${r}": is missing. Add it${def.entity || def.itemEntity ? ', or give an entity to fill it' : ''}.`);
    }
    if (def.check) { const prob = def.check(m, scope); if (prob) return errorCard(`${w.type}: ${prob}`); }
    for (const k of def.bindFields || ['bind']) {
      if (typeof m[k] === 'string' && !(m[k] in scope.st)) return errorCard(`${w.type}: field "${k}": "${m[k]}" is not a key in state. Add it to "state"${Object.keys(scope.st).length ? ` or use ${Object.keys(scope.st).filter(x => !x.startsWith('ev_')).slice(0, 4).join(', ')}` : ''}.`);
    }
    const c = drawCtx(scope, def, w.type, path, m);
    try {
      return def.draw(m, c);
    } catch (e) {
      return errorCard(`${w.type}: could not be drawn: ${(e && e.message) || e}.`);
    }
  }

  function drawCard(c, ci, bare) {
    const widgets = (c.widgets || []).map((w, wi) => ({ w, wi })).filter(x => x.w && typeof x.w === 'object' && cond(x.w.show, scope.st));
    const body = widgets.map(({ w, wi }) => drawWidget(w, `${ci}.${wi}`)).join('');
    if (bare) return body;
    return `<section class="ab-pcard">${c.title ? `<h4>${tx(c.title, scope.st)}</h4>` : ''}${body}</section>`;
  }

  function draw() {
    scope.dirty = false;
    if (scope.destroyed) return;
    const host = scope.host;
    scope.handlers = []; scope.tickers = []; scope.fast = []; scope.hasSkeleton = false;
    scope.errors = [];
    if (!core.ctx) {
      host.innerHTML = '<div class="ab-skel" aria-busy="true" role="status" aria-label="Loading"><span class="ab-skel-l"></span><span class="ab-skel-l"></span></div>';
      host.setAttribute('aria-busy', 'true');
      return;
    }
    computeState();
    scope.helpers = widgetHelpers(scope);
    const spec = scope.spec;
    let html = '';
    const specProblem = specError(spec);
    if (specProblem) html = errorCard(specProblem);
    else {
      html += scope.bindErrors.map(errorCard).join('');
      for (const [k, h] of scope.hist) if (h && h.error && !k.endsWith('#t')) html += errorCard(`state: field "${k}": the history is not available: ${h.error}`);
      for (const [k, b] of scope.bindings) if (b.kind === 'entity' && dataReady() && !store_.states[b.entity]) {
        const near = nearest(b.entity, Object.keys(store_.states));
        html += errorCard(`state: field "${k}": ${b.entity} is not in this app's reads. ${near ? `Use ${near}.` : 'Add it to the app\'s reads.'}`);
      }
      html += (spec.cards || []).map((c, ci) => ({ c, ci })).filter(x => x.c && cond(x.c.show, scope.st)).map(({ c, ci }) => drawCard(c, ci, scope.opts.bare)).join('');
    }
    const focus = captureFocus(host);
    const scrolls = [...host.querySelectorAll('[data-scroll]')].map(n => [n.dataset.scroll, n.scrollLeft]);
    host.innerHTML = html;
    if (scope.hasSkeleton) host.setAttribute('aria-busy', 'true'); else host.removeAttribute('aria-busy');
    for (const [k, left] of scrolls) { const n = host.querySelector(`[data-scroll="${CSS.escape(k)}"]`); if (n) n.scrollLeft = left; }
    restoreFocus(host, focus);
    scope.afterDraw && scope.afterDraw();
    ensureTimers();
  }

  function specError(spec) {
    if (!spec || typeof spec !== 'object' || Array.isArray(spec)) return 'render: the spec must be an object with cards.';
    for (const k of Object.keys(spec)) if (!SPEC_KEYS.includes(k)) return `render: field "${k}": is not a spec field. Use state, tick, cards.`;
    if (!Array.isArray(spec.cards)) return 'render: field "cards": must be a list of cards. Use cards: [{title, widgets: [...]}].';
    for (let i = 0; i < spec.cards.length; i++) {
      const c = spec.cards[i];
      if (!c || typeof c !== 'object') return `render: field "cards[${i}]": must be an object.`;
      for (const k of Object.keys(c)) if (!CARD_KEYS.includes(k)) return `render: field "cards[${i}].${k}": is not a card field. Use title, show, widgets.`;
      if (!Array.isArray(c.widgets)) return `render: field "cards[${i}].widgets": must be a list of widgets.`;
    }
    if (spec.state !== undefined && !BASE.obj(spec.state)) return 'render: field "state": must be an object of keys.';
    if (spec.tick !== undefined && !BASE.obj(spec.tick)) return 'render: field "tick": must be an object of numeric deltas.';
    return null;
  }

  function captureFocus(host) {
    const a = document.activeElement;
    if (!a || !host.contains(a) || a === host) return null;
    const all = [...host.querySelectorAll('button,input,select,textarea,[tabindex],[data-h]')];
    return { k: a.dataset && a.dataset.k, idx: all.indexOf(a), tag: a.tagName, s: a.selectionStart, e: a.selectionEnd };
  }
  function restoreFocus(host, f) {
    if (!f) return;
    let n = f.k ? host.querySelector(`[data-k="${CSS.escape(f.k)}"]`) : null;
    if (!n && f.idx >= 0) { const c = [...host.querySelectorAll('button,input,select,textarea,[tabindex],[data-h]')][f.idx]; if (c && c.tagName === f.tag) n = c; }
    if (n && n.focus) { n.focus({ preventScroll: true }); try { if (f.s != null && n.setSelectionRange) n.setSelectionRange(f.s, f.e); } catch (e) { /* input type without selection */ } }
  }

  /* ---------- timers: one second tick for specs that move, 100 ms for stopwatches ---------- */
  function ensureTimers() {
    const needTick = (scope.spec && scope.spec.tick) || scope.tickers.length;
    if (needTick && !scope.tickTimer) scope.tickTimer = setInterval(tick, 1000);
    if (!needTick && scope.tickTimer) { clearInterval(scope.tickTimer); scope.tickTimer = 0; }
    if (scope.fast.length && !scope.fastTimer) scope.fastTimer = setInterval(() => { for (const f of scope.fast) f(); }, 100);
    if (!scope.fast.length && scope.fastTimer) { clearInterval(scope.fastTimer); scope.fastTimer = 0; }
  }
  function tick() {
    if (scope.destroyed) return;
    if (!scope.host.isConnected) return;
    let changed = false;
    for (const [k, d] of Object.entries((scope.spec && scope.spec.tick) || {})) {
      const nv = Math.max(0, N(scope.local[k]) + d);
      if (Number.isFinite(nv) && nv !== scope.local[k] && !scope.bindings.has(k)) { scope.local[k] = nv; changed = true; }
    }
    for (const t of scope.tickers) if (t() === true) changed = true;
    if (changed) scope.invalidate();
  }

  /* ---------- events ---------- */
  function onClick(e) {
    const h = e.target.closest && e.target.closest('[data-h]');
    if (!h || !scope.host.contains(h) || h.matches('input,select,textarea')) return;
    if (h.disabled || h.getAttribute('aria-disabled') === 'true') return;
    e.preventDefault();
    const fn = scope.handlers[+h.dataset.h];
    if (fn) runHandler(fn, h, e);
  }
  function runHandler(fn, el, e) {
    try { const r = fn(el, e); if (r && typeof r.catch === 'function') r.catch(err => diag('error', `handler: ${err && err.message}`, err && err.stack)); } catch (err) { diag('error', `handler: ${err && err.message}`, err && err.stack); }
  }
  function onInput(e) {
    const el = e.target;
    if (!el.dataset || el.dataset.in === undefined || !scope.host.contains(el)) return;
    const fn = scope.handlers[+el.dataset.in];
    if (fn) runHandler(fn, el, e);
  }
  function onChange(e) {
    const el = e.target;
    if (!el.dataset || !scope.host.contains(el)) return;
    if (el.dataset.ch !== undefined) { const fn = scope.handlers[+el.dataset.ch]; if (fn) runHandler(fn, el, e); }
  }
  function onSubmit(e) {
    const f = e.target;
    if (!f.dataset || f.dataset.sub === undefined || !scope.host.contains(f)) return;
    e.preventDefault();
    const fn = scope.handlers[+f.dataset.sub];
    if (fn) runHandler(fn, f, e);
  }
  function onKey(e) {
    const t = e.target;
    if (!t || !t.matches || !scope.host.contains(t)) return;
    if ((e.key === 'Enter' || e.key === ' ') && t.matches('g[data-h]')) { e.preventDefault(); const fn = scope.handlers[+t.dataset.h]; if (fn) runHandler(fn, t, e); return; }
    if (t.dataset && t.dataset.kd !== undefined) { const fn = scope.handlers[+t.dataset.kd]; if (fn) runHandler(fn, t, e); }
  }
  function onPointerDown(e) {
    const t = e.target;
    if (t && t.closest && t.closest('input[type=range],[data-pd]')) {
      scope.holding = true;
      const release = () => { window.removeEventListener('pointerup', release, true); window.removeEventListener('pointercancel', release, true); setTimeout(() => { scope.holding = false; if (scope.dirty) scope.invalidate(); }, 0); };
      window.addEventListener('pointerup', release, true); window.addEventListener('pointercancel', release, true);
    }
    const pd = t && t.closest && t.closest('[data-pd]');
    if (pd && scope.host.contains(pd)) { const fn = scope.handlers[+pd.dataset.pd]; if (fn) runHandler(fn, pd, e); }
  }
  host.addEventListener('click', onClick);
  host.addEventListener('input', onInput);
  host.addEventListener('change', onChange);
  host.addEventListener('submit', onSubmit);
  host.addEventListener('keydown', onKey);
  host.addEventListener('pointerdown', onPointerDown);

  const onCtxChange = () => scope.invalidate();
  const offCtx = onCtx(onCtxChange);

  scope.setSpec = spec => { initSpec(spec); scope.invalidate(); };
  scope.destroy = () => {
    if (scope.destroyed) return;
    scope.destroyed = true;
    clearInterval(scope.tickTimer); clearInterval(scope.fastTimer);
    for (const l of scope.lists.values()) l.release();
    for (const [k, v] of scope.hist) if (k.endsWith('#t')) clearTimeout(v);
    for (const r of scope.remotes.values()) clearTimeout(r.timer);
    if (scope.dataFn) changeCbs.delete(scope.dataFn);
    if (scope.release) scope.release();
    for (const l of scope.listeners) l.target.removeEventListener(l.type, l.fn);
    host.removeEventListener('click', onClick); host.removeEventListener('input', onInput); host.removeEventListener('change', onChange);
    host.removeEventListener('submit', onSubmit); host.removeEventListener('keydown', onKey); host.removeEventListener('pointerdown', onPointerDown);
    offCtx();
    host.textContent = '';
  };

  scope.draw = draw;
  initSpec(initialSpec);
  ready.then(() => scope.invalidate(), err => { host.innerHTML = `<div class="ab-errorcard" role="alert"><span>${esc(err.message)}</span></div>`; });
  scope.invalidate();
  return scope;
}

function structuredCloneSafe(v) {
  try { return structuredClone(v); } catch (e) { return JSON.parse(JSON.stringify(v)); }
}
