/* tally: counters with minus and plus. */
defineWidget('tally', {
  skeleton: 'rows',
  fields: { items: { list: { label: 'str', bind: 'key' }, req: ['label', 'bind'], noEntity: true, what: 'counters' }, action: 'act' },
  req: ['items'],
  bindFields: [],
  draw(m, c) {
    return `<div class="ab-tally">${m.items.map(i => {
      const d = by => c.h(el => { const nv = Math.max(0, N(c.st[i.bind]) + by); c.change(i.bind, nv, m.action, { label: c.interp(i.label) }, el); });
      return `<div class="ab-it"><span class="ab-grow">${c.tx(i.label)}</span><button class="ab-round" aria-label="Less ${esc(c.interp(i.label))}" data-h="${d(-1)}">−</button><b aria-live="polite">${fnum(N(c.st[i.bind]))}</b><button class="ab-round" aria-label="More ${esc(c.interp(i.label))}" data-h="${d(1)}">+</button></div>`;
    }).join('')}</div>`;
  },
});
