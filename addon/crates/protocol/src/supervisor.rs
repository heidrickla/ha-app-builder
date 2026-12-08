//! Private connection channel between the HA broker and the warden.

use std::io;
use std::os::fd::AsFd as _;
use std::sync::{Arc, Mutex};

use rustix::fs::{OFlags, fcntl_getfl};
use rustix::net::sockopt::socket_type;
use rustix::net::{
    AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, getpeername, socket_with,
};
use serde::{Deserialize, Serialize};
use tokio::net::UnixStream;

use crate::{Carries, Channel};

/// The app-specific socket mounted read-only by Supervisor with owner-only access.
pub const PATH: &str = "/run/supervisor/api/supervisor.sock";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offer;

impl Carries for Offer {
    fn id(&self) -> u64 {
        0
    }

    fn fds(&self) -> usize {
        1
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Dial;

impl Carries for Dial {
    fn id(&self) -> u64 {
        0
    }

    fn fds(&self) -> usize {
        0
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Answer {
    Connected,
    Failed(i32),
}

impl Carries for Answer {
    fn id(&self) -> u64 {
        0
    }

    fn fds(&self) -> usize {
        usize::from(matches!(self, Self::Connected))
    }
}

/// Only the broker receives the client end. Each request can open the same fixed socket.
#[derive(Debug, Clone)]
pub struct Connector(Arc<Mutex<Channel>>);

impl Connector {
    #[must_use]
    pub fn new(channel: Channel) -> Self {
        Self(Arc::new(Mutex::new(channel)))
    }

    /// Obtain a new nonblocking stream, with only one request in flight on the private channel.
    pub fn connect(&self) -> io::Result<UnixStream> {
        let channel = self
            .0
            .lock()
            .map_err(|_| io::Error::other("Supervisor connection channel failed"))?;
        channel.send(&Dial, &[])?;
        let (reply, mut fds) = channel
            .recv::<Answer>()
            .map_err(|e| io::Error::other(e.to_string()))?;
        match reply {
            Answer::Connected => {
                let fd = fds
                    .pop()
                    .ok_or_else(|| io::Error::other("the Supervisor stream is missing"))?;
                if socket_type(&fd)? != SocketType::STREAM
                    || !getpeername(&fd)?
                        .is_some_and(|peer| peer.address_family() == AddressFamily::UNIX)
                    || !fcntl_getfl(&fd)?.contains(OFlags::NONBLOCK)
                {
                    return Err(io::Error::other(
                        "the warden did not deliver a connected Unix stream",
                    ));
                }
                UnixStream::from_std(fd.into())
            }
            Answer::Failed(errno) => Err(io::Error::from_raw_os_error(errno)),
        }
    }
}

/// Runs on a warden thread, using an address chosen once at startup. Dial packets carry no path.
pub fn serve(channel: &Channel, path: &str) -> io::Result<()> {
    let address = SocketAddrUnix::new(path)?;
    loop {
        match channel.recv::<Dial>() {
            Ok(_) => {}
            Err(crate::RecvError::Closed) => return Ok(()),
            Err(e) => return Err(io::Error::other(e.to_string())),
        }
        let connection = socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )
        .and_then(|fd| connect(&fd, &address).map(|()| fd));
        match connection {
            Ok(fd) => channel.send(&Answer::Connected, &[fd.as_fd()])?,
            Err(e) => channel.send(&Answer::Failed(e.raw_os_error()), &[])?,
        }
    }
}
