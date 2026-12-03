//! On the real start path: the `app-builder` program, started by a warden on its
//! standard input as the add-on starts it, takes its options from the warden's pipe and never
//! opens the options file in its data directory, which holds Home Assistant's token.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::ffi::CStr;
use std::io::{BufRead as _, BufReader, Write as _};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd as _, OwnedFd};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use protocol::{Answer, Channel, Op, Reply, Request};
use rustix::fs::inotify;

const OPTIONS: &CStr = c"options.json";

/// Every name in the data directory opened or read since the last call.
fn opened(watch: &OwnedFd) -> Vec<String> {
    let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
    let mut reader = inotify::Reader::new(watch, &mut buf);
    let mut names = Vec::new();
    while let Ok(event) = reader.next() {
        if let Some(name) = event.file_name() {
            names.push(name.to_string_lossy().into_owned());
        }
    }
    names
}

/// The warden's side of the channel: the options on a pipe, every other operation refused.
/// Says on `asked` when the options were asked for.
fn warden(chan: &Channel, options: &[u8], asked: &mpsc::Sender<()>) {
    while let Ok((request, _fds)) = chan.recv::<Request>() {
        let sent = if request.op == Op::Options {
            let (read, mut write) = std::io::pipe().unwrap();
            write.write_all(options).unwrap();
            drop(write);
            let read = OwnedFd::from(read);
            let reply = Reply {
                id: request.id,
                answer: Answer::Options,
            };
            let sent = chan.send(&reply, &[read.as_fd()]);
            let _ = asked.send(());
            sent
        } else {
            let answer = Answer::Refused("the test's warden makes nothing".into());
            chan.send(
                &Reply {
                    id: request.id,
                    answer,
                },
                &[],
            )
        };
        if sent.is_err() {
            return;
        }
    }
}

#[test]
fn the_builder_takes_its_options_from_the_warden_and_opens_no_options_file() {
    let data = tempfile::tempdir().unwrap();
    let token = "0123456789abcdef0123456789abcdef";
    let file = serde_json::json!({
        "log_level": "error", "public_url": "http://from-the-file:8099", "ha_token": token,
    });
    std::fs::write(
        data.path().join("options.json"),
        serde_json::to_vec(&file).unwrap(),
    )
    .unwrap();
    let watch =
        inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK).unwrap();
    inotify::add_watch(
        &watch,
        data.path(),
        inotify::WatchFlags::OPEN | inotify::WatchFlags::ACCESS,
    )
    .unwrap();

    let (chan, theirs) = Channel::pair().unwrap();
    let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../library");
    let mut child = Command::new(env!("CARGO_BIN_EXE_app-builder"))
        .env_clear()
        .env("AB_DATA", data.path())
        .env("AB_LIBRARY", library)
        .env("AB_PORT", "0")
        .env("AB_MCP_PORT", "0")
        .stdin(Stdio::from(theirs))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (asked, was_asked) = mpsc::channel();
    let options = br#"{"log_level":"info"}"#;
    let serving = std::thread::spawn(move || warden(&chan, options, &asked));
    let (lines, seen) = mpsc::channel();
    for out in [
        Box::new(child.stdout.take().unwrap()) as Box<dyn std::io::Read + Send>,
        Box::new(child.stderr.take().unwrap()),
    ] {
        let lines = lines.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let _ = lines.send(line);
            }
        });
    }
    drop(lines);

    // The builder asks the warden for its options, then serves at the warden's log level:
    // the file's `error` would hide the line that says it listens.
    was_asked
        .recv_timeout(Duration::from_secs(60))
        .expect("the builder never asked the warden for its options");
    let mut said = Vec::new();
    let listening = loop {
        match seen.recv_timeout(Duration::from_secs(60)) {
            Ok(line) if line.contains("listening on") => break true,
            Ok(line) => said.push(line),
            Err(_) => break false,
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    let _ = serving.join();
    assert!(listening, "the builder did not start serving: {said:#?}");
    let names = opened(&watch);
    assert!(
        !names.iter().any(|n| n.as_bytes() == OPTIONS.to_bytes()),
        "the builder opened the options file: {names:?}"
    );
    // The control: the watch sees the file when it is opened.
    std::fs::read(data.path().join("options.json")).unwrap();
    assert!(
        opened(&watch)
            .iter()
            .any(|n| n.as_bytes() == OPTIONS.to_bytes()),
        "the watch saw no open of the options file"
    );
}
