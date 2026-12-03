/* form: inputs bound to local keys, submitted through an action. */
defineWidget('form', {
  skeleton: 'lines',
  fields: {
    fields: { list: { label: 'str', bind: 'key', kind: ['text', 'number', 'date', 'time', 'select'], options: { arr: 'str' } }, req: ['label', 'bind', 'kind'], noEntity: true, what: 'fields' },
    submit: { obj: { label: 'str', action: 'act' }, req: ['label'] },
  },
  req: ['fields', 'submit'],
  bindFields: [],
  check: m => { const f = m.fields.find(x => x.kind === 'select' && !Array.isArray(x.options)); return f ? `field "fields": the select "${f.label}" needs options. Add a list of options.` : null; },
  draw(m, c) {
    return `<form class="ab-form" data-sub="${c.h(() => { c.run(m.submit.action); c.scope.invalidate(); })}">${m.fields.map((f, i) => {
      const fid = `fm-${c.path}-${i}`;
      const set = c.h(el => { c.scope.setLocal(f.bind, f.kind === 'number' ? +el.value : el.value); });
      const control = f.kind === 'select'
        ? `<select class="ab-input" data-k="${esc(fid)}" data-in="${set}">${f.options.map(o => `<option ${c.st[f.bind] === o ? 'selected' : ''}>${esc(o)}</option>`).join('')}</select>`
        : `<input class="ab-input" data-k="${esc(fid)}" type="${f.kind}" value="${esc(show1(c.st[f.bind]))}" data-in="${set}">`;
      return `<label>${c.tx(f.label)}${control}</label>`;
    }).join('')}<button class="ab-btn ab-primary ab-sm" type="submit" style="height:36px">${c.tx(m.submit.label)}</button></form>`;
  },
});
