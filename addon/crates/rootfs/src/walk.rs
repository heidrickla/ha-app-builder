//! The walk behind every path root uses without a directory descriptor: [`crate::trusted_program`]
//! and the path-based [`crate::local`] API. It resolves the path name by name from `/`, opening
//! each with `O_PATH | O_NOFOLLOW`, and refuses the path when a directory on the way, or a link
//! it passes through, could be changed by a lower user.
//!
//! A directory is closed when root (or this process) owns it and neither group nor others can
//! write it. Every directory on the way must be closed, the sticky ones too: a sticky directory
//! lets a lower user add names, and a name it adds first is one root might open.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{FileType, Mode, OFlags, Stat};

use crate::trusted::is_trusted_owner;

const MAX_LINKS: u32 = 40;

/// What the last name of a walked path must be.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Leaf {
    /// An executable regular file that root may run.
    Program,
    /// An entry that root reaches by the path, or a name it is about to make. `descends` is set
    /// when the operation goes into the entry as a directory.
    Entry { descends: bool },
}

pub(crate) fn refuse(path: &Path, why: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{} {why}{}", path.display(), temp_hint(path)),
    )
}

/// Names the cause when the refused directory is the temp directory: a test run that does not
/// have `TMPDIR` set to [`crate::local::private_dir`] (nextest's setup script sets it).
pub(crate) fn temp_hint(dir: &Path) -> &'static str {
    if dir == std::env::temp_dir() {
        "; TMPDIR is not the private test directory; run under nextest, which sets it"
    } else {
        ""
    }
}

fn open_path(dir: &OwnedFd, name: &OsStr) -> io::Result<OwnedFd> {
    Ok(rustix::fs::openat(
        dir,
        name,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?)
}

fn root_dir() -> io::Result<OwnedFd> {
    Ok(rustix::fs::openat(
        rustix::fs::CWD,
        "/",
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?)
}

fn is_dir(stat: &Stat) -> bool {
    FileType::from_raw_mode(stat.st_mode) == FileType::Directory
}

/// A directory that is root's and that no one else can write.
fn closed_dir(stat: &Stat) -> bool {
    is_dir(stat) && is_trusted_owner(stat.st_uid) && stat.st_mode & 0o022 == 0
}

fn joined(parts: &[OsString]) -> PathBuf {
    parts.iter().fold(PathBuf::from("/"), |p, n| p.join(n))
}

/// The names of `path` below `/`; a `..` stays a name, resolved against what is walked.
fn names(path: &Path) -> VecDeque<OsString> {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(name) => Some(name.to_owned()),
            Component::ParentDir => Some(OsString::from("..")),
            _ => None,
        })
        .collect()
}

