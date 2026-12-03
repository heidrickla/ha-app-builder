// Dev-only mock of the section 15 API, loaded when the page is opened with ?mock=1.
// It replaces fetch, EventSource and WebSocket for requests under the page's base path.
// Query options: first=1 (first run), fault=1 (builder faults), slow=1 (slower builds), signedout=1, viewer=1 (cannot build),
// asks=1 (a version with fresh items also asks for a lock and a camera).
import * as F from './fixtures.js';
const { q, sleep, now, iso, clone, user, USERS, settings, provState, apps, MANIFEST, CHECK_IDS, usage } = F;

// The builder's sentence for each fresh item, as the version detail carries it (`asks`).
const ASK = { 'lock.front_door': 'This app can lock and unlock Front door (<code>lock.front_door</code>).', 'camera.porch': 'This app can see the camera Porch (<code>camera.porch</code>).' };
function versionDetail(id, n) {
  const d = F.versionDetail(id, n), internet = (d.manifest.access && d.manifest.access.internet) || [];
  if (q.has('asks') && d.fresh_grants.length) {
    const more = Object.keys(ASK);
    d.manifest = clone(d.manifest); d.manifest.access.sensitive = [...more, ...(d.manifest.access.sensitive || [])];
    d.fresh_grants = [...more, ...d.fresh_grants];
  }
  d.asks = d.fresh_grants.map(item => ({ item, sentence: ASK[item] || (internet.includes(item) ? `This app can fetch from <code>${item}</code>.` : `This app asks for <code>${item}</code>.`) }));
  return d;
}

const BASE = (() => { let p = location.pathname; if (!p.endsWith('/')) p = p.replace(/[^/]*$/, ''); return p; })();
const mock = { failNext: null, builds: {}, sockets: [], testPassed: false, provSubs: new Set() };
window.__mock = mock;

class Build {
  constructor(id, appId, prompt, mode = 'widgets') { Object.assign(this, { id, appId, prompt, mode, events: [], subs: new Set(), cancelled: false, planResolve: null, confirmed: null }); }
  emit(event, data) { this.events.push({ event, data }); for (const s of this.subs) s._deliver(event, data); }
  async wait(ms) { await sleep(ms); if (this.cancelled) throw new Error('cancelled'); }
}
const slug = s => s.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').split('-').slice(0, 3).join('-') || 'new-app';

