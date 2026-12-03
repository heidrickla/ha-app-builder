//! The Responses adapter of the local route (architecture section 10): a small HTTP server on
//! 127.0.0.1 between Codex and the person's model server. llama.cpp turns every developer message
//! into a system message, which Qwen-style chat templates refuse after the first, and it skips
//! custom (freeform) tools, so the model never sees `apply_patch`. The adapter folds the leading
//! developer messages into `instructions`, offers each custom tool as a function tool with one
//! string parameter `input`, and turns the model's calls of those tools back into custom tool
//! calls. Everything else passes through as it is, and answers stream through as they arrive.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, Once, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::error::{Error, Result};

/// How a call the model makes is turned back into the call Codex offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Back {
    /// A custom tool offered as a function: the call becomes a custom tool call.
    Custom,
    /// A namespace's tool offered on its own: the call names the namespace and the tool again.
    Namespaced { namespace: String, name: String },
}

/// The tools whose calls are turned back, by the name the model calls them.
pub(crate) type Calls = HashMap<String, Back>;

/// The largest request body the adapter reads; a Codex request carries the whole history.
const MAX_REQUEST: usize = 64 << 20;

/// The largest answer that is not a stream the adapter reads whole to rewrite.
const MAX_ANSWER: usize = 64 << 20;

/// The request headers that reach the model server: the key Codex sends and the body's type.
/// Codex's session, thread and installation headers stay behind.
const REQUEST_HEADERS: [HeaderName; 4] = [
    header::AUTHORIZATION,
    header::CONTENT_TYPE,
    header::CONTENT_ENCODING,
    header::ACCEPT,
];

/// The answer headers that describe one hop, not the answer.
const HOP_HEADERS: [HeaderName; 7] = [
    header::CONNECTION,
    header::CONTENT_LENGTH,
    header::TRANSFER_ENCODING,
    header::TE,
    header::TRAILER,
    header::UPGRADE,
    header::PROXY_AUTHENTICATE,
];

/// The adapter for one Codex session. Dropping it stops the server: open answers end and the
/// listener closes.
pub(crate) struct Adapter {
    addr: SocketAddr,
    /// The model server's base path (`/v1`), which the adapter's base URL keeps.
    path: String,
    stop: CancellationToken,
    task: Option<JoinHandle<()>>,
    trail: Arc<Mutex<Trail>>,
}

#[derive(Debug)]
struct Upstream {
    client: reqwest::Client,
    /// The model server's scheme, host and port.
    origin: String,
    /// The path of the Responses endpoint, the one path whose bodies are rewritten.
    responses: String,
    stop: CancellationToken,
    /// What the latest request's history shows the model doing.
    trail: Arc<Mutex<Trail>>,
}

/// The model's tool calls in the session so far, by tool, and the last answer one got: what a
/// turn that does not end was spent on.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Trail {
    /// Each tool's name and how many calls it has, in the order first called.
    pub calls: Vec<(String, u32)>,
    /// The tool of the last answered call and that answer, shortened.
    pub last: Option<(String, String)>,
}

/// The longest a tool's answer is quoted, in characters.
const ANSWER_MAX: usize = 200;

impl Trail {
    /// Reads Codex's request: the call items and their answers in its `input`.
    pub fn of(body: &Value) -> Self {
        let mut trail = Self::default();
        let Some(items) = body.get("input").and_then(Value::as_array) else {
            return trail;
        };
        let mut names: HashMap<&str, &str> = HashMap::new();
        for item in items {
            match item.get("type").and_then(Value::as_str) {
                Some("function_call" | "custom_tool_call") => {
                    let name = item.get("name").and_then(Value::as_str).unwrap_or("?");
                    if let Some(id) = item.get("call_id").and_then(Value::as_str) {
                        names.insert(id, name);
                    }
                    match trail.calls.iter_mut().find(|(n, _)| n == name) {
                        Some((_, count)) => *count += 1,
                        None => trail.calls.push((name.to_owned(), 1)),
                    }
                }
                Some("function_call_output" | "custom_tool_call_output") => {
                    let name = item
                        .get("call_id")
                        .and_then(Value::as_str)
                        .and_then(|id| names.get(id))
                        .copied()
                        .unwrap_or("?");
                    let text = item.get("output").map(answer_text).unwrap_or_default();
                    let mut text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    if text.chars().count() > ANSWER_MAX {
                        text = text.chars().take(ANSWER_MAX).collect::<String>() + "...";
                    }
                    trail.last = Some((name.to_owned(), text));
                }
                _ => {}
            }
        }
        trail
    }

    /// One sentence for the person: the three most called tools and the last answer.
    pub fn sentence(&self) -> String {
        if self.calls.is_empty() {
            return "The model made no tool call.".to_owned();
        }
        let mut calls = self.calls.clone();
        calls.sort_by_key(|c| std::cmp::Reverse(c.1));
        let mut named: Vec<String> = calls
            .iter()
            .take(3)
            .map(|(name, n)| format!("{name} {n} {}", if *n == 1 { "time" } else { "times" }))
            .collect();
        if calls.len() > 3 {
            named.push(format!("{} other tools", calls.len() - 3));
        }
        let called = format!("The model called {}.", named.join(", "));
        match &self.last {
            Some((name, answer)) => format!("{called} The last answer, to {name}: \"{answer}\""),
            None => called,
        }
    }
}

/// An output's text: a string as it is, a list of parts as their texts joined.
fn answer_text(output: &Value) -> String {
    match output {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" "),
        other => other.to_string(),
    }
}

fn ensure_crypto() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

