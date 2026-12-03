/* agenda: a timeline or log; with a calendar entity it lists the next 24 hours. */
const AGENDA_ITEM = { time: 'str', title: 'str', sub: 'str', icon: 'str' };

defineWidget('agenda', {
  skeleton: 'rows',
  fields: { items: { list: AGENDA_ITEM, req: ['time', 'title'], what: 'entries' } },
  req: ['items'],
  entity: (it, H) => {
    const start = new Date(), end = new Date(start.getTime() + 864e5);
    const r = H.remote(`events:${it.entity_id}`, async () => {
      const res = await callApi('calendar', 'get_events', { start_date_time: start.toISOString(), end_date_time: end.toISOString() }, { entity_id: it.entity_id }, { returnResponse: true });
      return ((res.response || {})[it.entity_id] || {}).events || [];
    }, it.entity_id);
    if (r === LOADING) return {};
    if (r instanceof HaError) return { _error: `field "entity": could not read events: ${r.message}` };
    const items = r.map(e => {
      const s = e.start ? new Date(e.start) : null, allDay = e.start && !String(e.start).includes('T');
      return { time: lit(allDay || !s || Number.isNaN(s.getTime()) ? 'All day' : fmtTime(s)), title: lit(e.summary || 'Event'), sub: e.location ? lit(e.location) : undefined, icon: 'cal' };
    });
    return { items };
  },
  draw(m, c) {
    if (!m.items.length) return `<div class="ab-sub">${'Nothing planned.'}</div>`;
    return `<div class="ab-agenda">${m.items.filter(i => c.cond(i.show)).map(i => `<div class="ab-it"><span class="ab-mono">${c.tx(i.time)}</span><span class="ab-hicon ab-sm" style="--c:var(--ab-accent)">${ic(i.icon || 'dot', 'sm')}</span><span><span class="ab-hname" style="display:block;white-space:normal">${c.tx(i.title)}</span>${i.sub ? `<span class="ab-sub">${c.tx(i.sub)}</span>` : ''}</span></div>`).join('')}</div>`;
  },
});
