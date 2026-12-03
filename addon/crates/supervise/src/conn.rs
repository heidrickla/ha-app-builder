//! The channel to the warden: requests out, answers routed back to whoever waits for them.

use std::collections::HashMap;
use std::io;
use std::os::fd::{AsFd as _, OwnedFd};
#[cfg(feature = "stand-in")]
use std::os::unix::process::CommandExt as _;
#[cfg(feature = "stand-in")]
use std::path::PathBuf;
#[cfg(feature = "stand-in")]
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError, mpsc};

use protocol::{Answer, Channel, Handle, Op, RecvError, Reply, Request, Writer};
use rustix::net::SocketType;

/// An answer and the descriptors that came with it, checked by the channel.
pub(crate) type Delivered = (Answer, Vec<OwnedFd>);

enum Waiter {
    Async(tokio::sync::oneshot::Sender<Delivered>),
    Blocking(mpsc::Sender<Delivered>),
    /// The end of a child that was let go of; [`quiesce`] waits for these.
    Counted,
}

pub(crate) struct Conn {
    chan: Channel,
    /// The one sender on the channel: no caller, and above all not the thread that reads,
    /// waits for the warden to read.
    writer: Writer,
    next: AtomicU64,
    pending: Mutex<HashMap<u64, Waiter>>,
    counted: Mutex<usize>,
    settled: Condvar,
    closed: AtomicBool,
    /// The warden's pid, for display and the tests.
    warden: u32,
    /// The warden's uid: the owner of the pipes it makes.
    pub(crate) owner: u32,
}

static CONN: OnceLock<Result<Arc<Conn>, String>> = OnceLock::new();

/// Reaches the warden now: the one that started this process (in a stand-in build, for tests,
/// a new one when none did). Later calls are answered by the same connection.
///
/// # Errors
/// No warden started this process.
pub fn connect() -> io::Result<()> {
    conn().map(|_| ())
}

pub(crate) fn conn() -> io::Result<Arc<Conn>> {
    CONN.get_or_init(|| open().map_err(|e| e.to_string()))
        .clone()
        .map_err(|e| io::Error::other(format!("no warden: {e}")))
}

fn open() -> io::Result<Arc<Conn>> {
    let (chan, warden, owner, attached) = if let Some((fd, pid, uid)) = attached()? {
        (Channel::new(fd)?, pid, uid, true)
    } else {
        let (chan, pid) = start_warden()?;
        (chan, pid, rustix::process::geteuid().as_raw(), false)
    };
    let writer = chan.writer()?;
    let conn = Arc::new(Conn {
        chan,
        writer,
        next: AtomicU64::new(1),
        pending: Mutex::new(HashMap::new()),
        counted: Mutex::new(0),
        settled: Condvar::new(),
        closed: AtomicBool::new(false),
        warden,
        owner,
    });
    let reader = conn.clone();
    std::thread::Builder::new()
        .name("warden-channel".to_owned())
        .spawn(move || reader.read(attached))?;
    Ok(conn)
}

/// The channel on standard input when the warden that made it is this process's parent. It
/// moves to a close-on-exec descriptor and `/dev/null` takes its place.
fn attached() -> io::Result<Option<(OwnedFd, u32, u32)>> {
    let stdin = io::stdin();
    let fd = stdin.as_fd();
    if rustix::net::sockopt::socket_type(fd).ok() != Some(SocketType::SEQPACKET) {
        return Ok(None);
    }
    let peer = rustix::net::sockopt::socket_peercred(fd)?;
    if Some(peer.pid) != rustix::process::getppid() {
        return Ok(None);
    }
    let owned = rustix::io::fcntl_dupfd_cloexec(fd, 3)?;
    let null = std::fs::File::open("/dev/null")?;
    rustix::stdio::dup2_stdin(&null)?;
    let pid = u32::try_from(rustix::process::Pid::as_raw(Some(peer.pid))).unwrap_or(0);
    Ok(Some((owned, pid, peer.uid.as_raw())))
}

#[cfg(feature = "stand-in")]
static CHOSEN: OnceLock<PathBuf> = OnceLock::new();

/// Tests only: the warden this process starts on first use, in place of the one found below.
/// False when one was chosen already.
#[cfg(feature = "stand-in")]
pub fn use_warden(program: impl Into<PathBuf>) -> bool {
    CHOSEN.set(program.into()).is_ok()
}

