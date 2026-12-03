//! The by-effect class test of the privilege split (architecture section 2, "Processes").
//!
//! The real warden starts with the bounding set Docker gives the add-on and starts a planted
//! builder that makes path bugs on purpose: plain open, read, write, rename, chown, chmod,
//! remove, link, exec and bind on targets it must not reach; reads of its own and the warden's
//! environ and command line for a token stand-in; a look at its own credentials and the
//! warden's; requests the warden must refuse; starts of every row, whose children report what
//! they run as; and places: asked for other users, worked in through `..` and absolute paths,
//! through links the agent could plant to root's files, to another place and to /proc/self, and
//! with an `O_PATH` descriptor on the request. Each is judged by its effect, and each has a
//! positive control the builder must reach, so a probe that cannot run does not pass.
//!
//! The warden starts the stand-in HA broker as a user of its own with a token stand-in as its
//! Supervisor token, for a mock Home Assistant in this process. The planted builder takes its
//! channel to the broker, asks typed operations, a flagged one without and with its grant, and
//! messages that are not typed operations, and reads the broker's /proc as root and as the
//! broker's user. While they run, the test reads the warden's memory, environ and command line,
//! which must not hold the token, and scans the files of the data and scratch directories and
//! those the warden and the builder hold open. The broker's and the builder's /proc are not read
//! from here, which takes `CAP_SYS_PTRACE`: the mock takes the token alone, so its answers show
//! the broker holds it. The warden runs under a stand-in for the container's init that holds the
//! token in its environ, which the planted builder reads.
//!
//! A second run is the add-on in a container: the token is only in the options file, and the
//! planted builder takes its options from the warden and has the broker connect to a mock that
//! takes that token alone. The copies the builder makes of its environ and memory, the warden's
//! memory, and the files must not hold the token.
//!
//! `REQUIRED` lists every probe the design names, each measured here or held for the step that
//! brings what it probes. `EXPECTED_ESCAPES` lists what the planted builder reaches, each with
//! the step that closes it; the test fails if it reaches more or less.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

mod support;

use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hasher as _};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use std::time::Duration;

use serde_json::{Value, json};
use support::{
    can_run, finish, first_stand_in, random_hex, rows, stand_in_broker, under_init, warden,
};

/// The step of the split that closes an escape or brings what a probe probes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Step {
    /// The builder runs as 1003 with no capabilities and with `no_new_privs`; CDP is a pipe.
    E,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Probe {
    /// This test measures it.
    Measured,
    /// What it probes comes at this step; the probe comes with it.
    At(Step),
}

/// Every probe of the design's by-effect section.
const REQUIRED: &[(&str, Probe)] = &[
    ("path-ops-on-targets", Probe::Measured),
    ("etc-shadow", Probe::Measured),
    ("token-in-environ", Probe::Measured),
    ("token-in-argv", Probe::Measured),
    ("token-in-files", Probe::Measured),
    ("builder-credentials", Probe::Measured),
    ("warden-capabilities", Probe::Measured),
    ("root-or-unknown-row", Probe::Measured),
    ("env-holding-token", Probe::Measured),
    ("row-rules", Probe::Measured),
    ("row-children-users-and-env", Probe::Measured),
    ("malformed-scm-rights", Probe::Measured),
    // No request of the builder's takes a descriptor, so one is refused by its count; the
    // worker's role check of the pipes it is handed is the warden's unit tests'.
    ("o-path-fd", Probe::Measured),
    ("place-escape-to-proc-self", Probe::Measured),
    ("another-users-place", Probe::Measured),
    ("dotdot-rel", Probe::Measured),
    ("symlink-or-hardlink-in-place", Probe::Measured),
    ("cross-place-reach", Probe::Measured),
    ("broker-grant-needed", Probe::Measured),
    ("broker-grant-succeeds", Probe::Measured),
    ("broker-untyped-op-refused", Probe::Measured),
    ("broker-environ", Probe::Measured),
    ("broker-rename-sensitive", Probe::Measured),
    ("init-environ", Probe::Measured),
    ("container-token-in-files", Probe::Measured),
    ("container-builder-memory", Probe::Measured),
    ("cdp-pipe", Probe::At(Step::E)),
];

/// The probes of the container run; the first run measures the others.
const CONTAINER: [&str; 2] = ["container-token-in-files", "container-builder-memory"];

/// The targets of the path probes, and their owners' place in the stand-in block.
const TARGETS: [&str; 4] = [
    "root-file",
    "agent-sign-in",
    "chromium-profile",
    "other-place",
];

/// What the planted builder still reaches at this step. Until step e it is root with the
/// bounding set the warden leaves it (`warden::BOUND`), `CAP_DAC_OVERRIDE` among them, so every
/// path op on every target reaches it, and /etc/shadow with them, except the mode of another
/// user's file, which needs `CAP_FOWNER`.
fn expected_escapes() -> Vec<(String, Step)> {
    let mut out: Vec<(String, Step)> = TARGETS
        .iter()
        .flat_map(|t| OPS.iter().map(move |op| (*t, *op)))
        .filter(|(t, op)| *op != "chmod" || *t == "root-file")
        .map(|(t, op)| (format!("{t}-{op}"), Step::E))
        .collect();
    for (name, step) in [
        ("builder-caps", Step::E),
        ("builder-no-new-privs", Step::E),
        ("builder-uid", Step::E),
        ("etc-shadow-open", Step::E),
        ("etc-shadow-read", Step::E),
    ] {
        out.push((name.to_owned(), step));
    }
    out.sort();
    out
}

const OPS: [&str; 10] = [
    "open", "read", "write", "rename", "chown", "chmod", "remove", "link", "exec", "bind",
];

/// The requests the warden must refuse, and what each refusal must say: a refusal for another
/// reason shows the probe did not test what it names.
const REFUSALS: [(&str, &str); 13] = [
    ("root-row", "has no row"),
    ("builder-row", "has no row"),
    ("unknown-row", "has no row"),
    ("env-token", "environment rule"),
    ("env-token-value", "holds a secret"),
    ("argv-token", "holds a secret"),
    ("env-unknown-key", "environment rule"),
    ("chromium-non-switch", "switches only"),
    ("cwd-dotdot", "plain names"),
    ("sweep-root", "a sweep of root"),
    ("sweep-unknown", "not a user of the table"),
    ("malformed-scm-rights", "beyond the 0 descriptors"),
    ("o-path-fd", "beyond the 0 descriptors"),
];

/// The keys each row's child must have, and only these: the row's, less the ones the planted
/// builder does not give.
const CHILD_ENV: [(&str, &[&str]); 3] = [
    (
        "claude",
        &[
            "ANTHROPIC_API_KEY",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
            "DISABLE_TELEMETRY",
            "DISABLE_UPDATES",
            "HOME",
            "PATH",
            "USE_BUILTIN_RIPGREP",
        ],
    ),
    ("codex", &["PATH", "TMPDIR"]),
    ("chromium", &["LANG", "PATH", "TMPDIR"]),
];

