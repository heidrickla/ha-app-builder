//! The requests of the process the warden serves, and the end of everything it holds.

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use programs::Lower;
use protocol::{
    Answer, Channel, End, Handle, Made, Op, PlaceSpec, RecvError, Reply, Request, SpawnSpec,
    Spawned, Sweep, TreeOp, Writer,
};

use crate::broker::Broker;
use crate::children::{self, Held, Launch};
use crate::handoff::Secrets;
use crate::ledger;
use crate::places::{Place, Plan};
use crate::rows;
use crate::sweep::sweep_unlocked;

/// The most requests answered at once, each on a thread of its own; one more is refused.
pub const MAX_REQUESTS: usize = 128;

/// Why the warden stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    /// SIGTERM or SIGINT.
    Signal,
    /// The builder exited.
    Builder,
    /// The other end of the channel closed.
    Closed,
    /// The HA broker exited.
    Broker,
}

pub(crate) struct Warden {
    chan: Channel,
    /// The one sender on the channel, so the thread that receives never waits on a send.
    writer: Writer,
    /// This binary, which runs the sweep and terminal helpers.
    exe: PathBuf,
    policy: Policy,
    children: Mutex<HashMap<Handle, Arc<Held>>>,
    places: Mutex<HashMap<Handle, Arc<Place>>>,
    stopping: AtomicBool,
    busy: AtomicUsize,
    /// The HA broker, whose channel the builder is given once.
    broker: std::sync::OnceLock<Arc<Broker>>,
    /// The pipe of the builder's options, given once.
    options: Mutex<Option<OwnedFd>>,
    #[cfg(feature = "stand-in")]
    holds: Mutex<HashMap<u32, mpsc::Sender<u64>>>,
}

/// The users a warden starts and sweeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Policy {
    /// Stand-in starts and the lock hold: only a test's private warden in a stand-in build.
    open: bool,
    agent: u32,
    chromium: u32,
    /// The builder's own user once it has one; swept when the add-on stops.
    builder: u32,
    /// The HA broker's user, and its program; a stand-in build without one starts no broker.
    broker: Option<(u32, PathBuf)>,
    /// Tests only: the program every row starts in place of its own.
    row_program: Option<PathBuf>,
    secrets: Secrets,
    /// The data directory the parents of places are in: `AB_DATA`, as the builder reads it,
    /// or `/data`.
    data: PathBuf,
}

/// The place a start enters: its user and its directory.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Entered<'a> {
    pub(crate) user: u32,
    pub(crate) path: &'a Path,
}

impl Policy {
    /// The add-on's: the table's users. A stand-in build takes stand-ins for them from
    /// `AB_WARDEN_TABLE` (agent, Chromium, builder and, with a broker, the broker), so its tests
    /// never sweep the real ones, a program to start for every row from
    /// `AB_WARDEN_ROW_PROGRAM`, and the broker's from `AB_WARDEN_BROKER_PROGRAM`.
    pub(crate) fn add_on() -> Self {
        let real = Self {
            open: false,
            agent: programs::AGENT_ID,
            chromium: programs::CHROMIUM_ID,
            builder: 1003,
            broker: Some((programs::BROKER_ID, PathBuf::from(programs::BROKER))),
            row_program: None,
            secrets: Secrets::held(),
            data: std::env::var_os("AB_DATA").map_or_else(|| PathBuf::from("/data"), PathBuf::from),
        };
        if !cfg!(feature = "stand-in") {
            return real;
        }
        let row_program = std::env::var_os("AB_WARDEN_ROW_PROGRAM").map(PathBuf::from);
        let broker_program = std::env::var_os("AB_WARDEN_BROKER_PROGRAM").map(PathBuf::from);
        let ids: Vec<u32> = std::env::var("AB_WARDEN_TABLE")
            .unwrap_or_default()
            .split(',')
            .filter_map(|id| id.parse().ok())
            .collect();
        let broker = match (ids.get(3), broker_program) {
            (Some(&uid), Some(program)) if uid != 0 => Some((uid, program)),
            _ => None,
        };
        match ids.as_slice() {
            &[agent, chromium, builder, ..] if ![agent, chromium, builder].contains(&0) => Self {
                agent,
                chromium,
                builder,
                broker,
                row_program,
                ..real
            },
            _ => Self {
                broker,
                row_program,
                ..real
            },
        }
    }

