//! Ending every process of a user, which the warden does.

use std::time::Duration;

use protocol::{Answer, Op, Sweep, pids_of_uid};

use crate::conn;

/// Ends every process of `uid`, bounded by `limit`. The warden runs a helper that becomes the
/// user and signals all its processes at once, so a user at its process limit cannot stop it;
/// where it may not become the user, the helper stops and kills them one by one. The sweep
/// holds the user's lock in the warden, so a child of the user that is being started waits for
/// it and is not swept. Blocking.
#[must_use]
pub fn sweep_uid(uid: u32, limit: Duration) -> Sweep {
    rootfs::blocking::check("supervise::sweep_uid");
    if uid == 0 {
        return Sweep::of(0, Vec::new());
    }
    let limit_ms = u64::try_from(limit.as_millis()).unwrap_or(u64::MAX);
    match conn::request_blocking(Op::Sweep { uid, limit_ms }) {
        Ok((Answer::Swept(sweep), _)) => sweep,
        answered => {
            tracing::warn!(uid, ?answered, "the warden did not sweep the user");
            Sweep::of(0, pids_of_uid(uid))
        }
    }
}