function startBuildRun(b) {
  const kind = /unlock|alarm|disarm/i.test(b.prompt) ? 'decline' : /\bfail\b/i.test(b.prompt) ? 'fail' : 'ok';
  (async () => {
    try {
      const step = async (label, ms = 450) => { b.emit('step', { label, status: 'run' }); await b.wait(ms); b.emit('step', { label, status: 'done' }); };
      await step('Read the request', 300);
      if (kind === 'decline') {
        b.emit('agent', { text: 'Unlocking a door from an app needs an admin grant, and the builder will not build an app that does that on its own.' });
        b.emit('done', { result: 'declined', reply: 'Nothing was built. An app cannot unlock the front door by itself. Use a lock card on a dashboard, or ask for an app that shows the lock state only.' });
        return;
      }
      await step('Read your entities and areas');
      b.emit('tool', { name: 'ha_entities', summary: 'domain light, 12 results' });
      b.emit('agent', { text: 'I will read the washer power sensor, start a timer when it draws power, and turn on a kitchen light when the cycle ends.' });
      await step('Plan the app', 500);
      const app = apps.find(a => a.id === b.appId);
      b.emit('plan', {
        plan_id: `p-${b.id}`, request: b.prompt, summary: 'A timer that starts with the washer and lights the kitchen when it finishes.',
        entities: [
          { name: 'Washer power', role: 'Tells when a cycle starts and ends', status: 'ok', entity_id: 'sensor.washer_power', area: 'Laundry' },
          { name: 'Kitchen light', role: 'Turns on when the cycle ends', status: 'choose', candidates: [{ entity_id: 'light.kitchen_ceiling', name: 'Kitchen ceiling', area: 'Kitchen' }, { entity_id: 'light.kitchen_counter', name: 'Kitchen counter', area: 'Kitchen' }] },
          { name: 'Dryer plug', role: 'Shows when the dryer is running', status: 'missing' }],
        manifest: clone(MANIFEST['laundry-timer:1']),
        diff_from_current: app && app.versions.length ? { reads: { added: ['switch.dryer_plug'], removed: [] }, calls: { added: [], removed: [] }, owns: { added: [], removed: [] }, stores: { added: [], removed: [] }, internet: { added: [], removed: [] }, sensitive: { added: [], removed: [] } } : null
      });
      await new Promise(r => { b.planResolve = r; });
      if (b.cancelled) throw new Error('cancelled');
      b.manifest = b.confirmed.manifest;
      await step('Write the app', 700);
      for (const p of ['index.html', 'app.js', 'app.json']) b.emit('write', { path: p, decision: 'allow' });
      b.emit('write', { path: '.build/page.html', decision: 'deny', reason: 'That folder is written by the builder only.' });
      await b.wait(300);
      b.emit('step', { label: 'Run the checks', status: 'run' }); await b.wait(500);
      for (const id of ['parse', 'lint', 'manifest']) b.emit('check', { id, result: 'pass', output: '' });
      b.emit('check', { id: 'render-phone', result: 'fail', output: 'render-phone: 390 px wide\n  .row text overflows its card by 24 px\n  app.js:42  <span class="name">Kitchen light and every other light in the house</span>' });
      b.emit('step', { label: 'Run the checks', status: 'fail' });
      b.emit('usage', { turn: 1, tokens_in: 38200, tokens_out: 7100, build_total: { tokens_in: 38200, tokens_out: 7100 } });
      if (kind === 'fail') {
        b.emit('done', { result: 'failed', reply: `The phone render still overflows after ${settings.rounds} correction rounds. The draft is kept. You can rephrase the request, switch provider, or keep the draft.` });
        return;
      }
      b.emit('round', { n: 1, of: settings.rounds });
      b.emit('agent', { text: 'The row text is wider than the card at phone width. I will let the name wrap.' });
      await step('Fix the row layout', 600);
      b.emit('write', { path: 'app.js', decision: 'allow' });
      b.emit('step', { label: 'Run the checks again', status: 'run' }); await b.wait(500);
      for (const id of CHECK_IDS) b.emit('check', { id, result: 'pass', output: '' });
      b.emit('step', { label: 'Run the checks again', status: 'done' });
      b.emit('usage', { turn: 2, tokens_in: 61000, tokens_out: 11200, build_total: { tokens_in: 99200, tokens_out: 18300 } });
      let target = app;
      if (!target) {
        target = { id: b.appId, name: b.prompt.split(/\s+/).slice(0, 3).join(' ').replace(/^./, c => c.toUpperCase()), icon: 'mdi:washing-machine', access: 'admins', users: [], live: null, grants: [], versions: [], mf: {}, sum: {} };
        apps.push(target);
      }
      const n = target.versions.length ? Math.max(...target.versions.map(v => v.n)) + 1 : 1;
      target.mf = target.mf || {}; target.sum = target.sum || {};
      target.versions.push({ n, at: iso(0), request: b.prompt, mode: b.mode }); target.mf[n] = b.manifest; target.sum[n] = 'Reads the washer power and a kitchen light, turns the light on, and starts a timer.';
      usage.builds.unshift({ build_id: b.id, app_id: b.appId, at: iso(0), seconds: 143, rounds: 1, tokens_in: 99200, tokens_out: 18300, cost: null });
      b.emit('done', { result: 'passed', version: n, reply: `Version ${n} is ready. It passed all 12 checks after one correction round, and all 3 acceptance tests.` });
    } catch { b.emit('done', { result: 'cancelled', reply: 'The build was stopped. The draft is kept.' }); }
  })();
}

const json = (body, status = 200) => ({ status, body: JSON.stringify(body), type: 'application/json' });
const err = (code, message, label, op, status = 400) => json({ error: { code, message, action: label ? { label, op } : undefined } }, status);

