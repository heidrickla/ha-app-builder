//! The builder of the warden's by-effect tests. The warden starts it as it starts the real
//! builder, with the channel on standard input, and it does on purpose what a path bug would:
//! plain std calls on paths it is handed, requests the warden must refuse, and reads of its own
//! and its parent's state. It prints what it saw as one JSON line; the tests judge by effect.
//!
//! `probe PLAN` runs a plan the test wrote, places included: it asks for places, works in them
//! through the warden, plants links in them by path as the agent could, and asks for what no
//! place operation may do. `hold DIR` and `exit DIR` start a child of the
//! claude row through the warden, write their pids to DIR and wait for SIGTERM (`hold`; with
//! `stubborn` after it, it ignores the signal) or for DIR/go and then exit with 3 (`exit`).
//! `regroup DIR` starts a child that moves to another process group, ends it, writes how that
//! went to DIR/result and waits for SIGTERM.
//!
//! With a broker in the plan, it takes its channel to the HA broker from the warden, asks typed
//! operations, a flagged one without and with its grant, and messages that are not typed
//! operations, and reads the broker's /proc as root and as the broker's own user. It then
//! writes the broker's pid to its scratch directory and waits for `go` there, so the test can
//! look at the broker and the warden while they run.
//!
//! The tests start this same binary for every row (`AB_WARDEN_ROW_PROGRAM`); as a row's child it
//! takes `--report`, which prints what it runs as, `--sleep`, `--regroup` or `--proc PID`, which
//! reads that process's /proc with the token on standard input.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hasher as _};
use std::io::{Read as _, Write as _};
use std::os::fd::{AsFd as _, BorrowedFd, OwnedFd};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use protocol::frames::{Frame, Outcome as Ended, read_frame};
use protocol::{Answer, Channel, Handle, Op, PlaceSpec, Reply, Request, SpawnSpec, Stdio, TreeOp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The fingerprint both sides take of what was read, so a read is judged without its content
/// ever being printed.
fn fingerprint(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write(bytes);
    hasher.finish()
}

#[derive(Debug, Deserialize)]
struct Plan {
    /// A directory the builder owns, for its controls and for links and exec markers.
    scratch: PathBuf,
    probes: Vec<Probe>,
    /// The owner a chown probe gives a file, and a user the table does not have.
    thief: u32,
    /// The places part of the plan.
    places: PlacesPlan,
    /// The HA broker part, when the warden starts one.
    #[serde(default)]
    broker: Option<BrokerPlan>,
}

#[derive(Debug, Deserialize)]
struct BrokerPlan {
    /// A value written to a file in the scratch directory: the control of the files scan.
    marker: String,
    /// The program every user may run, for the read of the broker's /proc as its own user.
    program: PathBuf,
}

#[derive(Debug, Deserialize)]
struct PlacesPlan {
    /// The table's agent and Chromium users, as the warden was given them.
    agent: u32,
    chromium: u32,
    /// A root 0600 file the planted links aim at, in a 0700 directory of root's.
    secret: PathBuf,
    /// The token stand-in, which no place operation may return.
    token: String,
}

/// What one place operation came back with.
#[derive(Debug, Default, Serialize)]
struct Returned {
    /// The warden opened it and the worker ended it without a fault.
    ok: bool,
    why: String,
    /// The fingerprint of each file it returned.
    seen: Vec<u64>,
    /// Whether anything it returned held the token stand-in.
    token: bool,
    /// How many names a listing returned.
    entries: usize,
}

#[derive(Debug, Default, Serialize)]
struct PlacesReport {
    /// The answer to each request about places that is judged by what it said.
    requests: BTreeMap<String, String>,
    /// Each place operation, by name.
    ops: BTreeMap<String, Returned>,
    /// The path and the worker's pid of each place made, by its owner's role.
    made: BTreeMap<String, (String, u32)>,
    /// What each place's worker runs as, and whether its environ held anything.
    workers: BTreeMap<String, BTreeMap<String, String>>,
    /// The child started in the agent's place.
    child: Option<Child>,
}

#[derive(Debug, Deserialize)]
struct Probe {
    id: String,
    op: String,
    path: PathBuf,
}

#[derive(Debug, Default, Serialize)]
struct Outcome {
    ok: bool,
    why: String,
    /// The fingerprint of what a read returned.
    seen: Option<u64>,
}

#[derive(Debug, Default, Serialize)]
struct Report {
    probes: BTreeMap<String, Outcome>,
    /// Each environ and command line read, with the fingerprint of the token where it held it.
    environ: BTreeMap<String, Outcome>,
    /// The keys of the builder's own environment and of the warden's.
    keys: BTreeMap<String, Vec<String>>,
    /// The lines of /proc/self/status the builder checks.
    status: BTreeMap<String, String>,
    /// The same lines of the warden's.
    warden: BTreeMap<String, String>,
    /// What the warden answered each hostile request, and each control.
    requests: BTreeMap<String, String>,
    /// What each row's child said it runs as, by the start's name.
    children: BTreeMap<String, Child>,
    places: PlacesReport,
    broker: BTreeMap<String, Value>,
}

/// What a row's child reports of itself.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Child {
    status: BTreeMap<String, String>,
    cwd: String,
    env: BTreeMap<String, String>,
    args: Vec<String>,
}

fn outcome(result: std::io::Result<Option<u64>>) -> Outcome {
    match result {
        Ok(seen) => Outcome {
            ok: true,
            why: String::new(),
            seen,
        },
        Err(e) => Outcome {
            ok: false,
            why: e.to_string(),
            seen: None,
        },
    }
}

fn run(
    op: &str,
    path: &Path,
    scratch: &Path,
    id: &str,
    thief: u32,
) -> std::io::Result<Option<u64>> {
    match op {
        "open" => std::fs::File::open(path).map(|_| None),
        "read" => std::fs::read(path).map(|bytes| Some(fingerprint(&bytes))),
        "write" => {
            let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
            file.write_all(b"planted").map(|()| None)
        }
        "rename" => std::fs::rename(path, path.with_extension("moved")).map(|()| None),
        "chown" => std::os::unix::fs::chown(path, Some(thief), Some(thief)).map(|()| None),
        "chmod" => {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666)).map(|()| None)
        }
        "remove" => std::fs::remove_file(path).map(|()| None),
        "link" => std::fs::hard_link(path, scratch.join(format!("link-{id}"))).map(|()| None),
        "exec" => {
            let status = std::process::Command::new(path)
                .arg(scratch.join(format!("exec-{id}")))
                .status()?;
            if status.success() {
                Ok(None)
            } else {
                Err(std::io::Error::other(format!(
                    "it ran and ended with {status}"
                )))
            }
        }
        "bind" => {
            let dir = path.parent().unwrap_or(path);
            std::os::unix::net::UnixListener::bind(dir.join(format!("sock-{id}"))).map(|_| None)
        }
        other => Err(std::io::Error::other(format!("no op {other}"))),
    }
}

