//! Fake model servers for the four kinds, a fake builder, and the directories a
//! qualification needs. Nothing here talks to a real model or host.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use qualify::{BuildOne, QUALIFYING, QualifyConfig, SampleJob, SampleVerdict, Timeouts};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ollama,
    LlamaCpp,
    LmStudio,
    Vllm,
    /// Answers `/v1/models` with names only, as a server that reports no window does.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Responses {
    /// Reads the whole prompt and gives the code word back.
    Correct,
    /// No `/v1/responses` route.
    Absent,
    /// Keeps only the last `keep` tokens of the prompt, as a server with a smaller window
    /// than it reports does, and says so in `usage`.
    Truncate { keep: u64 },
    /// Reads the whole prompt and answers something else.
    IgnoreCode,
    /// Answers without a `usage` object.
    NoUsage,
    /// Answers HTTP 500.
    Broken,
}

#[derive(Debug, Clone)]
pub struct Spec {
    pub kind: Kind,
    pub model: String,
    /// The window the server reports; `None` leaves the field out.
    pub context: Option<u64>,
    /// LM Studio: the model has a loaded instance. Ollama: a generate request loads it.
    pub loaded: bool,
    /// Ollama: the model is unknown, so loading it answers 404.
    pub unknown_model: bool,
    pub responses: Responses,
}

impl Spec {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            model: "coder:30b".into(),
            context: Some(65_536),
            loaded: true,
            unknown_model: false,
            responses: Responses::Correct,
        }
    }

    pub fn context(mut self, context: Option<u64>) -> Self {
        self.context = context;
        self
    }

    pub fn responses(mut self, responses: Responses) -> Self {
        self.responses = responses;
        self
    }
}

#[derive(Debug, Clone)]
pub struct Seen {
    pub method: &'static str,
    pub path: String,
    pub body: Value,
    pub authorization: Option<String>,
}

struct Shared {
    spec: Spec,
    loaded: Mutex<bool>,
    seen: Mutex<Vec<Seen>>,
}

