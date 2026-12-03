/* flow: an energy-distribution diagram with moving dots on each link, faster for bigger values. */
const FLOW_POS = { top_left: [60, 60], top: [170, 60], top_right: [280, 60], left: [60, 170], center: [170, 170], right: [280, 170], bottom_left: [60, 280], bottom: [170, 280], bottom_right: [280, 280] };
const FLOW_C = { solar: 'var(--amber)', grid: 'var(--blue)', battery: 'var(--pink)', home: 'var(--ab-accent)', ev: 'var(--violet)', car: 'var(--violet)', gas: 'var(--dim)', water: 'var(--teal)' };
const powerText = (v, unit, thr) => (unit === 'W' && Math.abs(v) >= thr ? [fnum(+(v / 1000).toFixed(1)), 'kW'] : [fnum(+v.toFixed(2)), unit || '']);

defineWidget('flow', {
  skeleton: 'block',
  fields: {
    nodes: { list: { id: 'str', icon: 'str', label: 'str', value: 'val', unit: 'str', pos: Object.keys(FLOW_POS) }, req: ['id', 'icon', 'label', 'value', 'pos'], noEntity: true, min: 2, what: 'nodes' },
    links: { list: { from: 'str', to: 'str', value: 'val' }, req: ['from', 'to', 'value'], noEntity: true, what: 'links' },
    unit: 'str', threshold: 'num',
    devices: { list: { icon: 'str', label: 'str', value: 'val', unit: 'str' }, req: ['icon', 'label', 'value'], noEntity: true, max: 4, what: 'devices' },
  },
  req: ['nodes', 'links'],
  check: m => {
    const ids = new Set(m.nodes.map(n => n.id));
    for (const l of m.links) if (!ids.has(l.from) || !ids.has(l.to)) return `field "links": "${!ids.has(l.from) ? l.from : l.to}" is not a node id. Use one of ${[...ids].join(', ')}.`;
    if (!m.nodes.some(n => n.pos === 'center')) return 'field "nodes": one node needs pos "center".';
    return null;
  },
  draw(m, c) {
    const thr = m.threshold ?? 1000, devs = m.devices || [];
    const nodes = Object.fromEntries(m.nodes.map(n => [n.id, n]));
    const col = n => FLOW_C[n.id] || FLOW_C[n.icon] || (n.pos === 'center' ? 'var(--ab-accent)' : 'var(--dim)');
    const vals = m.links.map(l => Math.abs(N(c.val(l.value))) || 0), vmax = Math.max(...vals, 0.0001), now = performance.now() / 1000;
    const unit = m.unit ? c.interp(m.unit) : 'W';
    const links = m.links.map((l, i) => {
      const a = nodes[l.from], b = nodes[l.to];
      let [ax, ay] = FLOW_POS[a.pos], [bx, by] = FLOW_POS[b.pos];
      const d = Math.hypot(bx - ax, by - ay), ux = (bx - ax) / d, uy = (by - ay) / d;
      // A link that would pass through a node between its ends bends round it.
      let bend = 0;
      for (const o of m.nodes) {
        if (o === a || o === b) continue;
        const [ox, oy] = FLOW_POS[o.pos], side = (ox - ax) * uy - (oy - ay) * ux, along = (ox - ax) * ux + (oy - ay) * uy;
        if (along > 0 && along < d && Math.abs(side) < 38) bend = side > 0 ? -90 : 90;
      }
      ax += ux * 30; ay += uy * 30; bx -= ux * 30; by -= uy * 30;
      const mx = (ax + bx) / 2 - uy * bend, my = (ay + by) / 2 + ux * bend;
      const path = bend ? `M${ax.toFixed(1)} ${ay.toFixed(1)}Q${mx.toFixed(1)} ${my.toFixed(1)} ${bx.toFixed(1)} ${by.toFixed(1)}` : `M${ax.toFixed(1)} ${ay.toFixed(1)}L${bx.toFixed(1)} ${by.toFixed(1)}`, cc = col(a), v = vals[i];
      const sg = Math.sign(bend), lx = bend ? (ax + 2 * mx + bx) / 4 - uy * sg * 13 : (ax + bx) / 2 + uy * 13, ly = bend ? (ay + 2 * my + by) / 4 + ux * sg * 13 + 3 : (ay + by) / 2 - ux * 13 + 3;
      if (v === 0) return `<path d="${path}" stroke="var(--ab-outline)" stroke-width="1.5" stroke-opacity=".7" fill="none"/>`;
      const dur = (4.2 - 3 * v / vmax).toFixed(2);
      const dots = c.reduced ? '' : [0, 0.5].map(o => `<circle r="3.6" fill="${cc}"><animateMotion dur="${dur}s" repeatCount="indefinite" begin="${(-((now / dur + o) % 1) * dur).toFixed(2)}s" path="${path}"/></circle>`).join('');
      const [lt, lu] = powerText(v, unit, thr);
      return `<path d="${path}" stroke="${cc}" stroke-opacity=".45" stroke-width="2" fill="none"/>${dots}<text x="${lx.toFixed(1)}" y="${ly.toFixed(1)}" text-anchor="middle" class="ab-halo" style="font-size:11px;fill:var(--ab-muted)">${esc(lt)}${lu ? ` ${esc(lu)}` : ''}</text>`;
    }).join('');
    // Each label takes the side (below, above, right, left) farthest from every link and inside the drawing.
    const segs = m.links.map(l => [FLOW_POS[nodes[l.from].pos], FLOW_POS[nodes[l.to].pos]]);
    const devX = i => 340 * (i + 0.5) / devs.length;
    for (let i = 0; i < devs.length; i++) segs.push([FLOW_POS.center, [devX(i), 280]]);
    const segDist = (px, py, [[ax, ay], [bx, by]]) => { const dx = bx - ax, dy = by - ay, t = clamp(((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy), 0, 1); return Math.hypot(px - ax - t * dx, py - ay - t * dy); };
    const labelAt = (n, text) => {
      const [x, y] = FLOW_POS[n.pos], r = n.pos === 'center' ? 30 : 26, half = text.length * 2.7 + 2;
      const cands = [[x, y + r + 14, 'middle', 0], [x, y - r - 8, 'middle', 0], [x + r + 6, y + 4, 'start', half], [x - r - 6, y + 4, 'end', half]];
      let best = null;
      for (const [lx, ly, anchor] of cands) {
        const cx = anchor === 'start' ? lx + half : anchor === 'end' ? lx - half : lx, hw = anchor === 'middle' ? half : half * 2;
        const fits = cx - half >= 4 && cx + half <= 336;
        const dd = Math.min(...segs.map(sg => Math.min(...[-hw / 2, 0, hw / 2].map(o => segDist(cx + o * (anchor === 'middle' ? 2 : 1), ly - 3, sg)))), 99);
        if (fits && dd >= 12) return { lx, ly, anchor };
        if (fits && (!best || dd > best.d)) best = { lx, ly, anchor, d: dd };
      }
      return best || { lx: x, ly: y + r + 14, anchor: 'middle' };
    };
    const circles = m.nodes.map(n => {
      const [x, y] = FLOW_POS[n.pos], r = n.pos === 'center' ? 30 : 26, v = c.val(n.value);
      const idle = n.pos !== 'center' && !m.links.some((l, i) => (l.from === n.id || l.to === n.id) && vals[i] > 0), cc = idle ? 'var(--ab-outline)' : col(n);
      const lab = labelAt(n, c.interp(n.label)), num = parseFloat(String(v)), [vt, vu] = n.unit && Number.isFinite(num) ? powerText(num, n.unit, thr) : [show1(v), n.unit || ''];
      return `<g><circle cx="${x}" cy="${y}" r="${r}" fill="var(--ab-card)" stroke="${cc}" stroke-width="${idle ? 1.5 : 2.5}"/><svg x="${x - 11}" y="${y - 19}" width="22" height="22" viewBox="0 0 24 24" class="ab-ic" style="color:${idle ? 'var(--ab-faint)' : cc}">${iconInner(n.icon)}</svg>
        <text x="${x}" y="${y + 13}" text-anchor="middle" style="font-size:11px;font-weight:500;fill:var(--ab-fg)">${esc(vt)}${vu ? `<tspan style="font-size:9px;fill:var(--ab-muted)"> ${esc(vu)}</tspan>` : ''}</text>
        <text x="${lab.lx}" y="${lab.ly}" text-anchor="${lab.anchor}" class="ab-halo" style="font-size:11px;fill:var(--ab-muted)">${c.tx(n.label)}</text></g>`;
    }).join('');
    const deviceBits = devs.map((d, i) => {
      const x = devX(i), y = 280, cc = serC(i + 2), raw = c.val(d.value), num = parseFloat(String(raw)), [vt, vu] = d.unit && Number.isFinite(num) ? powerText(num, d.unit, thr) : [show1(raw), d.unit || ''];
      const live = !(Number.isFinite(num) && num === 0), dx = x - FLOW_POS.center[0], path = `M${FLOW_POS.center[0] + dx * 0.12} ${FLOW_POS.center[1] + 30}L${x} ${y - 20}`;
      const dots = c.reduced || !live ? '' : `<circle r="3" fill="${cc}"><animateMotion dur="${(3 + i * 0.4).toFixed(1)}s" repeatCount="indefinite" path="${path}"/></circle>`;
      return `<g><path d="${path}" stroke="${live ? cc : 'var(--ab-outline)'}" stroke-opacity="${live ? 0.45 : 0.7}" stroke-width="${live ? 2 : 1.5}" fill="none"/>${dots}<circle cx="${x}" cy="${y}" r="20" fill="var(--ab-card)" stroke="${live ? cc : 'var(--ab-outline)'}" stroke-width="${live ? 2.5 : 1.5}"/>
        <svg x="${x - 9}" y="${y - 15}" width="18" height="18" viewBox="0 0 24 24" class="ab-ic" style="color:${live ? cc : 'var(--ab-faint)'}">${iconInner(d.icon)}</svg>
        <text x="${x}" y="${y + 11}" text-anchor="middle" style="font-size:9.5px;font-weight:500;fill:var(--ab-fg)">${esc(vt)}${vu ? `<tspan style="font-size:8px;fill:var(--ab-muted)"> ${esc(vu)}</tspan>` : ''}</text>
        <text x="${x}" y="${y + 34}" text-anchor="middle" class="ab-halo" style="font-size:10.5px;fill:var(--ab-muted)">${c.tx(d.label)}</text></g>`;
    }).join('');
    const ys = m.nodes.map(n => FLOW_POS[n.pos][1]).concat(devs.length ? [280] : []), top = Math.min(...ys) - 54, bottom = Math.max(...ys) + (devs.length ? 62 : 54);
    return `<div class="ab-flow"><svg viewBox="0 ${top} 340 ${bottom - top}" role="img" aria-label="Energy flow">${links}${deviceBits}${circles}</svg></div>`;
  },
});
