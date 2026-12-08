//! `apparmor.txt` against the table of programs the add-on starts, and the source against the
//! table: a program that is launched but has no exec rule fails here, not on the live install.
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use programs::{Lower, PLACES, SPAWNED, Spawner};

fn addon_dir() -> PathBuf {
    // The runtime value, so a copy of the tree is read as that copy.
    let manifest =
        std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| env!("CARGO_MANIFEST_DIR").into());
    Path::new(&manifest).join("../..")
}

/// The rule lines of each profile block, by profile name; nested blocks are their own entry.
fn profiles(text: &str) -> BTreeMap<String, Vec<String>> {
    let mut blocks: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut stack: Vec<String> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("profile ") {
            let name = rest.split_whitespace().next().unwrap().to_owned();
            blocks.entry(name.clone()).or_default();
            stack.push(name);
        } else if line == "}" {
            stack.pop();
        } else if let Some(top) = stack.last() {
            blocks.get_mut(top).unwrap().push(line.to_owned());
        }
    }
    blocks
}

/// Whether the rule's path covers `file`: equal, or a trailing `**` over its directory.
fn covers(pattern: &str, file: &str) -> bool {
    pattern == file
        || pattern
            .strip_suffix("**")
            .is_some_and(|dir| file.starts_with(dir))
}

fn exec_rule<'a>(rules: &'a [String], file: &str) -> Option<&'a String> {
    rules.iter().find(|rule| {
        let mut words = rule.split_whitespace();
        let (Some(path), Some(mode)) = (words.next(), words.next()) else {
            return false;
        };
        let mode = mode.trim_end_matches(',');
        covers(path, file) && (mode.contains('x') || mode.contains('X'))
    })
}

/// Supervisor renames the profile to the add-on's slug by rewriting its `profile` line alone, so
/// a rule naming `app_builder` matches nothing on a real install: signals to and from the children
/// were denied that way on the first one.
#[test]
fn no_rule_names_the_profile_supervisor_renames() {
    let text = fs::read_to_string(addon_dir().join("apparmor.txt")).unwrap();
    let literal: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#') && !line.starts_with("profile "))
        .filter(|line| line.contains("peer=app_builder"))
        .collect();
    assert!(literal.is_empty(), "{literal:?}");
}

#[test]
fn the_warden_can_open_data_and_make_the_brokers_state_directory() {
    let text = fs::read_to_string(addon_dir().join("apparmor.txt")).unwrap();
    let blocks = profiles(&text);
    let warden = &blocks["app_builder"];
    assert!(warden.iter().any(|rule| rule == "/data/ rw,"));
    assert!(warden.iter().any(|rule| rule == "/data/** rwkl,"));
    assert!(warden.iter().any(|rule| rule == "capability chown,"));
    assert!(
        warden
            .iter()
            .any(|rule| rule == "/opt/app-builder/ab-warden ix,")
    );
}

#[test]
fn only_the_warden_profile_can_connect_to_the_mounted_supervisor_socket() {
    let text = fs::read_to_string(addon_dir().join("apparmor.txt")).unwrap();
    let blocks = profiles(&text);
    let socket = "/run/supervisor/api/supervisor.sock";
    for (name, rules) in &blocks {
        let writes = rules.iter().any(|rule| {
            file_rule(rule)
                .is_some_and(|(path, mode)| glob_match(path, socket) && mode.contains('w'))
        });
        assert_eq!(writes, name == "app_builder", "{name}");
    }
    assert!(exec_rule(&blocks["builder"], programs::WARDEN).is_none());
}

#[test]
fn the_builder_profile_can_assign_agent_file_ownership() {
    let text = fs::read_to_string(addon_dir().join("apparmor.txt")).unwrap();
    assert!(
        profiles(&text)["builder"]
            .iter()
            .any(|rule| rule == "capability chown,")
    );
}

