//! Every program the add-on launches, in one table. Code that starts a process takes its
//! path from here, and `tests/apparmor.rs` checks that `apparmor.txt` lets each one run.
//! The table also says whose processes a program leaves behind, which is the user that the
//! warden sweeps when the last child ends.
//!
//! [`STARTS`] is the part of it a caller may ask the warden for: one row per program the
//! warden starts at the builder's request, with the lower user it runs as and the rules for
//! its arguments, directory and environment. Its type cannot name root, the builder or a
//! launcher that drops to its user itself.
#![deny(clippy::disallowed_methods)]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

/// The shell the agent's tools run.
pub const SH: &str = "/bin/sh";
pub const CLAUDE: &str = "/usr/local/bin/claude";
pub const CODEX: &str = "/usr/local/bin/codex";
pub const CHROMIUM: &str = "/usr/bin/chromium";
pub const GIT: &str = "/usr/bin/git";
pub const RIPGREP: &str = "/usr/bin/rg";
/// The warden: the first process under Docker's init, the builder's parent and the one process
/// that starts the add-on's children. It also runs as its own sweep helper, terminal helper and
/// place worker.
pub const WARDEN: &str = "/opt/app-builder/ab-warden";
/// The builder, which the warden starts.
pub const BUILDER: &str = "/opt/app-builder/app-builder";
/// The HA broker, which the warden starts: the one process that holds Home Assistant's token.
pub const BROKER: &str = "/opt/app-builder/ab-broker";

/// The uid and gid the agent CLIs run as.
pub const AGENT_ID: u32 = 1001;
/// The uid and gid Chromium runs as.
pub const CHROMIUM_ID: u32 = 1002;
/// The uid and gid the HA broker runs as: the next after the add-on's own three (the agent,
/// Chromium and, from step e, the builder at 1003), so it shares a user with none of them.
pub const BROKER_ID: u32 = 1004;

/// The only keys of the builder's environment: what the warden has of these it passes on, less
/// any value that holds a secret. Home Assistant's token and address are never among them; the
/// HA broker holds those.
pub const BUILDER_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "LANG",
    "LC_ALL",
    "TZ",
    "TMPDIR",
    "RUST_BACKTRACE",
    "XDG_RUNTIME_DIR",
    "DISABLE_UPDATES",
    "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
    "DISABLE_TELEMETRY",
    "USE_BUILTIN_RIPGREP",
    "AB_HA_MODE",
    "AB_DATA",
    "AB_PORT",
    "AB_MCP_PORT",
    "AB_LIBRARY",
    "AB_SKILLS",
    "AB_CLAUDE",
    "AB_CODEX",
    "AB_AXE",
    "AB_CHROMIUM",
    "AB_CHROMIUM_DIR",
    "AB_CHROMIUM_NO_ZYGOTE",
    "AB_PUBLIC_URL",
    "AB_ANTHROPIC_API_KEY",
    "AB_OPENAI_API_KEY",
    "AB_LOCAL_API_KEY",
    "AB_ALLOW_SCRIPT_AGENT",
];

/// The profile that does the starting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spawner {
    /// The builder's requests, which the warden carries out, profile `app_builder`.
    Builder,
    /// The warden on its own account (the builder, its helpers), profile `app_builder`.
    Warden,
    /// An agent CLI, child profile `agent`.
    Agent,
    /// Chromium, child profile `chromium`.
    Chromium,
    /// The HA broker, child profile `broker`.
    Broker,
    /// The builder process, child profile `builder`. Its requests are carried out by the warden.
    BuilderProcess,
}

impl Spawner {
    /// The name of the profile block in `apparmor.txt`.
    #[must_use]
    pub const fn profile(self) -> &'static str {
        match self {
            Self::Builder | Self::Warden => "app_builder",
            Self::Agent => "agent",
            Self::Chromium => "chromium",
            Self::Broker => "broker",
            Self::BuilderProcess => "builder",
        }
    }
}

/// Whose processes a program leaves running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunsAs {
    /// The warden's own user. Nothing is swept for it.
    Root,
    /// The agent user ([`AGENT_ID`]).
    Agent,
    /// The Chromium user ([`CHROMIUM_ID`]).
    Chromium,
    /// The HA broker's user ([`BROKER_ID`]).
    Broker,
}

