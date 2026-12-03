/* App-wide UI behaviour, ha.call, the toast and undo: a reversible call offers its inverse for 8 s when the manifest allows it. */
const uiOpts = { undo: true, confirm: false, sliderLive: false };
const uiDefaults = Object.create(null);

function normTarget(t) {
  if (t === undefined || t === null) return undefined;
  if (typeof t === 'string' || Array.isArray(t)) return { entity_id: t };
  return t;
}

async function callApi(domain, service, data, target, o) {
  const returnResponse = !!(o && o.returnResponse);
  const args = { domain, service, data: data || {}, target: normTarget(target), return_response: returnResponse };
  if (args.target === undefined) delete args.target;
  const res = await request('call', args);
  return returnResponse ? { response: res && res.response } : {};
}

function manifestCalls() {
  const a = core.ctx && core.ctx.app;
  const list = a && (a.calls || (a.access && a.access.calls));
  return Array.isArray(list) ? list : null;
}
// Without a list from the panel the integration still enforces the manifest, so the SDK does not guess.
const callAllowed = svc => { const l = manifestCalls(); return !l || l.includes(svc) || (svc.startsWith('notify.mobile_app_') && l.includes(svc)); };

/* ---------- toast ---------- */
let toastRoot = null, toastTimer = 0, toastCurrent = null;

function toastHost() {
  if (toastRoot && toastRoot.isConnected) return toastRoot;
  toastRoot = document.createElement('div');
  toastRoot.className = 'ab-toasts';
  document.body.appendChild(toastRoot);
  return toastRoot;
}

function toastApi(text, options) {
  const o = options || {};
  const host = toastHost();
  clearTimeout(toastTimer);
  host.textContent = '';
  const el = document.createElement('div');
  el.className = `ab-toast${o.tone === 'error' ? ' ab-toast-error' : ''}`;
  el.setAttribute('role', o.tone === 'error' ? 'alert' : 'status');
  const span = document.createElement('span');
  span.textContent = String(text);
  el.appendChild(span);
  const close = () => { clearTimeout(toastTimer); if (el.parentNode) el.remove(); if (toastCurrent === handle) toastCurrent = null; };
  if (o.action) {
    const b = document.createElement('button');
    b.type = 'button'; b.className = 'ab-toast-action'; b.textContent = o.action.label;
    b.addEventListener('click', () => { close(); try { o.action.run(); } catch (e) { diag('error', `toast action: ${e && e.message}`, e && e.stack); } });
    el.appendChild(b);
  }
  host.appendChild(el);
  const handle = { close, element: el };
  toastCurrent = handle;
  toastTimer = setTimeout(close, o.duration || 4000);
  return handle;
}

/* ---------- inverse calls ---------- */
const VERBS = { turn_on: 'turned on', turn_off: 'turned off', toggle: 'toggled', open_cover: 'opened', close_cover: 'closed', stop_cover: 'stopped', lock: 'locked', unlock: 'unlocked', press: 'pressed', start: 'started', cancel: 'cancelled', media_play: 'playing', media_pause: 'paused' };
const ASKS = { turn_on: 'Turn on', turn_off: 'Turn off', toggle: 'Toggle', open_cover: 'Open', close_cover: 'Close', stop_cover: 'Stop', lock: 'Lock', unlock: 'Unlock', press: 'Press', start: 'Start', cancel: 'Cancel', media_play: 'Play', media_pause: 'Pause' };
const SETTERS = {
  'input_number.set_value': { key: 'value', from: s => N(s.state) }, 'number.set_value': { key: 'value', from: s => N(s.state) },
  'input_text.set_value': { key: 'value', from: s => s.state }, 'input_select.select_option': { key: 'option', from: s => s.state },
  'select.select_option': { key: 'option', from: s => s.state }, 'climate.set_hvac_mode': { key: 'hvac_mode', from: s => s.state },
  'climate.set_temperature': { key: 'temperature', from: s => s.attributes && s.attributes.temperature },
  'fan.set_percentage': { key: 'percentage', from: s => s.attributes && s.attributes.percentage },
  'media_player.volume_set': { key: 'volume_level', from: s => s.attributes && s.attributes.volume_level },
  'cover.set_cover_position': { key: 'position', from: s => s.attributes && s.attributes.current_position },
};

