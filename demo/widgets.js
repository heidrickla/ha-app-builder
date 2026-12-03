/* Graphic widgets drawn from the sample previews: sankey, room, schedule, calendar and sun, plus the helpers they share.
   Loaded before the page script, which supplies reg, rerun, act, tx, interp, val, cond, N, esc, ic, fnum, clamp, S and renderStage.
   Colour comes from the categorical tokens --s1 to --s8 (dataviz palette, checked on the dark #1c1c1c and light #ffffff card surfaces). */

const serC = i => `var(--s${(i % 8) + 1})`;
const NAMED_C = { blue: 'var(--s1)', orange: 'var(--s2)', aqua: 'var(--s3)', yellow: 'var(--s4)', magenta: 'var(--s5)', green: 'var(--s6)', violet: 'var(--s7)', red: 'var(--s8)', grey: 'var(--faint)' };
const mins = s => { const m = /^(\d\d):(\d\d)$/.exec(String(s)); return m ? +m[1] * 60 + +m[2] : NaN; };
const hhmm = m => { m = ((Math.round(m) % 1440) + 1440) % 1440; return `${String(Math.floor(m / 60)).padStart(2, '0')}:${String(m % 60).padStart(2, '0')}`; };
const nowMins = fixed => { const f = mins(fixed); if (Number.isFinite(f)) return f; const d = new Date(); return d.getHours() * 60 + d.getMinutes(); };
const durText = m => { m = Math.max(0, Math.round(m)); return m < 60 ? `${m} min` : m % 60 ? `${Math.floor(m / 60)} h ${m % 60} min` : `${m / 60} h`; };
const trunc = (s, n) => (s.length > n ? `${s.slice(0, Math.max(1, n - 1))}…` : s);
const stageWidth = (lo, hi) => clamp((($('stage') || {}).clientWidth || 360) - 30, lo, hi);
const dayDate = off => { const t = new Date(); return new Date(t.getFullYear(), t.getMonth(), t.getDate() + off); };
const dayName = off => (off === 0 ? 'Today' : off === 1 ? 'Tomorrow' : dayDate(off).toLocaleDateString(undefined, { weekday: 'short', day: 'numeric', month: 'short' }));

/* ---------- sankey: nodes in columns, ribbons sized by value, an automatic "other" node for what is not accounted for ---------- */
function sankey(w, st) {
  const unit = w.unit ? interp(w.unit, st) : '';
  const W = stageWidth(280, 620), L = Math.round(W * 0.2), R = Math.round(W * 0.27), NW = 10, LH = 27, MINH = 5;
  const nodes = w.nodes.map((n, i) => ({ id: n.id, label: interp(n.label, st), color: serC(i), in: 0, out: 0, col: 0 }));
  const byId = Object.fromEntries(nodes.map(n => [n.id, n]));
  // A link with no reading (zero, negative or unavailable) is left out, so a missing entity does not break the diagram.
  const links = w.links.map(l => ({ a: byId[l.from], b: byId[l.to], v: N(val(l.value, st)) })).filter(l => l.a && l.b && Number.isFinite(l.v) && l.v > 0);
  for (const l of links) { l.a.out += l.v; l.b.in += l.v; }
  const otherLabel = w.other === undefined ? 'Other' : w.other;
  if (otherLabel) {
    for (const n of [...nodes]) {
      const rest = n.in - n.out;
      if (n.out > 0 && rest > n.in * 0.005) { const o = { id: `${n.id}~other`, label: otherLabel, color: 'var(--faint)', in: rest, out: 0, col: 0 }; nodes.push(o); links.push({ a: n, b: o, v: rest }); n.out += rest; }
    }
  }
  const live = nodes.filter(n => n.in + n.out > 0);
  if (!links.length) return '<div class="sub">No readings to draw yet.</div>';
  for (let i = 0; i < live.length; i++) for (const l of links) l.b.col = Math.max(l.b.col, l.a.col + 1);
  const ncol = Math.max(...live.map(n => n.col)) + 1, cols = Array.from({ length: ncol }, (_, c) => live.filter(n => n.col === c));
  for (const n of live) n.tot = Math.max(n.in, n.out);
  const place = k => cols.map(list => { let y = 0; list.forEach((n, i) => { n.h = Math.max(MINH, n.tot * k); if (i) y += Math.max(8, LH - (list[i - 1].h + n.h) / 2); n.y = y; y += n.h; }); return y; });
  const Hp = clamp(Math.max(...cols.map(c => c.length)) * 38, 160, 300);
  let lo = 0, hi = 1e6 / Math.min(...live.map(n => n.tot));
  for (let i = 0; i < 40; i++) { const mid = (lo + hi) / 2; if (Math.max(...place(mid)) <= Hp) lo = mid; else hi = mid; }
  const heights = place(lo), k = lo;
  cols.forEach((list, c) => { const off = (Hp - heights[c]) / 2 + 6; for (const n of list) { n.y += off; n.x = L + c * ((W - L - R - NW) / Math.max(1, ncol - 1)); } });
  for (const n of live) { n.oy = n.y; n.iy = n.y; }
  const total = Math.max(...live.map(n => n.in)) || 1;
  const sorted = [...links].sort((p, q) => p.b.y - q.b.y || p.a.y - q.a.y);
  const gid = `sk${++UID}`;
  const ribbons = sorted.map((l, i) => {
    const th = Math.max(1, l.v * k), y0 = l.a.oy + th / 2, y1 = l.b.iy + th / 2, x0 = l.a.x + NW, x1 = l.b.x, xm = (x0 + x1) / 2;
    l.a.oy += th; l.b.iy += th;
    const pct = l.a.out ? Math.round(100 * l.v / l.a.out) : 100;
    return `<linearGradient id="${gid}-${i}" gradientUnits="userSpaceOnUse" x1="${x0.toFixed(1)}" x2="${x1.toFixed(1)}" y1="0" y2="0"><stop offset="0" stop-color="${l.a.color}" stop-opacity=".36"/><stop offset="1" stop-color="${l.b.color}" stop-opacity=".36"/></linearGradient>
      <path class="skl" tabindex="0" d="M${x0.toFixed(1)} ${y0.toFixed(1)}C${xm.toFixed(1)} ${y0.toFixed(1)} ${xm.toFixed(1)} ${y1.toFixed(1)} ${x1.toFixed(1)} ${y1.toFixed(1)}" fill="none" stroke="url(#${gid}-${i})" stroke-width="${th.toFixed(1)}" data-tip="${esc(`${l.a.label} to ${l.b.label}: ${fnum(+l.v.toFixed(2))}${unit ? ` ${unit}` : ''} (${pct}% of ${l.a.label})`)}"/>`;
  }).join('');
  const maxChars = Math.floor((ncol > 1 ? L : W) / 6.2);
  const boxes = live.map(n => {
    const first = n.col === 0, mid = n.y + n.h / 2, lx = first ? n.x - 6 : n.x + NW + 6;
    const v = `${fnum(+n.tot.toFixed(2))}${unit ? ` ${unit}` : ''}`;
    return `<g class="skn" tabindex="0" data-tip="${esc(`${n.label}: ${v}`)}"><rect x="${n.x}" y="${n.y.toFixed(1)}" width="${NW}" height="${n.h.toFixed(1)}" rx="3" fill="${n.color}"/>
      <text class="halo" x="${lx.toFixed(1)}" y="${(mid - 2).toFixed(1)}" text-anchor="${first ? 'end' : 'start'}" style="font-size:11.5px;fill:var(--fg)">${esc(trunc(n.label, first ? maxChars : Math.floor(R / 6.2)))}</text>
      <text class="halo" x="${lx.toFixed(1)}" y="${(mid + 10).toFixed(1)}" text-anchor="${first ? 'end' : 'start'}" style="font-size:10.5px;fill:var(--muted)">${esc(v)}</text></g>`;
  }).join('');
  const label = `Flow from ${live.filter(n => n.col === 0).map(n => n.label).join(', ')}: ${sorted.filter(l => l.a.col === 0).map(l => `${l.b.label} ${fnum(+l.v.toFixed(2))}`).join(', ')} ${unit}`;
  return `<div class="sk"><svg viewBox="0 0 ${W} ${Hp + 12}" width="${W}" height="${Hp + 12}" role="img" aria-label="${esc(label)}">${ribbons}${boxes}</svg></div>`;
}

