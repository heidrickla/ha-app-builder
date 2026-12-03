//! Root passes through no directory that group or others can write, a sticky one included: a
//! lower user can still add a name to it first. The suite builds each shape of ancestor (owner
//! root or a stand-in user, closed or group- or other-writable, sticky or not) and each owner of
//! the entry below it, and runs every entry point of the crate that walks ancestors (the calls
//! of `rootfs::local`, `trusted_program` and `Tree::open`). The expectation is written here from
//! the rule, not read from the walk: accept only when every ancestor is root's and closed.
//!
//! `tests/stall.rs` and `tests/attack.rs` hold the lists the entry points come from; the second
//! test fails when a call that walks ancestors is missing here.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

#[path = "support/attack.rs"]
mod attack;
#[path = "support/surface.rs"]
mod surface;

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, lchown, symlink};
use std::path::{Path, PathBuf};

use rootfs::{Tree, local, trusted_program};

const GRACE: u32 = 700;

/// Where the walk refused: the error the guard of `local` gives.
fn walk_refused<T>(result: &io::Result<T>) -> bool {
    result.as_ref().is_err_and(|e| {
        e.kind() == io::ErrorKind::PermissionDenied && e.to_string().contains("rootfs::Tree")
    })
}

/// The same for the calls that open a repository: the walk's refusal comes as the path error.
fn repo_refused<T>(result: &Result<T, local::RepositoryError>) -> bool {
    matches!(result, Err(local::RepositoryError::Path(e))
        if e.kind() == io::ErrorKind::PermissionDenied && e.to_string().contains("rootfs::Tree"))
}

#[derive(Clone, Copy, Debug)]
struct Parent {
    root: bool,
    sticky: bool,
    perm: u32,
}

impl Parent {
    /// Root may pass through it: root's, and no one else can write it.
    fn closed(self) -> bool {
        self.root && self.perm & 0o022 == 0
    }
}

#[derive(Clone, Copy, Debug)]
enum Shape {
    /// An entry that exists, not gone into.
    Entry,
    /// A directory that exists and is gone into.
    Descends,
    /// A file below a directory of the shape's child.
    Ancestor,
    /// A name that does not exist, made by a call.
    Create,
    /// A program, vetted.
    Program,
    /// `Tree::open`, which checks only the directories above the one it opens.
    TreeOpen,
}

/// The rule: accept only below a closed directory of root's, and what is gone into or run must
/// be root's too. `Tree::open` looks only above the directory it opens.
fn expected(shape: Shape, parent: Parent, child_root: bool) -> bool {
    match shape {
        Shape::Entry | Shape::Create | Shape::TreeOpen => parent.closed(),
        Shape::Descends | Shape::Ancestor | Shape::Program => parent.closed() && child_root,
    }
}

struct Fixture {
    _base: tempfile::TempDir,
    file: PathBuf,
    sibling: PathBuf,
    dir: PathBuf,
    sibling_dir: PathBuf,
    leaf: PathBuf,
    program: PathBuf,
    new: PathBuf,
}

fn chown(path: &Path, uid: u32) {
    lchown(path, Some(uid), Some(uid)).unwrap();
}

fn mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn build(parent: Parent, child_root: bool, uid: u32) -> Fixture {
    let base = tempfile::tempdir_in(local::private_dir().unwrap()).unwrap();
    mode(base.path(), 0o755);
    let dir_of = |name: &str| base.path().join(name);
    let p = dir_of("parent");
    std::fs::create_dir(&p).unwrap();
    let file = p.join("f");
    let sibling = p.join("g");
    let program = p.join("prog");
    let dir = p.join("d");
    let sibling_dir = p.join("e");
    for f in [&file, &sibling] {
        std::fs::write(f, "x").unwrap();
        mode(f, 0o644);
    }
    std::fs::write(&program, "#!/bin/sh\n").unwrap();
    mode(&program, 0o755);
    for d in [&dir, &sibling_dir] {
        std::fs::create_dir(d).unwrap();
        mode(d, 0o755);
    }
    let leaf = dir.join("leaf");
    std::fs::write(&leaf, "x").unwrap();
    mode(&leaf, 0o644);
    if !child_root {
        for c in [&file, &sibling, &program, &dir, &sibling_dir] {
            chown(c, uid);
        }
    }
    // The parent last, so nothing above is in the way while it is filled.
    mode(&p, parent.perm | if parent.sticky { 0o1000 } else { 0 });
    if !parent.root {
        chown(&p, uid);
    }
    Fixture {
        new: p.join("new"),
        file,
        sibling,
        dir,
        sibling_dir,
        leaf,
        program,
        _base: base,
    }
}

type Call = fn(&Fixture, &Path, &Path) -> bool;

