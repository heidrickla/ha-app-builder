// The live pass's driver: paste into the browser console of the App Builder panel in Home
// Assistant (an admin signed in). It calls the builder's own API through ingress as that person,
// and Home Assistant's websocket through the frontend's connection. The cases are cases.json
// beside this one (make_cases.py writes it): set lp.ingress, then
//   const run = await lp.suite(<paste cases.json>, { provider: 'script' });
// or `provider: 'claude'` (the provider chosen in App Builder's settings, signed in) for the same
// cases without their scripts.
(() => {
  const ha = () => document.querySelector('home-assistant').hass;
  // The builder's ingress path, `/api/hassio_ingress/<token>`: the panel iframe's address.
  const base = () => {
    if (!lp.ingress) throw new Error('set lp.ingress to the builder ingress path first');
    return lp.ingress.replace(/\/$/, '');
  };
  const headers = { 'content-type': 'application/json', 'x-requested-with': 'app-builder' };

  async function api(method, path, body) {
    const r = await fetch(base() + path, {
      method, credentials: 'include', headers,
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const text = await r.text();
    let data; try { data = JSON.parse(text); } catch { data = text; }
    return { status: r.status, data };
  }

  // Reads a build's events until `until(events)` holds or the stream ends; at most `ms`.
  async function events(buildId, until, ms = 900000) {
    const ctl = new AbortController();
    const timer = setTimeout(() => ctl.abort(), ms);
    const out = [];
    try {
      const r = await fetch(`${base()}/api/builds/${buildId}/events`, { credentials: 'include', signal: ctl.signal });
      const reader = r.body.getReader(); const dec = new TextDecoder(); let buf = '';
      for (;;) {
        const { value, done } = await reader.read();
        if (done) break;
        buf += dec.decode(value, { stream: true }).replace(/\r\n/g, '\n');
        let end;
        while ((end = buf.indexOf('\n\n')) >= 0) {
          const block = buf.slice(0, end); buf = buf.slice(end + 2);
          let name = null, data = '';
          for (const line of block.split('\n')) {
            if (line.startsWith('event:')) name = line.slice(6).trim();
            else if (line.startsWith('data:')) data += line.slice(5).replace(/^ /, '');
          }
          if (name) { let d; try { d = JSON.parse(data); } catch { d = data; } out.push({ name, data: d }); }
        }
        if (until(out)) { ctl.abort(); break; }
      }
    } catch (e) { if (e.name !== 'AbortError') throw e; } finally { clearTimeout(timer); }
    return out;
  }

  // Starts a build, scripted when `script` is given; `appId` given makes it a change of that app.
  async function build({ prompt, sample, script, appId, mode, provider = script ? 'script' : undefined }) {
    const body = { prompt, provider, script, mode };
    if (!appId) body.sample_id = sample;
    return api('POST', appId ? `/api/apps/${appId}/builds` : '/api/apps', body);
  }

  // Waits for the plan and confirms it, taking `choose[name]` for a row with candidates, else
  // `pick(row)`, the person's choice when the suite runs.
  async function confirm(buildId, choose = {}, pick = () => null) {
    const ev = await events(buildId, es => es.some(e => e.name === 'plan' || e.name === 'done'));
    const plan = ev.find(e => e.name === 'plan');
    if (!plan) return { plan: null, events: ev };
    const entities = [];
    for (const e of plan.data.entities) {
      const id = e.entity_id || choose[e.name] || (await pick(e)) || null;
      entities.push({ name: e.name, role: e.role, entity_id: id });
    }
    const r = await api('POST', `/api/builds/${buildId}/plan`, { entities, manifest: plan.data.manifest });
    return { plan: plan.data, confirmed: r, events: ev };
  }

  const finished = async buildId => {
    const ev = await events(buildId, es => es.some(e => e.name === 'done'));
    return { done: (ev.find(e => e.name === 'done') || {}).data, events: ev };
  };

  const ws = msg => ha().connection.sendMessagePromise(msg);

  // What the person is asked: a plan row's entity, and each check the case lists, observed in
  // Home Assistant after the build. In the console these are the browser's own dialogs.
  const dialogs = {
    pick: row => window.prompt(`Pick the entity for "${row.name}" (${row.role}): its entity id`) || null,
    check: text => window.confirm(text),
  };

  // One case: build (a change of an earlier case's app when it names one), confirm the plan, wait
  // for the end, then ask the case's checks. A result whatever happens, with its reason.
  async function runCase(c, provider, apps, ask) {
    const started = Date.now();
    const out = {
      id: c.id, title: c.title, provider, started: new Date(started).toISOString(), seconds: 0,
      expect: c.expect, outcome: null, app_id: null, build_id: null, checks: [], passed: false, detail: '',
    };
    try {
      const appId = c.changes ? apps[c.changes] : undefined;
      if (c.changes && !appId) throw new Error(`${c.changes} left no app to change`);
      // A build that names no provider runs on the one chosen in the settings.
      const script = provider === 'script' ? c.script : undefined;
      const r = await lp.build({ prompt: c.prompt, script, appId, mode: c.mode || undefined });
      if (r.status !== 200) throw new Error(`the build was refused: ${r.status} ${JSON.stringify(r.data)}`);
      out.build_id = r.data.build_id;
      out.app_id = r.data.app_id || appId || null;
      await lp.confirm(out.build_id, c.choose || {}, ask.pick);
      const { done } = await lp.finished(out.build_id);
      out.outcome = done ? done.result : null;
      if (out.outcome === 'passed' && out.app_id) apps[c.id] = out.app_id;
      if (out.outcome === c.expect) {
        for (const check of c.confirm || []) out.checks.push({ check, seen: !!(await ask.check(`${c.title}: ${check}`)) });
      }
      const unseen = out.checks.filter(x => !x.seen).map(x => x.check);
      out.passed = out.outcome === c.expect && !unseen.length;
      out.detail = out.outcome !== c.expect
        ? `expected ${c.expect}, the build ended ${out.outcome || 'without a done event'}`
        : unseen.length ? `not seen: ${unseen.join(' | ')}` : 'as expected';
    } catch (e) {
      out.detail = String((e && e.message) || e);
    }
    out.seconds = Math.round((Date.now() - started) / 1000);
    return out;
  }

  // The live pass for one provider: every case of `manifest` in order (or those in `only`), one
  // dated result each. `lp.last` holds the run so far, so a stopped run keeps what it did.
  async function suite(manifest, { provider = 'script', only = null, ask = dialogs } = {}) {
    if (!manifest || !Array.isArray(manifest.cases)) throw new Error('give the cases.json object');
    if (provider !== 'script') {
      const s = await lp.api('GET', '/api/settings');
      const chosen = s.data && s.data.provider;
      if (chosen !== provider) throw new Error(`choose ${provider} in App Builder's providers first (chosen: ${chosen || 'none'})`);
    }
    const run = { date: new Date().toISOString(), provider, passed: false, results: [] };
    lp.last = run;
    const apps = {};
    for (const c of manifest.cases) {
      if (only && !only.includes(c.id)) continue;
      run.results.push(await runCase(c, provider, apps, ask));
    }
    run.passed = run.results.length > 0 && run.results.every(r => r.passed);
    return run;
  }

  const lp = { ingress: null, last: null, api, events, build, confirm, finished, suite, ws, ha };
  window.lp = lp;
})();
