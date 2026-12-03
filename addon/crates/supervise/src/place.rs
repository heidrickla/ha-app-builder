//! Places: directories the warden makes for a lower user, worked in only by a worker that runs
//! as that user. The builder holds a [`Place`] by an opaque handle and reaches what is in it
//! through [`rootfs::Dir`], each call one operation the warden hands to the place's worker; the
//! result comes back on a pipe the warden made. Nothing of the place is ever opened by the
//! builder, and a program started with the place as its directory gets it from the warden.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::io::{self, BufReader, Write as _};
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::ffi::OsStringExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use protocol::frames::{self, Frame, Kind, Outcome, read_frame};
use protocol::{Answer, Handle, Op, ReadLimits, Role, TreeOp, check_role};
use rootfs::{DirEntry, Limits, Listed, Meta, WriteOpts};

use crate::conn;

/// The live places, by path, so a start whose directory is one goes with its handle.
static LIVE: Mutex<Option<HashMap<PathBuf, Handle>>> = Mutex::new(None);

fn live() -> std::sync::MutexGuard<'static, Option<HashMap<PathBuf, Handle>>> {
    LIVE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The handle of the live place at `path`, if one is there.
pub(crate) fn at(path: &Path) -> Option<Handle> {
    live().as_ref().and_then(|places| places.get(path).copied())
}

/// A place the warden holds for this process: dropped, it is emptied and removed.
#[derive(Debug)]
pub struct Place {
    handle: Mutex<Option<Handle>>,
    path: PathBuf,
    pid: u32,
}

fn text(path: &Path) -> io::Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other(format!("{} is not UTF-8", path.display())))
}

fn rel_text(rel: &Path) -> io::Result<String> {
    text(rel)
}

impl Place {
    /// Asks the warden for a place of `kind` for `user`, under the kind's parent in the data
    /// directory; the add-on's warden takes only the kind's own user. A stand-in build asks its
    /// private warden for one under `parent`, for any user but root, counted and swept with the
    /// user when its specs sweep the table's users. Blocking.
    ///
    /// # Errors
    /// The warden refuses or cannot make it.
    pub fn make(kind: &'static programs::PlaceKind, parent: &Path, user: u32) -> io::Result<Self> {
        rootfs::blocking::check("supervise::Place::make");
        let op = Self::make_op(kind, parent, user)?;
        let (answer, _) = conn::request_blocking(op)?;
        let made = match answer {
            Answer::Made(made) => made,
            Answer::Refused(why) => return Err(io::Error::other(why)),
            other => return Err(io::Error::other(format!("the warden answered {other:?}"))),
        };
        let path = PathBuf::from(&made.path);
        live()
            .get_or_insert_with(HashMap::new)
            .insert(path.clone(), made.handle);
        Ok(Self {
            handle: Mutex::new(Some(made.handle)),
            path,
            pid: made.pid,
        })
    }

    #[cfg(feature = "stand-in")]
    fn make_op(kind: &programs::PlaceKind, parent: &Path, user: u32) -> io::Result<Op> {
        Ok(Op::MakePlaceAs(protocol::StandInPlace {
            parent: text(parent)?,
            user,
            sweep: crate::spawn::sweeps_table_users().then_some(user),
            mode: kind.mode,
        }))
    }

    // The stand-in build's twin above can fail, so both return a result.
    #[cfg(not(feature = "stand-in"))]
    #[allow(clippy::unnecessary_wraps)]
    fn make_op(kind: &programs::PlaceKind, _parent: &Path, user: u32) -> io::Result<Op> {
        Ok(Op::MakePlace(protocol::PlaceSpec {
            kind: kind.name.to_owned(),
            user,
        }))
    }

