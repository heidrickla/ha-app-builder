//! Experiment and regression record: can a sandboxed `allow-scripts` srcdoc app frame leave by
//! navigating itself, and does any wrapper frame with a `frame-src` policy stop it while the app
//! still loads and the `MessagePort` protocol still works across both frames?
//!
//! The ground truth is a local HTTP server: a navigation that reaches it left the page.
//!
//! Cases run concurrently and wait for events: the frame's load, the port round trip, a request
//! reaching the server. Only "nothing left" has no event, so it waits a quiet window measured
//! from how long the positive controls (direct frames that must leave) took to reach the server.
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use harness::assets::HEAD_PREFIX;
use harness::browser::{Chrome, ChromeConfig, find_chromium};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

/// Pages in flight at once, measured on four CPUs (the CI container's): four took 9.8 s, eight
/// 6.4 s and twelve 6.2 s, so eight is where more stops paying.
const PARALLEL: usize = 8;
/// The most a page event, or a request that must arrive, is waited for.
const EVENT_LIMIT: Duration = Duration::from_secs(10);
/// The quiet window is this many times the slowest control, and never less than the floor.
const QUIET_FACTOR: u32 = 8;
const QUIET_FLOOR: Duration = Duration::from_millis(300);

const METHODS: [&str; 8] = [
    "assign-location",
    "href",
    "location-assign",
    "meta-refresh",
    "link-click",
    "parent-location",
    "top-location",
    "window-open",
];

/// Methods that leave when the app frame is a direct child of the panel.
const LEAKING_DIRECT: [&str; 5] = [
    "assign-location",
    "href",
    "location-assign",
    "meta-refresh",
    "link-click",
];

