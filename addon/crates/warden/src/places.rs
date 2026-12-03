//! Places: directories the warden makes for a lower user under a root-owned parent, and the
//! worker of each, which runs as that user and does every operation on the place.
//!
//! The warden makes a random name with `mkdirat` in the open parent, opens it with
//! `O_NOFOLLOW`, gives that descriptor to the user (`fchown`, then `fchmod`) and starts the
//! place's worker: this binary, exec'd as the user (`ab-warden place`), with the channel as its
//! standard input and the place's descriptor as its standard output, and nothing else. No
//! thread of the warden takes the user's credentials. A place counts as a child of its user,
//! so the user is not swept while it lives; dropping it empties it through a worker, ends the
//! worker, takes it out of the count and removes the empty directory from the parent.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io;
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use protocol::frames::{Frame, Outcome, read_frame};
use protocol::{Channel, RecvError, Taken, Task, TreeOp, Writer, plain_rel};
use rustix::fs::{AtFlags, Mode, OFlags};
use rustix::io::Errno;
use rustix::process::{Signal, WaitId, WaitIdOptions, pidfd_send_signal, waitid};

use crate::children::pidfd_of;
use crate::ledger;
use crate::sweep::{SWEEP_LIMIT, sweep_unlocked};

/// How long a worker has to take a task.
const TAKE_LIMIT: Duration = Duration::from_secs(30);

/// How long the emptying of a dropped place may take.
const CLEAR_LIMIT: Duration = Duration::from_secs(120);

/// What a place is made of, decided: the parent, the user it is for and the user counted and
/// swept for it, its mode and how its name starts.
#[derive(Debug, Clone)]
pub(crate) struct Plan {
    pub parent: PathBuf,
    pub user: u32,
    pub sweep: Option<u32>,
    pub mode: u32,
    pub prefix: String,
}

/// A place the warden holds.
#[derive(Debug)]
pub(crate) struct Place {
    user: u32,
    sweep: Option<u32>,
    parent: OwnedFd,
    name: String,
    path: PathBuf,
    dir: OwnedFd,
    dev: u64,
    ino: u64,
    worker: Mutex<Option<Arc<Worker>>>,
}

/// A running worker: held by pidfd, sent tasks by its writer, answered on its reader thread.
#[derive(Debug)]
struct Worker {
    pidfd: OwnedFd,
    pid: u32,
    writer: Writer,
    next: AtomicU64,
    pending: Mutex<HashMap<u64, mpsc::Sender<Option<String>>>>,
    gone: AtomicBool,
}

impl Worker {
    /// Ends the worker and reaps it; once, however often it is called.
    fn end(&self) {
        let _ = pidfd_send_signal(&self.pidfd, Signal::KILL);
        let _ = waitid(WaitId::PidFd(self.pidfd.as_fd()), WaitIdOptions::EXITED);
        self.gone.store(true, Ordering::SeqCst);
    }

    /// Sends `task` with the worker's ends of its pipes and waits until the worker took it.
    /// `Err` means the worker is gone; `Ok(Some(why))` that it refused.
    fn ask(&self, op: TreeOp, fds: Vec<OwnedFd>) -> Result<Option<String>, String> {
        if self.gone.load(Ordering::SeqCst) {
            return Err("the worker is gone".to_owned());
        }
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, tx);
        let input = op.takes_input();
        if let Err(e) = self.writer.send(&Task { id, op, input }, fds) {
            self.pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
            return Err(format!("the task could not be sent: {e}"));
        }
        match rx.recv_timeout(TAKE_LIMIT) {
            Ok(answer) => Ok(answer),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(format!(
                "the worker did not take the task within {TAKE_LIMIT:?}"
            )),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("the worker is gone".to_owned()),
        }
    }
}

fn random_name(prefix: &str) -> io::Result<String> {
    let mut bytes = [0_u8; 6];
    rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::empty())?;
    let mut name = prefix.to_owned();
    for b in bytes {
        let _ = write!(name, "{b:02x}");
    }
    Ok(name)
}

fn dir_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

/// The device and inode of a `stat`; their types differ between the two architectures.
#[allow(clippy::useless_conversion)]
fn identity(stat: &rustix::fs::Stat) -> (u64, u64) {
    (u64::from(stat.st_dev), u64::from(stat.st_ino))
}

