//! Path-based file access for the builder's own private files: `/data/builder`, the add-on
//! options, the image. Every call first walks the path from `/` ([`crate::walk`]) and refuses it
//! when a directory on the way is not closed to lower users, a sticky one included, so a path can
//! never be pointed into a directory a lower user can write, declared or not. A call that reads
//! or changes a file's data or its owner and mode also requires a regular file with one link,
//! as [`crate::Tree`] does, so a second name that a lower user made for it leads nowhere. The
//! async guard applies too.

use std::ffi::OsString;
use std::fmt;
use std::fs::{Metadata, OpenOptions};
use std::io;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use rustix::fs::OFlags;

use crate::blocking::check;
use crate::links::open_one_name;
use crate::tree::{Kind, Tree, WriteOpts};
use crate::walk::{Leaf, walk};
use crate::{File, is_trusted_owner};

/// `descends` is set when the operation goes into the last name as a directory.
fn guard(what: &'static str, path: &Path, descends: bool) -> io::Result<()> {
    check(what);
    walk(path, Leaf::Entry { descends }).map(drop).map_err(|e| {
        if e.kind() == io::ErrorKind::PermissionDenied {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{what}: {e}; open it through a rootfs::Tree"),
            )
        } else {
            e
        }
    })
}

/// # Errors
/// The file cannot be read, or a directory on the way is not closed to lower users.
pub fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    use std::io::Read as _;
    guard("local::read", path.as_ref(), false)?;
    let mut bytes = Vec::new();
    open_single(path.as_ref(), OpenOptions::new().read(true))?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// # Errors
/// As [`read`], or the text is not UTF-8.
pub fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
    use std::io::Read as _;
    guard("local::read_to_string", path.as_ref(), false)?;
    let mut text = String::new();
    open_single(path.as_ref(), OpenOptions::new().read(true))?.read_to_string(&mut text)?;
    Ok(text)
}

/// Opens the file as `options` say, without waiting on a pipe, and refuses it unless it is a
/// regular file with one link. The check is on the open descriptor, so it holds for what is read;
/// a name replaced under the open is opened again (see [`crate::links`]).
fn open_single(path: &Path, options: &mut OpenOptions) -> io::Result<std::fs::File> {
    let options = options.custom_flags(nonblock());
    open_one_name(
        path,
        || {
            let file = options.open(path)?;
            regular(&file, path)?;
            Ok(file)
        },
        |file| Ok(file.metadata()?.nlink()),
    )
}

fn nonblock() -> i32 {
    i32::try_from(OFlags::NONBLOCK.bits()).unwrap_or(0)
}

fn regular(file: &std::fs::File, path: &Path) -> io::Result<()> {
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", path.display()),
        ));
    }
    Ok(())
}

/// Replaces the file whole: the bytes go to a new file beside it, made under a random name that
/// must not exist (`O_EXCL` beneath the open directory), which is renamed over the target, so a
/// reader on another thread sees the old file or the new one and never half of either. An
/// existing file keeps its mode.
///
/// # Errors
/// The file cannot be written, or a directory on the way is not closed to lower users.
pub fn write(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    let path = path.as_ref();
    guard("local::write", path, false)?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("the path has no file name"))?;
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let tree = Tree::open(parent)?;
    let name = Path::new(name);
    let mode = match tree.stat(name) {
        Ok(meta) if meta.kind == Kind::File => meta.mode,
        _ => 0o644,
    };
    tree.write(name, bytes.as_ref(), WriteOpts::new(mode))
}

/// # Errors
/// A directory cannot be made, or a directory on the way is not closed to lower users.
pub fn create_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
    guard("local::create_dir_all", path.as_ref(), false)?;
    std::fs::create_dir_all(path)
}

/// Makes the directory and its parents with `mode` (before the umask).
///
/// # Errors
/// A directory cannot be made, or a directory on the way is not closed to lower users.
pub fn create_dir_all_mode(path: impl AsRef<Path>, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    guard("local::create_dir_all_mode", path.as_ref(), false)?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(mode)
        .create(path)
}

