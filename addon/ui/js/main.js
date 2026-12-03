import { S, ui, toast, setError, clearError, renderError, actionButton, providerOk, providerName, modeName, effectiveMode, TRADEOFF } from './state.js';
import '../airgap-theme/theme.js';
import { get, post, url } from './api.js';
import { esc, ic, $, plural, fmtTokens, fmtCost, iconName } from './util.js';
import { buildHtml, fromThreadEntry, addBuild, buildsOfApp, running, startBuild, cancelBuild, planAction, providerReady } from './build.js';
import { mountPreview, unmountPreview, renderCalls, pushTheme } from './preview.js';
import { frameHtml, infoHtml, emptyPanel } from './panel.js';
import { libraryHtml } from './library.js';
import { sheetHtml, afterSheet, openSheet, closeSheet, sheetAction, termSend, refreshProviders, saveSettings, watchLocalCheck, qualTerm, sheetPickFor } from './sheets.js';

/* ---------- theme ---------- */
// theme.js owns the choice (data-theme on <html>, remembered by the browser) and labels the toggle, which stays
// one element so its labels survive re-renders; its icon shows the next mode (style.css). Apps wear the airgap
// palette in Home Assistant's light or dark, so in the Home Assistant default mode the preview takes the scheme
// that mode resolved to.
const themeToggle = $('theme-toggle');
themeToggle.innerHTML = ic('sun', 'to-light') + ic('home', 'to-default') + ic('moon', 'to-dark');
function readTheme() {
  const root = document.documentElement, t = root.dataset.theme;
  return t === 'light' || t === 'dark' ? t : getComputedStyle(root).colorScheme === 'dark' ? 'dark' : 'light';
}
function followTheme() { S.theme = readTheme(); pushTheme(); }

