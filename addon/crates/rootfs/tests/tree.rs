//! What a tree does with each kind of entry, without a race: the same kinds the attack suite
//! swaps in, here placed once and looked at.

#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::path::Path;

use rootfs::{Kind, Limits, Tree, WriteOpts};

fn tree() -> (tempfile::TempDir, Tree) {
    let dir = tempfile::tempdir_in(rootfs::local::private_dir().unwrap()).unwrap();
    std::fs::create_dir(dir.path().join("ws")).unwrap();
    let tree = Tree::open(&dir.path().join("ws")).unwrap();
    (dir, tree)
}

fn p(text: &str) -> &Path {
    Path::new(text)
}

fn fifo(path: &Path) {
    rustix::fs::mknodat(
        rustix::fs::CWD,
        path,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o644),
        0,
    )
    .unwrap();
}

#[test]
fn a_regular_file_reads_and_every_other_kind_is_refused() {
    let (dir, tree) = tree();
    let ws = dir.path().join("ws");
    std::fs::write(dir.path().join("secret"), "SECRET").unwrap();
    std::fs::write(ws.join("plain"), "hello").unwrap();
    symlink(dir.path().join("secret"), ws.join("link")).unwrap();
    std::fs::hard_link(dir.path().join("secret"), ws.join("hard")).unwrap();
    fifo(&ws.join("pipe"));
    std::fs::create_dir(ws.join("dir")).unwrap();
    assert_eq!(tree.read(p("plain"), 100).unwrap(), b"hello");
    assert!(tree.read(p("plain"), 3).is_err(), "longer than the limit");
    for refused in ["link", "hard", "pipe", "dir", "missing"] {
        assert!(tree.read(p(refused), 100).is_err(), "{refused}");
    }
    assert!(tree.read(p("../secret"), 100).is_err());
    assert!(tree.read(p("/etc/passwd"), 100).is_err());
}

#[test]
fn a_link_in_the_middle_of_a_path_is_not_followed() {
    let (dir, tree) = tree();
    let ws = dir.path().join("ws");
    std::fs::create_dir(dir.path().join("elsewhere")).unwrap();
    std::fs::write(dir.path().join("elsewhere/f"), "SECRET").unwrap();
    symlink(dir.path().join("elsewhere"), ws.join("d")).unwrap();
    assert!(tree.read(p("d/f"), 100).is_err());
    assert!(tree.read_dir(p("d")).is_err());
    assert!(tree.write(p("d/new"), b"x", WriteOpts::new(0o644)).is_err());
    assert!(!dir.path().join("elsewhere/new").exists());
    assert!(tree.create_dir_all(p("d/x"), 0o755).is_err());
    assert!(!dir.path().join("elsewhere/x").exists());
}

#[test]
fn reading_the_tree_stops_at_anything_but_regular_files() {
    let (dir, tree) = tree();
    let ws = dir.path().join("ws");
    std::fs::create_dir(ws.join("sub")).unwrap();
    std::fs::write(ws.join("a.js"), "a").unwrap();
    std::fs::write(ws.join("sub/b.js"), "b").unwrap();
    let files = tree.read_files(p(""), Limits::default()).unwrap();
    assert_eq!(
        files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["a.js", "sub/b.js"]
    );
    symlink("a.js", ws.join("sub/l")).unwrap();
    assert!(tree.read_files(p(""), Limits::default()).is_err());
    let listed: Vec<_> = tree
        .list(p(""), false)
        .unwrap()
        .into_iter()
        .map(|l| l.path)
        .collect();
    assert_eq!(listed, ["a.js", "sub/b.js"], "a link is not listed");
    let small = Limits {
        max_files: 1,
        ..Limits::default()
    };
    std::fs::remove_file(ws.join("sub/l")).unwrap();
    assert!(tree.read_files(p(""), small).is_err());
}

#[test]
fn a_write_replaces_the_name_and_never_writes_through_what_was_there() {
    let (dir, tree) = tree();
    let ws = dir.path().join("ws");
    std::fs::write(dir.path().join("victim"), "keep").unwrap();
    symlink(dir.path().join("victim"), ws.join("out.json")).unwrap();
    tree.write(p("out.json"), b"new", WriteOpts::new(0o640))
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("victim")).unwrap(),
        "keep"
    );
    let meta = std::fs::symlink_metadata(ws.join("out.json")).unwrap();
    assert!(meta.is_file());
    assert_eq!(meta.mode() & 0o777, 0o640);
    // A directory at the name needs permission to be replaced.
    std::fs::create_dir(ws.join("adir")).unwrap();
    assert!(tree.write(p("adir"), b"x", WriteOpts::new(0o644)).is_err());
    tree.write(p("adir"), b"x", WriteOpts::new(0o644).replacing_dirs())
        .unwrap();
    assert!(ws.join("adir").is_file());
    // Nothing stays behind.
    let names: Vec<_> = std::fs::read_dir(&ws)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
}

#[test]
fn directories_get_exactly_the_mode_asked_for_and_a_file_in_the_way_is_an_error() {
    let (dir, tree) = tree();
    let ws = dir.path().join("ws");
    tree.create_dir_all(p("a/b/c"), 0o750).unwrap();
    for part in ["a", "a/b", "a/b/c"] {
        assert_eq!(
            std::fs::metadata(ws.join(part)).unwrap().mode() & 0o7777,
            0o750,
            "{part}"
        );
    }
    tree.create_dir_all(p("a/b"), 0o700).unwrap();
    assert_eq!(
        std::fs::metadata(ws.join("a/b")).unwrap().mode() & 0o7777,
        0o750,
        "left as it was"
    );
    std::fs::write(ws.join("file"), "x").unwrap();
    assert!(tree.create_dir_all(p("file/sub"), 0o755).is_err());
}

