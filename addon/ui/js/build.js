import { S, ui, toast, setError, providerOk, providerName, modeName, effectiveMode } from './state.js';
import { get, post, sse } from './api.js';
import { esc, ic, fmtTokens, fmtCost, fmtDuration, paragraphs, accessOf, ROWS, ROW_LABEL, itemText, rowItems } from './util.js';

const EVENTS = ['step', 'agent', 'tool', 'write', 'check', 'round', 'assist', 'plan', 'usage', 'done'];

export function newBuild(id, request, extra = {}) {
  return { id, appId: null, request, items: [], plan: null, edit: null, planState: 'none', done: null, usage: null, round: null, t0: Date.now(), seconds: null, live: false, es: null, by: '', version: null, ...extra };
}

export function editFrom(plan) {
  const m = structuredClone(plan.manifest || {});
  return {
    entities: (plan.entities || []).map(e => ({ ...e, entity_id: e.status === 'ok' ? e.entity_id : null, removed: false })),
    manifest: m, diff: plan.diff_from_current || null, addText: '', hints: []
  };
}

export function reduce(b, ev, d) {
  switch (ev) {
    case 'step': {
      const it = b.items.find(i => i.k === 'step' && i.label === d.label);
      if (it) it.status = d.status; else b.items.push({ k: 'step', label: d.label, status: d.status });
      break;
    }
    case 'agent': b.items.push({ k: 'agent', text: d.text }); break;
    case 'tool': b.items.push({ k: 'tool', name: d.name, summary: d.summary }); break;
    case 'write': b.items.push({ k: 'write', ...d }); break;
    case 'check': {
      const n = d.round ?? (b.round ? b.round.n : 0);
      const at = b.items.findIndex(i => i.k === 'check' && i.id === d.id && i.round === n);
      const it = { k: 'check', round: n, ...d };
      if (at >= 0) b.items[at] = it; else b.items.push(it);
      break;
    }
    case 'round': b.round = d; b.items.push({ k: 'round', ...d }); break;
    case 'assist': b.items.push({ k: 'assist', ...d }); break;
    case 'plan': b.plan = d; b.edit = editFrom(d); b.planState = 'open'; b.items.push({ k: 'planmark' }); break;
    case 'usage': b.usage = d; break;
    case 'done': b.done = d; if (d.version) b.version = d.version; break;
  }
}

// A thread entry from GET /api/apps/{id}: {build_id, request, provider, version, state, events: [{event, data}]}.
export function fromThreadEntry(t) {
  const b = newBuild(t.build_id, t.request, { appId: t.app_id || null, by: t.provider || '', mode: t.mode || 'widgets', version: t.version || null, seconds: t.seconds ?? null });
  const running = ['planning', 'awaiting_plan', 'running'].includes(t.state);
  if (running) { attach(b); return b; }
  for (const e of t.events || []) reduce(b, e.event, e.data);
  if (b.planState === 'open') b.planState = 'confirmed';
  return b;
}

export function attach(b) {
  if (b.es) return;
  b.live = true; b.items = []; b.plan = null; b.edit = null; b.planState = 'none'; b.done = null; b.round = null; b.t0 = Date.now();
  const handlers = {};
  for (const name of EVENTS) {
    handlers[name] = d => {
      reduce(b, name, d || {});
      if (name === 'done') { b.es.close(); b.live = false; b.seconds = (Date.now() - b.t0) / 1000; finish(b); }
      ui.renderThread(true);
      ui.renderComposer();
    };
  }
  b.es = sse(`/api/builds/${b.id}/events`, handlers, es => {
    if (es.readyState === 2 && !b.done) {
      b.live = false;
      setError({ message: 'The connection to the build was lost.', action: { label: 'Reload', op: 'reload' } });
      ui.renderThread();
    }
  });
  b.reconnectSeen = true;
}