/// Walks `path` and returns it with every link resolved, or says why root may not use it.
///
/// # Errors
/// A directory on the way, a link on the way or the leaf could be changed by a user that is
/// not root, or the leaf is not what `leaf` asks for.
pub(crate) fn walk(path: &Path, leaf: Leaf) -> io::Result<PathBuf> {
    let absolute;
    let path = if path.is_absolute() {
        path
    } else if matches!(leaf, Leaf::Program) {
        return Err(refuse(path, "is not an absolute path"));
    } else {
        absolute = std::env::current_dir()?.join(path);
        &absolute
    };
    if matches!(leaf, Leaf::Program) && path.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(refuse(path, "has a .. part"));
    }
    let mut queue = names(path);
    let mut current = root_dir()?;
    let mut resolved: Vec<OsString> = Vec::new();
    let mut links = 0;
    while let Some(name) = queue.pop_front() {
        if name == ".." {
            // `resolved` holds no link, so popping it is what the kernel's `..` does.
            resolved.pop();
            let rest = std::mem::take(&mut queue);
            queue = resolved.drain(..).chain(rest).collect();
            current = root_dir()?;
            continue;
        }
        let stat = rustix::fs::fstat(&current)?;
        if !closed_dir(&stat) {
            return Err(refuse(
                &joined(&resolved),
                "can be written by a user that is not root, and root would use something below it",
            ));
        }
        let entry = match open_path(&current, &name) {
            Ok(entry) => entry,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return match leaf {
                    Leaf::Program => Err(e),
                    Leaf::Entry { .. } => Ok(joined(&resolved).join(&name)),
                };
            }
            Err(e) => return Err(refuse(path, &format!("cannot be resolved: {e}"))),
        };
        let stat = rustix::fs::fstat(&entry)?;
        let last = queue.is_empty();
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::Symlink => {
                links += 1;
                if links > MAX_LINKS {
                    return Err(refuse(path, "passes through too many links"));
                }
                if !is_trusted_owner(stat.st_uid) {
                    return Err(refuse(path, "passes through a link that root does not own"));
                }
                let target = rustix::fs::readlinkat(&current, &name, Vec::new())?;
                let target = PathBuf::from(OsStr::from_bytes(target.to_bytes()));
                if target.is_absolute() {
                    resolved.clear();
                    current = root_dir()?;
                }
                for part in names(&target).into_iter().rev() {
                    queue.push_front(part);
                }
            }
            FileType::Directory => {
                // A leaf directory that the call goes into must be root's and closed.
                if last && matches!(leaf, Leaf::Entry { descends: true }) && !closed_dir(&stat) {
                    return Err(refuse(
                        &joined(&resolved).join(&name),
                        "is a directory a user that is not root can write, and root would use it",
                    ));
                }
                current = entry;
                resolved.push(name);
            }
            kind => {
                if !queue.is_empty() {
                    return Err(refuse(path, "has a file where a directory should be"));
                }
                match leaf {
                    Leaf::Program => {
                        if kind != FileType::RegularFile {
                            return Err(refuse(path, "is not a regular file"));
                        }
                        if !is_trusted_owner(stat.st_uid) {
                            return Err(refuse(path, "is not owned by root"));
                        }
                        if stat.st_mode & 0o022 != 0 {
                            return Err(refuse(path, "can be written by group or others"));
                        }
                        if stat.st_mode & 0o111 == 0 {
                            return Err(refuse(path, "is not executable"));
                        }
                    }
                    Leaf::Entry { .. } => {}
                }
                resolved.push(name);
                return Ok(joined(&resolved));
            }
        }
    }
    match leaf {
        Leaf::Program => Err(refuse(path, "is not a file")),
        Leaf::Entry { .. } => Ok(joined(&resolved)),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    use super::*;

    fn dir_with_mode(parent: &Path, name: &str, mode: u32) -> PathBuf {
        let dir = parent.join(name);
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
        dir
    }

    const ENTRY: Leaf = Leaf::Entry { descends: false };

    #[test]
    fn a_missing_name_in_a_closed_directory_is_fine_and_in_a_directory_others_can_write_is_not() {
        let base = crate::tempdir();
        let closed = dir_with_mode(base.path(), "closed", 0o755);
        assert!(walk(&closed.join("new"), ENTRY).is_ok());
        let open = dir_with_mode(base.path(), "open", 0o777);
        assert!(walk(&open.join("new"), ENTRY).is_err());
        assert!(walk(&open.join("a/b"), ENTRY).is_err());
    }

    #[test]
    fn a_directory_others_can_write_poisons_what_is_below_it_sticky_or_not() {
        let base = crate::tempdir();
        let open = dir_with_mode(base.path(), "open", 0o777);
        let inner = open.join("inner");
        std::fs::create_dir(&inner).unwrap();
        std::fs::write(open.join("file"), "x").unwrap();
        for mode in [0o777, 0o1777, 0o775, 0o1757] {
            std::fs::set_permissions(&open, std::fs::Permissions::from_mode(mode)).unwrap();
            for below in ["file", "missing", "inner/f"] {
                assert!(
                    walk(&open.join(below), ENTRY).is_err(),
                    "{below} below a directory of mode {mode:o}"
                );
            }
        }
    }

    #[test]
    fn a_refusal_of_the_temp_directory_says_what_to_do() {
        let text = refuse(&std::env::temp_dir(), "x").to_string();
        assert!(text.contains("run under nextest"), "{text}");
        assert!(
            !refuse(Path::new("/nowhere"), "x")
                .to_string()
                .contains("nextest")
        );
    }

    #[test]
    fn a_dotdot_is_resolved_against_the_walked_path_and_a_link_is_followed_when_root_made_it() {
        let base = crate::tempdir();
        let closed = dir_with_mode(base.path(), "closed", 0o755);
        let sub = dir_with_mode(&closed, "sub", 0o755);
        symlink("sub", closed.join("alias")).unwrap();
        let canonical = std::fs::canonicalize(&sub).unwrap();
        assert_eq!(
            walk(&closed.join("alias/../sub"), ENTRY).unwrap(),
            canonical
        );
        assert_eq!(walk(&closed.join("alias"), ENTRY).unwrap(), canonical);
        let open = dir_with_mode(base.path(), "open", 0o777);
        symlink(&open, closed.join("to-open")).unwrap();
        assert!(walk(&closed.join("to-open/x"), ENTRY).is_err());
    }
}
