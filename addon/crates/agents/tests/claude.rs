//! The Claude Code runner against the fake `claude`: command line, environment, stream-json
//! rounds on one stdin, the permission prompt through the MCP server, cancel and timeout.
#![allow(clippy::disallowed_methods)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use agents::{
    AgentEvent, AgentSession, ClaudeConfig, ClaudeSession, McpServer, PLAN_DENIAL, Phase,
    RunContext, TurnStatus, write_mcp_config,
};
use common::{Dirs, fake_claude, mcp_server, run_context, until_closed, until_turn_end};
use serde_json::{Value, json};

struct Run {
    dirs: Dirs,
    server: McpServer,
    ctx: Arc<RunContext>,
    cfg: ClaudeConfig,
}

async fn run(phase: Phase, fixture: Value, timeout: Duration) -> Run {
    let dirs = Dirs::new();
    let server = mcp_server().await;
    let ctx = run_context(&dirs.workspace, phase);
    let access = server.register_run(ctx.clone());
    let mcp_config = dirs.tmp.path().join("mcp.json");
    write_mcp_config(&mcp_config, &access).unwrap();
    let skills = dirs.tmp.path().join("skills");
    std::fs::create_dir_all(&skills).unwrap();
    let cfg = ClaudeConfig {
        binary: fake_claude(),
        workspace: dirs.workspace.clone(),
        home: dirs.home.clone(),
        config_dir: dirs.config.clone(),
        mcp_config,
        skills_dir: skills.clone(),
        system_prompt: skills.join("claude-code.md"),
        api_key: None,
        model: None,
        run_as: None,
        turn_timeout: timeout,
    };
    dirs.fixture("fake-claude.json", &fixture);
    Run {
        dirs,
        server,
        ctx,
        cfg,
    }
}

fn result_line(text: &str, input: u64, output: u64, cost: f64) -> Value {
    json!({"type": "result", "subtype": "success", "is_error": false, "num_turns": 2, "total_cost_usd": cost,
        "usage": {"input_tokens": input, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 5, "output_tokens": output},
        "permission_denials": [], "result": text})
}

