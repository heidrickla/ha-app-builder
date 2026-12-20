//! Shared set-up of the builder's end-to-end tests: an in-process Home Assistant, the whole
//! server on a loopback port, and a client that speaks the API as an admin does.
#![allow(dead_code, clippy::pedantic)]

pub mod listeners;
pub mod world;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::connect_info::MockConnectInfo;
use axum::serve::ListenerExt;
use builder::{Config, Core, router};
use ha::Mode;
use ha::testing::{Fake, FakeState};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use tempfile::TempDir;

pub const WAIT: Duration = Duration::from_secs(240);

/// The agent's user for the cases that run the agent as a lower user: a stand-in 8000 above
/// `AB_STAND_IN_FIRST`, apart from the other crates' stand-ins, so the warden's place workers
/// never run as a user of the table.
pub fn stand_in_agent() -> agents::RunAs {
    let uid = std::env::var("AB_STAND_IN_FIRST")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .map_or_else(
            || 1_000_000 + (std::process::id() % 1_000_000) * 4096 + 8000,
            |first| first + 8000,
        );
    agents::RunAs { uid, gid: uid }
}

pub struct Env {
    pub core: Arc<Core>,
    pub fake: Fake,
    pub base: String,
    pub dir: TempDir,
    pub http: reqwest::Client,
    pub mode: Mode,
    pub headers: Vec<(&'static str, String)>,
}

/// A browser is needed for the checks. Without one the test is skipped, unless the run says a
/// browser must be present.
pub fn chromium_or_skip() -> bool {
    if harness::browser::find_chromium(None).is_some() {
        return true;
    }
    assert!(
        std::env::var("AB_REQUIRE_CHROMIUM").is_err(),
        "AB_REQUIRE_CHROMIUM is set but Chromium was not found"
    );
    eprintln!("skipped: Chromium was not found");
    false
}

pub fn seed(state: &mut FakeState) {
    state.states = vec![json!({
        "entity_id": "light.kitchen", "state": "on",
        "attributes": {"friendly_name": "Kitchen"},
    })];
    state.registry = vec![json!({
        "entity_id": "light.kitchen", "platform": "hue", "unique_id": "k1", "original_name": "Kitchen",
    })];
    state.services = json!({
        "light": {
            "turn_on": {"name": "Turn on", "fields": {}, "target": {"entity": [{"domain": ["light"]}]}},
            "turn_off": {"name": "Turn off", "fields": {}, "target": {"entity": [{"domain": ["light"]}]}},
        },
        "timer": {
            "start": {"name": "Start", "fields": {}, "target": {"entity": [{"domain": ["timer"]}]}},
            "cancel": {"name": "Cancel", "fields": {}, "target": {"entity": [{"domain": ["timer"]}]}},
        },
    });
    state.users = vec![
        json!({"id": "u-admin", "name": "Alex", "is_active": true, "group_ids": ["system-admin"], "system_generated": false}),
        json!({"id": "u-guest", "name": "Sam", "is_active": true, "group_ids": ["system-users"], "system_generated": false}),
    ];
}

/// A file where the Codex binary would be; the qualification checks it exists before it asks
/// the server anything.
fn stand_in_binary(data: &std::path::Path) -> PathBuf {
    std::fs::create_dir_all(data).unwrap();
    let path = data.join("codex-stand-in");
    std::fs::write(&path, "").unwrap();
    path
}

/// Copies the files of the image's folder `name` into `to`, so a test can treat them as the
/// image's files without touching the source tree.
fn copy_image_dir(name: &str, to: &std::path::Path) -> PathBuf {
    let from = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name);
    let target = to.join(name);
    std::fs::create_dir_all(&target).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        std::fs::copy(entry.path(), target.join(entry.file_name())).unwrap();
    }
    target
}

fn config(
    dir: &TempDir,
    mode: Mode,
    ha_url: Option<String>,
    run_as: Option<agents::RunAs>,
) -> Config {
    let data = dir.path().join("data");
    let image = dir.path().join("image");
    Config {
        mode,
        library: copy_image_dir("library", &image),
        skills: copy_image_dir("skills", &image),
        // A program that does not exist, so no test can start a real Claude Code.
        claude_bin: dir.path().join("no-claude"),
        codex_bin: stand_in_binary(&data),
        listen: SocketAddr::from(([127, 0, 0, 1], 0)),
        mcp_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        public_url: ha_url,
        run_as,
        log_level: tracing::level_filters::LevelFilter::OFF,
        axe: std::env::var("AB_AXE").ok().map(PathBuf::from),
        options: Arc::default(),
        data,
    }
}

impl Env {
    pub async fn start(mode: Mode) -> Self {
        Self::start_as(mode, builder::peer::SUPERVISOR_PEER.into(), |_| {}).await
    }

    /// `peer` is the address every connection to the server appears to come from.
    pub async fn start_as(
        mode: Mode,
        peer: std::net::IpAddr,
        setup: impl FnOnce(&mut FakeState),
    ) -> Self {
        Self::start_with(mode, peer, None, setup).await
    }

