//! One end of a socket pair, the checks on every packet that arrives, and the one writer of
//! each end.

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::mpsc;

use rustix::io::{Errno, FdFlags, fcntl_getfd};
use rustix::net::sockopt::{socket_passcred, socket_peercred, socket_type};
use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, RecvMsg, ReturnFlags,
    SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketFlags, SocketType, UCred, recvmsg,
    sendmsg, socketpair,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::wire::Carries;

/// The largest message, in bytes.
pub const MAX_PACKET: usize = 64 * 1024;

/// The most descriptors one message may carry.
pub const MAX_FDS: usize = 4;

/// Room the alignment of a control buffer may take. It is less than the smallest control
/// message (`CMSG_SPACE(0)`), so nothing else fits in it.
const ALIGN_SLACK: usize = 7;

/// Why a receive gave no message.
#[derive(Debug)]
pub enum RecvError {
    /// The other end closed.
    Closed,
    Io(io::Error),
    /// The packet broke a rule. Every descriptor that came with it is closed. `id` is the
    /// request's when the message could be read.
    Refused {
        id: Option<u64>,
        why: String,
    },
}

impl std::fmt::Display for RecvError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Closed => f.write_str("the other end closed the channel"),
            Self::Io(e) => write!(f, "the channel failed: {e}"),
            Self::Refused { why, .. } => write!(f, "a message was refused: {why}"),
        }
    }
}

/// One end of a `SOCK_SEQPACKET` socket pair. One thread receives on it.
#[derive(Debug)]
pub struct Channel {
    fd: OwnedFd,
}

/// The bytes of a message, checked against the limits.
fn encode<T: Serialize>(message: &T, fds: usize) -> io::Result<Vec<u8>> {
    let bytes = serde_json::to_vec(message).map_err(io::Error::other)?;
    if bytes.len() > MAX_PACKET {
        return Err(io::Error::other(format!(
            "a message of {} bytes is over the limit of {MAX_PACKET}",
            bytes.len()
        )));
    }
    if fds > MAX_FDS {
        return Err(io::Error::other("too many descriptors for one message"));
    }
    Ok(bytes)
}

fn send_bytes(fd: BorrowedFd<'_>, bytes: &[u8], fds: &[BorrowedFd<'_>]) -> io::Result<()> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !fds.is_empty() && !control.push(SendAncillaryMessage::ScmRights(fds)) {
        return Err(io::Error::other("the descriptors do not fit"));
    }
    loop {
        match sendmsg(
            fd,
            &[IoSlice::new(bytes)],
            &mut control,
            SendFlags::NOSIGNAL,
        ) {
            Err(Errno::INTR) => {}
            Err(e) => return Err(e.into()),
            Ok(_) => return Ok(()),
        }
    }
}

impl Channel {
    /// Takes a socket as a channel. It must be a `SOCK_SEQPACKET` socket that does not ask for
    /// credentials.
    pub fn new(fd: OwnedFd) -> io::Result<Self> {
        if socket_type(&fd)? != SocketType::SEQPACKET {
            return Err(io::Error::other(
                "the channel is not a SOCK_SEQPACKET socket",
            ));
        }
        if socket_passcred(&fd)? {
            return Err(io::Error::other("the channel asks for credentials"));
        }
        Ok(Self { fd })
    }

