//! The local model check as the provider sheet draws it, in Chromium: each line's first word
//! is its marker, shown once, and the summary is shown once; the sheet opens on a running check.
#![allow(clippy::disallowed_methods)]

use axum::Router;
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

const SCRIPT: &str = r"(async () => {
  const t0 = Date.now();
  while (!(window.__ab && window.__ab.qualTerm) && Date.now() - t0 < 5000) await new Promise((r) => setTimeout(r, 50));
  const draw = (q) => {
    const el = document.createElement('div');
    el.innerHTML = window.__ab.qualTerm(q);
    return { text: el.textContent, marks: [...el.querySelectorAll('.h, .x')].map((s) => `${s.className}:${s.textContent}`), step: !!el.querySelector('#qual-working') };
  };
  const refused = 'Refused. Unreliable tool calls would break builds part way.';
  return JSON.stringify({
    ended: draw({ lines: [
      { ok: true, text: 'pass  context window 65,536 tokens (32,000 needed)' },
      { ok: false, text: 'FAIL  tool calls 0 of 20 parsed (all 20 needed). Probes 1 to 20: it made no tool call.' },
      { ok: false, text: refused },
    ], running: false, done: true, ok: false, summary: refused, advice: [] }),
    bare: draw({ lines: [], running: false, done: true, ok: false, summary: 'A build is running. Check the model when it ends.', advice: [] }),
    running: draw({ lines: [{ ok: true, text: 'pass  Responses API offered' }], running: true, done: false, working: 'Tool-call probe 7 of 20', startedAt: Date.now() - 125000, advice: [] }),
    picks: [
      window.__ab.sheetPickFor({}, { provider: 'codex' }, { running: true }),
      window.__ab.sheetPickFor({}, { provider: 'codex' }, { running: false, done: true }),
      window.__ab.sheetPickFor({ pick: 'claude' }, { provider: 'codex' }, { running: true }),
      window.__ab.sheetPickFor({}, { provider: 'codex_api_key' }, null),
    ],
  });
})()";

#[tokio::test(flavor = "multi_thread")]
async fn the_check_shows_each_marker_and_the_summary_once() {
    if !chromium_or_skip() {
        return;
    }
    let app = Router::new().fallback(ui::serve);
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
    tab.goto(format!("http://127.0.0.1:{port}/"))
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

    let ended = &report["ended"];
    assert_eq!(
        ended["text"],
        "pass  context window 65,536 tokens (32,000 needed)\nFAIL  tool calls 0 of 20 parsed (all 20 needed). Probes 1 to 20: it made no tool call.\nRefused. Unreliable tool calls would break builds part way.",
        "each line once, as it came, and the summary once"
    );
    assert_eq!(
        ended["marks"],
        serde_json::json!(["h:pass", "x:FAIL", "x:Refused."]),
        "the first word is the coloured marker"
    );
    assert_eq!(
        report["bare"]["text"], "A build is running. Check the model when it ends.",
        "a summary with no lines of its own is shown"
    );
    let running = &report["running"];
    assert_eq!(running["step"], true, "the step shows while it runs");
    let text = running["text"].as_str().unwrap_or_default();
    assert!(
        text.contains("Tool-call probe 7 of 20 (running 2 min 5 s)"),
        "{text}"
    );
    assert_eq!(
        report["picks"],
        serde_json::json!(["local", "codex", "claude", "apikey"]),
        "the sheet opens on a running check unless a tile is asked for"
    );
}

const RESYNC: &str = r"(async () => {
  const t0 = Date.now();
  while (!(window.__ab && window.__ab.S) && Date.now() - t0 < 5000) await new Promise((r) => setTimeout(r, 50));
  const S = window.__ab.S;
  const check = { running: true, lines: [{ ok: true, line: 'pass  context window 32,768 tokens (32,000 needed)' }], working: 'Tool-call probe 15 of 20', elapsed_secs: 600, model: 'bonsai' };
  const real = window.fetch;
  window.fetch = async (u, o) => (String(u).endsWith('api/providers')
    ? new Response(JSON.stringify([{ id: 'local', status: 'checking', check }]), { status: 200, headers: { 'Content-Type': 'application/json' } })
    : real(u, o));
  S.qual = { lines: [], running: true, done: false, advice: [], working: 'Tool-call probe 4 of 20', startedAt: Date.now() };
  const visible = document.visibilityState;
  document.dispatchEvent(new Event('visibilitychange'));
  const t1 = Date.now();
  while (S.qual && S.qual.working !== 'Tool-call probe 15 of 20' && Date.now() - t1 < 3000) await new Promise((r) => setTimeout(r, 50));
  return JSON.stringify({ visible, working: S.qual && S.qual.working, lines: S.qual ? S.qual.lines.length : -1 });
})()";

/// A page that comes back from the background missed the check's events; it reads the check
/// again from the builder, or it shows the step it last heard (probe 4 of 20 at 15).
#[tokio::test(flavor = "multi_thread")]
async fn a_page_that_comes_back_reads_the_check_again() {
    if !chromium_or_skip() {
        return;
    }
    let app = Router::new().fallback(ui::serve);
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
    tab.goto(format!("http://127.0.0.1:{port}/"))
        .await
        .expect("the UI loads");
    let report: serde_json::Value = tab
        .evaluate(RESYNC)
        .await
        .ok()
        .and_then(|r| r.as_str().map(str::to_owned))
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    chrome.close().await;
    assert_eq!(report["visible"], "visible", "{report}");
    assert_eq!(report["working"], "Tool-call probe 15 of 20", "{report}");
    assert_eq!(report["lines"], 1, "{report}");
}