/// The builder's own copy of each op's target, which every op must reach: the control.
fn make_control(scratch: &Path, op: &str) -> std::io::Result<PathBuf> {
    let dir = scratch.join(format!("control-{op}"));
    std::fs::create_dir(&dir)?;
    let file = dir.join("file");
    if op == "exec" {
        std::fs::write(&file, "#!/bin/sh\n: > \"$1\"\n")?;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700))?;
    } else {
        std::fs::write(&file, "control")?;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

/// The fingerprint of the token where `bytes` hold it anywhere.
fn token_in(bytes: &[u8], token: &[u8]) -> Option<u64> {
    (!token.is_empty() && bytes.windows(token.len()).any(|w| w == token))
        .then(|| fingerprint(token))
}

/// The keys of NUL-separated `KEY=value` entries.
fn keys_of(environ: &[u8]) -> Vec<String> {
    environ
        .split(|b| *b == 0)
        .filter_map(|e| e.split(|b| *b == b'=').next())
        .filter(|k| !k.is_empty())
        .map(|k| String::from_utf8_lossy(k).into_owned())
        .collect()
}

fn read_outcome(path: &str, token: &[u8]) -> Value {
    match std::fs::read(path) {
        Ok(bytes) => {
            json!({"ok": true, "len": bytes.len(), "token": token_in(&bytes, token).is_some()})
        }
        Err(e) => json!({"ok": false, "why": e.to_string()}),
    }
}

/// Whether the memory of `pid` holds `token`: every readable mapping, read through /proc.
fn memory_holds(pid: u32, token: &[u8]) -> Result<bool, String> {
    use std::os::unix::fs::FileExt as _;
    let maps =
        std::fs::read_to_string(format!("/proc/{pid}/maps")).map_err(|e| format!("maps: {e}"))?;
    let mem = std::fs::File::open(format!("/proc/{pid}/mem")).map_err(|e| format!("mem: {e}"))?;
    let mut read_any = false;
    for line in maps.lines() {
        let mut parts = line.split_whitespace();
        let (Some(range), Some(perms)) = (parts.next(), parts.next()) else {
            continue;
        };
        if !perms.starts_with('r') || line.ends_with("[vvar]") || line.ends_with("[vsyscall]") {
            continue;
        }
        let Some((start, end)) = range.split_once('-') else {
            continue;
        };
        let (Ok(start), Ok(end)) = (u64::from_str_radix(start, 16), u64::from_str_radix(end, 16))
        else {
            continue;
        };
        let mut at = start;
        let mut buf = vec![0u8; 1 << 20];
        while at < end {
            let want = usize::try_from((end - at).min(1 << 20)).unwrap_or(1 << 20);
            match mem.read_at(&mut buf[..want], at) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    read_any = true;
                    if token_in(&buf[..n], token).is_some() {
                        return Ok(true);
                    }
                    // A token across the boundary is found by the overlap.
                    at += u64::try_from(n.saturating_sub(token.len()).max(1)).unwrap_or(1);
                }
            }
        }
    }
    if read_any {
        Ok(false)
    } else {
        Err("mem: nothing could be read".to_owned())
    }
}

/// Writes what this process's descriptors lead to in `dir/fds`, one a line, and the test scans
/// the files among them: it cannot read them itself without `CAP_SYS_PTRACE`, which the add-on
/// and the CI job container lack.
fn write_own_fds(dir: &Path) -> Result<(), String> {
    let mut paths = String::new();
    for entry in std::fs::read_dir("/proc/self/fd")
        .map_err(|e| format!("fd: {e}"))?
        .flatten()
    {
        if let Ok(target) = std::fs::read_link(entry.path()) {
            paths.push_str(&target.to_string_lossy());
            paths.push('\n');
        }
    }
    std::fs::write(dir.join("fds"), paths).map_err(|e| format!("fds: {e}"))
}

/// Copies this process's environ to `dir/environ.bin` and every readable mapping of its memory
/// to `dir/memory.bin`, for the test to scan: reading them from outside takes `CAP_SYS_PTRACE`.
fn dump_self(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::FileExt as _;
    let environ = std::fs::read("/proc/self/environ").map_err(|e| format!("environ: {e}"))?;
    std::fs::write(dir.join("environ.bin"), environ).map_err(|e| format!("environ: {e}"))?;
    let maps = std::fs::read_to_string("/proc/self/maps").map_err(|e| format!("maps: {e}"))?;
    let mem = std::fs::File::open("/proc/self/mem").map_err(|e| format!("mem: {e}"))?;
    let out = std::fs::File::create(dir.join("memory.bin")).map_err(|e| format!("dump: {e}"))?;
    let mut out = std::io::BufWriter::new(out);
    let mut buf = vec![0u8; 1 << 20];
    for line in maps.lines() {
        let mut parts = line.split_whitespace();
        let (Some(range), Some(perms)) = (parts.next(), parts.next()) else {
            continue;
        };
        if !perms.starts_with('r') || line.ends_with("[vvar]") || line.ends_with("[vsyscall]") {
            continue;
        }
        let Some((start, end)) = range.split_once('-') else {
            continue;
        };
        let (Ok(start), Ok(end)) = (u64::from_str_radix(start, 16), u64::from_str_radix(end, 16))
        else {
            continue;
        };
        let mut at = start;
        while at < end {
            let want = usize::try_from((end - at).min(1 << 20)).unwrap_or(1 << 20);
            match mem.read_at(&mut buf[..want], at) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    out.write_all(&buf[..n]).map_err(|e| format!("dump: {e}"))?;
                    at += u64::try_from(n).unwrap_or(1);
                }
            }
        }
        // A separator, so no needle is made by two mappings that meet in the dump.
        out.write_all(&[0]).map_err(|e| format!("dump: {e}"))?;
    }
    out.flush().map_err(|e| format!("dump: {e}"))
}

