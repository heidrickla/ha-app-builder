//! The messages.

use serde::{Deserialize, Serialize};

/// The opaque name of a child the warden holds. It is random, carries no pid, and means
/// nothing outside the connection that was given it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Handle(pub [u64; 2]);

/// What a standard stream of a child connects to. A piped stream is a pipe the warden makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stdio {
    Piped,
    Null,
}

/// The size of a terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermSize {
    pub rows: u16,
    pub cols: u16,
    pub pixel_width: u16,
    pub pixel_height: u16,
}

/// A start of one row of the warden's table (`programs::STARTS`). The row names the program
/// and the user; the request carries only what the row's rules let a caller choose, and the
/// warden builds the environment from the row's keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnSpec {
    pub row: String,
    pub args: Vec<String>,
    /// Values for the row's caller keys. A key the row fixes takes the row's value.
    pub env: Vec<(String, String)>,
    pub cwd: Option<String>,
    pub stdin: Stdio,
    pub stdout: Stdio,
    pub stderr: Stdio,
    /// Start the program on a new terminal of this size; the streams are its slave side.
    pub terminal: Option<TermSize>,
    /// Start it in this place, for a row whose directory the caller chooses; never with `cwd`.
    #[serde(default)]
    pub place: Option<Handle>,
}

/// A place to make: a kind of `programs::PLACES`, for the kind's user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaceSpec {
    pub kind: String,
    pub user: u32,
}

/// Tests only: a place under any parent, for a stand-in user, which only a private warden of
/// a `stand-in` build makes.
#[cfg(feature = "stand-in")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandInPlace {
    pub parent: String,
    pub user: u32,
    pub sweep: Option<u32>,
    pub mode: u32,
}

/// How much a [`TreeOp::ReadFiles`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadLimits {
    pub max_files: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
}

/// One operation on a place. Every `rel` is relative and has no `..`; the warden checks it and
/// the place's worker checks it again. The result comes back on a pipe ([`crate::frames`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TreeOp {
    Stat {
        rel: String,
    },
    ReadDir {
        rel: String,
    },
    Read {
        rel: String,
        max: u64,
    },
    ReadFiles {
        rel: String,
        limits: ReadLimits,
    },
    List {
        rel: String,
        dirs: bool,
    },
    CreateDirAll {
        rel: String,
        mode: u32,
    },
    /// The `len` bytes of the file come on a second pipe.
    Write {
        rel: String,
        len: u64,
        mode: u32,
        replace_dir: bool,
    },
    RemoveFile {
        rel: String,
    },
    RemoveTree {
        rel: String,
    },
    RemoveUnexpected,
    /// Everything in the place, before the warden removes it. Only the warden asks for it.
    Clear,
}

impl TreeOp {
    /// The path the operation names, if it names one.
    #[must_use]
    pub fn rel(&self) -> Option<&str> {
        match self {
            Self::Stat { rel }
            | Self::ReadDir { rel }
            | Self::Read { rel, .. }
            | Self::ReadFiles { rel, .. }
            | Self::List { rel, .. }
            | Self::CreateDirAll { rel, .. }
            | Self::Write { rel, .. }
            | Self::RemoveFile { rel }
            | Self::RemoveTree { rel } => Some(rel),
            Self::RemoveUnexpected | Self::Clear => None,
        }
    }

    /// Whether bytes go to the worker with it.
    #[must_use]
    pub fn takes_input(&self) -> bool {
        matches!(self, Self::Write { .. })
    }
}

/// The longest `rel`, in bytes.
pub const MAX_REL: usize = 4096;

/// Checks that `rel` names something below a place: relative, plain names (a `.` is skipped),
/// no `..`, no NUL, within [`MAX_REL`]. The empty path names the place itself.
pub fn plain_rel(rel: &str) -> Result<(), String> {
    if rel.len() > MAX_REL || rel.contains('\0') {
        return Err(format!(
            "the path {rel:?} is over {MAX_REL} bytes or holds a NUL"
        ));
    }
    let plain = std::path::Path::new(rel).components().all(|c| {
        matches!(
            c,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )
    });
    if !plain || rel.split('/').any(|name| name == "..") {
        return Err(format!(
            "the path {rel:?} is not a relative path of plain names"
        ));
    }
    Ok(())
}

