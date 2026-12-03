// A small terminal view for the sign-in relay: handles text, carriage return, backspace, erase-line and basic colours; every other escape is dropped.
const CLS = { 31: 'x', 91: 'x', 32: 'h', 92: 'h', 36: 'h', 96: 'h', 90: 'd', 2: 'd' };
const esc = s => s.replace(/[&<>]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;' }[c]));

export function createTerm(send) {
  let el = null;
  const lines = [[]];
  let row = 0, col = 0, cls = '', pend = '';
  const dec = new TextDecoder();
  const L = () => lines[row];
  function put(ch) { L()[col++] = { ch, cls }; }
  function csi(params, fin) {
    const n = parseInt(params, 10);
    if (fin === 'm') {
      const codes = params === '' ? [0] : params.split(';').map(Number);
      for (const c of codes) { if (c === 0 || c === 39 || c === 22) cls = ''; else if (CLS[c]) cls = CLS[c]; }
    } else if (fin === 'K') { if (n === 2) lines[row] = []; else L().length = col; }
    else if (fin === 'C') col += n || 1;
    else if (fin === 'D') col = Math.max(0, col - (n || 1));
    else if (fin === 'G') col = Math.max(0, (n || 1) - 1);
  }
  function write(bytes) {
    pend += typeof bytes === 'string' ? bytes : dec.decode(bytes, { stream: true });
    let i = 0;
    while (i < pend.length) {
      const c = pend[i];
      if (c === '\x1b') {
        const nx = pend[i + 1];
        if (nx === undefined) break;
        if (nx === '[') {
          let j = i + 2;
          while (j < pend.length && !/[@-~]/.test(pend[j])) j++;
          if (j >= pend.length) break;
          csi(pend.slice(i + 2, j).replace(/[?>=]/g, ''), pend[j]); i = j + 1; continue;
        }
        if (nx === ']') {
          let j = i + 2;
          while (j < pend.length && pend[j] !== '\x07' && !(pend[j] === '\x1b' && pend[j + 1] === '\\')) j++;
          if (j >= pend.length) break;
          i = pend[j] === '\x07' ? j + 1 : j + 2; continue;
        }
        i += 2; continue;
      }
      i++;
      if (c === '\r') col = 0;
      else if (c === '\n') { row++; if (!lines[row]) lines[row] = []; col = 0; }
      else if (c === '\b') col = Math.max(0, col - 1);
      else if (c >= ' ') put(c);
    }
    pend = pend.slice(i);
    if (lines.length > 400) { lines.splice(0, lines.length - 400); row = lines.length - 1; }
    draw();
  }
  function draw() {
    if (!el) return;
    el.innerHTML = lines.map(l => {
      let out = '', cur = null, buf = '';
      for (const g of l) {
        const c = g ? g.cls : '', ch = g ? g.ch : ' ';
        if (c !== cur) { if (buf) out += cur ? `<span class="${cur}">${esc(buf)}</span>` : esc(buf); buf = ''; cur = c; }
        buf += ch;
      }
      if (buf) out += cur ? `<span class="${cur}">${esc(buf)}</span>` : esc(buf);
      return out;
    }).join('\n');
    el.scrollTop = el.scrollHeight;
  }
  const KEYS = { Enter: '\r', Backspace: '\x7f', Tab: '\t', Escape: '\x1b', ArrowUp: '\x1b[A', ArrowDown: '\x1b[B', ArrowRight: '\x1b[C', ArrowLeft: '\x1b[D' };
  const onKey = e => {
    let s = KEYS[e.key];
    if (!s && e.ctrlKey && e.key.length === 1 && /[a-z]/i.test(e.key) && e.key.toLowerCase() !== 'v') s = String.fromCharCode(e.key.toLowerCase().charCodeAt(0) - 96);
    if (!s && e.key.length === 1 && !e.ctrlKey && !e.metaKey) s = e.key;
    if (s) { e.preventDefault(); send(s); }
  };
  const onPaste = e => { const t = e.clipboardData && e.clipboardData.getData('text'); if (t) { e.preventDefault(); send(t); } };
  return {
    write, draw,
    bind(node) { el = node; if (el) { el.addEventListener('keydown', onKey); el.addEventListener('paste', onPaste); } draw(); },
    clear() { lines.length = 1; lines[0] = []; row = col = 0; draw(); }
  };
}
