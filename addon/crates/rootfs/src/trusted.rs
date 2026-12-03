//! Vetting a program root is about to run. The file and every directory from `/` down to it
//! (and of every link on the way) must be owned by root or by this process and writable by no
//! one else, so no lower user can swap anything root resolves. The vetted path has no link left
//! in it; run that path, not the one that was asked for. The walk is [`crate::walk`].

use std::io;
use std::path::{Path, PathBuf};

use crate::blocking::check;
use crate::walk::{Leaf, walk};

/// Whether this process runs as root.
#[must_use]
pub fn is_root() -> bool {
    rustix::process::geteuid().is_root()
}

/// Whether files of `uid` are ones this process may rely on: root's and its own.
#[must_use]
pub fn is_trusted_owner(uid: u32) -> bool {
    uid == 0 || uid == rustix::process::geteuid().as_raw()
}

/// A program path that passed [`trusted_program`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trusted(PathBuf);

impl Trusted {
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// Resolves `path` to a file root may run, or says why it may not.
///
/// # Errors
/// A directory on the way, a link on the way or the file is owned by someone else or
/// writable by group or others, or the file is not an executable regular file.
pub fn trusted_program(path: &Path) -> io::Result<Trusted> {
    check("trusted_program");
    walk(path, Leaf::Program).map(Trusted)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    use super::*;

    fn script(dir: &Path, name: &str, mode: u32) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    #[test]
    fn a_file_in_closed_directories_resolves_and_a_link_is_followed_once_vetted() {
        let dir = crate::tempdir();
        let real = script(dir.path(), "tool", 0o755);
        let via = dir.path().join("alias");
        symlink("tool", &via).unwrap();
        let canonical = std::fs::canonicalize(&real).unwrap();
        assert_eq!(trusted_program(&real).unwrap().path(), canonical);
        assert_eq!(trusted_program(&via).unwrap().path(), canonical);
    }

    #[test]
    fn a_file_that_others_can_write_or_that_does_not_run_is_refused() {
        let dir = crate::tempdir();
        assert!(trusted_program(&script(dir.path(), "open", 0o757)).is_err());
        assert!(trusted_program(&script(dir.path(), "plain", 0o644)).is_err());
        assert!(trusted_program(&dir.path().join("missing")).is_err());
        assert!(trusted_program(Path::new("relative/tool")).is_err());
        assert!(trusted_program(&dir.path().join("../tool")).is_err());
    }

    #[test]
    fn a_directory_others_can_write_poisons_everything_below_it() {
        let dir = crate::tempdir();
        let open = dir.path().join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        let tool = script(&open, "tool", 0o755);
        assert!(trusted_program(&tool).is_err());
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(trusted_program(&tool).is_ok());
    }
}
