/* rings: one to four progress rings. */
defineWidget('rings', {
  skeleton: 'block',
  fields: { items: { list: { label: 'str', value: 'val', max: 'num', unit: 'str', sub: 'str', tone: TONES }, req: ['label', 'value', 'max'], min: 1, max: 4, what: 'rings' } },
  req: ['items'],
  itemEntity: { items: it => levelItem(it) },
  draw(m, c) {
    return `<div class="ab-ringset">${m.items.filter(r => c.cond(r.show)).map(r => {
      const unav = !!(r._ent && r._ent.unavailable);
      const v = N(c.val(r.value)), f = clamp(v / r.max, 0, 1), col = r.tone === 'auto' ? (f < 0.25 ? 'var(--ab-bad)' : f < 0.5 ? 'var(--ab-warn)' : 'var(--ab-ok)') : r.tone ? TONE[r.tone] : 'var(--ab-accent)';
      const big = unav ? '<tspan style="font-size:11px;fill:var(--ab-muted)">Unavailable</tspan>' : r.unit ? `${fnum(v, 1)}<tspan style="font-size:11px;fill:var(--ab-muted)"> ${esc(c.interp(r.unit))}</tspan>` : `${Math.round(f * 100)}<tspan style="font-size:12px;fill:var(--ab-muted)">%</tspan>`;
      return `<div class="ab-ring ${unav ? 'ab-unavail' : ''}"><svg viewBox="0 0 110 110" role="img" aria-label="${esc(unav ? `${c.interp(r.label)} unavailable` : `${c.interp(r.label)} ${Math.round(f * 100)}%`)}"><circle cx="55" cy="55" r="44" fill="none" stroke="var(--ab-chip)" stroke-width="9"/>
        ${f > 0 && !unav ? `<circle cx="55" cy="55" r="44" fill="none" stroke="${col}" stroke-width="9" stroke-linecap="round" pathLength="100" stroke-dasharray="${(f * 100).toFixed(2)} 100" transform="rotate(-90 55 55)"${c.reduced ? '' : ' style="transition:stroke-dasharray .6s"'}/>` : ''}
        <text x="55" y="62" text-anchor="middle" style="font-size:22px;font-weight:300;fill:var(--ab-fg)">${big}</text></svg><b>${c.tx(r.label)}</b>${r.sub ? `<span>${c.tx(r.sub)}</span>` : ''}</div>`;
    }).join('')}</div>`;
  },
});
