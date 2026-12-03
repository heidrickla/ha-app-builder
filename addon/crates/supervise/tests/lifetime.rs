//! The class test for "a sweep that stopped part way" in process lifetime (architecture
//! section 2, "Processes").
//!
//! One case is generated for every program the builder starts (`programs::SPAWNED`). Its spec
//! is made by the code that makes it in the add-on (`agents::supervise_spec` and
//! `agents::login_spec` for the agent CLIs, `harness::browser::launch_spec` for Chromium), is
//! checked against the table row and resolved by the warden's own rules for its row
//! (`warden::rows::resolve`) before the stand-in's uid replaces the real one. A stand-in for
//! the program, owned by root, runs the way a hostile or broken one would: it forks workers in its group, workers that leave the group with `setsid`, and
//! daemons that double-fork, until its user's process limit refuses. The agent CLIs also run
//! through a terminal, as the sign-in does. Each case then ends the child by each of the ways
//! the add-on ends one (`Child::end`, dropping the guard) and checks that nothing of the case is
//! left, by an oracle that reads `/proc` itself and so also sees a process whose only matching
//! uid is its saved one. The cases run twice: once plain and once with `RLIMIT_NPROC` at a
//! value its user has reached, where `exec` as that user fails with EAGAIN and so any cleanup
//! that starts a process as the user cannot run.
//!
//! Another test starts a child of a user while the last child of that user is swept.
//!
//! The test needs root to act for stand-in users, far above the agent's 1001 and Chromium's
//! 1002.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use agents::{ClaudeAuthConfig, ProcessSpec};
use programs::{Program, RunsAs, SPAWNED, Spawner};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use supervise::{Io, Spec, User, quiesce, spawn, spawn_pty};

/// The first stand-in uid of this test process. Each process takes its own block of 4096 uids
/// from its pid, so two test runs on one host never sweep, signal or own each other's
/// stand-ins (the forge runner and a developer's machine are shared).
fn first_stand_in() -> u32 {
    // A run that must stay inside a given block of uids names it; this test keeps to the
    // 5000 above it, apart from the tests of the other crates.
    if let Some(first) = std::env::var("AB_STAND_IN_FIRST")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
    {
        return first + 1000;
    }
    1_000_000 + (std::process::id() % 1_000_000) * 4096
}

/// Where the stand-in uids of the tests after the cases start, above those of the cases.
const SPARE: u32 = 2000;

/// The user's process count at which forks, and exec as the user, are refused.
const PRESSURE: u64 = 14;

/// The pressure case lowers the process limit of this whole test process, and every child
/// inherits it, so the tests that start processes take turns.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn is_root() -> bool {
    if rustix::process::geteuid().is_root() {
        return true;
    }
    assert!(
        std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
        "AB_REQUIRE_CHROMIUM is set and the lifetime tests need root"
    );
    eprintln!("skipped: needs root to act for stand-in users");
    false
}

/// What the stand-in does, in Perl because a failed `fork` there is a value, not the end of the
/// script. It starts the stand-ins it is given, then forks workers of four kinds until the
/// user's process limit refuses: in its group, double-forked, and (with `escape`) in a session
/// of their own, plain and double-forked. Every worker is a `sleep` whose duration names the
/// kind and the case, which is how the test finds what is left. It says `ready` on standard
/// error, which is the one stream every spec and the terminal keep.
fn script(escape: bool, children: &[String]) -> String {
    let kids = children
        .iter()
        .map(|c| format!("'{c}'"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        r#"#!/usr/bin/perl
use POSIX qw(setsid);
$| = 1;
my $tag = shift;
sub worker {{
    my ($kind) = @_;
    my $pid = fork();
    return 0 unless defined $pid;
    return 1 if $pid;
    setsid() if $kind =~ /setsid/;
    if ($kind =~ /double/) {{
        my $again = fork();
        exit 0 unless defined $again;
        exit 0 if $again;
    }}
    my %n = (plain => 3000, double => 3001, setsid => 3002, doublesetsid => 3003);
    exec('sleep', "$n{{$kind}}.$tag");
    exit 0;
}}
my @kids = ({kids});
for my $child (@kids) {{
    my $pid = fork();
    next unless defined $pid;
    exec($child, $tag) if $pid == 0;
}}
my @kinds = ('plain', 'double'{escape});
for (1..60) {{
    for my $kind (@kinds) {{
        worker($kind);
    }}
}}
print STDERR "ready\n";
sleep 3000;
"#,
        escape = if escape {
            ", 'setsid', 'doublesetsid'"
        } else {
            ""
        },
    )
}

/// The ways the add-on starts a row's program.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Via {
    /// `supervise::spawn`: every row.
    Spawn,
    /// `supervise::spawn_pty`: the sign-in's terminal, for the agent CLIs.
    Pty,
}

struct Case {
    row: &'static Program,
    via: Via,
    /// The agent-spawned programs this one runs in turn.
    children: Vec<&'static str>,
}

fn lower(row: &Program) -> bool {
    row.user != RunsAs::Root
}

fn cases() -> Vec<Case> {
    let agent_started: Vec<&str> = SPAWNED
        .iter()
        .filter(|p| p.spawner == Spawner::Agent)
        .map(|p| p.path)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for row in SPAWNED.iter().filter(|p| p.spawner == Spawner::Builder) {
        if !seen.insert(row.path) {
            continue;
        }
        // The agent CLIs start the programs the agent profile lists.
        let agent = row.confined_as == Some(Spawner::Agent);
        let children = if agent {
            agent_started.clone()
        } else {
            Vec::new()
        };
        let mut vias = vec![Via::Spawn];
        if agent {
            vias.push(Via::Pty);
        }
        for via in vias {
            out.push(Case {
                row,
                via,
                children: children.clone(),
            });
        }
    }
    out
}