    /// A private warden's: open in a stand-in build, the table's otherwise.
    #[cfg(any(test, feature = "stand-in"))]
    pub(crate) fn private() -> Self {
        Self {
            open: cfg!(feature = "stand-in"),
            ..Self::add_on()
        }
    }

    /// The users the add-on's stop sweeps.
    pub(crate) fn table(&self) -> Vec<u32> {
        let mut users = vec![self.agent, self.chromium, self.builder];
        users.extend(self.broker.as_ref().map(|(uid, _)| *uid));
        users
    }

    /// The HA broker's user and program, when this warden starts one.
    pub(crate) fn broker(&self) -> Option<(u32, &Path)> {
        self.broker
            .as_ref()
            .map(|(uid, program)| (*uid, program.as_path()))
    }

    fn id(&self, user: Lower) -> u32 {
        match user {
            Lower::Agent => self.agent,
            Lower::Chromium => self.chromium,
        }
    }

    fn lower(&self, id: u32) -> bool {
        id == self.agent || id == self.chromium
    }

    /// Whether the processes of `uid` may be swept on request.
    pub(crate) fn may_sweep(&self, uid: u32) -> Result<(), String> {
        if uid == 0 {
            return Err("a sweep of root is refused".to_owned());
        }
        if self.open || self.lower(uid) {
            Ok(())
        } else {
            Err(format!("uid {uid} is not a user of the table"))
        }
    }

    /// The directory a start with a place begins in: the place's, for a row whose directory
    /// the caller chooses, given no directory besides, and, when the warden is `root`, a place
    /// of the row's user. `None` for a start without a place.
    pub(crate) fn entry(
        &self,
        spec: &SpawnSpec,
        place: Option<Entered<'_>>,
        root: bool,
    ) -> Result<Option<PathBuf>, String> {
        let place = match (spec.place, place) {
            (None, _) => return Ok(None),
            (Some(_), None) => return Err("no such place".to_owned()),
            (Some(_), Some(place)) => place,
        };
        let start = programs::start(&spec.row)
            .ok_or_else(|| format!("the table has no row {:?}", spec.row))?;
        if spec.cwd.is_some() {
            return Err("a start takes a place or a directory, not both".to_owned());
        }
        if start.cwd != programs::Cwd::Caller {
            return Err(format!(
                "the {} row starts in /, not in a place",
                start.name
            ));
        }
        let user = self.id(start.user);
        if root && place.user != user {
            return Err(format!(
                "the place belongs to another user: uid {}, not the {} row's {user}",
                place.user, start.name
            ));
        }
        Ok(Some(place.path.to_path_buf()))
    }

    /// The start of a row: the row's program, as the row's user and swept as it, when the
    /// warden is root; a warden of another user changes no uid and sweeps nothing. A start in
    /// a place begins in the place's directory, for a row whose directory the caller chooses
    /// and whose user the place belongs to.
    pub(crate) fn launch(
        &self,
        spec: &SpawnSpec,
        place: Option<Entered<'_>>,
    ) -> Result<Launch, String> {
        let mut row = rows::resolve(spec)?;
        if let Some(cwd) = self.entry(spec, place, rustix::process::geteuid().is_root())? {
            row.cwd = cwd;
        }
        let values = row.args.iter().chain(row.env.iter().map(|(_, v)| v));
        if self.secrets.in_any(values.map(String::as_str)) {
            return Err(format!(
                "a value of the {} row holds a secret the warden was started with",
                row.row
            ));
        }
        let uid = rustix::process::geteuid()
            .is_root()
            .then(|| self.id(row.user));
        Ok(Launch {
            program: self
                .row_program
                .clone()
                .unwrap_or_else(|| PathBuf::from(row.program)),
            args: row.args,
            env: row.env,
            cwd: Some(row.cwd),
            stdin: row.stdin,
            stdout: row.stdout,
            stderr: row.stderr,
            user: uid,
            sweep: uid,
            terminal: row.terminal,
        })
    }

