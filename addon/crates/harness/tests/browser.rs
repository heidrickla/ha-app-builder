//! The browser checks in real Chromium: a good app that passes every check and a known-bad app
//! per check that fails with the expected line. Skipped without a Chromium binary unless
//! `AB_REQUIRE_CHROMIUM=1`. The accessibility check needs axe-core (`sdk/test/fetch-axe.sh`).
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeMap;
use std::path::PathBuf;

#[path = "../../../test-support/read_bundle.rs"]
mod read_bundle_support;
use read_bundle_support::read_bundle;

use checks::{Bundle, CheckResult, Status};
use harness::browser::{Chrome, ChromeConfig, find_chromium};
use harness::run::{BrowserInput, SampleCheck, run_some_browser_checks};
use manifest_rules::Catalogue;

/// The crate directory; `AB_HARNESS_DIR` points at it when the test binary runs away from the
/// machine that built it, such as in a container.
fn crate_dir() -> PathBuf {
    std::env::var_os("AB_HARNESS_DIR")
        .map_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")), PathBuf::from)
}

fn apps() -> PathBuf {
    crate_dir().join("tests/apps")
}

fn catalogue() -> Catalogue {
    let text =
        std::fs::read_to_string(crate_dir().join("tests/catalogue.json")).expect("catalogue");
    serde_json::from_str(&text).expect("catalogue parses")
}

fn axe() -> PathBuf {
    std::env::var_os("AB_AXE").map_or_else(
        || crate_dir().join("../../sdk/test/.axe/axe.min.js"),
        PathBuf::from,
    )
}

async fn chrome() -> Option<Chrome> {
    if find_chromium(None).is_none() {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and no Chromium was found"
        );
        eprintln!("skipped: no Chromium binary");
        return None;
    }
    Some(
        Chrome::launch(&ChromeConfig::default())
            .await
            .expect("Chromium launches"),
    )
}

fn lights() -> BTreeMap<String, Vec<u8>> {
    read_bundle(&apps().join("lights"))
        .expect("the good app")
        .files
}

fn with_html(html: &str) -> Bundle {
    let mut f = lights();
    f.insert("index.html".into(), html.as_bytes().to_vec());
    Bundle::new(f)
}

fn page(body: &str, script: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Lights</title></head><body><main><h1>Lights</h1>{body}</main><script type=\"module\">await ha.ready;{script}</script></body></html>"
    )
}

/// Runs the named checks. A test of what one check finds names that one.
async fn run(
    chrome: &Chrome,
    bundle: &Bundle,
    sample: &[SampleCheck],
    ids: &[&'static str],
) -> Vec<CheckResult> {
    let cat = catalogue();
    let input = BrowserInput {
        bundle,
        catalogue: &cat,
        home: None,
        sample_checks: sample,
        axe: Some(axe()),
        screenshots: std::env::var_os("AB_SHOTS").map(PathBuf::from),
    };
    run_some_browser_checks(chrome, &input, ids).await
}

fn lines(r: &[CheckResult]) -> Vec<String> {
    let mut out = Vec::new();
    for c in r {
        match c.status {
            Status::Pass => out.push(format!("check {}: pass", c.id)),
            Status::NotRun => out.push(format!("check {}: not run", c.id)),
            Status::Fail => {
                out.push(format!("check {}: fail", c.id));
                for d in &c.diagnostics {
                    out.push(format!("  {}: {}: {}", d.path, d.rule, d.message));
                }
            }
        }
    }
    out
}

fn failing<'a>(r: &'a [CheckResult], id: &str) -> &'a CheckResult {
    let c = r.iter().find(|c| c.id == id).expect("result present");
    assert_eq!(
        c.status,
        Status::Fail,
        "{id} should fail:\n{}",
        lines(r).join("\n")
    );
    c
}

