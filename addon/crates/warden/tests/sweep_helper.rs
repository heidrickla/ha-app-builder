//! Finding 13: the sweep helper reads `/proc` and signals with no capability it does not need.
//! As root it becomes the user first, which leaves it none; where it cannot become the user it
//! keeps kill alone.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

mod support;

use std::process::{Command, Stdio};

use support::{WARDEN, can_run, first_stand_in, uid_of};

fn report(prefix: &[&str], uid: u32) -> warden::Report {
    let (program, rest) = prefix
        .split_first()
        .map_or((WARDEN, &[][..]), |(p, r)| (*p, r));
    let out = Command::new(program)
        .args(rest)
        .args(if prefix.is_empty() {
            vec![]
        } else {
            vec![WARDEN]
        })
        .args(["sweep", &uid.to_string(), "200"])
        .env_clear()
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

/// A process of `uid` for the sweep to find: the positive control.
fn victim(uid: u32) -> std::process::Child {
    let child = Command::new("/usr/bin/setpriv")
        .args([
            &format!("--reuid={uid}"),
            &format!("--regid={uid}"),
            "--clear-groups",
            "/bin/sleep",
            "1000",
        ])
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    while uid_of(child.id()) != Some(uid) {
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    child
}

#[test]
fn the_helper_holds_no_capability_while_it_reads_proc_and_signals() {
    if !can_run("the sweep helper test") {
        return;
    }
    let uid = first_stand_in() + 200;
    let mut sleeper = victim(uid);
    let found = report(&[], uid);
    assert_eq!(
        found.scan_caps, 0,
        "the helper scanned with {:#x}",
        found.scan_caps
    );
    assert!(found.sweep.seen >= 1, "the control: the sweep saw nothing");
    assert!(found.sweep.left.is_empty());
    assert!(
        sleeper.wait().unwrap().code().is_none(),
        "killed by a signal"
    );
}

#[test]
fn where_it_cannot_become_the_user_it_keeps_kill_alone() {
    if !can_run("the sweep helper test") {
        return;
    }
    let uid = first_stand_in() + 201;
    let mut sleeper = victim(uid);
    // Without setuid in its bounding set, root's helper cannot become the user.
    let found = report(&["/usr/bin/setpriv", "--bounding-set=-setuid", "--"], uid);
    let kill = rustix::thread::CapabilitySet::KILL.bits();
    assert_eq!(
        found.scan_caps, kill,
        "the helper scanned with {:#x}",
        found.scan_caps
    );
    assert!(found.sweep.seen >= 1, "the control: the sweep saw nothing");
    assert!(
        sleeper.wait().unwrap().code().is_none(),
        "killed by a signal"
    );
}
