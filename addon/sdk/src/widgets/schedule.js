/* schedule: editable on and off slots with day chips, time fields, a 24-hour strip with draggable handles and the sun's marks. */
const DAYS7 = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'];
const DAY_SHORT = { mon: 'Mon', tue: 'Tue', wed: 'Wed', thu: 'Thu', fri: 'Fri', sat: 'Sat', sun: 'Sun' };
const DAY_SETS = [['every', 'Every day', DAYS7], ['weekdays', 'Weekdays', DAYS7.slice(0, 5)], ['weekend', 'Weekend', DAYS7.slice(5)]];
const SUN_TIME = /^(sunrise|sunset)([+-]\d+)?$/;
const daysKind = days => { const s = new Set(days); const hit = DAY_SETS.find(([, , d]) => d.length === s.size && d.every(x => s.has(x))); return hit ? hit[0] : 'custom'; };
const daysText = days => { const k = daysKind(days); return k === 'custom' ? DAYS7.filter(d => days.includes(d)).map(d => DAY_SHORT[d]).join(', ') : DAY_SETS.find(x => x[0] === k)[1]; };
const sunOf = w => ({ rise: Number.isFinite(mins(w.sunrise)) ? mins(w.sunrise) : 390, set: Number.isFinite(mins(w.sunset)) ? mins(w.sunset) : 1170 });
function schedMin(t, sun) {
  const cl = mins(t);
  if (Number.isFinite(cl)) return cl;
  const mt = SUN_TIME.exec(t);
  return mt ? (mt[1] === 'sunrise' ? sun.rise : sun.set) + (mt[2] ? +mt[2] : 0) : 0;
}
function schedWords(t, sun) {
  const mt = SUN_TIME.exec(t);
  if (!mt) return t;
  return `${mt[1] === 'sunrise' ? 'Sunrise' : 'Sunset'}${mt[2] ? ` ${mt[2][0] === '+' ? 'plus' : 'minus'} ${mt[2].slice(1)} min` : ''} (${hhmm(schedMin(t, sun))})`;
}

function schedStrip(slot, sun, W, idx, hid) {
  const pad = 10, iw = W - 2 * pad, x = mm => pad + (clamp(mm, 0, 1440) / 1440) * iw, a = schedMin(slot.from, sun), b = schedMin(slot.to, sun);
  const bands = a < b ? [[a, b]] : [[a, 1440], [0, b]], col = slot.on ? 'var(--ab-accent)' : 'var(--ab-outline)';
  const night = `<rect x="${x(0)}" y="8" width="${(x(sun.rise) - x(0)).toFixed(1)}" height="26" fill="var(--ab-cool)" opacity=".1"/><rect x="${x(sun.set).toFixed(1)}" y="8" width="${(x(1440) - x(sun.set)).toFixed(1)}" height="26" fill="var(--ab-cool)" opacity=".1"/>`;
  const ticks = [0, 6, 12, 18, 24].map(h => `<line x1="${x(h * 60)}" x2="${x(h * 60)}" y1="8" y2="34" stroke="var(--ab-line)"/><text x="${x(h * 60)}" y="48" text-anchor="${h === 0 ? 'start' : h === 24 ? 'end' : 'middle'}" style="font-size:10px;fill:var(--ab-muted)">${String(h).padStart(2, '0')}</text>`).join('');
  const win = bands.map(([s, e]) => `<rect x="${x(s).toFixed(1)}" y="12" width="${Math.max(2, x(e) - x(s)).toFixed(1)}" height="18" rx="4" fill="${col}" opacity="${slot.on ? 0.9 : 0.5}"/>`).join('');
  const sunMarks = [[sun.rise, 'Sunrise'], [sun.set, 'Sunset']].map(([mm, n]) => `<g data-tip="${n} ${hhmm(mm)}"><line x1="${x(mm)}" x2="${x(mm)}" y1="6" y2="36" stroke="var(--ab-amber)" stroke-width="1.5"/><circle cx="${x(mm)}" cy="6" r="3" fill="var(--ab-amber)"/></g>`).join('');
  const handle = (mm, which) => `<g class="ab-sdrag" tabindex="0" role="slider" aria-label="${which === 'from' ? 'Switch on' : 'Switch off'} time" aria-valuemin="0" aria-valuemax="1439" aria-valuenow="${mm % 1440}" aria-valuetext="${hhmm(mm)}" data-drag="${idx}:${which}" data-pd="${hid}" data-kd="${hid}" data-tip="${which === 'from' ? 'On' : 'Off'} ${hhmm(mm)}"><circle cx="${x(mm % 1440)}" cy="21" r="14" fill="transparent"/><circle cx="${x(mm % 1440)}" cy="21" r="6.5" fill="var(--ab-card)" stroke="${col}" stroke-width="2.5"/></g>`;
  return `<svg class="ab-sstrip" viewBox="0 0 ${W} 54" width="${W}" height="54" data-w="${W}" data-pad="${pad}" role="group" aria-label="Time strip">${night}${ticks}${win}${sunMarks}${handle(a, 'from')}${handle(b, 'to')}</svg>`;
}

