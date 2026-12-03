//! The result of a place operation, as frames on the pipe the warden made for it: a tag, a
//! length and the payload. Bytes and paths come first, and an [`Outcome`] always last, so a
//! worker that stops early leaves a result that is not taken for a whole one.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

/// The longest outcome, in bytes of JSON.
pub const MAX_OUTCOME: u64 = 16 * 1024 * 1024;

const BYTES: u8 = b'B';
const PATH: u8 = b'P';
const END: u8 = b'E';

/// What a name is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    File,
    Dir,
    Symlink,
    Other,
}

/// `fstat` of what a place holds, as the worker saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stat {
    pub kind: Kind,
    pub size: u64,
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
    pub links: u64,
    pub dev: u64,
    pub ino: u64,
}

/// An entry of a directory; the name as its bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub name: Vec<u8>,
    pub kind: Kind,
}

/// An entry of a walk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Walked {
    pub path: String,
    pub kind: Kind,
    pub size: u64,
}

/// How an operation ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Done,
    Stat(Stat),
    Entries(Vec<Entry>),
    Walked(Vec<Walked>),
    Removed(Vec<String>),
    /// It failed: the kind of the error, as `std::io::ErrorKind` names it, and what it said.
    Fault {
        kind: String,
        message: String,
    },
}

/// One frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Bytes(Vec<u8>),
    Path(String),
    End(Outcome),
}

/// The kinds of error a fault keeps; any other comes back as `Other`.
const KINDS: [io::ErrorKind; 10] = [
    io::ErrorKind::NotFound,
    io::ErrorKind::PermissionDenied,
    io::ErrorKind::AlreadyExists,
    io::ErrorKind::InvalidInput,
    io::ErrorKind::InvalidData,
    io::ErrorKind::UnexpectedEof,
    io::ErrorKind::NotADirectory,
    io::ErrorKind::IsADirectory,
    io::ErrorKind::DirectoryNotEmpty,
    io::ErrorKind::FileTooLarge,
];

impl Outcome {
    /// The fault for `error`.
    #[must_use]
    pub fn fault(error: &io::Error) -> Self {
        Self::Fault {
            kind: format!("{:?}", error.kind()),
            message: error.to_string(),
        }
    }
}

/// The error a fault stands for, of the kind it names.
#[must_use]
pub fn error_of(kind: &str, message: &str) -> io::Error {
    let kind = KINDS
        .into_iter()
        .find(|k| format!("{k:?}") == kind)
        .unwrap_or(io::ErrorKind::Other);
    io::Error::new(kind, message.to_owned())
}

/// Writes one frame.
pub fn write_frame(out: &mut impl Write, frame: &Frame) -> io::Result<()> {
    let (tag, payload): (u8, std::borrow::Cow<'_, [u8]>) = match frame {
        Frame::Bytes(bytes) => (BYTES, bytes.as_slice().into()),
        Frame::Path(path) => (PATH, path.as_bytes().into()),
        Frame::End(outcome) => (
            END,
            serde_json::to_vec(outcome)
                .map_err(io::Error::other)?
                .into(),
        ),
    };
    let len =
        u32::try_from(payload.len()).map_err(|_| io::Error::other("a frame is over 4 GiB"))?;
    let mut head = [0_u8; 5];
    head[0] = tag;
    head[1..].copy_from_slice(&len.to_le_bytes());
    out.write_all(&head)?;
    out.write_all(&payload)
}

/// Reads one frame. A bytes frame may hold at most `max_bytes`, a path [`crate::MAX_REL`]
/// and an outcome [`MAX_OUTCOME`]; a longer one, an unknown tag or an end of the pipe before
/// a whole frame is an error.
pub fn read_frame(input: &mut impl Read, max_bytes: u64) -> io::Result<Frame> {
    let mut head = [0_u8; 5];
    input.read_exact(&mut head)?;
    let len = u64::from(u32::from_le_bytes([head[1], head[2], head[3], head[4]]));
    let max = match head[0] {
        BYTES => max_bytes,
        PATH => crate::MAX_REL as u64,
        END => MAX_OUTCOME,
        tag => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("a frame with the unknown tag {tag}"),
            ));
        }
    };
    if len > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("a frame of {len} bytes is over the limit of {max}"),
        ));
    }
    let mut payload = Vec::new();
    input.take(len).read_to_end(&mut payload)?;
    if payload.len() as u64 != len {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the result ended inside a frame",
        ));
    }
    let bad = |e: String| io::Error::new(io::ErrorKind::InvalidData, e);
    Ok(match head[0] {
        BYTES => Frame::Bytes(payload),
        PATH => Frame::Path(String::from_utf8(payload).map_err(|e| bad(e.to_string()))?),
        _ => Frame::End(serde_json::from_slice(&payload).map_err(|e| bad(e.to_string()))?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_read_back_as_they_were_written() {
        let frames = [
            Frame::Path("a/b".to_owned()),
            Frame::Bytes(b"one".to_vec()),
            Frame::End(Outcome::Removed(vec!["x".to_owned()])),
        ];
        let mut buf = Vec::new();
        for frame in &frames {
            write_frame(&mut buf, frame).unwrap();
        }
        let mut input = buf.as_slice();
        for frame in &frames {
            assert_eq!(&read_frame(&mut input, 16).unwrap(), frame);
        }
        assert_eq!(
            read_frame(&mut input, 16).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn a_frame_over_its_limit_or_cut_short_is_refused() {
        let mut buf = Vec::new();
        write_frame(&mut buf, &Frame::Bytes(vec![0; 32])).unwrap();
        let err = read_frame(&mut buf.as_slice(), 31).unwrap_err();
        assert!(err.to_string().contains("over the limit"), "{err}");
        buf.truncate(20);
        let err = read_frame(&mut buf.as_slice(), 32).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        let err = read_frame(&mut [b'X', 0, 0, 0, 0].as_slice(), 32).unwrap_err();
        assert!(err.to_string().contains("unknown tag"), "{err}");
    }

    #[test]
    fn a_fault_keeps_the_kind_of_its_error() {
        let fault = Outcome::fault(&io::Error::new(io::ErrorKind::NotFound, "gone"));
        let Outcome::Fault { kind, message } = fault else {
            panic!("not a fault");
        };
        assert_eq!(error_of(&kind, &message).kind(), io::ErrorKind::NotFound);
        assert_eq!(error_of("Interrupted", "x").kind(), io::ErrorKind::Other);
    }
}
