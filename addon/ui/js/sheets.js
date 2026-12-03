import { S, ui, toast, setError, providerById, providerOk, PROVIDER_NAME } from './state.js';
import { get, post, put, sse, socket } from './api.js';
import { esc, ic, sentence, fmtTokens, fmtCost, fmtDuration, clamp } from './util.js';
import { createTerm } from './term.js';

const TILES = [
  { id: 'claude', name: 'Claude', tool: 'Claude Code, your Claude plan' },
  { id: 'codex', name: 'ChatGPT', tool: 'Codex, your ChatGPT plan' },
  { id: 'apikey', name: 'API key', tool: 'Billed per token' },
  { id: 'local', name: 'Local model', tool: 'Your own hardware' }
];
const LEAVES = {
  claude: 'Your requests, the app\'s files, and the entity details the agent reads go to Anthropic.',
  claude_api_key: 'Your requests, the app\'s files, and the entity details the agent reads go to Anthropic.',
  codex: 'Your requests, the app\'s files, and the entity details the agent reads go to OpenAI.',
  codex_api_key: 'Your requests, the app\'s files, and the entity details the agent reads go to OpenAI.',
  local: 'Your requests, the app\'s files, and the entity details the agent reads go only to the model server you entered.'
};
const NOTES = {
  claude: 'This is Claude Code\'s own sign-in, running unmodified inside the builder. Your token stays with Claude Code; the builder never reads it.',
  codex: 'Codex\'s device-code sign-in suits a home server with no browser. Your token stays with Codex; the builder never reads it.',
  apikey: 'Use a key when you would rather pay per token than use a plan. Keys are set in the add-on configuration, never here.'
};
const STATUS_WORD = { signed_in: 'Signed in', signed_out: 'Not signed in', set: 'Key set', not_set: 'No key set', qualified: 'Qualified', unqualified: 'Not qualified', refused: 'Refused', checking: 'Checking', error: 'Needs attention' };
const statusWord = p => (p ? STATUS_WORD[p.status] || sentence(p.status) : 'Unknown');

const termModel = createTerm(s => { if (S.termWs && S.termWs.readyState === 1) S.termWs.send(new TextEncoder().encode(s)); });
let provEs = null;

/* ---------- provider events ---------- */
function openProviderEvents() {
  if (provEs) return;
  provEs = sse('/api/providers/events', {
    login: async d => {
      if (!d) return;
      S.login[d.provider] = { ...S.login[d.provider], done: true, success: d.success, error: d.error };
      await refreshProviders();
      if (d.success) { toast(`${PROVIDER_NAME[d.provider] || d.provider} is signed in.`); }
      else if (d.error) toast(d.error);
      ui.renderSheet();
    },
    qualify: d => {
      if (!d) return;
      S.qual = S.qual || newQual();
      if (d.done !== undefined) {
        Object.assign(S.qual, { done: true, ok: d.ok, summary: d.summary, advice: d.advice || [], running: false, working: null });
        toast(`${d.model || S.qual.model || 'The local model'}: ${d.summary}`);
        refreshProviders().then(() => { if (S.sheet !== 'provider') closeProviderEvents(); ui.renderSheet(); });
      } else if (d.working !== undefined) {
        // Only the step changes: the sheet is not drawn again, so a field being typed in keeps its text.
        S.qual.working = d.working;
        const w = document.getElementById('qual-working');
        if (w) w.textContent = d.working; else ui.renderSheet();
        return;
      } else S.qual.lines.push({ ok: d.ok, text: d.line });
      ui.renderSheet();
    }
  });
  provEs.addEventListener('open', resyncCheck);
}
// After a reconnect, when the page comes back from the background, and every 15 s while the
// check shows, the check is read again from the builder, which keeps it: events can be missed.
// The sheet is drawn again only when a line or the end changed, so a field keeps its text.
const qualKey = q => (q ? `${q.lines.length}|${q.running}|${q.done}|${q.summary || ''}` : '');
let lastSync = 0;
function resyncCheck() {
  if (!provEs && !(S.qual && S.qual.running)) return Promise.resolve();
  lastSync = Date.now();
  const before = qualKey(S.qual);
  return refreshProviders().then(() => {
    if (qualKey(S.qual) !== before) { ui.renderSheet(); return; }
    const w = document.getElementById('qual-working');
    if (w && S.qual && S.qual.working) w.textContent = S.qual.working;
  });
}
document.addEventListener('visibilitychange', () => { if (document.visibilityState === 'visible') resyncCheck(); });
function closeTerm() { if (S.termWs) { try { S.termWs.close(); } catch { /* closed */ } S.termWs = null; } }
function closeProviderEvents() { if (provEs) { provEs.close(); provEs = null; } closeTerm(); }

