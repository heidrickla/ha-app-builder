// Dev-only fixtures for the mock API (loaded with ?mock=1). Entities are generic.
export const q = new URLSearchParams(location.search);
export const SLOW = q.has('slow') ? 2.2 : 1;
export const sleep = ms => new Promise(r => setTimeout(r, ms * SLOW));
export const now = () => Date.now();
export const iso = ago => new Date(now() - ago * 1000).toISOString();
export const clone = x => structuredClone(x);

export const user = { id: 'u-alex', name: 'Alex', is_admin: true };
export const USERS = [user, { id: 'u-sam', name: 'Sam', is_admin: false }, { id: 'u-tablet', name: 'Kitchen tablet', is_admin: false }];
export const faults = q.has('fault') ? [
  { code: 'disk_full', message: 'The add-on\'s disk is full. Free space in Settings > System > Storage.', action: { label: 'Open storage', href: '/config/storage' }, issue_id: 'disk_full' },
  { code: 'chromium_missing', message: 'The browser the builder uses for checks is missing. Reinstall the add-on.', action: { label: 'Open the add-on', href: '/hassio/addon/self/info' }, issue_id: 'chromium_missing' }
] : [];
export const settings = { rounds: 5, build_access: 'admins', provider: 'claude', caps: { build_cost: 2 }, prices: { 'gpt-5': { input_per_mtok: 1.25, cached_input_per_mtok: 0.125, output_per_mtok: 10, currency: 'USD' } }, codex_client_id: '' };
export const provState = { claude: q.has('first') || q.has('signedout') ? 'signed_out' : 'signed_in', codex: 'signed_out', claude_api_key: 'not_set', codex_api_key: 'set', local: 'unqualified' };
export const providerList = () => Object.entries(provState).map(([id, status]) => ({
  id, status,
  detail: id === 'claude' && status === 'signed_in' ? 'Signed in with a Claude plan.' : id === 'local' ? (status === 'qualified' ? 'Qualified. Passes 13 of 16 qualifying samples in widget mode within 5 rounds.' : 'Not checked yet.') : id === 'claude_api_key' ? 'Set the Anthropic key in the add-on configuration.' : id === 'codex_api_key' ? 'The key is set in the add-on configuration.' : '',
  ...(id === 'local' ? { base_url: 'http://models.example:11434/v1', model: 'qwen3-coder:30b' } : {})
}));

