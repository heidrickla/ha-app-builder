//! The rules of the caller-visible table (`programs::STARTS`): what a Spawn request may ask
//! for, and the start the warden makes of it. The program and the user are the row's; the
//! environment is built from the row's keys, with the caller's values only for the keys the
//! row leaves to the caller, and only once they pass the key's check.

use std::path::{Component, Path, PathBuf};

use programs::{Args, Cwd, Lower, Start, Value};
use protocol::{SpawnSpec, Stdio, TermSize};

/// The most arguments a start may have.
pub const MAX_ARGS: usize = 256;

/// The longest argument, path or text value, in bytes.
pub const MAX_VALUE: usize = 4096;

/// A request resolved against its row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// The row's name.
    pub row: &'static str,
    /// The row's program, before it is vetted.
    pub program: &'static str,
    pub user: Lower,
    pub args: Vec<String>,
    /// The whole environment, in the row's order.
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
    pub stdin: Stdio,
    pub stdout: Stdio,
    pub stderr: Stdio,
    pub terminal: Option<TermSize>,
}

/// Resolves `spec` against its row, or says which rule it breaks.
pub fn resolve(spec: &SpawnSpec) -> Result<Resolved, String> {
    let row =
        programs::start(&spec.row).ok_or_else(|| format!("the table has no row {:?}", spec.row))?;
    if spec.terminal.is_some() && !row.terminal {
        return Err(format!("the {} row does not start on a terminal", row.name));
    }
    Ok(Resolved {
        row: row.name,
        program: row.program,
        user: row.user,
        args: args(row, &spec.args)?,
        env: env(row, &spec.env, spec.terminal.is_some())?,
        cwd: cwd(row, spec.cwd.as_deref())?,
        stdin: spec.stdin,
        stdout: spec.stdout,
        stderr: spec.stderr,
        terminal: spec.terminal,
    })
}

fn args(row: &Start, given: &[String]) -> Result<Vec<String>, String> {
    if given.len() > MAX_ARGS {
        return Err(format!(
            "the {} row takes at most {MAX_ARGS} arguments",
            row.name
        ));
    }
    for arg in given {
        if arg.len() > MAX_VALUE || arg.contains('\0') {
            return Err(format!(
                "an argument of the {} row is over {MAX_VALUE} bytes or holds a NUL",
                row.name
            ));
        }
        if row.args == Args::Switches && !arg.starts_with("--") {
            return Err(format!(
                "the {} row takes switches only, and {arg:?} is not one",
                row.name
            ));
        }
    }
    Ok(given.to_vec())
}

fn env(
    row: &Start,
    given: &[(String, String)],
    terminal: bool,
) -> Result<Vec<(String, String)>, String> {
    let mut chosen: Vec<(&str, &str)> = Vec::new();
    for (key, value) in given {
        let Some((_, rule)) = row.env.iter().find(|(k, _)| k == key) else {
            return Err(format!(
                "the environment rule of the {} row has no key {key:?}",
                row.name
            ));
        };
        if chosen.iter().any(|(k, _)| k == key) {
            return Err(format!("the environment key {key:?} is given twice"));
        }
        let ok = match rule {
            Value::Fixed(_) | Value::OnTerminal(_) => true,
            Value::Path => plain_path(value),
            Value::Text => text(value),
        };
        if !ok {
            return Err(format!(
                "the value of {key:?} breaks the environment rule of the {} row ({rule:?})",
                row.name
            ));
        }
        chosen.push((key, value));
    }
    let mut env = Vec::new();
    for (key, rule) in row.env {
        let value = match rule {
            Value::Fixed(v) => Some(*v),
            Value::OnTerminal(v) => terminal.then_some(*v),
            Value::Path | Value::Text => chosen.iter().find(|(k, _)| k == key).map(|(_, v)| *v),
        };
        if let Some(value) = value {
            env.push(((*key).to_owned(), value.to_owned()));
        }
    }
    Ok(env)
}

fn cwd(row: &Start, given: Option<&str>) -> Result<PathBuf, String> {
    match (row.cwd, given) {
        (_, None) | (Cwd::Root, Some("/")) => Ok(PathBuf::from("/")),
        (Cwd::Root, Some(dir)) => Err(format!("the {} row starts in /, not in {dir:?}", row.name)),
        (Cwd::Caller, Some(dir)) if plain_path(dir) => Ok(PathBuf::from(dir)),
        (Cwd::Caller, Some(dir)) => Err(format!(
            "the directory {dir:?} is not an absolute path of plain names"
        )),
    }
}

/// An absolute path of plain names: no `.`, no `..`, no NUL, within the length limit.
fn plain_path(value: &str) -> bool {
    let path = Path::new(value);
    value.len() <= MAX_VALUE
        && !value.contains('\0')
        && path.is_absolute()
        && path
            .components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
        && !value
            .split('/')
            .skip(1)
            .any(|name| name == "." || name == "..")
}

