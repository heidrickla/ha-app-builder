/* picker: pick one option at random. */
defineWidget('picker', {
  skeleton: 'lines',
  fields: { label: 'str', options: { arr: 'str', min: 2 } },
  req: ['label', 'options'],
  draw(m, c) {
    const on = c.ui.pick;
    return `<div class="ab-pick" aria-live="polite">${m.options.map((o, i) => `<span class="${on === i ? 'ab-on' : ''}" ${on === i ? 'aria-current="true"' : ''}>${esc(o)}</span>`).join('')}</div><div class="ab-btnrow"><button class="ab-btn ab-primary ab-sm" data-h="${c.H(() => { c.ui.pick = Math.floor(Math.random() * m.options.length); })}">${ic('dice', 'sm')}${c.tx(m.label)}</button></div>`;
  },
});
