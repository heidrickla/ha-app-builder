/* stepper: minus and plus around a value; the action runs after each step. */
defineWidget('stepper', {
  skeleton: 'lines',
  fields: { label: 'str', bind: 'key', step: 'num', min: 'num', max: 'num', unit: 'str', action: 'act' },
  req: ['label', 'bind', 'step', 'min', 'max'],
  entity: (it, H) => controlEntity(it, H, 'stepper'),
  draw(m, c) {
    const v = N(c.st[m.bind]), unav = !!(m._ent && m._ent.unavailable) || !Number.isFinite(v);
    const go = (d, el) => {
      const nv = +clamp(v + d * m.step, m.min, m.max).toFixed(4);
      c.change(m.bind, nv, d > 0 ? (m._up || m.action) : (m._down || m.action), { entity: m.entity, label: c.interp(m.label) }, el);
    };
    const unit = m.unit ? `<span style="font-size:15px;color:var(--ab-muted)"> ${esc(m.unit)}</span>` : '';
    return `<div class="${unav ? 'ab-unavail' : ''}"><div class="ab-sub">${c.tx(m.label)}</div><div class="ab-stepper"><button class="ab-round" aria-label="Less" ${unav || v <= m.min ? 'disabled' : ''} data-h="${c.h(el => go(-1, el))}">−</button><span class="ab-v">${unav ? 'Unavailable' : `${fnum(v)}${unit}`}</span><button class="ab-round" aria-label="More" ${unav || v >= m.max ? 'disabled' : ''} data-h="${c.h(el => go(1, el))}">+</button></div></div>`;
  },
});
