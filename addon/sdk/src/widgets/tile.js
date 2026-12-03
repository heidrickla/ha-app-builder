/* tile: one entity as an icon, name and state, with an optional trend, bar, mode chips or slider under it. */
/* The action a tap runs for an entity, only when the manifest allows its service. */
function defaultAction(it, H) {
  const d = domainOf(it.entity_id), on = isOnState(it), id = it.entity_id;
  const mk = svc => (H.callOk(svc) ? { call: svc, target: id } : null);
  if (TOGGLE_DOMAINS.includes(d)) return mk(`${d}.toggle`) || mk(`${d}.${on ? 'turn_off' : 'turn_on'}`) || undefined;
  if (d === 'cover') return mk(`cover.${on ? 'close_cover' : 'open_cover'}`) || undefined;
  if (d === 'media_player') return mk('media_player.media_play_pause') || undefined;
  return undefined;
}

const FEATURE_KINDS = {
  trend: { fields: { kind: 'str', values: { arr: 'num', min: 4, max: 48 }, unit: 'str' }, req: ['values'] },
  bar: { fields: { kind: 'str', value: 'val', max: 'num', unit: 'str', tone: ['auto', 'info', 'warn', 'error', 'ok'] }, req: ['value', 'max'] },
  modes: { fields: { kind: 'str', bind: 'key', options: { list: { value: 'val', label: 'str' }, req: ['value', 'label'], min: 2 }, action: 'act' }, req: ['bind', 'options'] },
  slider: { fields: { kind: 'str', bind: 'key', min: 'num', max: 'num', step: 'num', unit: 'str', action: 'act', live: 'bool' }, req: ['bind', 'min', 'max', 'step'] },
};

function featureProblem(f) {
  const k = FEATURE_KINDS[f.kind];
  if (!k) return `field "feature.kind": ${JSON.stringify(f.kind)} is not a feature. Use trend, bar, modes or slider.`;
  const p = checkObject(k.fields, k.req, f, 'feature', null, true);
  if (p) return p;
  for (const r of k.req) if (f[r] === undefined) return `field "feature.${r}": is missing. Add it.`;
  return null;
}

function tileFeature(m, c) {
  const f = m.feature;
  switch (f.kind) {
    case 'trend': return sparkline(f.values, f.unit, c);
    case 'bar': {
      const v = N(c.val(f.value)), fr = clamp(v / f.max, 0, 1);
      const col = f.tone === 'auto' ? (fr < 0.25 ? 'var(--ab-bad)' : fr < 0.5 ? 'var(--ab-warn)' : 'var(--ab-ok)') : f.tone ? TONE[f.tone] || 'var(--ab-accent)' : 'var(--ab-accent)';
      return `<div class="ab-tfbar"><div class="ab-bar" role="meter" aria-valuemin="0" aria-valuemax="${f.max}" aria-valuenow="${v}" aria-label="${esc(c.interp(m.name))}" style="--c:${col}"><i style="width:${(fr * 100).toFixed(1)}%"></i></div><span class="ab-sub">${fnum(v, 1)}${f.unit ? ` ${esc(f.unit)}` : ''}</span></div>`;
    }
    case 'modes': return `<div class="ab-choice">${f.options.map(o => `<button class="ab-opt-b ab-sm ${c.st[f.bind] === o.value ? 'ab-on' : ''}" aria-pressed="${c.st[f.bind] === o.value}" data-h="${c.h(el => c.change(f.bind, o.value, f.action, { entity: m.entity }, el))}">${c.tx(o.label)}</button>`).join('')}</div>`;
    case 'slider': return sliderControl(c, f, `tfs-${c.path}`, { aria: c.interp(m.name), bare: true, entity: m.entity, name: m.name });
    default: return '';
  }
}

