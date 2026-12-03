//! `custom_components/app_builder/frontend/panel.js` in Chromium against a fake `hass`.
//!
//! Each guard has a scenario that passes against the real file and fails against a copy (under a
//! temp dir) with that guard removed, so a test that cannot fail is caught here.
#![allow(clippy::disallowed_methods)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt as _;

use harness::assets::HEAD_PREFIX;
use harness::browser::{Chrome, ChromeConfig, find_chromium};
use harness::page::compose;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn crate_dir() -> PathBuf {
    std::env::var_os("AB_HARNESS_DIR")
        .map_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")), PathBuf::from)
}

fn panel_js() -> String {
    let p = crate_dir().join("../../../custom_components/app_builder/frontend/panel.js");
    std::fs::read_to_string(&p)
        .unwrap_or_else(|e| panic!("{}: {e}", p.display()))
        .replace("\r\n", "\n")
}

fn js_str(s: &str) -> String {
    serde_json::to_string(s)
        .expect("string")
        .replace("</", "<\\/")
}

/// The app the scenarios drive: it only does what the page tells it to and reports to the parent.
fn test_app() -> String {
    format!(
        "<!doctype html><html><head>{HEAD_PREFIX}</head><body><script type=\"text/ab-classic\">
let port;
const rep = (x) => top.postMessage({{ rep: x }}, '*');
addEventListener('message', (e) => {{
  const d = e.data;
  if (!d) return;
  if (d.cmd === 'hello') parent.postMessage({{ ab: 1, type: 'hello' }}, '*');
  else if (d.cmd === 'send' && port) port.postMessage(d.msg);
  else if (d.cmd === 'nav') {{
    const m = d.method, url = d.url;
    if (m === 'assign-location') location = url;
    else if (m === 'href') location.href = url;
    else if (m === 'location-assign') window.location.assign(url);
    else if (m === 'meta-refresh') {{ const t = document.createElement('meta'); t.httpEquiv = 'refresh'; t.content = '0;url=' + url; document.head.appendChild(t); }}
    else if (m === 'link-click') {{ const a = document.createElement('a'); a.href = url; a.target = '_self'; document.body.appendChild(a); a.click(); }}
    else if (m === 'parent-location') {{ try {{ parent.location = url; }} catch (err) {{}} }}
    else if (m === 'top-location') {{ try {{ top.location = url; }} catch (err) {{}} }}
    else if (m === 'window-open') {{ try {{ window.open(url); }} catch (err) {{}} }}
  }}
  else if (d.cmd === 'junk') {{
    parent.postMessage({{ ab: 1, type: 'init', session: {{}}, ctx: {{}} }}, '*');
    parent.postMessage({{ id: 1, op: 'states', args: {{}} }}, '*');
    parent.postMessage({{ ab: 1, type: 'ops' }}, '*');
  }}
  else if (d.cmd === 'tophello') top.postMessage({{ ab: 1, type: 'hello' }}, '*');
  else if (d.cmd === 'fetch') fetch(d.url, {{ mode: 'no-cors' }}).then(() => rep({{ fetch: 'ok' }}), () => rep({{ fetch: 'blocked' }}));
  else if (d.type === 'init') {{
    port = e.ports[0];
    rep({{ init: {{ session: d.session, ctx: d.ctx, ports: e.ports.length }} }});
    port.onmessage = (ev) => rep({{ port: ev.data }});
  }}
}});
rep({{ loaded: 1 }});
</script></body></html>"
    )
}

/// A page the real composer made, with the real SDK, that reports what it sees.
fn composed_app() -> String {
    let mut files = std::collections::BTreeMap::new();
    files.insert(
        "index.html".to_string(),
        b"<!doctype html><html><head><title>t</title></head><body><script type=\"module\">
const c = await ha.ready;
top.postMessage({ rep: { ready: c.user.name, theme: c.theme.mode } }, '*');
await ha.subscribe(() => {}); const s = await ha.state('light.a');
top.postMessage({ rep: { state: s && s.state } }, '*');
</script></body></html>"
            .to_vec(),
    );
    compose(&files).expect("composes")
}

