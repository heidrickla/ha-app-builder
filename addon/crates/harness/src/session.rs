//! One page in Chromium running one composed app against the mock home: the host page does the
//! panel's side of the protocol, the session answers its ops from the mock, advances virtual
//! time in small slices so a reply is never later than a slice, and records what the checks
//! read (console errors, exceptions, blocked requests, navigations, input events).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chromiumoxide::cdp::browser_protocol::emulation::EventVirtualTimeBudgetExpired;
use chromiumoxide::cdp::browser_protocol::fetch::EventRequestPaused;
use chromiumoxide::cdp::browser_protocol::log::EventEntryAdded;
use chromiumoxide::cdp::browser_protocol::page::EventFrameNavigated;
use chromiumoxide::cdp::js_protocol::runtime::{
    ConsoleApiCalledType, EventBindingCalled, EventConsoleApiCalled, EventExceptionThrown,
};
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use crate::Error;
use crate::assets::HOST_JS;
use crate::browser::Chrome;
use crate::cdp::{Events, Tab, describe_exception};
use crate::mock::{MockHome, OpError};
use crate::side::Side;

const LOCATE_JS: &str = include_str!("../assets/locate.js");

/// Virtual milliseconds per slice; an op is answered between slices.
pub const SLICE_MS: u64 = 20;

/// How often a click that the app frame did not receive is sent again.
const CLICK_TRIES: u32 = 5;

/// The app frame's own document URL; any other means the app navigated away.
const APP_URL: &str = "about:srcdoc";

/// The `wait_ready` reason when the app frame was detached. Only a navigation detaches it: the
/// app cannot remove its own frame, and the host removes it only on the second load.
pub const FRAME_GONE: &str = "the app's frame went away";

/// The start of the `wait_ready` reason when the probe ran in a document other than the app's.
pub const LEFT_FOR: &str = "the app left its page for ";

/// Whether a `wait_ready` failure is the app leaving its page.
#[must_use]
pub fn ready_left(ready: &Result<(), String>) -> bool {
    matches!(ready, Err(r) if r == FRAME_GONE || r.starts_with(LEFT_FOR))
}

#[derive(Debug, Clone, Copy)]
pub struct Viewport {
    pub width: i64,
    pub height: i64,
    pub scale: f64,
    pub mobile: bool,
}

/// 390 by 844 at device scale 3, as a phone.
pub const PHONE: Viewport = Viewport {
    width: 390,
    height: 844,
    scale: 3.0,
    mobile: true,
};

/// 1280 by 800 at device scale 1.
pub const DESKTOP: Viewport = Viewport {
    width: 1280,
    height: 800,
    scale: 1.0,
    mobile: false,
};

#[derive(Debug, Clone)]
pub struct SessionOptions {
    pub viewport: Viewport,
    pub dark: bool,
    pub virtual_time: bool,
    pub reduced_motion: bool,
}

impl SessionOptions {
    #[must_use]
    pub fn phone() -> Self {
        Self {
            viewport: PHONE,
            dark: true,
            virtual_time: true,
            reduced_motion: false,
        }
    }
}

/// The app's identity for the session and context.
#[derive(Debug, Clone)]
pub struct AppMeta {
    pub id: String,
    pub name: String,
    pub version: u32,
}

/// How many mouse events of each kind the app frame's document has received.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    pub moves: u64,
    pub downs: u64,
    pub ups: u64,
    pub clicks: u64,
}

