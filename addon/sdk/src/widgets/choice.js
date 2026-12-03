/* choice: segmented buttons over a set of values. */
defineWidget('choice', {
  skeleton: 'lines',
  fields: { label: 'str', bind: 'key', options: { list: { value: 'val', label: 'str' }, req: ['value', 'label'], min: 1, what: 'options' }, action: 'act' },
  req: ['bind', 'options'],
  entity: (it, H) => {
    const d = domainOf(it.entity_id), a = it.attributes || {}, id = it.entity_id;
    const k = H.key(id);
    const opts = d === 'climate' ? a.hvac_modes : a.options;
    const svc = d === 'climate' ? 'climate.set_hvac_mode' : `${d}.select_option`, field = d === 'climate' ? 'hvac_mode' : 'option';
    return { label: lit(it.name), bind: k, options: (opts || []).map(o => ({ value: o, label: lit(prettify(o)) })), action: H.callOk(svc) ? { call: svc, target: id, data: { [field]: `$${k}` } } : undefined };
  },
  draw(m, c) {
    const unav = !!(m._ent && m._ent.unavailable);
    return `<div class="ab-choice ${unav ? 'ab-unavail' : ''}" role="group" ${m.label ? `aria-label="${esc(c.interp(m.label))}"` : ''}>${m.label ? `<span class="ab-lbl">${c.tx(m.label)}</span>` : ''}${m.options.map(o => `<button class="ab-opt-b ${c.st[m.bind] === o.value ? 'ab-on' : ''}" aria-pressed="${c.st[m.bind] === o.value}" ${unav ? 'disabled' : ''} data-h="${c.h(el => c.change(m.bind, o.value, m.action, { entity: m.entity, label: c.interp(m.label || '') }, el))}">${c.tx(o.label)}</button>`).join('')}</div>`;
  },
});
