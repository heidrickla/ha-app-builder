//! Every wait on Chromium ends: a stalled page fails within the browser's call limit, a browser
//! that dies fails the call at once, and a browser dropped by a panic leaves no process behind.
//! The deadline is the driver's (`harness::cdp::Life`); its unit tests prove each arm red by
//! mutation without a browser.
#![allow(clippy::disallowed_methods)]

use std::path::Path;
use std::time::{Duration, Instant};

use harness::browser::{Chrome, ChromeConfig, find_chromium};

const LIMIT: Duration = Duration::from_secs(2);

fn have_chromium() -> bool {
    if find_chromium(None).is_some() {
        return true;
    }
    assert!(
        std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
        "AB_REQUIRE_CHROMIUM is set and no Chromium was found"
    );
    eprintln!("skipped: no Chromium binary");
    false
}

async fn launch() -> Chrome {
    Chrome::launch(&ChromeConfig {
        call_limit: Some(LIMIT),
        ..ChromeConfig::default()
    })
    .await
    .expect("Chromium")
}

/// Live processes whose command line names `dir`: the browser's own, read from `/proc`
/// independently of the code under test.
fn processes_in(dir: &Path) -> Vec<u32> {
    let mark = dir.display().to_string();
    std::fs::read_dir("/proc")
        .map(|d| {
            d.flatten()
                .filter_map(|e| {
                    let pid: u32 = e.file_name().to_str()?.parse().ok()?;
                    let status = std::fs::read_to_string(e.path().join("status")).ok()?;
                    let zombie = status
                        .lines()
                        .find_map(|l| l.strip_prefix("State:"))
                        .is_some_and(|s| s.trim_start().starts_with('Z'));
                    let cmd = std::fs::read(e.path().join("cmdline")).ok()?;
                    (!zombie && String::from_utf8_lossy(&cmd).contains(&mark)).then_some(pid)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Whether every process of `dir` is gone within ten seconds.
async fn all_gone(dir: &Path) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if processes_in(dir).is_empty() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

/// A page whose evaluation never settles fails at the call limit, naming the call, and the browser
/// still answers afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn a_stalled_page_fails_within_the_call_limit_naming_the_call() {
    if !have_chromium() {
        return;
    }
    let chrome = launch().await;
    let tab = chrome.new_page().await.expect("page");
    let start = Instant::now();
    let r = tab.evaluate("new Promise(() => {})").await;
    let took = start.elapsed();
    let e = r
        .expect_err("a promise that never settles must not pass")
        .to_string();
    assert!(
        e.contains("Runtime.evaluate") && e.contains("no answer in 2000 ms"),
        "{e}"
    );
    assert!(took < LIMIT + Duration::from_secs(3), "took {took:?}");
    assert_eq!(tab.evaluate("1 + 1").await.expect("still answers"), 2);
    tab.close().await;
    chrome.close().await;
}

/// When Chromium dies, a call that waits on it fails at once with the reason, well before the
/// limit, and its processes are gone.
#[tokio::test(flavor = "multi_thread")]
async fn a_browser_that_dies_fails_its_waiting_call_at_once() {
    if !have_chromium() {
        return;
    }
    let chrome = Chrome::launch(&ChromeConfig {
        call_limit: Some(Duration::from_secs(60)),
        ..ChromeConfig::default()
    })
    .await
    .expect("Chromium");
    let run = chrome.run_dir().to_path_buf();
    let tab = chrome.new_page().await.expect("page");
    let pid = chrome.pid().expect("a pid");
    let waiting = tab.evaluate("new Promise(() => {})");
    let kill = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let status = std::process::Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status()
            .expect("kill runs");
        assert!(status.success(), "kill {pid}");
    };
    let start = Instant::now();
    let (r, ()) = tokio::join!(waiting, kill);
    let took = start.elapsed();
    let e = r
        .expect_err("a call to a dead browser must fail")
        .to_string();
    // The keeper reports the exit, or chromiumoxide reports the closed connection first.
    assert!(
        e.contains("Runtime.evaluate") && (e.contains("Chromium ended") || e.contains("closed")),
        "{e}"
    );
    assert!(took < Duration::from_secs(10), "took {took:?}");
    chrome.close().await;
    assert!(all_gone(&run).await, "left: {:?}", processes_in(&run));
}

/// A test that panics while it holds the browser leaves none of its processes behind.
#[tokio::test(flavor = "multi_thread")]
async fn a_panic_while_holding_the_browser_ends_its_processes() {
    if !have_chromium() {
        return;
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    let held = tokio::spawn(async move {
        let chrome = launch().await;
        let tab = chrome.new_page().await.expect("page");
        tab.set_content("<p>held</p>").await.expect("content");
        let run = chrome.run_dir().to_path_buf();
        let _ = tx.send((processes_in(&run).len(), run));
        panic!("the test failed while it held the browser");
    });
    let (running, run) = rx.await.expect("the run directory");
    assert!(
        running > 0,
        "the browser's processes were found while it ran"
    );
    assert!(
        held.await.is_err_and(|e| e.is_panic()),
        "the holder panicked"
    );
    assert!(all_gone(&run).await, "left: {:?}", processes_in(&run));
}
