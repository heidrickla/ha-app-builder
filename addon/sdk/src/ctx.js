/* Context: the signed-in user, locale, time zone, units, theme and reduced motion, and the formatting that follows from them. */
function setCtx(next, first) {
  const ctx = { ...(next || {}) };
  const s = core.session || {};
  if (!ctx.user && s.user) ctx.user = s.user;
  if (!ctx.app && s.app) ctx.app = s.app;
  if (!ctx.units && s.config && s.config.units) ctx.units = s.config.units;
  if (!ctx.time_zone && s.config && s.config.time_zone) ctx.time_zone = s.config.time_zone;
  core.ctx = ctx;
  applyTheme(ctx.theme);
  if (!first) for (const cb of [...core.ctxCbs]) { try { cb(ctx); } catch (e) { diag('error', `onCtx callback: ${e && e.message}`, e && e.stack); } }
  invalidateFormats();
}

/* Pages wear airgap-theme (sdk.css): only the panel's mode is taken; its Home Assistant tokens are not applied. */
function applyTheme(theme) {
  const root = document.documentElement;
  const mode = theme && theme.mode === 'light' ? 'light' : 'dark';
  root.dataset.theme = mode;
  root.dataset.abMode = mode;
  root.style.colorScheme = mode;
  root.toggleAttribute('data-ab-reduced', reducedMotion());
}

const ctxLocale = () => (core.ctx && core.ctx.locale) || {};
const ctxZone = () => (core.ctx && core.ctx.time_zone) || undefined;
const reducedMotion = () => !!(core.ctx && core.ctx.reduced_motion);

let numCache = null;
function invalidateFormats() { numCache = null; }

function numberLocale() {
  const l = ctxLocale(), lang = l.language || undefined;
  switch (l.number_format) {
    case 'system': return undefined;
    case 'comma_decimal': return 'en-US';
    case 'decimal_comma': return 'de';
    case 'space_comma': return 'fr';
    default: return lang;
  }
}

function numFormatter(maxFrac) {
  numCache = numCache || new Map();
  if (!numCache.has(maxFrac)) {
    let f;
    try { f = new Intl.NumberFormat(numberLocale(), { maximumFractionDigits: maxFrac, useGrouping: ctxLocale().number_format !== 'none' }); } catch (e) { f = new Intl.NumberFormat('en', { maximumFractionDigits: maxFrac }); }
    numCache.set(maxFrac, f);
  }
  return numCache.get(maxFrac);
}

/* fnum: a number as the person's locale writes it, at most 2 decimals unless asked. */
function fnum(v, maxFrac = 2) {
  const n = Number(v);
  if (!Number.isFinite(n)) return '–';
  return numFormatter(maxFrac).format(n);
}

function hour12() {
  const t = ctxLocale().time_format;
  return t === 'am_pm' ? true : t === 'twenty_four' ? false : undefined;
}

function dateLocale() { const l = ctxLocale(); return l.language || undefined; }

function fmtDate(date, opts) {
  const o = { ...opts };
  const z = ctxZone();
  if (z) o.timeZone = z;
  try { return new Intl.DateTimeFormat(dateLocale(), o).format(date); } catch (e) { return new Intl.DateTimeFormat('en', { ...opts }).format(date); }
}

const fmtTime = (date, withSeconds) => fmtDate(date, { hour: '2-digit', minute: '2-digit', ...(withSeconds ? { second: '2-digit' } : {}), hour12: hour12() });

/* The date parts of an instant in the context's time zone. */
function zonedParts(date) {
  const z = ctxZone();
  let parts;
  try {
    parts = new Intl.DateTimeFormat('en-US', { timeZone: z, hourCycle: 'h23', year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: 'numeric', second: 'numeric', weekday: 'short' }).formatToParts(date);
  } catch (e) {
    parts = new Intl.DateTimeFormat('en-US', { hourCycle: 'h23', year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: 'numeric', second: 'numeric', weekday: 'short' }).formatToParts(date);
  }
  const g = t => parts.find(p => p.type === t).value;
  return { y: +g('year'), mo: +g('month'), d: +g('day'), h: +g('hour') % 24, mi: +g('minute'), s: +g('second'), wd: g('weekday') };
}

/* The instant of local midnight in the context's time zone. */
function zonedMidnight(date) {
  const p = zonedParts(date);
  const guess = Date.UTC(p.y, p.mo - 1, p.d);
  const asZoned = new Date(guess);
  const q = zonedParts(asZoned);
  const offset = Date.UTC(q.y, q.mo - 1, q.d, q.h, q.mi, q.s) - guess;
  return new Date(guess - offset);
}

const onCtx = cb => { core.ctxCbs.add(cb); return () => core.ctxCbs.delete(cb); };