async function finish(b) {
  try {
    const [apps, usage] = await Promise.all([get('/api/apps'), get('/api/usage')]);
    S.apps = apps; S.usage = usage;
    ui.renderSide();
    if (b.appId && S.appId === b.appId) {
      await ui.loadApp(b.appId, b.done && b.done.result === 'passed' ? b.done.version : null);
    }
  } catch (e) { setError(e); }
  ui.renderThread(); ui.renderComposer();
}

export function addBuild(b) {
  if (!S.builds[b.id]) S.buildOrder.push(b.id);
  S.builds[b.id] = b;
  return b;
}
export const running = () => Object.values(S.builds).some(b => b.live && !b.done);
export const buildsOfApp = () => S.buildOrder.map(id => S.builds[id]).filter(b => b.appId === S.appId);

export function providerReady() {
  const p = S.settings && S.settings.provider;
  return !!p && providerOk(p);
}

export async function startBuild({ prompt, sampleId }) {
  const mode = effectiveMode();
  prompt = (prompt || '').trim();
  if (!prompt) { toast('Describe the app or the change first.'); return; }
  if (!S.session.can_build) { toast('Only admins can build here.'); return; }
  if (!providerReady()) {
    S.sheet = 'provider'; S.sheetPick = 'claude'; ui.renderSheet();
    toast('Sign in to a provider to build.');
    return;
  }
  if (running()) { toast('A build is running. Stop it or wait for it to finish.'); return; }
  try {
    const appId = S.appId;
    const r = appId ? await post(`/api/apps/${appId}/builds`, { prompt, mode }) : await post('/api/apps', { prompt, sample_id: sampleId, mode });
    S.mode = null; S.modeAsk = false;
    const b = newBuild(r.build_id, prompt, { appId: r.app_id || appId, by: providerName(S.settings.provider), mode: r.mode || mode });
    addBuild(b);
    attach(b);
    if (!appId) ui.go(`/apps/${b.appId}`);
    else { ui.renderThread(true); ui.renderComposer(); }
  } catch (e) { setError(e); }
}

export async function cancelBuild(id) {
  try { await post(`/api/builds/${id}/cancel`); } catch (e) { setError(e); }
}

/* ---------- rendering ---------- */
function stepIcon(status, stopped) {
  if (status === 'run' && !stopped) return '<span class="spin" aria-hidden="true"></span>';
  return ic(status === 'done' ? 'check' : status === 'fail' ? 'x' : 'dot', 'sm');
}
const RESULT_WORD = { pass: 'passed', fail: 'failed', not_run: 'not run' };

function itemHtml(it, b) {
  const stopped = !!b.done || !b.live;
  switch (it.k) {
    case 'step': return `<div class="step ${it.status === 'run' && stopped ? 'wait' : it.status}">${stepIcon(it.status, stopped)}<span>${esc(it.label)}</span></div>`;
    case 'tool': return `<div class="step tool">${ic('note', 'sm')}<span class="grow"><b>${esc(it.name)}</b> <span class="mono dim">${esc(it.summary)}</span></span></div>`;
    case 'write': return it.decision === 'allow'
      ? `<div class="step done">${ic('edit', 'sm')}<span>Wrote <code>${esc(it.path)}</code></span></div>`
      : `<div class="step fail">${ic('x', 'sm')}<span>Refused a write to <code>${esc(it.path)}</code>${it.reason ? `: ${esc(it.reason)}` : ''}</span></div>`;
    case 'check': return `<details class="chk ${it.result}" ${it.result === 'fail' ? 'open' : ''}><summary>${ic(it.result === 'pass' ? 'check' : it.result === 'fail' ? 'x' : 'dot', 'sm')}<span>Check ${esc(it.id)}: ${RESULT_WORD[it.result] || esc(it.result)}</span></summary>${it.output ? `<pre class="out">${esc(it.output)}</pre>` : ''}</details>`;
    case 'round': return `<div class="roundmark">${ic('swap', 'sm')}${it.n ? `Correction round ${it.n} of ${it.of}` : 'Initial build checks'}: ${it.failing && it.failing.length ? `${it.failing.length} failed` : 'all passed'}.</div>`;
    case 'assist': return `<div class="step tool">${ic('note', 'sm')}<span class="grow">A hint from ${esc(it.helper === 'codex' ? 'ChatGPT' : 'Claude')}: ${esc(it.hint)}</span></div>`;
  }
  return '';
}

