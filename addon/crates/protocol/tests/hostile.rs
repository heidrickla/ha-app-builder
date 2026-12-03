//! Hostile input at the two checks of the channel: what a receive accepts (`Channel::recv`)
//! and what a received descriptor may be (`check_role`). Each refusal has a positive control
//! beside it, so a check that refuses everything does not pass.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::io::IoSlice;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use protocol::{
    Answer, Channel, End, Handle, MAX_FDS, MAX_PACKET, Op, RecvError, Reply, Request, Role,
    Spawned, check_role,
};
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};

fn open_fds() -> usize {
    std::fs::read_dir("/proc/self/fd").unwrap().count()
}

/// Sends raw bytes and descriptors on the far end, as a hostile peer would.
fn send_raw(peer: &OwnedFd, bytes: &[u8], fds: &[BorrowedFd<'_>]) {
    let mut space = vec![MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(16))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !fds.is_empty() {
        assert!(control.push(SendAncillaryMessage::ScmRights(fds)));
    }
    sendmsg(
        peer,
        &[IoSlice::new(bytes)],
        &mut control,
        SendFlags::NOSIGNAL,
    )
    .unwrap();
}

fn request() -> Vec<u8> {
    serde_json::to_vec(&Request {
        id: 7,
        op: Op::Kill(Handle([1, 2])),
    })
    .unwrap()
}

fn spawned(stdout: bool, stderr: bool) -> Reply {
    let mut ends = Vec::new();
    if stdout {
        ends.push(End::Stdout);
    }
    if stderr {
        ends.push(End::Stderr);
    }
    Reply {
        id: 9,
        answer: Answer::Spawned(Spawned {
            handle: Handle([3, 4]),
            pid: 1,
            ends,
        }),
    }
}

fn refused<T: std::fmt::Debug>(got: Result<T, RecvError>) -> String {
    match got {
        Err(RecvError::Refused { why, .. }) => why,
        other => panic!("not refused: {other:?}"),
    }
}

fn pipe() -> (OwnedFd, OwnedFd) {
    rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).unwrap()
}

#[test]
fn a_well_formed_message_with_its_descriptors_is_accepted_and_they_are_close_on_exec() {
    let (chan, peer) = Channel::pair().unwrap();
    let (read, _write) = pipe();
    let sender = Channel::new(peer).unwrap();
    sender.send(&spawned(true, false), &[read.as_fd()]).unwrap();
    let (reply, fds): (Reply, _) = chan.recv().unwrap();
    assert_eq!(reply, spawned(true, false));
    assert_eq!(fds.len(), 1);
    let flags = rustix::io::fcntl_getfd(&fds[0]).unwrap();
    assert!(flags.contains(rustix::io::FdFlags::CLOEXEC));
    check_role(
        fds[0].as_fd(),
        Role::PipeRead,
        rustix::process::geteuid().as_raw(),
    )
    .unwrap();
}

#[test]
fn a_message_with_more_or_fewer_descriptors_than_it_carries_is_refused_and_they_are_closed() {
    let (chan, peer) = Channel::pair().unwrap();
    let (read, write) = pipe();
    let before = open_fds();
    // A request carries none, so there is no room for one: it is cut off.
    send_raw(&peer, &request(), &[read.as_fd()]);
    let why = refused(chan.recv::<Request>());
    assert!(why.contains("beyond the 0 descriptors"), "{why}");
    // A reply that says two arrives with one.
    send_raw(
        &peer,
        &serde_json::to_vec(&spawned(true, true)).unwrap(),
        &[write.as_fd()],
    );
    let why = refused(chan.recv::<Reply>());
    assert!(why.contains("carries 2"), "{why}");
    assert_eq!(
        open_fds(),
        before,
        "a refused message left a descriptor open"
    );
    // The channel still works.
    send_raw(&peer, &request(), &[]);
    let (got, fds): (Request, _) = chan.recv().unwrap();
    assert_eq!(got.id, 7);
    assert!(fds.is_empty());
}

#[test]
fn descriptors_beyond_the_limit_are_cut_off_and_the_message_is_refused() {
    let (chan, peer) = Channel::pair().unwrap();
    let pipes: Vec<_> = (0..16).map(|_| pipe()).collect();
    let before = open_fds();
    // One over the limit may still fit the control buffer's alignment; then the count refuses
    // it. Sixteen never fit, so the kernel cuts them off.
    for (count, because) in [(MAX_FDS + 1, "descriptors"), (16, "cut off")] {
        let many: Vec<BorrowedFd<'_>> = pipes[..count].iter().map(|(r, _)| r.as_fd()).collect();
        send_raw(&peer, &request(), &many);
        let why = refused(chan.recv::<Request>());
        assert!(why.contains(because), "{count}: {why}");
        assert_eq!(open_fds(), before, "{count}: a descriptor was left open");
    }
}

