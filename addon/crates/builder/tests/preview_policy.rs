//! The builder UI under its own content security policy, in Chromium: the UI's module runs by its
//! hash, and a preview framed with the shared wrapper (`addon/ui/js/frame.js`) runs the composed
//! page, which inherits that policy as a srcdoc frame, while a worklet from inside it reaches no host.
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::get;
use builder::ui;
use harness::browser::{Chrome, ChromeConfig, find_chromium};
use harness::page::compose;

fn chromium_or_skip() -> bool {
    if find_chromium(None).is_none() {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and no Chromium was found"
        );
        eprintln!("skipped: no Chromium binary");
        return false;
    }
    true
}

/// The wrapper block of frame.js, as the panel and the preview run it.
fn wrapper() -> String {
    let frame = ui::FILES
        .iter()
        .find(|(n, _, _)| *n == "js/frame.js")
        .map(|(_, _, t)| *t)
        .expect("frame.js is served");
    let start = frame
        .find("// ---- BEGIN shared frame wrapper")
        .expect("begin marker");
    let end = frame
        .find("// ---- END shared frame wrapper")
        .expect("end marker");
    frame[start..end].to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_preview_runs_under_the_ui_policy_and_its_worklets_reach_no_host() {
    if !chromium_or_skip() {
        return;
    }
    let hits = Arc::new(Mutex::new(0usize));
    let seen = Arc::clone(&hits);
    let app = Router::new()
        .route(
            "/leak.js",
            get(move || {
                if let Ok(mut n) = seen.lock() {
                    *n += 1;
                }
                async { "" }
            }),
        )
        .fallback(ui::serve);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let leak = format!("http://127.0.0.1:{port}/leak.js");
    let mut files = BTreeMap::new();
    files.insert(
        "index.html".to_string(),
        format!(
            "<body><p>x</p><script type=\"module\">import \"./b.js\";\ntop.postMessage({{ rep: 'module ran' }}, '*');\ntry {{ await CSS.paintWorklet.addModule({leak:?}); top.postMessage({{ rep: 'worklet added' }}, '*'); }} catch (e) {{ top.postMessage({{ rep: 'worklet ' + e.name }}, '*'); }}</script></body>"
        )
        .into_bytes(),
    );
    files.insert(
        "b.js".to_string(),
        b"top.postMessage({ rep: 'b ran' }, '*');\n".to_vec(),
    );
    let page_html = compose(&files).expect("the preview page composes");

    let chrome = Chrome::launch(&ChromeConfig::default())
        .await
        .expect("Chromium");
    let tab = chrome.new_page().await.expect("tab");
    tab.goto(format!("http://127.0.0.1:{port}/"))
        .await
        .expect("the UI loads");
    let script = format!(
        "(async () => {{\n{wrapper}\nconst t0 = Date.now();\nwhile (!document.querySelector('.boot') && Date.now() - t0 < 5000) await new Promise((r) => setTimeout(r, 50));\nconst out = {{ reps: [], hello: false }};\nconst policy = (await fetch('/')).headers.get('content-security-policy');\nconst f = document.createElement('iframe');\nf.setAttribute('sandbox', 'allow-scripts');\naddEventListener('message', (e) => {{\n  if (e.data && e.data.rep) out.reps.push(e.data.rep);\n  if (isHello(e, f) && !out.hello) {{ out.hello = true; const ch = new MessageChannel(); f.contentWindow.postMessage({{ ab: 1, type: 'init', session: {{}}, ctx: {{}} }}, '*', [ch.port2]); }}\n}});\nf.srcdoc = outerDoc({page});\ndocument.body.append(f);\nconst t = Date.now();\nwhile (Date.now() - t < 8000 && !(out.hello && out.reps.some((r) => r.startsWith('worklet')) && out.reps.includes('b ran'))) await new Promise((r) => setTimeout(r, 50));\nreturn JSON.stringify({{ ...out, policy, booted: !!document.querySelector('.boot') }});\n}})()",
        wrapper = wrapper(),
        page = serde_json::to_string(&page_html).expect("json"),
    );
    let report: serde_json::Value = tab
        .evaluate(script)
        .await
        .ok()
        .and_then(|r| r.as_str().map(str::to_owned))
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    tokio::time::sleep(Duration::from_millis(800)).await;
    chrome.close().await;
    println!("{report}");

    let sent = report["policy"].as_str().unwrap_or_default();
    let nonce = sent
        .split("'nonce-")
        .nth(1)
        .and_then(|r| r.split('\'').next())
        .unwrap_or_default();
    assert!(
        nonce.len() >= 32,
        "the page's policy carries a nonce: {sent}"
    );
    assert_eq!(sent, ui::policy(Some(nonce)), "the UI sends its policy");
    assert_eq!(
        report["booted"], true,
        "main.js ran under the policy by its hash"
    );
    assert_eq!(
        report["hello"], true,
        "the page's SDK said hello through the relay"
    );
    let reps: Vec<&str> = report["reps"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    assert!(reps.contains(&"module ran"), "the app module ran: {reps:?}");
    assert!(reps.contains(&"b ran"), "its data: import ran: {reps:?}");
    assert!(
        reps.iter()
            .any(|r| r.starts_with("worklet ") && *r != "worklet added"),
        "the worklet was refused: {reps:?}"
    );
    assert_eq!(
        *hits.lock().expect("hits"),
        0,
        "no worklet reached the host"
    );
}