const newQual = (model = '') => ({ lines: [], running: true, done: false, advice: [], working: null, startedAt: Date.now(), model });
// The check the builder keeps, as the sheet shows it.
function fromCheck(c) {
  return { lines: (c.lines || []).map(l => ({ ok: l.ok, text: l.line })), running: !!c.running, done: !c.running, ok: c.ok, summary: c.summary, advice: c.advice || [], working: c.working, startedAt: Date.now() - (c.elapsed_secs || 0) * 1000, model: c.model };
}
function syncQual() {
  const loc = providerById('local');
  if (loc && loc.check) S.qual = fromCheck(loc.check);
  // The builder restarted: the check it ran is gone, never left at "Checking".
  else if (S.qual && S.qual.running) S.qual = null;
}

export async function refreshProviders() {
  try { S.providers = await get('/api/providers'); syncQual(); } catch (e) { setError(e); }
}
// A check that runs while the page loads keeps reporting, so its end shows as a toast.
export function watchLocalCheck() {
  syncQual();
  if (S.qual && S.qual.running) openProviderEvents();
}

// The tile the provider sheet opens on: the one asked for, a local check that is running (so it
// does not look stopped), then the provider in use.
export const sheetPickFor = (opts, settings, qual) =>
  opts.pick || (qual && qual.running ? 'local' : null) || groupOf(settings && settings.provider) || 'claude';
export async function openSheet(kind, opts = {}) {
  S.sheet = kind; S.testResult = null; S.firstStep = opts.first ? 'provider' : null;
  if (kind === 'provider') {
    S.sheetPick = sheetPickFor(opts, S.settings, S.qual);
    const loc = providerById('local') || {};
    S.localUrl = S.localUrl || loc.base_url || ''; S.localModel = S.localModel || loc.model || '';
    openProviderEvents(); await refreshProviders();
    S.sheetPick = sheetPickFor(opts, S.settings, S.qual);
  }
  if (kind === 'settings') {
    S.draftSettings = structuredClone(S.settings);
    try { S.usage = await get('/api/usage'); } catch { /* the totals stay as they were */ }
  }
  ui.renderSheet();
}
// A running check keeps its events open after the sheet closes, for the toast at its end.
export function closeSheet() { S.sheet = null; if (S.qual && S.qual.running) closeTerm(); else closeProviderEvents(); S.confirm = null; ui.renderSheet(); }
const groupOf = id => (id === 'claude_api_key' || id === 'codex_api_key' ? 'apikey' : id);

