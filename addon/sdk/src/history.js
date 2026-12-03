/* ha.history(entityId, {span, every, fn, compare}): bucketed points, fetched again only at the next bucket boundary. */
const EVERY = { '5m': 300, '15m': 900, '1h': 3600, '2h': 7200, '6h': 21600, '12h': 43200, '1d': 86400 };
const SPANS = { '24h': 86400, today: 0, week: 604800 };
const FNS = ['avg', 'min', 'max', 'sum', 'delta', 'last'];
const histCache = new Map();

function historyPlan(entityId, o) {
  const opts = o || {};
  const span = opts.span === undefined ? '24h' : opts.span;
  if (!(span in SPANS)) throw new HaError('invalid', `ha.history: span "${span}" is not 24h, today or week.`);
  const everyName = opts.every === undefined ? (span === 'week' ? '12h' : '2h') : opts.every;
  if (!(everyName in EVERY)) throw new HaError('invalid', `ha.history: every "${everyName}" is not one of ${Object.keys(EVERY).join(', ')}.`);
  if (opts.fn !== undefined && !FNS.includes(opts.fn)) throw new HaError('invalid', `ha.history: fn "${opts.fn}" is not one of ${FNS.join(', ')}.`);
  if (opts.compare !== undefined && opts.compare !== 'previous') throw new HaError('invalid', 'ha.history: compare must be "previous".');
  if (!isEntityId(entityId)) throw new HaError('invalid', `ha.history: "${entityId}" is not an entity id.`);
  return { entityId, span, every: EVERY[everyName], fn: opts.fn, compare: opts.compare === 'previous' };
}

function historyWindow(plan, nowMs) {
  const every = plan.every * 1000;
  const end = new Date(nowMs);
  const start = plan.span === 'today' ? zonedMidnight(end) : new Date(nowMs - SPANS[plan.span] * 1000);
  return { start, end, boundary: (Math.floor(nowMs / every) + 1) * every };
}

function convertPoints(list) {
  if (!list) return null;
  return list.map(p => ('state' in p && !('v' in p) ? { t: new Date(p.t * 1000), state: p.state } : { t: new Date(p.t * 1000), v: p.v }));
}

async function historyApi(entityId, options) {
  const plan = historyPlan(entityId, options);
  const key = JSON.stringify([plan.entityId, plan.span, plan.every, plan.fn || null, plan.compare]);
  const now = Date.now(), hit = histCache.get(key);
  if (hit && (now < hit.boundary || now - hit.at < plan.every * 1000)) return hit.promise;
  const w = historyWindow(plan, now);
  const args = { entity_id: entityId, start: w.start.toISOString(), end: w.end.toISOString(), every: plan.every, compare: plan.compare };
  if (plan.fn) args.fn = plan.fn;
  const promise = request('history', args).then(res => ({ unit: res.unit || '', kind: res.kind || 'numeric', points: convertPoints(res.points) || [], previous: convertPoints(res.previous) }));
  const entry = { at: now, boundary: w.boundary, promise };
  histCache.set(key, entry);
  promise.catch(() => { if (histCache.get(key) === entry) histCache.delete(key); });
  return promise;
}
