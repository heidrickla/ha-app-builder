//! The channel between the warden and the process it serves (architecture section 2,
//! "Processes").
//!
//! One message per packet of an `AF_UNIX` `SOCK_SEQPACKET` socket pair, as JSON, bounded in
//! size. File descriptors travel with a message as `SCM_RIGHTS`, and every receive is checked
//! the same way ([`Channel::recv`]): room for exactly the descriptors the message declares, so
//! nothing more of any kind arrives, nothing cut off, close-on-exec set. Each end has one
//! writer thread ([`Writer`]), so the thread that receives never waits on a send. A descriptor
//! that is kept is checked against its role ([`check_role`]) before it is used. Children are
//! named by opaque [`Handle`]s; a pid travels for display only.

// The channel is built on the socket and descriptor calls that clippy refuses elsewhere.
#![allow(clippy::disallowed_methods)]

mod channel;
pub mod frames;
mod procs;
mod roles;
pub mod start;
pub mod supervisor;
mod wire;

pub use channel::{Channel, MAX_FDS, MAX_PACKET, RecvError, Writer};
pub use procs::{owned_by, pids_of_uid};
pub use roles::{Role, check_role};
pub use wire::{
    Answer, Carries, End, Exit, Handed, Handle, MAX_LEFT, MAX_REL, Made, Op, Piece, PlaceSpec,
    ReadLimits, Reply, Request, SpawnSpec, Spawned, Stdio, Sweep, Taken, Task, TermSize, TreeOp,
    plain_rel,
};
#[cfg(feature = "stand-in")]
pub use wire::{StandIn, StandInPlace};

/// The system's monotonic clock in milliseconds. Every process of the add-on reads the same
/// clock, so a deadline one process sets is one another can keep.
#[must_use]
pub fn monotonic_ms() -> u64 {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    let secs = u64::try_from(now.tv_sec).unwrap_or(0);
    let millis = u64::try_from(now.tv_nsec).unwrap_or(0) / 1_000_000;
    secs.saturating_mul(1000).saturating_add(millis)
}
