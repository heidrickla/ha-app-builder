//! The one way the add-on's root process touches a file or a program that a lower user can
//! influence (architecture section 2, "Root and lower users").
//!
//! The invariant: root never opens, reads, writes, renames, changes the owner of, deletes or
//! executes anything by a path whose directory a lower user can write, or that lies below a
//! directory a lower user can write. Three pieces keep it:
//!
//! - [`Tree`] holds an open directory and does every operation relative to it with
//!   `openat2(RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS | RESOLVE_NO_MAGICLINKS)` (or, where the
//!   kernel or a seccomp profile refuses that call, a walk that opens each name with
//!   `O_NOFOLLOW`), so a swap to a link, a directory, a pipe or a hard link at any moment
//!   cannot lead outside the tree. Files that root reads are checked on the open descriptor:
//!   a regular file with one link.
//! - [`local`] is the path-based API for the builder's own private files. Each call first
//!   walks the path from `/` and refuses it when a directory on the way is owned by a lower
//!   user or writable by group or others; clippy forbids `std::fs` everywhere else.
//! - [`trusted_program`] vets a program root is about to run, by the same walk: every directory
//!   from `/` down and the file are owned by root (or this process) and writable by no one
//!   else.
//!
//! Every function here is blocking. Async code reaches them through [`blocking::run`]; called
//! from an async task otherwise, they panic in a debug build and log in a release one.

// This crate is the one place that calls the std file system and process APIs.
#![allow(clippy::disallowed_methods)]

// The add-on runs on Linux only, and every add-on crate but manifest-rules depends on this one.
#[cfg(not(target_os = "linux"))]
compile_error!("App Builder builds for Linux only: use the add-on image, WSL or a Linux host");

pub mod blocking;
mod file;
mod links;
pub mod local;
mod tree;
mod trusted;
mod walk;

pub use file::File;
pub use tree::{Dir, DirEntry, Kind, Limits, Listed, Meta, Strategy, Tree, WriteOpts};
pub use trusted::{Trusted, is_root, is_trusted_owner, trusted_program};

/// A directory for a unit test: under [`local::private_dir`], since `/tmp` is not closed.
#[cfg(test)]
pub(crate) fn tempdir() -> tempfile::TempDir {
    tempfile::tempdir_in(local::private_dir().unwrap()).unwrap()
}
