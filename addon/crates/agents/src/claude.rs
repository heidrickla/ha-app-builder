//! The Claude Code runner (architecture section 10): the unmodified CLI in print mode with
//! stream-json on both sides, one user message per round on the same stdin.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt as _;
use tokio::process::ChildStdin;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::context::RunContext;
use crate::error::{Error, Result};
use crate::event::{AgentEvent, McpStatus, TurnEnd, TurnStatus, Usage, UsageUpdate, summarize};
use crate::session::{
    AgentSession, Next, ProcessSpec, Pump, RunAs, base_env, own_child, path_arg, spawn_process,
    tail_stderr, wind_down,
};

/// How Claude Code is started for one build.
#[derive(Debug, Clone)]
pub struct ClaudeConfig {
    pub binary: PathBuf,
    /// The agent's working directory: the app's workspace.
    pub workspace: PathBuf,
    /// `HOME` of the agent (`/data/agent/home`).
    pub home: PathBuf,
    /// `CLAUDE_CONFIG_DIR` (`/data/agent/claude`), where the CLI keeps its sign-in.
    pub config_dir: PathBuf,
    /// The run's `mcp.json`.
    pub mcp_config: PathBuf,
    /// The skill files directory, added as a readable directory.
    pub skills_dir: PathBuf,
    /// The system prompt addition (`<skills_dir>/claude-code.md`).
    pub system_prompt: PathBuf,
    /// The API key route: `ANTHROPIC_API_KEY` is set to this.
    pub api_key: Option<String>,
    pub model: Option<String>,
    pub run_as: Option<RunAs>,
    pub turn_timeout: Duration,
}

/// The build command line, without the program name.
#[must_use]
pub fn build_args(cfg: &ClaudeConfig) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--verbose",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--restricted",
        "--tools",
        "Read,Write,Edit,Glob,Grep",
        "--disallowedTools",
        "Bash,WebFetch,WebSearch",
        "--permission-mode",
        "manual",
        "--permission-prompt-tool",
        "mcp__builder__approve_write",
        "--mcp-config",
    ]
    .map(str::to_owned)
    .to_vec();
    args.push(path_arg(&cfg.mcp_config));
    args.extend(
        [
            "--strict-mcp-config",
            "--allowedTools",
            "mcp__builder",
            "--append-system-prompt-file",
        ]
        .map(str::to_owned),
    );
    args.push(path_arg(&cfg.system_prompt));
    args.push("--add-dir".into());
    args.push(path_arg(&cfg.skills_dir));
    args.push("--no-session-persistence".into());
    if let Some(model) = &cfg.model {
        args.push("--model".into());
        args.push(model.clone());
    }
    args
}

/// The environment of every Claude Code run: the listed variables and the path to find
/// programs, nothing else.
#[must_use]
pub fn build_env(
    home: &std::path::Path,
    config_dir: &std::path::Path,
    api_key: Option<&str>,
) -> Vec<(String, String)> {
    let mut env = base_env();
    env.extend(
        [
            ("HOME", path_arg(home)),
            ("CLAUDE_CONFIG_DIR", path_arg(config_dir)),
            ("DISABLE_UPDATES", "1".into()),
            ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".into()),
            ("DISABLE_TELEMETRY", "1".into()),
            ("USE_BUILTIN_RIPGREP", "0".into()),
        ]
        .map(|(k, v)| (k.to_owned(), v)),
    );
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        env.push(("ANTHROPIC_API_KEY".into(), key.to_owned()));
    }
    env
}

pub struct ClaudeSession {
    stdin: Option<ChildStdin>,
    pump: Pump,
    kill: Option<oneshot::Sender<()>>,
    owner: JoinHandle<()>,
}

impl ClaudeSession {
    /// Starts Claude Code for this run. The run's `mcp.json` must exist.
    ///
    /// # Errors
    /// The program cannot be started, or the run's events were already taken.
    pub async fn start(cfg: &ClaudeConfig, ctx: &Arc<RunContext>) -> Result<Self> {
        let rx = ctx
            .take_events()
            .ok_or_else(|| Error::Config("the run's event stream was already taken".into()))?;
        // `--add-dir` lets the agent read the skills; the permission prompt agrees.
        ctx.allow_reading(&cfg.skills_dir);
        let mut child = spawn_process(&ProcessSpec {
            program: cfg.binary.clone(),
            args: build_args(cfg),
            env: build_env(&cfg.home, &cfg.config_dir, cfg.api_key.as_deref()),
            cwd: cfg.workspace.clone(),
            run_as: cfg.run_as,
        })
        .await?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or(Error::Closed)?;
        let stderr = child.stderr.take().ok_or(Error::Closed)?;
        let tail = tail_stderr(stderr);
        let line_ctx = ctx.clone();
        let close_ctx = ctx.clone();
        let (owner, kill_tx) = own_child(
            child,
            stdout,
            move |line| {
                for event in parse_line(&line) {
                    line_ctx.emit(event);
                }
            },
            move |code| close_ctx.emit(AgentEvent::Closed { code }),
        );
        Ok(Self {
            stdin,
            pump: Pump::new(rx, cfg.turn_timeout).with_stderr(tail),
            kill: Some(kill_tx),
            owner,
        })
    }
}

