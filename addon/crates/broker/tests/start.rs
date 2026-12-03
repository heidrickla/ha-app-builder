//! `ab-broker` as the warden starts it: as a user of its own with an empty environment, its
//! channel on standard input and the handoff pipe on standard output. It refuses any other
//! start, serves typed operations for the mock Home Assistant, refuses what is not one, and
//! ends when its channel closes.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ha::HomeAssistant as _;
use protocol::{Channel, Piece};
use serde_json::json;

const BUILT: &str = env!("CARGO_BIN_EXE_ab-broker");

/// A stand-in for the broker's user: 9000 above `AB_STAND_IN_FIRST`, apart from the other
/// crates' stand-ins.
fn stand_in_user() -> u32 {
    std::env::var("AB_STAND_IN_FIRST")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .map_or_else(
            || 1_000_000 + (std::process::id() % 1_000_000) * 4096 + 9000,
            |first| first + 9000,
        )
}

/// Whether the test can run: it starts the broker as another user, so it needs root. A run
/// that requires every test (`AB_REQUIRE_CHROMIUM`, as the gate sets) fails instead.
fn can_run() -> bool {
    let root = rustix::process::geteuid().is_root();
    if !root {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and the broker's start test needs root"
        );
        eprintln!("skipped: the broker's start test needs root");
    }
    root
}

/// A copy of the built broker every user may run, in a directory only root writes.
fn program(dir: &Path) -> PathBuf {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let program = dir.join("ab-broker");
    std::fs::copy(BUILT, &program).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    program
}

/// The handoff written to a pipe, and its read end.
fn handoff(value: &serde_json::Value) -> OwnedFd {
    let (reader, writer) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).unwrap();
    rustix::io::write(&writer, &serde_json::to_vec(value).unwrap()).unwrap();
    reader
}

fn wait(mut child: Child, limit: Duration) -> std::process::Output {
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > limit {
            let _ = child.kill();
            let out = child.wait_with_output().unwrap();
            panic!(
                "ab-broker did not stop within {limit:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}

#[test]
fn the_test_build_of_the_broker_is_a_stand_in_build() {
    let out = Command::new(BUILT).arg("--version").output().unwrap();
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .trim_end()
            .ends_with(" stand-in")
    );
}

#[test]
fn the_broker_refuses_root_an_environment_and_standard_streams_that_are_not_the_wardens() {
    if !can_run() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let program = program(dir.path());
    let uid = stand_in_user();
    let handoff_value = json!({"mode": "container", "ha_url": "http://127.0.0.1:9", "token": "t"});
    // Each case: what it must say, whether it runs as root, an environment, and whether its
    // standard input is a channel and its standard output the handoff pipe.
    for (want, root, env, channel, pipe) in [
        ("never runs as root", true, false, true, true),
        ("it was given an environment", false, true, true, true),
        ("standard input is not a channel", false, false, false, true),
        (
            "the handoff is not the warden's pipe",
            false,
            false,
            true,
            false,
        ),
    ] {
        let mut command = Command::new(&program);
        command.env_clear().current_dir("/").stderr(Stdio::piped());
        let ours = if channel {
            let (ours, theirs) = Channel::pair().unwrap();
            command.stdin(Stdio::from(theirs));
            Some(ours)
        } else {
            command.stdin(Stdio::null());
            None
        };
        if pipe {
            command.stdout(Stdio::from(handoff(&handoff_value)));
        } else {
            command.stdout(Stdio::null());
        }
        if !root {
            command.uid(uid).gid(uid);
        }
        if env {
            command.env("SUPERVISOR_TOKEN", "planted");
        }
        let out = wait(command.spawn().unwrap(), Duration::from_secs(10));
        drop(ours);
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{want}: it started");
        assert!(said.contains(want), "{want}: it said {said}");
    }
}

#[test]
fn the_broker_serves_typed_operations_refuses_others_and_ends_with_its_channel() {
    if !can_run() {
        return;
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let fake = runtime.block_on(ha::testing::Fake::start());
    let dir = tempfile::tempdir().unwrap();
    let program = program(dir.path());
    let uid = stand_in_user();
    let url = format!("http://{}", fake.addr);
    let (ours, theirs) = Channel::pair().unwrap();
    let child = Command::new(&program)
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::from(theirs))
        .stdout(Stdio::from(handoff(
            &json!({"mode": "container", "ha_url": url, "token": ha::testing::TOKEN}),
        )))
        .stderr(Stdio::piped())
        .uid(uid)
        .gid(uid)
        .spawn()
        .unwrap();
    // Its first piece says it read the handoff and serves.
    let (ready, _) = ours.recv::<Piece>().unwrap();
    assert_eq!((ready.id, ready.last, ready.data.as_str()), (0, true, ""));
    let client = runtime
        .block_on(async { ha::broker::Client::new(ours) })
        .unwrap();
    runtime.block_on(async {
        let address = client.address().await.unwrap();
        assert_eq!(address.ha_url.as_deref(), Some(url.as_str()));
        let connected = client.connect().await.unwrap();
        assert_eq!(connected.mode, ha::Mode::Container);
        assert!(client.states().await.is_ok());
        let refused = client
            .call_untyped(br#"{"type": "get_states"}"#)
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("not a typed operation"),
            "{refused}"
        );
        assert!(client.config().await.is_ok());
    });
    drop(client);
    let out = wait(child, Duration::from_secs(10));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn an_unconfigured_broker_still_serves_and_says_what_is_missing() {
    if !can_run() {
        return;
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let program = program(dir.path());
    let uid = stand_in_user();
    let (ours, theirs) = Channel::pair().unwrap();
    let child = Command::new(&program)
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::from(theirs))
        .stdout(Stdio::from(handoff(
            &json!({"mode": "container", "token": ""}),
        )))
        .stderr(Stdio::piped())
        .uid(uid)
        .gid(uid)
        .spawn()
        .unwrap();
    let (ready, _) = ours.recv::<Piece>().unwrap();
    assert_eq!(ready.id, 0);
    let client = runtime
        .block_on(async { ha::broker::Client::new(ours) })
        .unwrap();
    runtime.block_on(async {
        let error = client.connect().await.unwrap_err();
        assert!(matches!(error, ha::Error::Config(_)), "{error}");
        assert_eq!(client.address().await.unwrap().ha_url, None);
    });
    drop(client);
    assert!(wait(child, Duration::from_secs(10)).status.success());
}
