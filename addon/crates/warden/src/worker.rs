//! The place worker: `ab-warden place UID DEV INO PATH`. The warden execs it as the place's
//! user with the channel on standard input and the place open on standard output. Before it
//! takes a task it checks that it holds nothing else: no other descriptor, the user's uids and
//! gids and no others, no capability, an empty environment; and that the directory it holds is
//! the place the warden registered, by device, inode and owner. It then does each task beneath
//! that directory with `rootfs::Tree`, after checking the task's pipes and path again.

use std::collections::BTreeSet;
use std::io::{self, BufWriter, Read as _, Write as _};
use std::os::fd::{AsFd as _, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use protocol::frames::{Entry, Frame, Kind, Outcome, Stat, Walked, write_frame};
use protocol::{Channel, RecvError, Role, Taken, Task, TreeOp, Writer, check_role, plain_rel};
use rootfs::{Limits, Tree, WriteOpts};
use rustix::fs::{AtFlags, Mode, OFlags};

/// The most tasks a worker runs at once; one more is refused.
const MAX_TASKS: usize = 64;

/// The longest file a write takes.
const MAX_WRITE: u64 = 256 * 1024 * 1024;

/// How deep the emptying of a place goes.
const MAX_DEPTH: usize = 256;

/// What the worker is started with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Started {
    pub uid: u32,
    pub dev: u64,
    pub ino: u64,
    pub path: PathBuf,
}

impl Started {
    pub(crate) fn parse(words: &[&str]) -> Result<Self, String> {
        let [uid, dev, ino, path] = words else {
            return Err("place takes a uid, a device, an inode and a path".to_owned());
        };
        let number = |w: &str| {
            w.parse::<u64>()
                .map_err(|_| format!("{w:?} is not a number"))
        };
        Ok(Self {
            uid: uid.parse().map_err(|_| format!("{uid:?} is not a uid"))?,
            dev: number(dev)?,
            ino: number(ino)?,
            path: PathBuf::from(path),
        })
    }
}

/// The checks a worker makes before it takes a task, with the facts they read handed in, so
/// each is tested on its own.
pub(crate) fn check_start(
    started: &Started,
    fds: &BTreeSet<i32>,
    status: &[(String, String)],
    env_empty: bool,
) -> Result<(), String> {
    if started.uid == 0 {
        return Err("a place worker never runs as root".to_owned());
    }
    protocol::start::check_alone(started.uid, fds, status, env_empty)
}

/// Checks the directory it holds against the place the warden registered.
pub(crate) fn check_place(started: &Started, meta: &rootfs::Meta) -> Result<(), String> {
    if meta.kind != rootfs::Kind::Dir {
        return Err("what it holds is not a directory".to_owned());
    }
    if (meta.dev, meta.ino) != (started.dev, started.ino) {
        return Err(format!(
            "it holds device {} inode {}, not the place the warden registered",
            meta.dev, meta.ino
        ));
    }
    if meta.uid != started.uid {
        return Err(format!(
            "the place belongs to uid {}, not {}",
            meta.uid, started.uid
        ));
    }
    Ok(())
}

/// The worker's entry point.
pub(crate) fn main(words: &[&str]) -> ExitCode {
    match serve(words) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("ab-warden place: {why}");
            ExitCode::FAILURE
        }
    }
}

fn serve(words: &[&str]) -> Result<(), String> {
    let started = Started::parse(words)?;
    let fds = protocol::start::open_descriptors()
        .map_err(|e| format!("cannot list its descriptors: {e}"))?;
    let status = protocol::start::status().map_err(|e| format!("cannot read its status: {e}"))?;
    check_start(&started, &fds, &status, protocol::start::env_is_empty())?;
    // No process of the user may trace it or read its memory.
    protocol::start::not_dumpable().map_err(|e| format!("cannot make itself undumpable: {e}"))?;
    let tree = Tree::inherited(&started.path).map_err(|e| format!("no place: {e}"))?;
    check_place(&started, &tree.meta().map_err(|e| e.to_string())?)?;
    let chan = rustix::io::fcntl_dupfd_cloexec(std::io::stdin().as_fd(), 3)
        .map_err(io::Error::from)
        .and_then(Channel::new)
        .map_err(|e| format!("standard input is not a channel: {e}"))?;
    let warden = chan.peer().map_err(|e| e.to_string())?.uid.as_raw();
    let writer = chan.writer().map_err(|e| e.to_string())?;
    let tree = Arc::new(tree);
    let busy = Arc::new(AtomicUsize::new(0));
    loop {
        match chan.recv::<Task>() {
            Ok((task, fds)) => take(&tree, &writer, &busy, warden, task, fds),
            Err(RecvError::Refused { id: Some(id), why }) => {
                let _ = writer.post(
                    &Taken {
                        id,
                        refused: Some(why),
                    },
                    Vec::new(),
                );
            }
            Err(RecvError::Refused { id: None, .. }) => {}
            Err(RecvError::Closed | RecvError::Io(_)) => return Ok(()),
        }
    }
}

