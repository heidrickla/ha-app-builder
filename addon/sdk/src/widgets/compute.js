/* compute: live formulas over number inputs, such as a tip calculator. */
defineWidget('compute', {
  skeleton: 'lines',
  fields: {
    inputs: { list: { label: 'str', bind: 'key', unit: 'str', step: 'num' }, req: ['label', 'bind'], noEntity: true, what: 'inputs' },
    outputs: { list: { label: 'str', expr: 'str', unit: 'str', digits: 'num' }, req: ['label', 'expr'], noEntity: true, what: 'outputs' },
  },
  req: ['inputs', 'outputs'],
  bindFields: [],
  draw(m, c) {
    return `<div class="ab-compute"><div class="ab-ins">${m.inputs.map((inp, i) => {
      const fid = `cp-${c.path}-${i}`;
      return `<label>${c.tx(inp.label)}${inp.unit ? ` (${esc(inp.unit)})` : ''}<input class="ab-input" type="number" inputmode="decimal" step="${inp.step ?? 'any'}" data-k="${esc(fid)}" value="${esc(c.st[inp.bind] === undefined || Number.isNaN(c.st[inp.bind]) ? '' : c.st[inp.bind])}" data-in="${c.H(el => { c.scope.setLocal(inp.bind, el.value === '' ? NaN : +el.value); })}"></label>`;
    }).join('')}</div>
      <div class="ab-outs" aria-live="polite">${m.outputs.map(o => { const v = evalExpr(o.expr, c.st); return `<div><b>${Number.isFinite(v) ? esc(new Intl.NumberFormat(numberLocale(), { minimumFractionDigits: o.digits ?? 0, maximumFractionDigits: o.digits ?? 2 }).format(v)) : '–'}${o.unit ? ` <small style="font-size:13px;color:var(--ab-muted)">${esc(o.unit)}</small>` : ''}</b><span>${c.tx(o.label)}</span></div>`; }).join('')}</div></div>`;
  },
});
