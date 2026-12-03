/* slider: acts on release. */
defineWidget('slider', {
  skeleton: 'lines',
  fields: { label: 'str', bind: 'key', min: 'num', max: 'num', step: 'num', unit: 'str', action: 'act' },
  extra: { live: 'bool' },
  req: ['label', 'bind', 'min', 'max', 'step'],
  entity: (it, H) => controlEntity(it, H, 'slider'),
  draw(m, c) {
    const id = `sl-${c.path}`;
    return sliderControl(c, m, id, { entity: m.entity, name: c.interp(m.label), unavailable: !!(m._ent && m._ent.unavailable) });
  },
});
