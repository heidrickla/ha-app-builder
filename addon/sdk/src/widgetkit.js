/* What a widget's draw function is given: text helpers, handler registration, actions and the list cap. */
const prettify = s => { const t = String(s).replace(/_/g, ' '); return t.charAt(0).toUpperCase() + t.slice(1); };

function stateText(it) {
  if (!it) return '';
  if (it.unavailable) return 'Unavailable';
  const n = parseFloat(it.state);
  if (it.state !== '' && Number.isFinite(n) && /^-?[\d.]+$/.test(String(it.state).trim())) return `${fnum(n)}${it.unit ? ` ${it.unit}` : ''}`;
  if (/^\d{4}-\d\d-\d\dT/.test(it.state)) { const d = new Date(it.state); if (!Number.isNaN(d.getTime())) return fmtDate(d, { dateStyle: 'medium', timeStyle: 'short' }); }
  return prettify(it.state);
}

const isOnState = it => !!it && !it.unavailable && ON_STATES.has(it.state);

function runAction(scope, a, extra) {
  if (!a) return undefined;
  let result;
  const ex = extra || {};
  const overlay = ex.overlay || {};
  const stNow = () => ({ ...scope.st, ...overlay });
  for (const op of a.do || []) {
    const st = stNow();
    if ('set' in op) scope.setLocal(op.set, typeof op.to === 'string' && op.to[0] === '$' ? st[op.to.slice(1)] : typeof op.to === 'string' && op.to[0] === '=' ? evalExpr(op.to.slice(1), st) : structuredCloneSafe(op.to));
    else if ('toggle' in op) scope.setLocal(op.toggle, !scope.local[op.toggle]);
    else if ('add' in op) scope.setLocal(op.add, clamp(N(scope.local[op.add]) + op.by, op.min ?? -Infinity, op.max ?? Infinity));
    else if ('clear_done' in op) scope.setLocal(op.clear_done, (scope.local[op.clear_done] || []).filter(i => !i.done));
  }
  const st = stNow();
  if (a.call) {
    const [domain, service] = a.call.split('.');
    const resolve = v => {
      if (typeof v === 'string') return v === '$input' ? ex.input : v === '$item' ? ex.item : v === '$entity' ? ex.entity : val(v, st);
      if (Array.isArray(v)) return v.map(resolve);
      if (v && typeof v === 'object') return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, resolve(x)]));
      return v;
    };
    let targets = a.target !== undefined ? [].concat(a.target).map(resolve).filter(t => typeof t === 'string') : ex.entity ? [ex.entity] : [];
    targets = targets.filter(Boolean);
    const call = { domain, service, data: a.data ? resolve(a.data) : {}, target: targets.length ? { entity_id: targets } : undefined };
    if (ex.el && (ex.entity || targets.some(t => stateOf(t) && [...scope.bindings.values()].some(b => b.kind === 'entity' && b.entity === t)))) markPending(scope, ex.el);
    result = uiCall(call, { confirm: a.confirm, undo: a.undo, label: ex.label });
  }
  if (a.toast) toastApi(interp(a.toast, st));
  return result;
}

function markPending(scope, el) {
  if (!el || !el.classList) return;
  el.classList.add('ab-pending');
  el.setAttribute('aria-busy', 'true');
  setTimeout(() => scope.invalidate(), 5000);
}

function widgetHelpers(scope) {
  return {
    key: (id, attr, as, xf) => scope.virtKey(id, attr, as, xf),
    remote: (key, loader, entityId, refreshMs) => scope.remote(key, loader, entityId, refreshMs),
    value: (id, tag, value) => { const name = `ev_v_${id.replace(/\W/g, '_')}_${tag}`; scope.st[name] = value; return name; },
    callOk: callAllowed,
    scope,
  };
}

