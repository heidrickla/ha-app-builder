//! The client side of the warden: every child is the warden's, and the warden vets what root
//! runs, on a terminal too.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::os::unix::fs::PermissionsExt as _;
use std::time::Duration;

use supervise::{Spec, spawn, spawn_pty};

/// This file's stand-in, 7500 above the block's first uid, apart from the other tests'.
fn stand_in() -> u32 {
    match std::env::var("AB_STAND_IN_FIRST") {
        Ok(first) => first.parse::<u32>().unwrap() + 7500,
        Err(_) => 1_000_000 + std::process::id() % 1_000_000 * 4096 + 7500,
    }
}

fn parent_of(pid: u32) -> Option<u32> {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix("PPid:"))?
        .trim()
        .parse()
        .ok()
}

fn needs_root(what: &str) -> bool {
    if rootfs::is_root() {
        return true;
    }
    assert!(
        std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
        "AB_REQUIRE_CHROMIUM is set and {what} needs root"
    );
    eprintln!("skipped: {what} needs root");
    false
}

#[tokio::test]
async fn a_child_is_the_wardens_and_never_this_processs() {
    if !needs_root("a start as a stand-in") {
        return;
    }
    let mut spec = Spec::for_stand_in("/bin/sleep", stand_in());
    spec.set_args(vec!["100".into()]);
    let child = spawn(&spec).await.unwrap();
    let pid = child.id().unwrap();
    let warden = supervise::warden_pid();
    assert_ne!(warden, std::process::id());
    assert_eq!(
        parent_of(pid),
        Some(warden),
        "the child's parent is not the warden"
    );
    child.end().await;
    let gone = async {
        while parent_of(pid).is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), gone)
        .await
        .expect("the ended child is still there");
}

#[tokio::test]
async fn a_program_on_a_terminal_is_vetted_too() {
    if !needs_root("the vetting of a root warden") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let open = dir.path().join("open");
    std::fs::create_dir(&open).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
    let program = open.join("tool");
    std::fs::write(&program, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let spec = Spec::for_stand_in(&program, stand_in() + 1);
    let error = spawn_pty(&spec, 80, 24)
        .await
        .err()
        .expect("the program is in a directory others can write");
    assert!(
        error
            .to_string()
            .starts_with(&program.display().to_string()),
        "{error}"
    );
    // The positive control: the same start of a program root may run is answered.
    let mut fine = Spec::for_stand_in("/bin/true", stand_in() + 1);
    fine.set_args(Vec::new());
    let pty = spawn_pty(&fine, 80, 24).await.unwrap();
    let supervise::Pty { master, child } = pty;
    rootfs::blocking::run(move || child.end_blocking())
        .await
        .unwrap();
    drop(master);
}

/// The program on a terminal runs as its user, leads a session of its own whose controlling
/// terminal is the one made for it, and starts in its directory as that user.
#[tokio::test]
async fn a_program_on_a_terminal_is_its_users_session_leader_on_that_terminal() {
    if !needs_root("a start as a stand-in") {
        return;
    }
    let uid = stand_in() + 2;
    let mut spec = Spec::for_stand_in("/bin/sh", uid);
    spec.set_args(vec![
        "-c".into(),
        "id -u; tty; echo $$; cut -d' ' -f6 /proc/$$/stat; pwd".into(),
    ]);
    spec.set_cwd(Some("/tmp".into()));
    let supervise::Pty { master, child } = spawn_pty(&spec, 80, 24).await.unwrap();
    let mut reader = master.try_clone_reader().unwrap();
    let said = rootfs::blocking::run(move || {
        use std::io::Read as _;
        let mut text = Vec::new();
        let mut buf = [0u8; 512];
        // The master reads until the slave side closes with the program.
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 {
                break;
            }
            text.extend_from_slice(&buf[..n]);
        }
        String::from_utf8_lossy(&text).into_owned()
    });
    let said = tokio::time::timeout(Duration::from_secs(20), said)
        .await
        .expect("the program never finished")
        .unwrap();
    let lines: Vec<&str> = said.lines().map(str::trim).collect();
    assert_eq!(
        lines.first().copied(),
        Some(uid.to_string().as_str()),
        "{said:?}"
    );
    assert!(
        lines.get(1).is_some_and(|l| l.starts_with("/dev/pts/")),
        "{said:?}"
    );
    assert_eq!(
        lines.get(2),
        lines.get(3),
        "the session is the program's own: {said:?}"
    );
    assert_eq!(lines.get(4).copied(), Some("/tmp"), "{said:?}");
    rootfs::blocking::run(move || child.end_blocking())
        .await
        .unwrap();
    drop(master);
}

#[tokio::test]
async fn a_warden_that_started_no_broker_refuses_its_channel() {
    if !needs_root("a private warden") {
        return;
    }
    // The private warden starts no HA broker; the add-on's gives the channel once.
    let refused = supervise::broker().await.unwrap_err();
    assert!(
        refused.to_string().contains("no channel to the HA broker"),
        "{refused}"
    );
}