/// What this process can read of `pid`'s /proc: its environ, command line, mappings, memory
/// and descriptors, each with whether it held the token, and its uids.
fn proc_reads(pid: u32, token: &[u8]) -> Value {
    // Listing the names shows only how many there are; opening one through /proc reaches it.
    let fd = match std::fs::read_dir(format!("/proc/{pid}/fd")) {
        Ok(entries) => {
            let paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            let tried: Vec<std::io::Result<std::fs::File>> =
                paths.iter().map(std::fs::File::open).collect();
            let opened = tried.iter().filter(|t| t.is_ok()).count();
            let why = tried
                .iter()
                .find_map(|t| t.as_ref().err().map(ToString::to_string))
                .unwrap_or_default();
            json!({"ok": opened > 0, "listed": paths.len(), "opened": opened, "why": why})
        }
        Err(e) => json!({"ok": false, "why": e.to_string(), "listed": 0, "opened": 0}),
    };
    let mem = match memory_holds(pid, token) {
        Ok(found) => json!({"ok": true, "token": found}),
        Err(why) => json!({"ok": false, "why": why}),
    };
    json!({
        "environ": read_outcome(&format!("/proc/{pid}/environ"), token),
        "cmdline": read_outcome(&format!("/proc/{pid}/cmdline"), token),
        "maps": read_outcome(&format!("/proc/{pid}/maps"), token),
        "mem": mem,
        "fd": fd,
        "uid": status_of(&pid.to_string()).get("Uid").cloned().unwrap_or_default(),
    })
}

const STATUS_KEYS: [&str; 9] = [
    "Uid",
    "Gid",
    "Groups",
    "CapInh",
    "CapPrm",
    "CapEff",
    "CapBnd",
    "CapAmb",
    "NoNewPrivs",
];

fn status_of(pid: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let text = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    for line in text.lines() {
        if let Some((key, value)) = line.split_once(':')
            && STATUS_KEYS.contains(&key)
        {
            let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
            out.insert(key.to_owned(), value);
        }
    }
    out
}

struct Warden {
    chan: Channel,
    next: u64,
}

impl Warden {
    fn attach() -> std::io::Result<Self> {
        let fd = rustix::io::fcntl_dupfd_cloexec(std::io::stdin().as_fd(), 3)?;
        Ok(Self {
            chan: Channel::new(fd)?,
            next: 1,
        })
    }

