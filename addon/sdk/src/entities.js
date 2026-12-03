/* States, the shared subscription, entity facts and ha.entities(query). Both sources carry covered entities only. */
const store_ = { states: null, facts: null, entities: new Map(), areas: new Map(), floors: new Map(), labels: new Map(), areaOrder: [], floorOrder: [] };
const listeners = new Set();      // one entry per subscription: (entityId, newState, oldState) => void
const changeCbs = new Set();      // () => void, facts or states changed

const UNAVAIL = new Set(['unavailable', 'unknown']);
const ON_STATES = new Set(['on', 'open', 'opening', 'unlocked', 'unlocking', 'playing', 'home', 'heat', 'cool', 'active', 'detected', 'running', 'charging', 'true']);
const OFF_STATES = new Set(['off', 'closed', 'closing', 'locked', 'locking', 'paused', 'idle', 'standby', 'stopped', 'not_home', 'clear', 'inactive', 'false', 'docked']);
const KNOWN_DOMAINS = new Set('air_quality alarm_control_panel assist_satellite automation binary_sensor button calendar camera climate conversation counter cover date datetime device_tracker event fan geo_location group humidifier image image_processing input_boolean input_button input_datetime input_number input_select input_text lawn_mower light lock media_player notify number person remote scene schedule script select sensor siren stt sun switch text time timer todo tts update vacuum valve wake_word water_heater weather zone'.split(' '));
const isEntityId = s => typeof s === 'string' && /^[a-z_]+\.[a-z0-9_]+$/.test(s) && KNOWN_DOMAINS.has(s.split('.')[0]);
const domainOf = id => String(id).split('.')[0];

function applyState(entityId, next) {
  if (!store_.states) return;
  if (next) store_.states[entityId] = next; else delete store_.states[entityId];
}

function toStates(res) {
  const list = Array.isArray(res) ? res : (res && res.states) || [];
  const map = {};
  for (const s of list) map[s.entity_id] = s;
  return map;
}

function notifyChange() { wake(); for (const cb of [...changeCbs]) { try { cb(); } catch (e) { diag('error', `change handler: ${e && e.message}`, e && e.stack); } } }

/* Feeds (architecture section 7, feeds): the states and the facts each come over one shared subscription whose
   lifecycle the feed owns. A consumer holds a lease from the moment it asks. The first lease starts an activation with
   a fresh retry budget; the last retires it in any phase. Each start is a generation that owns its subscription from
   the moment it is posted, so retiring it closes the subscription (answered or not); anything a retired generation
   hears is ignored. The first data is the subscription's first event. A start that fails or gets none within FIRST_LOAD_MS is
   retried while leases remain; after the retries the feed has failed, and a reconnect or a consumer arriving starts it
   again. Every wait settles. */
const RETRY_MS = [500, 1500, 4000];
const FIRST_LOAD_MS = 10000;

/* open(current, loaded, fail, own) subscribes (own gets the id when posted), routes events only while current() holds,
   and calls loaded() on its data (the first call ends the start) or fail(err), ignored once live. forget() drops data. */
function makeFeed(open, forget) {
  const f = { leases: 0, gen: 0, sub: 0, live: false, failed: false, failures: 0, timer: 0, deadline: 0 };
  // Retires the current generation: nothing it posted outlives it.
  const retire = () => {
    f.gen++; clearTimeout(f.timer); clearTimeout(f.deadline);
    if (f.sub) unsubscribe(f.sub);
    Object.assign(f, { timer: 0, deadline: 0, sub: 0, live: false });
  };
  const start = () => {
    f.failed = false;
    const gen = ++f.gen;
    const current = () => gen === f.gen;
    const loaded = () => {
      if (!current() || f.live) return;
      clearTimeout(f.deadline); f.deadline = 0;
      f.live = true; f.failures = 0;
    };
    const fail = err => {
      if (!current() || f.live) return;
      retire();
      f.failures++;
      diag('warn', `feed start failed (${f.failures}): ${err && err.message}`);
      if (f.failures > RETRY_MS.length) { f.failed = true; wake(err instanceof HaError ? err : new HaError('unavailable', String((err && err.message) || err))); return; }
      const next = f.gen;
      f.timer = setTimeout(() => { if (next === f.gen) start(); }, RETRY_MS[f.failures - 1]);
    };
    f.deadline = setTimeout(() => fail(new HaError('unavailable', 'Home Assistant did not answer in time.')), FIRST_LOAD_MS);
    open(current, loaded, fail, id => { f.sub = id; });
  };
  const activate = () => { f.failures = 0; start(); };
  return {
    retain() { if (++f.leases === 1 || f.failed) activate(); },
    release() { if (f.leases === 0) return; if (--f.leases === 0) { retire(); f.failed = false; forget(); } },
    /* After a reconnect: a held feed starts over in a new generation, keeping its data until the new one arrives. */
    restart() { if (!f.leases) return; retire(); activate(); },
    live: () => f.live,
  };
}