#[async_trait]
impl AgentSession for ClaudeSession {
    async fn send_round(&mut self, text: &str) -> Result<()> {
        if self.pump.in_turn() {
            return Err(Error::Protocol("a turn is already running".into()));
        }
        let stdin = self.stdin.as_mut().ok_or(Error::Closed)?;
        let message = json!({
            "type": "user",
            "message": {"role": "user", "content": text},
            "parent_tool_use_id": null,
            "session_id": "default",
        });
        let mut line = message.to_string();
        line.push('\n');
        stdin.write_all(line.as_bytes()).await?;
        stdin.flush().await?;
        self.pump.begin_turn();
        Ok(())
    }

    async fn next_event(&mut self) -> Option<AgentEvent> {
        match self.pump.next().await {
            Next::Event(event) => Some(event),
            Next::End => None,
            Next::TimedOut => {
                self.cancel().await;
                Some(self.pump.timed_out())
            }
        }
    }

    async fn cancel(&mut self) {
        self.pump.mark_cancelled();
        self.stdin = None;
        if let Some(kill) = self.kill.take() {
            let _ = kill.send(());
        }
    }

    async fn close(&mut self) {
        self.stdin = None;
        wind_down(&mut self.owner, &mut self.kill, Duration::from_secs(5)).await;
    }
}

/// Turns one line of Claude Code's stream-json output into events. Lines of other kinds, and
/// text that is not JSON, produce none.
#[must_use]
pub fn parse_line(line: &str) -> Vec<AgentEvent> {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    match value.get("type").and_then(Value::as_str) {
        Some("system") if value.get("subtype").and_then(Value::as_str) == Some("init") => {
            init_events(&value)
        }
        Some("assistant") => content_events(&value, assistant_block),
        Some("user") => content_events(&value, user_block),
        Some("result") => result_events(&value),
        _ => Vec::new(),
    }
}

fn init_events(value: &Value) -> Vec<AgentEvent> {
    let servers: Vec<McpStatus> = value
        .get("mcp_servers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|s| McpStatus {
            name: text_of(s, "name"),
            status: text_of(s, "status"),
        })
        .collect();
    let mut events = vec![AgentEvent::Started {
        session_id: value
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::to_owned),
        model: value
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_owned),
        mcp_servers: servers.clone(),
    }];
    if let Some(builder) = servers.iter().find(|s| s.name == "builder")
        && builder.status != "connected"
    {
        events.push(AgentEvent::Error {
            message: format!("The builder's tools did not connect ({}).", builder.status),
        });
    } else if !servers.iter().any(|s| s.name == "builder") {
        events.push(AgentEvent::Error {
            message: "The builder's tools were not loaded.".into(),
        });
    }
    events
}

