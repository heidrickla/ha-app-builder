/* room: one card per room with its readings, a presence line and up to two quick toggles. */
defineWidget('room', {
  skeleton: 'block',
  fields: {
    items: { list: { name: 'str', icon: 'str', temp: 'val', humidity: 'val', lights: 'val', doors: 'val', presence: 'cond', toggles: { list: { icon: 'str', label: 'str', bind: 'key', action: 'act' }, req: ['icon', 'label', 'bind'], noEntity: true, max: 2 }, action: 'act' }, req: ['name'], min: 1, max: 8, what: 'rooms' },
    unit: 'str',
  },
  req: ['items'],
  draw(m, c) {
    const unit = m.unit ? c.interp(m.unit) : ((core.ctx && core.ctx.units && core.ctx.units.temperature) || '°C');
    const num = v => (v === undefined ? null : N(c.val(v)));
    return `<div class="ab-roomgrid">${m.items.filter(r => c.cond(r.show)).map(r => {
      const t = num(r.temp), h = num(r.humidity), li = num(r.lights), dr = num(r.doors), here = r.presence !== undefined && c.cond(r.presence);
      const head = `<span class="ab-hicon" style="--c:${li > 0 ? 'var(--ab-amber)' : 'var(--ab-icon)'}">${ic(r.icon || 'home')}</span><span class="ab-grow"><span class="ab-hname" style="display:block">${c.tx(r.name)}</span>${r.presence !== undefined ? `<span class="ab-hstate">${here ? '<span class="ab-dot ab-ok"></span>Someone is here' : 'Empty'}</span>` : ''}</span>`;
      const chips = [
        t !== null && `<span class="ab-rm" title="Temperature">${ic('thermo', 'sm')}${Number.isFinite(t) ? `${fnum(t, 1)}${esc(unit)}` : '–'}</span>`,
        h !== null && `<span class="ab-rm" title="Humidity">${ic('drop', 'sm')}${Number.isFinite(h) ? `${Math.round(h)}%` : '–'}</span>`,
        li !== null && `<span class="ab-rm ${li > 0 ? 'ab-warm' : ''}" title="Lights">${ic('bulb', 'sm')}${li > 0 ? `${fnum(li)} on` : 'Off'}</span>`,
        dr !== null && `<span class="ab-rm ${dr > 0 ? 'ab-open' : ''}" title="Doors">${ic('door', 'sm')}${dr > 0 ? `${fnum(dr)} open` : 'Closed'}</span>`,
      ].filter(Boolean).join('');
      const toggles = (r.toggles || []).map(tg => { const on = !!c.st[tg.bind]; return `<button class="ab-rtog ${on ? 'ab-on' : ''}" role="switch" aria-checked="${on}" data-h="${c.h(el => c.change(tg.bind, !on, tg.action, { label: c.interp(tg.label) }, el))}">${ic(tg.icon, 'sm')}${c.tx(tg.label)}</button>`; }).join('');
      return `<div class="ab-rcard ${here ? 'ab-here' : ''}">${r.action ? `<button class="ab-rhead" data-h="${c.A(r.action, { label: c.interp(r.name) })}">${head}</button>` : `<div class="ab-rhead">${head}</div>`}
        ${chips ? `<div class="ab-rmets">${chips}</div>` : ''}${toggles ? `<div class="ab-rtogs">${toggles}</div>` : ''}</div>`;
    }).join('')}</div>`;
  },
});