/* ---------- provider sheet ---------- */
function termArea(pick) {
  if (pick === 'claude') {
    const open = S.termWs && S.termWs.readyState <= 1;
    return `<div class="term" id="term" tabindex="0" role="log" aria-label="Claude Code sign-in terminal" aria-live="polite">${open ? '' : '<span class="d">Start the sign-in to open Claude Code\'s own sign-in here. Approve it in your browser, and paste the code it shows if it asks.</span>'}</div>
      ${open ? `<form class="localrow" data-action="term-send"><input class="input" id="term-line" autocomplete="off" aria-label="Send a line to the terminal" placeholder="Type or paste a line, such as the code, then press Enter"><button class="btn" type="submit">Send</button></form>` : ''}`;
  }
  if (pick === 'codex') {
    const l = S.login.codex;
    if (!l || !l.userCode) return `<div class="term"><span class="d">Start the sign-in to get a code. You approve it on any device.</span></div>`;
    return `<div class="term">Open <a class="tl" href="${esc(l.verificationUrl)}" target="_blank" rel="noopener noreferrer">${esc(l.verificationUrl)}</a> on any device\nand enter the code <span class="h big">${esc(l.userCode)}</span>\n\n${l.done ? (l.success ? '<span class="h">Signed in with ChatGPT.</span>' : `<span class="x">${esc(l.error || 'The sign-in did not finish.')}</span>`) : '<span class="d">Waiting for approval</span>'}</div>`;
  }
  if (pick === 'local') {
    const q = S.qual;
    if (!q) return `<div class="term"><span class="d">Not checked yet. A model must qualify before it can build.</span></div>`;
    return `${q.running ? `<p class="sub" style="margin:0">${esc(PREFACE)}</p>` : ''}${qualTerm(q)}${q.done ? adviceList(q) : ''}`;
  }
  const w = S.apikeyWhich;
  return `<div class="term"><span class="d">No sign-in here.</span>\nThe key is held by the add-on configuration and is shown only as set or not set.\n\nAnthropic key: ${providerOk('claude_api_key') ? '<span class="h">set</span>' : '<span class="x">not set</span>'}\nOpenAI key:    ${providerOk('codex_api_key') ? '<span class="h">set</span>' : '<span class="x">not set</span>'}</div>
    <div class="choice chips" role="radiogroup" aria-label="Which key to build with"><span class="lbl">Build with</span><button class="${w === 'claude_api_key' ? 'on' : ''}" role="radio" aria-checked="${w === 'claude_api_key'}" data-action="apikey-which" data-w="claude_api_key">Anthropic key (Claude)</button><button class="${w === 'codex_api_key' ? 'on' : ''}" role="radio" aria-checked="${w === 'codex_api_key'}" data-action="apikey-which" data-w="codex_api_key">OpenAI key (Codex)</button></div>`;
}

const PREFACE = 'This check can take a long time on local hardware: minutes for the server checks, and often an hour or more in all. You can close this window; Home Assistant notifies you when the check ends.';
// The word each line starts with, and its colour; the line is shown as it came.
const QUAL_MARK = { pass: 'h', 'Qualified.': 'h', FAIL: 'x', 'Refused.': 'x' };
function qualLine(l) {
  const m = /^(\S+)([\s\S]*)$/.exec(l.text || '') || ['', '', ''];
  return `<span class="${QUAL_MARK[m[1]] || (l.ok ? 'h' : 'x')}">${esc(m[1])}</span>${esc(m[2])}`;
}
const fmtElapsed = ms => { const s = Math.max(0, Math.floor(ms / 1000)), h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60; return h ? `${h} h ${m} min` : fmtDuration(s); };
// The check's lines, the summary once, and while it runs the step and the time so far.
export function qualTerm(q) {
  const rows = q.lines.map(qualLine);
  if (q.done && q.summary && !q.lines.some(l => l.text === q.summary)) rows.push(qualLine({ ok: q.ok, text: q.summary }));
  if (q.running) rows.push(`<span class="d"><span id="qual-working">${esc(q.working || 'Starting the check')}</span> (running <span id="qual-time">${fmtElapsed(Date.now() - q.startedAt)}</span>)</span>`);
  return `<div class="term" role="log" aria-live="polite">${rows.join('\n')}</div>`;
}
function adviceList(q) {
  const a = (q && q.advice) || [];
  return a.length ? `<p class="sub" style="margin:0"><b style="font-weight:500">What to do</b></p><ul class="caveats">${a.map(x => `<li>${esc(x)}</li>`).join('')}</ul>` : '';
}
let qualTimer = null;
function tickQual() {
  const el = document.getElementById('qual-time');
  if (!el || !S.qual || !S.qual.running) { clearInterval(qualTimer); qualTimer = null; return; }
  el.textContent = fmtElapsed(Date.now() - S.qual.startedAt);
  if (Date.now() - lastSync > 15000) resyncCheck();
}

const CAVEATS = ['Small models give small-model results: models in the 7 to 14 billion parameter range often fail to plan, write and fix an app, and a 30 billion parameter coder model still fails far more often than the hosted models.',
  'A failed build costs time without cost per token: the agent retries, and on a CPU or a small GPU one build can take many minutes.',
  'The model needs a context window of at least 32,000 tokens and reliable tool calling. The server must offer the OpenAI Responses API (POST /v1/responses).',
  'The checks still gate publishing, so a weak model makes fewer working apps, never unsafe ones. Prompts and entity names stay on your network.'];

