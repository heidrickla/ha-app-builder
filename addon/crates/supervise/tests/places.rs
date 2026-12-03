//! Places through the client: the warden makes a directory for a stand-in user, its worker runs
//! as that user, and every operation is the worker's, beneath the place.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rootfs::{Dir as _, Kind, Limits, WriteOpts};
use supervise::Place;

/// This file's stand-ins, 7700 above the block's first uid, apart from the other tests'.
fn stand_in(n: u32) -> u32 {
    match std::env::var("AB_STAND_IN_FIRST") {
        Ok(first) => first.parse::<u32>().unwrap() + 7700 + n,
        Err(_) => 1_000_000 + std::process::id() % 1_000_000 * 4096 + 7700 + n,
    }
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

fn workspace() -> &'static programs::PlaceKind {
    programs::place("workspace").unwrap()
}

/// A root-owned 0755 parent for places.
fn parent() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    dir
}

fn status_of(pid: u32) -> Vec<(String, String)> {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| {
            (
                k.to_owned(),
                v.split_whitespace().collect::<Vec<_>>().join(" "),
            )
        })
        .collect()
}

fn field(status: &[(String, String)], key: &str) -> String {
    status
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
        .unwrap_or_default()
}

fn gone(pid: u32, limit: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        let alive = std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| {
            s.rsplit(')')
                .next()
                .is_some_and(|rest| !rest.trim_start().starts_with('Z'))
        });
        if !alive {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

#[test]
fn a_place_is_its_users_and_its_worker_holds_only_the_place() {
    if !needs_root("a place for a stand-in") {
        return;
    }
    let parent = parent();
    let uid = stand_in(0);
    let place = Place::make(workspace(), parent.path(), uid).unwrap();
    let path = place.path().to_path_buf();
    assert_eq!(path.parent(), Some(parent.path()));
    let meta = std::fs::symlink_metadata(&path).unwrap();
    assert!(meta.is_dir());
    assert_eq!((meta.uid(), meta.gid()), (uid, uid));
    assert_eq!(meta.mode() & 0o7777, 0o755);

    // The worker: a process of its own, not a thread of the warden, as the user with nothing.
    // An answered operation shows it is past its start, where it refuses to serve with any
    // descriptor but its three or any environment (worker::check_start, tested in worker.rs).
    // Its environ and fds are not read from here: a process of another uid needs
    // CAP_SYS_PTRACE for that, which the add-on and the CI job container do not have.
    assert_eq!(place.stat(Path::new("")).unwrap().uid, uid);
    let pid = place.pid();
    assert_ne!(pid, supervise::warden_pid());
    let status = status_of(pid);
    let four = format!("{uid} {uid} {uid} {uid}");
    assert_eq!(field(&status, "Uid"), four);
    assert_eq!(field(&status, "Gid"), four);
    assert_eq!(field(&status, "Groups"), "");
    for key in ["CapInh", "CapPrm", "CapEff", "CapAmb"] {
        assert_eq!(field(&status, key), "0000000000000000", "{key}");
    }
    assert_eq!(field(&status, "PPid"), supervise::warden_pid().to_string());
    place.remove().unwrap();
    assert!(!path.exists(), "the place is still there");
    assert!(
        gone(pid, Duration::from_secs(5)),
        "the worker outlived its place"
    );
}

#[test]
fn every_tree_operation_is_done_in_the_place_as_its_user() {
    if !needs_root("a place for a stand-in") {
        return;
    }
    let parent = parent();
    let uid = stand_in(1);
    let place = Place::make(workspace(), parent.path(), uid).unwrap();
    place.create_dir_all(Path::new("a/b"), 0o755).unwrap();
    place
        .write(Path::new("a/b/c.txt"), b"hello", WriteOpts::new(0o644))
        .unwrap();
    place
        .write(Path::new("top.txt"), b"", WriteOpts::new(0o600))
        .unwrap();
    let on_disk = place.path().join("a/b/c.txt");
    assert_eq!(std::fs::read(&on_disk).unwrap(), b"hello");
    assert_eq!(std::fs::metadata(&on_disk).unwrap().uid(), uid);
    let stat = place.stat(Path::new("a/b/c.txt")).unwrap();
    assert_eq!((stat.kind, stat.size, stat.uid), (Kind::File, 5, uid));
    assert_eq!(place.read(Path::new("a/b/c.txt"), 5).unwrap(), b"hello");
    assert_eq!(place.read(Path::new("top.txt"), 5).unwrap(), b"");
    assert!(
        place.read(Path::new("a/b/c.txt"), 4).is_err(),
        "over its maximum"
    );
    let names: Vec<String> = place
        .read_dir(Path::new(""))
        .unwrap()
        .into_iter()
        .map(|e| e.name.to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    let listed: Vec<String> = place
        .list(Path::new(""), false)
        .unwrap()
        .into_iter()
        .map(|l| l.path)
        .collect();
    assert_eq!(listed, ["a/b/c.txt", "top.txt"]);
    let files = place.read_files(Path::new(""), Limits::default()).unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(files["a/b/c.txt"], b"hello");
    let tight = Limits {
        max_files: 1,
        ..Limits::default()
    };
    assert!(
        place.read_files(Path::new(""), tight).is_err(),
        "over its file limit"
    );
    // A write replaces a file and keeps no second name of the old one.
    place
        .write(Path::new("a/b/c.txt"), b"again", WriteOpts::new(0o644))
        .unwrap();
    assert_eq!(std::fs::read(&on_disk).unwrap(), b"again");
    place.remove_file(Path::new("top.txt")).unwrap();
    assert!(!place.path().join("top.txt").exists());
    place.remove_tree(Path::new("a")).unwrap();
    assert!(!place.path().join("a").exists());
    assert_eq!(
        place.stat(Path::new("a")).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    place.remove().unwrap();
}

#[test]
fn a_path_out_of_the_place_is_refused_before_the_worker_sees_it() {
    if !needs_root("a place for a stand-in") {
        return;
    }
    let parent = parent();
    let place = Place::make(workspace(), parent.path(), stand_in(2)).unwrap();
    for rel in ["../x", "a/../../x", "/etc/passwd", ".."] {
        let error = place.stat(Path::new(rel)).unwrap_err().to_string();
        assert!(
            error.contains("not a relative path of plain names"),
            "{rel}: {error}"
        );
        // The warden refuses it itself; the worker's own check is the second line.
        assert!(!error.contains("worker"), "{rel}: {error}");
    }
    // The control: a plain name is answered, here that it is not there.
    assert_eq!(
        place.stat(Path::new("x")).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    place.remove().unwrap();
}

/// A root file the agent's links aim at, in a directory only root reaches.
fn root_secret(dir: &Path) -> PathBuf {
    let secret = dir.join("secret");
    std::fs::write(&secret, b"root's").unwrap();
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
    secret
}

#[test]
fn a_link_the_user_planted_in_the_place_leads_nowhere() {
    if !needs_root("a place for a stand-in") {
        return;
    }
    let parent = parent();
    let outside = tempfile::tempdir().unwrap();
    let secret = root_secret(outside.path());
    let uid = stand_in(3);
    let place = Place::make(workspace(), parent.path(), uid).unwrap();
    let here = place.path().to_path_buf();
    // What the agent could plant: a symlink to root's file, and to /proc/self.
    std::os::unix::fs::symlink(&secret, here.join("soft")).unwrap();
    std::os::unix::fs::symlink("/proc/self/environ", here.join("environ")).unwrap();
    std::os::unix::fs::symlink("/proc/self/fd", here.join("fd")).unwrap();
    // A second name for root's file, as only root can make it.
    std::fs::hard_link(&secret, here.join("hard")).unwrap();
    for rel in ["soft", "environ", "hard"] {
        assert!(
            place.read(Path::new(rel), 1 << 20).is_err(),
            "{rel} was read"
        );
    }
    assert!(
        place.read_dir(Path::new("fd")).is_err(),
        "the link to fd was listed"
    );
    assert!(place.read_files(Path::new(""), Limits::default()).is_err());
    assert_eq!(place.stat(Path::new("soft")).unwrap().kind, Kind::Symlink);
    // A write over either name replaces the name, never root's file.
    for rel in ["soft", "hard"] {
        let _ = place.write(Path::new(rel), b"planted", WriteOpts::new(0o644));
    }
    assert_eq!(std::fs::read(&secret).unwrap(), b"root's");
    assert_eq!(std::fs::metadata(&secret).unwrap().uid(), 0);
    // Removing them removes the names.
    let _ = place.remove_tree(Path::new("fd"));
    place.remove().unwrap();
    assert_eq!(std::fs::read(&secret).unwrap(), b"root's");
    assert!(Path::new("/proc/self/fd").is_dir());
}

#[test]
fn a_worker_that_died_is_started_again_for_the_next_operation() {
    if !needs_root("a place for a stand-in") {
        return;
    }
    let parent = parent();
    let place = Place::make(workspace(), parent.path(), stand_in(4)).unwrap();
    place
        .write(Path::new("kept"), b"kept", WriteOpts::new(0o644))
        .unwrap();
    let first = place.pid();
    // This test's own worker, by its pid.
    rustix::process::kill_process(
        rustix::process::Pid::from_raw(i32::try_from(first).unwrap()).unwrap(),
        rustix::process::Signal::KILL,
    )
    .unwrap();
    assert!(gone(first, Duration::from_secs(5)));
    assert_eq!(place.read(Path::new("kept"), 16).unwrap(), b"kept");
    place.remove().unwrap();
}

#[test]
fn a_place_let_go_of_is_removed() {
    if !needs_root("a place for a stand-in") {
        return;
    }
    let parent = parent();
    let place = Place::make(workspace(), parent.path(), stand_in(5)).unwrap();
    place
        .write(Path::new("left"), b"x", WriteOpts::new(0o600))
        .unwrap();
    let (path, pid) = (place.path().to_path_buf(), place.pid());
    drop(place);
    supervise::quiesce();
    assert!(!path.exists(), "a dropped place is still there");
    assert!(gone(pid, Duration::from_secs(5)));
}

#[test]
fn a_directory_the_user_closed_to_itself_is_removed_with_its_place() {
    if !needs_root("a place for a stand-in") {
        return;
    }
    let parent = parent();
    let place = Place::make(workspace(), parent.path(), stand_in(6)).unwrap();
    place
        .create_dir_all(Path::new("shut/inner"), 0o755)
        .unwrap();
    place
        .write(Path::new("shut/inner/f"), b"x", WriteOpts::new(0o600))
        .unwrap();
    // The user takes every permission off its own directories, as an agent could.
    for dir in ["shut/inner", "shut"] {
        std::fs::set_permissions(
            place.path().join(dir),
            std::fs::Permissions::from_mode(0o000),
        )
        .unwrap();
    }
    let path = place.path().to_path_buf();
    place.remove().unwrap();
    assert!(!path.exists(), "the place is still there");
}

#[test]
fn a_parent_a_lower_user_could_write_takes_no_place() {
    if !needs_root("a place for a stand-in") {
        return;
    }
    let parent = parent();
    for mode in [0o775, 0o757] {
        std::fs::set_permissions(parent.path(), std::fs::Permissions::from_mode(mode)).unwrap();
        assert!(
            Place::make(workspace(), parent.path(), stand_in(7)).is_err(),
            "{mode:o}"
        );
    }
    std::fs::set_permissions(parent.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::chown(parent.path(), Some(stand_in(7)), None).unwrap();
    assert!(Place::make(workspace(), parent.path(), stand_in(7)).is_err());
    assert_eq!(std::fs::read_dir(parent.path()).unwrap().count(), 0);
}

#[test]
fn a_start_in_a_live_place_goes_with_the_places_handle() {
    if !needs_root("a place for a stand-in") {
        return;
    }
    let parent = parent();
    let place = Place::make(workspace(), parent.path(), stand_in(8)).unwrap();
    let mut spec = supervise::Spec::for_user(programs::RunsAs::Root, programs::CODEX);
    spec.set_cwd(Some(place.path().to_path_buf()));
    let request = supervise::row_request(&spec, None).unwrap();
    assert!(request.place.is_some(), "{request:?}");
    assert_eq!(request.cwd, None);
    // The control: any other directory goes as its path.
    spec.set_cwd(Some(parent.path().to_path_buf()));
    let request = supervise::row_request(&spec, None).unwrap();
    assert_eq!(request.place, None);
    assert_eq!(request.cwd.as_deref(), parent.path().to_str());
    place.remove().unwrap();
    // A removed place is a plain path again.
    spec.set_cwd(Some(place.path().to_path_buf()));
    assert_eq!(supervise::row_request(&spec, None).unwrap().place, None);
}

#[test]
fn root_has_no_place() {
    if !needs_root("a place for a stand-in") {
        return;
    }
    let parent = parent();
    let error = Place::make(workspace(), parent.path(), 0).unwrap_err();
    assert!(error.to_string().contains("root"), "{error}");
}