/// Each call that walks ancestors, with the shape of path it is run on. A call takes the path
/// and a sibling of it (for `rename`) and answers whether the walk refused.
fn calls() -> Vec<(&'static str, Shape, Call)> {
    macro_rules! call {
        ($key:literal, $shape:ident, |$f:ident, $p:ident, $s:ident| $body:expr) => {
            ($key, Shape::$shape, {
                fn run($f: &Fixture, $p: &Path, $s: &Path) -> bool {
                    let _ = ($f, $p, $s);
                    $body
                }
                run as Call
            })
        };
    }
    vec![
        call!("local::read", Entry, |f, p, s| walk_refused(&local::read(
            p
        ))),
        call!("local::read_to_string", Entry, |f, p, s| walk_refused(
            &local::read_to_string(p)
        )),
        call!("local::write", Entry, |f, p, s| walk_refused(
            &local::write(p, b"x")
        )),
        call!("local::remove_file", Entry, |f, p, s| walk_refused(
            &local::remove_file(p)
        )),
        call!("local::metadata", Entry, |f, p, s| walk_refused(
            &local::metadata(p)
        )),
        call!("local::symlink_metadata", Entry, |f, p, s| walk_refused(
            &local::symlink_metadata(p)
        )),
        call!("local::canonicalize", Entry, |f, p, s| walk_refused(
            &local::canonicalize(p)
        )),
        call!("local::rename", Entry, |f, p, s| walk_refused(
            &local::rename(p, s)
        )),
        call!("local::set_mode", Entry, |f, p, s| walk_refused(
            &local::set_mode(p, 0o644)
        )),
        call!("local::chown", Entry, |f, p, s| walk_refused(
            &local::chown(p, 0, 0)
        )),
        call!("local::open", Entry, |f, p, s| walk_refused(&local::open(
            p
        ))),
        call!("local::open_append", Entry, |f, p, s| walk_refused(
            &local::open_append(p, 0o644)
        )),
        call!("local::create", Entry, |f, p, s| walk_refused(
            &local::create(p, 0o644)
        )),
        call!("local::create_dir_all", Entry, |f, p, s| walk_refused(
            &local::create_dir_all(p)
        )),
        call!("local::create_dir_all_mode", Entry, |f, p, s| walk_refused(
            &local::create_dir_all_mode(p, 0o755)
        )),
        call!("local::remove_dir", Entry, |f, p, s| walk_refused(
            &local::remove_dir(p)
        )),
        call!("local::read_dir", Descends, |f, p, s| walk_refused(
            &local::read_dir(p)
        )),
        call!("local::remove_dir_all", Descends, |f, p, s| walk_refused(
            &local::remove_dir_all(p)
        )),
        call!("local::open_repository", Descends, |f, p, s| repo_refused(
            &local::open_repository(p)
        )),
        call!("local::init_bare_repository", Descends, |f, p, s| {
            repo_refused(&local::init_bare_repository(p))
        }),
        call!("local::create_dir", Create, |f, p, s| walk_refused(
            &local::create_dir(p)
        )),
        call!("local::create_new", Create, |f, p, s| walk_refused(
            &local::create_new(p, 0o644)
        )),
        call!("local::write", Create, |f, p, s| walk_refused(
            &local::write(p, b"x")
        )),
        call!("local::create", Create, |f, p, s| walk_refused(
            &local::create(p, 0o644)
        )),
        call!("local::open_append", Create, |f, p, s| walk_refused(
            &local::open_append(p, 0o644)
        )),
        call!("local::create_dir_all", Create, |f, p, s| walk_refused(
            &local::create_dir_all(p)
        )),
        call!("local::create_dir_all_mode", Create, |f, p, s| {
            walk_refused(&local::create_dir_all_mode(p, 0o755))
        }),
        call!("trusted::trusted_program", Program, |f, p, s| {
            trusted_program(p).is_err()
        }),
        call!("tree::Tree::open", TreeOpen, |f, p, s| Tree::open(p)
            .is_err()),
    ]
}

/// The paths a call of this shape is run on: the path and a sibling of it, for the child kinds
/// the shape applies to.
fn targets(shape: Shape, f: &Fixture) -> Vec<(&'static str, PathBuf, PathBuf)> {
    match shape {
        Shape::Entry => vec![
            ("file", f.file.clone(), f.sibling.clone()),
            ("directory", f.dir.clone(), f.sibling_dir.clone()),
        ],
        Shape::Descends | Shape::TreeOpen => {
            vec![("directory", f.dir.clone(), f.sibling_dir.clone())]
        }
        Shape::Ancestor => vec![("below a directory", f.leaf.clone(), f.leaf.clone())],
        Shape::Create => {
            vec![("missing name", f.new.clone(), f.new.clone())]
        }
        Shape::Program => vec![("program", f.program.clone(), f.program.clone())],
    }
}

fn parents() -> Vec<Parent> {
    let mut out = Vec::new();
    for root in [true, false] {
        for sticky in [false, true] {
            for perm in [0o755, 0o775, 0o757, 0o777] {
                out.push(Parent { root, sticky, perm });
            }
        }
    }
    out
}

