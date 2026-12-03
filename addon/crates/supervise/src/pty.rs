//! A child on a pseudo-terminal, for the sign-in that needs a person at a terminal.

use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;

use protocol::{Answer, Exit, Handle, Op, TermSize};

use crate::conn::{self, Killer};
use crate::spawn::{Spec, started};

/// The size of a terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PtySize {
    pub rows: u16,
    pub cols: u16,
    pub pixel_width: u16,
    pub pixel_height: u16,
}

/// The master side of a terminal, which the warden made with the child.
pub trait MasterPty {
    /// A reader of what the program writes.
    ///
    /// # Errors
    /// The descriptor cannot be duplicated.
    fn try_clone_reader(&self) -> io::Result<Box<dyn Read + Send>>;
    /// A writer of what the program reads.
    ///
    /// # Errors
    /// The descriptor cannot be duplicated.
    fn take_writer(&self) -> io::Result<Box<dyn Write + Send>>;
    /// Tells the terminal, and so the program, its new size.
    ///
    /// # Errors
    /// The terminal refused the size.
    fn resize(&self, size: PtySize) -> io::Result<()>;
}

struct Master(std::fs::File);

impl MasterPty for Master {
    fn try_clone_reader(&self) -> io::Result<Box<dyn Read + Send>> {
        Ok(Box::new(self.0.try_clone()?))
    }

    fn take_writer(&self) -> io::Result<Box<dyn Write + Send>> {
        Ok(Box::new(self.0.try_clone()?))
    }

    fn resize(&self, size: PtySize) -> io::Result<()> {
        rustix::termios::tcsetwinsize(
            &self.0,
            rustix::termios::Winsize {
                ws_row: size.rows,
                ws_col: size.cols,
                ws_xpixel: size.pixel_width,
                ws_ypixel: size.pixel_height,
            },
        )?;
        Ok(())
    }
}

/// A started terminal program and its terminal.
pub struct Pty {
    pub master: Box<dyn MasterPty + Send>,
    pub child: PtyChild,
}

/// The program on the terminal: a session leader, so its group is its own. Dropping this ends
/// the group and reaps the child.
#[derive(Debug)]
pub struct PtyChild {
    handle: Option<Handle>,
}

impl PtyChild {
    /// A handle that ends the program and everything it started, from any thread.
    ///
    /// # Panics
    /// The child was already ended.
    #[must_use]
    pub fn killer(&self) -> Killer {
        Killer(self.handle.expect("a child that was not ended"))
    }

    /// Waits for the program; the exit code when it has one. Blocking.
    ///
    /// # Errors
    /// The wait failed.
    pub fn wait(&mut self) -> io::Result<Option<i32>> {
        let handle = self
            .handle
            .ok_or_else(|| io::Error::other("the child was already reaped"))?;
        match conn::request_blocking(Op::Wait(handle))?.0 {
            Answer::Exited(Exit::Code(code)) => Ok(Some(code)),
            Answer::Exited(Exit::Signal { .. }) => Ok(None),
            Answer::Refused(why) => Err(io::Error::other(why)),
            other => Err(io::Error::other(format!("the warden answered {other:?}"))),
        }
    }

    /// Ends the group, reaps the child and sweeps the user when this was its last child. Blocking.
    pub fn end_blocking(mut self) {
        rootfs::blocking::check("supervise::end_blocking");
        if let Some(handle) = self.handle.take() {
            let _ = conn::request_blocking(Op::End(handle));
        }
    }
}

impl Drop for PtyChild {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            conn::let_go(handle);
        }
    }
}

/// Starts `spec` on a terminal of `cols` by `rows`, which its row must allow. Standard stream
/// settings of the spec do not apply: all three are the terminal. The warden makes the terminal
/// with close-on-exec set, starts its own terminal helper as the row's user on the slave side,
/// which takes the terminal and becomes the vetted program, and returns only the master.
///
/// # Errors
/// The terminal cannot be opened, or the program is not safe to run as root or cannot start.
pub async fn spawn_pty(spec: &Spec, cols: u16, rows: u16) -> io::Result<Pty> {
    let size = TermSize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    };
    let request = crate::request::op_for(spec, Some(size))?;
    let delivered = conn::request(request)
        .await
        .map_err(|e| io::Error::other(format!("{}: {e}", spec.program().display())))?;
    let started = started(spec.program(), delivered)?;
    let child = PtyChild {
        handle: Some(started.handle),
    };
    let master: OwnedFd = started
        .master
        .ok_or_else(|| io::Error::other("the warden sent no terminal"))?;
    Ok(Pty {
        master: Box::new(Master(std::fs::File::from(master))),
        child,
    })
}