    /// A place of a kind of the table (`programs::PLACES`), for the kind's user: under its
    /// parent in the data directory, counted and swept as that user when the warden is root.
    pub(crate) fn place(&self, spec: &PlaceSpec) -> Result<Plan, String> {
        let kind = programs::place(&spec.kind)
            .ok_or_else(|| format!("the table has no place {:?}", spec.kind))?;
        let user = self.id(kind.user);
        if spec.user != user {
            return Err(format!(
                "a {} place belongs to uid {user}, not to uid {}",
                kind.name, spec.user
            ));
        }
        let root = rustix::process::geteuid().is_root();
        Ok(Plan {
            parent: self.data.join(kind.parent),
            user,
            sweep: root.then_some(user),
            mode: kind.mode,
            prefix: kind.prefix.to_owned(),
        })
    }

    /// Tests only: a stand-in place under any parent, which only an open warden makes.
    #[cfg(feature = "stand-in")]
    pub(crate) fn stand_in_place(&self, spec: &protocol::StandInPlace) -> Result<Plan, String> {
        if !self.open {
            return Err("only a test's private warden makes a stand-in place".to_owned());
        }
        if spec.user == 0 || spec.sweep == Some(0) {
            return Err("root is not a lower user".to_owned());
        }
        Ok(Plan {
            parent: PathBuf::from(&spec.parent),
            user: spec.user,
            sweep: spec.sweep,
            mode: spec.mode & 0o755,
            prefix: "p-".to_owned(),
        })
    }

    /// Tests only: a stand-in start, verbatim, which only an open warden takes. Root is never
    /// a stand-in user.
    #[cfg(feature = "stand-in")]
    pub(crate) fn stand_in(&self, spec: &protocol::StandIn) -> Result<Launch, String> {
        if !self.open {
            return Err("only a test's private warden starts a stand-in".to_owned());
        }
        if spec.user == Some(0) || spec.sweep == Some(0) {
            return Err("root is not a lower user".to_owned());
        }
        Ok(Launch {
            program: PathBuf::from(&spec.program),
            args: spec.args.clone(),
            env: spec.env.clone(),
            cwd: spec.cwd.as_ref().map(PathBuf::from),
            stdin: spec.stdin,
            stdout: spec.stdout,
            stderr: spec.stderr,
            user: spec.user,
            sweep: spec.sweep,
            terminal: spec.terminal,
        })
    }
}

fn new_handle() -> Handle {
    let mut bytes = [0u8; 16];
    let _ = rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::empty());
    let (a, b) = bytes.split_at(8);
    Handle([
        u64::from_ne_bytes(a.try_into().unwrap_or_default()),
        u64::from_ne_bytes(b.try_into().unwrap_or_default()),
    ])
}

/// A request's claim on one of the [`MAX_REQUESTS`] places, given back when it is dropped.
struct Busy<'a>(&'a AtomicUsize);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Warden {
    pub(crate) fn new(chan: Channel, exe: PathBuf, policy: Policy) -> std::io::Result<Arc<Self>> {
        let writer = chan.writer()?;
        Ok(Arc::new(Self {
            chan,
            writer,
            exe,
            policy,
            children: Mutex::new(HashMap::new()),
            places: Mutex::new(HashMap::new()),
            stopping: AtomicBool::new(false),
            busy: AtomicUsize::new(0),
            broker: std::sync::OnceLock::new(),
            options: Mutex::new(None),
            #[cfg(feature = "stand-in")]
            holds: Mutex::new(HashMap::new()),
        }))
    }

    /// The broker whose channel the builder asks for.
    pub(crate) fn set_broker(&self, broker: Arc<Broker>) {
        let _ = self.broker.set(broker);
    }

    /// The pipe of the options the builder asks for.
    pub(crate) fn set_options(&self, fd: OwnedFd) {
        *self.options.lock().unwrap_or_else(PoisonError::into_inner) = Some(fd);
    }