const PRELUDE: &str = r"
window.__sent = []; window.__subs = []; window.__unsubs = 0; window.__rx = []; window.__replies = {}; window.__subGate = null; window.__ready = new Set(); window.__disc = new Set();
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function waitFor(fn, ms = 15000) {
  const t = Date.now();
  while (Date.now() - t < ms) { const v = fn(); if (v) return v; await sleep(20); }
  throw new Error('timed out waiting for ' + fn.toString());
}
function assert(c, m) { if (!c) throw new Error(m || 'assertion failed'); }
addEventListener('message', (e) => { if (e.data && e.data.rep !== undefined) __rx.push(e.data.rep); });
const SESSION = { app: { id: 'a1', name: 'App', version: 1 }, user: { id: 'u', name: 'Alex', is_admin: false },
  config: { time_zone: 'America/Chicago', units: {}, currency: 'USD', country: 'US' } };
let page = APP_HTML;
function makeHass() {
  const copy = (m) => JSON.parse(JSON.stringify(m));
  return {
    themes: { darkMode: false }, locale: { language: 'en', time_zone: 'server' },
    connection: {
      sendMessagePromise(msg) {
        __sent.push(copy(msg));
        const h = __replies[msg.type];
        if (h) { const v = h(msg); return v && v.__reject ? Promise.reject(v.__reject) : Promise.resolve(v); }
        if (msg.type === 'app_builder/app/page') return Promise.resolve({ name: 'App', html: page });
        if (msg.type === 'app_builder/app/session') return Promise.resolve(copy(SESSION));
        if (msg.type === 'app_builder/app/states') return Promise.resolve({ states: [{ entity_id: 'light.a', state: 'on', attributes: {} }] });
        return Promise.resolve({});
      },
      connected: true,
      subscribeMessage(cb, msg, opts) {
        __sent.push(copy(msg)); __subs.push({ cb, msg, opts });
        if (msg.snapshot && !window.__noSnap) setTimeout(() => cb({ states: [{ entity_id: 'light.a', state: 'on', attributes: {} }] }), 50);
        const unsub = () => { __unsubs += 1; };
        return __subGate ? __subGate.then(() => unsub) : Promise.resolve(unsub);
      },
      addEventListener(type, cb) { if (type === 'ready') __ready.add(cb); if (type === 'disconnected') __disc.add(cb); },
      removeEventListener(type, cb) { if (type === 'ready') __ready.delete(cb); if (type === 'disconnected') __disc.delete(cb); },
    },
  };
}
let el, hass;
const iframe = () => el.shadowRoot.querySelector('iframe');
const note = () => el.shadowRoot.querySelector('.note');
async function startPanel(opts = {}) {
  __rx.length = 0;
  if (el) el.remove();
  el = document.createElement('app-builder-panel');
  document.body.append(el);
  el.panel = { title: 'App', config: { app_id: 'a1', builder_url: '/b' } };
  hass = makeHass();
  el.hass = hass;
  if (opts.wait !== false) { await waitFor(iframe); await waitFor(() => __rx.some((r) => r.loaded)); }
}
const cmd = (c) => iframe().contentWindow[0].postMessage(c, '*');
const inits = () => __rx.filter((r) => r.init);
const ports = () => __rx.filter((r) => r.port !== undefined).map((r) => r.port);
async function handshake() { cmd({ cmd: 'hello' }); await waitFor(() => inits().length); }
const send = (msg) => cmd({ cmd: 'send', msg });
";

struct Scenario {
    name: &'static str,
    /// The guard removed in the copy: (text in panel.js, replacement). `None`: no red run.
    mutation: Option<(&'static str, &'static str)>,
    /// A text that no request line to the local server may contain during the run.
    forbid: Option<&'static str>,
    body: &'static str,
}

const SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "hello from another window gets no port",
        forbid: None,
        mutation: Some(("event.source === frame.contentWindow &&", "")),
        body: r"
