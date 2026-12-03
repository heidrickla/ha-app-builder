/* weather: a drawn sky for the condition, an hourly strip, and a forecast as a strip or as range bars. */
const WX_CONDITIONS = ['sunny', 'clear-night', 'partlycloudy', 'cloudy', 'rainy', 'pouring', 'snowy', 'snowy-rainy', 'fog', 'hail', 'lightning', 'lightning-rainy', 'windy', 'windy-variant', 'exceptional'];
const WX_WORD = { sunny: 'Sunny', 'clear-night': 'Clear night', partlycloudy: 'Partly cloudy', cloudy: 'Cloudy', rainy: 'Rain', pouring: 'Heavy rain', snowy: 'Snow', 'snowy-rainy': 'Sleet', hail: 'Hail', lightning: 'Thunder', 'lightning-rainy': 'Thunderstorms', fog: 'Fog', windy: 'Windy', 'windy-variant': 'Windy and cloudy', exceptional: 'Warning' };

function sky(condition, big, c) {
  const cloud = (x, y, s, col) => `<path class="${big ? 'ab-wx-cloud' : ''}" transform="translate(${x} ${y}) scale(${s})" d="M10 30h26a9 9 0 0 0 0-18 13 13 0 0 0-25-4A10 10 0 0 0 10 30z" fill="${col}"/>`;
  const sun = (x, y, r) => `<g${big ? ' class="ab-wx-rays"' : ''}>${[0, 45, 90, 135, 180, 225, 270, 315].map(a => { const [x1, y1] = polar(x, y, r + 4, a), [x2, y2] = polar(x, y, r + 9, a); return `<line x1="${x1.toFixed(1)}" y1="${y1.toFixed(1)}" x2="${x2.toFixed(1)}" y2="${y2.toFixed(1)}" stroke="#ffb300" stroke-width="2.4" stroke-linecap="round"/>`; }).join('')}</g><circle cx="${x}" cy="${y}" r="${r}" fill="#ffc107"/>`;
  const moon = '<path d="M38 12a16 16 0 1 0 14 22A13 13 0 0 1 38 12z" fill="#c5cae9"/><circle cx="16" cy="16" r="1.4" fill="#e8eaf6"/><circle cx="24" cy="9" r="1" fill="#e8eaf6"/>';
  const drops = (n, col) => Array.from({ length: n }, (_, i) => `<line class="${big ? 'ab-wx-drop' : ''}" style="animation-delay:${(i * 0.27).toFixed(2)}s" x1="${20 + i * 8}" y1="44" x2="${17 + i * 8}" y2="51" stroke="${col}" stroke-width="2.2" stroke-linecap="round"/>`).join('');
  const flakes = n => Array.from({ length: n }, (_, i) => `<circle class="${big ? 'ab-wx-drop' : ''}" style="animation-delay:${(i * 0.35).toFixed(2)}s" cx="${20 + i * 9}" cy="${47 + (i % 2) * 4}" r="2.1" fill="#e3f2fd"/>`).join('');
  const bolt = '<path d="M33 36l-6 11h6l-3 9 9-13h-6l4-7z" fill="#ffd54f"/>';
  const wind = '<path d="M8 26h30a6 6 0 1 0-6-6M8 34h40a6 6 0 1 1-6 6M8 42h22" fill="none" stroke="var(--ab-cloud)" stroke-width="2.6" stroke-linecap="round"/>';
  const fogp = '<path d="M10 44h44M14 50h36M18 56h28" stroke="var(--ab-cloud)" stroke-width="2.6" stroke-linecap="round"/>';
  const body = {
    sunny: sun(32, 30, 12), 'clear-night': moon,
    partlycloudy: sun(24, 22, 9) + cloud(14, 18, 1, 'var(--ab-cloud)'),
    cloudy: cloud(4, 8, 0.8, 'var(--ab-cloud2)') + cloud(14, 18, 1, 'var(--ab-cloud)'),
    rainy: cloud(10, 6, 1.05, 'var(--ab-cloud)') + drops(4, '#4fc3f7'), pouring: cloud(10, 6, 1.05, 'var(--ab-cloud2)') + drops(5, '#29b6f6'),
    snowy: cloud(10, 6, 1.05, 'var(--ab-cloud)') + flakes(4), 'snowy-rainy': cloud(10, 6, 1.05, 'var(--ab-cloud)') + drops(2, '#4fc3f7') + flakes(2),
    hail: cloud(10, 6, 1.05, 'var(--ab-cloud2)') + flakes(4), lightning: cloud(10, 4, 1.05, 'var(--ab-cloud2)') + bolt,
    'lightning-rainy': cloud(10, 4, 1.05, 'var(--ab-cloud2)') + bolt + drops(2, '#4fc3f7'), fog: cloud(10, 4, 1, 'var(--ab-cloud)') + fogp,
    windy: wind, 'windy-variant': cloud(14, 2, 0.8, 'var(--ab-cloud)') + wind, exceptional: '<path d="M32 10l22 40H10z" fill="none" stroke="var(--ab-warn)" stroke-width="3" stroke-linejoin="round"/><path d="M32 24v12M32 42v1" stroke="var(--ab-warn)" stroke-width="3" stroke-linecap="round"/>',
  }[condition] || sun(32, 30, 12);
  return `<svg viewBox="0 0 64 64" role="img" aria-label="${esc(WX_WORD[condition] || String(condition).replace(/-/g, ' '))}">${body}</svg>`;
}