/// # Errors
/// The directory cannot be made, or a directory on the way is not closed to lower users.
pub fn create_dir(path: impl AsRef<Path>) -> io::Result<()> {
    guard("local::create_dir", path.as_ref(), false)?;
    std::fs::create_dir(path)
}

/// # Errors
/// The file cannot be removed, or a directory on the way is not closed to lower users.
pub fn remove_file(path: impl AsRef<Path>) -> io::Result<()> {
    guard("local::remove_file", path.as_ref(), false)?;
    std::fs::remove_file(path)
}

/// # Errors
/// The directory is not empty or cannot be removed, or a directory on the way is not closed to lower users.
pub fn remove_dir(path: impl AsRef<Path>) -> io::Result<()> {
    guard("local::remove_dir", path.as_ref(), false)?;
    std::fs::remove_dir(path)
}

/// # Errors
/// An entry cannot be removed, or a directory on the way is not closed to lower users.
pub fn remove_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
    guard("local::remove_dir_all", path.as_ref(), true)?;
    std::fs::remove_dir_all(path)
}

/// An entry of a directory read by [`read_dir`]: its name and kind, read when the directory was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    dir: PathBuf,
    name: OsString,
    kind: Kind,
}

impl Entry {
    /// The path of the entry: the directory that was read, then the name.
    #[must_use]
    pub fn path(&self) -> PathBuf {
        self.dir.join(&self.name)
    }

    #[must_use]
    pub fn file_name(&self) -> OsString {
        self.name.clone()
    }

    /// What the name was when the directory was read (a link is not followed).
    #[must_use]
    pub fn kind(&self) -> Kind {
        self.kind
    }
}

/// The entries of a directory.
///
/// # Errors
/// The directory cannot be read, or a directory on the way is not closed to lower users.
pub fn read_dir(path: impl AsRef<Path>) -> io::Result<Vec<Entry>> {
    guard("local::read_dir", path.as_ref(), true)?;
    let dir = path.as_ref().to_path_buf();
    std::fs::read_dir(&dir)?
        .map(|entry| {
            let entry = entry?;
            let kind = entry.file_type()?;
            Ok(Entry {
                dir: dir.clone(),
                name: entry.file_name(),
                kind: if kind.is_file() {
                    Kind::File
                } else if kind.is_dir() {
                    Kind::Dir
                } else if kind.is_symlink() {
                    Kind::Symlink
                } else {
                    Kind::Other
                },
            })
        })
        .collect()
}

/// # Errors
/// The path does not exist, or is not closed to lower users.
pub fn metadata(path: impl AsRef<Path>) -> io::Result<Metadata> {
    guard("local::metadata", path.as_ref(), false)?;
    std::fs::metadata(path)
}

/// # Errors
/// The path does not exist, or is not closed to lower users.
pub fn symlink_metadata(path: impl AsRef<Path>) -> io::Result<Metadata> {
    guard("local::symlink_metadata", path.as_ref(), false)?;
    std::fs::symlink_metadata(path)
}

/// # Errors
/// The path does not exist, or is not closed to lower users.
pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    guard("local::canonicalize", path.as_ref(), false)?;
    std::fs::canonicalize(path)
}

/// # Errors
/// The rename fails, or a directory on the way of either path is not closed to lower users.
pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
    guard("local::rename", from.as_ref(), false)?;
    guard("local::rename", to.as_ref(), false)?;
    std::fs::rename(from, to)
}

/// Whether the path exists. These three answer whether a name is there and open nothing, so
/// they do not walk the path: a caller that goes on to use the file does so through a call that
/// does, and one that has to tell an unsafe directory from an absent name uses [`metadata`].
#[must_use]
pub fn exists(path: impl AsRef<Path>) -> bool {
    check("local::exists");
    std::fs::metadata(path).is_ok()
}

/// Whether the path is a regular file (links followed). See [`exists`].
#[must_use]
pub fn is_file(path: impl AsRef<Path>) -> bool {
    check("local::is_file");
    std::fs::metadata(path).is_ok_and(|m| m.is_file())
}

