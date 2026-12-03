//! The scripted agent: a provider named `script` for tests, the live pass and CI. It is given a
//! script of rounds; each round is a list of tool calls and file writes it performs through
//! the same tools and write approval a real agent uses, then it ends its turn. It emits the
//! events the real runners emit, so the build loop cannot tell it apart.
//!
//! It runs only when enabled by an explicit setting or the `AB_ALLOW_SCRIPT_AGENT=1`
//! environment variable.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;

use crate::approval::{Phase, WriteRequest};
use crate::context::RunContext;
use crate::error::{Error, Result};
use crate::event::{AgentEvent, TurnEnd, TurnStatus, Usage, UsageUpdate, summarize};
use crate::session::{AgentSession, Next, Pump};
use crate::tools::{ToolError, Tools, render};

pub const ENABLE_ENV: &str = "AB_ALLOW_SCRIPT_AGENT";

/// Whether the scripted agent may run: the setting, or the environment variable set to `1`.
#[must_use]
pub fn script_enabled(setting: bool) -> bool {
    setting || std::env::var(ENABLE_ENV).is_ok_and(|v| v == "1")
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Script {
    /// The plan turn: it should end by calling `propose_plan` or `decline`.
    #[serde(default)]
    pub plan: Option<Round>,
    /// The build turns, one per round: the first build, then each correction.
    #[serde(default)]
    pub rounds: Vec<Round>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Round {
    /// What the agent says at the end of the turn.
    #[serde(default)]
    pub say: Option<String>,
    #[serde(default)]
    pub expect_message: Option<String>,
    #[serde(default)]
    pub forbid_message: Option<String>,
    #[serde(default)]
    pub expect_file: Option<ExpectedFile>,
    #[serde(default)]
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExpectedFile {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Step {
    /// A call of one of the builder's tools: `{"tool": "ha_config", "args": {}}`.
    Tool {
        tool: String,
        #[serde(default)]
        args: Value,
    },
    /// A file write through the write approval: `{"write": {"path": "index.html", "content": "..."}}`.
    Write { write: WriteStep },
}

/// The script carries every file it writes, so it reads nothing but itself.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteStep {
    pub path: String,
    pub content: String,
}

impl Script {
    /// # Errors
    /// The value is not a script.
    pub fn from_value(value: Value) -> Result<Self> {
        serde_json::from_value(value).map_err(|e| Error::Config(format!("not a script: {e}")))
    }

    /// # Errors
    /// The file cannot be read or is not a script.
    pub fn load(path: &Path) -> Result<Self> {
        serde_json::from_slice(&rootfs::local::read(path)?)
            .map_err(|e| Error::Config(format!("{}: {e}", path.display())))
    }
}

pub struct ScriptSession {
    script: Script,
    tools: Tools,
    pump: Pump,
    build_rounds_run: usize,
    started: bool,
    closed: bool,
}

impl ScriptSession {
    /// # Errors
    /// The scripted agent is not enabled, or the run's events were already taken.
    pub fn start(script: Script, tools: Tools, enabled: bool) -> Result<Self> {
        if !enabled {
            return Err(Error::Unavailable(
                "The scripted agent is off; it needs the setting or AB_ALLOW_SCRIPT_AGENT=1."
                    .into(),
            ));
        }
        let rx = tools
            .context()
            .take_events()
            .ok_or_else(|| Error::Config("the run's event stream was already taken".into()))?;
        Ok(Self {
            script,
            tools,
            pump: Pump::new(rx, std::time::Duration::from_mins(15)),
            build_rounds_run: 0,
            started: false,
            closed: false,
        })
    }

    fn ctx(&self) -> &Arc<RunContext> {
        self.tools.context()
    }

    async fn run_round(&mut self, round: Round) {
        let mut error = None;
        for step in &round.steps {
            let outcome = match step {
                Step::Tool { tool, args } => self.run_tool(tool, args).await,
                Step::Write { write } => self.run_write(&write.path, &write.content).await,
            };
            if let Err(message) = outcome {
                error = Some(message);
                break;
            }
        }
        let text = round.say.unwrap_or_default();
        if !text.is_empty() {
            self.ctx().emit(AgentEvent::Text { text: text.clone() });
        }
        self.ctx().emit(AgentEvent::Usage(UsageUpdate {
            usage: Usage::default(),
            cost_usd: None,
            cumulative: false,
        }));
        self.ctx().emit(AgentEvent::TurnEnded(TurnEnd {
            status: if error.is_some() {
                TurnStatus::Failed
            } else {
                TurnStatus::Completed
            },
            text,
            error,
            num_turns: Some(1),
            permission_denials: 0,
        }));
    }

    async fn run_tool(&self, tool: &str, args: &Value) -> std::result::Result<(), String> {
        let id = format!("script-{tool}");
        self.ctx().emit(AgentEvent::ToolUse {
            id: id.clone(),
            name: format!("mcp__builder__{tool}"),
            summary: summarize(&args.to_string(), 200),
        });
        let result = self.tools.call(tool, args.clone()).await;
        let (is_error, summary) = match &result {
            Ok(value) => (false, summarize(&render(value), 200)),
            Err(ToolError(message)) => (true, summarize(message, 200)),
        };
        self.ctx().emit(AgentEvent::ToolResult {
            id,
            is_error,
            summary,
        });
        // A tool that fails is the agent's to read; the script goes on, as an agent would.
        Ok(())
    }

    async fn run_write(&self, path: &str, content: &str) -> std::result::Result<(), String> {
        let bytes = content.as_bytes().to_vec();
        let id = format!("script-write-{path}");
        self.ctx().emit(AgentEvent::ToolUse {
            id: id.clone(),
            name: "Write".into(),
            summary: path.to_owned(),
        });
        let ctx = self.ctx().clone();
        let (request_path, size) = (PathBuf::from(path), bytes.len() as u64);
        let (tool_id, tool_path) = (id.clone(), request_path.clone());
        let decision = crate::error::blocking(move || {
            ctx.decide_write(&WriteRequest {
                tool: "Write",
                use_id: Some(&tool_id),
                path: &tool_path,
                new_size: Some(size),
                delete: false,
            })
        })
        .await
        .map_err(|e| e.to_string())?;
        if !decision.allowed {
            self.ctx().emit(AgentEvent::ToolResult {
                id,
                is_error: true,
                summary: summarize(&decision.reason.unwrap_or_default(), 200),
            });
            return Ok(());
        }
        let ctx = self.ctx().clone();
        let relative = path.to_owned();
        crate::error::blocking(move || {
            let target = Path::new(&relative);
            let tree = ctx.tree();
            if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
                tree.create_dir_all(parent, 0o755)?;
            }
            tree.write(target, &bytes, rootfs::WriteOpts::new(0o644))
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{path}: {e}"))?;
        self.ctx().emit(AgentEvent::ToolResult {
            id,
            is_error: false,
            summary: "written".into(),
        });
        Ok(())
    }
}

#[async_trait]
impl AgentSession for ScriptSession {
    async fn send_round(&mut self, text: &str) -> Result<()> {
        if self.closed {
            return Err(Error::Closed);
        }
        if self.pump.in_turn() {
            return Err(Error::Protocol("a turn is already running".into()));
        }
        if !self.started {
            self.started = true;
            self.ctx().emit(AgentEvent::Started {
                session_id: Some("script".into()),
                model: Some("script".into()),
                mcp_servers: Vec::new(),
            });
        }
        let round = if self.ctx().phase() == Phase::Plan {
            self.script.plan.clone()
        } else {
            let round = self.script.rounds.get(self.build_rounds_run).cloned();
            self.build_rounds_run += 1;
            round
        };
        if let Some(expected) = round.as_ref().and_then(|r| r.expect_message.as_ref())
            && !text.contains(expected)
        {
            return Err(Error::Protocol(format!(
                "script expected the message to contain {expected}"
            )));
        }
        if let Some(forbidden) = round.as_ref().and_then(|r| r.forbid_message.as_ref())
            && text.contains(forbidden)
        {
            return Err(Error::Protocol(format!(
                "script found forbidden text {forbidden}"
            )));
        }
        if let Some(expected) = round.as_ref().and_then(|r| r.expect_file.as_ref()) {
            let (ctx, path) = (self.ctx().clone(), expected.path.clone());
            let bytes = crate::error::blocking(move || ctx.tree().read(Path::new(&path), 1 << 20))
                .await
                .map_err(|e| Error::Protocol(e.to_string()))?
                .map_err(|e| Error::Protocol(e.to_string()))?;
            if bytes != expected.content.as_bytes() {
                return Err(Error::Protocol(format!(
                    "script expected file {} to be unchanged",
                    expected.path
                )));
            }
        }
        self.pump.begin_turn();
        // A script with no round left ends the turn having changed nothing.
        self.run_round(round.unwrap_or(Round {
            say: None,
            expect_message: None,
            forbid_message: None,
            expect_file: None,
            steps: Vec::new(),
        }))
        .await;
        Ok(())
    }

    async fn next_event(&mut self) -> Option<AgentEvent> {
        match self.pump.next().await {
            Next::Event(event) => Some(event),
            Next::End => None,
            Next::TimedOut => Some(self.pump.timed_out()),
        }
    }

    async fn cancel(&mut self) {
        self.pump.mark_cancelled();
        self.close().await;
    }

    async fn close(&mut self) {
        if !self.closed {
            self.closed = true;
            self.ctx().emit(AgentEvent::Closed { code: Some(0) });
        }
    }
}
