//! ab-warden, the add-on's first process under Docker's init (architecture section 2,
//! "Processes").
//!
//! It is the only process that starts the add-on's children. It starts the builder with one
//! end of a `SOCK_SEQPACKET` socket pair as its standard input, and serves the builder's
//! requests on the other end ([`protocol`]): start a child in a group of its own, wait for it,
//! signal its group, end it, sweep a user. Children are held by pidfd and named by opaque
//! handles. Each lower user has one lock; a start and its count happen under it, and so do the
//! release of the user's last child and the sweep it causes, which a separately exec'd helper
//! does (`ab-warden sweep`). On SIGTERM it stops taking starts, gives the builder a moment to
//! stop, ends every child and sweeps the table's users; if the builder dies, it does the same
//! and exits with an error, so the add-on restarts.
//!
//! It makes places for the lower users (`MakePlace`): a directory under a root-owned parent,
//! given to the user, with a worker of its own that does every operation on it as that user.
//!
//! It starts in two steps ([`handoff`]): the first reads Home Assistant's token and execs the
//! second with it on a pipe and nowhere else, and the builder's options without it on another;
//! the second starts the HA broker (`ab-broker`) as its own user with the first pipe, and gives
//! the builder its channel to the broker ([`protocol::Op::Broker`]) and its options
//! ([`protocol::Op::Options`]). The builder is started with the table's environment keys only.
//!
//! It also runs as three helpers of its own: `ab-warden sweep`; `ab-warden terminal`, which a
//! program on a terminal starts through to take the terminal as its controlling one; and
//! `ab-warden place`, a place's worker, exec'd as the place's user. A
//! `stand-in` build, for tests only, adds `ab-warden run PROGRAM`, which starts a stand-in
//! builder, and `ab-warden serve`, which serves the process that started it on its standard
//! input.

// This crate is one of the places that start and end processes.
#![allow(clippy::disallowed_methods)]

mod broker;
mod caps;
mod children;
mod handoff;
mod ledger;
mod places;
pub mod rows;
mod serve;
mod sweep;
mod worker;

use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::task::Poll;
use std::time::Duration;

use protocol::Channel;
use rustix::process::{Signal, WaitId, WaitIdOptions, pidfd_send_signal, waitid};
use serve::{Policy, Stop, Warden};

pub use caps::{BOUND, BUILDER, KEEP};
pub use children::open_pty;
pub use serve::MAX_REQUESTS;
pub use sweep::{Report, helper};

/// How long the builder has to stop after SIGTERM before its group is killed.
const GRACE: Duration = Duration::from_secs(5);

fn fail(why: impl std::fmt::Display) -> ExitCode {
    eprintln!("ab-warden: {why}");
    ExitCode::FAILURE
}

/// The entry point of `ab-warden`.
#[must_use]
pub fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        // The first step of the add-on's start; it execs the second, `held`.
        [] => fail(handoff::first_step(&[])),
        #[cfg(feature = "stand-in")]
        ["run", ..] => fail(handoff::first_step(&words)),
        [handoff::HELD] => add_on(Path::new(programs::BUILDER), &[]),
        #[cfg(feature = "stand-in")]
        [handoff::HELD, "run", program, rest @ ..] => add_on(Path::new(program), rest),
        #[cfg(feature = "stand-in")]
        ["serve"] => private(),
        ["terminal", rest @ ..] => fail(children::terminal(rest)),
        ["place", rest @ ..] => worker::main(rest),
        ["sweep", uid, limit] => match (uid.parse::<u32>(), limit.parse::<u64>()) {
            (Ok(uid), Ok(limit)) => {
                let found = helper(uid, Duration::from_millis(limit));
                println!("{}", serde_json::to_string(&found).unwrap_or_default());
                ExitCode::SUCCESS
            }
            _ => fail("sweep takes a uid and a limit in milliseconds"),
        },
        ["--version"] => {
            let stand_in = if cfg!(feature = "stand-in") {
                " stand-in"
            } else {
                ""
            };
            println!("ab-warden {}{stand_in}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        _ => fail("usage: ab-warden [--version]"),
    }
}

/// This binary, vetted, for the sweep helper.
fn own_exe() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find this binary: {e}"))?;
    children::vetted(&exe).map_err(|e| e.to_string())
}

/// Waits for SIGTERM or SIGINT on a thread of its own. The handlers are installed before this
/// returns, so a signal that comes after it is never the default action.
fn on_signal(stop: mpsc::Sender<Stop>) -> Result<(), String> {
    use tokio::signal::unix::{SignalKind, signal};
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot set up the signal handling: {e}"))?;
    let (mut term, mut int) = runtime
        .block_on(async {
            Ok::<_, std::io::Error>((
                signal(SignalKind::terminate())?,
                signal(SignalKind::interrupt())?,
            ))
        })
        .map_err(|e| format!("cannot handle signals: {e}"))?;
    std::thread::spawn(move || {
        runtime.block_on(std::future::poll_fn(|cx| {
            if term.poll_recv(cx).is_ready() || int.poll_recv(cx).is_ready() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        }));
        let _ = stop.send(Stop::Signal);
    });
    Ok(())
}