    /// `local` is the local-model qualifier to run with; the default reports none.
    pub async fn start_with(
        mode: Mode,
        peer: std::net::IpAddr,
        local: Option<Arc<builder::qualification::LocalQualifier>>,
        setup: impl FnOnce(&mut FakeState),
    ) -> Self {
        Self::start_routed(mode, peer, local, setup, router).await
    }

    /// As [`Env::start_with`], serving the router `build` makes from the core in place of the
    /// builder's own.
    pub async fn start_routed(
        mode: Mode,
        peer: std::net::IpAddr,
        local: Option<Arc<builder::qualification::LocalQualifier>>,
        setup: impl FnOnce(&mut FakeState),
        build: impl FnOnce(Arc<Core>) -> axum::Router,
    ) -> Self {
        Self::start_full(mode, peer, local, setup, build, None).await
    }

    /// As [`Env::start_routed`], with the builder configured to run the agent as another user
    /// (`run_as`), so the paths that drop privileges are taken.
    pub async fn start_full(
        mode: Mode,
        peer: std::net::IpAddr,
        local: Option<Arc<builder::qualification::LocalQualifier>>,
        setup: impl FnOnce(&mut FakeState),
        build: impl FnOnce(Arc<Core>) -> axum::Router,
        run_as: Option<agents::RunAs>,
    ) -> Self {
        builder::init_tls();
        // Every socket this start binds is registered before the lock is let go.
        let mut registry = listeners::REGISTRY.lock().await;
        let fake = Fake::start_with(|state| {
            seed(state);
            setup(state);
        })
        .await;
        registry.push((
            fake.addr,
            listeners::Kind::Fixture("the fake Home Assistant"),
        ));
        let dir = tempfile::tempdir().unwrap();
        let ha_url = (mode == Mode::Container).then(|| format!("http://{}", fake.addr));
        let qualifier: Arc<dyn builder::qualifier::Qualifier> = match &local {
            Some(q) => q.clone(),
            None => Arc::new(builder::qualifier::NotAvailable),
        };
        let core = Core::new(config(&dir, mode, ha_url, run_as), qualifier)
            .await
            .unwrap();
        if let Some(q) = &local {
            q.attach(&core).await;
        }
        // The builder reaches the fake only through an HA broker of its own, as the add-on's
        // builder reaches Home Assistant only through the add-on's.
        let broker = ha::broker::in_process(fake.endpoint(mode)).unwrap();
        core.ha.attach(broker);
        core.ha.connect().await.unwrap();
        let mut settings = core.store.load_settings().unwrap();
        settings.allow_script_agent = true;
        core.store.save_settings(&settings).unwrap();
        for declared in builder::routes::LISTENERS {
            registry.push((
                listeners::declared_addr(declared.site, &core),
                listeners::Kind::Declared(declared.site),
            ));
        }
        let app = build(core.clone()).layer(MockConnectInfo(SocketAddr::new(peer, 40000)));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        registry.push((addr, listeners::Kind::Builder));
        // These loopback fixtures exchange small HTTP and event frames.
        let listener = listener.tap_io(|stream| stream.set_nodelay(true).unwrap());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let headers = if mode == Mode::Supervisor {
            admin_headers()
        } else {
            vec![("x-requested-with", "app-builder".to_owned())]
        };
        Self {
            core,
            fake,
            base: format!("http://{addr}"),
            dir,
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            mode,
            headers,
        }
    }

    pub fn as_person(&mut self, id: &str, name: &str, groups: &str) {
        self.headers = vec![
            ("x-remote-user-id", id.to_owned()),
            ("x-remote-user-display-name", name.to_owned()),
            ("x-remote-user-groups", groups.to_owned()),
            ("x-requested-with", "app-builder".to_owned()),
        ];
    }

    pub async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = self.http.request(method, format!("{}{path}", self.base));
        for (name, value) in &self.headers {
            request = request.header(*name, value);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        (
            status,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        )
    }

    pub async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.send(Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        self.send(Method::POST, path, Some(body)).await
    }

    /// A script for the scripted agent, as the request carries it. The name labels it only.
    pub fn script(&self, _name: &str, script: &Value) -> String {
        script.to_string()
    }

    /// Starts a build with the scripted agent: `(app_id, build_id)`.
    pub async fn create(&self, prompt: &str, sample: &str, script: &str) -> (String, String) {
        self.create_in_mode(prompt, sample, script, None).await
    }

    /// Starts a build in the page mode asked for (`None` leaves it out of the request).
    pub async fn create_in_mode(
        &self,
        prompt: &str,
        sample: &str,
        script: &str,
        mode: Option<&str>,
    ) -> (String, String) {
        let mut body = json!({"prompt": prompt, "sample_id": sample, "provider": "script", "script": parse(script)});
        if let Some(mode) = mode {
            body["mode"] = json!(mode);
        }
        let (status, body) = self.post("/api/apps", body).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        (
            body["app_id"].as_str().unwrap().to_owned(),
            body["build_id"].as_str().unwrap().to_owned(),
        )
    }