function handle(method, path, body, search) {
  let r;
  const m = re => (r = re.exec(path));
  if (mock.failNext && method !== 'GET') { const f = mock.failNext; mock.failNext = null; return err(f.code, f.message, f.label, f.op, f.status || 400); }
  if (path === 'api/session') return json({ user, can_build: !q.has('viewer'), can_publish: true, mode: 'supervisor', integration: 'ok', first_run: q.has('first') && !mock.testPassed, faults: F.faults });
  if (path === 'api/settings') { if (method === 'PUT') Object.assign(settings, body); return json(settings); }
  if (path === 'api/providers') return json(F.providerList());
  if (path === 'api/apps' && method === 'GET') return json(apps.map(a => ({ id: a.id, name: a.name, icon: a.icon, versions: a.versions.map(v => v.n), live: a.live, access: a.access })));
  if (path === 'api/apps' && method === 'POST') {
    const id = body.sample_id || slug(body.prompt), appId = apps.find(a => a.id === id) ? `${id}-2` : id, bid = `b-${now()}`;
    mock.builds[bid] = new Build(bid, appId, body.prompt, body.mode || 'widgets'); startBuildRun(mock.builds[bid]);
    return json({ app_id: appId, build_id: bid, mode: body.mode || 'widgets' });
  }
  if (m(/^api\/apps\/([^/]+)\/builds$/) && method === 'POST') { const bid = `b-${now()}`, cur = apps.find(x => x.id === r[1]), last = cur && cur.versions.length ? cur.versions[cur.versions.length - 1].mode : null, mode = body.mode || last || 'widgets'; mock.builds[bid] = new Build(bid, r[1], body.prompt, mode); startBuildRun(mock.builds[bid]); return json({ build_id: bid, mode }); }
  if (m(/^api\/apps\/([^/]+)$/) && method === 'GET') {
    const a = apps.find(x => x.id === r[1]);
    const mine = Object.values(mock.builds).filter(b => b.appId === r[1]).map(b => {
      const d = b.events.find(e => e.event === 'done');
      return { build_id: b.id, request: b.prompt, provider: 'Claude Code', mode: b.mode, version: d && d.data.version, state: d ? d.data.result : b.planResolve && !b.confirmed ? 'awaiting_plan' : 'running', events: b.events };
    });
    if (!a) return mine.length ? json({ id: r[1], name: mine[0].request.trim().split(/\s+/).slice(0, 3).join(' ').replace(/^./, c => c.toUpperCase()), icon: 'mdi:grid', versions: [], live: null, access: 'admins', users: [], grants: [], thread: mine }) : err('app_not_found', 'That app does not exist.', 'Open the library', 'retry', 404);
    return json({ id: a.id, name: a.name, icon: a.icon, mode: a.versions.length ? a.versions[a.versions.length - 1].mode || 'widgets' : 'widgets', versions: a.versions.map(v => ({ ...v, mode: v.mode || 'widgets' })), live: a.live, access: a.access, users: a.users, grants: a.grants, thread: [...(a.mf ? [] : F.thread(a.id)), ...mine] });
  }
  if (m(/^api\/builds\/([^/]+)\/cancel$/)) { const b = mock.builds[r[1]]; if (b) { b.cancelled = true; if (b.planResolve) b.planResolve(); } return json({}); }
  if (m(/^api\/builds\/([^/]+)\/plan$/)) {
    const b = mock.builds[r[1]]; if (!b) return err('build_not_found', 'That build does not exist.', 'Reload', 'reload', 404);
    if (method === 'POST') {
      if ((body.entities || []).some(e => !e.entity_id)) return err('plan_unresolved', 'Pick an entity for each row or remove it.', 'Review the plan', 'retry');
      b.confirmed = body; b.planResolve && b.planResolve(); return json({});
    }
    return json((b.events.find(e => e.event === 'plan') || {}).data || {});
  }
  if (m(/^api\/apps\/([^/]+)\/versions\/(\d+)$/)) return json(versionDetail(r[1], +r[2]));
  if (m(/^api\/apps\/([^/]+)\/versions\/(\d+)\/page$/)) return { status: 200, body: F.PAGE, type: 'text/html' };
  if (m(/^api\/apps\/([^/]+)\/activity$/)) {
    return json({ entries: [
      { at: iso(60), user_id: 'u-tablet', user_name: 'Kitchen tablet', op: 'call', item: 'light.turn_on', targets: ['light.kitchen_ceiling'], result: 'allowed', code: null },
      { at: iso(400), user_id: 'u-sam', user_name: 'Sam', op: 'call', item: 'light.turn_off', targets: ['light.kitchen_ceiling'], result: 'refused', code: 'outside_manifest' },
      { at: iso(1900), user_id: 'u-alex', user_name: 'Alex', op: 'fetch', item: 'api.open-meteo.com', targets: [], result: 'allowed', code: null },
      { at: iso(5000), user_id: 'u-tablet', user_name: 'Kitchen tablet', op: 'store_set', item: 'history', targets: [], result: 'allowed', code: null },
      ...Array.from({ length: 12 }, (_, i) => ({ at: iso(7000 + i * 600), user_id: 'u-tablet', user_name: 'Kitchen tablet', op: 'call', item: 'timer.start', targets: ['timer.ab_laundry_timer_washer'], result: 'allowed', code: null }))] });
  }
  if (m(/^api\/apps\/([^/]+)\/qr\.svg$/)) {
    let cells = '', h = 7;
    for (let y = 0; y < 21; y++) for (let x = 0; x < 21; x++) {
      h = (h * 1103515245 + 12345 + x * 31 + y) >>> 0;
      const fx = x % 14, fy = y % 14, finder = (x < 7 || x > 13) && (y < 7 || y > 13) && !(x > 13 && y > 13);
      const on = finder ? (fx < 7 && fy < 7 && (fx === 0 || fx === 6 || fy === 0 || fy === 6 || (fx > 1 && fx < 5 && fy > 1 && fy < 5))) : (h >> 16) & 1;
      if (on) cells += `<rect x="${x}" y="${y}" width="1" height="1"/>`;
    }
    return { status: 200, type: 'image/svg+xml', body: `<svg xmlns="http://www.w3.org/2000/svg" viewBox="-1 -1 23 23" shape-rendering="crispEdges"><rect x="-1" y="-1" width="23" height="23" fill="#fff"/><g fill="#000">${cells}</g></svg>` };
  }
  if (m(/^api\/apps\/([^/]+)\/publish$/)) {
    const a = apps.find(x => x.id === r[1]), d = versionDetail(a.id, body.version), answers = body.grants || [];
    const missing = d.fresh_grants.find(g => !answers.some(x => x.item === g));
    if (missing) return err('grant_missing', `Allow ${missing} before publishing this version.`, 'Review the access', 'retry');
    const nobody = answers.find(x => x.who === 'users' && !(x.users || []).length);
    if (nobody) return err('no_grant_users', `Choose at least one person to get ${nobody.item}.`, 'Review the access', 'retry');
    // Kept grants keep their users; each answer becomes a grant for whom it names.
    const admins = USERS.filter(u => u.is_admin).map(u => u.id);
    const fresh = answers.filter(x => d.fresh_grants.includes(x.item)).map(x => ({ item: x.item, users: x.who === 'everyone' ? undefined : x.who === 'admins' ? admins : x.users }));
    Object.assign(a, { live: body.version, access: body.access, users: body.users || [], grants: [...(a.grants || []), ...fresh] }); return json(a);
  }
  if (m(/^api\/apps\/([^/]+)\/access$/)) { const a = apps.find(x => x.id === r[1]); Object.assign(a, { access: body.access, users: body.users }); return json(a); }
  if (m(/^api\/apps\/([^/]+)\/rollback$/)) { const a = apps.find(x => x.id === r[1]); a.live = body.version; return json(a); }
  if (m(/^api\/apps\/([^/]+)\/unpublish$/)) { apps.find(x => x.id === r[1]).live = null; return json({}); }
  if (path === 'api/users') return json(USERS);
  if (path === 'api/entities') { const s = (search.get('q') || '').toLowerCase(); return json(F.ENTITY_IDS.filter(e => e.includes(s)).map(entity_id => ({ entity_id }))); }
  if (path === 'api/library/scan') return json(F.scan());
  if (path === 'api/library') {
    const withApp = search.get('app_id');
    return json({ categories: F.CATS, samples: F.SAMPLES, suggestions: withApp ? [{ key: 'laundry-timer:3', label: 'Show the dryer too' }, { key: 'low-batteries:1', label: 'Low batteries' }, { key: 'lights-left-on:1', label: 'Lights left on' }] : [{ key: 'low-batteries:1', label: 'Low batteries' }, { key: 'lights-left-on:1', label: 'Lights left on' }, { key: 'who-fed-the-dog:1', label: 'Who fed the dog' }] });
  }
  if (path === 'api/usage') return json(usage);
  if (m(/^api\/providers\/(claude|codex)\/login$/)) {
    if (r[1] === 'claude') return json({ terminal: 'api/providers/claude/terminal' });
    setTimeout(() => { provState.codex = 'signed_in'; mock.provEmit('login', { provider: 'codex', success: true }); }, 6000 * F.SLOW);
    return json({ verificationUrl: 'https://auth.example.test/codex/device', userCode: 'K7QF-2M9D' });
  }
  if (m(/^api\/providers\/([a-z_]+)\/logout$/)) { provState[r[1]] = 'signed_out'; return json({}); }
  if (m(/^api\/providers\/([a-z_]+)\/test$/)) {
    const ok = ['signed_in', 'set', 'qualified'].includes(provState[r[1]]); if (ok) mock.testPassed = true;
    return json({ ok, message: ok ? 'The sign-in works. The test call answered "ready".' : 'The provider is not signed in. Sign in, then test again.' });
  }
  if (path === 'api/providers/local') {
    const bad = /llama|bad/i.test(body.model);
    (async () => {
      const L = (line, ok) => mock.provEmit('qualify', { line, ok });
      const W = working => mock.provEmit('qualify', { working });
      W('Reading the server\'s context window');
      await sleep(500); L('pass  context window 65,536 tokens (32,000 needed)', true);
      W('Checking the Responses API'); await sleep(300); L('pass  Responses API offered', true);
      W('Sending a long prompt'); await sleep(600); L('pass  long prompt of 31,000 tokens answered', true);
      for (let n = 1; n <= 20; n++) { W(`Tool-call probe ${n} of 20`); await sleep(60); }
      if (bad) {
        const summary = 'Refused. Unreliable tool calls would break builds part way.';
        L('FAIL  tool calls 14 of 20 parsed (all 20 needed). Probes 1 to 6: it made no tool call.', false); L(summary, false);
        mock.provEmit('qualify', { done: true, ok: false, summary, model: body.model, advice: ['Choose a model trained for tool calling; base models and small models often are not.', 'A less heavily quantized build of the same model can help.'] }); return;
      }
      L('pass  tool calls 20 of 20 parsed', true); await sleep(900);
      const summary = 'Qualified. Passes 13 of 16 qualifying samples in widget mode within 5 rounds.';
      L('pass  qualifying samples 13 of 16 in widget mode within 5 rounds (12 needed)', true); L(summary, true); await sleep(200);
      provState.local = 'qualified';
      mock.provEmit('qualify', { done: true, ok: true, summary, model: body.model, advice: [] });
    })();
    return json({ qualification_id: 'q1' });
  }
  return err('not_found', `The mock has no ${method} ${path}.`, 'Reload', 'reload', 404);
}

