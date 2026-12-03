//! A confirmation in Chromium acts on the app it was opened for: moving to another app (Back,
//! Forward or the sidebar) closes it, so its button never reaches the app now showing. Runs the
//! UI against its dev mock.
#![allow(clippy::disallowed_methods)]

use axum::Router;
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::get;
use builder::ui;
use harness::browser::{Chrome, ChromeConfig, find_chromium};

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

fn js(body: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/javascript")], body)
}

const SCRIPT: &str = r"(async () => {
  const wait = async (f) => { const t0 = Date.now(); while (!f() && Date.now() - t0 < 8000) await new Promise((r) => setTimeout(r, 50)); return f(); };
  await wait(() => window.__ab);
  const S = window.__ab.S;
  await wait(() => S.app && S.app.id === 'laundry-timer' && document.querySelector('[data-action=unpublish]'));
  const posts = [];
  const send = window.fetch;
  window.fetch = (u, o) => { if (o && o.method === 'POST') posts.push(String(u)); return send(u, o); };
  document.querySelector('[data-action=unpublish]').click();
  const opened = !!(await wait(() => document.querySelector('[data-action=confirm-yes]')));
  location.hash = '#/apps/energy-today';
  await wait(() => S.app && S.app.id === 'energy-today');
  const yes = document.querySelector('[data-action=confirm-yes]');
  if (yes) yes.click();
  await new Promise((r) => setTimeout(r, 300));
  return JSON.stringify({ opened, stillOpen: !!yes, posts });
})()";

#[tokio::test(flavor = "multi_thread")]
async fn a_confirmation_closes_when_another_app_is_opened() {
    if !chromium_or_skip() {
        return;
    }
    let app = Router::new()
        .route(
            "/dev/mock.js",
            get(|| async { js(include_str!("../../../ui/dev/mock.js")) }),
        )
        .route(
            "/dev/fixtures.js",
            get(|| async { js(include_str!("../../../ui/dev/fixtures.js")) }),
        )
        .fallback(ui::serve);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let chrome = Chrome::launch(&ChromeConfig::default())
        .await
        .expect("Chromium");
    let tab = chrome.new_page().await.expect("tab");
    tab.goto(format!(
        "http://127.0.0.1:{port}/?mock=1#/apps/laundry-timer"
    ))
    .await
    .expect("the UI loads");
    let report: serde_json::Value = tab
        .evaluate(SCRIPT)
        .await
        .ok()
        .and_then(|r| r.as_str().map(str::to_owned))
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    chrome.close().await;
    println!("{report}");

    assert_eq!(report["opened"], true, "the confirmation opened: {report}");
    assert_eq!(
        report["stillOpen"], false,
        "it closed on the move: {report}"
    );
    assert_eq!(report["posts"], serde_json::json!([]), "{report}");
}
