import { S } from './state.js';
import { esc, ic, plural, ROWS } from './util.js';

const badgesOf = (s, app) => {
  const b = [], a = s.access || null;
  if (s.outcome === 'refuse') return [['bad', 'Builder declines']];
  if (app) b.push(app.live != null ? ['solid', `Live v${app.live}`] : ['ok', `Built v${Math.max(...app.versions.map(v => v.n), 1)}`]);
  if (a) {
    const r = (a.reads || []).length, c = (a.calls || []).length, o = (a.owns || []).length;
    if (!r && !c && !o) b.push(['', 'No home access']);
    if (r) b.push(['', `Reads ${r}`]);
    if (c) b.push(['', `Calls ${c}`]);
    if (o) b.push(['', `Owns ${o}`]);
    if ((a.stores || []).length) b.push(['', 'Own storage']);
    if ((a.internet || []).length) b.push(['warn', 'Internet']);
    if ((a.sensitive || []).length) b.push(['warn', 'Admin grant']);
  }
  if (s.versions > 1) b.push(['', `${s.versions} versions`]);
  return b;
};

function libCard(s) {
  const app = S.apps.find(a => a.id === s.id);
  const b = badgesOf(s, app);
  return `<button class="lcard" data-action="lib-open" data-id="${esc(s.id)}"><div class="row1"><span class="hicon" style="--c:${s.outcome === 'refuse' ? 'var(--bad)' : 'var(--accent)'}">${ic(s.icon)}</span><b>${esc(s.name)}</b></div><p>${esc(s.blurb || '')}</p><div class="badges">${b.map(([k, t]) => `<span class="badge ${k}">${esc(t)}</span>`).join('')}</div></button>`;
}

const noun = d => d.replace(/_/g, ' ');
export function rowPhrase(row, n) {
  const m = /^([a-z_]+)\.\*(?:\[([a-z_]+)\])?$/.exec(row);
  const dom = m ? m[1] : String(row).split('.')[0], cls = m && m[2] ? `${noun(m[2])} ` : '';
  return `${n} ${cls}${noun(dom)}${n === 1 ? '' : 's'}`;
}
const list = a => (a.length < 2 ? a.join('') : `${a.slice(0, -1).join(', ')}${a.length > 2 ? ',' : ''} and ${a[a.length - 1]}`);

function scanCard(s) {
  const have = Object.entries(s.matched || {}).filter(([, n]) => n > 0).map(([r, n]) => rowPhrase(r, n));
  const need = (s.unmatched || []).map(r => rowPhrase(r, 0).replace(/^0 /, ''));
  return `<button class="lcard ${s.fits ? '' : 'nofit'}" data-action="lib-open" data-id="${esc(s.id)}"><div class="row1"><span class="hicon" style="--c:${s.fits ? 'var(--ok)' : 'var(--faint)'}">${ic(s.icon || 'grid')}</span><b>${esc(s.name)}</b></div>
    <p>${s.fits ? `${have.length ? `You have ${list(have)}: ${esc(s.name)}` : esc(s.name)}` : `Your home has no ${list(need.map(x => esc(x)))}.`}</p><div class="badges"><span class="badge ${s.fits ? 'ok' : ''}">${s.fits ? 'Fits your home' : 'Does not fit yet'}</span></div></button>`;
}

export function libraryHtml() {
  const lib = S.library;
  if (!lib) return '<p class="dim">Loading the library.</p>';
  const q = S.libQ.trim().toLowerCase();
  const ids = lib.samples.filter(s => (S.libCat === 'all' || s.category === S.libCat) && (!q || `${s.name} ${s.blurb || ''} ${s.prompt || ''}`.toLowerCase().includes(q)));
  const scanOn = S.libView === 'scan';
  const head = `<div class="lib-head"><h2>${scanOn ? 'Home scan' : 'Sample library'}</h2>${scanOn ? '' : `<input class="input" id="lib-q" type="search" placeholder="Search ${lib.samples.length} samples" aria-label="Search the samples" value="${esc(S.libQ)}" data-k="lib-q">`}</div>`;
  const tabs = `<div class="tabs" role="tablist"><button class="tab" role="tab" aria-selected="${!scanOn && S.libCat === 'all'}" data-action="libcat" data-c="all">All <small>${lib.samples.length}</small></button>${lib.categories.map(c => `<button class="tab" role="tab" aria-selected="${!scanOn && S.libCat === c.id}" data-action="libcat" data-c="${esc(c.id)}">${esc(c.name)} <small>${lib.samples.filter(s => s.category === c.id).length}</small></button>`).join('')}<button class="tab scanbtn" role="tab" aria-selected="${scanOn}" data-action="libscan">${ic('home', 'sm')}Scan my home</button></div>`;
  if (scanOn) {
    const sc = S.scan;
    const body = !sc ? '<p class="dim">Scanning your home. No model is used.</p>' : `<p class="lib-note">Each sample's reads are matched against the entities in your home, with no model call. Scanned ${esc(new Date(sc.scanned_at).toLocaleString())}. <button class="btn ghost" data-action="libscan">Scan again</button></p>
      ${sc.samples.some(s => s.fits) ? '' : '<p class="dim">No sample fits your home yet.</p>'}<div class="lib">${sc.samples.map(scanCard).join('')}</div>`;
    return head + tabs + body;
  }
  return `${head}${tabs}<p class="lib-note">The apps people ask for most: ${plural(lib.samples.length, 'sample')}, every service checked against Home Assistant. Build any of them to try it here. The same set is the builder's test suite.</p>
    <div class="lib">${ids.length ? ids.map(libCard).join('') : '<p class="dim">No sample matches.</p>'}</div>`;
}
