//! What the warden's tests share: their block of stand-in users, and the real warden started
//! with the planted builder.
#![allow(dead_code, clippy::disallowed_methods, clippy::disallowed_types)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

pub const WARDEN: &str = env!("CARGO_BIN_EXE_ab-warden");
pub const PLANTED: &str = env!("CARGO_BIN_EXE_planted-builder");
pub const LINGERING: &str = env!("CARGO_BIN_EXE_lingering-broker");

/// The first of this crate's stand-in uids: 7000 above `AB_STAND_IN_FIRST`, apart from the other
/// crates' tests, or a block of the process's own on a shared host.
pub fn first_stand_in() -> u32 {
    if let Some(first) = std::env::var("AB_STAND_IN_FIRST")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
    {
        return first + 7000;
    }
    1_000_000 + (std::process::id() % 1_000_000) * 4096 + 7000
}

/// Whether the test can run: it needs root and setpriv. A run that requires every test (it sets
/// `AB_REQUIRE_CHROMIUM`, as the gate does) fails here instead of skipping.
pub fn can_run(what: &str) -> bool {
    let ok = rustix::process::geteuid().is_root() && Path::new("/usr/bin/setpriv").is_file();
    if !ok {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and {what} needs root and setpriv"
        );
        eprintln!("skipped: {what} needs root and setpriv");
    }
    ok
}

/// The bounding set Docker gives a container that asks for no capabilities, as the add-on
/// does (config.yaml has no `privileged` list): what the warden starts with in the image.
pub const DOCKER_DEFAULT: &str = "-all,+chown,+dac_override,+fsetid,+fowner,+mknod,+net_raw,\
+setgid,+setuid,+setfcap,+setpcap,+net_bind_service,+sys_chroot,+kill,+audit_write";

/// The program every row starts in the tests: a copy of the planted builder where every user
/// may run it, in a directory only root writes; and copies of the stand-in HA broker and of the
/// lingering one there.
pub struct Rows {
    _dir: tempfile::TempDir,
    pub program: PathBuf,
    pub broker: PathBuf,
    pub lingering: PathBuf,
}

/// The stand-in `ab-broker` the workspace's test build makes beside this crate's binaries.
fn built_broker() -> PathBuf {
    Path::new(WARDEN).with_file_name("ab-broker")
}

pub fn rows() -> Rows {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let program = dir.path().join("row-program");
    std::fs::copy(PLANTED, &program).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let broker = dir.path().join("ab-broker");
    if std::fs::copy(built_broker(), &broker).is_ok() {
        std::fs::set_permissions(&broker, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let lingering = dir.path().join("lingering-broker");
    std::fs::copy(LINGERING, &lingering).unwrap();
    std::fs::set_permissions(&lingering, std::fs::Permissions::from_mode(0o755)).unwrap();
    Rows {
        _dir: dir,
        program,
        broker,
        lingering,
    }
}

/// The HA broker of `rows`, checked to be the stand-in build the tests need: it runs as a
/// stand-in user and takes a stand-in Supervisor.
pub fn stand_in_broker(rows: &Rows) -> &Path {
    let said = Command::new(&rows.broker).arg("--version").output();
    let version = said.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    assert!(
        version
            .as_deref()
            .is_ok_and(|v| v.trim_end().ends_with(" stand-in")),
        "{} is not a stand-in ab-broker ({version:?}): build the workspace's tests (cargo nextest run --workspace), which build it beside ab-warden",
        built_broker().display()
    );
    &rows.broker
}

/// The add-on's warden with the planted builder as its builder, given stand-ins for the table's
/// agent, Chromium and builder users, the planted program for every row and a token stand-in
/// in its environment. With `docker`, it starts with Docker's default bounding set.
pub fn warden(
    table: [u32; 3],
    token: &str,
    builder_args: &[&str],
    rows: &Rows,
    docker: bool,
) -> Command {
    let mut command = if docker {
        let mut c = Command::new("/usr/bin/setpriv");
        c.args([
            &format!("--bounding-set={DOCKER_DEFAULT}"),
            "--inh-caps=-all",
            "--",
            WARDEN,
        ]);
        c
    } else {
        Command::new(WARDEN)
    };
    command
        .args(["run", PLANTED])
        .args(builder_args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("AB_TOKEN_STAND_IN", token)
        .env("AB_WARDEN_TABLE", table.map(|id| id.to_string()).join(","))
        .env("AB_WARDEN_ROW_PROGRAM", &rows.program)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

/// `command` under a stand-in for the container's init, as Docker's bounding set and the
/// command's environment have it: a shell that starts it and waits, holding that environment
/// for its whole life, as docker-init holds the container's.
pub fn under_init(command: &Command) -> Command {
    let mut init = Command::new("/usr/bin/setpriv");
    init.args([
        &format!("--bounding-set={DOCKER_DEFAULT}"),
        "--inh-caps=-all",
        "--",
        "/bin/sh",
        "-c",
        "\"$@\"; exit $?",
        "sh",
    ])
    .arg(command.get_program())
    .args(command.get_args())
    .env_clear()
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    for (key, value) in command.get_envs() {
        if let Some(value) = value {
            init.env(key, value);
        }
    }
    init
}

/// Waits for `child` up to `limit`, killing it past that, and returns its output.
pub fn finish(mut child: Child, limit: Duration) -> Output {
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            // A child the warden left behind may hold the pipes open: read what is there now.
            let stderr = child
                .stderr
                .take()
                .map(|e| available(&e.into()))
                .unwrap_or_default();
            panic!(
                "the warden did not stop within {limit:?}; stderr: {}",
                String::from_utf8_lossy(&stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

/// What a pipe holds now, without waiting for its writers to close it.
fn available(pipe: &std::os::fd::OwnedFd) -> Vec<u8> {
    let mut out = Vec::new();
    if rustix::fs::fcntl_setfl(pipe, rustix::fs::OFlags::NONBLOCK).is_err() {
        return out;
    }
    let mut buf = [0u8; 4096];
    while let Ok(n) = rustix::io::read(pipe, &mut buf) {
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    out
}

/// A random value, as hex.
pub fn random_hex() -> String {
    let mut bytes = [0u8; 16];
    rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::empty()).unwrap();
    bytes.iter().fold(String::new(), |mut hex, b| {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
        hex
    })
}

/// Whether a process with this pid exists and is not a zombie.
pub fn alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit(')')
            .next()
            .is_some_and(|rest| !rest.trim_start().starts_with('Z'))
    })
}

/// The real uid of a process, from /proc.
pub fn uid_of(pid: u32) -> Option<u32> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status
        .lines()
        .find_map(|l| l.strip_prefix("Uid:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}
