/* checklist: a to-do list over a state array; a todo entity supplies, adds, ticks and clears items. */
defineWidget('checklist', {
  skeleton: 'rows',
  fields: {
    bind: 'key',
    add: { obj: { placeholder: 'str', action: 'act' }, req: ['placeholder'] },
    clear: { obj: { label: 'str', action: 'act' }, req: ['label'] },
    toggle_action: 'act',
  },
  req: ['bind'],
  entity: (it, H) => {
    const id = it.entity_id;
    const r = H.remote(`todo:${id}`, async () => {
      const res = await callApi('todo', 'get_items', {}, { entity_id: id }, { returnResponse: true });
      return ((res.response || {})[id] || {}).items || [];
    }, id);
    if (r === LOADING) return {};
    if (r instanceof HaError) return { _error: `field "entity": could not read the list: ${r.message}` };
    const key = H.value(id, 'items', r.map(x => ({ text: x.summary, done: x.status === 'completed', uid: x.uid })));
    const ok = svc => H.callOk(svc);
    return {
      bind: key, _todo: id, _todoKey: `todo:${id}`,
      add: ok('todo.add_item') ? { placeholder: 'Add an item', action: { call: 'todo.add_item', target: id, data: { item: '$input' } } } : undefined,
      clear: ok('todo.remove_completed_items') ? { label: 'Clear done', action: { call: 'todo.remove_completed_items', target: id } } : undefined,
    };
  },
  draw(m, c) {
    const items = c.st[m.bind];
    if (!Array.isArray(items)) throw new Error(`"${m.bind}" must hold a list of {text, done}`);
    const done = items.filter(i => i.done).length, fid = `ck-${c.path}`;
    const todo = m._todo, bound = c.isBound(m.bind);
    const refresh = p => { if (todo && p && p.then) p.then(() => c.scope.refreshRemote(m._todoKey)); };
    return `<div class="ab-rows">
      ${m.add ? `<form class="ab-row" data-sub="${c.h(f => { const inp = f.querySelector('input'), t = inp.value.trim(); if (!t) return; if (!bound) items.push({ text: t, done: false }); refresh(c.run(m.add.action, { input: t, entity: todo })); c.scope.invalidate(); })}" style="gap:8px"><input class="ab-input ab-grow" data-k="${esc(fid)}" placeholder="${c.tx(m.add.placeholder)}" aria-label="${c.tx(m.add.placeholder)}" autocomplete="off"><button class="ab-btn ab-primary ab-sm" type="submit">Add</button></form>` : ''}
      ${items.length ? items.map(it => `<div class="ab-row"><button class="ab-check ${it.done ? 'ab-on' : ''}" role="checkbox" aria-checked="${!!it.done}" aria-label="${esc(it.text)}" data-h="${c.h(() => {
        if (todo) refresh(c.run({ call: 'todo.update_item', target: todo, data: { item: it.uid || it.text, status: it.done ? 'needs_action' : 'completed' } }, { entity: todo }));
        else { it.done = !it.done; c.run(m.toggle_action, { item: it.text }); }
        c.scope.invalidate();
      })}">${it.done ? ic('check', 'sm') : ''}</button><span class="ab-grow ${it.done ? 'ab-done-text' : ''}">${esc(it.text)}</span></div>`).join('') : '<div class="ab-row ab-sub">Nothing on the list</div>'}
      ${m.clear && done ? `<div class="ab-row"><button class="ab-btn ab-sm" data-h="${c.h(() => { if (!bound) c.scope.setLocal(m.bind, items.filter(i => !i.done)); refresh(c.run(m.clear.action, { entity: todo })); c.scope.invalidate(); })}">${c.tx(m.clear.label)} (${done})</button></div>` : ''}</div>`;
  },
});