function sparkline(values, unit, c) {
  const W = c.stage(180, 560), H = 44, p = 5, n = values.length, lo = Math.min(...values), hi = Math.max(...values), span = hi - lo || 1;
  const x = i => p + (i / (n - 1)) * (W - 2 * p), y = v => H - p - ((v - lo) / span) * (H - 2 * p), id = c.id();
  const line = values.map((v, i) => `${i ? 'L' : 'M'}${x(i).toFixed(1)} ${y(v).toFixed(1)}`).join('');
  const when = i => (i === n - 1 ? 'Now' : n === 24 ? `${n - 1 - i} h ago` : `${n - 1 - i} readings ago`);
  return `<div class="ab-spark"><svg viewBox="0 0 ${W} ${H}" width="${W}" height="${H}" role="img" aria-label="${esc(`Trend from ${fnum(values[0])} to ${fnum(values[n - 1])}${unit ? ` ${unit}` : ''}, low ${fnum(lo)}, high ${fnum(hi)}`)}"><defs><linearGradient id="${id}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="var(--ab-accent)" stop-opacity=".2"/><stop offset="1" stop-color="var(--ab-accent)" stop-opacity="0"/></linearGradient></defs>
    <path d="${line}L${x(n - 1).toFixed(1)} ${H}L${x(0).toFixed(1)} ${H}Z" fill="url(#${id})"/><path d="${line}" fill="none" stroke="var(--ab-accent)" stroke-width="2" stroke-linejoin="round" stroke-linecap="round"/>
    <circle cx="${x(n - 1).toFixed(1)}" cy="${y(values[n - 1]).toFixed(1)}" r="4" fill="var(--ab-accent)" stroke="var(--ab-card)" stroke-width="2"/>
    ${values.map((v, i) => `<g class="ab-hit" tabindex="0" data-tip="${esc(`${when(i)}: ${fnum(v)}${unit ? ` ${unit}` : ''}`)}"><rect x="${(x(i) - (W - 2 * p) / (n - 1) / 2).toFixed(1)}" y="0" width="${((W - 2 * p) / (n - 1)).toFixed(1)}" height="${H}" fill="transparent"/><circle cx="${x(i).toFixed(1)}" cy="${y(v).toFixed(1)}" r="4" fill="var(--ab-accent)" stroke="var(--ab-card)" stroke-width="2"/></g>`).join('')}</svg>
    <div class="ab-sub ab-spk"><span>${n === 24 ? '24 h ago' : 'Earlier'}</span><span>Low ${fnum(lo)}, high ${fnum(hi)}${unit ? ` ${esc(unit)}` : ''}</span><span>Now</span></div></div>`;
}

defineWidget('tile', {
  skeleton: 'tile',
  fields: { icon: 'str', name: 'str', state: 'str', on: 'cond', tone: TONES, feature: 'obj', action: 'act' },
  req: ['icon', 'name', 'state'],
  entity: (it, H) => ({ name: lit(it.name), icon: entityIcon(domainOf(it.entity_id), it.device_class), state: lit(stateText(it)), on: isOnState(it), action: defaultAction(it, H) }),
  check: m => (m.feature ? featureProblem(m.feature) : null),
  draw(m, c) {
    const unav = !!(m._ent && m._ent.unavailable);
    const on = m.on === undefined ? true : c.cond(m.on);
    const col = unav ? 'var(--ab-faint)' : m.tone ? TONE[m.tone] : on ? 'var(--ab-amber)' : 'var(--ab-icon)';
    const name = c.tx(m.name);
    const inner = `<span class="ab-hicon" style="--c:${col}">${ic(m.icon)}</span><span class="ab-grow"><span class="ab-hname" style="display:block">${name}</span><span class="ab-hstate">${unav ? 'Unavailable' : c.tx(m.state)}</span></span>`;
    const base = m.action && !unav ? `<button class="ab-htile" data-h="${c.A(m.action, { entity: m.entity, label: c.interp(m.name) })}">${inner}</button>` : `<div class="ab-htile${unav ? ' ab-unavail' : ''}">${inner}</div>`;
    return m.feature && !unav ? `<div class="ab-tilew">${base}${tileFeature(m, c)}</div>` : base;
  },
});