/// Checks a task's pipes and path again, says whether it is taken, and runs it on a thread.
fn take(
    tree: &Arc<Tree>,
    writer: &Writer,
    busy: &Arc<AtomicUsize>,
    warden: u32,
    task: Task,
    fds: Vec<OwnedFd>,
) {
    let Task { id, op, input } = task;
    let checked = check_task(&op, input, &fds, warden);
    if let Err(why) = checked {
        let _ = writer.post(
            &Taken {
                id,
                refused: Some(why),
            },
            Vec::new(),
        );
        return;
    }
    if let Err(why) = admit(busy) {
        let _ = writer.post(
            &Taken {
                id,
                refused: Some(why),
            },
            Vec::new(),
        );
        return;
    }
    let _ = writer.post(&Taken { id, refused: None }, Vec::new());
    let mut fds = fds.into_iter();
    let (Some(out), input) = (fds.next(), fds.next()) else {
        busy.fetch_sub(1, Ordering::SeqCst);
        return;
    };
    let (tree, running) = (tree.clone(), busy.clone());
    let ran = std::thread::Builder::new().spawn(move || {
        run(&tree, op, out, input);
        running.fetch_sub(1, Ordering::SeqCst);
    });
    // Without a thread the pipes close with the task, so the caller sees a result cut short.
    if ran.is_err() {
        busy.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Counts a task in, or refuses it when `MAX_TASKS` are running.
fn admit(busy: &AtomicUsize) -> Result<(), String> {
    if busy.fetch_add(1, Ordering::SeqCst) >= MAX_TASKS {
        busy.fetch_sub(1, Ordering::SeqCst);
        return Err(format!("{MAX_TASKS} tasks are running already"));
    }
    Ok(())
}

/// A task's pipes are the write end of a pipe the warden made and, for a write, the read end
/// of another; its path is a plain relative one.
pub(crate) fn check_task(
    op: &TreeOp,
    input: bool,
    fds: &[OwnedFd],
    warden: u32,
) -> Result<(), String> {
    if input != op.takes_input() {
        return Err("the task's input does not match its operation".to_owned());
    }
    let roles: &[Role] = if input {
        &[Role::PipeWrite, Role::PipeRead]
    } else {
        &[Role::PipeWrite]
    };
    if fds.len() != roles.len() {
        return Err(format!(
            "{} descriptors for {} pipes",
            fds.len(),
            roles.len()
        ));
    }
    for (fd, role) in fds.iter().zip(roles) {
        check_role(fd.as_fd(), *role, warden)?;
    }
    if let Some(rel) = op.rel() {
        plain_rel(rel)?;
    }
    Ok(())
}

fn kind_of(kind: rootfs::Kind) -> Kind {
    match kind {
        rootfs::Kind::File => Kind::File,
        rootfs::Kind::Dir => Kind::Dir,
        rootfs::Kind::Symlink => Kind::Symlink,
        rootfs::Kind::Other => Kind::Other,
    }
}

fn stat_of(meta: &rootfs::Meta) -> Stat {
    Stat {
        kind: kind_of(meta.kind),
        size: meta.size,
        uid: meta.uid,
        gid: meta.gid,
        mode: meta.mode,
        links: meta.links,
        dev: meta.dev,
        ino: meta.ino,
    }
}

/// Runs one task and writes its result: its bytes and paths, then how it ended.
fn run(tree: &Tree, op: TreeOp, out: OwnedFd, input: Option<OwnedFd>) {
    let mut out = BufWriter::new(std::fs::File::from(out));
    let ended = (|| -> io::Result<Outcome> {
        Ok(match op {
            TreeOp::Stat { rel } => Outcome::Stat(stat_of(&tree.stat(Path::new(&rel))?)),
            TreeOp::ReadDir { rel } => Outcome::Entries(
                tree.read_dir(Path::new(&rel))?
                    .into_iter()
                    .map(|e| Entry {
                        name: std::os::unix::ffi::OsStrExt::as_bytes(e.name.as_os_str()).to_vec(),
                        kind: kind_of(e.kind),
                    })
                    .collect(),
            ),
            TreeOp::Read { rel, max } => {
                let bytes = tree.read(Path::new(&rel), max)?;
                write_frame(&mut out, &Frame::Bytes(bytes))?;
                Outcome::Done
            }
            TreeOp::ReadFiles { rel, limits } => {
                let files = tree.read_files(
                    Path::new(&rel),
                    Limits {
                        max_files: limits.max_files,
                        max_file_bytes: limits.max_file_bytes,
                        max_total_bytes: limits.max_total_bytes,
                    },
                )?;
                for (path, bytes) in files {
                    write_frame(&mut out, &Frame::Path(path))?;
                    write_frame(&mut out, &Frame::Bytes(bytes))?;
                }
                Outcome::Done
            }
            TreeOp::List { rel, dirs } => Outcome::Walked(
                tree.list(Path::new(&rel), dirs)?
                    .into_iter()
                    .map(|l| Walked {
                        path: l.path,
                        kind: kind_of(l.kind),
                        size: l.size,
                    })
                    .collect(),
            ),
            TreeOp::CreateDirAll { rel, mode } => {
                tree.create_dir_all(Path::new(&rel), mode)?;
                Outcome::Done
            }
            TreeOp::Write {
                rel,
                len,
                mode,
                replace_dir,
            } => {
                let bytes = read_input(input, len)?;
                let opts = WriteOpts::new(mode);
                let opts = if replace_dir {
                    opts.replacing_dirs()
                } else {
                    opts
                };
                tree.write(Path::new(&rel), &bytes, opts)?;
                Outcome::Done
            }
            TreeOp::RemoveFile { rel } => {
                tree.remove_file(Path::new(&rel))?;
                Outcome::Done
            }
            TreeOp::RemoveTree { rel } => {
                tree.remove_tree(Path::new(&rel))?;
                Outcome::Done
            }
            TreeOp::RemoveUnexpected => Outcome::Removed(tree.remove_unexpected()?),
            TreeOp::Clear => {
                clear_place()?;
                Outcome::Done
            }
        })
    })();
    let outcome = ended.unwrap_or_else(|e| Outcome::fault(&e));
    let _ = write_frame(&mut out, &Frame::End(outcome));
    let _ = out.flush();
}

/// Exactly `len` bytes from the input pipe.
fn read_input(input: Option<OwnedFd>, len: u64) -> io::Result<Vec<u8>> {
    if len > MAX_WRITE {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("a write of {len} bytes is over the limit of {MAX_WRITE}"),
        ));
    }
    let input = input.ok_or_else(|| io::Error::other("a write came with no input"))?;
    let mut bytes = Vec::new();
    std::fs::File::from(input)
        .take(len)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 != len {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the input ended before the bytes it announced",
        ));
    }
    Ok(bytes)
}