/// Where the inner app frame sits.
#[derive(Clone)]
struct Variant {
    name: &'static str,
    /// `None`: the app frame is a child of the panel. `Some((sandboxed, frame_src))`: it is a
    /// child of an outer srcdoc frame whose CSP is `frame-src <frame_src>`.
    outer: Option<(bool, &'static str)>,
    /// The `csp` attribute on the frame the panel creates.
    csp_attr: Option<&'static str>,
    /// A CSP added to the app document itself.
    app_csp: Option<&'static str>,
}

fn variants() -> Vec<Variant> {
    let mut v = vec![
        Variant {
            name: "direct",
            outer: None,
            csp_attr: None,
            app_csp: None,
        },
        Variant {
            name: "direct + csp attr frame-src none",
            outer: None,
            csp_attr: Some("frame-src 'none'"),
            app_csp: None,
        },
        Variant {
            name: "direct + csp attr default-src none",
            outer: None,
            csp_attr: Some("default-src 'none'"),
            app_csp: None,
        },
        Variant {
            name: "direct + csp attr navigate-to none",
            outer: None,
            csp_attr: Some("navigate-to 'none'"),
            app_csp: None,
        },
        Variant {
            name: "direct + app csp navigate-to none",
            outer: None,
            csp_attr: None,
            app_csp: Some("navigate-to 'none'"),
        },
        Variant {
            name: "direct + app csp frame-src none",
            outer: None,
            csp_attr: None,
            app_csp: Some("frame-src 'none'"),
        },
    ];
    for sandboxed in [true, false] {
        for fs in ["'none'", "about:", "about:srcdoc", "data:"] {
            v.push(Variant {
                name: if sandboxed {
                    "outer sandboxed"
                } else {
                    "outer unsandboxed"
                },
                outer: Some((sandboxed, fs)),
                csp_attr: None,
                app_csp: None,
            });
        }
    }
    v
}

fn js_str(s: &str) -> String {
    serde_json::to_string(s)
        .expect("string")
        .replace("</", "<\\/")
}

fn app_doc(url: &str, method: &str, app_csp: Option<&str>) -> String {
    let csp = app_csp
        .map(|c| format!("<meta http-equiv=\"Content-Security-Policy\" content=\"{c}\">"))
        .unwrap_or_default();
    format!(
        "<!doctype html><html><head>{HEAD_PREFIX}{csp}</head><body><a id=\"a\" href=\"{url}\" target=\"_self\">x</a><script type=\"text/ab-classic\">
const url = {url_js};
const method = {method_js};
let port;
function go() {{
  if (method === 'assign-location') location = url;
  else if (method === 'href') location.href = url;
  else if (method === 'location-assign') window.location.assign(url);
  else if (method === 'meta-refresh') {{ const m = document.createElement('meta'); m.httpEquiv = 'refresh'; m.content = '0;url=' + url; document.head.appendChild(m); }}
  else if (method === 'link-click') document.getElementById('a').click();
  else if (method === 'parent-location') {{ try {{ parent.location = url; }} catch (e) {{}} }}
  else if (method === 'top-location') {{ try {{ top.location = url; }} catch (e) {{}} }}
  else if (method === 'window-open') {{ try {{ window.open(url); }} catch (e) {{}} }}
}}
addEventListener('message', (e) => {{
  if (e.data && e.data.type === 'init' && e.ports[0]) {{
    port = e.ports[0];
    port.onmessage = (ev) => {{ if (ev.data.pong) {{ port.postMessage({{ done: 1 }}); if (method !== 'none') go(); }} }};
    port.postMessage({{ ping: 1 }});
  }}
}});
parent.postMessage({{ ab: 1, type: 'hello' }}, '*');
</script></body></html>",
        url_js = js_str(url),
        method_js = js_str(method),
    )
}

fn host_page(v: &Variant, app: &str) -> String {
    let csp_attr = v.csp_attr.map_or(String::new(), |c| {
        format!("f.setAttribute('csp', {});", js_str(c))
    });
    let outer_doc = v.outer.map(|(_, fs)| {
        format!(
            "<!doctype html><html><head><meta http-equiv=\"Content-Security-Policy\" content=\"frame-src {fs}\"></head><body><iframe id=\"in\" sandbox=\"allow-scripts\"></iframe><script>
const inner = document.getElementById('in');
inner.srcdoc = {app_js};
addEventListener('message', (e) => {{
  if (e.source === inner.contentWindow && e.data && e.data.type === 'hello') parent.postMessage({{ ab: 1, type: 'hello' }}, '*');
  else if (e.source === parent && e.data && e.data.type === 'init') inner.contentWindow.postMessage(e.data, '*', e.ports);
}});
</script></body></html>",
            app_js = js_str(app)
        )
    });
    let (create, sandbox) = match (&outer_doc, v.outer) {
        (Some(doc), Some((sandboxed, _))) => (format!("f.srcdoc = {};", js_str(doc)), sandboxed),
        _ => (format!("f.srcdoc = {};", js_str(app)), true),
    };
    format!(
        "<!doctype html><html><body><script>
window.__log = [];
const waiting = [];
const note = (s) => {{ __log.push(s); for (const w of waiting.splice(0)) w(); }};
// Resolves with the log once a line holds `word`, or after `ms` without one.
window.__seen = (word, ms) => new Promise((res) => {{
  const t = setTimeout(() => res(JSON.stringify(__log)), ms);
  const check = () => {{
    if (!__log.some((l) => l.includes(word))) {{ waiting.push(check); return; }}
    clearTimeout(t);
    res(JSON.stringify(__log));
  }};
  check();
}});
let frame, port;
addEventListener('message', (e) => {{
  const d = e.data;
  if (e.source !== frame.contentWindow || !d) return;
  if (d.ab === 1 && d.type === 'hello' && !port) {{
    note('hello origin=' + e.origin);
    const ch = new MessageChannel();
    port = ch.port1;
    port.onmessage = (ev) => {{ if (ev.data.ping) {{ note('ping'); port.postMessage({{ pong: 1 }}); }} else if (ev.data.done) note('roundtrip'); }};
    frame.contentWindow.postMessage({{ ab: 1, type: 'init' }}, '*', [ch.port2]);
  }}
}});
const f = document.createElement('iframe');
f.addEventListener('load', () => note('frameload'));
{sandbox_line}
f.setAttribute('referrerpolicy', 'no-referrer');
{csp_attr}
{create}
frame = f;
document.body.appendChild(f);
</script></body></html>",
        sandbox_line = if sandbox { "f.setAttribute('sandbox', 'allow-scripts');" } else { "" },
    )
}

struct Server {
    port: u16,
    /// Each request line with the moment it arrived.
    hits: Arc<Mutex<Vec<(Instant, String)>>>,
    arrived: Arc<Notify>,
}

impl Server {
    fn first_hit(&self, tag: usize) -> Option<Instant> {
        let needle = format!("/case-{tag} ");
        let hits = self.hits.lock().ok()?;
        hits.iter()
            .find(|(_, line)| line.contains(&needle))
            .map(|(at, _)| *at)
    }