/* ---------- room: one card per room with its readings, presence and up to two quick toggles ---------- */
function roomCards(key, w, st) {
  const unit = w.unit ? interp(w.unit, st) : '°C';
  const num = v => (v === undefined ? null : N(val(v, st)));
  return `<div class="roomgrid">${w.items.filter(r => cond(r.show, st)).map(r => {
    const t = num(r.temp), h = num(r.humidity), li = num(r.lights), dr = num(r.doors), here = r.presence !== undefined && cond(r.presence, st);
    const head = `<span class="hicon" style="--c:${li > 0 ? 'var(--amber)' : 'var(--icon)'}">${ic(r.icon || 'home')}</span><span class="grow"><span class="hname" style="display:block">${tx(r.name, st)}</span>${r.presence !== undefined ? `<span class="hstate">${here ? '<span class="dot ok"></span>Someone is here' : 'Empty'}</span>` : ''}</span>`;
    const chips = [
      t !== null && `<span class="rm" title="Temperature">${ic('thermo', 'sm')}${fnum(+t.toFixed(1))}${esc(unit)}</span>`,
      h !== null && `<span class="rm" title="Humidity">${ic('drop', 'sm')}${Math.round(h)}%</span>`,
      li !== null && `<span class="rm ${li > 0 ? 'warm' : ''}" title="Lights">${ic('bulb', 'sm')}${li > 0 ? `${fnum(li)} on` : 'Off'}</span>`,
      dr !== null && `<span class="rm ${dr > 0 ? 'open' : ''}" title="Doors">${ic('door', 'sm')}${dr > 0 ? `${fnum(dr)} open` : 'Closed'}</span>`
    ].filter(Boolean).join('');
    const toggles = (r.toggles || []).map(tg => { const on = !!st[tg.bind]; return `<button class="rtog ${on ? 'on' : ''}" role="switch" aria-checked="${on}" data-h="${rerun(key, () => { st[tg.bind] = !on; act(key, tg.action); })}">${ic(tg.icon, 'sm')}${tx(tg.label, st)}</button>`; }).join('');
    return `<div class="rcard ${here ? 'here' : ''}">${r.action ? `<button class="rhead" data-h="${rerun(key, () => act(key, r.action))}">${head}</button>` : `<div class="rhead">${head}</div>`}
      ${chips ? `<div class="rmets">${chips}</div>` : ''}${toggles ? `<div class="rtogs">${toggles}</div>` : ''}</div>`;
  }).join('')}</div>`;
}