impl RunsAs {
    /// The uid and gid, or `None` for the warden's own user.
    #[must_use]
    pub const fn id(self) -> Option<u32> {
        match self {
            Self::Root => None,
            Self::Agent => Some(AGENT_ID),
            Self::Chromium => Some(CHROMIUM_ID),
            Self::Broker => Some(BROKER_ID),
        }
    }
}

/// One program the add-on starts, or that a program it starts runs.
#[derive(Debug, Clone, Copy)]
pub struct Program {
    /// The path the code or the agent uses.
    pub path: &'static str,
    /// The file `AppArmor` sees at exec: the target of a symlink, the script rather than the
    /// command it launches.
    pub file: &'static str,
    pub spawner: Spawner,
    /// The child profile the program runs under, when it does not run under the spawner's own.
    pub confined_as: Option<Spawner>,
    /// Whose processes the program leaves behind: the user it runs as. A program with a lower
    /// user is started as that user, and every process of the user is ended when the last
    /// child of it ends.
    pub user: RunsAs,
}

/// The table. A new spawn adds a row here and a rule in `apparmor.txt`; a program the builder
/// asks for also adds a row to [`STARTS`].
pub const SPAWNED: &[Program] = &[
    Program {
        path: CLAUDE,
        file: "/usr/local/bin/claude",
        spawner: Spawner::Builder,
        confined_as: Some(Spawner::Agent),
        user: RunsAs::Agent,
    },
    Program {
        path: CODEX,
        file: "/usr/local/bin/codex",
        spawner: Spawner::Builder,
        confined_as: Some(Spawner::Agent),
        user: RunsAs::Agent,
    },
    Program {
        path: CHROMIUM,
        // /usr/bin/chromium links to chromium-browser, which links to this script (Alpine 3.24);
        // AppArmor matches the file the kernel executes.
        file: "/usr/lib/chromium/chromium-launcher.sh",
        spawner: Spawner::Builder,
        confined_as: Some(Spawner::Chromium),
        user: RunsAs::Chromium,
    },
    Program {
        path: BUILDER,
        file: BUILDER,
        spawner: Spawner::Warden,
        confined_as: Some(Spawner::BuilderProcess),
        user: RunsAs::Root,
    },
    Program {
        path: BROKER,
        file: BROKER,
        spawner: Spawner::Warden,
        confined_as: Some(Spawner::Broker),
        user: RunsAs::Broker,
    },
    // The sweep helper, the terminal helper that a program on a terminal starts through, and
    // the place worker; each becomes a lower user itself.
    Program {
        path: WARDEN,
        file: WARDEN,
        spawner: Spawner::Warden,
        confined_as: None,
        user: RunsAs::Root,
    },
    Program {
        path: GIT,
        file: "/usr/bin/git",
        spawner: Spawner::Agent,
        confined_as: None,
        user: RunsAs::Agent,
    },
    Program {
        path: RIPGREP,
        file: "/usr/bin/rg",
        spawner: Spawner::Agent,
        confined_as: None,
        user: RunsAs::Agent,
    },
    Program {
        path: SH,
        file: "/bin/busybox",
        spawner: Spawner::Agent,
        confined_as: None,
        user: RunsAs::Agent,
    },
];

/// The row of `path` for a program that `spawner` starts.
///
/// # Panics
/// The table has no such row: a program is started that the table does not list.
#[must_use]
pub fn row(path: &str, spawner: Spawner) -> &'static Program {
    SPAWNED
        .iter()
        .find(|p| p.path == path && p.spawner == spawner)
        .unwrap_or_else(|| panic!("{path} is not a row of the programs table for {spawner:?}"))
}

/// A user the warden starts a program as at the builder's request. Root, the builder's own
/// user and the broker's ([`BROKER_ID`]) are not values of this type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lower {
    Agent,
    Chromium,
}

impl Lower {
    #[must_use]
    pub const fn id(self) -> u32 {
        match self {
            Self::Agent => AGENT_ID,
            Self::Chromium => CHROMIUM_ID,
        }
    }

    #[must_use]
    pub const fn runs_as(self) -> RunsAs {
        match self {
            Self::Agent => RunsAs::Agent,
            Self::Chromium => RunsAs::Chromium,
        }
    }
}