export const CATS = [{ id: 'lighting', name: 'Lighting' }, { id: 'energy', name: 'Energy' }, { id: 'family', name: 'Family' }, { id: 'appliances', name: 'Appliances' }, { id: 'climate', name: 'Climate' }];
export const SAMPLES = [
  { id: 'lights-left-on', category: 'lighting', name: 'Lights left on', blurb: 'Every light that is on, with one button to switch the lot off.', icon: 'bulb', prompt: 'Show me every light that is on and let me turn them all off', access: { reads: ['light.*'], calls: ['light.turn_off'] }, versions: 3 },
  { id: 'goodnight-check', category: 'lighting', name: 'Goodnight check', blurb: 'Doors, windows and lights in one list before bed.', icon: 'bed', prompt: 'A goodnight check of doors, windows and lights', access: { reads: ['binary_sensor.*[door]', 'binary_sensor.*[window]', 'light.*'], calls: ['light.turn_off'] }, versions: 2 },
  { id: 'energy-today', category: 'energy', name: 'Energy today', blurb: 'Where today\'s electricity went, as a flow and a chart.', icon: 'bolt', prompt: 'Show where my energy went today', access: { reads: ['sensor.*[energy]', 'sensor.*[power]'] }, versions: 2 },
  { id: 'ev-charge-level', category: 'energy', name: 'EV charge level', blurb: 'Charge, range and a start button.', icon: 'plug', prompt: 'Show my car charge and let me start charging', access: { reads: ['sensor.car_battery'], calls: ['switch.turn_on'] }, versions: 1 },
  { id: 'who-fed-the-dog', category: 'family', name: 'Who fed the dog', blurb: 'One tap to log feeding, visible to the household.', icon: 'paw', prompt: 'A button to log that the dog was fed, shared with everyone', access: { stores: [{ what: 'fed', scope: 'shared' }] }, versions: 2 },
  { id: 'family-board', category: 'family', name: 'Family board', blurb: 'A shared list and notes for the kitchen tablet.', icon: 'note', prompt: 'A family board with a shared list', access: { stores: [{ what: 'board', scope: 'shared' }] }, versions: 1 },
  { id: 'laundry-timer', category: 'appliances', name: 'Laundry timer', blurb: 'Starts a timer when the washer starts and tells you when it ends.', icon: 'washer', prompt: 'A laundry timer that tells me when the washer is done', access: { reads: ['sensor.washer_power'], calls: ['timer.start', 'notify.mobile_app'], owns: ['timer.ab_laundry_timer_washer'] }, versions: 2 },
  { id: 'low-batteries', category: 'appliances', name: 'Low batteries', blurb: 'Every battery under 20 percent.', icon: 'battery', prompt: 'List the batteries that are running low', access: { reads: ['sensor.*[battery]'] }, versions: 1 },
  { id: 'heating-schedule', category: 'climate', name: 'Heating schedule', blurb: 'Set the week\'s heating times with a strip per day.', icon: 'thermo', prompt: 'A weekly heating schedule', access: { reads: ['climate.*'], calls: ['climate.set_temperature'], owns: ['schedule.ab_heating_schedule_week'] }, versions: 2 },
  { id: 'calculator', category: 'appliances', name: 'Calculator', blurb: 'A plain calculator that needs nothing from your home.', icon: 'calc', prompt: 'A calculator', access: {}, versions: 1 },
  { id: 'door-unlocker', category: 'family', name: 'Unlock the front door', blurb: 'Locks need an admin grant, so the builder declines this one.', icon: 'lock', prompt: 'Unlock the front door when I tap', outcome: 'refuse', access: {}, versions: 1 }
];
export const scan = () => ({
  scanned_at: iso(2),
  samples: [
    { id: 'low-batteries', category: 'appliances', name: 'Low batteries', icon: 'battery', fits: true, matched: { 'sensor.*[battery]': 14 }, unmatched: [] },
    { id: 'lights-left-on', category: 'lighting', name: 'Lights left on', icon: 'bulb', fits: true, matched: { 'light.*': 12 }, unmatched: [] },
    { id: 'laundry-timer', category: 'appliances', name: 'Laundry timer', icon: 'washer', fits: true, matched: { 'sensor.washer_power': 1 }, unmatched: [] },
    { id: 'ev-charge-level', category: 'energy', name: 'EV charge level', icon: 'plug', fits: false, matched: {}, unmatched: ['sensor.car_battery'] },
    { id: 'heating-schedule', category: 'climate', name: 'Heating schedule', icon: 'thermo', fits: false, matched: {}, unmatched: ['climate.*'] }
  ]
});
export const ENTITY_IDS = ['light.kitchen_ceiling', 'light.kitchen_counter', 'light.hall', 'sensor.washer_power', 'sensor.dryer_power', 'switch.dryer_plug', 'sensor.car_battery', 'climate.living_room'];

