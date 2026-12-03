//! The tools the real Codex offers the model, read from the request it sends to a stand-in
//! Responses server. Runs only with `AB_CODEX_REAL` set to the pinned binary.
//!
//! Codex 0.164.0 marks most bundled models `tool_mode: code_mode_only`. Code mode then fails
//! closed without its host, and the builder's tools and `apply_patch` are hidden behind `exec`.
//! The builder runs Codex from a catalog with every tool mode `direct`; this test holds that to
//! the real binary, for every bundled model.
#![allow(clippy::disallowed_methods)]

mod common;

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agents::{AgentSession, CodexConfig, CodexRoute, CodexSession, LocalModel, Phase};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use common::{Dirs, mcp_server, run_context, until_turn_end};
use serde_json::{Value, json};

type Log = Arc<Mutex<Vec<(String, Value)>>>;

/// What the stand-in answers to the first sampling request, when a test wants a tool call.
type FirstTurn = Arc<Mutex<Option<String>>>;

#[derive(Clone)]
struct Responses {
    url: String,
    log: Log,
    first: FirstTurn,
}

const TURN: &str = concat!(
    "event: response.created\n",
    "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\"}}\n\n",
    "event: response.output_item.done\n",
    "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"message\",\"role\":\"assistant\",\"id\":\"msg_1\",\"content\":[{\"type\":\"output_text\",\"text\":\"Done.\"}]}}\n\n",
    "event: response.completed\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"usage\":{\"input_tokens\":1,\"input_tokens_details\":null,\"output_tokens\":1,\"output_tokens_details\":null,\"total_tokens\":2}}}\n\n",
);

async fn respond(State(state): State<Responses>, uri: Uri, body: Bytes) -> Response {
    let parsed = serde_json::from_slice(&body).unwrap_or(Value::Null);
    state
        .log
        .lock()
        .unwrap()
        .push((uri.path().to_owned(), parsed));
    if uri.path().ends_with("/responses") {
        let turn = state
            .first
            .lock()
            .unwrap()
            .take()
            .unwrap_or_else(|| TURN.to_owned());
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from(turn))
            .unwrap()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

/// A stand-in for a Responses endpoint that records every request.
async fn responses_server() -> Responses {
    let state = Responses {
        url: String::new(),
        log: Arc::default(),
        first: Arc::default(),
    };
    let app = Router::new().fallback(respond).with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    Responses { url, ..state }
}

/// The names of the tools a request offers, nested ones (an MCP namespace) included. Most models
/// get them in `tools`; a model on the lite Responses protocol gets them as `additional_tools`
/// items of `input`.
fn tool_names(request: &Value) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut stack: Vec<&Value> = request["tools"].as_array().into_iter().flatten().collect();
    for item in request["input"].as_array().into_iter().flatten() {
        stack.extend(item["tools"].as_array().into_iter().flatten());
    }
    while let Some(tool) = stack.pop() {
        if let Some(name) = tool["name"].as_str() {
            names.insert(name.to_owned());
        } else if let Some(kind) = tool["type"].as_str() {
            names.insert(format!("<{kind}>"));
        }
        stack.extend(tool["tools"].as_array().into_iter().flatten());
    }
    names
}

/// Everything the model may be offered, reviewed in Codex 0.164.0: the builder's own tools and
/// their namespaces, `apply_patch` (every patch asks the builder's write approval), Codex's
/// read-only listing of MCP resources, its questions to the person, and the clock. A closed list:
/// a tool a later Codex adds, `exec` among them, fails the test until someone has reviewed it.
const ALLOWED: [&str; 28] = [
    "app_current",
    "app_owned",
    "apply_patch",
    "approve_write",
    "clock",
    "curr_time",
    "decline",
    "functions",
    "ha_areas",
    "ha_config",
    "ha_entities",
    "ha_entity",
    "ha_services",
    "library_search",
    "list_mcp_resource_templates",
    "list_mcp_resources",
    "mcp__builder",
    "propose_plan",
    "read_mcp_resource",
    "request_user_input",
    "request_user_input_async",
    "run_checks",
    "workspace_list",
    "workspace_read",
    "workspace_search",
    "workspace_edit",
    "workspace_remove",
    "workspace_write",
];

/// What the model must be offered in the build phase: `apply_patch` and the builder's tools.
const REQUIRED: [&str; 8] = [
    "apply_patch",
    "workspace_write",
    "run_checks",
    "ha_entities",
    "workspace_read",
    "workspace_list",
    "workspace_search",
    "library_search",
];