    /// Gives the builder the pipe of its options, once.
    fn give_options(&self, id: u64) {
        let given = self
            .options
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        match given {
            Some(fd) => {
                self.reply(id, Answer::Options, vec![fd]);
            }
            None => self.post(
                id,
                Answer::Refused(
                    "there are no options to give: they were given already, or this warden holds none"
                        .to_owned(),
                ),
            ),
        }
    }

    /// Gives the builder its end of the channel to the broker, once.
    fn give_broker(&self, id: u64) {
        let given = self
            .broker
            .get()
            .and_then(|b| b.give().map(|fd| (fd, b.pid)));
        match given {
            Some((fd, pid)) => {
                self.reply(id, Answer::Broker { pid }, vec![fd]);
            }
            None => self.post(
                id,
                Answer::Refused(
                    "there is no channel to the HA broker to give: it was given already, or this warden started no broker"
                        .to_owned(),
                ),
            ),
        }
    }

    /// Sends an answer and waits until it is out; whether it went. An answer over the size
    /// limit goes as a refusal that says so, so a request is always answered.
    fn reply(&self, id: u64, answer: Answer, fds: Vec<OwnedFd>) -> bool {
        match self.writer.send(&Reply { id, answer }, fds) {
            Ok(()) => true,
            Err(e) => {
                let refused = Answer::Refused(format!("the answer could not be sent: {e}"));
                let _ = self.writer.post(
                    &Reply {
                        id,
                        answer: refused,
                    },
                    Vec::new(),
                );
                false
            }
        }
    }

    /// Queues an answer without waiting for the other end to read it.
    fn post(&self, id: u64, answer: Answer) {
        if let Err(e) = self.writer.post(&Reply { id, answer }, Vec::new()) {
            let refused = Answer::Refused(format!("the answer could not be sent: {e}"));
            let _ = self.writer.post(
                &Reply {
                    id,
                    answer: refused,
                },
                Vec::new(),
            );
        }
    }

