//! A file root reads, truncates, appends to or changes the owner or mode of through `rootfs::local`
//! must have one name: a lower user that made a second name for it in a directory of its own
//! would otherwise share it. Every function of `local` is classified as acting on an inode or
//! only on a name, from the crate's own surface, and the test runs each against a root file that
//! has a second name in the attacker's directory.
#![allow(clippy::disallowed_methods)]

#[path = "support/attack.rs"]
mod attack;
#[path = "support/surface.rs"]
mod surface;

use std::collections::BTreeSet;
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

use rootfs::local;

/// The functions that read or change an inode through the path: each must refuse a file with
/// another name.
const INODE: [&str; 7] = [
    "read",
    "read_to_string",
    "open",
    "open_append",
    "create",
    "set_mode",
    "chown",
];

/// The functions that act on a name, a directory or the answer only: they never write through a
/// file, so a second name for it is not theirs to refuse. `write` replaces the name.
const NAME: [&str; 20] = [
    "write",
    "create_new",
    "create_dir",
    "create_dir_all",
    "create_dir_all_mode",
    "remove_file",
    "remove_dir",
    "remove_dir_all",
    "read_dir",
    "metadata",
    "symlink_metadata",
    "canonicalize",
    "rename",
    "open_repository",
    "init_bare_repository",
    "exists",
    "is_file",
    "is_dir",
    "private_dir",
    "free_bytes",
];

fn invoke(name: &str, path: &Path, uid: u32) -> io::Result<()> {
    match name {
        "read" => local::read(path).map(drop),
        "read_to_string" => local::read_to_string(path).map(drop),
        "open" => local::open(path).map(drop),
        "open_append" => local::open_append(path, 0o644).map(drop),
        "create" => local::create(path, 0o644).map(drop),
        "set_mode" => local::set_mode(path, 0o666),
        "chown" => local::chown(path, uid, uid),
        "write" => local::write(path, b"ROOT-WROTE"),
        other => Err(io::Error::other(format!("{other} is not run on a file"))),
    }
}

/// What a lower user could see change of the inode: its bytes, owner, mode and size.
fn facts(path: &Path) -> String {
    let meta = std::fs::symlink_metadata(path).unwrap();
    format!(
        "{:?} uid={} gid={} mode={:o} len={}",
        std::fs::read(path).unwrap(),
        meta.uid(),
        meta.gid(),
        meta.mode(),
        meta.len()
    )
}

#[test]
fn every_function_of_local_is_classified_as_acting_on_an_inode_or_not() {
    let found = surface::surface(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
    let have: BTreeSet<String> = found
        .iter()
        .filter(|f| f.what == surface::What::Function)
        .filter_map(|f| f.key.strip_prefix("local::"))
        .filter(|name| !name.contains("::"))
        .map(str::to_owned)
        .collect();
    let classified: BTreeSet<String> = INODE.iter().chain(&NAME).map(|s| (*s).to_owned()).collect();
    assert_eq!(
        have, classified,
        "classify each new function of rootfs::local in tests/hardlink.rs"
    );
}

#[test]
fn a_call_that_acts_on_an_inode_refuses_a_file_with_another_name_and_changes_nothing() {
    if !attack::can_run() {
        return;
    }
    for (n, name) in (0_u32..).zip(INODE) {
        let world = attack::build_world(attack::first_stand_in() + 400 + n);
        // `secret` is root's, in a closed directory; `work/hl` is its second name in the
        // attacker's directory.
        let other = world.work.join("hl");
        let before = facts(&other);
        let result = invoke(name, &world.secret, world.uid);
        assert!(result.is_err(), "{name} worked on a file with another name");
        assert_eq!(facts(&other), before, "{name} changed the shared file");
    }
}

#[test]
fn a_call_that_acts_on_a_name_leaves_the_file_behind_another_name_as_it_was() {
    if !attack::can_run() {
        return;
    }
    let world = attack::build_world(attack::first_stand_in() + 420);
    let other = world.work.join("hl");
    let before = facts(&other);
    local::write(&world.secret, b"ROOT-WROTE").unwrap();
    assert_eq!(
        facts(&other),
        before,
        "write went through to the other name"
    );
    assert_eq!(local::read(&world.secret).unwrap(), b"ROOT-WROTE");
}

#[test]
fn the_same_calls_work_on_a_file_with_one_name() {
    if !attack::can_run() {
        return;
    }
    let world = attack::build_world(attack::first_stand_in() + 421);
    let file = world.outside.join("g");
    for name in INODE {
        // `create` truncates and `chown` hands the file over, so each gets a file of its own.
        let own = world.outside.join(format!("own-{name}"));
        std::fs::write(&own, "x").unwrap();
        invoke(name, &own, 0).unwrap_or_else(|e| panic!("{name} on a file with one name: {e}"));
    }
    assert_eq!(local::read(&file).unwrap(), attack::OUTSIDE_TEXT.as_bytes());
}
