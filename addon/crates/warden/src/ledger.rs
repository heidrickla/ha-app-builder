//! The live children of each swept user, and the lock that serializes starts against sweeps.
//!
//! A swept user has one lock. It is held while a child of that user is started and counted,
//! and while the last child is taken out of the count and the user is swept, so a sweep never
//! runs against a child that is being started, and a child is never counted while a sweep runs.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

type Slot = Arc<Mutex<usize>>;

static USERS: Mutex<BTreeMap<u32, Slot>> = Mutex::new(BTreeMap::new());

fn slot(uid: u32) -> Slot {
    USERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(uid)
        .or_default()
        .clone()
}

/// Runs `work` with the lock of `uid` held, given the number of that user's live children.
pub(crate) fn with_user<R>(uid: u32, work: impl FnOnce(&mut usize) -> R) -> R {
    let slot = slot(uid);
    let mut live = slot.lock().unwrap_or_else(PoisonError::into_inner);
    work(&mut live)
}

/// Every user that has had a lock in this process: the users this warden has counted or swept.
#[cfg(any(test, feature = "stand-in"))]
pub(crate) fn known_users() -> Vec<u32> {
    USERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .keys()
        .copied()
        .collect()
}

/// Starts something with the lock of `sweep`'s user held and counts it as that user's child
/// before the lock is let go. A sweep of the user that is running makes this wait for it, and
/// a sweep that begins later finds the child counted and does not run.
pub(crate) fn launch<T>(
    sweep: Option<u32>,
    start: impl FnOnce() -> std::io::Result<T>,
) -> std::io::Result<T> {
    match sweep {
        Some(uid) => with_user(uid, |live| {
            let started = start()?;
            *live += 1;
            Ok(started)
        }),
        None => start(),
    }
}

/// Takes one child out of its user's count and, if none is left, runs `sweep` with the lock
/// still held. Under the lock the count is the whole truth: a child started meanwhile is in it,
/// and then nothing is swept.
pub(crate) fn release(uid: u32, sweep: impl FnOnce()) {
    with_user(uid, |live| {
        *live = live.saturating_sub(1);
        if *live == 0 {
            sweep();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const UID: u32 = 3_900_000_001;

    fn live(uid: u32) -> usize {
        with_user(uid, |live| *live)
    }

    #[test]
    fn a_start_that_fails_is_not_counted() {
        let started = launch::<()>(Some(UID), || Err(std::io::Error::other("no")));
        assert!(started.is_err());
        assert_eq!(live(UID), 0);
    }

    #[test]
    fn the_last_release_sweeps_and_an_earlier_one_does_not() {
        let uid = UID + 1;
        launch(Some(uid), || Ok(())).unwrap();
        launch(Some(uid), || Ok(())).unwrap();
        let mut swept = 0;
        release(uid, || swept += 1);
        assert_eq!((live(uid), swept), (1, 0));
        release(uid, || swept += 1);
        assert_eq!((live(uid), swept), (0, 1));
    }

    #[test]
    fn a_start_with_no_swept_user_is_never_counted() {
        launch(None, || Ok(())).unwrap();
        assert!(!known_users().contains(&0));
    }
}