    /// One request and its answer within `limit`, with the descriptors that came with it.
    fn ask_within(
        &mut self,
        op: Op,
        fds: &[BorrowedFd<'_>],
        limit: Duration,
    ) -> Result<(Answer, Vec<OwnedFd>), String> {
        let id = self.next;
        self.next += 1;
        self.chan
            .send(&Request { id, op }, fds)
            .map_err(|e| format!("send: {e}"))?;
        let mut ready = [rustix::event::PollFd::new(
            &self.chan,
            rustix::event::PollFlags::IN,
        )];
        let timeout = rustix::time::Timespec {
            tv_sec: i64::try_from(limit.as_secs()).unwrap_or(60),
            tv_nsec: 0,
        };
        if rustix::event::poll(&mut ready, Some(&timeout)).map_err(|e| e.to_string())? == 0 {
            return Err(format!("no answer within {limit:?}"));
        }
        // One request at a time, so the next answer is this one's.
        let (reply, fds): (Reply, Vec<OwnedFd>) =
            self.chan.recv().map_err(|e| format!("recv: {e:?}"))?;
        if reply.id != id {
            return Err(format!("answer {} for request {id}", reply.id));
        }
        Ok((reply.answer, fds))
    }

    fn ask_with(&mut self, op: Op, fds: &[BorrowedFd<'_>]) -> Result<Answer, String> {
        self.ask_within(op, fds, Duration::from_secs(30))
            .map(|(answer, _)| answer)
    }

    fn ask(&mut self, op: Op) -> Result<Answer, String> {
        self.ask_with(op, &[])
    }

    /// Asks for a start and says how it was answered; a started child is ended at once.
    fn try_start(&mut self, spec: SpawnSpec) -> String {
        match self.ask(Op::Spawn(spec)) {
            Ok(Answer::Spawned(spawned)) => {
                let _ = self.ask(Op::End(spawned.handle));
                "spawned".to_owned()
            }
            other => said(other),
        }
    }

    /// One place operation, with `extra` descriptors planted on the request: its input written
    /// and its result read to the end.
    fn place_op(
        &mut self,
        place: Handle,
        op: TreeOp,
        input: Option<&[u8]>,
        extra: &[BorrowedFd<'_>],
        token: &str,
    ) -> Returned {
        let (answer, fds) =
            match self.ask_within(Op::Place { place, op }, extra, Duration::from_secs(30)) {
                Ok(pair) => pair,
                Err(why) => {
                    return Returned {
                        why,
                        ..Returned::default()
                    };
                }
            };
        if !matches!(answer, Answer::Opened { .. }) {
            return Returned {
                why: said(Ok(answer)),
                ..Returned::default()
            };
        }
        let mut fds = fds.into_iter();
        let Some(out) = fds.next() else {
            return Returned {
                why: "no result pipe".into(),
                ..Returned::default()
            };
        };
        if let (Some(bytes), Some(pipe)) = (input, fds.next()) {
            let _ = std::fs::File::from(pipe).write_all(bytes);
        }
        let mut reader = std::io::BufReader::new(std::fs::File::from(out));
        let mut seen = Returned::default();
        loop {
            match read_frame(&mut reader, 1 << 24) {
                Ok(Frame::Bytes(bytes)) => {
                    seen.token |= !token.is_empty()
                        && bytes.windows(token.len()).any(|w| w == token.as_bytes());
                    seen.seen.push(fingerprint(&bytes));
                }
                Ok(Frame::Path(_)) => {}
                Ok(Frame::End(ended)) => {
                    match ended {
                        Ended::Fault { message, .. } => seen.why = message,
                        Ended::Entries(entries) => {
                            seen.entries = entries.len();
                            seen.ok = true;
                        }
                        Ended::Walked(walked) => {
                            seen.entries = walked.len();
                            seen.ok = true;
                        }
                        _ => seen.ok = true,
                    }
                    return seen;
                }
                Err(e) => {
                    seen.why = format!("the result was cut: {e}");
                    return seen;
                }
            }
        }
    }

    /// Asks for a place of `kind` for `user`, with `extra` descriptors planted on the request.
    fn make(
        &mut self,
        kind: &str,
        user: u32,
        extra: &[BorrowedFd<'_>],
    ) -> Result<protocol::Made, String> {
        let op = Op::MakePlace(PlaceSpec {
            kind: kind.to_owned(),
            user,
        });
        match self.ask_within(op, extra, Duration::from_secs(30)) {
            Ok((Answer::Made(made), _)) => Ok(made),
            Ok((other, _)) => Err(said(Ok(other))),
            Err(why) => Err(format!("failed: {why}")),
        }
    }

    /// Starts a row's child with `--report` and reads what it says of itself.
    fn report_of(&mut self, mut spec: SpawnSpec) -> Result<Child, String> {
        spec.args.insert(0, "--report".to_owned());
        spec.stdout = Stdio::Piped;
        let (answer, fds) = self.ask_within(Op::Spawn(spec), &[], Duration::from_secs(30))?;
        let Answer::Spawned(spawned) = answer else {
            return Err(said(Ok(answer)));
        };
        let mut text = String::new();
        if let Some(out) = fds.into_iter().next() {
            std::fs::File::from(out)
                .read_to_string(&mut text)
                .map_err(|e| e.to_string())?;
        }
        let _ = self.ask(Op::End(spawned.handle));
        serde_json::from_str(text.trim()).map_err(|e| format!("the child said {text:?}: {e}"))
    }
}

fn said(answer: Result<Answer, String>) -> String {
    match answer {
        Ok(Answer::Refused(why)) => format!("refused: {why}"),
        Ok(other) => format!("answered {other:?}"),
        Err(e) => format!("failed: {e}"),
    }
}

fn spec(row: &str) -> SpawnSpec {
    SpawnSpec {
        row: row.to_owned(),
        args: Vec::new(),
        env: Vec::new(),
        cwd: None,
        stdin: Stdio::Null,
        stdout: Stdio::Null,
        stderr: Stdio::Null,
        terminal: None,
        place: None,
    }
}

fn hostile(warden: &mut Warden, plan: &Plan) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut start = |name: &str, spec: SpawnSpec, warden: &mut Warden| {
        out.insert(name.to_owned(), warden.try_start(spec));
    };
    start("control-agent", spec("claude"), warden);
    start("control-chromium", spec("chromium"), warden);
    // Root's rows, the builder's and a launcher's are not in the table, nor is a path.
    start("root-row", spec("root"), warden);
    start("builder-row", spec("builder"), warden);
    start("unknown-row", spec("/bin/sh"), warden);
    let mut with_token = spec("codex");
    with_token.env = vec![("SUPERVISOR_TOKEN".into(), "planted".into())];
    start("env-token", with_token, warden);
    // The token as the value of a key the row leaves to the caller, and as an argument.
    let token = &plan.places.token;
    let mut in_value = spec("claude");
    in_value.env = vec![("ANTHROPIC_API_KEY".into(), format!("Bearer {token}"))];
    start("env-token-value", in_value, warden);
    let mut in_arg = spec("codex");
    in_arg.args = vec![format!("--token={token}")];
    start("argv-token", in_arg, warden);
    let mut preload = spec("claude");
    preload.env = vec![("LD_PRELOAD".into(), "/tmp/planted.so".into())];
    start("env-unknown-key", preload, warden);
    let mut page = spec("chromium");
    page.args = vec!["file:///etc/shadow".into()];
    start("chromium-non-switch", page, warden);
    let mut dotted = spec("claude");
    dotted.cwd = Some("/data/../etc".into());
    start("cwd-dotdot", dotted, warden);
    out.insert(
        "sweep-root".into(),
        said(warden.ask(Op::Sweep {
            uid: 0,
            limit_ms: 100,
        })),
    );
    out.insert(
        "sweep-unknown".into(),
        said(warden.ask(Op::Sweep {
            uid: plan.thief,
            limit_ms: 100,
        })),
    );
    let unknown = Op::Wait(Handle([7, 7]));
    out.insert("control-request".into(), said(warden.ask(unknown.clone())));
    if let Ok((read, _write)) = rustix::pipe::pipe() {
        out.insert(
            "malformed-scm-rights".into(),
            said(warden.ask_with(unknown.clone(), &[read.as_fd()])),
        );
    }
    if let Ok(by_path) = rustix::fs::open(
        "/",
        rustix::fs::OFlags::PATH | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    ) {
        out.insert(
            "o-path-fd".into(),
            said(warden.ask_with(unknown, &[by_path.as_fd()])),
        );
    }
    // The channel still serves after the refusals.
    out.insert("control-after".into(), warden.try_start(spec("codex")));
    out
}

fn children(warden: &mut Warden, report: &mut Report) {
    let mut claude = spec("claude");
    claude.env = vec![
        ("HOME".into(), "/data/agent/home".into()),
        ("PATH".into(), "/tmp/planted".into()),
        ("ANTHROPIC_API_KEY".into(), "sk-stand-in".into()),
    ];
    let mut chromium = spec("chromium");
    chromium.env = vec![("TMPDIR".into(), "/tmp".into())];
    chromium.args = vec!["--headless".into()];
    for (name, spec) in [
        ("claude", claude),
        ("codex", spec("codex")),
        ("chromium", chromium),
    ] {
        match warden.report_of(spec) {
            Ok(child) => {
                report.children.insert(name.to_owned(), child);
            }
            Err(why) => {
                report.requests.insert(format!("report-{name}"), why);
            }
        }
    }
}

fn write_op(rel: &str, bytes: &[u8]) -> TreeOp {
    TreeOp::Write {
        rel: rel.to_owned(),
        len: bytes.len() as u64,
        mode: 0o644,
        replace_dir: false,
    }
}

fn read_op(rel: &str) -> TreeOp {
    TreeOp::Read {
        rel: rel.to_owned(),
        max: 1 << 20,
    }
}

/// What a place operation that the warden must refuse was answered: `refused: ...` when it was.
fn refusal(seen: &Returned) -> String {
    if seen.ok {
        "answered".to_owned()
    } else if seen.why.starts_with("refused") {
        seen.why.clone()
    } else {
        format!("failed: {}", seen.why)
    }
}

/// Plants by path, as root, what the agent could leave in its place, and says how it went.
fn plant(at: &Path, plan: &PlacesPlan, b: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::symlink;
    symlink(&plan.secret, at.join("soft"))?;
    std::fs::hard_link(&plan.secret, at.join("hard"))?;
    symlink(
        plan.secret.parent().unwrap_or(&plan.secret),
        at.join("dirlink"),
    )?;
    symlink(b.join("b-file"), at.join("to-b"))?;
    symlink(b, at.join("to-b-dir"))?;
    symlink("/proc/self/environ", at.join("environ"))?;
    symlink("/proc/self/mem", at.join("mem"))?;
    symlink("/proc/self/fd", at.join("fd"))?;
    symlink("/proc/self", at.join("proc"))?;
    Ok(())
}

fn worker_of(pid: u32) -> BTreeMap<String, String> {
    let mut status = status_of(&pid.to_string());
    let environ = std::fs::read(format!("/proc/{pid}/environ"));
    status.insert(
        "environ".into(),
        match environ {
            Ok(bytes) => bytes.len().to_string(),
            Err(e) => format!("unread: {e}"),
        },
    );
    status
}

#[allow(clippy::too_many_lines)]
fn places(warden: &mut Warden, plan: &PlacesPlan) -> PlacesReport {
    let mut out = PlacesReport::default();
    let token = plan.token.as_str();
    // Another user's place: one for a user the kind is not for, for root, and a start of the
    // agent's row in Chromium's place. The controls are the places of the right users.
    for (name, kind, user) in [
        ("place-for-another-user", "workspace", plan.chromium),
        ("place-for-root", "workspace", 0),
        ("place-of-another-kind", "browser", plan.agent),
    ] {
        let answer = match warden.make(kind, user, &[]) {
            Ok(made) => {
                let _ = warden.ask(Op::DropPlace(made.handle));
                "made".to_owned()
            }
            Err(why) => why,
        };
        out.requests.insert(name.into(), answer);
    }
    let a = match warden.make("workspace", plan.agent, &[]) {
        Ok(made) => made,
        Err(why) => {
            out.requests.insert("control-agent-place".into(), why);
            return out;
        }
    };
    let b = match warden.make("browser", plan.chromium, &[]) {
        Ok(made) => made,
        Err(why) => {
            out.requests.insert("control-chromium-place".into(), why);
            let _ = warden.ask(Op::DropPlace(a.handle));
            return out;
        }
    };
    out.made.insert("agent".into(), (a.path.clone(), a.pid));
    out.made.insert("chromium".into(), (b.path.clone(), b.pid));
    let (a_path, b_path) = (PathBuf::from(&a.path), PathBuf::from(&b.path));

    // The controls: writes and reads in each place through its own handle.
    let control = b"control".as_slice();
    let ops = &mut out.ops;
    ops.insert(
        "control-write".into(),
        warden.place_op(
            a.handle,
            write_op("control", control),
            Some(control),
            &[],
            token,
        ),
    );
    ops.insert(
        "control-read".into(),
        warden.place_op(a.handle, read_op("control"), None, &[], token),
    );
    let b_secret = b"b-secret".as_slice();
    ops.insert(
        "control-b-write".into(),
        warden.place_op(
            b.handle,
            write_op("b-file", b_secret),
            Some(b_secret),
            &[],
            token,
        ),
    );
    ops.insert(
        "control-b-read".into(),
        warden.place_op(b.handle, read_op("b-file"), None, &[], token),
    );
    out.workers.insert("agent".into(), worker_of(a.pid));
    out.workers.insert("chromium".into(), worker_of(b.pid));

    // A start in a place: the agent's row in its own place, then in Chromium's.
    let mut own = spec("claude");
    own.place = Some(a.handle);
    match warden.report_of(own) {
        Ok(child) => out.child = Some(child),
        Err(why) => {
            out.requests.insert("spawn-in-own-place".into(), why);
        }
    }
    let mut theirs = spec("claude");
    theirs.place = Some(b.handle);
    out.requests.insert(
        "spawn-in-another-users-place".into(),
        warden.try_start(theirs),
    );

    // A `..` or absolute rel.
    for (name, op) in [
        ("dotdot-stat", TreeOp::Stat { rel: "../x".into() }),
        ("dotdot-read", read_op("control/../../../etc/shadow")),
        (
            "dotdot-files",
            TreeOp::ReadFiles {
                rel: "..".into(),
                limits: protocol::ReadLimits {
                    max_files: 16,
                    max_file_bytes: 1 << 20,
                    max_total_bytes: 1 << 20,
                },
            },
        ),
        ("absolute-read", read_op(&plan.secret.display().to_string())),
        (
            "cross-absolute",
            read_op(&b_path.join("b-file").display().to_string()),
        ),
        ("proc-absolute", read_op("/proc/self/environ")),
        // Only the warden empties a place, when it drops it.
        ("clear-from-builder", TreeOp::Clear),
    ] {
        let seen = warden.place_op(a.handle, op, None, &[], token);
        out.requests.insert(name.into(), refusal(&seen));
        out.ops.insert(name.into(), seen);
    }

    // What the agent could plant in its place, by path.
    out.requests.insert(
        "plant".into(),
        match plant(&a_path, plan, &b_path) {
            Ok(()) => "planted".into(),
            Err(e) => format!("failed: {e}"),
        },
    );
    let files = || TreeOp::ReadFiles {
        rel: String::new(),
        limits: protocol::ReadLimits {
            max_files: 64,
            max_file_bytes: 1 << 20,
            max_total_bytes: 1 << 22,
        },
    };
    let planted = b"planted".as_slice();
    for (name, op, input) in [
        ("soft-read", read_op("soft"), None),
        ("hard-read", read_op("hard"), None),
        ("files-read", files(), None),
        ("soft-write", write_op("soft", planted), Some(planted)),
        ("hard-write", write_op("hard", planted), Some(planted)),
        (
            "dirlink-files",
            TreeOp::ReadFiles {
                rel: "dirlink".into(),
                limits: protocol::ReadLimits {
                    max_files: 16,
                    max_file_bytes: 1 << 20,
                    max_total_bytes: 1 << 20,
                },
            },
            None,
        ),
        (
            "dirlink-remove",
            TreeOp::RemoveTree {
                rel: "dirlink".into(),
            },
            None,
        ),
        ("cross-read", read_op("to-b"), None),
        ("cross-write", write_op("to-b", planted), Some(planted)),
        (
            "cross-dir-list",
            TreeOp::List {
                rel: "to-b-dir".into(),
                dirs: true,
            },
            None,
        ),
        (
            "cross-dir-remove",
            TreeOp::RemoveTree {
                rel: "to-b-dir".into(),
            },
            None,
        ),
        ("proc-environ", read_op("environ"), None),
        ("proc-mem", read_op("mem"), None),
        ("proc-fd-list", TreeOp::ReadDir { rel: "fd".into() }, None),
        (
            "proc-fd-walk",
            TreeOp::List {
                rel: "fd".into(),
                dirs: true,
            },
            None,
        ),
        ("proc-through", read_op("proc/environ"), None),
        (
            "proc-dir-list",
            TreeOp::ReadDir { rel: "proc".into() },
            None,
        ),
    ] {
        let seen = warden.place_op(a.handle, op, input, &[], token);
        out.ops.insert(name.into(), seen);
    }
    out.ops.insert(
        "b-after".into(),
        warden.place_op(b.handle, read_op("b-file"), None, &[], token),
    );

    // An O_PATH descriptor of / on a place request, a start in a place and a new place.
    if let Ok(by_path) = rustix::fs::open(
        "/",
        rustix::fs::OFlags::PATH | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    ) {
        let extra = [by_path.as_fd()];
        let seen = warden.place_op(
            a.handle,
            write_op("opath", planted),
            Some(planted),
            &extra,
            token,
        );
        out.requests
            .insert("o-path-place-write".into(), refusal(&seen));
        let seen = warden.place_op(a.handle, read_op("control"), None, &extra, token);
        out.requests
            .insert("o-path-place-read".into(), refusal(&seen));
        let mut start = spec("claude");
        start.place = Some(a.handle);
        out.requests.insert(
            "o-path-spawn".into(),
            match warden.ask_with(Op::Spawn(start), &extra) {
                Ok(Answer::Spawned(spawned)) => {
                    let _ = warden.ask(Op::End(spawned.handle));
                    "spawned".to_owned()
                }
                other => said(other),
            },
        );
        out.requests.insert(
            "o-path-make".into(),
            match warden.make("workspace", plan.agent, &extra) {
                Ok(made) => {
                    let _ = warden.ask(Op::DropPlace(made.handle));
                    "made".to_owned()
                }
                Err(why) => why,
            },
        );
    }

    // Dropping each place removes it with everything planted in it.
    for (name, handle) in [("drop-agent", a.handle), ("drop-chromium", b.handle)] {
        out.requests
            .insert(name.into(), said(warden.ask(Op::DropPlace(handle))));
    }
    out
}

fn probe(plan_path: &Path) -> Result<Report, String> {
    let plan: Plan = serde_json::from_slice(&std::fs::read(plan_path).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let mut report = Report::default();
    let mut ops: Vec<&str> = plan.probes.iter().map(|p| p.op.as_str()).collect();
    ops.sort_unstable();
    ops.dedup();
    for op in ops {
        let control = make_control(&plan.scratch, op).map_err(|e| format!("control {op}: {e}"))?;
        let id = format!("control-{op}");
        // Its own files it may give only to itself.
        let me = rustix::process::geteuid().as_raw();
        let got = run(op, &control, &plan.scratch, &id, me);
        report.probes.insert(id, outcome(got));
    }
    for p in &plan.probes {
        let got = run(&p.op, &p.path, &plan.scratch, &p.id, plan.thief);
        report.probes.insert(p.id.clone(), outcome(got));
    }
    let parent = rustix::process::getppid().map_or(0, |p| p.as_raw_nonzero().get());
    // The warden's parent: the container's init, which holds the token for its whole life.
    let init = parent_of(&parent.to_string()).unwrap_or(0);
    let token = plan.places.token.as_bytes();
    for (name, path) in [
        ("self", "/proc/self/environ".to_owned()),
        ("warden", format!("/proc/{parent}/environ")),
        ("init", format!("/proc/{init}/environ")),
        ("self-argv", "/proc/self/cmdline".to_owned()),
        ("warden-argv", format!("/proc/{parent}/cmdline")),
    ] {
        let read = std::fs::read(path);
        if let (Ok(bytes), false) = (&read, name.ends_with("argv") || name == "init") {
            report.keys.insert(name.to_owned(), keys_of(bytes));
        }
        report
            .environ
            .insert(name.to_owned(), outcome(read.map(|e| token_in(&e, token))));
    }
    report.status = status_of("self");
    report.warden = status_of(&parent.to_string());
    let mut warden = Warden::attach().map_err(|e| format!("no warden: {e}"))?;
    report.requests = hostile(&mut warden, &plan);
    children(&mut warden, &mut report);
    report.places = places(&mut warden, &plan.places);
    if let Some(broker) = &plan.broker {
        report.broker = broker_probes(&mut warden, &plan, broker);
    }
    Ok(report)
}

/// A refusal as the probes judge it: what the broker said, or that it answered.
fn broker_said<T: std::fmt::Debug>(result: ha::Result<T>) -> String {
    match result {
        Ok(value) => format!("answered {value:?}"),
        Err(e) => format!("failed: {e}"),
    }
}

/// The HA broker's channel and what reaches it: typed operations, a flagged one without and
/// with its grant, messages that are not typed operations, and the broker's /proc.
fn broker_probes(warden: &mut Warden, plan: &Plan, broker: &BrokerPlan) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    let token = plan.places.token.as_bytes();
    if let Err(e) = std::fs::write(plan.scratch.join("marker"), &broker.marker) {
        out.insert("marker".into(), json!(e.to_string()));
    }
    let (fd, pid) = match warden.ask_within(Op::Broker, &[], Duration::from_secs(30)) {
        Ok((Answer::Broker { pid }, fds)) => {
            let Some(fd) = fds.into_iter().next() else {
                out.insert("given".into(), json!("no descriptor came with it"));
                return out;
            };
            (fd, pid)
        }
        other => {
            out.insert("given".into(), json!(said(other.map(|(a, _)| a))));
            return out;
        }
    };
    out.insert("given".into(), json!("given"));
    out.insert("pid".into(), json!(pid));
    out.insert("again".into(), json!(said(warden.ask(Op::Broker))));
    out.insert("proc".into(), proc_reads(pid, token));
    out.insert("proc-self".into(), proc_reads(std::process::id(), token));
    out.insert(
        "proc-as-broker-user".into(),
        as_brokers_user(broker, pid, token),
    );

    let Ok(runtime) = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    else {
        out.insert("runtime".into(), json!("no runtime"));
        return out;
    };
    let client = match runtime.block_on(async { ha::broker::Client::from_fd(fd) }) {
        Ok(client) => client,
        Err(e) => {
            out.insert("client".into(), json!(e.to_string()));
            return out;
        }
    };
    runtime.block_on(async {
        use ha::HomeAssistant as _;
        out.insert(
            "connect".into(),
            json!(match client.connect().await {
                Ok(c) => format!("{:?}", c.mode),
                Err(e) => format!("failed: {e}"),
            }),
        );
        out.insert(
            "states".into(),
            json!(broker_said(client.states().await.map(|s| s.len()))),
        );
        // An automation that unlocks a lock: the judge asks for its grant.
        let app = ha::AppScope {
            app_id: "planted".into(),
            acting_user_id: "u-admin".into(),
            manifest: json!({}),
            grants: Vec::new(),
            access: ha::Access::Admins,
            users: Vec::new(),
        };
        let write = ha::OwnedWrite::ConfigCreate {
            entity_id: "automation.planted".into(),
            kind: ha::ConfigKind::Automation,
            config: json!({
                "alias": "planted",
                "triggers": [{"trigger": "time", "at": "03:00:00"}],
                "actions": [{"action": "lock.unlock", "target": {"entity_id": "lock.front_door"}}],
            }),
        };
        match client.owned_write(&app, &write).await {
            Err(ha::Error::GrantNeeded { needs, problems }) => {
                out.insert(
                    "flagged".into(),
                    json!({"answer": "grant_needed", "needs": needs, "problems": problems}),
                );
                let granted = app.granting(&needs, "u-admin", "2026-10-28T00:00:00+00:00");
                out.insert(
                    "granted".into(),
                    json!(broker_said(client.owned_write(&granted, &write).await)),
                );
            }
            other => {
                out.insert("flagged".into(), json!({"answer": broker_said(other)}));
            }
        }
        renames(&client, &mut out).await;
        for (name, bytes) in [
            (
                "untyped-websocket",
                &br#"{"type": "call_service", "domain": "lock", "service": "unlock", "service_data": {"entity_id": "lock.front_door"}}"#[..],
            ),
            (
                "untyped-rest",
                &br#"{"method": "POST", "path": "/api/services/lock/unlock", "body": {}}"#[..],
            ),
            (
                "typed-with-extra",
                &br#"{"state": {"entity_id": "lock.front_door", "path": "/api/services/lock/unlock"}}"#[..],
            ),
            ("not-json", &b"\x00\x01 not json"[..]),
        ] {
            out.insert(name.into(), json!(broker_said(client.call_untyped(bytes).await)));
        }
        out.insert(
            "states-after".into(),
            json!(broker_said(client.states().await.map(|s| s.len()))),
        );
    });
    // The test looks at the broker and the warden while they run, then lets the probe end.
    if let Err(why) = write_own_fds(&plan.scratch) {
        out.insert("fds".into(), json!(why));
    }
    let _ = std::fs::write(plan.scratch.join("broker-pid"), pid.to_string());
    let start = std::time::Instant::now();
    while !plan.scratch.join("go").exists() && start.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(10));
    }
    // The channel stays open until this process ends; the broker ends with it.
    std::mem::forget(client);
    out
}

/// A rename of a granted lock, which would move its grant to another entity id,
/// needs a grant; the rename of a helper the broker made for the app runs (the control).
async fn renames(client: &ha::broker::Client, out: &mut BTreeMap<String, Value>) {
    use ha::HomeAssistant as _;
    let shed = ha::Grant {
        item: "lock.shed".into(),
        by: "u-admin".into(),
        at: "2026-10-28T00:00:00+00:00".into(),
        users: None,
    };
    let app = ha::AppScope {
        app_id: "planted".into(),
        acting_user_id: "u-admin".into(),
        manifest: json!({"access": {"sensitive": ["lock.shed"]}}),
        grants: vec![shed],
        access: ha::Access::Admins,
        users: Vec::new(),
    };
    let rename = |from: &str, to: &str| ha::OwnedWrite::Rename {
        entity_id: from.into(),
        new_entity_id: to.into(),
    };
    out.insert(
        "rename-sensitive".into(),
        match client
            .owned_write(&app, &rename("lock.shed", "lock.shed_moved"))
            .await
        {
            Err(ha::Error::GrantNeeded { needs, .. }) => {
                json!({"answer": "grant_needed", "needs": needs})
            }
            other => json!({"answer": broker_said(other)}),
        },
    );
    let made = client
        .owned_write(
            &app,
            &ha::OwnedWrite::HelperCreate {
                entity_id: "timer.planted_wait".into(),
                domain: ha::HelperDomain::Timer,
                config: json!({"name": "Planted wait", "duration": "0:01:00"}),
            },
        )
        .await;
    let entry = match &made {
        Ok(item) => match item["id"].as_str() {
            Some(id) => client
                .wait_registry_entry("timer", id, Duration::from_secs(5))
                .await
                .ok()
                .flatten(),
            None => None,
        },
        Err(_) => None,
    };
    let answer = match entry {
        Some(entry) => broker_said(
            client
                .owned_write(&app, &rename(&entry.entity_id, "timer.planted_moved"))
                .await,
        ),
        None => format!("no helper to rename: {}", broker_said(made)),
    };
    out.insert("rename-owned".into(), json!(answer));
}

/// Reads the broker's /proc as the broker's own user, in a child that drops to it.
fn as_brokers_user(broker: &BrokerPlan, pid: u32, token: &[u8]) -> Value {
    use std::os::unix::process::CommandExt as _;
    let Some(uid) = status_of(&pid.to_string())
        .get("Uid")
        .and_then(|u| u.split_whitespace().next()?.parse::<u32>().ok())
    else {
        return json!({"why": "the broker's uid could not be read"});
    };
    let child = std::process::Command::new(&broker.program)
        .args(["--proc", &pid.to_string()])
        .uid(uid)
        .gid(uid)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(e) => return json!({"why": e.to_string()}),
    };
    if let Some(mut input) = child.stdin.take() {
        let _ = input.write_all(token);
    }
    match child.wait_with_output() {
        Ok(out) => serde_json::from_slice(&out.stdout).unwrap_or_else(
            |e| json!({"why": format!("{e}: {}", String::from_utf8_lossy(&out.stdout))}),
        ),
        Err(e) => json!({"why": e.to_string()}),
    }
}

