/* heatmap: a grid shaded by value, such as use by hour and weekday. */
defineWidget('heatmap', {
  skeleton: 'block',
  fields: { rows: { arr: 'str', min: 1 }, columns: { arr: 'str', min: 1 }, values: { arr: { arr: 'num' } }, unit: 'str' },
  req: ['rows', 'columns', 'values', 'unit'],
  entity: (it, H) => {
    const id = it.entity_id;
    const r = H.remote(`heat:${id}`, () => historyApi(id, { span: 'week', every: '1h' }), id);
    if (r === LOADING) return {};
    if (r instanceof HaError) return { _error: `field "entity": the history is not available: ${r.message}` };
    const days = [], names = [];
    const grid = new Map();
    for (const p of r.points) {
      if (p.v === null || p.v === undefined) continue;
      const parts = zonedParts(p.t), dayKey = `${parts.y}-${parts.mo}-${parts.d}`;
      if (!days.includes(dayKey)) { days.push(dayKey); names.push(fmtDate(p.t, { weekday: 'short' })); }
      grid.set(`${dayKey}|${parts.h}`, p.v);
    }
    const hours = Array.from({ length: 24 }, (_, h) => String(h).padStart(2, '0'));
    return { rows: names, columns: hours, values: days.map(d => hours.map((_, h) => grid.get(`${d}|${h}`) ?? 0)), unit: lit(it.unit || '') };
  },
  check: m => (m.values.length !== m.rows.length || m.values.some(r => r.length !== m.columns.length) ? 'field "values": needs one array per row with one number per column. Make the sizes match rows and columns.' : null),
  draw(m, c) {
    const flat = m.values.flat(), lo = Math.min(...flat), hi = Math.max(...flat), span = hi - lo || 1;
    const every = Math.max(1, Math.ceil(m.columns.length / 8));
    const unit = c.interp(m.unit);
    return `<div><div class="ab-heat" role="table" aria-label="Heat map" style="grid-template-columns:auto repeat(${m.columns.length},minmax(8px,1fr))"><span></span>${m.columns.map((x, i) => `<span class="ab-cl">${i % every === 0 ? esc(x) : ''}</span>`).join('')}
      ${m.rows.map((r, ri) => `<span class="ab-rl">${esc(r)}</span>${m.values[ri].map((v, ci) => `<i tabindex="0" data-tip="${esc(`${r} ${m.columns[ci]}: ${fnum(v)} ${unit}`)}" style="background:color-mix(in srgb,var(--ab-accent) ${Math.round(10 + 90 * (v - lo) / span)}%,var(--ab-chip))"></i>`).join('')}`).join('')}</div>
      <div class="ab-heatkey">${esc(fnum(lo))}<i></i>${esc(fnum(hi))} ${esc(unit)}</div></div>`;
  },
});