/// A place is worked in by its user's programs, so that user's profile must let them read and
/// write below its parent. The qualify probes' Codex could not read its catalog without it.
#[test]
fn every_place_is_writable_in_the_profile_of_its_user() {
    let text = fs::read_to_string(addon_dir().join("apparmor.txt")).unwrap();
    let blocks = profiles(&text);
    for place in PLACES {
        let name = match place.user {
            Lower::Agent => Spawner::Agent.profile(),
            Lower::Chromium => Spawner::Chromium.profile(),
        };
        let file = format!("/data/{}/{}probe", place.parent, place.prefix);
        let writable = blocks[name].iter().any(|rule| {
            let mut words = rule.split_whitespace();
            let (Some(path), Some(mode)) = (words.next(), words.next()) else {
                return false;
            };
            covers(path, &file) && mode.contains('r') && mode.contains('w')
        });
        assert!(
            writable,
            "profile {name} cannot write {file} (place {})",
            place.name
        );
    }
}

#[test]
fn every_launched_program_has_an_exec_rule_in_the_profile_that_launches_it() {
    let text = fs::read_to_string(addon_dir().join("apparmor.txt")).unwrap();
    let blocks = profiles(&text);
    for program in SPAWNED {
        let name = program.spawner.profile();
        let rules = blocks
            .get(name)
            .unwrap_or_else(|| panic!("apparmor.txt has no profile {name}"));
        let rule = exec_rule(rules, program.file).unwrap_or_else(|| {
            panic!(
                "profile {name} has no exec rule for {} (launched as {})",
                program.file, program.path
            )
        });
        if let Some(child) = program.confined_as {
            assert!(
                rule.contains("Cx")
                    && rule
                        .split("->")
                        .nth(1)
                        .is_some_and(|t| t.trim().trim_end_matches(',') == child.profile()),
                "{} must transition to profile {}: {rule}",
                program.file,
                child.profile()
            );
            assert!(
                blocks.contains_key(child.profile()),
                "profile {} is missing",
                child.profile()
            );
        }
    }
}

#[test]
fn the_agent_chromium_and_broker_profiles_cannot_reach_the_builders_state() {
    let text = fs::read_to_string(addon_dir().join("apparmor.txt")).unwrap();
    let blocks = profiles(&text);
    for child in [Spawner::Agent, Spawner::Chromium, Spawner::Broker] {
        let rules = &blocks[child.profile()];
        for rule in rules {
            let path = rule.split_whitespace().next().unwrap();
            assert!(
                !covers(path, "/data/builder/settings.json") && !covers(path, "/data/options.json"),
                "{} must not reach the builder's state: {rule}",
                child.profile()
            );
        }
    }
    // The broker holds Home Assistant's token and nothing of /data at all.
    let broker = &blocks["broker"];
    assert!(
        !broker
            .iter()
            .any(|r| covers(r.split_whitespace().next().unwrap(), "/data/x")),
        "the broker must not reach /data"
    );
    let chromium = &blocks["chromium"];
    assert!(
        !chromium
            .iter()
            .any(|r| covers(r.split_whitespace().next().unwrap(), "/data/agent/claude/x")),
        "chromium must not reach the agents' credentials"
    );
    let agent = &blocks["agent"];
    assert!(
        !agent.iter().any(|r| covers(
            r.split_whitespace().next().unwrap(),
            "/data/cache/chromium/x"
        )),
        "the agents must not reach Chromium's directory"
    );
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "target") {
                rust_files(&path, out);
            }
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// The calls that start a program and the position of the argument that names it. A `Spec`
/// constructor takes its user and sweep from the table but its program as a path, so the
/// program is its second argument and is held to the same rule.
const SPAWN_CALLS: [(&str, usize); 4] = [
    ("Command::new(", 0),
    ("CommandBuilder::new(", 0),
    ("Spec::for_row(", 1),
    ("Spec::for_user(", 1),
];

/// The arguments of the call whose `(` ends `text[..open]`, split at the top-level commas.
fn call_arguments(text: &str, open: usize) -> Vec<&str> {
    let (mut depth, mut start, mut args) = (1usize, open, Vec::new());
    let mut in_string = false;
    let mut chars = text[open..].char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let at = open + i;
        match c {
            '\\' if in_string => {
                chars.next();
            }
            '"' => in_string = !in_string,
            '(' | '[' | '{' if !in_string => depth += 1,
            ')' | ']' | '}' if !in_string => {
                depth -= 1;
                if depth == 0 {
                    args.push(text[start..at].trim());
                    return args;
                }
            }
            ',' if !in_string && depth == 1 => {
                args.push(text[start..at].trim());
                start = at + 1;
            }
            _ => {}
        }
    }
    args
}