await startPanel();
window.postMessage({ ab: 1, type: 'hello' }, '*');
await sleep(400);
assert(inits().length === 0, 'a hello from another window was answered');
await handshake();
const i = inits()[0].init;
assert(i.ports === 1, 'exactly one port is handed over');
assert(i.session.app.id === 'a1' && i.ctx.theme.mode === 'light', 'init carries the session and context');
",
    },
    Scenario {
        name: "hello from a frame whose origin is not null gets no port",
        forbid: None,
        mutation: Some(("event.origin === \"null\" &&", "")),
        body: r"
await startPanel();
window.dispatchEvent(new MessageEvent('message', { data: { ab: 1, type: 'hello' }, source: iframe().contentWindow, origin: 'https://evil.example' }));
await sleep(400);
assert(inits().length === 0, 'a hello with origin https://evil.example was answered');
await handshake();
",
    },
    Scenario {
        name: "one port per load",
        forbid: None,
        mutation: Some(("this._handedOver ||", "")),
        body: r"
await startPanel();
await handshake();
cmd({ cmd: 'hello' }); cmd({ cmd: 'hello' });
await sleep(400);
assert(inits().length === 1, 'a second hello got another port: ' + inits().length + ' inits');
",
    },
    Scenario {
        name: "app_id is pinned on every forwarded op",
        forbid: None,
        mutation: Some((
            "      app_id: this._appId,\n      ...extra,",
            "      ...extra,",
        )),
        body: r"
await startPanel();
await handshake();
const args = (a) => ({ app_id: 'evil', ...a });
const ops = [
  { id: 1, op: 'states', args: args({}) },
  { id: 2, op: 'history', args: args({ entity_id: 'sensor.a', start: '2026-01-01T00:00:00Z', end: '2026-01-02T00:00:00Z', every: 3600 }) },
  { id: 3, op: 'call', args: args({ domain: 'light', service: 'turn_on', data: { app_id: 'evil' }, target: { entity_id: 'light.a' } }) },
  { id: 4, op: 'store_get', args: args({ what: 'k' }) },
  { id: 5, op: 'store_set', args: args({ what: 'k', value: 1 }) },
  { id: 6, op: 'fetch', args: args({ url: 'https://x.example/' }) },
  { id: 7, op: 'subscribe', args: args({}) },
  { id: 8, op: 'entities', args: args({}) },
];
for (const o of ops) send({ ...o, app_id: 'evil' });
await waitFor(() => new Set(ports().filter((p) => p.id).map((p) => p.id)).size >= ops.length);
const forwarded = __sent.filter((m) => m.type.startsWith('app_builder/app/'));
assert(forwarded.length >= ops.length + 2, 'ops reached Home Assistant: ' + forwarded.length);
const wrong = forwarded.filter((m) => m.app_id !== 'a1');
assert(wrong.length === 0, wrong.length + ' forwarded messages without app_id a1, first: ' + JSON.stringify(wrong[0]));
",
    },
    Scenario {
        name: "a request over 320 KiB is refused and never forwarded",
        forbid: None,
        mutation: Some((
            "const MAX_REQUEST_BYTES = 320 * 1024;",
            "const MAX_REQUEST_BYTES = 320 * 1024 * 1000;",
        )),
        body: r"
await startPanel();
await handshake();
const mk = (n) => ({ domain: 'light', service: 'turn_on', data: { s: 'x'.repeat(n) }, target: {} });
const exact = 327680 - JSON.stringify(mk(0)).length;
send({ id: 1, op: 'call', args: mk(exact) });
send({ id: 2, op: 'call', args: mk(exact + 1) });
await waitFor(() => ports().filter((p) => p.id === 1 || p.id === 2).length === 2);
const r1 = ports().find((p) => p.id === 1), r2 = ports().find((p) => p.id === 2);
assert(r1.ok === true, 'exactly 320 KiB is accepted');
assert(r2.ok === false && r2.error.code === 'too_large', 'one byte over is refused with too_large: ' + JSON.stringify(r2));
assert(__sent.filter((m) => m.type === 'app_builder/app/call').length === 1, 'the oversized call reached Home Assistant');
",
    },
    Scenario {
        name: "a second load blanks the panel and releases subscriptions",
        forbid: None,
        mutation: Some(("if (this._loads > 1) {", "if (false) {")),
        body: r"
await startPanel();
await handshake();
send({ id: 9, op: 'subscribe', args: {} });
await waitFor(() => ports().some((p) => p.id === 9));
iframe().srcdoc = iframe().srcdoc;
await waitFor(() => !iframe(), 3000);
assert(note().textContent.includes('The app tried to leave its page and was stopped'), 'the note is shown');
assert(note().querySelector('button'), 'the note offers a reload');
assert(__unsubs >= 1, 'the subscription was released');
",
    },
    Scenario {
        name: "a subscription closed before Home Assistant answers is released when it lands",
        forbid: None,
        mutation: Some((
            "} else if (reason.closes && socket === this._sockets) {",
            "} else if (false) {",
        )),
        body: r"
let open; __subGate = new Promise((r) => { open = r; });
await startPanel(); await handshake();
send({ id: 9, op: 'subscribe', args: {} });
send({ id: 10, op: 'entities', args: {} });
await waitFor(() => __subs.length === 2);
send({ id: 11, op: 'unsubscribe', args: { sub: 9 } });
await waitFor(() => ports().some((p) => p.id === 11));
__subs[0].cb({ entity_id: 'light.a', new_state: null, old_state: null });
await sleep(100);
assert(!ports().some((p) => p.sub === 9), 'an event of a closed subscription reached the page');
iframe().srcdoc = iframe().srcdoc;
await waitFor(() => !iframe(), 3000);
assert(el._subs.size === 0, 'attempts left in the table after the teardown: ' + el._subs.size);
open();
await sleep(300);
assert(__unsubs === 2, 'subscriptions closed: ' + __unsubs + ' of 2');
",
    },
    Scenario {
        name: "a subscription released while Home Assistant owes its answer is answered cancelled at once and closed once when it lands",
        forbid: None,
        mutation: Some(("await Promise.race([answered, ended]);", "await answered;")),
        body: r"
let open; __subGate = new Promise((r) => { open = r; });
await startPanel(); await handshake();
send({ id: 9, op: 'subscribe', args: {} });
await waitFor(() => __subs.length === 1);
send({ id: 11, op: 'unsubscribe', args: { sub: 9 } });
await waitFor(() => ports().some((p) => p.id === 11));
const opens = () => ports().filter((p) => p.id === 9);
await waitFor(() => opens().length, 3000);
assert(opens().length === 1 && opens()[0].ok === false && opens()[0].error.code === 'cancelled', 'the open while unanswered: ' + JSON.stringify(opens()));
assert(__unsubs === 0 && el._subs.size === 0, 'before the answer: closes ' + __unsubs + ', attempts ' + el._subs.size);
__subs[0].cb({ entity_id: 'light.a', new_state: null, old_state: null });
open();
await waitFor(() => __unsubs === 1, 3000);
hass.connection.connected = false;
for (const cb of __disc) cb();
await sleep(300);
assert(__unsubs === 1 && opens().length === 1, 'after the answer and a closed socket: closes ' + __unsubs + ', open replies ' + opens().length);
assert(!ports().some((p) => p.sub === 9), 'an event of the released subscription reached the page');
",
    },
    Scenario {
        name: "a subscription Home Assistant refuses ends there: the page gets its error, its events stop and nothing is closed",
        forbid: None,
        mutation: Some((
            "(err) => sub.end(refused(err)),",
            "(err) => this._subs.delete(id),",
        )),
        body: r"
let refuse; __subGate = new Promise((_, r) => { refuse = r; });
await startPanel(); await handshake();
send({ id: 9, op: 'subscribe', args: {} });
await waitFor(() => __subs.length === 1);
refuse({ code: 'unknown_command', message: 'Unknown command.' });
await waitFor(() => ports().some((p) => p.id === 9), 3000);
const r = ports().filter((p) => p.id === 9);
assert(r.length === 1 && r[0].ok === false && r[0].error.code === 'unknown_command', 'the open: ' + JSON.stringify(r));
assert(el._subs.size === 0, 'the refused attempt is still in the table');
__subs[0].cb({ entity_id: 'light.a', new_state: null, old_state: null });
await sleep(100);
assert(!ports().some((p) => p.sub === 9), 'an event of the refused subscription reached the page');
send({ id: 10, op: 'unsubscribe', args: { sub: 9 } });
await waitFor(() => ports().some((p) => p.id === 10));
iframe().srcdoc = iframe().srcdoc;
await waitFor(() => !iframe(), 3000);
await sleep(100);
assert(__unsubs === 0, 'a refused subscription was closed: ' + __unsubs);
",
    },
    Scenario {
        name: "a snapshot subscription closed while its reply waits is closed at once and not answered ok",
        forbid: None,
        mutation: Some(("if (why.closes) {", "if (false) {")),
        body: r"
window.__noSnap = true; await startPanel(); await handshake();
send({ id: 9, op: 'subscribe', args: { snapshot: true } }); await waitFor(() => __subs.length === 1); await sleep(100);
send({ id: 11, op: 'unsubscribe', args: { sub: 9 } }); await waitFor(() => ports().some((p) => p.id === 9), 3000);
const r = ports().find((p) => p.id === 9);
assert(__unsubs === 1 && r.ok === false && r.error.code === 'cancelled', 'closes: ' + __unsubs + ', reply ' + JSON.stringify(r));
",
    },
    Scenario {
        name: "a reconnect is told to the page, and only while it is loaded",
        forbid: None,
        mutation: Some(("this._conn.addEventListener(\"ready\", this._onReady);", "")),
        body: r"
await startPanel();
await handshake();
for (const cb of __ready) cb();
await waitFor(() => ports().some((p) => p.event === 'connection'));
assert(ports().find((p) => p.event === 'connection').state === 'ready', 'the event says ready');
iframe().srcdoc = iframe().srcdoc;
await waitFor(() => !iframe(), 3000);
assert(__ready.size === 0, 'a torn-down load still listens for reconnects');
",
    },
    Scenario {
        name: "a closed socket ends the page's subscriptions, which Home Assistant does not replay",
        forbid: None,
        mutation: Some((
            "this._conn.addEventListener(\"disconnected\", this._onDisconnected);",
            "",
        )),
        body: r"
let open; __subGate = new Promise((r) => { open = r; });
await startPanel(); await handshake();
send({ id: 9, op: 'subscribe', args: {} });
await waitFor(() => __subs.length === 1);
assert(__subs[0].opts && __subs[0].opts.resubscribe === false, 'Home Assistant would replay the subscription');
hass.connection.connected = false;
for (const cb of __disc) cb();
await waitFor(() => ports().some((p) => p.id === 9), 3000);
const lost = ports().find((p) => p.id === 9);
assert(lost.ok === false && lost.error.code === 'connection_lost', 'the waiting subscription is answered: ' + JSON.stringify(lost));
assert(el._subs.size === 0, 'attempts left in the table after the socket closed: ' + el._subs.size);
send({ id: 10, op: 'subscribe', args: {} });
await waitFor(() => ports().some((p) => p.id === 10));
assert(ports().find((p) => p.id === 10).ok === false, 'a subscription asked while the socket is closed is refused');
assert(__subs.length === 1, 'a subscription was sent on a closed socket');
hass.connection.connected = true;
send({ id: 11, op: 'unsubscribe', args: { sub: 9 } });
await waitFor(() => ports().some((p) => p.id === 11));
open();
await sleep(300);
assert(__unsubs === 0, 'a close function of the old socket was called on the new one: ' + __unsubs);
",
    },
    Scenario {
        name: "access denied shows the access view and no frame",
        forbid: None,
        mutation: Some(("if (err?.code === \"access_denied\") {", "if (false) {")),
        body: r"
__replies['app_builder/app/page'] = () => ({ __reject: { code: 'access_denied', message: 'no' } });
__replies['app_builder/app/session'] = () => ({ __reject: { code: 'access_denied', message: 'no' } });
await startPanel({ wait: false });
await waitFor(note);
assert(note().textContent === 'This app is open to chosen users. Ask an admin to add you.', 'text: ' + note().textContent);
assert(!iframe(), 'no frame');
assert(!note().querySelector('button'), 'no reload button on a denial');
__replies['app_builder/app/page'] = () => ({ __reject: { code: 'app_not_found', message: 'no' } });
await startPanel({ wait: false });
await waitFor(note);
assert(note().textContent === 'This app is not published.', 'missing text: ' + note().textContent);
__replies['app_builder/app/page'] = () => ({ __reject: { code: 'boom', message: 'no' } });
await startPanel({ wait: false });
await waitFor(note);
assert(note().textContent.startsWith('The app could not be opened.') && note().querySelector('button'), 'failed view has a reload button');
",
    },
    Scenario {
        name: "a page the integration refuses asks for a republish and frames nothing",
        forbid: None,
        mutation: Some((
            "} else if (err?.code === \"page_rejected\") {",
            "} else if (false) {",
        )),
        body: r"
__replies['app_builder/app/page'] = () => ({ __reject: { code: 'page_rejected', message: 'no' } });
await startPanel({ wait: false });
await waitFor(note);
assert(note().textContent === 'This app must be published again before it can open. An admin can do that in the builder.', 'text: ' + note().textContent);
assert(!iframe(), 'no frame');
assert(!note().querySelector('button'), 'no reload button');
",
    },
    Scenario {
        name: "context and theme events follow the hass and are not repeated",
        forbid: None,
        mutation: Some(("    if (key !== this._ctxKey) {", "    if (false) {")),
        body: r"
await startPanel();
await handshake();
const first = inits()[0].init.ctx;
assert(first.theme.mode === 'light', 'light at first');
assert(first.theme.tokens['--primary-color'] === '#123456', 'tokens are read from the element: ' + JSON.stringify(first.theme.tokens));
el.hass = Object.assign({}, hass, { themes: { darkMode: true } });
await waitFor(() => ports().some((p) => p.event === 'ctx'));
const ev = ports().find((p) => p.event === 'ctx');
assert(ev.ctx.theme.mode === 'dark', 'dark after the hass changes');
el.hass = Object.assign({}, hass, { themes: { darkMode: true } });
el.hass = Object.assign({}, hass, { themes: { darkMode: true } });
await sleep(300);
assert(ports().filter((p) => p.event === 'ctx').length === 1, 'an unchanged context was sent again');
",
    },
    Scenario {
        name: "the page the panel loads carries the composer's CSP and it is enforced",
        forbid: None,
        mutation: Some((
            "iframe.srcdoc = outerDoc(page.html);",
            "iframe.srcdoc = outerDoc(page.html.replace(/<meta http-equiv=\"Content-Security-Policy\"[^>]*>/, ''));",
        )),
        body: r"
await startPanel();
assert(page.includes('<head>' + HEAD_PREFIX), 'the page starts its head with the composer constant');
cmd({ cmd: 'fetch', url: SERVER + '/csp' });
await waitFor(() => __rx.some((r) => r.fetch));
await sleep(300);
assert(__rx.find((r) => r.fetch).fetch === 'blocked', 'the fetch from the frame was not blocked');
const outer = new DOMParser().parseFromString(iframe().srcdoc, 'text/html');
assert(JSON.parse(outer.getElementById('page').textContent) === page, 'the outer frame carries the page unchanged');
assert(outer.querySelector('meta[http-equiv]').content === `frame-src 'none'`, 'the outer frame carries frame-src none');
",
    },
    Scenario {
        name: "the app frame cannot navigate away by any method, so no request leaves",
        forbid: Some("/nav-"),
        mutation: Some((
            "const OUTER_CSP = \"frame-src 'none'\";",
            "const OUTER_CSP = \"\";",
        )),
        body: r"
for (const m of ['assign-location', 'href', 'location-assign', 'meta-refresh', 'link-click', 'parent-location', 'top-location', 'window-open']) {
  await startPanel();
  await handshake();
  cmd({ cmd: 'nav', method: m, url: SERVER + '/nav-' + m });
  await sleep(500);
}
await sleep(500);
",
    },
    Scenario {
        name: "a message from the app frame that is not the hello is dropped",
        forbid: None,
        mutation: Some((
            "if (d && d.ab === 1 && d.type === \"hello\") {",
            "if (true) {",
        )),
        body: r"
await startPanel();
cmd({ cmd: 'junk' });
await sleep(600);
assert(inits().length === 0, 'a non-hello message from the app frame produced an init');
assert(!__sent.some((m) => m.type === 'app_builder/app/states'), 'an op from the app frame reached Home Assistant');
await handshake();
",
    },
    Scenario {
        name: "a message to the panel from anything but the outer frame is ignored",
        forbid: None,
        mutation: Some(("event.source === frame.contentWindow &&", "")),
        body: r"
await startPanel();
cmd({ cmd: 'tophello' });
window.postMessage({ ab: 1, type: 'hello' }, '*');
await sleep(600);
assert(inits().length === 0, 'a hello that did not come from the outer frame was answered');
await handshake();
",
    },
    Scenario {
        name: "a composed page with the real SDK works through the panel, its snapshot ahead of the reply",
        forbid: None,
        mutation: Some(("await (extra.snapshot ?", "(false ?")),
        body: r"
page = COMPOSED;
await startPanel({ wait: false });
await waitFor(() => __rx.some((r) => r.ready), 8000);
assert(__rx.find((r) => r.ready).ready === 'Alex', 'ha.ready resolved with the session user');
await waitFor(() => __rx.some((r) => r.state !== undefined), 8000);
assert(__rx.find((r) => r.state !== undefined).state === 'on', 'ha.state answered through the panel');
assert(__sent.every((m) => m.app_id === 'a1'), 'every message carries app_id a1');
assert(!__sent.some((m) => m.type === 'app_builder/app/states'), 'the snapshot reached the page after the reply');
",
    },
];