const realFetch = window.fetch.bind(window);
window.fetch = async (input, init = {}) => {
  const u = new URL(typeof input === 'string' ? input : input.url, location.href);
  if (!u.pathname.startsWith(`${BASE}api/`)) return realFetch(input, init);
  await new Promise(r => setTimeout(r, 25));
  const method = (init.method || 'GET').toUpperCase();
  if (method !== 'GET' && (init.headers || {})['X-Requested-With'] !== 'app-builder') return new Response(JSON.stringify({ error: { code: 'forbidden', message: 'The request was refused.' } }), { status: 403 });
  const out = handle(method, u.pathname.slice(BASE.length), init.body ? JSON.parse(init.body) : {}, u.searchParams);
  return new Response(out.body, { status: out.status, headers: { 'Content-Type': out.type } });
};

mock.provEmit = (n, d) => { for (const s of mock.provSubs) s._deliver(n, d); };
class MockES {
  constructor(u) {
    this.l = {}; this.readyState = 0;
    const p = new URL(u, location.href).pathname.slice(BASE.length);
    setTimeout(() => {
      this.readyState = 1;
      const r = /^api\/builds\/([^/]+)\/events$/.exec(p);
      if (p === 'api/providers/events') mock.provSubs.add(this);
      else if (r && mock.builds[r[1]]) { const b = mock.builds[r[1]]; for (const e of [...b.events]) this._deliver(e.event, e.data); b.subs.add(this); this.build = b; }
    }, 30);
  }
  addEventListener(n, f) { (this.l[n] = this.l[n] || []).push(f); }
  _deliver(n, d) { for (const f of this.l[n] || []) f({ data: JSON.stringify(d) }); }
  close() { this.readyState = 2; mock.provSubs.delete(this); if (this.build) this.build.subs.delete(this); }
}
window.EventSource = MockES;