function hourlyStrip(m, c) {
  const h = m.hourly, rise = Number.isFinite(mins(m.sunrise)) ? mins(m.sunrise) / 60 : 6, set = Number.isFinite(mins(m.sunset)) ? mins(m.sunset) / 60 : 20;
  const lo = Math.min(...h.map(x => x.temp)), hi = Math.max(...h.map(x => x.temp)), span = hi - lo || 1, y = v => 34 - ((v - lo) / span) * 28, mid = (a, b) => (y(a) + y(b)) / 2;
  const icon = x => { const hr = parseInt(x.time, 10), night = Number.isFinite(hr) && (hr < rise || hr >= set); return night ? (x.condition === 'sunny' ? 'clear-night' : x.condition === 'partlycloudy' ? 'cloudy' : x.condition) : x.condition; };
  return `<div class="ab-hscroll" data-scroll="hourly-${c.path}" tabindex="0" role="group" aria-label="Hourly forecast"><div class="ab-hrow" style="width:${h.length * 54}px">${h.map((x, i) => {
    const prev = h[i - 1] ? mid(h[i - 1].temp, x.temp) : y(x.temp), next = h[i + 1] ? mid(x.temp, h[i + 1].temp) : y(x.temp);
    return `<div class="ab-hc" data-tip="${esc(`${c.interp(x.time)}: ${fnum(x.temp)}${m.unit}${x.rain !== undefined ? `, ${x.rain}% chance of rain` : ''}`)}"><span class="ab-ht">${c.tx(x.time)}</span>${sky(icon(x), false, c)}
      <svg viewBox="0 0 54 40" width="54" height="40" aria-hidden="true"><polyline points="-27,${prev.toFixed(1)} 27,${y(x.temp).toFixed(1)} 81,${next.toFixed(1)}" fill="none" stroke="var(--ab-heat)" stroke-width="2" stroke-linejoin="round"/><circle cx="27" cy="${y(x.temp).toFixed(1)}" r="4" fill="var(--ab-heat)" stroke="var(--ab-card)" stroke-width="2"/></svg>
      <b>${fnum(Math.round(x.temp), 0)}°</b><span class="ab-hr">${x.rain !== undefined && x.rain > 0 ? `${ic('drop', 'sm')}${x.rain}%` : ''}</span></div>`;
  }).join('')}</div></div>`;
}

function rangeBars(m, c) {
  const fc = m.forecast, lo = Math.min(...fc.map(d => d.lo)), hi = Math.max(...fc.map(d => d.hi)), span = hi - lo || 1;
  return `<div class="ab-ranges">${fc.map(d => {
    const left = (d.lo - lo) / span, fw = Math.max(0.04, (d.hi - d.lo) / span);
    return `<div class="ab-rr" data-tip="${esc(`${c.interp(d.day)}: ${fnum(d.lo)}${m.unit} to ${fnum(d.hi)}${m.unit}`)}"><b>${c.tx(d.day)}</b>${sky(d.condition, false, c)}<span class="ab-rlo">${fnum(d.lo, 0)}°</span><span class="ab-rtrack"><i style="left:${(left * 100).toFixed(1)}%;width:${(fw * 100).toFixed(1)}%;background-size:${(100 / fw).toFixed(1)}% 100%;background-position:${fw < 1 ? (left / (1 - fw) * 100).toFixed(1) : 0}% 0"></i></span><span class="ab-rhi">${fnum(d.hi, 0)}°</span></div>`;
  }).join('')}</div>`;
}

