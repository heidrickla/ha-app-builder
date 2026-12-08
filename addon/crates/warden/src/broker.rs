//! The start and end of the HA broker. The warden execs it as its own user with no capability
//! and an empty environment, the broker's end of its channel to the builder on standard input
//! and the handoff pipe on standard output. It holds the builder's end until the broker says it
//! is ready, then gives it to the builder once ([`protocol::Op::Broker`]).

use std::io;
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use protocol::{Channel, Handed, Piece, supervisor};
use rustix::event::{PollFd, PollFlags, poll};
use rustix::process::{Signal, WaitId, WaitIdOptions, pidfd_send_signal, waitid};

use crate::children;

/// How long the broker has to say it is ready.
const READY_WITHIN: Duration = Duration::from_secs(30);

/// How long the broker has to stop after SIGTERM before its group is killed.
const GRACE: Duration = Duration::from_secs(2);

/// A started broker: held by pidfd, with the builder's end of its channel until it is given.
pub(crate) struct Broker {
    pub(crate) pidfd: OwnedFd,
    pub(crate) pid: u32,
    builders_end: Mutex<Option<OwnedFd>>,
}

/// Whether `fd` becomes readable within `limit`.
fn readable(fd: &OwnedFd, limit: Duration) -> io::Result<bool> {
    let mut fds = [PollFd::new(fd, PollFlags::IN)];
    let timeout = rustix::event::Timespec::try_from(limit).map_err(io::Error::other)?;
    loop {
        match poll(&mut fds, Some(&timeout)) {
            Ok(n) => return Ok(n > 0),
            Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
    }
}

impl Broker {
    /// Starts `program` as `user` (when the warden is root) with `handoff` as its standard
    /// output, and waits until it says it is ready.
    pub(crate) fn start(
        program: &Path,
        user: Option<u32>,
        handoff: OwnedFd,
        handed: Handed,
    ) -> io::Result<Self> {
        let program = children::vetted(program)?;
        let (chan, theirs) = Channel::pair()?;
        let mut command = Command::new(&program);
        command
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::from(theirs))
            .stdout(Stdio::from(handoff))
            .process_group(0);
        if let Some(uid) = user {
            command.uid(uid).gid(uid);
        }
        let child = command.spawn();
        // The warden's copies of the pipe and of the broker's end close here.
        drop(command);
        let child = child
            .map_err(|e| io::Error::other(format!("cannot start {}: {e}", program.display())))?;
        let pid = child.id();
        let pidfd = children::pidfd_of(pid)?;
        let broker = Self {
            pidfd,
            pid,
            builders_end: Mutex::new(None),
        };
        let start = if handed.supervisor_socket {
            Self::offer_supervisor(&chan)
        } else {
            Ok(())
        };
        if let Err(e) = start.and_then(|()| Self::ready(&chan)) {
            broker.end();
            return Err(e);
        }
        let fd = OwnedFd::from(chan);
        *broker
            .builders_end
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(fd);
        Ok(broker)
    }

    fn offer_supervisor(broker: &Channel) -> io::Result<()> {
        let (warden, broker_end) = Channel::pair()?;
        std::thread::Builder::new()
            .name("supervisor-dial".to_owned())
            .spawn(move || {
                if let Err(e) = supervisor::serve(&warden, supervisor::PATH) {
                    eprintln!("ab-warden: Supervisor connection channel: {e}");
                }
            })?;
        broker.send(&supervisor::Offer, &[broker_end.as_fd()])
    }

    /// The broker's first piece, which says it read its handoff and serves.
    fn ready(chan: &Channel) -> io::Result<()> {
        let fd = chan.as_fd().try_clone_to_owned()?;
        if !readable(&fd, READY_WITHIN)? {
            return Err(io::Error::other(format!(
                "the HA broker did not say it was ready within {READY_WITHIN:?}"
            )));
        }
        match chan.recv::<Piece>() {
            Ok((piece, _)) if piece.id == 0 && piece.last && piece.data.is_empty() => Ok(()),
            Ok((piece, _)) => Err(io::Error::other(format!(
                "the HA broker began with piece {} of message {}",
                piece.seq, piece.id
            ))),
            Err(e) => Err(io::Error::other(format!(
                "the HA broker did not start: {e}"
            ))),
        }
    }

    /// The builder's end of the channel, once.
    pub(crate) fn give(&self) -> Option<OwnedFd> {
        self.builders_end
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Waits on a thread of its own until the broker exits, without reaping it, then calls
    /// `exited`.
    pub(crate) fn watch(&self, exited: impl FnOnce() + Send + 'static) -> io::Result<()> {
        let watch = self.pidfd.try_clone()?;
        std::thread::Builder::new()
            .name("broker-exit".to_owned())
            .spawn(move || {
                let _ = waitid(
                    WaitId::PidFd(watch.as_fd()),
                    WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
                );
                exited();
            })?;
        Ok(())
    }

    /// Ends the broker: its channel's last end closes, SIGTERM, then its group is killed if it
    /// is still there, and it is reaped.
    pub(crate) fn end(&self) {
        drop(self.give());
        let _ = pidfd_send_signal(&self.pidfd, Signal::TERM);
        let gone = readable(&self.pidfd, GRACE).unwrap_or(false);
        if !gone
            && let Some(pgid) = i32::try_from(self.pid)
                .ok()
                .and_then(rustix::process::Pid::from_raw)
        {
            let _ = pidfd_send_signal(&self.pidfd, Signal::KILL);
            let _ = rustix::process::kill_process_group(pgid, Signal::KILL);
        }
        let _ = waitid(WaitId::PidFd(self.pidfd.as_fd()), WaitIdOptions::EXITED);
    }
}