fn serve_on_thread(warden: &std::sync::Arc<Warden>, stop: &mpsc::Sender<Stop>) {
    let warden = warden.clone();
    let stop = stop.clone();
    std::thread::spawn(move || warden.serve(&stop));
}

/// The pipes the first step left on the socket on standard input, taken off it: the broker's
/// handoff and the builder's options. The second step refuses to start without them, and with
/// any of the secrets' variables still set.
fn take_handoff() -> Result<(protocol::Handed, OwnedFd, OwnedFd), String> {
    if let Some(key) = [
        "SUPERVISOR_TOKEN",
        "SUPERVISOR_SOCKET",
        "HASSIO_TOKEN",
        "AB_HA_TOKEN",
    ]
    .into_iter()
    .find(|k| std::env::var_os(k).is_some())
    {
        return Err(format!(
            "{key} is set; ab-warden held is started by ab-warden alone"
        ));
    }
    let not = |e: &dyn std::fmt::Display| format!("the handoff is not the first step's: {e}");
    let chan = protocol::start::take_stdin()
        .and_then(Channel::new)
        .map_err(|e| not(&e))?;
    let (handed, fds) = chan.recv::<protocol::Handed>().map_err(|e| not(&e))?;
    let owner = rustix::process::geteuid().as_raw();
    let mut fds = fds.into_iter();
    let (Some(handoff), Some(options)) = (fds.next(), fds.next()) else {
        return Err(not(&"two pipes did not come"));
    };
    for fd in [&handoff, &options] {
        protocol::check_role(fd.as_fd(), protocol::Role::PipeRead, owner).map_err(|e| not(&e))?;
    }
    Ok((handed, handoff, options))
}

/// The builder's environment: the table's keys (`programs::BUILDER_ENV`) that `get` has, and
/// none whose value holds a secret.
fn builder_env(
    get: impl Fn(&str) -> Option<String>,
    secrets: &handoff::Secrets,
) -> Vec<(String, String)> {
    let stand_in: &[&str] = if cfg!(feature = "stand-in") {
        &["AB_STAND_IN_FIRST", "AB_REQUIRE_CHROMIUM", "AB_WARDEN"]
    } else {
        &[]
    };
    programs::BUILDER_ENV
        .iter()
        .chain(stand_in)
        .filter_map(|key| get(key).map(|v| ((*key).to_owned(), v)))
        .filter(|(_, v)| !secrets.in_any(std::iter::once(v.as_str())))
        .collect()
}

/// The add-on: start the HA broker and the builder, serve the builder, and end everything when
/// either of them or the container stops.
fn add_on(builder: &Path, args: &[&str]) -> ExitCode {
    // Before any thread: each thread has its own sets, and a new one copies its maker's.
    if let Err(why) = caps::check_and_drop() {
        return fail(why);
    }
    let (handed, handoff, options) = match take_handoff() {
        Ok(fds) => fds,
        Err(why) => return fail(why),
    };
    let (stop, stopped) = mpsc::channel();
    if let Err(why) = on_signal(stop.clone()) {
        return fail(why);
    }
    let exe = match own_exe() {
        Ok(exe) => exe,
        Err(why) => return fail(why),
    };
    let program = match children::vetted(builder) {
        Ok(program) => program,
        Err(e) => return fail(e),
    };
    let policy = Policy::add_on();
    let root = rustix::process::geteuid().is_root();
    // The broker holds the handoff from here; the warden's copy closes with the start.
    let broker = if let Some((uid, broker_program)) = policy.broker() {
        match broker::Broker::start(broker_program, root.then_some(uid), handoff, handed) {
            Ok(broker) => Some(std::sync::Arc::new(broker)),
            Err(e) => return fail(format!("the HA broker did not start: {e}")),
        }
    } else {
        drop(handoff);
        None
    };
    if let Some(broker) = &broker {
        let on_exit = stop.clone();
        if let Err(e) = broker.watch(move || {
            let _ = on_exit.send(Stop::Broker);
        }) {
            broker.end();
            return fail(format!("cannot watch the HA broker: {e}"));
        }
    }
    let ended = |why: String| {
        if let Some(broker) = &broker {
            broker.end();
        }
        fail(why)
    };
    let (chan, theirs) = match Channel::pair() {
        Ok(pair) => pair,
        Err(e) => return ended(format!("cannot make the builder's channel: {e}")),
    };
    let secrets = handoff::Secrets::held();
    let child = Command::new(&program)
        .args(args)
        .env_clear()
        .envs(builder_env(|k| std::env::var(k).ok(), &secrets))
        .stdin(Stdio::from(theirs))
        .process_group(0)
        .spawn();
    let pid = match child {
        Ok(child) => child.id(),
        Err(e) => return ended(format!("cannot start {}: {e}", program.display())),
    };
    let pidfd = match children::pidfd_of(pid) {
        Ok(fd) => fd,
        Err(e) => return ended(format!("cannot hold the builder: {e}")),
    };
    let warden = match Warden::new(chan, exe, policy.clone()) {
        Ok(warden) => warden,
        Err(e) => return ended(format!("cannot serve the builder: {e}")),
    };
    if let Some(broker) = &broker {
        warden.set_broker(broker.clone());
    }
    warden.set_options(options);
    serve_on_thread(&warden, &stop);
    let watch = match pidfd.try_clone() {
        Ok(fd) => fd,
        Err(e) => return ended(e.to_string()),
    };
    let on_exit = stop.clone();
    std::thread::spawn(move || {
        let _ = waitid(
            WaitId::PidFd(watch.as_fd()),
            WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
        );
        let _ = on_exit.send(Stop::Builder);
    });
    let reason = stopped.recv().unwrap_or(Stop::Closed);
    warden.stop_starting();
    if reason == Stop::Signal {
        // The builder ends its own work first; whatever is left goes below.
        let _ = pidfd_send_signal(&pidfd, Signal::TERM);
        let until = std::time::Instant::now() + GRACE;
        while let Some(left) = until.checked_duration_since(std::time::Instant::now()) {
            if matches!(stopped.recv_timeout(left), Ok(Stop::Builder) | Err(_)) {
                break;
            }
        }
    }
    end_builder(&pidfd, pid);
    if let Some(broker) = &broker {
        broker.end();
    }
    // The agent, Chromium, the broker, and the builder's own user once it has one.
    warden.end_all(&policy.table());
    if reason == Stop::Signal {
        ExitCode::SUCCESS
    } else {
        let who = if reason == Stop::Broker {
            "the HA broker"
        } else {
            "the builder"
        };
        eprintln!("ab-warden: {who} stopped ({reason:?}); the add-on stops with it");
        ExitCode::FAILURE
    }
}