struct Server {
    port: u16,
    hits: Arc<Mutex<Vec<String>>>,
}

async fn serve() -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let hits = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&hits);
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let seen = Arc::clone(&seen);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                if let Some(line) = String::from_utf8_lossy(&buf[..n]).lines().next()
                    && let Ok(mut h) = seen.lock()
                {
                    h.push(line.to_string());
                }
                let _ = s
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
                    .await;
            });
        }
    });
    Server { port, hits }
}

/// One run: a scenario against the real panel.js or against a copy with its guard removed.
struct Job<'a> {
    scenario: &'a Scenario,
    /// `None`: the real file; else the copy's text.
    mutated: Option<String>,
    /// Unique per run, so a request the page makes is charged to the run that made it.
    id: usize,
}

/// Runs one scenario against `panel` source on its own page; `Ok` when it passed, `Err(why)` when
/// it failed. Every wait is the driver's, so a stalled page fails within its call limit.
async fn run(
    chrome: &Chrome,
    server: &Server,
    panel: &str,
    s: &Scenario,
    id: usize,
) -> Result<(), String> {
    let base = js_str(&format!("http://127.0.0.1:{}/r{id}", server.port));
    let prelude = PRELUDE
        .replace("APP_HTML", &js_str(&test_app()))
        .replace("COMPOSED", &js_str(&composed_app()))
        .replace("HEAD_PREFIX", &js_str(HEAD_PREFIX))
        .replace("SERVER", &base);
    let body = s
        .body
        .replace("COMPOSED", &js_str(&composed_app()))
        .replace("HEAD_PREFIX", &js_str(HEAD_PREFIX))
        .replace("SERVER", &base);
    // The file is inlined in a script element here, so a literal closing tag in it must not end it.
    let panel = panel.replace("</script", "<\\/script");
    let html = format!(
        "<!doctype html><html><head><style>app-builder-panel{{--primary-color:#123456;display:block;height:600px}}</style></head><body><script>{prelude}</script><script>{panel}</script></body></html>"
    );
    let page = chrome.new_page().await.map_err(|e| e.to_string())?;
    let expr = format!(
        "(async () => {{ try {{ {body}; return {{ ok: true }}; }} catch (e) {{ return {{ ok: false, why: String((e && e.message) || e) }}; }} }})()"
    );
    let res = match page.set_content(html).await {
        Ok(()) => page.evaluate(expr).await.map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    };
    page.close().await;
    let v = res?;
    if v["ok"] == true {
        Ok(())
    } else {
        Err(v["why"].as_str().unwrap_or("failed").to_string())
    }
}