defineWidget('weather', {
  skeleton: 'block',
  fields: {
    condition: 'val', temp: 'val', unit: 'str', sub: 'str',
    forecast: { list: { day: 'str', condition: WX_CONDITIONS, hi: 'num', lo: 'num' }, req: ['day', 'condition', 'hi', 'lo'], noEntity: true, what: 'days' },
    hourly: { list: { time: 'str', condition: WX_CONDITIONS, temp: 'num', rain: 'num' }, req: ['time', 'condition', 'temp'], noEntity: true, min: 2, max: 24, what: 'hours' },
    ranges: 'bool', sunrise: 'str', sunset: 'str',
  },
  req: ['condition', 'temp', 'unit'],
  entity: (it, H) => {
    const a = it.attributes || {}, id = it.entity_id;
    const r = H.remote(`forecast:${id}`, async () => {
      const res = await callApi('weather', 'get_forecasts', { type: 'daily' }, { entity_id: id }, { returnResponse: true });
      return ((res.response || {})[id] || {}).forecast || [];
    }, id);
    const out = { condition: it.state, temp: Number.isFinite(N(a.temperature)) ? N(a.temperature) : 0, unit: lit(a.temperature_unit || (core.ctx && core.ctx.units && core.ctx.units.temperature) || '°C') };
    if (r === LOADING) return out;
    if (!(r instanceof HaError) && r.length) {
      out.forecast = r.slice(0, 7).map(d => ({ day: lit(fmtDate(new Date(d.datetime), { weekday: 'short' })), condition: WX_CONDITIONS.includes(d.condition) ? d.condition : 'cloudy', hi: N(d.temperature), lo: Number.isFinite(N(d.templow)) ? N(d.templow) : N(d.temperature) }));
    }
    return out;
  },
  check: m => {
    if (m.hourly && (m.sunrise !== undefined && !Number.isFinite(mins(m.sunrise)))) return 'field "sunrise": must be HH:MM. Use a time such as 06:30.';
    if (m.sunset !== undefined && !Number.isFinite(mins(m.sunset))) return 'field "sunset": must be HH:MM. Use a time such as 19:30.';
    if ((m.sunrise !== undefined || m.sunset !== undefined) && !m.hourly) return 'field "sunrise": needs hourly. Add an hourly forecast or remove sunrise and sunset.';
    if (m.ranges && (!m.forecast || m.forecast.length < 2)) return 'field "ranges": needs a forecast of 2 or more days. Add days to forecast.';
    return null;
  },
  draw(m, c) {
    const unav = !!(m._ent && m._ent.unavailable);
    const cond = String(c.val(m.condition)), t = N(c.val(m.temp)), fc = m.forecast || [];
    const unit = c.interp(m.unit);
    return `<div class="ab-wx ${unav ? 'ab-unavail' : ''}"><div class="ab-now">${sky(cond, !c.reduced, c)}<div><div class="ab-t">${unav ? 'Unavailable' : `${fnum(t, 1)}<span style="font-size:20px;color:var(--ab-muted)">${esc(unit)}</span>`}</div><div class="ab-hname">${esc(unav ? '' : WX_WORD[cond] || prettify(cond))}</div>${m.sub ? `<div class="ab-sub">${c.tx(m.sub)}</div>` : ''}</div></div>
      ${m.hourly && m.hourly.length ? hourlyStrip({ ...m, unit }, c) : ''}
      ${fc.length ? (m.ranges ? rangeBars({ ...m, unit }, c) : `<div class="ab-fc">${fc.map(d => `<div><b>${c.tx(d.day)}</b>${sky(d.condition, false, c)}<span>${fnum(d.hi, 0)}° <span class="ab-faint">${fnum(d.lo, 0)}°</span></span></div>`).join('')}</div>`) : ''}</div>`;
  },
});
