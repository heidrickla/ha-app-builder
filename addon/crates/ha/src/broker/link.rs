//! Messages as pieces on a channel: each is split into [`Piece`]s that fit a packet, and put
//! back together on the other side within limits.

use std::collections::HashMap;
use std::io;

use base64::Engine as _;
use protocol::{Channel, Piece, Writer};

/// The base64 characters of one piece: a multiple of four, so each piece decodes on its own,
/// and small enough that a piece with its fields fits a packet.
const PIECE_CHARS: usize = 48 * 1024;

/// The largest request, in bytes: an upload chunk of 1 MiB in base64 with room to spare.
pub const MAX_REQUEST: usize = 4 * 1024 * 1024;

/// The largest reply, in bytes: the states of a large home.
pub const MAX_REPLY: usize = 64 * 1024 * 1024;

/// The most messages being put together at once.
const MAX_OPEN: usize = 64;

/// The most bytes held over every message being put together: two requests at their largest.
pub(crate) const MAX_HELD: usize = 2 * MAX_REQUEST;

/// Sends `bytes` as the message `id`, and returns once its pieces are queued.
pub(crate) fn send(writer: &Writer, id: u64, bytes: &[u8]) -> io::Result<()> {
    send_pieces(writer, id, bytes, false)
}

/// As [`send`], and returns once its pieces are out on the channel.
pub(crate) fn send_waiting(writer: &Writer, id: u64, bytes: &[u8]) -> io::Result<()> {
    send_pieces(writer, id, bytes, true)
}

fn send_pieces(writer: &Writer, id: u64, bytes: &[u8], wait: bool) -> io::Result<()> {
    let text = base64::engine::general_purpose::STANDARD.encode(bytes);
    let chunks: Vec<&[u8]> = if text.is_empty() {
        vec![&[][..]]
    } else {
        text.as_bytes().chunks(PIECE_CHARS).collect()
    };
    let last = chunks.len() - 1;
    for (n, chunk) in chunks.into_iter().enumerate() {
        let piece = Piece {
            id,
            seq: u32::try_from(n).map_err(|_| io::Error::other("a message of too many pieces"))?,
            last: n == last,
            data: String::from_utf8_lossy(chunk).into_owned(),
        };
        // The writer sends in order, so once the last piece is out every piece is.
        if wait && piece.last {
            writer.send(&piece, Vec::new())?;
        } else {
            writer.post(&piece, Vec::new())?;
        }
    }
    Ok(())
}

/// The first piece the broker sends once it is ready to serve: the warden waits for it before
/// it starts the builder, and keeps it.
pub fn ready(chan: &Channel) -> io::Result<()> {
    chan.send(
        &Piece {
            id: 0,
            seq: 0,
            last: true,
            data: String::new(),
        },
        &[],
    )
}

/// What a piece adds: the whole message once its last piece came, or the message's id and why
/// it is refused.
pub(crate) type Added = Result<Option<(u64, Vec<u8>)>, (u64, String)>;

/// Messages being put together, by id: each within `max` bytes, and all of them within `held`.
pub(crate) struct Pieces {
    open: HashMap<u64, (u32, Vec<u8>)>,
    max: usize,
    held: usize,
}

impl Pieces {
    pub(crate) fn new(max: usize, held: usize) -> Self {
        Self {
            open: HashMap::new(),
            max,
            held,
        }
    }

    fn holding(&self) -> usize {
        self.open.values().map(|(_, bytes)| bytes.len()).sum()
    }