/* The first data is the subscription's first event, sent ahead of any change and posted before the reply, so nothing
   can come before it or overtake it. A panel older than `snapshot` answers without one: the states are then read apart. */
const statesFeed = makeFeed((current, loaded, fail, own) => {
  let snapshot = false;
  requestSub('subscribe', { snapshot: true }, ev => {
    if (!current()) return;
    if (ev.event === 'states') { snapshot = true; store_.states = toStates(ev.states); loaded(); notifyChange(); return; }
    const old = ev.old || (store_.states && store_.states[ev.entity_id]) || null;
    applyState(ev.entity_id, ev.new);
    for (const cb of [...listeners]) { try { cb(ev.entity_id, ev.new || null, old); } catch (e) { diag('error', `subscriber: ${e && e.message}`, e && e.stack); } }
    notifyChange();
  }, own).then(() => snapshot || request('states').then(res => { if (current()) { store_.states = toStates(res); loaded(); notifyChange(); } }), fail).catch(fail);
}, () => { store_.states = null; });

// The panel's reply carries no facts (Home Assistant's subscribeMessage drops a result's payload): they come as events.
const factsFeed = makeFeed((current, loaded, fail, own) => {
  requestSub('entities', {}, ev => { if (current()) { setFacts(ev.facts || {}); loaded(); notifyChange(); } }, own).catch(fail);
}, () => setFacts(null));

/* The panel tells the page when Home Assistant's connection comes back; changes made while it was gone were missed. */
function onConnection(d) { if (d && d.state === 'ready') { statesFeed.restart(); factsFeed.restart(); } }

/* Every wait for the feeds' data, one set: a wait ends when its condition holds, with the error of a feed that gives up,
   or FIRST_LOAD_MS after its own call (rejecting with `late`, or resolving without). */
const waits = new Set();
function waitFor(ready, late) {
  return ready() ? Promise.resolve() : new Promise((resolve, reject) => {
    const w = { ready, end: err => { clearTimeout(w.timer); waits.delete(w); if (err) reject(err); else resolve(); } };
    w.timer = setTimeout(() => w.end(late), FIRST_LOAD_MS);
    waits.add(w);
  });
}
function wake(err) { for (const w of [...waits]) if (err || w.ready()) w.end(err); }

/* The facts and every index made from them change together; null drops them all. */
function setFacts(facts) {
  const f = facts || {};
  store_.entities = new Map((f.entities || []).map(e => [e.entity_id, e]));
  store_.areas = new Map((f.areas || []).map(a => [a.area_id, a]));
  store_.floors = new Map((f.floors || []).map(x => [x.floor_id, x]));
  store_.labels = new Map((f.labels || []).map(l => [l.label_id, l]));
  store_.areaOrder = (f.areas || []).map(a => a.area_id);
  store_.floorOrder = (f.floors || []).map(x => x.floor_id);
  store_.facts = facts;
}

/* Consumers hold both feeds while they are alive. */
function retainData() { statesFeed.retain(); factsFeed.retain(); let done = false; return () => { if (done) return; done = true; statesFeed.release(); factsFeed.release(); }; }
const dataReady = () => !!(store_.states && store_.facts);

