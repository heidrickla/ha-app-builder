/* text: a muted paragraph. */
defineWidget('text', {
  skeleton: 'lines',
  fields: { text: 'str' },
  req: ['text'],
  draw: (m, c) => `<p class="ab-sub" style="margin:0">${c.tx(m.text)}</p>`,
});