    /// A new pair: this end as a channel, and the other end for the process it will talk to.
    /// Both are close-on-exec.
    pub fn pair() -> io::Result<(Self, OwnedFd)> {
        let (mine, theirs) = socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )?;
        Ok((Self::new(mine)?, theirs))
    }

    /// Shuts the socket down both ways, for every descriptor of it: a reader blocked on it
    /// wakes with the end, and the other end sees the channel close.
    pub fn shutdown(&self) -> io::Result<()> {
        Ok(rustix::net::shutdown(
            &self.fd,
            rustix::net::Shutdown::Both,
        )?)
    }

    /// The credentials the kernel recorded for the other end: those of whoever made the pair.
    pub fn peer(&self) -> io::Result<UCred> {
        Ok(socket_peercred(&self.fd)?)
    }

    /// Sends one message with `fds` attached, on the calling thread.
    pub fn send<T: Serialize>(&self, message: &T, fds: &[BorrowedFd<'_>]) -> io::Result<()> {
        let bytes = encode(message, fds.len())?;
        send_bytes(self.fd.as_fd(), &bytes, fds)
    }

    /// The one writer of this end: a thread that sends what it is given, in order, so no caller
    /// (the thread that receives above all) waits for the other end to read.
    pub fn writer(&self) -> io::Result<Writer> {
        let fd = self.fd.try_clone()?;
        let (queue, items) = mpsc::channel::<Outgoing>();
        std::thread::Builder::new()
            .name("channel-writer".to_owned())
            .spawn(move || {
                for item in items {
                    let fds: Vec<BorrowedFd<'_>> = item.fds.iter().map(AsFd::as_fd).collect();
                    let sent = send_bytes(fd.as_fd(), &item.bytes, &fds);
                    if let Some(done) = item.done {
                        let _ = done.send(sent);
                    }
                }
            })?;
        Ok(Writer { queue })
    }

    /// Receives one message and the descriptors that came with it, after the checks: the
    /// control buffer has room for exactly the descriptors the message declares, so one more
    /// or any other ancillary data is cut off (`MSG_CTRUNC`) and refused; the message was not
    /// cut off and parses; the descriptors number what it says; each is close-on-exec. The
    /// message is first read without being taken (`MSG_PEEK` with no control buffer, which
    /// installs no descriptor) to learn how many it declares.
    pub fn recv<T: DeserializeOwned + Carries>(&self) -> Result<(T, Vec<OwnedFd>), RecvError> {
        let refuse = |id: Option<u64>, why: &str| RecvError::Refused {
            id,
            why: why.to_owned(),
        };
        let mut buf = vec![0u8; MAX_PACKET];
        let (peeked, _) = self.receive(&mut buf, RecvFlags::PEEK, 0)?;
        let parsed = if peeked.flags.contains(ReturnFlags::TRUNC) {
            None
        } else {
            serde_json::from_slice::<T>(&buf[..peeked.bytes])
                .ok()
                .map(|m| (m.id(), m.fds()))
        };
        let declared = parsed.map(|(_, n)| n).filter(|&n| n <= MAX_FDS);
        // A message refused anyway takes up to the limit, so what came with it is closed.
        let room = declared.unwrap_or(MAX_FDS);
        let (got, fds) = self.receive(&mut buf, RecvFlags::CMSG_CLOEXEC, room)?;
        if got.bytes == 0 && fds.is_empty() && !got.flags.contains(ReturnFlags::CTRUNC) {
            return Err(RecvError::Closed);
        }
        if got.flags.contains(ReturnFlags::CTRUNC) {
            return Err(refuse(
                parsed.map(|(id, _)| id),
                &format!(
                    "ancillary data beyond the {room} descriptors the message declares was cut off"
                ),
            ));
        }
        if got.flags.contains(ReturnFlags::TRUNC) || got.bytes > MAX_PACKET {
            return Err(refuse(None, "the message is over the size limit"));
        }
        let message: T = serde_json::from_slice(&buf[..got.bytes])
            .map_err(|e| refuse(None, &format!("the message does not parse: {e}")))?;
        let id = Some(message.id());
        if message.fds() != fds.len() {
            return Err(refuse(
                id,
                &format!(
                    "{} descriptors came with a message that carries {}",
                    fds.len(),
                    message.fds()
                ),
            ));
        }
        for fd in &fds {
            let flags = fcntl_getfd(fd).map_err(|e| RecvError::Io(e.into()))?;
            if !flags.contains(FdFlags::CLOEXEC) {
                return Err(refuse(id, "a descriptor arrived without close-on-exec"));
            }
        }
        Ok((message, fds))
    }

    /// One `recvmsg` into `buf`, with a control buffer of room for `room` descriptors. Every
    /// descriptor that came is owned before anything else is looked at, so each way out closes
    /// them; credentials, the one other kind the parser knows, are refused.
    fn receive(
        &self,
        buf: &mut [u8],
        flags: RecvFlags,
        room: usize,
    ) -> Result<(RecvMsg, Vec<OwnedFd>), RecvError> {
        let size = if room == 0 {
            0
        } else {
            rustix::cmsg_space!(ScmRights(room)) + ALIGN_SLACK
        };
        let mut space = vec![MaybeUninit::uninit(); size];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let got = loop {
            match recvmsg(&self.fd, &mut [IoSliceMut::new(buf)], &mut control, flags) {
                Err(Errno::INTR) => {}
                Err(e) => return Err(RecvError::Io(e.into())),
                Ok(got) => break got,
            }
        };
        let mut fds: Vec<OwnedFd> = Vec::new();
        let mut other = false;
        for message in control.drain() {
            match message {
                RecvAncillaryMessage::ScmRights(rights) => fds.extend(rights),
                _ => other = true,
            }
        }
        if other {
            return Err(RecvError::Refused {
                id: None,
                why: "ancillary data other than SCM_RIGHTS".to_owned(),
            });
        }
        Ok((got, fds))
    }
}

impl From<Channel> for OwnedFd {
    fn from(chan: Channel) -> Self {
        chan.fd
    }
}

impl AsFd for Channel {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

struct Outgoing {
    bytes: Vec<u8>,
    fds: Vec<OwnedFd>,
    done: Option<mpsc::Sender<io::Result<()>>>,
}

/// The sending side of a [`Channel`], served by one thread. Messages go out in the order they
/// were given; the thread ends when every clone is dropped.
#[derive(Debug, Clone)]
pub struct Writer {
    queue: mpsc::Sender<Outgoing>,
}

impl Writer {
    /// Queues a message and the descriptors that go with it, which the writer closes once they
    /// are sent. A message over the limits is refused here, before it is queued.
    pub fn post<T: Serialize>(&self, message: &T, fds: Vec<OwnedFd>) -> io::Result<()> {
        self.queue(message, fds, None)
    }

    /// As [`Writer::post`], then waits until the message was sent or the send failed.
    pub fn send<T: Serialize>(&self, message: &T, fds: Vec<OwnedFd>) -> io::Result<()> {
        let (done, sent) = mpsc::channel();
        self.queue(message, fds, Some(done))?;
        sent.recv()
            .map_err(|_| io::Error::other("the writer of the channel is gone"))?
    }

    fn queue<T: Serialize>(
        &self,
        message: &T,
        fds: Vec<OwnedFd>,
        done: Option<mpsc::Sender<io::Result<()>>>,
    ) -> io::Result<()> {
        let bytes = encode(message, fds.len())?;
        self.queue
            .send(Outgoing { bytes, fds, done })
            .map_err(|_| io::Error::other("the writer of the channel is gone"))
    }
}
