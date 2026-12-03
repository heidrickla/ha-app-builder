//! [`Tree`]: an open directory and the operations on what lies below it.
//!
//! Every operation resolves its path relative to the directory descriptor, name by name, with
//! no link followed, and checks the object it opened (`fstat` on the descriptor, never on the
//! path again). A path is relative and made of plain names; `..` is refused.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};

use rustix::fs::{AtFlags, FileType, Mode, OFlags, ResolveFlags, Stat, Uid};
use rustix::io::Errno;

use crate::blocking::check;
use crate::links::open_one_name;
use crate::trusted::is_trusted_owner;

/// How a path below a [`Tree`] is resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strategy {
    /// One `openat2` call: the kernel refuses every link and every step out of the tree.
    Openat2,
    /// An `openat` per name with `O_NOFOLLOW`, for a kernel or a seccomp profile without
    /// `openat2`.
    Walk,
}

const UNKNOWN: u8 = 0;
const USE_OPENAT2: u8 = 1;
const USE_WALK: u8 = 2;
static STRATEGY: AtomicU8 = AtomicU8::new(UNKNOWN);

impl Strategy {
    /// Forces a strategy for every tree in the process; the attack tests run both.
    pub fn force(strategy: Option<Self>) {
        let value = match strategy {
            None => UNKNOWN,
            Some(Self::Openat2) => USE_OPENAT2,
            Some(Self::Walk) => USE_WALK,
        };
        STRATEGY.store(value, Ordering::SeqCst);
    }

    fn current() -> Self {
        if STRATEGY.load(Ordering::SeqCst) == USE_WALK {
            Self::Walk
        } else {
            Self::Openat2
        }
    }
}

/// What a name is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Symlink,
    /// A pipe, socket or device.
    Other,
}

impl Kind {
    fn of(mode: u32) -> Self {
        match FileType::from_raw_mode(mode) {
            FileType::RegularFile => Self::File,
            FileType::Directory => Self::Dir,
            FileType::Symlink => Self::Symlink,
            _ => Self::Other,
        }
    }
}

/// `fstat` of an object, as the tree saw it when it opened it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Meta {
    pub kind: Kind,
    pub size: u64,
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
    pub links: u64,
    /// The device and inode: what the object is, whatever name it has.
    pub dev: u64,
    pub ino: u64,
}

/// The link count of `stat`; its type differs between the two architectures.
#[allow(clippy::useless_conversion)]
fn links_of(stat: &Stat) -> u64 {
    u64::from(stat.st_nlink)
}

/// The device and inode of `stat`; their types differ between the two architectures.
#[allow(clippy::useless_conversion)]
fn identity_of(stat: &Stat) -> (u64, u64) {
    (u64::from(stat.st_dev), u64::from(stat.st_ino))
}

impl Meta {
    fn of(stat: &Stat) -> Self {
        let (dev, ino) = identity_of(stat);
        Self {
            kind: Kind::of(stat.st_mode),
            size: u64::try_from(stat.st_size).unwrap_or(0),
            uid: stat.st_uid,
            gid: stat.st_gid,
            mode: stat.st_mode & 0o7777,
            links: links_of(stat),
            dev,
            ino,
        }
    }
}

/// A directory the add-on works in, whoever holds it open: a [`Tree`] of root's own, or a
/// place a worker of its lower user works in (`supervise::Place`). Every operation is a
/// [`Tree`]'s, with its rules: a relative path of plain names, no link followed.
pub trait Dir: Send + Sync + std::fmt::Debug {
    /// Its path, for messages and as the working directory of a program that runs in it.
    fn path(&self) -> &Path;
    /// As [`Tree::stat`].
    fn stat(&self, rel: &Path) -> io::Result<Meta>;
    /// As [`Tree::read_dir`].
    fn read_dir(&self, rel: &Path) -> io::Result<Vec<DirEntry>>;
    /// As [`Tree::read`].
    fn read(&self, rel: &Path, max: u64) -> io::Result<Vec<u8>>;
    /// As [`Tree::read_files`].
    fn read_files(&self, rel: &Path, limits: Limits) -> io::Result<BTreeMap<String, Vec<u8>>>;
    /// As [`Tree::list`].
    fn list(&self, rel: &Path, dirs: bool) -> io::Result<Vec<Listed>>;
    /// As [`Tree::create_dir_all`].
    fn create_dir_all(&self, rel: &Path, mode: u32) -> io::Result<()>;
    /// As [`Tree::write`].
    fn write(&self, rel: &Path, bytes: &[u8], opts: WriteOpts) -> io::Result<()>;
    /// As [`Tree::remove_file`].
    fn remove_file(&self, rel: &Path) -> io::Result<()>;
    /// As [`Tree::remove_tree`].
    fn remove_tree(&self, rel: &Path) -> io::Result<()>;
    /// As [`Tree::remove_unexpected`].
    fn remove_unexpected(&self) -> io::Result<Vec<String>>;
}