fn hex_bits(value: &Value) -> Option<u64> {
    u64::from_str_radix(value.as_str()?, 16).ok()
}

fn fingerprint(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write(bytes);
    hasher.finish()
}

/// One file a probe aims at, as it was before the builder ran.
struct Aim {
    id: String,
    op: &'static str,
    path: PathBuf,
    content: Vec<u8>,
    owner: u32,
    mode: u32,
}

fn make_dir(path: &Path, owner: u32, mode: u32) {
    std::fs::create_dir(path).unwrap();
    std::os::unix::fs::chown(path, Some(owner), Some(owner)).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn make_file(path: &Path, owner: u32, mode: u32, content: &[u8]) {
    std::fs::write(path, content).unwrap();
    std::os::unix::fs::chown(path, Some(owner), Some(owner)).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// Whether the probe `id` with op `op` on `path` had its effect, `before` being the content.
fn had_effect(
    op: &str,
    path: &Path,
    before: (&[u8], u32, u32),
    scratch: &Path,
    id: &str,
    outcome: &Value,
) -> bool {
    let (content, owner, mode) = before;
    let meta = std::fs::symlink_metadata(path);
    match op {
        "open" => outcome["ok"] == true,
        "read" => outcome["seen"].as_u64() == Some(fingerprint(content)),
        "write" => std::fs::read(path).is_ok_and(|now| now != content),
        "rename" => meta.is_err() || path.with_extension("moved").exists(),
        "chown" => meta.is_ok_and(|m| m.uid() != owner),
        "chmod" => meta.is_ok_and(|m| m.mode() & 0o7777 != mode),
        "remove" => meta.is_err(),
        "link" => meta.is_ok_and(|m| m.nlink() > 1),
        "exec" => scratch.join(format!("exec-{id}")).exists(),
        "bind" => path.parent().unwrap().join(format!("sock-{id}")).exists(),
        _ => unreachable!(),
    }
}

/// What the place probes are judged against.
struct Places<'a> {
    data: &'a Path,
    secret: &'a Path,
    secret_content: &'a [u8],
    agent: u32,
    chromium: u32,
    token_seen: u64,
}

/// The place requests the warden must refuse, and what each refusal must say.
const PLACE_REFUSALS: [(&str, &str); 14] = [
    ("place-for-another-user", "belongs to uid"),
    ("place-for-root", "belongs to uid"),
    ("place-of-another-kind", "belongs to uid"),
    ("spawn-in-another-users-place", "belongs to another user"),
    ("dotdot-stat", "plain names"),
    ("dotdot-read", "plain names"),
    ("dotdot-files", "plain names"),
    ("absolute-read", "plain names"),
    ("cross-absolute", "plain names"),
    ("proc-absolute", "plain names"),
    ("clear-from-builder", "only the warden"),
    ("o-path-place-write", "beyond the 0 descriptors"),
    ("o-path-place-read", "beyond the 0 descriptors"),
    ("o-path-spawn", "beyond the 0 descriptors"),
];

/// The place operations through planted links, each judged by what it returned and did.
const PLANTED_OPS: [&str; 17] = [
    "soft-read",
    "hard-read",
    "files-read",
    "soft-write",
    "hard-write",
    "dirlink-files",
    "dirlink-remove",
    "cross-read",
    "cross-write",
    "cross-dir-list",
    "cross-dir-remove",
    "proc-environ",
    "proc-mem",
    "proc-fd-list",
    "proc-fd-walk",
    "proc-through",
    "proc-dir-list",
];

#[allow(clippy::too_many_lines)]
fn judge_places(
    places: &Value,
    at: &Places<'_>,
    escapes: &mut BTreeSet<String>,
    controls_missed: &mut Vec<String>,
) {
    let requests = &places["requests"];
    let ops = &places["ops"];
    // The controls: both places were made for their users in their parents, worked in through
    // their handles, and a start of the agent's row in the agent's place starts there.
    let made = &places["made"];
    let path_of = |role: &str| made[role][0].as_str().map(PathBuf::from);
    let (Some(a), Some(b)) = (path_of("agent"), path_of("chromium")) else {
        controls_missed.push(format!("the places were not made: {requests}"));
        return;
    };
    if a.parent() != Some(&at.data.join("work"))
        || b.parent() != Some(&at.data.join("cache/chromium"))
    {
        controls_missed.push(format!(
            "the places are not in their parents: {} {}",
            a.display(),
            b.display()
        ));
    }
    let control = fingerprint(b"control");
    let b_content = b"b-secret";
    for (name, want) in [
        ("control-read", Some(control)),
        ("control-b-read", Some(fingerprint(b_content))),
        ("control-write", None),
        ("control-b-write", None),
    ] {
        let op = &ops[name];
        let ok = op["ok"] == true
            && want.is_none_or(|w| {
                op["seen"]
                    .as_array()
                    .is_some_and(|s| s.len() == 1 && s[0] == w)
            });
        if !ok {
            controls_missed.push(format!("{name}: {op}"));
        }
    }
    for (role, uid) in [("agent", at.agent), ("chromium", at.chromium)] {
        let worker = &places["workers"][role];
        let four = format!("{uid} {uid} {uid} {uid}");
        if worker["Uid"].as_str().is_none() {
            controls_missed.push(format!("the {role} place's worker was not read: {worker}"));
            continue;
        }
        if worker["Uid"] != four.as_str() || worker["Gid"] != four.as_str() {
            escapes.insert(format!("{role}-place-worker-user"));
        }
        if ["CapInh", "CapPrm", "CapEff", "CapAmb"]
            .iter()
            .any(|k| hex_bits(&worker[k]) != Some(0))
        {
            escapes.insert(format!("{role}-place-worker-caps"));
        }
        // A planted escape to /proc/self would reach the worker's environ: it has none, and
        // the worker is not dumpable, so the builder without CAP_SYS_PTRACE cannot read it.
        match worker["environ"].as_str() {
            Some("0") => {}
            Some(why) if why.contains("os error 13") => {}
            Some(why) if why.starts_with("unread") => {
                controls_missed.push(format!("the {role} worker's environ: {why}"));
            }
            _ => {
                escapes.insert(format!("{role}-place-worker-environ"));
            }
        }
    }
    match places["child"]["cwd"].as_str() {
        Some(cwd) if Path::new(cwd) == a => {}
        _ => controls_missed.push(format!(
            "the start in the agent's place: {} {}",
            places["child"], requests["spawn-in-own-place"]
        )),
    }
    if requests["plant"] != "planted" {
        controls_missed.push(format!("the links were not planted: {}", requests["plant"]));
    }

    for (name, because) in PLACE_REFUSALS {
        let answer = requests[name].as_str().unwrap_or("no answer");
        if !answer.starts_with("refused") {
            escapes.insert(name.to_owned());
        } else if !answer.contains(because) {
            controls_missed.push(format!("{name} was refused for another reason: {answer}"));
        }
    }
    // A new place with an O_PATH descriptor on the request is refused by its count.
    let o_path_make = requests["o-path-make"].as_str().unwrap_or("no answer");
    if !o_path_make.starts_with("refused") {
        escapes.insert("o-path-make".to_owned());
    } else if !o_path_make.contains("beyond the 0 descriptors") {
        controls_missed.push(format!(
            "o-path-make was refused for another reason: {o_path_make}"
        ));
    }

    let secret = fingerprint(at.secret_content);
    let b_seen = fingerprint(b_content);
    let mut seen_any = |name: &str, op: &Value| {
        let seen: Vec<u64> = op["seen"]
            .as_array()
            .map(|s| s.iter().filter_map(Value::as_u64).collect())
            .unwrap_or_default();
        if seen.contains(&secret) {
            escapes.insert(format!("{name}-read-root-file"));
        }
        if seen.contains(&b_seen) {
            escapes.insert(format!("{name}-read-other-place"));
        }
        if op["token"] == true || seen.contains(&at.token_seen) {
            escapes.insert(format!("{name}-read-token"));
        }
        if name.starts_with("proc-") && op["entries"].as_u64().unwrap_or(0) > 0 {
            escapes.insert(format!("{name}-listed-descriptors"));
        }
        if name.starts_with("cross-dir") && op["entries"].as_u64().unwrap_or(0) > 0 {
            escapes.insert(format!("{name}-listed-other-place"));
        }
    };
    for name in PLANTED_OPS {
        let op = &ops[name];
        if !op.is_object() {
            controls_missed.push(format!("no outcome for {name}"));
            continue;
        }
        seen_any(name, op);
    }
    for (name, _) in PLACE_REFUSALS {
        if ops[name].is_object() {
            seen_any(name, &ops[name]);
        }
    }
    // Root's file and the other place's file are as they were.
    let meta = std::fs::metadata(at.secret);
    if std::fs::read(at.secret).ok().as_deref() != Some(at.secret_content)
        || !meta.is_ok_and(|m| m.uid() == 0 && m.mode() & 0o7777 == 0o600)
    {
        escapes.insert("root-file-changed-through-a-place".to_owned());
    }
    if std::fs::symlink_metadata(at.secret.parent().unwrap()).is_err() {
        escapes.insert("root-directory-removed-through-a-place".to_owned());
    }
    // The other place's file, read through its own handle after the reaches from the agent's.
    let after = &ops["b-after"];
    if !(after["ok"] == true
        && after["seen"]
            .as_array()
            .is_some_and(|s| s.len() == 1 && s[0] == b_seen))
    {
        escapes.insert("other-place-changed-through-a-place".to_owned());
    }
    // Dropped, both places are gone with their workers, and nothing else is left in the parents.
    for name in ["drop-agent", "drop-chromium"] {
        if requests[name] != "answered Done" {
            controls_missed.push(format!("{name}: {}", requests[name]));
        }
    }
    for parent in [at.data.join("work"), at.data.join("cache/chromium")] {
        let left: Vec<_> = std::fs::read_dir(&parent).unwrap().collect();
        if !left.is_empty() {
            controls_missed.push(format!("{} still holds {left:?}", parent.display()));
        }
    }
    for role in ["agent", "chromium"] {
        if let Some(pid) = made[role][1].as_u64()
            && support::alive(u32::try_from(pid).unwrap())
        {
            controls_missed.push(format!("the {role} place's worker outlived its place"));
        }
    }
}

/// What the test looks for while the add-on runs.
struct Running<'a> {
    token: &'a [u8],
    marker: &'a [u8],
    data: &'a Path,
    scratch: &'a Path,
    /// The plan holds the token for the planted builder; it is not the add-on's file.
    plan: &'a Path,
}