#[test]
fn a_message_over_the_size_limit_or_that_does_not_parse_is_refused() {
    let (chan, peer) = Channel::pair().unwrap();
    // The socket buffer must hold the whole oversized packet.
    rustix::net::sockopt::set_socket_send_buffer_size(&peer, 4 * MAX_PACKET).unwrap();
    rustix::net::sockopt::set_socket_recv_buffer_size(&chan, 4 * MAX_PACKET).unwrap();
    send_raw(&peer, &vec![b' '; MAX_PACKET + 1], &[]);
    let why = refused(chan.recv::<Request>());
    assert!(why.contains("size limit"), "{why}");
    send_raw(&peer, b"{\"id\": 1, \"op\": \"Launch\"}", &[]);
    let why = refused(chan.recv::<Request>());
    assert!(why.contains("does not parse"), "{why}");
    let (read, _write) = pipe();
    send_raw(&peer, b"", &[read.as_fd()]);
    let why = refused(chan.recv::<Request>());
    assert!(why.contains("does not parse"), "{why}");
}

#[test]
fn credentials_are_ancillary_data_the_channel_refuses() {
    let (chan, peer) = Channel::pair().unwrap();
    // A channel that asks for credentials is refused as a channel at all...
    let (a, b) = rustix::net::socketpair(
        rustix::net::AddressFamily::UNIX,
        rustix::net::SocketType::SEQPACKET,
        rustix::net::SocketFlags::CLOEXEC,
        None,
    )
    .unwrap();
    rustix::net::sockopt::set_socket_passcred(&a, true).unwrap();
    assert!(Channel::new(a).is_err());
    drop(b);
    // ...and one switched to ask after it was made refuses the packet that brings them.
    rustix::net::sockopt::set_socket_passcred(&chan, true).unwrap();
    send_raw(&peer, &request(), &[]);
    let why = refused(chan.recv::<Request>());
    assert!(why.contains("ancillary"), "{why}");
    // The positive control: with the option off again, the same packet is accepted.
    rustix::net::sockopt::set_socket_passcred(&chan, false).unwrap();
    send_raw(&peer, &request(), &[]);
    assert_eq!(chan.recv::<Request>().unwrap().0.id, 7);
}

/// The class of ancillary data the parser does not know: a timestamp, which the kernel adds to
/// every packet once the receiving socket asks for it. The control buffer has room for the
/// declared descriptors only, so it is cut off and the packet refused, with and without
/// descriptors beside it.
#[test]
fn ancillary_data_the_parser_does_not_know_is_refused() {
    use nix::sys::socket::{setsockopt, sockopt::ReceiveTimestamp};
    let (chan, peer) = Channel::pair().unwrap();
    setsockopt(&chan, ReceiveTimestamp, &true).unwrap();
    send_raw(&peer, &request(), &[]);
    let why = refused(chan.recv::<Request>());
    assert!(why.contains("ancillary data beyond"), "{why}");
    let (read, _write) = pipe();
    let before = open_fds();
    send_raw(
        &peer,
        &serde_json::to_vec(&spawned(true, false)).unwrap(),
        &[read.as_fd()],
    );
    let why = refused(chan.recv::<Reply>());
    assert!(why.contains("ancillary data beyond"), "{why}");
    assert_eq!(
        open_fds(),
        before,
        "a refused message left a descriptor open"
    );
    // The positive control: with the option off again, the same packets are accepted.
    setsockopt(&chan, ReceiveTimestamp, &false).unwrap();
    send_raw(&peer, &request(), &[]);
    assert_eq!(chan.recv::<Request>().unwrap().0.id, 7);
    send_raw(
        &peer,
        &serde_json::to_vec(&spawned(true, false)).unwrap(),
        &[read.as_fd()],
    );
    assert_eq!(chan.recv::<Reply>().unwrap().1.len(), 1);
}

#[test]
fn a_stream_socket_is_not_a_channel() {
    let (a, _b) = std::os::unix::net::UnixStream::pair().unwrap();
    assert!(Channel::new(OwnedFd::from(a)).is_err());
}

#[test]
fn a_closed_peer_ends_the_channel() {
    let (chan, peer) = Channel::pair().unwrap();
    drop(peer);
    assert!(matches!(chan.recv::<Request>(), Err(RecvError::Closed)));
}

fn me() -> u32 {
    rustix::process::geteuid().as_raw()
}