impl Adapter {
    /// Binds a random port on 127.0.0.1 and forwards to `base_url` (the model server's, ending
    /// in `/v1`). The adapter's own base URL has the same path, so a path Codex asks for reaches
    /// the same path on the model server.
    ///
    /// # Errors
    /// The URL is not an HTTP URL, the port cannot be bound or the HTTP client cannot be built.
    pub async fn start(base_url: &str) -> Result<Self> {
        let url = reqwest::Url::parse(base_url)
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
            .ok_or_else(|| Error::Config("the local model's URL is not an HTTP URL".into()))?;
        let path = url.path().trim_end_matches('/').to_owned();
        let mut origin = url;
        origin.set_path("");
        origin.set_query(None);
        origin.set_fragment(None);
        let origin = origin.as_str().trim_end_matches('/').to_owned();
        ensure_crypto();
        // A redirect would carry the key to whatever host it names, so none is followed.
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| Error::Config(format!("the local model client: {}", e.without_url())))?;
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?;
        let addr = listener.local_addr()?;
        let stop = CancellationToken::new();
        let trail: Arc<Mutex<Trail>> = Arc::default();
        let upstream = Arc::new(Upstream {
            client,
            origin,
            responses: format!("{path}/responses"),
            stop: stop.clone(),
            trail: trail.clone(),
        });
        let app = Router::new().fallback(forward).with_state(upstream);
        let signal = stop.clone();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move { signal.cancelled().await })
                .await;
        });
        Ok(Self {
            addr,
            path,
            stop,
            task: Some(task),
            trail,
        })
    }

    /// What the model's calls have been in this session, from the latest request Codex sent.
    pub fn trail(&self) -> Trail {
        self.trail
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The base URL Codex is given: it appends `/responses` and `/models`.
    pub fn base_url(&self) -> String {
        format!("http://{}{}", self.addr, self.path)
    }

    #[cfg(test)]
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Stops the server and waits for it: open answers end, the listener closes.
    pub async fn shutdown(mut self) {
        self.stop.cancel();
        if let Some(mut task) = self.task.take()
            && tokio::time::timeout(Duration::from_secs(5), &mut task)
                .await
                .is_err()
        {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        // Every handler and answer stream watches the token, so the server's graceful shutdown
        // ends at once and its task with it.
        self.stop.cancel();
    }
}

async fn forward(State(upstream): State<Arc<Upstream>>, request: Request) -> Response {
    let stop = upstream.stop.clone();
    tokio::select! {
        response = exchange(&upstream, request) => response,
        () = stop.cancelled() => {
            (StatusCode::SERVICE_UNAVAILABLE, "The session is closing.").into_response()
        }
    }
}

async fn exchange(upstream: &Upstream, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts
        .uri
        .path_and_query()
        .map_or("/", axum::http::uri::PathAndQuery::as_str);
    let url = format!("{}{path}", upstream.origin);
    let Ok(mut body) = axum::body::to_bytes(body, MAX_REQUEST).await else {
        return (StatusCode::PAYLOAD_TOO_LARGE, "The request is too large.").into_response();
    };
    let mut headers = HeaderMap::new();
    for name in REQUEST_HEADERS {
        for value in parts.headers.get_all(&name) {
            headers.append(name.clone(), value.clone());
        }
    }
    let encoded = parts.headers.contains_key(header::CONTENT_ENCODING);
    let mut custom = Calls::new();
    if parts.method == Method::POST
        && parts.uri.path() == upstream.responses
        && !encoded
        && let Ok(mut value) = serde_json::from_slice::<Value>(&body)
        && value.is_object()
    {
        *upstream
            .trail
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Trail::of(&value);
        custom = adapt_request(&mut value);
        body = Bytes::from(value.to_string());
    }
    let sent = upstream
        .client
        .request(parts.method, url)
        .headers(headers)
        .body(body)
        .send()
        .await;
    let answer = match sent {
        Ok(answer) => answer,
        Err(error) => {
            return (
                StatusCode::BAD_GATEWAY,
                format!("The model server did not answer: {}", error.without_url()),
            )
                .into_response();
        }
    };
    reply(answer, custom, upstream.stop.clone()).await
}

/// The model server's answer for Codex: as it came, with the custom tools' calls turned back.
async fn reply(answer: reqwest::Response, custom: Calls, stop: CancellationToken) -> Response {
    let status = answer.status();
    let mut headers = answer.headers().clone();
    for name in HOP_HEADERS {
        headers.remove(name);
    }
    let kind = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    // An answer whose body is encoded is not read: it passes as it is.
    let rewrite = status.is_success()
        && !custom.is_empty()
        && !headers.contains_key(header::CONTENT_ENCODING);
    let body = if rewrite && kind.starts_with("application/json") {
        match read_whole(answer).await {
            Ok(bytes) => Body::from(rewrite_answer(&bytes, &custom)),
            Err(message) => return (StatusCode::BAD_GATEWAY, message).into_response(),
        }
    } else {
        let sse =
            (rewrite && kind.starts_with("text/event-stream")).then(|| SseRewriter::new(custom));
        stream(answer, sse, stop)
    };
    let mut response = Response::new(body);
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

async fn read_whole(mut answer: reqwest::Response) -> std::result::Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = answer
        .chunk()
        .await
        .map_err(|e| format!("The model server's answer broke off: {}", e.without_url()))?
    {
        if bytes.len() + chunk.len() > MAX_ANSWER {
            return Err("The model server's answer is too large.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn rewrite_answer(bytes: &[u8], custom: &Calls) -> Vec<u8> {
    match serde_json::from_slice::<Value>(bytes) {
        Ok(mut value) => {
            if adapt_output(&mut value, custom) {
                value.to_string().into_bytes()
            } else {
                bytes.to_vec()
            }
        }
        Err(_) => bytes.to_vec(),
    }
}

struct Streaming {
    answer: reqwest::Response,
    sse: Option<SseRewriter>,
    stop: CancellationToken,
    done: bool,
}

/// The answer's body, chunk by chunk as the model server sends it. It ends when the session's
/// adapter stops.
fn stream(answer: reqwest::Response, sse: Option<SseRewriter>, stop: CancellationToken) -> Body {
    let state = Streaming {
        answer,
        sse,
        stop,
        done: false,
    };
    Body::from_stream(futures_util::stream::unfold(state, |mut s| async move {
        loop {
            if s.done {
                return None;
            }
            let next = tokio::select! {
                next = s.answer.chunk() => next,
                () = s.stop.cancelled() => return None,
            };
            let out = match next {
                Ok(Some(chunk)) => match &mut s.sse {
                    Some(sse) => Bytes::from(sse.push(&chunk)),
                    None => chunk,
                },
                Ok(None) => {
                    s.done = true;
                    match &mut s.sse {
                        Some(sse) => Bytes::from(sse.finish()),
                        None => Bytes::new(),
                    }
                }
                Err(error) => {
                    s.done = true;
                    return Some((Err(std::io::Error::other(error.without_url())), s));
                }
            };
            if !out.is_empty() {
                return Some((Ok::<_, std::io::Error>(out), s));
            }
        }
    }))
}

/// The request as llama.cpp can take it. Returns the tools whose calls the answer must turn
/// back: the custom tools now offered as functions, and the namespaces' tools now offered on
/// their own (llama.cpp skips both kinds).
pub(crate) fn adapt_request(body: &mut Value) -> Calls {
    let Some(object) = body.as_object_mut() else {
        return Calls::new();
    };
    fold_instructions(object);
    let mut calls = Calls::new();
    if let Some(tools) = object.get_mut("tools").and_then(Value::as_array_mut) {
        let offered = std::mem::take(tools);
        *tools = flatten_tools(offered, &mut calls);
    }
    let flat: HashMap<(String, String), String> = calls
        .iter()
        .filter_map(|(flat, back)| match back {
            Back::Namespaced { namespace, name } => {
                Some(((namespace.clone(), name.clone()), flat.clone()))
            }
            Back::Custom => None,
        })
        .collect();
    if let Some(items) = object.get_mut("input").and_then(Value::as_array_mut) {
        for item in items {
            history_item(item, &flat);
        }
    }
    if let Some(choice) = object.get_mut("tool_choice").and_then(Value::as_object_mut)
        && choice.get("type").and_then(Value::as_str) == Some("custom")
    {
        choice.insert("type".into(), "function".into());
    }
    calls
}

/// The tools as llama.cpp takes them: each custom tool as a function, and each namespace's
/// function tools on their own, under their bare names, or `<namespace>__<name>` where the bare
/// name is taken.
fn flatten_tools(tools: Vec<Value>, calls: &mut Calls) -> Vec<Value> {
    let mut taken: HashSet<String> = tools
        .iter()
        .filter(|t| t.get("type").and_then(Value::as_str) != Some("namespace"))
        .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let mut out = Vec::with_capacity(tools.len());
    for mut tool in tools {
        let namespace = (tool.get("type").and_then(Value::as_str) == Some("namespace"))
            .then(|| tool.get("name").and_then(Value::as_str).map(str::to_owned))
            .flatten();
        let Some(namespace) = namespace else {
            if let Some(name) = custom_as_function(&mut tool) {
                calls.insert(name, Back::Custom);
            }
            out.push(tool);
            continue;
        };
        let inner = tool
            .get_mut("tools")
            .and_then(Value::as_array_mut)
            .map(std::mem::take)
            .unwrap_or_default();
        for mut inner in inner {
            let name = (inner.get("type").and_then(Value::as_str) == Some("function"))
                .then(|| inner.get("name").and_then(Value::as_str).map(str::to_owned))
                .flatten();
            // Anything else in a namespace is a kind llama.cpp skips anyway.
            if let Some(name) = name {
                let flat = if taken.contains(&name) {
                    format!("{namespace}__{name}")
                } else {
                    name.clone()
                };
                taken.insert(flat.clone());
                inner["name"] = flat.clone().into();
                calls.insert(
                    flat,
                    Back::Namespaced {
                        namespace: namespace.clone(),
                        name,
                    },
                );
            }
            out.push(inner);
        }
    }
    out
}

fn is_system_message(item: &Value) -> bool {
    matches!(
        item.get("type").and_then(Value::as_str),
        None | Some("message")
    ) && matches!(
        item.get("role").and_then(Value::as_str),
        Some("developer" | "system")
    )
}

/// A message's text when every part of it is text.
fn message_text(item: &Value) -> Option<String> {
    match item.get("content")? {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => parts
            .iter()
            .map(|part| {
                matches!(
                    part.get("type").and_then(Value::as_str),
                    Some("input_text" | "text" | "output_text")
                )
                .then(|| part.get("text").and_then(Value::as_str))
                .flatten()
            })
            .collect::<Option<Vec<&str>>>()
            .map(|texts| texts.join("\n\n")),
        _ => None,
    }
}

/// `instructions` and the developer and system messages that open `input` become one
/// `instructions` text, so the chat template sees one system message, first. Later ones are the
/// person's turn as far as the template is concerned: they become user messages where they are.
fn fold_instructions(object: &mut Map<String, Value>) {
    let mut texts: Vec<String> = object
        .get("instructions")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .into_iter()
        .collect();
    let Some(items) = object.get_mut("input").and_then(Value::as_array_mut) else {
        return;
    };
    let lead = items
        .iter()
        .take_while(|item| is_system_message(item) && message_text(item).is_some())
        .count();
    texts.extend(
        items
            .drain(..lead)
            .filter_map(|item| message_text(&item))
            .filter(|t| !t.is_empty()),
    );
    for item in items.iter_mut() {
        if is_system_message(item) {
            item["role"] = "user".into();
        }
    }
    if lead > 0 && !texts.is_empty() {
        object.insert("instructions".into(), texts.join("\n\n").into());
    }
}

/// A call or its output in the history, as the model was offered it: a custom tool call as a
/// function call, a namespace's tool by its flat name, and an output of text parts as one text.
fn history_item(item: &mut Value, flat: &HashMap<(String, String), String>) {
    match item.get("type").and_then(Value::as_str) {
        Some("custom_tool_call") => {
            let input = item
                .get("input")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let mut call = Map::new();
            call.insert("type".into(), "function_call".into());
            for key in ["call_id", "name"] {
                if let Some(value) = item.get(key) {
                    call.insert(key.into(), value.clone());
                }
            }
            call.insert(
                "arguments".into(),
                json!({ "input": input }).to_string().into(),
            );
            *item = Value::Object(call);
        }
        Some("custom_tool_call_output") => {
            let mut output = Map::new();
            output.insert("type".into(), "function_call_output".into());
            for key in ["call_id", "output"] {
                if let Some(value) = item.get(key) {
                    output.insert(key.into(), value.clone());
                }
            }
            *item = Value::Object(output);
            output_as_text(item);
        }
        Some("function_call") => {
            if let Some(call) = item.as_object_mut()
                && let Some(Value::String(namespace)) = call.remove("namespace")
            {
                let name = call
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if let Some(flat) = flat.get(&(namespace, name)) {
                    call.insert("name".into(), flat.clone().into());
                }
            }
        }
        Some("function_call_output") => output_as_text(item),
        _ => {}
    }
}

/// A call's output given as text parts, as one text: llama.cpp reads a string.
fn output_as_text(item: &mut Value) {
    let Some(parts) = item.get("output").and_then(Value::as_array) else {
        return;
    };
    let texts: Option<Vec<&str>> = parts
        .iter()
        .map(|part| {
            matches!(
                part.get("type").and_then(Value::as_str),
                Some("input_text" | "output_text" | "text")
            )
            .then(|| part.get("text").and_then(Value::as_str))
            .flatten()
        })
        .collect();
    if let Some(texts) = texts {
        let text = texts.join("\n");
        item["output"] = text.into();
    }
}

/// A custom tool as a function tool with one string parameter, `input`; its name, or `None`
/// for any other tool.
fn custom_as_function(tool: &mut Value) -> Option<String> {
    if tool.get("type").and_then(Value::as_str) != Some("custom") {
        return None;
    }
    let name = tool.get("name").and_then(Value::as_str)?.to_owned();
    let description = tool
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let grammar = tool
        .pointer("/format/definition")
        .and_then(Value::as_str)
        .filter(|_| tool.pointer("/format/type").and_then(Value::as_str) == Some("grammar"));
    let input = match grammar {
        Some(definition) => {
            let syntax = tool
                .pointer("/format/syntax")
                .and_then(Value::as_str)
                .unwrap_or("formal");
            format!("The whole input text. It follows this {syntax} grammar:\n{definition}")
        }
        None => "The whole input text.".to_owned(),
    };
    *tool = json!({
        "type": "function",
        "name": name,
        "description": format!(
            "{description}\n\nPass the whole input text as the string argument `input`."
        )
        .trim_start()
        .to_owned(),
        "strict": false,
        "parameters": {
            "type": "object",
            "properties": {"input": {"type": "string", "description": input}},
            "required": ["input"],
            "additionalProperties": false,
        },
    });
    Some(name)
}

/// How the model's function call goes back to Codex, when it is a call the adapter changed.
fn back_of<'a>(item: &Value, calls: &'a Calls) -> Option<&'a Back> {
    if item.get("type").and_then(Value::as_str) != Some("function_call") {
        return None;
    }
    calls.get(item.get("name").and_then(Value::as_str)?)
}

/// The model's call as the call Codex offered.
fn turn_back(item: &Value, back: &Back) -> Value {
    match back {
        Back::Custom => custom_call(item),
        Back::Namespaced { namespace, name } => {
            let mut call = item.clone();
            call["name"] = name.clone().into();
            call["namespace"] = namespace.clone().into();
            call
        }
    }
}

/// The text the model meant for a custom tool, from the arguments of its function call: the
/// `input` string, or the arguments as they are when they are not that object.
fn custom_input(arguments: Option<&Value>) -> String {
    let Some(text) = arguments.and_then(Value::as_str) else {
        return String::new();
    };
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => match map.get("input") {
            Some(Value::String(input)) => input.clone(),
            _ => text.to_owned(),
        },
        Ok(Value::String(input)) => input,
        _ => text.to_owned(),
    }
}

/// The model's function call of a custom tool as the custom tool call Codex offered.
fn custom_call(item: &Value) -> Value {
    let mut call = Map::new();
    call.insert("type".into(), "custom_tool_call".into());
    for key in ["id", "status", "call_id", "name"] {
        if let Some(value) = item.get(key) {
            call.insert(key.into(), value.clone());
        }
    }
    call.insert("input".into(), custom_input(item.get("arguments")).into());
    Value::Object(call)
}

/// Turns the changed tools' calls in a response object's `output` back; true when one changed.
pub(crate) fn adapt_output(response: &mut Value, calls: &Calls) -> bool {
    let mut changed = false;
    if let Some(items) = response.get_mut("output").and_then(Value::as_array_mut) {
        for item in items {
            if let Some(call) = back_of(item, calls).map(|back| turn_back(item, back)) {
                *item = call;
                changed = true;
            }
        }
    }
    changed
}

/// Rewrites a Responses event stream event by event, as each one is complete.
pub(crate) struct SseRewriter {
    custom: Calls,
    /// The item ids and output indexes of the custom calls turned back, whose argument events go.
    calls: HashSet<String>,
    indexes: HashSet<u64>,
    pending: Vec<u8>,
}

/// The end of the first complete event in `buffer`: the index just past its blank line.
fn event_end(buffer: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i + 1 < buffer.len() {
        match (buffer[i], buffer[i + 1]) {
            (b'\n', b'\n') | (b'\r', b'\r') => return Some(i + 2),
            (b'\r', b'\n') if buffer.get(i + 2..i + 4) == Some(b"\r\n") => return Some(i + 4),
            _ => i += 1,
        }
    }
    None
}

impl SseRewriter {
    pub fn new(custom: Calls) -> Self {
        Self {
            custom,
            calls: HashSet::new(),
            indexes: HashSet::new(),
            pending: Vec::new(),
        }
    }

    /// The bytes to send on for this chunk: every event it completes, rewritten.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        self.pending.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(end) = event_end(&self.pending) {
            let event: Vec<u8> = self.pending.drain(..end).collect();
            self.event(&event, &mut out);
        }
        out
    }

    /// What is left when the stream ends: a last event without its blank line.
    pub fn finish(&mut self) -> Vec<u8> {
        let event = std::mem::take(&mut self.pending);
        let mut out = Vec::new();
        if !event.is_empty() {
            self.event(&event, &mut out);
        }
        out
    }

    fn event(&mut self, event: &[u8], out: &mut Vec<u8>) {
        let Ok(text) = std::str::from_utf8(event) else {
            out.extend_from_slice(event);
            return;
        };
        let lines: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
        let data: Vec<&str> = lines
            .iter()
            .filter_map(|l| l.strip_prefix("data:"))
            .map(|d| d.strip_prefix(' ').unwrap_or(d))
            .collect();
        let Ok(mut value) = serde_json::from_str::<Value>(&data.join("\n")) else {
            out.extend_from_slice(event);
            return;
        };
        match self.rewrite(&mut value) {
            Fate::Keep => out.extend_from_slice(event),
            Fate::Drop => {}
            Fate::Changed => {
                let mut wrote = false;
                for line in lines {
                    if line.starts_with("data:") {
                        if !wrote {
                            out.extend_from_slice(format!("data: {value}\n").as_bytes());
                            wrote = true;
                        }
                    } else {
                        out.extend_from_slice(line.as_bytes());
                        out.push(b'\n');
                    }
                }
                out.push(b'\n');
            }
        }
    }

    fn rewrite(&mut self, value: &mut Value) -> Fate {
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            "response.output_item.added" | "response.output_item.done" => {
                let index = value.get("output_index").and_then(Value::as_u64);
                let Some(item) = value.get_mut("item") else {
                    return Fate::Keep;
                };
                let Some(back) = back_of(item, &self.custom).cloned() else {
                    return Fate::Keep;
                };
                if back == Back::Custom {
                    if let Some(id) = item.get("id").and_then(Value::as_str) {
                        self.calls.insert(id.to_owned());
                    }
                    if let Some(index) = index {
                        self.indexes.insert(index);
                    }
                }
                *item = turn_back(item, &back);
                Fate::Changed
            }
            "response.function_call_arguments.delta" | "response.function_call_arguments.done" => {
                let by_id = value
                    .get("item_id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| self.calls.contains(id));
                let by_index = value
                    .get("output_index")
                    .and_then(Value::as_u64)
                    .is_some_and(|i| self.indexes.contains(&i));
                if by_id || by_index {
                    Fate::Drop
                } else {
                    Fate::Keep
                }
            }
            _ => match value.get_mut("response") {
                Some(response) => {
                    if adapt_output(response, &self.custom) {
                        Fate::Changed
                    } else {
                        Fate::Keep
                    }
                }
                None => Fate::Keep,
            },
        }
    }
}

