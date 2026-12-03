/* sankey: where a quantity goes. Nodes sit in columns, ribbons are sized by value, and what is not accounted for is a grey "other" node. */
defineWidget('sankey', {
  skeleton: 'block',
  fields: {
    nodes: { list: { id: 'str', label: 'str' }, req: ['id', 'label'], noEntity: true, min: 2, max: 8, what: 'nodes' },
    links: { list: { from: 'str', to: 'str', value: 'val' }, req: ['from', 'to'], noEntity: true, max: 24, what: 'links' },
    unit: 'str', other: 'str',
  },
  req: ['nodes', 'links'],
  check: m => {
    const ids = new Set(m.nodes.map(n => n.id));
    if (ids.size !== m.nodes.length) return 'field "nodes": two nodes share an id. Give each node its own id.';
    for (const l of m.links) if (!ids.has(l.from) || !ids.has(l.to)) return `field "links": "${!ids.has(l.from) ? l.from : l.to}" is not a node id. Use one of ${[...ids].join(', ')}.`;
    const col = Object.fromEntries(m.nodes.map(n => [n.id, 0]));
    for (let i = 0; i < m.nodes.length; i++) for (const l of m.links) col[l.to] = Math.max(col[l.to], col[l.from] + 1);
    if (m.links.some(l => col[l.to] <= col[l.from])) return 'field "links": a link loops back. Links only go forward.';
    if (Math.max(...Object.values(col)) + 1 > 4) return 'field "links": the diagram has more than 4 columns. Shorten the chain.';
    for (const n of m.nodes) if (!m.links.some(l => l.from === n.id || l.to === n.id)) return `field "nodes": "${n.id}" has no link. Every node needs a link.`;
    return null;
  },
  draw(m, c) {
    const unit = m.unit ? c.interp(m.unit) : '';
    const W = c.stage(280, 620), L = Math.round(W * 0.2), R = Math.round(W * 0.27), NW = 10, LH = 27, MINH = 5;
    const nodes = m.nodes.map((n, i) => ({ id: n.id, label: c.interp(n.label), color: serC(i), in: 0, out: 0, col: 0 }));
    const byId = Object.fromEntries(nodes.map(n => [n.id, n]));
    // A link with no reading (zero, negative or unavailable) is left out, so a missing entity does not break the diagram.
    const links = m.links.map(l => ({ a: byId[l.from], b: byId[l.to], v: N(c.val(l.value)) })).filter(l => l.a && l.b && Number.isFinite(l.v) && l.v > 0);
    for (const l of links) { l.a.out += l.v; l.b.in += l.v; }
    const otherLabel = m.other === undefined ? 'Other' : m.other;
    if (otherLabel) {
      for (const n of [...nodes]) {
        const rest = n.in - n.out;
        if (n.out > 0 && rest > n.in * 0.005) { const o = { id: `${n.id}~other`, label: otherLabel, color: 'var(--ab-faint)', in: rest, out: 0, col: 0 }; nodes.push(o); links.push({ a: n, b: o, v: rest }); n.out += rest; }
      }
    }
    const live = nodes.filter(n => n.in + n.out > 0);
    if (!links.length) return '<div class="ab-sub">No readings to draw yet.</div>';
    for (let i = 0; i < live.length; i++) for (const l of links) l.b.col = Math.max(l.b.col, l.a.col + 1);
    const ncol = Math.max(...live.map(n => n.col)) + 1, cols = Array.from({ length: ncol }, (_, i) => live.filter(n => n.col === i));
    for (const n of live) n.tot = Math.max(n.in, n.out);
    const place = k => cols.map(list => { let y = 0; list.forEach((n, i) => { n.h = Math.max(MINH, n.tot * k); if (i) y += Math.max(8, LH - (list[i - 1].h + n.h) / 2); n.y = y; y += n.h; }); return y; });
    const Hp = clamp(Math.max(...cols.map(x => x.length)) * 38, 160, 300);
    let lo = 0, hi = 1e6 / Math.min(...live.map(n => n.tot));
    for (let i = 0; i < 40; i++) { const mid = (lo + hi) / 2; if (Math.max(...place(mid)) <= Hp) lo = mid; else hi = mid; }
    const heights = place(lo), k = lo;
    cols.forEach((list, ci) => { const off = (Hp - heights[ci]) / 2 + 6; for (const n of list) { n.y += off; n.x = L + ci * ((W - L - R - NW) / Math.max(1, ncol - 1)); } });
    for (const n of live) { n.oy = n.y; n.iy = n.y; }
    const sorted = [...links].sort((p, q) => p.b.y - q.b.y || p.a.y - q.a.y);
    const gid = c.id();
    const ribbons = sorted.map((l, i) => {
      const th = Math.max(1, l.v * k), y0 = l.a.oy + th / 2, y1 = l.b.iy + th / 2, x0 = l.a.x + NW, x1 = l.b.x, xm = (x0 + x1) / 2;
      l.a.oy += th; l.b.iy += th;
      const pct = l.a.out ? Math.round(100 * l.v / l.a.out) : 100;
      return `<linearGradient id="${gid}-${i}" gradientUnits="userSpaceOnUse" x1="${x0.toFixed(1)}" x2="${x1.toFixed(1)}" y1="0" y2="0"><stop offset="0" stop-color="${l.a.color}" stop-opacity=".36"/><stop offset="1" stop-color="${l.b.color}" stop-opacity=".36"/></linearGradient>
        <path class="ab-skl" tabindex="0" d="M${x0.toFixed(1)} ${y0.toFixed(1)}C${xm.toFixed(1)} ${y0.toFixed(1)} ${xm.toFixed(1)} ${y1.toFixed(1)} ${x1.toFixed(1)} ${y1.toFixed(1)}" fill="none" stroke="url(#${gid}-${i})" stroke-width="${th.toFixed(1)}" data-tip="${esc(`${l.a.label} to ${l.b.label}: ${fnum(+l.v.toFixed(2))}${unit ? ` ${unit}` : ''} (${pct}% of ${l.a.label})`)}"/>`;
    }).join('');
    const maxChars = Math.floor((ncol > 1 ? L : W) / 6.2);
    const boxes = live.map(n => {
      const first = n.col === 0, mid = n.y + n.h / 2, lx = first ? n.x - 6 : n.x + NW + 6;
      const v = `${fnum(+n.tot.toFixed(2))}${unit ? ` ${unit}` : ''}`;
      return `<g class="ab-skn" tabindex="0" data-tip="${esc(`${n.label}: ${v}`)}"><rect x="${n.x}" y="${n.y.toFixed(1)}" width="${NW}" height="${n.h.toFixed(1)}" rx="3" fill="${n.color}"/>
        <text class="ab-halo" x="${lx.toFixed(1)}" y="${(mid - 2).toFixed(1)}" text-anchor="${first ? 'end' : 'start'}" style="font-size:11.5px;fill:var(--ab-fg)">${esc(trunc(n.label, first ? maxChars : Math.floor(R / 6.2)))}</text>
        <text class="ab-halo" x="${lx.toFixed(1)}" y="${(mid + 10).toFixed(1)}" text-anchor="${first ? 'end' : 'start'}" style="font-size:10.5px;fill:var(--ab-muted)">${esc(v)}</text></g>`;
    }).join('');
    const label = `Flow from ${live.filter(n => n.col === 0).map(n => n.label).join(', ')}: ${sorted.filter(l => l.a.col === 0).map(l => `${l.b.label} ${fnum(+l.v.toFixed(2))}`).join(', ')} ${unit}`;
    return `<div class="ab-sk"><svg viewBox="0 0 ${W} ${Hp + 12}" width="${W}" height="${Hp + 12}" role="img" aria-label="${esc(label)}">${ribbons}${boxes}</svg></div>`;
  },
});
