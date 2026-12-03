/* buttons: a row of buttons, each running an action. */
defineWidget('buttons', {
  skeleton: 'lines',
  fields: { items: { list: { label: 'str', icon: 'str', action: 'act', style: ['primary', 'plain', 'danger'] }, req: ['label', 'action'], what: 'buttons' } },
  req: ['items'],
  draw(m, c) {
    return `<div class="ab-btnrow">${m.items.filter(b => c.cond(b.show)).map(b => `<button class="ab-btn ab-sm ${b.style === 'primary' ? 'ab-primary' : b.style === 'danger' ? 'ab-danger' : ''}" data-h="${c.A(b.action, { entity: b.entity, label: c.interp(b.label) })}">${b.icon ? ic(b.icon, 'sm') : ''}${c.tx(b.label)}</button>`).join('')}</div>`;
  },
});