    /// The pid of the place's worker, for display.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    fn handle(&self) -> io::Result<Handle> {
        self.handle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .ok_or_else(|| io::Error::other("the place was removed"))
    }

    fn forget(&self) -> Option<Handle> {
        let handle = self
            .handle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(places) = live().as_mut() {
            places.remove(&self.path);
        }
        handle
    }

    /// Empties the place and removes it, and waits until it is gone. Blocking.
    ///
    /// # Errors
    /// The warden could not remove it.
    pub fn remove(&self) -> io::Result<()> {
        rootfs::blocking::check("supervise::Place::remove");
        let Some(handle) = self.forget() else {
            return Ok(());
        };
        match conn::request_blocking(Op::DropPlace(handle))?.0 {
            Answer::Done => Ok(()),
            Answer::Refused(why) => Err(io::Error::other(why)),
            other => Err(io::Error::other(format!("the warden answered {other:?}"))),
        }
    }

    /// One operation: sent to the warden, its input written and its result read, every frame
    /// within its limit. `max_bytes` bounds one bytes frame and `max_total` all of them.
    fn run(
        &self,
        op: TreeOp,
        input: Option<&[u8]>,
        max_bytes: u64,
        max_total: u64,
    ) -> io::Result<(Vec<Frame>, Outcome)> {
        let handle = self.handle()?;
        let (answer, fds) = conn::request_blocking(Op::Place { place: handle, op })?;
        match answer {
            Answer::Opened { input: given } if given == input.is_some() => {}
            Answer::Refused(why) => return Err(io::Error::other(why)),
            other => return Err(io::Error::other(format!("the warden answered {other:?}"))),
        }
        let owner = conn::conn()?.owner;
        let roles: &[Role] = if input.is_some() {
            &[Role::PipeRead, Role::PipeWrite]
        } else {
            &[Role::PipeRead]
        };
        if fds.len() != roles.len() {
            return Err(io::Error::other(
                "the warden sent the wrong number of pipes",
            ));
        }
        for (fd, role) in fds.iter().zip(roles) {
            check_role(fd.as_fd(), *role, owner).map_err(|why| {
                io::Error::other(format!("the warden's answer was refused: {why}"))
            })?;
        }
        let mut fds = fds.into_iter();
        let out: OwnedFd = fds
            .next()
            .ok_or_else(|| io::Error::other("no result pipe"))?;
        if let (Some(bytes), Some(pipe)) = (input, fds.next()) {
            let mut pipe = std::fs::File::from(pipe);
            pipe.write_all(bytes)?;
        }
        let mut reader = BufReader::new(std::fs::File::from(out));
        let mut frames = Vec::new();
        let mut total = 0_u64;
        loop {
            match read_frame(&mut reader, max_bytes)? {
                Frame::End(outcome) => {
                    // The worker closes the pipe after its outcome, so the task is over when
                    // its answer is read; anything after the outcome is not its answer.
                    if std::io::Read::read(&mut reader, &mut [0u8; 1])? != 0 {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "the place's worker sent more after its outcome",
                        ));
                    }
                    return Ok((frames, outcome));
                }
                Frame::Bytes(bytes) => {
                    total += bytes.len() as u64;
                    if total > max_total {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("the result is over the limit of {max_total} bytes"),
                        ));
                    }
                    frames.push(Frame::Bytes(bytes));
                }
                frame @ Frame::Path(_) => frames.push(frame),
            }
        }
    }

    /// An operation whose result is its outcome alone.
    fn outcome(&self, op: TreeOp) -> io::Result<Outcome> {
        let (_, outcome) = self.run(op, None, 0, 0)?;
        match outcome {
            Outcome::Fault { kind, message } => Err(frames::error_of(&kind, &message)),
            outcome => Ok(outcome),
        }
    }

    fn done(&self, op: TreeOp) -> io::Result<()> {
        match self.outcome(op)? {
            Outcome::Done => Ok(()),
            other => Err(unexpected(&other)),
        }
    }
}

fn unexpected(outcome: &Outcome) -> io::Error {
    io::Error::other(format!("the place's worker answered {outcome:?}"))
}

fn kind_of(kind: Kind) -> rootfs::Kind {
    match kind {
        Kind::File => rootfs::Kind::File,
        Kind::Dir => rootfs::Kind::Dir,
        Kind::Symlink => rootfs::Kind::Symlink,
        Kind::Other => rootfs::Kind::Other,
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        if let Some(handle) = self.forget()
            && let Ok(conn) = conn::conn()
        {
            conn.send_counted(Op::DropPlace(handle));
        }
    }
}

impl rootfs::Dir for Place {
    fn path(&self) -> &Path {
        &self.path
    }

    fn stat(&self, rel: &Path) -> io::Result<Meta> {
        rootfs::blocking::check("supervise::Place::stat");
        match self.outcome(TreeOp::Stat {
            rel: rel_text(rel)?,
        })? {
            Outcome::Stat(s) => Ok(Meta {
                kind: kind_of(s.kind),
                size: s.size,
                uid: s.uid,
                gid: s.gid,
                mode: s.mode,
                links: s.links,
                dev: s.dev,
                ino: s.ino,
            }),
            other => Err(unexpected(&other)),
        }
    }