export const acc = (reads, calls, owns = [], stores = [], internet = [], sensitive = []) => ({ reads, calls, owns, stores, internet, sensitive });
export const apps = [
  { id: 'laundry-timer', name: 'Laundry timer', icon: 'mdi:washing-machine', access: 'users', users: ['u-tablet'], live: 1, grants: [], versions: [
    { n: 1, at: iso(86400 * 3), request: 'A laundry timer that tells me when the washer is done' },
    { n: 2, at: iso(3600 * 5), request: 'Also show the weather before I hang the washing out', mode: 'written' }] },
  { id: 'energy-today', name: 'Energy today', icon: 'mdi:lightning-bolt', access: 'everyone', users: [], live: 1, grants: [], versions: [{ n: 1, at: iso(86400 * 9), request: 'Show where my energy went today' }] }
];
export const MANIFEST = {
  'laundry-timer:1': { access: acc(['sensor.washer_power', 'light.kitchen_ceiling'], ['timer.start', 'light.turn_on'], ['timer.ab_laundry_timer_washer'], [{ what: 'history', scope: 'user' }]), requires: [] },
  'laundry-timer:2': { access: acc(['sensor.washer_power', 'light.kitchen_ceiling', 'weather.home'], ['timer.start', 'light.turn_on'], ['timer.ab_laundry_timer_washer'], [{ what: 'history', scope: 'user' }], ['api.open-meteo.com']), requires: [], grant: { text: 'This version fetches the forecast from api.open-meteo.com. Home Assistant makes the request; the page itself stays offline.', err: 'Tick the box to allow api.open-meteo.com, or publish without it.' } },
  'energy-today:1': { access: acc(['sensor.grid_power', 'sensor.solar_power', 'sensor.home_energy'], []), requires: [] }
};
export const SUMMARY = {
  'laundry-timer:1': 'Reads 2 entities, turns lights on, starts a timer, and keeps your own history.',
  'laundry-timer:2': 'Reads 3 entities, turns lights on, starts a timer, keeps your own history, and fetches from api.open-meteo.com.',
  'energy-today:1': 'Reads 3 sensors. Cannot control anything.'
};
export const CHECK_IDS = ['parse', 'lint', 'entities', 'services', 'manifest', 'render-phone', 'render-desktop', 'unavailable', 'long-names', 'budget', 'icons', 'acceptance'];
export const checksFor = () => CHECK_IDS.map(id => ({ id, result: 'pass', output: '' }));
export const ACCEPT = [
  { when: 'The washer draws power', then: 'The timer starts', call: 'timer.start', result: 'pass' },
  { when: 'The cycle ends', then: 'The kitchen light turns on', call: 'light.turn_on', target: 'light.kitchen_ceiling', result: 'pass' },
  { when: 'Anyone opens the app', then: 'No other service is called', forbid: 'light.turn_off', result: 'pass' }
];
export function versionDetail(id, n) {
  const key = `${id}:${n}`, app = apps.find(a => a.id === id);
  const m = MANIFEST[key] || (app && app.mf && app.mf[n]) || { access: acc([], []), requires: [] };
  const live = app.live ? (MANIFEST[`${id}:${app.live}`] || (app.mf && app.mf[app.live])) : null;
  let diff = null;
  if (live && n !== app.live) {
    diff = {};
    for (const r of ['reads', 'calls', 'owns', 'stores', 'internet', 'sensitive']) {
      const s = JSON.stringify, L = (live.access[r] || []).map(s), N = (m.access[r] || []).map(s);
      diff[r] = { added: (m.access[r] || []).filter(x => !L.includes(s(x))), removed: (live.access[r] || []).filter(x => !N.includes(s(x))) };
    }
  }
  const liveSens = live ? [...(live.access.sensitive || []), ...(live.access.internet || [])] : [];
  const fresh = [...(m.access.sensitive || []), ...(m.access.internet || [])].filter(x => !liveSens.includes(x));
  return { manifest: m, summary: SUMMARY[key] || (app.sum && app.sum[n]) || 'Reads nothing and calls nothing.', counts: {}, diff_from_live: diff, added_since_plan: key === 'laundry-timer:2' ? [{ row: 'reads', item: 'weather.home' }] : [], fresh_grants: fresh, checks: checksFor(), acceptance: ACCEPT, screenshots: [], mode: (app.versions.find(v => v.n === n) || {}).mode || 'widgets' };
}
export const usage = {
  month: { tokens_in: 612000, tokens_out: 93000, cost: null, currency: 'USD' },
  builds: [
    { build_id: 'b-old-2', app_id: 'laundry-timer', at: iso(3600 * 5), seconds: 184, rounds: 1, tokens_in: 41200, tokens_out: 8100, cost: null },
    { build_id: 'b-old-1', app_id: 'energy-today', at: iso(86400 * 9), seconds: 97, rounds: 0, tokens_in: 22800, tokens_out: 5400, cost: null }]
};
export const thread = id => {
  const app = apps.find(a => a.id === id);
  return app.versions.map(v => ({
    build_id: `b-old-${v.n}-${id}`, request: v.request, provider: 'Claude Code', mode: v.mode || 'widgets', version: v.n, state: 'passed', seconds: 120,
    events: [
      { event: 'step', data: { label: 'Read your entities and areas', status: 'done' } }, { event: 'step', data: { label: 'Plan the app', status: 'done' } },
      { event: 'plan', data: { plan_id: 'p', request: v.request, summary: '', entities: [], manifest: MANIFEST[`${id}:${v.n}`] } },
      { event: 'write', data: { path: 'index.html', decision: 'allow' } }, { event: 'write', data: { path: 'app.js', decision: 'allow' } },
      { event: 'step', data: { label: 'Run the checks', status: 'done' } }, { event: 'check', data: { id: 'render-phone', result: 'pass', output: '' } },
      { event: 'usage', data: { turn: 1, tokens_in: 41200, tokens_out: 8100, build_total: { tokens_in: 41200, tokens_out: 8100 } } },
      { event: 'done', data: { result: 'passed', version: v.n, reply: v.n === 1 ? 'Version 1 is ready. It passed all 12 checks and 3 acceptance tests.' : 'Version 2 is ready. It adds the weather and passed every check.' } }]
  }));
};

