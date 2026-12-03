//! The whole SDK suite (`addon/sdk/test`) in Chromium: keep-in-step with SCHEMA, every sample
//! preview rendered clean, protocol, undo, dialogs, error cards and awkward states.
#![allow(clippy::disallowed_methods)]

use std::path::Path;

use harness::browser::{Chrome, ChromeConfig, find_chromium};
use harness::suite::{SuiteOptions, run_suite};

#[tokio::test(flavor = "multi_thread")]
async fn the_sdk_suite_passes_in_chromium() {
    if find_chromium(None).is_none() {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and no Chromium was found"
        );
        eprintln!("skipped: no Chromium binary");
        return;
    }
    let dir = std::env::var_os("AB_HARNESS_DIR").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf(),
        Into::into,
    );
    let root = dir.join("../../..");
    let out = tempfile::tempdir().expect("temp dir");
    let chrome = Chrome::launch(&ChromeConfig::default())
        .await
        .expect("Chromium launches");
    let rep = run_suite(
        &chrome,
        &SuiteOptions {
            root,
            out: out.path().to_path_buf(),
            write_widgets: false,
            screenshots: true,
        },
    )
    .await
    .expect("the suite runs");
    chrome.close().await;
    println!("{}", rep.lines.join("\n"));
    assert!(
        rep.passed,
        "the SDK suite failed:\n{}",
        rep.lines.join("\n")
    );
    assert!(rep.checks >= 40, "only {} checks ran", rep.checks);
}