pub struct Session {
    page: Tab,
    mock: MockHome,
    opts: SessionOptions,
    host_ctx: Option<Value>,
    bindings: Events<EventBindingCalled>,
    console: Events<EventConsoleApiCalled>,
    exceptions: Events<EventExceptionThrown>,
    logs: Events<EventEntryAdded>,
    navs: Events<EventFrameNavigated>,
    budget: Events<EventVirtualTimeBudgetExpired>,
    bad_requests: Arc<Mutex<Vec<String>>>,
    fetch_task: JoinHandle<()>,
    side: Option<Arc<Side>>,
    iso: Option<Value>,
    /// Console errors, uncaught exceptions and error log entries.
    pub problems: Vec<String>,
    /// URLs the app frame navigated to.
    pub navigations: Vec<String>,
    /// Virtual milliseconds since the page loaded.
    pub clock_ms: u64,
    /// The virtual time of each dispatched input event.
    pub inputs: Vec<u64>,
    /// Moves and presses sent again because the app frame had not received them.
    pub click_retries: u32,
}

fn ctx_json(opts: &SessionOptions, app: &AppMeta, mock: &MockHome) -> Value {
    let dark = opts.dark;
    let (bg, card, sec, text, text2, dis, div) = if dark {
        (
            "#111111", "#1c1c1c", "#282828", "#e1e1e1", "#9b9b9b", "#6f6f6f", "#3a3a3a",
        )
    } else {
        (
            "#fafafa", "#ffffff", "#e5e5e5", "#212121", "#727272", "#bdbdbd", "#e0e0e0",
        )
    };
    let user = mock.lock().user_json();
    json!({
        "user": user,
        "app": {"id": app.id, "name": app.name, "version": app.version},
        "locale": {"language": "en", "number_format": "language", "time_format": "24", "date_format": "language", "first_weekday": "monday", "time_zone": "server"},
        "time_zone": "America/Chicago",
        "units": {"temperature": "\u{b0}C", "length": "km", "mass": "kg", "volume": "L", "pressure": "hPa", "wind_speed": "km/h", "accumulated_precipitation": "mm", "area": "m\u{b2}"},
        "currency": "USD",
        "country": "US",
        "theme": {"mode": if dark { "dark" } else { "light" }, "tokens": {
            "--primary-color": "#03a9f4", "--primary-background-color": bg, "--card-background-color": card,
            "--secondary-background-color": sec, "--primary-text-color": text, "--secondary-text-color": text2,
            "--disabled-text-color": dis, "--divider-color": div, "--accent-color": "#ff9800",
            "--error-color": "#db4437", "--warning-color": "#ffa600", "--success-color": "#43a047",
            "--info-color": "#039be5", "--ha-card-border-radius": "12px",
            "--ha-font-family-body": "Roboto, Noto, sans-serif"}},
        "reduced_motion": opts.reduced_motion,
    })
}

