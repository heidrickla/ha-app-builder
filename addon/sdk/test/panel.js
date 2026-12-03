/* The panel side of protocol v1: a mock that hands out one port per load and answers from fixtures. */
(function () {
  const D = window.AB_DATA;
  const params = new URLSearchParams(location.hash.slice(1));
  const mode = params.get('mode') || 'test';
  const scene = params.get('scene') || '';
  const dark = params.get('theme') !== 'light';
  // The order of a facts subscription's first event and its reply on the port. The panel promises neither (Home
  // Assistant may send the result and the event in separate frames), so the suite runs under both.
  const ack = params.get('ack') === 'reply' ? 'reply' : 'event';

  const DOMAINS = ['light', 'switch', 'sensor', 'binary_sensor', 'climate', 'cover', 'input_boolean', 'input_number', 'number', 'fan', 'media_player', 'lock', 'person', 'weather', 'sun', 'camera', 'scene', 'script', 'automation', 'input_select', 'select', 'vacuum', 'water_heater', 'humidifier', 'button', 'device_tracker', 'calendar', 'alarm_control_panel'];
  const idRe = /^([a-z_]+)\.([a-z0-9_]+)$/;

  function fixtureStates(ids) {
    const out = {};
    ids.forEach((id, i) => {
      const dom = id.split('.')[0];
      const base = { entity_id: id, attributes: { friendly_name: id.split('.')[1].replace(/_/g, ' ') }, last_changed: new Date().toISOString(), last_updated: new Date().toISOString() };
      let state = i % 3 === 0 ? 'off' : 'on';
      if (dom === 'sensor') { state = String(10 + (i % 40) * 1.5); base.attributes.unit_of_measurement = 'W'; base.attributes.state_class = 'measurement'; }
      if (dom === 'climate') { state = 'heat'; Object.assign(base.attributes, { current_temperature: 20.5, temperature: 21, hvac_modes: ['off', 'heat'], min_temp: 7, max_temp: 30, target_temp_step: 0.5 }); }
      if (dom === 'cover') state = i % 2 ? 'open' : 'closed';
      if (dom === 'person') state = 'home';
      if (dom === 'light' && state === 'on') base.attributes.brightness = 180;
      out[id] = { ...base, state };
    });
    return out;
  }

  const universe = new Set();
  for (const s of D.samples) for (const r of (s.access.reads || [])) if (idRe.test(r) && DOMAINS.includes(r.split('.')[0])) universe.add(r);

  const panel = {
    states: {}, facts: { entities: [], areas: [], floors: [], labels: [] },
    log: [], replies: [], closes: [], diags: [], subs: new Map(), failNext: new Map(), port: null, handed: 0, ctx: null, hang: new Set(), hold: new Set(), held: [], refuse: new Set(), closed: new Set(), race: null, legacy: false, late: false,
  };

  function makeCtx(over) {
    const tokens = dark
      ? { '--primary-color': '#03a9f4', '--primary-background-color': '#111111', '--card-background-color': '#1c1c1c', '--secondary-background-color': '#282828', '--primary-text-color': '#e1e1e1', '--secondary-text-color': '#9b9b9b', '--disabled-text-color': '#6f6f6f', '--divider-color': '#3a3a3a', '--accent-color': '#ff9800', '--error-color': '#db4437', '--warning-color': '#ffa600', '--success-color': '#43a047', '--info-color': '#039be5', '--ha-card-border-radius': '12px', '--ha-font-family-body': 'Roboto, Noto, sans-serif' }
      : { '--primary-color': '#03a9f4', '--primary-background-color': '#fafafa', '--card-background-color': '#ffffff', '--secondary-background-color': '#e5e5e5', '--primary-text-color': '#212121', '--secondary-text-color': '#727272', '--disabled-text-color': '#bdbdbd', '--divider-color': '#e0e0e0', '--accent-color': '#ff9800', '--error-color': '#db4437', '--warning-color': '#ffa600', '--success-color': '#43a047', '--info-color': '#039be5', '--ha-card-border-radius': '12px', '--ha-font-family-body': 'Roboto, Noto, sans-serif' };
    return Object.assign({
      user: { id: 'u1', name: 'Alex', is_admin: true },
      app: { id: 'test_app', name: 'Test app', calls: null },
      locale: { language: 'en', number_format: 'language', time_format: '24', date_format: 'language', first_weekday: 'monday', time_zone: 'server' },
      time_zone: 'America/Chicago', units: { temperature: '°C', length: 'km', mass: 'kg', volume: 'L', pressure: 'hPa' }, currency: 'USD', country: 'US',
      theme: { mode: dark ? 'dark' : 'light', tokens }, reduced_motion: false,
    }, over || {});
  }

  panel.reset = function (opts) {
    const o = opts || {};
    const ids = o.ids || [...universe];
    panel.states = o.states || fixtureStates(ids);
    panel.facts = o.facts || { entities: Object.keys(panel.states).map(id => ({ entity_id: id, name: panel.states[id].attributes.friendly_name, area_id: null, floor_id: null, labels: [], device_class: panel.states[id].attributes.device_class || null })), areas: [], floors: [], labels: [] };
    panel.ctx = makeCtx(o.ctx);
    panel.log = []; panel.replies = []; panel.closes = []; panel.diags = []; panel.subs = new Map(); panel.failNext = new Map(); panel.handed = 0; panel.hang = new Set(); panel.hold = new Set(); panel.held = []; panel.refuse = new Set(); panel.closed = new Set(); panel.race = null; panel.legacy = false; panel.late = false;
  };

  function send(msg) { if (panel.port) panel.port.postMessage(msg); }

  function applyCall(a) {
    const ids = a.target && a.target.entity_id ? [].concat(a.target.entity_id) : [];
    for (const id of ids) {
      const st = panel.states[id];
      if (!st) continue;
      const old = JSON.parse(JSON.stringify(st));
      if (a.service === 'turn_on') st.state = 'on';
      else if (a.service === 'turn_off') st.state = 'off';
      else if (a.service === 'toggle') st.state = st.state === 'on' ? 'off' : 'on';
      else if (a.service === 'open_cover') st.state = 'open';
      else if (a.service === 'close_cover') st.state = 'closed';
      else if (a.service === 'set_temperature') st.attributes.temperature = a.data.temperature;
      else if (a.service === 'set_value') st.state = String(a.data.value);
      else if (a.service === 'set_percentage') st.attributes.percentage = a.data.percentage;
      else continue;
      if (a.service === 'turn_on' && a.data && a.data.brightness_pct != null) st.attributes.brightness = Math.round(a.data.brightness_pct * 2.55);
      notify(id, st, old);
    }
  }

  function notify(id, nw, old) {
    for (const [sub, kind] of panel.subs) if (kind === 'subscribe') send({ event: 'state', sub, entity_id: id, new: JSON.parse(JSON.stringify(nw)), old });
  }

  function reply(id, result) { panel.replies.push({ id, ok: true }); send({ id, ok: true, result }); }
  function fail(id, code, message) { panel.replies.push({ id, ok: false, code }); send({ id, ok: false, error: { code, message } }); }

  function history(a) {
    const start = Date.parse(a.start), end = Date.parse(a.end), step = (a.every || 7200) * 1000;
    const pts = [];
    for (let t = start; t < end; t += step) pts.push({ t: Math.floor(t / 1000), v: 10 + ((t / step) % 7) });
    const res = { unit: 'W', kind: 'numeric', points: pts };
    if (a.compare) res.previous = pts.map(p => ({ t: p.t - (end - start) / 1000, v: p.v + 1 }));
    return res;
  }

  function handle(m) {
    panel.log.push({ id: m.id, op: m.op, args: m.args });
    const planned = panel.failNext.get(m.op);
    if (planned) { if (--planned.times <= 0) panel.failNext.delete(m.op); fail(m.id, planned.code, planned.message || 'The request failed.'); return; }
    if (panel.hang.has(m.op)) return;
    // A held request is one Home Assistant has not answered yet; `unhold` is its answer landing.
    if (panel.hold.has(m.op)) { panel.held.push(m); return; }
    if (panel.refuse.has(m.op)) { fail(m.id, 'access_denied', 'Refused.'); return; }
    switch (m.op) {
      case 'states': reply(m.id, Object.values(panel.states)); break;
      // As the real panel: the snapshot comes first on the stream, and a race puts a change right behind it. A
      // subscription the page closed before its answer landed is closed now, once, and answers nothing more.
      case 'subscribe': {
        if (panel.closed.delete(m.id)) { panel.closes.push(m.id); break; }
        panel.subs.set(m.id, 'subscribe');
        if (m.args.snapshot === true && !panel.legacy) send({ event: 'states', sub: m.id, states: JSON.parse(JSON.stringify(Object.values(panel.states))) });
        if (panel.race && m.args.snapshot === true) { const nw = panel.race, old = panel.states[nw.entity_id] || null; panel.race = null; panel.states[nw.entity_id] = nw; notify(nw.entity_id, nw, old); }
        if (panel.late) fail(m.id, 'connection_lost', 'Lost.'); else reply(m.id, null);
        break;
      }
      // The facts come as an event and the reply carries nothing; their order follows `ack`. A late failure comes after
      // the first data in either order.
      case 'entities': {
        if (panel.closed.delete(m.id)) { panel.closes.push(m.id); break; }
        panel.subs.set(m.id, 'entities');
        const facts = () => send({ event: 'entities', sub: m.id, facts: panel.facts });
        if (panel.late) { facts(); fail(m.id, 'connection_lost', 'Lost.'); } else if (ack === 'reply') { reply(m.id, null); facts(); } else { facts(); reply(m.id, null); }
        break;
      }
      // As the real panel: closing a subscription Home Assistant has not answered answers its open `cancelled` at once;
      // the close waits for the answer.
      case 'unsubscribe': {
        const sub = m.args.sub;
        if (!panel.subs.delete(sub) && panel.held.some(h => h.id === sub) && !panel.closed.has(sub)) { panel.closed.add(sub); fail(sub, 'cancelled', 'The subscription was closed.'); }
        reply(m.id, null);
        break;
      }
      case 'history': reply(m.id, history(m.args)); break;
      case 'call': applyCall(m.args); reply(m.id, m.args.return_response ? { response: { ok: true } } : {}); break;
      case 'store_get': reply(m.id, { value: panel.store && m.args.what in panel.store ? panel.store[m.args.what] : null }); break;
      case 'store_set': panel.store = panel.store || {}; panel.store[m.args.what] = m.args.value; reply(m.id, null); break;
      case 'fetch': reply(m.id, { status: 200, content_type: 'application/json', body: '{"hello":"world"}' }); break;
      case 'diag': panel.diags.push(m.args); reply(m.id, null); break;
      default: fail(m.id, 'invalid', 'Unknown op ' + m.op);
    }
  }

  let frame = null, expectedSource = null;
  window.addEventListener('message', e => {
    const d = e.data;
    if (!frame || e.source !== frame.contentWindow || !d) return;
    if (d.ab === 1 && d.type === 'hello') {
      if (panel.handed) return;
      panel.handed = 1;
      const ch = new MessageChannel();
      panel.port = ch.port1;
      ch.port1.onmessage = ev => handle(ev.data);
      frame.contentWindow.postMessage({ ab: 1, type: 'init', session: 's1', ctx: panel.ctx }, '*', [ch.port2]);
      return;
    }
    if (d.abtest) control(d);
  });

  function control(d) {
    const out = (value) => frame.contentWindow.postMessage({ abreply: d.rid, value }, '*');
    switch (d.abtest) {
      case 'done': document.getElementById('abresult').textContent = JSON.stringify(d.results); document.title = 'DONE'; break;
      case 'log': out(panel.log.slice()); break;
      case 'replies': out(panel.replies.slice()); break;
      case 'closes': out(panel.closes.slice()); break;
      case 'diags': out(panel.diags.slice()); break;
      case 'clear': panel.log = []; panel.diags = []; out(true); break;
      case 'state': { const old = JSON.parse(JSON.stringify(panel.states[d.state.entity_id] || null)); panel.states[d.state.entity_id] = d.state; notify(d.state.entity_id, d.state, old); out(true); break; }
      case 'ctx': panel.ctx = makeCtx(d.patch); send({ event: 'ctx', ctx: panel.ctx }); out(true); break;
      case 'facts': panel.facts = d.facts; for (const [sub, kind] of panel.subs) if (kind === 'entities') send({ event: 'entities', sub, facts: d.facts }); out(true); break;
      case 'rename': { const facts = JSON.parse(JSON.stringify(panel.facts)); facts.entities.find(e => e.entity_id === d.entity_id).name = d.name; panel.facts = facts; for (const [sub, kind] of panel.subs) if (kind === 'entities') send({ event: 'entities', sub, facts }); out(true); break; }
      case 'fail': panel.failNext.set(d.op, { code: d.code, message: d.message, times: d.times || 1 }); out(true); break;
      case 'hang': if (d.on) panel.hang.add(d.op); else panel.hang.delete(d.op); out(true); break;
      case 'subs': out([...panel.subs.entries()]); break;
      // Home Assistant answers the held requests, in order, when the hold ends.
      case 'hold': panel.hold = new Set(d.ops); out(true); break;
      case 'unhold': { panel.hold = new Set(); const held = panel.held.splice(0); for (const m of held) handle(m); out(true); break; }
      case 'refuse': if (d.on) panel.refuse.add(d.op); else panel.refuse.delete(d.op); out(true); break;
      // A change while Home Assistant's connection was down: no event, then the reconnect.
      case 'quiet': panel.states[d.state.entity_id] = d.state; out(true); break;
      case 'reconnect': send({ event: 'connection', state: 'ready' }); out(true); break;
      case 'race': panel.race = d.state; out(true); break;
      case 'legacy': panel.legacy = d.on; out(true); break; // a panel older than `snapshot`
      case 'late': panel.late = d.on; out(true); break; // the reply fails after the first data
      // A change and an empty facts event posted together, both on the port before the page reads either.
      case 'burst': notify(d.state.entity_id, d.state, null); for (const [sub, kind] of panel.subs) if (kind === 'entities') send({ event: 'entities', sub, facts: {} }); out(true); break;
      case 'states': out(panel.states); break;
      case 'big': out(true); break;
      default: out(null);
    }
  }

  // The frame opens with the published head prefix (D.head, from assets.rs), so its scripts are
  // marked for the bootstrap exactly as the composer marks them.
  function srcdoc(testConfig) {
    const OPEN = '<' + 'script type="text/ab-classic">', CLOSE = '<' + '/script>';
    const esc = s => s.replace(/<\/script/gi, '<\\/script');
    return '<!doctype html><html><head>' + D.head +
      OPEN + esc(D.sdk) + CLOSE +
      OPEN + 'ha.ui.registerIcons(' + esc(JSON.stringify(D.icons)) + ');' + CLOSE +
      '<style>' + D.css + '\nbody{margin:0;padding:12px;background:var(--primary-background-color);color:var(--primary-text-color);font-family:var(--ha-font-family-body)}</style>' +
      '</head><body><div id="root"></div>' +
      OPEN + 'window.__AB_TEST=' + esc(JSON.stringify(testConfig)) + ';' + CLOSE +
      OPEN + esc(D.app) + CLOSE + '</body></html>';
  }

  window.abLoad = function (testConfig, opts) {
    if (frame) frame.remove();
    panel.reset(opts);
    frame = document.createElement('iframe');
    frame.setAttribute('sandbox', 'allow-scripts');
    frame.setAttribute('referrerpolicy', 'no-referrer');
    frame.title = 'app';
    if (params.get('h')) frame.style.height = params.get('h') + 'px';
    frame.srcdoc = srcdoc(testConfig);
    document.body.appendChild(frame);
    return frame;
  };
  window.abPanel = panel;
  window.abUniverse = [...universe];

  const cfg = { mode, scene, samples: D.samples.map(s => ({ id: s.id, category: s.category, name: s.name, preview: s.preview })), schema: D.schema, widgets: D.widgets, writeWidgets: params.get('write') === '1', universe: [...universe] };
  window.abLoad(cfg);
  if (mode === 'nopanel') panel.handed = 1;
})();