function drawCtx(scope, def, type, path, m) {
  const st = scope.st;
  const uiKey = `${path}|${type}`;
  if (!scope.ui.has(uiKey)) scope.ui.set(uiKey, {});
  const c = {
    st, scope, path, type, m, ui: scope.ui.get(uiKey), reduced: reducedMotion(),
    tx: s => tx(s, st), interp: s => interp(s, st), val: v => val(v, st), cond: x => cond(x, st), ic, fnum,
    h(fn) { scope.handlers.push(fn); return scope.handlers.length - 1; },
    H(fn) { return c.h((el, e) => { fn(el, e); scope.invalidate(); }); },
    A(action, extra) { return c.h(el => { runAction(scope, action, { ...extra, el }); scope.invalidate(); }); },
    change(key, value, action, extra, el) {
      if (!scope.isBound(key)) scope.setLocal(key, value);
      runAction(scope, action, { ...extra, el, overlay: { [key]: value } });
      scope.invalidate();
    },
    run(action, extra) { return runAction(scope, action, extra); },
    ticker(fn) { scope.tickers.push(fn); },
    fast(fn) { scope.fast.push(fn); },
    stage: (lo, hi) => clamp(((scope.host.clientWidth || 360) - (scope.opts.bare ? 0 : 30)), lo, hi),
    isBound: k => scope.isBound(k),
    id: () => `ab${++uid}`,
    sliderLive: w => !!(w && w.live) || uiOpts.sliderLive,
    list: (items, w, kind, fn) => capList(c, items, w, kind, fn),
    key: `${path}`,
  };
  return c;
}

/* The first few, then "N more"; and a plain tick when nothing matches. */
function capList(c, items, w, kind, fn) {
  const open = !!c.ui.more, lim = w.limit;
  if (!items.length) return `<div class="ab-row ab-allgood"><span class="ab-hicon ab-sm" style="--c:var(--ab-ok)">${ic('check', 'sm')}</span><span class="ab-grow ab-hname">${esc(w.empty ? interp(w.empty, c.st) : 'Nothing to show')}</span></div>`;
  const shown = lim && !open ? items.slice(0, lim) : items, hidden = items.length - shown.length;
  const more = lim && items.length > lim ? `<div class="ab-morerow"><button class="ab-btn ab-sm ab-quiet" aria-expanded="${open}" data-h="${c.H(() => { c.ui.more = !open; })}">${open ? 'Show fewer' : `${hidden} more`}</button></div>` : '';
  return `${shown.map(fn).join('')}${more}`;
}

/* A mini tooltip shared by every chart-like widget: shown on hover and on focus. */
let tipEl = null;
function installTips() {
  const tip = () => { if (!tipEl) { tipEl = document.createElement('div'); tipEl.className = 'ab-tipbox'; tipEl.setAttribute('role', 'tooltip'); tipEl.hidden = true; document.body.appendChild(tipEl); } return tipEl; };
  document.addEventListener('mouseover', e => { const t = e.target.closest && e.target.closest('[data-tip]'); if (!t) { if (tipEl) tipEl.hidden = true; return; } const el = tip(); el.textContent = t.dataset.tip; el.hidden = false; });
  document.addEventListener('focusin', e => {
    const t = e.target.closest && e.target.closest('[data-tip]');
    if (!t) return;
    const el = tip(); el.textContent = t.dataset.tip; el.hidden = false;
    const r = t.getBoundingClientRect();
    el.style.left = `${clamp(r.left, 8, innerWidth - el.offsetWidth - 8)}px`; el.style.top = `${Math.max(8, r.top - el.offsetHeight - 6)}px`;
  });
  document.addEventListener('focusout', () => { if (tipEl) tipEl.hidden = true; });
  document.addEventListener('mousemove', e => { if (tipEl && !tipEl.hidden) { tipEl.style.left = `${Math.min(e.clientX + 12, innerWidth - tipEl.offsetWidth - 8)}px`; tipEl.style.top = `${e.clientY - 30}px`; } });
}