    /// Adds a piece: the whole message once its last piece came, or why the message is
    /// refused (its pieces are dropped).
    pub(crate) fn add(&mut self, piece: &Piece) -> Added {
        let id = piece.id;
        if !self.open.contains_key(&id) && self.open.len() >= MAX_OPEN {
            return Err((id, format!("more than {MAX_OPEN} messages at once")));
        }
        let holding = self.holding();
        let (next, bytes) = self.open.entry(id).or_default();
        let why = if piece.seq == *next {
            match base64::engine::general_purpose::STANDARD.decode(piece.data.as_bytes()) {
                Ok(decoded) if holding + decoded.len() > self.held => Some(format!(
                    "the messages being put together are over {} bytes",
                    self.held
                )),
                Ok(decoded) if bytes.len() + decoded.len() <= self.max => {
                    bytes.extend(decoded);
                    *next += 1;
                    None
                }
                Ok(_) => Some(format!("a message over the limit of {} bytes", self.max)),
                Err(_) => Some("a piece is not base64".to_owned()),
            }
        } else {
            Some(format!("piece {} came where {} belongs", piece.seq, *next))
        };
        if let Some(why) = why {
            self.open.remove(&id);
            return Err((id, why));
        }
        if piece.last {
            let (_, whole) = self.open.remove(&id).unwrap_or_default();
            return Ok(Some((id, whole)));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pieces_of(id: u64, bytes: &[u8]) -> Vec<Piece> {
        let (a, b) = Channel::pair().unwrap();
        let b = Channel::new(b).unwrap();
        let writer = a.writer().unwrap();
        send(&writer, id, bytes).unwrap();
        let mut out = Vec::new();
        loop {
            let (piece, _) = b.recv::<Piece>().unwrap();
            let last = piece.last;
            out.push(piece);
            if last {
                return out;
            }
        }
    }

    #[test]
    fn a_message_larger_than_a_packet_comes_back_whole() {
        let big: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
        let pieces = pieces_of(9, &big);
        assert!(pieces.len() > 1);
        let mut open = Pieces::new(MAX_REPLY, MAX_REPLY);
        let mut whole = None;
        for piece in pieces {
            whole = open.add(&piece).unwrap();
        }
        assert_eq!(whole, Some((9, big)));
        let empty = pieces_of(4, b"");
        assert_eq!(empty.len(), 1);
        assert_eq!(
            Pieces::new(1, 1).add(&empty[0]).unwrap(),
            Some((4, Vec::new()))
        );
    }

    #[test]
    fn a_piece_out_of_order_or_over_the_limit_refuses_its_message() {
        let mut open = Pieces::new(10, 10);
        let piece = |seq, last, data: &str| Piece {
            id: 1,
            seq,
            last,
            data: data.to_owned(),
        };
        assert!(open.add(&piece(1, true, "")).is_err());
        assert!(open.add(&piece(0, false, "AAAA")).unwrap().is_none());
        assert!(open.add(&piece(0, true, "AAAA")).is_err());
        let over = base64::engine::general_purpose::STANDARD.encode([0u8; 11]);
        assert!(open.add(&piece(0, true, &over)).is_err());
        assert!(open.add(&piece(0, true, "not base64!")).is_err());
        let mut full = Pieces::new(10, 10);
        for id in 0..MAX_OPEN as u64 {
            let p = Piece {
                id,
                seq: 0,
                last: false,
                data: String::new(),
            };
            assert!(full.add(&p).unwrap().is_none());
        }
        let one_more = Piece {
            id: 999,
            seq: 0,
            last: true,
            data: String::new(),
        };
        assert!(full.add(&one_more).is_err());
    }

    #[test]
    fn the_messages_being_put_together_hold_no_more_than_their_budget() {
        let mut open = Pieces::new(10, 16);
        let piece = |id, last| Piece {
            id,
            seq: 0,
            last,
            data: base64::engine::general_purpose::STANDARD.encode([0u8; 8]),
        };
        assert!(open.add(&piece(1, false)).unwrap().is_none());
        assert!(open.add(&piece(2, false)).unwrap().is_none());
        // A third message would hold 24 bytes, each within its own limit of 10.
        let (id, why) = open.add(&piece(3, false)).unwrap_err();
        assert_eq!(id, 3);
        assert!(why.contains("over 16 bytes"), "{why}");
        // Once one is whole it is no longer held, and another fits.
        assert!(Pieces::new(10, 16).add(&piece(4, true)).unwrap().is_some());
    }
}
