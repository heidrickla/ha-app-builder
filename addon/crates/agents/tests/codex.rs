//! The Codex runner against the fake app-server: handshake, thread and turn requests, file
//! change approvals through the write approval, the other server requests, usage, cancel.
#![allow(clippy::disallowed_methods)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use agents::{
    AgentEvent, AgentSession, CodexConfig, CodexRoute, CodexSession, LocalModel, McpServer, Phase,
    RunAccess, RunContext, TurnStatus,
};
use common::{Dirs, fake_codex, mcp_server, run_context, until_closed, until_turn_end};
use serde_json::{Value, json};

struct Run {
    dirs: Dirs,
    server: McpServer,
    ctx: Arc<RunContext>,
    cfg: CodexConfig,
    access: RunAccess,
}

async fn run(phase: Phase, fixture: Value) -> Run {
    let dirs = Dirs::new();
    let server = mcp_server().await;
    let ctx = run_context(&dirs.workspace, phase);
    let access = server.register_run(ctx.clone());
    let cfg = CodexConfig {
        binary: fake_codex(),
        workspace: dirs.workspace.clone(),
        home: dirs.home.clone(),
        codex_home: dirs.config.clone(),
        run_dir: dirs.run.clone(),
        route: CodexRoute::ChatGpt,
        client_id: String::new(),
        mcp: Some(access.clone()),
        instructions: "Build apps with the SDK.".into(),
        model: None,
        app_version: "0.1.0".into(),
        run_as: None,
        turn_timeout: Duration::from_secs(30),
    };
    dirs.fixture("fake-codex.json", &fixture);
    Run {
        dirs,
        server,
        ctx,
        cfg,
        access,
    }
}

fn signed_in() -> Value {
    json!({"type": "chatgpt", "planType": "plus"})
}

fn file_change(item_id: &str, path: &str, kind: &str, diff: &str) -> Value {
    json!({"type": "fileChange", "id": item_id, "status": "inProgress", "changes": [{"path": path, "kind": {"type": kind}, "diff": diff}]})
}

fn completed(status: &str) -> Value {
    json!({"notify": {"method": "turn/completed", "params": {"threadId": "thr_1", "turn": {"id": "turn_1", "status": status}}}})
}

