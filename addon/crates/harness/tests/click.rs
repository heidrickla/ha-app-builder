//! A click sent as soon as the app frame is ready reaches it. Chromium routes the first mouse
//! events after the frame, its own target, appears unevenly: a move or a press is lost, or only
//! the release arrives. `click_at` moves the pointer in and sends the press again until the frame
//! has counted it, so the app sees a whole click. Skipped without a Chromium binary unless `AB_REQUIRE_CHROMIUM=1`.
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use harness::browser::{Chrome, ChromeConfig, find_chromium};
use harness::fixtures::Fixtures;
use harness::mock::{Home, MockHome, services_from_catalogue};
use harness::session::{AppMeta, Session, SessionOptions};
use manifest_rules::{Access, Catalogue};

const SESSIONS: usize = 15;

#[tokio::test(flavor = "multi_thread")]
async fn a_click_right_after_ready_reaches_the_app() {
    if find_chromium(None).is_none() {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and no Chromium was found"
        );
        eprintln!("skipped: no Chromium binary");
        return;
    }
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let catalogue: Catalogue =
        serde_json::from_str(&std::fs::read_to_string(dir.join("tests/catalogue.json")).unwrap())
            .unwrap();
    let mut files = BTreeMap::new();
    for name in ["index.html", "app.json"] {
        files.insert(
            name.to_string(),
            std::fs::read(dir.join("tests/apps/lights").join(name)).unwrap(),
        );
    }
    let app: serde_json::Value = serde_json::from_slice(&files["app.json"]).unwrap();
    let access: Access = serde_json::from_value(app["access"].clone()).unwrap();
    let page = harness::page::compose(&files).unwrap();
    let chrome = Chrome::launch(&ChromeConfig::default())
        .await
        .expect("Chromium launches");

    let mut lost = Vec::new();
    for n in 0..SESSIONS {
        let fixtures = Fixtures::regression(&access);
        let home = Home::new(&fixtures, &access, services_from_catalogue(&catalogue));
        let meta = AppMeta {
            id: "lights".into(),
            name: "Lights".into(),
            version: 1,
        };
        let mut session = Session::start(
            &chrome,
            MockHome::new(home),
            &meta,
            &page,
            SessionOptions::phone(),
        )
        .await
        .unwrap();
        session.wait_ready(10_000).await.unwrap().unwrap();
        let before = session.seen().await.unwrap();
        session.click_at(100.0, 100.0).await.unwrap();
        let after = session.seen().await.unwrap();
        if after.clicks != before.clicks + 1 {
            lost.push(n);
        }
        session.close().await;
    }
    chrome.close().await;
    assert!(
        lost.is_empty(),
        "clicks the app frame did not receive whole, by session: {lost:?}"
    );
}