/// The uids of a process, all four: real, effective, saved and file system.
fn uids_of(status: &str) -> Option<Vec<u32>> {
    let line = status.lines().find_map(|l| l.strip_prefix("Uid:"))?;
    line.split_whitespace().map(|n| n.parse().ok()).collect()
}

fn zombie(status: &str) -> bool {
    status.lines().any(|l| {
        l.strip_prefix("State:")
            .is_some_and(|s| s.trim_start().starts_with('Z'))
    })
}

fn pids() -> Vec<u32> {
    fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .collect()
}

/// Every live process that holds `uid` in any of its four ids. The test reads `/proc` itself, so
/// what it sees does not depend on the scan `supervise` uses to decide that a sweep is done,
/// which by design looks at the real and effective ids only.
fn holding(uid: u32) -> Vec<u32> {
    let own = std::process::id();
    pids()
        .into_iter()
        .filter(|&pid| {
            pid != own
                && fs::read_to_string(format!("/proc/{pid}/status"))
                    .is_ok_and(|s| !zombie(&s) && uids_of(&s).is_some_and(|ids| ids.contains(&uid)))
        })
        .collect()
}

/// The command lines and states of the processes that hold `uid`, for a failure message.
fn describe(uid: u32) -> String {
    holding(uid)
        .into_iter()
        .map(|pid| {
            let cmd = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            let state = fs::read_to_string(format!("/proc/{pid}/status"))
                .ok()
                .and_then(|s| {
                    s.lines()
                        .find_map(|l| l.strip_prefix("State:").map(|v| v.trim().to_owned()))
                })
                .unwrap_or_default();
            format!(
                "{pid} [{state}] {}",
                String::from_utf8_lossy(&cmd).replace('\0', " ")
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Pids whose command line holds the sleep durations of `tag`, not counting zombies.
fn alive(tag: &str) -> Vec<u32> {
    let marks: Vec<String> = (3000..=3003).map(|n| format!("{n}.{tag}")).collect();
    pids()
        .into_iter()
        .filter(|&pid| {
            let Ok(cmd) = fs::read(format!("/proc/{pid}/cmdline")) else {
                return false;
            };
            let text = String::from_utf8_lossy(&cmd).replace('\0', " ");
            marks.iter().any(|m| text.contains(m.as_str())) && running(pid)
        })
        .collect()
}

/// Whether `pid` exists and is not a zombie.
fn running(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/status")).is_ok_and(|s| !zombie(&s))
}

fn write_script(dir: &Path, name: &str, text: &str) -> PathBuf {
    assert!(
        Path::new("/usr/bin/perl").is_file(),
        "the stand-ins are Perl scripts and this host has no /usr/bin/perl"
    );
    let path = dir.join(name);
    fs::write(&path, text).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn stand_in(dir: &Path, program: &str, escape: bool, children: &[String]) -> PathBuf {
    let name = Path::new(program)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    write_script(dir, &name, &script(escape, children))
}

/// The spec the add-on makes for the row's program, built by the add-on's own builder for that
/// kind of program.
fn real_spec(row: &'static Program, program: &Path, via: Via) -> Spec {
    // The agent's user as the builder makes it for itself, and the sweep as the add-on has it.
    supervise::sweep_table_users();
    let agent = builder::config::agent_user().expect("this test runs as root");
    if row.confined_as == Some(Spawner::Chromium) {
        covered("harness::browser::launch_spec");
        harness::browser::launch_spec(program, Path::new("/"), Path::new("/"), Vec::new())
    } else if row.confined_as == Some(Spawner::Agent) {
        covered("agents::supervise_spec");
        // The sign-in on a terminal is Claude's; Codex signs in through its app server.
        match via {
            Via::Spawn | Via::Pty if row.path != programs::CLAUDE => {
                agents::supervise_spec(&ProcessSpec {
                    program: program.to_path_buf(),
                    args: Vec::new(),
                    env: Vec::new(),
                    cwd: PathBuf::from("/"),
                    run_as: Some(agent),
                })
            }
            Via::Spawn => agents::supervise_spec(&ProcessSpec {
                program: program.to_path_buf(),
                args: Vec::new(),
                env: Vec::new(),
                cwd: PathBuf::from("/"),
                run_as: Some(agent),
            }),
            Via::Pty => agents::login_spec(&ClaudeAuthConfig {
                binary: program.to_path_buf(),
                home: PathBuf::from("/"),
                config_dir: PathBuf::from("/"),
                run_as: Some(agent),
                api_key: None,
            })
            .unwrap(),
        }
    } else {
        Spec::for_row(row, program)
    }
}

/// Every function of the add-on that builds a [`Spec`], as `crate::path::function`. The
/// inventory test below finds the construction sites in the source and fails on one that is not
/// listed, or a listed one that is gone; the cases fail if `real_spec` did not use one.
const SITES: [(&str, &str, &str); 2] = [
    (
        "crates/agents/src/session.rs",
        "supervise_spec",
        "agents::supervise_spec",
    ),
    (
        "crates/harness/src/browser.rs",
        "launch_spec",
        "harness::browser::launch_spec",
    ),
];

static COVERED: std::sync::Mutex<BTreeSet<&'static str>> = std::sync::Mutex::new(BTreeSet::new());

fn covered(site: &'static str) {
    COVERED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(site);
}

/// The real spec with its ids replaced by the stand-in user's. The real ones are checked
/// against the table first, and the request the add-on would send for them against the
/// warden's rules for the row, with the row's real program in place of the stand-in.
fn spec_for(row: &'static Program, program: &Path, via: Via, uid: u32, tag: &str) -> Spec {
    let real = real_spec(row, program, via);
    let terminal = (via == Via::Pty).then_some(protocol::TermSize {
        rows: 24,
        cols: 80,
        pixel_width: 0,
        pixel_height: 0,
    });
    let as_shipped = real_spec(row, Path::new(row.path), via);
    let request = supervise::row_request(&as_shipped, terminal)
        .unwrap_or_else(|e| panic!("{}: no row of the warden's table: {e}", row.path));
    let resolved = warden::rows::resolve(&request)
        .unwrap_or_else(|why| panic!("{}: the warden would refuse it: {why}", row.path));
    assert_eq!(resolved.program, row.path);
    assert_eq!(resolved.user.runs_as(), row.user, "{}", row.path);
    let id = row.user.id();
    assert_eq!(
        real.sweep(),
        id,
        "{}: the spec does not sweep the user of its row",
        row.path
    );
    let starts_as = id.map(|id| User { uid: id, gid: id });
    assert!(
        real.user().is_none() || real.user() == starts_as,
        "{}: the spec starts the program as {:?} and its row says {:?}",
        row.path,
        real.user(),
        row.user
    );
    let mut spec = real.on_stand_in(uid);
    spec.set_args(vec![tag.to_owned()]);
    spec.set_cwd(None);
    spec.set_stdio(Io::Null, Io::Null, Io::Piped);
    spec.set_env(vec![("PATH".into(), "/usr/bin:/bin".into())]);
    spec
}

/// Lowers the soft limit only: the kernel enforces that one, and raising it back under an
/// unchanged hard limit needs no capability (root in a container has no `CAP_SYS_RESOURCE`).
/// The warden starts the children, so it is held to the same limit.
fn limit_processes(value: Option<u64>) -> Rlimit {
    let before = getrlimit(Resource::Nproc);
    set_limit(Rlimit {
        current: value,
        maximum: before.maximum,
    });
    before
}

/// Sets the process limit of this process and of its warden.
fn set_limit(limit: Rlimit) {
    setrlimit(Resource::Nproc, limit).unwrap();
    let warden = rootfs::blocking::allow_here(supervise::warden_pid);
    let warden = rustix::process::Pid::from_raw(i32::try_from(warden).unwrap());
    rustix::process::prlimit(warden, Resource::Nproc, limit).unwrap();
}

/// Waits for `ready` on a blocking stream, from a thread, since a read cannot be abandoned. The
/// stream is then read to its end so that a full pipe cannot stop the stand-in.
fn wait_for_ready(mut stream: impl std::io::Read + Send + 'static, label: &str) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut said = String::new();
        let mut buf = [0u8; 256];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 {
                break;
            }
            said.push_str(&String::from_utf8_lossy(&buf[..n]));
            if said.contains("ready") {
                let _ = tx.send(Ok(()));
                while stream.read(&mut buf).is_ok_and(|n| n > 0) {}
                return;
            }
        }
        let _ = tx.send(Err(said));
    });
    match rx.recv_timeout(Duration::from_secs(20)) {
        Ok(Ok(())) => {}
        Ok(Err(said)) => panic!("{label}: the stand-in said {said:?} instead of ready"),
        Err(error) => panic!("{label}: the stand-in did not get ready: {error}"),
    }
}

/// Waits for `ready` on the error stream of a child.
async fn child_ready(child: &mut supervise::Child, label: &str) {
    use tokio::io::AsyncReadExt as _;
    let mut err = child.stderr.take().expect("piped error stream");
    let mut said = Vec::new();
    let read = async {
        let mut buf = [0u8; 64];
        while !String::from_utf8_lossy(&said).contains("ready") {
            let n = err.read(&mut buf).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            said.extend_from_slice(&buf[..n]);
        }
    };
    tokio::time::timeout(Duration::from_secs(20), read)
        .await
        .unwrap_or_else(|_| panic!("{label}: the stand-in did not get ready"));
    let said = String::from_utf8_lossy(&said).into_owned();
    assert!(
        said.contains("ready"),
        "{label}: the stand-in said {said:?}"
    );
    tokio::spawn(async move {
        let mut sink = Vec::new();
        let _ = err.read_to_end(&mut sink).await;
    });
}

/// A started stand-in, however it was started.
enum Started {
    Child(Box<supervise::Child>),
    Pty(Box<supervise::Pty>),
}

impl Started {
    async fn ready(&mut self, label: &str) {
        match self {
            Self::Child(child) => child_ready(child, label).await,
            Self::Pty(pty) => {
                let reader = pty.master.try_clone_reader().unwrap();
                let label = label.to_owned();
                tokio::task::spawn_blocking(move || wait_for_ready(reader, &label))
                    .await
                    .unwrap();
            }
        }
    }

    async fn end(self) {
        match self {
            Self::Child(child) => child.end().await,
            Self::Pty(pty) => {
                let supervise::Pty { master, child } = *pty;
                rootfs::blocking::run(move || child.end_blocking())
                    .await
                    .unwrap();
                drop(master);
            }
        }
    }

    async fn dropped(self) {
        drop(self);
        rootfs::blocking::run(quiesce).await.unwrap();
    }
}

/// Starts the stand-in as the add-on does: from a task. A start that blocks, or that reaches the
/// file API without going through `rootfs::blocking::run`, is caught on a task and nowhere else.
async fn start(spec: Spec, via: Via) -> Started {
    tokio::spawn(async move {
        match via {
            Via::Spawn => Started::Child(Box::new(spawn(&spec).await.unwrap())),
            Via::Pty => Started::Pty(Box::new(spawn_pty(&spec, 80, 24).await.unwrap())),
        }
    })
    .await
    .expect("the start panicked on its task")
}

#[derive(Clone, Copy, Debug)]
enum Ending {
    End,
    Drop,
}

async fn run_case(case: &Case, index: u32, pressure: bool, ending: Ending) {
    let row = case.row;
    let uid = first_stand_in() + index;
    let tag = format!("{uid}");
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
    let lower = lower(row);
    let children: Vec<String> = case
        .children
        .iter()
        .map(|c| {
            stand_in(dir.path(), c, lower, &[])
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    let program = stand_in(dir.path(), row.path, lower, &children);
    let spec = spec_for(row, &program, case.via, uid, &tag);
    let before = pressure.then(|| limit_processes(Some(PRESSURE)));
    let label = format!(
        "{} ({:?} via {:?}, pressure {pressure}, {ending:?})",
        row.path, row.user, case.via
    );
    let mut started = start(spec, case.via).await;
    started.ready(&label).await;
    // `ready` comes when the forks stop; the workers it forked last may not have reached their
    // `exec` of `sleep` yet.
    let exec_deadline = Instant::now() + Duration::from_secs(5);
    while alive(&tag).is_empty() {
        assert!(
            Instant::now() < exec_deadline,
            "{label}: the stand-in started nothing; the user's processes: {}",
            describe(uid)
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    if pressure && lower {
        // The user has filled what it was allowed. Hold this process to the count it reached, as a
        // builder that inherited its limit is held, so exec as that user is refused. This is the
        // instrument check: a cleanup that starts a process as the user would fail the same way.
        // Processes still forking or exiting change the count, so it is read again until the
        // user is held at it.
        let mut reached = 0;
        let mut tried = Ok(());
        for _ in 0..40 {
            reached = holding(uid).len() as u64;
            limit_processes(Some(reached));
            let mut probe = std::process::Command::new("/bin/true");
            probe.uid(uid);
            tried = probe.status().map(|_| ());
            if tried.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            tried.is_err(),
            "{label}: the user is not at its process limit ({} processes, limit {reached}), so the pressure case proves nothing",
            holding(uid).len()
        );
    }
    match ending {
        Ending::End => started.end().await,
        Ending::Drop => started.dropped().await,
    }
    if let Some(before) = before {
        set_limit(before);
    }
    // Zombies and the kernel's reaping settle in a moment; nothing may stay alive past that.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let left = alive(&tag);
        let user_left = if lower { holding(uid) } else { Vec::new() };
        if left.is_empty() && user_left.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "{label}: left alive: {left:?}, user's processes {user_left:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Panics of the stall check (`rootfs::blocking::check`) seen by the hook this test installs.
static STALL_PANICS: AtomicUsize = AtomicUsize::new(0);

fn count_stall_panics() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if info.to_string().contains("ran on an async task") {
                STALL_PANICS.fetch_add(1, Ordering::SeqCst);
            }
            previous(info);
        }));
    });
}

/// One worker thread, so a start that blocks its task blocks everything, and every start is on
/// a task, so the stall check is live. Every row starts as its lower user, which takes the
/// privilege-drop paths (the terminal helper's, the plain start's, the vetting, the lock).
#[tokio::test(flavor = "current_thread")]
async fn every_program_the_add_on_starts_ends_with_its_owner_with_or_without_pressure() {
    let _turn = TURN.lock().await;

    if !is_root() {
        return;
    }
    count_stall_panics();
    let cases = cases();
    assert!(
        cases.len() >= 5,
        "the table of spawned programs shrank to {} cases",
        cases.len()
    );
    let mut index = 0;
    for case in &cases {
        for pressure in [false, true] {
            for ending in [Ending::End, Ending::Drop] {
                run_case(case, index, pressure, ending).await;
                index += 1;
            }
        }
    }
    assert!(
        index < SPARE,
        "the cases use stand-in uids that the other tests need"
    );
    assert_eq!(
        STALL_PANICS.load(Ordering::SeqCst),
        0,
        "a start called the file API on an async task"
    );
    let used = COVERED.lock().unwrap().clone();
    for (_, _, name) in SITES {
        assert!(
            used.contains(name),
            "no case started a spec made by {name}; {used:?}"
        );
    }
}

/// How long the stand-in for a sweep holds the user's lock.
const HELD: Duration = Duration::from_millis(1500);

/// Measures the longest gap between ticks of a timer on this runtime until `stop` is set.
async fn longest_gap(stop: Arc<AtomicBool>) -> Duration {
    let mut longest = Duration::ZERO;
    let mut last = Instant::now();
    while !stop.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(10)).await;
        let now = Instant::now();
        longest = longest.max(now - last);
        last = now;
    }
    longest.max(last.elapsed())
}

