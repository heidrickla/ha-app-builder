//! JSON-RPC over a child's stdio, one JSON object per line, `"jsonrpc"` left out on the
//! wire (the Codex app-server's framing).

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::AsyncWriteExt as _;
use tokio::process::ChildStdin;
use tokio::sync::{Mutex as AsyncMutex, oneshot};

use crate::error::{Error, Result};

type Pending = Arc<Mutex<HashMap<i64, oneshot::Sender<std::result::Result<Value, String>>>>>;

/// A message from the server that is not the answer to one of our requests.
#[derive(Debug, Clone)]
pub(crate) enum Incoming {
    Notification {
        method: String,
        params: Value,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
}

pub(crate) struct Rpc {
    writer: AsyncMutex<Option<ChildStdin>>,
    next_id: AtomicI64,
    pending: Pending,
}

impl Rpc {
    pub fn new(stdin: ChildStdin) -> Arc<Self> {
        Arc::new(Self {
            writer: AsyncMutex::new(Some(stdin)),
            next_id: AtomicI64::new(1),
            pending: Arc::default(),
        })
    }

    /// Handles one line from the server: answers go to their request, the rest is returned.
    pub fn dispatch(&self, line: &str) -> Option<Incoming> {
        let value: Value = serde_json::from_str(line).ok()?;
        let method = value
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let params = value.get("params").cloned().unwrap_or(Value::Null);
        match (method, value.get("id")) {
            (Some(method), Some(id)) => Some(Incoming::Request {
                id: id.clone(),
                method,
                params,
            }),
            (Some(method), None) => Some(Incoming::Notification { method, params }),
            (None, Some(id)) => {
                let answer = match value.get("error") {
                    Some(error) => Err(error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("the server refused the request")
                        .to_owned()),
                    None => Ok(value.get("result").cloned().unwrap_or(Value::Null)),
                };
                let sender = id.as_i64().and_then(|id| {
                    self.pending
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove(&id)
                });
                if let Some(sender) = sender {
                    let _ = sender.send(answer);
                }
                None
            }
            (None, None) => None,
        }
    }

    /// Fails every request still waiting, as the connection is gone.
    pub fn fail_pending(&self) {
        let waiting: Vec<_> = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
            .collect();
        for (_, sender) in waiting {
            let _ = sender.send(Err("the connection closed".into()));
        }
    }

    pub async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, tx);
        if let Err(error) = self
            .send(&json!({"id": id, "method": method, "params": params}))
            .await
        {
            self.pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
            return Err(error);
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(result))) => Ok(result),
            Ok(Ok(Err(message))) => Err(Error::Rpc(format!("{method}: {message}"))),
            Ok(Err(_)) => Err(Error::Closed),
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&id);
                Err(Error::Timeout(timeout))
            }
        }
    }

    pub async fn notify(&self, method: &str, params: Option<Value>) -> Result<()> {
        let mut message = json!({"method": method});
        if let Some(params) = params {
            message["params"] = params;
        }
        self.send(&message).await
    }

    pub async fn respond(&self, id: &Value, result: Value) -> Result<()> {
        self.send(&json!({"id": id, "result": result})).await
    }

    pub async fn respond_error(&self, id: &Value, code: i64, message: &str) -> Result<()> {
        self.send(&json!({"id": id, "error": {"code": code, "message": message}}))
            .await
    }

    /// Closes the server's input.
    pub async fn close_input(&self) {
        *self.writer.lock().await = None;
    }

    async fn send(&self, message: &Value) -> Result<()> {
        let mut line = message.to_string();
        line.push('\n');
        let mut writer = self.writer.lock().await;
        let stdin = writer.as_mut().ok_or(Error::Closed)?;
        stdin.write_all(line.as_bytes()).await?;
        stdin.flush().await?;
        Ok(())
    }
}