/// A request to a place's worker, from the warden. The descriptors that follow are the write
/// end of the pipe the result goes to and, when `input`, the read end of the one the bytes
/// come on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: u64,
    pub op: TreeOp,
    pub input: bool,
}

/// A worker's answer to a [`Task`]: taken, and running, or refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Taken {
    pub id: u64,
    pub refused: Option<String>,
}

/// Tests only: a start of any program as a stand-in user, which only a private warden of a
/// `stand-in` build accepts.
#[cfg(feature = "stand-in")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandIn {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: Option<String>,
    pub stdin: Stdio,
    pub stdout: Stdio,
    pub stderr: Stdio,
    pub user: Option<u32>,
    pub sweep: Option<u32>,
    pub terminal: Option<TermSize>,
}

/// A request to the warden.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Op {
    /// Start a row's program in a process group of its own.
    Spawn(SpawnSpec),
    /// Tests only: start a stand-in.
    #[cfg(feature = "stand-in")]
    SpawnAs(StandIn),
    /// Answer when the child has exited, without reaping it.
    Wait(Handle),
    /// Signal the child and its group now.
    Kill(Handle),
    /// Signal the group, reap the child and, if it was its user's last, sweep the user.
    End(Handle),
    /// End every process of a user. The warden bounds the limit by its own.
    Sweep { uid: u32, limit_ms: u64 },
    /// Make a place and start its worker.
    MakePlace(PlaceSpec),
    /// Tests only: make a stand-in place.
    #[cfg(feature = "stand-in")]
    MakePlaceAs(StandInPlace),
    /// One operation on a place; the answer is the caller's ends of its pipes.
    Place { place: Handle, op: TreeOp },
    /// End the place's worker, empty the place and remove it.
    DropPlace(Handle),
    /// The builder's end of its channel to the HA broker, given once.
    Broker,
    /// The read end of the pipe that holds the builder's add-on options, given once.
    Options,
    /// Tests only: hold the lock a sweep of the user holds, until `Unhold`.
    #[cfg(feature = "stand-in")]
    Hold { uid: u32 },
    #[cfg(feature = "stand-in")]
    Unhold { uid: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub op: Op,
}

/// How a child ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Exit {
    Code(i32),
    Signal { signal: i32, core: bool },
}

/// The most pids a [`Sweep`] lists, so its answer always fits in one packet.
pub const MAX_LEFT: usize = 256;

/// What a sweep found at its end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sweep {
    /// Processes of the user seen over the whole sweep.
    pub seen: usize,
    /// Processes of the user still alive when the sweep stopped, at most [`MAX_LEFT`].
    pub left: Vec<u32>,
    /// How many more were alive than `left` lists.
    #[serde(default)]
    pub more: usize,
}

impl Sweep {
    /// A sweep that saw `seen` processes and left `left`, listing at most [`MAX_LEFT`].
    #[must_use]
    pub fn of(seen: usize, mut left: Vec<u32>) -> Self {
        let more = left.len().saturating_sub(MAX_LEFT);
        left.truncate(MAX_LEFT);
        Self { seen, left, more }
    }
}

/// One descriptor that comes with a started child.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum End {
    /// The write end of its standard input.
    Stdin,
    /// The read end of its standard output.
    Stdout,
    /// The read end of its standard error.
    Stderr,
    /// The master side of its terminal.
    Master,
}

/// A started child. The descriptors follow in the order of `ends`, which lists each kind at
/// most once and in the order of [`End`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spawned {
    pub handle: Handle,
    /// For display; never accepted back.
    pub pid: u32,
    pub ends: Vec<End>,
}

/// A place the warden made: its handle, its path (where its user's programs start) and its
/// worker's pid, for display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Made {
    pub handle: Handle,
    pub path: String,
    pub pid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    Spawned(Spawned),
    Exited(Exit),
    Done,
    Swept(Sweep),
    Refused(String),
    Made(Made),
    /// A place operation was taken. The read end of the result's pipe follows and, when
    /// `input`, the write end of the pipe the bytes go on.
    Opened {
        input: bool,
    },
    /// The builder's end of its channel to the HA broker follows. The pid is for display.
    Broker {
        pid: u32,
    },
    /// The read end of the pipe that holds the builder's add-on options follows.
    Options,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    pub id: u64,
    pub answer: Answer,
}

