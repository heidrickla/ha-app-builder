/* sun: the sun's arc over the day with its place now, a headline, the daylight length and a row of times. */
defineWidget('sun', {
  skeleton: 'block',
  fields: { sunrise: 'str', sunset: 'str', dawn: 'str', dusk: 'str', noon: 'str', now: 'str' },
  req: ['sunrise', 'sunset'],
  check: m => {
    for (const k of ['sunrise', 'sunset', 'dawn', 'dusk', 'noon', 'now']) if (m[k] !== undefined && !Number.isFinite(mins(m[k]))) return `field "${k}": must be HH:MM. Use a time such as 06:30.`;
    const seq = ['dawn', 'sunrise', 'noon', 'sunset', 'dusk'].filter(k => m[k] !== undefined).map(k => [k, mins(m[k])]);
    for (let i = 1; i < seq.length; i++) if (seq[i][1] < seq[i - 1][1]) return `field "${seq[i][0]}": ${m[seq[i][0]]} comes before ${seq[i - 1][0]}. The order is dawn, sunrise, noon, sunset, dusk.`;
    return null;
  },
  draw(m, c) {
    const rise = mins(m.sunrise), set = mins(m.sunset), now = nowMins(m.now), noon = Number.isFinite(mins(m.noon)) ? mins(m.noon) : (rise + set) / 2;
    const dawn = Number.isFinite(mins(m.dawn)) ? mins(m.dawn) : null, dusk = Number.isFinite(mins(m.dusk)) ? mins(m.dusk) : null;
    const W = c.stage(260, 460), Hh = Math.round(W * 0.5), cx = W / 2, hy = Math.round(Hh * 0.72), rx = W / 2 - 26, ry = hy - 18, id = c.id();
    const day = now >= rise && now <= set, f = clamp((now - rise) / (set - rise), 0, 1);
    const pos = day ? [cx - rx * Math.cos(Math.PI * f), hy - ry * Math.sin(Math.PI * f)]
      : (() => { const len = 1440 - (set - rise), t = now > set ? now - set : now + 1440 - set, g = clamp(t / len, 0, 1); return [cx + rx * Math.cos(Math.PI * g), hy + ry * 0.28 * Math.sin(Math.PI * g)]; })();
    const arcPath = `M${cx - rx} ${hy}A${rx} ${ry} 0 0 1 ${cx + rx} ${hy}`, belowPath = `M${cx - rx} ${hy}A${rx} ${ry * 0.28} 0 0 0 ${cx + rx} ${hy}`;
    const hx = t => cx - rx + 2 * rx * clamp((t - rise) / (set - rise), -0.12, 1.12);
    const ticks = [dawn !== null && [hx(dawn), 'Dawn'], dusk !== null && [hx(dusk), 'Dusk']].filter(Boolean).map(([x, n]) => `<line x1="${clamp(x, 6, W - 6).toFixed(1)}" x2="${clamp(x, 6, W - 6).toFixed(1)}" y1="${hy - 6}" y2="${hy + 6}" stroke="var(--ab-muted)" stroke-width="1.5" data-tip="${n}"/>`).join('');
    const cells = [['Dawn', dawn], ['Sunrise', rise], ['Noon', noon], ['Sunset', set], ['Dusk', dusk]].filter(x => x[1] !== null);
    const next = !day ? (now < rise ? ['Sunrise', rise - now] : ['Sunrise', 1440 - now + rise]) : ['Sunset', set - now];
    const headline = day ? `Sun sets in ${durText(next[1])}` : `Sun rises in ${durText(next[1])}`;
    return `<div class="ab-sunw"><div class="ab-sunh"><b>${headline}</b><span class="ab-sub">${durText(set - rise)} of daylight</span></div>
      <svg viewBox="0 0 ${W} ${Hh}" width="${W}" height="${Hh}" role="img" aria-label="${esc(`${headline}. Sunrise ${hhmm(rise)}, sunset ${hhmm(set)}`)}"><defs>
        <linearGradient id="${id}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="var(--ab-amber)" stop-opacity=".22"/><stop offset="1" stop-color="var(--ab-amber)" stop-opacity="0"/></linearGradient></defs>
        <path d="${arcPath}Z" fill="url(#${id})"/><path d="${arcPath}" fill="none" stroke="var(--ab-amber)" stroke-width="2" stroke-opacity=".75"/>
        <path d="${belowPath}" fill="none" stroke="var(--ab-outline)" stroke-width="1.5"/>
        <line x1="10" x2="${W - 10}" y1="${hy}" y2="${hy}" stroke="var(--ab-outline)"/>${ticks}
        <line x1="${cx}" x2="${cx}" y1="${hy - ry}" y2="${hy - ry + 8}" stroke="var(--ab-amber)" stroke-width="1.5"/>
        ${day ? `<circle cx="${pos[0].toFixed(1)}" cy="${pos[1].toFixed(1)}" r="16" fill="var(--ab-amber)" opacity=".18"/>` : ''}
        <circle cx="${pos[0].toFixed(1)}" cy="${pos[1].toFixed(1)}" r="9" fill="${day ? 'var(--ab-amber)' : 'var(--ab-cloud)'}" stroke="var(--ab-card)" stroke-width="2" data-tip="Now ${hhmm(now)}"/></svg>
      <div class="ab-suncells">${cells.map(([n, t]) => `<div class="${t <= now ? 'ab-past' : ''}"><span>${n}</span><b>${hhmm(t)}</b></div>`).join('')}</div></div>`;
  },
});