#[tokio::test]
async fn file_changes_pass_through_the_write_approval() {
    let r = run(Phase::Build, json!({})).await;
    let ws = r.dirs.workspace.to_string_lossy().into_owned();
    let index = format!("{ws}/index.html");
    let escape = r
        .dirs
        .tmp
        .path()
        .join("escape.js")
        .to_string_lossy()
        .into_owned();
    r.dirs.fixture("fake-codex.json", &json!({"account": signed_in(), "turns": [[
        {"notify": {"method": "item/started", "params": {"item": file_change("fc1", &index, "add", "<p>hi</p>")}}},
        {"request": {"method": "item/fileChange/requestApproval", "params": {"itemId": "fc1", "threadId": "thr_1", "turnId": "turn_1"},
            "write_on_accept": {"path": index, "content": "<p>hi</p>"}}},
        {"notify": {"method": "item/completed", "params": {"item": {"type": "fileChange", "id": "fc1", "status": "completed"}}}},
        {"notify": {"method": "item/started", "params": {"item": file_change("fc2", &escape, "add", "bad")}}},
        {"request": {"method": "item/fileChange/requestApproval", "params": {"itemId": "fc2"}, "write_on_accept": {"path": escape, "content": "bad"}}},
        {"notify": {"method": "item/started", "params": {"item": file_change("fc3", ".git/config", "update", "@@")}}},
        {"request": {"method": "item/fileChange/requestApproval", "params": {"itemId": "fc3"}}},
        {"request": {"method": "item/fileChange/requestApproval", "params": {"itemId": "unknown-item"}}},
        {"notify": {"method": "item/completed", "params": {"item": {"type": "agentMessage", "id": "m1", "text": "Done."}}}},
        {"notify": {"method": "thread/tokenUsage/updated", "params": {"threadId": "thr_1", "turnId": "turn_1", "tokenUsage": {
            "total": {"inputTokens": 1200, "cachedInputTokens": 200, "cacheWriteInputTokens": 0, "outputTokens": 300, "reasoningOutputTokens": 50, "totalTokens": 1500},
            "last": {}, "modelContextWindow": 128_000}}}},
        completed("completed")
    ]]}));

    let mut session = CodexSession::start(&r.cfg, &r.ctx).await.unwrap();
    session.send_round("Build a clock app.").await.unwrap();
    let events = until_turn_end(&mut session).await;

    let decisions = r.dirs.read_lines("decisions.jsonl");
    let verdicts: Vec<&str> = decisions
        .iter()
        .map(|d| d["result"]["decision"].as_str().unwrap())
        .collect();
    assert_eq!(
        verdicts,
        ["accept", "decline", "decline", "decline"],
        "{decisions:?}"
    );
    assert_eq!(std::fs::read_to_string(&index).unwrap(), "<p>hi</p>");
    assert!(!std::path::Path::new(&escape).exists());

    let writes: Vec<(bool, String)> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Write { allowed, path, .. } => Some((*allowed, path.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(writes[0], (true, "index.html".into()));
    assert!(!writes[1].0 && !writes[2].0);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolUse { name, .. } if name == "fileChange"))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::Text { text } if text == "Done."))
    );
    let usage = events.iter().find_map(|e| match e {
        AgentEvent::Usage(u) => Some(*u),
        _ => None,
    });
    let usage = usage.unwrap();
    assert!(usage.cumulative && usage.cost_usd.is_none());
    assert_eq!(
        (
            usage.usage.input_tokens,
            usage.usage.cached_input_tokens,
            usage.usage.output_tokens
        ),
        (1_200, 200, 300)
    );
    let AgentEvent::TurnEnded(end) = events.last().unwrap() else {
        panic!()
    };
    assert_eq!(
        (end.status, end.text.as_str()),
        (TurnStatus::Completed, "Done.")
    );

    // The requests the builder sent.
    let thread = &r.dirs.read_lines("thread-params.jsonl")[0];
    assert_eq!(thread["approvalPolicy"], "untrusted");
    assert_eq!(thread["ephemeral"], true);
    assert_eq!(thread["developerInstructions"], "Build apps with the SDK.");
    assert_eq!(thread["cwd"], ws);
    let turn = &r.dirs.read_lines("turns.jsonl")[0];
    assert_eq!(turn["threadId"], "thr_1");
    assert_eq!(
        turn["input"],
        json!([{"type": "text", "text": "Build a clock app."}])
    );
    assert_eq!(
        turn["sandboxPolicy"],
        json!({"type": "externalSandbox", "networkAccess": "restricted"})
    );
    session.close().await;
    r.server.shutdown().await;
}

#[tokio::test]
async fn the_plan_turn_declines_every_write_and_takes_the_plan_through_mcp() {
    let r = run(Phase::Plan, json!({})).await;
    let index = format!("{}/index.html", r.dirs.workspace.to_string_lossy());
    r.dirs.fixture("fake-codex.json", &json!({"account": signed_in(), "turns": [[
        {"notify": {"method": "item/started", "params": {"item": file_change("fc1", &index, "add", "x")}}},
        {"request": {"method": "item/fileChange/requestApproval", "params": {"itemId": "fc1"}}},
        {"mcp": {"tool": "propose_plan", "args": {"request": "r", "entities": [], "manifest": {}, "summary": "s"}}},
        completed("completed")
    ]]}));
    let mut session = CodexSession::start(&r.cfg, &r.ctx).await.unwrap();
    session.send_round("Build a clock app.").await.unwrap();
    let events = until_turn_end(&mut session).await;
    assert_eq!(
        r.dirs.read_lines("decisions.jsonl")[0]["result"],
        json!({"decision": "decline"})
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::PlanProposed { .. })),
        "{events:?}"
    );
    assert!(!std::path::Path::new(&index).exists());
    session.close().await;
    r.server.shutdown().await;
}

#[tokio::test]
async fn other_server_requests_are_answered_as_listed() {
    let r = run(Phase::Build, json!({})).await;
    r.dirs.fixture("fake-codex.json", &json!({"account": signed_in(), "turns": [[
        {"request": {"method": "item/commandExecution/requestApproval", "params": {"itemId": "c1", "command": "ls"}}},
        {"request": {"method": "item/permissions/requestApproval", "params": {"itemId": "p1"}}},
        {"request": {"method": "item/tool/requestUserInput", "params": {"itemId": "u1"}}},
        {"request": {"method": "mcpServer/elicitation/request", "params": {"serverName": "builder"}}},
        {"request": {"method": "something/unknown", "params": {}}},
        completed("completed")
    ]]}));
    let mut session = CodexSession::start(&r.cfg, &r.ctx).await.unwrap();
    session.send_round("go").await.unwrap();
    until_turn_end(&mut session).await;
    let d = r.dirs.read_lines("decisions.jsonl");
    assert_eq!(d[0]["result"], json!({"decision": "decline"}));
    assert_eq!(d[1]["result"], json!({"permissions": {}, "scope": "turn"}));
    assert_eq!(d[2]["result"], json!({"answers": {}}));
    assert_eq!(d[3]["result"], json!({"action": "decline"}));
    assert!(d[4]["result"].is_null() && d[4]["error"]["code"] == -32601);
    session.close().await;
    r.server.shutdown().await;
}