/// How the value of one environment key of a start is chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value {
    /// Always this value; a caller's is replaced by it.
    Fixed(&'static str),
    /// This value, for a start on a terminal only.
    OnTerminal(&'static str),
    /// The caller's, when it gives one: an absolute path of plain names.
    Path,
    /// The caller's, when it gives one: one line of printable text, such as a key or a token.
    Text,
}

/// What a start's arguments may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Args {
    /// Any, within the limits on count and size.
    Any,
    /// Switches only: each starts with `--`, so none is taken for a page to open.
    Switches,
}

/// The directory a start begins in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cwd {
    /// The caller's: an absolute path of plain names, entered as the row's user.
    Caller,
    /// `/`; a caller's is refused.
    Root,
}

/// One program the warden starts at the builder's request.
#[derive(Debug, Clone, Copy)]
pub struct Start {
    /// The row's name on the channel.
    pub name: &'static str,
    /// The program, a [`SPAWNED`] row the builder asks for.
    pub program: &'static str,
    pub user: Lower,
    /// The only keys its environment has.
    pub env: &'static [(&'static str, Value)],
    pub args: Args,
    pub cwd: Cwd,
    /// Whether it may be started on a terminal.
    pub terminal: bool,
}

/// The search path of the agent CLIs: their own directory and the system's.
const AGENT_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

/// The caller-visible table: what the builder may ask the warden to start.
pub const STARTS: &[Start] = &[
    Start {
        name: "claude",
        program: CLAUDE,
        user: Lower::Agent,
        env: &[
            ("PATH", Value::Fixed(AGENT_PATH)),
            ("HOME", Value::Path),
            ("CLAUDE_CONFIG_DIR", Value::Path),
            ("DISABLE_UPDATES", Value::Fixed("1")),
            (
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
                Value::Fixed("1"),
            ),
            ("DISABLE_TELEMETRY", Value::Fixed("1")),
            ("USE_BUILTIN_RIPGREP", Value::Fixed("0")),
            ("ANTHROPIC_API_KEY", Value::Text),
            ("TERM", Value::OnTerminal("xterm-256color")),
        ],
        args: Args::Any,
        cwd: Cwd::Caller,
        terminal: true,
    },
    Start {
        name: "codex",
        program: CODEX,
        user: Lower::Agent,
        env: &[
            ("PATH", Value::Fixed(AGENT_PATH)),
            ("HOME", Value::Path),
            ("CODEX_HOME", Value::Path),
            ("TMPDIR", Value::Fixed("/tmp")),
            ("CODEX_APP_SERVER_LOGIN_CLIENT_ID", Value::Text),
            ("AB_MCP_TOKEN", Value::Text),
            ("AB_LOCAL_API_KEY", Value::Text),
            ("TERM", Value::OnTerminal("xterm-256color")),
        ],
        args: Args::Any,
        cwd: Cwd::Caller,
        terminal: true,
    },
    Start {
        name: "chromium",
        program: CHROMIUM,
        user: Lower::Chromium,
        env: &[
            ("PATH", Value::Fixed("/usr/bin:/bin")),
            ("LANG", Value::Fixed("C.UTF-8")),
            ("HOME", Value::Path),
            ("TMPDIR", Value::Path),
        ],
        args: Args::Switches,
        cwd: Cwd::Root,
        terminal: false,
    },
];

/// A kind of place: a directory the warden makes for one lower user under a root-owned parent,
/// given to that user, and worked in only by a worker that runs as the user.
#[derive(Debug, Clone, Copy)]
pub struct PlaceKind {
    /// The kind's name on the channel.
    pub name: &'static str,
    /// The user the place belongs to.
    pub user: Lower,
    /// The parent, below the data directory (`/data`): root's, and closed to every lower user.
    pub parent: &'static str,
    /// The mode of the place itself.
    pub mode: u32,
    /// How each place's name starts; the rest is random hex.
    pub prefix: &'static str,
}