#[test]
fn every_spawn_takes_its_program_from_the_table() {
    let mut files = Vec::new();
    rust_files(&addon_dir().join("crates"), &mut files);
    let mut spawns = 0;
    for file in files {
        let rel = file
            .strip_prefix(addon_dir())
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if rel.starts_with("crates/programs/") || rel.contains("/tests/") {
            continue;
        }
        let text = fs::read_to_string(&file).unwrap();
        // Comments out, line numbers kept; a call may span lines.
        let code: String = text
            .lines()
            .map(|line| line.split("//").next().unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        for (call, position) in SPAWN_CALLS {
            for (at, _) in code.match_indices(call) {
                spawns += 1;
                let line = code[..at].matches('\n').count() + 1;
                let args = call_arguments(&code, at + call.len());
                assert!(
                    !args.get(position).is_some_and(|arg| arg.starts_with('"')),
                    "{rel}:{line}: a spawn names its program as a literal; use the programs table"
                );
            }
        }
        for (n, line) in code.lines().enumerate() {
            for word in ["setpriv", "su-exec", "\"df\""] {
                assert!(
                    !line.contains(word),
                    "{rel}:{}: {word} belongs in the programs table",
                    n + 1
                );
            }
        }
    }
    assert!(spawns >= 3, "the scan found only {spawns} spawns");
}

#[test]
fn the_spawn_scan_reads_the_program_argument_of_each_call() {
    let literal = |source: &str, call: &str, position: usize| {
        let at = source.find(call).unwrap();
        call_arguments(source, at + call.len())
            .get(position)
            .is_some_and(|arg| arg.starts_with('"'))
    };
    assert!(literal("Command::new(\"/bin/sh\")", "Command::new(", 0));
    assert!(literal(
        "Spec::for_user(RunsAs::Root, \"/bin/sh\", false)",
        "Spec::for_user(",
        1
    ));
    assert!(literal(
        "Spec::for_row(\n    row,\n    \"/bin/sh, x\",\n    true,\n)",
        "Spec::for_row(",
        1
    ));
    assert!(!literal(
        "Spec::for_row(row, programs::DF, true)",
        "Spec::for_row(",
        1
    ));
    assert!(!literal(
        "Spec::for_user(f(a, \"x\"), path, false)",
        "Spec::for_user(",
        1
    ));
}

/// A file rule's path and permission letters, without the `owner`/`audit` qualifiers. `deny`
/// rules and rules that are not file rules (`capability`, `network`, `signal`, `ptrace`) are
/// not file rules here.
fn file_rule(line: &str) -> Option<(&str, &str)> {
    let mut words = line.split_whitespace();
    let mut first = words.next()?;
    while matches!(first, "owner" | "audit") {
        first = words.next()?;
    }
    let mode = words.next()?.trim_end_matches(',');
    (first.starts_with('/') && !mode.starts_with("->")).then_some((first, mode))
}

/// `AppArmor` globbing: `**` matches anything, `*` anything but a slash, `?` one character but a slash.
fn glob_match(pattern: &str, text: &str) -> bool {
    fn go(p: &[u8], t: &[u8]) -> bool {
        match p.first() {
            None => t.is_empty(),
            Some(b'*') if p.get(1) == Some(&b'*') => {
                (0..=t.len()).any(|skip| go(&p[2..], &t[skip..]))
            }
            Some(b'*') => star(p, t),
            Some(b'?') => t.first().is_some_and(|&c| c != b'/') && go(&p[1..], &t[1..]),
            Some(&c) => t.first() == Some(&c) && go(&p[1..], &t[1..]),
        }
    }
    fn star(p: &[u8], t: &[u8]) -> bool {
        for skip in 0..=t.len() {
            if t[..skip].contains(&b'/') {
                break;
            }
            if go(&p[1..], &t[skip..]) {
                return true;
            }
        }
        false
    }
    go(pattern.as_bytes(), text.as_bytes())
}

/// A path the pattern matches, for testing it against the other pattern.
fn instance(pattern: &str) -> String {
    pattern.replace("**", "x").replace(['*', '?'], "x")
}

/// Whether some path matches both patterns, as far as the two instances can tell.
fn overlap(a: &str, b: &str) -> bool {
    glob_match(b, &instance(a)) || glob_match(a, &instance(b))
}

#[test]
fn the_overlap_check_reads_patterns_as_apparmor_does() {
    assert!(overlap(
        "/data/cache/chromium/run-*/chromium.sh",
        "/data/cache/chromium/**"
    ));
    assert!(overlap("/tmp/**", "/tmp/x/y"));
    assert!(overlap("/data/**", "/data/cache/chromium/**"));
    assert!(!overlap("/opt/app-builder/ab-warden", "/data/**"));
    assert!(!overlap("/usr/lib/chromium/**", "/tmp/**"));
    assert!(!glob_match("/a/*/c", "/a/b/x/c"));
    assert!(glob_match("/a/*/c", "/a/b/c"));
    assert_eq!(
        file_rule("owner /proc/*/fd/ r,"),
        Some(("/proc/*/fd/", "r"))
    );
    assert_eq!(file_rule("capability chown,"), None);
    assert_eq!(file_rule("ptrace (read,trace) peer=@{profile_name},"), None);
}

/// Alpine's /bin/sh. A script runs its interpreter under the profile it was started in, and the
/// kernel reads and maps the interpreter there: with `ix` alone the Chromium launcher ended
/// before it printed a line, on the live install.
const SHELL: &str = "/bin/busybox";

#[test]
fn a_profile_that_runs_scripts_can_read_and_map_their_interpreter() {
    let text = fs::read_to_string(addon_dir().join("apparmor.txt")).unwrap();
    let blocks = profiles(&text);
    for program in SPAWNED {
        if Path::new(program.file)
            .extension()
            .is_none_or(|e| e != "sh")
        {
            continue;
        }
        let name = program
            .confined_as
            .map_or(program.spawner.profile(), Spawner::profile);
        assert!(
            exec_rule(&blocks[name], SHELL).is_some(),
            "profile {name} runs the script {} but cannot execute {SHELL}",
            program.file
        );
    }
    for (name, rules) in &blocks {
        let Some(rule) = exec_rule(rules, SHELL) else {
            continue;
        };
        let (_, mode) = file_rule(rule).unwrap();
        assert!(
            mode.contains('m') && mode.contains('r'),
            "profile {name} executes {SHELL} without reading and mapping it: {rule}"
        );
    }
}

/// A program one profile runs from a path another profile can write is a program the writer
/// chooses. The Chromium launcher once sat in a directory the browser's user owned, and root ran it.
#[test]
fn no_profile_executes_from_a_path_another_profile_can_write() {
    let text = fs::read_to_string(addon_dir().join("apparmor.txt")).unwrap();
    let blocks = profiles(&text);
    let mut checked = 0;
    for (runner, runner_rules) in &blocks {
        for (writer, writer_rules) in &blocks {
            if runner == writer {
                continue;
            }
            let writes: Vec<&str> = writer_rules
                .iter()
                .filter(|r| !r.starts_with("deny "))
                .filter_map(|r| file_rule(r))
                .filter(|(_, mode)| mode.contains('w') || mode.contains('a'))
                .map(|(path, _)| path)
                .collect();
            for rule in runner_rules {
                let Some((path, mode)) = file_rule(rule) else {
                    continue;
                };
                if !(mode.contains('x') || mode.contains('X')) {
                    continue;
                }
                checked += 1;
                for write in &writes {
                    assert!(
                        !overlap(path, write),
                        "profile {runner} executes {path}, which profile {writer} can write ({write})"
                    );
                }
            }
        }
    }
    assert!(checked >= 20, "the check saw only {checked} exec rules");
}