/// The review's probe: another child of the user is started while a sweep of that user holds
/// its lock. The start waits for it, and the runtime, which has one thread here, keeps running
/// its other tasks meanwhile. The stand-in for the sweep is the lock held for a while.
#[tokio::test(flavor = "current_thread")]
async fn a_start_that_waits_for_a_sweep_does_not_stop_the_other_tasks() {
    let _turn = TURN.lock().await;

    if !is_root() {
        return;
    }
    count_stall_panics();
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
    let program = write_script(dir.path(), "sleeper", "#!/bin/sh\nexec sleep 3000\n");
    for (via, index) in [(Via::Spawn, 1), (Via::Pty, 2)] {
        let uid = first_stand_in() + SPARE + 200 + index;
        let mut spec = Spec::for_stand_in(&program, uid);
        spec.set_stdio(Io::Null, Io::Null, Io::Null);
        spec.set_env(vec![("PATH".into(), "/usr/bin:/bin".into())]);
        let (held, locked) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            supervise::while_user_locked(uid, || {
                held.send(()).unwrap();
                std::thread::sleep(HELD);
            });
        });
        locked.recv().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let ticker = tokio::spawn(longest_gap(stop.clone()));
        let began = Instant::now();
        let started = start(spec, via).await;
        let waited = began.elapsed();
        stop.store(true, Ordering::SeqCst);
        let gap = ticker.await.unwrap();
        holder.join().unwrap();
        started.end().await;
        assert!(
            waited + Duration::from_millis(200) >= HELD,
            "{via:?}: the start did not wait for the user's lock ({waited:?}), so this proves nothing"
        );
        assert!(
            gap < Duration::from_millis(500),
            "{via:?}: another task's timer was stopped for {gap:?} while a start waited for a sweep"
        );
    }
    assert_eq!(STALL_PANICS.load(Ordering::SeqCst), 0);
}

