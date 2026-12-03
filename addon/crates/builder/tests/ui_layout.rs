//! The builder's layout in Chromium: a card in the thread keeps its whole height and the thread
//! scrolls, so a long plan never hides its own end (seen live on 2026-12-03, a plan card cut
//! below "What it may do" with its confirm button out of reach).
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
  while (!document.querySelector('link[rel=stylesheet]') && Date.now() - t0 < 5000) await new Promise((r) => setTimeout(r, 50));
  await new Promise((r) => setTimeout(r, 200));
  const thread = document.createElement('div');
  thread.className = 'thread';
  for (let i = 0; i < 3; i++) {
    const card = document.createElement('div');
    card.className = 'card plan-card';
    card.innerHTML = Array.from({ length: 30 }, (_, n) => `<p>row ${n}</p>`).join('') + '<button>Confirm</button>';
    thread.appendChild(card);
  }
  document.body.appendChild(thread);
  const cards = [...thread.children].map((c) => ({ height: Math.round(c.getBoundingClientRect().height), content: c.scrollHeight }));
  return JSON.stringify({ cards, threadScrolls: thread.scrollHeight > thread.clientHeight });
})()";

#[tokio::test(flavor = "multi_thread")]
async fn a_card_in_the_thread_keeps_its_height_and_the_thread_scrolls() {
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

    let cards = report["cards"].as_array().expect("cards measured");
    assert_eq!(cards.len(), 3);
    for card in cards {
        assert!(
            card["height"].as_i64() >= card["content"].as_i64(),
            "a card shows all of its content: {card}"
        );
    }
    assert_eq!(report["threadScrolls"], true, "the thread scrolls instead");
}