/// One line of printable text within the length limit.
fn text(value: &str) -> bool {
    value.len() <= MAX_VALUE && !value.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(row: &str) -> SpawnSpec {
        SpawnSpec {
            row: row.to_owned(),
            args: Vec::new(),
            env: Vec::new(),
            cwd: None,
            stdin: Stdio::Null,
            stdout: Stdio::Piped,
            stderr: Stdio::Piped,
            terminal: None,
            place: None,
        }
    }

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    const SIZE: TermSize = TermSize {
        rows: 24,
        cols: 80,
        pixel_width: 0,
        pixel_height: 0,
    };

    #[test]
    fn every_row_resolves_to_its_program_and_lower_user() {
        for start in programs::STARTS {
            let resolved = resolve(&spec(start.name)).expect(start.name);
            assert_eq!(resolved.program, start.program);
            assert_eq!(resolved.user, start.user);
            assert_eq!(resolved.cwd, PathBuf::from("/"));
        }
    }

    #[test]
    fn a_row_the_table_does_not_have_is_refused() {
        for name in [
            "",
            "sh",
            "root",
            "builder",
            "ab-warden",
            "/bin/sh",
            "CLAUDE",
        ] {
            let why = resolve(&spec(name)).unwrap_err();
            assert!(why.contains("has no row"), "{name}: {why}");
        }
    }

    #[test]
    fn the_environment_is_the_rows_keys_with_fixed_values_winning() {
        let mut s = spec("claude");
        s.env = pairs(&[
            ("HOME", "/data/agent/home"),
            ("PATH", "/tmp/evil"),
            ("ANTHROPIC_API_KEY", "sk-test"),
        ]);
        let env = resolve(&s).unwrap().env;
        assert!(env.contains(&("PATH".to_owned(), "/usr/local/bin:/usr/bin:/bin".to_owned())));
        assert!(env.contains(&("HOME".to_owned(), "/data/agent/home".to_owned())));
        assert!(env.contains(&("ANTHROPIC_API_KEY".to_owned(), "sk-test".to_owned())));
        assert!(env.contains(&("DISABLE_UPDATES".to_owned(), "1".to_owned())));
        assert!(
            !env.iter().any(|(k, _)| k == "TERM"),
            "TERM only on a terminal"
        );
        assert!(
            !env.iter().any(|(k, _)| k == "CLAUDE_CONFIG_DIR"),
            "not given"
        );
        s.terminal = Some(SIZE);
        let env = resolve(&s).unwrap().env;
        assert!(env.contains(&("TERM".to_owned(), "xterm-256color".to_owned())));
    }

    #[test]
    fn a_key_the_row_does_not_list_is_refused_whatever_it_holds() {
        for key in ["SUPERVISOR_TOKEN", "LD_PRELOAD", "PATH ", "home"] {
            let mut s = spec("codex");
            s.env = pairs(&[(key, "x")]);
            let why = resolve(&s).unwrap_err();
            assert!(why.contains("environment rule"), "{key}: {why}");
        }
    }

    #[test]
    fn path_and_text_values_are_checked() {
        for bad in ["relative", "/a/../b", "/a/./b", "/a\0b", ""] {
            let mut s = spec("claude");
            s.env = pairs(&[("HOME", bad)]);
            assert!(resolve(&s).is_err(), "{bad:?}");
        }
        let mut s = spec("claude");
        s.env = pairs(&[("ANTHROPIC_API_KEY", "a\nb")]);
        assert!(resolve(&s).is_err());
        s.env = pairs(&[("HOME", "/x"), ("HOME", "/y")]);
        assert!(resolve(&s).unwrap_err().contains("twice"));
    }

    #[test]
    fn chromium_takes_switches_only_starts_in_root_and_never_on_a_terminal() {
        let mut s = spec("chromium");
        s.args = vec!["--headless".to_owned(), "https://example.com".to_owned()];
        assert!(resolve(&s).unwrap_err().contains("switches only"));
        s.args.truncate(1);
        s.cwd = Some("/data".to_owned());
        assert!(resolve(&s).unwrap_err().contains("starts in /"));
        s.cwd = None;
        s.terminal = Some(SIZE);
        assert!(resolve(&s).unwrap_err().contains("terminal"));
        s.terminal = None;
        assert_eq!(resolve(&s).unwrap().args, vec!["--headless".to_owned()]);
    }

    #[test]
    fn an_agent_starts_in_the_callers_plain_directory() {
        let mut s = spec("codex");
        s.cwd = Some("/data/agent/run".to_owned());
        assert_eq!(resolve(&s).unwrap().cwd, PathBuf::from("/data/agent/run"));
        s.cwd = Some("/data/../etc".to_owned());
        assert!(resolve(&s).is_err());
        s.cwd = None;
        s.args = vec!["x".to_owned(); MAX_ARGS + 1];
        assert!(resolve(&s).is_err());
    }
}