function costLine(b) {
  const u = S.usage && S.usage.builds.find(x => x.build_id === b.id);
  const tot = b.usage && b.usage.build_total;
  const seconds = u ? u.seconds : b.seconds ?? (b.live ? (Date.now() - b.t0) / 1000 : null);
  const tin = tot ? tot.tokens_in : u && u.tokens_in, tout = tot ? tot.tokens_out : u && u.tokens_out;
  const cost = tot && tot.cost != null ? tot.cost : u && u.cost, cur = (b.usage && b.usage.currency) || (S.usage && S.usage.month.currency);
  if (tin == null && seconds == null) return '';
  const rounds = u ? u.rounds : b.round ? b.round.n : 0;
  const parts = [seconds != null && fmtDuration(seconds), `${rounds} ${rounds === 1 ? 'round' : 'rounds'}`, tin != null && `${fmtTokens(tin)} tokens in, ${fmtTokens(tout)} out`, cost != null && fmtCost(cost, cur)].filter(Boolean);
  return `<div class="costline">${ic('coin', 'sm')}<span>${b.live && !b.done ? 'So far' : 'This build'}: ${parts.join(', ')}.</span></div>`;
}

// The plan sits in the thread where its event arrived: the card while open, a line once confirmed.
function planHtml(b) {
  if (b.planState === 'open') return planCard(b);
  if (b.planState === 'confirmed' && b.plan) return `<div class="steps"><div class="step done">${ic('check', 'sm')}<span>Plan confirmed</span></div></div>`;
  return '';
}

export function buildHtml(b) {
  let html = `<div class="msg-user">${esc(b.request)}<div class="modetag">${esc(modeName(b.mode))}</div></div>`, group = [];
  const flush = () => {
    if (!group.length) return;
    const head = `<div class="head">${ic('term', 'sm')}<span class="grow">${esc(b.by || 'Builder')} · ${b.version ? `version ${b.version}` : 'request'}</span>${b.live && !b.done ? `<button class="btn ghost danger" data-action="cancel-build" data-b="${esc(b.id)}">Stop</button>` : ''}</div>`;
    html += `<div class="steps">${head}${group.map(i => itemHtml(i, b)).join('')}</div>`;
    group = [];
  };
  for (const it of b.items) {
    if (it.k === 'agent') { flush(); html += `<div class="msg-agent"><div class="who">Builder</div>${paragraphs(it.text)}</div>`; }
    else if (it.k === 'planmark') { flush(); html += planHtml(b); }
    else group.push(it);
  }
  flush();
  if (b.live && !b.done && !b.items.length) html += `<div class="steps"><div class="step run"><span class="spin" aria-hidden="true"></span><span>Starting</span></div></div>`;
  if (b.done) {
    const r = b.done.result, tone = r === 'passed' ? 'ok' : r === 'declined' ? '' : r === 'failed' ? 'bad' : 'warn';
    html += `<div class="msg-agent"><div class="who">Builder</div>${paragraphs(b.done.reply)}${r === 'failed' ? `<div class="btnrow" style="margin-top:6px"><button class="btn" data-action="sheet" data-s="provider">${ic('sliders', 'sm')}Change provider</button><button class="btn" data-action="focus-composer">${ic('edit', 'sm')}Rephrase the request</button></div>` : ''}</div>`;
    html += `<span class="pill ${tone}" style="align-self:flex-start">${{ passed: 'Passed every check', failed: 'Failed a check', declined: 'Declined', cancelled: 'Stopped' }[r] || esc(r)}</span>`;
  }
  return html + costLine(b);
}

