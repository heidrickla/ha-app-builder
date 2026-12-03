/* rows: entity rows with a pill, a switch or a tap action; long lists fold into "N more". */
const ROW_ITEM = { icon: 'str', name: 'str', sub: 'str', state: 'str', toggle: 'str', action: 'act', tone: TONES };

defineWidget('rows', {
  skeleton: 'rows',
  fields: { items: { list: ROW_ITEM, req: ['icon', 'name'], what: 'rows' }, limit: 'num', empty: 'str' },
  req: ['items'],
  itemEntity: {
    items: (it, H) => {
      const d = domainOf(it.entity_id), act = defaultAction(it, H), tg = TOGGLE_DOMAINS.includes(d) && act && !it.unavailable;
      const base = { name: lit(it.name), icon: entityIcon(d, it.device_class), state: lit(stateText(it)) };
      if (tg) { base.toggle = H.key(it.entity_id); base.action = act; delete base.state; } else if (act) base.action = act;
      return base;
    },
  },
  check: m => (m.limit !== undefined && (m.limit < 2 || m.limit > 20) ? 'field "limit": must be 2 to 20. Use a number from 2 to 20.' : null),
  draw(m, c) {
    const items = m.items.filter(r => c.cond(r.show));
    return `<div class="ab-rows">${c.list(items, m, 'row', r => {
      const unav = !!(r._ent && r._ent.unavailable);
      const hasT = !!r.toggle, on = hasT ? !!c.st[r.toggle] : null;
      const col = unav ? 'var(--ab-faint)' : r.tone ? TONE[r.tone] : on ? 'var(--ab-amber)' : 'var(--ab-icon)';
      const label = c.interp(r.name);
      const right = unav ? '<span class="ab-pill">Unavailable</span>'
        : hasT ? `<button class="ab-switch ${on ? 'ab-on' : ''}" role="switch" aria-checked="${on}" aria-label="${esc(label)}" data-h="${c.h(el => { if (!c.isBound(r.toggle)) c.scope.setLocal(r.toggle, !on); c.run(r.action, { entity: r.entity, label, el }); c.scope.invalidate(); })}"></button>`
          : r.state ? `<span class="ab-pill ${r.tone || ''}">${c.tx(r.state)}</span>` : '';
      const mid = `<span class="ab-hicon ab-sm" style="--c:${col}">${ic(r.icon, 'sm')}</span><span class="ab-grow"><span class="ab-hname" style="display:block">${c.tx(r.name)}</span>${r.sub ? `<span class="ab-sub">${c.tx(r.sub)}</span>` : ''}</span>`;
      return !hasT && r.action && !unav ? `<button class="ab-row" data-h="${c.A(r.action, { entity: r.entity, label })}">${mid}${right}</button>` : `<div class="ab-row${unav ? ' ab-unavail' : ''}">${mid}${right}</div>`;
    })}</div>`;
  },
});
