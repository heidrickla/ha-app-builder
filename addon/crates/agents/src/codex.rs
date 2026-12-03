//! The Codex runner (architecture section 10): the unmodified `codex app-server` over
//! stdio, with the shell, web search and every tool but the builder's turned off by
//! configuration overrides.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::adapter::Adapter;
use crate::approval::WriteRequest;
use crate::context::RunContext;
use crate::error::{Error, Result};
use crate::event::{AgentEvent, TurnEnd, TurnStatus, Usage, UsageUpdate, summarize};
use crate::mcp::RunAccess;
use crate::rpc::{Incoming, Rpc};
use crate::session::{
    AgentSession, Next, ProcessSpec, Pump, RunAs, StderrTail, base_env, own_child, path_arg,
    spawn_process, tail_stderr, wind_down,
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// A person's own model server, reached through Codex's `responses` provider.
#[derive(Debug, Clone)]
pub struct LocalModel {
    /// The base URL, ending in `/v1`.
    pub base_url: String,
    pub model: String,
    /// The context window the qualification confirmed.
    pub context_window: u64,
    pub api_key: Option<String>,
}

#[derive(Debug, Clone)]
pub enum CodexRoute {
    /// The person's `ChatGPT` sign-in, kept by Codex in `$CODEX_HOME/auth.json`.
    ChatGpt,
    /// An `OpenAI` API key, passed to Codex in its login request and not stored.
    ApiKey(String),
    Local(LocalModel),
}

#[derive(Debug, Clone)]
pub struct CodexConfig {
    pub binary: PathBuf,
    pub workspace: PathBuf,
    /// `HOME` of the agent.
    pub home: PathBuf,
    /// `CODEX_HOME`, where Codex keeps its sign-in.
    pub codex_home: PathBuf,
    /// Where the builder writes what Codex reads as configuration (the model catalog): a
    /// directory the agent's user cannot create entries in.
    pub run_dir: PathBuf,
    pub route: CodexRoute,
    /// A registered Sign in with `ChatGPT` client id; empty means Codex's own device-code sign-in.
    pub client_id: String,
    /// The builder server for a build run; `None` for sign-in sessions and sign-in tests.
    pub mcp: Option<RunAccess>,
    /// The skill text given to the agent as developer instructions.
    pub instructions: String,
    pub model: Option<String>,
    pub app_version: String,
    pub run_as: Option<RunAs>,
    pub turn_timeout: Duration,
}

const OFF_FEATURES: &[&str] = &[
    "shell_tool",
    "unified_exec",
    "multi_agent",
    "browser_use",
    "computer_use",
    "image_generation",
    "apps",
    "plugins",
    "memories",
    "hooks",
];

/// What the builder keeps in `CODEX_HOME/config.toml`. Codex reads that file for keys such as
/// `notify` and `mcp_servers` that start programs, so the agent must not be able to write it.
pub const HOME_CONFIG: &str =
    "# Written by the App Builder. The agent user cannot change this file.\n";

/// Locks `CODEX_HOME` so the agent keeps its sign-in and sessions there but cannot change
/// `config.toml`: the file is root's and read-only, and the directory is root's with group access
/// and the sticky bit, so the agent cannot unlink or rename a file it does not own either.
///
/// `home` is the open directory. It stays root's, mode 0700, while root works in it, and is
/// given its group and mode last, so the agent never owns it and never sees it half done.
/// Run as root with the agent's user; elsewhere (development) only the file is written.
///
/// # Errors
/// The directory or file cannot be created or changed.
pub fn protect_home(home: &rootfs::Tree, agent: Option<RunAs>) -> std::io::Result<()> {
    // Replaced by rename, never opened by name; a directory or link the agent left at the name
    // is removed, not followed.
    home.write(
        Path::new("config.toml"),
        HOME_CONFIG.as_bytes(),
        rootfs::WriteOpts::new(0o444).replacing_dirs(),
    )?;
    if let Some(agent) = agent {
        home.chown_self(0, agent.gid)?;
        home.set_mode_self(0o1770)?;
    }
    Ok(())
}

/// A string as a TOML basic string.
pub(crate) fn toml_str(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The `-c key=value` overrides of section 10, as `key=value` strings.
#[must_use]
pub fn config_overrides(cfg: &CodexConfig) -> Vec<String> {
    let mut o: Vec<String> = OFF_FEATURES
        .iter()
        .map(|f| format!("features.{f}=false"))
        .collect();
    o.push("web_search=\"disabled\"".into());
    o.push("check_for_update_on_startup=false".into());
    // `approval_policy = "untrusted"` is refused in config since Codex 0.164.0; the thread asks
    // for it instead (`approvalPolicy` in `thread/start`), which is still accepted.
    // No program runs when a turn ends, and no model approves in the person's place.
    o.push("notify=[]".into());
    o.push("approvals_reviewer=\"user\"".into());
    let store = if matches!(cfg.route, CodexRoute::ChatGpt) {
        "file"
    } else {
        "ephemeral"
    };
    o.push(format!("cli_auth_credentials_store={}", toml_str(store)));
    if let Some(mcp) = &cfg.mcp {
        o.push(format!("mcp_servers.builder.url={}", toml_str(&mcp.url)));
        o.push("mcp_servers.builder.bearer_token_env_var=\"AB_MCP_TOKEN\"".into());
        o.push("mcp_servers.builder.default_tools_approval_mode=\"approve\"".into());
        o.push("mcp_servers.builder.required=true".into());
    }
    if let CodexRoute::Local(local) = &cfg.route {
        o.push("model_provider=\"local\"".into());
        o.push("model_providers.local.name=\"Local model\"".into());
        o.push(format!(
            "model_providers.local.base_url={}",
            toml_str(&local.base_url)
        ));
        o.push("model_providers.local.wire_api=\"responses\"".into());
        if local.api_key.as_deref().is_some_and(|k| !k.is_empty()) {
            o.push("model_providers.local.env_key=\"AB_LOCAL_API_KEY\"".into());
        }
        o.push(format!("model={}", toml_str(&local.model)));
        o.push(format!("model_context_window={}", local.context_window));
    }
    o
}

/// The whole command line, without the program name.
#[must_use]
pub fn build_args(cfg: &CodexConfig) -> Vec<String> {
    let mut args: Vec<String> = ["app-server", "--listen", "stdio://", "--strict-config"]
        .map(str::to_owned)
        .to_vec();
    for item in config_overrides(cfg) {
        args.push("-c".into());
        args.push(item);
    }
    args
}

/// The environment of the app-server: the listed variables and the path, nothing else.
#[must_use]
pub fn build_env(cfg: &CodexConfig) -> Vec<(String, String)> {
    let mut env = base_env();
    env.push(("HOME".into(), path_arg(&cfg.home)));
    env.push(("CODEX_HOME".into(), path_arg(&cfg.codex_home)));
    // SQLite puts its temporary files in /var/tmp unless told, and the agent profile refuses it.
    env.push(("TMPDIR".into(), "/tmp".into()));
    if !cfg.client_id.is_empty() {
        env.push((
            "CODEX_APP_SERVER_LOGIN_CLIENT_ID".into(),
            cfg.client_id.clone(),
        ));
    }
    if let Some(mcp) = &cfg.mcp {
        env.push(("AB_MCP_TOKEN".into(), mcp.token.clone()));
    }
    if let CodexRoute::Local(LocalModel {
        api_key: Some(key), ..
    }) = &cfg.route
        && !key.is_empty()
    {
        env.push(("AB_LOCAL_API_KEY".into(), key.clone()));
    }
    env
}

pub(crate) fn process_spec(cfg: &CodexConfig) -> ProcessSpec {
    ProcessSpec {
        program: cfg.binary.clone(),
        args: build_args(cfg),
        env: build_env(cfg),
        cwd: cfg.workspace.clone(),
        run_as: cfg.run_as,
    }
}

/// `initialize`, then the `initialized` notification.
pub(crate) async fn handshake(rpc: &Rpc, version: &str) -> Result<()> {
    rpc.request(
        "initialize",
        json!({"clientInfo": {"name": "app_builder", "title": "App Builder", "version": version}}),
        REQUEST_TIMEOUT,
    )
    .await?;
    rpc.notify("initialized", None).await
}

#[derive(Default)]
struct State {
    /// File changes by item id, from `item/started`, for the approval request that follows.
    changes: HashMap<String, Vec<Change>>,
    turn_id: Option<String>,
    last_text: String,
}

#[derive(Debug, Clone)]
struct Change {
    path: String,
    moved_to: Option<String>,
    delete: bool,
    size: Option<u64>,
}

pub struct CodexSession {
    rpc: Arc<Rpc>,
    thread_id: String,
    state: Arc<Mutex<State>>,
    pump: Pump,
    kill: Option<oneshot::Sender<()>>,
    owner: JoinHandle<()>,
    /// The local route's Responses adapter, which Codex reaches instead of the model server. It
    /// is the session's: it stops when the session closes or is dropped.
    adapter: Option<Adapter>,
}

impl CodexSession {
    /// A turn that did not complete names what the local model's calls were, so a person can
    /// tell a model stuck on one tool from a slow one.
    fn with_trail(&self, event: AgentEvent) -> AgentEvent {
        match (event, &self.adapter) {
            (AgentEvent::TurnEnded(mut end), Some(adapter))
                if matches!(end.status, TurnStatus::TimedOut | TurnStatus::Failed) =>
            {
                let trail = adapter.trail().sentence();
                end.error = Some(match end.error.take() {
                    Some(error) => format!("{error} {trail}"),
                    None => trail,
                });
                AgentEvent::TurnEnded(end)
            }
            (event, _) => event,
        }
    }

    /// Starts the app-server, checks the sign-in for the route, and opens a thread.
    ///
    /// # Errors
    /// The program cannot start, Codex is not signed in on the `ChatGPT` route, or it refuses
    /// a request.
    pub async fn start(cfg: &CodexConfig, ctx: &Arc<RunContext>) -> Result<Self> {
        let rx = ctx
            .take_events()
            .ok_or_else(|| Error::Config("the run's event stream was already taken".into()))?;
        let mut cfg = cfg.clone();
        let adapter = match &mut cfg.route {
            CodexRoute::Local(local) => {
                let adapter = Adapter::start(&local.base_url).await?;
                local.base_url = adapter.base_url();
                Some(adapter)
            }
            CodexRoute::ChatGpt | CodexRoute::ApiKey(_) => None,
        };
        let cfg = &cfg;
        let mut child = spawn_process(&crate::features::limited_spec(cfg).await?).await?;
        let stdin = child.stdin.take().ok_or(Error::Closed)?;
        let stdout = child.stdout.take().ok_or(Error::Closed)?;
        let tail: StderrTail = tail_stderr(child.stderr.take().ok_or(Error::Closed)?);
        let rpc = Rpc::new(stdin);
        let state = Arc::new(Mutex::new(State::default()));

        let handler = Handler {
            rpc: rpc.clone(),
            ctx: ctx.clone(),
            state: state.clone(),
        };
        let line_rpc = rpc.clone();
        let close_rpc = rpc.clone();
        let close_ctx = ctx.clone();
        let (owner, kill) = own_child(
            child,
            stdout,
            move |line| {
                if let Some(incoming) = line_rpc.dispatch(&line) {
                    handler.handle(incoming);
                }
            },
            move |code| {
                close_rpc.fail_pending();
                close_ctx.emit(AgentEvent::Closed { code });
            },
        );
        let mut session = Self {
            rpc,
            thread_id: String::new(),
            state,
            pump: Pump::new(rx, cfg.turn_timeout).with_stderr(tail),
            kill: Some(kill),
            owner,
            adapter,
        };
        if let Err(error) = session.open_thread(cfg).await {
            session.close().await;
            return Err(error);
        }
        ctx.emit(AgentEvent::Started {
            session_id: Some(session.thread_id.clone()),
            model: cfg.model.clone(),
            mcp_servers: Vec::new(),
        });
        Ok(session)
    }

    async fn open_thread(&mut self, cfg: &CodexConfig) -> Result<()> {
        handshake(&self.rpc, &cfg.app_version).await?;
        let account = self
            .rpc
            .request("account/read", json!({}), REQUEST_TIMEOUT)
            .await?;
        match &cfg.route {
            CodexRoute::ApiKey(key) => {
                self.rpc
                    .request(
                        "account/login/start",
                        json!({"type": "apiKey", "apiKey": key}),
                        REQUEST_TIMEOUT,
                    )
                    .await?;
            }
            CodexRoute::ChatGpt => {
                if account.get("account").is_none_or(Value::is_null) {
                    return Err(Error::Unavailable("Codex is not signed in.".into()));
                }
            }
            CodexRoute::Local(_) => {}
        }
        let mut params = json!({
            "cwd": path_arg(&cfg.workspace),
            "approvalPolicy": "untrusted",
            "developerInstructions": cfg.instructions,
            "ephemeral": true,
        });
        if let Some(model) = &cfg.model {
            params["model"] = json!(model);
        }
        if matches!(cfg.route, CodexRoute::Local(_)) {
            params["modelProvider"] = json!("local");
        }
        let thread = self
            .rpc
            .request("thread/start", params, REQUEST_TIMEOUT)
            .await?;
        thread
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Protocol("thread/start returned no thread id".into()))?
            .clone_into(&mut self.thread_id);
        Ok(())
    }

    #[must_use]
    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn turn_id(&self) -> Option<String> {
        self.state().turn_id.clone()
    }
}

#[async_trait]
impl AgentSession for CodexSession {
    async fn send_round(&mut self, text: &str) -> Result<()> {
        if self.pump.in_turn() {
            return Err(Error::Protocol("a turn is already running".into()));
        }
        {
            let mut state = self.state();
            state.turn_id = None;
            state.last_text.clear();
        }
        self.pump.begin_turn();
        let result = self
            .rpc
            .request(
                "turn/start",
                json!({
                    "threadId": self.thread_id,
                    "input": [{"type": "text", "text": text}],
                    "sandboxPolicy": {"type": "externalSandbox", "networkAccess": "restricted"},
                }),
                REQUEST_TIMEOUT,
            )
            .await;
        match result {
            Ok(started) => {
                if let Some(id) = started.pointer("/turn/id").and_then(Value::as_str) {
                    self.state().turn_id = Some(id.to_owned());
                }
                Ok(())
            }
            Err(error) => {
                self.pump.timed_out();
                Err(error)
            }
        }
    }

    async fn next_event(&mut self) -> Option<AgentEvent> {
        let event = match self.pump.next().await {
            Next::Event(event) => event,
            Next::End => return None,
            Next::TimedOut => {
                self.cancel().await;
                self.pump.timed_out()
            }
        };
        Some(self.with_trail(event))
    }

    async fn cancel(&mut self) {
        self.pump.mark_cancelled();
        if let Some(turn_id) = self.turn_id() {
            let _ = self
                .rpc
                .request(
                    "turn/interrupt",
                    json!({"threadId": self.thread_id, "turnId": turn_id}),
                    Duration::from_secs(5),
                )
                .await;
        }
    }

    async fn close(&mut self) {
        self.rpc.close_input().await;
        wind_down(&mut self.owner, &mut self.kill, Duration::from_secs(5)).await;
        if let Some(adapter) = self.adapter.take() {
            adapter.shutdown().await;
        }
    }
}

/// Reads the app-server's notifications and answers its requests.
#[derive(Clone)]
struct Handler {
    rpc: Arc<Rpc>,
    ctx: Arc<RunContext>,
    state: Arc<Mutex<State>>,
}

impl Handler {
    fn handle(&self, incoming: Incoming) {
        match incoming {
            Incoming::Notification { method, params } => self.notification(&method, &params),
            Incoming::Request { id, method, params } => {
                let handler = self.clone();
                let rpc = self.rpc.clone();
                tokio::spawn(async move {
                    // The write approval looks at the workspace, so it runs off the executor.
                    let result =
                        rootfs::blocking::run(move || handler.server_request(&method, &params))
                            .await
                            .unwrap_or(None);
                    let _ = match result {
                        Some(result) => rpc.respond(&id, result).await,
                        None => rpc.respond_error(&id, -32601, "method not supported").await,
                    };
                });
            }
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn notification(&self, method: &str, params: &Value) {
        match method {
            "turn/started" => {
                self.state().turn_id = params
                    .pointer("/turn/id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
            "item/started" => self.item_started(params.get("item").unwrap_or(&Value::Null)),
            "item/completed" => self.item_completed(params.get("item").unwrap_or(&Value::Null)),
            "thread/tokenUsage/updated" => {
                if let Some(total) = params.pointer("/tokenUsage/total") {
                    let n = |key: &str| total.get(key).and_then(Value::as_u64).unwrap_or(0);
                    self.ctx.emit(AgentEvent::Usage(UsageUpdate {
                        usage: Usage {
                            input_tokens: n("inputTokens"),
                            cached_input_tokens: n("cachedInputTokens"),
                            output_tokens: n("outputTokens"),
                        },
                        cost_usd: None,
                        cumulative: true,
                    }));
                }
            }
            "error" => {
                let message = params
                    .pointer("/error/message")
                    .or_else(|| params.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("Codex reported an error.");
                self.ctx.emit(AgentEvent::Error {
                    message: summarize(message, 300),
                });
            }
            "turn/completed" => self.turn_completed(params),
            _ => {}
        }
    }

    fn item_started(&self, item: &Value) {
        let id = text(item, "id");
        match item.get("type").and_then(Value::as_str) {
            Some("fileChange") => {
                let changes = changes_of(item);
                let summary = changes
                    .iter()
                    .map(|c| c.path.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                self.state().changes.insert(id.clone(), changes);
                self.ctx.emit(AgentEvent::ToolUse {
                    id,
                    name: "fileChange".into(),
                    summary,
                });
            }
            Some("mcpToolCall") => {
                let summary = summarize(
                    &item
                        .get("arguments")
                        .map(Value::to_string)
                        .unwrap_or_default(),
                    200,
                );
                self.ctx.emit(AgentEvent::ToolUse {
                    id,
                    name: text(item, "tool"),
                    summary,
                });
            }
            Some("commandExecution") => {
                self.ctx.emit(AgentEvent::ToolUse {
                    id,
                    name: "commandExecution".into(),
                    summary: summarize(&text(item, "command"), 200),
                });
            }
            _ => {}
        }
    }

    fn item_completed(&self, item: &Value) {
        let id = text(item, "id");
        let status = text(item, "status");
        let failed = matches!(status.as_str(), "failed" | "declined");
        match item.get("type").and_then(Value::as_str) {
            Some("agentMessage") => {
                let message = text(item, "text");
                if !message.trim().is_empty() {
                    self.state().last_text.clone_from(&message);
                    self.ctx.emit(AgentEvent::Text { text: message });
                }
            }
            Some("fileChange" | "mcpToolCall" | "commandExecution") => {
                self.ctx.emit(AgentEvent::ToolResult {
                    id,
                    is_error: failed,
                    summary: status,
                });
            }
            _ => {}
        }
    }

    fn turn_completed(&self, params: &Value) {
        let status = match params.pointer("/turn/status").and_then(Value::as_str) {
            Some("completed") => TurnStatus::Completed,
            Some("interrupted") => TurnStatus::Interrupted,
            _ => TurnStatus::Failed,
        };
        let error = params
            .pointer("/turn/error/message")
            .and_then(Value::as_str)
            .map(|m| summarize(m, 300));
        let text = self.state().last_text.clone();
        self.ctx.emit(AgentEvent::TurnEnded(TurnEnd {
            status,
            error: error
                .or_else(|| (status == TurnStatus::Failed).then(|| "The turn failed.".into())),
            text,
            num_turns: None,
            permission_denials: 0,
        }));
    }

    /// The reply to a server request, or `None` when the method is not one we answer.
    fn server_request(&self, method: &str, params: &Value) -> Option<Value> {
        match method {
            "item/fileChange/requestApproval" => {
                let item_id = text(params, "itemId");
                let changes = self.state().changes.get(&item_id).cloned();
                let accept = changes.is_some_and(|changes| self.all_allowed(&changes));
                Some(json!({"decision": if accept { "accept" } else { "decline" }}))
            }
            "item/commandExecution/requestApproval" => Some(json!({"decision": "decline"})),
            "item/permissions/requestApproval" => Some(json!({"permissions": {}, "scope": "turn"})),
            "item/tool/requestUserInput" => Some(json!({"answers": {}})),
            "mcpServer/elicitation/request" => Some(json!({"action": "decline"})),
            _ => None,
        }
    }

    /// Every path of the item goes through the write approval; one denial declines the item.
    fn all_allowed(&self, changes: &[Change]) -> bool {
        let mut allowed = !changes.is_empty();
        for change in changes {
            let paths = std::iter::once(change.path.as_str()).chain(change.moved_to.as_deref());
            for path in paths {
                let decision = self.ctx.decide_write(&WriteRequest {
                    tool: "fileChange",
                    use_id: None,
                    path: Path::new(path),
                    new_size: change.size,
                    delete: change.delete,
                });
                allowed &= decision.allowed;
            }
        }
        allowed
    }
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn changes_of(item: &Value) -> Vec<Change> {
    item.get("changes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|c| {
            let kind = c
                .pointer("/kind/type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            Change {
                path: text(c, "path"),
                moved_to: c
                    .pointer("/kind/move_path")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                delete: kind == "delete",
                // An added file's diff is its content.
                size: (kind == "add")
                    .then(|| c.get("diff").and_then(Value::as_str).map_or(0, str::len) as u64),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> CodexConfig {
        CodexConfig {
            binary: "codex".into(),
            workspace: "/data/work/a/b".into(),
            home: "/data/agent/home".into(),
            codex_home: "/data/agent/codex".into(),
            run_dir: "/data/agent/run".into(),
            route: CodexRoute::ChatGpt,
            client_id: String::new(),
            mcp: Some(RunAccess {
                token: "s3cr3t-value".into(),
                url: "http://127.0.0.1:8100/mcp".into(),
            }),
            instructions: "skill".into(),
            model: None,
            app_version: "0.1.0".into(),
            run_as: None,
            turn_timeout: Duration::from_mins(15),
        }
    }

    /// Section 10's overrides: shell off, web search off, only the builder MCP server.
    #[test]
    fn the_overrides_turn_the_shell_and_the_web_off() {
        let o = config_overrides(&config());
        for expected in [
            "features.shell_tool=false",
            "features.unified_exec=false",
            "features.multi_agent=false",
            "features.browser_use=false",
            "features.computer_use=false",
            "features.image_generation=false",
            "features.apps=false",
            "features.plugins=false",
            "features.memories=false",
            "features.hooks=false",
            "web_search=\"disabled\"",
            "check_for_update_on_startup=false",
            "cli_auth_credentials_store=\"file\"",
            "mcp_servers.builder.url=\"http://127.0.0.1:8100/mcp\"",
            "mcp_servers.builder.bearer_token_env_var=\"AB_MCP_TOKEN\"",
            "mcp_servers.builder.default_tools_approval_mode=\"approve\"",
            "mcp_servers.builder.required=true",
        ] {
            assert!(o.iter().any(|x| x == expected), "{expected}");
        }
        let servers: std::collections::BTreeSet<&str> = o
            .iter()
            .filter_map(|x| x.strip_prefix("mcp_servers."))
            .filter_map(|x| x.split('.').next())
            .collect();
        assert_eq!(servers.into_iter().collect::<Vec<_>>(), ["builder"]);
        assert!(!o.iter().any(|x| x.starts_with("model_provider")));
        assert!(
            !o.iter().any(|x| x.starts_with("approval_policy")),
            "Codex 0.164.0 refuses approval_policy = \"untrusted\" in configuration"
        );
    }

    #[test]
    fn no_program_runs_after_a_turn_and_no_model_approves() {
        // Checked in codex-rs 0.164.0: `config/src/config_toml.rs` has `notify` (the program
        // that runs when a turn ends) at line 247 and `approvals_reviewer` at line 200.
        let o = config_overrides(&config());
        for expected in ["notify=[]", "approvals_reviewer=\"user\""] {
            assert!(o.iter().any(|x| x == expected), "{expected}");
        }
    }

    #[test]
    fn the_command_line_runs_the_app_server_over_stdio() {
        let args = build_args(&config());
        assert_eq!(
            &args[..4],
            ["app-server", "--listen", "stdio://", "--strict-config"]
        );
        assert_eq!(
            args.iter().filter(|a| *a == "-c").count(),
            config_overrides(&config()).len()
        );
    }

    #[test]
    fn the_token_travels_in_the_environment_not_the_command_line() {
        let cfg = config();
        assert!(!build_args(&cfg).iter().any(|a| a.contains("s3cr3t-value")));
        assert!(
            build_env(&cfg)
                .iter()
                .any(|(k, v)| k == "AB_MCP_TOKEN" && v == "s3cr3t-value")
        );
    }

    /// The warden refuses a start whose environment has a key its row does not list: 0.1.8
    /// sent `TMPDIR` without one, and Codex did not start on a Supervisor install.
    #[test]
    fn every_key_of_the_environment_is_in_the_codex_row() {
        let mut cfg = config();
        cfg.client_id = "client-123".into();
        cfg.route = CodexRoute::Local(LocalModel {
            base_url: "http://10.0.0.5:11434/v1".into(),
            model: "qwen3-coder:30b".into(),
            context_window: 65_536,
            api_key: Some("k".into()),
        });
        let row = programs::start("codex").unwrap();
        for (key, _) in build_env(&cfg) {
            assert!(
                key == "SystemRoot" || row.env.iter().any(|(k, _)| *k == key),
                "the codex row has no {key}"
            );
        }
    }

    #[test]
    fn temporary_files_go_where_the_agent_profile_lets_codex_write() {
        assert!(
            build_env(&config())
                .iter()
                .any(|(k, v)| k == "TMPDIR" && v == "/tmp")
        );
    }

    #[test]
    fn the_login_client_id_is_set_only_when_given() {
        let mut cfg = config();
        assert!(
            !build_env(&cfg)
                .iter()
                .any(|(k, _)| k == "CODEX_APP_SERVER_LOGIN_CLIENT_ID")
        );
        cfg.client_id = "client-123".into();
        assert!(
            build_env(&cfg)
                .iter()
                .any(|(k, v)| k == "CODEX_APP_SERVER_LOGIN_CLIENT_ID" && v == "client-123")
        );
    }

    #[test]
    fn sign_in_sessions_carry_no_builder_server() {
        let mut cfg = config();
        cfg.mcp = None;
        assert!(
            !config_overrides(&cfg)
                .iter()
                .any(|x| x.starts_with("mcp_servers."))
        );
        assert!(!build_env(&cfg).iter().any(|(k, _)| k == "AB_MCP_TOKEN"));
    }

    #[test]
    fn the_api_key_route_does_not_store_the_sign_in() {
        let mut cfg = config();
        cfg.route = CodexRoute::ApiKey("k".into());
        assert!(
            config_overrides(&cfg).contains(&"cli_auth_credentials_store=\"ephemeral\"".to_owned())
        );
        assert!(
            !build_env(&cfg).iter().any(|(_, v)| v == "k"),
            "the key goes in the login request"
        );
    }

    #[test]
    fn the_local_route_names_the_responses_provider() {
        let mut cfg = config();
        cfg.route = CodexRoute::Local(LocalModel {
            base_url: "http://10.0.0.5:11434/v1".into(),
            model: "qwen3-coder:30b".into(),
            context_window: 65_536,
            api_key: Some("secret".into()),
        });
        let o = config_overrides(&cfg);
        for expected in [
            "model_provider=\"local\"",
            "model_providers.local.name=\"Local model\"",
            "model_providers.local.base_url=\"http://10.0.0.5:11434/v1\"",
            "model_providers.local.wire_api=\"responses\"",
            "model_providers.local.env_key=\"AB_LOCAL_API_KEY\"",
            "model=\"qwen3-coder:30b\"",
            "model_context_window=65536",
        ] {
            assert!(o.contains(&expected.to_owned()), "{expected}");
        }
        assert!(
            build_env(&cfg)
                .iter()
                .any(|(k, v)| k == "AB_LOCAL_API_KEY" && v == "secret")
        );
        assert!(!o.iter().any(|x| x.contains("secret")));
        if let CodexRoute::Local(l) = &mut cfg.route {
            l.api_key = None;
        }
        assert!(!config_overrides(&cfg).iter().any(|x| x.contains("env_key")));
    }

    #[test]
    fn toml_strings_are_escaped() {
        assert_eq!(toml_str("a\"b\\c"), "\"a\\\"b\\\\c\"");
    }
}
