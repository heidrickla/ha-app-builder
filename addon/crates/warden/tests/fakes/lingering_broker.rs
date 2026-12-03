//! A stand-in HA broker for the warden's stop tests. It takes its channel and its handoff as the
//! broker does and says it is ready, then stays when its channel closes, so only the warden's
//! end of it (SIGTERM, its group killed, the sweep of its user) stops it.

use protocol::{Channel, Piece};

fn main() {
    let chan = protocol::start::take_stdin()
        .and_then(Channel::new)
        .expect("standard input is a channel");
    let handoff = protocol::start::take_stdout().expect("the handoff is on standard output");
    protocol::start::read_to_end(handoff, protocol::start::MAX_HANDOFF)
        .expect("the handoff is read to its end");
    chan.send(
        &Piece {
            id: 0,
            seq: 0,
            last: true,
            data: String::new(),
        },
        &[],
    )
    .expect("the warden hears it is ready");
    loop {
        std::thread::park();
    }
}
