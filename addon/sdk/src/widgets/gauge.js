/* gauge: a dial from min to max. */
defineWidget('gauge', {
  skeleton: 'block',
  fields: { label: 'str', value: 'val', min: 'num', max: 'num', unit: 'str' },
  req: ['label', 'value', 'min', 'max', 'unit'],
  entity: it => {
    const a = it.attributes || {}, n = parseFloat(it.state);
    return { label: lit(it.name), value: Number.isFinite(n) ? n : 0, min: Number.isFinite(N(a.min)) ? N(a.min) : 0, max: Number.isFinite(N(a.max)) ? N(a.max) : 100, unit: lit(it.unit || '') };
  },
  draw(m, c) {
    const unav = !!(m._ent && m._ent.unavailable);
    const v = N(c.val(m.value)), f = clamp((v - m.min) / (m.max - m.min), 0, 1), id = c.id(), unit = c.interp(m.unit);
    return `<div class="ab-dial ${unav ? 'ab-unavail' : ''}"><svg viewBox="0 0 200 120" role="img" aria-label="${esc(`${c.interp(m.label)} ${unav ? 'unavailable' : `${fnum(v)} ${unit}`}`)}"><defs><linearGradient id="${id}"><stop offset="0" stop-color="var(--ab-accent)"/><stop offset="1" stop-color="var(--ab-accent-ink)"/></linearGradient></defs>
      <path d="${arc(100, 100, 80, 180, 360)}" fill="none" stroke="var(--ab-chip)" stroke-width="14" stroke-linecap="round"/>
      ${unav ? '' : `<path d="${arc(100, 100, 80, 180, 360)}" fill="none" stroke="url(#${id})" stroke-width="14" stroke-linecap="round" pathLength="100" stroke-dasharray="${(f * 100).toFixed(2)} 100"/>`}
      <text x="100" y="88" text-anchor="middle" style="font-size:${unav ? 18 : 30}px;font-weight:300;fill:var(--ab-fg)">${unav ? 'Unavailable' : fnum(v)}</text><text x="100" y="106" text-anchor="middle" style="font-size:11px;fill:var(--ab-muted)">${esc(unit)}</text>
      <text x="20" y="116" text-anchor="middle" style="font-size:9px;fill:var(--ab-faint)">${fnum(m.min)}</text><text x="180" y="116" text-anchor="middle" style="font-size:9px;fill:var(--ab-faint)">${fnum(m.max)}</text></svg><div class="ab-sub">${c.tx(m.label)}</div></div>`;
  },
});