#[tokio::test]
async fn a_signed_out_codex_is_refused_on_the_chatgpt_route() {
    let r = run(Phase::Build, json!({"account": null})).await;
    let error = CodexSession::start(&r.cfg, &r.ctx)
        .await
        .err()
        .expect("an error");
    assert!(error.to_string().contains("not signed in"), "{error}");
    r.server.shutdown().await;
}

#[tokio::test]
async fn the_api_key_route_logs_in_with_the_key_and_keeps_it_out_of_the_environment() {
    let mut r = run(
        Phase::Build,
        json!({"account": null, "turns": [[completed("completed")]]}),
    )
    .await;
    r.cfg.route = CodexRoute::ApiKey("sk-test-key-123".into());
    let mut session = CodexSession::start(&r.cfg, &r.ctx).await.unwrap();
    assert_eq!(
        r.dirs.read_lines("login.jsonl")[0],
        json!({"type": "apiKey", "key_len": 15})
    );
    let args = r.dirs.read("args.json");
    assert!(
        !args.contains("sk-test-key-123")
            && args.contains("cli_auth_credentials_store=\\\"ephemeral\\\"")
    );
    assert!(!r.dirs.read("env-keys.json").contains("OPENAI"));
    session.close().await;
    r.server.shutdown().await;
}

#[tokio::test]
async fn a_local_model_selects_the_provider_and_gets_its_key_from_the_environment() {
    let mut r = run(Phase::Build, json!({"turns": [[completed("completed")]]})).await;
    r.cfg.route = CodexRoute::Local(LocalModel {
        base_url: "http://192.0.2.10:11434/v1".into(),
        model: "coder:30b".into(),
        context_window: 65_536,
        api_key: Some("local-secret".into()),
    });
    let mut session = CodexSession::start(&r.cfg, &r.ctx).await.unwrap();
    let args = r.dirs.read("args.json");
    assert!(args.contains("model_providers.local.wire_api=\\\"responses\\\""));
    assert!(!args.contains("local-secret"));
    assert!(r.dirs.read("env-keys.json").contains("AB_LOCAL_API_KEY"));
    assert_eq!(
        r.dirs.read_lines("thread-params.jsonl")[0]["modelProvider"],
        "local"
    );
    session.close().await;
    r.server.shutdown().await;
}

#[tokio::test]
async fn the_login_client_id_reaches_the_environment_only_when_set() {
    let mut r = run(Phase::Build, json!({"account": signed_in()})).await;
    let ctx = run_context(&r.dirs.workspace, Phase::Build);
    let mut s1 = CodexSession::start(&r.cfg, &ctx).await.unwrap();
    s1.close().await;
    assert!(
        !r.dirs
            .read("env-keys.json")
            .contains("CODEX_APP_SERVER_LOGIN_CLIENT_ID")
    );
    r.cfg.client_id = "client-xyz".into();
    let ctx = run_context(&r.dirs.workspace, Phase::Build);
    let mut s2 = CodexSession::start(&r.cfg, &ctx).await.unwrap();
    s2.close().await;
    assert!(
        r.dirs
            .read("env-keys.json")
            .contains("CODEX_APP_SERVER_LOGIN_CLIENT_ID")
    );
    let _ = &r.access;
    r.server.shutdown().await;
}

#[tokio::test]
async fn cancel_interrupts_the_turn() {
    let r = run(Phase::Build, json!({})).await;
    r.dirs.fixture(
        "fake-codex.json",
        &json!({"account": signed_in(), "turns": [[{"hang": true}]]}),
    );
    let mut session = CodexSession::start(&r.cfg, &r.ctx).await.unwrap();
    session.send_round("go").await.unwrap();
    session.cancel().await;
    let events = until_turn_end(&mut session).await;
    let AgentEvent::TurnEnded(end) = events.last().unwrap() else {
        panic!("{events:?}")
    };
    assert_eq!(end.status, TurnStatus::Interrupted);
    session.close().await;
    r.server.shutdown().await;
}