/* Returns calls that restore what the snapshots held, or null when no safe inverse exists. */
function inverseCalls(domain, service, data, ids, snaps) {
  const svc = `${domain}.${service}`;
  const swap = { turn_on: 'turn_off', turn_off: 'turn_on', toggle: 'toggle' };
  const coverSwap = { open_cover: 'close_cover', close_cover: 'open_cover' };
  if (svc === 'light.turn_on' && data && data.brightness_pct !== undefined) {
    const calls = [];
    for (const id of ids) {
      const s = snaps[id];
      if (!s) return null;
      if (s.state === 'off') calls.push({ domain: 'light', service: 'turn_off', data: {}, target: { entity_id: id } });
      else calls.push({ domain: 'light', service: 'turn_on', data: { brightness_pct: Math.round(N((s.attributes || {}).brightness) / 2.55) }, target: { entity_id: id } });
    }
    return calls.length ? calls : null;
  }
  if (swap[service]) return [{ domain, service: swap[service], data: {}, target: { entity_id: ids } }];
  if (domain === 'cover' && coverSwap[service]) return [{ domain, service: coverSwap[service], data: {}, target: { entity_id: ids } }];
  const setter = SETTERS[svc];
  if (setter) {
    const calls = [];
    for (const id of ids) {
      const s = snaps[id], v = s && setter.from(s);
      if (!s || v === undefined || v === null || (typeof v === 'number' && !Number.isFinite(v))) return null;
      calls.push({ domain, service, data: { [setter.key]: v }, target: { entity_id: id } });
    }
    return calls.length ? calls : null;
  }
  return null;
}

function subjectOf(ids, label) {
  if (ids.length === 1) return cleanName(ids[0]);
  if (ids.length > 1) return `${ids.length} items`;
  return label || 'Done';
}

function doneText(domain, service, data, ids, label) {
  const subject = subjectOf(ids, label);
  if (VERBS[service]) return `${subject} ${VERBS[service]}.`;
  const setter = SETTERS[`${domain}.${service}`];
  if (setter && data && data[setter.key] !== undefined) return `${subject} set to ${typeof data[setter.key] === 'number' ? fnum(data[setter.key]) : data[setter.key]}.`;
  return `${subject} updated.`;
}

function askText(domain, service, ids, label) {
  const subject = subjectOf(ids, label);
  return ASKS[service] ? `${ASKS[service]} ${subject}?` : `Run ${domain}.${service} on ${subject}?`;
}

/* The one place a widget action becomes a call: confirm, call, then the undo toast or the error toast. */
async function uiCall(call, opts) {
  const o = opts || {};
  const { domain, service, data } = call;
  const ids = [].concat((call.target && call.target.entity_id) || []);
  if (!callAllowed(`${domain}.${service}`)) { toastApi(`This app cannot call ${domain}.${service}.`, { tone: 'error' }); return false; }
  const wantConfirm = typeof o.confirm === 'string' ? o.confirm : uiOpts.confirm && o.confirm !== false ? askText(domain, service, ids, o.label) : null;
  if (wantConfirm) {
    const answer = await dialogApi({ title: wantConfirm, actions: [{ label: 'Cancel', value: false }, { label: 'Confirm', value: true, style: 'primary' }] });
    if (!answer) return false;
  }
  const snaps = {};
  for (const id of ids) { const s = stateOf(id); if (s) snaps[id] = JSON.parse(JSON.stringify(s)); }
  try {
    await callApi(domain, service, data, call.target);
  } catch (e) {
    toastApi(`${domain}.${service} did not run: ${(e && e.message) || 'unknown error'}`, { tone: 'error' });
    return false;
  }
  if (uiOpts.undo && o.undo !== false) {
    const inv = inverseCalls(domain, service, data, ids, snaps);
    if (inv && inv.every(c => callAllowed(`${c.domain}.${c.service}`))) {
      toastApi(doneText(domain, service, data, ids, o.label), {
        duration: 8000,
        action: { label: 'Undo', run: () => { Promise.all(inv.map(c => callApi(c.domain, c.service, c.data, c.target))).catch(e => toastApi(`Undo did not run: ${(e && e.message) || 'unknown error'}`, { tone: 'error' })); } },
      });
    }
  }
  return true;
}
