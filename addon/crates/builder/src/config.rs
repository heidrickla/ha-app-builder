//! Add-on options, paths and the run mode (architecture section 2).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use agents::RunAs;
use ha::Mode;
use serde_json::Value;
use tracing::level_filters::LevelFilter;

/// The port Supervisor's ingress proxy and a container install both use.
pub const PORT: u16 = 8099;
/// The builder's MCP server for the agent, on loopback.
pub const MCP_PORT: u16 = 8100;
/// The agent's uid and gid: the programs table's (architecture section 2).
pub use programs::AGENT_ID;

/// Everything the server reads from its environment at start.
#[derive(Debug, Clone)]
pub struct Config {
    pub mode: Mode,
    pub data: PathBuf,
    pub library: PathBuf,
    pub skills: PathBuf,
    pub claude_bin: PathBuf,
    pub codex_bin: PathBuf,
    pub listen: SocketAddr,
    pub mcp_addr: SocketAddr,
    /// The builder's own URL in Container mode, the OAuth `client_id`.
    pub public_url: Option<String>,
    /// Set when the builder runs as root, so the agent drops to its own user.
    pub run_as: Option<RunAs>,
    pub log_level: LevelFilter,
    pub axe: Option<PathBuf>,
    /// The add-on options, without Home Assistant's address and token, which are the HA
    /// broker's: the warden's first step writes them to a pipe the builder is given once
    /// (`supervise::options`). Home Assistant restarts the add-on when they change.
    pub options: Arc<Value>,
}

impl Config {
    /// Reads the environment, with the add-on `options` the warden gave.
    #[must_use]
    pub fn from_env(options: Value) -> Self {
        Self::from_sources(|name| std::env::var(name).ok(), options)
    }

    fn from_sources(env: impl Fn(&str) -> Option<String>, options: Value) -> Self {
        let data = PathBuf::from(env("AB_DATA").unwrap_or_else(|| "/data".into()));
        let options = Arc::new(options);
        let option = |key: &str| options.get(key).and_then(Value::as_str).map(str::to_owned);
        let pick = |env_name: &str, key: &str| {
            env(env_name)
                .or_else(|| option(key))
                .filter(|v| !v.trim().is_empty())
        };
        // The warden says which way the broker reaches Home Assistant; the token stays there.
        let mode = if env("AB_HA_MODE").as_deref() == Some("supervisor") {
            Mode::Supervisor
        } else {
            Mode::Container
        };
        let port = env("AB_PORT").and_then(|v| v.parse().ok()).unwrap_or(PORT);
        let mcp_port = env("AB_MCP_PORT")
            .and_then(|v| v.parse().ok())
            .unwrap_or(MCP_PORT);
        let level = option("log_level");
        Self {
            mode,
            options: options.clone(),
            library: PathBuf::from(
                env("AB_LIBRARY").unwrap_or_else(|| "/opt/app-builder/library".into()),
            ),
            skills: PathBuf::from(
                env("AB_SKILLS").unwrap_or_else(|| "/opt/app-builder/skills".into()),
            ),
            claude_bin: PathBuf::from(env("AB_CLAUDE").unwrap_or_else(|| programs::CLAUDE.into())),
            codex_bin: PathBuf::from(env("AB_CODEX").unwrap_or_else(|| programs::CODEX.into())),
            listen: SocketAddr::from(([0, 0, 0, 0], port)),
            mcp_addr: SocketAddr::from(([127, 0, 0, 1], mcp_port)),
            public_url: pick("AB_PUBLIC_URL", "public_url")
                .map(|u| u.trim_end_matches('/').to_owned()),
            run_as: agent_user(),
            log_level: level.as_deref().map_or(LevelFilter::INFO, parse_level),
            axe: env("AB_AXE").map(PathBuf::from),
            data,
        }
    }

    #[must_use]
    pub fn builder_dir(&self) -> PathBuf {
        self.data.join("builder")
    }

    /// The folder that holds the agent's directories: root's.
    #[must_use]
    pub fn agent_dir(&self) -> PathBuf {
        self.data.join("agent")
    }

    #[must_use]
    pub fn agent_home(&self) -> PathBuf {
        self.data.join("agent/home")
    }

    #[must_use]
    pub fn claude_dir(&self) -> PathBuf {
        self.data.join("agent/claude")
    }

    #[must_use]
    pub fn codex_dir(&self) -> PathBuf {
        self.data.join("agent/codex")
    }

    #[must_use]
    pub fn run_dir(&self) -> PathBuf {
        self.data.join("agent/run")
    }

    #[must_use]
    pub fn work_dir(&self) -> PathBuf {
        self.data.join("work")
    }

    /// Where each Chromium run gets its directory.
    #[must_use]
    pub fn chromium_dir(&self) -> PathBuf {
        self.data.join("cache/chromium")
    }