#[tokio::test]
async fn a_turn_that_never_ends_is_interrupted_at_the_timeout() {
    let mut r = run(Phase::Build, json!({})).await;
    r.cfg.turn_timeout = Duration::from_millis(800);
    r.dirs.fixture(
        "fake-codex.json",
        &json!({"account": signed_in(), "turns": [[{"hang": true}]]}),
    );
    let mut session = CodexSession::start(&r.cfg, &r.ctx).await.unwrap();
    session.send_round("go").await.unwrap();
    let events = until_turn_end(&mut session).await;
    let AgentEvent::TurnEnded(end) = events.last().unwrap() else {
        panic!("{events:?}")
    };
    assert_eq!(end.status, TurnStatus::TimedOut);
    session.close().await;
    let rest = until_closed(&mut session).await;
    assert!(matches!(rest.last(), Some(AgentEvent::Closed { .. })));
    r.server.shutdown().await;
}

#[tokio::test]
async fn an_app_server_that_dies_mid_turn_fails_the_turn() {
    let r = run(Phase::Build, json!({})).await;
    r.dirs.fixture(
        "fake-codex.json",
        &json!({"account": signed_in(), "turns": [[{"exit": 2}]]}),
    );
    let mut session = CodexSession::start(&r.cfg, &r.ctx).await.unwrap();
    session.send_round("go").await.unwrap();
    let events = until_closed(&mut session).await;
    let status = events.iter().find_map(|e| match e {
        AgentEvent::TurnEnded(end) => Some(end.status),
        _ => None,
    });
    assert_eq!(status, Some(TurnStatus::Failed));
    r.server.shutdown().await;
}

#[tokio::test]
async fn error_notifications_and_failed_turns_are_reported() {
    let r = run(Phase::Build, json!({})).await;
    r.dirs.fixture("fake-codex.json", &json!({"account": signed_in(), "turns": [[
        {"notify": {"method": "error", "params": {"error": {"message": "The model is unavailable."}, "willRetry": false}}},
        {"notify": {"method": "turn/completed", "params": {"turn": {"id": "turn_1", "status": "failed", "error": {"message": "The model is unavailable."}}}}}
    ]]}));
    let mut session = CodexSession::start(&r.cfg, &r.ctx).await.unwrap();
    session.send_round("go").await.unwrap();
    let events = until_turn_end(&mut session).await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::Error { message } if message.contains("unavailable")))
    );
    let AgentEvent::TurnEnded(end) = events.last().unwrap() else {
        panic!()
    };
    assert_eq!(end.status, TurnStatus::Failed);
    assert!(end.error.as_deref().unwrap().contains("unavailable"));
    session.close().await;
    r.server.shutdown().await;
}

const REAL_LIST: &str = include_str!("fixtures/codex-0.164.0-features.txt");

#[test]
fn every_enabled_feature_of_the_real_list_is_kept_or_switched_off() {
    let features = agents::codex_parse_features(REAL_LIST);
    assert!(features.len() > 150, "{}", features.len());
    let off = agents::codex_features_to_switch_off(&features);
    for name in [
        "view_image",
        "skill_mcp_dependency_install",
        "skill_search",
        "tool_suggest",
        "sleep_tool",
        "goals",
        "workspace_dependencies",
        "code_mode_host",
        "shell_tool",
        "unified_exec",
        "browser_use",
        "computer_use",
        "multi_agent",
        "image_generation",
        "plugins",
        "apps",
        "hooks",
    ] {
        assert!(off.iter().any(|f| f == name), "{name} stays on");
    }
    for f in features.iter().filter(|f| f.enabled && !f.is_removed()) {
        let kept = agents::KEPT_ON.contains(&f.name.as_str());
        assert!(
            kept != off.contains(&f.name),
            "{} is neither kept nor switched off, or both",
            f.name
        );
    }
    assert!(
        !off.iter().any(|f| f == "realtime_conversation"),
        "a removed flag changes nothing and cannot be switched off"
    );
    for kept in agents::KEPT_ON {
        assert!(
            features.iter().any(|f| f.name == *kept),
            "{kept} is not a feature of 0.164.0; review the allowlist"
        );
    }
}

