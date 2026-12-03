/* countdown: days left to each date. */
defineWidget('countdown', {
  skeleton: 'lines',
  fields: { bind: 'key', add: 'bool' },
  req: ['bind'],
  draw(m, c) {
    const items = c.st[m.bind];
    if (!Array.isArray(items)) throw new Error(`"${m.bind}" must hold a list of {name, date}`);
    const p = zonedParts(new Date()), todayMs = Date.UTC(p.y, p.mo - 1, p.d);
    const days = d => Math.round((Date.parse(`${d}T00:00:00Z`) - todayMs) / 864e5);
    const sorted = [...items].sort((a, b) => days(a.date) - days(b.date));
    const fid = `cd-${c.path}`;
    return `<div class="ab-cds">${sorted.map(i => { const d = days(i.date); return `<div><b>${d < 0 ? 'Done' : d}</b><span>${d < 0 ? '' : d === 1 ? 'day to ' : 'days to '}${esc(i.name)}</span></div>`; }).join('')}</div>
      ${m.add ? `<form class="ab-form" data-sub="${c.h(f => { const [n, d] = f.querySelectorAll('input'); if (!n.value.trim() || !d.value) return; items.push({ name: n.value.trim(), date: d.value }); c.scope.invalidate(); })}"><label>Name<input class="ab-input" data-k="${esc(fid)}-n" autocomplete="off"></label><label>Date<input class="ab-input" type="date" data-k="${esc(fid)}-d"></label><button class="ab-btn ab-primary ab-sm" type="submit" style="height:36px">Add</button></form>` : ''}`;
  },
});
