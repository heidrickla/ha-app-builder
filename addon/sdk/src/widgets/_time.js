/* Clock helpers for the time widgets: minutes since midnight and day offsets in the context's time zone. */
const nowMins = fixed => { const f = mins(fixed); if (Number.isFinite(f)) return f; const p = zonedParts(new Date()); return p.h * 60 + p.mi; };
/* A day offset from today as a date at noon UTC, so formatting it with timeZone UTC gives that calendar day. */
const dayDate = off => { const p = zonedParts(new Date()); return new Date(Date.UTC(p.y, p.mo - 1, p.d + off, 12)); };
const dayFmt = (off, opts) => new Intl.DateTimeFormat(dateLocale(), { ...opts, timeZone: 'UTC' }).format(dayDate(off));
const dayName = off => (off === 0 ? 'Today' : off === 1 ? 'Tomorrow' : dayFmt(off, { weekday: 'short', day: 'numeric', month: 'short' }));
const NAMED_C = { blue: 'var(--ab-s1)', orange: 'var(--ab-s2)', aqua: 'var(--ab-s3)', yellow: 'var(--ab-s4)', magenta: 'var(--ab-s5)', green: 'var(--ab-s6)', violet: 'var(--ab-s7)', red: 'var(--ab-s8)', grey: 'var(--ab-faint)' };
const COLOR_NAMES = Object.keys(NAMED_C);
