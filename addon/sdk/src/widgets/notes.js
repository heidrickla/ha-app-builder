/* notes: a text area kept in a local key. */
defineWidget('notes', {
  skeleton: 'block',
  fields: { bind: 'key', placeholder: 'str' },
  req: ['bind', 'placeholder'],
  draw: (m, c) => `<textarea class="ab-input" rows="5" data-k="${esc(`nt-${c.path}`)}" placeholder="${c.tx(m.placeholder)}" aria-label="${c.tx(m.placeholder)}" data-in="${c.h(el => { c.scope.setLocal(m.bind, el.value); })}">${esc(show1(c.st[m.bind]))}</textarea>`,
});