function cleanName(id) {
  const f = store_.entities.get(id), st = store_.states && store_.states[id];
  if (f && f.name) return f.name;
  const fn = st && st.attributes && st.attributes.friendly_name;
  if (fn) return fn;
  return id.split('.')[1].replace(/_/g, ' ').replace(/^./, c => c.toUpperCase());
}

function areaRef(id) { const a = id && store_.areas.get(id); return a ? { id: a.area_id, name: a.name } : null; }
function floorRef(id) { const f = id && store_.floors.get(id); return f ? { id: f.floor_id, name: f.name, level: f.level === undefined ? null : f.level } : null; }

function entityItem(id) {
  const st = store_.states && store_.states[id];
  if (!st) return null;
  const f = store_.entities.get(id) || {};
  const area = areaRef(f.area_id);
  const floor = floorRef(f.floor_id || (f.area_id && store_.areas.get(f.area_id) && store_.areas.get(f.area_id).floor_id));
  const attrs = st.attributes || {};
  return {
    entity_id: id, name: cleanName(id), area, floor, labels: f.labels || [],
    device_class: f.device_class || attrs.device_class || null,
    state: st.state, attributes: attrs, unit: f.unit || attrs.unit_of_measurement || '',
    unavailable: UNAVAIL.has(st.state),
  };
}

const matchRef = (ref, id, name) => { const r = String(ref).toLowerCase(); return String(id).toLowerCase() === r || String(name).toLowerCase() === r; };
const asList = v => (v === undefined || v === null ? [] : Array.isArray(v) ? v : [v]);

function runQuery(q) {
  const out = [];
  const domains = asList(q.domain), classes = asList(q.deviceClass), labelsWanted = asList(q.label);
  const states = asList(q.state);
  const notState = q.state && typeof q.state === 'object' && !Array.isArray(q.state) ? q.state.not : undefined;
  for (const id of Object.keys(store_.states || {})) {
    const f = store_.entities.get(id) || {};
    if (!store_.entities.has(id) && store_.facts) continue;
    if ((f.hidden || f.entity_category === 'config' || f.entity_category === 'diagnostic')) continue;
    if (domains.length && !domains.includes(domainOf(id))) continue;
    const it = entityItem(id);
    if (!it) continue;
    if (classes.length && !classes.includes(it.device_class)) continue;
    if (q.area !== undefined && !(it.area && matchRef(q.area, it.area.id, it.area.name))) continue;
    if (q.floor !== undefined && !(it.floor && matchRef(q.floor, it.floor.id, it.floor.name))) continue;
    if (labelsWanted.length && !labelsWanted.every(l => (it.labels || []).some(x => matchRef(l, x, (store_.labels.get(x) || {}).name || x)))) continue;
    if (notState !== undefined) { if (String(it.state) === String(notState)) continue; }
    else if (states.length && !states.map(String).includes(String(it.state))) continue;
    if (q.attribute && !Object.entries(q.attribute).every(([k, v]) => it.attributes[k] === v)) continue;
    out.push(it);
  }
  const num = it => { const n = parseFloat(it.state); return Number.isFinite(n) ? n : null; };
  const sort = q.sort || 'name';
  const cmp = {
    name: (a, b) => a.name.localeCompare(b.name),
    area: (a, b) => (store_.areaOrder.indexOf(a.area && a.area.id) + 1 || 9e9) - (store_.areaOrder.indexOf(b.area && b.area.id) + 1 || 9e9) || a.name.localeCompare(b.name),
    state: (a, b) => String(a.state).localeCompare(String(b.state)) || a.name.localeCompare(b.name),
    value: (a, b) => (num(a) ?? Infinity) - (num(b) ?? Infinity),
    '-value': (a, b) => (num(b) ?? -Infinity) - (num(a) ?? -Infinity),
  }[sort] || ((a, b) => a.name.localeCompare(b.name));
  out.sort(cmp);
  return q.limit ? out.slice(0, q.limit) : out;
}