/// A message and the number of descriptors it says travel with it.
pub trait Carries {
    fn id(&self) -> u64;
    fn fds(&self) -> usize;
}

impl Carries for Request {
    fn id(&self) -> u64 {
        self.id
    }

    fn fds(&self) -> usize {
        0
    }
}

impl Carries for Reply {
    fn id(&self) -> u64 {
        self.id
    }

    fn fds(&self) -> usize {
        match &self.answer {
            Answer::Spawned(s) => s.ends.len(),
            Answer::Opened { input } => 1 + usize::from(*input),
            Answer::Broker { .. } | Answer::Options => 1,
            _ => 0,
        }
    }
}

/// One piece of a message on a channel whose messages may be larger than a packet: the HA
/// broker's. The pieces of a message share its id, number from 0 and end with `last`; `data` is
/// the message's bytes in base64. No piece carries a descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Piece {
    pub id: u64,
    pub seq: u32,
    pub last: bool,
    pub data: String,
}

impl Carries for Piece {
    fn id(&self) -> u64 {
        self.id
    }

    fn fds(&self) -> usize {
        0
    }
}

/// The one message the warden's first step leaves its second, on the socket that is the second
/// step's standard input: the read ends of the HA broker's handoff pipe and of the builder's
/// options pipe follow, in that order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Handed {
    pub supervisor_socket: bool,
}

impl Carries for Handed {
    fn id(&self) -> u64 {
        0
    }

    fn fds(&self) -> usize {
        2
    }
}

impl Carries for Task {
    fn id(&self) -> u64 {
        self.id
    }

    fn fds(&self) -> usize {
        1 + usize::from(self.input)
    }
}

impl Carries for Taken {
    fn id(&self) -> u64 {
        self.id
    }

    fn fds(&self) -> usize {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rel_is_relative_and_made_of_plain_names() {
        for good in ["", "a", "a/b.txt", "./a", "a/./b", ".hidden", "..x"] {
            assert!(plain_rel(good).is_ok(), "{good:?}");
        }
        for bad in ["/etc/shadow", "..", "a/../b", "a/..", "../x", "a\0b"] {
            let why = plain_rel(bad).unwrap_err();
            assert!(!why.is_empty(), "{bad:?}");
        }
        assert!(plain_rel(&"a".repeat(MAX_REL + 1)).is_err());
    }

    #[test]
    fn an_opened_place_answer_carries_its_pipes() {
        for (input, fds) in [(false, 1), (true, 2)] {
            let reply = Reply {
                id: 1,
                answer: Answer::Opened { input },
            };
            assert_eq!(reply.fds(), fds);
            let task = Task {
                id: 1,
                op: TreeOp::RemoveUnexpected,
                input,
            };
            assert_eq!(task.fds(), fds);
        }
    }

    #[test]
    fn the_broker_answer_carries_one_descriptor_and_a_piece_none() {
        let reply = Reply {
            id: 1,
            answer: Answer::Broker { pid: 7 },
        };
        assert_eq!(reply.fds(), 1);
        let options = Reply {
            id: 2,
            answer: Answer::Options,
        };
        assert_eq!(options.fds(), 1);
        assert_eq!(
            Handed {
                supervisor_socket: false
            }
            .fds(),
            2
        );
        let piece = Piece {
            id: 3,
            seq: 0,
            last: true,
            data: String::new(),
        };
        assert_eq!((piece.id(), piece.fds()), (3, 0));
    }

    /// Finding 10: however many processes a sweep leaves, its answer fits in one packet.
    #[test]
    fn a_sweep_that_leaves_any_number_of_processes_fits_in_one_answer() {
        let sweep = Sweep::of(200_000, (0..100_000).map(|n| u32::MAX - n).collect());
        assert_eq!(sweep.left.len(), MAX_LEFT);
        assert_eq!(sweep.more, 100_000 - MAX_LEFT);
        let reply = Reply {
            id: u64::MAX,
            answer: Answer::Swept(sweep),
        };
        let bytes = serde_json::to_vec(&reply).unwrap();
        assert!(
            bytes.len() < crate::channel::MAX_PACKET,
            "{} bytes",
            bytes.len()
        );
    }
}