/// Runs the job, then fails it when a forbidden request of its own reached the local server.
async fn run_checked(
    chrome: &Chrome,
    server: &Server,
    real: &str,
    job: &Job<'_>,
) -> Result<(), String> {
    let panel = job.mutated.as_deref().unwrap_or(real);
    run(chrome, server, panel, job.scenario, job.id).await?;
    if let Some(bad) = job.scenario.forbid {
        let mark = format!("/r{}{bad}", job.id);
        let hits = server.hits.lock().map(|h| h.clone()).unwrap_or_default();
        let leaked: Vec<_> = hits.iter().filter(|l| l.contains(&mark)).collect();
        if !leaked.is_empty() {
            return Err(format!("requests left the page: {leaked:?}"));
        }
    }
    Ok(())
}

fn mutated(dir: &Path, from: &str, to: &str, name: &str) -> String {
    let original = panel_js();
    assert_eq!(
        original.matches(from).count(),
        1,
        "the guard text for `{name}` must appear once in panel.js: {from}"
    );
    let copy = original.replace(from, to);
    let path = dir.join("panel.js");
    std::fs::write(&path, &copy).expect("write the copy");
    std::fs::read_to_string(&path).expect("read the copy")
}

/// Pages run at once in the one browser: enough to finish in seconds, few enough that the
/// browser's renderers stay small.
const AT_ONCE: usize = 4;

