//! A warden that answers each start with descriptors of the wrong kind, chosen by the last
//! part of the program's path (or the row's name), so the client's role checks meet each one.
//! It counts the ends it is asked for and gives the count back as the `seen` of any sweep. A
//! start of `flood` is answered, then followed by `FLOOD` answers to starts nobody made, sent
//! before the warden reads anything more, as a burst would come. A place is named the same way
//! by the last part of its parent, and each operation on it is answered as its name says.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::collections::HashMap;
use std::io::Write as _;
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;
use std::process::ExitCode;

use protocol::frames::{Frame, Outcome, write_frame};
use protocol::{Answer, Channel, End, Exit, Handle, Made, Op, Reply, Request, Spawned, Sweep};

/// How many unclaimed starts the flood sends: far more than both socket buffers hold.
const FLOOD: u64 = 5_000;

/// The descriptors an answer carries, and what the warden says they are.
fn ends_for(name: &str) -> std::io::Result<(Vec<End>, Vec<OwnedFd>)> {
    let (reader, mut writer) = std::io::pipe()?;
    Ok(match name {
        "regular-file" => (
            vec![End::Stdout],
            vec![std::fs::File::open(std::env::current_exe()?)?.into()],
        ),
        "wrong-direction" => (vec![End::Stdout], vec![writer.into()]),
        "socket" => {
            let (a, _b) = std::os::unix::net::UnixStream::pair()?;
            (vec![End::Stdout], vec![a.into()])
        }
        "o-path" => {
            let by_path = rustix::fs::open(
                std::env::current_exe()?,
                rustix::fs::OFlags::PATH | rustix::fs::OFlags::CLOEXEC,
                rustix::fs::Mode::empty(),
            )?;
            (vec![End::Stdout], vec![by_path])
        }
        "pipe-as-master" => (vec![End::Master], vec![reader.into()]),
        "twice" => {
            let (second, _w) = std::io::pipe()?;
            (
                vec![End::Stdout, End::Stdout],
                vec![reader.into(), second.into()],
            )
        }
        "missing" => (vec![End::Stdout], Vec::new()),
        // The control: a real pipe, with something to read.
        _ => {
            writer.write_all(b"hello")?;
            (vec![End::Stdout], vec![reader.into()])
        }
    })
}

/// The pipes of an operation on the place `name`: the result pipe with what the place's
/// worker would have written, or a descriptor of the wrong kind.
fn opened_for(name: &str) -> std::io::Result<Vec<OwnedFd>> {
    let (reader, mut writer) = std::io::pipe()?;
    let mut frames = |list: &[Frame]| -> std::io::Result<()> {
        for frame in list {
            write_frame(&mut writer, frame)?;
        }
        Ok(())
    };
    match name {
        "place-o-path" => {
            let by_path = rustix::fs::open(
                std::env::current_exe()?,
                rustix::fs::OFlags::PATH | rustix::fs::OFlags::CLOEXEC,
                rustix::fs::Mode::empty(),
            )?;
            return Ok(vec![by_path]);
        }
        "place-wrong-direction" => return Ok(vec![writer.into()]),
        "place-more-after-end" => {
            frames(&[Frame::Bytes(b"hello".to_vec()), Frame::End(Outcome::Done)])?;
            writer.write_all(b"x")?;
        }
        "place-too-many-files" => frames(&[
            Frame::Path("a".into()),
            Frame::Bytes(b"a".to_vec()),
            Frame::Path("b".into()),
            Frame::Bytes(b"b".to_vec()),
            Frame::End(Outcome::Done),
        ])?,
        "place-over-total" => frames(&[
            Frame::Path("a".into()),
            Frame::Bytes(vec![b'a'; 8]),
            Frame::Path("b".into()),
            Frame::Bytes(vec![b'b'; 8]),
            Frame::End(Outcome::Done),
        ])?,
        // The control: a file read as the worker sends it.
        _ => frames(&[Frame::Bytes(b"hello".to_vec()), Frame::End(Outcome::Done)])?,
    }
    drop(writer);
    Ok(vec![reader.into()])
}

fn serve() -> std::io::Result<()> {
    let fd = rustix::io::fcntl_dupfd_cloexec(std::io::stdin().as_fd(), 3)?;
    let chan = Channel::new(fd)?;
    let mut ended = 0usize;
    let mut next = 1u64;
    let mut places: HashMap<Handle, String> = HashMap::new();
    loop {
        let Ok((Request { id, op }, _)) = chan.recv::<Request>() else {
            return Ok(());
        };
        let name = match &op {
            Op::Spawn(spec) => Some(spec.row.clone()),
            Op::SpawnAs(spec) => Some(
                Path::new(&spec.program)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            ),
            _ => None,
        };
        let flood = name.as_deref() == Some("flood");
        let (answer, fds) = match op {
            Op::Spawn(_) | Op::SpawnAs(_) => {
                let name = name.unwrap_or_default();
                let (ends, fds) = ends_for(&name)?;
                next += 1;
                let spawned = Spawned {
                    handle: Handle([next, 1]),
                    pid: 1,
                    ends,
                };
                (Answer::Spawned(spawned), fds)
            }
            Op::End(_) => {
                ended += 1;
                (Answer::Done, Vec::new())
            }
            Op::MakePlaceAs(spec) => {
                next += 1;
                let handle = Handle([next, 3]);
                let name = Path::new(&spec.parent)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let path = format!("{}/p-{next}", spec.parent);
                places.insert(handle, name);
                (
                    Answer::Made(Made {
                        handle,
                        path,
                        pid: 1,
                    }),
                    Vec::new(),
                )
            }
            Op::Place { place, .. } => {
                let name = places.get(&place).cloned().unwrap_or_default();
                (Answer::Opened { input: false }, opened_for(&name)?)
            }
            Op::DropPlace(place) => {
                places.remove(&place);
                (Answer::Done, Vec::new())
            }
            Op::Wait(_) => (Answer::Exited(Exit::Code(0)), Vec::new()),
            Op::Sweep { .. } => (Answer::Swept(Sweep::of(ended, Vec::new())), Vec::new()),
            _ => (Answer::Refused("not here".into()), Vec::new()),
        };
        let borrowed: Vec<_> = fds.iter().map(AsFd::as_fd).collect();
        chan.send(&Reply { id, answer }, &borrowed)?;
        if flood {
            for n in 0..FLOOD {
                next += 1;
                let spawned = Spawned {
                    handle: Handle([next, 2]),
                    pid: 1,
                    ends: Vec::new(),
                };
                let unclaimed = Reply {
                    id: u64::MAX - n,
                    answer: Answer::Spawned(spawned),
                };
                chan.send(&unclaimed, &[])?;
            }
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") => {
            println!("ab-warden 0 stand-in");
            ExitCode::SUCCESS
        }
        Some("serve") => match serve() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("hostile-warden: {e}");
                ExitCode::FAILURE
            }
        },
        _ => ExitCode::FAILURE,
    }
}