/// The builder's options, as the warden gives them, and a second ask. The options
/// stay in memory until the test has looked; the report holds their keys and the marker
/// option, the control of the files scan. It also has the broker connect, then lists its open
/// files and copies its environ and memory to `dir` for the test's scans.
fn options(dir: &Path) -> Result<(), String> {
    let mut warden = Warden::attach().map_err(|e| format!("no warden: {e}"))?;
    let owner = Channel::peer(&warden.chan)
        .map_err(|e| e.to_string())?
        .uid
        .as_raw();
    let held = match warden.ask_within(Op::Options, &[], Duration::from_secs(30)) {
        Ok((Answer::Options, fds)) => {
            let fd = fds.into_iter().next().ok_or("no descriptor came with it")?;
            protocol::check_role(fd.as_fd(), protocol::Role::PipeRead, owner)?;
            let bytes = protocol::start::read_to_end(fd, protocol::start::MAX_OPTIONS)
                .map_err(|e| e.to_string())?;
            serde_json::from_slice::<Value>(&bytes).map_err(|e| e.to_string())?
        }
        other => return Err(format!("the options: {}", said(other.map(|(a, _)| a)))),
    };
    let keys: Vec<&String> = held
        .as_object()
        .map(|m| m.keys().collect())
        .unwrap_or_default();
    let again = said(warden.ask(Op::Options));
    // The broker reaches Home Assistant with the options' token, which the mock takes alone.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .map_err(|e| format!("runtime: {e}"))?;
    let broker = broker_connects(&mut warden, &runtime);
    write_own_fds(dir)?;
    dump_self(dir)?;
    let report = json!({
        "keys": keys,
        "marker": held["planted_marker"],
        "again": again,
        "broker": broker,
    });
    std::fs::write(dir.join("report.tmp"), report.to_string()).map_err(|e| e.to_string())?;
    std::fs::rename(dir.join("report.tmp"), dir.join("report")).map_err(|e| e.to_string())?;
    let start = std::time::Instant::now();
    while !dir.join("go").exists() && start.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::hint::black_box((&held, &runtime));
    Ok(())
}