/* ---------- shell ---------- */
function renderSide() {
  const u = S.session.user, home = !S.appId;
  $('side').innerHTML = `
    <div class="side-head">${ic('grid')}<span>App builder</span></div>
    <div class="side-list">
      <button class="nav ${home ? 'on' : ''}" data-action="home">${ic('plus')}New app</button>
      <div class="nav-label">Your apps</div>
      ${S.apps.length ? S.apps.map(a => `<button class="nav ${S.appId === a.id ? 'on' : ''}" data-action="open-app" data-id="${esc(a.id)}">${ic(a.icon)}${esc(a.name)}</button>`).join('') : '<div class="nav-empty">No apps yet</div>'}
    </div>
    <div class="side-foot">${u.is_admin ? `<button class="nav" data-action="sheet" data-s="settings">${ic('sliders')}Builder settings</button>` : ''}<div class="nav" style="cursor:default"><span class="avatar">${esc((u.name || '?').charAt(0).toUpperCase())}</span>${esc(u.name)}</div></div>`;
}
function provChip() {
  const id = S.settings && S.settings.provider, ok = id && providerOk(id);
  // Signed in but none chosen yet: the person picks one, nothing needs signing in.
  const label = id ? `${esc(providerName(id))}, ${ok ? (id === 'local' ? 'qualified' : id.endsWith('_api_key') ? 'key set' : 'signed in') : 'sign in needed'}`
    : S.providers.some(p => providerOk(p.id)) ? 'Choose a provider' : 'No provider, sign in needed';
  return `<button class="pill ${ok ? 'ok' : 'warn'}" data-action="sheet" data-s="provider"><i class="live"></i>${label}</button>`;
}
function renderTop() {
  const el = $('top'); if (!el) return;
  const a = S.app;
  el.innerHTML = `<h1>${a ? ic(a.icon) + esc(a.name) : ic('books') + 'New app'}</h1>
      <div class="vers chips" id="vers" aria-label="Versions"></div>
      <span class="spacer"></span>${provChip()}
      ${a ? `<button class="btn ghost" data-action="home">${ic('books', 'sm')}Library</button>` : ''}${S.session.user.is_admin ? `<button class="iconbtn phone-only" data-action="sheet" data-s="settings" aria-label="Builder settings">${ic('sliders')}</button>` : ''}`;
  el.append(themeToggle);
}
function renderMain() {
  const a = S.app;
  S.viewKey = S.appId || '';
  $('main').innerHTML = `
    <div class="top" id="top"></div>
    <div id="errbar" hidden></div><div id="faults"></div>
    <div class="work">
      <section class="chat" aria-label="Build conversation">
        <div class="thread" id="thread"></div>
        <form class="composer" id="composer"><div class="chips" id="chips"></div><div class="modebar" id="modebar"></div>
          <div class="ask"><input class="input" id="prompt-input" autocomplete="off" aria-label="Describe the app or a change">
            <button class="btn primary" id="build-btn" type="submit" style="height:40px">${ic('send', 'sm')}Build</button></div>
          <div class="monthline" id="monthline"></div></form>
      </section>
      <section class="panel" id="panel" aria-label="${a ? 'Preview and permissions' : 'Sample library'}"></section>
    </div>`;
  renderTop(); renderError(); renderFaults(); renderVers(); renderThread(true); renderComposer(); renderPanel(true);
}
function renderFaults() {
  const el = $('faults'); if (!el) return;
  const fs = (S.session.faults || []);
  el.innerHTML = fs.map(f => { const e = f.error || f; return `<div class="banner stale fault">${ic('bell', 'sm')}<span class="grow">${esc(e.message)}</span>${actionButton(e.action)}</div>`; }).join('');
}
function renderVers() {
  const el = $('vers'); if (!el) return;
  const a = S.app;
  el.innerHTML = a ? [...a.versions].sort((x, y) => x.n - y.n).map(v => `<button class="ver ${S.ver === v.n ? 'on' : ''}" data-action="ver" data-v="${v.n}" title="${esc(modeName(v.mode))}">v${v.n} · ${v.mode === 'written' ? 'written' : 'widgets'}${a.live === v.n ? ' · live' : ''}</button>`).join('') : '';
}
function renderThread(stick) {
  const el = $('thread'); if (!el) return;
  const keep = document.activeElement && document.activeElement.closest && document.activeElement.closest('#thread') ? document.activeElement.dataset.k : null;
  const sel = keep && document.activeElement.selectionStart;
  const near = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
  const builds = S.appId ? buildsOfApp() : [];
  if (!S.appId) el.innerHTML = `<div class="empty"><h2>Describe the app you want</h2><p>It can use your devices or none at all. It runs in a sandbox inside your home and can do only what its permissions list. Or start from one of the ${S.library ? S.library.samples.length : ''} samples in the library.</p></div>`;
  else if (!S.app) el.innerHTML = '<div class="empty"><p>Loading the app.</p></div>';
  else if (!builds.length) el.innerHTML = `<div class="empty"><h2>${esc(S.app.name)}</h2><p>Ask for a change below. The builder shows its plan before it writes anything.</p></div>`;
  else el.innerHTML = builds.map(buildHtml).join('');
  if (stick || near) el.scrollTop = el.scrollHeight;
  if (keep) { const f = el.querySelector(`[data-k="${CSS.escape(keep)}"]`); if (f) { f.focus(); try { if (sel != null) f.setSelectionRange(sel, sel); } catch { /* no selection on this input type */ } } }
}
function renderComposer() {
  const chips = $('chips'); if (!chips) return;
  const busy = running(), can = S.session.can_build;
  const sug = (S.library && S.library.suggestions) || [];
  chips.innerHTML = can && !busy ? sug.slice(0, 3).map(s => `<button type="button" class="chip" data-action="chip" data-key="${esc(s.key)}" data-label="${esc(s.label)}">${esc(s.label)}</button>`).join('') : '';
  const inp = $('prompt-input'), btn = $('build-btn');
  inp.placeholder = !can ? 'Only admins can build here' : busy ? 'Building' : S.appId ? 'Ask for a change' : 'Describe the app you want';
  inp.disabled = !can || busy; btn.disabled = !can || busy;
  renderModeBar(can && !busy);
  const m = S.usage && S.usage.month;
  $('monthline').innerHTML = !can ? 'Ask an admin to change Build access in Builder settings.' : m && (m.tokens_in || m.tokens_out) ? `${ic('coin', 'sm')}This month: ${fmtTokens(m.tokens_in)} tokens in, ${fmtTokens(m.tokens_out)} out${m.cost != null ? `, ${esc(fmtCost(m.cost, m.currency))}` : ''}.` : '';
}
function renderModeBar(enabled) {
  const el = $('modebar'); if (!el) return;
  const cur = effectiveMode();
  const btn = (m, label) => `<button type="button" class="${cur === m ? 'on' : ''}" data-action="mode" data-m="${m}" aria-pressed="${cur === m}"${enabled ? '' : ' disabled'}>${label}</button>`;
  el.innerHTML = `<span class="sub" id="mode-label">${S.appId ? 'Page for this change' : 'Page for this app'}</span>
    <span class="segctl" role="group" aria-labelledby="mode-label">${btn('widgets', modeName('widgets'))}${btn('written', modeName('written'))}</span>
    ${S.modeAsk ? `<div class="banner stale modeask" role="alert">${ic('bell', 'sm')}<span class="grow">${esc(TRADEOFF)}</span>
      <button type="button" class="btn" data-action="mode-yes">Use written mode</button><button type="button" class="btn ghost" data-action="mode-no">Keep widgets</button></div>` : ''}`;
}
let paneKey = '';
function renderPanel(force) {
  const el = $('panel'); if (!el) return;
  if (!S.appId) { unmountPreview(); paneKey = ''; el.innerHTML = libraryHtml(); return; }
  if (!S.app) { el.innerHTML = '<p class="dim">Loading the app.</p>'; return; }
  if (!S.app.versions.length) { unmountPreview(); paneKey = ''; el.innerHTML = emptyPanel; return; }
  const key = `${S.appId}:${S.ver}`;
  if (force || paneKey !== key || !$('pv')) {
    paneKey = key;
    el.innerHTML = `<div id="pv">${frameHtml()}</div><div id="pinfo"></div>`;
    renderCalls();
    mountPreview(S.appId, S.ver, $('stage'));
  }
  renderInfo();
}
function renderInfo() { const el = $('pinfo'); if (el) el.innerHTML = infoHtml(); }
function renderSheet() {
  const o = $('overlay'), html = sheetHtml();
  document.documentElement.classList.toggle('sheet-open', !!html);
  if (!html) { o.innerHTML = ''; return; }
  const keep = document.activeElement && o.contains(document.activeElement) ? document.activeElement.id : null;
  o.innerHTML = `<div class="scrim" data-action="close-sheet">${html}</div>`;
  afterSheet();
  if (keep) { const f = document.getElementById(keep); if (f) f.focus(); }
}
function render() { renderSide(); renderMain(); renderSheet(); }
Object.assign(ui, { render, renderThread, renderInfo, renderSheet, renderComposer, renderSide, go: p => { location.hash = `#${p}`; }, loadApp });

