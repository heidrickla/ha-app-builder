//! Starting a child in a group of its own, through the warden.

use std::io;
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::time::Duration;

use protocol::{Answer, End, Exit, Handle, Op, Role, Spawned, check_role};
use tokio::io::AsyncReadExt as _;
use tokio::process::{ChildStderr, ChildStdin, ChildStdout};

use crate::conn::{self, Delivered};

/// The lower user a child runs as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct User {
    pub uid: u32,
    pub gid: u32,
}

/// What a standard stream of the child connects to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Io {
    Piped,
    Null,
}

impl From<Io> for protocol::Stdio {
    fn from(io: Io) -> Self {
        match io {
            Io::Piped => Self::Piped,
            Io::Null => Self::Null,
        }
    }
}

/// A process to start: nothing but the listed environment reaches it.
///
/// Every field is private. The program names its row of the warden's table
/// (`programs::STARTS`), and the warden takes the user, the sweep and the environment's fixed
/// values from the row; a program that is no row's is not started. The user and sweep a spec
/// carries follow from the programs table, through [`Spec::for_row`] or [`Spec::for_user`],
/// and no argument or setter changes them.
#[derive(Debug, Clone)]
pub struct Spec {
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<String>,
    pub(crate) env: Vec<(String, String)>,
    pub(crate) cwd: Option<PathBuf>,
    pub(crate) stdin: Io,
    pub(crate) stdout: Io,
    pub(crate) stderr: Io,
    pub(crate) user: Option<User>,
    pub(crate) sweep: Option<u32>,
    /// Tests only: a stand-in spec, sent as it is to a test's private warden.
    #[cfg(feature = "stand-in")]
    pub(crate) stand_in: bool,
}

