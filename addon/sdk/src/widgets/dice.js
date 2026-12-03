/* dice: roll dice. */
const PIPS = { 1: [[2, 2]], 2: [[1, 1], [3, 3]], 3: [[1, 1], [2, 2], [3, 3]], 4: [[1, 1], [3, 1], [1, 3], [3, 3]], 5: [[1, 1], [3, 1], [2, 2], [1, 3], [3, 3]], 6: [[1, 1], [3, 1], [1, 2], [3, 2], [1, 3], [3, 3]] };
defineWidget('dice', {
  skeleton: 'lines',
  fields: { sides: 'num', count: 'num' },
  check: m => (m.sides !== undefined && (m.sides < 2 || m.sides > 100) ? 'field "sides": must be 2 to 100.' : m.count !== undefined && (m.count < 1 || m.count > 12) ? 'field "count": must be 1 to 12.' : null),
  draw(m, c) {
    const sides = m.sides || 6, count = m.count || 2;
    const vals = c.ui.vals = c.ui.vals || Array.from({ length: count }, (_, i) => (i * 3 + 4) % sides + 1);
    const face = v => `<svg viewBox="0 0 64 64" role="img" aria-label="${v}"><rect x="4" y="4" width="56" height="56" rx="12" fill="var(--ab-card)" stroke="var(--ab-outline)" stroke-width="2"/>${sides === 6 ? PIPS[v].map(([x, y]) => `<circle cx="${x * 16}" cy="${y * 16}" r="5.2" fill="var(--ab-fg)"/>`).join('') : `<text x="32" y="41" text-anchor="middle" style="font-size:24px;fill:var(--ab-fg)">${v}</text>`}</svg>`;
    return `<div class="ab-dice">${vals.map(face).join('')}</div><div class="ab-btnrow" style="justify-content:center"><span class="ab-pill" aria-live="polite">Total ${vals.reduce((a, b) => a + b, 0)}</span><button class="ab-btn ab-primary ab-sm" data-h="${c.H(() => { c.ui.vals = vals.map(() => 1 + Math.floor(Math.random() * sides)); })}">${ic('dice', 'sm')}Roll</button></div>`;
  },
});