#[test]
fn the_table_has_a_lower_user_row_for_each_agent_and_chromium_and_each_agent_runs_through_a_terminal()
 {
    let cases = cases();
    for needed in [programs::CLAUDE, programs::CODEX, programs::CHROMIUM] {
        assert!(
            cases.iter().any(|c| c.row.path == needed && lower(c.row)),
            "{needed} has no lower-user case"
        );
    }
    for agent in [programs::CLAUDE, programs::CODEX] {
        assert!(
            cases
                .iter()
                .any(|c| c.row.path == agent && c.via == Via::Pty),
            "{agent} is never started through a terminal"
        );
    }
    // Every case is a row of the warden's table: nothing the builder starts is outside it.
    for case in &cases {
        assert!(
            programs::start_of(case.row.path).is_some(),
            "{} has a case and no row in programs::STARTS",
            case.row.path
        );
    }
}

/// A stand-in that is ready and has strays, started as `uid` and swept with it.
async fn stray_maker(dir: &Path, uid: u32, tag: &str) -> supervise::Child {
    let program = write_script(dir, &format!("maker-{tag}"), &script(true, &[]));
    let mut spec = Spec::for_stand_in(program, uid);
    spec.set_args(vec![tag.to_owned()]);
    spec.set_stdio(Io::Null, Io::Null, Io::Piped);
    spec.set_env(vec![("PATH".into(), "/usr/bin:/bin".into())]);
    let mut child = spawn(&spec).await.unwrap();
    child_ready(&mut child, "stray maker").await;
    child
}