    pub async fn change(&self, app_id: &str, prompt: &str, script: &str) -> String {
        let (status, body) = self.change_in_mode(app_id, prompt, script, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["build_id"].as_str().unwrap().to_owned()
    }

    /// Asks for a change in the page mode given (`None` leaves it out): the raw answer.
    pub async fn change_in_mode(
        &self,
        app_id: &str,
        prompt: &str,
        script: &str,
        mode: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut body = json!({"prompt": prompt, "provider": "script", "script": parse(script)});
        if let Some(mode) = mode {
            body["mode"] = json!(mode);
        }
        self.post(&format!("/api/apps/{app_id}/builds"), body).await
    }

    /// Reads the build's event stream from event `after + 1` (from the first when `None`)
    /// until `until` holds for what has arrived, or the stream ends.
    pub async fn events(
        &self,
        build_id: &str,
        after: Option<usize>,
        until: impl Fn(&[Ev]) -> bool,
    ) -> Vec<Ev> {
        let mut request = self
            .http
            .get(format!("{}/api/builds/{build_id}/events", self.base));
        for (name, value) in &self.headers {
            request = request.header(*name, value);
        }
        if let Some(id) = after {
            request = request.header("last-event-id", id.to_string());
        }
        let mut response = request.send().await.unwrap();
        // The refusal's body says why, which the status alone does not.
        if response.status() != StatusCode::OK {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            panic!("the build's event stream answered {status}: {body}");
        }
        let mut events = Vec::new();
        let mut buffer = String::new();
        let read = async {
            while let Some(chunk) = response.chunk().await.unwrap() {
                buffer.push_str(&String::from_utf8_lossy(&chunk).replace("\r\n", "\n"));
                while let Some(end) = buffer.find("\n\n") {
                    let block: String = buffer.drain(..end + 2).collect();
                    if let Some(event) = Ev::parse(&block) {
                        events.push(event);
                    }
                }
                if until(&events) {
                    break;
                }
            }
        };
        tokio::time::timeout(WAIT, read)
            .await
            .unwrap_or_else(|_| panic!("the build's events did not reach the expected point"));
        events
    }

    pub async fn until_event(&self, build_id: &str, name: &str) -> Vec<Ev> {
        self.events(build_id, None, |events| {
            events.iter().any(|e| e.name == name)
        })
        .await
    }

    /// The `done` event, with every event before it.
    pub async fn finished(&self, build_id: &str) -> (Value, Vec<Ev>) {
        let events = self.until_event(build_id, "done").await;
        let Some(done) = events.iter().find(|e| e.name == "done") else {
            let names: Vec<&str> = events.iter().map(|e| e.name.as_str()).collect();
            panic!("the build's event stream closed without `done`; it gave {names:?}");
        };
        let done = done.data.clone();
        (done, events)
    }

    /// Waits for the plan, confirms it as the person would, and returns the plan event.
    pub async fn confirm(&self, build_id: &str) -> Value {
        let events = self.until_event(build_id, "plan").await;
        let plan = events
            .iter()
            .find(|e| e.name == "plan")
            .unwrap()
            .data
            .clone();
        let entities: Vec<Value> = plan["entities"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| json!({"name": e["name"], "entity_id": e["entity_id"], "role": e["role"]}))
            .collect();
        let (status, body) = self
            .post(
                &format!("/api/builds/{build_id}/plan"),
                json!({"entities": entities, "manifest": plan["manifest"]}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        plan
    }
}

/// The script back as JSON; text that is not JSON goes as a string, which the builder refuses.
fn parse(script: &str) -> Value {
    serde_json::from_str(script).unwrap_or_else(|_| Value::String(script.to_owned()))
}

pub fn admin_headers() -> Vec<(&'static str, String)> {
    vec![
        ("x-remote-user-id", "u-admin".to_owned()),
        ("x-remote-user-display-name", "Alex".to_owned()),
        ("x-remote-user-groups", "system-admin".to_owned()),
        ("x-requested-with", "app-builder".to_owned()),
    ]
}

#[derive(Debug, Clone)]
pub struct Ev {
    pub id: Option<usize>,
    pub name: String,
    pub data: Value,
}

impl Ev {
    fn parse(block: &str) -> Option<Self> {
        let (mut id, mut name, mut data) = (None, None, String::new());
        for line in block.lines() {
            if let Some(v) = line.strip_prefix("id:") {
                id = v.trim().parse().ok();
            } else if let Some(v) = line.strip_prefix("event:") {
                name = Some(v.trim().to_owned());
            } else if let Some(v) = line.strip_prefix("data:") {
                data.push_str(v.strip_prefix(' ').unwrap_or(v));
            }
        }
        Some(Self {
            id,
            name: name?,
            data: serde_json::from_str(&data).unwrap_or(Value::Null),
        })
    }
}

/// A `step` event with this label and status.
pub fn has_step(events: &[Ev], label: &str, status: &str) -> bool {
    events
        .iter()
        .any(|e| e.name == "step" && e.data["label"] == label && e.data["status"] == status)
}
