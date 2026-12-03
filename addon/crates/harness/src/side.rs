//! A second `DevTools` connection to the same browser. chromiumoxide drives page targets only, and
//! a sandboxed srcdoc frame is its own target (Chromium 156 puts it out of process even with the
//! isolation flags off), so the app frame's console, contexts and isolated world are reached here.
//! The frame is attached with the debugger wait on, set up, then released, so nothing it logs
//! before the harness listens is lost.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

use crate::Error;

type Pending = Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>;

#[derive(Default)]
struct Shared {
    next: AtomicU64,
    pending: Pending,
    /// Events from the frame's session, oldest first.
    events: Mutex<Vec<Value>>,
    /// Session and frame id of the app frame once it has attached.
    frame: Mutex<Option<(String, String)>>,
    /// Requests the frame made that were not `data:`, `blob:` or `about:`.
    bad_requests: Mutex<Vec<String>>,
    /// Emulation the frame session needs, as (method, params) pairs.
    setup: Mutex<Vec<(String, Value)>>,
    /// How many times the frame's virtual time budget has expired.
    budgets: AtomicU64,
    budget_wake: tokio::sync::Notify,
    /// The app frame went away after it attached (it navigated or was closed).
    gone: std::sync::atomic::AtomicBool,
}

#[derive(Clone)]
struct Inner {
    tx: mpsc::UnboundedSender<String>,
    shared: Arc<Shared>,
}

pub struct Side {
    inner: Inner,
    task: JoinHandle<()>,
    page_session: String,
}

impl Inner {
    async fn call(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, Error> {
        let id = self.shared.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = oneshot::channel();
        if let Ok(mut p) = self.shared.pending.lock() {
            p.insert(id, tx);
        }
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        self.tx
            .send(msg.to_string())
            .map_err(|_| Error::Browser("the side connection is closed".into()))?;
        match tokio::time::timeout(crate::cdp::CALL_LIMIT, rx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => Err(Error::Browser(format!("{method}: {e}"))),
            Ok(Err(_)) => Err(Error::Browser(format!("{method}: connection closed"))),
            Err(_) => Err(Error::Browser(format!("{method}: no answer"))),
        }
    }

    /// Sets the frame session up and releases it.
    async fn setup_frame(self, session: String, frame_id: String) {
        for (m, p) in [
            ("Runtime.enable", json!({})),
            ("Log.enable", json!({})),
            ("Page.enable", json!({})),
            ("Fetch.enable", json!({"patterns": [{"urlPattern": "*"}]})),
        ] {
            let _ = self.call(Some(&session), m, p).await;
        }
        let extra = self
            .shared
            .setup
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();
        for (m, p) in extra {
            let _ = self.call(Some(&session), &m, p).await;
        }
        // The frame is published only once it is paused and set up, so a time slice never
        // reaches it before its policy does.
        if let Ok(mut f) = self.shared.frame.lock() {
            *f = Some((session.clone(), frame_id));
        }
        let _ = self
            .call(Some(&session), "Runtime.runIfWaitingForDebugger", json!({}))
            .await;
    }

    fn on_event(&self, v: &Value) {
        let method = v["method"].as_str().unwrap_or_default();
        let session = v["sessionId"].as_str();
        match method {
            "Target.attachedToTarget" => {
                let info = &v["params"]["targetInfo"];
                if info["type"] == "iframe"
                    && let (Some(s), Some(t)) =
                        (v["params"]["sessionId"].as_str(), info["targetId"].as_str())
                {
                    tokio::spawn(self.clone().setup_frame(s.to_string(), t.to_string()));
                }
            }
            "Fetch.requestPaused" => {
                let url = v["params"]["request"]["url"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let id = v["params"]["requestId"].clone();
                let me = self.clone();
                let session = session.map(str::to_string);
                let ok = ["data:", "blob:", "about:"]
                    .iter()
                    .any(|s| url.starts_with(s));
                if !ok && let Ok(mut b) = self.shared.bad_requests.lock() {
                    b.push(url);
                }
                tokio::spawn(async move {
                    let _ = if ok {
                        me.call(
                            session.as_deref(),
                            "Fetch.continueRequest",
                            json!({"requestId": id}),
                        )
                        .await
                    } else {
                        me.call(
                            session.as_deref(),
                            "Fetch.failRequest",
                            json!({"requestId": id, "errorReason": "BlockedByClient"}),
                        )
                        .await
                    };
                });
            }
            "Target.detachedFromTarget" => {
                let gone = v["params"]["sessionId"].as_str();
                if let Ok(mut f) = self.shared.frame.lock()
                    && f.as_ref().is_some_and(|(s, _)| Some(s.as_str()) == gone)
                {
                    *f = None;
                    self.shared.gone.store(true, Ordering::SeqCst);
                }
            }
            "Emulation.virtualTimeBudgetExpired" => {
                self.shared.budgets.fetch_add(1, Ordering::SeqCst);
                self.shared.budget_wake.notify_waiters();
            }
            "Runtime.consoleAPICalled"
            | "Runtime.exceptionThrown"
            | "Log.entryAdded"
            | "Page.frameNavigated" => {
                if let Ok(mut e) = self.shared.events.lock() {
                    e.push(v.clone());
                }
            }
            _ => {}
        }
    }
}

impl Side {
    /// Connects to the browser at `ws_url`, attaches to the page target and arranges for the app
    /// frame to be caught as it is created. `frame_setup` is sent to the frame session before it
    /// is released.
    ///
    /// # Errors
    /// When the connection or the attach fails.
    pub async fn connect(
        ws_url: &str,
        page_target: &str,
        frame_setup: Vec<(String, Value)>,
    ) -> Result<Self, Error> {
        let (ws, _) = tokio::time::timeout(crate::cdp::CALL_LIMIT, connect_async(ws_url))
            .await
            .map_err(|_| Error::Browser("side connection: no answer".into()))?
            .map_err(|e| Error::Browser(format!("side connection: {e}")))?;
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let shared = Arc::new(Shared::default());
        if let Ok(mut s) = shared.setup.lock() {
            *s = frame_setup;
        }
        let inner = Inner { tx, shared };
        let me = inner.clone();
        let task = tokio::spawn(async move {
            let (mut sink, mut stream) = ws.split();
            loop {
                tokio::select! {
                    out = rx.recv() => {
                        let Some(text) = out else { break };
                        if sink.send(Message::text(text)).await.is_err() { break }
                    }
                    inc = stream.next() => {
                        let Some(Ok(msg)) = inc else { break };
                        let Message::Text(t) = msg else { continue };
                        let Ok(v) = serde_json::from_str::<Value>(t.as_str()) else { continue };
                        if let Some(id) = v["id"].as_u64() {
                            let waiter = me.shared.pending.lock().ok().and_then(|mut p| p.remove(&id));
                            if let Some(w) = waiter {
                                let r = if v.get("error").is_some() {
                                    Err(v["error"]["message"].as_str().unwrap_or("error").to_string())
                                } else {
                                    Ok(v["result"].clone())
                                };
                                let _ = w.send(r);
                            }
                        } else {
                            me.on_event(&v);
                        }
                    }
                }
            }
            // A closed connection answers every call still waiting, at once.
            if let Ok(mut p) = me.shared.pending.lock() {
                p.clear();
            }
        });
        let a = inner
            .call(
                None,
                "Target.attachToTarget",
                json!({"targetId": page_target, "flatten": true}),
            )
            .await?;
        let page_session = a["sessionId"].as_str().unwrap_or_default().to_string();
        inner
            .call(
                Some(&page_session),
                "Target.setAutoAttach",
                json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}),
            )
            .await?;
        Ok(Self {
            inner,
            task,
            page_session,
        })
    }