/* ---------- data ---------- */
async function loadLibrary() {
  try { S.library = await get(`/api/library${S.appId ? `?app_id=${encodeURIComponent(S.appId)}` : ''}`); } catch (e) { setError(e); }
  renderComposer(); if (!S.appId) { renderPanel(); renderThread(); }
}
async function loadApp(id, ver) {
  let app;
  try { app = await get(`/api/apps/${encodeURIComponent(id)}`); } catch (e) {
    if (!S.buildOrder.some(b => S.builds[b].appId === id)) { setError(e); ui.go('/'); return; }
    // A new app has no versions yet; name it from the request, as the builder does.
    const first = S.buildOrder.map(k => S.builds[k]).find(b => b.appId === id);
    const name = first ? first.request.trim().split(/\s+/).slice(0, 3).join(' ') : id;
    app = { id, name, icon: 'grid', versions: [], live: null, access: 'admins', users: [], grants: [], thread: [] };
  }
  const changed = S.appId !== id || !S.app || S.app.id !== id;
  S.app = app; S.appId = id;
  for (const t of app.thread || []) if (!S.builds[t.build_id]) addBuild(fromThreadEntry({ ...t, app_id: id })).appId = id;
  const vs = app.versions.map(v => v.n);
  S.ver = ver && vs.includes(ver) ? ver : S.ver && vs.includes(S.ver) && !changed ? S.ver : app.live ?? (vs.length ? Math.max(...vs) : null);
  if (changed) { S.draft = { access: app.access || 'admins', users: [...(app.users || [])], grants: {} }; S.mode = null; S.modeAsk = false; }
  S.grantError = false; S.activity = null; S.activityAll = false;
  renderSide(); renderTop(); renderVers(); renderThread(true); renderComposer();
  if (S.ver) await loadVersion(S.ver); else renderPanel();
  loadLibrary();
}
async function loadVersion(n) {
  S.ver = n; S.vd = { key: `${S.appId}:${n}`, data: null };
  renderVers(); renderPanel();
  try {
    const key = S.vd.key, data = await get(`/api/apps/${S.appId}/versions/${n}`);
    if (S.vd.key !== key) return;
    S.vd.data = data; S.draft.grants = {};
    renderInfo();
    if (S.app.live != null) loadActivity();
    if (S.draft.access === 'users') loadUsers();
  } catch (e) { setError(e); }
}
async function loadActivity() {
  try { S.activity = await get(`/api/apps/${S.appId}/activity`); } catch (e) { S.activity = { entries: [] }; setError(e); }
  renderInfo();
}
async function loadUsers() { if (S.users) return; try { S.users = await get('/api/users'); renderInfo(); } catch (e) { setError(e); } }
async function runScan() {
  S.libView = 'scan'; S.scan = null; renderPanel();
  try { S.scan = await get('/api/library/scan'); } catch (e) { setError(e); }
  renderPanel();
}