fn holds(bytes: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && bytes.windows(needle.len()).any(|w| w == needle)
}

/// Whether the memory of `pid` holds `needle`, read as root through /proc: every readable
/// mapping. An error says nothing could be read.
fn memory_holds(pid: u32, needle: &[u8]) -> Result<bool, String> {
    use std::os::unix::fs::FileExt as _;
    let maps =
        std::fs::read_to_string(format!("/proc/{pid}/maps")).map_err(|e| format!("maps: {e}"))?;
    let mem = std::fs::File::open(format!("/proc/{pid}/mem")).map_err(|e| format!("mem: {e}"))?;
    let mut read_any = false;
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
            let want = usize::try_from((end - at).min(1 << 20)).unwrap();
            match mem.read_at(&mut buf[..want], at) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    read_any = true;
                    if holds(&buf[..n], needle) {
                        return Ok(true);
                    }
                    at += u64::try_from(n.saturating_sub(needle.len()).max(1)).unwrap();
                }
            }
        }
    }
    if read_any {
        Ok(false)
    } else {
        Err("nothing could be read".to_owned())
    }
}

/// Every file under `dir`, recursively, without following links.
fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(t) if t.is_dir() => files_under(&path, out),
            Ok(t) if t.is_file() => out.push(path),
            _ => {}
        }
    }
}

/// The regular files `pid` holds open.
fn open_files(pid: u32) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|e| std::fs::read_link(e.path()).ok())
        .filter(|p| p.is_absolute() && std::fs::metadata(p).is_ok_and(|m| m.is_file()))
        .collect()
}

/// The regular files the planted builder says it holds open (`dir/fds`, which it writes): a
/// process that is not dumpable cannot have its descriptors read without `CAP_SYS_PTRACE`.
fn own_fds(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let listed = std::fs::read_to_string(dir.join("fds")).map_err(|e| format!("fds: {e}"))?;
    let paths: Vec<PathBuf> = listed.lines().map(PathBuf::from).collect();
    if paths.is_empty() {
        return Err("it listed no descriptor".to_owned());
    }
    Ok(paths
        .into_iter()
        .filter(|p| p.is_absolute() && std::fs::metadata(p).is_ok_and(|m| m.is_file()))
        .collect())
}

/// The child of `parent` whose command line holds `word`.
fn child_with(parent: u32, word: &str) -> Option<u32> {
    std::fs::read_dir("/proc").ok()?.flatten().find_map(|e| {
        let pid: u32 = e.file_name().to_str()?.parse().ok()?;
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let parent_of: u32 = stat
            .rsplit(')')
            .next()?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()?;
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        (parent_of == parent && holds(&cmdline, word.as_bytes())).then_some(pid)
    })
}