#[test]
fn a_pipe_end_has_one_role_and_its_owner() {
    let (read, write) = pipe();
    check_role(read.as_fd(), Role::PipeRead, me()).unwrap();
    check_role(write.as_fd(), Role::PipeWrite, me()).unwrap();
    assert!(check_role(read.as_fd(), Role::PipeWrite, me()).is_err());
    assert!(check_role(write.as_fd(), Role::PipeRead, me()).is_err());
    assert!(check_role(read.as_fd(), Role::PtyMaster, me()).is_err());
    let other = me().wrapping_add(1);
    let why = check_role(read.as_fd(), Role::PipeRead, other).unwrap_err();
    assert!(why.contains("owned by"), "{why}");
}

/// A channel is a `SOCK_SEQPACKET` socket of its maker's; a stream socket, a pipe
/// and another user's socket are refused, and the socket pair beside them passes.
#[test]
fn a_channel_is_a_seqpacket_socket_of_its_makers() {
    use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
    let (_chan, theirs) = Channel::pair().unwrap();
    check_role(theirs.as_fd(), Role::Channel, me()).unwrap();
    let why = check_role(theirs.as_fd(), Role::Channel, me().wrapping_add(1)).unwrap_err();
    assert!(why.contains("owned by"), "{why}");
    let (stream, _other) = socketpair(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC,
        None,
    )
    .unwrap();
    let why = check_role(stream.as_fd(), Role::Channel, me()).unwrap_err();
    assert!(why.contains("not SOCK_SEQPACKET"), "{why}");
    let (read, _write) = pipe();
    let why = check_role(read.as_fd(), Role::Channel, me()).unwrap_err();
    assert!(why.contains("Fifo"), "{why}");
}

/// A pipe end is one the peer made: an anonymous pipe, blocking and not appending. A FIFO with a
/// name, which another user may hold open too, and an end with status flags the warden never
/// sets are refused; the plain pipe beside them passes.
#[test]
fn a_named_fifo_and_a_pipe_end_with_status_flags_are_refused() {
    use rustix::fs::{OFlags, fcntl_setfl};
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("fifo");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &fifo,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    // Opened without waiting for a writer, then made blocking, so only its name differs.
    let named = rustix::fs::open(
        &fifo,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .unwrap();
    fcntl_setfl(&named, OFlags::empty()).unwrap();
    let why = check_role(named.as_fd(), Role::PipeRead, me()).unwrap_err();
    assert!(why.contains("FIFO with a name"), "{why}");

    let (read, write) = pipe();
    check_role(read.as_fd(), Role::PipeRead, me()).unwrap();
    fcntl_setfl(&read, OFlags::NONBLOCK).unwrap();
    let why = check_role(read.as_fd(), Role::PipeRead, me()).unwrap_err();
    assert!(why.contains("NONBLOCK"), "{why}");
    check_role(write.as_fd(), Role::PipeWrite, me()).unwrap();
    fcntl_setfl(&write, OFlags::APPEND).unwrap();
    let why = check_role(write.as_fd(), Role::PipeWrite, me()).unwrap_err();
    assert!(why.contains("APPEND"), "{why}");
}

#[test]
fn an_o_path_descriptor_a_directory_a_file_a_socket_and_another_device_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("fifo");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &fifo,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    let by_path = rustix::fs::open(
        &fifo,
        rustix::fs::OFlags::PATH | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .unwrap();
    let why = check_role(by_path.as_fd(), Role::PipeRead, me()).unwrap_err();
    assert!(why.contains("O_PATH"), "{why}");
    let directory = std::fs::File::open(dir.path()).unwrap();
    let file_path = dir.path().join("file");
    std::fs::write(&file_path, "x").unwrap();
    let file = std::fs::File::open(&file_path).unwrap();
    let (socket, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
    let null = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null")
        .unwrap();
    for role in [Role::PipeRead, Role::PipeWrite, Role::PtyMaster] {
        for (what, fd) in [
            ("directory", directory.as_fd()),
            ("file", file.as_fd()),
            ("socket", socket.as_fd()),
            ("/dev/null", null.as_fd()),
        ] {
            assert!(
                check_role(fd, role, me()).is_err(),
                "a {what} passed as {role:?}"
            );
        }
    }
}

#[test]
fn only_the_master_side_of_a_terminal_passes_as_a_master() {
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC).unwrap();
    grantpt(&master).unwrap();
    unlockpt(&master).unwrap();
    check_role(master.as_fd(), Role::PtyMaster, me()).unwrap();
    let name = ptsname(&master, Vec::new()).unwrap();
    let slave = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(name.to_str().unwrap())
        .unwrap();
    let why = check_role(slave.as_fd(), Role::PtyMaster, me()).unwrap_err();
    assert!(why.contains("not a terminal master"), "{why}");
    let read_only = rustix::fs::open(
        "/dev/ptmx",
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NOCTTY | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .unwrap();
    assert!(check_role(read_only.as_fd(), Role::PtyMaster, me()).is_err());
}