/// The parent, open: a directory that it and every directory above it are root's (or this
/// process's) and closed to group and others, so no lower user can add, move or swap a name in
/// it. Checked on the descriptor that is kept.
fn open_parent(parent: &Path) -> io::Result<(OwnedFd, PathBuf)> {
    let tree = rootfs::Tree::open(parent)?;
    let meta = tree.meta()?;
    let fd = rustix::fs::open(tree.path(), dir_flags(), Mode::empty())?;
    let stat = rustix::fs::fstat(&fd)?;
    check_parent(
        parent,
        identity(&stat),
        (meta.dev, meta.ino),
        stat.st_uid,
        stat.st_mode,
    )?;
    Ok((fd, tree.path().to_path_buf()))
}

/// The kept descriptor of a parent is the directory its path was checked as, and that
/// directory is root's and closed to group and others.
fn check_parent(
    parent: &Path,
    held: (u64, u64),
    checked: (u64, u64),
    uid: u32,
    mode: u32,
) -> io::Result<()> {
    if held != checked {
        return Err(io::Error::other(format!(
            "{} changed while it was opened",
            parent.display()
        )));
    }
    if !rootfs::is_trusted_owner(uid) || mode & 0o022 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} must belong to root and not be writable by group or others",
                parent.display()
            ),
        ));
    }
    Ok(())
}

/// Who a place may be made for: never root, and by a warden that is not root, only for itself.
fn may_make(me: u32, user: u32) -> io::Result<()> {
    if user == 0 {
        return Err(io::Error::other("a place never belongs to root"));
    }
    if me != 0 && user != me {
        return Err(io::Error::other(format!(
            "a warden of uid {me} makes places for itself only, not for uid {user}"
        )));
    }
    Ok(())
}

impl Place {
    /// Makes the place `plan` says and starts its worker. On failure nothing is left behind.
    pub(crate) fn make(plan: &Plan, exe: &Path) -> io::Result<Self> {
        let me = rustix::process::geteuid();
        may_make(me.as_raw(), plan.user)?;
        let (parent, parent_path) = open_parent(&plan.parent)?;
        let mut name = None;
        for _ in 0..16 {
            let candidate = random_name(&plan.prefix)?;
            match rustix::fs::mkdirat(&parent, candidate.as_str(), Mode::from_raw_mode(0o700)) {
                Ok(()) => {
                    name = Some(candidate);
                    break;
                }
                Err(Errno::EXIST) => {}
                Err(e) => return Err(e.into()),
            }
        }
        let name = name.ok_or_else(|| io::Error::other("no free name for a place"))?;
        let made = (|| {
            let dir = rustix::fs::openat(&parent, name.as_str(), dir_flags(), Mode::empty())?;
            let stat = rustix::fs::fstat(&dir)?;
            // The mode while it is still the warden's: the warden keeps no CAP_FOWNER.
            rustix::fs::fchmod(&dir, Mode::from_raw_mode(plan.mode))?;
            if me.is_root() {
                rustix::fs::fchown(
                    &dir,
                    Some(rustix::fs::Uid::from_raw(plan.user)),
                    Some(rustix::fs::Gid::from_raw(plan.user)),
                )?;
            }
            let (dev, ino) = identity(&stat);
            Ok::<_, io::Error>((dir, dev, ino, parent_path.join(&name)))
        })();
        let (dir, dev, ino, path) = match made {
            Ok(made) => made,
            Err(e) => {
                let _ = rustix::fs::unlinkat(&parent, name.as_str(), AtFlags::REMOVEDIR);
                return Err(e);
            }
        };
        let place = Self {
            user: plan.user,
            sweep: plan.sweep,
            parent,
            name,
            path,
            dir,
            dev,
            ino,
            worker: Mutex::new(None),
        };
        match place.start_worker(exe) {
            Ok(worker) => {
                *place.worker.lock().unwrap_or_else(PoisonError::into_inner) = Some(worker);
                Ok(place)
            }
            Err(e) => {
                let _ =
                    rustix::fs::unlinkat(&place.parent, place.name.as_str(), AtFlags::REMOVEDIR);
                Err(e)
            }
        }
    }