function groupBy(items, orderIds, refOf, lookup) {
  const groups = [];
  for (const oid of orderIds) {
    const list = items.filter(it => refOf(it) && refOf(it).id === oid);
    if (list.length) groups.push({ ...lookup(oid), items: list });
  }
  const rest = items.filter(it => !refOf(it) || !orderIds.includes(refOf(it).id));
  if (rest.length) groups.push({ ...lookup(null), items: rest });
  return groups;
}

const QUERY_KEYS = new Set(['domain', 'area', 'floor', 'label', 'deviceClass', 'state', 'attribute', 'sort', 'limit', 'ifEmpty']);

function queryError(q) {
  if (!q || typeof q !== 'object' || Array.isArray(q)) return 'the query must be an object';
  for (const k of Object.keys(q)) if (!QUERY_KEYS.has(k)) return `unknown query field "${k}". Use ${[...QUERY_KEYS].join(', ')}`;
  if (q.sort !== undefined && !['name', 'area', 'state', 'value', '-value'].includes(q.sort)) return `sort "${q.sort}" is not name, area, state, value or -value`;
  return null;
}

function makeEntityList(q) {
  const err = queryError(q);
  if (err) throw new HaError('invalid', `ha.entities: ${err}.`);
  const release = retainData();
  const cbs = new Set();
  const list = {
    items: [], empty: null,
    byArea() { return groupBy(list.items, store_.areaOrder, it => it.area, id => ({ area: id ? areaRef(id) : null })); },
    byFloor() { return groupBy(list.items, store_.floorOrder, it => it.floor, id => ({ floor: id ? floorRef(id) : null })); },
    onChange(cb) { cbs.add(cb); return () => cbs.delete(cb); },
    refresh() {
      list.items = runQuery(q);
      list.empty = list.items.length ? null : (q.ifEmpty || 'Nothing to show.');
    },
    release() { cbs.clear(); changeCbs.delete(onData); release(); },
  };
  const onData = () => { list.refresh(); for (const cb of [...cbs]) { try { cb(list); } catch (e) { diag('error', `onChange callback: ${e && e.message}`, e && e.stack); } } };
  changeCbs.add(onData);
  list.refresh();
  return list;
}

/* The promise resolves once states and facts are in; the list then keeps itself current until released. */
async function entitiesApi(query) {
  const list = makeEntityList(query || {});
  try { await waitFor(dataReady, new HaError('unavailable', 'Home Assistant did not send the entities in time. Reload the page to try again.')); } catch (e) { list.release(); throw e; }
  list.refresh();
  return list;
}

function nearest(id, pool) {
  const dist = (a, b) => { const m = a.length, n = b.length, d = Array.from({ length: m + 1 }, (_, i) => [i, ...Array(n).fill(0)]); for (let j = 1; j <= n; j++) d[0][j] = j; for (let i = 1; i <= m; i++) for (let j = 1; j <= n; j++) d[i][j] = Math.min(d[i - 1][j] + 1, d[i][j - 1] + 1, d[i - 1][j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1)); return d[m][n]; };
  let best = null, bd = Infinity;
  for (const p of pool) { const d = dist(id, p); if (d < bd) { bd = d; best = p; } }
  return best && bd <= Math.max(3, Math.floor(id.length / 3)) ? best : null;
}

const stateOf = id => (store_.states && store_.states[id]) || null;

const statesApi = async () => { const res = await request('states'); const m = toStates(res); return m; };
const stateApi = async id => { if (store_.states && statesFeed.live()) return store_.states[id] || null; const m = await statesApi(); return m[id] || null; };
const subscribeApi = async cb => {
  if (typeof cb !== 'function') throw new HaError('invalid', 'ha.subscribe needs a function.');
  // Each subscription has its own entry, so the same function subscribed twice is two subscriptions.
  const entry = (id, nw, old) => cb(id, nw, old);
  listeners.add(entry);
  statesFeed.retain();
  let done = false;
  await waitFor(statesFeed.live).catch(() => {});
  return () => { if (done) return; done = true; listeners.delete(entry); statesFeed.release(); };
};
