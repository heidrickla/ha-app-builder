/* stats: big numbers in a row. */
defineWidget('stats', {
  skeleton: 'lines',
  fields: { items: { list: { label: 'str', value: 'val', unit: 'str' }, req: ['label', 'value'], what: 'numbers' } },
  req: ['items'],
  itemEntity: {
    items: it => {
      const n = parseFloat(it.state), num = Number.isFinite(n) && /^-?[\d.]+$/.test(String(it.state).trim());
      return { label: lit(it.name), value: it.unavailable ? lit('Unavailable') : num ? n : lit(prettify(it.state)), unit: num ? lit(it.unit) : undefined };
    },
  },
  draw(m, c) {
    return `<div class="ab-statgrid">${m.items.filter(s => c.cond(s.show)).map(s => {
      const unav = !!(s._ent && s._ent.unavailable);
      return `<div class="${unav ? 'ab-unavail' : ''}"><b>${esc(show1(c.val(s.value)))}${s.unit && !unav ? `<small>${c.tx(s.unit)}</small>` : ''}</b><span>${c.tx(s.label)}</span></div>`;
    }).join('')}</div>`;
  },
});
