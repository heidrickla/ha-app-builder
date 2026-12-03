//! Ending every process of a user. The warden runs it as a helper it execs for each sweep
//! (`ab-warden sweep <uid> <limit-ms>`): a fresh process with an empty environment and no
//! descriptor but its output, so no thread of the warden ever takes another user's
//! credentials and nothing of the warden is reachable from the user it becomes.

use std::io::{self, Read as _};
use std::os::fd::{AsFd as _, OwnedFd};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use protocol::{Sweep, owned_by, pids_of_uid};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::process::{Gid, Pid, PidfdFlags, Signal, Uid, pidfd_open, pidfd_send_signal};
use rustix::thread::{CapabilitySet, CapabilitySets, capabilities, set_capabilities};
use serde::{Deserialize, Serialize};

/// How long a sweep may take before it reports what it left; a caller's limit is cut to it.
pub(crate) const SWEEP_LIMIT: Duration = Duration::from_secs(5);

/// What the helper prints: the sweep, and the effective capabilities it held while it read
/// `/proc` and signalled, as their bits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub sweep: Sweep,
    pub scan_caps: u64,
}

/// Runs the helper for `uid` and reads what it found. The caller holds the user's lock. A
/// helper that cannot start or does not answer leaves the user's live processes in `left`.
pub(crate) fn sweep_unlocked(exe: &Path, uid: u32, limit: Duration) -> Sweep {
    if uid == 0 {
        return Sweep::of(0, Vec::new());
    }
    match run_helper(exe, uid, limit) {
        Ok(sweep) => {
            if !sweep.left.is_empty() {
                eprintln!(
                    "ab-warden: processes of uid {uid} outlived the sweep: {:?} and {} more",
                    sweep.left, sweep.more
                );
            }
            sweep
        }
        Err(e) => {
            eprintln!("ab-warden: the sweep of uid {uid} did not run: {e}");
            Sweep::of(0, pids_of_uid(uid))
        }
    }
}

/// The helper's arguments, with the limit cut to [`SWEEP_LIMIT`]: a caller's longer limit
/// would hold the user's lock as long.
fn helper_args(uid: u32, limit: Duration) -> (Duration, [String; 3]) {
    let limit = limit.min(SWEEP_LIMIT);
    let millis = u64::try_from(limit.as_millis()).unwrap_or(u64::MAX);
    (
        limit,
        ["sweep".to_owned(), uid.to_string(), millis.to_string()],
    )
}

fn run_helper(exe: &Path, uid: u32, limit: Duration) -> io::Result<Sweep> {
    let (limit, args) = helper_args(uid, limit);
    let mut child = Command::new(exe)
        .args(args)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let pidfd = pidfd_of(child.id())?;
    // The helper bounds itself; this bounds a helper that hangs anyway.
    let mut fds = [PollFd::new(&pidfd, PollFlags::IN)];
    let deadline = rustix::time::Timespec {
        tv_sec: i64::try_from((limit + Duration::from_secs(3)).as_secs()).unwrap_or(i64::MAX),
        tv_nsec: 0,
    };
    let ready = loop {
        match poll(&mut fds, Some(&deadline)) {
            Err(rustix::io::Errno::INTR) => {}
            other => break other?,
        }
    };
    if ready == 0 {
        let _ = pidfd_send_signal(&pidfd, Signal::KILL);
    }
    let mut out = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        // The report is a few kilobytes at most (`Sweep::of` bounds it); more is not one.
        stdout.take(1 << 16).read_to_end(&mut out)?;
    }
    let status = child.wait()?;
    if !status.success() {
        return Err(io::Error::other(format!("the helper ended with {status}")));
    }
    let report: Report = serde_json::from_slice(&out).map_err(io::Error::other)?;
    Ok(report.sweep)
}

fn pidfd_of(pid: u32) -> io::Result<OwnedFd> {
    let pid = Pid::from_raw(i32::try_from(pid).map_err(io::Error::other)?)
        .ok_or_else(|| io::Error::other("no pid"))?;
    Ok(pidfd_open(pid, PidfdFlags::empty())?)
}

/// Keeps only `kept` of this process's capabilities. It has one thread, so the change is the
/// whole process's.
fn keep_only(kept: CapabilitySet) -> io::Result<()> {
    let now = capabilities(None)?;
    set_capabilities(
        None,
        CapabilitySets {
            effective: now.effective & kept,
            permitted: now.permitted & kept,
            inheritable: CapabilitySet::empty(),
        },
    )?;
    Ok(())
}

