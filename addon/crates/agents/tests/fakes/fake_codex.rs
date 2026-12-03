//! A stand-in for `codex app-server`: JSON-RPC over stdio from a fixture file in
//! `CODEX_HOME`, so the runner and the sign-in are tested end to end without a provider.
#![allow(clippy::disallowed_methods)]

#[path = "mcp_lite.rs"]
mod mcp_lite;

use mcp_lite::McpLite;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, Write};
use std::path::PathBuf;

fn home() -> PathBuf {
    PathBuf::from(std::env::var("CODEX_HOME").expect("CODEX_HOME"))
}

fn fixture() -> Value {
    fs::read(home().join("fake-codex.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| json!({}))
}

fn send(value: &Value) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{value}").expect("stdout");
    out.flush().expect("flush");
}

fn append(name: &str, value: &Value) {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(home().join(name))
        .expect("log");
    writeln!(file, "{value}").expect("log");
}

struct Server {
    lines: std::io::Lines<std::io::StdinLock<'static>>,
    fx: Value,
    args: Vec<String>,
    account: Value,
    turn: usize,
}

/// `codex features list` as 0.164.0 prints it, with `-c features.X=false` applied the way Codex
/// applies it: a removed feature stays as it is.
fn print_features(args: &[String]) {
    let off: Vec<&str> = args
        .iter()
        .filter_map(|a| a.strip_prefix("features.")?.strip_suffix("=false"))
        .collect();
    let stuck: Vec<String> = fixture()["features_stuck"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    for line in include_str!("../fixtures/codex-0.164.0-features.txt").lines() {
        let mut words: Vec<&str> = line.split_whitespace().collect();
        let (Some(last), Some(name)) = (words.pop(), words.first().copied()) else {
            continue;
        };
        let removed = words.last() == Some(&"removed");
        let enabled =
            last == "true" && (removed || !off.contains(&name) || stuck.iter().any(|s| s == name));
        println!("{} {enabled}", words.join(" "));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("features") {
        print_features(&args);
        return;
    }
    if args.first().map(String::as_str) == Some("debug") {
        // `codex debug models --bundled`: a catalog whose models ask for code mode only.
        assert_eq!(args[1..], ["models", "--bundled"]);
        println!(
            "{}",
            fixture().get("catalog").cloned().unwrap_or_else(|| json!({
                "models": [
                    {"slug": "fake-code", "tool_mode": "code_mode_only", "priority": 1},
                    {"slug": "fake-plain", "priority": 2}
                ]
            }))
        );
        return;
    }
    assert_eq!(args.first().map(String::as_str), Some("app-server"));
    fs::write(home().join("args.json"), json!(args).to_string()).expect("args");
    let keys: Vec<String> = std::env::vars().map(|(k, _)| k).collect();
    fs::write(home().join("env-keys.json"), json!(keys).to_string()).expect("env");
    let fx = fixture();
    let mut server = Server {
        lines: std::io::stdin().lock().lines(),
        account: fx["account"].clone(),
        fx,
        args,
        turn: 0,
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
            "initialize" => reply(json!({"userAgent": "fake-codex/0"})),
            "account/read" => reply(json!({"account": self.account, "requiresOpenaiAuth": true})),
            "account/login/start" => self.login(message, &reply),
            "account/logout" => {
                self.account = Value::Null;
                reply(json!({}));
            }
            "thread/start" => {
                append("thread-params.jsonl", &message["params"]);
                reply(json!({"thread": {"id": "thr_1"}}));
            }
            "turn/start" => {
                append("turns.jsonl", &message["params"]);
                self.turn += 1;
                let turn_id = format!("turn_{}", self.turn);
                reply(json!({"turn": {"id": turn_id, "status": "inProgress"}}));
                self.run_turn(&turn_id);
            }
            "turn/interrupt" => reply(json!({})),
            _ => {}
        }
    }

    fn login(&mut self, message: &Value, reply: &dyn Fn(Value)) {
        match message["params"]["type"].as_str() {
            Some("apiKey") => {
                let key = message["params"]["apiKey"].as_str().unwrap_or_default();
                append(
                    "login.jsonl",
                    &json!({"type": "apiKey", "key_len": key.len()}),
                );
                self.account = json!({"type": "apiKey"});
                reply(json!({"type": "apiKey"}));
            }
            Some("chatgptDeviceCode") => {
                append("login.jsonl", &json!({"type": "chatgptDeviceCode"}));
                let code = self.fx["device_code"].clone();
                reply(
                    json!({"type": "chatgptDeviceCode", "loginId": code["loginId"],
                    "verificationUrl": code["verificationUrl"], "userCode": code["userCode"]}),
                );
                let success = self.fx["login_succeeds"].as_bool().unwrap_or(true);
                send(&json!({"method": "account/login/completed", "params": {
                    "loginId": code["loginId"], "success": success,
                    "error": if success { Value::Null } else { json!("device code expired") }}}));
                if success {
                    self.account = json!({"type": "chatgpt", "planType": "plus"});
                    send(
                        &json!({"method": "account/updated", "params": {"authMode": "chatgpt", "planType": "plus"}}),
                    );
                }
            }
            _ => reply(json!({})),
        }
    }

    fn run_turn(&mut self, turn_id: &str) {
        send(
            &json!({"method": "turn/started", "params": {"threadId": "thr_1", "turn": {"id": turn_id, "status": "inProgress"}}}),
        );
        let turns = self.fx["turns"].as_array().cloned().unwrap_or_default();
        let steps = turns
            .get(self.turn - 1)
            .or_else(|| turns.last())
            .cloned()
            .unwrap_or_default();
        let mut mcp: Option<McpLite> = None;
        for step in steps.as_array().cloned().unwrap_or_default() {
            if let Some(n) = step.get("notify") {
                send(&json!({"method": n["method"], "params": n["params"]}));
            } else if let Some(r) = step.get("request") {
                send(&json!({"id": 900, "method": r["method"], "params": r["params"]}));
                let answer = loop {
                    let Some(message) = self.read() else { return };
                    if message["id"] == 900 && message.get("method").is_none() {
                        break message;
                    }
                };
                append(
                    "decisions.jsonl",
                    &json!({"method": r["method"], "result": answer["result"], "error": answer["error"]}),
                );
                if answer["result"]["decision"] == "accept"
                    && let Some(w) = r.get("write_on_accept")
                {
                    let path = w["path"].as_str().expect("path");
                    if let Some(parent) = std::path::Path::new(path).parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    fs::write(path, w["content"].as_str().unwrap_or_default()).expect("write");
                }
            } else if let Some(call) = step.get("mcp") {
                let client = mcp.get_or_insert_with(|| self.mcp_client());
                let result = client.call(call["tool"].as_str().expect("tool"), &call["args"]);
                append(
                    "mcp-results.jsonl",
                    &json!({"tool": call["tool"], "result": format!("{result:?}")}),
                );
            } else if step.get("hang").is_some() {
                loop {
                    let Some(message) = self.read() else { return };
                    if message["method"] == "turn/interrupt" {
                        send(&json!({"id": message["id"], "result": {}}));
                        send(
                            &json!({"method": "turn/completed", "params": {"threadId": "thr_1", "turn": {"id": turn_id, "status": "interrupted"}}}),
                        );
                        return;
                    }
                }
            } else if let Some(code) = step.get("exit").and_then(Value::as_i64) {
                std::process::exit(i32::try_from(code).unwrap_or(1));
            }
        }
    }

    /// Reads the builder server's URL from the `-c` overrides and the token from the
    /// environment variable the override names.
    fn mcp_client(&self) -> McpLite {
        let value = |key: &str| {
            self.args
                .iter()
                .find_map(|a| {
                    a.strip_prefix(&format!("{key}="))
                        .map(|v| v.trim_matches('"').to_owned())
                })
                .expect(key)
        };
        let url = value("mcp_servers.builder.url");
        let var = value("mcp_servers.builder.bearer_token_env_var");
        let token = std::env::var(var).expect("token variable");
        let mut client = McpLite::new(&url, &token);
        client.initialize().expect("initialize");
        client
    }
}