function roundsControl() {
  const v = S.settings ? S.settings.rounds : 5;
  return `<div class="setting"><div class="grow"><b style="font-weight:500">Correction rounds</b><div class="sub">When a check fails, its output goes back to the model to fix. More rounds give a weaker model more chances, at the cost of time and tokens.</div></div>
    <div class="stepper"><button class="round" aria-label="Fewer rounds" data-action="rounds" data-d="-1" ${v <= 0 ? 'disabled' : ''}>−</button><span class="v" aria-live="polite">${v}</span><button class="round" aria-label="More rounds" data-action="rounds" data-d="1" ${v >= 20 ? 'disabled' : ''}>+</button></div></div>`;
}

function assistProfile(provider) {
  const local = provider === 'local';
  return { starter_files: true, short_output: local, repeat_warning: true, turn_minutes: local ? 45 : 15, helper: null, helper_hints: 3,
    ...((S.settings && S.settings.assist && S.settings.assist[provider]) || {}) };
}
function assistControls(provider) {
  const profile = assistProfile(provider), v = profile.turn_minutes;
  return `<div class="setting" style="align-items:flex-start;flex-direction:column"><h3 style="margin:0">Model assist</h3><div class="setting" style="width:100%;border-top:0;padding-top:0"><div class="grow"><label for="assist-time">Time per turn</label></div><select class="input" id="assist-time" data-action="assist-time">${[15, 30, 45, 60].map(n => `<option value="${n}" ${v === n ? 'selected' : ''}>${n} minutes</option>`).join('')}</select></div>
    <label><input type="checkbox" data-action="assist-flag" data-key="starter_files" ${profile.starter_files ? 'checked' : ''}> Starter files</label>
    <label><input type="checkbox" data-action="assist-flag" data-key="short_output" ${profile.short_output ? 'checked' : ''}> Short check output</label>
    <label><input type="checkbox" data-action="assist-flag" data-key="repeat_warning" ${profile.repeat_warning ? 'checked' : ''}> Repeat warning</label>
    <label for="assist-helper">Helper model</label><select class="input" id="assist-helper" data-action="assist-helper"><option value="" ${!profile.helper ? 'selected' : ''}>Off</option><option value="claude" ${profile.helper === 'claude' ? 'selected' : ''} ${providerOk('claude') ? '' : 'disabled'}>Claude</option><option value="codex" ${profile.helper === 'codex' ? 'selected' : ''} ${providerOk('codex') ? '' : 'disabled'}>ChatGPT</option></select>
    <label for="assist-hints">Helper hints per build</label><select class="input" id="assist-hints" data-action="assist-hints">${[1, 2, 3, 4, 5].map(n => `<option value="${n}" ${profile.helper_hints === n ? 'selected' : ''}>${n}</option>`).join('')}</select>
    <div class="sub">With a helper on, the failing check and the app's files leave your network.</div></div>`;
}

