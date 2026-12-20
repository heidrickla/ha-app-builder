//! An in-process Home Assistant: REST, websocket, the Supervisor paths and the OAuth endpoints,
//! with the behaviours the tests switch on. It records what it receives. Compiled only with the
//! `testing` feature; the builder's end-to-end tests use it too.

#![allow(dead_code, clippy::pedantic)]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::{Endpoint, Mode, Secret};
use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::serve::ListenerExt;
use base64::Engine as _;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;

pub const TOKEN: &str = "test-token-0123456789";

#[derive(Debug, Clone)]
pub struct Received {
    pub channel: &'static str,
    pub name: String,
    pub body: Value,
}

#[derive(Default)]
pub struct Upload {
    pub chunks: Vec<(u64, usize, bool)>,
    pub data: Vec<u8>,
    pub complete: bool,
}

pub struct FakeState {
    pub token: String,
    pub current_user_admin: bool,
    pub received: Vec<Received>,
    pub states: Vec<Value>,
    pub registry: Vec<Value>,
    pub devices: Vec<Value>,
    pub areas: Vec<Value>,
    pub floors: Vec<Value>,
    pub labels: Vec<Value>,
    pub users: Vec<Value>,
    pub services: Value,
    pub helpers: BTreeMap<String, Vec<Value>>,
    pub automations: BTreeMap<String, Value>,
    pub scripts: BTreeMap<String, Value>,
    /// False simulates a configuration.yaml without the automations.yaml include.
    pub include_automations: bool,
    pub registry_delay: Duration,
    pub fail_publish: bool,
    /// Makes `validate_config` refuse the actions with this message.
    pub config_error: Option<String>,
    /// Entity ids whose deletion fails.
    pub undeletable: Vec<String>,
    /// How many more helper updates succeed before one fails; the failure happens once.
    pub fail_helper_update_after: Option<usize>,
    pub uploads: BTreeMap<String, Upload>,
    pub apps: BTreeMap<String, Value>,
    /// Items the judge (`app_builder/admin/judge`) asks a grant for when an owned write names
    /// them and the app's grants do not hold them.
    pub sensitive: Vec<String>,
    /// Makes the judge refuse every owned write with this problem, which no grant changes.
    pub judge_problem: Option<String>,
    pub auth_ok: usize,
    pub auth_invalid: usize,
    pub subscriptions: usize,
    pub unsubscribes: usize,
    pub connections: usize,
    /// As the integration does, each new registry entry of a domain an app can own gets a
    /// fresh mark in its options; false simulates an integration without the listener.
    pub mark_instances: bool,
    pub marks_made: u64,
    /// Makes the next helper create or configuration write never answer: before it is made,
    /// or after, as a broker killed at either point would leave it.
    pub hang_create: Option<Hang>,
    /// Told once a create hangs.
    pub hung: Arc<tokio::sync::Notify>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hang {
    BeforeMade,
    AfterMade,
}

impl FakeState {
    /// The options of a new registry entry: a fresh mark, as the integration gives it.
    pub fn fresh_options(&mut self, platform: &str) -> Value {
        let ownable = platform == "automation"
            || platform == "script"
            || crate::types::HelperDomain::parse(platform).is_some();
        if !(self.mark_instances && ownable) {
            return json!({});
        }
        self.marks_made += 1;
        json!({"app_builder": {"instance": format!("{:032x}", self.marks_made)}})
    }
}

impl Default for FakeState {
    fn default() -> Self {
        Self {
            token: TOKEN.into(),
            current_user_admin: true,
            received: Vec::new(),
            states: Vec::new(),
            registry: Vec::new(),
            devices: Vec::new(),
            areas: Vec::new(),
            floors: Vec::new(),
            labels: Vec::new(),
            users: Vec::new(),
            services: json!({}),
            helpers: BTreeMap::new(),
            automations: BTreeMap::new(),
            scripts: BTreeMap::new(),
            include_automations: true,
            registry_delay: Duration::ZERO,
            fail_publish: false,
            config_error: None,
            undeletable: Vec::new(),
            fail_helper_update_after: None,
            uploads: BTreeMap::new(),
            apps: BTreeMap::new(),
            sensitive: Vec::new(),
            judge_problem: None,
            auth_ok: 0,
            auth_invalid: 0,
            subscriptions: 0,
            unsubscribes: 0,
            connections: 0,
            mark_instances: true,
            marks_made: 0,
            hang_create: None,
            hung: Arc::new(tokio::sync::Notify::new()),
        }
    }
}

#[derive(Clone)]
struct Shared {
    state: Arc<Mutex<FakeState>>,
    events: broadcast::Sender<Value>,
    kill: broadcast::Sender<()>,
}

pub struct Fake {
    pub addr: SocketAddr,
    shared: Shared,
}

impl Fake {
    pub async fn start() -> Self {
        Self::start_with(|_| {}).await
    }