/* ---------- routing ---------- */
function parseRoute() {
  const m = /^#\/apps\/([^/]+)(?:\/v(\d+))?$/.exec(location.hash);
  return m ? { appId: decodeURIComponent(m[1]), ver: m[2] ? +m[2] : null } : { appId: null, ver: null };
}
async function route() {
  const r = parseRoute();
  if (r.appId === S.appId && S.app && S.viewKey === (r.appId || '')) {
    if (r.ver && r.ver !== S.ver && S.app.versions.some(v => v.n === r.ver)) await loadVersion(r.ver);
    return;
  }
  unmountPreview(); paneKey = ''; S.confirm = null; renderSheet();
  S.appId = r.appId; S.app = null; S.vd = null; S.activity = null; S.libView = S.libView === 'scan' ? 'all' : S.libView;
  renderSide(); renderMain();
  if (r.appId) await loadApp(r.appId, r.ver); else { S.library = null; await loadLibrary(); }
}

/* ---------- actions ---------- */
async function publish() {
  const vd = S.vd.data, d = S.draft, fresh = vd.fresh_grants || [];
  if (fresh.some(item => !(d.grants[item] && d.grants[item].allow))) { S.grantError = 'allow'; renderInfo(); return; }
  if (fresh.some(item => d.grants[item].who === 'users' && !d.grants[item].users.length)) { S.grantError = 'nobody'; renderInfo(); return; }
  if (d.access === 'users' && !d.users.length) { toast('Choose at least one user, or pick Admins.'); return; }
  const first = S.app.live == null;
  // Each answer names who gets the item; chosen people travel only with that choice.
  const grants = fresh.map(item => { const g = d.grants[item]; return { item, who: g.who, users: g.who === 'users' ? g.users : [] }; });
  try {
    await post(`/api/apps/${S.appId}/publish`, { version: S.ver, access: d.access, users: d.access === 'users' ? d.users : [], grants });
    S.apps = await get('/api/apps'); await loadApp(S.appId, S.ver);
    toast(first ? `${S.app.name} is in the sidebar.` : `${S.app.name} v${S.ver} is live.`);
  } catch (e) { setError(e); }
}
async function saveAccess() {
  const d = S.draft;
  if (S.app.live == null || S.app.live !== S.ver) return;
  if (d.access === 'users' && !d.users.length) return;
  try { await post(`/api/apps/${S.appId}/access`, { access: d.access, users: d.access === 'users' ? d.users : [] }); toast('Access saved.'); } catch (e) { setError(e); }
}
const CONFIRMS = {
  unpublish: () => ({ title: 'Remove from the sidebar?', body: `${S.app.name} leaves the sidebar and its owned automations and helpers are removed. Its versions stay here.`, label: 'Remove', danger: true }),
  delete: () => ({ title: `Delete ${S.app.name}?`, body: `${S.app.name}, its versions and its build history are removed for good.`, label: 'Delete', danger: true }),
  rollback: v => ({ title: `Restore v${v}?`, body: `v${v} becomes the live version with its own permissions, and its owned automations and helpers are put back. The version live now stays in the list.`, label: `Restore v${v}`, danger: false })
};
// A confirmation acts on the app it was opened for, whatever page is showing when it is answered.
async function doConfirm() {
  const c = S.confirm; S.confirm = null; renderSheet();
  const { id, name } = c;
  try {
    if (c.kind === 'delete') {
      await post(`/api/apps/${id}/delete`); toast(`${name} is deleted.`);
      S.apps = await get('/api/apps'); if (S.appId === id) ui.go('/'); else renderSide(); return;
    }
    if (c.kind === 'unpublish') { await post(`/api/apps/${id}/unpublish`); toast(`${name} is no longer in the sidebar.`); }
    else { await post(`/api/apps/${id}/rollback`, { version: c.v }); toast(`v${c.v} is live.`); }
    S.apps = await get('/api/apps');
    if (S.appId === id) await loadApp(id, c.kind === 'rollback' ? c.v : S.ver); else renderSide();
  } catch (e) { setError(e); }
}
async function runOp(op, href) {
  clearError();
  if (op === 'reload') location.reload();
  else if (op === 'sign_in' || op === 'providers') openSheet('provider');
  else if (op === 'settings' || op === 'open_settings') openSheet('settings');
  else if (op === 'retry') { /* the error is dismissed; the person repeats the step */ }
  else if (href) window.open(href, '_blank', 'noopener');
}

