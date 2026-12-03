//! The environment of a launched Chromium: only its row's keys, as uid 1002 when the builder is
//! root, and never the builder's own variables (the Supervisor token, the API keys).
//!
//! The browser's environment is read from inside the launched process, by a stand-in that records
//! it and then runs the real browser. Reading `/proc/<pid>/environ` from outside needs
//! `CAP_SYS_PTRACE` for a process of another uid, which a default container does not grant.
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use harness::browser::{CHROMIUM_ID, Chrome, ChromeConfig, find_chromium};

const ALLOWED: [&str; 4] = ["PATH", "LANG", "HOME", "TMPDIR"];
/// Set by the shell that runs the recording script, whatever the environment it was given.
const SHELL_SET: [&str; 4] = ["PWD", "OLDPWD", "SHLVL", "_"];

fn is_root() -> bool {
    fs::metadata("/proc/self").is_ok_and(|m| std::os::unix::fs::MetadataExt::uid(&m) == 0)
}

/// A lower user that is nobody's: one of this run's stand-in uids when a block is given.
fn other_user() -> u32 {
    std::env::var("AB_STAND_IN_FIRST")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .map_or(4_000_000_000, |first| first + 5000)
}

fn open_dir(path: &Path, mode: u32) {
    fs::create_dir_all(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn script(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn env_of(text: &str) -> BTreeMap<&str, &str> {
    text.lines().filter_map(|l| l.split_once('=')).collect()
}

fn assert_only_allowed(name: &str, text: &str) {
    for key in env_of(text).keys() {
        assert!(
            ALLOWED.contains(key) || SHELL_SET.contains(key),
            "{name}: {key} reached the program"
        );
    }
    assert!(
        !text.contains("secret"),
        "{name}: a secret reached the program"
    );
}

/// A stand-in for Chromium that records the user and environment it runs with, then becomes the
/// real browser, so `Chrome::launch` goes through the warden end to end.
fn recording_browser(dir: &Path, real: &Path) -> PathBuf {
    let stub = dir.join("record-then-chromium.sh");
    script(
        &stub,
        &format!(
            "#!/bin/sh\nid -u > \"$TMPDIR/uid\"\n/usr/bin/env > \"$TMPDIR/env\"\nexec '{}' \"$@\"\n",
            real.display()
        ),
    );
    stub
}

#[tokio::test(flavor = "multi_thread")]
async fn the_launched_browser_has_only_the_allowlisted_environment_and_is_not_root() {
    let Some(real) = find_chromium(None) else {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and no Chromium was found"
        );
        eprintln!("skipped: no Chromium binary");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    open_dir(dir.path(), 0o755);
    let stub = recording_browser(dir.path(), &real);
    let chrome = Chrome::launch(&ChromeConfig {
        executable: Some(stub),
        ..ChromeConfig::default()
    })
    .await
    .unwrap();
    let tmp = chrome.run_dir().join("tmp");
    let env_text = fs::read_to_string(tmp.join("env")).unwrap();
    let uid = fs::read_to_string(tmp.join("uid")).unwrap();
    // cargo gives the test process CARGO_MANIFEST_DIR; none of the builder's variables may follow.
    assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
    assert_only_allowed("launched browser", &env_text);
    let env = env_of(&env_text);
    for key in std::env::vars().map(|(k, _)| k) {
        assert!(
            ALLOWED.contains(&key.as_str())
                || SHELL_SET.contains(&key.as_str())
                || !env.contains_key(key.as_str()),
            "the builder's {key} reached Chromium"
        );
    }
    assert_eq!(
        env.get("HOME").copied(),
        chrome.run_dir().join("home").to_str()
    );
    if is_root() {
        assert_eq!(
            uid.trim(),
            CHROMIUM_ID.to_string(),
            "Chromium must not run as root"
        );
    }
    // Root removes the run directory, whose parts are the browser's user's and closed to others.
    let run = chrome.run_dir().to_path_buf();
    chrome.close().await;
    assert!(!run.exists(), "{} was left behind", run.display());
}

/// The warden vets what root starts, so a browser binary that another user owns or can write,
/// or that sits in a directory another user can write, is refused.
#[tokio::test(flavor = "multi_thread")]
async fn root_refuses_a_browser_another_user_could_change() {
    use std::os::unix::fs::chown;
    if !is_root() {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and this needs root"
        );
        eprintln!("skipped: needs root");
        return;
    }
    let work = tempfile::tempdir().unwrap();
    open_dir(work.path(), 0o755);
    let dir = work.path().join("opt");
    open_dir(&dir, 0o755);
    let browser = dir.join("browser");
    script(
        &browser,
        "#!/bin/sh\necho 'listening on ws://127.0.0.1:9/devtools/browser/y' >&2\nexec sleep 30\n",
    );
    let base = work.path().join("cache");
    open_dir(&base, 0o755);
    let launch = |exe: PathBuf| {
        let base = base.clone();
        async move {
            Chrome::launch(&ChromeConfig {
                executable: Some(exe),
                base_dir: Some(base),
                ..ChromeConfig::default()
            })
            .await
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default()
        }
    };
    // The control: root's own file starts, and only the connect fails.
    let said = launch(browser.clone()).await;
    assert!(said.contains("connect"), "the control: {said}");
    chown(&browser, Some(other_user()), Some(other_user())).unwrap();
    let said = launch(browser.clone()).await;
    assert!(said.contains("launch"), "the agent's file: {said}");
    chown(&browser, Some(0), Some(0)).unwrap();
    fs::set_permissions(&browser, fs::Permissions::from_mode(0o757)).unwrap();
    let said = launch(browser.clone()).await;
    assert!(said.contains("launch"), "other-writable: {said}");
    fs::set_permissions(&browser, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).unwrap();
    let said = launch(browser.clone()).await;
    assert!(said.contains("launch"), "open directory: {said}");
}