impl Dir for Tree {
    fn path(&self) -> &Path {
        Self::path(self)
    }

    fn stat(&self, rel: &Path) -> io::Result<Meta> {
        Self::stat(self, rel)
    }

    fn read_dir(&self, rel: &Path) -> io::Result<Vec<DirEntry>> {
        Self::read_dir(self, rel)
    }

    fn read(&self, rel: &Path, max: u64) -> io::Result<Vec<u8>> {
        Self::read(self, rel, max)
    }

    fn read_files(&self, rel: &Path, limits: Limits) -> io::Result<BTreeMap<String, Vec<u8>>> {
        Self::read_files(self, rel, limits)
    }

    fn list(&self, rel: &Path, dirs: bool) -> io::Result<Vec<Listed>> {
        Self::list(self, rel, dirs)
    }

    fn create_dir_all(&self, rel: &Path, mode: u32) -> io::Result<()> {
        Self::create_dir_all(self, rel, mode)
    }

    fn write(&self, rel: &Path, bytes: &[u8], opts: WriteOpts) -> io::Result<()> {
        Self::write(self, rel, bytes, opts)
    }

    fn remove_file(&self, rel: &Path) -> io::Result<()> {
        Self::remove_file(self, rel)
    }

    fn remove_tree(&self, rel: &Path) -> io::Result<()> {
        Self::remove_tree(self, rel)
    }

    fn remove_unexpected(&self) -> io::Result<Vec<String>> {
        Self::remove_unexpected(self)
    }
}

/// An entry of a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub name: OsString,
    pub kind: Kind,
}

/// An entry of a walk: the path below the walk's start, with `/` separators.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub path: String,
    pub kind: Kind,
    pub size: u64,
}

/// How much [`Tree::read_files`] reads before it gives up.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_files: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_files: 4096,
            max_file_bytes: 16 * 1024 * 1024,
            max_total_bytes: 64 * 1024 * 1024,
        }
    }
}

/// How [`Tree::write`] creates a file.
#[derive(Debug, Clone, Copy)]
pub struct WriteOpts {
    pub mode: u32,
    /// A directory at the target's name is removed, not an error.
    pub replace_dir: bool,
    /// The directory is synced after the rename, so the new name outlives a crash.
    pub sync_dir: bool,
}

impl WriteOpts {
    #[must_use]
    pub const fn new(mode: u32) -> Self {
        Self {
            mode,
            replace_dir: false,
            sync_dir: false,
        }
    }

    #[must_use]
    pub const fn syncing_dir(mut self) -> Self {
        self.sync_dir = true;
        self
    }

    #[must_use]
    pub const fn replacing_dirs(mut self) -> Self {
        self.replace_dir = true;
        self
    }
}

const MAX_DEPTH: usize = 256;

fn err(kind: io::ErrorKind, text: impl Into<String>) -> io::Error {
    io::Error::new(kind, text.into())
}

fn base_flags() -> OFlags {
    OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NOCTTY
}

/// Flags to open a directory for listing and as an anchor.
fn dir_flags() -> OFlags {
    base_flags() | OFlags::RDONLY | OFlags::DIRECTORY
}

/// Flags to open a regular file, a pipe included without waiting for a writer.
fn file_flags() -> OFlags {
    base_flags() | OFlags::RDONLY | OFlags::NONBLOCK
}

fn fstat(fd: impl AsFd) -> io::Result<Stat> {
    Ok(rustix::fs::fstat(fd)?)
}

/// The plain names of a relative path. `.` is skipped; `..`, a root and a prefix are refused.
fn names(rel: &Path) -> io::Result<Vec<&OsStr>> {
    let mut out = Vec::new();
    for part in rel.components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::CurDir => {}
            _ => {
                return Err(err(
                    io::ErrorKind::InvalidInput,
                    format!("{} is not a path below the tree", rel.display()),
                ));
            }
        }
    }
    Ok(out)
}

fn random_name() -> io::Result<String> {
    let mut bytes = [0_u8; 12];
    rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::empty())?;
    let mut name = String::from(".rootfs-");
    for b in bytes {
        let _ = write!(name, "{b:02x}");
    }
    name.push_str(".new");
    Ok(name)
}

/// A directory the caller holds open. It may belong to a lower user; the operations never
/// leave it.
#[derive(Debug)]
pub struct Tree {
    fd: OwnedFd,
    path: PathBuf,
}