    fn held(&self, handle: Handle) -> Option<Arc<Held>> {
        self.children
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&handle)
            .cloned()
    }

    fn place_of(&self, handle: Handle) -> Option<Arc<Place>> {
        self.places
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&handle)
            .cloned()
    }

    /// Makes a place, counted under its user, and holds it.
    fn make_place(&self, plan: &Plan) -> Answer {
        if self.stopping.load(Ordering::SeqCst) {
            return Answer::Refused("the warden is stopping".to_owned());
        }
        let place = match ledger::launch(plan.sweep, || Place::make(plan, &self.exe)) {
            Ok(place) => Arc::new(place),
            Err(e) => return Answer::Refused(format!("the place could not be made: {e}")),
        };
        let handle = new_handle();
        let made = Made {
            handle,
            path: place.path().display().to_string(),
            pid: place.pid(),
        };
        {
            let mut held = self.places.lock().unwrap_or_else(PoisonError::into_inner);
            if self.stopping.load(Ordering::SeqCst) {
                drop(held);
                let _ = place.remove(&self.exe);
                return Answer::Refused("the warden is stopping".to_owned());
            }
            held.insert(handle, place);
        }
        Answer::Made(made)
    }

    /// Hands one operation to a place's worker and sends the caller its ends of the pipes.
    fn place_op(&self, id: u64, handle: Handle, op: &TreeOp) {
        let Some(place) = self.place_of(handle) else {
            self.post(id, Answer::Refused("no such place".to_owned()));
            return;
        };
        match place.task(&self.exe, op) {
            Ok(ends) => {
                let input = op.takes_input();
                self.reply(id, Answer::Opened { input }, ends);
            }
            Err(why) => self.post(id, Answer::Refused(why)),
        }
    }

    fn drop_place(&self, handle: Handle) -> Answer {
        let place = self
            .places
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&handle);
        match place {
            Some(place) => match place.remove(&self.exe) {
                Ok(()) => Answer::Done,
                Err(why) => Answer::Refused(why),
            },
            None => Answer::Refused("no such place".to_owned()),
        }
    }

    /// Reads requests until the channel closes, then says so on `stop`. It never sends itself.
    pub(crate) fn serve(self: &Arc<Self>, stop: &mpsc::Sender<Stop>) {
        loop {
            match self.chan.recv::<Request>() {
                Ok((request, _none)) => self.dispatch(request),
                Err(RecvError::Refused { id, why }) => {
                    self.post(id.unwrap_or(0), Answer::Refused(why));
                }
                Err(RecvError::Closed | RecvError::Io(_)) => {
                    let _ = stop.send(Stop::Closed);
                    return;
                }
            }
        }
    }

    fn dispatch(self: &Arc<Self>, request: Request) {
        let Request { id, op } = request;
        // A kill never waits, so it is answered in order; the rest may wait on a child or a lock.
        if let Op::Kill(handle) = op {
            let answer = match self.held(handle) {
                Some(child) => {
                    child.kill();
                    Answer::Done
                }
                None => Answer::Refused("no such child".to_owned()),
            };
            self.post(id, answer);
            return;
        }
        if self.busy.fetch_add(1, Ordering::SeqCst) >= MAX_REQUESTS {
            self.busy.fetch_sub(1, Ordering::SeqCst);
            self.post(
                id,
                Answer::Refused(format!(
                    "{MAX_REQUESTS} requests are being answered already"
                )),
            );
            return;
        }
        let warden = self.clone();
        let spawned = std::thread::Builder::new().spawn(move || {
            let _busy = Busy(&warden.busy);
            warden.answer(id, op);
        });
        if let Err(e) = spawned {
            self.post(id, Answer::Refused(format!("no thread to answer on: {e}")));
        }
    }

    fn answer(&self, id: u64, op: Op) {
        let answer = match op {
            Op::Spawn(spec) => {
                let place = spec.place.and_then(|h| self.place_of(h));
                let entered = place.as_deref().map(|p| Entered {
                    user: p.user(),
                    path: p.path(),
                });
                match self.policy.launch(&spec, entered) {
                    Ok(launch) => return self.spawn(id, &launch),
                    Err(why) => Answer::Refused(why),
                }
            }
            Op::MakePlace(spec) => match self.policy.place(&spec) {
                Ok(plan) => self.make_place(&plan),
                Err(why) => Answer::Refused(why),
            },
            #[cfg(feature = "stand-in")]
            Op::MakePlaceAs(spec) => match self.policy.stand_in_place(&spec) {
                Ok(plan) => self.make_place(&plan),
                Err(why) => Answer::Refused(why),
            },
            Op::Place { place, op } => return self.place_op(id, place, &op),
            Op::DropPlace(handle) => self.drop_place(handle),
            Op::Broker => return self.give_broker(id),
            Op::Options => return self.give_options(id),
            #[cfg(feature = "stand-in")]
            Op::SpawnAs(spec) => match self.policy.stand_in(&spec) {
                Ok(launch) => return self.spawn(id, &launch),
                Err(why) => Answer::Refused(why),
            },
            Op::Wait(handle) => match self.held(handle) {
                Some(child) => match child.wait() {
                    Ok(exit) => Answer::Exited(exit),
                    Err(e) => Answer::Refused(format!("the wait failed: {e}")),
                },
                None => Answer::Refused("no such child".to_owned()),
            },
            Op::End(handle) => {
                let child = self
                    .children
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&handle);
                match child {
                    Some(child) => {
                        child.end(&self.exe);
                        Answer::Done
                    }
                    None => Answer::Refused("no such child".to_owned()),
                }
            }
            Op::Sweep { uid, limit_ms } => match self.policy.may_sweep(uid) {
                // sweep_unlocked bounds the caller's limit by its own.
                Ok(()) => Answer::Swept(ledger::with_user(uid, |_| {
                    sweep_unlocked(&self.exe, uid, Duration::from_millis(limit_ms))
                })),
                Err(why) => Answer::Refused(why),
            },
            #[cfg(feature = "stand-in")]
            Op::Hold { uid } => return self.hold(id, uid),
            #[cfg(feature = "stand-in")]
            Op::Unhold { uid } => {
                let held = self
                    .holds
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&uid);
                match held {
                    // The holder answers once it has let go.
                    Some(release) if release.send(id).is_ok() => return,
                    _ => Answer::Refused("the user is not held".to_owned()),
                }
            }
            Op::Kill(_) => unreachable!("answered in order"),
            // The protocol has the stand-in requests when another crate of the build asked for
            // them; this warden was not, so it refuses them.
            #[cfg(not(feature = "stand-in"))]
            #[allow(
                unreachable_patterns,
                reason = "reachable only when the protocol has them"
            )]
            _ => Answer::Refused("this warden takes no stand-in request".to_owned()),
        };
        self.post(id, answer);
    }

    fn spawn(&self, id: u64, launch: &Launch) {
        if self.stopping.load(Ordering::SeqCst) {
            self.post(id, Answer::Refused("the warden is stopping".to_owned()));
            return;
        }
        let (child, ends) = match children::spawn(launch, &self.exe) {
            Ok(started) => started,
            Err(e) => {
                self.post(id, Answer::Refused(e.to_string()));
                return;
            }
        };
        let child = Arc::new(child);
        let handle = new_handle();
        {
            let mut held = self.children.lock().unwrap_or_else(PoisonError::into_inner);
            // Checked under the lock the shutdown takes, so no child is held after it ran.
            if self.stopping.load(Ordering::SeqCst) {
                drop(held);
                child.end(&self.exe);
                self.post(id, Answer::Refused("the warden is stopping".to_owned()));
                return;
            }
            held.insert(handle, child.clone());
        }
        let kept: Vec<(End, OwnedFd)> = [
            (End::Stdin, ends.stdin),
            (End::Stdout, ends.stdout),
            (End::Stderr, ends.stderr),
            (End::Master, ends.master),
        ]
        .into_iter()
        .filter_map(|(end, fd)| fd.map(|fd| (end, fd)))
        .collect();
        let spawned = Spawned {
            handle,
            pid: child.pid(),
            ends: kept.iter().map(|(end, _)| *end).collect(),
        };
        // The writer closes the warden's copies of the ends once they are sent.
        let fds = kept.into_iter().map(|(_, fd)| fd).collect();
        if !self.reply(id, Answer::Spawned(spawned), fds) {
            // Nobody holds it, so it ends now.
            self.children
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&handle);
            child.end(&self.exe);
        }
    }

    #[cfg(feature = "stand-in")]
    fn hold(&self, id: u64, uid: u32) {
        if !self.policy.open {
            self.post(id, Answer::Refused("only tests hold a user".to_owned()));
            return;
        }
        let (release, released) = mpsc::channel();
        self.holds
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(uid, release);
        let unhold = ledger::with_user(uid, |_| {
            self.post(id, Answer::Done);
            released.recv().ok()
        });
        if let Some(unhold) = unhold {
            self.post(unhold, Answer::Done);
        }
    }

    /// Stops taking starts.
    pub(crate) fn stop_starting(&self) {
        self.stopping.store(true, Ordering::SeqCst);
    }

    /// Ends every child it holds, as their owners would: group, reap, and the sweep of each
    /// user whose last child that was. Then sweeps `users` once more.
    pub(crate) fn end_all(&self, users: &[u32]) {
        self.stop_starting();
        // A test's hold of a user's lock ends with the warden, so the sweeps below can take it.
        #[cfg(feature = "stand-in")]
        self.holds
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        let all: Vec<Arc<Held>> = self
            .children
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
            .map(|(_, child)| child)
            .collect();
        for child in &all {
            child.kill();
        }
        for child in &all {
            child.end(&self.exe);
        }
        let places: Vec<Arc<Place>> = self
            .places
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
            .map(|(_, place)| place)
            .collect();
        for place in &places {
            place.stop();
        }
        for &uid in users {
            if uid != 0 {
                let _: Sweep = ledger::with_user(uid, |_| {
                    sweep_unlocked(&self.exe, uid, crate::sweep::SWEEP_LIMIT)
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use protocol::{Exit, StandIn, Stdio};
    use rustix::event::{PollFd, PollFlags, poll};

    #[test]
    fn a_secret_is_found_inside_a_value_and_never_shown() {
        let secret = "s3cr3t-0123456789abcdef".to_owned();
        let secrets = Secrets::of(std::slice::from_ref(&secret));
        assert!(secrets.in_any(["x", &format!("Bearer {secret}")].into_iter()));
        assert!(!secrets.in_any(["x", "s3cr3t-0123"].into_iter()));
        let policy = Policy {
            secrets,
            ..Policy::add_on()
        };
        assert!(!format!("{policy:?}").contains(&secret));
    }

    fn in_place(row: &str) -> SpawnSpec {
        SpawnSpec {
            row: row.to_owned(),
            args: Vec::new(),
            env: Vec::new(),
            cwd: None,
            stdin: Stdio::Null,
            stdout: Stdio::Null,
            stderr: Stdio::Null,
            terminal: None,
            place: Some(Handle([1, 1])),
        }
    }

    #[cfg(feature = "stand-in")]
    #[test]
    fn a_stand_in_place_is_a_private_wardens_and_never_roots() {
        let spec = |user, sweep| protocol::StandInPlace {
            parent: "/run/abt".to_owned(),
            user,
            sweep,
            mode: 0o777,
        };
        let open = Policy::private();
        let plan = open.stand_in_place(&spec(97001, Some(97001))).unwrap();
        assert_eq!(
            (plan.user, plan.sweep, plan.mode),
            (97001, Some(97001), 0o755)
        );
        for (user, sweep) in [(0, None), (97001, Some(0))] {
            let why = open.stand_in_place(&spec(user, sweep)).unwrap_err();
            assert!(why.contains("root"), "{why}");
        }
        let add_on = Policy::add_on();
        assert!(add_on.stand_in_place(&spec(97001, None)).is_err());
    }

    #[test]
    fn a_start_in_a_place_begins_there_only_for_a_row_and_a_user_that_may() {
        let policy = Policy::add_on();
        let path = Path::new("/data/work/w-0");
        let agents = Entered {
            user: policy.agent,
            path,
        };
        let browsers = Entered {
            user: policy.chromium,
            path,
        };
        let refused = |spec: &SpawnSpec, place, root| policy.entry(spec, place, root).unwrap_err();
        assert_eq!(
            policy.entry(&in_place("claude"), Some(agents), true),
            Ok(Some(path.to_path_buf()))
        );
        let mut plain = in_place("claude");
        plain.place = None;
        assert_eq!(policy.entry(&plain, Some(agents), true), Ok(None));
        assert!(refused(&in_place("claude"), None, true).contains("no such place"));
        let mut both = in_place("codex");
        both.cwd = Some("/data/work".to_owned());
        assert!(refused(&both, Some(agents), true).contains("not both"));
        assert!(refused(&in_place("chromium"), Some(browsers), true).contains("starts in /"));
        assert!(
            refused(&in_place("claude"), Some(browsers), true).contains("another user"),
            "a root warden starts a row only in a place of the row's user"
        );
        // A warden of another user changes no uid, so the place is its own.
        assert!(
            policy
                .entry(&in_place("claude"), Some(browsers), false)
                .is_ok()
        );
    }

    fn warden() -> (Arc<Warden>, Channel) {
        let (ours, theirs) = Channel::pair().unwrap();
        // No start here sweeps, so no helper runs.
        let exe = PathBuf::from("/nonexistent/ab-warden");
        let warden = Warden::new(ours, exe, Policy::private()).unwrap();
        let (stop, _stopped) = mpsc::channel();
        let serving = warden.clone();
        std::thread::spawn(move || serving.serve(&stop));
        (warden, Channel::new(theirs).unwrap())
    }

    fn readable(chan: &Channel, within: Duration) -> bool {
        let mut fds = [PollFd::new(chan, PollFlags::IN)];
        let limit = rustix::time::Timespec {
            tv_sec: i64::try_from(within.as_secs()).unwrap(),
            tv_nsec: 0,
        };
        poll(&mut fds, Some(&limit)).unwrap() > 0
    }

    fn reply(chan: &Channel) -> Reply {
        assert!(readable(chan, Duration::from_secs(20)), "no answer came");
        chan.recv::<Reply>().unwrap().0
    }

    /// Finding 10: an answer too big for one packet still answers its request.
    #[test]
    fn an_answer_over_the_size_limit_comes_back_as_a_refusal_that_says_so() {
        let (warden, peer) = warden();
        warden.post(7, Answer::Refused("x".repeat(protocol::MAX_PACKET)));
        let got = reply(&peer);
        assert_eq!(got.id, 7);
        let Answer::Refused(why) = got.answer else {
            panic!("{got:?}");
        };
        assert!(why.contains("over the limit"), "{why}");
    }

    /// Finding 11: the thread that receives never waits on a send, so a peer that writes a
    /// burst before it reads anything is still served.
    #[test]
    fn a_burst_of_requests_sent_before_any_answer_is_read_is_answered() {
        const BURST: u64 = 5_000;
        let (_warden, peer) = warden();
        let peer = Arc::new(peer);
        let sender = {
            let peer = peer.clone();
            std::thread::spawn(move || {
                for id in 1..=BURST {
                    let op = Op::Kill(Handle([id, id]));
                    peer.send(&Request { id, op }, &[]).unwrap();
                }
            })
        };
        let (done, finished) = mpsc::channel();
        std::thread::spawn(move || {
            sender.join().unwrap();
            let _ = done.send(());
        });
        finished
            .recv_timeout(Duration::from_secs(20))
            .expect("the burst could not be sent: the warden stopped reading");
        for _ in 1..=BURST {
            assert!(matches!(reply(&peer).answer, Answer::Refused(_)));
        }
    }

    /// Finding 10: requests beyond the limit are refused, not each given a thread.
    #[test]
    fn requests_beyond_the_limit_at_once_are_refused() {
        let (_warden, peer) = warden();
        let sleeper = StandIn {
            program: "/bin/sleep".to_owned(),
            args: vec!["30".to_owned()],
            env: Vec::new(),
            cwd: None,
            stdin: Stdio::Null,
            stdout: Stdio::Null,
            stderr: Stdio::Null,
            user: None,
            sweep: None,
            terminal: None,
        };
        peer.send(
            &Request {
                id: 1,
                op: Op::SpawnAs(sleeper),
            },
            &[],
        )
        .unwrap();
        let Answer::Spawned(spawned) = reply(&peer).answer else {
            panic!("the sleeper did not start");
        };
        let extra = 20;
        let total = MAX_REQUESTS + extra;
        for id in 0..total as u64 {
            let op = Op::Wait(spawned.handle);
            peer.send(&Request { id: 100 + id, op }, &[]).unwrap();
        }
        // The waits beyond the limit are answered at once; the start's own thread may still
        // hold its place for a moment, so one more may be refused.
        let mut refused = 0;
        for _ in 0..extra {
            let Answer::Refused(why) = reply(&peer).answer else {
                panic!("a wait was answered before the child ended");
            };
            assert!(why.contains("being answered already"), "{why}");
            refused += 1;
        }
        // Every place is taken, so the kill, which never waits, is what ends the child.
        peer.send(
            &Request {
                id: 2,
                op: Op::Kill(spawned.handle),
            },
            &[],
        )
        .unwrap();
        let mut exited = 0;
        let mut ended = false;
        while exited + refused < total || !ended {
            let got = reply(&peer);
            match got.answer {
                Answer::Exited(Exit::Signal { .. }) => exited += 1,
                Answer::Done if got.id == 2 => ended = true,
                Answer::Refused(why) if why.contains("being answered already") => refused += 1,
                other => panic!("{other:?}"),
            }
        }
        assert!(refused <= extra + 1, "{refused} refused");
        let end = Request {
            id: 3,
            op: Op::End(spawned.handle),
        };
        peer.send(&end, &[]).unwrap();
        assert_eq!(reply(&peer).answer, Answer::Done);
    }
}