    /// The app frame's session and frame id, once it has attached.
    #[must_use]
    pub fn frame(&self) -> Option<(String, String)> {
        self.inner.shared.frame.lock().ok().and_then(|f| f.clone())
    }

    /// Whether the frame attached and has since gone away.
    #[must_use]
    pub fn frame_gone(&self) -> bool {
        self.inner.shared.gone.load(Ordering::SeqCst)
    }

    /// Events from the frame since the last call.
    #[must_use]
    pub fn drain(&self) -> Vec<Value> {
        self.inner
            .shared
            .events
            .lock()
            .map(|mut e| std::mem::take(&mut *e))
            .unwrap_or_default()
    }

    /// Requests the frame made that were not allowed.
    #[must_use]
    pub fn bad_requests(&self) -> Vec<String> {
        self.inner
            .shared
            .bad_requests
            .lock()
            .map(|b| b.clone())
            .unwrap_or_default()
    }

    /// Sends a command to the app frame's session.
    ///
    /// # Errors
    /// When the frame has not attached or Chromium refuses.
    pub async fn frame_call(&self, method: &str, params: Value) -> Result<Value, Error> {
        let (s, _) = self
            .frame()
            .ok_or_else(|| Error::Page("no app frame".into()))?;
        self.inner.call(Some(&s), method, params).await
    }

    /// How many times the frame's virtual time budget has expired so far.
    #[must_use]
    pub fn budget_count(&self) -> u64 {
        self.inner.shared.budgets.load(Ordering::SeqCst)
    }

    /// Waits until the frame's budget has expired more than `before` times.
    ///
    /// # Errors
    /// When it does not within 15 s.
    pub async fn wait_budget(&self, before: u64) -> Result<(), Error> {
        let fut = async {
            loop {
                let waiting = self.inner.shared.budget_wake.notified();
                tokio::pin!(waiting);
                waiting.as_mut().enable();
                if self.budget_count() > before {
                    return;
                }
                waiting.await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(15), fut)
            .await
            .map_err(|_| Error::Browser("the app frame's virtual time did not advance".into()))
    }

    /// The page session this connection holds.
    #[must_use]
    pub fn page_session(&self) -> &str {
        &self.page_session
    }

    pub fn close(&self) {
        self.task.abort();
    }
}
