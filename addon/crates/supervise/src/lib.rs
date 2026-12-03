//! Starting and ending the processes of the add-on (architecture section 2, "Processes").
//!
//! The invariant: every child the builder starts is in a process group of its own, counted
//! under its user, and ends when its owner ends it or lets go of it, whatever it did meanwhile.
//! The warden (`crates/warden`) keeps it; this crate is the builder's side of the channel to
//! it (`crates/protocol`), and the only way the add-on asks for a process:
//!
//! - [`spawn`], [`spawn_pty`] and [`output`] send a [`Spec`] to the warden as a start of the
//!   row of its table that the spec's program names (`programs::STARTS`, [`row_request`]). The
//!   warden takes the program, the user and the environment's fixed values from the row, checks
//!   the rest against the row's rules, vets the program when it is root, starts it in a new
//!   group, holds it by pidfd and answers with an opaque handle and the ends of its pipes or
//!   its terminal. Each received descriptor is checked against its role before it is used.
//! - A [`Child`] or [`PtyChild`] ends its group when it is ended or dropped: the warden kills
//!   the group, reaps the child and, when it was the last child of a lower user, sweeps that
//!   user. A start whose caller went away is ended the same way when its answer comes.
//! - [`sweep_uid`] asks the warden to end every process of a user. The warden execs a helper
//!   that becomes the user and signals all its processes at once, starting no program.
//! - [`Place`] is a directory the warden made for a lower user. Every operation on it is one
//!   request that the place's worker, running as that user, does; a start whose directory is
//!   a live place goes with the place's handle, and the warden enters the place's path.
//!
//! The channel is the builder's standard input, where the warden that started the builder put
//! it; one writer thread sends on it. A stand-in build, for tests only, starts a warden of its
//! own (`ab-warden serve`) when no warden started the process. Each swept user has one lock in
//! the warden, held while a child is started and counted and while the last child's end
//! sweeps, so a sweep never meets a child that is being started.

// This crate is one of the places that start processes: the warden, when none started it.
#![allow(clippy::disallowed_methods)]

mod conn;
mod place;
mod pty;
mod request;
mod spawn;
mod sweep;

pub use conn::{Killer, broker, connect, options, quiesce};
#[cfg(feature = "stand-in")]
pub use conn::{use_warden, warden_pid, while_user_locked};
pub use place::Place;
pub use protocol::{Sweep, pids_of_uid};
pub use pty::{MasterPty, Pty, PtyChild, PtySize, spawn_pty};
pub use request::row_request;
#[cfg(feature = "stand-in")]
pub use spawn::sweep_table_users;
pub use spawn::{Child, Io, Output, Spec, User, output, spawn};
pub use sweep::sweep_uid;

/// Whether this is a build for tests, with stand-in starts and a warden of its own. The add-on
/// is never one; its `--version` says so.
pub const STAND_IN: bool = cfg!(feature = "stand-in");