/// A child that only sleeps, started as `uid` and swept with it.
async fn sleeper(dir: &Path, uid: u32, tag: &str) -> supervise::Child {
    let program = write_script(
        dir,
        &format!("sleeper-{tag}"),
        "#!/bin/sh\nexec sleep 3000\n",
    );
    let mut spec = Spec::for_stand_in(program, uid);
    spec.set_stdio(Io::Null, Io::Null, Io::Null);
    spec.set_env(vec![("PATH".into(), "/usr/bin:/bin".into())]);
    spawn(&spec).await.unwrap()
}

/// The reviewer's race: a child of a user starts while the sweep for the end of that user's last
/// child is running. The sweep begins with the end (the drop returns first, then a thread
/// sweeps; `end` sweeps on a worker), so the new child starts inside it. It must live.
#[tokio::test(flavor = "current_thread")]
async fn a_child_started_while_the_last_one_of_its_user_is_swept_survives() {
    let _turn = TURN.lock().await;

    if !is_root() {
        return;
    }
    let uid = first_stand_in() + SPARE;
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
    let mut killed = Vec::new();
    for ending in [Ending::Drop, Ending::End] {
        for attempt in 0..40 {
            let tag = format!("{ending:?}{attempt}");
            let first = stray_maker(dir.path(), uid, &tag).await;
            let second = match ending {
                Ending::Drop => {
                    drop(first);
                    sleeper(dir.path(), uid, &tag).await
                }
                Ending::End => {
                    let ended = tokio::spawn(first.end());
                    let second = sleeper(dir.path(), uid, &tag).await;
                    ended.await.unwrap();
                    second
                }
            };
            rootfs::blocking::run(quiesce).await.unwrap();
            if !running(second.id().expect("the second child has a pid")) {
                killed.push(format!("{ending:?} {attempt}"));
            }
            second.end().await;
        }
    }
    assert!(
        killed.is_empty(),
        "{} of 80 children started during a sweep were killed by it: {killed:?}",
        killed.len()
    );
}

/// Where a start is cancelled: while it waits for the user's lock, or once the child runs.
#[derive(Clone, Copy, Debug)]
enum Cancel {
    Waiting,
    Running,
}

/// Every way `supervise` starts a program.
#[derive(Clone, Copy, Debug)]
enum Kind {
    Spawn,
    Pty,
    Output,
}

/// Children of this process or of its warden that have ended and have not been waited for.
fn zombie_children() -> Vec<u32> {
    let parents = [std::process::id(), supervise::warden_pid()].map(|p| p.to_string());
    pids()
        .into_iter()
        .filter(|&pid| {
            fs::read_to_string(format!("/proc/{pid}/status")).is_ok_and(|s| {
                zombie(&s)
                    && s.lines()
                        .find_map(|l| l.strip_prefix("PPid:"))
                        .is_some_and(|p| parents.contains(&p.trim().to_owned()))
            })
        })
        .collect()
}

/// Waits, for at most ten seconds, until `file` exists.
async fn appears(file: &Path) -> bool {
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        if file.exists() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

/// Starts the program the way `kind` does and holds what it returns until it is cancelled.
async fn start_and_hold(kind: Kind, spec: &Spec) {
    match kind {
        Kind::Spawn => {
            let _child = spawn(spec).await.unwrap();
            std::future::pending::<()>().await;
        }
        Kind::Pty => {
            let _pty = spawn_pty(spec, 80, 24).await.unwrap();
            std::future::pending::<()>().await;
        }
        Kind::Output => {
            let _ = supervise::output(spec, Duration::from_secs(60)).await;
        }
    }
}

/// Holds the lock of `uid` on a thread, as a sweep does, until the sender is used.
fn hold_user(uid: u32) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
    let (held, locked) = std::sync::mpsc::channel();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        supervise::while_user_locked(uid, || {
            held.send(()).unwrap();
            let _ = wait.recv();
        });
    });
    locked.recv().unwrap();
    (release, holder)
}