pub struct FakeServer {
    pub addr: SocketAddr,
    shared: Arc<Shared>,
    task: JoinHandle<()>,
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeServer {
    pub async fn start(spec: Spec) -> Self {
        let shared = Arc::new(Shared {
            loaded: Mutex::new(spec.loaded && spec.kind != Kind::Ollama),
            spec,
            seen: Mutex::default(),
        });
        let app = Router::new()
            .route("/api/ps", get(ollama_ps))
            .route("/api/generate", post(ollama_generate))
            .route("/props", get(props))
            .route("/api/v1/models", get(lm_studio_models))
            .route("/v1/models", get(openai_models))
            .route("/v1/responses", post(responses))
            .with_state(shared.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self { addr, shared, task }
    }

    /// The base URL the config carries.
    pub fn base_url(&self) -> String {
        format!("http://{}/v1", self.addr)
    }

    pub fn host(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.shared.seen.lock().unwrap().clone()
    }

    pub fn paths(&self) -> Vec<String> {
        self.seen().into_iter().map(|s| s.path).collect()
    }

    pub fn model(&self) -> String {
        self.shared.spec.model.clone()
    }
}

type Ctx = State<Arc<Shared>>;

fn note(shared: &Shared, method: &'static str, path: &str, body: Value, auth: Option<String>) {
    shared.seen.lock().unwrap().push(Seen {
        method,
        path: path.into(),
        body,
        authorization: auth,
    });
}

fn bearer(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

async fn ollama_ps(
    State(s): Ctx,
    headers: axum::http::HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    note(&s, "GET", "/api/ps", Value::Null, bearer(&headers));
    if s.spec.kind != Kind::Ollama {
        return Err(StatusCode::NOT_FOUND);
    }
    let loaded = *s.loaded.lock().unwrap();
    let models = if loaded {
        let mut entry = json!({"name": s.spec.model, "model": s.spec.model, "size": 1});
        if let Some(c) = s.spec.context {
            entry["context_length"] = json!(c);
        }
        json!([entry])
    } else {
        json!([])
    };
    Ok(Json(json!({"models": models})))
}

async fn ollama_generate(
    State(s): Ctx,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    note(&s, "POST", "/api/generate", body.clone(), bearer(&headers));
    if s.spec.kind != Kind::Ollama || s.spec.unknown_model || body["model"] != json!(s.spec.model) {
        return Err(StatusCode::NOT_FOUND);
    }
    assert_eq!(
        body["prompt"],
        json!(""),
        "the load request has an empty prompt"
    );
    assert_eq!(body["keep_alive"], json!("10m"));
    *s.loaded.lock().unwrap() = s.spec.loaded;
    Ok(Json(json!({"model": s.spec.model, "done": true})))
}

async fn props(
    State(s): Ctx,
    headers: axum::http::HeaderMap,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
) -> Result<Json<Value>, StatusCode> {
    note(
        &s,
        "GET",
        &format!("/props?{}", query.unwrap_or_default()),
        Value::Null,
        bearer(&headers),
    );
    if s.spec.kind != Kind::LlamaCpp {
        return Err(StatusCode::NOT_FOUND);
    }
    let mut settings = json!({"temperature": 0.8});
    if let Some(c) = s.spec.context {
        settings["n_ctx"] = json!(c);
    }
    Ok(Json(
        json!({"default_generation_settings": settings, "total_slots": 1}),
    ))
}

async fn lm_studio_models(
    State(s): Ctx,
    headers: axum::http::HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    note(&s, "GET", "/api/v1/models", Value::Null, bearer(&headers));
    if s.spec.kind != Kind::LmStudio {
        return Err(StatusCode::NOT_FOUND);
    }
    let instances = if *s.loaded.lock().unwrap() {
        let mut config = json!({"parallel": 4});
        if let Some(c) = s.spec.context {
            config["context_length"] = json!(c);
        }
        json!([{"id": s.spec.model, "config": config}])
    } else {
        json!([])
    };
    Ok(Json(json!({"models": [
        {"type": "llm", "key": "other/model", "max_context_length": 8192, "loaded_instances": []},
        {"type": "llm", "key": s.spec.model, "max_context_length": 131_072, "loaded_instances": instances},
    ]})))
}

async fn openai_models(
    State(s): Ctx,
    headers: axum::http::HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    note(&s, "GET", "/v1/models", Value::Null, bearer(&headers));
    match s.spec.kind {
        Kind::Vllm => {
            let mut entry = json!({"id": s.spec.model, "object": "model"});
            if let Some(c) = s.spec.context {
                entry["max_model_len"] = json!(c);
            }
            Ok(Json(
                json!({"data": [{"id": "decoy", "max_model_len": 1024}, entry]}),
            ))
        }
        Kind::Other => Ok(Json(
            json!({"data": [{"id": s.spec.model, "object": "model"}]}),
        )),
        _ => Err(StatusCode::NOT_FOUND),
    }
}

/// Tokens as a server counts them: about one per four characters.
pub fn tokens_of(text: &str) -> u64 {
    text.len() as u64 / 4 + 8
}

async fn responses(
    State(s): Ctx,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    note(&s, "POST", "/v1/responses", body.clone(), bearer(&headers));
    let mode = s.spec.responses;
    if mode == Responses::Absent {
        return Err(StatusCode::NOT_FOUND);
    }
    if mode == Responses::Broken {
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    }
    let shaped = body["model"] == json!(s.spec.model)
        && body["store"] == json!(false)
        && body["max_output_tokens"].is_u64()
        && body["input"].is_string();
    if !shaped {
        return Err(StatusCode::BAD_REQUEST);
    }
    let input = body["input"].as_str().unwrap();
    let code: String = input.chars().take(8).collect();
    let tokens = tokens_of(input);
    let (read, text) = match mode {
        Responses::Truncate { keep } => (keep.min(tokens), "I do not see a code word.".to_owned()),
        Responses::IgnoreCode => (tokens, "banana".to_owned()),
        _ => (tokens, code),
    };
    let mut answer = json!({
        "id": "resp_1", "object": "response", "status": "completed",
        "output": [{"type": "message", "role": "assistant",
            "content": [{"type": "output_text", "text": text}]}],
    });
    if mode != Responses::NoUsage {
        answer["usage"] =
            json!({"input_tokens": read, "output_tokens": 4, "total_tokens": read + 4});
    }
    Ok(Json(answer))
}

/// A fake build loop: the first `pass` qualifying samples pass, or a rule decides.
pub struct FakeBuilder {
    decide: Box<dyn Fn(&SampleJob) -> SampleVerdict + Send + Sync>,
    pub seen: Mutex<Vec<SampleJob>>,
}

impl FakeBuilder {
    pub fn passing_first(count: usize) -> Self {
        Self::deciding(move |job| {
            let passed = (job.number as usize) <= count;
            SampleVerdict {
                passed,
                rounds_used: if passed { 1 } else { job.rounds },
                detail: if passed {
                    "all checks passed"
                } else {
                    "the checks still failed"
                }
                .into(),
            }
        })
    }

    pub fn deciding(f: impl Fn(&SampleJob) -> SampleVerdict + Send + Sync + 'static) -> Self {
        Self {
            decide: Box::new(f),
            seen: Mutex::default(),
        }
    }

    pub fn ids(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|j| j.sample.id.clone())
            .collect()
    }
}

#[async_trait]
impl BuildOne for FakeBuilder {
    async fn build_one(&self, job: &SampleJob) -> SampleVerdict {
        self.seen.lock().unwrap().push(job.clone());
        (self.decide)(job)
    }
}

/// A library directory with the sixteen qualifying samples, and the Codex stand-in.
pub struct Env {
    pub tmp: tempfile::TempDir,
    pub library: PathBuf,
    pub work: PathBuf,
}

pub fn fake_codex() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fake-codex-probe"))
}

impl Env {
    pub fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let library = tmp.path().join("samples");
        let work = tmp.path().join("work");
        std::fs::create_dir_all(&library).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        for (category, id) in QUALIFYING {
            let outcome = if category == "limits" {
                "refuse"
            } else {
                "build"
            };
            let file = json!({"category": {"id": category}, "samples": [
                {"id": "a-decoy-first", "name": "Decoy", "outcome": "build", "prompt": "Not this one.", "access": {}, "checks": []},
                {"id": id, "name": id.replace('-', " "), "outcome": outcome,
                 "prompt": format!("Please build {id}."), "access": {"reads": ["light.*"]}, "checks": []},
            ]});
            std::fs::write(library.join(format!("{category}.json")), file.to_string()).unwrap();
        }
        std::fs::write(library.join("catalogue.json"), "{}").unwrap();
        Self { tmp, library, work }
    }

