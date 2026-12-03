//! The builder ends every process of uid 1002 after a Chromium run and when it starts, so a
//! browser or helper that outlives its run cannot keep running as the user root drops to.
//!
//! These tests end processes of uid 1002, so `.config/nextest.toml` runs this binary alone.
#![allow(clippy::disallowed_methods)]

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use harness::browser::{CHROMIUM_ID, Chrome, ChromeConfig, find_chromium};

/// Ends every process of `uid` from root, as the builder does.
fn reap_uid(uid: u32) {
    let sweep = supervise::sweep_uid(uid, Duration::from_secs(5));
    assert!(sweep.left.is_empty(), "left alive: {:?}", sweep.left);
}

fn reap_chromium_user() {
    reap_uid(CHROMIUM_ID);
}

fn is_root() -> bool {
    std::fs::metadata("/proc/self").is_ok_and(|m| std::os::unix::fs::MetadataExt::uid(&m) == 0)
}

/// Whether this host can run the test; a CI that requires Chromium must be able to.
fn can_run() -> bool {
    if is_root() && Path::new("/usr/bin/setpriv").is_file() {
        return true;
    }
    assert!(
        std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
        "AB_REQUIRE_CHROMIUM is set and this needs root and setpriv"
    );
    eprintln!("skipped: needs root and setpriv");
    false
}

/// A sleeping process of `uid`.
fn sleeper(uid: u32) -> Child {
    Command::new("/usr/bin/setpriv")
        .arg(format!("--reuid={uid}"))
        .arg(format!("--regid={uid}"))
        .args(["--clear-groups", "--", "/bin/sleep", "300"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

fn gone(child: &mut Child) -> bool {
    for _ in 0..50 {
        if child.try_wait().unwrap().is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn reaping_a_uid_ends_its_processes_and_no_one_elses() {
    if !can_run() {
        return;
    }
    let mut target = sleeper(31_337);
    let mut other = sleeper(31_338);
    std::thread::sleep(Duration::from_millis(200));
    reap_uid(31_337);
    assert!(gone(&mut target), "the process of the uid was not ended");
    assert!(
        other.try_wait().unwrap().is_none(),
        "a process of another uid was ended"
    );
    other.kill().unwrap();
    other.wait().unwrap();
}

#[test]
fn the_builder_start_cleanup_ends_the_browser_users_processes() {
    if !can_run() {
        return;
    }
    let mut left_over = sleeper(CHROMIUM_ID);
    std::thread::sleep(Duration::from_millis(200));
    reap_chromium_user();
    assert!(gone(&mut left_over), "a process of uid 1002 survived");
}

/// The Chromium binary and the rights to run it as uid 1002, or `None` when this host cannot
/// (which is a failure where a CI requires Chromium).
fn chromium_if_runnable() -> Option<std::path::PathBuf> {
    let Some(real) = find_chromium(None) else {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and no Chromium was found"
        );
        eprintln!("skipped: no Chromium binary");
        return None;
    };
    can_run().then_some(real)
}

async fn launch(real: std::path::PathBuf) -> Chrome {
    Chrome::launch(&ChromeConfig {
        executable: Some(real),
        ..ChromeConfig::default()
    })
    .await
    .unwrap()
}

/// With the sweep on, as it is in the add-on whenever the process is root, a run ends every
/// process of the browser's user when it closes. This test runs as the real uid 1002 on purpose.
#[tokio::test(flavor = "multi_thread")]
async fn with_the_sweep_on_a_run_ends_the_browser_users_processes_when_it_closes() {
    let Some(real) = chromium_if_runnable() else {
        return;
    };
    supervise::sweep_table_users();
    let _end = EndUser(CHROMIUM_ID);
    let chrome = launch(real).await;
    // What a page or a crashed run leaves behind.
    let mut left_over = sleeper(CHROMIUM_ID);
    chrome.close().await;
    assert!(
        gone(&mut left_over),
        "a process of uid 1002 outlived the run"
    );
}

/// The sweep switch is global to a process, so the case without it runs in a process of its own:
/// this test runs [`the_child_without_the_sweep`] as a fresh copy of this binary and reads its
/// result.
#[test]
fn without_the_sweep_a_run_leaves_the_browser_users_other_processes_alone() {
    if chromium_if_runnable().is_none() {
        return;
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", CHILD, "--test-threads=1"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && text.contains("1 passed"),
        "the case without the sweep failed:\n{text}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

const CHILD: &str = "the_child_without_the_sweep";

/// Run by the test above, not on its own. Nothing here turns the sweep on.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "run by without_the_sweep_a_run_leaves_the_browser_users_other_processes_alone"]
async fn the_child_without_the_sweep() {
    let Some(real) = chromium_if_runnable() else {
        return;
    };
    let _end = EndUser(CHROMIUM_ID);
    let chrome = launch(real).await;
    let mut kept = sleeper(CHROMIUM_ID);
    chrome.close().await;
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        kept.try_wait().unwrap().is_none(),
        "a run that does not sweep ended an unrelated process of uid 1002"
    );
}

/// Live processes of `uid`, read from `/proc` independently of the code under test.
fn alive(uid: u32) -> usize {
    std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter(|e| {
            let Ok(status) = std::fs::read_to_string(e.path().join("status")) else {
                return false;
            };
            let field = |name: &str| status.lines().find_map(|l| l.strip_prefix(name));
            field("Uid:").and_then(|f| f.split_whitespace().next()) == Some(&uid.to_string())
                && !field("State:").is_some_and(|s| s.trim_start().starts_with('Z'))
        })
        .count()
}

/// Whether `uid` has no process for `samples` scans in a row, within two seconds. A live hopper
/// can fall between two scans once, but not twenty times running.
fn dead_for(uid: u32, samples: u32) -> bool {
    let mut in_a_row = 0;
    for _ in 0..400 {
        in_a_row = if alive(uid) == 0 { in_a_row + 1 } else { 0 };
        if in_a_row >= samples {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

/// Ends the stand-in user's processes when the test ends, even by a failed assertion, so a hopper
/// that outlived the reaper does not outlive the test.
struct EndUser(u32);

impl Drop for EndUser {
    fn drop(&mut self) {
        let _ = supervise::sweep_uid(self.0, Duration::from_secs(5));
    }
}

/// Forks and exits, again and again (eight of these run at once): no process of it lives longer than a fork, so no
/// list of pids read earlier holds the current one.
const HOPPER: &str = "sub hop { my $pid = fork(); exit 0 if $pid; hop() } hop()";

#[test]
fn a_process_that_forks_and_exits_cannot_outrun_the_reaper() {
    if !can_run() {
        return;
    }
    if !Path::new("/usr/bin/perl").is_file() {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and this needs perl"
        );
        eprintln!("skipped: needs perl");
        return;
    }
    let uid = 31_339;
    let _end = EndUser(uid);
    for _ in 0..8 {
        Command::new("/usr/bin/setpriv")
            .arg(format!("--reuid={uid}"))
            .arg(format!("--regid={uid}"))
            .args(["--clear-groups", "--", "/usr/bin/perl", "-e", HOPPER])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
            .wait()
            .unwrap();
    }
    // The hopper always has a process, but a scan of `/proc` can fall between two of them.
    let running = (0..200).any(|_| {
        std::thread::sleep(Duration::from_millis(5));
        alive(uid) > 0
    });
    assert!(running, "the hopper is running before the reap");

    reap_uid(uid);
    assert!(dead_for(uid, 20), "the hopper outlived the reap");
    std::thread::sleep(Duration::from_millis(500));
    assert!(dead_for(uid, 20), "the hopper came back");
}