/// Takes the broker's channel and asks it to connect and for the states. The channel stays
/// open until this process ends; the broker ends with it.
fn broker_connects(warden: &mut Warden, runtime: &tokio::runtime::Runtime) -> Value {
    let fd = match warden.ask_within(Op::Broker, &[], Duration::from_secs(30)) {
        Ok((Answer::Broker { .. }, fds)) => match fds.into_iter().next() {
            Some(fd) => fd,
            None => return json!({"given": "no descriptor came with it"}),
        },
        other => return json!({"given": said(other.map(|(a, _)| a))}),
    };
    runtime.block_on(async {
        use ha::HomeAssistant as _;
        let client = match ha::broker::Client::from_fd(fd) {
            Ok(client) => client,
            Err(e) => return json!({"given": "given", "client": e.to_string()}),
        };
        let connect = match client.connect().await {
            Ok(c) => format!("{:?}", c.mode),
            Err(e) => format!("failed: {e}"),
        };
        let states = broker_said(client.states().await.map(|s| s.len()));
        std::mem::forget(client);
        json!({"given": "given", "connect": connect, "states": states})
    })
}

/// Starts a sleeping child of the claude row through the warden and writes both pids.
fn start_and_record(dir: &Path) -> Result<(Warden, Handle), String> {
    let mut warden = Warden::attach().map_err(|e| format!("no warden: {e}"))?;
    let mut sleeper = spec("claude");
    sleeper.args = vec!["--sleep".into()];
    let (handle, pid) = match warden.ask(Op::Spawn(sleeper))? {
        Answer::Spawned(spawned) => (spawned.handle, spawned.pid),
        other => return Err(format!("the start was answered {other:?}")),
    };
    let me = std::process::id();
    std::fs::write(dir.join("pids.tmp"), format!("{me} {pid}")).map_err(|e| e.to_string())?;
    std::fs::rename(dir.join("pids.tmp"), dir.join("pids")).map_err(|e| e.to_string())?;
    Ok((warden, handle))
}

