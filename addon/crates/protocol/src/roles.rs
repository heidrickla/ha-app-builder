//! The check of a received descriptor against the one role it may have.

use std::os::fd::BorrowedFd;

use rustix::fs::{FileType, OFlags, fcntl_getfl, fstat, fstatfs, major, minor};
use rustix::net::SocketType;

/// What a received descriptor is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The read end of a pipe the peer made: a child's standard output or error.
    PipeRead,
    /// The write end of a pipe the peer made: a child's standard input.
    PipeWrite,
    /// The master side of a pseudo-terminal from `/dev/ptmx`.
    PtyMaster,
    /// One end of a `SOCK_SEQPACKET` socket pair the peer made: a channel.
    Channel,
}

/// The device numbers of `/dev/ptmx`, which every pseudo-terminal master is opened from.
const PTMX: (u32, u32) = (5, 2);

/// The file system of every anonymous pipe (`PIPEFS_MAGIC`); a named FIFO lies on another.
/// Wide enough for `f_type`, which is signed on some targets and unsigned on others.
const PIPEFS_MAGIC: i128 = 0x5049_5045;

/// The status flags a pipe end the peer made may carry: none beyond its access mode.
const PIPE_FLAGS: OFlags = OFlags::APPEND.union(OFlags::NONBLOCK);

/// Checks `fd` against `role`: its type, its owner, its access mode and status flags, and that
/// it is not an `O_PATH` descriptor. A pipe must be an anonymous one (on the pipe file system,
/// not a FIFO with a name), blocking and not appending, and belong to `owner`, the uid of the
/// process that made it; a terminal master must belong to root, who owns `/dev/ptmx`; a channel
/// must be a `SOCK_SEQPACKET` socket of `owner`'s. Anything else (a directory, a socket of
/// another kind, a regular file, another device, the slave side of a terminal) is refused.
pub fn check_role(fd: BorrowedFd<'_>, role: Role, owner: u32) -> Result<(), String> {
    let flags = fcntl_getfl(fd).map_err(|e| format!("cannot read the descriptor's flags: {e}"))?;
    if flags.contains(OFlags::PATH) {
        return Err("an O_PATH descriptor".to_owned());
    }
    let stat = fstat(fd).map_err(|e| format!("cannot stat the descriptor: {e}"))?;
    let kind = FileType::from_raw_mode(stat.st_mode);
    let access = flags & OFlags::RWMODE;
    let (want_kind, want_access, want_owner) = match role {
        Role::PipeRead => (FileType::Fifo, OFlags::RDONLY, owner),
        Role::PipeWrite => (FileType::Fifo, OFlags::WRONLY, owner),
        Role::PtyMaster => (FileType::CharacterDevice, OFlags::RDWR, 0),
        Role::Channel => (FileType::Socket, OFlags::RDWR, owner),
    };
    if kind != want_kind {
        return Err(format!("a {kind:?} where a {role:?} belongs"));
    }
    if access != want_access {
        return Err(format!("{role:?} opened with access {access:?}"));
    }
    if stat.st_uid != want_owner {
        return Err(format!(
            "{role:?} owned by uid {} instead of {want_owner}",
            stat.st_uid
        ));
    }
    match role {
        Role::PipeRead | Role::PipeWrite => {
            let fs = fstatfs(fd).map_err(|e| format!("cannot stat the pipe's file system: {e}"))?;
            if i128::from(fs.f_type) != PIPEFS_MAGIC {
                return Err(format!("{role:?} is a FIFO with a name, not a pipe"));
            }
            if flags.intersects(PIPE_FLAGS) {
                return Err(format!(
                    "{role:?} carries the flags {:?}",
                    flags & PIPE_FLAGS
                ));
            }
        }
        Role::PtyMaster => {
            let device = (major(stat.st_rdev), minor(stat.st_rdev));
            if device != PTMX {
                return Err(format!("device {device:?} is not a terminal master"));
            }
            // Only the master side has a slave's name (TIOCGPTN); it proves it is not a slave.
            rustix::pty::ptsname(fd, Vec::new())
                .map_err(|e| format!("not a terminal master: {e}"))?;
        }
        Role::Channel => {
            let kind = rustix::net::sockopt::socket_type(fd)
                .map_err(|e| format!("cannot read the socket's type: {e}"))?;
            if kind != SocketType::SEQPACKET {
                return Err(
                    "a socket that is not SOCK_SEQPACKET where a channel belongs".to_owned(),
                );
            }
        }
    }
    Ok(())
}
