//! The client's checks of what a warden sends: a start answered with a descriptor of the wrong
//! kind is refused, and the child it names is let go of, so the warden ends it.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::future::Future as _;
use std::path::Path;
use std::time::Duration;

use supervise::{Spec, spawn, spawn_pty};
use tokio::io::AsyncReadExt as _;

#[tokio::test]
async fn descriptors_of_the_wrong_kind_are_refused_and_their_children_let_go() {
    assert!(supervise::use_warden(env!("CARGO_BIN_EXE_hostile-warden")));
    // The fake starts nothing; the uid only has to be a lower one.
    let uid = 4_000_000_000;
    let spec = |name: &str| Spec::for_stand_in(format!("/hostile/{name}"), uid);
    // Each refusal names its reason, so a refusal for another reason does not pass.
    let mut let_go = 0;
    for (name, because) in [
        ("regular-file", "RegularFile where a PipeRead belongs"),
        ("wrong-direction", "PipeRead opened with access"),
        ("socket", "Socket where a PipeRead belongs"),
        ("o-path", "an O_PATH descriptor"),
        ("twice", "not in order or one comes twice"),
    ] {
        let error = spawn(&spec(name)).await.expect_err(name).to_string();
        assert!(
            error.contains("the warden's answer was refused") && error.contains(because),
            "{name}: {error}"
        );
        let_go += 1;
    }
    let error = spawn_pty(&spec("pipe-as-master"), 80, 24)
        .await
        .err()
        .expect("pipe-as-master")
        .to_string();
    assert!(error.contains("Fifo where a PtyMaster belongs"), "{error}");
    let_go += 1;
    // An answer whose descriptors do not match it is refused whole by the channel.
    let error = spawn(&spec("missing"))
        .await
        .expect_err("missing")
        .to_string();
    assert!(error.contains("0 descriptors came"), "{error}");

    // The positive control: a pipe of the right kind is taken and read.
    let mut child = spawn(&spec("control")).await.unwrap();
    let mut out = child.stdout.take().expect("the control's output");
    let mut said = String::new();
    tokio::time::timeout(Duration::from_secs(5), out.read_to_string(&mut said))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(said, "hello");
    child.end().await;
    let_go += 1;

    // Every refused start was ended, as was the control: the fake counts the ends it was asked
    // for and reports them as a sweep's `seen`.
    let seen = rootfs::blocking::run(move || {
        supervise::quiesce();
        supervise::sweep_uid(uid, Duration::from_secs(1)).seen
    })
    .await
    .unwrap();
    assert_eq!(seen, let_go);

    // A start whose caller goes away after its answer came but before the caller took it: the
    // answer is not lost with the caller, so the child is let go of too.
    let control = spec("control");
    let mut waited = false;
    for _ in 0..50 {
        let mut start = std::pin::pin!(spawn(&control));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let first = start.as_mut().poll(&mut cx);
        let_go += 1;
        // An answer that came within the first poll is a start like any other, ended by drop.
        if first.is_pending() {
            tokio::time::sleep(Duration::from_millis(500)).await;
            waited = true;
            break;
        }
    }
    assert!(waited, "every start was answered within its first poll");
    let seen = rootfs::blocking::run(move || {
        supervise::quiesce();
        supervise::sweep_uid(uid, Duration::from_secs(1)).seen
    })
    .await
    .unwrap();
    assert_eq!(seen, let_go, "the answer of a start nobody took was lost");

    // Finding 11: a burst of answers nobody claimed, each of which the client ends, comes while
    // the warden reads nothing. The thread that reads only queues those ends, so it drains the
    // burst, and the warden reads the ends after it.
    let flood = tokio::time::timeout(Duration::from_secs(30), async {
        let child = spawn(&spec("flood")).await.unwrap();
        child.end().await;
        rootfs::blocking::run(move || {
            supervise::quiesce();
            supervise::sweep_uid(uid, Duration::from_secs(1)).seen
        })
        .await
        .unwrap()
    })
    .await
    .expect("the client and the warden each waited on the other");
    assert_eq!(flood, let_go + 1 + 5_000, "every unclaimed start was ended");

    // A place's results: a descriptor of the wrong kind, or more than the operation allows.
    rootfs::blocking::run(places).await.unwrap();
}

fn places() {
    use rootfs::Dir as _;
    let kind = programs::place("workspace").unwrap();
    let place = |name: &str| {
        supervise::Place::make(kind, Path::new(&format!("/hostile/{name}")), 4_000_000_000).unwrap()
    };
    let read = |name: &str| {
        place(name)
            .read(Path::new("f"), 64)
            .map_err(|e| e.to_string())
    };
    for (name, because) in [
        ("place-o-path", "an O_PATH descriptor"),
        ("place-wrong-direction", "PipeRead opened with access"),
        ("place-more-after-end", "sent more after its outcome"),
    ] {
        let error = read(name).expect_err(name);
        assert!(error.contains(because), "{name}: {error}");
    }
    let limits = rootfs::Limits {
        max_files: 1,
        max_file_bytes: 64,
        max_total_bytes: 64,
    };
    let error = place("place-too-many-files")
        .read_files(Path::new(""), limits)
        .unwrap_err()
        .to_string();
    assert!(error.contains("more than 1 files"), "{error}");
    let total = rootfs::Limits {
        max_files: 8,
        max_file_bytes: 8,
        max_total_bytes: 12,
    };
    let error = place("place-over-total")
        .read_files(Path::new(""), total)
        .unwrap_err()
        .to_string();
    assert!(error.contains("over the limit"), "{error}");
    // The control: a result of the right kind within its limits is taken.
    assert_eq!(read("place-control").unwrap(), b"hello");
}
