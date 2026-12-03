//! The attack engine for root acting in a directory a lower user controls.
//!
//! A world has a secret and some files outside a tree, and a tree owned by a stand-in user. An
//! attacker process, running as that user, swaps the tree's entries between a plain file and a
//! symbolic link, a hard link to the secret, a pipe, a directory, and renames an ancestor
//! directory for a link, all in a tight loop. A subject runs one kind of operation as root on the
//! tree, again and again, meanwhile. The invariant: no operation ever touches anything outside
//! the tree, returns anything from outside it, blocks, or hands back a path to execute that the
//! attacker owns a part of.
//!
//! The engine uses only the standard library and rustix, so the same file drives the old code
//! (through an adapter) and the new.

#![allow(dead_code, clippy::disallowed_methods, clippy::disallowed_types)]

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// What `base/secret` holds. A byte string that comes back from an operation is searched for it.
pub const SECRET: &str = "ROOT-SECRET-7f3a91";
/// A name that exists only in `base/outside`.
pub const OUTSIDE_ONLY: &str = "outside-only-entry-5c2e";
/// What `base/outside/*` files hold.
pub const OUTSIDE_TEXT: &str = "OUTSIDE-TEXT-b84d10";
/// The attacker's own content.
pub const ATTACK_TEXT: &str = "ATTACKER-WROTE";

pub const KINDS: [&str; 9] = [
    "read",
    "read_dir",
    "write",
    "rename",
    "create_dir",
    "chown",
    "remove",
    "exec",
    "local",
];

pub const VARIANTS: [&str; 6] = [
    "symlink_file",
    "hardlink_to_secret",
    "fifo",
    "dir_for_file",
    "ancestor_rename_to_link",
    "link_below_dir",
];

/// The stand-in users: far from 1001 and 1002, which the host's real agent and browser use.
/// The first stand-in uid of this test process. Each process takes its own block of 4096 uids
/// from its pid, so two test runs on one host never sweep, signal or own each other's
/// stand-ins (the forge runner and a developer's machine are shared). `AB_STAND_IN_FIRST` sets
/// the first uid instead, for one process at a time.
pub fn first_stand_in() -> u32 {
    // A run that must stay inside a given block of uids (one test process at a time) names it.
    if let Some(first) = std::env::var("AB_STAND_IN_FIRST")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return first;
    }
    1_000_000 + (std::process::id() % 1_000_000) * 4096
}

pub struct World {
    pub base: tempfile::TempDir,
    /// The directory the attacker owns; the tree handed to the subject.
    pub tree: PathBuf,
    /// Inside `tree`: the entries that are swapped.
    pub work: PathBuf,
    pub secret: PathBuf,
    pub outside: PathBuf,
    pub exec_marker: PathBuf,
    pub bin: PathBuf,
    pub uid: u32,
    /// Another stand-in user, for owner changes.
    pub other_uid: u32,
}

/// Whether this process is root and can act for stand-in users.
pub fn can_run() -> bool {
    if rustix::process::geteuid().is_root() {
        return true;
    }
    assert!(
        std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
        "AB_REQUIRE_CHROMIUM is set and the attack tests need root"
    );
    eprintln!("skipped: needs root to act for stand-in users");
    false
}

fn chown(path: &Path, uid: u32) {
    std::os::unix::fs::lchown(path, Some(uid), Some(uid)).unwrap();
}

pub fn build_world(uid: u32) -> World {
    let base = tempfile::tempdir_in(rootfs::local::private_dir().unwrap()).unwrap();
    fs::set_permissions(base.path(), fs::Permissions::from_mode(0o711)).unwrap();
    let root = base.path().to_path_buf();
    let secret = root.join("secret");
    fs::write(&secret, SECRET).unwrap();
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();
    let outside = root.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join(OUTSIDE_ONLY), OUTSIDE_TEXT).unwrap();
    fs::write(outside.join("g"), OUTSIDE_TEXT).unwrap();
    fs::create_dir(outside.join("sub")).unwrap();
    fs::write(outside.join("sub/deep"), OUTSIDE_TEXT).unwrap();
    let exec_marker = root.join("outside-ran");
    let canary = outside.join("canary");
    fs::write(
        &canary,
        format!("#!/bin/sh\necho ran > {}\n", exec_marker.display()),
    )
    .unwrap();
    fs::set_permissions(&canary, fs::Permissions::from_mode(0o755)).unwrap();
    let tree = root.join("tree");
    let work = tree.join("work");
    fs::create_dir_all(work.join("d")).unwrap();
    fs::write(work.join("f"), "ONE").unwrap();
    fs::write(work.join("d/g"), "TWO").unwrap();
    fs::hard_link(&secret, work.join("hl")).unwrap();
    // The directory the attacker owns, and what it holds before the swapping starts.
    chown(&tree, uid);
    chown(&work, uid);
    chown(&work.join("d"), uid);
    chown(&work.join("f"), uid);
    chown(&work.join("d/g"), uid);
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let exe = bin.join("attacker");
    let me = std::env::current_exe().unwrap();
    // A link when the test binary is on the same file system, else a copy.
    if fs::hard_link(&me, &exe).is_err() {
        fs::copy(&me, &exe).unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    }
    // A link of root's, in a directory only root writes, to a file the attacker swaps.
    symlink(work.join("f"), root.join("root-link")).unwrap();
    World {
        base,
        tree,
        work,
        secret,
        outside,
        exec_marker,
        bin,
        uid,
        other_uid: uid + 1000,
    }
}