#[tokio::test]
async fn writes_go_through_the_permission_prompt_and_rounds_share_one_stdin() {
    let r = run(Phase::Build, json!({}), Duration::from_secs(30)).await;
    let index = r.dirs.workspace.join("index.html");
    let outside = r.dirs.tmp.path().join("escape.js");
    r.dirs.fixture("fake-claude.json", &json!({"rounds": [
        [
            {"emit": {"type": "assistant", "message": {"content": [{"type": "text", "text": "Writing the page."}, {"type": "tool_use", "id": "t1", "name": "Write", "input": {"file_path": index.to_string_lossy(), "content": "<p>hi</p>"}}]}}},
            {"permission": {"tool_name": "Write", "input": {"file_path": index.to_string_lossy(), "content": "<p>hi</p>"}}},
            {"permission": {"tool_name": "Write", "input": {"file_path": outside.to_string_lossy(), "content": "bad"}}},
            {"emit": result_line("Built.", 100, 20, 0.25)}
        ],
        [
            {"emit": {"type": "assistant", "message": {"content": [{"type": "text", "text": "Fixed."}]}}},
            {"emit": result_line("Fixed it.", 50, 10, 0.1)}
        ]
    ]}));

    let mut session = ClaudeSession::start(&r.cfg, &r.ctx).await.unwrap();
    session.send_round("Build a clock app.").await.unwrap();
    let first = until_turn_end(&mut session).await;

    assert!(
        matches!(&first[0], AgentEvent::Started { session_id: Some(s), mcp_servers, .. }
        if s == "fake-session" && mcp_servers[0].name == "builder" && mcp_servers[0].status == "connected")
    );
    let writes: Vec<(bool, String)> = first
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Write { allowed, path, .. } => Some((*allowed, path.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(writes.len(), 2, "{first:?}");
    assert_eq!(writes[0], (true, "index.html".to_owned()));
    assert!(!writes[1].0, "a path outside the workspace is denied");
    assert_eq!(std::fs::read_to_string(&index).unwrap(), "<p>hi</p>");
    assert!(!outside.exists());

    let decisions = r.dirs.read_lines("decisions.jsonl");
    assert_eq!(decisions[0]["behavior"], "allow");
    assert_eq!(decisions[1]["behavior"], "deny");

    let usage = first.iter().find_map(|e| match e {
        AgentEvent::Usage(u) => Some(*u),
        _ => None,
    });
    let usage = usage.expect("a usage event");
    assert_eq!(
        (
            usage.usage.input_tokens,
            usage.usage.cached_input_tokens,
            usage.usage.output_tokens
        ),
        (105, 5, 20)
    );
    assert_eq!(usage.cost_usd, Some(0.25));
    assert!(
        first
            .iter()
            .any(|e| matches!(e, AgentEvent::Text { text } if text == "Writing the page."))
    );
    assert!(first.iter().any(|e| matches!(e, AgentEvent::ToolUse { name, summary, .. } if name == "Write" && summary.ends_with("index.html"))));
    let AgentEvent::TurnEnded(end) = first.last().unwrap() else {
        panic!()
    };
    assert_eq!(
        (end.status, end.text.as_str()),
        (TurnStatus::Completed, "Built.")
    );

    // The second round is another message on the same stdin.
    session.send_round("check output").await.unwrap();
    let second = until_turn_end(&mut session).await;
    let AgentEvent::TurnEnded(end) = second.last().unwrap() else {
        panic!()
    };
    assert_eq!(end.text, "Fixed it.");
    let received = r.dirs.read_lines("received.jsonl");
    assert_eq!(received[0]["content"], "Build a clock app.");
    assert_eq!(received[1]["content"], "check output");

    session.close().await;
    let rest = until_closed(&mut session).await;
    assert!(
        matches!(rest.last(), Some(AgentEvent::Closed { code: Some(0) })),
        "{rest:?}"
    );
    assert!(session.next_event().await.is_none());
    r.server.shutdown().await;
}

#[tokio::test]
async fn the_plan_turn_denies_writes_and_takes_the_plan() {
    let r = run(Phase::Plan, json!({}), Duration::from_secs(30)).await;
    let index = r.dirs.workspace.join("index.html");
    r.dirs.fixture("fake-claude.json", &json!({"rounds": [[
        {"permission": {"tool_name": "Write", "input": {"file_path": index.to_string_lossy(), "content": "x"}}},
        {"mcp": {"tool": "propose_plan", "args": {"request": "r", "entities": [], "manifest": {}, "summary": "s"}}},
        {"emit": result_line("Plan proposed.", 1, 1, 0.0)}
    ]]}));
    let mut session = ClaudeSession::start(&r.cfg, &r.ctx).await.unwrap();
    session.send_round("Build a clock app.").await.unwrap();
    let events = until_turn_end(&mut session).await;
    let decisions = r.dirs.read_lines("decisions.jsonl");
    assert_eq!(
        decisions[0],
        json!({"behavior": "deny", "message": PLAN_DENIAL})
    );
    assert!(!index.exists());
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::PlanProposed { .. }))
    );
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Write { allowed: false, reason: Some(r), .. } if r == PLAN_DENIAL)));
    session.close().await;
    r.server.shutdown().await;
}

#[tokio::test]
async fn the_agent_runs_with_the_documented_command_line_and_environment() {
    let mut r = run(
        Phase::Build,
        json!({"rounds": [[{"emit": result_line("ok", 1, 1, 0.0)}]]}),
        Duration::from_secs(30),
    )
    .await;
    r.cfg.api_key = Some("sk-test-key".into());
    let mut session = ClaudeSession::start(&r.cfg, &r.ctx).await.unwrap();
    session.send_round("hi").await.unwrap();
    until_turn_end(&mut session).await;
    session.close().await;

    let args: Vec<String> = serde_json::from_str(&r.dirs.read("args.json")).unwrap();
    assert_eq!(args, agents::claude_build_args(&r.cfg));
    for flag in [
        "--restricted",
        "--strict-mcp-config",
        "--no-session-persistence",
    ] {
        assert!(args.contains(&flag.to_owned()), "{flag}");
    }
    let joined = args.join(" ");
    assert!(joined.contains("--disallowedTools Bash,WebFetch,WebSearch"));
    assert!(joined.contains("--permission-prompt-tool mcp__builder__approve_write"));
    assert!(
        !joined.contains("sk-test-key"),
        "the key is passed in the environment only"
    );

    let keys: Vec<String> = serde_json::from_str(&r.dirs.read("env-keys.json")).unwrap();
    let allowed = [
        "PATH",
        "SystemRoot",
        "HOME",
        "CLAUDE_CONFIG_DIR",
        "DISABLE_UPDATES",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
        "DISABLE_TELEMETRY",
        "USE_BUILTIN_RIPGREP",
        "ANTHROPIC_API_KEY",
    ];
    for key in &keys {
        assert!(
            allowed.contains(&key.as_str()) || key.starts_with('='),
            "unexpected variable {key}"
        );
    }
    assert!(keys.contains(&"ANTHROPIC_API_KEY".to_owned()));
    assert!(keys.contains(&"CLAUDE_CONFIG_DIR".to_owned()));
    r.server.shutdown().await;
}