export const PAGE = `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'none'"><meta name="viewport" content="width=device-width, initial-scale=1"><style>
body{margin:0;padding:12px;font-family:var(--ha-font-family-body,sans-serif);background:var(--primary-background-color,#111);color:var(--primary-text-color,#eee)}
.card{background:var(--card-background-color,#1c1c1c);border:1px solid var(--divider-color,#333);border-radius:12px;padding:14px;margin-bottom:10px}
h4{margin:0 0 10px;font-weight:500}.row{display:flex;justify-content:space-between;gap:8px;padding:6px 0;border-top:1px solid var(--divider-color,#333)}
button{border:0;border-radius:999px;padding:8px 16px;background:var(--primary-color,#009ac7);color:#fff;font:inherit;cursor:pointer}</style></head><body>
<div class="card"><h4>Laundry</h4><div id="list">Loading</div></div><div class="card"><button id="b">Turn the kitchen light on</button></div>
<script>
let port, n = 0; const pend = {};
function req(op, args) { return new Promise(r => { const id = ++n; pend[id] = r; port.postMessage({ id, op, args: args || {} }); }); }
addEventListener('message', async e => {
  if (!e.data || e.data.type !== 'init') return;
  port = e.ports[0];
  const t = (e.data.ctx.theme || {}).tokens || {}; for (const k in t) document.documentElement.style.setProperty(k, t[k]);
  port.onmessage = m => { const d = m.data; if (d.id && pend[d.id]) { pend[d.id](d.result); delete pend[d.id]; } };
  const s = await req('states');
  document.getElementById('list').innerHTML = Object.values(s.states).map(x => '<div class="row"><span>' + x.entity_id + '</span><b>' + x.state + '</b></div>').join('');
  document.getElementById('b').onclick = () => req('call', { domain: 'light', service: 'turn_on', data: { brightness: 200 }, target: { entity_id: 'light.kitchen_ceiling' } });
});
parent.postMessage({ ab: 1, type: 'hello' }, '*');
</script></body></html>`;