/// Tests only: whether a spec for a user of the table (the agent's uid, Chromium's) is swept.
/// Off, so a test that runs as root on a shared host never ends the real processes of those uids.
#[cfg(any(test, feature = "stand-in"))]
static SWEEP_TABLE_USERS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Tests only: from now on the specs made for the table's users sweep them, as in the add-on.
/// For a test that runs as the real user on purpose, and for the one that checks the shape of
/// what the add-on makes.
#[cfg(any(test, feature = "stand-in"))]
pub fn sweep_table_users() {
    SWEEP_TABLE_USERS.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Whether the processes of a table user are ended with its last child. Only a root process can
/// signal another user's processes, and the add-on starts a lower user only as root, so in the
/// add-on this is always true and nothing sets it.
pub(crate) fn sweeps_table_users() -> bool {
    #[cfg(any(test, feature = "stand-in"))]
    if !SWEEP_TABLE_USERS.load(std::sync::atomic::Ordering::SeqCst) {
        return false;
    }
    rustix::process::geteuid().is_root()
}

impl Spec {
    fn bare(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            env: Vec::new(),
            cwd: None,
            user: None,
            sweep: None,
            stdin: Io::Piped,
            stdout: Io::Piped,
            stderr: Io::Piped,
            #[cfg(feature = "stand-in")]
            stand_in: false,
        }
    }

    /// A child of a row of the programs table: it runs as the row's user, and that user's
    /// processes are ended with its last child. It has piped standard streams and an empty
    /// environment.
    #[must_use]
    pub fn for_row(row: &programs::Program, program: impl Into<PathBuf>) -> Self {
        Self::for_user(row.user, program)
    }

    /// [`Spec::for_row`] for a caller that starts programs of one user, such as the agent
    /// runner. The builder's own user has no uid to start as or to sweep.
    #[must_use]
    pub fn for_user(user: programs::RunsAs, program: impl Into<PathBuf>) -> Self {
        let mut spec = Self::bare(program);
        if let Some(id) = user.id() {
            spec.user = Some(User { uid: id, gid: id });
            spec.sweep = sweeps_table_users().then_some(id);
        }
        spec
    }

    /// The program to start.
    #[must_use]
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// The program's arguments.
    #[must_use]
    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// Replaces the program's arguments.
    pub fn set_args(&mut self, args: Vec<String>) {
        self.args = args;
    }

    /// The whole environment the program gets.
    #[must_use]
    pub fn env(&self) -> &[(String, String)] {
        &self.env
    }

    /// Replaces the environment.
    pub fn set_env(&mut self, env: Vec<(String, String)>) {
        self.env = env;
    }

    /// The directory the program starts in; the warden's own when none.
    #[must_use]
    pub fn cwd(&self) -> Option<&Path> {
        self.cwd.as_deref()
    }

    /// Sets the directory the program starts in.
    pub fn set_cwd(&mut self, cwd: Option<PathBuf>) {
        self.cwd = cwd;
    }

    /// Connects the standard streams of the program.
    pub fn set_stdio(&mut self, stdin: Io, stdout: Io, stderr: Io) {
        (self.stdin, self.stdout, self.stderr) = (stdin, stdout, stderr);
    }

    /// The user the program is started as.
    #[must_use]
    pub fn user(&self) -> Option<User> {
        self.user
    }

    /// The uid whose processes are all ended when the last child that names it ends.
    #[must_use]
    pub fn sweep(&self) -> Option<u32> {
        self.sweep
    }

    /// A spec for tests that run as root: it starts `program` as `uid` and sweeps `uid`, a
    /// stand-in the table does not know. Off by default; the tests of the add-on turn it on.
    #[cfg(any(test, feature = "stand-in"))]
    #[must_use]
    pub fn for_stand_in(program: impl Into<PathBuf>, uid: u32) -> Self {
        let mut spec = Self::bare(program);
        spec.user = Some(User { uid, gid: uid });
        spec.sweep = Some(uid);
        spec.mark_stand_in();
        spec
    }

    #[cfg(any(test, feature = "stand-in"))]
    fn mark_stand_in(&mut self) {
        #[cfg(feature = "stand-in")]
        {
            self.stand_in = true;
        }
    }

    /// The spec with the uid it starts and sweeps replaced by a stand-in's, wherever it has
    /// one: the shape the table gave it is kept.
    #[cfg(any(test, feature = "stand-in"))]
    #[must_use]
    pub fn on_stand_in(mut self, uid: u32) -> Self {
        self.user = self.user.map(|_| User { uid, gid: uid });
        self.sweep = self.sweep.map(|_| uid);
        self.mark_stand_in();
        self
    }

    /// The spec with another program in place of the one the table names, for a test that
    /// stands in for it.
    #[cfg(any(test, feature = "stand-in"))]
    #[must_use]
    pub fn in_place_of(mut self, program: impl Into<PathBuf>) -> Self {
        self.program = program.into();
        self.mark_stand_in();
        self
    }
}

/// A started child, with what it said back and the ends the warden made: each descriptor has
/// been checked against the role its place in the answer gives it.
pub(crate) struct Started {
    pub handle: Handle,
    pub pid: u32,
    pub stdin: Option<OwnedFd>,
    pub stdout: Option<OwnedFd>,
    pub stderr: Option<OwnedFd>,
    pub master: Option<OwnedFd>,
}

/// Reads the answer to a start. A start that fails after the child exists ends the child.
pub(crate) fn started(program: &Path, delivered: Delivered) -> io::Result<Started> {
    let (answer, fds) = delivered;
    let spawned: Spawned = match answer {
        Answer::Spawned(spawned) => spawned,
        Answer::Refused(why) => return Err(error(program, why)),
        other => return Err(error(program, format!("the warden answered {other:?}"))),
    };
    let owner = conn::conn()?.owner;
    let checked = (|| {
        let mut out = Started {
            handle: spawned.handle,
            pid: spawned.pid,
            stdin: None,
            stdout: None,
            stderr: None,
            master: None,
        };
        // The channel checked the count; each kind comes at most once, in order.
        if !spawned.ends.is_sorted_by(|a, b| a < b) {
            return Err("the descriptors are not in order or one comes twice".to_owned());
        }
        for (end, fd) in spawned.ends.iter().zip(fds) {
            let (role, slot) = match end {
                End::Stdin => (Role::PipeWrite, &mut out.stdin),
                End::Stdout => (Role::PipeRead, &mut out.stdout),
                End::Stderr => (Role::PipeRead, &mut out.stderr),
                End::Master => (Role::PtyMaster, &mut out.master),
            };
            check_role(fd.as_fd(), role, owner)?;
            *slot = Some(fd);
        }
        Ok(out)
    })();
    checked.map_err(|why| {
        conn::let_go(spawned.handle);
        error(program, format!("the warden's answer was refused: {why}"))
    })
}

