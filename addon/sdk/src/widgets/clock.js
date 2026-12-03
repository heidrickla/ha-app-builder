/* clock: the live time in the context's time zone. */
defineWidget('clock', {
  skeleton: 'lines',
  fields: { format: ['time', 'datetime'] },
  draw(m, c) {
    const now = new Date();
    c.ticker(() => {
      for (const n of c.scope.host.querySelectorAll('[data-clock]')) {
        const d = new Date();
        n.textContent = n.dataset.clock === 'time' ? fmtTime(d) : fmtDate(d, { weekday: 'long', month: 'long', day: 'numeric' });
      }
      return false;
    });
    return `<div><div class="ab-clockbig" data-clock="time">${esc(fmtTime(now))}</div>${m.format === 'datetime' ? `<div class="ab-sub" data-clock="date">${esc(fmtDate(now, { weekday: 'long', month: 'long', day: 'numeric' }))}</div>` : ''}</div>`;
  },
});