/* ---------- the plan card ---------- */
function planEntityRow(b, e, i) {
  if (e.removed) return '';
  const ok = !!e.entity_id;
  const flag = e.status === 'missing' && !ok ? '<span class="badge warn">Not found</span>' : e.status === 'choose' && !ok ? '<span class="badge warn">Pick one</span>' : '<span class="badge ok">Found</span>';
  let body;
  if (e.status === 'ok') {
    body = `<span class="ent">${esc(e.entity_id)}</span>${e.area ? `<span class="sub">${esc(e.area)}</span>` : ''}`;
  } else if (e.status === 'choose') {
    body = `<select class="input" data-action="plan-pick" data-b="${esc(b.id)}" data-i="${i}" aria-label="Which entity is ${esc(e.name)}"><option value="">Choose one</option>${(e.candidates || []).map(c => `<option value="${esc(c.entity_id)}" ${e.entity_id === c.entity_id ? 'selected' : ''}>${esc(c.name)}${c.area ? `, ${esc(c.area)}` : ''} (${esc(c.entity_id)})</option>`).join('')}</select>`;
  } else {
    body = `<input class="input" data-k="plan-ent-${i}" list="entity-hints" value="${esc(e.entity_id || '')}" placeholder="light.kitchen" aria-label="Entity id for ${esc(e.name)}" data-action="plan-type" data-b="${esc(b.id)}" data-i="${i}">`;
  }
  return `<div class="pent"><div class="grow"><div class="hname">${esc(e.name)} ${flag}</div><div class="sub">${esc(e.role || '')}</div><div class="pbody">${body}</div></div><button class="iconbtn" data-action="plan-remove" data-b="${esc(b.id)}" data-i="${i}" aria-label="Remove ${esc(e.name)}">${ic('x', 'sm')}</button></div>`;
}

function manifestEditor(b) {
  const m = accessOf(b.edit.manifest), diff = b.edit.diff || {};
  return ROWS.map(row => {
    const items = m[row] || [], d = diff[row] || {};
    const added = new Set((d.added || []).map(x => itemText(row, x)));
    const chips = items.map((x, i) => `<span class="ent ${added.has(itemText(row, x)) ? 'new' : ''} ${row === 'internet' || row === 'sensitive' ? 'warn' : ''}">${esc(itemText(row, x))}<button class="x" data-action="m-remove" data-b="${esc(b.id)}" data-row="${row}" data-i="${i}" aria-label="Remove ${esc(itemText(row, x))}">${ic('x', 'sm')}</button></span>`).join('');
    const gone = (d.removed || []).map(x => `<span class="ent gone" title="Removed from the current version">${esc(itemText(row, x))}</span>`).join('');
    const scope = row === 'stores' ? `<select class="input" data-k="m-scope" aria-label="Storage scope"><option value="user">Per user</option><option value="shared">Shared</option></select>` : '';
    return `<dt>${ROW_LABEL[row]}</dt><dd>${chips}${gone}${!items.length && !gone ? '<span class="faint">None</span>' : ''}
      <form class="madd" data-action="m-add" data-b="${esc(b.id)}" data-row="${row}"><input class="input" data-k="m-${row}" aria-label="Add to ${ROW_LABEL[row].toLowerCase()}" placeholder="Add" autocomplete="off">${scope}</form></dd>`;
  }).join('');
}