function providerSheet() {
  const pick = S.sheetPick, first = S.firstStep;
  if (first === 'start') {
    return `<div class="sheet" role="dialog" aria-modal="true" aria-labelledby="sheet-title"><h2 id="sheet-title">You are signed in</h2>${S.testResult ? `<div class="banner ok">${ic('check', 'sm')}<span>${esc(S.testResult.message)}</span></div>` : ''}<p class="dim" style="margin:0">Choose how to start.</p>
      <div class="starts"><button class="start" data-action="start" data-s="describe">${ic('edit')}<b>Describe an app</b><small>Say what you want in plain words.</small></button>
      <button class="start" data-action="start" data-s="sample">${ic('books')}<b>Start from a sample</b><small>Pick one of the apps people ask for most.</small></button>
      <button class="start" data-action="start" data-s="scan">${ic('home')}<b>Scan my home</b><small>See which samples fit your devices, with no model call.</small></button></div></div>`;
  }
  const prov = pick === 'apikey' ? providerById(S.apikeyWhich) : providerById(pick);
  const effective = pick === 'apikey' ? S.apikeyWhich : pick;
  const inUse = S.settings && S.settings.provider;
  const tile = t => {
    const p = t.id === 'apikey' ? (providerOk('claude_api_key') ? providerById('claude_api_key') : providerById('codex_api_key') || providerById('claude_api_key')) : providerById(t.id);
    const ok = p && ((t.id === 'apikey') ? providerOk('claude_api_key') || providerOk('codex_api_key') : providerOk(t.id));
    const use = groupOf(inUse) === t.id;
    return `<button type="button" class="opt ${pick === t.id ? 'on' : ''}" data-action="pick" data-p="${t.id}" aria-pressed="${pick === t.id}"><b>${t.name}</b><small>${t.tool}</small><span class="st" style="color:${ok ? 'var(--ok)' : p && p.status === 'refused' ? 'var(--bad)' : 'var(--faint)'}">${t.id === 'apikey' ? (ok ? 'Key set' : 'No key set') : statusWord(p)}${use ? ' · in use' : ''}</span></button>`;
  };
  const local = pick === 'local' ? `<ul class="caveats">${CAVEATS.map(c => `<li>${esc(c)}</li>`).join('')}</ul>
    <div class="localrow"><input class="input" id="local-url" value="${esc(S.localUrl)}" placeholder="http://your-server:11434/v1" aria-label="OpenAI-compatible server address" autocomplete="off"><input class="input" id="local-model" value="${esc(S.localModel)}" placeholder="Model name" aria-label="Model" autocomplete="off"></div>` : '';
  const canSignIn = pick === 'claude' || pick === 'codex';
  const ready = providerOk(effective);
  const login = S.login[pick];
  const tr = S.testResult ? `<div class="banner ${S.testResult.ok ? 'ok' : 'error'}">${ic(S.testResult.ok ? 'check' : 'x', 'sm')}<span>${esc(S.testResult.message)}</span></div>` : '';
  const title = first === 'provider' ? 'Set up App Builder' : 'AI provider for builds';
  return `<div class="sheet" role="dialog" aria-modal="true" aria-labelledby="sheet-title">
    <div style="display:flex;align-items:center;gap:8px"><h2 id="sheet-title">${title}</h2><span class="spacer"></span><button class="iconbtn" data-action="close" aria-label="Close">${ic('x')}</button></div>
    ${first === 'provider' ? '<p class="dim" style="margin:0">Choose the provider that will write your apps, sign in, and run the sign-in test.</p>' : ''}
    <div class="opts">${TILES.map(tile).join('')}</div>
    ${local}${termArea(pick)}
    ${prov && prov.detail && !(pick === 'local' && S.qual) ? `<p class="sub" style="margin:0">${esc(prov.detail)}</p>` : ''}
    ${pick === 'local' && !S.qual ? adviceList(prov) : ''}
    ${NOTES[pick] ? `<p class="dim" style="margin:0;font-size:13px">${esc(NOTES[pick])}</p>` : ''}
    <p class="leaves">${ic('shield', 'sm')}<span>${esc(LEAVES[effective])}</span></p>
    ${tr}${roundsControl()}${assistControls(effective)}
    <div class="sheet-foot">
      ${canSignIn ? `<button class="btn" data-action="login">${ready || (login && login.done) ? 'Sign in again' : 'Start sign-in'}</button>` : ''}
      ${pick === 'local' ? `<button class="btn" data-action="qualify" ${S.qual && S.qual.running ? 'disabled' : ''}>Check this model</button>` : ''}
      ${ready || canSignIn ? `<button class="btn" data-action="test" ${ready ? '' : 'disabled'}>Test sign-in</button>` : ''}
      ${canSignIn && ready ? `<button class="btn ghost danger" data-action="logout">Sign out</button>` : ''}
      <button class="btn primary" data-action="use" ${ready ? '' : 'disabled'}>Use ${pick === 'apikey' ? (effective === 'claude_api_key' ? 'the Anthropic key' : 'the OpenAI key') : TILES.find(t => t.id === pick).name} for builds</button></div></div>`;
}

