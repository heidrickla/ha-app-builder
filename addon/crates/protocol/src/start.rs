//! The start of a process the warden execs as a user of its own (a place worker, the HA
//! broker): the facts it checks about itself before it takes a request, and the descriptors it
//! takes off its standard streams.

use std::collections::BTreeSet;
use std::io::{self, Read as _};
use std::os::fd::{AsFd as _, AsRawFd as _, BorrowedFd, OwnedFd};

use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;

/// The largest handoff the HA broker reads, in bytes.
pub const MAX_HANDOFF: usize = 64 * 1024;

/// The largest add-on options the builder reads, in bytes.
pub const MAX_OPTIONS: usize = 64 * 1024;

/// The descriptors this process has open, but the one that lists them. The listing owns that
/// descriptor; reading from a copy would list the copy.
pub fn open_descriptors() -> io::Result<BTreeSet<i32>> {
    let listing = rustix::fs::open(
        "/proc/self/fd",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let own = listing.as_raw_fd();
    let mut found = BTreeSet::new();
    for entry in rustix::fs::Dir::new(listing)? {
        let entry = entry?;
        if let Some(n) = entry
            .file_name()
            .to_str()
            .ok()
            .and_then(|n| n.parse::<i32>().ok())
            && n != own
        {
            found.insert(n);
        }
    }
    Ok(found)
}

/// The fields of /proc/self/status, each value's words joined by one space.
pub fn status() -> io::Result<Vec<(String, String)>> {
    let text = std::fs::read_to_string("/proc/self/status")?;
    Ok(text
        .lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| {
            (
                k.to_owned(),
                v.split_whitespace().collect::<Vec<_>>().join(" "),
            )
        })
        .collect())
}

/// Whether the environment is empty.
#[must_use]
pub fn env_is_empty() -> bool {
    std::env::vars_os().next().is_none()
}

/// The checks of a process that runs as `uid` and holds nothing else, with the facts they read
/// handed in, so each is tested on its own: only its three standard descriptors, the user's
/// four uids and gids, no supplementary group, no capability and an empty environment.
pub fn check_alone(
    uid: u32,
    fds: &BTreeSet<i32>,
    status: &[(String, String)],
    env_empty: bool,
) -> Result<(), String> {
    let others: Vec<i32> = fds.iter().copied().filter(|n| *n > 2).collect();
    if !others.is_empty() {
        return Err(format!(
            "it inherited descriptors besides its three: {others:?}"
        ));
    }
    let field = |key: &str| {
        status
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .ok_or_else(|| format!("its status has no {key}"))
    };
    let id = uid.to_string();
    let four = [id.as_str(); 4].join(" ");
    for key in ["Uid", "Gid"] {
        let value = field(key)?;
        if value != four {
            return Err(format!("its {key} is {value}, not {four}"));
        }
    }
    let groups = field("Groups")?;
    if !groups.is_empty() {
        return Err(format!("it has the groups {groups}"));
    }
    for key in ["CapInh", "CapPrm", "CapEff", "CapAmb"] {
        let value = field(key)?;
        if u64::from_str_radix(value, 16) != Ok(0) {
            return Err(format!("its {key} is {value}"));
        }
    }
    if !env_empty {
        return Err("it was given an environment".to_owned());
    }
    Ok(())
}

/// Reads this process's own facts and checks them with [`check_alone`].
pub fn check_self_alone(uid: u32) -> Result<(), String> {
    let fds = open_descriptors().map_err(|e| format!("cannot list its descriptors: {e}"))?;
    let status = status().map_err(|e| format!("cannot read its status: {e}"))?;
    check_alone(uid, &fds, &status, env_is_empty())
}

/// The real uid of this process.
#[must_use]
pub fn uid() -> u32 {
    rustix::process::getuid().as_raw()
}

/// Makes this process not dumpable: no process of its user may trace it or read its memory,
/// environ or descriptors through /proc without `CAP_SYS_PTRACE`.
pub fn not_dumpable() -> io::Result<()> {
    rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)?;
    Ok(())
}

/// A close-on-exec copy of `fd` above the standard streams, with `/dev/null` put in its place.
fn take(fd: BorrowedFd<'_>, stdin: bool) -> io::Result<OwnedFd> {
    let owned = rustix::io::fcntl_dupfd_cloexec(fd, 3)?;
    let null = std::fs::OpenOptions::new()
        .read(stdin)
        .write(!stdin)
        .open("/dev/null")?;
    if stdin {
        rustix::stdio::dup2_stdin(&null)?;
    } else {
        rustix::stdio::dup2_stdout(&null)?;
    }
    Ok(owned)
}

/// Takes standard input, the channel the warden gave this process.
pub fn take_stdin() -> io::Result<OwnedFd> {
    take(io::stdin().as_fd(), true)
}

/// Takes standard output, the read end of the pipe the warden gave this process.
pub fn take_stdout() -> io::Result<OwnedFd> {
    take(io::stdout().as_fd(), false)
}