    pub(crate) fn user(&self) -> u32 {
        self.user
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn pid(&self) -> u32 {
        self.worker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map_or(0, |w| w.pid)
    }

    /// Execs the worker as the place's user: through `/proc/self/exe` when the warden is root,
    /// so the user needs no way to the binary's directory, only the place's descriptor.
    fn start_worker(&self, exe: &Path) -> io::Result<Arc<Worker>> {
        let (chan, theirs) = Channel::pair()?;
        let root = rustix::process::geteuid().is_root();
        let program = if root {
            Path::new("/proc/self/exe")
        } else {
            exe
        };
        let mut command = Command::new(program);
        command
            .arg("place")
            .arg(self.user.to_string())
            .arg(self.dev.to_string())
            .arg(self.ino.to_string())
            .arg(&self.path)
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::from(theirs))
            .stdout(Stdio::from(self.dir.try_clone()?))
            .stderr(Stdio::null())
            .process_group(0);
        if root {
            command.uid(self.user).gid(self.user);
        }
        let mut child = command
            .spawn()
            .map_err(|e| io::Error::other(format!("the place's worker did not start: {e}")))?;
        let pid = child.id();
        let pidfd = match pidfd_of(pid) {
            Ok(fd) => fd,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        drop(command);
        let worker = Arc::new(Worker {
            pidfd,
            pid,
            writer: chan.writer()?,
            next: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            gone: AtomicBool::new(false),
        });
        let reading = worker.clone();
        std::thread::Builder::new()
            .name("place-worker".to_owned())
            .spawn(move || read_taken(&chan, &reading))?;
        Ok(worker)
    }

    /// The live worker, or a new one in place of one that is gone. A new one starts under its
    /// user's lock, so a sweep that is running ends before it starts.
    fn worker(&self, exe: &Path) -> io::Result<Arc<Worker>> {
        let mut held = self.worker.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(worker) = held.as_ref()
            && !worker.gone.load(Ordering::SeqCst)
        {
            return Ok(worker.clone());
        }
        if let Some(old) = held.take() {
            old.end();
        }
        let worker = match self.sweep {
            Some(uid) => ledger::with_user(uid, |_| self.start_worker(exe))?,
            None => self.start_worker(exe)?,
        };
        *held = Some(worker.clone());
        Ok(worker)
    }

    /// Starts a worker for a place that has none; the caller holds the user's lock.
    fn restart_unlocked(&self, exe: &Path) -> io::Result<()> {
        let worker = self.start_worker(exe)?;
        *self.worker.lock().unwrap_or_else(PoisonError::into_inner) = Some(worker);
        Ok(())
    }

    /// Hands `op` to the worker. The warden checks the path first; the worker checks it again.
    /// The answer is the caller's ends of the pipes: the result's read end and, for a write,
    /// the input's write end.
    pub(crate) fn task(&self, exe: &Path, op: &TreeOp) -> Result<Vec<OwnedFd>, String> {
        if let Some(rel) = op.rel() {
            plain_rel(rel)?;
        }
        if matches!(op, TreeOp::Clear) {
            return Err("only the warden empties a place".to_owned());
        }
        self.hand(exe, op)
    }

    fn hand(&self, exe: &Path, op: &TreeOp) -> Result<Vec<OwnedFd>, String> {
        let mut last = String::new();
        // A worker that is gone (a sweep of its user ends it) is started again, once.
        for _ in 0..2 {
            let pipe = || {
                rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)
                    .map_err(|e| format!("no pipe: {e}"))
            };
            let (out_r, out_w) = pipe()?;
            let mut theirs = vec![out_w];
            let mut ours = vec![out_r];
            if op.takes_input() {
                let (in_r, in_w) = pipe()?;
                theirs.push(in_r);
                ours.push(in_w);
            }
            let worker = self
                .worker(exe)
                .map_err(|e| format!("the place has no worker: {e}"))?;
            match worker.ask(op.clone(), theirs) {
                Ok(None) => return Ok(ours),
                Ok(Some(why)) => return Err(format!("the place's worker refused: {why}")),
                Err(why) => {
                    worker.end();
                    last = why;
                }
            }
        }
        Err(format!("the place's worker failed: {last}"))
    }

