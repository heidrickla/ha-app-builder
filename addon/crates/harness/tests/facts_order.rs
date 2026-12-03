//! The SDK reads the facts through the render session's port whichever way round the facts event and
//! its reply arrive: the panel promises neither order. Skipped without a Chromium binary unless
//! `AB_REQUIRE_CHROMIUM=1`.
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use harness::browser::{Chrome, ChromeConfig, find_chromium};
use harness::fixtures::Fixtures;
use harness::mock::{Ack, Home, MockHome, services_from_catalogue};
use harness::session::{AppMeta, Session, SessionOptions};
use manifest_rules::{Access, Catalogue};

const PAGE: &str =
    "<!doctype html><html><head><title>t</title></head><body><script type=\"module\">
const l = await ha.entities({ domain: 'light' });
const out = document.createElement('p'); out.id = 'out';
out.textContent = l.items.map((i) => i.entity_id + ':' + i.name).join(',');
document.body.append(out);
</script></body></html>";

const READ: &str = "(async () => { while (!document.getElementById('out')) await new Promise((r) => setTimeout(r, 10)); return document.getElementById('out').textContent; })()";

#[tokio::test(flavor = "multi_thread")]
async fn the_sdk_reads_the_facts_in_either_acknowledgement_order() {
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
    let access: Access =
        serde_json::from_value(serde_json::json!({"reads": ["light.kitchen"]})).expect("access");
    let mut files = BTreeMap::new();
    files.insert("index.html".to_string(), PAGE.as_bytes().to_vec());
    let page = harness::page::compose(&files).unwrap();
    let chrome = Chrome::launch(&ChromeConfig::default())
        .await
        .expect("Chromium launches");
    let meta = AppMeta {
        id: "facts".into(),
        name: "Facts".into(),
        version: 1,
    };
    let mut seen = Vec::new();
    for ack in [Ack::EventFirst, Ack::ReplyFirst] {
        let mut home = Home::new(
            &Fixtures::regression(&access),
            &access,
            services_from_catalogue(&catalogue),
        );
        home.ack = ack;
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
        let got = session.eval_iso_pumped(READ, 15_000).await.unwrap();
        session.close().await;
        seen.push((ack, got));
    }
    chrome.close().await;
    for (ack, got) in &seen {
        let text = got.as_ref().and_then(|v| v.as_str()).unwrap_or_default();
        assert!(
            text.starts_with("light.kitchen:"),
            "{ack:?}: the page read {got:?}"
        );
    }
    assert_eq!(seen[0].1, seen[1].1, "the two orders read different facts");
}