document.addEventListener('click', async e => {
  const el = e.target.closest('[data-action]'); if (!el || el.matches('form,select,input,textarea')) return;
  const act = el.dataset.action, d = el.dataset;
  if (act === 'close-sheet' && e.target !== el) return;
  if (['pick', 'apikey-which', 'rounds', 'login', 'logout', 'test', 'qualify', 'use', 'draft-rounds', 'price-add', 'price-remove', 'save-settings'].includes(act)) return sheetAction(act, el);
  if (act.startsWith('plan-') || act.startsWith('m-')) return planAction(act, d, el);
  switch (act) {
    case 'dismiss-error': clearError(); break;
    case 'open-href': window.open(d.href, '_blank', 'noopener'); break;
    case 'op': runOp(d.op, d.href); break;
    case 'home': if (running() && S.appId) { /* a build keeps running in the background */ } ui.go('/'); break;
    case 'open-app': ui.go(`/apps/${encodeURIComponent(d.id)}`); break;
    case 'ver': ui.go(`/apps/${encodeURIComponent(S.appId)}/v${d.v}`); break;
    case 'device': S.device = d.d; document.querySelectorAll('.frame-bar .segctl button').forEach(b => b.classList.toggle('on', b.dataset.d === d.d)); $('stage').classList.toggle('phone', d.d === 'phone'); break;
    case 'libcat': S.libCat = d.c; S.libView = 'all'; renderPanel(); break;
    case 'libscan': runScan(); break;
    case 'lib-open': {
      const have = S.apps.find(a => a.id === d.id);
      if (have) { ui.go(`/apps/${encodeURIComponent(d.id)}`); break; }
      const s = S.library.samples.find(x => x.id === d.id);
      startBuild({ prompt: s.prompt || s.name, sampleId: s.id }); break;
    }
    case 'chip': startBuild({ prompt: d.label, sampleId: S.appId ? undefined : d.key.split(':')[0] }); break;
    case 'cancel-build': cancelBuild(d.b); break;
    case 'mode':
      if (d.m === 'written' && effectiveMode() !== 'written' && !S.writtenSeen) S.modeAsk = true;
      else { S.mode = d.m; S.modeAsk = false; }
      renderComposer(); break;
    case 'mode-yes':
      S.writtenSeen = true; S.mode = 'written'; S.modeAsk = false;
      try { localStorage.setItem('ab-written-seen', '1'); } catch { /* storage blocked: ask again next time */ }
      renderComposer(); break;
    case 'mode-no': S.modeAsk = false; renderComposer(); break;
    case 'focus-composer': $('prompt-input').focus(); break;
    case 'sheet': if (S.sheet) closeSheet(); openSheet(d.s); break;
    case 'close': case 'close-sheet': closeSheet(); break;
    case 'confirm-no': S.confirm = null; renderSheet(); break;
    case 'confirm-yes': doConfirm(); break;
    case 'start': {
      closeSheet();
      if (d.s === 'describe') $('prompt-input') && $('prompt-input').focus();
      else if (d.s === 'sample') { S.libView = 'all'; ui.go('/'); }
      else { ui.go('/'); runScan(); }
      break;
    }
    case 'publish': publish(); break;
    case 'unpublish': S.confirm = { kind: 'unpublish', id: S.appId, name: S.app.name, ...CONFIRMS.unpublish() }; renderSheet(); break;
    case 'delete': S.confirm = { kind: 'delete', id: S.appId, name: S.app.name, ...CONFIRMS.delete() }; renderSheet(); break;
    case 'rollback': S.confirm = { kind: 'rollback', id: S.appId, name: S.app.name, v: +d.v, ...CONFIRMS.rollback(+d.v) }; renderSheet(); break;
    case 'refresh-activity': loadActivity(); break;
    case 'activity-all': S.activityAll = !S.activityAll; renderInfo(); break;
    case 'copy-link': try { await navigator.clipboard.writeText(d.link); toast('Link copied.'); } catch { toast(d.link); } break;
  }
});
document.addEventListener('keydown', e => {
  if (e.key === 'Escape' && (S.sheet || S.confirm)) { if (S.confirm) { S.confirm = null; renderSheet(); } else closeSheet(); }
});
document.addEventListener('input', e => {
  const el = e.target;
  if (el.id === 'lib-q') { S.libQ = el.value; const pos = el.selectionStart; renderPanel(); const n = $('lib-q'); if (n) { n.focus(); n.setSelectionRange(pos, pos); } }
  else if (el.id === 'local-url') S.localUrl = el.value;
  else if (el.id === 'local-model') S.localModel = el.value;
  else if (el.dataset && el.dataset.action === 'plan-type') planAction('plan-type', el.dataset, el);
});
document.addEventListener('change', e => {
  const el = e.target, a = el.dataset && el.dataset.action;
  if (['assist-time', 'assist-flag', 'assist-helper', 'assist-hints'].includes(a)) return sheetAction(a, el);
  if (a === 'plan-pick') return planAction(a, el.dataset, el);
  if (el.id === 'access-select') { S.draft.access = el.value; if (el.value === 'users') loadUsers(); renderInfo(); saveAccess(); }
  else if (a === 'grant' || a === 'grant-who' || a === 'grant-user') {
    // An allowed item starts with admins only, the narrowest answer, until the admin picks another.
    const item = el.dataset.item, g = S.draft.grants[item] || (S.draft.grants[item] = { allow: false, who: 'admins', users: [] });
    if (a === 'grant') g.allow = el.checked;
    else if (a === 'grant-who') { g.who = el.value; if (g.who === 'users') loadUsers(); }
    else g.users = el.checked ? [...g.users, el.dataset.u] : g.users.filter(x => x !== el.dataset.u);
    S.grantError = false; renderInfo();
    // The panel is drawn again, so the control just used keeps the focus.
    const f = document.querySelector(`[data-action="${a}"][data-item="${CSS.escape(item)}"]${a === 'grant-user' ? `[data-u="${CSS.escape(el.dataset.u)}"]` : ''}`);
    if (f) f.focus();
  }
  else if (a === 'user') { const u = el.dataset.u; S.draft.users = el.checked ? [...S.draft.users, u] : S.draft.users.filter(x => x !== u); saveAccess(); }
});
document.addEventListener('submit', e => {
  e.preventDefault();
  const f = e.target, a = f.dataset.action;
  if (a === 'term-send') return termSend(f);
  if (a === 'm-add' || a === 'plan-add') return planAction(a, f.dataset, f);
  if (f.id !== 'composer') return;
  const input = $('prompt-input'), text = input.value.trim();
  if (!text) { toast('Describe the app or the change first.'); input.focus(); return; }
  input.value = '';
  startBuild({ prompt: text });
});
addEventListener('hashchange', route);