/// The whole test's limit; each wait inside it also has the driver's own.
const TOTAL: Duration = Duration::from_secs(120);

#[tokio::test(flavor = "multi_thread")]
async fn panel_js_guards_hold_and_each_test_fails_without_its_guard() {
    if find_chromium(None).is_none() {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and no Chromium was found"
        );
        eprintln!("skipped: no Chromium binary");
        return;
    }
    let started = Instant::now();
    let chrome = Chrome::launch(&ChromeConfig::default())
        .await
        .expect("Chromium");
    let server = serve().await;
    let real = panel_js();
    let tmp = tempfile::tempdir().expect("temp dir");
    let mut jobs = Vec::new();
    for s in SCENARIOS {
        jobs.push(Job {
            scenario: s,
            mutated: None,
            id: jobs.len(),
        });
        if let Some((from, to)) = s.mutation {
            let copy = mutated(tmp.path(), from, to, s.name);
            jobs.push(Job {
                scenario: s,
                mutated: Some(copy),
                id: jobs.len(),
            });
        }
    }
    let all = futures_util::stream::iter(jobs.iter().map(|job| {
        let (chrome, server, real) = (&chrome, &server, real.as_str());
        async move { (job, run_checked(chrome, server, real, job).await) }
    }))
    .buffer_unordered(AT_ONCE)
    .collect::<Vec<_>>();
    let outcomes = tokio::time::timeout(TOTAL, all).await;
    chrome.close().await;
    let mut outcomes = outcomes.unwrap_or_else(|_| {
        panic!(
            "the panel scenarios did not finish in {} s",
            TOTAL.as_secs()
        )
    });
    outcomes.sort_by_key(|(job, _)| job.id);
    let mut problems = Vec::new();
    for (job, outcome) in &outcomes {
        let name = job.scenario.name;
        let against = if job.mutated.is_some() {
            "without its guard"
        } else {
            "real"
        };
        let shown = match (job.mutated.is_some(), outcome) {
            (false, Ok(())) => "pass".to_string(),
            (false, Err(e)) => format!("FAIL ({e})"),
            (true, Ok(())) => "PASS (the test cannot fail)".to_string(),
            (true, Err(e)) => format!("fails ({e})"),
        };
        println!("{name:<80} {against}: {shown}");
        match (job.mutated.is_some(), outcome) {
            (false, Err(e)) => {
                problems.push(format!("{name}: fails against the real panel.js: {e}"));
            }
            (true, Ok(())) => problems.push(format!("{name}: still passes with its guard removed")),
            // A run with its guard removed must fail on its assertion, not on a stalled browser.
            (true, Err(e)) if e.contains("Chromium ended") || e.contains("no answer in") => {
                problems.push(format!(
                    "{name}: without its guard it failed on the browser, not the assertion: {e}"
                ));
            }
            _ => {}
        }
    }
    println!(
        "{} runs in {} ms; requests that reached the local server: {}",
        outcomes.len(),
        started.elapsed().as_millis(),
        server.hits.lock().map_or(0, |h| h.len())
    );
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