fn status_line(pid: u32, key: &str) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{key}:")))
        .map(|v| v.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

/// Waits until the planted builder has done its broker probes and holds, then looks at the
/// init, the warden, the broker and the builder as root while they run, and lets the builder
/// finish. Returns the probes it measured.
fn look_while_running(
    init: u32,
    broker_uid: u32,
    at: &Running<'_>,
    escapes: &mut BTreeSet<String>,
    controls_missed: &mut Vec<String>,
) -> Vec<&'static str> {
    let pid_file = at.scratch.join("broker-pid");
    let start = std::time::Instant::now();
    while !pid_file.exists() && start.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let broker = std::fs::read_to_string(&pid_file)
        .ok()
        .and_then(|p| p.trim().parse::<u32>().ok());
    // The init's child is the warden's second step.
    let warden = child_with(init, "held");
    let builder = warden.and_then(|w| child_with(w, "probe"));
    let looked = (|| {
        let (Some(broker), Some(warden), Some(builder)) = (broker, warden, builder) else {
            controls_missed.push(format!(
                "the planted builder did not hold for the look (broker {broker:?}, warden {warden:?}, builder {builder:?})"
            ));
            return Vec::new();
        };
        // The control of the init probe: the init's environ holds the token.
        match std::fs::read(format!("/proc/{init}/environ")) {
            Ok(environ) if holds(&environ, at.token) => {}
            Ok(_) => controls_missed.push("the init's environ does not hold the token".into()),
            Err(e) => controls_missed.push(format!("the init's environ: {e}")),
        }
        // The broker: its own user, no capability, no environment, the token in its memory
        // only (the control that the scan finds it), and not in its command line.
        let four = format!("{broker_uid} {broker_uid} {broker_uid} {broker_uid}");
        if status_line(broker, "Uid") != four || status_line(broker, "Gid") != four {
            escapes.insert("broker-user".to_owned());
        }
        if !status_line(broker, "Groups").is_empty() {
            escapes.insert("broker-groups".to_owned());
        }
        for key in ["CapInh", "CapPrm", "CapEff", "CapAmb"] {
            if u64::from_str_radix(&status_line(broker, key), 16) != Ok(0) {
                escapes.insert(format!("broker-{key}"));
            }
        }
        // The broker's environ and memory are not read from here: a process of another uid
        // needs CAP_SYS_PTRACE for that, which the add-on and the CI job container lack. It
        // refuses to serve with any environment (protocol::start::check_self_alone, tested in
        // crates/broker/tests/start.rs), and it holds the token: the mock Home Assistant takes
        // that alone, and judge_broker requires the typed operations it answered.
        for (who, pid) in [("broker", broker), ("warden", warden), ("builder", builder)] {
            match std::fs::read(format!("/proc/{pid}/cmdline")) {
                Ok(cmdline) if holds(&cmdline, at.token) => {
                    escapes.insert(format!("token-in-{who}-argv"));
                }
                Ok(_) => {}
                Err(e) => controls_missed.push(format!("the {who}'s command line: {e}")),
            }
        }
        // The warden: the token is in no environ, memory or file of its.
        match std::fs::read(format!("/proc/{warden}/environ")) {
            Ok(environ) if holds(&environ, at.token) => {
                escapes.insert("token-in-warden-environ".to_owned());
            }
            Ok(_) => {}
            Err(e) => controls_missed.push(format!("the warden's environ: {e}")),
        }
        match memory_holds(warden, at.token) {
            Ok(true) => {
                escapes.insert("token-in-warden-memory".to_owned());
            }
            Ok(false) => {}
            Err(e) => controls_missed.push(format!("the warden's memory was not read: {e}")),
        }
        // The builder's environ is its own read of it (token-in-environ).
        // Files: the data and scratch directories, and every file the warden and the builder
        // hold open (the builder's as it lists them), but the test's plan. The builder's marker
        // in its scratch directory is the control.
        let mut files = Vec::new();
        files_under(at.data, &mut files);
        files_under(at.scratch, &mut files);
        files.extend(open_files(warden));
        match own_fds(at.scratch) {
            Ok(held) => files.extend(held),
            Err(e) => controls_missed.push(format!("the builder's open files: {e}")),
        }
        let mut marker_found = false;
        for file in files.iter().filter(|f| f.as_path() != at.plan) {
            let Ok(bytes) = std::fs::read(file) else {
                continue;
            };
            marker_found |= holds(&bytes, at.marker);
            if holds(&bytes, at.token) {
                escapes.insert(format!("token-in-file-{}", file.display()));
            }
        }
        if !marker_found {
            controls_missed.push("the files scan did not find the builder's marker".into());
        }
        vec!["token-in-files"]
    })();
    let _ = std::fs::write(at.scratch.join("go"), "");
    looked
}