/// Tools that run a command, or code that can; named so a failure says what came back.
const COMMAND_TOOLS: [&str; 7] = [
    "exec",
    "exec_command",
    "write_stdin",
    "shell",
    "shell_command",
    "local_shell",
    "wait",
];

fn bundled_slugs(binary: &std::ffi::OsStr) -> Vec<String> {
    let out = Command::new(binary)
        .args(["debug", "models", "--bundled"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let catalog: Value = serde_json::from_slice(&out.stdout).unwrap();
    catalog["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["slug"].as_str().unwrap().to_owned())
        .collect()
}

/// Starts a session on `slug`, sends one round, and returns what the model was offered.
async fn offered(
    server: &agents::McpServer,
    binary: &std::path::Path,
    slug: &str,
    dirs: &Dirs,
    run_as: Option<agents::RunAs>,
    fake: &Responses,
) -> (BTreeSet<String>, Vec<agents::AgentEvent>) {
    let (base_url, log) = (&fake.url, &fake.log);
    let ctx = run_context(&dirs.workspace, Phase::Build);
    let access = server.register_run(ctx.clone());
    let cfg = CodexConfig {
        binary: binary.to_path_buf(),
        workspace: dirs.workspace.clone(),
        home: dirs.home.clone(),
        codex_home: dirs.config.clone(),
        run_dir: dirs.run.clone(),
        route: CodexRoute::Local(LocalModel {
            base_url: base_url.clone(),
            model: slug.to_owned(),
            context_window: 128_000,
            api_key: None,
        }),
        client_id: String::new(),
        mcp: Some(access),
        instructions: "Build apps with the SDK.".into(),
        model: None,
        app_version: "0.1.0".into(),
        run_as,
        turn_timeout: Duration::from_secs(60),
    };
    log.lock().unwrap().clear();
    let mut session = CodexSession::start(&cfg, &ctx).await.unwrap();
    session.send_round("Build a clock app.").await.unwrap();
    let events = until_turn_end(&mut session).await;
    session.close().await;
    let requests = log.lock().unwrap().clone();
    let sampling: Vec<&Value> = requests
        .iter()
        .filter(|(path, _)| path.ends_with("/responses"))
        .map(|(_, body)| body)
        .collect();
    assert!(
        !sampling.is_empty(),
        "{slug}: no request reached the model: {requests:?}"
    );
    (tool_names(sampling[0]), events)
}

fn assert_reviewed(slug: &str, names: &BTreeSet<String>) {
    for tool in COMMAND_TOOLS {
        assert!(
            !names.contains(tool),
            "{slug}: {tool} is offered: {names:?}"
        );
    }
    for tool in REQUIRED {
        assert!(
            names.contains(tool),
            "{slug}: {tool} is not offered: {names:?}"
        );
    }
    let unreviewed: Vec<&String> = names
        .iter()
        .filter(|n| !ALLOWED.contains(&n.as_str()))
        .collect();
    assert!(
        unreviewed.is_empty(),
        "{slug}: tools nobody has reviewed: {unreviewed:?}"
    );
}

#[tokio::test]
async fn every_bundled_model_is_offered_the_builder_tools_and_no_command_tool() {
    let Some(binary) = std::env::var_os("AB_CODEX_REAL") else {
        eprintln!("skipped: AB_CODEX_REAL is not set");
        return;
    };
    let slugs = bundled_slugs(&binary);
    assert!(slugs.len() >= 5, "the bundled catalog lists {slugs:?}");
    let responses = responses_server().await;
    let server = mcp_server().await;
    for slug in &slugs {
        let dirs = Dirs::new();
        let (names, _) = offered(&server, binary.as_ref(), slug, &dirs, None, &responses).await;
        eprintln!("{slug}: {names:?}");
        assert_reviewed(slug, &names);
    }
    server.shutdown().await;
}

/// The add-on's own layout: Codex runs as uid 1001 from a `CODEX_HOME` that root owns, with a
/// read-only `config.toml` and the sticky bit, and still starts and offers the same tools.
#[tokio::test]
async fn codex_runs_as_the_agent_user_from_a_locked_home() {
    use std::os::unix::fs::{PermissionsExt, chown};
    let Some(binary) = std::env::var_os("AB_CODEX_REAL") else {
        eprintln!("skipped: AB_CODEX_REAL is not set");
        return;
    };
    if std::fs::metadata("/proc/self").is_ok_and(|m| std::os::unix::fs::MetadataExt::uid(&m) != 0) {
        eprintln!("skipped: needs root");
        return;
    }
    let dirs = Dirs::new();
    let open = |path: &std::path::Path| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    open(dirs.tmp.path());
    // The pinned binary where uid 1001 can run it, as in the image.
    let copy = dirs.tmp.path().join("codex");
    std::fs::copy(&binary, &copy).unwrap();
    open(&copy);
    for dir in [&dirs.workspace, &dirs.home] {
        chown(dir, Some(1001), Some(1001)).unwrap();
    }
    let agent = agents::RunAs {
        uid: 1001,
        gid: 1001,
    };
    common::protect_codex_home(&dirs.config, Some(agent)).unwrap();
    chown(&dirs.run, Some(0), Some(1001)).unwrap();
    std::fs::set_permissions(&dirs.run, std::fs::Permissions::from_mode(0o750)).unwrap();
    let responses = responses_server().await;
    let server = mcp_server().await;
    let (names, _) = offered(&server, &copy, "gpt-5.5", &dirs, Some(agent), &responses).await;
    assert_reviewed("gpt-5.5 as uid 1001", &names);
    let config = std::fs::read_to_string(dirs.config.join("config.toml")).unwrap();
    assert_eq!(
        config,
        agents::CODEX_HOME_CONFIG,
        "Codex rewrote its config"
    );
    server.shutdown().await;
}

/// A turn in which the model calls `apply_patch` to add a file.
fn patch_turn(path: &str) -> String {
    let diff = format!("*** Begin Patch\n*** Add File: {path}\n+hello\n*** End Patch\n");
    let done = json!({
        "type": "response.output_item.done",
        "item": {"type": "custom_tool_call", "call_id": "call_1", "name": "apply_patch", "input": diff}
    });
    format!(
        "event: response.created\ndata: {{\"type\":\"response.created\",\"response\":{{\"id\":\"resp_p\"}}}}\n\n\
         event: response.output_item.done\ndata: {done}\n\n\
         event: response.completed\ndata: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp_p\",\"usage\":{{\"input_tokens\":1,\"input_tokens_details\":null,\"output_tokens\":1,\"output_tokens_details\":null,\"total_tokens\":2}}}}}}\n\n"
    )
}

/// The approval path the builder's write approval depends on: with the thread's approval policy
/// and the external sandbox Codex 0.164.0 is given, a patch still asks the builder instead of
/// being applied by Codex on its own authority.
#[tokio::test]
async fn a_patch_asks_the_builders_write_approval_before_anything_is_written() {
    let Some(binary) = std::env::var_os("AB_CODEX_REAL") else {
        eprintln!("skipped: AB_CODEX_REAL is not set");
        return;
    };
    let dirs = Dirs::new();
    let responses = responses_server().await;
    *responses.first.lock().unwrap() = Some(patch_turn("hello.txt"));
    let server = mcp_server().await;
    let (_, events) = offered(&server, binary.as_ref(), "gpt-5.5", &dirs, None, &responses).await;
    let writes: Vec<(bool, String)> = events
        .iter()
        .filter_map(|e| match e {
            agents::AgentEvent::Write { allowed, path, .. } => Some((*allowed, path.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(writes, [(true, "hello.txt".to_owned())], "{events:?}");
    assert_eq!(
        std::fs::read_to_string(dirs.workspace.join("hello.txt")).unwrap(),
        "hello\n"
    );
    server.shutdown().await;
}

/// A turn in which a llama.cpp-style server calls `apply_patch` as the function tool the adapter
/// offered it: a `function_call` whose arguments carry the patch as `input`.
fn function_patch_turn(path: &str) -> String {
    let diff = format!("*** Begin Patch\n*** Add File: {path}\n+hello\n*** End Patch\n");
    let arguments = json!({ "input": diff }).to_string();
    let item = json!({"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "apply_patch", "arguments": arguments, "status": "completed"});
    let added = json!({"type": "response.output_item.added", "output_index": 0, "item": {"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "apply_patch", "arguments": "", "status": "in_progress"}});
    let delta = json!({"type": "response.function_call_arguments.delta", "item_id": "fc_1", "output_index": 0, "delta": arguments});
    let done = json!({"type": "response.output_item.done", "output_index": 0, "item": item});
    let completed = json!({"type": "response.completed", "response": {"id": "resp_f", "output": [item], "usage": {"input_tokens": 1, "input_tokens_details": null, "output_tokens": 1, "output_tokens_details": null, "total_tokens": 2}}});
    let mut stream = String::new();
    for event in [added, delta, done, completed] {
        let kind = event["type"].as_str().unwrap();
        write!(stream, "event: {kind}\ndata: {event}\n\n").unwrap();
    }
    stream
}

/// The local route end to end with the real binary: a model the bundled catalog does not list
/// is offered `apply_patch` (as a function tool, through the session's adapter), gets one system
/// message, and its function call of `apply_patch` becomes a file change through the builder's
/// write approval.
#[tokio::test]
async fn a_local_model_outside_the_catalog_writes_through_apply_patch() {
    let Some(binary) = std::env::var_os("AB_CODEX_REAL") else {
        eprintln!("skipped: AB_CODEX_REAL is not set");
        return;
    };
    let dirs = Dirs::new();
    let responses = responses_server().await;
    *responses.first.lock().unwrap() = Some(function_patch_turn("hello.txt"));
    let server = mcp_server().await;
    let (names, events) =
        offered(&server, binary.as_ref(), "bonsai", &dirs, None, &responses).await;
    assert_reviewed("bonsai", &names);
    let requests = responses.log.lock().unwrap().clone();
    let first = &requests
        .iter()
        .find(|(path, _)| path.ends_with("/responses"))
        .unwrap()
        .1;
    let patch = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "apply_patch")
        .unwrap();
    assert_eq!(patch["type"], "function", "{patch}");
    assert!(
        first["instructions"]
            .as_str()
            .is_some_and(|i| !i.is_empty())
    );
    assert!(
        !first["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| matches!(i["role"].as_str(), Some("developer" | "system"))),
        "{first}"
    );
    let writes: Vec<(bool, String)> = events
        .iter()
        .filter_map(|e| match e {
            agents::AgentEvent::Write { allowed, path, .. } => Some((*allowed, path.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(writes, [(true, "hello.txt".to_owned())], "{events:?}");
    assert_eq!(
        std::fs::read_to_string(dirs.workspace.join("hello.txt")).unwrap(),
        "hello\n"
    );
    // The second request carries the call back to the model as a function call and its output.
    let second = &requests
        .iter()
        .filter(|(path, _)| path.ends_with("/responses"))
        .nth(1)
        .expect("Codex sent the patch's result back")
        .1;
    let kinds: Vec<&str> = second["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["type"].as_str())
        .collect();
    assert!(
        kinds.contains(&"function_call") && kinds.contains(&"function_call_output"),
        "{kinds:?}"
    );
    assert!(
        !kinds.iter().any(|k| k.starts_with("custom_tool_call")),
        "{kinds:?}"
    );
    server.shutdown().await;
}

/// A turn whose only output is `item`, complete.
fn item_turn(item: &Value) -> String {
    let done = json!({"type": "response.output_item.done", "output_index": 0, "item": item});
    let completed = json!({"type": "response.completed", "response": {"id": "resp_n", "output": [item], "usage": {"input_tokens": 1, "input_tokens_details": null, "output_tokens": 1, "output_tokens_details": null, "total_tokens": 2}}});
    let mut stream = String::new();
    for event in [done, completed] {
        let kind = event["type"].as_str().unwrap();
        write!(stream, "event: {kind}\ndata: {event}\n\n").unwrap();
    }
    stream
}

/// llama.cpp skips Codex's MCP namespace, so the adapter offers the builder's tools on their own
/// and the model calls one by its bare name; Codex runs it only once the call names the namespace
/// again (0.164.0 answers "unsupported call" to the bare name).
#[tokio::test]
async fn a_local_models_plain_call_of_a_builder_tool_runs_it() {
    let Some(binary) = std::env::var_os("AB_CODEX_REAL") else {
        eprintln!("skipped: AB_CODEX_REAL is not set");
        return;
    };
    let dirs = Dirs::new();
    let responses = responses_server().await;
    let call = json!({"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "ha_areas", "arguments": "{}", "status": "completed"});
    *responses.first.lock().unwrap() = Some(item_turn(&call));
    let server = mcp_server().await;
    let (_, events) = offered(&server, binary.as_ref(), "bonsai", &dirs, None, &responses).await;
    let requests = responses.log.lock().unwrap().clone();
    let first = &requests
        .iter()
        .find(|(path, _)| path.ends_with("/responses"))
        .unwrap()
        .1;
    let tools = first["tools"].as_array().unwrap();
    assert!(tools.iter().all(|t| t["type"] == "function"), "{tools:?}");
    assert!(tools.iter().any(|t| t["name"] == "ha_areas"), "{tools:?}");
    let ran: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            agents::AgentEvent::ToolUse { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(ran, ["ha_areas"], "{events:?}");
    let second = &requests
        .iter()
        .filter(|(path, _)| path.ends_with("/responses"))
        .nth(1)
        .expect("Codex sent the call's result back")
        .1;
    let output = second["input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["type"] == "function_call_output")
        .unwrap();
    assert!(
        output["output"]
            .as_str()
            .is_some_and(|o| o.contains("Kitchen")),
        "{output}"
    );
    server.shutdown().await;
}