    pub async fn start_with(setup: impl FnOnce(&mut FakeState)) -> Self {
        let mut state = FakeState::default();
        setup(&mut state);
        let (events, _) = broadcast::channel(256);
        let (kill, _) = broadcast::channel(8);
        let shared = Shared {
            state: Arc::new(Mutex::new(state)),
            events,
            kill,
        };
        let app = Router::new()
            .route("/api/websocket", get(ws_handler))
            .route("/api/states/{entity_id}", get(rest_state))
            .route(
                "/api/config/{kind}/config/{id}",
                get(rest_config_get).post(rest_config_set),
            )
            .route("/api/config/{kind}/config/{id}", delete(rest_config_delete))
            .route("/addons/self/info", get(supervisor_info))
            .route("/discovery", post(supervisor_discovery))
            .route("/auth/token", post(oauth_token))
            .route("/auth/revoke", post(oauth_revoke))
            .with_state(shared.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // These loopback fixtures exchange small HTTP and event frames.
        let listener = listener.tap_io(|stream| stream.set_nodelay(true).unwrap());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self { addr, shared }
    }

    pub fn endpoint(&self, mode: Mode) -> Endpoint {
        self.endpoint_with(mode, TOKEN)
    }

    pub fn endpoint_with(&self, mode: Mode, token: &str) -> Endpoint {
        Endpoint {
            mode,
            rest_base: format!("http://{}/api", self.addr),
            ws_url: format!("ws://{}/api/websocket", self.addr),
            supervisor_base: (mode == Mode::Supervisor).then(|| format!("http://{}", self.addr)),
            token: Secret::new(token),
            socket: None,
        }
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut FakeState) -> R) -> R {
        f(&mut self.shared.state.lock().unwrap())
    }

    /// Everything received on `channel` whose name is `name`.
    pub fn received(&self, channel: &str, name: &str) -> Vec<Value> {
        self.with(|s| {
            s.received
                .iter()
                .filter(|r| r.channel == channel && r.name == name)
                .map(|r| r.body.clone())
                .collect()
        })
    }

    pub fn names(&self, channel: &str) -> Vec<String> {
        self.with(|s| {
            s.received
                .iter()
                .filter(|r| r.channel == channel)
                .map(|r| r.name.clone())
                .collect()
        })
    }

    /// Closes every websocket without a close frame, as a network drop does.
    pub fn drop_connections(&self) {
        let _ = self.shared.kill.send(());
    }