#[tokio::test]
async fn a_session_switches_off_every_feature_outside_the_allowlist() {
    let r = run(
        Phase::Build,
        json!({"account": signed_in(), "turns": [[completed("completed")]]}),
    )
    .await;
    let mut session = CodexSession::start(&r.cfg, &r.ctx).await.unwrap();
    let args = r.dirs.read("args.json");
    for name in [
        "view_image",
        "skill_search",
        "sleep_tool",
        "goals",
        "tool_suggest",
    ] {
        assert!(
            args.contains(&format!("features.{name}=false")),
            "{name}: {args}"
        );
    }
    assert!(!args.contains("features.instant_interrupt=false"));
    session.close().await;
    r.server.shutdown().await;
}

/// Codex gives most bundled models `tool_mode: code_mode_only`, which hides every tool but `exec`
/// and fails closed without a code-mode host. The session runs from the builder's own copy of the
/// catalog, in which every model has the direct tool mode, no tool search and no sub-agents.
#[tokio::test]
async fn the_session_runs_from_a_catalog_with_every_tool_mode_direct() {
    let r = run(Phase::Build, json!({"account": signed_in()})).await;
    let mut session = CodexSession::start(&r.cfg, &r.ctx).await.unwrap();
    let args: Vec<String> = serde_json::from_str(&r.dirs.read("args.json")).unwrap();
    let catalog_arg = args
        .iter()
        .find_map(|a| a.strip_prefix("model_catalog_json="))
        .expect("the catalog is given to Codex");
    let path = std::path::PathBuf::from(catalog_arg.trim_matches('"'));
    assert_eq!(path, r.dirs.run.join(agents::CODEX_CATALOG_FILE));
    let catalog: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let models = catalog["models"].as_array().unwrap();
    assert_eq!(models.len(), 2, "every bundled model is kept");
    for model in models {
        assert_eq!(model["tool_mode"], "direct", "{model}");
        assert_eq!(model["supports_search_tool"], false, "{model}");
        assert_eq!(model["multi_agent_version"], "disabled", "{model}");
    }
    assert_eq!(models[0]["slug"], "fake-code");
    session.close().await;
    r.server.shutdown().await;
}

#[test]
fn a_catalog_with_no_models_is_refused() {
    assert!(agents::codex_direct_catalog("{\"models\": []}").is_err());
    assert!(agents::codex_direct_catalog("not json").is_err());
    assert!(agents::codex_direct_catalog("{\"models\": [7]}").is_err());
}

#[tokio::test]
async fn a_feature_that_stays_on_refuses_the_session() {
    let r = run(
        Phase::Build,
        json!({"features_stuck": ["view_image"], "turns": [[completed("completed")]]}),
    )
    .await;
    let error = CodexSession::start(&r.cfg, &r.ctx)
        .await
        .err()
        .expect("an error");
    assert!(error.to_string().contains("view_image"), "{error}");
    assert!(
        r.dirs.read("args.json").is_empty(),
        "the app-server was never started"
    );
    r.server.shutdown().await;
}

/// With `AB_CODEX_REAL` set to the pinned Codex binary: the real `features list` is read,
/// switched off and checked, and the result matches the fixture of that version.
#[tokio::test]
async fn the_pinned_binary_can_be_limited_to_the_allowlist() {
    let Some(binary) = std::env::var_os("AB_CODEX_REAL") else {
        eprintln!("skipped: AB_CODEX_REAL is not set");
        return;
    };
    let r = run(Phase::Build, json!({})).await;
    let mut cfg = r.cfg.clone();
    cfg.binary = binary.into();
    let off = agents::codex_features_off(&cfg).await.unwrap();
    let expected = agents::codex_features_to_switch_off(&agents::codex_parse_features(REAL_LIST));
    assert_eq!(off, expected);
    assert!(off.iter().any(|f| f == "view_image"));
    r.server.shutdown().await;
}

#[tokio::test]
async fn unified_exec_may_stay_on_only_while_the_shell_tool_is_off() {
    let r = run(
        Phase::Build,
        json!({"account": signed_in(), "features_stuck": ["unified_exec"], "turns": [[completed("completed")]]}),
    )
    .await;
    let mut session = CodexSession::start(&r.cfg, &r.ctx).await.unwrap();
    session.close().await;
    r.server.shutdown().await;

    let r = run(
        Phase::Build,
        json!({"account": signed_in(), "features_stuck": ["unified_exec", "shell_tool"]}),
    )
    .await;
    let error = CodexSession::start(&r.cfg, &r.ctx)
        .await
        .err()
        .expect("an error");
    assert!(error.to_string().contains("shell_tool"), "{error}");
    r.server.shutdown().await;
}