export function planCard(b) {
  const p = b.plan, e = b.edit, live = e.entities.filter(x => !x.removed);
  const ready = live.every(x => x.entity_id);
  const unresolved = live.filter(x => !x.entity_id).length;
  return `<div class="card plan-card"><h2><i></i>Plan</h2>
    <p class="sub" style="margin:0 0 4px">You asked for</p><p style="margin:0 0 8px">${esc(p.request)}</p>
    ${p.summary ? `<p class="dim" style="margin:0 0 10px">${esc(p.summary)}</p>` : ''}
    <div class="pents">${e.entities.map((x, i) => planEntityRow(b, x, i)).join('') || '<p class="sub" style="margin:0">This app uses no entities.</p>'}</div>
    <form class="madd" data-action="plan-add" data-b="${esc(b.id)}" style="margin-top:8px"><input class="input" data-k="plan-add" list="entity-hints" aria-label="Add an entity" placeholder="Add an entity, such as light.kitchen" autocomplete="off"><button class="btn" type="submit">Add</button></form>
    <datalist id="entity-hints">${(e.hints || []).map(h => `<option value="${esc(h)}"></option>`).join('')}</datalist>
    <h3 class="card-title" style="margin-top:14px"><i></i>What it may do</h3><dl class="perm">${manifestEditor(b)}</dl>
    <div class="sheet-foot" style="margin-top:12px">${!ready ? `<span class="sub grow" role="status">${unresolved === 1 ? 'One entity is still unresolved. Pick it or remove it to build.' : `${unresolved} entities are still unresolved. Pick them or remove them to build.`}</span>` : ''}
    <button class="btn primary" data-action="plan-build" data-b="${esc(b.id)}" ${ready ? '' : 'disabled'}>${ic('send', 'sm')}Build</button></div></div>`;
}

const buildOf = id => S.builds[id];
export async function planAction(act, d, el) {
  const b = buildOf(d.b); if (!b || !b.edit) return;
  const e = b.edit, i = +d.i;
  if (act === 'plan-pick') { const x = e.entities[i]; x.entity_id = el.value || null; ui.renderThread(); return; }
  if (act === 'plan-type') {
    const x = e.entities[i]; x.entity_id = el.value.trim() || null; x.typed = true;
    const btn = document.querySelector(`[data-action="plan-build"][data-b="${CSS.escape(b.id)}"]`);
    if (btn) btn.disabled = !e.entities.filter(y => !y.removed).every(y => y.entity_id);
    hintEntities(b, el.value); return;
  }
  if (act === 'plan-remove') { e.entities[i].removed = true; ui.renderThread(); return; }
  if (act === 'plan-add') {
    const inp = el.querySelector('input'), id = inp.value.trim(); if (!id) return;
    e.entities.push({ name: id, role: 'Added by you', status: 'ok', entity_id: id, removed: false });
    ui.renderThread(); return;
  }
  if (act === 'm-remove') { const row = d.row, a = accessOf(e.manifest); a[row].splice(i, 1); ui.renderThread(); return; }
  if (act === 'm-add') {
    const inp = el.querySelector('input'), v = inp.value.trim(); if (!v) return;
    const a = accessOf(e.manifest); a[d.row] = a[d.row] || [];
    a[d.row].push(d.row === 'stores' ? { what: v, scope: el.querySelector('select').value } : v);
    ui.renderThread(); return;
  }
  if (act === 'plan-build') {
    const ents = e.entities.filter(x => !x.removed);
    try {
      await post(`/api/builds/${b.id}/plan`, { entities: ents.map(x => ({ name: x.name, entity_id: x.entity_id, role: x.role })), manifest: e.manifest });
      b.planState = 'confirmed'; ui.renderThread();
    } catch (err) { setError(err); }
  }
}
let hintTimer;
function hintEntities(b, q) {
  clearTimeout(hintTimer);
  if (q.trim().length < 2) return;
  hintTimer = setTimeout(async () => {
    try {
      const r = await get(`/api/entities?q=${encodeURIComponent(q.trim())}`);
      b.edit.hints = (r.entities || r).map(x => (typeof x === 'string' ? x : x.entity_id)).slice(0, 20);
      const dl = document.getElementById('entity-hints');
      if (dl) dl.innerHTML = b.edit.hints.map(h => `<option value="${esc(h)}"></option>`).join('');
    } catch { /* the field still takes a typed id */ }
  }, 250);
}
