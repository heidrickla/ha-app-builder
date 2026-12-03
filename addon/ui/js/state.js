import { esc } from './util.js';
import { ApiError } from './api.js';

export const S = {
  theme: 'dark', session: null, apps: [], app: null, appId: null, ver: null, vd: null, vdKey: '',
  library: null, scan: null, libCat: 'all', libQ: '', libView: 'all',
  builds: {}, buildOrder: [], usage: null, settings: null, providers: [], users: null, activity: null, activityAll: false,
  device: 'desktop', calls: [], draft: { access: 'admins', users: [], grants: {} }, grantError: false,
  sheet: null, sheetPick: 'claude', apikeyWhich: 'claude_api_key', login: {}, qual: null, localUrl: '', localModel: '', testResult: null, firstStep: null,
  error: null, confirm: null, viewKey: '', busy: false,
  // The page mode the person picked for the next build; null follows the app's current version.
  mode: null, modeAsk: false, writtenSeen: false
};
export const MODE_NAME = { widgets: 'Built from widgets', written: 'Written by the AI' };
export const modeName = m => MODE_NAME[m] || MODE_NAME.widgets;
export const TRADEOFF = 'A written page can do layouts the widgets cannot, but it costs more tokens, varies more in look, and fails the checks more often, especially with small local models.';
// The mode the next build runs in: the person's pick, else the current version's, else widgets.
export const effectiveMode = () => S.mode || (S.app && S.app.mode) || 'widgets';
try { S.writtenSeen = localStorage.getItem('ab-written-seen') === '1'; } catch { /* storage blocked: ask again */ }
// Render hooks, filled in by main.js so modules need not import each other in a cycle.
export const ui = { render() {}, renderThread() {}, renderInfo() {}, renderSheet() {}, renderComposer() {}, renderSide() {}, route() {} };

let toastTimer;
export function toast(msg) {
  const t = document.getElementById('toast');
  t.textContent = msg; t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { t.hidden = true; }, 3200);
}

// Every failure is one sentence and one action.
export function setError(e) {
  if (e instanceof ApiError) S.error = { message: e.message, action: e.action };
  else S.error = { message: 'Something went wrong in the builder.', action: { label: 'Reload', op: 'reload' } };
  renderError();
}
export function clearError() { S.error = null; renderError(); }
export function renderError() {
  const el = document.getElementById('errbar');
  if (!el) return;
  if (!S.error) { el.hidden = true; el.innerHTML = ''; return; }
  const a = S.error.action;
  el.hidden = false;
  el.innerHTML = `<div class="banner error" role="alert"><svg class="ic sm" viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18"/></svg><span class="grow">${esc(S.error.message)}</span>${a ? actionButton(a) : ''}<button class="btn ghost" data-action="dismiss-error">Dismiss</button></div>`;
}
// An action is {label, href} or {label, op}; ops the UI knows are handled in main.js.
export function actionButton(a, cls = 'btn sm') {
  if (!a) return '';
  if (a.href) return `<button class="${cls}" data-action="open-href" data-href="${esc(a.href)}">${esc(a.label)}</button>`;
  return `<button class="${cls}" data-action="op" data-op="${esc(a.op || '')}">${esc(a.label)}</button>`;
}
export const providerById = id => S.providers.find(p => p.id === id);
export const OK_STATUS = new Set(['signed_in', 'set', 'qualified', 'ok', 'ready']);
export const providerOk = id => { const p = providerById(id); return !!p && OK_STATUS.has(p.status); };
export const PROVIDER_NAME = { claude: 'Claude', codex: 'ChatGPT', claude_api_key: 'Claude API key', codex_api_key: 'OpenAI API key', local: 'Local model' };
export const providerName = id => (id === 'local' && S.settings && S.settings.local_model ? S.settings.local_model : PROVIDER_NAME[id] || id);