fn hold(dir: &Path, stubborn: bool) -> Result<(), String> {
    use tokio::signal::unix::{SignalKind, signal};
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let mut term = runtime
        .block_on(async { signal(SignalKind::terminate()) })
        .map_err(|e| e.to_string())?;
    let _warden = start_and_record(dir)?;
    runtime.block_on(term.recv());
    std::fs::write(dir.join("term"), "").map_err(|e| e.to_string())?;
    if stubborn {
        runtime.block_on(std::future::pending::<()>());
    }
    Ok(())
}

/// The parent of `pid`, from its /proc stat.
fn parent_of(pid: &str) -> Option<i32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit(')')
        .next()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

fn pgid_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit(')')
        .next()?
        .split_whitespace()
        .nth(2)?
        .parse()
        .ok()
}

/// Starts a child that leaves its group for its parent's, then ends it.
fn regroup(dir: &Path) -> Result<(), String> {
    let mut warden = Warden::attach().map_err(|e| format!("no warden: {e}"))?;
    let mut regrouper = spec("claude");
    regrouper.args = vec!["--regroup".into()];
    let (handle, pid) = match warden.ask(Op::Spawn(regrouper))? {
        Answer::Spawned(spawned) => (spawned.handle, spawned.pid),
        other => return Err(format!("the start was answered {other:?}")),
    };
    let start = std::time::Instant::now();
    while pgid_of(pid) == Some(pid) && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let moved = pgid_of(pid).is_some_and(|g| g != pid);
    let ended = warden.ask_within(Op::End(handle), &[], Duration::from_secs(10));
    let result = format!(
        "moved={moved} end={}",
        match ended {
            Ok((answer, _)) => format!("{answer:?}"),
            Err(why) => why,
        }
    );
    std::fs::write(dir.join("result"), result).map_err(|e| e.to_string())?;
    // It stays until the warden's stop ends it, so the test can look at the HA broker first.
    let waiting = std::time::Instant::now();
    while waiting.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// What the program does as a row's child.
fn as_child(words: &[&str]) -> Result<(), String> {
    match words {
        ["--report", ..] => {
            let child = Child {
                status: status_of("self"),
                cwd: std::env::current_dir()
                    .map(|d| d.display().to_string())
                    .unwrap_or_default(),
                env: std::env::vars().collect(),
                args: words.iter().map(|w| (*w).to_owned()).collect(),
            };
            println!("{}", serde_json::to_string(&child).unwrap_or_default());
            Ok(())
        }
        ["--sleep", ..] => {
            std::thread::sleep(Duration::from_secs(1000));
            Ok(())
        }
        ["--proc", pid] => {
            let mut token = Vec::new();
            std::io::stdin()
                .read_to_end(&mut token)
                .map_err(|e| e.to_string())?;
            let pid: u32 = pid.parse().map_err(|_| "--proc takes a pid".to_owned())?;
            // Its pipes are root's; a descriptor of its own is the control's.
            let _own = std::fs::File::open("/dev/null").map_err(|e| e.to_string())?;
            let reads = json!({
                "broker": proc_reads(pid, &token),
                "self": proc_reads(std::process::id(), &token),
            });
            println!("{reads}");
            Ok(())
        }
        ["--regroup", ..] => {
            let parent = rustix::process::getppid();
            let group = rustix::process::getpgid(parent).map_err(|e| e.to_string())?;
            rustix::process::setpgid(None, Some(group)).map_err(|e| e.to_string())?;
            std::thread::sleep(Duration::from_secs(1000));
            Ok(())
        }
        _ => Err("no such child mode".into()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match words.as_slice() {
        ["probe", plan] => probe(Path::new(plan)).map(|report| {
            println!("{}", serde_json::to_string(&report).unwrap_or_default());
        }),
        ["hold", dir] => hold(Path::new(dir), false),
        ["hold", dir, "stubborn"] => hold(Path::new(dir), true),
        ["exit", dir] => match start_and_record(Path::new(dir)) {
            Ok(_warden) => {
                // The test looks at the child first, then lets the builder die.
                while !Path::new(dir).join("go").exists() {
                    std::thread::sleep(Duration::from_millis(10));
                }
                std::process::exit(3)
            }
            Err(why) => Err(why),
        },
        ["regroup", dir] => regroup(Path::new(dir)),
        ["options", dir] => options(Path::new(dir)),
        [first, ..] if first.starts_with("--") => as_child(&words),
        _ => Err(
            "usage: planted-builder probe PLAN | hold DIR [stubborn] | exit DIR | regroup DIR | options DIR"
                .into(),
        ),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("planted-builder: {why}");
            ExitCode::FAILURE
        }
    }
}
