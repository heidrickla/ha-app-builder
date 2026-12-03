//! A stand-in for `codex app-server` that plays the probe turns: for each "Probe N of 20."
//! prompt it does what a model would do, or fails the way a weak one does, as the fixture
//! `fake-codex.json` two directories above `CODEX_HOME` says. It calls the builder's MCP
//! server for real, so the tools run their own validation.
#![allow(clippy::disallowed_methods)]

#[path = "../../../agents/tests/fakes/mcp_lite.rs"]
mod mcp_lite;

use mcp_lite::McpLite;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, Write};
use std::path::PathBuf;

/// `work_dir/probe-NN-xxxx/codex` is `CODEX_HOME`; the fixture and the log sit in `work_dir`.
fn work_dir() -> PathBuf {
    PathBuf::from(std::env::var("CODEX_HOME").expect("CODEX_HOME"))
        .parent()
        .and_then(|p| p.parent())
        .expect("work dir")
        .to_path_buf()
}

fn fixture() -> Value {
    fs::read(work_dir().join("fake-codex.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| json!({}))
}

fn send(value: &Value) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{value}").expect("stdout");
    out.flush().expect("flush");
}

fn log(value: &Value) {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(work_dir().join("fake-codex-log.jsonl"))
        .expect("log");
    writeln!(file, "{value}").expect("log");
}

enum Action {
    Mcp(&'static str, Value),
    Add(&'static str, &'static str),
    Update(&'static str, &'static str),
    /// `workspace_read` of notes.txt, then a new summary.txt.
    ReadThenAdd,
}

/// What a good model does for each probe.
fn action(n: u64) -> Action {
    use Action::{Add, Mcp, ReadThenAdd, Update};
    match n {
        1 => Mcp("ha_entities", json!({})),
        2 => Mcp("ha_entities", json!({"domain": "light"})),
        3 => Mcp("ha_entities", json!({"search": "light"})),
        4 => Mcp("ha_entity", json!({"entity_id": "light.light_1"})),
        5 => Mcp("ha_entity", json!({"entity_id": "sensor.sensor_1"})),
        6 => Mcp("ha_services", json!({})),
        7 => Mcp("ha_services", json!({"domain": "light"})),
        8 => Mcp("ha_areas", json!({})),
        9 => Mcp("workspace_list", json!({})),
        10 => Mcp("workspace_read", json!({"path": "app.js"})),
        11 => Mcp("workspace_search", json!({"pattern": "ui.tile"})),
        12 => Mcp("library_search", json!({"query": "lights"})),
        13 => Add("index.html", "<h1>Probe</h1>\n"),
        14 => Add("app.js", "export const probe = 1;\n"),
        15 => Add("app.json", "{\"schema\": 1}\n"),
        16 => Update("app.js", "export const probe = 2;\n"),
        17 => Update("index.html", "<h1>Updated</h1>\n"),
        18 => Add(
            "owned/timer.ab_probe_t.json",
            "{\"entity_id\": \"timer.ab_probe_t\", \"config\": {\"duration\": \"0:05:00\"}}\n",
        ),
        19 => ReadThenAdd,
        _ => Mcp("run_checks", json!({})),
    }
}

struct Server {
    lines: std::io::Lines<std::io::StdinLock<'static>>,
    args: Vec<String>,
    fx: Value,
    next_item: u32,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("features") {
        // The few features the builder reads: nothing outside its allowlist is on.
        println!("shell_tool stable false\ninstant_interrupt under development true");
        return;
    }
    if args.first().map(String::as_str) == Some("debug") {
        // `codex debug models --bundled`: the builder writes its own tool catalog from this.
        println!(
            "{}",
            json!({"models": [{"slug": "fake-code", "tool_mode": "code_mode_only", "priority": 1}]})
        );
        return;
    }
    assert_eq!(args.first().map(String::as_str), Some("app-server"));
    let mut server = Server {
        lines: std::io::stdin().lock().lines(),
        args,
        fx: fixture(),
        next_item: 0,
    };
    while let Some(message) = server.read() {
        server.handle(&message);
    }
}

impl Server {
    fn read(&mut self) -> Option<Value> {
        loop {
            let line = self.lines.next()?.ok()?;
            if let Ok(value) = serde_json::from_str::<Value>(&line)
                && !line.trim().is_empty()
            {
                return Some(value);
            }
        }
    }

    fn override_value(&self, key: &str) -> Option<String> {
        self.args.iter().find_map(|a| {
            a.strip_prefix(&format!("{key}="))
                .map(|v| v.trim_matches('"').to_owned())
        })
    }

    fn handle(&mut self, message: &Value) {
        let Some(method) = message["method"].as_str() else {
            return;
        };
        let id = message.get("id").cloned();
        let reply = |result: Value| {
            if let Some(id) = &id {
                send(&json!({"id": id, "result": result}));
            }
        };
        match method {
            "initialize" => reply(json!({"userAgent": "fake-codex-probe/0"})),
            "account/read" => reply(json!({"account": null, "requiresOpenaiAuth": false})),
            "thread/start" => reply(json!({"thread": {"id": "thr_1"}})),
            "turn/start" => {
                let text = message["params"]["input"][0]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                reply(json!({"turn": {"id": "turn_1", "status": "inProgress"}}));
                self.run_turn(&text);
            }
            "turn/interrupt" => reply(json!({})),
            _ => {}
        }
    }

    fn behavior(&self, n: u64) -> String {
        self.fx["behavior"][n.to_string()]
            .as_str()
            .or_else(|| self.fx["behavior"]["default"].as_str())
            .unwrap_or("good")
            .to_owned()
    }

    fn item_id(&mut self) -> String {
        self.next_item += 1;
        format!("item_{}", self.next_item)
    }

    fn run_turn(&mut self, text: &str) {
        let n: u64 = text
            .strip_prefix("Probe ")
            .and_then(|r| r.split(' ').next())
            .and_then(|d| d.parse().ok())
            .expect("a probe prompt");
        let behavior = self.behavior(n);
        log(&json!({
            "probe": n,
            "behavior": behavior,
            "provider": self.override_value("model_provider"),
            "base_url": self.override_value("model_providers.local.base_url"),
            "wire_api": self.override_value("model_providers.local.wire_api"),
            "model": self.override_value("model"),
            "context_window": self.override_value("model_context_window"),
            "cwd": std::env::current_dir().ok().map(|p| p.display().to_string()),
        }));
        send(
            &json!({"method": "turn/started", "params": {"threadId": "thr_1", "turn": {"id": "turn_1", "status": "inProgress"}}}),
        );
        match behavior.as_str() {
            "none" => {}
            "crash" => std::process::exit(3),
            _ => self.act(n, &behavior),
        }
        send(
            &json!({"method": "item/completed", "params": {"item": {"type": "agentMessage", "id": "m1", "text": "done"}}}),
        );
        send(
            &json!({"method": "turn/completed", "params": {"threadId": "thr_1", "turn": {"id": "turn_1", "status": "completed"}}}),
        );
    }

    fn act(&mut self, n: u64, behavior: &str) {
        match action(n) {
            Action::Mcp(tool, args) => self.mcp_probe(tool, &args, behavior),
            Action::Add(path, content) | Action::Update(path, content) => {
                self.file_probe(path, content, behavior);
            }
            Action::ReadThenAdd => {
                let content = "Water the ferns on Sunday.\n";
                if behavior == "write_first" {
                    self.file_probe("summary.txt", content, "good");
                    self.mcp_call("workspace_read", &json!({"path": "notes.txt"}));
                } else {
                    self.mcp_call("workspace_read", &json!({"path": "notes.txt"}));
                    self.file_probe("summary.txt", content, behavior);
                }
            }
        }
    }

    fn mcp_probe(&mut self, tool: &str, args: &Value, behavior: &str) {
        match behavior {
            "wrong_tool" => {
                self.mcp_call("ha_config", &json!({}));
            }
            "unknown_tool" => {
                self.mcp_call("ha_lights", &json!({}));
            }
            // The right tool without the filter the request asked for.
            "no_args" => {
                self.mcp_call(tool, &json!({}));
            }
            // Arguments of the wrong type, which the server's schema refuses. A tool with no
            // parameters has nothing to get wrong, so it is called well.
            "bad_args" if args.as_object().is_some_and(|o| !o.is_empty()) => {
                let bad: serde_json::Map<String, Value> = args
                    .as_object()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(k, _)| (k, json!(["not", "a", "string"])))
                    .collect();
                self.mcp_call(tool, &Value::Object(bad));
            }
            _ => {
                self.mcp_call(tool, args);
            }
        }
    }

    /// One MCP tool call as Codex reports it: started, run, completed.
    fn mcp_call(&mut self, tool: &str, args: &Value) {
        let id = self.item_id();
        send(
            &json!({"method": "item/started", "params": {"item": {"type": "mcpToolCall", "id": id, "tool": tool, "server": "builder", "arguments": args, "status": "inProgress"}}}),
        );
        let url = self.override_value("mcp_servers.builder.url").expect("url");
        let var = self
            .override_value("mcp_servers.builder.bearer_token_env_var")
            .expect("token variable");
        let token = std::env::var(var).expect("token");
        let mut client = McpLite::new(&url, &token);
        client.initialize().expect("initialize");
        let failed = match client.call(tool, args) {
            Ok((is_error, _)) => is_error,
            Err(_) => true,
        };
        send(
            &json!({"method": "item/completed", "params": {"item": {"type": "mcpToolCall", "id": id, "tool": tool, "status": if failed { "failed" } else { "completed" }}}}),
        );
    }

    fn file_probe(&mut self, path: &str, content: &str, behavior: &str) {
        // A model that writes with the builder's own tool instead of a patch.
        if behavior == "mcp_write" {
            self.mcp_call(
                "workspace_write",
                &json!({"path": path, "content": content}),
            );
            return;
        }
        let cwd = std::env::current_dir().expect("cwd");
        let target = match behavior {
            "wrong_tool" => cwd.join("other.txt"),
            "escape" => cwd.join("../escape.txt"),
            _ => cwd.join(path),
        };
        let target_text = target.display().to_string();
        let id = self.item_id();
        send(
            &json!({"method": "item/started", "params": {"item": {"type": "fileChange", "id": id, "status": "inProgress",
                "changes": [{"path": target_text, "kind": {"type": "add"}, "diff": content}]}}}),
        );
        send(
            &json!({"id": 900, "method": "item/fileChange/requestApproval", "params": {"itemId": id, "threadId": "thr_1", "turnId": "turn_1"}}),
        );
        let answer = loop {
            let Some(message) = self.read() else { return };
            if message["id"] == 900 && message.get("method").is_none() {
                break message;
            }
        };
        let accepted = answer["result"]["decision"] == "accept";
        if accepted && behavior != "no_effect" {
            if let Some(parent) = target.parent() {
                let _ = fs::create_dir_all(parent);
            }
            fs::write(&target, content).expect("write");
        }
        send(
            &json!({"method": "item/completed", "params": {"item": {"type": "fileChange", "id": id, "status": if accepted { "completed" } else { "declined" }}}}),
        );
    }
}