/// Everything on the pipe `fd` until its writer closes it, refused beyond `max` bytes.
pub fn read_to_end(fd: OwnedFd, max: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let limit = u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1);
    std::fs::File::from(fd)
        .take(limit)
        .read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(io::Error::other(format!(
            "the pipe holds more than {max} bytes"
        )));
    }
    Ok(bytes)
}

/// A pipe that holds `bytes`, its write end closed: the read end, close-on-exec. Refused before
/// anything is written when `bytes` is over `max`, and when the pipe takes less, so the write
/// never waits for a reader that has not started yet. `what` names it in the refusal.
pub fn filled_pipe(bytes: &[u8], max: usize, what: &str) -> Result<OwnedFd, String> {
    if bytes.len() > max {
        return Err(format!(
            "the {what} is {} bytes, over the limit of {max}",
            bytes.len()
        ));
    }
    let (reader, writer) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)
        .map_err(|e| format!("cannot make the {what}'s pipe: {e}"))?;
    // Room for the limit where the kernel allows it; a full pipe is refused below.
    let _ = rustix::pipe::fcntl_setpipe_size(&writer, max);
    rustix::fs::fcntl_setfl(&writer, OFlags::NONBLOCK)
        .map_err(|e| format!("cannot make the {what}'s pipe: {e}"))?;
    let mut left = bytes;
    while !left.is_empty() {
        match rustix::io::write(&writer, left) {
            Ok(n) => left = &left[n..],
            Err(Errno::INTR) => {}
            Err(Errno::AGAIN) => {
                return Err(format!(
                    "the {what}'s pipe takes less than its {} bytes",
                    bytes.len()
                ));
            }
            Err(e) => return Err(format!("cannot write the {what}: {e}")),
        }
    }
    Ok(reader)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A handoff over the limit is refused, with the reason, before anything is
    /// written; one at the limit is written whole and read back.
    #[test]
    fn a_pipe_is_filled_within_its_limit_and_refused_over_it_before_a_write() {
        let at_limit = vec![b'x'; MAX_HANDOFF];
        let reader = filled_pipe(&at_limit, MAX_HANDOFF, "handoff").unwrap();
        assert_eq!(read_to_end(reader, MAX_HANDOFF).unwrap(), at_limit);
        let over = vec![b'x'; MAX_HANDOFF + 1];
        let why = filled_pipe(&over, MAX_HANDOFF, "handoff").unwrap_err();
        assert_eq!(
            why,
            format!(
                "the handoff is {} bytes, over the limit of {MAX_HANDOFF}",
                MAX_HANDOFF + 1
            )
        );
        // A pipe that takes less than what is written refuses instead of waiting: no pipe is
        // made as large as this limit, so it keeps its 64 KiB.
        let why = filled_pipe(&vec![b'x'; 128 * 1024], usize::MAX, "handoff").unwrap_err();
        assert!(why.contains("takes less"), "{why}");
    }

    fn good_status() -> Vec<(String, String)> {
        [
            ("Uid", "97001 97001 97001 97001"),
            ("Gid", "97001 97001 97001 97001"),
            ("Groups", ""),
            ("CapInh", "0000000000000000"),
            ("CapPrm", "0000000000000000"),
            ("CapEff", "0000000000000000"),
            ("CapAmb", "0000000000000000"),
        ]
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
    }

    fn three() -> BTreeSet<i32> {
        [0, 1, 2].into_iter().collect()
    }

    #[test]
    fn a_process_that_holds_only_its_user_passes_and_each_extra_fails() {
        check_alone(97_001, &three(), &good_status(), true).unwrap();
        let mut fds = three();
        fds.insert(7);
        assert!(
            check_alone(97_001, &fds, &good_status(), true)
                .unwrap_err()
                .contains("inherited")
        );
        for (row, value, word) in [
            (0, "97001 0 97001 97001", "Uid"),
            (1, "0 97001 97001 97001", "Gid"),
            (2, "27", "groups"),
            (5, "0000000000000001", "CapEff"),
            (6, "0000000000000400", "CapAmb"),
        ] {
            let mut status = good_status();
            status[row].1 = value.to_owned();
            let why = check_alone(97_001, &three(), &status, true).unwrap_err();
            assert!(why.contains(word), "{why}");
        }
        assert!(
            check_alone(97_001, &three(), &good_status(), false)
                .unwrap_err()
                .contains("environment")
        );
        assert!(check_alone(97_002, &three(), &good_status(), true).is_err());
    }

    #[test]
    fn a_pipe_is_read_to_its_end_within_the_limit() {
        use std::io::Write as _;
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(b"hello").unwrap();
        drop(writer);
        assert_eq!(read_to_end(OwnedFd::from(reader), 5).unwrap(), b"hello");
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(b"hello!").unwrap();
        drop(writer);
        assert!(read_to_end(OwnedFd::from(reader), 5).is_err());
    }
}