pub(crate) fn status_of(exit: Exit) -> ExitStatus {
    ExitStatus::from_raw(match exit {
        Exit::Code(code) => (code & 0xff) << 8,
        Exit::Signal { signal, core } => (signal & 0x7f) | if core { 0x80 } else { 0 },
    })
}

/// A running child. Its group holds it and everything it starts; the warden holds the group.
#[derive(Debug)]
pub struct Child {
    handle: Option<Handle>,
    pid: u32,
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
}

impl Child {
    /// The child's pid, for display.
    #[must_use]
    pub fn id(&self) -> Option<u32> {
        Some(self.pid)
    }

    /// # Errors
    /// The wait failed.
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        let handle = self
            .handle
            .ok_or_else(|| io::Error::other("the child was ended"))?;
        match conn::request(Op::Wait(handle)).await?.0 {
            Answer::Exited(exit) => Ok(status_of(exit)),
            Answer::Refused(why) => Err(io::Error::other(why)),
            other => Err(io::Error::other(format!("the warden answered {other:?}"))),
        }
    }

    /// Ends every process of the group now. The child still has to be waited for.
    pub fn kill_group(&self) {
        if let Some(handle) = self.handle {
            crate::conn::Killer(handle).kill();
        }
    }

    /// Ends the group, reaps the child and, if it was its user's last, sweeps the user.
    pub async fn end(mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = conn::request(Op::End(handle)).await;
        }
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            conn::let_go(handle);
        }
    }
}

fn error(program: &Path, why: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{}: {why}", program.display()))
}

/// Starts `spec` in a new process group.
///
/// The warden starts the program's row of its table, as the row's user, and vets the program
/// when it is root (see [`rootfs::trusted_program`]): root never runs a file a lower user could
/// have replaced. The start waits for the lock of a swept user,
/// which a sweep holds; the task only waits for the answer.
///
/// # Errors
/// The program is no row's, is not safe to run as root, or cannot be started.
pub async fn spawn(spec: &Spec) -> io::Result<Child> {
    let delivered = conn::request(crate::request::op_for(spec, None)?)
        .await
        .map_err(|e| error(&spec.program, e))?;
    let started = started(&spec.program, delivered)?;
    let mut child = Child {
        handle: Some(started.handle),
        pid: started.pid,
        stdin: None,
        stdout: None,
        stderr: None,
    };
    child.stdin = started
        .stdin
        .map(|fd| ChildStdin::from_std(std::process::ChildStdin::from(fd)))
        .transpose()?;
    child.stdout = started
        .stdout
        .map(|fd| ChildStdout::from_std(std::process::ChildStdout::from(fd)))
        .transpose()?;
    child.stderr = started
        .stderr
        .map(|fd| ChildStderr::from_std(std::process::ChildStderr::from(fd)))
        .transpose()?;
    Ok(child)
}

/// What a short command wrote.
#[derive(Debug)]
pub struct Output {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
}

/// Runs `spec` with its input closed and returns its exit code and standard output. The group
/// is ended when the command finishes or `limit` passes.
///
/// # Errors
/// The command cannot be started or does not finish within `limit`.
pub async fn output(spec: &Spec, limit: Duration) -> io::Result<Output> {
    let mut spec = spec.clone();
    spec.stdin = Io::Null;
    spec.stdout = Io::Piped;
    spec.stderr = Io::Null;
    let mut child = spawn(&spec).await?;
    let mut stdout = child.stdout.take();
    let work = async {
        let mut bytes = Vec::new();
        if let Some(out) = stdout.as_mut() {
            out.read_to_end(&mut bytes).await?;
        }
        let status = child.wait().await?;
        Ok::<_, io::Error>(Output {
            code: status.code(),
            stdout: bytes,
        })
    };
    let result = tokio::time::timeout(limit, work).await;
    child.end().await;
    result.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the command took too long"))?
}