#[test]
fn removing_a_tree_removes_links_and_not_what_they_point_at() {
    let (dir, tree) = tree();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(dir.path().join("elsewhere/inner")).unwrap();
    std::fs::write(dir.path().join("elsewhere/inner/f"), "keep").unwrap();
    std::fs::create_dir_all(ws.join("t/deep")).unwrap();
    std::fs::write(ws.join("t/deep/f"), "x").unwrap();
    symlink(dir.path().join("elsewhere"), ws.join("t/link")).unwrap();
    tree.remove_tree(p("t")).unwrap();
    assert!(!ws.join("t").exists());
    assert!(dir.path().join("elsewhere/inner/f").exists());
    tree.remove_tree(p("t")).unwrap();
    std::fs::write(ws.join("f"), "x").unwrap();
    assert!(tree.remove_dir(p("f")).is_err());
    tree.remove_file(p("f")).unwrap();
}

#[test]
fn an_owner_change_skips_links_and_refuses_a_second_name() {
    let (dir, tree) = tree();
    let ws = dir.path().join("ws");
    let me = rustix::process::geteuid().as_raw();
    std::fs::create_dir(ws.join("sub")).unwrap();
    std::fs::write(ws.join("sub/f"), "x").unwrap();
    symlink(dir.path().join("ws"), ws.join("sub/l")).unwrap();
    tree.chown_tree(p(""), me, me).unwrap();
    assert!(
        tree.chown(p("sub/l"), me, me).is_err(),
        "a link is not given"
    );
    std::fs::write(dir.path().join("other"), "x").unwrap();
    std::fs::hard_link(dir.path().join("other"), ws.join("sub/h")).unwrap();
    assert!(tree.chown(p("sub/h"), me, me).is_err(), "a second name");
    assert!(tree.chown_tree(p(""), me, me).is_err());
}

#[test]
fn open_refuses_a_tree_below_a_directory_others_can_write() {
    let dir = tempfile::tempdir_in(rootfs::local::private_dir().unwrap()).unwrap();
    let open = dir.path().join("open");
    std::fs::create_dir_all(open.join("ws")).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
    let refused = Tree::open(&open.join("ws")).unwrap_err();
    assert_eq!(
        refused.kind(),
        std::io::ErrorKind::PermissionDenied,
        "{refused}"
    );
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
    Tree::open(&open.join("ws")).unwrap();
}

#[test]
fn the_kind_of_each_entry_is_reported_without_following_links() {
    let (dir, tree) = tree();
    let ws = dir.path().join("ws");
    std::fs::write(ws.join("f"), "x").unwrap();
    std::fs::create_dir(ws.join("d")).unwrap();
    symlink("f", ws.join("l")).unwrap();
    fifo(&ws.join("p"));
    let kinds: Vec<_> = tree
        .read_dir(p(""))
        .unwrap()
        .into_iter()
        .map(|e| (e.name.to_string_lossy().into_owned(), e.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            ("d".into(), Kind::Dir),
            ("f".into(), Kind::File),
            ("l".into(), Kind::Symlink),
            ("p".into(), Kind::Other)
        ]
    );
    assert_eq!(tree.stat(p("l")).unwrap().kind, Kind::Symlink);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_on_an_async_task_is_caught_and_one_through_run_is_not() {
    let dir = tempfile::tempdir_in(rootfs::local::private_dir().unwrap()).unwrap();
    let path = dir.path().to_path_buf();
    let inside = path.clone();
    let direct = tokio::spawn(async move { Tree::open(&inside).map(|_| ()) }).await;
    assert!(
        direct.is_err(),
        "a direct call on a task panics in a debug build"
    );
    let through = rootfs::blocking::run(move || Tree::open(&path).map(|_| ())).await;
    through.unwrap().unwrap();
}

/// Root never takes a tree from a descriptor it was handed; only a place's worker, which is a
/// lower user, holds its place that way.
#[test]
fn root_never_takes_a_tree_from_its_standard_output() {
    if !rootfs::is_root() {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and this case needs root"
        );
        eprintln!("skipped: needs root");
        return;
    }
    let error = Tree::inherited(Path::new("/data/work/w-0")).unwrap_err();
    assert_eq!(
        error.kind(),
        std::io::ErrorKind::PermissionDenied,
        "{error}"
    );
}

/// The add-on keeps no `CAP_FOWNER`, so on a second start root must still set the mode of a
/// directory it gave away on the first (the agent's home, the broker's state directory).
#[test]
fn root_sets_the_mode_of_what_it_gave_away_without_cap_fowner() {
    if !rootfs::is_root() {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and this case needs root"
        );
        eprintln!("skipped: needs root");
        return;
    }
    let (_dir, tree) = tree();
    tree.create_dir_all(p("given"), 0o700).unwrap();
    tree.chown(p("given"), 1004, 1004).unwrap();
    // Capabilities belong to a thread: dropping one here leaves the other tests theirs.
    std::thread::spawn(move || {
        let mut sets = rustix::thread::capabilities(None).unwrap();
        sets.effective.remove(rustix::thread::CapabilitySet::FOWNER);
        rustix::thread::set_capabilities(None, sets).unwrap();
        tree.set_mode(p("given"), 0o700).unwrap();
        tree.set_mode(p("given"), 0o750).unwrap();
        let meta = tree.stat(p("given")).unwrap();
        assert_eq!(
            (meta.mode & 0o7777, meta.uid, meta.gid),
            (0o750, 1004, 1004)
        );
    })
    .join()
    .unwrap();
}