fn host_html() -> String {
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><style>html,body{{margin:0;height:100%;background:#111}}iframe{{display:block;border:0;width:100%;height:100%}}#ab-blanked{{color:#eee;font:16px sans-serif;padding:16px}}</style></head><body><script>{HOST_JS}</script></body></html>"
    )
}

impl Session {
    /// Opens a page, loads the host and the composed app, and returns before the app is ready.
    ///
    /// # Errors
    /// When Chromium refuses a command.
    pub async fn start(
        chrome: &Chrome,
        mock: MockHome,
        app: &AppMeta,
        page_html: &str,
        opts: SessionOptions,
    ) -> Result<Self, Error> {
        let page = chrome.new_page().await?;
        let bindings = page.events::<EventBindingCalled>().await?;
        let console = page.events::<EventConsoleApiCalled>().await?;
        let exceptions = page.events::<EventExceptionThrown>().await?;
        let logs = page.events::<EventEntryAdded>().await?;
        let navs = page.events::<EventFrameNavigated>().await?;
        let budget = page.events::<EventVirtualTimeBudgetExpired>().await?;
        let mut paused = page.events::<EventRequestPaused>().await?;

        page.send("Log.enable", json!({})).await?;
        page.send("Runtime.addBinding", json!({"name": "__abOp"}))
            .await?;
        let v = opts.viewport;
        page.send("Emulation.setDeviceMetricsOverride",
            json!({"width": v.width, "height": v.height, "deviceScaleFactor": v.scale, "mobile": v.mobile,
                   "screenWidth": v.width, "screenHeight": v.height}),
        )
        .await?;
        page.send("Emulation.setEmulatedMedia",
            json!({"features": [
                {"name": "prefers-color-scheme", "value": if opts.dark { "dark" } else { "light" }},
                {"name": "prefers-reduced-motion", "value": if opts.reduced_motion { "reduce" } else { "no-preference" }},
            ]}),
        )
        .await?;

        // Every request the page makes is paused; only data:, blob: and about: go on.
        page.send("Fetch.enable", json!({"patterns": [{"urlPattern": "*"}]}))
            .await?;
        let bad_requests = Arc::new(Mutex::new(Vec::new()));
        let fetch_task = {
            let page = page.clone();
            let bad = Arc::clone(&bad_requests);
            tokio::spawn(async move {
                while let Some(ev) = paused.next_while_running().await {
                    let url = ev.request.url.clone();
                    let id = serde_json::to_value(&ev.request_id).unwrap_or(Value::Null);
                    if ["data:", "blob:", "about:"]
                        .iter()
                        .any(|s| url.starts_with(s))
                    {
                        let _ = page
                            .send("Fetch.continueRequest", json!({"requestId": id}))
                            .await;
                    } else {
                        if let Ok(mut b) = bad.lock() {
                            b.push(url);
                        }
                        let _ = page
                            .send(
                                "Fetch.failRequest",
                                json!({"requestId": id, "errorReason": "BlockedByClient"}),
                            )
                            .await;
                    }
                }
            })
        };

        page.set_content(host_html())
            .await
            .map_err(|e| Error::Browser(format!("host page: {e}")))?;
        let host_ctx = page.execution_context().await?;

        let now = mock.lock().now();
        let mut s = Self {
            page,
            mock,
            opts,
            host_ctx,
            bindings,
            console,
            exceptions,
            logs,
            navs,
            budget,
            bad_requests,
            fetch_task,
            side: None,
            iso: None,
            problems: Vec::new(),
            navigations: Vec::new(),
            clock_ms: 0,
            inputs: Vec::new(),
            click_retries: 0,
        };
        if s.opts.virtual_time {
            s.page
                .send(
                    "Emulation.setVirtualTimePolicy",
                    json!({"policy": "pause", "initialVirtualTime": now}),
                )
                .await?;
        }
        let target = s.page.target_id();
        let media = json!({"features": [
            {"name": "prefers-color-scheme", "value": if s.opts.dark { "dark" } else { "light" }},
            {"name": "prefers-reduced-motion", "value": if s.opts.reduced_motion { "reduce" } else { "no-preference" }},
        ]});
        let mut frame_setup = vec![("Emulation.setEmulatedMedia".to_string(), media)];
        if s.opts.virtual_time {
            frame_setup.push((
                "Emulation.setVirtualTimePolicy".to_string(),
                json!({"policy": "pause", "initialVirtualTime": now}),
            ));
        }
        s.side = Some(Arc::new(
            Side::connect(&chrome.ws_url(), &target, frame_setup).await?,
        ));
        let init = json!({"session": {
                "app": {"id": app.id, "name": app.name, "version": app.version},
                "user": s.mock.lock().user_json(),
                "config": {"time_zone": "America/Chicago", "language": "en", "country": "US", "currency": "USD"},
            }, "ctx": ctx_json(&s.opts, app, &s.mock)});
        let call = format!(
            "abHost.load({}, {})",
            serde_json::to_string(page_html).unwrap_or_default(),
            init
        );
        s.eval_host(&call).await?;
        Ok(s)
    }

    #[must_use]
    pub fn mock(&self) -> &MockHome {
        &self.mock
    }

    #[must_use]
    pub fn options(&self) -> &SessionOptions {
        &self.opts
    }

    async fn eval_with(
        page: &Tab,
        ctx: Option<&Value>,
        expr: &str,
        await_promise: bool,
    ) -> Result<Value, Error> {
        let mut p =
            json!({"expression": expr, "returnByValue": true, "awaitPromise": await_promise});
        if let Some(c) = ctx {
            p["contextId"] = c.clone();
        }
        let r = page.send("Runtime.evaluate", p).await?;
        if let Some(d) = r.get("exceptionDetails") {
            return Err(Error::Page(describe_exception(d)));
        }
        Ok(r["result"]["value"].clone())
    }

    async fn eval_host(&self, expr: &str) -> Result<Value, Error> {
        Self::eval_with(&self.page, self.host_ctx.as_ref(), expr, false).await
    }

    async fn host_call(&self, f: &str, v: &Value) -> Result<(), Error> {
        let lit = serde_json::to_string(&v.to_string()).unwrap_or_default();
        self.eval_host(&format!("abHost.{f}({lit})"))
            .await
            .map(|_| ())
    }

    /// Reads what the page reported since the last call.
    fn collect(&mut self) {
        while let Some(e) = self.console.ready() {
            if matches!(
                e.r#type,
                ConsoleApiCalledType::Error | ConsoleApiCalledType::Assert
            ) {
                let text = e
                    .args
                    .iter()
                    .map(|a| {
                        a.value
                            .as_ref()
                            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
                            .or_else(|| a.description.clone())
                            .unwrap_or_default()
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                self.problems.push(format!("console.error: {text}"));
            }
        }
        while let Some(e) = self.exceptions.ready() {
            let d = serde_json::to_value(&e.exception_details).unwrap_or(Value::Null);
            self.problems
                .push(format!("uncaught: {}", describe_exception(&d)));
        }
        while let Some(e) = self.logs.ready() {
            let level = serde_json::to_value(&e.entry.level).unwrap_or(Value::Null);
            if level == "error" {
                self.problems.push(format!("log: {}", e.entry.text));
            }
        }
        while let Some(e) = self.navs.ready() {
            if e.frame.parent_id.is_some() {
                self.navigations.push(e.frame.url.clone());
            }
        }
        let events = self.side.as_ref().map(|s| s.drain()).unwrap_or_default();
        for e in &events {
            let p = &e["params"];
            match e["method"].as_str().unwrap_or_default() {
                "Runtime.consoleAPICalled"
                    if matches!(p["type"].as_str(), Some("error" | "assert")) =>
                {
                    let text = p["args"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .map(|x| {
                                    x["value"]
                                        .as_str()
                                        .map(str::to_string)
                                        .or_else(|| {
                                            (!x["value"].is_null()).then(|| x["value"].to_string())
                                        })
                                        .or_else(|| x["description"].as_str().map(str::to_string))
                                        .unwrap_or_default()
                                })
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .unwrap_or_default();
                    self.problems.push(format!("console.error: {text}"));
                }
                "Runtime.exceptionThrown" => {
                    self.problems.push(format!(
                        "uncaught: {}",
                        describe_exception(&p["exceptionDetails"])
                    ));
                }
                "Log.entryAdded" if p["entry"]["level"] == "error" => {
                    self.problems.push(format!(
                        "log: {}",
                        p["entry"]["text"].as_str().unwrap_or_default()
                    ));
                }
                "Page.frameNavigated" => {
                    let url = p["frame"]["url"].as_str().unwrap_or_default();
                    if url != "about:srcdoc" {
                        self.navigations.push(url.to_string());
                    }
                }
                _ => {}
            }
        }
    }

    /// Requests the page made that were not `data:`, `blob:` or `about:`.
    #[must_use]
    pub fn blocked_requests(&self) -> Vec<String> {
        let mut all = self
            .bad_requests
            .lock()
            .map(|b| b.clone())
            .unwrap_or_default();
        if let Some(side) = &self.side {
            all.extend(side.bad_requests());
        }
        all
    }

    /// Answers every op the frame has sent.
    ///
    /// # Errors
    /// When Chromium refuses the reply.
    pub async fn serve(&mut self) -> Result<(), Error> {
        self.collect();
        while let Some(ev) = self.bindings.ready() {
            if ev.name != "__abOp" {
                continue;
            }
            let ctx = serde_json::to_value(&ev.execution_context_id).ok();
            if self.host_ctx.is_some() && ctx != self.host_ctx {
                self.problems
                    .push("the app frame called the harness binding".into());
                continue;
            }
            let Ok(m) = serde_json::from_str::<Value>(&ev.payload) else {
                continue;
            };
            let id = m["id"].as_u64().unwrap_or(0);
            let op = m["op"].as_str().unwrap_or_default().to_string();
            let (result, outcome) = {
                let mut home = self.mock.lock();
                home.clock_ms = self.clock_ms;
                home.handle(id, &op, &m["args"])
            };
            let reply = match result {
                Ok(v) => json!({"id": id, "ok": true, "result": v}),
                Err(OpError { code, message }) => {
                    json!({"id": id, "ok": false, "error": {"code": code, "message": message}})
                }
            };
            for e in &outcome.before {
                self.host_call("event", e).await?;
            }
            self.host_call("reply", &reply).await?;
            for e in &outcome.events {
                self.host_call("event", e).await?;
            }
        }
        Ok(())
    }

    async fn advance(&mut self, ms: u64) -> Result<(), Error> {
        if self.opts.virtual_time {
            while self.budget.ready().is_some() {}
            #[allow(clippy::cast_precision_loss)]
            let advance = json!({"policy": "advance", "budget": ms as f64});
            let frame = self.side.as_ref().filter(|s| s.frame().is_some()).cloned();
            let before = frame.as_ref().map_or(0, |s| s.budget_count());
            self.page
                .send("Emulation.setVirtualTimePolicy", advance.clone())
                .await?;
            let frame = match frame {
                Some(f)
                    if f.frame_call("Emulation.setVirtualTimePolicy", advance)
                        .await
                        .is_ok() =>
                {
                    Some(f)
                }
                _ => None,
            };
            self.budget
                .next_within("virtual time to advance", Duration::from_secs(15))
                .await?;
            if let Some(f) = &frame {
                f.wait_budget(before).await?;
            }
        } else {
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
        self.clock_ms += ms;
        Ok(())
    }

    /// Lets `ms` of time pass, answering ops between slices.
    ///
    /// # Errors
    /// When Chromium refuses a command.
    pub async fn pump(&mut self, ms: u64) -> Result<(), Error> {
        let mut left = ms;
        self.serve().await?;
        while left > 0 {
            let slice = left.min(SLICE_MS);
            self.advance(slice).await?;
            self.serve().await?;
            left -= slice;
        }
        Ok(())
    }

    /// Pumps until `task` finishes or `timeout_ms` of time passes.
    async fn until<T>(&mut self, task: JoinHandle<T>, timeout_ms: u64) -> Result<Option<T>, Error> {
        let start = self.clock_ms;
        while !task.is_finished() {
            if self.clock_ms - start >= timeout_ms {
                task.abort();
                return Ok(None);
            }
            self.pump(SLICE_MS).await?;
        }
        task.await
            .map(Some)
            .map_err(|e| Error::Browser(e.to_string()))
    }

    fn side(&self) -> Result<Arc<Side>, Error> {
        self.side
            .clone()
            .ok_or_else(|| Error::Page("no app frame".into()))
    }

    async fn frame_eval(
        side: &Side,
        expr: &str,
        await_promise: bool,
        ctx: Option<&Value>,
    ) -> Result<Value, Error> {
        let mut p =
            json!({"expression": expr, "returnByValue": true, "awaitPromise": await_promise});
        if let Some(c) = ctx {
            p["contextId"] = c.clone();
        }
        let r = side.frame_call("Runtime.evaluate", p).await?;
        if let Some(d) = r.get("exceptionDetails") {
            return Err(Error::Page(describe_exception(d)));
        }
        Ok(r["result"]["value"].clone())
    }

    /// Waits for the app's frame and for `ha.ready`. `Ok(Err(..))` carries the reason `ha.ready`
    /// rejected or never resolved.
    ///
    /// # Errors
    /// When Chromium refuses a command.
    pub async fn wait_ready(&mut self, timeout_ms: u64) -> Result<Result<(), String>, Error> {
        let start = self.clock_ms;
        let side = self.side()?;
        while side.frame().is_none() {
            if side.frame_gone() {
                return Ok(Err(FRAME_GONE.into()));
            }
            if self.clock_ms - start >= timeout_ms {
                return Ok(Err("the app's frame did not appear".into()));
            }
            self.pump(SLICE_MS).await?;
        }
        // The bootstrap starts the SDK once the parser has added it, so `ha` can be missing while
        // the page is still loading.
        // The probe reports the document it ran in: an app that navigates before its load event
        // leaves no second load, and its frame event can be lost with the frame, but its document
        // is no longer the srcdoc.
        let expr = "(async()=>{while(typeof ha==='undefined'&&document.readyState!=='complete')await new Promise(r=>setTimeout(r,10));try{await ha.ready;return {ok:true,url:document.URL}}catch(e){return {ok:false,code:e&&e.code,message:e&&e.message,url:document.URL}}})()";
        let task = {
            let side = Arc::clone(&side);
            tokio::spawn(async move { Self::frame_eval(&side, expr, true, None).await })
        };
        let left = timeout_ms.saturating_sub(self.clock_ms - start);
        match self.until(task, left).await? {
            _ if side.frame_gone() => Ok(Err(FRAME_GONE.into())),
            None => Ok(Err("ha.ready did not resolve".into())),
            Some(Err(Error::Page(m))) => Ok(Err(format!("ha.ready: {m}"))),
            Some(Err(Error::Browser(m)))
                if m.contains("Session with given id not found") || m.contains("closed") =>
            {
                Ok(Err(FRAME_GONE.into()))
            }
            Some(Err(e)) => Err(e),
            Some(Ok(v)) if v["url"].as_str().is_some_and(|u| u != APP_URL) => Ok(Err(format!(
                "{LEFT_FOR}{}",
                v["url"].as_str().unwrap_or_default()
            ))),
            Some(Ok(v)) if v["ok"] == true => Ok(Ok(())),
            Some(Ok(v)) => Ok(Err(format!(
                "ha.ready rejected: {} {}",
                v["code"].as_str().unwrap_or(""),
                v["message"].as_str().unwrap_or("")
            ))),
        }
    }

    /// Evaluates in the app's own world, as its scripts would.
    ///
    /// # Errors
    /// When the expression throws or Chromium refuses.
    pub async fn eval_app(&self, expr: &str) -> Result<Value, Error> {
        let side = self.side()?;
        Self::frame_eval(&side, expr, true, None).await
    }

    /// An isolated world of the app frame with the lookup helpers installed; the app cannot see it.
    async fn iso_ctx(&mut self) -> Result<Value, Error> {
        if let Some(c) = &self.iso {
            return Ok(c.clone());
        }
        let side = self.side()?;
        let (_, frame) = side
            .frame()
            .ok_or_else(|| Error::Page("no app frame".into()))?;
        let r = side
            .frame_call(
                "Page.createIsolatedWorld",
                json!({"frameId": frame, "worldName": "ab-a11y"}),
            )
            .await?;
        let ctx = r["executionContextId"].clone();
        Self::frame_eval(&side, LOCATE_JS, false, Some(&ctx)).await?;
        self.iso = Some(ctx.clone());
        Ok(ctx)
    }

    /// Evaluates in the isolated world.
    ///
    /// # Errors
    /// When the expression throws or Chromium refuses.
    pub async fn eval_iso(&mut self, expr: &str, await_promise: bool) -> Result<Value, Error> {
        let ctx = self.iso_ctx().await?;
        let side = self.side()?;
        Self::frame_eval(&side, expr, await_promise, Some(&ctx)).await
    }

    /// Evaluates in the isolated world while time passes, so the app's own timers and ops run.
    ///
    /// # Errors
    /// When the expression throws or Chromium refuses.
    pub async fn eval_iso_pumped(
        &mut self,
        expr: &str,
        timeout_ms: u64,
    ) -> Result<Option<Value>, Error> {
        let ctx = self.iso_ctx().await?;
        let side = self.side()?;
        let expr = expr.to_string();
        let task =
            tokio::spawn(async move { Self::frame_eval(&side, &expr, true, Some(&ctx)).await });
        match self.until(task, timeout_ms).await? {
            None => Ok(None),
            Some(r) => r.map(Some),
        }
    }

    /// The host page's view of the frame: loads, blanking, handshake.
    ///
    /// # Errors
    /// When Chromium refuses.
    pub async fn host_state(&self) -> Result<Value, Error> {
        self.eval_host("abHost.state()").await
    }

    /// Sets a state in the mock as a step does, and tells the frame.
    ///
    /// # Errors
    /// When Chromium refuses.
    pub async fn set_state(
        &mut self,
        id: &str,
        state: &str,
        attributes: Option<serde_json::Map<String, Value>>,
    ) -> Result<(), Error> {
        let events = {
            let mut home = self.mock.lock();
            home.clock_ms = self.clock_ms;
            home.set_state(id, state, attributes)
        };
        for e in &events {
            self.host_call("event", e).await?;
        }
        Ok(())
    }

    /// Sends the facts event after a registry change.
    ///
    /// # Errors
    /// When Chromium refuses.
    pub async fn send_facts(&mut self) -> Result<(), Error> {
        let events = self.mock.lock().facts_events();
        for e in &events {
            self.host_call("event", e).await?;
        }
        Ok(())
    }

    /// Sends a context change (theme, locale) to the frame as the panel does.
    ///
    /// # Errors
    /// When Chromium refuses.
    pub async fn send_ctx(&mut self, app: &AppMeta, dark: bool) -> Result<(), Error> {
        self.opts.dark = dark;
        let ctx = ctx_json(&self.opts, app, &self.mock);
        self.host_call("event", &json!({"event": "ctx", "ctx": ctx}))
            .await
    }

    /// Records that an input reached the app at the current time, for steps that act through script.
    pub fn note_input(&mut self) {
        self.inputs.push(self.clock_ms);
    }

    /// Dispatches a left click at a point in the viewport and confirms that it reached the app
    /// frame. The frame is its own target, and the browser routes the first mouse events after it
    /// appears unevenly: a move, a press or both are lost, or the release arrives alone. So the
    /// pointer is moved in first, until the frame's capture listener (`__ab.seen`) has counted the
    /// move, and the press and release are sent again, after time has passed, until it has counted
    /// the press. A press the frame never saw has done nothing there, so sending it again cannot
    /// act twice.
    ///
    /// # Errors
    /// When Chromium refuses.
    pub async fn click_at(&mut self, x: f64, y: f64) -> Result<(), Error> {
        for attempt in 0..CLICK_TRIES {
            let before = self.seen().await?;
            let x = if attempt % 2 == 0 { x } else { x - 1.0 };
            self.mouse("mouseMoved", x, y, 0).await?;
            // A frame that cannot be read has gone: the move arrived.
            if self
                .seen()
                .await
                .map_or(true, |now| now.moves > before.moves)
            {
                break;
            }
            self.click_retries += 1;
            self.pump(SLICE_MS).await?;
        }
        for _ in 0..CLICK_TRIES {
            let before = self.seen().await?;
            let at = self.clock_ms;
            self.mouse("mousePressed", x, y, 1).await?;
            self.mouse("mouseReleased", x, y, 0).await?;
            // A click that navigated or removed the frame leaves nothing to read: it arrived.
            if self.seen().await.map_or(true, |now| {
                now.downs > before.downs || now.clicks > before.clicks
            }) {
                self.inputs.push(at);
                return Ok(());
            }
            self.click_retries += 1;
            self.pump(SLICE_MS).await?;
        }
        // Nothing in the frame takes a press, for example a disabled control: as sent.
        self.inputs.push(self.clock_ms);
        Ok(())
    }

    async fn mouse(&self, kind: &str, x: f64, y: f64, buttons: u8) -> Result<(), Error> {
        let button = if kind == "mouseMoved" { "none" } else { "left" };
        self.page
            .send(
                "Input.dispatchMouseEvent",
                json!({"type": kind, "x": x, "y": y, "button": button, "buttons": buttons,
                   "clickCount": u8::from(kind != "mouseMoved")}),
            )
            .await
            .map(|_| ())
    }

    /// The mouse events the app frame's document has received.
    ///
    /// # Errors
    /// When the frame cannot be read.
    pub async fn seen(&mut self) -> Result<Seen, Error> {
        let v = self.eval_iso("__ab.seen()", false).await?;
        let n = |key: &str| v[key].as_u64().unwrap_or(0);
        Ok(Seen {
            moves: n("move"),
            downs: n("down"),
            ups: n("up"),
            clicks: n("click"),
        })
    }

    /// Types text into the focused element.
    ///
    /// # Errors
    /// When Chromium refuses.
    pub async fn insert_text(&mut self, text: &str) -> Result<(), Error> {
        self.inputs.push(self.clock_ms);
        self.page
            .send("Input.insertText", json!({"text": text}))
            .await
            .map(|_| ())
    }

    /// Presses and releases a key such as `Tab`.
    ///
    /// # Errors
    /// When Chromium refuses.
    pub async fn press_key(&mut self, key: &str, code: u32, shift: bool) -> Result<(), Error> {
        self.inputs.push(self.clock_ms);
        for t in ["keyDown", "keyUp"] {
            self.page.send("Input.dispatchKeyEvent",
                json!({"type": t, "key": key, "code": key, "windowsVirtualKeyCode": code, "nativeVirtualKeyCode": code,
                       "modifiers": if shift { 8 } else { 0 }}),
            )
            .await?;
        }
        Ok(())
    }

    /// Focuses the app frame's window so Tab starts inside it.
    ///
    /// # Errors
    /// When Chromium refuses.
    pub async fn focus_frame(&self) -> Result<(), Error> {
        self.eval_host("document.querySelector('iframe').focus()")
            .await
            .map(|_| ())
    }

    /// A PNG of the viewport.
    ///
    /// # Errors
    /// When Chromium refuses.
    pub async fn screenshot(&self) -> Result<Vec<u8>, Error> {
        use base64::Engine as _;
        let r = self
            .page
            .send("Page.captureScreenshot", json!({"format": "png"}))
            .await?;
        base64::engine::general_purpose::STANDARD
            .decode(r["data"].as_str().unwrap_or_default())
            .map_err(|e| Error::Browser(e.to_string()))
    }

    /// Reads pending page reports and returns every problem so far.
    pub fn problems(&mut self) -> Vec<String> {
        self.collect();
        self.problems.clone()
    }

    /// The page this session drives, for tests of the harness itself.
    #[must_use]
    pub fn page(&self) -> &Tab {
        &self.page
    }

    /// Closes the page.
    pub async fn close(self) {
        self.fetch_task.abort();
        if let Some(s) = &self.side {
            s.close();
        }
        self.page.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_probe_in_another_document_or_a_gone_frame_is_leaving() {
        assert!(ready_left(&Err(format!("{LEFT_FOR}about:blank"))));
        assert!(ready_left(&Err(FRAME_GONE.to_owned())));
    }

    #[test]
    fn other_ready_failures_and_success_are_not_leaving() {
        assert!(!ready_left(&Ok(())));
        assert!(!ready_left(&Err(
            "ha.ready rejected:  ha is not defined".to_owned()
        )));
        assert!(!ready_left(&Err("ha.ready did not resolve".to_owned())));
    }
}