/// Tests only: where the warden to start is: the chosen one, `AB_WARDEN`, else beside the
/// `deps` directory a cargo test binary runs from, else the image's.
#[cfg(feature = "stand-in")]
fn warden_program() -> PathBuf {
    if let Some(path) = CHOSEN.get() {
        return path.clone();
    }
    if let Some(path) = std::env::var_os("AB_WARDEN") {
        return path.into();
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(deps) = exe.parent()
        && deps.file_name().is_some_and(|n| n == "deps")
        && let Some(profile) = deps.parent()
    {
        return profile.join("ab-warden");
    }
    PathBuf::from(programs::WARDEN)
}

/// Without the stand-in feature there is no warden but the one that started the process.
#[cfg(not(feature = "stand-in"))]
fn start_warden() -> io::Result<(Channel, u32)> {
    Err(io::Error::other(
        "this process was not started by ab-warden, which starts the builder",
    ))
}

/// Tests only: starts `ab-warden serve` with the other end of a new pair as its standard input.
/// It ends what it holds when this process goes and the pair closes.
#[cfg(feature = "stand-in")]
fn start_warden() -> io::Result<(Channel, u32)> {
    let program = warden_program();
    let program = if rustix::process::geteuid().is_root() {
        rootfs::trusted_program(&program)
            .map_err(|e| io::Error::other(format!("{}: {e}", program.display())))?
            .path()
            .to_path_buf()
    } else {
        program
    };
    stand_in_warden(&program)?;
    let (chan, theirs) = Channel::pair()?;
    let child = Command::new(&program)
        .arg("serve")
        .env_clear()
        .stdin(Stdio::from(theirs))
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .process_group(0)
        .spawn()
        .map_err(|e| io::Error::other(format!("{}: {e}", program.display())))?;
    Ok((chan, child.id()))
}

/// A stand-in build's tests name stand-in users, which only a stand-in warden starts; a warden
/// built without it refuses them, so its absence is said here, once, rather than per request.
#[cfg(feature = "stand-in")]
fn stand_in_warden(program: &std::path::Path) -> io::Result<()> {
    let out = Command::new(program)
        .arg("--version")
        .env_clear()
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    let version = String::from_utf8_lossy(&out.stdout);
    if version.trim_end().ends_with(" stand-in") {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{} says {:?}, not a stand-in build: build it with `cargo build -p warden --features stand-in` or set AB_WARDEN",
            program.display(),
            version.trim_end()
        )))
    }
}

impl Conn {
    fn read(self: Arc<Self>, attached: bool) {
        loop {
            match self.chan.recv::<Reply>() {
                Ok((reply, fds)) => self.deliver(reply.id, reply.answer, fds),
                Err(RecvError::Refused { id: Some(id), why }) => self.deliver(
                    id,
                    Answer::Refused(format!("the warden's answer was refused: {why}")),
                    Vec::new(),
                ),
                Err(RecvError::Refused { id: None, why }) => {
                    tracing::warn!("an answer of the warden was refused: {why}");
                }
                Err(RecvError::Closed | RecvError::Io(_)) => {
                    self.close();
                    if attached {
                        // Nothing can be started or ended without it; the add-on restarts.
                        eprintln!("app-builder: the warden (pid {}) is gone", self.warden);
                        std::process::exit(1);
                    }
                    return;
                }
            }
        }
    }

    fn deliver(&self, id: u64, answer: Answer, fds: Vec<OwnedFd>) {
        let waiter = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
        let unclaimed = match waiter {
            Some(Waiter::Async(tx)) => tx.send((answer, fds)).err().map(|(a, _)| a),
            Some(Waiter::Blocking(tx)) => tx.send((answer, fds)).err().map(|e| e.0.0),
            Some(Waiter::Counted) => {
                self.uncount();
                None
            }
            None => Some(answer),
        };
        // A start whose caller went away: the child is let go of now, and so is a place.
        match unclaimed {
            Some(Answer::Spawned(spawned)) => self.end_counted(spawned.handle),
            Some(Answer::Made(made)) => self.send_counted(Op::DropPlace(made.handle)),
            _ => {}
        }
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let waiters: Vec<Waiter> = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
            .map(|(_, w)| w)
            .collect();
        for waiter in waiters {
            if matches!(waiter, Waiter::Counted) {
                self.uncount();
            }
        }
    }