#[tokio::test]
async fn a_turn_that_never_ends_times_out() {
    let r = run(
        Phase::Build,
        json!({"rounds": [[{"hang": true}]]}),
        Duration::from_millis(600),
    )
    .await;
    let mut session = ClaudeSession::start(&r.cfg, &r.ctx).await.unwrap();
    session.send_round("hi").await.unwrap();
    let events = until_turn_end(&mut session).await;
    let AgentEvent::TurnEnded(end) = events.last().unwrap() else {
        panic!("{events:?}")
    };
    assert_eq!(end.status, TurnStatus::TimedOut);
    let rest = until_closed(&mut session).await;
    assert!(
        matches!(rest.last(), Some(AgentEvent::Closed { .. })),
        "{rest:?}"
    );
    r.server.shutdown().await;
}

#[tokio::test]
async fn cancel_stops_the_agent_mid_turn() {
    let r = run(
        Phase::Build,
        json!({"rounds": [[{"hang": true}]]}),
        Duration::from_secs(30),
    )
    .await;
    let mut session = ClaudeSession::start(&r.cfg, &r.ctx).await.unwrap();
    session.send_round("hi").await.unwrap();
    // The init line proves the agent is up and the turn is running.
    assert!(matches!(
        session.next_event().await,
        Some(AgentEvent::Started { .. })
    ));
    session.cancel().await;
    let events = until_closed(&mut session).await;
    let ended = events.iter().find_map(|e| match e {
        AgentEvent::TurnEnded(end) => Some(end.status),
        _ => None,
    });
    assert_eq!(ended, Some(TurnStatus::Interrupted));
    assert!(matches!(events.last(), Some(AgentEvent::Closed { .. })));
    r.server.shutdown().await;
}

#[tokio::test]
async fn an_agent_that_dies_mid_turn_fails_the_turn() {
    let r = run(
        Phase::Build,
        json!({"rounds": [[{"exit": 3}]]}),
        Duration::from_secs(30),
    )
    .await;
    let mut session = ClaudeSession::start(&r.cfg, &r.ctx).await.unwrap();
    session.send_round("hi").await.unwrap();
    let events = until_closed(&mut session).await;
    let end = events.iter().find_map(|e| match e {
        AgentEvent::TurnEnded(end) => Some(end.clone()),
        _ => None,
    });
    assert_eq!(end.unwrap().status, TurnStatus::Failed);
    assert!(
        matches!(events.last(), Some(AgentEvent::Closed { code: Some(3) })),
        "{events:?}"
    );
    r.server.shutdown().await;
}

#[tokio::test]
async fn a_builder_server_that_did_not_connect_is_reported() {
    let r = run(
        Phase::Build,
        json!({"rounds": [[{"emit": result_line("ok", 1, 1, 0.0)}]]}),
        Duration::from_secs(30),
    )
    .await;
    std::fs::remove_file(&r.cfg.mcp_config).unwrap();
    let mut session = ClaudeSession::start(&r.cfg, &r.ctx).await.unwrap();
    session.send_round("hi").await.unwrap();
    let events = until_turn_end(&mut session).await;
    assert!(
        events.iter().any(
            |e| matches!(e, AgentEvent::Error { message } if message.contains("did not connect"))
        ),
        "{events:?}"
    );
    session.close().await;
    r.server.shutdown().await;
}

#[tokio::test]
async fn a_missing_program_is_a_spawn_error() {
    let mut r = run(Phase::Build, json!({}), Duration::from_secs(30)).await;
    r.cfg.binary = r.dirs.tmp.path().join("no-such-claude");
    let error = ClaudeSession::start(&r.cfg, &r.ctx)
        .await
        .err()
        .expect("an error");
    assert!(error.to_string().contains("could not start"));
    r.server.shutdown().await;
}
