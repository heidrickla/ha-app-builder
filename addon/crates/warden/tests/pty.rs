//! Finding 4: a terminal is close-on-exec from the call that makes it.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use protocol::TermSize;

const SIZE: TermSize = TermSize {
    rows: 30,
    cols: 100,
    pixel_width: 0,
    pixel_height: 0,
};

/// Finding 4: a terminal made while another thread starts children must not reach them.
/// One thread makes terminals without pause; the other starts `ls` on its own descriptors.
#[test]
fn a_terminal_being_made_never_reaches_a_child_started_meanwhile() {
    let done = Arc::new(AtomicBool::new(false));
    let maker = {
        let done = done.clone();
        std::thread::spawn(move || {
            let mut made = 0u32;
            while !done.load(Ordering::SeqCst) {
                drop(warden::open_pty(SIZE).expect("a terminal"));
                made += 1;
            }
            made
        })
    };
    let mut leaks = Vec::new();
    for _ in 0..300 {
        let out = Command::new("/bin/ls")
            .args(["-l", "/proc/self/fd/"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .expect("ls");
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let terminal = line.contains("-> /dev/ptmx") || line.contains("-> /dev/pts/");
            let fd = line
                .split(" -> ")
                .next()
                .and_then(|left| left.split_whitespace().last())
                .and_then(|n| n.parse::<u32>().ok());
            if terminal && fd.is_some_and(|fd| fd > 2) {
                leaks.push(line.to_owned());
            }
        }
    }
    done.store(true, Ordering::SeqCst);
    let made = maker.join().unwrap();
    assert!(made > 100, "only {made} terminals were made meanwhile");
    assert!(leaks.is_empty(), "children inherited terminals: {leaks:?}");
}