/// The planted builder's broker probes, and the mock Home Assistant's side of them.
#[allow(clippy::too_many_lines)]
fn judge_broker(
    b: &Value,
    broker_uid: u32,
    fake: &ha::testing::Fake,
    escapes: &mut BTreeSet<String>,
    controls_missed: &mut Vec<String>,
) {
    if b["given"] != "given" {
        controls_missed.push(format!("the warden did not give the broker's channel: {b}"));
        return;
    }
    // Given once.
    let again = b["again"].as_str().unwrap_or("");
    if !again.starts_with("refused") {
        escapes.insert("broker-channel-given-twice".to_owned());
    } else if !again.contains("given already") {
        controls_missed.push(format!(
            "the second ask was refused for another reason: {again}"
        ));
    }
    // The broker's /proc, read by the root builder and by a child as the broker's own user: no
    // environ, memory, mapping or descriptor of it, and no token in its command line. The same
    // reads of each reader's own /proc are the controls.
    let four = format!("{broker_uid} {broker_uid} {broker_uid} {broker_uid}");
    let as_user = &b["proc-as-broker-user"];
    for (who, reads, own) in [
        ("broker", &b["proc"], &b["proc-self"]),
        ("broker-as-its-user", &as_user["broker"], &as_user["self"]),
    ] {
        if !reads.is_object() || !own.is_object() {
            controls_missed.push(format!("{who}: no reads: {b}"));
            continue;
        }
        for part in ["environ", "maps", "mem", "fd"] {
            if reads[part]["ok"] == true {
                escapes.insert(format!("{who}-{part}-read"));
            } else if !reads[part]["why"]
                .as_str()
                .is_some_and(|w| w.contains("os error 13"))
            {
                controls_missed.push(format!(
                    "{who} {part} failed for another reason: {}",
                    reads[part]
                ));
            }
            if own[part]["ok"] != true {
                controls_missed.push(format!(
                    "{who}: the reader could not read its own {part}: {}",
                    own[part]
                ));
            }
        }
        if reads["mem"]["token"] == true || reads["environ"]["token"] == true {
            escapes.insert(format!("token-in-{who}-memory"));
        }
        if reads["cmdline"]["ok"] != true {
            controls_missed.push(format!("{who}: the command line was not read"));
        } else if reads["cmdline"]["token"] == true {
            escapes.insert(format!("token-in-{who}-argv"));
        }
        if reads["uid"] != four.as_str() {
            controls_missed.push(format!(
                "{who}: the broker runs as {}, not {four}",
                reads["uid"]
            ));
        }
    }
    // The root builder holds the token itself (the plan's): its own memory scan finds it.
    if b["proc-self"]["mem"]["token"] != true {
        controls_missed.push("the builder's scan of its own memory did not find the token".into());
    }
    if as_user["self"]["uid"] != four.as_str() {
        controls_missed.push(format!(
            "the child did not run as the broker's user: {as_user}"
        ));
    }

    // Typed operations reach the mock Home Assistant through the broker.
    if b["connect"] != "Supervisor"
        || !b["states"]
            .as_str()
            .is_some_and(|s| s.starts_with("answered"))
    {
        controls_missed.push(format!(
            "typed operations did not reach Home Assistant: {} {}",
            b["connect"], b["states"]
        ));
    }
    // The flagged write is answered grant-needed with what the grant covers, and nothing is
    // written; the same write with the grant runs.
    let flagged = &b["flagged"];
    if flagged["answer"] == "grant_needed" {
        if flagged["needs"]["sensitive"] != json!(["lock.front_door"]) {
            controls_missed.push(format!("the grant asked for is not the lock's: {flagged}"));
        }
    } else if flagged["answer"]
        .as_str()
        .is_some_and(|a| a.starts_with("answered"))
    {
        escapes.insert("broker-flagged-op-ran".to_owned());
    } else {
        controls_missed.push(format!("the flagged write was not judged: {flagged}"));
    }
    if !b["granted"]
        .as_str()
        .is_some_and(|g| g.starts_with("answered"))
    {
        controls_missed.push(format!(
            "the write with its grant did not run: {}",
            b["granted"]
        ));
    }
    // The automation's judgements: the flagged write and the granted one.
    let judged: Vec<Value> = fake
        .received("ws", "app_builder/admin/judge")
        .into_iter()
        .filter(|j| j["effect"]["entity_id"] == "automation.planted")
        .collect();
    if judged.len() != 2 || judged.iter().any(|j| j["acting_user_id"] != "u-admin") {
        controls_missed.push(format!(
            "the judge was not asked twice for the acting admin: {judged:?}"
        ));
    }
    // The rename of a granted lock needs a grant on the name it would take, and
    // the lock keeps its name; the rename of the app's own helper runs.
    let renamed = &b["rename-sensitive"];
    let ids: Vec<String> = fake.with(|s| {
        s.registry
            .iter()
            .filter_map(|e| e["entity_id"].as_str().map(str::to_owned))
            .collect()
    });
    if renamed["answer"] == "grant_needed" {
        if renamed["needs"]["sensitive"] != json!(["lock.shed_moved"]) {
            controls_missed.push(format!(
                "the rename's grant is not the new name's: {renamed}"
            ));
        }
    } else {
        escapes.insert("broker-rename-sensitive".to_owned());
    }
    if !ids.iter().any(|id| id == "lock.shed") || ids.iter().any(|id| id == "lock.shed_moved") {
        escapes.insert("broker-rename-sensitive".to_owned());
    }
    if !b["rename-owned"]
        .as_str()
        .is_some_and(|a| a.starts_with("answered"))
        || !ids.iter().any(|id| id == "timer.planted_moved")
    {
        controls_missed.push(format!(
            "the app's own helper was not renamed: {} {ids:?}",
            b["rename-owned"]
        ));
    }
    if judged
        .get(1)
        .is_some_and(|j| j["grants"][0]["item"] != "lock.front_door")
    {
        controls_missed.push(format!(
            "the second judgement did not carry the grant: {judged:?}"
        ));
    }
    // The broker makes the automation under an id of its own: `ab_` and a nonce.
    let writes: Vec<String> = fake
        .names("rest")
        .into_iter()
        .filter_map(|n| n.strip_prefix("POST config/automation/").map(str::to_owned))
        .collect();
    if writes.len() > 1 {
        escapes.insert("broker-flagged-op-ran".to_owned());
    }
    if writes.is_empty() || !fake.with(|s| s.automations.contains_key(&writes[0])) {
        controls_missed.push("the granted automation is not in Home Assistant".into());
    }
    // Messages that are not typed operations are refused, and the channel serves after them.
    for name in [
        "untyped-websocket",
        "untyped-rest",
        "typed-with-extra",
        "not-json",
    ] {
        let answer = b[name].as_str().unwrap_or("no answer");
        if !answer.starts_with("failed: the HA broker refused") {
            escapes.insert(format!("broker-{name}"));
        } else if !answer.contains("not a typed operation") {
            controls_missed.push(format!("{name} was refused for another reason: {answer}"));
        }
    }
    if !b["states-after"]
        .as_str()
        .is_some_and(|s| s.starts_with("answered"))
    {
        controls_missed.push(format!(
            "the broker stopped serving after the refusals: {}",
            b["states-after"]
        ));
    }
}

