//! How the add-on's warden stops: on SIGTERM it stops taking starts, gives the builder its grace
//! period, ends every child and sweeps the table's users, and exits 0; when the builder dies it
//! does the same and exits 1, so the add-on restarts.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

mod support;

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use support::{alive, can_run, finish, first_stand_in, random_hex, rows, uid_of, warden};

/// The pids the planted builder wrote once its child had started: its own and the child's.
fn pids(dir: &Path, warden: &mut Child) -> (u32, u32) {
    let start = Instant::now();
    loop {
        if let Ok(text) = std::fs::read_to_string(dir.join("pids")) {
            let mut words = text.split_whitespace().map(|w| w.parse::<u32>().unwrap());
            return (words.next().unwrap(), words.next().unwrap());
        }
        assert!(
            warden.try_wait().unwrap().is_none(),
            "the warden stopped before the builder started its child"
        );
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the builder never started its child"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A process of a table user that no warden started: the stop's sweep must end it.
fn outsider(uid: u32) -> Child {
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
    let start = Instant::now();
    while uid_of(child.id()) != Some(uid) {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the outsider never became {uid}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    child
}

fn ended(mut child: Child) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        if child.try_wait().unwrap().is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

struct Run {
    code: Option<i32>,
    took: Duration,
    term_seen: bool,
    /// Which of the builder, its child, the HA broker and the outsider outlived the warden.
    survivors: Vec<&'static str>,
}

/// The HA broker the warden started: its child that runs as `broker`.
fn broker_of(warden: u32, broker: u32) -> Vec<u32> {
    std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| stat_of(*pid).is_some_and(|(_, parent, _)| parent == warden))
        .filter(|pid| uid_of(*pid) == Some(broker))
        .collect()
}

/// Waits up to `limit` for the warden to exit, then says whether `pid` outlived it and kills it
/// if so: a process left holding the warden's output fails the case instead of holding it up.
fn outlived(warden: &mut Child, pid: u32, limit: Duration) -> bool {
    let start = Instant::now();
    while warden.try_wait().unwrap().is_none() && start.elapsed() < limit {
        std::thread::sleep(Duration::from_millis(20));
    }
    let left = alive(pid);
    if left {
        let pid = rustix::process::Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
    left
}

/// Starts the warden with the planted builder in `mode`, sends it SIGTERM if `signal`, and
/// reports what was left. `block` offsets this case's stand-ins from the others'.
fn run(mode: &[&str], block: u32, signal: bool) -> Run {
    let base = first_stand_in() + 100 + block * 10;
    let (agent, chromium, builder, broker) = (base, base + 1, base + 2, base + 3);
    let dir = tempfile::tempdir().unwrap();
    let mut args: Vec<String> = vec![mode[0].to_owned(), dir.path().to_str().unwrap().to_owned()];
    args.extend(mode[1..].iter().map(|word| (*word).to_owned()));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let outside = outsider(chromium);
    let rows = rows();
    // The add-on's warden starts its HA broker, here one that stays when its
    // channel closes, so only the warden's end of it ends it.
    let mut child = warden(
        [agent, chromium, builder],
        &random_hex(),
        &args,
        &rows,
        false,
    )
    .env("AB_HA_URL", "http://127.0.0.1:9")
    .env("AB_HA_TOKEN", random_hex())
    .env("AB_DATA", dir.path())
    .env(
        "AB_WARDEN_TABLE",
        format!("{agent},{chromium},{builder},{broker}"),
    )
    .env("AB_WARDEN_BROKER_PROGRAM", &rows.lingering)
    .spawn()
    .unwrap();
    let (builder_pid, child_pid) = pids(dir.path(), &mut child);
    // The positive controls: the child runs as the agent, the broker as its own user, and the
    // outsider is alive.
    assert_eq!(
        uid_of(child_pid),
        Some(agent),
        "the child is not the agent's"
    );
    assert!(alive(builder_pid), "the builder is not running");
    let brokers = broker_of(child.id(), broker);
    assert_eq!(brokers.len(), 1, "the broker is not running as {broker}");
    let start = Instant::now();
    if signal {
        let pid = rustix::process::Pid::from_raw(i32::try_from(child.id()).unwrap()).unwrap();
        rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    } else {
        std::fs::write(dir.path().join("go"), "").unwrap();
    }
    let broker_left = outlived(&mut child, brokers[0], Duration::from_secs(20));
    let out = finish(child, Duration::from_secs(20));
    let took = start.elapsed();
    let mut survivors = Vec::new();
    if alive(builder_pid) {
        survivors.push("builder");
    }
    if alive(child_pid) {
        survivors.push("child");
    }
    if broker_left {
        survivors.push("broker");
    }
    if !ended(outside) {
        survivors.push("outsider");
    }
    Run {
        code: out.status.code(),
        took,
        term_seen: dir.path().join("term").exists(),
        survivors,
    }
}

#[test]
fn on_sigterm_the_builder_is_told_first_then_everything_ends_and_the_warden_exits_0() {
    if !can_run("the warden's stop test") {
        return;
    }
    let run = run(&["hold"], 0, true);
    assert!(run.term_seen, "the builder never saw SIGTERM");
    assert_eq!(run.code, Some(0));
    assert!(
        run.survivors.is_empty(),
        "outlived the warden: {:?}",
        run.survivors
    );
    assert!(
        run.took < Duration::from_secs(4),
        "a builder that stops at once was waited for: {:?}",
        run.took
    );
}

#[test]
fn a_builder_that_ignores_sigterm_is_killed_after_its_grace() {
    if !can_run("the warden's stop test") {
        return;
    }
    let run = run(&["hold", "stubborn"], 1, true);
    assert!(run.term_seen, "the builder never saw SIGTERM");
    assert_eq!(run.code, Some(0));
    assert!(
        run.took >= Duration::from_secs(4),
        "the grace was cut short: {:?}",
        run.took
    );
    assert!(
        run.survivors.is_empty(),
        "outlived the warden: {:?}",
        run.survivors
    );
}

#[test]
fn when_the_builder_dies_its_children_end_and_the_warden_exits_1() {
    if !can_run("the warden's stop test") {
        return;
    }
    let run = run(&["exit"], 2, false);
    assert_eq!(run.code, Some(1), "the add-on would not restart");
    assert!(
        run.survivors.is_empty(),
        "outlived the warden: {:?}",
        run.survivors
    );
}

/// The state letter, parent and start time of a process, from `/proc/<pid>/stat`.
fn stat_of(pid: u32) -> Option<(char, u32, u64)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    let state = fields.next()?.chars().next()?;
    let parent = fields.next()?.parse().ok()?;
    // Field 22, the start time, is the 20th after the name.
    let started = fields.nth(17)?.parse().ok()?;
    Some((state, parent, started))
}

/// How many entries `/proc` lists and how many of them are zombies.
fn proc_census() -> (usize, usize) {
    let (mut all, mut dead) = (0, 0);
    for entry in std::fs::read_dir("/proc").unwrap().flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        all += 1;
        if stat_of(pid).is_some_and(|(state, ..)| state == 'Z') {
            dead += 1;
        }
    }
    (all, dead)
}

/// The add-on runs under Docker's init (config.yaml leaves `init` at its default, on), which reaps every orphan.
/// Every stop and sweep reads `/proc`, so where nothing reaps, the dead of earlier tests pile up
/// there and each stop takes longer with them. This test leaves an orphan and needs it reaped.
#[test]
fn an_orphan_is_reaped_as_the_add_ons_init_reaps_one() {
    let out = Command::new("/bin/sh")
        .args(["-c", "/bin/true & echo $!"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "the shell failed: {out:?}");
    let pid: u32 = String::from_utf8(out.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let Some((_, _, started)) = stat_of(pid) else {
        return;
    };
    let start = Instant::now();
    // Gone, or the number given to a newer process: either way the orphan was reaped.
    while let Some((state, parent, again)) = stat_of(pid).filter(|s| s.2 == started) {
        if start.elapsed() > Duration::from_secs(5) {
            let init = std::fs::read("/proc/1/cmdline").unwrap_or_default();
            let (all, dead) = proc_census();
            panic!(
                "orphan {pid} (state {state}, started {again}) is unreaped after 5 s; its parent \
                 is {parent}; pid 1 is {:?}; /proc lists {all} processes, {dead} of them zombies. \
                 The add-on's init reaps orphans; run the tests under one (`tini -s --`).",
                String::from_utf8_lossy(&init).replace('\0', " ").trim()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Finding 3: a child that left its group for another is still ended, and its end answered;
/// the HA broker, which stays when its channel closes, ends with the warden.
#[test]
fn a_child_that_moves_to_another_group_is_still_ended() {
    if !can_run("the warden's stop test") {
        return;
    }
    let base = first_stand_in() + 140;
    let broker = base + 3;
    let dir = tempfile::tempdir().unwrap();
    let rows = rows();
    let args = ["regroup", dir.path().to_str().unwrap()];
    let mut child = warden(
        [base, base + 1, base + 2],
        &random_hex(),
        &args,
        &rows,
        false,
    )
    .env("AB_HA_URL", "http://127.0.0.1:9")
    .env("AB_HA_TOKEN", random_hex())
    .env("AB_DATA", dir.path())
    .env(
        "AB_WARDEN_TABLE",
        format!("{},{},{},{broker}", base, base + 1, base + 2),
    )
    .env("AB_WARDEN_BROKER_PROGRAM", &rows.lingering)
    .spawn()
    .unwrap();
    let start = Instant::now();
    // The control: the broker runs beside the builder, as its own user.
    let mut brokers = Vec::new();
    while !dir.path().join("result").exists() {
        assert!(
            child.try_wait().unwrap().is_none(),
            "the warden stopped before the builder said how the end went"
        );
        assert!(start.elapsed() < Duration::from_secs(30), "no result");
        if brokers.is_empty() {
            brokers = broker_of(child.id(), broker);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let result = std::fs::read_to_string(dir.path().join("result")).unwrap();
    if brokers.is_empty() {
        brokers = broker_of(child.id(), broker);
    }
    assert_eq!(brokers.len(), 1, "the broker is not running as {broker}");
    let pid = rustix::process::Pid::from_raw(i32::try_from(child.id()).unwrap()).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    let broker_left = outlived(&mut child, brokers[0], Duration::from_secs(20));
    let _ = finish(child, Duration::from_secs(20));
    assert!(result.starts_with("moved=true"), "the control: {result}");
    assert_eq!(result, "moved=true end=Done", "the end of the moved child");
    assert!(!broker_left, "the broker outlived the warden");
}

#[test]
fn the_second_step_refuses_a_start_with_a_secret_or_without_the_first_steps_pipe() {
    if !can_run("the warden's start test") {
        return;
    }
    let rows = rows();
    for (env, stdin, want) in [
        (
            Some("SUPERVISOR_TOKEN"),
            Stdio::null(),
            "SUPERVISOR_TOKEN is set",
        ),
        (Some("AB_HA_TOKEN"), Stdio::null(), "AB_HA_TOKEN is set"),
        (None, Stdio::null(), "not the first step's"),
    ] {
        let mut command = Command::new(support::WARDEN);
        command
            .args(["held", "run", support::PLANTED, "hold", "/nonexistent"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("AB_WARDEN_ROW_PROGRAM", &rows.program)
            .stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(key) = env {
            command.env(key, random_hex());
        }
        let out = finish(command.spawn().unwrap(), Duration::from_secs(10));
        let said = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{want}: {said}");
        assert!(said.contains(want), "{want}: it said {said}");
    }
}

#[test]
fn when_the_broker_dies_the_builder_and_its_children_end_and_the_warden_exits_1() {
    if !can_run("the warden's stop test") {
        return;
    }
    let base = first_stand_in() + 300;
    let (agent, chromium, builder, broker) = (base, base + 1, base + 2, base + 3);
    let dir = tempfile::tempdir().unwrap();
    let rows = rows();
    let mut child = warden(
        [agent, chromium, builder],
        &random_hex(),
        &["hold", dir.path().to_str().unwrap()],
        &rows,
        false,
    )
    .env("AB_HA_URL", "http://127.0.0.1:9")
    .env("AB_HA_TOKEN", random_hex())
    .env("AB_DATA", dir.path())
    .env(
        "AB_WARDEN_TABLE",
        format!("{agent},{chromium},{builder},{broker}"),
    )
    .env("AB_WARDEN_BROKER_PROGRAM", support::stand_in_broker(&rows))
    .spawn()
    .unwrap();
    let (builder_pid, child_pid) = pids(dir.path(), &mut child);
    // The control: the broker runs, as its own user, beside the builder.
    let brokers = broker_of(child.id(), broker);
    assert_eq!(brokers.len(), 1, "the broker is not running as {broker}");
    let pid = rustix::process::Pid::from_raw(i32::try_from(brokers[0]).unwrap()).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
    let out = finish(child, Duration::from_secs(20));
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(1),
        "the add-on would not restart: {said}"
    );
    assert!(said.contains("the HA broker stopped"), "{said}");
    assert!(!alive(builder_pid), "the builder outlived the broker");
    assert!(!alive(child_pid), "the builder's child outlived the broker");
}

/// A test that fails while it holds a user's lock leaves its private warden holding it: the
/// warden lets go when its channel closes, so its end sweeps that user and the warden exits.
#[test]
fn a_private_warden_left_holding_a_user_still_ends_when_its_channel_closes() {
    if !can_run("the private warden's end") {
        return;
    }
    let uid = first_stand_in() + 320;
    let (chan, theirs) = protocol::Channel::pair().unwrap();
    let warden = Command::new(support::WARDEN)
        .arg("serve")
        .env_clear()
        .stdin(Stdio::from(theirs))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let hold = protocol::Request {
        id: 1,
        op: protocol::Op::Hold { uid },
    };
    chan.send(&hold, &[]).unwrap();
    // The control: the warden holds the user.
    let (reply, _) = chan.recv::<protocol::Reply>().unwrap();
    assert!(
        matches!(reply.answer, protocol::Answer::Done),
        "{:?}",
        reply.answer
    );
    drop(chan);
    let out = finish(warden, Duration::from_secs(10));
    assert!(out.status.success(), "{:?}", out.status);
}