/// Whether the path is a directory (links followed). See [`exists`].
#[must_use]
pub fn is_dir(path: impl AsRef<Path>) -> bool {
    check("local::is_dir");
    std::fs::metadata(path).is_ok_and(|m| m.is_dir())
}

/// The bytes free to an unprivileged writer on the file system holding `path` (links
/// followed): a figure of the file system, nothing of the file. See [`exists`].
///
/// # Errors
/// The file system cannot be asked.
pub fn free_bytes(path: impl AsRef<Path>) -> io::Result<u64> {
    check("local::free_bytes");
    let fs = rustix::fs::statvfs(path.as_ref())?;
    Ok(fs.f_bavail.saturating_mul(fs.f_frsize))
}

/// Sets the mode of the file or directory; a file must have one link.
///
/// # Errors
/// The mode cannot be set, or a directory on the way is not closed to lower users.
pub fn set_mode(path: impl AsRef<Path>, mode: u32) -> io::Result<()> {
    guard("local::set_mode", path.as_ref(), false)?;
    let file = open_inode(path.as_ref(), false)?;
    crate::tree::set_mode_fd(std::os::fd::AsFd::as_fd(&file), mode)
}

/// Gives the path to `uid:gid`, following no link; a file must have one link.
///
/// # Errors
/// The owner cannot be changed, or a directory on the way is not closed to lower users.
pub fn chown(path: impl AsRef<Path>, uid: u32, gid: u32) -> io::Result<()> {
    guard("local::chown", path.as_ref(), false)?;
    match open_inode(path.as_ref(), true) {
        Ok(file) => Ok(rustix::fs::fchown(
            &file,
            Some(rustix::fs::Uid::from_raw(uid)),
            Some(rustix::fs::Gid::from_raw(gid)),
        )?),
        // A link at the name: it is the link that changes, and it holds no data to share.
        Err(e) if e.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) => {
            std::os::unix::fs::lchown(path, Some(uid), Some(gid))
        }
        Err(e) => Err(e),
    }
}

/// Opens what is at `path` to change its owner or mode through the descriptor, so the check of
/// its link count holds for what is changed. A directory has no other name.
fn open_inode(path: &Path, nofollow: bool) -> io::Result<std::fs::File> {
    let mut options = OpenOptions::new();
    let mut flags = nonblock();
    if nofollow {
        flags |= i32::try_from(OFlags::NOFOLLOW.bits()).unwrap_or(0);
    }
    let options = options.read(true).custom_flags(flags);
    open_one_name(
        path,
        || options.open(path),
        |file| {
            let meta = file.metadata()?;
            Ok(if meta.is_dir() { 1 } else { meta.nlink() })
        },
    )
}

/// Opens a file for reading.
///
/// # Errors
/// The file cannot be opened, or a directory on the way is not closed to lower users.
pub fn open(path: impl AsRef<Path>) -> io::Result<File> {
    guard("local::open", path.as_ref(), false)?;
    open_single(path.as_ref(), OpenOptions::new().read(true)).map(File::new)
}

/// Opens a file for appending, creating it with `mode`.
///
/// # Errors
/// The file cannot be opened, or a directory on the way is not closed to lower users.
pub fn open_append(path: impl AsRef<Path>, mode: u32) -> io::Result<File> {
    guard("local::open_append", path.as_ref(), false)?;
    open_single(
        path.as_ref(),
        OpenOptions::new().create(true).append(true).mode(mode),
    )
    .map(File::new)
}

/// Creates or truncates a file for writing with `mode`.
///
/// # Errors
/// The file cannot be opened, or a directory on the way is not closed to lower users.
pub fn create(path: impl AsRef<Path>, mode: u32) -> io::Result<File> {
    guard("local::create", path.as_ref(), false)?;
    // Truncated only after the check, so a file with a second name keeps its data.
    let file = open_single(
        path.as_ref(),
        OpenOptions::new().write(true).create(true).mode(mode),
    )?;
    file.set_len(0)?;
    Ok(File::new(file))
}