    fn register(&self, waiter: Waiter) -> io::Result<u64> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        if self.closed.load(Ordering::SeqCst) {
            return Err(io::Error::other("the warden is gone"));
        }
        pending.insert(id, waiter);
        Ok(id)
    }

    /// Queues a request for the writer; it never waits for the warden to read.
    fn send(&self, id: u64, op: Op) -> io::Result<()> {
        let sent = self.writer.post(&Request { id, op }, Vec::new());
        if sent.is_err() {
            let waiter = self
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
            if matches!(waiter, Some(Waiter::Counted)) {
                self.uncount();
            }
        }
        sent
    }

    /// Sends a request whose answer nobody waits for.
    pub(crate) fn send_quiet(&self, op: Op) {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let _ = self.writer.post(&Request { id, op }, Vec::new());
    }

    /// Ends a child that was let go of, counted until the warden says it is done. The reader
    /// calls this for an answer nobody claimed; it only queues the request.
    pub(crate) fn end_counted(&self, handle: Handle) {
        self.send_counted(Op::End(handle));
    }

    /// Sends `op`, counted for [`quiesce`] until the warden answers it.
    pub(crate) fn send_counted(&self, op: Op) {
        *self.counted.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        match self.register(Waiter::Counted) {
            Ok(id) => {
                let _ = self.send(id, op);
            }
            Err(_) => self.uncount(),
        }
    }

    fn uncount(&self) {
        let mut counted = self.counted.lock().unwrap_or_else(PoisonError::into_inner);
        *counted = counted.saturating_sub(1);
        if *counted == 0 {
            self.settled.notify_all();
        }
    }
}

/// The connection from an async task: the first, which may start a warden, runs where it may
/// block.
async fn conn_async() -> io::Result<Arc<Conn>> {
    if CONN.get().is_some() {
        return conn();
    }
    rootfs::blocking::run(conn)
        .await
        .map_err(io::Error::other)?
}

/// The answer a task waits for. A task that goes away after the answer came but before it took
/// it does not lose it: a start it names is let go of.
struct Asked {
    conn: Arc<Conn>,
    rx: tokio::sync::oneshot::Receiver<Delivered>,
    taken: bool,
}

impl Drop for Asked {
    fn drop(&mut self) {
        if !self.taken {
            // Once closed, a later answer fails to arrive and the reader lets it go instead.
            self.rx.close();
            if let Ok((Answer::Spawned(spawned), _)) = self.rx.try_recv() {
                self.conn.end_counted(spawned.handle);
            }
        }
    }
}

/// Sends `op` and waits for the answer on the task.
pub(crate) async fn request(op: Op) -> io::Result<Delivered> {
    let conn = conn_async().await?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let id = conn.register(Waiter::Async(tx))?;
    let mut asked = Asked {
        conn: conn.clone(),
        rx,
        taken: false,
    };
    conn.send(id, op)?;
    let answer = (&mut asked.rx).await;
    asked.taken = true;
    answer.map_err(|_| io::Error::other("the warden went away before it answered"))
}

/// Sends `op` and blocks the thread for the answer.
pub(crate) fn request_blocking(op: Op) -> io::Result<Delivered> {
    let conn = conn()?;
    let (tx, rx) = mpsc::channel();
    let id = conn.register(Waiter::Blocking(tx))?;
    conn.send(id, op)?;
    rx.recv()
        .map_err(|_| io::Error::other("the warden went away before it answered"))
}

/// The builder's end of its channel to the HA broker, and the broker's pid. The warden gives it
/// once; a warden with no broker refuses.
///
/// # Errors
/// There is no warden or no broker, or the warden answered something else.
pub async fn broker() -> io::Result<(OwnedFd, u32)> {
    let owner = conn_async().await?.owner;
    broker_end(request(Op::Broker).await?, owner)
}

/// The broker's channel in the warden's answer, checked as a `SOCK_SEQPACKET` socket the warden
/// (`owner`) made.
fn broker_end((answer, fds): Delivered, owner: u32) -> io::Result<(OwnedFd, u32)> {
    match answer {
        Answer::Broker { pid } => {
            let fd = fds
                .into_iter()
                .next()
                .ok_or_else(|| io::Error::other("the warden gave no channel to the HA broker"))?;
            protocol::check_role(fd.as_fd(), protocol::Role::Channel, owner).map_err(|why| {
                io::Error::other(format!(
                    "the HA broker's channel is not the warden's: {why}"
                ))
            })?;
            Ok((fd, pid))
        }
        Answer::Refused(why) => Err(io::Error::other(why)),
        other => Err(io::Error::other(format!(
            "the warden answered {other:?} to the HA broker's channel"
        ))),
    }
}