/* ---------- settings sheet ---------- */
const CAP_FIELDS = [['build_cost', 'Cost limit for one build'], ['month_cost', 'Cost limit for one month'], ['build_tokens', 'Token limit for one build'], ['month_tokens', 'Token limit for one month']];
function settingsSheet() {
  const d = S.draftSettings || S.settings || {}, caps = d.caps || {}, prices = d.prices || {}, u = S.usage;
  const rows = Object.entries(prices).map(([m, p], i) => `<div class="pricerow" data-i="${i}"><input class="input" data-field="price-model" data-model="${esc(m)}" value="${esc(m)}" aria-label="Model name" placeholder="Model"><input class="input" type="number" min="0" step="any" data-field="price-input_per_mtok" data-model="${esc(m)}" value="${esc(p.input_per_mtok ?? '')}" aria-label="Input price per million tokens for ${esc(m)}" placeholder="Input"><input class="input" type="number" min="0" step="any" data-field="price-cached_input_per_mtok" data-model="${esc(m)}" value="${esc(p.cached_input_per_mtok ?? '')}" aria-label="Cached input price per million tokens for ${esc(m)}" placeholder="Cached"><input class="input" type="number" min="0" step="any" data-field="price-output_per_mtok" data-model="${esc(m)}" value="${esc(p.output_per_mtok ?? '')}" aria-label="Output price per million tokens for ${esc(m)}" placeholder="Output"><input class="input cur" data-field="price-currency" data-model="${esc(m)}" value="${esc(p.currency || 'USD')}" aria-label="Currency for ${esc(m)}" maxlength="3"><button class="iconbtn" data-action="price-remove" data-i="${i}" aria-label="Remove ${esc(m)}">${ic('x', 'sm')}</button></div>`).join('');
  const recent = u ? u.builds.slice(0, 6).map(b => `<tr><td>${esc(b.app_id)}</td><td>${esc(fmtDuration(b.seconds))}</td><td>${b.rounds}</td><td>${fmtTokens(b.tokens_in)} in, ${fmtTokens(b.tokens_out)} out</td><td>${b.cost != null ? esc(fmtCost(b.cost, u.month.currency)) : ''}</td></tr>`).join('') : '';
  return `<div class="sheet" role="dialog" aria-modal="true" aria-labelledby="sheet-title">
    <div style="display:flex;align-items:center;gap:8px"><h2 id="sheet-title">Builder settings</h2><span class="spacer"></span><button class="iconbtn" data-action="close" aria-label="Close">${ic('x')}</button></div>
    <div class="setting" style="border-top:0;padding-top:0"><div class="grow"><b style="font-weight:500">Correction rounds</b><div class="sub">From 0, no corrections, to 20. The default is 5.</div></div>
      <div class="stepper"><button class="round" aria-label="Fewer rounds" data-action="draft-rounds" data-d="-1">−</button><span class="v">${d.rounds}</span><button class="round" aria-label="More rounds" data-action="draft-rounds" data-d="1">+</button></div></div>
    <div class="setting"><div class="grow"><label for="build-access" style="font-weight:500">Who can build</label><div class="sub">Only admins can build at first. Everyone also lets the other users of your home build.</div></div>
      <select class="input" id="build-access" data-field="build_access"><option value="admins" ${d.build_access === 'admins' ? 'selected' : ''}>Admins</option><option value="everyone" ${d.build_access === 'everyone' ? 'selected' : ''}>Everyone</option></select></div>
    <div class="setting" style="align-items:flex-start"><div class="grow"><b style="font-weight:500">Limits</b><div class="sub">A build stops at a limit. Leave a field empty for no limit. Cost limits apply to API keys only.</div></div>
      <div class="caps">${CAP_FIELDS.map(([k, l]) => `<label>${l}<input class="input" type="number" min="0" step="any" data-field="cap-${k}" value="${esc(caps[k] ?? '')}"></label>`).join('')}</div></div>
    <div class="setting" style="align-items:flex-start;flex-direction:column"><div><b style="font-weight:500">Prices for API keys</b><div class="sub">Used to estimate cost for Codex with an API key, per million tokens. Claude reports its own cost.</div></div>
      <div class="prices"><div class="pricerow head"><span>Model</span><span>Input</span><span>Cached</span><span>Output</span><span>Currency</span><span></span></div>${rows || '<div class="sub">No prices set.</div>'}</div><button class="btn" data-action="price-add">${ic('plus', 'sm')}Add a model</button></div>
    <div class="setting" style="align-items:flex-start;flex-direction:column"><div><b style="font-weight:500">Cost so far</b><div class="sub">${u ? `This month: ${fmtTokens(u.month.tokens_in)} tokens in, ${fmtTokens(u.month.tokens_out)} out${u.month.cost != null ? `, ${esc(fmtCost(u.month.cost, u.month.currency))}` : ''}.` : 'No usage yet.'}</div></div>
      ${recent ? `<table class="tbl"><thead><tr><th>App</th><th>Time</th><th>Rounds</th><th>Tokens</th><th>Cost</th></tr></thead><tbody>${recent}</tbody></table>` : ''}</div>
    <div class="sheet-foot"><button class="btn" data-action="sheet" data-s="provider">${ic('sliders', 'sm')}AI provider</button><button class="btn primary" data-action="save-settings">Save settings</button></div></div>`;
}