/// The places the builder may ask the warden for.
pub const PLACES: &[PlaceKind] = &[
    PlaceKind {
        name: "workspace",
        user: Lower::Agent,
        parent: "work",
        mode: 0o755,
        prefix: "w-",
    },
    PlaceKind {
        name: "qualify",
        user: Lower::Agent,
        parent: "cache/qualify",
        mode: 0o755,
        prefix: "q-",
    },
    PlaceKind {
        name: "browser",
        user: Lower::Chromium,
        parent: "cache/chromium",
        mode: 0o700,
        prefix: "r-",
    },
];

/// The kind of place named `name`.
#[must_use]
pub fn place(name: &str) -> Option<&'static PlaceKind> {
    PLACES.iter().find(|p| p.name == name)
}

/// The row named `name`.
#[must_use]
pub fn start(name: &str) -> Option<&'static Start> {
    STARTS.iter().find(|s| s.name == name)
}

/// The row whose program is `path`: the one a caller asks for when it starts that program.
#[must_use]
pub fn start_of(path: &str) -> Option<&'static Start> {
    STARTS.iter().find(|s| s.program == path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_the_agent_or_chromium_profile_confines_leaves_that_users_processes() {
        for p in SPAWNED {
            let expected = match (p.spawner, p.confined_as) {
                (Spawner::Agent, _) | (_, Some(Spawner::Agent)) => Some(RunsAs::Agent),
                (Spawner::Chromium, _) | (_, Some(Spawner::Chromium)) => Some(RunsAs::Chromium),
                _ => None,
            };
            if let Some(expected) = expected {
                assert_eq!(p.user, expected, "{} ({:?})", p.path, p.spawner);
            }
        }
    }

    #[test]
    fn the_lower_users_are_not_root_and_not_each_other() {
        assert_eq!(RunsAs::Root.id(), None);
        assert_eq!(RunsAs::Agent.id(), Some(AGENT_ID));
        assert_eq!(RunsAs::Chromium.id(), Some(CHROMIUM_ID));
        assert_eq!(RunsAs::Broker.id(), Some(BROKER_ID));
        assert_ne!(AGENT_ID, CHROMIUM_ID);
        // The broker shares a user with none of the add-on's others, the builder's 1003 among them.
        for other in [AGENT_ID, CHROMIUM_ID, 1003] {
            assert_ne!(BROKER_ID, other);
        }
        const { assert!(AGENT_ID > 0 && CHROMIUM_ID > 0 && BROKER_ID > 0) };
        for lower in [Lower::Agent, Lower::Chromium] {
            assert_eq!(lower.runs_as().id(), Some(lower.id()));
        }
    }

    #[test]
    fn every_row_is_found_by_its_path_and_spawner() {
        for p in SPAWNED {
            let found = row(p.path, p.spawner);
            assert_eq!(found.file, p.file);
        }
    }

    #[test]
    fn each_place_kind_is_found_by_name_and_has_a_plain_parent_and_prefix() {
        for kind in PLACES {
            assert_eq!(place(kind.name).map(|k| k.prefix), Some(kind.prefix));
            assert!(!kind.parent.starts_with('/') && !kind.parent.contains(".."));
            assert!(!kind.prefix.contains('/') && !kind.prefix.is_empty());
            assert_eq!(kind.mode & 0o022, 0, "{} is writable by others", kind.name);
        }
        assert!(place("root").is_none());
    }

    /// The caller-visible table and the programs table say the same: each start is a program
    /// the builder asks for, with that row's user, and each such program has one start.
    #[test]
    fn the_starts_are_the_builders_rows_of_the_table_with_their_users() {
        let asked: Vec<&Program> = SPAWNED
            .iter()
            .filter(|p| p.spawner == Spawner::Builder)
            .collect();
        assert_eq!(asked.len(), STARTS.len());
        for program in asked {
            let found = start_of(program.path)
                .unwrap_or_else(|| panic!("{} has no row in STARTS", program.path));
            assert_eq!(found.user.runs_as(), program.user, "{}", program.path);
            assert_eq!(start(found.name).map(|s| s.program), Some(program.path));
        }
        for s in STARTS {
            let mut keys: Vec<&str> = s.env.iter().map(|(k, _)| *k).collect();
            keys.sort_unstable();
            keys.dedup();
            assert_eq!(keys.len(), s.env.len(), "{} lists a key twice", s.name);
        }
    }
}