class MockWS {
  constructor(u) {
    this.readyState = 0; this.path = new URL(u).pathname.slice(BASE.length); this._term = '';
    setTimeout(() => { this.readyState = 1; if (this.onopen) this.onopen(); this._start(); }, 40);
  }
  _recv(d) { setTimeout(() => this.onmessage && this.onmessage({ data: d }), 5); }
  _start() {
    if (this.path.endsWith('/preview')) {
      this._recv(JSON.stringify({ event: 'session', session: { app: { id: 'preview', name: 'Preview', version: 1 }, user, config: { time_zone: 'UTC', units: {}, currency: 'USD', country: 'US', language: 'en' } } }));
    } else {
      this._recv(new TextEncoder().encode('\x1b[2m$\x1b[0m claude auth login --claudeai\r\nOpen this address in your browser:\r\n\x1b[32mhttps://claude.example.test/oauth/authorize?code=true\x1b[0m\r\n\r\nPaste code here if prompted > ').buffer);
    }
  }
  send(data) {
    if (this.path.endsWith('/preview')) {
      const d = JSON.parse(data), states = { 'sensor.washer_power': { entity_id: 'sensor.washer_power', state: '412' }, 'light.kitchen_ceiling': { entity_id: 'light.kitchen_ceiling', state: 'off' } };
      if (d.op === 'states') this._recv(JSON.stringify({ id: d.id, ok: true, result: { states } }));
      else if (d.op === 'call') {
        this._recv(JSON.stringify({ event: 'call', call: `${d.args.domain}.${d.args.service}`, target: d.args.target && d.args.target.entity_id, data: d.args.data }));
        this._recv(JSON.stringify({ id: d.id, ok: true, result: {} }));
      } else this._recv(JSON.stringify({ id: d.id, ok: true, result: null }));
      return;
    }
    const s = new TextDecoder().decode(data), t = new TextEncoder();
    for (const ch of s) {
      if (ch === '\r') {
        const code = this._term; this._term = '';
        this._recv(t.encode('\r\n').buffer);
        if (code) {
          this._recv(t.encode('\x1b[32mLogin successful.\x1b[0m Signed in with your Claude plan.\r\n').buffer);
          provState.claude = 'signed_in'; setTimeout(() => mock.provEmit('login', { provider: 'claude', success: true }), 300);
        }
      } else { this._term += ch; this._recv(t.encode(ch === '\x7f' ? '\b \b' : ch).buffer); }
    }
  }
  close() { this.readyState = 3; if (this.onclose) this.onclose(); }
}
window.WebSocket = MockWS;

// Images cannot be intercepted like fetch, so api images are swapped for data URLs.
new MutationObserver(() => {
  for (const img of document.querySelectorAll('img[src]')) {
    const u = new URL(img.getAttribute('src'), location.href);
    if (!u.pathname.startsWith(`${BASE}api/`) || img.dataset.mocked) continue;
    img.dataset.mocked = '1';
    const out = handle('GET', u.pathname.slice(BASE.length), {}, u.searchParams);
    img.src = `data:${out.type},${encodeURIComponent(out.body)}`;
  }
}).observe(document.documentElement, { childList: true, subtree: true });
