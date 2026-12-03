//! A sweep signals the user's processes whatever a scan of `/proc` finds first. A process that
//! forks and exits keeps moving to new pids ahead of a `/proc` walk, so a sweep that trusted an
//! empty scan let it live (seen in the reap test under load). Here the process is one the scan
//! cannot see at all: its saved uid is the user's, its real and effective uids are another
//! stand-in's, and the kernel lets the user signal it.
#![allow(clippy::disallowed_methods)]

use std::os::unix::process::ExitStatusExt as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use supervise::{pids_of_uid, sweep_uid};

/// A stand-in uid of this test process, in a block of its own (see lifetime.rs).
fn stand_in() -> u32 {
    if let Some(first) = std::env::var("AB_STAND_IN_FIRST")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
    {
        return first + 6000;
    }
    1_000_000 + (std::process::id() % 1_000_000) * 4096 + 4000
}

#[cfg(target_arch = "x86_64")]
const SETRESUID: u32 = 117;
#[cfg(target_arch = "aarch64")]
const SETRESUID: u32 = 147;

/// Sets its real and effective uid to the first argument and its saved uid to the second, then
/// waits to be killed.
const HIDE: &str = "my ($n, $o, $u) = @ARGV; syscall($n + 0, $o + 0, $o + 0, $u + 0) == 0 or exit 3; sleep 1 while 1";

#[test]
fn a_sweep_signals_the_user_even_when_its_scan_finds_nothing() {
    if !rustix::process::geteuid().is_root() || !std::path::Path::new("/usr/bin/perl").is_file() {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and the sweep test needs root and perl"
        );
        eprintln!("skipped: needs root and perl");
        return;
    }
    let user = stand_in();
    let other = user + 1;
    let mut child = Command::new("/usr/bin/perl")
        .args(["-e", HIDE])
        .args([SETRESUID, other, user].map(|n| n.to_string()))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !pids_of_uid(other).contains(&child.id()) {
        assert!(
            child.try_wait().unwrap().is_none(),
            "the stand-in could not change user"
        );
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the stand-in never changed user"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        pids_of_uid(user).is_empty(),
        "a scan for the user should find nothing"
    );

    let _ = sweep_uid(user, Duration::from_secs(5));

    let start = Instant::now();
    let status = loop {
        match child.try_wait().unwrap() {
            None if start.elapsed() < Duration::from_secs(2) => {
                std::thread::sleep(Duration::from_millis(5));
            }
            status => break status,
        }
    };
    if status.is_none() {
        let _ = sweep_uid(other, Duration::from_secs(5));
        let _ = child.wait();
    }
    assert_eq!(
        status.and_then(|s| s.signal()),
        Some(9),
        "the sweep left a process its user may signal"
    );
}
