/* floorplan: a plan on a 12 by 8 grid whose rooms light up, show a reading and take a tap or a selection. */
defineWidget('floorplan', {
  skeleton: 'block',
  fields: {
    rooms: { list: { name: 'str', x: 'num', y: 'num', w: 'num', h: 'num', on: 'cond', value: 'val', tone: TONES, action: 'act' }, req: ['name', 'x', 'y', 'w', 'h'], noEntity: true, min: 1, what: 'rooms' },
    select: 'key',
  },
  req: ['rooms'],
  bindFields: ['select'],
  check: m => {
    const rs = m.rooms;
    for (let i = 0; i < rs.length; i++) {
      const r = rs[i];
      if (r.x < 0 || r.y < 0 || r.x + r.w > 12 || r.y + r.h > 8) return `field "rooms[${i}]": "${r.name}" leaves the 12 by 8 grid. Move or resize it.`;
      for (let j = i + 1; j < rs.length; j++) { const o = rs[j]; if (r.x < o.x + o.w && o.x < r.x + r.w && r.y < o.y + o.h && o.y < r.y + r.h) return `field "rooms[${j}]": "${o.name}" overlaps "${r.name}". Rooms must not overlap.`; }
    }
    if (m.select && rs.some(r => r.action)) return 'field "select": rooms cannot have an action when select is set. Remove the actions.';
    return null;
  },
  draw(m, c) {
    const gid = c.id(), CELL = 40;
    // The plan scales with its card, so text is sized in plan units to stay about 11px on screen.
    const avail = c.stage(200, 480), k = 480 / Math.max(200, avail), fit = (t, ww, base) => Math.max(8.5 * k, Math.min(base * k, (ww - 16) / (String(t).length * 0.56)));
    const sel = m.select ? c.st[m.select] : null;
    const rooms = m.rooms.map(r => {
      const on = r.on === undefined ? false : c.cond(r.on), x = r.x * CELL + 3, y = r.y * CELL + 3, ww = r.w * CELL - 6, hh = r.h * CELL - 6, picked = !!sel && sel.includes(r.name);
      const stroke = picked ? 'var(--ab-accent)' : r.tone ? TONE[r.tone] : on ? 'color-mix(in srgb,var(--ab-amber) 70%,transparent)' : 'var(--ab-line)';
      const fill = picked ? 'color-mix(in srgb,var(--ab-accent) 24%,var(--ab-chip))' : on ? `url(#${gid})` : r.tone ? `color-mix(in srgb,${TONE[r.tone]} 14%,var(--ab-chip))` : 'var(--ab-chip)';
      const h = r.action ? c.A(r.action, { label: c.interp(r.name) }) : sel ? c.H(() => { c.scope.setLocal(m.select, picked ? sel.filter(n => n !== r.name) : [...sel, r.name]); }) : null;
      const value = r.value !== undefined ? String(c.val(r.value)) : '';
      return `<g class="ab-room ${h !== null ? 'ab-act' : ''}"${h !== null ? ` data-h="${h}" role="${sel ? 'checkbox' : 'button'}" ${sel ? `aria-checked="${picked}"` : ''} tabindex="0" aria-label="${esc(c.interp(r.name))}"` : ''}><rect class="ab-r" x="${x}" y="${y}" width="${ww}" height="${hh}" rx="8" fill="${fill}" stroke="${stroke}" stroke-width="${picked ? 2.5 : 1.5}"/>
        ${picked ? `<circle cx="${x + ww - 14 * k}" cy="${y + 14 * k}" r="${(9 * k).toFixed(1)}" fill="var(--ab-accent)"/><svg x="${x + ww - 14 * k - 6 * k}" y="${y + 14 * k - 6 * k}" width="${(12 * k).toFixed(1)}" height="${(12 * k).toFixed(1)}" viewBox="0 0 24 24" class="ab-ic" style="color:#fff;stroke-width:3">${iconInner('check')}</svg>` : ''}
        <text x="${x + 8}" y="${y + 8 + 11 * k}" style="font-size:${fit(c.interp(r.name), ww, 12).toFixed(1)}px;font-weight:500;fill:var(--ab-fg)">${c.tx(r.name)}</text>${value ? `<text x="${x + 8}" y="${y + hh - 8}" style="font-size:${fit(value, ww - 20 * k, 11.5).toFixed(1)}px;fill:var(--ab-muted)">${esc(value)}</text>` : ''}
        ${on ? `<svg x="${x + ww - 8 - 15 * k}" y="${y + hh - 8 - 15 * k}" width="${(15 * k).toFixed(1)}" height="${(15 * k).toFixed(1)}" viewBox="0 0 24 24" class="ab-ic" style="color:var(--ab-amber)">${iconInner('bulb')}</svg>` : ''}</g>`;
    }).join('');
    return `<div class="ab-plan"><svg viewBox="0 0 480 320" role="img" aria-label="Floor plan"><defs><radialGradient id="${gid}" cx=".5" cy=".45" r=".75"><stop offset="0" stop-color="#ffc046" stop-opacity=".55"/><stop offset="1" stop-color="#ff9800" stop-opacity=".12"/></radialGradient></defs>
      <rect x="1" y="1" width="478" height="318" rx="10" fill="none" stroke="var(--ab-outline)" stroke-width="2"/>${rooms}</svg>${sel ? `<div class="ab-sub" style="margin-top:6px" aria-live="polite">${sel.length ? `Selected: ${esc(sel.join(', '))}` : 'Tap rooms to choose them.'}</div>` : ''}</div>`;
  },
});
