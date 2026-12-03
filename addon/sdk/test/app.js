/* The test app: runs inside the sandboxed frame against the mock panel and reports to the harness page. */
(function () {
  const CFG = window.__AB_TEST;
  const results = [];
  const extra = {};
  const root = document.getElementById('root');
  let rid = 0;
  const waiters = new Map();
  window.addEventListener('message', e => {
    if (e.source === window.parent && e.data && e.data.abreply && waiters.has(e.data.abreply)) { waiters.get(e.data.abreply)(e.data.value); waiters.delete(e.data.abreply); }
  });
  const P = (abtest, more) => new Promise(res => { const r = ++rid; waiters.set(r, res); window.parent.postMessage(Object.assign({ abtest, rid: r }, more), '*'); });
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const q = (s, r) => (r || document).querySelector(s);
  const qa = (s, r) => [...(r || document).querySelectorAll(s)];
  const U = CFG.universe;
  const LIGHT = U.find(i => i.startsWith('light.')), SWITCH = U.find(i => i.startsWith('switch.')), SENSOR = U.find(i => i.startsWith('sensor.'));

  async function test(suite, name, fn) {
    try {
      await Promise.race([fn(), sleep(20000).then(() => { throw new Error('timed out'); })]);
      results.push({ suite, name, ok: true });
    } catch (e) { results.push({ suite, name, ok: false, detail: String((e && e.message) || e).slice(0, 700) }); }
  }
  const ok = (c, m) => { if (!c) throw new Error(m || 'assertion failed'); };
  const eq = (a, b, m) => { if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error(`${m || 'not equal'}: ${JSON.stringify(a)} vs ${JSON.stringify(b)}`); };
  const clear = () => { root.textContent = ''; };
  const mount = el => { root.appendChild(el); return el; };
  const calls = async () => (await P('log')).filter(r => r.op === 'call');
  const setCalls = list => P('ctx', { patch: { app: { id: 'test_app', name: 'Test app', calls: list } } });
  const overflow = () => ({ sw: document.documentElement.scrollWidth, cw: document.documentElement.clientWidth });
  const errDiags = async () => (await P('diags')).filter(d => d.level === 'error');

  /* ---------- keep in step with SCHEMA ---------- */
  async function suiteSchema() {
    const S = 'schema';
    await test(S, 'every SCHEMA type is implemented and none is extra', async () => {
      const want = Object.keys(CFG.schema).sort(), got = [...ha.ui.types].sort();
      eq(got.filter(t => !want.includes(t)), [], 'types implemented but not in SCHEMA');
      eq(want.filter(t => !got.includes(t)), [], 'SCHEMA types without an implementation');
    });
    await test(S, 'each type has the fields SCHEMA lists', async () => {
      const bad = [];
      for (const t of ha.ui.types) {
        const want = (CFG.schema[t] || []).slice().sort(), got = ha.ui.schema(t).fields.slice().sort();
        const miss = want.filter(f => !got.includes(f)), more = got.filter(f => !want.includes(f));
        if (miss.length || more.length) bad.push(`${t}: missing [${miss}] extra [${more}]`);
      }
      ok(!bad.length, bad.join('; '));
    });
    await test(S, 'widgets.json matches the runtime schema', async () => {
      const bad = [];
      for (const t of ha.ui.types) {
        const w = CFG.widgets[t];
        if (!w) { bad.push(`${t}: absent`); continue; }
        if (JSON.stringify(w.fields.slice().sort()) !== JSON.stringify(ha.ui.schema(t).fields.slice().sort())) bad.push(`${t}: differs`);
      }
      for (const t of Object.keys(CFG.widgets)) if (!ha.ui.types.includes(t)) bad.push(`${t}: not implemented`);
      ok(!bad.length, bad.join('; '));
    });
    extra.schemas = Object.fromEntries(ha.ui.types.map(t => [t, { fields: ha.ui.schema(t).fields }]));
  }

  /* ---------- every sample preview ---------- */
  async function suiteSamples() {
    const S = 'samples';
    let clean = 0, total = 0;
    const bad = [];
    const BATCH = 12;
    const withCards = CFG.samples.filter(s => s.preview && s.preview.cards);
    extra.skipped = CFG.samples.length - withCards.length;
    for (let i = 0; i < withCards.length; i += BATCH) {
      clear();
      await P('clear');
      const batch = withCards.slice(i, i + BATCH);
      const hosts = batch.map(s => { const h = document.createElement('div'); h.dataset.sample = s.id; h.style.width = '366px'; mount(h); return [s, h]; });
      const handles = [];
      for (const [s, h] of hosts) {
        try { handles.push(ha.ui.render(h, s.preview)); } catch (e) { bad.push(`${s.id}: render threw ${e.message}`); }
      }
      await sleep(250);
      const diags = await errDiags();
      for (const [s, h] of hosts) {
        total++;
        const cards = qa('.ab-errorcard', h).map(c => c.textContent.trim());
        const empty = !h.textContent.trim() && !q('svg,input', h);
        const over = h.scrollWidth > h.clientWidth + 1;
        if (cards.length) bad.push(`${s.id}: error card: ${cards[0]}`);
        else if (empty) bad.push(`${s.id}: drew nothing`);
        else if (over) bad.push(`${s.id}: overflows horizontally (${h.scrollWidth} > ${h.clientWidth})`);
        else clean++;
      }
      for (const d of diags) bad.push(`diag in batch ${i / BATCH}: ${d.message}`);
      handles.forEach(h => h.destroy());
    }
    clear();
    extra.counts = { samples: total, clean };
    await test(S, `all ${total} sample previews with cards render clean`, async () => { ok(!bad.length, `${bad.length} problems: ${bad.slice(0, 12).join(' | ')}`); });
    extra.sampleProblems = bad;
  }

  /* ---------- protocol ---------- */
  async function suiteProtocol() {
    const S = 'protocol';
    await test(S, 'ready resolves with the context and ha is frozen', async () => {
      const c = await ha.ready;
      eq(c.user.name, 'Alex');
      ok(Object.isFrozen(ha) && Object.isFrozen(ha.ui), 'ha or ha.ui is not frozen');
      ok(ha.ctx && ha.ctx.user.name === 'Alex', 'ha.ctx not set');
    });
    await test(S, 'request ids increase', async () => {
      await ha.state(LIGHT);
      const ids = (await P('log')).map(r => r.id);
      ok(ids.length > 0 && ids.every((v, i) => i === 0 || v > ids[i - 1]), `ids ${ids}`);
    });
    await test(S, 'ha.state and ha.states answer from the panel', async () => {
      eq((await ha.state(LIGHT)).entity_id, LIGHT);
      ok((await ha.state('light.nope')) === null, 'a missing entity is null');
      const all = await ha.states();
      ok(all[LIGHT] && all[SWITCH], 'states map');
    });
    await test(S, 'ha.call sends the documented shape', async () => {
      await P('clear');
      await ha.call('light', 'turn_on', { brightness_pct: 40 }, LIGHT);
      const c = (await calls())[0];
      eq(c.args, { domain: 'light', service: 'turn_on', data: { brightness_pct: 40 }, target: { entity_id: LIGHT }, return_response: false });
      eq(await ha.call('light', 'turn_off', {}, { entity_id: LIGHT }, { returnResponse: true }), { response: { ok: true } });
    });
    await test(S, 'ha.subscribe delivers events and stops after unsubscribe', async () => {
      const seen = [];
      const stop = await ha.subscribe((id, n, o) => seen.push([id, n && n.state, o && o.state]));
      await P('state', { state: { entity_id: SWITCH, state: 'on', attributes: {} } });
      await sleep(30);
      ok(seen.length === 1 && seen[0][0] === SWITCH && seen[0][1] === 'on', JSON.stringify(seen));
      stop();
      await sleep(30);
      await P('state', { state: { entity_id: SWITCH, state: 'off', attributes: {} } });
      await sleep(30);
      eq(seen.length, 1, 'events after unsubscribe');
    });
    await test(S, 'two subscribers share one subscription', async () => {
      await P('clear');
      const a = await ha.subscribe(() => {}), b = await ha.subscribe(() => {});
      const subs = (await P('log')).filter(r => r.op === 'subscribe');
      a(); b();
      ok(subs.length <= 1, `${subs.length} subscribe requests`);
    });
    await test(S, 'an oversized request is refused locally', async () => {
      await P('clear');
      let code = '';
      try { await ha.store.set('big', 'x'.repeat(400 * 1024)); } catch (e) { code = e.code; ok(e instanceof ha.HaError, 'not an HaError'); }
      eq(code, 'too_large');
      eq((await P('log')).filter(r => r.op === 'store_set').length, 0, 'request reached the panel');
    });
    await test(S, 'an error result rejects with its code', async () => {
      await P('fail', { op: 'store_get', code: 'forbidden', message: 'Nope.' });
      let e2 = null;
      try { await ha.store.get('a'); } catch (e) { e2 = e; }
      ok(e2 && e2.code === 'forbidden' && e2.message === 'Nope.', JSON.stringify(e2 && e2.code));
    });
    await test(S, 'store round trip and fetch', async () => {
      await ha.store.set('k', { a: 1 });
      eq(await ha.store.get('k'), { a: 1 });
      eq(await ha.store.get('missing'), null);
      const r = await ha.fetch('https://example.com/x');
      ok(r.ok && r.status === 200, 'fetch status');
      eq(await r.json(), { hello: 'world' });
    });
    await test(S, 'history converts points and caches within a bucket', async () => {
      await P('clear');
      const h = await ha.history(SENSOR, { span: '24h', every: '2h' });
      ok(h.points.length >= 11 && h.points[0].t instanceof Date, 'points');
      await ha.history(SENSOR, { span: '24h', every: '2h' });
      eq((await P('log')).filter(r => r.op === 'history').length, 1, 'history requests');
      const c = await ha.history(SENSOR, { span: 'week', compare: 'previous' });
      ok(c.previous && c.previous.length === c.points.length, 'compare');
    });
    await test(S, 'a ctx event changes the theme and notifies onCtx', async () => {
      let n = 0;
      const off = ha.onCtx(() => n++);
      await P('ctx', { patch: { theme: { mode: 'light', tokens: { '--primary-background-color': '#fafafa', '--primary-text-color': '#212121', '--card-background-color': '#ffffff', '--primary-color': '#03a9f4' } } } });
      await sleep(30);
      off();
      ok(n >= 1, 'onCtx not called');
      const root = document.documentElement, bg = () => getComputedStyle(root).getPropertyValue('--bg').trim();
      eq(root.getAttribute('data-ab-mode'), 'light');
      eq(root.getAttribute('data-theme'), 'light');
      eq(bg(), '#eef3f8', 'the light airgap palette applies');
      eq(root.style.getPropertyValue('--primary-background-color'), '', 'the panel tokens are not applied');
      await P('ctx', {});
      await sleep(30);
      eq(root.getAttribute('data-ab-mode'), 'dark');
      eq(root.getAttribute('data-theme'), 'dark');
      eq(bg(), '#05080d', 'the dark airgap palette applies');
    });
    await test(S, 'console.error and window errors reach diag', async () => {
      await P('clear');
      console.error('probe message');
      setTimeout(() => { throw new Error('probe throw'); }, 0);
      await sleep(60);
      const d = await P('diags');
      ok(d.some(x => x.message.includes('probe message')), 'console.error');
      ok(d.some(x => x.message.includes('probe throw')), 'window error');
      await P('clear');
    });
  }

  /* ---------- entities ---------- */
  async function suiteEntities() {
    const S = 'entities';
    await test(S, 'ha.entities returns items with the documented fields', async () => {
      const l = await ha.entities({ domain: 'light' });
      ok(l.items.length > 0 && !l.empty, 'items');
      for (const k of ['entity_id', 'name', 'area', 'floor', 'labels', 'device_class', 'state', 'attributes', 'unit', 'unavailable']) ok(k in l.items[0], `item.${k}`);
    });
    await test(S, 'an empty result has empty set', async () => {
      const l = await ha.entities({ domain: 'light', state: 'no_such_state', ifEmpty: 'None here.' });
      ok(l.empty && l.items.length === 0, 'empty');
    });
    await test(S, 'unavailable states mark the item and fire onChange', async () => {
      const l = await ha.entities({ domain: 'switch' });
      let fired = 0;
      const off = l.onChange(() => fired++);
      const id = l.items[0].entity_id;
      await P('state', { state: { entity_id: id, state: 'unavailable', attributes: {} } });
      await sleep(40);
      off();
      ok(fired >= 1, 'onChange');
      ok((await ha.entities({ domain: 'switch' })).items.find(i => i.entity_id === id).unavailable, 'unavailable flag');
    });
    await test(S, 'byArea groups in registry order with a final group for none', async () => {
      const ids = (await ha.entities({ domain: 'light' })).items.slice(0, 3).map(i => i.entity_id);
      await P('facts', { facts: { entities: ids.map((id, i) => ({ entity_id: id, name: id, area_id: i < 2 ? 'a2' : null, floor_id: null, labels: [], device_class: null })), areas: [{ area_id: 'a1', name: 'Attic', floor_id: null }, { area_id: 'a2', name: 'Kitchen', floor_id: null }], floors: [], labels: [] } });
      await sleep(40);
      const g = (await ha.entities({ domain: 'light', limit: 3 })).byArea();
      ok(g.length >= 1 && g[0].area && g[0].area.name === 'Kitchen', JSON.stringify(g.map(x => x.area && x.area.name)));
    });
  }

  /* ---------- actions, undo, confirm ---------- */
  async function suiteActions() {
    const S = 'actions';
    const onBtn = () => ha.ui.buttons({ items: [{ label: 'Light on', action: { call: 'light.turn_on', target: LIGHT } }] });
    await test(S, 'a reversible call offers Undo for 8 s when the inverse is in the manifest', async () => {
      clear(); await setCalls(['light.turn_on', 'light.turn_off']); await P('clear');
      await ha.state(LIGHT);
      mount(onBtn());
      await sleep(30);
      q('.ab-btn').click();
      await sleep(80);
      ok(q('.ab-toast'), 'no toast');
      const undo = q('.ab-toast-action');
      ok(undo && undo.textContent === 'Undo', 'no Undo button');
      await sleep(7000);
      ok(q('.ab-toast'), 'toast gone before 8 s');
      await sleep(1500);
      ok(!q('.ab-toast'), 'toast still there after 8 s');
    });
    await test(S, 'Undo runs the inverse call on the same target', async () => {
      clear(); await P('clear');
      await P('state', { state: { entity_id: LIGHT, state: 'off', attributes: {} } });
      mount(onBtn());
      await sleep(30);
      q('.ab-btn').click();
      await sleep(80);
      q('.ab-toast-action').click();
      await sleep(80);
      const c = await calls();
      eq(c.map(x => x.args.service), ['turn_on', 'turn_off']);
      eq([].concat(c[1].args.target.entity_id), [LIGHT]);
      ok(!q('.ab-toast'), 'toast stays after Undo');
    });
    await test(S, 'no Undo when the inverse is not in the manifest', async () => {
      clear(); await setCalls(['light.turn_on']); await P('clear');
      mount(onBtn());
      await sleep(30);
      q('.ab-btn').click();
      await sleep(80);
      ok(!q('.ab-toast-action'), 'Undo offered without the inverse');
    });
    await test(S, 'a call outside the manifest is refused in the page', async () => {
      clear(); await setCalls(['switch.turn_on']); await P('clear');
      mount(onBtn());
      await sleep(30);
      q('.ab-btn').click();
      await sleep(80);
      eq((await calls()).length, 0, 'call reached the panel');
      ok(q('.ab-toast-error'), 'no error toast');
    });
    await test(S, 'confirm is off by default and opt-in with ha.ui.options', async () => {
      clear(); await setCalls(null); await P('clear');
      mount(onBtn());
      await sleep(30);
      q('.ab-btn').click();
      await sleep(80);
      ok(!q('dialog'), 'confirm showed by default');
      eq((await calls()).length, 1);
      await P('clear');
      ha.ui.options({ confirm: true });
      q('.ab-btn').click();
      await sleep(80);
      ok(q('dialog') && q('dialog').open, 'no confirm dialog');
      eq((await calls()).length, 0, 'call ran before the answer');
      qa('dialog .ab-btn').find(b => b.textContent === 'Cancel').click();
      await sleep(60);
      eq((await calls()).length, 0, 'call ran after Cancel');
      q('.ab-btn').click();
      await sleep(80);
      qa('dialog .ab-btn').find(b => b.textContent === 'Confirm').click();
      await sleep(80);
      eq((await calls()).length, 1, 'call after Confirm');
      ha.ui.options({ confirm: false });
    });
    await test(S, 'a failed call shows an error toast', async () => {
      clear(); await P('clear');
      await P('fail', { op: 'call', code: 'forbidden', message: 'Not allowed here.' });
      mount(onBtn());
      await sleep(30);
      q('.ab-btn').click();
      await sleep(80);
      const t = q('.ab-toast-error');
      ok(t && t.textContent.includes('Not allowed here.'), 'error toast text');
    });
    await test(S, 'a slider acts on release, not while dragging', async () => {
      clear(); await P('clear');
      mount(ha.ui.slider({ label: 'Level', bind: 'lvl', min: 0, max: 100, step: 1, unit: '%', action: { call: 'light.turn_on', target: LIGHT, data: { brightness_pct: '$lvl' } } }, { state: { lvl: 10 } }));
      await sleep(30);
      const r = q('input[type=range]');
      r.value = '55';
      r.dispatchEvent(new Event('input', { bubbles: true }));
      await sleep(30);
      eq((await calls()).length, 0, 'call during drag');
      r.dispatchEvent(new Event('change', { bubbles: true }));
      await sleep(60);
      const c = await calls();
      eq(c.length, 1, 'calls after release');
      eq(c[0].args.data.brightness_pct, 55);
    });
    await setCalls(null);
    clear();
  }

  /* ---------- dialogs ---------- */
  async function suiteDialog() {
    const S = 'dialog';
    const opener = document.createElement('button');
    opener.textContent = 'Open';
    mount(opener);
    await test(S, 'opens modal, focuses inside, closes on Esc and returns focus', async () => {
      opener.focus();
      const p = ha.ui.dialog({ title: 'Hello', body: 'Body text', actions: [{ label: 'Close' }] });
      await sleep(40);
      const dlg = q('dialog');
      ok(dlg && dlg.open && dlg.matches(':modal'), 'not modal');
      ok(dlg.contains(document.activeElement), 'focus outside dialog');
      ok(dlg.getAttribute('aria-labelledby'), 'unlabelled');
      dlg.requestClose();
      await p;
      ok(!q('dialog'), 'dialog still in DOM');
      ok(document.activeElement === opener, 'focus not returned');
    });
    await test(S, 'closes on a tap outside and returns focus', async () => {
      opener.focus();
      const p = ha.ui.dialog({ title: 'Outside', body: 'x', actions: [{ label: 'A', value: 1 }, { label: 'B', value: 2 }] });
      await sleep(40);
      q('dialog').dispatchEvent(new MouseEvent('click', { bubbles: true }));
      const v = await p;
      ok(!q('dialog'), 'still open');
      ok(v === undefined || v === false || v === null, `resolved ${v}`);
      ok(document.activeElement === opener, 'focus not returned');
    });
    await test(S, 'an action closes it and resolves with its value', async () => {
      const p = ha.ui.dialog({ title: 'Pick', actions: [{ label: 'A', value: 1 }, { label: 'B', value: 2 }] });
      await sleep(40);
      qa('dialog .ab-btn').find(b => b.textContent === 'B').click();
      eq(await p, 2);
    });
    clear();
  }

  /* ---------- error cards and states ---------- */
  async function suiteErrors() {
    const S = 'errors';
    const render = (type, cfg, more) => { clear(); const w = ha.ui[type](cfg, more); mount(w); return w; };
    await test(S, 'an unknown field renders a red card naming the field and the fix', async () => {
      await P('clear');
      const w = render('gauge', { label: 'x', value: 5, min: 0, max: 10, unit: '', colour: 'red' });
      await sleep(60);
      const c = q('.ab-errorcard', w);
      ok(c && c.getAttribute('role') === 'alert', 'no alert card');
      ok(/colour/.test(c.textContent) && /Use /.test(c.textContent), c && c.textContent);
      const d = await errDiags();
      ok(d.length === 1, `${d.length} diags`);
    });
    await test(S, 'a wrong type names the field', async () => {
      const w = render('gauge', { label: 'x', value: 5, min: 0, max: 'ten', unit: '' });
      await sleep(60);
      const c = q('.ab-errorcard', w);
      ok(c && /max/.test(c.textContent), c && c.textContent);
    });
    await test(S, 'a missing entity suggests the nearest one', async () => {
      const w = render('tile', { entity: LIGHT.slice(0, -1) + 'z' });
      await sleep(120);
      const c = q('.ab-errorcard', w);
      ok(c && c.textContent.includes(LIGHT), c && c.textContent);
    });
    await test(S, 'a missing required field is reported after defaults', async () => {
      const w = render('stepper', { label: 'x' });
      await sleep(60);
      const c = q('.ab-errorcard', w);
      ok(c && /bind|step|min|max/.test(c.textContent), c && c.textContent);
    });
    await test(S, 'type plus entity is enough', async () => {
      const w = render('tile', { entity: LIGHT });
      await sleep(150);
      ok(!q('.ab-errorcard', w), q('.ab-errorcard', w) && q('.ab-errorcard', w).textContent);
      ok(w.textContent.trim().length > 0, 'drew nothing');
    });
    clear();
    await P('clear');
  }

  /* ---------- awkward states at 390 x 844 ---------- */
  const LONG = 'A very long name that keeps going and going without any sensible place to stop for the layout to cope with ';
  const BLOB = 'Supercalifragilisticexpialidocious_Supercalifragilisticexpialidocious_Supercalifragilisticexpialidocious';
  function awkwardSpec(kind) {
    if (kind === 'long') return { state: { a: true, b: false, n: 3, c: 'a' }, cards: [
      { title: LONG + LONG, widgets: [
        { type: 'rows', items: [{ icon: 'bulb', name: LONG + LONG, sub: BLOB, state: BLOB, toggle: '$a' }, { icon: 'plug', name: BLOB, sub: LONG, state: '{n} on', toggle: '$b' }] },
        { type: 'bars', items: [{ label: LONG, value: 30, max: 100, unit: 'kWh', sub: BLOB }] },
        { type: 'stats', items: [{ label: LONG, value: 1234567.891, unit: 'kWh' }, { label: BLOB, value: 9, unit: '' }] },
        { type: 'buttons', items: [{ label: LONG, action: { toast: 'x' } }, { label: BLOB, action: { toast: 'x' } }] },
        { type: 'notice', tone: 'warn', text: LONG + BLOB },
        { type: 'text', text: BLOB + BLOB },
        { type: 'table', columns: [LONG, BLOB, 'C'], rows: [[BLOB, LONG, 1], ['a', 'b', 2]] },
      ] },
      { title: 'More', widgets: [
        { type: 'gauge', label: LONG, value: 40, min: 0, max: 100, unit: '%' },
        { type: 'agenda', items: [{ time: '09:00', title: LONG, sub: BLOB }] },
        { type: 'tally', items: [{ label: LONG, bind: 'n' }] },
        { type: 'choice', label: LONG, bind: 'c', options: [{ value: 'a', label: LONG }, { value: 'b', label: BLOB }], action: { toast: 'x' } },
      ] },
    ] };
    return { state: { items: [], done: [] }, cards: [
      { title: 'Empty lists', widgets: [
        { type: 'rows', items: [], empty: 'No lights are on' },
        { type: 'bars', items: [], empty: 'No batteries are low' },
        { type: 'agenda', items: [] },
        { type: 'checklist', bind: 'items', add: { placeholder: 'Add item', action: { toast: 'x' } } },
        { type: 'table', columns: ['A', 'B'], rows: [] },
        { type: 'countdown', bind: 'done' },
      ] },
    ] };
  }
  const unavailableSpec = () => ({ state: {}, cards: [{ title: 'Lights', widgets: [{ type: 'rows', items: { each: { domain: 'light', limit: 4 } } }, ...U.filter(i => i.startsWith('light.')).slice(0, 3).map(id => ({ type: 'tile', entity: id }))] }] });
  async function allUnavailable() { for (const id of U) await P('state', { state: { entity_id: id, state: 'unavailable', attributes: {} } }); }

  async function suiteAwkward() {
    const S = 'awkward';
    await test(S, 'the frame is 390 wide', async () => { eq(window.innerWidth, 390, 'viewport width'); });
    for (const kind of ['long', 'empty']) {
      await test(S, `${kind} content renders without error cards or horizontal overflow`, async () => {
        clear(); await P('clear');
        const h = document.createElement('div'); mount(h);
        const handle = ha.ui.render(h, awkwardSpec(kind));
        await sleep(200);
        const cards = qa('.ab-errorcard', h).map(c => c.textContent);
        ok(!cards.length, cards.join(' | '));
        const o = overflow();
        ok(o.sw <= o.cw, `document ${o.sw} > ${o.cw}`);
        const wide = qa('*', h).filter(el => el.getBoundingClientRect().right > o.cw + 1);
        ok(!wide.length, `${wide.length} elements past the right edge, first: ${wide[0] && (wide[0].className || wide[0].tagName)}`);
        const d = await errDiags();
        ok(!d.length, d.map(x => x.message).join(' | '));
        handle.destroy();
      });
    }
    await test(S, 'every entity unavailable draws muted items with no error', async () => {
      clear(); await P('clear');
      await allUnavailable();
      const h = document.createElement('div'); mount(h);
      const handle = ha.ui.render(h, unavailableSpec());
      await sleep(250);
      const cards = qa('.ab-errorcard', h).map(c => c.textContent);
      ok(!cards.length, cards.join(' | '));
      ok(qa('.ab-unavail', h).length >= 1, 'nothing drawn as unavailable');
      ok(/Unavailable/i.test(h.textContent), 'the word Unavailable is missing');
      const o = overflow();
      ok(o.sw <= o.cw, `document ${o.sw} > ${o.cw}`);
      handle.destroy();
    });
    clear();
  }

  async function suiteNoPanel() {
    await test('nopanel', 'ready rejects with no_panel when no panel answers', async () => {
      let code = '';
      try { await ha.ready; } catch (e) { code = e.code; }
      eq(code, 'no_panel');
    });
  }

  /* ---------- feed lifecycle, on a page whose feeds start here ---------- */
  async function suiteLifecycle() {
    const S = 'lifecycle';
    const within = (p, ms, what) => Promise.race([p, sleep(ms).then(() => { throw new Error(`${what} did not settle in ${ms} ms`); })]);
    const kinds = async () => (await P('subs')).map(e => e[1]).sort();
    // First, while no feed has ever started.
    await test(S, 'a first states subscription that fails is made again', async () => {
      await P('fail', { op: 'subscribe', code: 'home_assistant_error', message: 'Connection lost' });
      const l = await within(ha.entities({ domain: 'light' }), 6000, 'ha.entities');
      ok(l.items.length > 0, 'no items');
      l.release();
      await sleep(300);
    });
    // The port's answer and Home Assistant's are separate events: each open is answered `cancelled` while Home
    // Assistant is still silent, and what it opened is closed once, when its answer lands.
    await test(S, 'a view closed while Home Assistant is silent closes its subscriptions without waiting for them', async () => {
      const from = (await P('log')).length, repliedFrom = (await P('replies')).length;
      await P('hold', { ops: ['subscribe', 'entities', 'states'] });
      const w = mount(ha.ui.tile({ entity: LIGHT }));
      await sleep(50);
      w.destroy();
      await sleep(50);
      const log = (await P('log')).slice(from);
      const opened = log.filter(m => m.op === 'subscribe' || m.op === 'entities').map(m => m.id);
      const closed = log.filter(m => m.op === 'unsubscribe').map(m => m.args.sub);
      const answers = async () => (await P('replies')).slice(repliedFrom).filter(r => opened.includes(r.id));
      ok(opened.length === 2, `subscriptions asked: ${opened.length}`);
      eq(opened.filter(id => !closed.includes(id)), [], 'subscriptions not closed while unanswered');
      eq((await answers()).map(r => [r.id, r.code]).sort(), opened.map(id => [id, 'cancelled']).sort(), 'answers to the opens before Home Assistant answered');
      eq(await P('closes'), [], 'closed before Home Assistant answered');
      await P('unhold');
      await sleep(300);
      eq((await P('closes')).sort(), [...opened].sort(), 'closes when the answers landed');
      eq((await answers()).length, 2, 'answers to the opens after Home Assistant answered');
      await P('reconnect');
      await sleep(300);
      eq((await P('closes')).length, 2, 'closes after a reconnect');
      eq(await kinds(), [], 'feeds left open when the answers landed');
    });
    await test(S, 'a view opened again during startup gets one feed of each and its data', async () => {
      await P('hold', { ops: ['subscribe', 'entities', 'states'] });
      const a = mount(ha.ui.tile({ entity: LIGHT }));
      await sleep(30);
      a.destroy();
      const b = mount(ha.ui.tile({ entity: LIGHT }));
      await sleep(30);
      await P('unhold');
      const l = await within(ha.entities({ domain: 'light' }), 5000, 'ha.entities');
      ok(l.items.length > 0, 'no items');
      eq(await kinds(), ['entities', 'subscribe'], 'feeds open');
      b.destroy(); l.release();
      await sleep(300);
      eq(await kinds(), [], 'feeds left open after the last release');
    });
    await test(S, 'a reconnect reads the states again and keeps one feed of each', async () => {
      await P('state', { state: { entity_id: LIGHT, state: 'on', attributes: {} } });
      const l = await within(ha.entities({ domain: 'light' }), 5000, 'ha.entities');
      eq(l.items.find(i => i.entity_id === LIGHT).state, 'on', 'before');
      await P('quiet', { state: { entity_id: LIGHT, state: 'off', attributes: {} } });
      let changes = 0; l.onChange(() => changes++);
      await P('reconnect');
      await sleep(400);
      eq(changes, 2, 'one change for each feed\'s first data after the reconnect');
      eq(l.items.find(i => i.entity_id === LIGHT).state, 'off', 'a change made while the connection was down');
      eq(await kinds(), ['entities', 'subscribe'], 'feeds open after the reconnect');
      l.release();
      await sleep(300);
      eq(await kinds(), [], 'feeds left open');
    });
    await test(S, 'an event already on its way when a view closes is ignored', async () => {
      const l = await within(ha.entities({ domain: 'light' }), 5000, 'ha.entities');
      const off = await ha.subscribe(() => l.release());
      await P('burst', { state: { entity_id: LIGHT, state: 'on', attributes: {} } });
      await sleep(200);
      const again = await within(ha.entities({ domain: 'light' }), 5000, 'ha.entities');
      ok(again.items.length > 0, 'the closed facts subscription emptied the facts');
      again.release(); off();
      await sleep(300);
      eq(await kinds(), [], 'feeds left open');
    });
    await test(S, 'a panel that sends no snapshot gets the states read apart', async () => {
      await P('legacy', { on: true });
      const l = await within(ha.entities({ domain: 'light' }), 5000, 'ha.entities');
      await P('legacy', { on: false });
      ok(l.items.length > 0, 'no items');
      l.release();
    });
    // Each feed is shown live by a change only it carries, and each original subscription is retired by the reconnect.
    await test(S, 'a reply that fails after the first data leaves both feeds live', async () => {
      const from = (await P('log')).length;
      const opens = async () => (await P('log')).slice(from).filter(m => m.op === 'subscribe' || m.op === 'entities');
      const unsubscribed = async () => (await P('log')).slice(from).filter(m => m.op === 'unsubscribe').map(m => m.args.sub);
      const light = l => l.items.find(i => i.entity_id === LIGHT);
      await P('state', { state: { entity_id: LIGHT, state: 'on', attributes: {} } }); await P('late', { on: true });
      const l = await within(ha.entities({ domain: 'light' }), 5000, 'ha.entities');
      await P('late', { on: false });
      const first = (await opens()).map(m => m.id);
      eq(first.length, 2, 'subscriptions opened');
      await P('state', { state: { entity_id: LIGHT, state: 'off', attributes: {} } }); await sleep(200);
      eq(light(l).state, 'off', 'a state change after the failed replies');
      await P('rename', { entity_id: LIGHT, name: 'Porch light' }); await sleep(200);
      eq(light(l).name, 'Porch light', 'a registry change after the failed replies');
      let closed = await unsubscribed();
      eq(first.filter(id => closed.includes(id)), [], 'subscriptions closed while live');
      await P('reconnect'); await sleep(400);
      closed = await unsubscribed();
      eq(first.filter(id => !closed.includes(id)), [], 'original subscriptions left open by the reconnect');
      eq(await kinds(), ['entities', 'subscribe'], 'feeds open after the reconnect');
      l.release(); await sleep(300);
      eq(await kinds(), [], 'feeds left open');
    });
    await test(S, 'a refused facts subscription settles the reader with its error', async () => {
      await P('refuse', { op: 'entities', on: true });
      let code = '';
      try { await within(ha.entities({ domain: 'light' }), 9000, 'ha.entities'); } catch (e) { code = e.code || e.message; }
      await P('refuse', { op: 'entities', on: false });
      eq(code, 'access_denied', 'the reader');
      await sleep(300);
      eq(await kinds(), [], 'feeds left open');
    });
    const posted = async (op, from) => (await P('log')).slice(from).filter(m => m.op === op).length;
    await test(S, 'a subscriber arriving after the feed gave up starts it again', async () => {
      const from = (await P('log')).length;
      await P('refuse', { op: 'subscribe', on: true });
      const first = await within(ha.subscribe(() => {}), 12000, 'the first ha.subscribe');
      eq(await posted('subscribe', from), 4, 'attempts before the feed gave up');
      await P('refuse', { op: 'subscribe', on: false });
      const second = await within(ha.subscribe(() => {}), 3000, 'ha.subscribe after the feed gave up');
      eq(await posted('subscribe', from), 5, 'attempts after a subscriber arrived');
      eq(await kinds(), ['subscribe'], 'feeds open');
      first(); second();
      await sleep(300);
      eq(await kinds(), [], 'feeds left open');
    });
    await test(S, 'a new reader after a refusal gets the full retry budget', async () => {
      let from = (await P('log')).length;
      await P('refuse', { op: 'entities', on: true });
      let code = '';
      try { await within(ha.entities({ domain: 'light' }), 9000, 'ha.entities'); } catch (e) { code = e.code || e.message; }
      eq(code, 'access_denied', 'the first reader');
      eq(await posted('entities', from), 4, 'attempts of the first activation');
      await P('refuse', { op: 'entities', on: false });
      from = (await P('log')).length;
      await P('fail', { op: 'entities', code: 'home_assistant_error', message: 'Connection lost', times: 3 });
      const l = await within(ha.entities({ domain: 'light' }), 9000, 'ha.entities');
      ok(l.items.length > 0, 'no items');
      eq(await posted('entities', from), 4, 'attempts of the second activation');
      l.release();
      await sleep(300);
      eq(await kinds(), [], 'feeds left open');
    });
    await test(S, 'the same function subscribed twice is two subscriptions', async () => {
      let heard = 0;
      const cb = id => { if (id === LIGHT) heard++; };
      const change = async (state, want, what) => { heard = 0; await P('state', { state: { entity_id: LIGHT, state, attributes: {} } }); await sleep(200); eq(heard, want, what); };
      const a = await within(ha.subscribe(cb), 5000, 'ha.subscribe');
      const b = await within(ha.subscribe(cb), 5000, 'ha.subscribe');
      await change('on', 2, 'calls while both are held');
      a();
      await change('off', 1, 'calls after one was closed');
      b();
      await change('on', 0, 'calls after both were closed');
      await sleep(300);
      eq(await kinds(), [], 'feeds left open');
    });
    await test(S, 'a change right behind the snapshot is kept', async () => {
      const l = await within(ha.entities({ domain: 'light' }), 5000, 'ha.entities');
      await P('quiet', { state: { entity_id: LIGHT, state: 'off', attributes: {} } });
      await P('race', { state: { entity_id: LIGHT, state: 'on', attributes: {} } });
      await P('reconnect');
      await sleep(400);
      eq(l.items.find(i => i.entity_id === LIGHT).state, 'on', 'the state after the reconnect');
      l.release();
      await sleep(300);
    });
    await test(S, 'a first load that never answers settles the reader after the timeout', async () => {
      await P('hang', { op: 'subscribe', on: true });
      let code = '';
      try { await within(ha.entities({ domain: 'light' }), 13000, 'ha.entities'); } catch (e) { code = e.code || e.message; }
      await P('hang', { op: 'subscribe', on: false });
      eq(code, 'unavailable', 'the reader');
      await sleep(300);
    });
    await test(S, 'a start Home Assistant never answers is tried again while a view holds the feed', async () => {
      await P('hang', { op: 'subscribe', on: true });
      const w = mount(ha.ui.tile({ entity: LIGHT }));
      await sleep(200);
      await P('hang', { op: 'subscribe', on: false });
      // A reader waits 10 s from its own call; the stalled start is given up 10 s after it began and tried again.
      await sleep(1500);
      const l = await within(ha.entities({ domain: 'light' }), 13000, 'ha.entities');
      ok(l.items.length > 0, 'no items');
      l.release(); w.destroy();
      await sleep(300);
      eq(await kinds(), [], 'feeds left open');
    });
  }

  /* ---------- scenes for screenshots ---------- */
  async function scene(name) {
    await ha.ready;
    const host = () => mount(document.createElement('div'));
    if (name === 'long') ha.ui.render(host(), awkwardSpec('long'));
    else if (name === 'empty') ha.ui.render(host(), awkwardSpec('empty'));
    else if (name === 'unavailable') { await allUnavailable(); ha.ui.render(host(), unavailableSpec()); }
    else if (name === 'error') {
      mount(ha.ui.gauge({ label: 'Power', value: 5, min: 0, max: 'ten', unit: 'W' }));
      mount(ha.ui.tile({ entity: LIGHT.slice(0, -1) + 'z' }));
    } else if (name === 'dialog') {
      mount(ha.ui.tile({ entity: LIGHT }));
      await sleep(100);
      ha.ui.dialog({ title: 'Turn off all lights?', body: 'Eleven lights are on.', actions: [{ label: 'Cancel' }, { label: 'Turn off', style: 'primary' }] });
    } else if (name === 'toast') {
      await setCalls(['light.turn_on', 'light.turn_off']);
      mount(ha.ui.buttons({ items: [{ label: 'Light on', action: { call: 'light.turn_on', target: LIGHT } }] }));
      await sleep(100);
      q('.ab-btn').click();
    } else if (name.startsWith('sample:')) {
      for (const id of name.slice(7).split(',')) ha.ui.render(host(), CFG.samples.find(s => s.id === id).preview);
    }
    await sleep(600);
    window.parent.postMessage({ abtest: 'done', results: { tests: [] } }, '*');
  }

  async function main() {
    if (CFG.mode === 'scene') { await scene(CFG.scene); return; }
    if (CFG.mode === 'nopanel') { await suiteNoPanel(); window.parent.postMessage({ abtest: 'done', results: { tests: results } }, '*'); return; }
    if (CFG.mode === 'lifecycle') { await ha.ready; await suiteLifecycle(); window.parent.postMessage({ abtest: 'done', results: { tests: results } }, '*'); return; }
    await ha.ready;
    await suiteSchema();
    await suiteProtocol();
    await suiteEntities();
    await suiteActions();
    await suiteDialog();
    await suiteErrors();
    await suiteAwkward();
    await suiteSamples();
    const stray = await errDiags();
    window.parent.postMessage({ abtest: 'done', results: Object.assign({ tests: results, viewport: [window.innerWidth, window.innerHeight], strayDiags: stray.map(d => d.message) }, extra) }, '*');
  }
  main().catch(e => window.parent.postMessage({ abtest: 'done', results: { tests: results.concat([{ suite: 'harness', name: 'crashed', ok: false, detail: String((e && e.stack) || e) }]) } }, '*'));
})();