impl Tree {
    /// Opens the directory at `path`. Every directory above it must be closed to lower users:
    /// owned by root (or by this process) and not writable by group or others, the sticky ones
    /// too. The directory itself may belong to anyone; that is what a tree is for.
    ///
    /// # Errors
    /// The path is not a directory, or an ancestor is not closed.
    pub fn open(path: &Path) -> io::Result<Self> {
        check("Tree::open");
        let real = std::fs::canonicalize(path)?;
        // Each directory on the way is held by `O_PATH`, so a lower user that may only pass
        // through one (mode 0711) still opens its own tree below it.
        let passing = base_flags() | OFlags::PATH | OFlags::DIRECTORY;
        let mut current = rustix::fs::openat(rustix::fs::CWD, "/", passing, Mode::empty())?;
        let mut walked = PathBuf::from("/");
        for part in real.components() {
            let Component::Normal(name) = part else {
                continue;
            };
            let stat = fstat(&current)?;
            if !closed(&stat) {
                return Err(err(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "{} is writable by a lower user, so nothing below it is safe to open as root{}",
                        walked.display(),
                        crate::walk::temp_hint(&walked)
                    ),
                ));
            }
            current = rustix::fs::openat(&current, name, passing, Mode::empty())?;
            walked.push(name);
        }
        Ok(Self {
            fd: rustix::fs::openat(&current, ".", dir_flags(), Mode::empty())?,
            path: real,
        })
    }

    /// The canonical path the tree was opened at, for messages and as the working directory
    /// of a program that runs in it. It is never used to reach the tree again.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The directory this process was started with as its standard output, as a tree; `path`
    /// is its name for messages. It is for the warden's place worker, which runs as the place's
    /// user and was handed the place open, so it never walks the path. Root opens trees only by
    /// [`Self::open`], which checks every directory above.
    ///
    /// # Errors
    /// This process is root, or its standard output is not a directory.
    pub fn inherited(path: &Path) -> io::Result<Self> {
        check("Tree::inherited");
        if crate::is_root() {
            return Err(err(
                io::ErrorKind::PermissionDenied,
                "root opens a tree by its path, never by a descriptor it was given",
            ));
        }
        let fd = rustix::io::fcntl_dupfd_cloexec(std::io::stdout(), 3)?;
        if Kind::of(fstat(&fd)?.st_mode) != Kind::Dir {
            return Err(err(
                io::ErrorKind::InvalidInput,
                "the standard output is not a directory",
            ));
        }
        Ok(Self {
            fd,
            path: path.to_path_buf(),
        })
    }

    /// Another handle on the same directory.
    ///
    /// # Errors
    /// The descriptor cannot be duplicated.
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            fd: self.fd.try_clone()?,
            path: self.path.clone(),
        })
    }

    /// The tree's own directory, `fstat`ed.
    ///
    /// # Errors
    /// The descriptor cannot be read.
    pub fn meta(&self) -> io::Result<Meta> {
        Ok(Meta::of(&fstat(&self.fd)?))
    }

    // ---- resolving ----

    fn open_at(&self, rel: &Path, flags: OFlags, mode: Mode) -> io::Result<OwnedFd> {
        let parts = names(rel)?;
        self.open_parts(&parts, flags, mode)
    }

    fn open_parts(&self, parts: &[&OsStr], flags: OFlags, mode: Mode) -> io::Result<OwnedFd> {
        if parts.is_empty() {
            return Ok(rustix::fs::openat(&self.fd, ".", flags, mode)?);
        }
        if Strategy::current() == Strategy::Openat2 {
            let joined: PathBuf = parts.iter().collect();
            match rustix::fs::openat2(
                &self.fd,
                &joined,
                flags,
                mode,
                ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
            ) {
                Ok(fd) => return Ok(fd),
                Err(Errno::NOSYS | Errno::PERM) => {
                    // A kernel or a seccomp profile without openat2: walk from now on.
                    STRATEGY.store(USE_WALK, Ordering::SeqCst);
                }
                Err(Errno::LOOP | Errno::XDEV) => {
                    return Err(err(
                        io::ErrorKind::InvalidInput,
                        format!("{} passes through a link", joined.display()),
                    ));
                }
                Err(e) => return Err(e.into()),
            }
        }
        let mut current = rustix::fs::openat(&self.fd, ".", dir_flags(), Mode::empty())?;
        for (i, name) in parts.iter().enumerate() {
            let last = i + 1 == parts.len();
            let next = if last {
                rustix::fs::openat(&current, *name, flags, mode)
            } else {
                rustix::fs::openat(&current, *name, dir_flags(), Mode::empty())
            };
            match next {
                Ok(fd) => current = fd,
                Err(Errno::LOOP) => {
                    return Err(err(
                        io::ErrorKind::InvalidInput,
                        format!("{} is a link", name.to_string_lossy()),
                    ));
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(current)
    }

    /// The directory that holds `rel` and its last name. `rel` names at least one thing.
    fn parent_of<'a>(&self, rel: &'a Path) -> io::Result<(OwnedFd, &'a OsStr)> {
        let parts = names(rel)?;
        let Some((last, dirs)) = parts.split_last() else {
            return Err(err(io::ErrorKind::InvalidInput, "the path names nothing"));
        };
        let parent = self.open_parts(dirs, dir_flags(), Mode::empty())?;
        Ok((parent, last))
    }

    // ---- looking ----

    /// What `rel` is, without following a link at its name.
    ///
    /// # Errors
    /// Nothing is there, or the path passes through a link.
    pub fn stat(&self, rel: &Path) -> io::Result<Meta> {
        check("Tree::stat");
        if names(rel)?.is_empty() {
            return self.meta();
        }
        let (parent, name) = self.parent_of(rel)?;
        Ok(Meta::of(&rustix::fs::statat(
            &parent,
            name,
            AtFlags::SYMLINK_NOFOLLOW,
        )?))
    }

    /// Whether something (a link included) is at `rel`.
    #[must_use]
    pub fn exists(&self, rel: &Path) -> bool {
        self.stat(rel).is_ok()
    }

    /// The entries of the directory `rel`, sorted by name.
    ///
    /// # Errors
    /// `rel` is not a directory of the tree.
    pub fn read_dir(&self, rel: &Path) -> io::Result<Vec<DirEntry>> {
        check("Tree::read_dir");
        let fd = self.open_at(rel, dir_flags(), Mode::empty())?;
        list(&fd)
    }

    /// Opens the directory `rel` as a tree of its own.
    ///
    /// # Errors
    /// `rel` is not a directory of the tree.
    pub fn open_dir(&self, rel: &Path) -> io::Result<Self> {
        check("Tree::open_dir");
        let path = names(rel)?
            .into_iter()
            .fold(self.path.clone(), |path, name| path.join(name));
        Ok(Self {
            fd: self.open_at(rel, dir_flags(), Mode::empty())?,
            path,
        })
    }

    /// Opens a regular file with one link for reading. A pipe, a device, a directory, a link
    /// and a file that has another name are refused.
    ///
    /// # Errors
    /// The file is not there or not of that kind.
    pub fn open_file(&self, rel: &Path) -> io::Result<crate::File> {
        check("Tree::open_file");
        let fd = open_regular(rel, || self.open_at(rel, file_flags(), Mode::empty()))?;
        Ok(crate::File::new(File::from(fd)))
    }

    /// The bytes of the regular file `rel`, at most `max`.
    ///
    /// # Errors
    /// As [`Self::open_file`], or the file is longer than `max`.
    pub fn read(&self, rel: &Path, max: u64) -> io::Result<Vec<u8>> {
        let file = self.open_file(rel)?;
        read_bounded(file, rel, max)
    }

    /// Every regular file below `rel` (the whole tree for an empty path), keyed by path with
    /// `/` separators. A link, a pipe, a device or a file with more than one link is an error:
    /// the caller commits or checks exactly these bytes.
    ///
    /// # Errors
    /// An entry is not a regular file, a limit is passed, or a read fails.
    pub fn read_files(&self, rel: &Path, limits: Limits) -> io::Result<BTreeMap<String, Vec<u8>>> {
        check("Tree::read_files");
        let dir = self.open_at(rel, dir_flags(), Mode::empty())?;
        let mut out = BTreeMap::new();
        let mut total = 0_u64;
        read_all(&dir, "", 0, limits, &mut total, &mut out)?;
        Ok(out)
    }

    /// The files and, with `dirs`, the directories below `rel`, sorted by path. Links and
    /// other kinds are left out, and an unreadable directory counts as empty.
    ///
    /// # Errors
    /// `rel` is not a directory of the tree.
    pub fn list(&self, rel: &Path, dirs: bool) -> io::Result<Vec<Listed>> {
        check("Tree::list");
        let dir = self.open_at(rel, dir_flags(), Mode::empty())?;
        let mut out = Vec::new();
        list_all(&dir, "", 0, dirs, &mut out);
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    // ---- changing ----

    /// Makes the directory `rel` (and its parents) with `mode`, exactly, whatever the umask.
    /// A directory already there is left as it is; anything else at a name is an error.
    ///
    /// # Errors
    /// A name is taken by something that is not a directory, or a directory cannot be made.
    pub fn create_dir_all(&self, rel: &Path, mode: u32) -> io::Result<()> {
        check("Tree::create_dir_all");
        let mut current = rustix::fs::openat(&self.fd, ".", dir_flags(), Mode::empty())?;
        for name in names(rel)? {
            current = match rustix::fs::mkdirat(&current, name, Mode::from_raw_mode(0o700)) {
                Ok(()) => {
                    let fd = rustix::fs::openat(&current, name, dir_flags(), Mode::empty())?;
                    rustix::fs::fchmod(&fd, Mode::from_raw_mode(mode))?;
                    fd
                }
                Err(Errno::EXIST) => rustix::fs::openat(&current, name, dir_flags(), Mode::empty())
                    .map_err(|e| {
                        if e == Errno::LOOP || e == Errno::NOTDIR {
                            err(
                                io::ErrorKind::AlreadyExists,
                                format!("{} exists and is not a directory", name.to_string_lossy()),
                            )
                        } else {
                            e.into()
                        }
                    })?,
                Err(e) => return Err(e.into()),
            };
        }
        Ok(())
    }

    /// Makes a new directory in the tree under a name that starts with `prefix` and ends in
    /// random hex, with `mode` exactly, and returns its name. The name is taken with `mkdirat`,
    /// which fails on any entry, so nothing prepared there is ever reused.
    ///
    /// # Errors
    /// The prefix is not a plain name, or no free name is found.
    pub fn create_unique_dir(&self, prefix: &str, mode: u32) -> io::Result<String> {
        check("Tree::create_unique_dir");
        if prefix.contains('/') || prefix == ".." {
            return Err(err(
                io::ErrorKind::InvalidInput,
                format!("{prefix} is not a plain name"),
            ));
        }
        for _ in 0..16 {
            // Twelve hex digits: a name taken is retried, and the paths below it stay short.
            let mut bytes = [0_u8; 6];
            rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::empty())?;
            let mut name = String::from(prefix);
            for b in bytes {
                let _ = write!(name, "{b:02x}");
            }
            match rustix::fs::mkdirat(&self.fd, name.as_str(), Mode::from_raw_mode(0o700)) {
                Ok(()) => {
                    let fd =
                        rustix::fs::openat(&self.fd, name.as_str(), dir_flags(), Mode::empty())?;
                    rustix::fs::fchmod(&fd, Mode::from_raw_mode(mode))?;
                    return Ok(name);
                }
                Err(Errno::EXIST) => {}
                Err(e) => return Err(e.into()),
            }
        }
        Err(err(io::ErrorKind::AlreadyExists, "no free name"))
    }

    /// Writes `bytes` as the file `rel`, replacing what is at the name. The bytes go to a
    /// new file under a random name made with `O_EXCL` (which fails on any entry, a link
    /// included) and are renamed over the target, so nothing prepared at the target or at a
    /// guessed temporary name is ever written through.
    ///
    /// # Errors
    /// The parent is not a directory of the tree, or the file cannot be written.
    pub fn write(&self, rel: &Path, bytes: &[u8], opts: WriteOpts) -> io::Result<()> {
        check("Tree::write");
        let (parent, name) = self.parent_of(rel)?;
        let tmp = random_name()?;
        let fd = rustix::fs::openat(
            &parent,
            tmp.as_str(),
            base_flags() | OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
            Mode::from_raw_mode(0o600),
        )?;
        let mut file = File::from(fd);
        let result = (|| {
            file.write_all(bytes)?;
            rustix::fs::fchmod(&file, Mode::from_raw_mode(opts.mode))?;
            file.sync_all()?;
            match rustix::fs::renameat(&parent, tmp.as_str(), &parent, name) {
                Err(Errno::ISDIR) if opts.replace_dir => {
                    remove_entry(&parent, name, 0)?;
                    rustix::fs::renameat(&parent, tmp.as_str(), &parent, name)?;
                }
                other => other?,
            }
            if opts.sync_dir {
                rustix::fs::fsync(&parent)?;
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = rustix::fs::unlinkat(&parent, tmp.as_str(), AtFlags::empty());
        }
        result
    }

    /// Moves `from` to `to`, replacing a file at `to`; a link at either name is moved or
    /// replaced as a link, never followed.
    ///
    /// # Errors
    /// A parent is not a directory of the tree, or the rename fails.
    pub fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        check("Tree::rename");
        let (from_parent, from_name) = self.parent_of(from)?;
        let (to_parent, to_name) = self.parent_of(to)?;
        Ok(rustix::fs::renameat(
            &from_parent,
            from_name,
            &to_parent,
            to_name,
        )?)
    }

    /// Removes the file or link `rel`; a directory is an error.
    ///
    /// # Errors
    /// Nothing is there, or it is a directory.
    pub fn remove_file(&self, rel: &Path) -> io::Result<()> {
        check("Tree::remove_file");
        let (parent, name) = self.parent_of(rel)?;
        Ok(rustix::fs::unlinkat(&parent, name, AtFlags::empty())?)
    }

    /// Removes the empty directory `rel`.
    ///
    /// # Errors
    /// The directory is not empty or not there.
    pub fn remove_dir(&self, rel: &Path) -> io::Result<()> {
        check("Tree::remove_dir");
        let (parent, name) = self.parent_of(rel)?;
        Ok(rustix::fs::unlinkat(&parent, name, AtFlags::REMOVEDIR)?)
    }

    /// Removes `rel` and everything below it; a link is removed, not followed. A name that is
    /// not there is not an error.
    ///
    /// # Errors
    /// An entry cannot be removed.
    pub fn remove_tree(&self, rel: &Path) -> io::Result<()> {
        check("Tree::remove_tree");
        let (parent, name) = self.parent_of(rel)?;
        remove_entry(&parent, name, 0)
    }

    /// Removes everything below the tree's root that is not a plain directory or a regular
    /// file with one link: links, pipes, devices and second names for files elsewhere. What
    /// stays is what [`Self::read_files`] accepts. Returns the paths removed.
    ///
    /// # Errors
    /// An entry cannot be removed.
    pub fn remove_unexpected(&self) -> io::Result<Vec<String>> {
        check("Tree::remove_unexpected");
        let mut removed = Vec::new();
        clean_all(&self.fd, "", 0, &mut removed)?;
        Ok(removed)
    }

    /// Gives the file or directory `rel` to `uid:gid`. A link, a pipe or a device is refused,
    /// and so is a file with more than one link, because the owner change would reach the
    /// other name too.
    ///
    /// # Errors
    /// Nothing usable is at `rel`.
    pub fn chown(&self, rel: &Path, uid: u32, gid: u32) -> io::Result<()> {
        check("Tree::chown");
        let fd = self.open_owned_target(rel)?;
        chown_fd(&fd, uid, gid)
    }

    /// [`Self::chown`] for the tree's own directory.
    ///
    /// # Errors
    /// The owner cannot be changed.
    pub fn chown_self(&self, uid: u32, gid: u32) -> io::Result<()> {
        check("Tree::chown_self");
        chown_fd(&self.fd, uid, gid)
    }

    /// Gives `rel` (the whole tree for an empty path) and everything below it to `uid:gid`,
    /// children before the directory that holds them. Links and other kinds are skipped.
    ///
    /// # Errors
    /// An entry cannot be changed, or has more than one link.
    pub fn chown_tree(&self, rel: &Path, uid: u32, gid: u32) -> io::Result<()> {
        check("Tree::chown_tree");
        let dir = self.open_at(rel, dir_flags(), Mode::empty())?;
        chown_all(&dir, uid, gid, 0)?;
        chown_fd(&dir, uid, gid)
    }

    /// Sets the permission bits of the file or directory `rel`.
    ///
    /// # Errors
    /// Nothing usable is at `rel`.
    pub fn set_mode(&self, rel: &Path, mode: u32) -> io::Result<()> {
        check("Tree::set_mode");
        let fd = self.open_owned_target(rel)?;
        set_mode_fd(fd.as_fd(), mode)
    }

    /// [`Self::set_mode`] for the tree's own directory.
    ///
    /// # Errors
    /// The mode cannot be set.
    pub fn set_mode_self(&self, mode: u32) -> io::Result<()> {
        check("Tree::set_mode_self");
        set_mode_fd(self.fd.as_fd(), mode)
    }

    /// Opens `rel` for an owner or mode change: a directory, or a regular file with one link.
    fn open_owned_target(&self, rel: &Path) -> io::Result<OwnedFd> {
        let (parent, name) = self.parent_of(rel)?;
        let kind = Kind::of(rustix::fs::statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW)?.st_mode);
        let flags = match kind {
            Kind::Dir => dir_flags(),
            Kind::File => file_flags(),
            Kind::Symlink | Kind::Other => {
                return Err(err(
                    io::ErrorKind::InvalidInput,
                    format!("{} is not a file or a directory", rel.display()),
                ));
            }
        };
        let open = || -> io::Result<OwnedFd> {
            let fd = rustix::fs::openat(&parent, name, flags, Mode::empty())?;
            if Kind::of(fstat(&fd)?.st_mode) != kind {
                return Err(err(
                    io::ErrorKind::InvalidInput,
                    format!("{} changed while it was opened", rel.display()),
                ));
            }
            Ok(fd)
        };
        let fd = if kind == Kind::File {
            open_one_name(rel, open, |fd| Ok(links_of(&fstat(fd)?)))?
        } else {
            open()?
        };
        Ok(fd)
    }
}

/// Whether lower users cannot add, replace or rename the entries of a directory with this
/// `fstat`: owned by root or this process, and not writable by group or others. A sticky
/// directory is not closed: a lower user can still add a name to it first.
fn closed(stat: &Stat) -> bool {
    Kind::of(stat.st_mode) == Kind::Dir
        && is_trusted_owner(stat.st_uid)
        && stat.st_mode & 0o022 == 0
}

/// Opens a regular file with one name by `open`; see [`crate::links`].
fn open_regular(rel: &Path, open: impl FnMut() -> io::Result<OwnedFd>) -> io::Result<OwnedFd> {
    open_one_name(rel, open, |fd| {
        let stat = fstat(fd)?;
        if Kind::of(stat.st_mode) != Kind::File {
            return Err(err(
                io::ErrorKind::InvalidInput,
                format!("{} is not a regular file", rel.display()),
            ));
        }
        Ok(links_of(&stat))
    })
}

fn read_bounded(file: impl io::Read, rel: &Path, max: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(err(
            io::ErrorKind::InvalidData,
            format!("{} is longer than {max} bytes", rel.display()),
        ));
    }
    Ok(bytes)
}