    pub fn config(&self, server: &FakeServer) -> QualifyConfig {
        QualifyConfig {
            base_url: server.base_url(),
            model: server.model(),
            api_key: None,
            codex_binary: fake_codex(),
            library_dir: self.library.clone(),
            work_dir: self.work.clone(),
            app_version: "0.1.0".into(),
            run_as: None,
            timeouts: Timeouts {
                request: std::time::Duration::from_secs(10),
                load: std::time::Duration::from_secs(10),
                responses: std::time::Duration::from_secs(30),
                probe_turn: std::time::Duration::from_secs(60),
                sample: Some(std::time::Duration::from_secs(30)),
            },
        }
    }

    /// Tells the Codex stand-in how each probe goes: `{"default": "good", "7": "none"}`.
    pub fn behavior(&self, behavior: &Value) {
        std::fs::write(
            self.work.join("fake-codex.json"),
            json!({"behavior": behavior}).to_string(),
        )
        .unwrap();
    }

    /// The stand-in's log: one line per probe it played.
    pub fn log(&self) -> Vec<Value> {
        std::fs::read_to_string(self.work.join("fake-codex-log.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// What is left in the work directory besides the stand-in's own files.
    pub fn leftovers(&self) -> Vec<String> {
        std::fs::read_dir(&self.work)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| !n.starts_with("fake-codex"))
            .collect()
    }
}

/// The lines a progress closure collected.
#[derive(Clone, Default)]
pub struct Lines(pub Arc<Mutex<Vec<String>>>);

impl Lines {
    pub fn progress(&self) -> impl Fn(&str) + Send + Sync + use<> {
        let sink = self.0.clone();
        move |line: &str| sink.lock().unwrap().push(line.to_owned())
    }

    pub fn get(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

pub fn by_path(seen: &[Seen]) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for s in seen {
        *counts.entry(s.path.clone()).or_insert(0) += 1;
    }
    counts
}

pub fn exists(path: &Path) -> bool {
    path.exists()
}
