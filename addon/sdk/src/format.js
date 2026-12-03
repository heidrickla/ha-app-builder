/* Text, values, expressions and conditions of samples/SCHEMA.md: {key}, {key|fmt}, {=expr}, $key, =expr, !$key. */
const esc = s => String(s).replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));
const hash = s => [...String(s)].reduce((h, c) => (h * 31 + c.charCodeAt(0)) >>> 0, 7);
const N = v => (typeof v === 'boolean' ? +v : typeof v === 'number' ? v : v === null || v === undefined || v === '' ? NaN : Number(v));
const mmss = s => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, '0')}`;

/* Text that came from an entity is marked so its braces and leading $ or = are never read as bindings. */
const LIT = '';
const lit = s => LIT + String(s).replace(/\{/g, '').replace(/\}/g, '');
const unlit = s => String(s).replace(//g, '{').replace(//g, '}').replace(//g, '');

const OPS = ['<=', '>=', '==', '!=', '&&', '||', '+', '-', '*', '/', '%', '(', ')', '<', '>', '!', '?', ':', ','];
const FNS_EXPR = { min: Math.min, max: Math.max, round: (x, d = 0) => Math.round(x * 10 ** d) / 10 ** d, floor: Math.floor, ceil: Math.ceil, abs: Math.abs };

function evalExpr(src, st) {
  const t = []; let i = 0;
  while (i < src.length) {
    const c = src[i];
    if (/\s/.test(c)) { i++; continue; }
    if (/[0-9.]/.test(c)) { let j = i; while (j < src.length && /[0-9.]/.test(src[j])) j++; t.push({ n: parseFloat(src.slice(i, j)) }); i = j; continue; }
    if (/[A-Za-z_]/.test(c)) { let j = i; while (j < src.length && /\w/.test(src[j])) j++; t.push({ id: src.slice(i, j) }); i = j; continue; }
    const op = OPS.find(o => src.startsWith(o, i));
    if (!op) return NaN;
    t.push({ op }); i += op.length;
  }
  let p = 0;
  const peek = o => t[p] && t[p].op === o, eat = o => peek(o) && ++p;
  const LV = [['||'], ['&&'], ['<', '<=', '>', '>=', '==', '!='], ['+', '-'], ['*', '/', '%']];
  const ap = (o, a, b) => {
    a = N(a); b = N(b);
    switch (o) {
      case '||': return a || b; case '&&': return a && b; case '<': return +(a < b); case '<=': return +(a <= b); case '>': return +(a > b);
      case '>=': return +(a >= b); case '==': return +(a === b); case '!=': return +(a !== b); case '+': return a + b; case '-': return a - b;
      case '*': return a * b; case '/': return a / b; default: return a % b;
    }
  };
  const tern = () => { const c = bin(0); if (eat('?')) { const a = tern(); eat(':'); const b = tern(); return N(c) ? a : b; } return c; };
  const bin = l => { if (l === LV.length) return un(); let a = bin(l + 1); for (;;) { const o = LV[l].find(peek); if (!o) return a; p++; a = ap(o, a, bin(l + 1)); } };
  const un = () => (eat('-') ? -N(un()) : eat('!') ? +!N(un()) : prim());
  const prim = () => {
    const k = t[p++];
    if (!k) return NaN;
    if ('n' in k) return k.n;
    if (k.op === '(') { const v = tern(); eat(')'); return v; }
    if (k.id) {
      if (eat('(')) { const args = []; if (!eat(')')) { do args.push(N(tern())); while (eat(',')); eat(')'); } return FNS_EXPR[k.id] ? FNS_EXPR[k.id](...args) : NaN; }
      if (k.id === 'true') return 1;
      if (k.id === 'false') return 0;
      return N(st[k.id]);
    }
    return NaN;
  };
  return tern();
}

const FILT = {
  mmss: v => mmss(Math.max(0, Math.round(N(v)))),
  hm: v => `${Math.floor(N(v) / 3600)}:${String(Math.floor(N(v) % 3600 / 60)).padStart(2, '0')}`,
  fixed0: v => fnum(N(v), 0), fixed1: v => fixedFmt(N(v), 1), fixed2: v => fixedFmt(N(v), 2),
  pct: v => `${fnum(Math.round(N(v)), 0)}%`, onoff: v => (v ? 'On' : 'Off'),
};
function fixedFmt(n, d) { return Number.isFinite(n) ? new Intl.NumberFormat(numberLocale(), { minimumFractionDigits: d, maximumFractionDigits: d }).format(n) : '–'; }

const show1 = v => (typeof v === 'number' ? fnum(v) : typeof v === 'boolean' ? (v ? 'On' : 'Off') : v === null || v === undefined ? '' : unlit(v));

function interp(s, st) {
  s = String(s);
  if (s[0] === LIT) return unlit(s);
  return s.replace(/\{([^{}]+)\}/g, (_, inner) => {
    inner = inner.trim();
    if (inner[0] === '=') {
      let e = inner.slice(1), f = null;
      const k = e.lastIndexOf('|');
      if (k > 0 && FILT[e.slice(k + 1).trim()] && e[k - 1] !== '|') { f = e.slice(k + 1).trim(); e = e.slice(0, k); }
      const v = evalExpr(e, st);
      return f ? FILT[f](v) : show1(Number.isFinite(v) ? v : '–');
    }
    const [key, f] = inner.split('|').map(x => x.trim());
    return f && FILT[f] ? FILT[f](st[key]) : show1(st[key]);
  });
}
const tx = (s, st) => esc(interp(s, st));

function val(v, st) {
  if (typeof v === 'string') {
    if (v[0] === LIT) return unlit(v);
    if (v[0] === '$') return st[v.slice(1)];
    if (v[0] === '=') return evalExpr(v.slice(1), st);
    return interp(v, st);
  }
  return v;
}

function cond(c, st) {
  if (c === undefined || c === null) return true;
  if (typeof c === 'boolean') return c;
  if (c.startsWith('!$')) return !st[c.slice(2)];
  if (c[0] === '$') return !!st[c.slice(1)];
  if (c[0] === '=') return !!N(evalExpr(c.slice(1), st));
  return true;
}

const TONE = { info: 'var(--ab-accent)', ok: 'var(--ab-ok)', warn: 'var(--ab-warn)', error: 'var(--ab-bad)' };
const polar = (cx, cy, r, deg) => [cx + r * Math.cos(deg * Math.PI / 180), cy + r * Math.sin(deg * Math.PI / 180)];
const arc = (cx, cy, r, a0, a1) => { const [sx, sy] = polar(cx, cy, r, a0), [ex, ey] = polar(cx, cy, r, a1); return `M${sx.toFixed(2)} ${sy.toFixed(2)}A${r} ${r} 0 ${a1 - a0 > 180 ? 1 : 0} 1 ${ex.toFixed(2)} ${ey.toFixed(2)}`; };
function niceMax(m) { if (!(m > 0)) return 1; const e = 10 ** Math.floor(Math.log10(m)); return [1, 1.5, 2, 2.5, 3, 4, 5, 6, 8, 10].map(k => k * e).find(x => x >= m); }
const mins = s => { const m = /^(\d\d):(\d\d)$/.exec(String(s)); return m ? +m[1] * 60 + +m[2] : NaN; };
const hhmm = m => { m = ((Math.round(m) % 1440) + 1440) % 1440; return `${String(Math.floor(m / 60)).padStart(2, '0')}:${String(m % 60).padStart(2, '0')}`; };
const trunc = (s, n) => (s.length > n ? `${s.slice(0, Math.max(1, n - 1))}…` : s);
const durText = m => { m = Math.max(0, Math.round(m)); return m < 60 ? `${m} min` : m % 60 ? `${Math.floor(m / 60)} h ${m % 60} min` : `${m / 60} h`; };
const serC = i => `var(--ab-s${(i % 8) + 1})`;

function parseDuration(v) {
  if (typeof v === 'number') return v;
  const m = /^(?:(\d+):)?(\d+):(\d+)(?:\.\d+)?$/.exec(String(v || ''));
  return m ? (+(m[1] || 0)) * 3600 + +m[2] * 60 + +m[3] : 0;
}