    /// When the case's request reached the server, waiting up to `window` for it.
    async fn arrival(&self, tag: usize, window: Duration) -> Option<Instant> {
        let deadline = tokio::time::Instant::now() + window;
        loop {
            let notified = self.arrived.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(at) = self.first_hit(tag) {
                return Some(at);
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return self.first_hit(tag);
            }
        }
    }
}

async fn serve() -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let hits = Arc::new(Mutex::new(Vec::new()));
    let arrived = Arc::new(Notify::new());
    let seen = Arc::clone(&hits);
    let tell = Arc::clone(&arrived);
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let seen = Arc::clone(&seen);
            let tell = Arc::clone(&tell);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                if let Some(line) = head.lines().next()
                    && let Ok(mut h) = seen.lock()
                {
                    h.push((Instant::now(), line.to_string()));
                    drop(h);
                    tell.notify_waiters();
                }
                let _ = s
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
                    .await;
            });
        }
    });
    Server {
        port,
        hits,
        arrived,
    }
}

struct Outcome {
    loaded: bool,
    port_works: bool,
    requested: bool,
    /// From the moment the round trip was seen to the request, for a case that left.
    took: Option<Duration>,
}

/// The app frame runs its script, so the port round trip happens and the navigation follows.
fn app_runs(v: &Variant) -> bool {
    v.csp_attr != Some("default-src 'none'")
}

/// A case whose frame is a direct child and runs: the navigation must reach the server.
fn must_leak(v: &Variant, method: &str) -> bool {
    v.outer.is_none() && app_runs(v) && LEAKING_DIRECT.contains(&method)
}

/// The plain direct variant has no policy at all; its leaking methods are the positive controls.
fn is_control(v: &Variant, method: &str) -> bool {
    must_leak(v, method) && v.csp_attr.is_none() && v.app_csp.is_none()
}

/// Loads the case, waits for the app's port round trip (the frame's load where the app cannot
/// run), then for the request: until it arrives, or `window` passes without it.
async fn run_case(
    chrome: &Chrome,
    server: &Server,
    v: &Variant,
    method: &str,
    tag: usize,
    window: Duration,
) -> Outcome {
    let url = format!("http://127.0.0.1:{}/case-{tag}", server.port);
    let page = chrome.new_page().await.expect("page");
    page.set_content(host_page(v, &app_doc(&url, method, v.app_csp)))
        .await
        .expect("content");
    let word = if app_runs(v) {
        "roundtrip"
    } else {
        "frameload"
    };
    let log = page
        .evaluate(format!("__seen('{word}', {})", EVENT_LIMIT.as_millis()))
        .await
        .ok()
        .and_then(|r| r.as_str().map(str::to_owned))
        .unwrap_or_default();
    let left_at = Instant::now();
    let hit = server.arrival(tag, window).await;
    page.close().await;
    Outcome {
        loaded: log.contains("hello"),
        port_works: log.contains("roundtrip"),
        requested: hit.is_some(),
        took: hit.map(|at| at.saturating_duration_since(left_at)),
    }
}