enum Fate {
    Keep,
    Drop,
    Changed,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A turn that runs out of time says what the model kept calling and the last answer, so
    /// a model stuck on one tool is told apart from a slow server.
    #[test]
    fn the_trail_counts_the_calls_by_tool_and_quotes_the_last_answer() {
        let body = json!({"input": [
            {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "build"}]},
            {"type": "function_call", "call_id": "a", "name": "ha_entity", "arguments": "{}"},
            {"type": "function_call_output", "call_id": "a", "output": "ok"},
            {"type": "custom_tool_call", "call_id": "b", "name": "apply_patch", "input": "x"},
            {"type": "custom_tool_call_output", "call_id": "b", "output": "bad patch"},
            {"type": "custom_tool_call", "call_id": "c", "name": "apply_patch", "input": "x"},
            {"type": "custom_tool_call_output", "call_id": "c",
             "output": [{"type": "input_text", "text": "apply_patch verification failed:"}, {"type": "input_text", "text": "no hunk"}]},
        ]});
        let trail = Trail::of(&body);
        assert_eq!(
            trail.calls,
            [("ha_entity".to_owned(), 1), ("apply_patch".to_owned(), 2)]
        );
        assert_eq!(
            trail.sentence(),
            "The model called apply_patch 2 times, ha_entity 1 time. The last answer, to apply_patch: \"apply_patch verification failed: no hunk\""
        );
        assert_eq!(
            Trail::of(&json!({"input": "hi"})).sentence(),
            "The model made no tool call."
        );
    }

    #[test]
    fn a_long_answer_is_cut_and_more_than_three_tools_are_counted() {
        let mut input = Vec::new();
        for (i, name) in ["a", "b", "c", "d", "e"].iter().enumerate() {
            input.push(json!({"type": "function_call", "call_id": i.to_string(), "name": name}));
        }
        input.push(
            json!({"type": "function_call_output", "call_id": "4", "output": "x".repeat(500)}),
        );
        let trail = Trail::of(&json!({"input": input}));
        let sentence = trail.sentence();
        assert!(sentence.contains("2 other tools"), "{sentence}");
        let (_, answer) = trail.last.unwrap();
        assert_eq!(answer.chars().count(), ANSWER_MAX + 3);
    }

    const REQUEST: &str = include_str!("../tests/fixtures/codex-0.164.0-responses-request.json");
    const TOOL_CALL: &str = include_str!("../tests/fixtures/llamacpp-responses-tool-call.sse");
    const MESSAGE: &str = include_str!("../tests/fixtures/llamacpp-responses-message.sse");

    fn request() -> Value {
        serde_json::from_str(REQUEST).unwrap()
    }

    fn apply_patch() -> Calls {
        Calls::from([("apply_patch".to_owned(), Back::Custom)])
    }

    /// The `data` JSON of every event of a stream, in order.
    fn events(stream: &[u8]) -> Vec<Value> {
        std::str::from_utf8(stream)
            .unwrap()
            .split("\n\n")
            .filter(|e| !e.trim().is_empty())
            .map(|e| {
                let data: String = e.lines().filter_map(|l| l.strip_prefix("data: ")).collect();
                serde_json::from_str(&data).unwrap()
            })
            .collect()
    }

    #[test]
    fn the_leading_developer_messages_become_the_instructions() {
        let mut body = request();
        adapt_request(&mut body);
        let instructions = body["instructions"].as_str().unwrap();
        assert!(
            instructions.starts_with("You are Codex, a coding agent"),
            "{instructions}"
        );
        assert!(instructions.contains("<skills_instructions>"));
        assert!(instructions.contains("<permissions instructions>"));
        let roles: Vec<&str> = body["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i["role"].as_str())
            .collect();
        assert_eq!(
            roles,
            ["user", "user"],
            "no system message is left in input"
        );
    }

    #[test]
    fn instructions_already_given_come_first() {
        let mut body = json!({
            "instructions": "Base.",
            "input": [
                {"type": "message", "role": "system", "content": "Sys."},
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Hi."}]},
            ],
        });
        adapt_request(&mut body);
        assert_eq!(body["instructions"], "Base.\n\nSys.");
        assert_eq!(body["input"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_later_developer_message_becomes_a_user_message_where_it_is() {
        let mut body = request();
        let items = body["input"].as_array_mut().unwrap();
        items.push(json!({"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "Later."}]}));
        items.push(json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Next."}]}));
        adapt_request(&mut body);
        let items = body["input"].as_array().unwrap();
        let later = &items[items.len() - 2];
        assert_eq!(later["role"], "user");
        assert_eq!(later["content"][0]["text"], "Later.");
        assert!(!body["instructions"].as_str().unwrap().contains("Later."));
    }

    #[test]
    fn a_request_without_developer_messages_is_left_as_it_is() {
        let original =
            json!({"model": "m", "input": "Hello.", "tools": [{"type": "function", "name": "f"}]});
        let mut body = original.clone();
        assert!(adapt_request(&mut body).is_empty());
        assert_eq!(body, original);
    }

    #[test]
    fn a_custom_tool_is_offered_as_a_function_with_one_string_input() {
        let mut body = request();
        let custom = adapt_request(&mut body);
        assert_eq!(custom, apply_patch());
        let tools = body["tools"].as_array().unwrap();
        assert!(tools.iter().all(|t| t["type"] == "function"), "{tools:?}");
        let patch = tools.iter().find(|t| t["name"] == "apply_patch").unwrap();
        assert_eq!(patch["parameters"]["required"], json!(["input"]));
        assert_eq!(patch["parameters"]["properties"]["input"]["type"], "string");
        let input = patch["parameters"]["properties"]["input"]["description"]
            .as_str()
            .unwrap();
        assert!(input.contains("lark grammar"), "{input}");
        assert!(input.contains("*** Begin Patch"), "{input}");
        let other = tools
            .iter()
            .find(|t| t["name"] == "request_user_input")
            .unwrap();
        assert_eq!(
            other,
            &request()["tools"][0],
            "a function tool passes as it is"
        );
    }

    #[test]
    fn a_custom_tool_call_in_the_history_is_a_function_call_to_the_model() {
        let mut body = request();
        adapt_request(&mut body);
        let items = body["input"].as_array().unwrap();
        let call = items
            .iter()
            .find(|i| i["call_id"] == "call_1" && i["type"] == "function_call")
            .unwrap();
        assert_eq!(call["name"], "apply_patch");
        let arguments: Value = serde_json::from_str(call["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(
            arguments["input"],
            "*** Begin Patch\n*** Add File: hello.txt\n+hello\n*** End Patch\n"
        );
        let output = items
            .iter()
            .find(|i| i["type"] == "function_call_output")
            .unwrap();
        assert_eq!(output["call_id"], "call_1");
        assert!(
            output["output"]
                .as_str()
                .unwrap()
                .starts_with("patch rejected")
        );
        assert!(
            !items.iter().any(|i| i["type"]
                .as_str()
                .is_some_and(|t| t.starts_with("custom_tool_call"))),
            "{items:?}"
        );
    }

    #[test]
    fn a_custom_tool_choice_names_the_function() {
        let mut body =
            json!({"tool_choice": {"type": "custom", "name": "apply_patch"}, "tools": []});
        adapt_request(&mut body);
        assert_eq!(
            body["tool_choice"],
            json!({"type": "function", "name": "apply_patch"})
        );
    }

    #[test]
    fn the_models_function_call_streams_back_as_a_custom_tool_call() {
        let mut sse = SseRewriter::new(apply_patch());
        let mut out = sse.push(TOOL_CALL.as_bytes());
        out.extend(sse.finish());
        let events = events(&out);
        let kinds: Vec<&str> = events.iter().map(|e| e["type"].as_str().unwrap()).collect();
        assert_eq!(
            kinds,
            [
                "response.created",
                "response.in_progress",
                "response.output_item.added",
                "response.output_item.done",
                "response.completed"
            ],
            "the call's argument events are dropped"
        );
        let patch =
            "*** Begin Patch\n*** Create File app.js\nexport const probe = 1;\n*** End Patch";
        assert_eq!(events[2]["item"]["type"], "custom_tool_call");
        assert_eq!(events[2]["item"]["input"], "");
        let done = &events[3]["item"];
        assert_eq!(done["type"], "custom_tool_call");
        assert_eq!(done["name"], "apply_patch");
        assert_eq!(done["call_id"], "call_feh1q9pP6CdrewMxd8jmX5IFZvqS0wYj");
        assert_eq!(done["input"], patch);
        assert!(done.get("arguments").is_none());
        let output = &events[4]["response"]["output"][0];
        assert_eq!(output["type"], "custom_tool_call");
        assert_eq!(output["input"], patch);
        assert_eq!(events[4]["response"]["usage"]["input_tokens"], 6679);
    }

    #[test]
    fn events_split_across_chunks_come_out_whole_and_in_order() {
        let mut whole = SseRewriter::new(apply_patch());
        let mut expected = whole.push(TOOL_CALL.as_bytes());
        expected.extend(whole.finish());
        let mut split = SseRewriter::new(apply_patch());
        let mut out = Vec::new();
        for piece in TOOL_CALL.as_bytes().chunks(7) {
            out.extend(split.push(piece));
        }
        out.extend(split.finish());
        assert_eq!(out, expected);
    }

    #[test]
    fn a_stream_without_a_custom_call_passes_byte_for_byte() {
        let mut sse = SseRewriter::new(apply_patch());
        let mut out = sse.push(MESSAGE.as_bytes());
        out.extend(sse.finish());
        assert_eq!(out, MESSAGE.as_bytes());
        // A function call of a tool that was a function tool all along stays one.
        let mut sse = SseRewriter::new(Calls::from([("other".to_owned(), Back::Custom)]));
        let mut out = sse.push(TOOL_CALL.as_bytes());
        out.extend(sse.finish());
        assert_eq!(out, TOOL_CALL.as_bytes());
    }

    #[test]
    fn unknown_events_and_lines_pass_untouched() {
        let odd = ": keep-alive\n\nevent: x\ndata: not json\n\nevent: response.reasoning.delta\ndata: {\"type\":\"response.reasoning.delta\",\"delta\":\"a\"}\n\n";
        let mut sse = SseRewriter::new(apply_patch());
        assert_eq!(sse.push(odd.as_bytes()), odd.as_bytes());
    }

    #[test]
    fn a_non_streamed_answer_has_its_custom_calls_turned_back() {
        let completed = events(TOOL_CALL.as_bytes()).pop().unwrap();
        let body = completed["response"].to_string();
        let out: Value =
            serde_json::from_slice(&rewrite_answer(body.as_bytes(), &apply_patch())).unwrap();
        assert_eq!(out["output"][0]["type"], "custom_tool_call");
        assert!(
            out["output"][0]["input"]
                .as_str()
                .unwrap()
                .starts_with("*** Begin Patch")
        );
        assert_eq!(rewrite_answer(b"not json", &apply_patch()), b"not json");
    }

    fn namespaced() -> Value {
        json!({"tools": [
            {"type": "function", "name": "request_user_input", "parameters": {"type": "object"}},
            {"type": "namespace", "name": "mcp__builder", "description": "Tools in the mcp__builder namespace.", "tools": [
                {"type": "function", "name": "ha_areas", "description": "List the areas.", "parameters": {"type": "object", "properties": {}}},
                {"type": "function", "name": "request_user_input", "parameters": {"type": "object"}},
            ]},
        ]})
    }

    /// llama.cpp skips a namespace: its tools are offered on their own, under their bare names
    /// unless one is taken.
    #[test]
    fn a_namespaces_tools_are_offered_on_their_own() {
        let mut body = namespaced();
        let calls = adapt_request(&mut body);
        let names: Vec<&str> = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "request_user_input",
                "ha_areas",
                "mcp__builder__request_user_input"
            ]
        );
        assert!(
            body["tools"]
                .as_array()
                .unwrap()
                .iter()
                .all(|t| t["type"] == "function")
        );
        assert_eq!(
            calls["ha_areas"],
            Back::Namespaced {
                namespace: "mcp__builder".into(),
                name: "ha_areas".into()
            }
        );
        assert!(!calls.contains_key("request_user_input"));
    }

    /// Codex runs a namespace's tool only when the call names the namespace (measured with the
    /// real 0.164.0: the bare name and the flat name both answered "unsupported call").
    #[test]
    fn the_models_call_of_a_namespaced_tool_names_the_namespace_again() {
        let mut body = namespaced();
        let calls = adapt_request(&mut body);
        let call = json!({"type": "function_call", "id": "fc_1", "call_id": "c1", "name": "mcp__builder__request_user_input", "arguments": "{}"});
        let mut sse = SseRewriter::new(calls.clone());
        let done = json!({"type": "response.output_item.done", "output_index": 0, "item": call});
        let out = events(
            &sse.push(format!("event: response.output_item.done\ndata: {done}\n\n").as_bytes()),
        );
        assert_eq!(out[0]["item"]["name"], "request_user_input");
        assert_eq!(out[0]["item"]["namespace"], "mcp__builder");
        let mut answer = json!({"output": [{"type": "function_call", "call_id": "c2", "name": "ha_areas", "arguments": "{}"}]});
        assert!(adapt_output(&mut answer, &calls));
        assert_eq!(answer["output"][0]["namespace"], "mcp__builder");
        assert_eq!(answer["output"][0]["name"], "ha_areas");
        // A namespaced call's arguments stream on: only custom calls lose theirs.
        let delta = json!({"type": "response.function_call_arguments.delta", "item_id": "fc_1", "output_index": 0, "delta": "{}"});
        let kept = sse.push(format!("data: {delta}\n\n").as_bytes());
        assert!(!kept.is_empty());
    }

    /// The history goes back as the model was offered it: no namespace, the flat name, and an
    /// output of text parts as one string.
    #[test]
    fn a_namespaced_call_in_the_history_is_the_flat_function_call() {
        let mut body = namespaced();
        body["input"] = json!([
            {"type": "function_call", "call_id": "c1", "name": "request_user_input", "namespace": "mcp__builder", "arguments": "{}"},
            {"type": "function_call_output", "call_id": "c1", "output": [{"type": "input_text", "text": "Wall time: 0.05 seconds\nOutput:"}, {"type": "input_text", "text": "[]"}]},
            {"type": "function_call", "call_id": "c2", "name": "ha_areas", "namespace": "mcp__builder", "arguments": "{}"},
        ]);
        adapt_request(&mut body);
        let input = body["input"].as_array().unwrap();
        assert_eq!(input[0]["name"], "mcp__builder__request_user_input");
        assert!(input[0].get("namespace").is_none());
        assert_eq!(input[1]["output"], "Wall time: 0.05 seconds\nOutput:\n[]");
        assert_eq!(input[2]["name"], "ha_areas");
        assert!(input[2].get("namespace").is_none());
    }

    #[test]
    fn an_output_with_a_part_that_is_not_text_is_left_as_it_is() {
        let mut item = json!({"type": "function_call_output", "output": [{"type": "input_image", "image_url": "x"}]});
        output_as_text(&mut item);
        assert!(item["output"].is_array());
    }
    /// The round trip: Codex's custom call goes to the model as a function call, and the same
    /// function call coming back from the model is the custom call Codex made.
    #[test]
    fn a_custom_tool_call_survives_the_round_trip_through_the_history() {
        let original = request()["input"][4].clone();
        assert_eq!(original["type"], "custom_tool_call");
        let mut body = request();
        let custom = adapt_request(&mut body);
        let sent = body["input"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["type"] == "function_call")
            .unwrap()
            .clone();
        let mut answer = json!({"output": [sent]});
        assert!(adapt_output(&mut answer, &custom));
        let back = &answer["output"][0];
        for key in ["type", "call_id", "name", "input"] {
            assert_eq!(back[key], original[key], "{key}");
        }
    }

    #[test]
    fn arguments_that_are_not_the_input_object_are_the_input() {
        assert_eq!(custom_input(Some(&json!("{\"input\":\"x\"}"))), "x");
        assert_eq!(custom_input(Some(&json!("\"x\""))), "x");
        assert_eq!(
            custom_input(Some(&json!("*** Begin Patch"))),
            "*** Begin Patch"
        );
        assert_eq!(
            custom_input(Some(&json!("{\"patch\":\"x\"}"))),
            "{\"patch\":\"x\"}"
        );
        assert_eq!(custom_input(None), "");
    }

    #[test]
    fn the_blank_line_ends_an_event_in_each_line_ending() {
        assert_eq!(event_end(b"data: 1\n\nrest"), Some(9));
        assert_eq!(event_end(b"data: 1\r\n\r\nrest"), Some(11));
        assert_eq!(event_end(b"data: 1\r\rrest"), Some(9));
        assert_eq!(event_end(b"data: 1\n"), None);
    }

    /// What the stand-in model server saw of one request.
    #[derive(Debug, Clone)]
    struct Seen {
        method: Method,
        path: String,
        headers: HeaderMap,
        body: Bytes,
    }

    /// A stand-in model server under `/v1`: `/v1/responses` streams what the test sends on its
    /// channel, or fails with 500 when no stream is set; `/v1/models` answers a list.
    #[derive(Clone, Default)]
    struct Fake {
        seen: Arc<std::sync::Mutex<Vec<Seen>>>,
        stream: Arc<std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<Bytes>>>>,
    }

    async fn fake_answer(State(fake): State<Fake>, request: Request) -> Response {
        let (parts, body) = request.into_parts();
        let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        fake.seen.lock().unwrap().push(Seen {
            method: parts.method.clone(),
            path: parts.uri.path_and_query().unwrap().to_string(),
            headers: parts.headers.clone(),
            body,
        });
        match parts.uri.path() {
            "/v1/responses" => match fake.stream.lock().unwrap().take() {
                Some(rx) => {
                    let body =
                        Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async {
                            rx.recv()
                                .await
                                .map(|b| (Ok::<_, std::convert::Infallible>(b), rx))
                        }));
                    Response::builder()
                        .header(header::CONTENT_TYPE, "text/event-stream")
                        .body(body)
                        .unwrap()
                }
                None => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "System message must be at the beginning.",
                )
                    .into_response(),
            },
            "/v1/models" => (
                [(header::CONTENT_TYPE, "application/json")],
                "{\"data\":[{\"id\":\"bonsai\"}]}",
            )
                .into_response(),
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    }

    async fn fake_server() -> (Fake, String) {
        let fake = Fake::default();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let app = Router::new().fallback(fake_answer).with_state(fake.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (fake, url)
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    /// A request as Codex sends it, with its key and its own headers.
    fn codex_post(adapter: &Adapter) -> reqwest::RequestBuilder {
        client()
            .post(format!("{}/responses", adapter.base_url()))
            .header(header::AUTHORIZATION, "Bearer local-key")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "text/event-stream")
            .header("session-id", "s-1")
            .header("x-codex-turn-metadata", "{}")
            .body(REQUEST)
    }

    const WAIT: Duration = Duration::from_secs(5);

    async fn next_chunk(response: &mut reqwest::Response) -> Option<Bytes> {
        tokio::time::timeout(WAIT, response.chunk())
            .await
            .expect("the adapter sent nothing within the wait")
            .ok()
            .flatten()
    }

    #[tokio::test]
    async fn the_first_event_reaches_codex_before_the_model_server_finishes() {
        let (fake, url) = fake_server().await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        *fake.stream.lock().unwrap() = Some(rx);
        let adapter = Adapter::start(&url).await.unwrap();
        let mut response = tokio::time::timeout(WAIT, codex_post(&adapter).send())
            .await
            .expect("the answer's head reaches Codex before the model server finishes")
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let events_in: Vec<&str> = TOOL_CALL.split_inclusive("\n\n").collect();
        // The first event in two pieces: nothing whole goes on until its blank line.
        let (a, b) = events_in[0].split_at(10);
        tx.send(Bytes::from(a.to_owned())).unwrap();
        tx.send(Bytes::from(b.to_owned())).unwrap();
        let first = next_chunk(&mut response).await.unwrap();
        assert_eq!(first, events_in[0].as_bytes(), "the upstream is still open");
        for event in &events_in[1..] {
            tx.send(Bytes::from((*event).to_owned())).unwrap();
        }
        drop(tx);
        let mut rest = first.to_vec();
        while let Some(chunk) = next_chunk(&mut response).await {
            rest.extend_from_slice(&chunk);
        }
        let out = events(&rest);
        assert_eq!(out.len(), 5, "{out:?}");
        assert_eq!(out[3]["item"]["type"], "custom_tool_call");
        assert!(
            out[3]["item"]["input"]
                .as_str()
                .unwrap()
                .starts_with("*** Begin Patch")
        );

        let seen = fake.seen.lock().unwrap()[0].clone();
        assert_eq!(
            (seen.method, seen.path.as_str()),
            (Method::POST, "/v1/responses")
        );
        assert_eq!(seen.headers[header::AUTHORIZATION], "Bearer local-key");
        assert_eq!(seen.headers[header::ACCEPT], "text/event-stream");
        assert!(!seen.headers.contains_key("session-id"));
        assert!(!seen.headers.contains_key("x-codex-turn-metadata"));
        let sent: Value = serde_json::from_slice(&seen.body).unwrap();
        assert!(
            sent["instructions"]
                .as_str()
                .unwrap()
                .starts_with("You are Codex")
        );
        assert!(
            sent["tools"]
                .as_array()
                .unwrap()
                .iter()
                .all(|t| t["type"] == "function")
        );
        adapter.shutdown().await;
    }

    #[tokio::test]
    async fn other_paths_and_upstream_errors_pass_through_as_they_are() {
        let (fake, url) = fake_server().await;
        let adapter = Adapter::start(&format!("{url}/")).await.unwrap();
        let models = client()
            .get(format!(
                "{}/models?client_version=0.164.0",
                adapter.base_url()
            ))
            .header(header::AUTHORIZATION, "Bearer local-key")
            .send()
            .await
            .unwrap();
        assert_eq!(models.status(), StatusCode::OK);
        assert_eq!(
            models.text().await.unwrap(),
            "{\"data\":[{\"id\":\"bonsai\"}]}"
        );
        // No stream set: the stand-in fails the request the way llama.cpp did.
        let failed = codex_post(&adapter).send().await.unwrap();
        assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            failed.text().await.unwrap(),
            "System message must be at the beginning."
        );
        // The adapter keeps what Codex's history shows, for a turn that does not end.
        let mut request: Value = serde_json::from_str(REQUEST).unwrap();
        let input = request["input"].as_array_mut().unwrap();
        input.push(json!({"type": "function_call", "call_id": "a", "name": "ha_entity", "arguments": "{}"}));
        input.push(
            json!({"type": "function_call_output", "call_id": "a", "output": "no such entity"}),
        );
        let _ = codex_post(&adapter)
            .body(request.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(
            adapter.trail().last,
            Some(("ha_entity".to_owned(), "no such entity".to_owned()))
        );
        let seen = fake.seen.lock().unwrap().clone();
        assert_eq!(seen[0].path, "/v1/models?client_version=0.164.0");
        assert_eq!(seen[0].headers[header::AUTHORIZATION], "Bearer local-key");
        assert!(seen[0].body.is_empty());
        let absent = client()
            .get(format!("{}/nowhere", adapter.base_url()))
            .send()
            .await
            .unwrap();
        assert_eq!(absent.status(), StatusCode::NOT_FOUND);
        adapter.shutdown().await;
    }

    #[tokio::test]
    async fn an_unreachable_model_server_is_a_bad_gateway() {
        let unused = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", unused.local_addr().unwrap());
        // Keep the port reserved while the adapter chooses its own listening port.
        let adapter = Adapter::start(&url).await.unwrap();
        drop(unused);
        let response = codex_post(&adapter).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        adapter.shutdown().await;
    }

    async fn refused(addr: SocketAddr) -> bool {
        tokio::net::TcpStream::connect(addr).await.is_err()
    }

    /// Shutting down mid-answer ends the open stream and closes the port, though the model
    /// server never finishes.
    #[tokio::test]
    async fn shutdown_ends_an_open_answer_and_closes_the_port() {
        let (fake, url) = fake_server().await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        *fake.stream.lock().unwrap() = Some(rx);
        let adapter = Adapter::start(&url).await.unwrap();
        let addr = adapter.local_addr();
        let mut response = tokio::time::timeout(WAIT, codex_post(&adapter).send())
            .await
            .expect("the answer's head reaches Codex before the model server finishes")
            .unwrap();
        tx.send(Bytes::from(
            TOOL_CALL.split_inclusive("\n\n").next().unwrap().to_owned(),
        ))
        .unwrap();
        assert!(next_chunk(&mut response).await.is_some());
        tokio::time::timeout(WAIT, adapter.shutdown())
            .await
            .expect("the adapter stops though its answer is open");
        assert!(
            next_chunk(&mut response).await.is_none(),
            "the answer ended"
        );
        assert!(refused(addr).await, "the port is closed");
        drop(tx);
    }

    /// Dropping the adapter, as a dropped session does, ends its answers and its server.
    #[tokio::test]
    async fn a_dropped_adapter_stops_its_server() {
        let (fake, url) = fake_server().await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        *fake.stream.lock().unwrap() = Some(rx);
        let adapter = Adapter::start(&url).await.unwrap();
        let addr = adapter.local_addr();
        let mut response = tokio::time::timeout(WAIT, codex_post(&adapter).send())
            .await
            .expect("the answer's head reaches Codex before the model server finishes")
            .unwrap();
        tx.send(Bytes::from(
            TOOL_CALL.split_inclusive("\n\n").next().unwrap().to_owned(),
        ))
        .unwrap();
        assert!(next_chunk(&mut response).await.is_some());
        drop(adapter);
        assert!(
            next_chunk(&mut response).await.is_none(),
            "the answer ended"
        );
        let closed = async {
            while !refused(addr).await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(WAIT, closed)
            .await
            .expect("the port closes once the adapter is dropped");
        drop(tx);
    }
}
