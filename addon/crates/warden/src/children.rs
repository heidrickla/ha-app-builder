//! The children the warden holds: started in a group of their own, held by pidfd, ended by
//! group, and counted under their user so the last one's end sweeps the user.

use std::io;
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};

use protocol::{Exit, TermSize};
use rustix::io::Errno;
use rustix::process::{
    Pid, PidfdFlags, Signal, WaitId, WaitIdOptions, WaitIdStatus, kill_process_group, pidfd_open,
    pidfd_send_signal, waitid,
};
use rustix::pty::{OpenptFlags, grantpt, ioctl_tiocgptpeer, openpt, unlockpt};

use crate::ledger;
use crate::sweep::{SWEEP_LIMIT, sweep_unlocked};

/// A started child. The pidfd names it for as long as the warden holds it; its group is
/// signalled only while it is unreaped, since a reaped leader's number may be given out again.
#[derive(Debug)]
pub(crate) struct Held {
    pidfd: OwnedFd,
    pid: u32,
    sweep: Option<u32>,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    exit: Option<Exit>,
    released: bool,
}

/// What a start gives back besides the child: the warden's ends of its pipes, or the
/// terminal's master side.
#[derive(Debug, Default)]
pub(crate) struct Ends {
    pub stdin: Option<OwnedFd>,
    pub stdout: Option<OwnedFd>,
    pub stderr: Option<OwnedFd>,
    pub master: Option<OwnedFd>,
}

/// One start, decided: the program (vetted at the start), what it gets, the user it runs as
/// and the user swept after it. `user` is `None` only where the warden changes no uid.
#[derive(Debug, Clone)]
pub(crate) struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: Option<PathBuf>,
    pub stdin: protocol::Stdio,
    pub stdout: protocol::Stdio,
    pub stderr: protocol::Stdio,
    pub user: Option<u32>,
    pub sweep: Option<u32>,
    pub terminal: Option<TermSize>,
}

fn exit_of(status: &WaitIdStatus) -> Exit {
    if let Some(code) = status.exit_status() {
        Exit::Code(code)
    } else {
        Exit::Signal {
            signal: status.terminating_signal().unwrap_or(9),
            core: status.dumped(),
        }
    }
}

pub(crate) fn pidfd_of(pid: u32) -> io::Result<OwnedFd> {
    let raw = Pid::from_raw(i32::try_from(pid).map_err(io::Error::other)?)
        .ok_or_else(|| io::Error::other("no pid"))?;
    Ok(pidfd_open(raw, PidfdFlags::empty())?)
}

impl Held {
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    /// Signals the child by its descriptor, which reaches it in whatever group it moved to,
    /// and every member still in its group. Never blocks for long.
    pub(crate) fn kill(&self) {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.exit.is_none() {
            let _ = pidfd_send_signal(&self.pidfd, Signal::KILL);
            if let Some(pgid) = i32::try_from(self.pid).ok().and_then(Pid::from_raw) {
                let _ = kill_process_group(pgid, Signal::KILL);
            }
        }
    }

