import { S, modeName } from './state.js';
import { url } from './api.js';
import { esc, codeText, ic, ROWS, ROW_LABEL, accessOf, itemText, ago, clockTime, plural, sentence } from './util.js';

const permRow = (row, items, diff, warn) => {
  const d = diff && diff[row] || {}, added = new Set((d.added || []).map(x => itemText(row, x)));
  const chips = items.map(x => `<span class="ent ${added.has(itemText(row, x)) ? 'new' : ''} ${warn ? 'warn' : ''}">${esc(itemText(row, x))}</span>`).join('')
    + (d.removed || []).map(x => `<span class="ent gone" title="Removed in this version">${esc(itemText(row, x))}</span>`).join('');
  return `<dt>${ROW_LABEL[row]}</dt><dd>${chips || '<span class="faint">None</span>'}</dd>`;
};

export function frameHtml() {
  return `<div class="frame"><div class="frame-bar">${ic('shield', 'sm')}Preview, sandboxed
    <span class="segctl"><button type="button" class="${S.device === 'desktop' ? 'on' : ''}" data-action="device" data-d="desktop">Desktop</button><button type="button" class="${S.device === 'phone' ? 'on' : ''}" data-action="device" data-d="phone">Phone</button></span></div>
    <div class="stage"><div class="stage-inner ${S.device === 'phone' ? 'phone' : ''}" id="stage"></div></div><div class="calllog" id="calllog"></div></div>`;
}

function checksCard(vd) {
  const checks = vd.checks || [];
  if (!checks.length) return '';
  const bad = checks.filter(c => c.result === 'fail').length;
  return `<div class="card"><h2><i></i>Checks<span class="r"><span class="pill ${bad ? 'bad' : 'ok'}">${bad ? `${bad} failed` : 'All passed'}</span></span></h2><div class="chks">${checks.map(c => `<details class="chk ${c.result}" ${c.result === 'fail' ? 'open' : ''}><summary>${ic(c.result === 'pass' ? 'check' : c.result === 'fail' ? 'x' : 'dot', 'sm')}<span>${esc(c.id)}</span><span class="faint">${c.result === 'pass' ? 'passed' : c.result === 'fail' ? 'failed' : 'not run'}</span></summary>${c.output ? `<pre class="out">${esc(c.output)}</pre>` : ''}</details>`).join('')}</div></div>`;
}

function acceptanceCard(vd) {
  const a = vd.acceptance || [];
  if (!a.length) return '';
  return `<div class="card"><h2><i></i>Acceptance checks</h2><div class="acc">${a.map(k => `<div class="${k.result === 'pass' ? '' : k.result === 'fail' ? 'failed' : 'pending'}">${ic(k.result === 'pass' ? 'check' : k.result === 'fail' ? 'x' : 'dot', 'sm')}<span>${esc(k.when)}: ${esc(k.then)}${k.call ? `<small>calls ${esc(k.call)}${k.target ? ` on ${esc([].concat(k.target).join(', '))}` : ''}</small>` : ''}${k.forbid ? `<small>never calls ${esc([].concat(k.forbid).join(', '))}</small>` : ''}</span></div>`).join('')}</div></div>`;
}

function trustCard() {
  const live = S.app.live != null;
  const vd = S.vd && S.vd.data;
  if (!live) return '';
  const all = S.activity ? S.activity.entries : null;
  const shown = all ? (S.activityAll ? all : all.slice(0, 8)) : [];
  const verb = { call: 'called', fetch: 'fetched', store_set: 'saved' };
  return `<div class="card"><h2><i></i>Trust</h2>
    <p style="margin:0 0 10px">${esc((vd && vd.summary) || 'This app has no permissions listed.')}</p>
    <div class="trusthead"><b style="font-weight:500">Recent activity</b><span class="spacer"></span><button class="btn ghost" data-action="refresh-activity">${ic('swap', 'sm')}Refresh</button></div>
    ${all == null ? '<p class="sub" style="margin:0">Loading the activity log.</p>'
      : !all.length ? '<p class="sub" style="margin:0">Nothing has used this app yet. Its last 100 calls will be listed here.</p>'
      : `<div class="actlog">${shown.map(e => `<div class="act ${e.result}"><span class="mono">${esc(clockTime(e.at))}</span><span class="grow"><b>${esc(e.user_name || 'Someone')}</b> ${verb[e.op] || esc(e.op)} <code>${esc(e.item)}</code>${e.targets && e.targets.length ? ` on ${esc(e.targets.join(', '))}` : ''}</span><span class="badge ${e.result === 'allowed' ? 'ok' : 'bad'}">${e.result === 'allowed' ? 'Allowed' : 'Refused'}${e.code ? `: ${esc(sentence(e.code))}` : ''}</span></div>`).join('')}</div>
        ${all.length > 8 ? `<div class="morerow"><button class="btn ghost" data-action="activity-all">${S.activityAll ? 'Show fewer' : `Show all ${all.length}`}</button></div>` : ''}`}
  </div>`;
}

