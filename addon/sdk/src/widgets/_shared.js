/* Shared by several widgets: tones, entity defaults for the controls, level items and the slider control. */
const TONES = ['info', 'ok', 'warn', 'error'];
const TOGGLE_DOMAINS = ['light', 'switch', 'fan', 'input_boolean'];

/* The number, a max of 100 for percentages, and an automatic tone for batteries. */
function levelItem(it) {
  const n = parseFloat(it.state), num = Number.isFinite(n);
  const attrs = it.attributes || {};
  return { label: lit(it.name), value: num ? n : 0, max: it.unit === '%' ? 100 : (Number.isFinite(attrs.max) ? attrs.max : 100), unit: lit(it.unit), tone: it.device_class === 'battery' ? 'auto' : undefined };
}

/* slider and stepper defaults by domain; a service outside the manifest leaves the control read-only. */
function controlEntity(it, H, kind) {
  const d = domainOf(it.entity_id), a = it.attributes || {}, id = it.entity_id;
  const ok = svc => H.callOk(svc);
  const base = { label: lit(it.name), unit: lit(it.unit || '') };
  const act = (svc, data) => (ok(svc) ? { call: svc, target: id, data } : undefined);
  switch (d) {
    case 'light': { const k = H.key(id, 'brightness', null, 'pct255'); return { ...base, unit: '%', bind: k, min: 0, max: 100, step: 1, action: act('light.turn_on', { brightness_pct: `$${k}` }) }; }
    case 'input_number': case 'number': { const k = H.key(id, null, 'number'); return { ...base, bind: k, min: N(a.min) || 0, max: Number.isFinite(N(a.max)) ? N(a.max) : 100, step: N(a.step) || 1, action: act(`${d}.set_value`, { value: `$${k}` }) }; }
    case 'fan': { const k = H.key(id, 'percentage', 'number'); return { ...base, unit: '%', bind: k, min: 0, max: 100, step: N(a.percentage_step) || 1, action: act('fan.set_percentage', { percentage: `$${k}` }) }; }
    case 'media_player': { const k = H.key(id, 'volume_level', null, 'pct1'); return { ...base, unit: '%', bind: k, min: 0, max: 100, step: 1, action: act('media_player.volume_set', { volume_level: `=${k}/100` }) }; }
    case 'cover': { const k = H.key(id, 'current_position', 'number'); return { ...base, unit: '%', bind: k, min: 0, max: 100, step: 1, action: act('cover.set_cover_position', { position: `$${k}` }) }; }
    case 'counter': { const k = H.key(id, null, 'number'); return { ...base, bind: k, min: Number.isFinite(N(a.minimum)) ? N(a.minimum) : 0, max: Number.isFinite(N(a.maximum)) ? N(a.maximum) : 1e6, step: N(a.step) || 1, _up: act('counter.increment'), _down: act('counter.decrement') }; }
    default: return base;
  }
}

/* A range input that acts on release; `live` sends while dragging at most every 250 ms. */
function sliderControl(c, f, id, o) {
  const opts = o || {};
  const v = N(c.st[f.bind]);
  const unav = !!opts.unavailable || !Number.isFinite(v);
  const unit = f.unit ? ` ${f.unit}` : '';
  const live = c.sliderLive(f);
  const entity = opts.entity;
  const send = el => c.change(f.bind, +el.value, f.action, { entity, label: opts.name }, el);
  const onInput = c.h(el => {
    const out = c.scope.host.querySelector(`[data-slv="${CSS.escape(id)}"]`);
    if (out) out.textContent = `${fnum(+el.value)}${unit}`;
    if (!c.isBound(f.bind)) c.scope.local[f.bind] = +el.value;
    if (live) {
      const u = c.ui;
      if (u.liveTimer) { u.liveLast = el; return; }
      u.liveTimer = setTimeout(() => { u.liveTimer = 0; if (u.liveLast) { const l = u.liveLast; u.liveLast = null; send(l); } }, 250);
      send(el);
    }
  });
  const onChange = c.h(el => { clearTimeout(c.ui.liveTimer); c.ui.liveTimer = 0; c.ui.liveLast = null; send(el); });
  const input = `<input type="range" id="${esc(id)}" data-k="${esc(id)}" ${opts.aria ? `aria-label="${esc(opts.aria)}"` : ''} min="${f.min}" max="${f.max}" step="${f.step}" value="${unav ? f.min : v}" ${unav ? 'disabled' : ''} data-in="${onInput}" data-ch="${onChange}">`;
  if (opts.bare) return `<div class="ab-slider">${input}<div class="ab-lab ab-sub"><span>${fnum(f.min)}${esc(f.unit || '')}</span><span>${fnum(f.max)}${esc(f.unit || '')}</span></div></div>`;
  return `<div class="ab-slider"><div class="ab-lab"><label for="${esc(id)}">${c.tx(f.label)}</label><b data-slv="${esc(id)}">${unav ? 'Unavailable' : `${fnum(v)}${esc(unit)}`}</b></div>${input}</div>`;
}