fn local(base_url: &str, model: &str) -> CodexRoute {
    CodexRoute::Local(LocalModel {
        base_url: base_url.into(),
        model: model.into(),
        context_window: 32_768,
        api_key: Some("local-secret".into()),
    })
}

/// The value of one `-c key=value` override the app-server was started with.
fn override_value(args: &[String], key: &str) -> Option<String> {
    args.iter()
        .find_map(|a| a.strip_prefix(&format!("{key}=")))
        .map(|v| v.trim_matches('"').to_owned())
}

/// A stand-in model server that answers `GET /v1/models` with the key it was sent.
async fn model_server() -> String {
    use axum::http::HeaderMap;
    let app = axum::Router::new().route(
        "/v1/models",
        axum::routing::get(|headers: HeaderMap| async move {
            let key = headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned();
            format!("models for {key}")
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

/// On the local route Codex is pointed at the session's Responses adapter on 127.0.0.1, which
/// forwards to the person's server; the adapter goes when the session closes.
#[tokio::test]
async fn a_local_model_is_reached_through_the_sessions_adapter() {
    let upstream = model_server().await;
    let mut r = run(Phase::Build, json!({"turns": [[completed("completed")]]})).await;
    r.cfg.route = local(&upstream, "bonsai");
    let mut session = CodexSession::start(&r.cfg, &r.ctx).await.unwrap();
    let args: Vec<String> = serde_json::from_str(&r.dirs.read("args.json")).unwrap();
    let base = override_value(&args, "model_providers.local.base_url").unwrap();
    assert!(
        base.starts_with("http://127.0.0.1:") && base.ends_with("/v1"),
        "the adapter keeps the server's base path: {base}"
    );
    assert_ne!(base, upstream);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let answer = client
        .get(format!("{base}/models"))
        .header("authorization", "Bearer local-secret")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(answer, "models for Bearer local-secret");
    session.close().await;
    let addr = base.trim_start_matches("http://").trim_end_matches("/v1");
    assert!(
        tokio::net::TcpStream::connect(addr).await.is_err(),
        "the adapter closed with the session"
    );
    r.server.shutdown().await;
}

/// The catalog of the local route carries the local model, cloned from the template, in a file
/// of its own; a session on another route in the same run directory leaves that file alone.
#[tokio::test]
async fn the_local_routes_catalog_describes_the_local_model() {
    let catalog = json!({"models": [
        {"slug": "fake-code", "tool_mode": "code_mode_only", "priority": 1},
        {"slug": agents::CODEX_LOCAL_TEMPLATE, "apply_patch_tool_type": "freeform",
         "context_window": 272_000, "input_modalities": ["text", "image"], "priority": 2},
    ]});
    let mut r = run(
        Phase::Build,
        json!({"account": signed_in(), "catalog": catalog}),
    )
    .await;
    r.cfg.route = local("http://192.0.2.10:8080/v1", "bonsai");
    let mut session = CodexSession::start(&r.cfg, &r.ctx).await.unwrap();
    let args: Vec<String> = serde_json::from_str(&r.dirs.read("args.json")).unwrap();
    session.close().await;
    let path = std::path::PathBuf::from(override_value(&args, "model_catalog_json").unwrap());
    assert_eq!(
        path,
        r.dirs
            .run
            .join(agents::codex_local_catalog_file("bonsai", 32_768))
    );
    let text = std::fs::read_to_string(&path).unwrap();
    let models: Value = serde_json::from_str(&text).unwrap();
    let entry = models["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["slug"] == "bonsai")
        .expect("the local model has an entry")
        .clone();
    assert_eq!(entry["context_window"], 32_768);
    assert_eq!(entry["max_context_window"], 32_768);
    assert_eq!(entry["input_modalities"], json!(["text"]));
    assert_eq!(entry["apply_patch_tool_type"], "freeform");
    assert_eq!(entry["tool_mode"], "direct");
    assert_eq!(entry["priority"], 2, "cloned from the template");

    r.cfg.route = CodexRoute::ChatGpt;
    let ctx = run_context(&r.dirs.workspace, Phase::Build);
    let mut session = CodexSession::start(&r.cfg, &ctx).await.unwrap();
    session.close().await;
    let plain: Value = serde_json::from_str(
        &std::fs::read_to_string(r.dirs.run.join(agents::CODEX_CATALOG_FILE)).unwrap(),
    )
    .unwrap();
    assert!(
        !plain["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["slug"] == "bonsai")
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    r.server.shutdown().await;
}
