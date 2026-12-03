//! What a sweep counts: the live processes of a user, read from `/proc`. The warden's sweep and
//! the builder read the same definition.

/// The live processes whose real or effective user is `uid`, other than this one. A zombie is
/// dead: it holds an exit status for its parent and nothing else.
#[must_use]
pub fn pids_of_uid(uid: u32) -> Vec<u32> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let own = std::process::id();
    dir.flatten()
        .filter_map(|entry| {
            let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
            (pid != own && owned_by(pid, uid)).then_some(pid)
        })
        .collect()
}

/// Whether `pid` is alive and its real or effective user is `uid`.
#[must_use]
pub fn owned_by(pid: u32, uid: u32) -> bool {
    let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) else {
        return false;
    };
    let field = |name: &str| status.lines().find_map(|l| l.strip_prefix(name));
    let zombie = field("State:").is_some_and(|s| s.trim_start().starts_with('Z'));
    let mut ids = field("Uid:")
        .map(|l| l.split_whitespace().take(2).map(str::parse::<u32>))
        .into_iter()
        .flatten();
    let matches = ids.any(|id| id.is_ok_and(|id| id == uid));
    matches && !zombie
}