    fn read_dir(&self, rel: &Path) -> io::Result<Vec<DirEntry>> {
        rootfs::blocking::check("supervise::Place::read_dir");
        match self.outcome(TreeOp::ReadDir {
            rel: rel_text(rel)?,
        })? {
            Outcome::Entries(entries) => Ok(entries
                .into_iter()
                .map(|e| DirEntry {
                    name: OsString::from_vec(e.name),
                    kind: kind_of(e.kind),
                })
                .collect()),
            other => Err(unexpected(&other)),
        }
    }

    fn read(&self, rel: &Path, max: u64) -> io::Result<Vec<u8>> {
        rootfs::blocking::check("supervise::Place::read");
        let op = TreeOp::Read {
            rel: rel_text(rel)?,
            max,
        };
        let (frames, outcome) = self.run(op, None, max, max)?;
        match outcome {
            Outcome::Done => {}
            Outcome::Fault { kind, message } => return Err(frames::error_of(&kind, &message)),
            other => return Err(unexpected(&other)),
        }
        match <[Frame; 1]>::try_from(frames) {
            Ok([Frame::Bytes(bytes)]) => Ok(bytes),
            _ => Err(io::Error::other("the place's worker sent no file")),
        }
    }

    fn read_files(&self, rel: &Path, limits: Limits) -> io::Result<BTreeMap<String, Vec<u8>>> {
        rootfs::blocking::check("supervise::Place::read_files");
        let op = TreeOp::ReadFiles {
            rel: rel_text(rel)?,
            limits: ReadLimits {
                max_files: limits.max_files,
                max_file_bytes: limits.max_file_bytes,
                max_total_bytes: limits.max_total_bytes,
            },
        };
        let (frames, outcome) =
            self.run(op, None, limits.max_file_bytes, limits.max_total_bytes)?;
        match outcome {
            Outcome::Done => {}
            Outcome::Fault { kind, message } => return Err(frames::error_of(&kind, &message)),
            other => return Err(unexpected(&other)),
        }
        let mut files = BTreeMap::new();
        let mut frames = frames.into_iter();
        while let Some(frame) = frames.next() {
            let (Frame::Path(path), Some(Frame::Bytes(bytes))) = (frame, frames.next()) else {
                return Err(io::Error::other(
                    "the place's worker sent a file without its path",
                ));
            };
            files.insert(path, bytes);
            if files.len() > limits.max_files {
                return Err(io::Error::other(format!(
                    "more than {} files",
                    limits.max_files
                )));
            }
        }
        Ok(files)
    }

    fn list(&self, rel: &Path, dirs: bool) -> io::Result<Vec<Listed>> {
        rootfs::blocking::check("supervise::Place::list");
        match self.outcome(TreeOp::List {
            rel: rel_text(rel)?,
            dirs,
        })? {
            Outcome::Walked(walked) => Ok(walked
                .into_iter()
                .map(|w| Listed {
                    path: w.path,
                    kind: kind_of(w.kind),
                    size: w.size,
                })
                .collect()),
            other => Err(unexpected(&other)),
        }
    }

    fn create_dir_all(&self, rel: &Path, mode: u32) -> io::Result<()> {
        rootfs::blocking::check("supervise::Place::create_dir_all");
        self.done(TreeOp::CreateDirAll {
            rel: rel_text(rel)?,
            mode,
        })
    }

    fn write(&self, rel: &Path, bytes: &[u8], opts: WriteOpts) -> io::Result<()> {
        rootfs::blocking::check("supervise::Place::write");
        let op = TreeOp::Write {
            rel: rel_text(rel)?,
            len: bytes.len() as u64,
            mode: opts.mode,
            replace_dir: opts.replace_dir,
        };
        let (_, outcome) = self.run(op, Some(bytes), 0, 0)?;
        match outcome {
            Outcome::Done => Ok(()),
            Outcome::Fault { kind, message } => Err(frames::error_of(&kind, &message)),
            other => Err(unexpected(&other)),
        }
    }

    fn remove_file(&self, rel: &Path) -> io::Result<()> {
        rootfs::blocking::check("supervise::Place::remove_file");
        self.done(TreeOp::RemoveFile {
            rel: rel_text(rel)?,
        })
    }

    fn remove_tree(&self, rel: &Path) -> io::Result<()> {
        rootfs::blocking::check("supervise::Place::remove_tree");
        self.done(TreeOp::RemoveTree {
            rel: rel_text(rel)?,
        })
    }

    fn remove_unexpected(&self) -> io::Result<Vec<String>> {
        rootfs::blocking::check("supervise::Place::remove_unexpected");
        match self.outcome(TreeOp::RemoveUnexpected)? {
            Outcome::Removed(removed) => Ok(removed),
            other => Err(unexpected(&other)),
        }
    }
}