    /// Waits until the child has exited, without reaping it.
    pub(crate) fn wait(&self) -> io::Result<Exit> {
        loop {
            if let Some(exit) = self
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .exit
            {
                return Ok(exit);
            }
            match waitid(
                WaitId::PidFd(self.pidfd.as_fd()),
                WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
            ) {
                Ok(Some(status)) => return Ok(exit_of(&status)),
                // Reaped by an end meanwhile: the state has the status now.
                Err(Errno::INTR | Errno::CHILD) | Ok(None) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Reaps the child, once; the status stays for later waits. The wait for the exit holds
    /// no lock, so a kill can always reach the child meanwhile.
    fn reap(&self) -> Exit {
        let _ = self.wait();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(exit) = state.exit {
            return exit;
        }
        let exit = loop {
            match waitid(
                WaitId::PidFd(self.pidfd.as_fd()),
                WaitIdOptions::EXITED | WaitIdOptions::NOHANG,
            ) {
                Ok(Some(status)) => break exit_of(&status),
                Err(Errno::INTR) => {}
                // Nothing left to reap; it is gone either way.
                Ok(None) | Err(_) => {
                    break Exit::Signal {
                        signal: 9,
                        core: false,
                    };
                }
            }
        };
        state.exit = Some(exit);
        exit
    }

    /// Ends the group, reaps the child and, if it was its user's last, sweeps the user. Each
    /// step happens once however often this is called.
    pub(crate) fn end(&self, exe: &Path) {
        self.kill();
        self.reap();
        let first = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            !std::mem::replace(&mut state.released, true)
        };
        if first && let Some(uid) = self.sweep {
            ledger::release(uid, || {
                let _ = sweep_unlocked(exe, uid, SWEEP_LIMIT);
            });
        }
    }
}

/// The program root may run: vetted when the warden is root, since root never runs a file a
/// lower user could have replaced.
pub(crate) fn vetted(program: &Path) -> io::Result<PathBuf> {
    if rustix::process::geteuid().is_root() {
        let trusted = rootfs::trusted_program(program)
            .map_err(|e| io::Error::other(format!("{}: {e}", program.display())))?;
        Ok(trusted.path().to_path_buf())
    } else {
        Ok(program.to_path_buf())
    }
}

/// Starts `launch`, counted under its swept user, and holds it by pidfd. `exe` is this
/// binary, which a program on a terminal starts through.
pub(crate) fn spawn(launch: &Launch, exe: &Path) -> io::Result<(Held, Ends)> {
    let program = vetted(&launch.program)?;
    match launch.terminal {
        Some(size) => spawn_pty(launch, &program, exe, size),
        None => spawn_plain(launch, &program),
    }
}

fn stdio(io: protocol::Stdio) -> Stdio {
    match io {
        protocol::Stdio::Piped => Stdio::piped(),
        protocol::Stdio::Null => Stdio::null(),
    }
}

fn held(pidfd: OwnedFd, pid: u32, sweep: Option<u32>) -> Held {
    Held {
        pidfd,
        pid,
        sweep,
        state: Mutex::new(State::default()),
    }
}

/// The parts every start shares: the environment and nothing else, the directory, the user.
/// The uid changes before the directory is entered, so the user must be able to reach it.
fn command(launch: &Launch, program: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .envs(launch.env.iter().map(|(k, v)| (k, v)))
        .current_dir(launch.cwd.as_deref().unwrap_or(Path::new("/")));
    if let Some(uid) = launch.user {
        command.uid(uid).gid(uid);
    }
    command
}

/// Runs `start` under the swept user's lock and holds what it started by pidfd. A child that
/// cannot be held is killed and reaped before this returns.
fn started(
    launch: &Launch,
    start: impl FnOnce() -> io::Result<std::process::Child>,
) -> io::Result<(std::process::Child, OwnedFd)> {
    ledger::launch(launch.sweep, || {
        let mut child =
            start().map_err(|e| io::Error::other(format!("{}: {e}", launch.program.display())))?;
        match pidfd_of(child.id()) {
            Ok(pidfd) => Ok((child, pidfd)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(e)
            }
        }
    })
}

fn spawn_plain(launch: &Launch, program: &Path) -> io::Result<(Held, Ends)> {
    let mut command = command(launch, program);
    command
        .args(&launch.args)
        .stdin(stdio(launch.stdin))
        .stdout(stdio(launch.stdout))
        .stderr(stdio(launch.stderr))
        .process_group(0);
    let (mut child, pidfd) = started(launch, || command.spawn())?;
    let ends = Ends {
        stdin: child.stdin.take().map(OwnedFd::from),
        stdout: child.stdout.take().map(OwnedFd::from),
        stderr: child.stderr.take().map(OwnedFd::from),
        master: None,
    };
    Ok((held(pidfd, child.id(), launch.sweep), ends))
}

/// A new terminal: the master side, and the slave opened from it. Both are close-on-exec from
/// the call that makes them, so no child started meanwhile on another thread inherits either.
///
/// # Errors
/// The system has no terminal to give, or refuses its size.
pub fn open_pty(size: TermSize) -> io::Result<(OwnedFd, OwnedFd)> {
    let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC;
    let master = openpt(flags)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let slave = ioctl_tiocgptpeer(&master, flags)?;
    rustix::termios::tcsetwinsize(
        &master,
        rustix::termios::Winsize {
            ws_row: size.rows,
            ws_col: size.cols,
            ws_xpixel: size.pixel_width,
            ws_ypixel: size.pixel_height,
        },
    )?;
    Ok((master, slave))
}

/// A program on a terminal. It starts as this binary's terminal helper (`ab-warden terminal`)
/// with the slave side as its three streams and the row's environment; the helper makes itself
/// a session leader with the terminal as its controlling one, so its group is its own, becomes
/// the row's user, enters the directory as that user and then becomes the vetted program in
/// place. The helper is the vetted warden binary, a fresh process of one thread.
fn spawn_pty(
    launch: &Launch,
    program: &Path,
    exe: &Path,
    size: TermSize,
) -> io::Result<(Held, Ends)> {
    let (master, slave) = open_pty(size)?;
    let user = launch
        .user
        .map_or_else(|| "-".to_owned(), |uid| uid.to_string());
    let cwd = launch.cwd.clone().unwrap_or_else(|| PathBuf::from("/"));
    let mut command = Command::new(exe);
    command
        .env_clear()
        .envs(launch.env.iter().map(|(k, v)| (k, v)))
        .current_dir("/")
        .arg("terminal")
        .arg(user)
        .arg(cwd)
        .arg(program)
        .args(&launch.args)
        .stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave));
    let (child, pidfd) = started(launch, || command.spawn())?;
    // The command held the slave's copies; they close with it here.
    drop(command);
    Ok((
        held(pidfd, child.id(), launch.sweep),
        Ends {
            master: Some(master),
            ..Ends::default()
        },
    ))
}