/* ---------- schedule: day chips, on and off times (a clock time or sunrise and sunset with an offset), a switch and a 24-hour strip ---------- */
const DAYS7 = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'];
const DAY_SHORT = { mon: 'Mon', tue: 'Tue', wed: 'Wed', thu: 'Thu', fri: 'Fri', sat: 'Sat', sun: 'Sun' };
const DAY_SETS = [['every', 'Every day', DAYS7], ['weekdays', 'Weekdays', DAYS7.slice(0, 5)], ['weekend', 'Weekend', DAYS7.slice(5)]];
const daysKind = days => { const s = new Set(days); const hit = DAY_SETS.find(([, , d]) => d.length === s.size && d.every(x => s.has(x))); return hit ? hit[0] : 'custom'; };
const daysText = days => { const k = daysKind(days); return k === 'custom' ? DAYS7.filter(d => days.includes(d)).map(d => DAY_SHORT[d]).join(', ') : DAY_SETS.find(x => x[0] === k)[1]; };
const sunOf = w => ({ rise: Number.isFinite(mins(w.sunrise)) ? mins(w.sunrise) : 390, set: Number.isFinite(mins(w.sunset)) ? mins(w.sunset) : 1170 });
function schedMin(t, sun) {
  const c = mins(t); if (Number.isFinite(c)) return c;
  const m = /^(sunrise|sunset)([+-]\d+)?$/.exec(t);
  return m ? (m[1] === 'sunrise' ? sun.rise : sun.set) + (m[2] ? +m[2] : 0) : 0;
}
function schedWords(t, sun) {
  const m = /^(sunrise|sunset)([+-]\d+)?$/.exec(t);
  if (!m) return t;
  return `${m[1] === 'sunrise' ? 'Sunrise' : 'Sunset'}${m[2] ? ` ${m[2][0] === '+' ? 'plus' : 'minus'} ${m[2].slice(1)} min` : ''} (${hhmm(schedMin(t, sun))})`;
}
function schedStrip(slot, sun, W, idx) {
  const pad = 10, iw = W - 2 * pad, x = m => pad + (clamp(m, 0, 1440) / 1440) * iw, a = schedMin(slot.from, sun), b = schedMin(slot.to, sun);
  const bands = a < b ? [[a, b]] : [[a, 1440], [0, b]], col = slot.on ? 'var(--accent)' : 'var(--outline)';
  const night = `<rect x="${x(0)}" y="8" width="${(x(sun.rise) - x(0)).toFixed(1)}" height="26" fill="var(--cool)" opacity=".1"/><rect x="${x(sun.set).toFixed(1)}" y="8" width="${(x(1440) - x(sun.set)).toFixed(1)}" height="26" fill="var(--cool)" opacity=".1"/>`;
  const ticks = [0, 6, 12, 18, 24].map(h => `<line x1="${x(h * 60)}" x2="${x(h * 60)}" y1="8" y2="34" stroke="var(--line)"/><text x="${x(h * 60)}" y="48" text-anchor="${h === 0 ? 'start' : h === 24 ? 'end' : 'middle'}" style="font-size:10px;fill:var(--muted)">${String(h).padStart(2, '0')}</text>`).join('');
  const win = bands.map(([s, e]) => `<rect x="${x(s).toFixed(1)}" y="12" width="${Math.max(2, x(e) - x(s)).toFixed(1)}" height="18" rx="4" fill="${col}" opacity="${slot.on ? 0.9 : 0.5}"/>`).join('');
  const sunMarks = [[sun.rise, 'Sunrise'], [sun.set, 'Sunset']].map(([m, n]) => `<g data-tip="${n} ${hhmm(m)}"><line x1="${x(m)}" x2="${x(m)}" y1="6" y2="36" stroke="var(--amber)" stroke-width="1.5"/><circle cx="${x(m)}" cy="6" r="3" fill="var(--amber)"/></g>`).join('');
  const handle = (m, which) => `<g class="sdrag" tabindex="0" role="slider" aria-label="${which === 'from' ? 'Switch on' : 'Switch off'} time" aria-valuemin="0" aria-valuemax="1439" aria-valuenow="${m % 1440}" aria-valuetext="${hhmm(m)}" data-drag="${idx}:${which}" data-tip="${which === 'from' ? 'On' : 'Off'} ${hhmm(m)}"><circle cx="${x(m % 1440)}" cy="21" r="14" fill="transparent"/><circle cx="${x(m % 1440)}" cy="21" r="6.5" fill="var(--card)" stroke="${col}" stroke-width="2.5"/></g>`;
  return `<svg class="sstrip" viewBox="0 0 ${W} 54" width="${W}" height="54" data-w="${W}" data-pad="${pad}" role="group" aria-label="Time strip">${night}${ticks}${win}${sunMarks}${handle(a, 'from')}${handle(b, 'to')}</svg>`;
}
function schedule(key, w, st, path) {
  const slots = st[w.bind], sun = sunOf(w), W = stageWidth(240, 560), fid = `sc-${key}-${path}`;
  S.sch = S.sch || {};
  const edit = (slot, fn) => reg(el => { fn(slot, el); act(key, w.action); renderStage(); });
  const timeField = (slot, which, i) => {
    const raw = slot[which], m = /^(sunrise|sunset)([+-]\d+)?$/.exec(raw), mode = m ? m[1] : 'at', off = m && m[2] ? +m[2] : 0, id = `${fid}-${i}-${which}`;
    const set = (slot, mode2, v) => { slot[which] = mode2 === 'at' ? v : `${mode2}${v > 0 ? `+${v}` : v < 0 ? `${v}` : ''}`; };
    return `<div class="tf"><span class="tfl">${which === 'from' ? 'Switch on' : 'Switch off'}</span><span class="tfc">
      <select class="input" aria-label="${which === 'from' ? 'Switch on' : 'Switch off'} at" data-k="${esc(id)}-m" data-in="${edit(slot, (s, el) => set(s, el.value, el.value === 'at' ? hhmm(schedMin(raw, sun)) : off))}"><option value="at" ${mode === 'at' ? 'selected' : ''}>At</option><option value="sunrise" ${mode === 'sunrise' ? 'selected' : ''}>Sunrise</option><option value="sunset" ${mode === 'sunset' ? 'selected' : ''}>Sunset</option></select>
      ${mode === 'at'
        ? `<input class="input" type="time" step="900" aria-label="Time" data-k="${esc(id)}-t" value="${esc(raw)}" data-in="${edit(slot, (s, el) => { if (/^\d\d:\d\d$/.test(el.value)) set(s, 'at', el.value); })}">`
        : `<input class="input" type="number" min="-180" max="180" step="5" aria-label="Minutes after (plus) or before (minus) ${mode}" data-k="${esc(id)}-o" value="${off}" data-in="${edit(slot, (s, el) => { const v = clamp(Math.round(+el.value || 0), -180, 180); set(s, mode, v); })}"><span class="sub">min</span>`}</span></div>`;
  };
  return slots.map((slot, i) => {
    const kind = daysKind(slot.days), open = kind === 'custom' || S.sch[`${key}|${path}|${i}`];
    const setDays = days => edit(slot, s => { s.days = days; });
    const chips = [...DAY_SETS.map(([id, label, d]) => `<button class="opt-b sm ${kind === id ? 'on' : ''}" aria-pressed="${kind === id}" data-h="${setDays(d)}">${label}</button>`),
      `<button class="opt-b sm ${open ? 'on' : ''}" aria-pressed="${!!open}" data-h="${rerun(key, () => { S.sch[`${key}|${path}|${i}`] = !open; })}">Custom</button>`].join('');
    const dayBtns = open ? `<div class="dayrow">${DAYS7.map(d => { const on = slot.days.includes(d); return `<button class="dbtn ${on ? 'on' : ''}" aria-pressed="${on}" aria-label="${DAY_SHORT[d]}" data-h="${edit(slot, s => { const next = on ? s.days.filter(x => x !== d) : [...s.days, d]; if (next.length) s.days = DAYS7.filter(x => next.includes(x)); })}">${DAY_SHORT[d][0]}</button>`; }).join('')}</div>` : '';
    const summary = `${daysText(slot.days)}, ${slot.from === slot.to ? '' : `${hhmm(schedMin(slot.from, sun))} to ${hhmm(schedMin(slot.to, sun))}`}`;
    return `<div class="sched ${slot.on ? '' : 'off'}"><div class="sh"><span class="grow"><span class="hname" style="display:block">${esc(slot.name || `Schedule ${i + 1}`)}</span><span class="sub">${esc(summary)}</span></span>
      <button class="switch ${slot.on ? 'on' : ''}" role="switch" aria-checked="${slot.on}" aria-label="${esc(`${slot.name || `Schedule ${i + 1}`} enabled`)}" data-h="${edit(slot, s => { s.on = !s.on; })}"></button></div>
      <div class="chips">${chips}</div>${dayBtns}
      <div class="tfs">${timeField(slot, 'from', i)}${timeField(slot, 'to', i)}</div>
      <div class="strip" data-strip="${i}">${schedStrip(slot, sun, W, i)}</div>
      <div class="sub">${esc(schedWords(slot.from, sun))} to ${esc(schedWords(slot.to, sun))}</div></div>`;
  }).join('');
}
/* Dragging a handle moves a time in 15-minute steps; sunrise-based times become clock times once dragged. */
let drag = null;
document.addEventListener('pointerdown', e => {
  const h = e.target.closest && e.target.closest('[data-drag]'); if (!h) return;
  const key = pvKey(); if (!key) return;
  const w = widgetsOf(pvOf(key).p).find(x => x.type === 'schedule'); if (!w) return;
  const [idx, which] = h.dataset.drag.split(':'), svg = h.closest('svg'), slot = pvOf(key).st[w.bind][+idx];
  drag = { key, w, slot, which, svg, idx: +idx }; e.preventDefault(); S.hold = Date.now() + 60000;
});
window.addEventListener('pointermove', e => {
  if (!drag) return;
  const r = drag.svg.getBoundingClientRect(), W = +drag.svg.dataset.w, pad = +drag.svg.dataset.pad, px = ((e.clientX - r.left) / r.width) * W;
  const m = clamp(Math.round(((px - pad) / (W - 2 * pad)) * 96) * 15, 0, 1425);
  drag.slot[drag.which] = hhmm(m);
  if (drag.slot.from === drag.slot.to) drag.slot[drag.which] = hhmm(m + 15);
  const box = drag.svg.parentElement; box.innerHTML = schedStrip(drag.slot, sunOf(drag.w), W, drag.idx); drag.svg = box.firstElementChild;
  const sub = box.parentElement.querySelectorAll('.sub'); const sun = sunOf(drag.w);
  if (sub[0]) sub[0].textContent = `${daysText(drag.slot.days)}, ${hhmm(schedMin(drag.slot.from, sun))} to ${hhmm(schedMin(drag.slot.to, sun))}`;
  if (sub[sub.length - 1]) sub[sub.length - 1].textContent = `${schedWords(drag.slot.from, sun)} to ${schedWords(drag.slot.to, sun)}`;
});
window.addEventListener('pointerup', () => { if (!drag) return; const d = drag; drag = null; S.hold = 0; act(d.key, d.w.action); renderStage(); });
document.addEventListener('keydown', e => {
  const h = e.target.closest && e.target.closest('[data-drag]'); if (!h || !['ArrowLeft', 'ArrowRight'].includes(e.key)) return;
  const key = pvKey(); const w = widgetsOf(pvOf(key).p).find(x => x.type === 'schedule'); const [idx, which] = h.dataset.drag.split(':'); const slot = pvOf(key).st[w.bind][+idx];
  const m = clamp(Math.round(schedMin(slot[which], sunOf(w)) / 15) * 15 + (e.key === 'ArrowLeft' ? -15 : 15), 0, 1425);
  slot[which] = hhmm(m); e.preventDefault(); act(key, w.action); renderStage();
  document.querySelector(`[data-drag="${idx}:${which}"]`)?.focus();
});