/// The builder's add-on options as the warden's first step wrote them, without Home
/// Assistant's address and token: the bytes of the pipe the warden gives once. Blocking.
///
/// # Errors
/// There is no warden, it holds no options, or the pipe is not the warden's or over the limit.
pub fn options() -> io::Result<Vec<u8>> {
    let owner = conn()?.owner;
    let (answer, fds) = request_blocking(Op::Options)?;
    let fd = match answer {
        Answer::Options => fds
            .into_iter()
            .next()
            .ok_or_else(|| io::Error::other("the warden gave no options pipe"))?,
        Answer::Refused(why) => return Err(io::Error::other(why)),
        other => {
            return Err(io::Error::other(format!(
                "the warden answered {other:?} to the options"
            )));
        }
    };
    protocol::check_role(fd.as_fd(), protocol::Role::PipeRead, owner)
        .map_err(|why| io::Error::other(format!("the options are not the warden's pipe: {why}")))?;
    protocol::start::read_to_end(fd, protocol::start::MAX_OPTIONS)
}

/// Ends the child that `handle` names, counted for [`quiesce`].
pub(crate) fn let_go(handle: Handle) {
    if let Ok(conn) = conn() {
        conn.end_counted(handle);
    }
}

/// Ends a child's group from any thread, without owning the child.
#[derive(Debug, Clone, Copy)]
pub struct Killer(pub(crate) Handle);

impl Killer {
    pub fn kill(self) {
        if let Some(Ok(conn)) = CONN.get() {
            conn.send_quiet(Op::Kill(self.0));
        }
    }
}

/// Waits until the warden has ended every child that was let go of (dropped, or started for a
/// caller that went away). Blocking.
pub fn quiesce() {
    let Some(Ok(conn)) = CONN.get() else {
        return;
    };
    let mut counted = conn.counted.lock().unwrap_or_else(PoisonError::into_inner);
    while *counted > 0 {
        counted = conn
            .settled
            .wait(counted)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

/// Tests only: the pid of the warden that serves this process.
///
/// # Panics
/// There is no warden.
#[cfg(feature = "stand-in")]
#[must_use]
pub fn warden_pid() -> u32 {
    conn().expect("a warden").warden
}

/// Tests only: runs `work` while the warden holds the lock of `uid`, as a sweep of that user
/// holds it, to show that a start waits for a sweep. Blocking.
///
/// # Panics
/// The warden does not hold the lock.
#[cfg(feature = "stand-in")]
pub fn while_user_locked<R>(uid: u32, work: impl FnOnce() -> R) -> R {
    let held = request_blocking(Op::Hold { uid }).expect("the warden holds the user");
    assert!(matches!(held.0, Answer::Done), "{:?}", held.0);
    let out = work();
    let released = request_blocking(Op::Unhold { uid }).expect("the warden lets go");
    assert!(matches!(released.0, Answer::Done), "{:?}", released.0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn me() -> u32 {
        rustix::process::geteuid().as_raw()
    }

    /// The broker's channel is taken only as a `SOCK_SEQPACKET` socket of the
    /// warden's; a pipe in its place, or a socket of another user's, is refused.
    #[test]
    fn the_brokers_channel_is_a_seqpacket_socket_of_the_wardens() {
        let (_chan, theirs) = Channel::pair().unwrap();
        let (fd, pid) = broker_end((Answer::Broker { pid: 7 }, vec![theirs]), me()).unwrap();
        assert_eq!(pid, 7);
        drop(fd);
        let (_chan, theirs) = Channel::pair().unwrap();
        let why = broker_end((Answer::Broker { pid: 7 }, vec![theirs]), me() + 1).unwrap_err();
        assert!(why.to_string().contains("owned by"), "{why}");
        let (read, _write) = std::io::pipe().unwrap();
        let why = broker_end((Answer::Broker { pid: 7 }, vec![read.into()]), me()).unwrap_err();
        assert!(why.to_string().contains("not the warden's"), "{why}");
    }
}