fn text_of(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn content_events(value: &Value, block: fn(&Value) -> Option<AgentEvent>) -> Vec<AgentEvent> {
    value
        .pointer("/message/content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(block)
        .collect()
}

fn assistant_block(block: &Value) -> Option<AgentEvent> {
    match block.get("type").and_then(Value::as_str)? {
        "text" => {
            let text = text_of(block, "text");
            (!text.trim().is_empty()).then_some(AgentEvent::Text { text })
        }
        "tool_use" => {
            let name = text_of(block, "name");
            let summary = tool_summary(&name, block.get("input").unwrap_or(&Value::Null));
            Some(AgentEvent::ToolUse {
                id: text_of(block, "id"),
                name,
                summary,
            })
        }
        _ => None,
    }
}

fn user_block(block: &Value) -> Option<AgentEvent> {
    if block.get("type").and_then(Value::as_str)? != "tool_result" {
        return None;
    }
    let content = match block.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    };
    Some(AgentEvent::ToolResult {
        id: text_of(block, "tool_use_id"),
        is_error: block
            .get("is_error")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        summary: summarize(&content, 200),
    })
}

/// A short account of a tool call for the build log.
fn tool_summary(name: &str, input: &Value) -> String {
    let field = |key: &str| input.get(key).and_then(Value::as_str);
    match name {
        "Read" | "Write" | "Edit" => field("file_path").unwrap_or_default().to_owned(),
        "Glob" | "Grep" => field("pattern").unwrap_or_default().to_owned(),
        _ if input.is_null() => String::new(),
        _ => summarize(&input.to_string(), 200),
    }
}

fn result_events(value: &Value) -> Vec<AgentEvent> {
    let number = |v: &Value, key: &str| v.get(key).and_then(Value::as_u64).unwrap_or(0);
    let mut events = Vec::new();
    if let Some(usage) = value.get("usage") {
        let cache_read = number(usage, "cache_read_input_tokens");
        events.push(AgentEvent::Usage(UsageUpdate {
            usage: Usage {
                input_tokens: number(usage, "input_tokens")
                    + number(usage, "cache_creation_input_tokens")
                    + cache_read,
                cached_input_tokens: cache_read,
                output_tokens: number(usage, "output_tokens"),
            },
            cost_usd: value.get("total_cost_usd").and_then(Value::as_f64),
            cumulative: false,
        }));
    }
    let failed = value
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || value.get("subtype").and_then(Value::as_str) != Some("success");
    let text = text_of(value, "result");
    events.push(AgentEvent::TurnEnded(TurnEnd {
        status: if failed {
            TurnStatus::Failed
        } else {
            TurnStatus::Completed
        },
        error: failed.then(|| {
            if text.is_empty() {
                format!("The agent reported {}.", text_of(value, "subtype"))
            } else {
                summarize(&text, 300)
            }
        }),
        text,
        num_turns: value.get("num_turns").and_then(Value::as_u64),
        permission_denials: value
            .get("permission_denials")
            .and_then(Value::as_array)
            .map_or(0, |d| d.len() as u64),
    }));
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ClaudeConfig {
        ClaudeConfig {
            binary: "claude".into(),
            workspace: "/data/work/a/b".into(),
            home: "/data/agent/home".into(),
            config_dir: "/data/agent/claude".into(),
            mcp_config: "/data/agent/run/b/mcp.json".into(),
            skills_dir: "/opt/app-builder/skills".into(),
            system_prompt: "/opt/app-builder/skills/claude-code.md".into(),
            api_key: None,
            model: None,
            run_as: None,
            turn_timeout: Duration::from_mins(15),
        }
    }

    /// The command line of architecture section 10, flag for flag.
    #[test]
    fn the_build_command_line_is_the_documented_one() {
        let args = build_args(&config()).join(" ");
        assert_eq!(
            args,
            "-p --verbose --input-format stream-json --output-format stream-json --restricted \
             --tools Read,Write,Edit,Glob,Grep --disallowedTools Bash,WebFetch,WebSearch \
             --permission-mode manual --permission-prompt-tool mcp__builder__approve_write \
             --mcp-config /data/agent/run/b/mcp.json --strict-mcp-config --allowedTools mcp__builder \
             --append-system-prompt-file /opt/app-builder/skills/claude-code.md \
             --add-dir /opt/app-builder/skills --no-session-persistence"
        );
    }

    /// The orchestrator's requirement: no web tools and no MCP server but the builder's.
    #[test]
    fn web_tools_and_other_mcp_servers_are_shut_out() {
        let args = build_args(&config());
        let after = |flag: &str| {
            let at = args.iter().position(|a| a == flag).expect(flag);
            args[at + 1].clone()
        };
        assert!(args.contains(&"--restricted".to_owned()));
        assert!(args.contains(&"--strict-mcp-config".to_owned()));
        let denied = after("--disallowedTools");
        for tool in ["Bash", "WebFetch", "WebSearch"] {
            assert!(denied.split(',').any(|t| t == tool), "{tool}");
        }
        let available = after("--tools");
        for tool in ["Bash", "WebFetch", "WebSearch"] {
            assert!(!available.split(',').any(|t| t == tool), "{tool}");
        }
        assert_eq!(after("--allowedTools"), "mcp__builder");
        assert_eq!(after("--permission-mode"), "manual");
    }

    /// The warden refuses a start whose environment has a key its row does not list.
    #[test]
    fn every_key_of_the_environment_is_in_the_claude_row() {
        let row = programs::start("claude").unwrap();
        for (key, _) in build_env("/h".as_ref(), "/c".as_ref(), Some("k")) {
            assert!(
                key == "SystemRoot" || row.env.iter().any(|(k, _)| *k == key),
                "the claude row has no {key}"
            );
        }
    }

    #[test]
    fn the_environment_is_the_listed_one() {
        let env = build_env("/h".as_ref(), "/c".as_ref(), None);
        let keys: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
        for key in [
            "HOME",
            "CLAUDE_CONFIG_DIR",
            "DISABLE_UPDATES",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
            "DISABLE_TELEMETRY",
            "USE_BUILTIN_RIPGREP",
        ] {
            assert!(keys.contains(&key), "{key}");
        }
        assert!(!keys.contains(&"ANTHROPIC_API_KEY"));
        assert!(keys.iter().all(|k| matches!(
            *k,
            "PATH"
                | "SystemRoot"
                | "HOME"
                | "CLAUDE_CONFIG_DIR"
                | "DISABLE_UPDATES"
                | "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"
                | "DISABLE_TELEMETRY"
                | "USE_BUILTIN_RIPGREP"
        )));
        let keyed = build_env("/h".as_ref(), "/c".as_ref(), Some("k"));
        assert!(
            keyed
                .iter()
                .any(|(k, v)| k == "ANTHROPIC_API_KEY" && v == "k")
        );
        let empty = build_env("/h".as_ref(), "/c".as_ref(), Some(""));
        assert!(!empty.iter().any(|(k, _)| k == "ANTHROPIC_API_KEY"));
    }

    #[test]
    fn parses_the_init_line() {
        let line = r#"{"type":"system","subtype":"init","session_id":"s1","model":"m","mcp_servers":[{"name":"builder","status":"connected"}],"tools":["Read"]}"#;
        let events = parse_line(line);
        assert_eq!(events.len(), 1);
        assert!(matches!(&events[0], AgentEvent::Started { session_id: Some(s), .. } if s == "s1"));
        let failed = r#"{"type":"system","subtype":"init","mcp_servers":[{"name":"builder","status":"failed"}]}"#;
        assert!(matches!(parse_line(failed)[1], AgentEvent::Error { .. }));
        let none = r#"{"type":"system","subtype":"init","mcp_servers":[]}"#;
        assert!(matches!(parse_line(none)[1], AgentEvent::Error { .. }));
    }

    #[test]
    fn parses_assistant_and_tool_lines() {
        let line = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Writing."},{"type":"tool_use","id":"t1","name":"Write","input":{"file_path":"index.html","content":"x"}},{"type":"thinking","thinking":"hm"}]}}"#;
        let events = parse_line(line);
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[0],
            AgentEvent::Text {
                text: "Writing.".into()
            }
        );
        assert_eq!(
            events[1],
            AgentEvent::ToolUse {
                id: "t1".into(),
                name: "Write".into(),
                summary: "index.html".into()
            }
        );
        let result = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","is_error":true,"content":[{"type":"text","text":"denied   now"}]}]}}"#;
        assert_eq!(
            parse_line(result),
            vec![AgentEvent::ToolResult {
                id: "t1".into(),
                is_error: true,
                summary: "denied now".into()
            }]
        );
    }

    #[test]
    fn parses_the_result_line() {
        let line = r#"{"type":"result","subtype":"success","is_error":false,"num_turns":3,"total_cost_usd":0.5,"usage":{"input_tokens":10,"cache_creation_input_tokens":20,"cache_read_input_tokens":30,"output_tokens":7},"permission_denials":[{"tool_name":"Write"}],"result":"Done."}"#;
        let events = parse_line(line);
        assert_eq!(
            events[0],
            AgentEvent::Usage(UsageUpdate {
                usage: Usage {
                    input_tokens: 60,
                    cached_input_tokens: 30,
                    output_tokens: 7
                },
                cost_usd: Some(0.5),
                cumulative: false,
            })
        );
        let AgentEvent::TurnEnded(end) = &events[1] else {
            panic!("{events:?}")
        };
        assert_eq!(end.status, TurnStatus::Completed);
        assert_eq!((end.num_turns, end.permission_denials), (Some(3), 1));
        assert_eq!(end.text, "Done.");
        let failed = r#"{"type":"result","subtype":"error_max_turns","is_error":true,"result":""}"#;
        let AgentEvent::TurnEnded(end) = parse_line(failed).pop().unwrap() else {
            panic!()
        };
        assert_eq!(end.status, TurnStatus::Failed);
        assert!(end.error.unwrap().contains("error_max_turns"));
    }

    #[test]
    fn other_lines_make_no_events() {
        for line in [
            "",
            "not json",
            r#"{"type":"stream_event"}"#,
            r#"{"type":"rate_limit_event"}"#,
        ] {
            assert!(parse_line(line).is_empty(), "{line}");
        }
    }
}