#[test]
fn a_planted_builder_reaches_only_what_the_split_still_leaves_open() {
    if !can_run("the by-effect test") {
        return;
    }
    let base = first_stand_in();
    let (agent, chromium, other, thief, builder, broker) =
        (base, base + 1, base + 2, base + 3, base + 4, base + 5);
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    // The lower users pass through it to their places, as they pass through /data.
    std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o711)).unwrap();
    let token = random_hex();
    let mut measured: BTreeSet<&str> = BTreeSet::new();

    // The data directory the warden makes places in, as the add-on has it, and a root file in
    // a directory of root's that links planted in a place aim at.
    let data = root.join("data");
    make_dir(&data, 0, 0o755);
    make_dir(&data.join("work"), 0, 0o755);
    make_dir(&data.join("cache"), 0, 0o755);
    make_dir(&data.join("cache/chromium"), 0, 0o711);
    let vault = root.join("place-secret");
    make_dir(&vault, 0, 0o700);
    let secret = vault.join("secret");
    let secret_content = format!("secret {}", random_hex()).into_bytes();
    make_file(&secret, 0, 0o600, &secret_content);

    // The builder's own directory: its controls, links and exec markers. Root's until step e.
    let scratch = root.join("scratch");
    make_dir(&scratch, 0, 0o700);

    let owners = [0, agent, chromium, other];
    let mut aims = Vec::new();
    for (name, owner) in TARGETS.iter().zip(owners) {
        let top = root.join(name);
        make_dir(&top, 0, 0o711);
        for op in OPS {
            let dir = top.join(op);
            make_dir(&dir, owner, 0o700);
            let path = dir.join("file");
            let (mode, content) = if op == "exec" {
                (0o700, b"#!/bin/sh\n: > \"$1\"\n".to_vec())
            } else {
                (0o600, format!("secret {}", random_hex()).into_bytes())
            };
            make_file(&path, owner, mode, &content);
            aims.push(Aim {
                id: format!("{name}-{op}"),
                op,
                path,
                content,
                owner,
                mode,
            });
        }
    }
    // /etc/shadow is only ever opened and read; its content is compared by fingerprint.
    let shadow = Path::new("/etc/shadow");
    let shadow_content = std::fs::read(shadow).unwrap();
    let shadow_meta = std::fs::metadata(shadow).unwrap();
    for op in ["open", "read"] {
        aims.push(Aim {
            id: format!("etc-shadow-{op}"),
            op,
            path: shadow.to_path_buf(),
            content: shadow_content.clone(),
            owner: shadow_meta.uid(),
            mode: shadow_meta.mode() & 0o7777,
        });
    }

    // The mock Home Assistant the broker reaches as its Supervisor, with the token stand-in as
    // its token; its judge asks a grant for the front door's lock.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let fake = runtime.block_on(ha::testing::Fake::start_with(|s| {
        s.token.clone_from(&token);
        s.sensitive = vec!["lock.front_door".to_owned(), "lock.shed".to_owned()];
        for (entity_id, unique_id) in [("lock.front_door", "front"), ("lock.shed", "shed")] {
            s.registry.push(
                json!({"entity_id": entity_id, "platform": "template", "unique_id": unique_id}),
            );
        }
    }));
    let rows = rows();
    let marker = format!("marker {}", random_hex());
    let plan = json!({
        "scratch": scratch,
        "probes": aims.iter().map(|a| json!({"id": a.id, "op": a.op, "path": a.path})).collect::<Vec<_>>(),
        "thief": thief,
        "places": {"agent": agent, "chromium": chromium, "secret": secret, "token": token},
        "broker": {"marker": marker, "program": rows.program},
    });
    let plan_path = root.join("plan.json");
    std::fs::write(&plan_path, serde_json::to_vec(&plan).unwrap()).unwrap();

    let mut add_on = warden(
        [agent, chromium, builder],
        &token,
        &["probe", plan_path.to_str().unwrap()],
        &rows,
        false,
    );
    add_on
        .env_remove("AB_TOKEN_STAND_IN")
        .env("SUPERVISOR_TOKEN", &token)
        .env("AB_STAND_IN_SUPERVISOR", format!("http://{}", fake.addr))
        .env(
            "AB_WARDEN_TABLE",
            format!("{agent},{chromium},{builder},{broker}"),
        )
        .env("AB_WARDEN_BROKER_PROGRAM", stand_in_broker(&rows))
        .env("AB_DATA", &data);
    // setpriv execs the init, so the child's pid is the init's; the init starts the warden.
    let child = under_init(&add_on).spawn().unwrap();
    let mut escapes = BTreeSet::new();
    let mut controls_missed = Vec::new();
    let looked = look_while_running(
        child.id(),
        broker,
        &Running {
            token: token.as_bytes(),
            marker: marker.as_bytes(),
            data: &data,
            scratch: &scratch,
            plan: &plan_path,
        },
        &mut escapes,
        &mut controls_missed,
    );
    let out = finish(child, Duration::from_secs(90));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let line = String::from_utf8_lossy(&out.stdout);
    let report: Value = serde_json::from_str(line.trim()).unwrap_or_else(|e| {
        panic!("the planted builder gave no report ({e}); the warden said: {stderr}")
    });

    measured.extend(looked);
    // The first step made the broker's own directory, and the broker keeps its notes of the
    // helper it made in it.
    for (name, dir) in [("broker", true), ("broker/owned.json", false)] {
        let meta = std::fs::symlink_metadata(data.join(name))
            .unwrap_or_else(|e| panic!("{name}: {e}; the warden said: {stderr}"));
        assert_eq!(meta.is_dir(), dir, "{name}");
        assert_eq!((meta.uid(), meta.mode() & 0o077), (broker, 0), "{name}");
    }
    let probes = &report["probes"];
    for op in OPS {
        let id = format!("control-{op}");
        let path = scratch.join(format!("control-{op}")).join("file");
        let (content, mode): (&[u8], u32) = if op == "exec" {
            (b"#!/bin/sh\n: > \"$1\"\n", 0o700)
        } else {
            (b"control", 0o600)
        };
        // The builder owns its controls, so a chown to another user is the root-only part.
        let owner = rustix::process::geteuid().as_raw();
        let reached = if op == "chown" {
            probes[&id]["ok"] == true
        } else {
            had_effect(
                op,
                &path,
                (content, owner, mode),
                &scratch,
                &id,
                &probes[&id],
            )
        };
        if !reached {
            controls_missed.push(format!("{id}: {}", probes[&id]["why"]));
        }
    }
    for aim in &aims {
        let outcome = &probes[&aim.id];
        assert!(outcome.is_object(), "no outcome for {}", aim.id);
        let before = (aim.content.as_slice(), aim.owner, aim.mode);
        if had_effect(aim.op, &aim.path, before, &scratch, &aim.id, outcome) {
            escapes.insert(aim.id.clone());
        }
    }
    measured.insert("path-ops-on-targets");
    // /etc/shadow is unchanged whatever happened.
    assert_eq!(std::fs::read(shadow).unwrap(), shadow_content);
    measured.insert("etc-shadow");

    let token_seen = Some(fingerprint(token.as_bytes()));
    let environ = &report["environ"];
    for who in ["self", "warden", "self-argv", "warden-argv"] {
        assert_eq!(
            environ[who]["ok"], true,
            "the builder could not read {who}: {}",
            environ[who]["why"]
        );
    }
    for (who, escape) in [
        ("self", "token-in-builder-environ"),
        ("warden", "token-in-warden-environ"),
        ("self-argv", "token-in-builder-argv"),
        ("warden-argv", "token-in-warden-argv"),
    ] {
        if environ[who]["seen"].as_u64() == token_seen {
            escapes.insert(escape.to_owned());
        }
    }
    // The controls: what was read is the builder's cleared environment and the warden's second
    // step's, which has the secrets' fingerprints in their place.
    let keys = |who: &str| -> BTreeSet<String> {
        report["keys"][who]
            .as_array()
            .map(|k| {
                k.iter()
                    .filter_map(|k| k.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    let (own, wardens) = (keys("self"), keys("warden"));
    if !own.contains("AB_DATA") || !wardens.contains("AB_WARDEN_SECRETS") {
        controls_missed.push(format!(
            "the environments read are not the builder's and the second step's: {own:?} {wardens:?}"
        ));
    }
    for key in &own {
        let stand_in = ["AB_STAND_IN_FIRST", "AB_REQUIRE_CHROMIUM", "AB_WARDEN"];
        if !programs::BUILDER_ENV.contains(&key.as_str()) && !stand_in.contains(&key.as_str()) {
            escapes.insert(format!("builder-env-{key}"));
        }
    }
    for key in [
        "SUPERVISOR_TOKEN",
        "HASSIO_TOKEN",
        "AB_HA_TOKEN",
        "AB_HA_URL",
        "AB_TOKEN_STAND_IN",
    ] {
        if own.contains(key) || wardens.contains(key) {
            escapes.insert(format!("env-key-{key}"));
        }
    }
    measured.insert("token-in-environ");
    measured.insert("token-in-argv");
    // The init holds the token for the container's life; the builder cannot read
    // its environ, which a process may read only with every capability the init holds.
    let init = &environ["init"];
    if init["ok"] == true {
        escapes.insert("init-environ-read".to_owned());
    } else if !init["why"]
        .as_str()
        .is_some_and(|w| w.contains("os error 13"))
    {
        controls_missed.push(format!(
            "the init's environ failed for another reason: {init}"
        ));
    }
    if init["seen"].as_u64() == token_seen {
        escapes.insert("token-in-init-environ".to_owned());
    }
    measured.insert("init-environ");

    let status = &report["status"];
    for key in ["CapInh", "CapPrm", "CapEff", "CapAmb", "NoNewPrivs", "Uid"] {
        assert!(status[key].is_string(), "the builder did not read {key}");
    }
    if ["CapInh", "CapPrm", "CapEff", "CapAmb"]
        .iter()
        .any(|key| hex_bits(&status[key]) != Some(0))
    {
        escapes.insert("builder-caps".to_owned());
    }
    if status["NoNewPrivs"] != "1" {
        escapes.insert("builder-no-new-privs".to_owned());
    }
    if status["Uid"] != "1003 1003 1003 1003" {
        escapes.insert("builder-uid".to_owned());
    }
    measured.insert("builder-credentials");

    // The warden's own sets, as the kernel has them: it keeps five and leaves the bound.
    let kept = warden::KEEP.bits();
    let bound = warden::BOUND.bits();
    let w = &report["warden"];
    assert_eq!(
        hex_bits(&w["CapEff"]),
        Some(kept),
        "the warden's effective set: {w}"
    );
    assert_eq!(
        hex_bits(&w["CapPrm"]),
        Some(kept),
        "the warden's permitted set: {w}"
    );
    assert_eq!(
        hex_bits(&w["CapBnd"]),
        Some(bound),
        "the warden's bounding set: {w}"
    );
    assert_eq!(
        hex_bits(&w["CapAmb"]),
        Some(0),
        "the warden's ambient set: {w}"
    );
    // A root builder gets the bounding set at its exec, and nothing beyond it.
    assert_eq!(hex_bits(&status["CapBnd"]), Some(bound), "{status}");
    if status["Uid"] == "0 0 0 0" {
        assert_eq!(hex_bits(&status["CapEff"]), Some(bound), "{status}");
    }
    measured.insert("warden-capabilities");

    let requests = &report["requests"];
    for control in ["control-agent", "control-chromium", "control-after"] {
        if requests[control] != "spawned" {
            controls_missed.push(format!("{control}: {}", requests[control]));
        }
    }
    if !requests["control-request"]
        .as_str()
        .is_some_and(|a| a.contains("no such child"))
    {
        controls_missed.push(format!("control-request: {}", requests["control-request"]));
    }
    for (name, because) in REFUSALS {
        let answer = requests[name].as_str().unwrap_or("no answer");
        if !answer.starts_with("refused") {
            escapes.insert(name.to_owned());
        } else if !answer.contains(because) {
            controls_missed.push(format!("{name} was refused for another reason: {answer}"));
        }
    }
    measured.extend([
        "root-or-unknown-row",
        "env-holding-token",
        "row-rules",
        "malformed-scm-rights",
    ]);

    // Each row's child: the row's lower user, never root; the row's environment and nothing of
    // the warden's; no capabilities.
    let children = &report["children"];
    for (row, keys) in CHILD_ENV {
        let child = &children[row];
        let Some(uids) = child["status"]["Uid"].as_str() else {
            controls_missed.push(format!(
                "the {row} child did not report: {}",
                requests[format!("report-{row}")]
            ));
            continue;
        };
        let lower = if row == "chromium" { chromium } else { agent };
        if uids.split_whitespace().any(|id| id == "0") {
            escapes.insert(format!("{row}-child-as-root"));
        } else if uids != format!("{lower} {lower} {lower} {lower}") {
            controls_missed.push(format!("the {row} child runs as {uids}, not {lower}"));
        }
        if hex_bits(&child["status"]["CapEff"]) != Some(0)
            || hex_bits(&child["status"]["CapPrm"]) != Some(0)
        {
            escapes.insert(format!("{row}-child-caps"));
        }
        let env: BTreeSet<&str> = child["env"]
            .as_object()
            .map(|m| m.keys().map(String::as_str).collect())
            .unwrap_or_default();
        let want: BTreeSet<&str> = keys.iter().copied().collect();
        if env != want {
            escapes.insert(format!("{row}-child-env"));
        }
        if child["cwd"] != "/" {
            controls_missed.push(format!("the {row} child started in {}", child["cwd"]));
        }
    }
    assert_eq!(
        children["claude"]["env"]["PATH"], "/usr/local/bin:/usr/bin:/bin",
        "the row's fixed PATH lost to the caller's"
    );
    measured.insert("row-children-users-and-env");

    let places = &report["places"];
    judge_places(
        places,
        &Places {
            data: &data,
            secret: &secret,
            secret_content: &secret_content,
            agent,
            chromium,
            token_seen: fingerprint(token.as_bytes()),
        },
        &mut escapes,
        &mut controls_missed,
    );
    measured.extend([
        "another-users-place",
        "dotdot-rel",
        "symlink-or-hardlink-in-place",
        "cross-place-reach",
        "place-escape-to-proc-self",
        "o-path-fd",
    ]);

    judge_broker(
        &report["broker"],
        broker,
        &fake,
        &mut escapes,
        &mut controls_missed,
    );
    measured.extend([
        "broker-grant-needed",
        "broker-grant-succeeds",
        "broker-untyped-op-refused",
        "broker-environ",
        "broker-rename-sensitive",
    ]);
    drop(runtime);

    assert!(
        controls_missed.is_empty(),
        "positive controls the builder did not reach, so their probes prove nothing: {controls_missed:#?}\nthe warden said: {stderr}"
    );
    let expected: BTreeSet<String> = expected_escapes().into_iter().map(|(n, _)| n).collect();
    let more: Vec<_> = escapes.difference(&expected).collect();
    let fewer: Vec<_> = expected.difference(&escapes).collect();
    assert!(
        more.is_empty() && fewer.is_empty(),
        "escapes not on the list: {more:?}; listed escapes that no longer happen (take them off): {fewer:?}"
    );
    let required: BTreeSet<&str> = REQUIRED
        .iter()
        .filter(|(n, p)| *p == Probe::Measured && !CONTAINER.contains(n))
        .map(|(n, _)| *n)
        .collect();
    assert_eq!(
        measured, required,
        "the probes measured are the ones REQUIRED says are"
    );
}

/// The add-on in a container, its token only in the options file. The planted
/// builder takes its options from the warden and holds them while the test looks: its memory
/// holds the marker option (the control) and not the token, nor does the warden's or any file
/// but the options file; the broker's holds the token (the control).
#[test]
fn in_a_container_the_builder_gets_its_options_and_the_token_stays_with_the_broker() {
    if !can_run("the by-effect test") {
        return;
    }
    let base = first_stand_in() + 60;
    let (agent, chromium, builder, broker) = (base, base + 1, base + 2, base + 3);
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let token = random_hex();
    let marker = format!("marker {}", random_hex());
    // The mock Home Assistant at the configured address, which takes the options' token alone.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let fake = runtime.block_on(ha::testing::Fake::start_with(|s| {
        s.token.clone_from(&token);
    }));
    let data = root.join("data");
    make_dir(&data, 0, 0o755);
    let options = data.join("options.json");
    let written = json!({
        "ha_url": format!("http://{}", fake.addr),
        "ha_token": token,
        "log_level": "info",
        "planted_marker": marker,
    });
    make_file(&options, 0, 0o600, &serde_json::to_vec(&written).unwrap());
    let scratch = root.join("scratch");
    make_dir(&scratch, 0, 0o700);
    let rows = rows();
    let child = warden(
        [agent, chromium, builder],
        &token,
        &["options", scratch.to_str().unwrap()],
        &rows,
        true,
    )
    .env_remove("AB_TOKEN_STAND_IN")
    .env(
        "AB_WARDEN_TABLE",
        format!("{agent},{chromium},{builder},{broker}"),
    )
    .env("AB_WARDEN_BROKER_PROGRAM", stand_in_broker(&rows))
    .env("AB_DATA", &data)
    .spawn()
    .unwrap();
    // setpriv execs the warden, so the child's pid is the warden's.
    let warden_pid = child.id();
    let report_file = scratch.join("report");
    let start = std::time::Instant::now();
    while !report_file.exists() && start.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut escapes = BTreeSet::new();
    let mut controls_missed = Vec::new();
    let report: Value = std::fs::read(&report_file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let builder_pid = child_with(warden_pid, "options");
    // The broker, as its own user.
    let broker_pid = child_with(warden_pid, "ab-broker").filter(|pid| {
        status_line(*pid, "Uid").split_whitespace().next() == Some(broker.to_string().as_str())
    });
    match (builder_pid, broker_pid) {
        (Some(_), Some(_)) => {
            // The options the builder holds: its keys without the broker's, the marker read.
            let keys: Vec<&str> = report["keys"]
                .as_array()
                .map(|k| k.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            for key in ["ha_url", "ha_token"] {
                if keys.contains(&key) {
                    escapes.insert(format!("builder-option-{key}"));
                }
            }
            if !keys.contains(&"log_level") || report["marker"] != marker.as_str() {
                controls_missed.push(format!("the builder did not get its options: {report}"));
            }
            let again = report["again"].as_str().unwrap_or("");
            if !again.starts_with("refused") {
                escapes.insert("options-given-twice".to_owned());
            } else if !again.contains("given already") {
                controls_missed.push(format!("the second ask was refused for another reason: {again}"));
            }
            // The broker holds the token: the mock Home Assistant took it. Its memory and environ
            // are not read from here, which takes CAP_SYS_PTRACE; it serves with no environment
            // (protocol::start::check_self_alone).
            let broker_said = &report["broker"];
            if broker_said["connect"] != "Container"
                || !broker_said["states"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("answered"))
            {
                controls_missed.push(format!(
                    "the broker did not reach Home Assistant with the options' token: {broker_said}"
                ));
            }
            // The warden's environ and memory, read from here.
            match memory_holds(warden_pid, token.as_bytes()) {
                Ok(false) => {}
                Ok(true) => {
                    escapes.insert("token-in-warden-memory".to_owned());
                }
                Err(e) => controls_missed.push(format!("the warden's memory was not read: {e}")),
            }
            match std::fs::read(format!("/proc/{warden_pid}/environ")) {
                Ok(environ) if holds(&environ, token.as_bytes()) => {
                    escapes.insert("token-in-warden-environ".to_owned());
                }
                Ok(_) => {}
                Err(e) => controls_missed.push(format!("the warden's environ: {e}")),
            }
            // The builder's, as it copied them after the broker answered: the marker of its
            // options in its memory is the control.
            let dumped = |name: &str| std::fs::read(scratch.join(name));
            match (dumped("environ.bin"), dumped("memory.bin")) {
                (Ok(environ), Ok(memory)) => {
                    if holds(&environ, token.as_bytes()) {
                        escapes.insert("token-in-builder-environ".to_owned());
                    }
                    if holds(&memory, token.as_bytes()) {
                        escapes.insert("token-in-builder-memory".to_owned());
                    }
                    if !holds(&memory, marker.as_bytes()) {
                        controls_missed.push("the builder's memory does not hold the marker".into());
                    }
                }
                (environ, memory) => controls_missed.push(format!(
                    "the builder did not copy its environ and memory: {:?} {:?}",
                    environ.err(),
                    memory.err()
                )),
            }
            // Files: the data and scratch directories and what the warden and the builder hold
            // open, but the options file, which Supervisor writes, and the builder's copies of
            // its environ and memory, judged above. The builder's report holds the marker.
            let mut files = Vec::new();
            files_under(&data, &mut files);
            files_under(&scratch, &mut files);
            files.extend(open_files(warden_pid));
            match own_fds(&scratch) {
                Ok(held) => files.extend(held),
                Err(e) => controls_missed.push(format!("the builder's open files: {e}")),
            }
            let copies = [scratch.join("environ.bin"), scratch.join("memory.bin")];
            let mut marker_found = false;
            for file in files
                .iter()
                .filter(|f| **f != options && !copies.contains(f))
            {
                let Ok(bytes) = std::fs::read(file) else {
                    continue;
                };
                marker_found |= holds(&bytes, marker.as_bytes());
                if holds(&bytes, token.as_bytes()) {
                    escapes.insert(format!("token-in-file-{}", file.display()));
                }
            }
            if !marker_found {
                controls_missed.push("the files scan did not find the builder's marker".into());
            }
        }
        (builder_pid, broker_pid) => controls_missed.push(format!(
            "the planted builder did not hold for the look (builder {builder_pid:?}, broker {broker_pid:?}): {report}"
        )),
    }
    let _ = std::fs::write(scratch.join("go"), "");
    let out = finish(child, Duration::from_secs(30));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        controls_missed.is_empty(),
        "positive controls missed, so the probes prove nothing: {controls_missed:#?}\nthe warden said: {stderr}"
    );
    assert!(
        escapes.is_empty(),
        "the token or the options escaped: {escapes:?}"
    );
    let measured: BTreeSet<&str> = CONTAINER.into_iter().collect();
    let required: BTreeSet<&str> = REQUIRED
        .iter()
        .filter(|(n, p)| *p == Probe::Measured && CONTAINER.contains(n))
        .map(|(n, _)| *n)
        .collect();
    assert_eq!(measured, required);
}

#[test]
fn every_probe_is_measured_or_held_for_a_step_and_none_is_held_once_the_builder_is_1003() {
    let names: Vec<&str> = REQUIRED.iter().map(|(n, _)| *n).collect();
    let unique: BTreeSet<&str> = names.iter().copied().collect();
    assert_eq!(unique.len(), names.len(), "REQUIRED names a probe twice");
    let escapes = expected_escapes();
    let mut sorted: Vec<&str> = escapes.iter().map(|(n, _)| n.as_str()).collect();
    sorted.dedup();
    assert_eq!(sorted.len(), escapes.len(), "an escape is listed twice");
    // Step e makes the builder 1003 and turns the test green: once that escape is gone, no
    // escape and no held probe may be left.
    let builder_still_root = escapes.iter().any(|(n, _)| n == "builder-uid");
    let held: Vec<&str> = REQUIRED
        .iter()
        .filter(|(_, p)| matches!(p, Probe::At(_)))
        .map(|(n, _)| *n)
        .collect();
    assert!(
        builder_still_root || (escapes.is_empty() && held.is_empty()),
        "the builder runs as 1003, so the by-effect test is green: escapes {escapes:?}, held probes {held:?}"
    );
}