/* ---------- calendar: a day timeline with a now line, a week of day columns that folds into a list when narrow, per-calendar colour ---------- */
function calendar(key, w, st, path) {
  S.calv = S.calv || {};
  const ck = `${key}|${path}`, view = S.calv[ck] || w.view || 'day', now = nowMins(w.now);
  const cals = Object.fromEntries(w.calendars.map((c, i) => [c.id, { ...c, color: c.color ? NAMED_C[c.color] : serC(i) }]));
  const evs = w.events.filter(e => cond(e.show, st)).map(e => {
    const day = e.day || 0, all = e.all_day === true, s = all ? 0 : mins(e.start), en = all ? (e.end ? mins(e.end) : 1440) : e.end ? mins(e.end) : s + 60;
    const fin = day === 0 && en <= now, live = day === 0 && !all && s <= now && now < en;
    return { ...e, day, all, s, e: en, fin, live, cal: cals[e.calendar], title: interp(e.title, st), sub: e.sub ? interp(e.sub, st) : '' };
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
  const prog = e => (e.live ? `<div class="bar" style="--c:${e.cal.color};height:4px;margin-top:5px"><i style="width:${(100 * (now - e.s) / (e.e - e.s)).toFixed(0)}%"></i></div>` : '');
  const tip = e => esc(`${e.title}, ${e.cal.label}, ${dayName(e.day)} ${span(e)}${e.sub ? `, ${e.sub}` : ''}`);
  const legend = w.calendars.length > 1 ? `<div class="legend">${w.calendars.map(c => `<span class="lg"><i style="background:${cals[c.id].color}"></i>${tx(c.label, st)}</span>`).join('')}</div>` : '';
  const nexts = w.next ? `<div class="nexts">${w.calendars.map(c => {
    const e = evs.find(x => x.calendar === c.id && !x.fin); const col = cals[c.id].color;
    return `<div class="nx"><span class="hicon sm" style="--c:${col}">${ic(c.icon || 'cal', 'sm')}</span><span class="grow"><span class="hname" style="display:block">${tx(c.label, st)}</span><span class="sub">${e ? `${esc(e.title)}, ${esc(rel(e).toLowerCase())}` : 'Nothing coming up'}</span></span></div>`;
  }).join('')}</div>` : '';
  const seg = `<span class="seg" role="group" aria-label="Calendar view">${[['day', 'Day'], ['week', 'Week'], ['list', 'List']].map(([v, l]) => `<button type="button" class="${view === v ? 'on' : ''}" aria-pressed="${view === v}" data-h="${rerun(key, () => { S.calv[ck] = v; })}">${l}</button>`).join('')}</span>`;
  const row = e => `<div class="ev ${e.live ? 'live' : ''}" style="--c:${e.cal.color}" tabindex="0" data-tip="${tip(e)}"><span class="evt">${esc(e.title)}</span><span class="evm">${esc(span(e))}${e.sub ? ` · ${esc(e.sub)}` : ''}</span><span class="evr">${esc(rel(e))}</span>${prog(e)}</div>`;
  let body;
  if (view === 'day') {
    const today = evs.filter(e => e.day === 0), timed = today.filter(e => !e.all), allday = today.filter(e => e.all);
    const lo = Math.max(0, Math.floor(Math.min(now - 60, ...timed.map(e => e.s)) / 60) - 0), hi = Math.min(24, Math.ceil(Math.max(now + 60, ...timed.map(e => e.e)) / 60) + 0);
    const h0 = Math.min(lo, Math.max(0, hi - 6)), h1 = Math.max(hi, h0 + 6), PX = 40, height = (h1 - h0) * PX;
    const lanes = []; // greedy lanes for overlapping events
    for (const e of timed) { let l = lanes.findIndex(end => end <= e.s); if (l < 0) { l = lanes.length; lanes.push(0); } lanes[l] = e.e; e.lane = l; }
    for (const e of timed) { const peers = timed.filter(o => o.s < e.e && e.s < o.e); e.n = Math.max(...peers.map(o => o.lane)) + 1; }
    const grid = Array.from({ length: h1 - h0 + 1 }, (_, i) => `<div class="hl" style="top:${i * PX}px"><span>${String((h0 + i) % 24).padStart(2, '0')}:00</span></div>`).join('');
    const blocks = timed.map(e => {
      const top = (e.s / 60 - h0) * PX, h = Math.max(26, (e.e - e.s) / 60 * PX - 2);
      return `<div class="eb ${e.fin ? 'fin' : ''} ${e.live ? 'live' : ''}" style="--c:${e.cal.color};top:${top.toFixed(1)}px;height:${h.toFixed(1)}px;left:calc(${(100 * e.lane / e.n).toFixed(2)}% + 2px);width:calc(${(100 / e.n).toFixed(2)}% - 4px)" tabindex="0" data-tip="${tip(e)}"><span class="evt">${esc(e.title)}</span>${h > 40 ? `<span class="evm">${esc(span(e))} · ${esc(rel(e))}</span>` : ''}${e.live ? `<i class="eprog" style="width:${(100 * (now - e.s) / (e.e - e.s)).toFixed(0)}%"></i>` : ''}</div>`;
    }).join('');
    const nowLine = now >= h0 * 60 && now <= h1 * 60 ? `<div class="nowl" style="top:${((now / 60 - h0) * PX).toFixed(1)}px"><span>${hhmm(now)}</span></div>` : '';
    body = `${allday.length ? `<div class="alld">${allday.map(e => `<span class="adc ${e.fin ? 'fin' : ''}" style="--c:${e.cal.color}" data-tip="${tip(e)}" tabindex="0">${esc(e.title)}</span>`).join('')}</div>` : ''}
      ${timed.length ? `<div class="tl" style="height:${height}px">${grid}<div class="tlc">${blocks}</div>${nowLine}</div>` : `<div class="sub" style="padding:8px 0">Nothing planned for the rest of today.</div>`}`;
  } else {
    const show = evs.filter(e => !e.fin), byDay = new Map();
    for (const e of show) byDay.set(e.day, [...(byDay.get(e.day) || []), e]);
    const list = [...byDay].map(([d, es]) => `<div class="dg"><div class="dh">${esc(dayName(d))}</div>${es.map(row).join('')}</div>`).join('') || '<div class="sub">Nothing coming up.</div>';
    if (view === 'list') body = `<div class="cl">${list}</div>`;
    else {
      const cols = Array.from({ length: 7 }, (_, d) => {
        const es = show.filter(e => e.day === d), dd = dayDate(d);
        return `<div class="wc ${d === 0 ? 'today' : ''}"><div class="wh"><span>${dd.toLocaleDateString(undefined, { weekday: 'short' })}</span><b>${dd.getDate()}</b></div>${es.length ? es.map(row).join('') : '<span class="faint">None</span>'}</div>`;
      }).join('');
      body = `<div class="weekwrap"><div class="week">${cols}</div><div class="cl weeklist">${list}</div></div>`;
    }
  }
  return `<div class="cal">${nexts}<div class="calhead">${legend}${seg}</div>${body}</div>`;
}

/* ---------- sun: the sun's arc with dawn, sunrise, noon, sunset and dusk and where it is now ---------- */
function sunArc(w, st) {
  const rise = mins(w.sunrise), set = mins(w.sunset), now = nowMins(w.now), noon = Number.isFinite(mins(w.noon)) ? mins(w.noon) : (rise + set) / 2;
  const dawn = Number.isFinite(mins(w.dawn)) ? mins(w.dawn) : null, dusk = Number.isFinite(mins(w.dusk)) ? mins(w.dusk) : null;
  const W = stageWidth(260, 460), H = Math.round(W * 0.5), cx = W / 2, hy = Math.round(H * 0.72), rx = W / 2 - 26, ry = hy - 18, id = `sa${++UID}`;
  const day = now >= rise && now <= set, f = clamp((now - rise) / (set - rise), 0, 1);
  const pos = day ? [cx - rx * Math.cos(Math.PI * f), hy - ry * Math.sin(Math.PI * f)]
    : (() => { const len = 1440 - (set - rise), t = now > set ? now - set : now + 1440 - set, g = clamp(t / len, 0, 1); return [cx + rx * Math.cos(Math.PI * g), hy + ry * 0.28 * Math.sin(Math.PI * g)]; })();
  const arcPath = `M${cx - rx} ${hy}A${rx} ${ry} 0 0 1 ${cx + rx} ${hy}`, belowPath = `M${cx - rx} ${hy}A${rx} ${ry * 0.28} 0 0 0 ${cx + rx} ${hy}`;
  const hx = t => cx - rx + 2 * rx * clamp((t - rise) / (set - rise), -0.12, 1.12);
  const ticks = [dawn !== null && [hx(dawn), 'Dawn'], dusk !== null && [hx(dusk), 'Dusk']].filter(Boolean).map(([x, n]) => `<line x1="${clamp(x, 6, W - 6).toFixed(1)}" x2="${clamp(x, 6, W - 6).toFixed(1)}" y1="${hy - 6}" y2="${hy + 6}" stroke="var(--muted)" stroke-width="1.5" data-tip="${n}"/>`).join('');
  const cells = [['Dawn', dawn], ['Sunrise', rise], ['Noon', noon], ['Sunset', set], ['Dusk', dusk]].filter(c => c[1] !== null);
  const next = !day ? (now < rise ? ['Sunrise', rise - now] : ['Sunrise', 1440 - now + rise]) : ['Sunset', set - now];
  const headline = day ? `Sun sets in ${durText(next[1])}` : `Sun rises in ${durText(next[1])}`;
  return `<div class="sunw"><div class="sunh"><b>${headline}</b><span class="sub">${durText(set - rise)} of daylight</span></div>
    <svg viewBox="0 0 ${W} ${H}" width="${W}" height="${H}" role="img" aria-label="${esc(`${headline}. Sunrise ${hhmm(rise)}, sunset ${hhmm(set)}`)}"><defs>
      <linearGradient id="${id}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="var(--amber)" stop-opacity=".22"/><stop offset="1" stop-color="var(--amber)" stop-opacity="0"/></linearGradient></defs>
      <path d="${arcPath}Z" fill="url(#${id})"/><path d="${arcPath}" fill="none" stroke="var(--amber)" stroke-width="2" stroke-opacity=".75"/>
      <path d="${belowPath}" fill="none" stroke="var(--outline)" stroke-width="1.5"/>
      <line x1="10" x2="${W - 10}" y1="${hy}" y2="${hy}" stroke="var(--outline)"/>${ticks}
      <line x1="${cx}" x2="${cx}" y1="${hy - ry}" y2="${hy - ry + 8}" stroke="var(--amber)" stroke-width="1.5"/>
      ${day ? `<circle cx="${pos[0].toFixed(1)}" cy="${pos[1].toFixed(1)}" r="16" fill="var(--amber)" opacity=".18"/>` : ''}
      <circle cx="${pos[0].toFixed(1)}" cy="${pos[1].toFixed(1)}" r="9" fill="${day ? 'var(--amber)' : 'var(--cloud)'}" stroke="var(--card)" stroke-width="2" data-tip="Now ${hhmm(now)}"/></svg>
    <div class="suncells">${cells.map(([n, t]) => `<div class="${t <= now ? 'past' : ''}"><span>${n}</span><b>${hhmm(t)}</b></div>`).join('')}</div></div>`;
}

/* ---------- lists: the first few, then "N more"; and a plain "none, all good" when nothing matches ---------- */
function capList(key, path, items, w, kind, fn) {
  S.more = S.more || {};
  const mk = `${key}|${path}`, open = !!S.more[mk], lim = w.limit, st = pvOf(key).st;
  if (!items.length) return `<div class="row allgood"><span class="hicon sm" style="--c:var(--ok)">${ic('check', 'sm')}</span><span class="grow hname">${tx(w.empty || 'Nothing to show', st)}</span></div>`;
  const shown = lim && !open ? items.slice(0, lim) : items, hidden = items.length - shown.length;
  const more = lim && items.length > lim ? `<div class="morerow"><button class="btn sm quiet" aria-expanded="${open}" data-h="${rerun(key, () => { S.more[mk] = !open; })}">${open ? 'Show fewer' : `${hidden} more`}</button></div>` : '';
  return `${shown.map(fn).join('')}${more}`;
}

/* ---------- tile features: a 24-hour trend, a level bar, mode chips or a slider under the tile ---------- */
function sparkline(values, unit, last) {
  const W = stageWidth(180, 560), H = 44, p = 5, n = values.length, lo = Math.min(...values), hi = Math.max(...values), span = hi - lo || 1;
  const x = i => p + (i / (n - 1)) * (W - 2 * p), y = v => H - p - ((v - lo) / span) * (H - 2 * p), id = `sp${++UID}`;
  const line = values.map((v, i) => `${i ? 'L' : 'M'}${x(i).toFixed(1)} ${y(v).toFixed(1)}`).join('');
  const when = i => (i === n - 1 ? 'Now' : n === 24 ? `${n - 1 - i} h ago` : `${n - 1 - i} readings ago`);
  return `<div class="spark"><svg viewBox="0 0 ${W} ${H}" width="${W}" height="${H}" role="img" aria-label="${esc(`Trend from ${fnum(values[0])} to ${fnum(values[n - 1])}${unit ? ` ${unit}` : ''}, low ${fnum(lo)}, high ${fnum(hi)}`)}"><defs><linearGradient id="${id}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="var(--accent)" stop-opacity=".2"/><stop offset="1" stop-color="var(--accent)" stop-opacity="0"/></linearGradient></defs>
    <path d="${line}L${x(n - 1).toFixed(1)} ${H}L${x(0).toFixed(1)} ${H}Z" fill="url(#${id})"/><path d="${line}" fill="none" stroke="var(--accent)" stroke-width="2" stroke-linejoin="round" stroke-linecap="round"/>
    <circle cx="${x(n - 1).toFixed(1)}" cy="${y(values[n - 1]).toFixed(1)}" r="4" fill="var(--accent)" stroke="var(--card)" stroke-width="2"/>
    ${values.map((v, i) => `<g class="hit" tabindex="0" data-tip="${esc(`${when(i)}: ${fnum(v)}${unit ? ` ${unit}` : ''}`)}"><rect x="${(x(i) - (W - 2 * p) / (n - 1) / 2).toFixed(1)}" y="0" width="${((W - 2 * p) / (n - 1)).toFixed(1)}" height="${H}" fill="transparent"/><circle cx="${x(i).toFixed(1)}" cy="${y(v).toFixed(1)}" r="4" fill="var(--accent)" stroke="var(--card)" stroke-width="2"/></g>`).join('')}</svg>
    <div class="sub spk"><span>${n === 24 ? '24 h ago' : 'Earlier'}</span><span>Low ${fnum(lo)}, high ${fnum(hi)}${unit ? ` ${esc(unit)}` : ''}</span><span>Now</span></div></div>`;
}
function tileFeature(key, w, st, path) {
  const f = w.feature, A = a => rerun(key, () => act(key, a));
  switch (f.kind) {
    case 'trend': return sparkline(f.values, f.unit);
    case 'bar': {
      const v = N(val(f.value, st)), fr = clamp(v / f.max, 0, 1), c = f.tone === 'auto' ? (fr < 0.25 ? 'var(--bad)' : fr < 0.5 ? 'var(--warn)' : 'var(--ok)') : f.tone ? TONE[f.tone] || 'var(--accent)' : 'var(--accent)';
      return `<div class="tfbar"><div class="bar" role="meter" aria-valuemin="0" aria-valuemax="${f.max}" aria-valuenow="${v}" aria-label="${esc(interp(w.name, st))}" style="--c:${c}"><i style="width:${(fr * 100).toFixed(1)}%"></i></div><span class="sub">${fnum(+v.toFixed(1))}${f.unit ? ` ${esc(f.unit)}` : ''}</span></div>`;
    }
    case 'modes': return `<div class="choice">${f.options.map(o => `<button class="opt-b sm ${st[f.bind] === o.value ? 'on' : ''}" aria-pressed="${st[f.bind] === o.value}" data-h="${rerun(key, () => { st[f.bind] = o.value; act(key, f.action); })}">${tx(o.label, st)}</button>`).join('')}</div>`;
    case 'slider': {
      const v = N(st[f.bind]), id = `tfs-${key}-${path}`;
      return `<div class="slider"><input type="range" id="${esc(id)}" data-k="${esc(id)}" aria-label="${esc(interp(w.name, st))}" min="${f.min}" max="${f.max}" step="${f.step}" value="${v}" data-in="${reg(el => { st[f.bind] = +el.value; })}" data-ch="${reg(() => { act(key, f.action); renderStage(); })}"><div class="lab sub"><span>${fnum(f.min)}${esc(f.unit)}</span><span>${fnum(f.max)}${esc(f.unit)}</span></div></div>`;
    }
    default: return '';
  }
}

/* ---------- chart: bars or lines; one series, several, or stacked; a reference line, threshold bands, a previous-period overlay and grouping by week or month.
   One y axis, a recessive grid, a value on hover and focus, a legend whenever more than one thing is drawn, and a table twin for screen readers. ---------- */
const axisFmt = v => (Math.abs(v) >= 1000 ? `${fnum(+(v / 1000).toFixed(1))}K` : fnum(+v.toFixed(2)));
const isoWeek = d => { const t = new Date(d.getFullYear(), d.getMonth(), d.getDate() - ((d.getDay() + 6) % 7)); return t; };
const shortDate = d => d.toLocaleDateString(undefined, { month: 'short', day: 'numeric' });
function groupData(w, mode, labels, series, cmp, now) {
  if (mode === 'day') return { labels: labels.map(l => shortDate(new Date(`${l}T00:00:00`))), series, cmp, now };
  const keyOf = l => { const d = new Date(`${l}T00:00:00`); return mode === 'week' ? isoWeek(d).toISOString().slice(0, 10) : l.slice(0, 7); };
  const keys = [...new Set(labels.map(keyOf))], idx = labels.map(l => keys.indexOf(keyOf(l))), avg = w.agg === 'avg';
  const fold = vals => keys.map((_, g) => { const v = vals.filter((_, i) => idx[i] === g); const sum = v.reduce((a, b) => a + b, 0); return avg ? sum / v.length : sum; });
  const name = k => (mode === 'week' ? shortDate(new Date(`${k}T00:00:00`)) : new Date(`${k}-01T00:00:00`).toLocaleDateString(undefined, { month: 'short' }));
  return { labels: keys.map(name), series: series.map(s => ({ label: s.label, values: fold(s.values) })), cmp: cmp && fold(cmp), now: now === undefined ? undefined : idx[now] };
}
/* The y range: bars start at zero; a line whose values sit well away from zero (a freezer at -18, a colour temperature of 2200 to 6000) uses a tight range on round steps so its shape shows. */
function yRange(lo, hi, bars, room) {
  if (bars || (lo >= 0 && lo <= 0.35 * hi) || (lo < 0 && hi > 0)) return [lo < 0 ? -niceMax(-lo) : 0, hi > 0 ? niceMax(hi) : 0];
  const range = hi - lo || Math.abs(hi) || 1, e = 10 ** Math.floor(Math.log10(range / 2));
  const step = [1, 2, 2.5, 5, 10].map(k => k * e).find(q => range / q <= 4);
  const a = Math.floor(lo / step + 1e-9) * step; let b = Math.ceil(hi / step - 1e-9) * step;
  if (room && b - hi < step * 0.15) b += 2 * step;
  if (Math.round((b - a) / step) % 2) b += step;
  return [+a.toFixed(6), +b.toFixed(6)];
}
function chart(key, w, st, path) {
  S.cgrp = S.cgrp || {};
  const ck = `${key}|${path}`, mode = w.group ? S.cgrp[ck] || w.group : null;
  let series = (w.series || [{ label: 'This period', values: w.values }]).map(s => ({ label: interp(s.label, st), values: s.values }));
  let labels = w.labels, cmp = w.compare ? w.compare.values : null, now = w.now;
  if (mode) ({ labels, series, cmp, now } = groupData(w, mode, w.labels, series, cmp, now));
  const multi = series.length > 1, stack = !!w.stack && multi && w.kind === 'bars', bands = w.bands || [], n = labels.length, id = `g${++UID}`;
  const Wd = stageWidth(250, 760), Hh = 176, x0 = 36, x1 = Wd - 8, y0 = 24, y1 = Hh - 28, slot = (x1 - x0) / n;
  const tops = stack ? labels.map((_, i) => series.reduce((a, s) => a + s.values[i], 0)) : series.flatMap(s => s.values);
  const all = [...tops, ...(cmp || []), ...(w.ref ? [w.ref.value] : [])];
  const hiAll = Math.max(...all), room = bands.some(b => b.to === undefined && b.from !== undefined && b.from >= hiAll);
  const [min, max] = yRange(Math.min(...all), hiAll, w.kind === 'bars', room), span = max - min || 1, y = v => y1 - (v - min) / span * (y1 - y0);
  const tone = v => { const b = bands.find(q => (q.from === undefined || v >= q.from) && (q.to === undefined || v < q.to)); return b ? TONE[b.tone] : null; };
  const unit = esc(w.unit), color = i => (multi ? serC(i) : 'var(--accent)');
  const grid = [0, 0.5, 1].map(f => { const v = min + f * span; return `<line x1="${x0}" x2="${x1}" y1="${y(v).toFixed(1)}" y2="${y(v).toFixed(1)}" stroke="var(--line)"/><text x="${x0 - 6}" y="${(y(v) + 3).toFixed(1)}" text-anchor="end">${axisFmt(v)}</text>`; }).join('');
  const bandRects = bands.map(b => { const lo = b.from === undefined ? min : Math.max(min, b.from), hi = b.to === undefined ? max : Math.min(max, b.to); return hi > lo ? `<rect x="${x0}" y="${y(hi).toFixed(1)}" width="${x1 - x0}" height="${(y(lo) - y(hi)).toFixed(1)}" fill="${TONE[b.tone]}" opacity=".1"/>` : ''; }).join('');
  const every = Math.max(1, Math.ceil(n / Math.max(3, Math.floor((x1 - x0) / 46)))), xs = i => x0 + i * slot + slot / 2;
  const xl = labels.map((l, i) => i % every === 0 ? `<text x="${xs(i).toFixed(1)}" y="${y1 + 15}" text-anchor="middle">${esc(l)}</text>` : '').join('');
  const tip = i => [labels[i], ...series.map(s => `${multi ? `${s.label}: ` : ''}${fnum(+s.values[i].toFixed(2))} ${w.unit}`), ...(stack ? [`Total: ${fnum(+tops[i].toFixed(2))} ${w.unit}`] : []), ...(cmp ? [`${w.compare.label || 'Previous period'}: ${fnum(+cmp[i].toFixed(2))} ${w.unit}`] : [])].join('\n');
  const rbar = (x, top, ww, h, r) => `M${x.toFixed(1)} ${(top + h).toFixed(1)}V${(top + r).toFixed(1)}a${r} ${r} 0 0 1 ${r} ${-r}h${(ww - 2 * r).toFixed(1)}a${r} ${r} 0 0 1 ${r} ${r}V${(top + h).toFixed(1)}z`;
  let marks = '';
  if (w.kind === 'bars') {
    const per = stack ? 1 : series.length, bw = Math.max(2, Math.min(24, slot * 0.7 / per - (per > 1 ? 2 : 0))), group = bw * per + (per - 1) * 2;
    marks = labels.map((_, i) => {
      const left = xs(i) - group / 2; let acc = 0;
      const bars = series.map((s, si) => {
        const v = s.values[i], fill = (!multi && tone(v)) || color(si), op = w.now === undefined || now === i ? 1 : 0.7;
        if (stack) { const base = acc; acc += v; const t = y(acc), h = Math.max(1, y(base) - t - (si ? 2 : 0)), last = si === series.length - 1; return `<path d="${last ? rbar(left, t, bw, h, Math.min(4, bw / 2)) : `M${left.toFixed(1)} ${(t + h).toFixed(1)}V${t.toFixed(1)}h${bw.toFixed(1)}V${(t + h).toFixed(1)}z`}" fill="${fill}" opacity="${op}"/>`; }
        const x = left + si * (bw + 2), t = y(Math.max(v, 0)), h = Math.max(1, Math.abs(y(0) - y(v)));
        return `<path class="barm" d="${rbar(x, v >= 0 ? t : y(0), bw, h, Math.min(4, bw / 2))}" fill="${fill}" opacity="${op}"${now === i && !multi ? ' stroke="var(--fg)" stroke-width="1.2"' : ''}/>`;
      }).join('');
      const cm = cmp ? `<line x1="${(left - 2).toFixed(1)}" x2="${(left + group + 2).toFixed(1)}" y1="${y(cmp[i]).toFixed(1)}" y2="${y(cmp[i]).toFixed(1)}" stroke="var(--fg)" stroke-opacity=".7" stroke-width="2" stroke-linecap="round"/>` : '';
      return `<g class="bh" tabindex="0" data-tip="${esc(tip(i))}"><rect x="${(x0 + i * slot).toFixed(1)}" y="${y0}" width="${slot.toFixed(1)}" height="${y1 - y0}" fill="transparent"/>${bars}${cm}</g>`;
    }).join('');
  } else {
    const path = vals => vals.map((v, i) => `${i ? 'L' : 'M'}${xs(i).toFixed(1)} ${y(v).toFixed(1)}`).join('');
    const lines = series.map((s, si) => {
      const c = color(si), d = path(s.values), area = !multi ? `<path d="${d}L${xs(n - 1).toFixed(1)} ${y(min).toFixed(1)}L${xs(0).toFixed(1)} ${y(min).toFixed(1)}Z" fill="url(#${id})"/>` : '';
      return `${area}<path d="${d}" fill="none" stroke="${c}" stroke-width="2" stroke-linejoin="round" stroke-linecap="round"/><circle cx="${xs(n - 1).toFixed(1)}" cy="${y(s.values[n - 1]).toFixed(1)}" r="4" fill="${c}" stroke="var(--card)" stroke-width="2"/>`;
    }).join('');
    const cl = cmp ? `<path d="${path(cmp)}" fill="none" stroke="var(--muted)" stroke-width="1.5" stroke-linejoin="round" stroke-opacity=".9"/>` : '';
    const hits = labels.map((_, i) => `<g class="hit" tabindex="0" data-tip="${esc(tip(i))}"><rect x="${(x0 + i * slot).toFixed(1)}" y="${y0}" width="${slot.toFixed(1)}" height="${y1 - y0}" fill="transparent"/><line x1="${xs(i).toFixed(1)}" x2="${xs(i).toFixed(1)}" y1="${y0}" y2="${y1}" stroke="var(--outline)"/>${series.map((s, si) => `<circle cx="${xs(i).toFixed(1)}" cy="${y(s.values[i]).toFixed(1)}" r="4" fill="${(!multi && tone(s.values[i])) || color(si)}" stroke="var(--card)" stroke-width="2"/>`).join('')}</g>`).join('');
    const nowDot = now !== undefined && !multi ? `<circle cx="${xs(now).toFixed(1)}" cy="${y(series[0].values[now]).toFixed(1)}" r="4.5" fill="${tone(series[0].values[now]) || 'var(--accent)'}" stroke="var(--card)" stroke-width="2"/>` : '';
    marks = `${cl}${lines}${nowDot}${hits}`;
  }
  // The reference label sits above the line at the end where the data stays lower, so it does not cross the series.
  const k = Math.max(2, Math.ceil(n / 4)), lead = w.ref ? (side => Math.max(0, ...series.flatMap(s => s.values.slice(...side))) - w.ref.value) : null;
  const left = w.ref ? lead([0, k]) <= lead([n - k, n]) : false;
  const ref = w.ref ? `<line x1="${x0}" x2="${x1}" y1="${y(w.ref.value).toFixed(1)}" y2="${y(w.ref.value).toFixed(1)}" stroke="var(--fg)" stroke-opacity=".55" stroke-width="1.5"/><text class="halo" x="${left ? x0 + 4 : x1}" y="${(y(w.ref.value) - 4).toFixed(1)}" text-anchor="${left ? 'start' : 'end'}" style="fill:var(--fg);font-size:10px">${esc(`${w.ref.label ? `${interp(w.ref.label, st)} ` : ''}${fnum(w.ref.value)}`)}</text>` : '';
  const bandText = b => (b.from !== undefined && b.to !== undefined ? `${fnum(b.from)} to ${fnum(b.to)}` : b.from !== undefined ? `above ${fnum(b.from)}` : `under ${fnum(b.to)}`);
  const keyOf = (c, kind) => (kind === 'line' ? `<i class="lk" style="background:${c}"></i>` : `<i style="background:${c}"></i>`);
  const items = [...(multi || cmp ? series.map((s, si) => `<span class="lg">${keyOf(color(si), w.kind === 'bars' ? 'box' : 'line')}${esc(s.label)}</span>`) : []),
    ...(cmp ? [`<span class="lg"><i class="lk" style="background:var(--fg);opacity:.7"></i>${esc(w.compare.label || 'Previous period')}</span>`] : []),
    ...bands.map(b => `<span class="lg"><i style="background:${TONE[b.tone]}"></i>${esc(bandText(b))} ${unit}</span>`)];
  const grad = `<linearGradient id="${id}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="var(--accent)" stop-opacity=".16"/><stop offset="1" stop-color="var(--accent)" stop-opacity="0"/></linearGradient>`;
  const seg = w.group ? `<span class="seg" role="group" aria-label="Group by">${['day', 'week', 'month'].map(m => `<button type="button" class="${mode === m ? 'on' : ''}" aria-pressed="${mode === m}" data-h="${rerun(key, () => { S.cgrp[ck] = m; })}">${m[0].toUpperCase()}${m.slice(1)}</button>`).join('')}</span>` : '';
  const table = `<table class="sr"><caption>${unit} by ${mode || 'label'}</caption><thead><tr><th>${mode || 'Label'}</th>${series.map(s => `<th>${esc(s.label)}</th>`).join('')}${cmp ? '<th>Previous</th>' : ''}</tr></thead><tbody>${labels.map((l, i) => `<tr><td>${esc(l)}</td>${series.map(s => `<td>${fnum(+s.values[i].toFixed(2))}</td>`).join('')}${cmp ? `<td>${fnum(+cmp[i].toFixed(2))}</td>` : ''}</tr>`).join('')}</tbody></table>`;
  return `<div class="chartw">${seg || items.length ? `<div class="calhead">${items.length ? `<div class="legend">${items.join('')}</div>` : '<span></span>'}${seg}</div>` : ''}<svg class="chart" viewBox="0 0 ${Wd} ${Hh}" width="${Wd}" height="${Hh}" role="img" aria-label="${esc(`Chart in ${w.unit}, ${n} points`)}"><defs>${grad}</defs>${bandRects}${grid}${ref}${marks}${xl}<text x="2" y="9" text-anchor="start" style="font-size:10px">${unit}</text></svg>${table}</div>`;
}