/// The terminal helper: `terminal USER DIR PROGRAM ARGS...`. It takes the terminal on standard
/// input as its controlling one in a new session, becomes `USER` (its groups, gid and uid, all
/// three of each; `-` keeps its own) when it is root, enters `DIR` as that user, and runs
/// `PROGRAM` in its place. It has one thread, so each change is the whole process's.
pub(crate) fn terminal(words: &[&str]) -> io::Error {
    let [user, dir, program, args @ ..] = words else {
        return io::Error::other("terminal takes a user, a directory and a program");
    };
    if let Err(e) = rustix::process::setsid() {
        return io::Error::other(format!("cannot start a session: {e}"));
    }
    if let Err(e) = rustix::process::ioctl_tiocsctty(std::io::stdin()) {
        return io::Error::other(format!("cannot take the terminal: {e}"));
    }
    if *user != "-" {
        let Ok(uid) = user.parse::<u32>() else {
            return io::Error::other(format!("{user:?} is not a uid"));
        };
        if uid == 0 {
            return io::Error::other("the terminal helper never runs a program as root");
        }
        let gid = rustix::process::Gid::from_raw(uid);
        let id = rustix::process::Uid::from_raw(uid);
        let dropped = rustix::thread::set_thread_groups(&[])
            .and_then(|()| rustix::thread::set_thread_res_gid(gid, gid, gid))
            .and_then(|()| rustix::thread::set_thread_res_uid(id, id, id));
        if let Err(e) = dropped {
            return io::Error::other(format!("cannot become uid {uid}: {e}"));
        }
    }
    if let Err(e) = std::env::set_current_dir(dir) {
        return io::Error::other(format!("cannot enter {dir}: {e}"));
    }
    Command::new(program).args(args).exec()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: TermSize = TermSize {
        rows: 30,
        cols: 100,
        pixel_width: 0,
        pixel_height: 0,
    };

    #[test]
    fn a_terminal_has_its_size_and_both_sides_are_close_on_exec() {
        let (master, slave) = open_pty(SIZE).unwrap();
        for fd in [&master, &slave] {
            let flags = rustix::io::fcntl_getfd(fd).unwrap();
            assert!(flags.contains(rustix::io::FdFlags::CLOEXEC));
        }
        let size = rustix::termios::tcgetwinsize(&slave).unwrap();
        assert_eq!((size.ws_row, size.ws_col), (30, 100));
        protocol::check_role(master.as_fd(), protocol::Role::PtyMaster, 0).unwrap();
    }
}