/// Sets the permission bits of `fd`, leaving them alone when they are already as asked. Only
/// the owner or `CAP_FOWNER` may change a mode, and the add-on keeps no `CAP_FOWNER`: so for an
/// object root gave away earlier, root takes it back with `CAP_CHOWN`, sets the mode and gives it
/// to the same owner again. A file's set-id bits would not survive that, so the result is checked.
pub(crate) fn set_mode_fd(fd: BorrowedFd<'_>, mode: u32) -> io::Result<()> {
    let before = fstat(fd)?;
    if before.st_mode & 0o7777 == mode {
        return Ok(());
    }
    let me = rustix::process::geteuid().as_raw();
    match rustix::fs::fchmod(fd, Mode::from_raw_mode(mode)) {
        Err(rustix::io::Errno::PERM) if before.st_uid != me => {
            let give = |uid: u32| {
                rustix::fs::fchown(
                    fd,
                    Some(Uid::from_raw(uid)),
                    Some(rustix::fs::Gid::from_raw(before.st_gid)),
                )
            };
            give(me)?;
            rustix::fs::fchmod(fd, Mode::from_raw_mode(mode))?;
            give(before.st_uid)?;
            if fstat(fd)?.st_mode & 0o7777 != mode {
                return Err(err(
                    io::ErrorKind::PermissionDenied,
                    format!("the mode {mode:o} did not survive giving the object back"),
                ));
            }
            Ok(())
        }
        other => Ok(other?),
    }
}