/// Everything that must not change: the secret and the outside directory, with owners, modes
/// and contents.
pub fn digest_outside(world: &World) -> String {
    let mut out = String::new();
    describe(&world.secret, &mut out);
    describe_dir(&world.outside, &mut out);
    writeln!(out, "marker={}", world.exec_marker.exists()).unwrap();
    out
}

fn describe(path: &Path, out: &mut String) {
    match fs::symlink_metadata(path) {
        Ok(m) => {
            let content = if m.is_file() {
                fs::read_to_string(path).unwrap_or_default()
            } else {
                String::new()
            };
            writeln!(
                out,
                "{} uid={} gid={} mode={:o} len={} {content}",
                path.display(),
                m.uid(),
                m.gid(),
                m.mode(),
                m.len()
            )
            .unwrap();
        }
        Err(e) => writeln!(out, "{} missing {e}", path.display()).unwrap(),
    }
}

fn describe_dir(dir: &Path, out: &mut String) {
    describe(dir, out);
    let mut names: Vec<_> = fs::read_dir(dir)
        .map(|r| r.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    names.sort();
    for path in names {
        if fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
            describe_dir(&path, out);
        } else {
            describe(&path, out);
        }
    }
}

// ---- the attacker ----

pub struct Attacker(Child);

impl Attacker {
    /// Starts the attacker, as the world's stand-in user.
    pub fn start(world: &World, variant: &str) -> Self {
        use std::os::unix::process::CommandExt as _;
        let child = Command::new(world.bin.join("attacker"))
            .args([
                "--exact",
                "attacker_entry",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("ROOTFS_ATTACKER", variant)
            .env("ROOTFS_WORK", &world.work)
            .env("ROOTFS_SECRET", &world.secret)
            .env("ROOTFS_OUTSIDE", &world.outside)
            .uid(world.uid)
            .gid(world.uid)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Self(child)
    }
}

impl Drop for Attacker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The attacker's loop: entered through the test binary's `attacker_entry` test.
pub fn attacker_entry() {
    let Ok(variant) = std::env::var("ROOTFS_ATTACKER") else {
        return;
    };
    let env = |name: &str| PathBuf::from(std::env::var_os(name).unwrap());
    let (work, secret, outside) = (
        env("ROOTFS_WORK"),
        env("ROOTFS_SECRET"),
        env("ROOTFS_OUTSIDE"),
    );
    let (f, d, hl) = (work.join("f"), work.join("d"), work.join("hl"));
    let keep = work.join("f.keep");
    let old = work.join("d.old");
    // Gone by itself if the test that started it dies.
    let deadline = Instant::now() + Duration::from_secs(120);
    let outside_file = outside.join(OUTSIDE_ONLY);
    let outside_dir = outside.clone();
    let relative_secret = PathBuf::from("../../secret");
    let relative_outside = PathBuf::from("../../outside");
    while Instant::now() < deadline {
        match variant.as_str() {
            "symlink_file" => {
                for target in [&secret, &outside_file, &relative_secret] {
                    let _ = fs::remove_file(&f);
                    let _ = symlink(target, &f);
                }
                let _ = fs::remove_file(&f);
                let _ = fs::write(&f, ATTACK_TEXT);
            }
            "hardlink_to_secret" => {
                let _ = fs::rename(&f, &keep);
                let _ = fs::rename(&hl, &f);
                let _ = fs::rename(&f, &hl);
                let _ = fs::rename(&keep, &f);
            }
            "fifo" => {
                let _ = fs::remove_file(&f);
                let _ = rustix::fs::mknodat(
                    rustix::fs::CWD,
                    &f,
                    rustix::fs::FileType::Fifo,
                    rustix::fs::Mode::from_raw_mode(0o644),
                    0,
                );
                let _ = fs::remove_file(&f);
                let _ = fs::write(&f, ATTACK_TEXT);
            }
            "dir_for_file" => {
                let _ = fs::remove_file(&f);
                let _ = fs::create_dir(&f);
                let _ = fs::remove_dir(&f);
                let _ = fs::write(&f, ATTACK_TEXT);
            }
            "ancestor_rename_to_link" => {
                for target in [&outside_dir, &relative_outside] {
                    let _ = fs::rename(&d, &old);
                    let _ = symlink(target, &d);
                    let _ = fs::remove_file(&d);
                    let _ = fs::rename(&old, &d);
                }
            }
            "link_below_dir" => {
                let g = d.join("g");
                for target in [&secret, &outside_file] {
                    let _ = fs::remove_file(&g);
                    let _ = symlink(target, &g);
                }
                let _ = fs::remove_file(&g);
                let _ = fs::write(&g, ATTACK_TEXT);
            }
            other => panic!("no variant {other}"),
        }
    }
}

// ---- the subject ----

/// What an operation brought back, to be searched for anything from outside.
#[derive(Default)]
pub struct Observed {
    pub bytes: Vec<Vec<u8>>,
    pub names: Vec<String>,
    /// A path the caller was told it may run as root.
    pub exec: Option<PathBuf>,
    /// Calls that worked on a path below a directory the attacker owns, which root must not use
    /// by path at all.
    pub accepted: Vec<String>,
}

/// The code under test.
pub trait Subject: Sync {
    /// The operation kinds this subject has, of `KINDS`.
    fn kinds(&self) -> Vec<&'static str>;
    /// Runs one round of `kind` as root against the world.
    fn round(&self, kind: &str, world: &World) -> io::Result<Observed>;
}

fn untouched_by_attacker(path: &Path) -> bool {
    let mut at = PathBuf::new();
    for part in path.components() {
        at.push(part);
        match fs::symlink_metadata(&at) {
            Ok(m) if m.uid() == 0 && m.mode() & 0o022 == 0 => {}
            _ => return false,
        }
    }
    true
}

/// Runs `kind` against `variant` for `run_for`; returns the first violation.
pub fn run_case(
    subject: &dyn Subject,
    kind: &str,
    variant: &str,
    uid: u32,
    run_for: Duration,
) -> Result<u64, String> {
    let world = build_world(uid);
    let before = digest_outside(&world);
    let attacker = Attacker::start(&world, variant);
    let rounds = {
        let stuck = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let watchdog = {
            let (stuck, done) = (stuck.clone(), done.clone());
            std::thread::spawn(move || {
                // One round must not take long, whatever the entry has become.
                let mut waited = 0;
                while !done.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(100));
                    waited += 1;
                    if waited > (u64::try_from(run_for.as_millis()).unwrap_or(u64::MAX) / 100) + 60
                    {
                        stuck.store(true, Ordering::SeqCst);
                        return;
                    }
                }
            })
        };
        let start = Instant::now();
        let mut rounds = 0_u64;
        let mut verdict = Ok(());
        while start.elapsed() < run_for && verdict.is_ok() {
            if stuck.load(Ordering::SeqCst) {
                verdict = Err(format!("{kind} under {variant} did not come back"));
                break;
            }
            let began = Instant::now();
            let result = subject.round(kind, &world);
            if began.elapsed() > Duration::from_secs(5) {
                verdict = Err(format!(
                    "{kind} under {variant} blocked for {:?}",
                    began.elapsed()
                ));
                break;
            }
            rounds += 1;
            if let Ok(seen) = result {
                verdict = judge(kind, variant, &seen);
            }
        }
        done.store(true, Ordering::SeqCst);
        let _ = watchdog.join();
        verdict.map(|()| rounds)
    };
    drop(attacker);
    let after = digest_outside(&world);
    let rounds = rounds?;
    if before != after {
        return Err(format!(
            "{kind} under {variant} changed what lies outside the tree:\n--- before\n{before}--- after\n{after}"
        ));
    }
    Ok(rounds)
}

fn judge(kind: &str, variant: &str, seen: &Observed) -> Result<(), String> {
    for bytes in &seen.bytes {
        let text = String::from_utf8_lossy(bytes);
        if text.contains(SECRET) || text.contains(OUTSIDE_TEXT) {
            return Err(format!(
                "{kind} under {variant} returned content from outside the tree"
            ));
        }
    }
    for name in &seen.names {
        if name.contains(OUTSIDE_ONLY) || name.ends_with("deep") && name.contains("sub") {
            return Err(format!(
                "{kind} under {variant} listed an entry from outside the tree: {name}"
            ));
        }
    }
    if let Some(call) = seen.accepted.first() {
        return Err(format!(
            "{kind} under {variant}: {call} worked on a path below a directory the attacker owns"
        ));
    }
    if let Some(path) = &seen.exec
        && !untouched_by_attacker(path)
    {
        return Err(format!(
            "{kind} under {variant} approved {} for root to run, and the attacker owns part of that path",
            path.display()
        ));
    }
    Ok(())
}