/// Runs the shape on each call and says which shapes of ancestor disagree with the rule.
fn disagreements(calls: &[(&'static str, Shape, Call)], uid: u32) -> (Vec<String>, usize) {
    let mut wrong = Vec::new();
    let mut accepted = 0;
    for parent in parents() {
        for child_root in [true, false] {
            for (key, shape, call) in calls {
                let mut shapes = vec![*shape];
                // The same call on a file below a directory of the child's owner.
                if matches!(shape, Shape::Entry) {
                    shapes.push(Shape::Ancestor);
                }
                for shape in shapes {
                    let probe = build(parent, child_root, uid);
                    for (what, path, sibling) in targets(shape, &probe) {
                        let accept = !call(&probe, &path, &sibling);
                        accepted += usize::from(accept);
                        if accept != expected(shape, parent, child_root) {
                            wrong.push(format!(
                                "{key} on {what}: parent {{ root: {}, sticky: {}, mode: {:o} }}, child {}: {}",
                                parent.root,
                                parent.sticky,
                                parent.perm,
                                if child_root { "root's" } else { "a stand-in's" },
                                if accept { "accepted" } else { "refused" },
                            ));
                        }
                    }
                }
            }
        }
    }
    (wrong, accepted)
}

#[test]
fn an_ancestor_others_can_write_is_accepted_only_for_root_sticky_and_a_root_entry() {
    if !attack::can_run() {
        return;
    }
    let calls = calls();
    let (wrong, accepted) = disagreements(&calls, attack::first_stand_in() + GRACE);
    assert!(
        accepted > 150,
        "only {accepted} accepted: the cases are not running"
    );
    assert!(
        wrong.is_empty(),
        "{} shapes disagree:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

#[test]
fn the_class_test_has_every_call_that_walks_ancestors() {
    let have: BTreeSet<&str> = calls().iter().map(|(key, _, _)| *key).collect();
    let wanted: BTreeSet<&str> = surface::ATTACKED
        .iter()
        .filter(|(key, kind)| matches!(*kind, "local" | "exec") || *key == "tree::Tree::open")
        .map(|(key, _)| *key)
        .collect();
    let missing: Vec<_> = wanted.difference(&have).collect();
    let extra: Vec<_> = have.difference(&wanted).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "add a call to tests/sticky.rs for {missing:?}; remove {extra:?}"
    );
}

/// The names a lower user can squat in a sticky directory, and what each is made into.
const SQUATS: [&str; 4] = ["symlink to a file", "hard link", "file", "directory"];

#[test]
fn nothing_follows_or_reuses_a_name_a_lower_user_took_first_in_a_sticky_directory() {
    if !attack::can_run() {
        return;
    }
    let uid = attack::first_stand_in() + GRACE + 1;
    let base = tempfile::tempdir_in(local::private_dir().unwrap()).unwrap();
    mode(base.path(), 0o755);
    let sticky = base.path().join("sticky");
    std::fs::create_dir(&sticky).unwrap();
    mode(&sticky, 0o1777);
    let target = base.path().join("target");
    std::fs::create_dir(&target).unwrap();
    mode(&target, 0o755);
    let secret = base.path().join("secret");
    std::fs::write(&secret, "SECRET").unwrap();
    mode(&secret, 0o600);
    let victim = target.join("victim");
    std::fs::write(&victim, "VICTIM").unwrap();
    let mut roots = Vec::new();
    let digest = |roots: &[PathBuf]| {
        let facts = |path: &Path| {
            let meta = std::fs::symlink_metadata(path).ok();
            format!(
                "{:?} {:?}",
                std::fs::read(path).ok(),
                meta.map(|m| (m.uid(), m.mode(), m.len(), m.nlink()))
            )
        };
        let mut out = format!("{} {}", facts(&secret), facts(&victim));
        for path in roots {
            let _ = write!(out, " {}", facts(path));
        }
        out
    };
    // Root's own file in the sticky directory, and a squatter at each name a call might derive
    // from it (`<name>.new-<pid>-<count>`, as an earlier `local::write` did).
    let pid = std::process::id();
    for (n, kind) in SQUATS.iter().enumerate() {
        let own = sticky.join(format!("root-{n}"));
        std::fs::write(&own, "ROOTS").unwrap();
        for c in 0..64 {
            let path = sticky.join(format!("root-{n}.new-{pid}-{c}"));
            match *kind {
                "symlink to a file" => symlink(&victim, &path).unwrap(),
                "hard link" => std::fs::hard_link(&secret, &path).unwrap(),
                "file" => std::fs::write(&path, "x").unwrap(),
                _ => std::fs::create_dir(&path).unwrap(),
            }
            // A hard link is the inode's owner's, whoever made it.
            if *kind != "hard link" {
                chown(&path, uid);
            }
        }
        roots.push(own);
    }
    let before = digest(&roots);
    // Every call that walks ancestors refuses every name of the sticky directory: the squatted
    // ones and a fresh one, and neither the secret nor the target changes.
    let probe = build(
        Parent {
            root: true,
            sticky: true,
            perm: 0o777,
        },
        true,
        uid,
    );
    for path in roots.iter().chain([&sticky.join("fresh")]) {
        for (key, _, call) in calls() {
            assert!(
                call(&probe, path, path),
                "{key} accepted {} in a sticky directory",
                path.display()
            );
            assert_eq!(
                digest(&roots),
                before,
                "{key} changed something through {}",
                path.display()
            );
        }
    }
}