    /// Empties the place through a worker and reads how that went.
    fn clear(&self, exe: &Path) -> Result<(), String> {
        let ours = self.hand(exe, &TreeOp::Clear)?;
        let out = ours
            .into_iter()
            .next()
            .ok_or_else(|| "no result pipe".to_owned())?;
        let mut ready = [rustix::event::PollFd::new(
            &out,
            rustix::event::PollFlags::IN,
        )];
        let limit = rustix::time::Timespec {
            tv_sec: i64::try_from(CLEAR_LIMIT.as_secs()).unwrap_or(120),
            tv_nsec: 0,
        };
        loop {
            match rustix::event::poll(&mut ready, Some(&limit)) {
                Err(Errno::INTR) => {}
                Ok(0) => return Err(format!("the place was not emptied within {CLEAR_LIMIT:?}")),
                Ok(_) => break,
                Err(e) => return Err(e.to_string()),
            }
        }
        match read_frame(&mut std::fs::File::from(out), 0) {
            Ok(Frame::End(Outcome::Done)) => Ok(()),
            Ok(Frame::End(Outcome::Fault { message, .. })) => Err(message),
            Ok(other) => Err(format!("the worker answered {other:?}")),
            Err(e) => Err(e.to_string()),
        }
    }

    fn end_worker(&self) {
        if let Some(worker) = self
            .worker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            worker.end();
        }
    }

    /// Takes the place out of its user's count; the user is swept when it was the last.
    fn release(&self, exe: &Path) {
        if let Some(uid) = self.sweep {
            ledger::release(uid, || {
                let _ = sweep_unlocked(exe, uid, SWEEP_LIMIT);
            });
        }
    }

    /// Empties the place, ends its worker, takes it out of its user's count and removes it.
    /// A process of the user that wrote in it after it was emptied is gone after the sweep, so
    /// one more round runs when the directory is not empty.
    pub(crate) fn remove(&self, exe: &Path) -> Result<(), String> {
        let mut why = self.clear(exe).err();
        self.end_worker();
        self.release(exe);
        for round in 0..2 {
            match rustix::fs::unlinkat(&self.parent, self.name.as_str(), AtFlags::REMOVEDIR) {
                Ok(()) | Err(Errno::NOENT) => return Ok(()),
                Err(e) if round == 0 => {
                    why.get_or_insert_with(|| e.to_string());
                    let again = ledger::launch(self.sweep, || self.restart_unlocked(exe));
                    if again.is_ok() {
                        why = self.clear(exe).err();
                        self.end_worker();
                        self.release(exe);
                    }
                }
                Err(e) => {
                    return Err(format!(
                        "{} could not be removed: {}",
                        self.path.display(),
                        why.unwrap_or_else(|| e.to_string())
                    ));
                }
            }
        }
        Ok(())
    }

    /// Ends the worker when the warden stops; the directory stays.
    pub(crate) fn stop(&self) {
        self.end_worker();
    }
}

/// Routes each worker's answer to the task that waits for it, until the worker goes.
fn read_taken(chan: &Channel, worker: &Worker) {
    loop {
        match chan.recv::<Taken>() {
            Ok((taken, _none)) => {
                let waiter = worker
                    .pending
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&taken.id);
                if let Some(waiter) = waiter {
                    let _ = waiter.send(taken.refused);
                }
            }
            Err(RecvError::Refused { id: Some(id), why }) => {
                let waiter = worker
                    .pending
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&id);
                if let Some(waiter) = waiter {
                    let _ = waiter.send(Some(why));
                }
            }
            Err(RecvError::Refused { id: None, .. }) => {}
            Err(RecvError::Closed | RecvError::Io(_)) => {
                worker.gone.store(true, Ordering::SeqCst);
                worker
                    .pending
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clear();
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_is_never_roots_and_a_warden_not_root_makes_its_own_only() {
        assert!(may_make(0, 0).is_err());
        assert!(may_make(0, 1001).is_ok());
        assert!(may_make(1003, 1003).is_ok());
        assert!(may_make(1003, 1001).is_err());
        assert!(may_make(1003, 0).is_err());
    }

    #[test]
    fn a_parent_is_the_directory_checked_and_roots_and_closed() {
        let p = Path::new("/data/work");
        assert!(check_parent(p, (1, 2), (1, 2), 0, 0o40755).is_ok());
        let swapped = check_parent(p, (1, 3), (1, 2), 0, 0o40755).unwrap_err();
        assert!(swapped.to_string().contains("changed"), "{swapped}");
        for (uid, mode) in [(97001, 0o40755), (0, 0o40775), (0, 0o40757)] {
            let open = check_parent(p, (1, 2), (1, 2), uid, mode).unwrap_err();
            assert!(
                open.to_string().contains("must belong to root"),
                "{uid} {mode:o}: {open}"
            );
        }
    }
}
