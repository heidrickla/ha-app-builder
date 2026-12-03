//! The agents the App Builder runs: the Claude Code and Codex runners, the write approval
//! they share, the MCP server the agent reads Home Assistant through, sign-in for each
//! provider, and a scripted agent for tests.
//!
//! A run starts with a [`RunContext`] (workspace, phase, event channel). The MCP server is
//! opened to it with [`McpServer::register_run`], a session is started with a runner's
//! `start`, and the build loop reads [`AgentEvent`]s from the session until a turn ends.
#![deny(clippy::disallowed_methods)]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod adapter;
mod approval;
mod claude;
mod codex;
mod context;
mod error;
mod event;
mod features;
mod library;
mod mcp;
mod rpc;
mod script;
mod session;
mod signin;
mod tools;

pub use approval::{
    Decision, MAX_BUNDLE_BYTES, MAX_FILE_BYTES, MAX_FILES, PLAN_DENIAL, Phase, WriteApproval,
    WriteRequest,
};
pub use claude::{
    ClaudeConfig, ClaudeSession, build_args as claude_build_args, build_env as claude_build_env,
};
pub use codex::{
    CodexConfig, CodexRoute, CodexSession, LocalModel, build_args as codex_build_args,
    build_env as codex_build_env, config_overrides as codex_config_overrides,
};
pub use codex::{HOME_CONFIG as CODEX_HOME_CONFIG, protect_home as protect_codex_home};
pub use context::{
    AppInfo, CheckOutcome, CheckRunner, OwnedEntry, RunContext, RunSpec, Unopened, random_token,
};
pub use error::{Error, Result};
pub use event::{
    AgentEvent, McpStatus, PlanEntity, PlanProposal, PlanRole, TurnEnd, TurnStatus, Usage,
    UsageUpdate, summarize,
};
pub use features::{
    CATALOG_FILE as CODEX_CATALOG_FILE, Feature, KEPT_ON, LOCAL_TEMPLATE as CODEX_LOCAL_TEMPLATE,
    direct_catalog as codex_direct_catalog, local_catalog_file as codex_local_catalog_file,
    parse_list as codex_parse_features, resolve as codex_features_off,
    to_switch_off as codex_features_to_switch_off, with_local_model as codex_with_local_model,
};
pub use library::Library;
pub use mcp::{McpServer, RunAccess, write_mcp_config};
pub use script::{ENABLE_ENV, Round, Script, ScriptSession, Step, WriteStep, script_enabled};
pub use session::{AgentSession, ProcessSpec, RunAs, supervise_spec};
pub use signin::{
    AuthMethod, ClaudeAuthConfig, ClaudeAuthStatus, CodexAccount, CodexLogin, DeviceCode,
    LoginEvent, PtyLogin, SignInTest, claude_auth_status, claude_logout, claude_signin_test,
    codex_signin_test, login_spec, signin_test_args,
};
pub use tools::{MAX_RESULT_CHARS, Shared, TOOL_NAMES, ToolError, Tools};