/// Creates a file that must not exist yet, with `mode`; it never opens or follows an entry
/// that is already there.
///
/// # Errors
/// The name is taken, or a directory on the way is not closed to lower users.
pub fn create_new(path: impl AsRef<Path>, mode: u32) -> io::Result<File> {
    guard("local::create_new", path.as_ref(), false)?;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .map(File::new)
}

/// The directory for files root keeps while a test or a development run lasts: a launcher copy,
/// a browser's run directories. Its name is short because a socket path below it (Chromium's)
/// may not pass 107 bytes. It is root's under `/run`, or the user's own under their runtime
/// directory when this process is not root, and no lower user can write it; it can be searched
/// by others, because a browser's user has to pass through it to its own directories. Made on
/// first use, and refused when what is there is not this process's own and closed.
///
/// # Errors
/// The directory cannot be made, or what is there is not safe.
pub fn private_dir() -> io::Result<PathBuf> {
    check("local::private_dir");
    let uid = rustix::process::geteuid().as_raw();
    let parent = if uid == 0 {
        PathBuf::from("/run")
    } else {
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| PathBuf::from(format!("/run/user/{uid}")))
    };
    let dir = parent.join("abt");
    match create_dir(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let tree = Tree::open(&dir)?;
    let meta = tree.meta()?;
    if !is_trusted_owner(meta.uid) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not this process's own", dir.display()),
        ));
    }
    tree.set_mode_self(0o711)?;
    Ok(dir)
}

/// Why a repository could not be opened or made.
#[derive(Debug)]
pub enum RepositoryError {
    /// A directory on the way is not closed to lower users, or the path is unusable.
    Path(io::Error),
    /// gix refused; the message is its own.
    Git(String),
}

impl fmt::Display for RepositoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Path(e) => e.fmt(f),
            Self::Git(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for RepositoryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Path(e) => Some(e),
            Self::Git(_) => None,
        }
    }
}

/// Opens the git repository at `path`; gix acts on the path as given, so it is walked first.
///
/// # Errors
/// A directory on the way is not closed to lower users, or gix cannot open the repository.
pub fn open_repository(path: impl AsRef<Path>) -> Result<gix::Repository, RepositoryError> {
    guard("local::open_repository", path.as_ref(), true).map_err(RepositoryError::Path)?;
    gix::open(path.as_ref()).map_err(|e| RepositoryError::Git(e.to_string()))
}

/// Makes a bare git repository at `path`; see [`open_repository`].
///
/// # Errors
/// A directory on the way is not closed to lower users, or gix cannot make the repository.
pub fn init_bare_repository(path: impl AsRef<Path>) -> Result<gix::Repository, RepositoryError> {
    guard("local::init_bare_repository", path.as_ref(), true).map_err(RepositoryError::Path)?;
    gix::init_bare(path.as_ref()).map_err(|e| RepositoryError::Git(e.to_string()))
}

