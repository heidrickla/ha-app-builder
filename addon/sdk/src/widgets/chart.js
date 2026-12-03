/* chart: bars or lines; one series, several, or stacked; a reference line, threshold bands, a previous-period overlay and grouping by week or month.
   One y axis, a recessive grid, a value on hover and focus, a legend whenever more than one thing is drawn, and a table twin for screen readers. */
const axisFmt = v => (Math.abs(v) >= 1000 ? `${fnum(+(v / 1000).toFixed(1))}K` : fnum(+v.toFixed(2)));
const isoWeek = d => new Date(d.getFullYear(), d.getMonth(), d.getDate() - ((d.getDay() + 6) % 7));
const isoDay = ymd => { const [y, mo, d] = ymd.split('-').map(Number); return new Date(y, mo - 1, d); };
const shortDate = d => d.toLocaleDateString(dateLocale(), { month: 'short', day: 'numeric' });
const ymdOf = d => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;

function groupData(w, mode, labels, series, cmp, now) {
  if (mode === 'day') return { labels: labels.map(l => shortDate(isoDay(l))), series, cmp, now };
  const keyOf = l => (mode === 'week' ? ymdOf(isoWeek(isoDay(l))) : l.slice(0, 7));
  const keys = [...new Set(labels.map(keyOf))], idx = labels.map(l => keys.indexOf(keyOf(l))), avg = w.agg === 'avg';
  const fold = vals => keys.map((_, g) => { const v = vals.filter((_x, i) => idx[i] === g); const sum = v.reduce((a, b) => a + b, 0); return avg ? sum / v.length : sum; });
  const name = k => (mode === 'week' ? shortDate(isoDay(k)) : new Date(`${k}-01T12:00:00`).toLocaleDateString(dateLocale(), { month: 'short' }));
  return { labels: keys.map(name), series: series.map(s => ({ label: s.label, values: fold(s.values) })), cmp: cmp && fold(cmp), now: now === undefined ? undefined : idx[now] };
}