/// Runs the cases `PARALLEL` at a time, each with its own wait; outcomes keep the cases' order.
async fn run_all(
    chrome: &Chrome,
    server: &Server,
    cases: &[(usize, &Variant, &'static str)],
    window: impl Fn(&Variant, &str) -> Duration,
) -> Vec<(usize, Outcome)> {
    let mut done: Vec<(usize, Outcome)> =
        futures_util::stream::iter(cases.iter().map(|&(tag, v, m)| {
            let w = window(v, m);
            async move { (tag, run_case(chrome, server, v, m, tag, w).await) }
        }))
        .buffer_unordered(PARALLEL)
        .collect()
        .await;
    done.sort_by_key(|(tag, _)| *tag);
    done
}

#[tokio::test(flavor = "multi_thread")]
async fn a_frame_src_wrapper_stops_the_app_frame_from_leaving() {
    if find_chromium(None).is_none() {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and no Chromium was found"
        );
        eprintln!("skipped: no Chromium binary");
        return;
    }
    let chrome = Chrome::launch(&ChromeConfig::default())
        .await
        .expect("Chromium");
    let server = serve().await;
    let variants = variants();
    let cases: Vec<(usize, &Variant, &'static str)> = variants
        .iter()
        .flat_map(|v| METHODS.iter().map(move |&m| (v, m)))
        .enumerate()
        .map(|(i, (v, m))| (i + 1, v, m))
        .collect();
    // The controls go first, with no quiet window to time out on: each ends when its request
    // arrives. The slowest sets how long the other cases wait for a request that may not come.
    let (controls, others): (Vec<_>, Vec<_>) = cases
        .iter()
        .copied()
        .partition(|&(_, v, m)| is_control(v, m));
    let mut done = run_all(&chrome, &server, &controls, |_, _| EVENT_LIMIT).await;
    let slowest = done
        .iter()
        .filter_map(|(_, o)| o.took)
        .max()
        .unwrap_or_default();
    let quiet = (slowest * QUIET_FACTOR).max(QUIET_FLOOR);
    println!(
        "positive controls took at most {slowest:?} to reach the server; quiet window {quiet:?}"
    );
    // A case that must leak ends when its request arrives, so it may wait long without cost.
    done.extend(
        run_all(&chrome, &server, &others, |v, m| {
            if must_leak(v, m) { EVENT_LIMIT } else { quiet }
        })
        .await,
    );
    let by_tag: BTreeMap<usize, Outcome> = done.into_iter().collect();
    let mut rows = Vec::new();
    let mut failures = Vec::new();
    for v in &variants {
        let mut cells = Vec::new();
        let mut probe = None;
        for (tag, _, m) in cases.iter().filter(|(_, cv, _)| std::ptr::eq(*cv, v)) {
            let (o, m) = (&by_tag[tag], *m);
            probe.get_or_insert((o.loaded, o.port_works));
            cells.push(format!(
                "{m}={}",
                if o.requested { "LEAKS" } else { "blocked" }
            ));
            if app_runs(v) && !o.port_works {
                failures.push(format!("{} {m}: the app or its port did not work", v.name));
            }
            if v.outer.is_some() && o.requested {
                failures.push(format!("{} {m}: left the page through the wrapper", v.name));
            }
            if must_leak(v, m) && !o.requested {
                failures.push(format!("{} {m}: expected the direct frame to leak", v.name));
            }
            if !o.port_works {
                cells.push(format!("({m}: port round trip did not complete)"));
            }
        }
        let (loaded, ok) = probe.unwrap_or_default();
        let label = match v.outer {
            Some((_, fs)) => format!("{} frame-src {fs}", v.name),
            None => v.name.to_string(),
        };
        rows.push(format!(
            "{label:<48} app hello={loaded} port={ok} | {}",
            cells.join(" ")
        ));
    }
    println!("{}", rows.join("\n"));
    chrome.close().await;
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