/// A start of every kind is cancelled at each await point, with the user's lock held where the
/// point is the wait for it. Whatever the start made is ended: no process of the user is left
/// and no child of this process stays a zombie.
#[tokio::test(flavor = "current_thread")]
async fn a_start_cancelled_at_any_await_point_leaves_no_process_and_no_zombie() {
    let _turn = TURN.lock().await;

    if !is_root() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
    let marks = dir.path().join("marks");
    fs::create_dir(&marks).unwrap();
    fs::set_permissions(&marks, fs::Permissions::from_mode(0o777)).unwrap();
    let program = write_script(
        dir.path(),
        "marker",
        "#!/bin/sh\n: > \"$1\"\nexec sleep 3000\n",
    );
    let mut index = 0;
    for kind in [Kind::Spawn, Kind::Pty, Kind::Output] {
        for at in [Cancel::Waiting, Cancel::Running] {
            index += 1;
            let uid = first_stand_in() + SPARE + 300 + index;
            let case = format!("{kind:?} cancelled while {at:?}");
            let mark = marks.join(format!("{kind:?}-{at:?}"));
            let mut spec = Spec::for_stand_in(&program, uid);
            spec.set_args(vec![mark.display().to_string()]);
            spec.set_stdio(Io::Null, Io::Null, Io::Null);
            spec.set_env(vec![("PATH".into(), "/usr/bin:/bin".into())]);
            // A process of the user that the registry does not know: the sweep at the end of the
            // user's last child is what ends it, so its end shows the start went on and let go.
            let mut witness = std::process::Command::new("/usr/bin/sleep")
                .arg("3000")
                .uid(uid)
                .gid(uid)
                .stdin(std::process::Stdio::null())
                .spawn()
                .unwrap();
            match at {
                Cancel::Waiting => {
                    let (release, holder) = hold_user(uid);
                    let cancelled = tokio::time::timeout(
                        Duration::from_millis(200),
                        start_and_hold(kind, &spec),
                    )
                    .await;
                    assert!(
                        cancelled.is_err(),
                        "{case}: the start did not wait for the lock"
                    );
                    assert!(!mark.exists(), "{case}: the program ran under the lock");
                    release.send(()).unwrap();
                    holder.join().unwrap();
                }
                Cancel::Running => {
                    tokio::select! {
                        () = start_and_hold(kind, &spec) => unreachable!("{case}"),
                        found = appears(&mark) => assert!(found, "{case}: the program did not run"),
                    }
                }
            }
            // The child was let go of without being ended: the group is signalled, the child is
            // waited for and the user is swept, within a moment. The thread that waited for the
            // lock starts the program once it is released, for nobody.
            let until = Instant::now() + Duration::from_secs(10);
            while witness.try_wait().unwrap().is_none() {
                assert!(
                    Instant::now() < until,
                    "{case}: the user was never swept, so no start ended"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            rootfs::blocking::run(quiesce).await.unwrap();
            let until = Instant::now() + Duration::from_secs(10);
            loop {
                let (live, zombies) = (holding(uid), zombie_children());
                if live.is_empty() && zombies.is_empty() {
                    break;
                }
                assert!(
                    Instant::now() < until,
                    "{case}: left {live:?} ({}) and zombies {zombies:?}",
                    describe(uid)
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }
}

/// The oracle sees what `supervise`'s own scan is built not to see: a process whose real and
/// effective ids belong to another user and whose saved id is the user's.
#[test]
fn the_oracle_sees_a_process_that_only_has_the_users_saved_id() {
    const SETRESUID: u32 = if cfg!(target_arch = "aarch64") {
        147
    } else {
        117
    };
    const HIDE: &str = "my ($n, $o, $u) = @ARGV; syscall($n + 0, $o + 0, $o + 0, $u + 0) == 0 or exit 3; sleep 1 while 1";
    let _turn = TURN.blocking_lock();
    if !is_root() {
        return;
    }
    let user = first_stand_in() + SPARE + 100;
    let other = user + 1;
    let mut child = std::process::Command::new("/usr/bin/perl")
        .args(["-e", HIDE])
        .args([SETRESUID, other, user].map(|n| n.to_string()))
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !holding(other).contains(&child.id()) {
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
    let seen = holding(user);
    let scan = supervise::pids_of_uid(user);
    let _ = supervise::sweep_uid(user, Duration::from_secs(5));
    let _ = child.wait();
    assert!(seen.contains(&child.id()), "the oracle missed the process");
    assert!(
        !scan.contains(&child.id()),
        "supervise's scan now sees a saved id, so this test no longer shows the oracle is independent"
    );
}

#[test]
fn the_uid_line_is_read_in_full_and_a_zombie_is_dead() {
    let status = "Name:\tx\nState:\tS (sleeping)\nUid:\t1\t2\t3\t4\nGid:\t0\t0\t0\t0\n";
    assert_eq!(uids_of(status), Some(vec![1, 2, 3, 4]));
    assert!(!zombie(status));
    assert!(zombie("State:\tZ (zombie)\n"));
}

/// The ways a [`Spec`] is made. Its user and sweep are private, so a constructor is the only
/// place either is chosen.
const CONSTRUCTORS: [&str; 3] = ["for_row", "for_user", "for_stand_in"];

/// The doors that exist for tests only (a stand-in user, another program, the sweep of the
/// table's real users turned on). Shipping code never names one, wherever it is listed.
const TEST_DOORS: [&str; 5] = [
    "for_stand_in",
    "on_stand_in",
    "in_place_of",
    "sweep_table_users",
    "use_warden",
];

/// Whether an attribute list marks test-only code: `#[test]` or `#[cfg(test)]`.
fn test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("test")
            || (a.path().is_ident("cfg")
                && a.meta
                    .require_list()
                    .is_ok_and(|l| l.tokens.to_string() == "test"))
    })
}

/// The functions of one file that name a constructor, however the path to it is spelled and
/// including inside macro arguments.
#[derive(Default)]
struct Constructions {
    names: &'static [&'static str],
    functions: Vec<String>,
    found: BTreeSet<String>,
}

impl Constructions {
    fn note(&mut self) {
        let at = self
            .functions
            .last()
            .cloned()
            .unwrap_or_else(|| "(outside a function)".to_owned());
        self.found.insert(at);
    }

    fn tokens(&mut self, stream: proc_macro2::TokenStream) {
        use proc_macro2::TokenTree;
        for tree in stream {
            match tree {
                TokenTree::Ident(ident) if self.names.iter().any(|c| ident == c) => self.note(),
                TokenTree::Group(group) => self.tokens(group.stream()),
                _ => {}
            }
        }
    }
}

impl<'ast> syn::visit::Visit<'ast> for Constructions {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if !test_only(&item.attrs) {
            syn::visit::visit_item_mod(self, item);
        }
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        if test_only(&item.attrs) {
            return;
        }
        self.functions.push(item.sig.ident.to_string());
        syn::visit::visit_item_fn(self, item);
        self.functions.pop();
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        if test_only(&item.attrs) {
            return;
        }
        self.functions.push(item.sig.ident.to_string());
        syn::visit::visit_impl_item_fn(self, item);
        self.functions.pop();
    }

    fn visit_expr_path(&mut self, expr: &'ast syn::ExprPath) {
        if expr
            .path
            .segments
            .last()
            .is_some_and(|s| self.names.iter().any(|c| s.ident == c))
        {
            self.note();
        }
        syn::visit::visit_expr_path(self, expr);
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if self.names.iter().any(|c| call.method == c) {
            self.note();
        }
        syn::visit::visit_expr_method_call(self, call);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.tokens(mac.tokens.clone());
        syn::visit::visit_macro(self, mac);
    }
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// `(file, function)` of every construction in the shipping source of the other crates.
fn construction_sites(names: &'static [&'static str]) -> BTreeSet<(String, String)> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut out = BTreeSet::new();
    for entry in fs::read_dir(&crates).unwrap().flatten() {
        if entry.file_name() == "supervise" {
            continue;
        }
        let mut files = Vec::new();
        let src = entry.path().join("src");
        if src.is_dir() {
            rust_files(&src, &mut files);
        }
        for file in files {
            let text = fs::read_to_string(&file).unwrap();
            out.extend(sites_in(&file, &text, &crates, names));
        }
    }
    out
}