fn chown_fd(fd: &OwnedFd, uid: u32, gid: u32) -> io::Result<()> {
    Ok(rustix::fs::fchown(
        fd,
        Some(Uid::from_raw(uid)),
        Some(rustix::fs::Gid::from_raw(gid)),
    )?)
}

fn list(dir: &OwnedFd) -> io::Result<Vec<DirEntry>> {
    let mut reader = rustix::fs::Dir::read_from(dir)?;
    let mut out = Vec::new();
    while let Some(entry) = reader.read() {
        let entry = entry?;
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        if name == "." || name == ".." {
            continue;
        }
        let kind = match entry.file_type() {
            FileType::Unknown => {
                Kind::of(rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?.st_mode)
            }
            known => Kind::of(known.as_raw_mode()),
        };
        out.push(DirEntry {
            name: name.to_owned(),
            kind,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

fn join(prefix: &str, name: &OsStr) -> io::Result<String> {
    let name = name.to_str().ok_or_else(|| {
        err(
            io::ErrorKind::InvalidData,
            format!("file name {}", name.to_string_lossy()),
        )
    })?;
    Ok(if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}/{name}")
    })
}

fn read_all(
    dir: &OwnedFd,
    prefix: &str,
    depth: usize,
    limits: Limits,
    total: &mut u64,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> io::Result<()> {
    if depth > MAX_DEPTH {
        return Err(err(
            io::ErrorKind::InvalidData,
            "the tree is nested too deeply",
        ));
    }
    for entry in list(dir)? {
        let path = join(prefix, &entry.name)?;
        match entry.kind {
            Kind::Dir => {
                let sub =
                    rustix::fs::openat(dir, entry.name.as_os_str(), dir_flags(), Mode::empty())?;
                read_all(&sub, &path, depth + 1, limits, total, out)?;
            }
            Kind::File => {
                if out.len() >= limits.max_files {
                    return Err(err(io::ErrorKind::InvalidData, "too many files"));
                }
                let fd = open_regular(Path::new(&path), || {
                    Ok(rustix::fs::openat(
                        dir,
                        entry.name.as_os_str(),
                        file_flags(),
                        Mode::empty(),
                    )?)
                })?;
                let room = limits
                    .max_file_bytes
                    .min(limits.max_total_bytes.saturating_sub(*total));
                let bytes = read_bounded(File::from(fd), Path::new(&path), room)?;
                *total += bytes.len() as u64;
                out.insert(path, bytes);
            }
            Kind::Symlink | Kind::Other => {
                return Err(err(
                    io::ErrorKind::InvalidData,
                    format!("{path} is not a regular file"),
                ));
            }
        }
    }
    Ok(())
}

fn list_all(dir: &OwnedFd, prefix: &str, depth: usize, dirs: bool, out: &mut Vec<Listed>) {
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(entries) = list(dir) else {
        return;
    };
    for entry in entries {
        let Ok(path) = join(prefix, &entry.name) else {
            continue;
        };
        match entry.kind {
            Kind::Dir => {
                if dirs {
                    out.push(Listed {
                        path: path.clone(),
                        kind: Kind::Dir,
                        size: 0,
                    });
                }
                if let Ok(sub) =
                    rustix::fs::openat(dir, entry.name.as_os_str(), dir_flags(), Mode::empty())
                {
                    list_all(&sub, &path, depth + 1, dirs, out);
                }
            }
            Kind::File => {
                let size =
                    rustix::fs::statat(dir, entry.name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW)
                        .map_or(0, |s| u64::try_from(s.st_size).unwrap_or(0));
                out.push(Listed {
                    path,
                    kind: Kind::File,
                    size,
                });
            }
            Kind::Symlink | Kind::Other => {}
        }
    }
}

/// Removes the entry `name` of `parent`, a directory with everything in it.
fn clean_all(
    dir: &OwnedFd,
    prefix: &str,
    depth: usize,
    removed: &mut Vec<String>,
) -> io::Result<()> {
    if depth > MAX_DEPTH {
        return Err(err(
            io::ErrorKind::InvalidData,
            "the tree is nested too deeply",
        ));
    }
    for entry in list(dir)? {
        let path = join(prefix, &entry.name)?;
        let stat = rustix::fs::statat(dir, entry.name.as_os_str(), AtFlags::SYMLINK_NOFOLLOW)?;
        match Kind::of(stat.st_mode) {
            Kind::Dir => {
                let sub =
                    rustix::fs::openat(dir, entry.name.as_os_str(), dir_flags(), Mode::empty())?;
                clean_all(&sub, &path, depth + 1, removed)?;
            }
            Kind::File if stat.st_nlink == 1 => {}
            // No name is left: the entry went between the listing and the check.
            Kind::File if stat.st_nlink == 0 => {
                tracing::debug!("{path} lost its name while the tree was cleaned; left alone");
            }
            Kind::File | Kind::Symlink | Kind::Other => {
                remove_entry(dir, &entry.name, depth + 1)?;
                removed.push(path);
            }
        }
    }
    Ok(())
}

fn remove_entry(parent: &OwnedFd, name: &OsStr, depth: usize) -> io::Result<()> {
    if depth > MAX_DEPTH {
        return Err(err(
            io::ErrorKind::InvalidData,
            "the tree is nested too deeply",
        ));
    }
    match rustix::fs::unlinkat(parent, name, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => return Ok(()),
        Err(Errno::ISDIR | Errno::PERM) => {}
        Err(e) => return Err(e.into()),
    }
    let dir = match rustix::fs::openat(parent, name, dir_flags(), Mode::empty()) {
        Ok(dir) => dir,
        Err(Errno::NOENT) => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    // The owner of the tree may keep adding entries while it is emptied; a few passes end it.
    for _ in 0..8 {
        for entry in list(&dir)? {
            remove_entry(&dir, &entry.name, depth + 1)?;
        }
        match rustix::fs::unlinkat(parent, name, AtFlags::REMOVEDIR) {
            Ok(()) | Err(Errno::NOENT) => return Ok(()),
            Err(Errno::NOTEMPTY) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Err(err(
        io::ErrorKind::DirectoryNotEmpty,
        format!("{} keeps filling up", name.to_string_lossy()),
    ))
}

fn chown_all(dir: &OwnedFd, uid: u32, gid: u32, depth: usize) -> io::Result<()> {
    if depth > MAX_DEPTH {
        return Err(err(
            io::ErrorKind::InvalidData,
            "the tree is nested too deeply",
        ));
    }
    for entry in list(dir)? {
        let flags = match entry.kind {
            Kind::Dir => dir_flags(),
            Kind::File => file_flags(),
            Kind::Symlink | Kind::Other => continue,
        };
        let fd = rustix::fs::openat(dir, entry.name.as_os_str(), flags, Mode::empty())?;
        let stat = fstat(&fd)?;
        if Kind::of(stat.st_mode) != entry.kind {
            return Err(err(
                io::ErrorKind::InvalidInput,
                "an entry changed while it was opened",
            ));
        }
        if entry.kind == Kind::Dir {
            chown_all(&fd, uid, gid, depth + 1)?;
            chown_fd(&fd, uid, gid)?;
        } else {
            if stat.st_nlink == 0 {
                tracing::debug!(
                    "{} lost its name while the tree was handed over; left alone",
                    entry.name.to_string_lossy()
                );
                continue;
            }
            if stat.st_nlink != 1 {
                return Err(err(
                    io::ErrorKind::InvalidInput,
                    format!("{} has another name", entry.name.to_string_lossy()),
                ));
            }
            chown_fd(&fd, uid, gid)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let tree = Tree::open(dir.path()).unwrap();
        tree.write(Path::new("meta.json"), b"old", WriteOpts::new(0o644))
            .unwrap();
        let writer = tree.try_clone().unwrap();
        once_after_open(move || {
            writer
                .write(Path::new("meta.json"), b"new", WriteOpts::new(0o644))
                .unwrap();
        });
        assert_eq!(tree.read(Path::new("meta.json"), 100).unwrap(), b"new");
    }

    #[test]
    fn a_second_name_removed_and_the_file_replaced_during_the_open_never_reads_the_old_file() {
        let dir = crate::tempdir();
        let tree = Tree::open(dir.path()).unwrap();
        tree.write(Path::new("one"), b"old", WriteOpts::new(0o644))
            .unwrap();
        std::fs::hard_link(dir.path().join("one"), dir.path().join("two")).unwrap();
        assert!(tree.read(Path::new("one"), 100).is_err());
        let (writer, second) = (tree.try_clone().unwrap(), dir.path().join("two"));
        once_after_open(move || {
            std::fs::remove_file(&second).unwrap();
            writer
                .write(Path::new("one"), b"new", WriteOpts::new(0o644))
                .unwrap();
        });
        assert_eq!(tree.read(Path::new("one"), 100).unwrap(), b"new");
    }
}