/* ---------- start ---------- */
async function boot() {
  followTheme();
  // style: theme.js sets color-scheme there from the Home Assistant frontend around the default mode.
  new MutationObserver(followTheme).observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme', 'style'] });
  matchMedia('(prefers-color-scheme: dark)').addEventListener('change', followTheme);
  if (new URLSearchParams(location.search).has('mock')) await import('../dev/mock.js');
  try {
    [S.session, S.settings, S.providers, S.apps, S.usage] = await Promise.all([get('/api/session'), get('/api/settings'), get('/api/providers'), get('/api/apps'), get('/api/usage')]);
  } catch (e) {
    // No inline handler: the UI's policy runs only its own module scripts.
    document.querySelector('.wrap').innerHTML = `<div class="boot"><p>${esc(e.message)}</p><button class="btn primary" id="reload">Reload</button></div>`;
    document.getElementById('reload').addEventListener('click', () => location.reload());
    return;
  }
  const r = parseRoute();
  S.appId = r.appId;
  renderSide(); renderMain(); renderSheet();
  watchLocalCheck();
  if (r.appId) loadApp(r.appId, r.ver); else loadLibrary();
  if (S.session.first_run) openSheet('provider', { first: true });
}
Object.assign(window, { __ab: { S, qualTerm, sheetPickFor } });
boot();