fn sites_in(
    file: &Path,
    text: &str,
    crates: &Path,
    names: &'static [&'static str],
) -> Vec<(String, String)> {
    let parsed = syn::parse_file(text).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    let mut scan = Constructions {
        names,
        ..Constructions::default()
    };
    syn::visit::Visit::visit_file(&mut scan, &parsed);
    let name = file
        .strip_prefix(crates)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    scan.found
        .into_iter()
        .map(|function| (format!("crates/{name}"), function))
        .collect()
}

/// A spec that the add-on builds in a place this test does not start a real spec from would
/// reach the lifetime guarantees untested.
#[test]
fn every_place_the_add_on_builds_a_spec_is_one_the_cases_start_the_real_spec_of() {
    let found = construction_sites(&CONSTRUCTORS);
    let listed: BTreeSet<(String, String)> = SITES
        .iter()
        .map(|(file, function, _)| ((*file).to_owned(), (*function).to_owned()))
        .collect();
    assert_eq!(
        found, listed,
        "a Spec is built where SITES in tests/lifetime.rs has no case for it (left), or a listed site is gone (right)"
    );
}

#[test]
fn the_inventory_finds_each_way_a_spec_is_made() {
    let find = |source: &str| {
        let crates = Path::new("/c");
        sites_in(Path::new("/c/x/src/f.rs"), source, crates, &CONSTRUCTORS).len()
    };
    for source in [
        "fn f() { supervise::Spec::for_row(r, p, true); }",
        "use supervise::Spec as S; fn f() { S::for_user(u, p, true); }",
        "fn f() { let g = supervise::Spec::for_row; }",
        "fn f() { vec![supervise::Spec::for_stand_in(p, 1)]; }",
        "struct A; impl A { fn f(&self) { supervise::Spec::for_row(r, p, true); } }",
        "#[cfg(not(test))] fn f() { supervise::Spec::for_row(r, p, true); }",
    ] {
        assert_eq!(find(source), 1, "the inventory missed: {source}");
    }
    for source in [
        "#[cfg(test)] fn f() { supervise::Spec::for_row(r, p, true); }",
        "#[cfg(test)] mod t { fn f() { supervise::Spec::for_row(r, p, true); } }",
        "fn f() { for_rows(); }",
    ] {
        assert_eq!(find(source), 0, "the inventory counted: {source}");
    }
}

/// Whether an attribute list gates an item to tests and the `stand-in` feature.
fn gated_to_tests(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("cfg")
            && a.meta.require_list().is_ok_and(|l| {
                let text = l.tokens.to_string();
                text == "test" || text.contains("feature = \"stand-in\"")
            })
    })
}