/// Kills the builder's group if the builder is still there, then reaps it.
fn end_builder(pidfd: &OwnedFd, pid: u32) {
    let exited = waitid(
        WaitId::PidFd(pidfd.as_fd()),
        WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG,
    )
    .is_ok_and(|status| status.is_some());
    if !exited
        && let Some(pgid) = i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process_group(pgid, Signal::KILL);
    }
    let _ = waitid(WaitId::PidFd(pidfd.as_fd()), WaitIdOptions::EXITED);
}

/// Serves the process that started this one, on standard input, until it goes.
#[cfg(feature = "stand-in")]
fn private() -> ExitCode {
    let (stop, stopped) = mpsc::channel();
    if let Err(why) = on_signal(stop.clone()) {
        return fail(why);
    }
    let exe = match own_exe() {
        Ok(exe) => exe,
        Err(why) => return fail(why),
    };
    let chan = match take_stdin() {
        Ok(fd) => match Channel::new(fd) {
            Ok(chan) => chan,
            Err(e) => return fail(format!("standard input is not a channel: {e}")),
        },
        Err(e) => return fail(e),
    };
    let warden = match Warden::new(chan, exe, Policy::private()) {
        Ok(warden) => warden,
        Err(e) => return fail(format!("cannot serve: {e}")),
    };
    serve_on_thread(&warden, &stop);
    // The process it served has gone, and with it whoever read its errors: the end writes to
    // nothing, so neither it nor a sweep it starts holds that process's output open.
    if let Ok(Stop::Closed) = stopped.recv()
        && let Ok(null) = std::fs::OpenOptions::new().write(true).open("/dev/null")
    {
        let _ = rustix::stdio::dup2_stderr(&null);
    }
    // The users this warden started or swept, and no others: a test host has real ones.
    warden.end_all(&ledger::known_users());
    ExitCode::SUCCESS
}

/// Standard input as a close-on-exec descriptor, with `/dev/null` left in its place.
#[cfg(feature = "stand-in")]
fn take_stdin() -> std::io::Result<OwnedFd> {
    let fd = rustix::io::fcntl_dupfd_cloexec(std::io::stdin().as_fd(), 3)?;
    let null = std::fs::File::open("/dev/null")?;
    rustix::stdio::dup2_stdin(&null)?;
    Ok(fd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_builder_gets_the_tables_keys_only_and_none_holding_a_secret() {
        let secret = "0123456789abcdef0123456789abcdef".to_owned();
        let secrets = handoff::Secrets::of(std::slice::from_ref(&secret));
        let held = format!("Bearer {secret}");
        let env = |key: &str| match key {
            "PATH" => Some("/usr/bin:/bin".to_owned()),
            "AB_DATA" => Some("/data".to_owned()),
            "AB_PUBLIC_URL" => Some(held.clone()),
            "SUPERVISOR_TOKEN" | "AB_WARDEN_SECRETS" | "LD_PRELOAD" => Some("x".to_owned()),
            _ => None,
        };
        let keys: Vec<String> = builder_env(env, &secrets)
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(keys, ["PATH", "AB_DATA"]);
        assert!(!programs::BUILDER_ENV.iter().any(|k| {
            [
                "SUPERVISOR_TOKEN",
                "HASSIO_TOKEN",
                "AB_HA_TOKEN",
                "AB_HA_URL",
                handoff::SECRETS_KEY,
            ]
            .contains(k)
        }));
    }
}
