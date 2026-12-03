/* bars: horizontal bars with a value, a sort and a tone that turns yellow and red as a level falls. */
defineWidget('bars', {
  skeleton: 'rows',
  fields: {
    items: { list: { label: 'str', value: 'val', max: 'num', unit: 'str', sub: 'str', tone: ['auto', ...TONES] }, req: ['label', 'value', 'max'], what: 'bars' },
    sort: ['asc', 'desc'], warn_below: 'num', error_below: 'num', limit: 'num', empty: 'str',
  },
  req: ['items'],
  itemEntity: { items: it => levelItem(it) },
  check: m => (m.limit !== undefined && (m.limit < 2 || m.limit > 20) ? 'field "limit": must be 2 to 20. Use a number from 2 to 20.' : null),
  draw(m, c) {
    const items = m.items.filter(b => c.cond(b.show)).map(b => ({ ...b, v: N(c.val(b.value)) }));
    if (m.sort) items.sort((a, b) => (m.sort === 'asc' ? a.v - b.v : b.v - a.v));
    return `<div class="ab-barlist">${c.list(items, m, 'barrow', b => {
      const unav = !!(b._ent && b._ent.unavailable);
      const f = clamp(b.v / b.max, 0, 1);
      const lvl = b.tone === 'auto' ? (m.error_below !== undefined || m.warn_below !== undefined ? (b.v < (m.error_below ?? -Infinity) ? 'error' : b.v < (m.warn_below ?? -Infinity) ? 'warn' : 'ok') : (f < 0.25 ? 'error' : f < 0.5 ? 'warn' : 'ok')) : null;
      const col = unav ? 'var(--ab-faint)' : lvl ? TONE[lvl] : b.tone ? TONE[b.tone] : 'var(--ab-accent)';
      const shown = unav ? 'Unavailable' : `${fnum(b.v)}${b.unit ? ` ${b.unit}` : ''}`;
      return `<div class="${unav ? 'ab-unavail' : ''}"><div class="ab-lab"><span class="ab-grow">${c.tx(b.label)}${b.sub ? `<span class="ab-sub" style="display:block">${c.tx(b.sub)}</span>` : ''}</span><b style="${lvl === 'error' && !unav ? 'color:var(--ab-bad-ink)' : ''}">${esc(shown)}</b></div><div class="ab-bar" role="meter" aria-valuemin="0" aria-valuemax="${b.max}" aria-valuenow="${unav ? 0 : b.v}" aria-label="${esc(c.interp(b.label))}" style="--c:${col}"><i style="width:${unav ? 0 : (f * 100).toFixed(1)}%"></i></div></div>`;
    })}</div>`;
  },
});
