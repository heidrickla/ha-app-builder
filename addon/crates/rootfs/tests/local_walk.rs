//! `rootfs::local` walks a path from `/` before it uses it, so it works in directories that are
//! closed to lower users and refuses a path below any other, declared beforehand or not. The
//! first test is the Chromium run directory case: a directory root made, whose children belong
//! to the browser's user, and which nobody listed anywhere.
#![allow(clippy::disallowed_methods)]

#[path = "support/attack.rs"]
mod attack;

use std::os::unix::fs::{PermissionsExt as _, symlink};

use rootfs::local;

fn denied<T: std::fmt::Debug>(result: std::io::Result<T>) -> bool {
    result.is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
}

#[test]
fn a_directory_a_lower_user_owns_inside_a_run_directory_is_refused_though_nothing_declared_it() {
    if !attack::can_run() {
        return;
    }
    let world = attack::build_world(attack::first_stand_in() + 300);
    let run = world.base.path().join("run-1");
    std::fs::create_dir(&run).unwrap();
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o711)).unwrap();
    let home = run.join("home");
    std::fs::create_dir(&home).unwrap();
    std::os::unix::fs::lchown(&home, Some(world.uid), Some(world.uid)).unwrap();
    assert!(denied(local::read_dir(&home)));
    assert!(denied(local::read(home.join("f"))));
    assert!(denied(local::write(home.join("f"), b"x")));
    assert!(denied(local::create_dir_all(home.join("a/b"))));
    assert!(denied(local::remove_dir_all(&home)));
    assert!(denied(local::metadata(home.join("f"))));
    // The run directory is root's and closed, so root may look at it and at its own files.
    assert!(local::is_dir(&run));
    assert!(
        local::exists(&home),
        "the directory itself, seen from its closed parent"
    );
    local::write(run.join("mine"), b"ok").unwrap();
    assert_eq!(local::read(run.join("mine")).unwrap(), b"ok");
}

#[test]
fn root_s_own_directories_work_and_a_link_into_a_lower_user_s_directory_does_not() {
    if !attack::can_run() {
        return;
    }
    let world = attack::build_world(attack::first_stand_in() + 301);
    // The secret has a second name in the attacker's directory, so only its other users are read.
    assert!(denied(local::read(&world.secret)));
    assert_eq!(
        local::read(world.outside.join("g")).unwrap(),
        attack::OUTSIDE_TEXT.as_bytes()
    );
    assert!(local::read_dir(&world.outside).is_ok());
    assert!(
        local::metadata(&world.tree).is_ok(),
        "the directory, not its contents"
    );
    assert!(denied(local::read_dir(&world.tree)));
    assert!(denied(local::read(world.tree.join("work/f"))));
    // A link root made, to a file in the lower user's directory, is followed and vetted.
    assert!(denied(local::read(world.base.path().join("root-link"))));
    // A `..` does not get out of the check.
    let sideways = world.outside.join("../tree/work/f");
    assert!(denied(local::read(sideways)));
    // A link the lower user made is refused wherever it leads.
    let theirs = world.base.path().join("theirs");
    symlink(&world.secret, &theirs).unwrap();
    std::os::unix::fs::lchown(&theirs, Some(world.uid), Some(world.uid)).unwrap();
    assert!(denied(local::read(&theirs)));
}
