//! What a run reports to the build loop. Both runners and the scripted agent emit these
//! types, so the loop cannot tell them apart.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What a `propose_plan` entity is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlanRole {
    Read,
    Call,
    Own,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PlanEntity {
    /// The name the person used or the entity's clean name.
    pub name: String,
    /// The entity id, when the agent resolved one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    pub role: PlanRole,
}

/// The agent's plan, as given to `propose_plan`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PlanProposal {
    /// The request, restated.
    pub request: String,
    pub entities: Vec<PlanEntity>,
    /// The draft manifest: the `access` object of `app.json`.
    #[schemars(with = "serde_json::Map<String, Value>")]
    pub manifest: Value,
    pub summary: String,
    /// For a change to an existing app: what differs from the current version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct McpStatus {
    pub name: String,
    pub status: String,
}

/// Token counts of the agent's own accounting. `cumulative` says whether the numbers cover
/// the whole session so far (Codex) or only the turn that just ended (Claude Code).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Usage {
    /// Every input token, cached ones included.
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct UsageUpdate {
    pub usage: Usage,
    /// The agent's own cost figure, when it reports one (Claude Code's `total_cost_usd`).
    pub cost_usd: Option<f64>,
    pub cumulative: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    Completed,
    Failed,
    Interrupted,
    TimedOut,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TurnEnd {
    pub status: TurnStatus,
    /// The agent's closing message.
    pub text: String,
    pub error: Option<String>,
    pub num_turns: Option<u64>,
    /// Permission denials the agent reported for the turn.
    pub permission_denials: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    Started {
        session_id: Option<String>,
        model: Option<String>,
        mcp_servers: Vec<McpStatus>,
    },
    Text {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        summary: String,
    },
    ToolResult {
        id: String,
        is_error: bool,
        summary: String,
    },
    /// A write approval decision, whichever agent asked.
    Write {
        tool: String,
        use_id: Option<String>,
        path: String,
        allowed: bool,
        reason: Option<String>,
    },
    PlanProposed {
        plan_id: String,
        plan: PlanProposal,
    },
    Declined {
        reason: String,
    },
    Usage(UsageUpdate),
    TurnEnded(TurnEnd),
    Error {
        message: String,
    },
    /// The agent process or connection is gone; nothing follows.
    Closed {
        code: Option<i32>,
    },
}

/// Cuts `text` to at most `max` characters for an event summary.
#[must_use]
pub fn summarize(text: &str, max: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        let mut out: String = flat.chars().take(max.saturating_sub(1)).collect();
        out.push('\u{2026}');
        out
    }
}