defineWidget('chart', {
  skeleton: 'block',
  fields: {
    kind: ['bars', 'line'], labels: { arr: 'str', min: 1 }, values: { arr: 'num' },
    series: { list: { label: 'str', values: { arr: 'num' } }, req: ['label', 'values'], noEntity: true, min: 2, max: 6, what: 'series' },
    unit: 'str', now: 'num', stack: 'bool',
    ref: { obj: { value: 'num', label: 'str' }, req: ['value'] },
    bands: { list: { from: 'num', to: 'num', tone: TONES }, req: ['tone'], noEntity: true, max: 4, what: 'bands' },
    compare: { obj: { label: 'str', values: { arr: 'num' } }, req: ['values'] },
    group: ['day', 'week', 'month'], agg: ['sum', 'avg'],
  },
  req: ['kind', 'labels', 'unit'],
  entity: (it, H) => {
    const id = it.entity_id;
    const r = H.remote(`chart:${id}`, () => historyApi(id, {}), id);
    if (r === LOADING) return {};
    if (r instanceof HaError) return { _error: `field "entity": the history is not available: ${r.message}` };
    const pts = r.points.filter(p => typeof p.v === 'number');
    const fmtHour = p => fmtTime(p.t).replace(/:00(?=\s|$)/, '');
    return { kind: 'line', labels: pts.map(fmtHour), values: pts.map(p => p.v), unit: lit(it.unit || r.unit || '') };
  },
  check: m => {
    if (!m.values && !m.series) return 'field "values": is missing. Add values, or series for 2 to 6 lines.';
    if (m.values && m.series) return 'field "series": use values or series, not both.';
    const n = m.labels.length;
    for (const s of m.series || [{ label: 'values', values: m.values }]) if (s.values.length !== n) return `field "${m.series ? 'series' : 'values'}": "${s.label}" has ${s.values.length} values for ${n} labels. Give one value per label.`;
    if (m.compare && m.compare.values.length !== n) return `field "compare.values": has ${m.compare.values.length} values for ${n} labels. Give one value per label.`;
    if (m.stack && (m.kind !== 'bars' || !m.series)) return 'field "stack": works for bars with series. Use kind "bars" and series, or remove stack.';
    if (m.bands) {
      if (m.series) return 'field "bands": works for one series. Use values, or remove bands.';
      const bs = [...m.bands].sort((a, b) => (a.from ?? -Infinity) - (b.from ?? -Infinity));
      for (let i = 0; i < bs.length; i++) {
        if (bs[i].from !== undefined && bs[i].to !== undefined && bs[i].from >= bs[i].to) return 'field "bands": a band needs from below to.';
        if (i && (bs[i - 1].to ?? Infinity) > (bs[i].from ?? -Infinity)) return 'field "bands": two bands overlap. Make the ranges separate.';
      }
    }
    if (m.group) {
      if (!m.labels.every(l => /^\d{4}-\d\d-\d\d$/.test(l))) return 'field "labels": group needs labels as dates YYYY-MM-DD, one per day, oldest first.';
    }
    if (m.agg && !m.group) return 'field "agg": needs group. Add group or remove agg.';
    if (m.now !== undefined && (m.now < 0 || m.now >= n)) return `field "now": ${m.now} is outside the ${n} labels.`;
    return null;
  },
  draw(m, c) {
    const mode = m.group ? c.ui.group || m.group : null;
    const unitText = c.interp(m.unit);
    let series = (m.series || [{ label: 'This period', values: m.values }]).map(s => ({ label: c.interp(s.label), values: s.values }));
    let labels = m.labels, cmp = m.compare ? m.compare.values : null, now = m.now;
    if (mode) ({ labels, series, cmp, now } = groupData(m, mode, m.labels, series, cmp, now));
    const multi = series.length > 1, stack = !!m.stack && multi && m.kind === 'bars', bands = m.bands || [], n = labels.length, id = c.id();
    const Wd = c.stage(250, 760), Hh = 176, x0 = 36, x1 = Wd - 8, y0 = 24, y1 = Hh - 28, slot = (x1 - x0) / n;
    const tops = stack ? labels.map((_, i) => series.reduce((a, s) => a + s.values[i], 0)) : series.flatMap(s => s.values);
    const all = [...tops, ...(cmp || []), ...(m.ref ? [m.ref.value] : [])];
    const max = niceMax(Math.max(...all)), min = Math.min(0, ...all), span = max - min || 1, y = v => y1 - (v - min) / span * (y1 - y0);
    const tone = v => { const b = bands.find(q => (q.from === undefined || v >= q.from) && (q.to === undefined || v < q.to)); return b ? TONE[b.tone] : null; };
    const unit = esc(unitText), color = i => (multi ? serC(i) : 'var(--ab-accent)');
    const grid = [0, 0.5, 1].map(f => { const v = min + f * span; return `<line x1="${x0}" x2="${x1}" y1="${y(v).toFixed(1)}" y2="${y(v).toFixed(1)}" stroke="var(--ab-line)"/><text x="${x0 - 6}" y="${(y(v) + 3).toFixed(1)}" text-anchor="end">${axisFmt(v)}</text>`; }).join('');
    const bandRects = bands.map(b => { const lo = b.from === undefined ? min : Math.max(min, b.from), hi = b.to === undefined ? max : Math.min(max, b.to); return hi > lo ? `<rect x="${x0}" y="${y(hi).toFixed(1)}" width="${x1 - x0}" height="${(y(lo) - y(hi)).toFixed(1)}" fill="${TONE[b.tone]}" opacity=".1"/>` : ''; }).join('');
    const every = Math.max(1, Math.ceil(n / Math.max(3, Math.floor((x1 - x0) / 46)))), xs = i => x0 + i * slot + slot / 2;
    const xl = labels.map((l, i) => (i % every === 0 ? `<text x="${xs(i).toFixed(1)}" y="${y1 + 15}" text-anchor="middle">${esc(l)}</text>` : '')).join('');
    const tip = i => [labels[i], ...series.map(s => `${multi ? `${s.label}: ` : ''}${fnum(+s.values[i].toFixed(2))} ${unitText}`), ...(stack ? [`Total: ${fnum(+tops[i].toFixed(2))} ${unitText}`] : []), ...(cmp ? [`${m.compare.label || 'Previous period'}: ${fnum(+cmp[i].toFixed(2))} ${unitText}`] : [])].join('\n');
    const rbar = (x, top, ww, h, r) => `M${x.toFixed(1)} ${(top + h).toFixed(1)}V${(top + r).toFixed(1)}a${r} ${r} 0 0 1 ${r} ${-r}h${(ww - 2 * r).toFixed(1)}a${r} ${r} 0 0 1 ${r} ${r}V${(top + h).toFixed(1)}z`;
    let marks = '';
    if (m.kind === 'bars') {
      const per = stack ? 1 : series.length, bw = Math.max(2, Math.min(24, slot * 0.7 / per - (per > 1 ? 2 : 0))), group = bw * per + (per - 1) * 2;
      marks = labels.map((_, i) => {
        const left = xs(i) - group / 2; let acc = 0;
        const bars = series.map((s, si) => {
          const v = s.values[i], fill = (!multi && tone(v)) || color(si), op = m.now === undefined || now === i ? 1 : 0.7;
          if (stack) { const base = acc; acc += v; const t = y(acc), h = Math.max(1, y(base) - t - (si ? 2 : 0)), last = si === series.length - 1; return `<path d="${last ? rbar(left, t, bw, h, Math.min(4, bw / 2)) : `M${left.toFixed(1)} ${(t + h).toFixed(1)}V${t.toFixed(1)}h${bw.toFixed(1)}V${(t + h).toFixed(1)}z`}" fill="${fill}" opacity="${op}"/>`; }
          const x = left + si * (bw + 2), t = y(Math.max(v, 0)), h = Math.max(1, Math.abs(y(0) - y(v)));
          return `<path class="ab-barm" d="${rbar(x, v >= 0 ? t : y(0), bw, h, Math.min(4, bw / 2))}" fill="${fill}" opacity="${op}"${now === i && !multi ? ' stroke="var(--ab-fg)" stroke-width="1.2"' : ''}/>`;
        }).join('');
        const cm = cmp ? `<line x1="${(left - 2).toFixed(1)}" x2="${(left + group + 2).toFixed(1)}" y1="${y(cmp[i]).toFixed(1)}" y2="${y(cmp[i]).toFixed(1)}" stroke="var(--ab-fg)" stroke-opacity=".7" stroke-width="2" stroke-linecap="round"/>` : '';
        return `<g class="ab-bh" tabindex="0" data-tip="${esc(tip(i))}"><rect x="${(x0 + i * slot).toFixed(1)}" y="${y0}" width="${slot.toFixed(1)}" height="${y1 - y0}" fill="transparent"/>${bars}${cm}</g>`;
      }).join('');
    } else {
      const path = vals => vals.map((v, i) => `${i ? 'L' : 'M'}${xs(i).toFixed(1)} ${y(v).toFixed(1)}`).join('');
      const lines = series.map((s, si) => {
        const cc = color(si), d = path(s.values), area = !multi ? `<path d="${d}L${xs(n - 1).toFixed(1)} ${y(min).toFixed(1)}L${xs(0).toFixed(1)} ${y(min).toFixed(1)}Z" fill="url(#${id})"/>` : '';
        return `${area}<path d="${d}" fill="none" stroke="${cc}" stroke-width="2" stroke-linejoin="round" stroke-linecap="round"/><circle cx="${xs(n - 1).toFixed(1)}" cy="${y(s.values[n - 1]).toFixed(1)}" r="4" fill="${cc}" stroke="var(--ab-card)" stroke-width="2"/>`;
      }).join('');
      const cl = cmp ? `<path d="${path(cmp)}" fill="none" stroke="var(--ab-muted)" stroke-width="1.5" stroke-linejoin="round" stroke-opacity=".9"/>` : '';
      const hits = labels.map((_, i) => `<g class="ab-hit" tabindex="0" data-tip="${esc(tip(i))}"><rect x="${(x0 + i * slot).toFixed(1)}" y="${y0}" width="${slot.toFixed(1)}" height="${y1 - y0}" fill="transparent"/><line x1="${xs(i).toFixed(1)}" x2="${xs(i).toFixed(1)}" y1="${y0}" y2="${y1}" stroke="var(--ab-outline)"/>${series.map((s, si) => `<circle cx="${xs(i).toFixed(1)}" cy="${y(s.values[i]).toFixed(1)}" r="4" fill="${(!multi && tone(s.values[i])) || color(si)}" stroke="var(--ab-card)" stroke-width="2"/>`).join('')}</g>`).join('');
      const nowDot = now !== undefined && !multi ? `<circle cx="${xs(now).toFixed(1)}" cy="${y(series[0].values[now]).toFixed(1)}" r="4.5" fill="${tone(series[0].values[now]) || 'var(--ab-accent)'}" stroke="var(--ab-card)" stroke-width="2"/>` : '';
      marks = `${cl}${lines}${nowDot}${hits}`;
    }
    const ref = m.ref ? `<line x1="${x0}" x2="${x1}" y1="${y(m.ref.value).toFixed(1)}" y2="${y(m.ref.value).toFixed(1)}" stroke="var(--ab-fg)" stroke-opacity=".55" stroke-width="1.5"/><text class="ab-halo" x="${x1}" y="${(y(m.ref.value) - 4).toFixed(1)}" text-anchor="end" style="fill:var(--ab-fg);font-size:10px">${esc(`${m.ref.label ? `${c.interp(m.ref.label)} ` : ''}${fnum(m.ref.value)}`)}</text>` : '';
    const bandText = b => (b.from !== undefined && b.to !== undefined ? `${fnum(b.from)} to ${fnum(b.to)}` : b.from !== undefined ? `above ${fnum(b.from)}` : `under ${fnum(b.to)}`);
    const keyOf = (cc, kind) => (kind === 'line' ? `<i class="ab-lk" style="background:${cc}"></i>` : `<i style="background:${cc}"></i>`);
    const items = [...(multi || cmp ? series.map((s, si) => `<span class="ab-lg">${keyOf(color(si), m.kind === 'bars' ? 'box' : 'line')}${esc(s.label)}</span>`) : []),
      ...(cmp ? [`<span class="ab-lg"><i class="ab-lk" style="background:var(--ab-fg);opacity:.7"></i>${esc(m.compare.label || 'Previous period')}</span>`] : []),
      ...bands.map(b => `<span class="ab-lg"><i style="background:${TONE[b.tone]}"></i>${esc(bandText(b))} ${unit}</span>`)];
    const grad = `<linearGradient id="${id}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="var(--ab-accent)" stop-opacity=".16"/><stop offset="1" stop-color="var(--ab-accent)" stop-opacity="0"/></linearGradient>`;
    const seg = m.group ? `<span class="ab-seg" role="group" aria-label="Group by">${['day', 'week', 'month'].map(g => `<button type="button" class="${mode === g ? 'ab-on' : ''}" aria-pressed="${mode === g}" data-h="${c.H(() => { c.ui.group = g; })}">${g[0].toUpperCase()}${g.slice(1)}</button>`).join('')}</span>` : '';
    const table = `<table class="ab-sr"><caption>${unit} by ${mode || 'label'}</caption><thead><tr><th>${mode || 'Label'}</th>${series.map(s => `<th>${esc(s.label)}</th>`).join('')}${cmp ? '<th>Previous</th>' : ''}</tr></thead><tbody>${labels.map((l, i) => `<tr><td>${esc(l)}</td>${series.map(s => `<td>${fnum(+s.values[i].toFixed(2))}</td>`).join('')}${cmp ? `<td>${fnum(+cmp[i].toFixed(2))}</td>` : ''}</tr>`).join('')}</tbody></table>`;
    return `<div class="ab-chartw">${seg || items.length ? `<div class="ab-calhead">${items.length ? `<div class="ab-legend">${items.join('')}</div>` : '<span></span>'}${seg}</div>` : ''}<svg class="ab-chart" viewBox="0 0 ${Wd} ${Hh}" width="${Wd}" height="${Hh}" role="img" aria-label="${esc(`Chart in ${unitText}, ${n} points`)}"><defs>${grad}</defs>${bandRects}${grid}${ref}${marks}${xl}<text x="2" y="9" text-anchor="start" style="font-size:10px">${unit}</text></svg>${table}</div>`;
  },
});
