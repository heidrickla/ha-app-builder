/* stopwatch: start, lap, reset. */
const swText = ms => `${Math.floor(ms / 60000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, '0')}.${Math.floor(ms / 100) % 10}`;
defineWidget('stopwatch', {
  skeleton: 'lines',
  fields: {},
  draw(m, c) {
    const s = c.ui.sw = c.ui.sw || { run: false, t0: 0, acc: 0, laps: [] };
    const el = () => s.acc + (s.run ? performance.now() - s.t0 : 0);
    const sid = `sw-${c.path}`;
    if (s.run) c.fast(() => { const n = c.scope.host.querySelector(`[data-sw="${sid}"]`); if (n) n.textContent = swText(el()); });
    return `<div><div class="ab-sw" role="timer" data-sw="${sid}">${swText(el())}</div><div class="ab-btnrow" style="justify-content:center">
      <button class="ab-btn ab-sm ab-primary" data-h="${c.H(() => { if (s.run) { s.acc = el(); s.run = false; } else { s.t0 = performance.now(); s.run = true; } })}">${s.run ? 'Stop' : 'Start'}</button>
      <button class="ab-btn ab-sm" data-h="${c.H(() => { if (s.run) s.laps.unshift(el()); else Object.assign(s, { acc: 0, laps: [] }); })}">${s.run ? 'Lap' : 'Reset'}</button></div>
      ${s.laps.length ? `<div class="ab-rows" style="margin-top:8px">${s.laps.map((l, i) => `<div class="ab-row"><span class="ab-grow ab-sub">Lap ${s.laps.length - i}</span><span class="ab-mono">${swText(l)}</span></div>`).join('')}</div>` : ''}</div>`;
  },
});
