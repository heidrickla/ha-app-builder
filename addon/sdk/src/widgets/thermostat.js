/* thermostat: Home Assistant's round dial with the target arc, the current temperature, plus and minus, an action line and presets. */
const HVAC_TEXT = { heating: ['Heating to', 'var(--ab-heat)'], cooling: ['Cooling to', 'var(--ab-cool)'], idle: ['Idle, holding', 'var(--ab-faint)'], drying: ['Drying to', 'var(--ab-amber)'], fan: ['Fan only, target', 'var(--ab-accent)'] };
const MODE_COLOR = { heat: 'var(--ab-heat)', cool: 'var(--ab-cool)', heat_cool: 'var(--ab-ok)', auto: 'var(--ab-ok)', off: 'var(--ab-faint)', dry: 'var(--ab-amber)', fan_only: 'var(--ab-accent)' };
const MODE_WORD = { heat: 'Heat to', cool: 'Cool to', heat_cool: 'Keep at', auto: 'Auto', off: 'Off', dry: 'Dry', fan_only: 'Fan' };

defineWidget('thermostat', {
  skeleton: 'block',
  fields: {
    label: 'str', current: 'val', bind: 'key', min: 'num', max: 'num', step: 'num', unit: 'str', mode: 'val', hvac: 'val', sub: 'str',
    presets: { obj: { bind: 'key', options: { list: { value: 'val', label: 'str' }, req: ['value', 'label'], noEntity: true }, action: 'act' }, req: ['bind', 'options'] },
    action: 'act',
  },
  req: ['label', 'current', 'bind', 'min', 'max', 'step', 'unit'],
  entity: (it, H) => {
    const a = it.attributes || {}, id = it.entity_id;
    const unit = (core.ctx && core.ctx.units && core.ctx.units.temperature) || '°C';
    const k = H.key(id, 'temperature', 'number');
    return {
      label: lit(it.name), current: Number.isFinite(N(a.current_temperature)) ? N(a.current_temperature) : 0, bind: k,
      min: Number.isFinite(N(a.min_temp)) ? N(a.min_temp) : 7, max: Number.isFinite(N(a.max_temp)) ? N(a.max_temp) : 35, step: N(a.target_temp_step) || (unit === '°F' ? 1 : 0.5), unit,
      mode: it.state, hvac: a.hvac_action || undefined,
      action: H.callOk('climate.set_temperature') ? { call: 'climate.set_temperature', target: id, data: { temperature: `$${k}` } } : undefined,
    };
  },
  draw(m, c) {
    const unav = !!(m._ent && m._ent.unavailable);
    const cur = N(c.val(m.current)), tgt = N(c.st[m.bind]), mode = m.mode !== undefined ? String(c.val(m.mode)) : 'heat';
    const color = MODE_COLOR[mode] || 'var(--ab-accent)';
    const a0 = 135, a1 = 405, ang = v => a0 + clamp((v - m.min) / (m.max - m.min), 0, 1) * (a1 - a0);
    const [kx, ky] = polar(100, 100, 80, ang(Number.isFinite(tgt) ? tgt : m.min)), [cx, cy] = polar(100, 100, 80, ang(Number.isFinite(cur) ? cur : m.min));
    const step = (d, el) => c.change(m.bind, +clamp(tgt + d * m.step, m.min, m.max).toFixed(4), m.action, { entity: m.entity, label: c.interp(m.label) }, el);
    const word = MODE_WORD[mode] || 'Target', label = c.interp(m.label);
    const hv = m.hvac !== undefined ? String(c.val(m.hvac)) : '';
    const [hw, hc] = HVAC_TEXT[hv] || [null, 'var(--ab-faint)'];
    const hvac = m.hvac === undefined ? '' : `<div class="ab-hvac" style="--c:${hc}"><span class="ab-dot"></span>${hw ? `${hw} ${fnum(tgt)} ${esc(m.unit)}` : 'Off'}</div>`;
    const off = unav || !Number.isFinite(tgt);
    return `<div class="ab-dial ${unav ? 'ab-unavail' : ''}"><svg viewBox="0 0 200 180" role="img" aria-label="${esc(unav ? `${label}: unavailable` : `${label}: target ${fnum(tgt)} ${m.unit}, now ${fnum(cur)} ${m.unit}`)}">
      <path d="${arc(100, 100, 80, a0, a1)}" fill="none" stroke="var(--ab-chip)" stroke-width="12" stroke-linecap="round"/>
      ${mode === 'off' || off ? '' : `<path d="${arc(100, 100, 80, a0, Math.max(a0 + 0.5, ang(tgt)))}" fill="none" stroke="${color}" stroke-width="12" stroke-linecap="round"/>`}
      ${off ? '' : `<circle cx="${cx.toFixed(1)}" cy="${cy.toFixed(1)}" r="3" fill="var(--ab-fg)" opacity=".7"/><circle cx="${kx.toFixed(1)}" cy="${ky.toFixed(1)}" r="9" fill="var(--ab-card)" stroke="${color}" stroke-width="3"/>`}
      <text x="100" y="70" text-anchor="middle" style="font-size:12px;fill:var(--ab-muted)">${unav ? 'Unavailable' : esc(word)}</text>
      ${off ? '' : `<text x="100" y="112" text-anchor="middle" style="font-size:42px;font-weight:300;fill:var(--ab-fg)">${fnum(tgt)}<tspan style="font-size:16px;fill:var(--ab-muted)"> ${esc(m.unit)}</tspan></text>
      <text x="100" y="136" text-anchor="middle" style="font-size:12px;fill:var(--ab-muted)">Currently ${fnum(cur)} ${esc(m.unit)}</text>`}</svg>
      ${hvac}${m.sub ? `<div class="ab-sub">${c.tx(m.sub)}</div>` : ''}
      <div class="ab-ctl"><button class="ab-round" aria-label="Lower the target" ${off || tgt <= m.min ? 'disabled' : ''} data-h="${c.h(el => step(-1, el))}">−</button><button class="ab-round" aria-label="Raise the target" ${off || tgt >= m.max ? 'disabled' : ''} data-h="${c.h(el => step(1, el))}">+</button></div>
      ${m.presets ? `<div class="ab-choice" role="group" aria-label="Presets">${m.presets.options.map(o => `<button class="ab-opt-b ab-sm ${c.st[m.presets.bind] === o.value ? 'ab-on' : ''}" aria-pressed="${c.st[m.presets.bind] === o.value}" data-h="${c.h(el => c.change(m.presets.bind, o.value, m.presets.action, { entity: m.entity }, el))}">${c.tx(o.label)}</button>`).join('')}</div>` : ''}</div>`;
  },
});
