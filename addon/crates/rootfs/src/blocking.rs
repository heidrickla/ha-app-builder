//! The bridge from async code to the blocking file API. A call that reaches this crate from an
//! async task without passing through [`run`] stops the executor for as long as the disk takes,
//! so it is caught: a panic in a debug build (every test run), a logged error in a release one.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

thread_local! {
    static ALLOWED: Cell<u32> = const { Cell::new(0) };
}

struct Mark;

impl Mark {
    fn set() -> Self {
        ALLOWED.with(|a| a.set(a.get() + 1));
        Self
    }
}

impl Drop for Mark {
    fn drop(&mut self) {
        ALLOWED.with(|a| a.set(a.get() - 1));
    }
}

/// Runs `work` on the blocking pool. The only way async code may call this crate's API.
///
/// # Errors
/// The task panicked or was cancelled.
pub async fn run<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, tokio::task::JoinError> {
    tokio::task::spawn_blocking(move || {
        let _mark = Mark::set();
        work()
    })
    .await
}

/// Runs `work` on this thread and marks it as one that may block. For a thread that is not an
/// async task but sits under a runtime, such as a function the runtime's `block_on` calls.
pub fn allow_here<T>(work: impl FnOnce() -> T) -> T {
    let _mark = Mark::set();
    work()
}

/// Runs `work` on a thread of its own and marks that thread as one that may block. For
/// cleanup that a `Drop` on an async task cannot do inline. The thread is not joined.
pub fn detach(work: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || allow_here(work));
}

/// Called first by every blocking operation of this crate and of the crates built on it.
///
/// # Panics
/// In a debug build, when called on an async task that has not been allowed to block.
pub fn check(what: &'static str) {
    static SEEN: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
    let on_task = tokio::task::try_id().is_some();
    if !on_task || ALLOWED.with(|a| a.get() > 0) {
        return;
    }
    let message = format!(
        "{what} ran on an async task: call it through rootfs::blocking::run, or the executor stalls with the disk"
    );
    if cfg!(debug_assertions) {
        std::panic::panic_any(message);
    }
    if SEEN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(what)
    {
        tracing::error!("{message}");
    }
}