// The people the access picker lists, as checkboxes; `id` prefixes each box's id.
const userBoxes = (id, chosen, action, item) => `<div class="users">${(S.users || []).map(u => `<label for="${id}-${esc(u.id)}"><input type="checkbox" id="${id}-${esc(u.id)}" data-action="${action}" data-u="${esc(u.id)}"${item != null ? ` data-item="${esc(item)}"` : ''} ${chosen.includes(u.id) ? 'checked' : ''}>${esc(u.name)}${u.is_admin ? ' (admin)' : ''}</label>`).join('') || '<span class="faint">Loading users</span>'}</div>`;

const WHO = [['everyone', 'Everyone who can open it'], ['users', 'Chosen people'], ['admins', 'Admins only']];

// One ask: the builder's sentence, an allow box, and who among the app's users gets it.
function askHtml(a, i) {
  const g = S.draft.grants[a.item], allowed = !!(g && g.allow);
  const who = allowed ? `<div class="who"><label for="who-${i}">Who gets this</label>
      <select class="input" id="who-${i}" data-action="grant-who" data-item="${esc(a.item)}">${WHO.map(([v, label]) => `<option value="${v}" ${g.who === v ? 'selected' : ''}>${label}</option>`).join('')}</select>
      ${g.who === 'users' ? userBoxes(`grant-${i}`, g.users, 'grant-user', a.item) : ''}</div>` : '';
  return `<div class="grant ${allowed ? 'ok' : ''}"><label for="allow-${i}"><input type="checkbox" id="allow-${i}" data-action="grant" data-item="${esc(a.item)}" ${allowed ? 'checked' : ''}><span>${a.sentence ? codeText(a.sentence) : `Allow <code>${esc(a.item)}</code>.`}</span></label>${who}</div>`;
}

function publishArea(vd) {
  const app = S.app, n = S.ver, d = S.draft, live = app.live === n;
  if (!S.session.can_publish) return `<div class="card"><p class="sub" style="margin:0">Only admins can publish. Ask an admin to publish this version.</p></div>`;
  const failing = (vd.checks || []).some(c => c.result === 'fail');
  const fresh = vd.fresh_grants || [], text = (vd.manifest && vd.manifest.grant) || {};
  const asks = fresh.map(item => (vd.asks || []).find(a => a.item === item) || { item, sentence: '' });
  const grants = fresh.length && !live ? `<div class="grants"><p class="sub" style="margin:0 0 6px">${esc(text.text || 'This version needs access that only an admin can grant.')}</p>${asks.map(askHtml).join('')}${S.grantError ? `<div class="err">${esc(S.grantError === 'nobody' ? 'Choose at least one person for each item given to chosen people.' : text.err || 'Allow each item to publish this version, or build a version without it.')}</div>` : ''}</div>` : '';
  const users = d.access === 'users' ? userBoxes('user', d.users, 'user') : '';
  return `${grants}<div class="pub"><label for="access-select">Who can open it</label>
    <select class="input" id="access-select"><option value="admins" ${d.access === 'admins' ? 'selected' : ''}>Admins</option><option value="everyone" ${d.access === 'everyone' ? 'selected' : ''}>Everyone</option><option value="users" ${d.access === 'users' ? 'selected' : ''}>Chosen users</option></select>
    <button class="btn ${live ? 'ok' : 'primary'}" data-action="publish" ${failing ? 'disabled' : ''}>${live ? `${ic('check', 'sm')}v${n} is live` : app.live != null ? `Publish v${n}` : 'Publish to sidebar'}</button>
    ${users}${failing ? '<p class="sub" style="width:100%;margin:0">Only an app that passes every check can be published.</p>' : ''}</div>`;
}