    /// Sends an `entity_registry_updated` event to subscribers.
    pub fn emit_registry_event(&self) {
        let _ = self
            .shared
            .events
            .send(json!({"event_type": "entity_registry_updated", "data": {"action": "create"}}));
    }
}

fn record(shared: &Shared, channel: &'static str, name: impl Into<String>, body: Value) {
    shared.state.lock().unwrap().received.push(Received {
        channel,
        name: name.into(),
        body,
    });
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

pub fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_owned()
}

fn authorized(shared: &Shared, headers: &HeaderMap) -> bool {
    let want = format!("Bearer {}", shared.state.lock().unwrap().token);
    headers.get("authorization").and_then(|v| v.to_str().ok()) == Some(want.as_str())
}

async fn rest_state(
    State(shared): State<Shared>,
    headers: HeaderMap,
    Path(entity_id): Path<String>,
) -> Response {
    if !authorized(&shared, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(
        &shared,
        "rest",
        format!("GET states/{entity_id}"),
        Value::Null,
    );
    let found = shared
        .state
        .lock()
        .unwrap()
        .states
        .iter()
        .find(|s| s["entity_id"] == entity_id)
        .cloned();
    match found {
        Some(state) => axum::Json(state).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            axum::Json(json!({"message": "Entity not found."})),
        )
            .into_response(),
    }
}

async fn rest_config_get(
    State(shared): State<Shared>,
    headers: HeaderMap,
    Path((kind, id)): Path<(String, String)>,
) -> Response {
    if !authorized(&shared, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(
        &shared,
        "rest",
        format!("GET config/{kind}/{id}"),
        Value::Null,
    );
    let s = shared.state.lock().unwrap();
    let map = if kind == "automation" {
        &s.automations
    } else {
        &s.scripts
    };
    match map.get(&id) {
        Some(config) => axum::Json(config.clone()).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            axum::Json(json!({"message": "Resource not found"})),
        )
            .into_response(),
    }
}

async fn rest_config_set(
    State(shared): State<Shared>,
    headers: HeaderMap,
    Path((kind, id)): Path<(String, String)>,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    if !authorized(&shared, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(
        &shared,
        "rest",
        format!("POST config/{kind}/{id}"),
        body.clone(),
    );
    let (hang, hung) = {
        let mut s = shared.state.lock().unwrap();
        (s.hang_create.take(), s.hung.clone())
    };
    if hang == Some(Hang::BeforeMade) {
        hung.notify_one();
        std::future::pending::<()>().await;
    }
    let (include, delay) = {
        let mut s = shared.state.lock().unwrap();
        let mut stored = body.clone();
        stored["id"] = json!(id);
        if kind == "automation" {
            s.automations.insert(id.clone(), stored);
        } else {
            s.scripts.insert(id.clone(), stored);
        }
        (
            s.include_automations || kind != "automation",
            s.registry_delay,
        )
    };
    let already = shared
        .state
        .lock()
        .unwrap()
        .registry
        .iter()
        .any(|e| e["platform"] == kind && e["unique_id"] == id);
    if include && !already {
        let entity_id = if kind == "automation" {
            format!("automation.{}", slug(body["alias"].as_str().unwrap_or(&id)))
        } else {
            format!("script.{id}")
        };
        add_registry_entry(
            &shared,
            delay,
            json!({"entity_id": entity_id, "platform": kind, "unique_id": id}),
        );
    }
    if hang == Some(Hang::AfterMade) {
        hung.notify_one();
        std::future::pending::<()>().await;
    }
    axum::Json(json!({"result": "ok"})).into_response()
}

async fn rest_config_delete(
    State(shared): State<Shared>,
    headers: HeaderMap,
    Path((kind, id)): Path<(String, String)>,
) -> Response {
    if !authorized(&shared, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(
        &shared,
        "rest",
        format!("DELETE config/{kind}/{id}"),
        Value::Null,
    );
    let mut s = shared.state.lock().unwrap();
    let blocked = s.registry.iter().any(|e| {
        e["platform"] == kind
            && e["unique_id"] == id
            && s.undeletable
                .contains(&e["entity_id"].as_str().unwrap_or("").to_owned())
    });
    if blocked {
        return (StatusCode::INTERNAL_SERVER_ERROR, "blocked").into_response();
    }
    let map = if kind == "automation" {
        &mut s.automations
    } else {
        &mut s.scripts
    };
    if map.remove(&id).is_none() {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(json!({"message": "Resource not found"})),
        )
            .into_response();
    }
    // As in Home Assistant, the entity goes with its configuration: its entry and its state.
    let gone: Vec<Value> = s
        .registry
        .iter()
        .filter(|e| e["platform"] == kind && e["unique_id"] == id)
        .map(|e| e["entity_id"].clone())
        .collect();
    s.registry
        .retain(|e| !(e["platform"] == kind && e["unique_id"] == id));
    s.states.retain(|st| !gone.contains(&st["entity_id"]));
    axum::Json(json!({"result": "ok"})).into_response()
}

/// The authorization-code code that the fake's `/auth/token` accepts.
pub const OAUTH_CODE: &str = "good-code";

fn form_pairs(body: &str) -> BTreeMap<String, String> {
    body.split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

async fn oauth_token(State(shared): State<Shared>, body: String) -> Response {
    let pairs = form_pairs(&body);
    record(&shared, "rest", "POST auth/token", json!(pairs));
    if pairs.get("code").map(String::as_str) != Some(OAUTH_CODE) {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": "invalid_grant"})),
        )
            .into_response();
    }
    let token = shared.state.lock().unwrap().token.clone();
    axum::Json(json!({
        "access_token": token, "refresh_token": "refresh-0123456789",
        "token_type": "Bearer", "expires_in": 1800,
    }))
    .into_response()
}

async fn oauth_revoke(State(shared): State<Shared>, body: String) -> Response {
    record(
        &shared,
        "rest",
        "POST auth/revoke",
        json!(form_pairs(&body)),
    );
    StatusCode::OK.into_response()
}

async fn supervisor_info(State(shared): State<Shared>, headers: HeaderMap) -> Response {
    if !authorized(&shared, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(&shared, "supervisor", "GET addons/self/info", Value::Null);
    axum::Json(
        json!({"result": "ok", "data": {"slug": "0f1e2d3c_app_builder", "name": "App Builder"}}),
    )
    .into_response()
}

async fn supervisor_discovery(
    State(shared): State<Shared>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    if !authorized(&shared, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(&shared, "supervisor", "POST discovery", body);
    axum::Json(json!({"result": "ok", "data": {"uuid": "abc"}})).into_response()
}

/// Adds a registry entry (and a state) after `delay`, then announces it.
fn add_registry_entry(shared: &Shared, delay: Duration, entry: Value) {
    let shared = shared.clone();
    let insert = move |shared: &Shared, mut entry: Value| {
        {
            let mut s = shared.state.lock().unwrap();
            entry["options"] = s.fresh_options(entry["platform"].as_str().unwrap_or(""));
            s.states
                .push(json!({"entity_id": entry["entity_id"], "state": "off", "attributes": {}}));
            s.registry.push(entry);
        }
        let _ = shared
            .events
            .send(json!({"event_type": "entity_registry_updated", "data": {"action": "create"}}));
    };
    if delay.is_zero() {
        insert(&shared, entry);
    } else {
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            insert(&shared, entry);
        });
    }
}

async fn ws_handler(ws: WebSocketUpgrade, State(shared): State<Shared>) -> Response {
    ws.on_upgrade(move |socket| connection(socket, shared))
}

async fn send(socket: &mut WebSocket, value: Value) -> bool {
    socket
        .send(Message::Text(value.to_string().into()))
        .await
        .is_ok()
}

async fn recv_json(socket: &mut WebSocket) -> Option<Value> {
    loop {
        match socket.recv().await? {
            Ok(Message::Text(text)) => return serde_json::from_str(text.as_str()).ok(),
            Ok(Message::Close(_)) | Err(_) => return None,
            Ok(_) => {}
        }
    }
}

async fn connection(mut socket: WebSocket, shared: Shared) {
    let mut kill = shared.kill.subscribe();
    let mut events = shared.events.subscribe();
    if !send(
        &mut socket,
        json!({"type": "auth_required", "ha_version": "2026.10.4"}),
    )
    .await
    {
        return;
    }
    let Some(auth) = recv_json(&mut socket).await else {
        return;
    };
    let token_ok = auth["access_token"] == shared.state.lock().unwrap().token.as_str();
    if !token_ok {
        shared.state.lock().unwrap().auth_invalid += 1;
        let _ = send(
            &mut socket,
            json!({"type": "auth_invalid", "message": "Invalid access token or password"}),
        )
        .await;
        return;
    }
    {
        let mut s = shared.state.lock().unwrap();
        s.auth_ok += 1;
        s.connections += 1;
    }
    if !send(
        &mut socket,
        json!({"type": "auth_ok", "ha_version": "2026.10.4"}),
    )
    .await
    {
        return;
    }
    let mut subs: Vec<u64> = Vec::new();
    loop {
        tokio::select! {
            message = recv_json(&mut socket) => {
                let Some(message) = message else { return };
                let id = message["id"].as_u64().unwrap_or(0);
                let kind = message["type"].as_str().unwrap_or("").to_owned();
                record(&shared, "ws", kind.clone(), message.clone());
                if kind == "test/hang" {
                    continue;
                }
                if kind == "subscribe_events" {
                    subs.push(id);
                    shared.state.lock().unwrap().subscriptions += 1;
                }
                if kind == "unsubscribe_events" {
                    let sub = message["subscription"].as_u64().unwrap_or(0);
                    subs.retain(|s| *s != sub);
                    shared.state.lock().unwrap().unsubscribes += 1;
                }
                let reply = match handle(&shared, &kind, &message) {
                    Err(("hang", _)) => continue,
                    Ok(result) => json!({"id": id, "type": "result", "success": true, "result": result}),
                    Err((code, text)) => json!({"id": id, "type": "result", "success": false, "error": {"code": code, "message": text}}),
                };
                if kind == "ping" {
                    if !send(&mut socket, json!({"id": id, "type": "pong"})).await { return; }
                    continue;
                }
                if !send(&mut socket, reply).await { return; }
            }
            _ = kill.recv() => return,
            event = events.recv() => {
                if let Ok(event) = event {
                    for sub in &subs {
                        if !send(&mut socket, json!({"id": sub, "type": "event", "event": event})).await { return; }
                    }
                }
            }
        }
    }
}

type Reply = Result<Value, (&'static str, String)>;

fn not_found(what: &str) -> (&'static str, String) {
    ("not_found", format!("{what} not found"))
}

fn handle(shared: &Shared, kind: &str, message: &Value) -> Reply {
    let mut s = shared.state.lock().unwrap();
    match kind {
        "get_states" => Ok(json!(s.states)),
        "get_config" => Ok(
            json!({"version": "2026.10.4", "time_zone": "UTC", "unit_system": {"temperature": "C"}, "language": "en", "country": "US", "currency": "USD"}),
        ),
        "get_services" => Ok(s.services.clone()),
        "config/entity_registry/list" => Ok(json!(s.registry)),
        "config/device_registry/list" => Ok(json!(s.devices)),
        "config/area_registry/list" => Ok(json!(s.areas)),
        "config/floor_registry/list" => Ok(json!(s.floors)),
        "config/label_registry/list" => Ok(json!(s.labels)),
        "config/auth/list" => Ok(json!(s.users)),
        "auth/current_user" => Ok(
            json!({"id": "u-me", "name": "Builder", "is_owner": false, "is_admin": s.current_user_admin}),
        ),
        "subscribe_events" | "unsubscribe_events" | "ping" => Ok(Value::Null),
        "validate_config" => {
            let verdict = |key: &str| {
                if message.get(key).is_none() {
                    return Value::Null;
                }
                match &s.config_error {
                    Some(error) if key == "actions" => json!({"valid": false, "error": error}),
                    _ => json!({"valid": true}),
                }
            };
            Ok(json!({
                "triggers": verdict("triggers"),
                "conditions": verdict("conditions"),
                "actions": verdict("actions"),
            }))
        }
        "config/entity_registry/get" => {
            let id = message["entity_id"].as_str().unwrap_or("");
            s.registry
                .iter()
                .find(|e| e["entity_id"] == id)
                .cloned()
                .ok_or_else(|| not_found("Entity"))
        }
        "config/entity_registry/update" => {
            let old = message["entity_id"].as_str().unwrap_or("").to_owned();
            let new = message["new_entity_id"].as_str().unwrap_or("").to_owned();
            if s.registry.iter().any(|e| e["entity_id"] == new.as_str()) {
                return Err((
                    "invalid_info",
                    "Entity with this ID is already registered".into(),
                ));
            }
            let entry = s
                .registry
                .iter_mut()
                .find(|e| e["entity_id"] == old.as_str())
                .ok_or_else(|| not_found("Entity"))?;
            entry["entity_id"] = json!(new);
            for state in &mut s.states {
                if state["entity_id"] == old.as_str() {
                    state["entity_id"] = json!(new);
                }
            }
            Ok(json!({"entity_entry": {}}))
        }
        k if k.starts_with("app_builder/admin/") => admin(&mut s, k, message),
        k => helper(&mut s, shared, k, message),
    }
}

fn helper(s: &mut FakeState, shared: &Shared, kind: &str, message: &Value) -> Reply {
    let Some((domain, op)) = kind.split_once('/') else {
        return Err(("unknown_command", format!("unknown command {kind}")));
    };
    let key = format!("{domain}_id");
    match op {
        "list" => Ok(json!(s.helpers.get(domain).cloned().unwrap_or_default())),
        "create" => {
            let hang = s.hang_create.take();
            if hang == Some(Hang::BeforeMade) {
                s.hung.notify_one();
                return Err(("hang", String::new()));
            }
            let name = message["name"].as_str().unwrap_or("helper").to_owned();
            let items = s.helpers.entry(domain.to_owned()).or_default();
            let base = slug(&name);
            let mut id = base.clone();
            let mut n = 2;
            while items.iter().any(|i| i["id"] == id.as_str()) {
                id = format!("{base}_{n}");
                n += 1;
            }
            let mut item = message.clone();
            let obj = item.as_object_mut().unwrap();
            obj.remove("type");
            obj.remove("id");
            item["id"] = json!(id);
            items.push(item.clone());
            let delay = s.registry_delay;
            let mut entry =
                json!({"entity_id": format!("{domain}.{id}"), "platform": domain, "unique_id": id});
            if hang == Some(Hang::AfterMade) {
                // Made, with its entry, and never answered.
                entry["options"] = s.fresh_options(domain);
                s.states.push(
                    json!({"entity_id": entry["entity_id"], "state": "off", "attributes": {}}),
                );
                s.registry.push(entry);
                s.hung.notify_one();
                return Err(("hang", String::new()));
            }
            // Release the lock before add_registry_entry takes it.
            let shared = shared.clone();
            tokio::spawn(async move {
                add_registry_entry(&shared, delay, entry);
            });
            Ok(item)
        }
        "update" => {
            match s.fail_helper_update_after {
                Some(0) => {
                    s.fail_helper_update_after = None;
                    return Err(("home_assistant_error", "cannot update".into()));
                }
                Some(left) => s.fail_helper_update_after = Some(left - 1),
                None => {}
            }
            let id = message[key.as_str()].as_str().unwrap_or("").to_owned();
            let item = s
                .helpers
                .get_mut(domain)
                .and_then(|v| v.iter_mut().find(|i| i["id"] == id.as_str()))
                .ok_or_else(|| not_found("Item"))?;
            for (k, v) in message.as_object().unwrap() {
                if k != "type" && k != "id" && k != &key {
                    item[k] = v.clone();
                }
            }
            Ok(item.clone())
        }
        "delete" => {
            let id = message[key.as_str()].as_str().unwrap_or("").to_owned();
            let entity_id = format!("{domain}.{id}");
            let present = s
                .registry
                .iter()
                .find(|e| e["platform"] == domain && e["unique_id"] == id.as_str())
                .map(|e| e["entity_id"].as_str().unwrap_or("").to_owned());
            if let Some(entity) = &present
                && s.undeletable.contains(entity)
            {
                return Err(("home_assistant_error", "cannot delete".into()));
            }
            let items = s.helpers.get_mut(domain).ok_or_else(|| not_found("Item"))?;
            let before = items.len();
            items.retain(|i| i["id"] != id.as_str());
            if items.len() == before {
                return Err(not_found("Item"));
            }
            s.registry
                .retain(|e| !(e["platform"] == domain && e["unique_id"] == id.as_str()));
            s.states.retain(|st| {
                st["entity_id"] != entity_id.as_str()
                    && Some(st["entity_id"].as_str().unwrap_or("").to_owned()) != present
            });
            Ok(Value::Null)
        }
        _ => Err(("unknown_command", format!("unknown command {kind}"))),
    }
}

fn admin(s: &mut FakeState, kind: &str, message: &Value) -> Reply {
    let app_id = message["app_id"].as_str().unwrap_or("").to_owned();
    match kind {
        "app_builder/admin/list" => Ok(json!({"apps": s.apps.values().collect::<Vec<_>>()})),
        "app_builder/admin/get" => s
            .apps
            .get(&app_id)
            .cloned()
            .ok_or(("app_not_found", "no such app".into())),
        "app_builder/admin/upload" => {
            let id = message["upload_id"].as_str().unwrap_or("").to_owned();
            let seq = message["seq"].as_u64().unwrap_or(u64::MAX);
            let data = base64::engine::general_purpose::STANDARD
                .decode(message["data"].as_str().unwrap_or(""))
                .map_err(|_| ("invalid_format", "bad base64".to_owned()))?;
            if data.len() > 1_048_576 {
                return Err(("invalid_format", "chunk too large".into()));
            }
            let upload = s.uploads.entry(id).or_default();
            if seq != upload.chunks.len() as u64 {
                return Err(("upload_incomplete", "chunks out of order".into()));
            }
            let last = message["last"].as_bool().unwrap_or(false);
            upload.chunks.push((seq, data.len(), last));
            upload.data.extend(data);
            upload.complete = last;
            Ok(json!({"received": upload.data.len()}))
        }
        "app_builder/admin/publish" => {
            if s.fail_publish {
                return Err(("invalid_manifest", "the manifest was refused".into()));
            }
            let id = message["upload_id"].as_str().unwrap_or("");
            let upload = s
                .uploads
                .get(id)
                .filter(|u| u.complete)
                .ok_or(("upload_incomplete", "no complete upload".to_owned()))?;
            let digest = hex(&Sha256::digest(&upload.data));
            if digest != message["sha256"].as_str().unwrap_or("")
                || upload.data.len() as u64 != message["size"].as_u64().unwrap_or(0)
            {
                return Err((
                    "upload_incomplete",
                    "the page does not match its sha256 or size".into(),
                ));
            }
            let record = json!({
                "app_id": app_id, "name": message["name"], "icon": message["icon"], "version": message["version"],
                "manifest": message["manifest"], "grants": message["grants"], "access": message["access"],
                "users": message["users"], "owned": message["owned"], "url_path": format!("ab-{app_id}"),
                "sha256": digest, "published_at": "2026-10-26T12:00:00+00:00", "published_by": message["acting_user_id"],
            });
            s.apps.insert(app_id, record.clone());
            Ok(record)
        }
        "app_builder/admin/unpublish" => s
            .apps
            .remove(&app_id)
            .map(|_| Value::Null)
            .ok_or(("app_not_found", "no such app".into())),
        "app_builder/admin/set_access" | "app_builder/admin/set_owned" => {
            let app = s
                .apps
                .get_mut(&app_id)
                .ok_or(("app_not_found", "no such app".to_owned()))?;
            for field in ["access", "users", "owned"] {
                if message.get(field).is_some() {
                    app[field] = message[field].clone();
                }
            }
            Ok(app.clone())
        }
        "app_builder/admin/activity" => Ok(json!({"entries": [{
            "at": "2026-10-26T12:00:00+00:00", "user_id": "u1", "user_name": "Alex", "op": "call",
            "item": "light.turn_on", "targets": ["light.kitchen"], "result": "refused", "code": "outside_manifest",
        }]})),
        "app_builder/admin/issue/create" | "app_builder/admin/issue/delete" => Ok(Value::Null),
        "app_builder/admin/judge" => {
            if let Some(problem) = &s.judge_problem {
                return Ok(json!({"allowed": false, "needs": {}, "problems": [problem]}));
            }
            let effect = &message["effect"];
            // The audience stands in as the users the app names; a grant that names users
            // covers the item only when it names each of them, as the integration's does.
            let audience = message["users"].as_array().cloned().unwrap_or_default();
            let granted = |item: &str| {
                message["grants"].as_array().is_some_and(|g| {
                    g.iter().any(|g| {
                        g["item"] == item
                            && g["users"]
                                .as_array()
                                .is_none_or(|named| audience.iter().all(|u| named.contains(u)))
                    })
                })
            };
            // What the app does not own needs a grant on it; what it names, sensitive or not.
            let mut needs: Vec<String> = Vec::new();
            if effect["kind"] == "foreign" {
                for key in ["entity_id", "new_entity_id"] {
                    if let Some(item) = effect[key].as_str().filter(|i| !granted(i)) {
                        needs.push(item.to_owned());
                    }
                }
            }
            let named = format!(
                "{} {} {} {}",
                effect["entity_id"], effect["new_entity_id"], effect["config"], effect["current"]
            );
            for item in &s.sensitive {
                if named.contains(item.as_str()) && !granted(item) && !needs.contains(item) {
                    needs.push(item.clone());
                }
            }
            // As the integration judges an app's own: a script, an automation or a scene it
            // starts needs a grant, and a helper it names a read, unless the app owns it.
            let mut reads = Vec::new();
            if effect["kind"] == "owned" {
                let owns = judged_owns(message, &s.registry);
                let listed = |row: &str, item: &str| {
                    message["manifest"]["access"][row]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|v| v == item))
                };
                for token in entity_tokens(&effect["config"]) {
                    let domain = token.split('.').next().unwrap_or_default();
                    if owns.contains(&token) {
                        continue;
                    }
                    if ["script", "automation", "scene"].contains(&domain) {
                        if !granted(&token) && !needs.contains(&token) {
                            needs.push(token);
                        }
                    } else if crate::types::HelperDomain::parse(domain).is_some()
                        && !listed("reads", &token)
                        && !reads.contains(&token)
                    {
                        reads.push(token);
                    }
                }
            }
            let problems: Vec<String> = needs
                .iter()
                .map(|item| format!("{item} is sensitive and not granted"))
                .chain(
                    reads
                        .iter()
                        .map(|item| format!("{item} is not in the app's reads or owns")),
                )
                .collect();
            let mut answer = json!({
                "allowed": problems.is_empty(),
                "needs": {"reads": reads, "calls": [], "sensitive": needs},
                "problems": problems,
            });
            if !needs.is_empty() {
                answer["needs"]["users"] = json!(audience);
            }
            Ok(answer)
        }
        _ => Err(("unknown_command", format!("unknown command {kind}"))),
    }
}

/// What the judge takes the app to own, as the integration narrows it: each record of `owned`
/// whose entity the manifest lists in `owns` and whose registry entry has the record's unique id
/// and its mark.
fn judged_owns(message: &Value, registry: &[Value]) -> Vec<String> {
    let listed = message["manifest"]["access"]["owns"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    message["owned"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|record| {
            let entity_id = &record["entity_id"];
            listed.contains(entity_id)
                && record["instance"].is_string()
                && registry.iter().any(|e| {
                    e["entity_id"] == *entity_id
                        && e["unique_id"] == record["unique_id"]
                        && e["options"]["app_builder"]["instance"] == record["instance"]
                })
        })
        .filter_map(|record| record["entity_id"].as_str().map(str::to_owned))
        .collect()
}

/// The entity ids a configuration names, outside its actions' and services' names.
fn entity_tokens(config: &Value) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut stack = vec![config];
    while let Some(value) = stack.pop() {
        match value {
            Value::String(text) => {
                let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
                for token in text.split(|c: char| !plain(c) && c != '.') {
                    let entity = token
                        .split_once('.')
                        .is_some_and(|(d, o)| !d.is_empty() && !o.is_empty() && !o.contains('.'));
                    if entity && !found.iter().any(|f| f == token) {
                        found.push(token.to_owned());
                    }
                }
            }
            Value::Array(items) => stack.extend(items),
            Value::Object(fields) => stack.extend(
                fields
                    .iter()
                    .filter(|(key, _)| !matches!(key.as_str(), "action" | "service"))
                    .map(|(_, v)| v),
            ),
            _ => {}
        }
    }
    found
}