function confirmSheet() {
  const c = S.confirm;
  return `<div class="sheet" role="alertdialog" aria-modal="true" aria-labelledby="sheet-title" style="max-width:460px"><h2 id="sheet-title">${esc(c.title)}</h2><p class="dim" style="margin:0">${esc(c.body)}</p>
    <div class="sheet-foot"><button class="btn" data-action="confirm-no">Cancel</button><button class="btn ${c.danger ? 'danger' : 'primary'}" data-action="confirm-yes">${esc(c.label)}</button></div></div>`;
}

export function sheetHtml() {
  if (S.confirm) return confirmSheet();
  if (S.sheet === 'provider') return providerSheet();
  if (S.sheet === 'settings') return settingsSheet();
  return '';
}
export function afterSheet() {
  const t = document.getElementById('term');
  if (t) termModel.bind(t);
  if (!qualTimer && document.getElementById('qual-time')) qualTimer = setInterval(tickQual, 1000);
}

/* ---------- actions ---------- */
export async function saveSettings(patch) {
  const next = await put('/api/settings', { ...S.settings, ...patch });
  S.settings = next;
  return next;
}

export async function sheetAction(act, el) {
  const d = el.dataset;
  try {
    switch (act) {
      case 'pick': S.sheetPick = d.p; S.testResult = null; ui.renderSheet(); if (d.p === 'local') resyncCheck(); break;
      case 'apikey-which': S.apikeyWhich = d.w; S.testResult = null; ui.renderSheet(); break;
      case 'rounds': {
        const rounds = clamp((S.settings.rounds ?? 5) + +d.d, 0, 20);
        await saveSettings({ rounds }); await refreshProviders(); S.qual = null; ui.renderSheet(); break;
      }
      case 'assist-time': {
        const provider = S.sheetPick === 'apikey' ? S.apikeyWhich : S.sheetPick;
        const assist = { ...(S.settings.assist || {}), [provider]: { ...assistProfile(provider), turn_minutes: Number(el.value) } };
        await saveSettings({ assist }); await refreshProviders(); S.qual = null; ui.renderSheet(); break;
      }
      case 'assist-flag': {
        const provider = S.sheetPick === 'apikey' ? S.apikeyWhich : S.sheetPick;
        const assist = { ...(S.settings.assist || {}), [provider]: { ...assistProfile(provider), [d.key]: el.checked } };
        await saveSettings({ assist }); await refreshProviders(); S.qual = null; ui.renderSheet(); break;
      }
      case 'assist-helper': case 'assist-hints': {
        const provider = S.sheetPick === 'apikey' ? S.apikeyWhich : S.sheetPick;
        const update = act === 'assist-helper' ? { helper: el.value || null } : { helper_hints: Number(el.value) };
        const assist = { ...(S.settings.assist || {}), [provider]: { ...assistProfile(provider), ...update } };
        await saveSettings({ assist }); await refreshProviders(); S.qual = null; ui.renderSheet(); break;
      }
      case 'login': {
        if (S.sheetPick === 'claude') {
          const r = await post('/api/providers/claude/login');
          if (S.termWs) S.termWs.close();
          termModel.clear();
          const ws = socket(r.terminal);
          ws.onmessage = e => termModel.write(typeof e.data === 'string' ? e.data : new Uint8Array(e.data));
          ws.onclose = () => { S.termWs = null; if (S.sheet === 'provider') ui.renderSheet(); };
          ws.onopen = () => { ui.renderSheet(); const t = document.getElementById('term'); if (t) t.focus(); };
          S.termWs = ws; S.login.claude = { started: true };
          ui.renderSheet();
        } else {
          const r = await post('/api/providers/codex/login');
          S.login.codex = { userCode: r.userCode, verificationUrl: r.verificationUrl };
          ui.renderSheet();
        }
        break;
      }
      case 'logout': {
        await post(`/api/providers/${S.sheetPick}/logout`);
        S.login[S.sheetPick] = null; S.testResult = null; await refreshProviders(); ui.renderSheet(); break;
      }
      case 'test': {
        const id = S.sheetPick === 'apikey' ? S.apikeyWhich : S.sheetPick;
        S.testResult = { ok: null, message: 'Testing the sign-in.' }; ui.renderSheet();
        S.testResult = await post(`/api/providers/${id}/test`);
        if (S.testResult.ok && S.firstStep === 'provider') {
          S.session = await get('/api/session'); S.firstStep = 'start';
          await saveSettings({ provider: id });
        }
        await refreshProviders(); ui.renderSheet(); break;
      }
      case 'qualify': {
        S.localUrl = document.getElementById('local-url').value.trim(); S.localModel = document.getElementById('local-model').value.trim();
        if (!S.localUrl || !S.localModel) { toast('Enter the server address and the model name first.'); break; }
        S.qual = newQual(S.localModel);
        ui.renderSheet();
        // Refused while another check runs: the sheet then shows that one.
        try { await post('/api/providers/local', { base_url: S.localUrl, model: S.localModel }); } catch (e) { await refreshProviders(); throw e; }
        break;
      }
      case 'use': {
        const id = S.sheetPick === 'apikey' ? S.apikeyWhich : S.sheetPick;
        if (!providerOk(id)) { toast('Sign in first.'); break; }
        await saveSettings({ provider: id });
        toast(`Builds now run on ${PROVIDER_NAME[id]}.`); closeSheet(); ui.renderComposer(); ui.render(); break;
      }
      case 'draft-rounds': collectSettings(); S.draftSettings.rounds = clamp(S.draftSettings.rounds + +d.d, 0, 20); ui.renderSheet(); break;
      case 'price-add': {
        collectSettings();
        const p = (S.draftSettings.prices = S.draftSettings.prices || {}); let k = 'new-model', i = 1;
        while (p[k]) k = `new-model-${++i}`;
        p[k] = { input_per_mtok: 0, cached_input_per_mtok: 0, output_per_mtok: 0, currency: 'USD' }; ui.renderSheet(); break;
      }
      case 'price-remove': collectSettings(); delete S.draftSettings.prices[Object.keys(S.draftSettings.prices)[+d.i]]; ui.renderSheet(); break;
      case 'save-settings': {
        collectSettings();
        await saveSettings(S.draftSettings); await refreshProviders();
        toast('Settings saved.'); closeSheet(); ui.render(); break;
      }
    }
  } catch (e) { setError(e); ui.renderSheet(); }
}

// Reads the settings form into the draft; empty limits are removed.
function collectSettings() {
  const d = S.draftSettings, root = document.querySelector('.sheet');
  d.build_access = root.querySelector('#build-access').value;
  d.caps = {};
  for (const [k] of CAP_FIELDS) { const v = root.querySelector(`[data-field="cap-${k}"]`).value; if (v !== '') d.caps[k] = Number(v); }
  const prices = {};
  root.querySelectorAll('.pricerow:not(.head)').forEach(r => {
    const g = f => r.querySelector(`[data-field="${f}"]`).value, name = g('price-model').trim();
    if (name) prices[name] = { input_per_mtok: Number(g('price-input_per_mtok')) || 0, cached_input_per_mtok: Number(g('price-cached_input_per_mtok')) || 0, output_per_mtok: Number(g('price-output_per_mtok')) || 0, currency: g('price-currency').trim().toUpperCase() || 'USD' };
  });
  d.prices = prices;
}
export function termSend(form) {
  const i = form.querySelector('input'), v = i.value;
  if (S.termWs && S.termWs.readyState === 1) S.termWs.send(new TextEncoder().encode(`${v}\r`));
  i.value = '';
}