    /// The API key for a provider route, set as an add-on option or in the environment.
    /// It is read where it is used and never kept.
    #[must_use]
    pub fn api_key(&self, which: ApiKey) -> Option<String> {
        let (env_name, option) = match which {
            ApiKey::Anthropic => ("AB_ANTHROPIC_API_KEY", "anthropic_api_key"),
            ApiKey::OpenAi => ("AB_OPENAI_API_KEY", "openai_api_key"),
            ApiKey::Local => ("AB_LOCAL_API_KEY", "local_api_key"),
        };
        std::env::var(env_name)
            .ok()
            .or_else(|| {
                self.options
                    .get(option)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .filter(|key| !key.trim().is_empty())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiKey {
    Anthropic,
    OpenAi,
    Local,
}

/// Maps the add-on's `log_level` list to a tracing filter; unknown values mean `info`.
#[must_use]
pub fn parse_level(name: &str) -> LevelFilter {
    match name {
        "trace" => LevelFilter::TRACE,
        "debug" => LevelFilter::DEBUG,
        "warning" => LevelFilter::WARN,
        "error" => LevelFilter::ERROR,
        _ => LevelFilter::INFO,
    }
}

/// The agent runs as its own user only when the builder is root and can drop to it. Its ids
/// are the programs table's, and whose processes are swept with it is the table's too.
#[must_use]
pub fn agent_user() -> Option<RunAs> {
    rootfs::is_root().then_some(RunAs {
        uid: AGENT_ID,
        gid: AGENT_ID,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chromium_directory_lets_the_browser_pass_but_not_list_or_write() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_string_lossy().into_owned();
        let cfg = Config::from_sources(
            |name| (name == "AB_DATA").then(|| path.clone()),
            Value::Null,
        );
        crate::fsx::prepare_chromium_dir(&cfg).unwrap();
        let mode = std::fs::metadata(cfg.chromium_dir())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o711);
    }

    #[test]
    fn level_names_map() {
        assert_eq!(parse_level("trace"), LevelFilter::TRACE);
        assert_eq!(parse_level("debug"), LevelFilter::DEBUG);
        assert_eq!(parse_level("info"), LevelFilter::INFO);
        assert_eq!(parse_level("warning"), LevelFilter::WARN);
        assert_eq!(parse_level("error"), LevelFilter::ERROR);
        assert_eq!(parse_level("loud"), LevelFilter::INFO);
    }

    #[test]
    fn the_wardens_mode_chooses_the_mode_and_paths_follow_data() {
        let cfg = Config::from_sources(
            |name| match name {
                "AB_HA_MODE" => Some("supervisor".into()),
                "AB_DATA" => Some("/tmp/ab-config-test".into()),
                _ => None,
            },
            serde_json::json!({"log_level": "debug"}),
        );
        assert_eq!(cfg.log_level, LevelFilter::DEBUG);
        assert_eq!(cfg.mode, Mode::Supervisor);
        assert_eq!(
            cfg.builder_dir(),
            PathBuf::from("/tmp/ab-config-test/builder")
        );
        assert_eq!(cfg.listen.port(), PORT);
        let container = Config::from_sources(|_| None, Value::Null);
        assert_eq!(container.mode, Mode::Container);
        assert_eq!(container.library, PathBuf::from("/opt/app-builder/library"));
    }

    /// The options are the warden's alone; an options file in the data directory,
    /// with Home Assistant's token in it, is never read.
    #[test]
    fn the_options_are_the_wardens_and_no_options_file_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let token = "0123456789abcdef0123456789abcdef";
        let file = serde_json::json!({
            "log_level": "error", "public_url": "http://from-the-file:8099", "ha_token": token,
        });
        std::fs::write(
            dir.path().join("options.json"),
            serde_json::to_vec(&file).unwrap(),
        )
        .unwrap();
        let path = dir.path().to_string_lossy().into_owned();
        let given = serde_json::json!({"log_level": "debug"});
        let cfg = Config::from_sources(
            |name| (name == "AB_DATA").then(|| path.clone()),
            given.clone(),
        );
        assert_eq!(*cfg.options, given);
        assert_eq!(cfg.log_level, LevelFilter::DEBUG);
        assert_eq!(cfg.public_url, None);
        assert!(!cfg.options.to_string().contains(token));
    }

    #[test]
    fn urls_lose_a_trailing_slash() {
        let cfg = Config::from_sources(
            |name| match name {
                "AB_PUBLIC_URL" => Some("http://builder.example:8099/".into()),
                _ => None,
            },
            Value::Null,
        );
        assert_eq!(
            cfg.public_url.as_deref(),
            Some("http://builder.example:8099")
        );
    }
}