#[cfg(test)]
mod tests {
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    fn chmod(path: &Path, mode: u32) {
        std::fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_directory_others_can_write_refuses_every_path_based_call_below_it() {
        let dir = crate::tempdir();
        let open = dir.path().join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::write(open.join("f"), "x").unwrap();
        chmod(&open, 0o777);
        let inside = open.join("f");
        assert_eq!(
            write(&inside, "x").unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(read(&inside).is_err());
        assert!(exists(&inside), "presence is reported, not refused");
        assert!(metadata(&inside).is_err());
        assert!(read_dir(&open).is_err());
        assert!(create_dir_all(open.join("a/b")).is_err());
        assert!(remove_dir_all(&open).is_err());
        chmod(&open, 0o755);
        assert_eq!(read_to_string(&inside).unwrap(), "x");
    }

    #[test]
    fn a_closed_directory_works_and_a_new_name_in_it_can_be_made() {
        let dir = crate::tempdir();
        let plain = dir.path().join("plain");
        write(&plain, "ok").unwrap();
        assert_eq!(read_to_string(&plain).unwrap(), "ok");
        create_dir_all(dir.path().join("a/b/c")).unwrap();
        assert!(is_dir(dir.path().join("a/b/c")));
        remove_dir_all(dir.path().join("a")).unwrap();
    }

    #[test]
    fn a_sticky_directory_is_refused_like_any_other_writable_one() {
        let dir = crate::tempdir();
        let sticky = dir.path().join("sticky");
        std::fs::create_dir(&sticky).unwrap();
        chmod(&sticky, 0o1777);
        assert!(write(sticky.join("f"), "x").is_err());
        assert!(create_new(sticky.join("g"), 0o600).is_err());
        assert!(create_dir(sticky.join("d")).is_err());
        let inner = sticky.join("inner");
        std::fs::create_dir(&inner).unwrap();
        chmod(&inner, 0o755);
        assert!(write(inner.join("f"), "x").is_err());
    }

    #[test]
    fn a_file_with_a_second_name_is_not_read_changed_or_truncated() {
        let dir = crate::tempdir();
        let one = dir.path().join("one");
        std::fs::write(&one, "data").unwrap();
        let two = dir.path().join("two");
        std::fs::hard_link(&one, &two).unwrap();
        assert!(read(&one).is_err());
        assert!(read_to_string(&two).is_err());
        assert!(open(&one).is_err());
        assert!(open_append(&one, 0o600).is_err());
        assert!(create(&one, 0o600).is_err());
        assert!(set_mode(&one, 0o600).is_err());
        assert!(chown(&one, 0, 0).is_err());
        assert_eq!(std::fs::read_to_string(&two).unwrap(), "data");
        // A write replaces the name and so leaves the other one as it was.
        write(&one, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&two).unwrap(), "data");
        assert_eq!(read_to_string(&one).unwrap(), "new");
    }

    /// Runs `hook` once, between the next open of this thread and the check of its link count.
    fn once_after_open(hook: impl FnOnce() + 'static) {
        let mut hook = Some(hook);
        crate::links::AFTER_OPEN.with(|h| {
            *h.borrow_mut() = Some(Box::new(move || {
                if let Some(run) = hook.take() {
                    run();
                }
            }));
        });
    }

    #[test]
    fn a_file_replaced_during_the_open_is_read_as_the_new_version() {
        let dir = crate::tempdir();
        let path = dir.path().join("meta.json");
        write(&path, "old").unwrap();
        let again = path.clone();
        once_after_open(move || write(&again, "new").unwrap());
        assert_eq!(read_to_string(&path).unwrap(), "new");
        let again = path.clone();
        once_after_open(move || write(&again, "newer").unwrap());
        assert_eq!(read(&path).unwrap(), b"newer");
    }

    #[test]
    fn a_name_that_keeps_being_replaced_is_refused_by_name() {
        let dir = crate::tempdir();
        let path = dir.path().join("meta.json");
        write(&path, "0").unwrap();
        let again = path.clone();
        crate::links::AFTER_OPEN.with(|h| {
            *h.borrow_mut() = Some(Box::new(move || write(&again, "x").unwrap()));
        });
        let e = read(&path).unwrap_err();
        crate::links::AFTER_OPEN.with(|h| *h.borrow_mut() = None);
        assert!(e.to_string().contains("was replaced during open"), "{e}");
    }

    /// The hole a count of 0 would open: a file opened while it has two names, the second name
    /// unlinked, the first replaced; the descriptor then holds the old file with no name at all.
    #[test]
    fn a_second_name_removed_and_the_file_replaced_during_the_open_never_reads_the_old_file() {
        let dir = crate::tempdir();
        let one = dir.path().join("one");
        let two = dir.path().join("two");
        write(&one, "old").unwrap();
        std::fs::hard_link(&one, &two).unwrap();
        // While the second name is there, the file is refused.
        assert!(read(&one).is_err());
        let (first, second) = (one.clone(), two.clone());
        once_after_open(move || {
            std::fs::remove_file(&second).unwrap();
            write(&first, "new").unwrap();
        });
        assert_eq!(read_to_string(&one).unwrap(), "new");
    }

    #[test]
    fn the_private_directory_is_closed_and_can_be_searched() {
        let dir = private_dir().unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o711);
        assert_eq!(private_dir().unwrap(), dir);
    }
}