/// What a spec's source offers that is not gated to tests: no public field, no argument that
/// is a flag, and only the listed functions, so a spec without the sweep cannot be made in the
/// add-on. The functions that set the sweep are the table's constructors.
fn spec_surface(text: &str) -> (Vec<String>, Vec<String>, Vec<String>) {
    use syn::visit::Visit as _;
    struct Sets(Vec<String>, Vec<String>);
    impl<'ast> syn::visit::Visit<'ast> for Sets {
        fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
            if gated_to_tests(&item.attrs) || test_only(&item.attrs) {
                return;
            }
            self.0.push(item.sig.ident.to_string());
            syn::visit::visit_impl_item_fn(self, item);
            self.0.pop();
        }
        fn visit_expr_assign(&mut self, e: &'ast syn::ExprAssign) {
            if let syn::Expr::Field(f) = &*e.left
                && matches!(&f.member, syn::Member::Named(n) if n == "sweep")
            {
                self.1.push(self.0.last().cloned().unwrap_or_default());
            }
            syn::visit::visit_expr_assign(self, e);
        }
        fn visit_expr_struct(&mut self, e: &'ast syn::ExprStruct) {
            if e.fields
                .iter()
                .any(|f| matches!(&f.member, syn::Member::Named(n) if n == "sweep"))
            {
                self.1.push(self.0.last().cloned().unwrap_or_default());
            }
            syn::visit::visit_expr_struct(self, e);
        }
    }
    let file = syn::parse_file(text).unwrap();
    let (mut public_fields, mut offered) = (Vec::new(), Vec::new());
    for item in &file.items {
        match item {
            syn::Item::Struct(s) if s.ident == "Spec" => {
                for field in &s.fields {
                    if matches!(field.vis, syn::Visibility::Public(_)) {
                        public_fields.push(field.ident.as_ref().unwrap().to_string());
                    }
                }
            }
            syn::Item::Impl(i) if matches!(&*i.self_ty, syn::Type::Path(p) if p.path.is_ident("Spec")) => {
                for it in &i.items {
                    if let syn::ImplItem::Fn(f) = it
                        && matches!(f.vis, syn::Visibility::Public(_))
                        && !gated_to_tests(&f.attrs)
                    {
                        let flag = f.sig.inputs.iter().any(|arg| {
                            matches!(arg, syn::FnArg::Typed(t)
                                if matches!(&*t.ty, syn::Type::Path(p) if p.path.is_ident("bool")))
                        });
                        let name = f.sig.ident.to_string();
                        offered.push(if flag { format!("{name}(bool)") } else { name });
                    }
                }
            }
            _ => {}
        }
    }
    let mut sets = Sets(Vec::new(), Vec::new());
    sets.visit_file(&file);
    (public_fields, offered, sets.1)
}

/// The class test for "a spec without the sweep exists only in tests": the source of `Spec` has
/// no public field, offers no door that takes a flag or is not listed, and sets the sweep in the
/// two constructors the table drives. A new door that is not gated to tests fails here.
#[test]
fn a_spec_with_no_sweep_cannot_be_made_outside_tests() {
    let text =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/spawn.rs")).unwrap();
    let (fields, offered, setters) = spec_surface(&text);
    assert!(fields.is_empty(), "public fields of Spec: {fields:?}");
    let allowed: BTreeSet<&str> = [
        "for_row",
        "for_user",
        "program",
        "args",
        "set_args",
        "env",
        "set_env",
        "cwd",
        "set_cwd",
        "set_stdio",
        "user",
        "sweep",
    ]
    .into();
    let extra: Vec<&String> = offered
        .iter()
        .filter(|n| !allowed.contains(n.as_str()))
        .collect();
    assert!(extra.is_empty(), "doors to a Spec outside tests: {extra:?}");
    let setters: BTreeSet<String> = setters.into_iter().collect();
    assert_eq!(
        setters,
        ["bare", "for_user"].map(String::from).into(),
        "the sweep is set where the table does not drive it"
    );
}

#[test]
fn the_scan_of_the_spec_source_sees_each_way_to_open_it() {
    let base = "pub struct Spec { a: u8 } impl Spec { fn bare() -> Self { Self { sweep: None } } pub fn for_user() -> Self { let mut s = Self::bare(); s.sweep = None; s } }";
    assert_eq!(spec_surface(base).0, Vec::<String>::new());
    assert_eq!(spec_surface("pub struct Spec { pub a: u8 }").0, ["a"]);
    let flag = "pub struct Spec {} impl Spec { pub fn for_user(own: bool) -> Self { todo!() } }";
    assert_eq!(spec_surface(flag).1, ["for_user(bool)"]);
    let door = "pub struct Spec {} impl Spec { pub fn unswept(self) -> Self { self } }";
    assert_eq!(spec_surface(door).1, ["unswept"]);
    let gated = "pub struct Spec {} impl Spec { #[cfg(any(test, feature = \"stand-in\"))] pub fn unswept(self) -> Self { self } }";
    assert!(spec_surface(gated).1.is_empty());
    let sets = "pub struct Spec {} impl Spec { pub fn no_sweep(mut self) -> Self { self.sweep = None; self } }";
    assert_eq!(spec_surface(sets).2, ["no_sweep"]);
    let literal = "pub struct Spec {} impl Spec { fn other() -> Self { Self { sweep: None } } }";
    assert_eq!(spec_surface(literal).2, ["other"]);
}

/// A door that exists for tests is never used by the add-on's own source, so no spec in the
/// add-on is made without the sweep of its user.
#[test]
fn no_door_that_exists_for_tests_is_used_by_the_add_on() {
    let found = construction_sites(&TEST_DOORS);
    assert!(
        found.is_empty(),
        "shipping code uses a door to a Spec that is for tests: {found:?}"
    );
    let crates = Path::new("/c");
    let find =
        |source: &str| sites_in(Path::new("/c/x/src/f.rs"), source, crates, &TEST_DOORS).len();
    assert_eq!(find("fn f() { supervise::sweep_table_users(); }"), 1);
    assert_eq!(find("fn f() { supervise::use_warden(p); }"), 1);
    assert_eq!(find("fn f() { s.on_stand_in(7); }"), 1);
    assert_eq!(find("fn f() { s.in_place_of(p); }"), 1);
    assert_eq!(find("#[cfg(test)] fn f() { s.in_place_of(p); }"), 0);
}
