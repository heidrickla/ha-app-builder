//! Which server this is and what context window it runs the model with (architecture
//! section 14, "Context window, read from the server").

use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::http::{Http, Reply};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerKind {
    Ollama,
    LlamaCpp,
    LmStudio,
    Vllm,
}

impl fmt::Display for ServerKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Ollama => "Ollama",
            Self::LlamaCpp => "llama.cpp",
            Self::LmStudio => "LM Studio",
            Self::Vllm => "vLLM",
        })
    }
}

/// What reading the context window found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextRead {
    Window {
        server: ServerKind,
        tokens: u64,
    },
    /// No request got an answer.
    Unreachable(String),
    /// None of the four servers' endpoints answered as they do: the context window cannot be
    /// read.
    Other,
    /// The server is known, but the model is not loaded (LM Studio) or would not load
    /// (Ollama).
    NotLoaded(ServerKind),
    /// The server does not list the model.
    ModelMissing(ServerKind),
    /// The server answered but not with the field that holds the window.
    NoField(ServerKind),
}

fn entry_named<'a>(list: &'a Value, keys: &[&str], model: &str) -> Option<&'a Value> {
    list.as_array()?.iter().find(|e| {
        keys.iter()
            .any(|k| e.get(*k).and_then(Value::as_str) == Some(model))
    })
}

/// Detects the server and reads the running context window of `model`.
pub(crate) async fn read_context(
    http: &Http,
    host: &str,
    model: &str,
    load_timeout: Duration,
) -> ContextRead {
    let ps = http.get(&format!("{host}/api/ps"), &[]).await;
    if ps
        .json()
        .is_some_and(|v| v.get("models").is_some_and(Value::is_array))
    {
        return ollama(http, host, model, load_timeout).await;
    }

    let props = http
        .get(&format!("{host}/props"), &[("model", model)])
        .await;
    if let Some(v) = props.json().filter(|v| {
        v.get("default_generation_settings")
            .is_some_and(Value::is_object)
    }) {
        return match v
            .pointer("/default_generation_settings/n_ctx")
            .and_then(Value::as_u64)
        {
            Some(tokens) => ContextRead::Window {
                server: ServerKind::LlamaCpp,
                tokens,
            },
            None => ContextRead::NoField(ServerKind::LlamaCpp),
        };
    }

    let lms = http.get(&format!("{host}/api/v1/models"), &[]).await;
    if let Some(v) = lms.json().filter(|v| {
        v.get("models")
            .and_then(Value::as_array)
            .is_some_and(|m| m.iter().any(|e| e.get("key").is_some()))
    }) {
        return lm_studio(&v, model);
    }

    let models = http.get(&format!("{host}/v1/models"), &[]).await;
    if let Some(v) = models.json().filter(|v| {
        v.get("data")
            .and_then(Value::as_array)
            .is_some_and(|d| d.iter().any(|e| e.get("max_model_len").is_some()))
    }) {
        return vllm(&v, model);
    }

    if [&ps, &props, &lms, &models]
        .iter()
        .all(|r| matches!(r, Reply::Transport(_)))
    {
        return ContextRead::Unreachable(ps.describe());
    }
    ContextRead::Other
}

async fn ollama(http: &Http, host: &str, model: &str, load_timeout: Duration) -> ContextRead {
    let kind = ServerKind::Ollama;
    let load = http
        .post(
            &format!("{host}/api/generate"),
            &json!({"model": model, "prompt": "", "keep_alive": "10m"}),
            Some(load_timeout),
        )
        .await;
    match load.status() {
        Some(404) => return ContextRead::ModelMissing(kind),
        Some(s) if !(200..300).contains(&s) => return ContextRead::NotLoaded(kind),
        None => return ContextRead::NotLoaded(kind),
        Some(_) => {}
    }
    let ps = http.get(&format!("{host}/api/ps"), &[]).await;
    let Some(list) = ps.json() else {
        return ContextRead::NotLoaded(kind);
    };
    let Some(entry) = entry_named(&list["models"], &["name", "model"], model) else {
        return ContextRead::NotLoaded(kind);
    };
    match entry.get("context_length").and_then(Value::as_u64) {
        Some(tokens) => ContextRead::Window {
            server: kind,
            tokens,
        },
        None => ContextRead::NoField(kind),
    }
}

fn lm_studio(list: &Value, model: &str) -> ContextRead {
    let kind = ServerKind::LmStudio;
    let Some(entry) = entry_named(&list["models"], &["key"], model) else {
        return ContextRead::ModelMissing(kind);
    };
    let loaded = entry
        .get("loaded_instances")
        .and_then(Value::as_array)
        .and_then(|a| a.first());
    let Some(instance) = loaded else {
        return ContextRead::NotLoaded(kind);
    };
    match instance
        .pointer("/config/context_length")
        .and_then(Value::as_u64)
    {
        Some(tokens) => ContextRead::Window {
            server: kind,
            tokens,
        },
        None => ContextRead::NoField(kind),
    }
}

fn vllm(list: &Value, model: &str) -> ContextRead {
    let kind = ServerKind::Vllm;
    let Some(entry) = entry_named(&list["data"], &["id"], model) else {
        return ContextRead::ModelMissing(kind);
    };
    match entry.get("max_model_len").and_then(Value::as_u64) {
        Some(tokens) => ContextRead::Window {
            server: kind,
            tokens,
        },
        None => ContextRead::NoField(kind),
    }
}
