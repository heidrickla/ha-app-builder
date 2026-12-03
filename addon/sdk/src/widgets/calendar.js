/* calendar: a day timeline with a now line, a week of day columns that folds into a list when narrow, and a list; one colour per calendar. */
defineWidget('calendar', {
  skeleton: 'block',
  fields: {
    calendars: { list: { id: 'str', label: 'str', color: COLOR_NAMES, icon: 'str' }, req: ['id', 'label'], noEntity: true, min: 1, max: 8, what: 'calendars' },
    events: { list: { title: 'str', calendar: 'str', day: 'num', start: 'str', end: 'str', all_day: 'bool', sub: 'str' }, req: ['title', 'calendar'], noEntity: false, what: 'events' },
    view: ['day', 'week', 'list'], now: 'str', next: 'bool',
  },
  req: ['calendars', 'events'],
  check: m => {
    const ids = new Set(m.calendars.map(x => x.id));
    for (let i = 0; i < m.events.length; i++) {
      const e = m.events[i];
      if (!ids.has(e.calendar)) return `field "events[${i}].calendar": "${e.calendar}" is not a calendar id. Use one of ${[...ids].join(', ')}.`;
      if (e.day !== undefined && (e.day < 0 || e.day > 45 || !Number.isInteger(e.day))) return `field "events[${i}].day": must be a whole number from 0 to 45.`;
      if (!e.all_day && !Number.isFinite(mins(e.start))) return `field "events[${i}].start": a timed event needs start as HH:MM. Add start, or set all_day.`;
      if (e.all_day && e.start !== undefined) return `field "events[${i}].start": an all-day event takes no start. Remove it.`;
      if (e.end !== undefined && !Number.isFinite(mins(e.end))) return `field "events[${i}].end": must be HH:MM.`;
    }
    if (m.now !== undefined && !Number.isFinite(mins(m.now))) return 'field "now": must be HH:MM.';
    return null;
  },
  draw(m, c) {
    const view = c.ui.view || m.view || 'day', now = nowMins(m.now);
    const cals = Object.fromEntries(m.calendars.map((x, i) => [x.id, { ...x, color: x.color ? NAMED_C[x.color] : serC(i) }]));
    const evs = m.events.filter(e => c.cond(e.show)).map(e => {
      const day = e.day || 0, all = e.all_day === true, s = all ? 0 : mins(e.start), en = all ? (e.end ? mins(e.end) : 1440) : e.end ? mins(e.end) : s + 60;
      const fin = day === 0 && en <= now, live = day === 0 && !all && s <= now && now < en;
      return { ...e, day, all, s, e: en, fin, live, cal: cals[e.calendar], title: c.interp(e.title), sub: e.sub ? c.interp(e.sub) : '' };
    }).sort((p, q) => p.day - q.day || p.s - q.s);
    const span = e => (e.all ? 'All day' : `${hhmm(e.s)} to ${hhmm(e.e)}`);
    const rel = e => {
      if (e.day === 0) {
        if (e.all) return e.fin ? 'Done' : 'Today';
        if (e.fin) return 'Finished';
        if (e.live) return `${durText(e.e - now)} left`;
        return e.s - now < 360 ? `In ${durText(e.s - now)}` : `At ${hhmm(e.s)}`;
      }
      return e.day === 1 ? (e.all ? 'Tomorrow' : `Tomorrow ${hhmm(e.s)}`) : `In ${e.day} days${e.all ? '' : `, ${hhmm(e.s)}`}`;
    };
    const prog = e => (e.live ? `<div class="ab-bar" style="--c:${e.cal.color};height:4px;margin-top:5px"><i style="width:${(100 * (now - e.s) / (e.e - e.s)).toFixed(0)}%"></i></div>` : '');
    const tip = e => esc(`${e.title}, ${c.interp(e.cal.label)}, ${dayName(e.day)} ${span(e)}${e.sub ? `, ${e.sub}` : ''}`);
    const legend = m.calendars.length > 1 ? `<div class="ab-legend">${m.calendars.map(x => `<span class="ab-lg"><i style="background:${cals[x.id].color}"></i>${c.tx(x.label)}</span>`).join('')}</div>` : '';
    const nexts = m.next ? `<div class="ab-nexts">${m.calendars.map(x => {
      const e = evs.find(y => y.calendar === x.id && !y.fin);
      return `<div class="ab-nx"><span class="ab-hicon ab-sm" style="--c:${cals[x.id].color}">${ic(x.icon || 'cal', 'sm')}</span><span class="ab-grow"><span class="ab-hname" style="display:block">${c.tx(x.label)}</span><span class="ab-sub">${e ? `${esc(e.title)}, ${esc(rel(e).toLowerCase())}` : 'Nothing coming up'}</span></span></div>`;
    }).join('')}</div>` : '';
    const seg = `<span class="ab-seg" role="group" aria-label="Calendar view">${[['day', 'Day'], ['week', 'Week'], ['list', 'List']].map(([v, l]) => `<button type="button" class="${view === v ? 'ab-on' : ''}" aria-pressed="${view === v}" data-h="${c.H(() => { c.ui.view = v; })}">${l}</button>`).join('')}</span>`;
    const row = e => `<div class="ab-ev ${e.live ? 'ab-live' : ''}" style="--c:${e.cal.color}" tabindex="0" data-tip="${tip(e)}"><span class="ab-evt">${esc(e.title)}</span><span class="ab-evm">${esc(span(e))}${e.sub ? ` · ${esc(e.sub)}` : ''}</span><span class="ab-evr">${esc(rel(e))}</span>${prog(e)}</div>`;
    let body;
    if (view === 'day') {
      const today = evs.filter(e => e.day === 0), timed = today.filter(e => !e.all), allday = today.filter(e => e.all);
      const lo = Math.max(0, Math.floor(Math.min(now - 60, ...timed.map(e => e.s)) / 60)), hi = Math.min(24, Math.ceil(Math.max(now + 60, ...timed.map(e => e.e)) / 60));
      const h0 = Math.min(lo, Math.max(0, hi - 6)), h1 = Math.max(hi, h0 + 6), PX = 40, height = (h1 - h0) * PX;
      const lanes = [];
      for (const e of timed) { let l = lanes.findIndex(end => end <= e.s); if (l < 0) { l = lanes.length; lanes.push(0); } lanes[l] = e.e; e.lane = l; }
      for (const e of timed) { const peers = timed.filter(o => o.s < e.e && e.s < o.e); e.n = Math.max(...peers.map(o => o.lane)) + 1; }
      const grid = Array.from({ length: h1 - h0 + 1 }, (_, i) => `<div class="ab-hl" style="top:${i * PX}px"><span>${String((h0 + i) % 24).padStart(2, '0')}:00</span></div>`).join('');
      const blocks = timed.map(e => {
        const top = (e.s / 60 - h0) * PX, h = Math.max(26, (e.e - e.s) / 60 * PX - 2);
        return `<div class="ab-eb ${e.fin ? 'ab-fin' : ''} ${e.live ? 'ab-live' : ''}" style="--c:${e.cal.color};top:${top.toFixed(1)}px;height:${h.toFixed(1)}px;left:calc(${(100 * e.lane / e.n).toFixed(2)}% + 2px);width:calc(${(100 / e.n).toFixed(2)}% - 4px)" tabindex="0" data-tip="${tip(e)}"><span class="ab-evt">${esc(e.title)}</span>${h > 40 ? `<span class="ab-evm">${esc(span(e))} · ${esc(rel(e))}</span>` : ''}${e.live ? `<i class="ab-eprog" style="width:${(100 * (now - e.s) / (e.e - e.s)).toFixed(0)}%"></i>` : ''}</div>`;
      }).join('');
      const nowLine = now >= h0 * 60 && now <= h1 * 60 ? `<div class="ab-nowl" style="top:${((now / 60 - h0) * PX).toFixed(1)}px"><span>${hhmm(now)}</span></div>` : '';
      body = `${allday.length ? `<div class="ab-alld">${allday.map(e => `<span class="ab-adc ${e.fin ? 'ab-fin' : ''}" style="--c:${e.cal.color}" data-tip="${tip(e)}" tabindex="0">${esc(e.title)}</span>`).join('')}</div>` : ''}
        ${timed.length ? `<div class="ab-tl" style="height:${height}px">${grid}<div class="ab-tlc">${blocks}</div>${nowLine}</div>` : '<div class="ab-sub" style="padding:8px 0">Nothing planned for the rest of today.</div>'}`;
    } else {
      const show = evs.filter(e => !e.fin), byDay = new Map();
      for (const e of show) byDay.set(e.day, [...(byDay.get(e.day) || []), e]);
      const list = [...byDay].map(([d, es]) => `<div class="ab-dg"><div class="ab-dh">${esc(dayName(d))}</div>${es.map(row).join('')}</div>`).join('') || '<div class="ab-sub">Nothing coming up.</div>';
      if (view === 'list') body = `<div class="ab-cl">${list}</div>`;
      else {
        const cols = Array.from({ length: 7 }, (_, d) => {
          const es = show.filter(e => e.day === d);
          return `<div class="ab-wc ${d === 0 ? 'ab-today' : ''}"><div class="ab-wh"><span>${esc(dayFmt(d, { weekday: 'short' }))}</span><b>${dayDate(d).getUTCDate()}</b></div>${es.length ? es.map(row).join('') : '<span class="ab-faint">None</span>'}</div>`;
        }).join('');
        body = `<div class="ab-weekwrap"><div class="ab-week">${cols}</div><div class="ab-cl ab-weeklist">${list}</div></div>`;
      }
    }
    return `<div class="ab-cal">${nexts}<div class="ab-calhead">${legend}${seg}</div>${body}</div>`;
  },
});
