/* calculator: a keypad calculator; typing drives it when focus is not in a field. */
const cfmt = n => (Number.isFinite(n) ? String(parseFloat(n.toPrecision(12))) : 'Error');
const capply = (a, op, b) => (op === '+' ? a + b : op === '−' ? a - b : op === '×' ? a * b : b === 0 ? NaN : a / b);
const CALC_KEYS = ['C', '±', '%', '÷', '7', '8', '9', '×', '4', '5', '6', '−', '1', '2', '3', '+', '0', '.', '='];
const CALC_LABEL = { C: 'Clear', '±': 'Change sign', '%': 'Percent', '÷': 'Divide', '×': 'Multiply', '−': 'Subtract', '+': 'Add', '.': 'Decimal point', '=': 'Equals' };
const CALC_TYPED = { '*': '×', x: '×', '/': '÷', '-': '−', '+': '+', Enter: '=', '=': '=', '.': '.', ',': '.', '%': '%', Backspace: '⌫', Delete: 'C', Escape: 'C' };

function calcKey(k, s) {
  if (s.cur === 'Error' && k !== 'C') return;
  if (/^[0-9.]$/.test(k)) {
    if (s.fresh) { s.cur = k === '.' ? '0.' : k; s.fresh = false; }
    else if (k === '.' ? !s.cur.includes('.') : s.cur.replace(/[-.]/g, '').length < 12) s.cur = s.cur === '0' && k !== '.' ? k : s.cur + k;
  } else if ('+−×÷'.includes(k)) {
    if (s.op && !s.fresh) { s.acc = capply(s.acc, s.op, +s.cur); s.cur = cfmt(s.acc); }
    else if (!s.op) s.acc = +s.cur;
    s.op = s.cur === 'Error' ? null : k; s.fresh = true;
  } else if (k === '=') {
    if (s.op) { const b = +s.cur, r = capply(s.acc, s.op, b); s.history = [`${cfmt(s.acc)} ${s.op} ${cfmt(b)} = ${cfmt(r)}`, ...s.history].slice(0, 4); Object.assign(s, { cur: cfmt(r), acc: null, op: null, fresh: true }); }
  } else if (k === 'C') Object.assign(s, { cur: '0', acc: null, op: null, fresh: true });
  else if (k === '±') { if (s.cur !== '0') s.cur = s.cur.startsWith('-') ? s.cur.slice(1) : `-${s.cur}`; }
  else if (k === '%') { s.cur = cfmt(+s.cur / 100); s.fresh = true; }
  else if (k === '⌫' && !s.fresh) { s.cur = s.cur.slice(0, -1); if (s.cur === '' || s.cur === '-') s.cur = '0'; }
}

function calcInner(s, hid) {
  const cls = k => (k === '=' ? 'ab-eq' : '+−×÷'.includes(k) ? 'ab-op' : 'C±%'.includes(k) ? 'ab-fn' : k === '0' ? 'ab-zero' : '');
  return `<div class="ab-calc-screen" aria-live="polite"><div class="ab-calc-line">${s.op ? `${esc(cfmt(s.acc))} ${s.op}` : '&nbsp;'}</div><div class="ab-calc-cur">${esc(s.cur)}</div></div>
    <div class="ab-keys">${CALC_KEYS.map(k => `<button type="button" class="ab-key ${cls(k)}" data-key="${k}" data-h="${hid}"${CALC_LABEL[k] ? ` aria-label="${CALC_LABEL[k]}"` : ''}>${k}</button>`).join('')}</div>
    <div class="ab-hist">${s.history.length ? s.history.map(h => `<div>${esc(h)}</div>`).join('') : '<div class="ab-faint">Results appear here</div>'}</div>`;
}

defineWidget('calculator', {
  skeleton: 'block',
  fields: {},
  draw(m, c) {
    const s = c.ui.calc = c.ui.calc || { cur: '0', acc: null, op: null, fresh: true, history: [] };
    const cid = `calc-${c.path}`;
    const press = k => {
      calcKey(k, s);
      const root = c.scope.host.querySelector(`[data-calc="${cid}"]`);
      if (root) { root.innerHTML = calcInner(s, root.dataset.hid); const again = root.querySelector(`[data-key="${CSS.escape(k)}"]`); if (again && document.activeElement && root.contains(document.activeElement) === false && c.ui.hadFocus) again.focus(); }
    };
    const hid = c.h((el) => { c.ui.hadFocus = true; press(el.dataset.key); });
    c.scope.listen(document, 'keydown', e => {
      const root = c.scope.host.querySelector(`[data-calc="${cid}"]`);
      if (!root || (e.target instanceof Element && e.target.closest('input, select, textarea, dialog'))) return;
      if (e.target instanceof Element && e.target.closest('button') && (e.key === 'Enter' || e.key === ' ')) return;
      const k = /^[0-9]$/.test(e.key) ? e.key : CALC_TYPED[e.key];
      if (k) { e.preventDefault(); c.ui.hadFocus = false; press(k); }
    }, `calc-key-${cid}`);
    return `<div class="ab-calc" data-calc="${cid}" data-hid="${hid}">${calcInner(s, hid)}</div>`;
  },
});