function linkCard() {
  const app = S.app; if (app.live == null) return '';
  const origin = S.session.ha_url || location.origin, link = `${origin}/ab-${app.id}`;
  return `<div class="card linkcard"><div class="grow"><h3 class="card-title"><i></i>Open it on a wall tablet</h3><p class="sub" style="margin:0 0 8px">Scan the code or open the link on the device. It asks that device's user to sign in to Home Assistant first.</p>
    <div class="linkrow"><code class="grow">${esc(link)}</code><button class="btn" data-action="copy-link" data-link="${esc(link)}">Copy link</button><button class="btn" data-action="open-href" data-href="${esc(link)}">Open</button></div></div>
    <img class="qr" alt="QR code for ${esc(link)}" width="132" height="132" src="${esc(url(`api/apps/${app.id}/qr.svg?origin=${encodeURIComponent(origin)}`))}"></div>`;
}

function versionsCard() {
  const app = S.app, vs = [...app.versions].sort((a, b) => b.n - a.n);
  if (vs.length < 1) return '';
  return `<div class="card"><h2><i></i>Versions</h2><div class="vlist">${vs.map(v => `<div class="vrow ${v.n === S.ver ? 'on' : ''}"><span class="badge ${app.live === v.n ? 'solid' : ''}">v${v.n}${app.live === v.n ? ' · live' : ''}</span><span class="grow"><span class="vreq">${esc(v.request || '')}</span><span class="sub">${esc(modeName(v.mode))} · ${esc(ago(v.at))}</span></span>
    ${v.n === S.ver ? '<span class="sub">Shown</span>' : `<button class="btn ghost" data-action="ver" data-v="${v.n}">Show</button>`}
    ${app.live !== v.n && S.session.can_publish ? `<button class="btn" data-action="rollback" data-v="${v.n}">Restore</button>` : ''}</div>`).join('')}</div>
    ${S.session.can_publish ? `<div class="morerow">${app.live != null ? '<button class="btn ghost danger" data-action="unpublish">Remove from sidebar</button>' : '<button class="btn ghost danger" data-action="delete">Delete app</button>'}</div>` : ''}</div>`;
}

export function infoHtml() {
  const app = S.app, vd = S.vd && S.vd.data;
  if (!vd) return `<div class="card"><p class="sub" style="margin:0">Loading version ${S.ver}.</p></div>`;
  const m = accessOf(vd.manifest), diff = vd.diff_from_live || null, since = vd.added_since_plan || [];
  const changed = diff && ROWS.some(r => ((diff[r] || {}).added || []).length || ((diff[r] || {}).removed || []).length);
  const reqs = (vd.manifest && vd.manifest.requires) || [];
  const perm = `<div class="card"><h2><i></i>What this app may do</h2>
    <p class="sub" style="margin:0 0 8px">Version ${S.ver}: ${esc(modeName(vd.mode))}.</p>
    ${vd.summary ? `<p style="margin:0 0 10px">${esc(vd.summary)}</p>` : ''}
    <dl class="perm">${ROWS.map(r => permRow(r, m[r] || [], diff, r === 'internet' || r === 'sensitive')).join('')}</dl>
    ${changed ? `<p class="sub" style="margin:10px 0 0">${ic('swap', 'sm')} Compared with the live version: <span class="ent new">added</span> <span class="ent gone">removed</span></p>` : ''}
    ${since.length ? `<p class="sub" style="margin:8px 0 0">Added since the plan: ${since.map(x => `<span class="ent warn">${esc(typeof x === 'string' ? x : `${x.row}: ${x.item}`)}</span>`).join(' ')}</p>` : ''}
    ${reqs.length ? `<p class="sub" style="margin:10px 0 0">Needs the ${reqs.map(r => `<code>${esc(r)}</code>`).join(', ')} integration.</p>` : ''}</div>`;
  return perm + checksCard(vd) + acceptanceCard(vd) + publishArea(vd) + linkCard() + trustCard() + versionsCard();
}

export const emptyPanel = '<div class="empty block">Your app appears here when its first build passes every check.</div>';
