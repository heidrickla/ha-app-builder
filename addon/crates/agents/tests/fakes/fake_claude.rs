//! A stand-in for the `claude` executable: it speaks the protocols the runner uses, from a
//! fixture file in `CLAUDE_CONFIG_DIR`, so the runner is tested end to end without a provider.
//! It follows the real CLI in the one way that matters here: write permission goes to the
//! `approve_write` tool of the MCP server named in `--mcp-config`.
#![allow(clippy::disallowed_methods)]

#[path = "mcp_lite.rs"]
mod mcp_lite;

use mcp_lite::McpLite;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, Write};
use std::path::PathBuf;

fn config_dir() -> PathBuf {
    PathBuf::from(std::env::var("CLAUDE_CONFIG_DIR").expect("CLAUDE_CONFIG_DIR"))
}

fn fixture() -> Value {
    fs::read(config_dir().join("fake-claude.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| json!({}))
}

fn say(value: &Value) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{value}").expect("stdout");
    out.flush().expect("flush");
}

fn append(name: &str, value: &Value) {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(config_dir().join(name))
        .expect("log");
    writeln!(file, "{value}").expect("log");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("auth") => auth(&args[1..]),
        _ => print_mode(&args),
    }
}

fn auth(args: &[String]) {
    let fx = fixture();
    match args.first().map(String::as_str) {
        Some("status") => {
            let method = fx["auth_method"].as_str().unwrap_or("none");
            println!(
                "{}",
                json!({"loggedIn": method != "none", "authMethod": method})
            );
            std::process::exit(i32::from(method == "none"));
        }
        Some("login") => {
            println!(
                "Open this URL to sign in:\r\nhttps://example.test/oauth/authorize?code=true\r"
            );
            print!("Paste code here if prompted > ");
            std::io::stdout().flush().expect("flush");
            let mut line = String::new();
            std::io::stdin().lock().read_line(&mut line).expect("stdin");
            fs::write(config_dir().join("login-received.txt"), line.trim_end()).expect("record");
            println!("\r\nLogin successful.\r");
        }
        Some("logout") => {
            fs::write(config_dir().join("logged-out"), "1").expect("record");
        }
        _ => std::process::exit(2),
    }
}

fn print_mode(args: &[String]) {
    let arg_after = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .map(|i| args[i + 1].clone())
    };
    fs::write(config_dir().join("args.json"), json!(args).to_string()).expect("args");
    let keys: Vec<String> = std::env::vars().map(|(k, _)| k).collect();
    fs::write(config_dir().join("env-keys.json"), json!(keys).to_string()).expect("env");
    let fx = fixture();

    if arg_after("--output-format").as_deref() == Some("json") {
        println!("{}", fx["signin_result"]);
        return;
    }

    let mcp = arg_after("--mcp-config").and_then(|path| {
        let config: Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
        let server = &config["mcpServers"]["builder"];
        let token = server["headers"]["Authorization"]
            .as_str()?
            .strip_prefix("Bearer ")?
            .to_owned();
        let mut client = McpLite::new(server["url"].as_str()?, &token);
        client.initialize().ok()?;
        Some(client)
    });
    let status = if mcp.is_some() { "connected" } else { "failed" };
    let mut mcp = mcp;
    say(
        &json!({"type": "system", "subtype": "init", "session_id": "fake-session", "model": "fake-model",
        "mcp_servers": [{"name": "builder", "status": status}]}),
    );

    let rounds = fx["rounds"].as_array().cloned().unwrap_or_default();
    let mut round = 0;
    for line in std::io::stdin().lock().lines() {
        let line = line.expect("stdin");
        if line.trim().is_empty() {
            continue;
        }
        let message: Value = serde_json::from_str(&line).expect("a JSON user message");
        assert_eq!(message["type"], "user");
        append(
            "received.jsonl",
            &json!({"content": message["message"]["content"]}),
        );
        let steps = rounds
            .get(round)
            .or_else(|| rounds.last())
            .cloned()
            .unwrap_or_default();
        round += 1;
        for step in steps.as_array().cloned().unwrap_or_default() {
            run_step(&step, mcp.as_mut());
        }
    }
}

fn run_step(step: &Value, mcp: Option<&mut McpLite>) {
    if let Some(line) = step.get("emit") {
        say(line);
    } else if let Some(call) = step.get("mcp") {
        let client = mcp.expect("mcp connected");
        let result = client.call(call["tool"].as_str().expect("tool"), &call["args"]);
        append(
            "mcp-results.jsonl",
            &json!({"tool": call["tool"], "result": format!("{result:?}")}),
        );
    } else if let Some(ask) = step.get("permission") {
        let client = mcp.expect("mcp connected");
        let (_, text) = client
            .call("approve_write", &json!({"tool_name": ask["tool_name"], "input": ask["input"], "tool_use_id": "toolu_fake"}))
            .expect("approve_write answers");
        let verdict: Value =
            serde_json::from_str(&text).expect("the permission result is JSON text");
        append("decisions.jsonl", &verdict);
        if verdict["behavior"] == "allow" && ask["tool_name"] == "Write" {
            let path = ask["input"]["file_path"].as_str().expect("file_path");
            if let Some(parent) = std::path::Path::new(path).parent() {
                let _ = fs::create_dir_all(parent);
            }
            fs::write(path, ask["input"]["content"].as_str().unwrap_or_default()).expect("write");
        }
    } else if let Some(ms) = step.get("sleep_ms").and_then(Value::as_u64) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    } else if let Some(code) = step.get("exit").and_then(Value::as_i64) {
        std::process::exit(i32::try_from(code).unwrap_or(1));
    } else if step.get("hang").is_some() {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
}