defineWidget('schedule', {
  skeleton: 'block',
  fields: { bind: 'key', sunrise: 'str', sunset: 'str', action: 'act' },
  req: ['bind'],
  check: m => {
    if (m.sunrise !== undefined && !Number.isFinite(mins(m.sunrise))) return 'field "sunrise": must be HH:MM. Use a time such as 06:30.';
    if (m.sunset !== undefined && !Number.isFinite(mins(m.sunset))) return 'field "sunset": must be HH:MM. Use a time such as 19:30.';
    return null;
  },
  draw(m, c) {
    const slots = c.st[m.bind];
    if (!Array.isArray(slots) || slots.length < 1 || slots.length > 6) throw new Error(`"${m.bind}" must hold 1 to 6 slots of {days, from, to, on}`);
    const sun = sunOf(m), W = c.stage(240, 560), fid = `sc-${c.path}`;
    const edit = (slot, fn) => c.h((el) => { fn(slot, el); c.run(m.action); c.scope.invalidate(); });
    const timeField = (slot, which, i) => {
      const raw = slot[which], mt = SUN_TIME.exec(raw), mode = mt ? mt[1] : 'at', off = mt && mt[2] ? +mt[2] : 0, id = `${fid}-${i}-${which}`;
      const set = (s, mode2, v) => { s[which] = mode2 === 'at' ? v : `${mode2}${v > 0 ? `+${v}` : v < 0 ? `${v}` : ''}`; };
      const label = which === 'from' ? 'Switch on' : 'Switch off';
      return `<div class="ab-tf"><span class="ab-tfl">${label}</span><span class="ab-tfc">
        <select class="ab-input" aria-label="${label} at" data-k="${esc(id)}-m" data-in="${edit(slot, (s, el) => set(s, el.value, el.value === 'at' ? hhmm(schedMin(raw, sun)) : off))}"><option value="at" ${mode === 'at' ? 'selected' : ''}>At</option><option value="sunrise" ${mode === 'sunrise' ? 'selected' : ''}>Sunrise</option><option value="sunset" ${mode === 'sunset' ? 'selected' : ''}>Sunset</option></select>
        ${mode === 'at'
          ? `<input class="ab-input" type="time" step="900" aria-label="${label} time" data-k="${esc(id)}-t" value="${esc(raw)}" data-in="${edit(slot, (s, el) => { if (/^\d\d:\d\d$/.test(el.value)) set(s, 'at', el.value); })}">`
          : `<input class="ab-input" type="number" min="-180" max="180" step="5" aria-label="Minutes after (plus) or before (minus) ${mode}" data-k="${esc(id)}-o" value="${off}" data-in="${edit(slot, (s, el) => { set(s, mode, clamp(Math.round(+el.value || 0), -180, 180)); })}"><span class="ab-sub">min</span>`}</span></div>`;
    };
    // Dragging a handle moves a time in 15-minute steps; a sun-based time becomes a clock time once dragged.
    const dragHandler = c.h((el, e) => {
      const [idx, which] = el.dataset.drag.split(':'), slot = slots[+idx];
      if (e.type === 'keydown') {
        if (!['ArrowLeft', 'ArrowRight'].includes(e.key)) return;
        e.preventDefault();
        slot[which] = hhmm(clamp(Math.round(schedMin(slot[which], sun) / 15) * 15 + (e.key === 'ArrowLeft' ? -15 : 15), 0, 1425));
        c.run(m.action); c.scope.invalidate();
        setTimeout(() => { const n = c.scope.host.querySelector(`[data-drag="${idx}:${which}"]`); if (n) n.focus(); }, 0);
        return;
      }
      e.preventDefault();
      const svg0 = el.closest('svg'), box = svg0.parentElement, pad = +svg0.dataset.pad, Wd = +svg0.dataset.w;
      const move = ev => {
        const svg = box.firstElementChild, r = svg.getBoundingClientRect(), px = ((ev.clientX - r.left) / r.width) * Wd;
        let mm = clamp(Math.round(((px - pad) / (Wd - 2 * pad)) * 96) * 15, 0, 1425);
        if (which === 'from' ? hhmm(mm) === slot.to : hhmm(mm) === slot.from) mm = clamp(mm + 15, 0, 1425);
        slot[which] = hhmm(mm);
        box.innerHTML = schedStrip(slot, sun, Wd, +idx, dragHandler);
        const subs = box.parentElement.querySelectorAll('.ab-sub');
        if (subs[0]) subs[0].textContent = `${daysText(slot.days)}, ${hhmm(schedMin(slot.from, sun))} to ${hhmm(schedMin(slot.to, sun))}`;
        if (subs[subs.length - 1]) subs[subs.length - 1].textContent = `${schedWords(slot.from, sun)} to ${schedWords(slot.to, sun)}`;
      };
      const up = () => { window.removeEventListener('pointermove', move); window.removeEventListener('pointerup', up); window.removeEventListener('pointercancel', up); c.run(m.action); c.scope.invalidate(); };
      window.addEventListener('pointermove', move); window.addEventListener('pointerup', up); window.addEventListener('pointercancel', up);
    });
    return slots.map((slot, i) => {
      const kind = daysKind(slot.days), open = kind === 'custom' || c.ui[`open${i}`], name = slot.name || `Schedule ${i + 1}`;
      const setDays = days => edit(slot, s => { s.days = days; });
      const chips = [...DAY_SETS.map(([id, label, d]) => `<button class="ab-opt-b ab-sm ${kind === id ? 'ab-on' : ''}" aria-pressed="${kind === id}" data-h="${setDays(d)}">${label}</button>`),
        `<button class="ab-opt-b ab-sm ${open ? 'ab-on' : ''}" aria-pressed="${!!open}" data-h="${c.H(() => { c.ui[`open${i}`] = !open; })}">Custom</button>`].join('');
      const dayBtns = open ? `<div class="ab-dayrow">${DAYS7.map(d => { const on = slot.days.includes(d); return `<button class="ab-dbtn ${on ? 'ab-on' : ''}" aria-pressed="${on}" aria-label="${DAY_SHORT[d]}" data-h="${edit(slot, s => { const next = on ? s.days.filter(x => x !== d) : [...s.days, d]; if (next.length) s.days = DAYS7.filter(x => next.includes(x)); })}">${DAY_SHORT[d][0]}</button>`; }).join('')}</div>` : '';
      const summary = `${daysText(slot.days)}, ${hhmm(schedMin(slot.from, sun))} to ${hhmm(schedMin(slot.to, sun))}`;
      return `<div class="ab-sched ${slot.on ? '' : 'ab-off'}"><div class="ab-sh"><span class="ab-grow"><span class="ab-hname" style="display:block">${esc(name)}</span><span class="ab-sub">${esc(summary)}</span></span>
        <button class="ab-switch ${slot.on ? 'ab-on' : ''}" role="switch" aria-checked="${!!slot.on}" aria-label="${esc(`${name} enabled`)}" data-h="${edit(slot, s => { s.on = !s.on; })}"></button></div>
        <div class="ab-chips">${chips}</div>${dayBtns}
        <div class="ab-tfs">${timeField(slot, 'from', i)}${timeField(slot, 'to', i)}</div>
        <div class="ab-strip">${schedStrip(slot, sun, W, i, dragHandler)}</div>
        <div class="ab-sub">${esc(schedWords(slot.from, sun))} to ${esc(schedWords(slot.to, sun))}</div></div>`;
    }).join('');
  },
});
