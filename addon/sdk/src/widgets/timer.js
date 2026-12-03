/* timer: a countdown with start and cancel, as a ring-less bar or a shrinking bar; a timer entity supplies the time left. */
defineWidget('timer', {
  skeleton: 'lines',
  fields: { label: 'str', bind: 'key', seconds: 'num', style: ['bar', 'ring'], start: 'act', cancel: 'act' },
  req: ['label', 'bind', 'seconds'],
  entity: (it, H) => {
    const id = it.entity_id, a = it.attributes || {};
    return {
      label: lit(it.name), bind: H.key(id, null, null, 'timerLeft'), seconds: parseDuration(a.duration) || 60,
      start: H.callOk('timer.start') ? { call: 'timer.start', target: id } : undefined, cancel: H.callOk('timer.cancel') ? { call: 'timer.cancel', target: id } : undefined,
      _running: it.state === 'active',
    };
  },
  draw(m, c) {
    const left = N(c.st[m.bind]), bound = c.isBound(m.bind), u = c.ui;
    if (bound) u.run = !!m._running;
    else if (u.run === undefined) u.run = left > 0 && left < m.seconds;
    const run = !!u.run, fr = clamp(left / m.seconds, 0, 1), label = c.interp(m.label);
    c.ticker(() => {
      if (!u.run) return false;
      if (bound) return true;
      const nv = Math.max(0, N(c.scope.local[m.bind]) - 1);
      c.scope.setLocal(m.bind, nv);
      if (nv === 0) { u.run = false; toastApi(`${label} finished.`); }
      return true;
    });
    const text = left > 0 ? mmss(left) : 'Done';
    const head = m.style === 'bar'
      ? `<div class="ab-tbar" role="timer" aria-label="${esc(`${label}: ${left > 0 ? mmss(left) : 'done'}`)}" style="--c:${left <= 0 ? 'var(--ab-ok)' : fr < 0.1 ? 'var(--ab-bad)' : fr < 0.25 ? 'var(--ab-warn-ink)' : 'var(--ab-accent)'}"><div class="ab-tbc"><span>${c.tx(m.label)}</span><b>${text}</b></div><div class="ab-tbc ab-tbf" aria-hidden="true" style="clip-path:inset(0 ${(100 - (left > 0 ? fr : 1) * 100).toFixed(1)}% 0 0)"><span>${c.tx(m.label)}</span><b>${text}</b></div></div>`
      : `<div class="ab-t"><span>${c.tx(m.label)}</span><b role="timer" aria-label="${esc(`${label}: ${text}`)}">${text}</b></div><div class="ab-bar" style="--c:${left > 0 ? 'var(--ab-accent)' : 'var(--ab-ok)'}"><i style="width:${(100 * (1 - left / m.seconds)).toFixed(1)}%"></i></div>`;
    const ex = { entity: m.entity, label };
    const btn = run
      ? `<button class="ab-btn ab-sm ab-danger" ${m.cancel || !bound ? '' : 'disabled'} data-h="${c.h(el => { u.run = false; if (!bound) c.scope.setLocal(m.bind, m.seconds); c.run(m.cancel, { ...ex, el }); c.scope.invalidate(); })}">${ic('x', 'sm')}Cancel</button>`
      : `<button class="ab-btn ab-sm ab-primary" ${m.start || !bound ? '' : 'disabled'} data-h="${c.h(el => { if (!bound) { if (N(c.st[m.bind]) <= 0 || N(c.st[m.bind]) >= m.seconds) c.scope.setLocal(m.bind, m.seconds); u.run = true; } c.run(m.start, { ...ex, el }); c.scope.invalidate(); })}">${ic('play', 'sm')}Start ${mmss(m.seconds)}</button>`;
    return `<div class="ab-timerw">${head}<div class="ab-btnrow">${btn}</div></div>`;
  },
});
