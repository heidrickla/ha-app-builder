//! A small MCP client over raw HTTP, for the fake agents: initialize, then call tools.
//! It speaks the Streamable HTTP transport as the real agents do, with the run's bearer
//! token, and reads either a JSON body or a server-sent event.
#![allow(clippy::disallowed_methods)]

use serde_json::{Value, json};
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

pub struct McpLite {
    host: String,
    path: String,
    token: String,
    session: Option<String>,
    next_id: u64,
}

impl McpLite {
    pub fn new(url: &str, token: &str) -> Self {
        let rest = url.strip_prefix("http://").expect("http url");
        let (host, path) = rest.split_once('/').expect("path");
        Self {
            host: host.to_owned(),
            path: format!("/{path}"),
            token: token.to_owned(),
            session: None,
            next_id: 1,
        }
    }

    pub fn initialize(&mut self) -> Result<(), String> {
        let body = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": "2025-03-26", "capabilities": {},
            "clientInfo": {"name": "fake-agent", "version": "0"}}});
        let reply = self.post(&body, Some(0))?;
        if reply.status != 200 {
            return Err(format!("initialize answered HTTP {}", reply.status));
        }
        self.session = reply.header("mcp-session-id");
        let note = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        self.post(&note, None)?;
        Ok(())
    }

    /// One JSON-RPC request; the `result` of the answer.
    pub fn rpc(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let reply = self.post(&body, Some(id))?;
        if reply.status != 200 {
            return Err(format!("{method} answered HTTP {}", reply.status));
        }
        let value = reply.json.ok_or("no JSON-RPC answer")?;
        if let Some(error) = value.get("error") {
            return Err(format!("JSON-RPC error {error}"));
        }
        Ok(value["result"].clone())
    }

    /// Calls a tool; returns whether it was an error result and its text.
    pub fn call(&mut self, tool: &str, args: &Value) -> Result<(bool, String), String> {
        let result = self.rpc("tools/call", &json!({"name": tool, "arguments": args}))?;
        let text = result["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        Ok((result["isError"].as_bool().unwrap_or(false), text))
    }

    fn post(&self, body: &Value, wait_for: Option<u64>) -> Result<Reply, String> {
        let payload = body.to_string();
        let mut request = format!(
            "POST {} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n",
            self.path,
            self.host,
            self.token,
            payload.len()
        );
        if let Some(session) = &self.session {
            let _ = write!(request, "Mcp-Session-Id: {session}\r\n");
        }
        request.push_str("\r\n");
        request.push_str(&payload);
        let mut stream = TcpStream::connect(&self.host).map_err(|e| e.to_string())?;
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .map_err(|e| e.to_string())?;
        stream
            .write_all(request.as_bytes())
            .map_err(|e| e.to_string())?;
        let mut raw = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let reply = parse(&raw, wait_for);
            if reply.complete(wait_for) {
                return Ok(reply);
            }
            match stream.read(&mut buf) {
                Ok(0) => return Ok(parse(&raw, wait_for)),
                Ok(n) => raw.extend_from_slice(&buf[..n]),
                Err(e) => return Err(format!("read: {e}")),
            }
        }
    }
}

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    json: Option<Value>,
    headers_done: bool,
}

impl Reply {
    fn header(&self, name: &str) -> Option<String> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    }

    fn complete(&self, wait_for: Option<u64>) -> bool {
        self.headers_done && ((wait_for.is_none() && self.status == 202) || self.json.is_some())
    }
}

fn parse(raw: &[u8], wait_for: Option<u64>) -> Reply {
    let text = String::from_utf8_lossy(raw);
    let Some((head, rest)) = text.split_once("\r\n\r\n") else {
        return Reply {
            status: 0,
            headers: vec![],
            json: None,
            headers_done: false,
        };
    };
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_owned()))
        .collect();
    let chunked = headers
        .iter()
        .any(|(k, v)| k == "transfer-encoding" && v.contains("chunked"));
    let body = if chunked {
        dechunk(rest)
    } else {
        rest.to_owned()
    };
    let mut json = None;
    if let Some(id) = wait_for {
        let candidates: Vec<&str> = if body.trim_start().starts_with('{') {
            vec![body.trim()]
        } else {
            body.lines()
                .filter_map(|l| l.strip_prefix("data:"))
                .map(str::trim)
                .collect()
        };
        for candidate in candidates {
            if let Ok(value) = serde_json::from_str::<Value>(candidate)
                && value["id"].as_u64() == Some(id)
            {
                json = Some(value);
            }
        }
    }
    Reply {
        status,
        headers,
        json,
        headers_done: true,
    }
}

fn dechunk(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some((size_line, after)) = rest.split_once("\r\n") {
        let Ok(size) = usize::from_str_radix(size_line.split(';').next().unwrap_or("").trim(), 16)
        else {
            break;
        };
        if size == 0 || after.len() < size {
            if after.len() >= size {
                break;
            }
            out.push_str(after);
            break;
        }
        out.push_str(&after[..size]);
        rest = after[size..].strip_prefix("\r\n").unwrap_or(&after[size..]);
    }
    out
}