fn expect_line(r: &[CheckResult], id: &str, rule: &str, text: &str) {
    let c = failing(r, id);
    assert!(
        c.diagnostics
            .iter()
            .any(|d| d.rule == rule && d.message.contains(text)),
        "{id} should carry `{rule}: ...{text}...`:\n{}",
        lines(r).join("\n")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_good_app_passes_every_check() {
    let Some(chrome) = chrome().await else { return };
    let r = run(&chrome, &Bundle::new(lights()), &[], checks::BROWSER_CHECKS).await;
    println!("{}", lines(&r).join("\n"));
    assert!(
        r.iter().all(|c| c.status == Status::Pass),
        "{}",
        lines(&r).join("\n")
    );
    assert_eq!(r.len(), checks::BROWSER_CHECKS.len());
    chrome.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn known_bad_render_apps_fail_with_the_expected_line() {
    let Some(chrome) = chrome().await else { return };
    let cases: Vec<(&str, Bundle, &'static str, &str, &str)> = vec![
        (
            "throws",
            with_html(&page("", "throw new Error('boom at load');")),
            "render_phone",
            "exception",
            "boom at load",
        ),
        (
            "console error",
            with_html(&page("", "console.error('the data was wrong');")),
            "render_desktop",
            "console-error",
            "the data was wrong",
        ),
        (
            "wide on a phone",
            with_html(&page(
                "<div style=\"width:900px;height:20px\">wide</div>",
                "",
            )),
            "render_phone",
            "overflow",
            "916 px wide",
        ),
        (
            "outside request",
            with_html(&page("", "new Image().src = 'https://example.com/x.png';")),
            "render_phone",
            "log-error",
            "example.com",
        ),
        (
            "leaves its page",
            with_html(&page("", "location.href = 'about:blank';")),
            "render_phone",
            "navigation",
            "stopped",
        ),
        (
            "error card when unavailable",
            with_html(&page(
                "<div id=\"r\">ready</div>",
                "const s = await ha.state('light.kitchen'); if (s.state === 'unavailable') document.getElementById('r').innerHTML = '<div class=\"ab-errorcard\" role=\"alert\">The light is unavailable</div>';",
            )),
            "render_unavailable",
            "error-card",
            "The light is unavailable",
        ),
        (
            "assumes a list is not empty",
            with_html(&page(
                "",
                "const l = await ha.entities({domain: 'light'}); document.body.append(l.items[0].name);",
            )),
            "render_empty",
            "exception",
            "name",
        ),
        (
            "long name does not wrap",
            with_html(&page(
                "<div class=\"ab-root\" id=\"n\"></div>",
                "const s = await ha.state('light.kitchen'); const n = document.getElementById('n'); n.style.whiteSpace = 'nowrap'; n.textContent = s.attributes.friendly_name;",
            )),
            "render_long_names",
            "long-name-overflow",
            "Wide name",
        ),
    ];
    for (i, (name, bundle, check, rule, text)) in cases.into_iter().enumerate() {
        // The first case goes through every check, as a build does: each ends on a failing page.
        let only = [check];
        let ids: &[&str] = if i == 0 {
            checks::BROWSER_CHECKS
        } else {
            &only
        };
        let r = run(&chrome, &bundle, &[], ids).await;
        assert_eq!(r.len(), ids.len(), "{name}");
        println!("--- {name}\n{}", lines(&r).join("\n"));
        expect_line(&r, check, rule, text);
    }
    chrome.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_polling_app_fails_the_budget() {
    let Some(chrome) = chrome().await else { return };
    let polls = page(
        "",
        "setInterval(() => ha.states(), 1000); setInterval(() => ha.call('light', 'turn_off', {}, {entity_id: 'light.kitchen'}), 2000);",
    );
    let r = run(&chrome, &with_html(&polls), &[], &["render_budget"]).await;
    println!("{}", lines(&r).join("\n"));
    expect_line(&r, "render_budget", "budget", "polling");
    expect_line(&r, "render_budget", "budget", "no input");
    chrome.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_inaccessible_app_fails_axe_and_the_focus_walk() {
    if !axe().is_file() {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "axe.min.js is missing; run sdk/test/fetch-axe.sh"
        );
        eprintln!("skipped: no axe-core");
        return;
    }
    let Some(chrome) = chrome().await else { return };
    let html = page(
        "<button type=\"button\" tabindex=\"2\">Top</button><p style=\"height:60px\">gap</p><button type=\"button\" tabindex=\"1\">Bottom</button><button type=\"button\"></button><div role=\"button\">Pretend</div>",
        "",
    );
    let r = run(&chrome, &with_html(&html), &[], &["accessibility"]).await;
    println!("{}", lines(&r).join("\n"));
    expect_line(&r, "accessibility", "button-name", "button");
    expect_line(&r, "accessibility", "focus", "cannot take focus");
    expect_line(&r, "accessibility", "focus-order", "higher");
    chrome.close().await;
}

fn with_acceptance(html: &str, acceptance: &str) -> Bundle {
    let mut b = with_html(html);
    b.files.insert(
        "tests/acceptance.json".into(),
        acceptance.as_bytes().to_vec(),
    );
    b
}

fn good_page() -> String {
    String::from_utf8(lights().remove("index.html").expect("index")).expect("utf8")
}

const STATES: &str = r#""fixtures": {"states": [{"entity_id": "light.kitchen", "state": "on", "attributes": {"friendly_name": "Kitchen"}}]}"#;

#[tokio::test(flavor = "multi_thread")]
async fn failing_acceptance_tests_report_what_failed_and_the_calls_made() {
    let Some(chrome) = chrome().await else { return };
    let tests = format!(
        r#"{{"schema": 1, {STATES}, "tests": [
  {{"name": "no such button", "steps": [{{"click": {{"text": "Missing"}}}}]}},
  {{"name": "wrong text", "steps": [{{"expect_text": "Nowhere"}}]}},
  {{"name": "call never made", "steps": [{{"advance": 100}}], "expect": {{"calls": [{{"service": "light.turn_on", "target": "light.kitchen"}}]}}}},
  {{"name": "forbidden call", "steps": [{{"click": {{"text": "Switch the kitchen off"}}}}], "expect": {{"forbid": ["light.turn_off"]}}}}
]}}"#
    );
    let r = run(
        &chrome,
        &with_acceptance(&good_page(), &tests),
        &[],
        &["acceptance"],
    )
    .await;
    println!("{}", lines(&r).join("\n"));
    let c = failing(&r, "acceptance");
    let line = |name: &str| {
        c.diagnostics
            .iter()
            .find(|d| d.rule.contains(name))
            .map(|d| d.message.clone())
            .unwrap_or_default()
    };
    assert!(
        line("no such button").contains("no visible element for text \"Missing\""),
        "{}",
        lines(&r).join("\n")
    );
    assert!(line("wrong text").contains("\"Nowhere\" is not shown"));
    assert!(line("call never made").contains("expected a call to light.turn_on"));
    assert!(line("forbidden call").contains("light.turn_off was called but is forbidden"));
    assert!(line("forbidden call").contains("calls made: light.turn_off on light.kitchen"));
    assert!(line("no such button").contains("calls made: none"));

    // A call outside access.calls and a call with no input.
    let outside = good_page().replace("'turn_off'", "'toggle'");
    let t = format!(
        r#"{{"schema": 1, {STATES}, "tests": [{{"name": "outside", "steps": [{{"click": {{"text": "Switch the kitchen off"}}}}]}}]}}"#
    );
    let r = run(
        &chrome,
        &with_acceptance(&outside, &t),
        &[],
        &["acceptance"],
    )
    .await;
    println!("{}", lines(&r).join("\n"));
    expect_line(
        &r,
        "acceptance",
        "test \"outside\" (phone)",
        "refused (outside_manifest)",
    );

    let timer = page(
        "",
        "setTimeout(() => ha.call('light', 'turn_off', {}, {entity_id: 'light.kitchen'}), 500);",
    );
    let t = format!(
        r#"{{"schema": 1, {STATES}, "tests": [{{"name": "by itself", "steps": [{{"advance": 2000}}]}}]}}"#
    );
    let r = run(&chrome, &with_acceptance(&timer, &t), &[], &["acceptance"]).await;
    println!("{}", lines(&r).join("\n"));
    expect_line(
        &r,
        "acceptance",
        "test \"by itself\" (phone)",
        "did not follow an input within 1 s",
    );

    // A sample check no test maps.
    let sample = [
        SampleCheck {
            call: Some("light.turn_off".into()),
            target: Some("light.kitchen".into()),
            forbid: vec!["light.turn_on".into()],
        },
        SampleCheck {
            call: Some("light.turn_on".into()),
            target: None,
            forbid: Vec::new(),
        },
    ];
    let r = run(&chrome, &Bundle::new(lights()), &sample, &["acceptance"]).await;
    assert!(
        r.iter()
            .find(|c| c.id == "acceptance")
            .is_some_and(|c| c.status == Status::Fail),
        "{}",
        lines(&r).join("\n")
    );
    expect_line(&r, "acceptance", "sample-check", "no test lists check 1");
    chrome.close().await;
}

/// As root, Chromium must not run as root: every process that was started with this run's
/// profile directory belongs to uid 1002.
#[tokio::test(flavor = "multi_thread")]
async fn chromium_drops_to_uid_1002_when_the_builder_is_root() {
    use std::os::unix::fs::MetadataExt;
    if !std::fs::metadata("/proc/self").is_ok_and(|m| m.uid() == 0) {
        eprintln!("skipped: not running as root");
        return;
    }
    let Some(chrome) = chrome().await else { return };
    let profile = chrome.run_dir().join("profile").display().to_string();
    let mut seen = 0;
    for entry in std::fs::read_dir("/proc").expect("proc").flatten() {
        let Ok(cmd) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        if !String::from_utf8_lossy(&cmd).contains(&profile) {
            continue;
        }
        let status = std::fs::read_to_string(entry.path().join("status")).unwrap_or_default();
        let uid_line = status
            .lines()
            .find(|l| l.starts_with("Uid:"))
            .unwrap_or_default()
            .to_string();
        assert!(
            uid_line.split_whitespace().skip(1).all(|u| u == "1002"),
            "{} runs with {uid_line}",
            entry.path().display()
        );
        seen += 1;
    }
    assert!(seen > 0, "no Chromium process was found for {profile}");
    chrome.close().await;
}