/// The helper itself: ends every process of `uid` and reports what it found.
///
/// It first keeps only the capabilities that becoming the user takes (setuid, setgid) and the
/// one the slow route takes (kill). It becomes the user (groups, gid and uid; this process has
/// one thread, so the change is the whole process's), which clears the rest, and only then
/// reads `/proc`. It signals every process the user may signal (`kill(-1)`), which the kernel
/// does under the lock a fork needs to join the task list, so nothing escapes by forking as it
/// dies. It execs nothing after that, so a user at its process limit cannot stop it. Where it
/// may not become the user, it keeps kill alone, stops each process by pid descriptor, newest
/// first, and then kills them.
#[must_use]
pub fn helper(uid: u32, limit: Duration) -> Report {
    let start = Instant::now();
    if uid == 0 {
        // As root the same call would end every process on the host.
        return Report {
            sweep: Sweep::of(0, Vec::new()),
            scan_caps: effective_bits(),
        };
    }
    let _ = keep_only(CapabilitySet::SETUID | CapabilitySet::SETGID | CapabilitySet::KILL);
    let became = become_user(uid).is_ok();
    if !became {
        let _ = keep_only(CapabilitySet::KILL);
    }
    let scan_caps = effective_bits();
    // No scan decides whether to signal: a process that forks and exits keeps moving to new pids
    // ahead of a /proc walk, so a scan can find none while it runs.
    let mut seen = pids_of_uid(uid).len();
    let left = loop {
        if became {
            // ESRCH means the user has no process left to signal.
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(-1),
                nix::sys::signal::Signal::SIGKILL,
            );
        } else {
            seen += stop_then_kill(uid, start, limit);
        }
        // Whatever is still listed has not finished dying, or forked after the last signal.
        std::thread::sleep(Duration::from_millis(2));
        let left = pids_of_uid(uid);
        if left.is_empty() || start.elapsed() > limit {
            break left;
        }
    };
    Report {
        sweep: Sweep::of(seen, left),
        scan_caps,
    }
}

fn effective_bits() -> u64 {
    capabilities(None).map_or(u64::MAX, |sets| sets.effective.bits())
}

fn become_user(uid: u32) -> io::Result<()> {
    let gid = Gid::from_raw(uid);
    let id = Uid::from_raw(uid);
    rustix::thread::set_thread_groups(&[])?;
    rustix::thread::set_thread_res_gid(gid, gid, gid)?;
    rustix::thread::set_thread_res_uid(id, id, id)?;
    Ok(())
}

/// The slow route: stops what it finds, newest first (the newest is the one still forking),
/// holds each by descriptor and kills the lot once a round finds nothing new.
fn stop_then_kill(uid: u32, start: Instant, limit: Duration) -> usize {
    let mut held: Vec<(u32, OwnedFd)> = Vec::new();
    let mut seen = 0;
    loop {
        let mut fresh = 0;
        let mut pids = pids_of_uid(uid);
        pids.sort_unstable_by(|a, b| b.cmp(a));
        for pid in pids {
            if held.iter().any(|(h, _)| *h == pid) {
                continue;
            }
            let Ok(fd) = pidfd_of(pid) else {
                continue;
            };
            // The descriptor is held; only now is the owner read again, so a number reused
            // between the scan and the open is not stopped by mistake.
            if !owned_by(pid, uid) {
                continue;
            }
            let _ = pidfd_send_signal(fd.as_fd(), Signal::STOP);
            held.push((pid, fd));
            fresh += 1;
            seen += 1;
        }
        if fresh == 0 || start.elapsed() > limit {
            break;
        }
    }
    for (_, fd) in &held {
        let _ = pidfd_send_signal(fd, Signal::KILL);
    }
    seen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_caller_limit_on_a_sweep_is_cut_to_the_wardens() {
        let (limit, args) = helper_args(1001, Duration::from_secs(3_600));
        assert_eq!(limit, SWEEP_LIMIT);
        assert_eq!(args, ["sweep", "1001", "5000"]);
        let (limit, args) = helper_args(1001, Duration::from_millis(250));
        assert_eq!(limit, Duration::from_millis(250));
        assert_eq!(args[2], "250");
    }
}