/// Removes everything in the place, the place's own descriptor being standard output. The
/// worker is the place's user, so a directory the user closed to itself is opened again first.
fn clear_place() -> io::Result<()> {
    let place = rustix::io::fcntl_dupfd_cloexec(std::io::stdout(), 3)?;
    rustix::fs::fchmod(&place, Mode::from_raw_mode(0o700))?;
    clear(&place, 0)
}

fn clear(dir: &OwnedFd, depth: usize) -> io::Result<()> {
    if depth > MAX_DEPTH {
        return Err(io::Error::other("the place is nested too deep to empty"));
    }
    let mut names = Vec::new();
    for entry in rustix::fs::Dir::read_from(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_owned();
        if name.as_bytes() != b"." && name.as_bytes() != b".." {
            names.push(name);
        }
    }
    for name in names {
        let stat = rustix::fs::statat(dir, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW)?;
        if rustix::fs::FileType::from_raw_mode(stat.st_mode) == rustix::fs::FileType::Directory {
            if stat.st_mode & 0o700 != 0o700 {
                rustix::fs::chmodat(
                    dir,
                    name.as_c_str(),
                    Mode::from_raw_mode(0o700),
                    AtFlags::empty(),
                )?;
            }
            let sub = rustix::fs::openat(
                dir,
                name.as_c_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            clear(&sub, depth + 1)?;
            rustix::fs::unlinkat(dir, name.as_c_str(), AtFlags::REMOVEDIR)?;
        } else {
            rustix::fs::unlinkat(dir, name.as_c_str(), AtFlags::empty())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started() -> Started {
        Started {
            uid: 97_001,
            dev: 1,
            ino: 2,
            path: PathBuf::from("/data/work/w-0"),
        }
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
    fn a_task_beyond_the_most_at_once_is_refused_and_a_finished_one_makes_room() {
        let busy = AtomicUsize::new(0);
        for _ in 0..MAX_TASKS {
            admit(&busy).unwrap();
        }
        assert!(admit(&busy).unwrap_err().contains("running already"));
        assert_eq!(busy.load(Ordering::SeqCst), MAX_TASKS);
        busy.fetch_sub(1, Ordering::SeqCst);
        assert!(admit(&busy).is_ok());
    }

    #[test]
    fn a_write_takes_exactly_the_bytes_it_announced_within_the_limit() {
        let input = |bytes: &[u8]| {
            let (reader, mut writer) = std::io::pipe().unwrap();
            writer.write_all(bytes).unwrap();
            drop(writer);
            Some(OwnedFd::from(reader))
        };
        assert_eq!(read_input(input(b"hello"), 5).unwrap(), b"hello");
        assert_eq!(
            read_input(input(b"hell"), 5).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert_eq!(read_input(input(b"hello!"), 5).unwrap(), b"hello");
        assert_eq!(
            read_input(input(b""), MAX_WRITE + 1).unwrap_err().kind(),
            io::ErrorKind::FileTooLarge
        );
        assert!(read_input(None, 1).is_err());
    }

    #[test]
    fn a_worker_with_only_its_three_descriptors_and_the_users_credentials_starts() {
        check_start(&started(), &three(), &good_status(), true).unwrap();
    }

    #[test]
    fn a_worker_that_inherited_another_descriptor_refuses_to_start() {
        let mut fds = three();
        fds.insert(5);
        let why = check_start(&started(), &fds, &good_status(), true).unwrap_err();
        assert!(why.contains("inherited"), "{why}");
    }

    #[test]
    fn a_worker_with_another_uid_a_group_a_capability_or_an_environment_refuses() {
        let mut status = good_status();
        status[0].1 = "97001 0 97001 97001".to_owned();
        assert!(
            check_start(&started(), &three(), &status, true)
                .unwrap_err()
                .contains("Uid")
        );
        let mut status = good_status();
        status[2].1 = "27".to_owned();
        assert!(
            check_start(&started(), &three(), &status, true)
                .unwrap_err()
                .contains("groups")
        );
        let mut status = good_status();
        status[5].1 = "0000000000000001".to_owned();
        assert!(
            check_start(&started(), &three(), &status, true)
                .unwrap_err()
                .contains("CapEff")
        );
        let why = check_start(&started(), &three(), &good_status(), false).unwrap_err();
        assert!(why.contains("environment"), "{why}");
        let root = Started {
            uid: 0,
            ..started()
        };
        assert!(
            check_start(&root, &three(), &good_status(), true)
                .unwrap_err()
                .contains("root")
        );
    }

    fn meta(dev: u64, ino: u64, uid: u32, kind: rootfs::Kind) -> rootfs::Meta {
        rootfs::Meta {
            kind,
            size: 0,
            uid,
            gid: uid,
            mode: 0o700,
            links: 2,
            dev,
            ino,
        }
    }

    #[test]
    fn a_worker_holds_the_registered_place_or_refuses() {
        check_place(&started(), &meta(1, 2, 97_001, rootfs::Kind::Dir)).unwrap();
        let why = check_place(&started(), &meta(1, 3, 97_001, rootfs::Kind::Dir)).unwrap_err();
        assert!(why.contains("not the place"), "{why}");
        let why = check_place(&started(), &meta(1, 2, 0, rootfs::Kind::Dir)).unwrap_err();
        assert!(why.contains("belongs to uid 0"), "{why}");
        let why = check_place(&started(), &meta(1, 2, 97_001, rootfs::Kind::File)).unwrap_err();
        assert!(why.contains("not a directory"), "{why}");
    }

    #[test]
    fn a_task_is_refused_for_a_path_out_of_the_place_or_a_pipe_of_the_wrong_kind() {
        let me = rustix::process::geteuid().as_raw();
        let pipe = || rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).unwrap();
        let (_r, w) = pipe();
        let ok = TreeOp::Stat { rel: "a".into() };
        check_task(&ok, false, &[w], me).unwrap();
        let (_r, w) = pipe();
        let up = TreeOp::Stat { rel: "../x".into() };
        let why = check_task(&up, false, &[w], me).unwrap_err();
        assert!(why.contains("plain names"), "{why}");
        // The read end where the write end belongs, and an O_PATH descriptor.
        let (r, _w) = pipe();
        assert!(check_task(&ok, false, &[r], me).is_err());
        let by_path = rustix::fs::open("/", OFlags::PATH | OFlags::CLOEXEC, Mode::empty()).unwrap();
        let why = check_task(&ok, false, &[by_path], me).unwrap_err();
        assert!(why.contains("O_PATH"), "{why}");
        let (_r, w) = pipe();
        let why = check_task(&ok, true, &[w], me).unwrap_err();
        assert!(why.contains("does not match"), "{why}");
    }
}
