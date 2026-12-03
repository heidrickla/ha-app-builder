//! The harness's hold on a Chromium page. Every wait on Chromium ends: when its answer comes, when
//! the browser's call limit passes, or at once when Chromium has ended. The limit is the driver's,
//! so no caller can leave it out: chromiumoxide's own request timeout did not end a call to a
//! browser that had died (measured 2026-11-26: 160 s with no error). Commands are untyped (the
//! method name and a JSON object), so the harness does not depend on the generated builders.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chromiumoxide::Page;
use chromiumoxide::cdp::IntoEventKind;
use chromiumoxide::listeners::EventStream;
use chromiumoxide::types::{Command, Method, MethodId};
use futures_util::{FutureExt as _, StreamExt as _};
use serde::{Serialize, Serializer};
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::Error;

/// How long one call to Chromium may take when the launch sets no other limit.
pub const CALL_LIMIT: Duration = Duration::from_secs(20);

/// Whether Chromium still runs, and the limit on each call to it. The channel holds why once
/// Chromium exited or its `DevTools` connection closed; a dropped sender counts as ended.
#[derive(Clone, Debug)]
pub struct Life {
    ended: watch::Receiver<Option<String>>,
    limit: Duration,
}

/// The side that reports Chromium's end.
#[derive(Clone, Debug)]
pub(crate) struct Ender(Arc<watch::Sender<Option<String>>>);

impl Ender {
    /// Records why Chromium ended; the first reason stays.
    pub(crate) fn end(&self, why: impl Into<String>) {
        let why = why.into();
        self.0.send_if_modified(|v| {
            if v.is_some() {
                return false;
            }
            *v = Some(why);
            true
        });
    }
}

impl Life {
    pub(crate) fn new(limit: Duration) -> (Self, Ender) {
        let (tx, ended) = watch::channel(None);
        (Self { ended, limit }, Ender(Arc::new(tx)))
    }

    /// The limit on one call.
    #[must_use]
    pub fn limit(&self) -> Duration {
        self.limit
    }

    /// Why Chromium ended, if it has.
    #[must_use]
    pub fn ended(&self) -> Option<String> {
        let why = self.ended.borrow().clone();
        if why.is_none() && self.ended.has_changed().is_err() {
            return Some("Chromium was closed".into());
        }
        why
    }

    async fn until_ended(&self) -> String {
        let mut ended = self.ended.clone();
        let why = ended
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|w| w.clone());
        why.or_else(|| self.ended())
            .unwrap_or_else(|| "Chromium was closed".into())
    }

    /// Runs `fut` until it finishes, `limit` passes or Chromium ends, whichever is first.
    ///
    /// # Errors
    /// `fut`'s own error, or [`Error::Browser`] naming `what` at the limit or at Chromium's end.
    pub async fn within<T>(
        &self,
        what: &str,
        limit: Duration,
        fut: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        // Boxed, so a bounded call adds a pointer, not the call's whole state, to its caller's
        // future.
        let fut = Box::pin(fut);
        tokio::select! {
            biased;
            r = fut => r,
            why = self.until_ended() => Err(Error::Browser(format!("{what}: Chromium ended while the harness waited ({why})"))),
            () = tokio::time::sleep(limit) => Err(Error::Browser(format!("{what}: no answer in {} ms", limit.as_millis()))),
        }
    }
}

struct Raw {
    method: &'static str,
    params: Value,
}

impl Serialize for Raw {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.params.serialize(s)
    }
}

impl Method for Raw {
    fn identifier(&self) -> MethodId {
        self.method.into()
    }
}

impl Command for Raw {
    type Response = Value;
}

/// The first line of a thrown exception's description.
#[must_use]
pub fn describe_exception(details: &Value) -> String {
    let text = details["exception"]["description"]
        .as_str()
        .or_else(|| details["text"].as_str())
        .unwrap_or("exception");
    text.lines().next().unwrap_or(text).to_string()
}

/// A page target of a running Chromium. Only [`crate::browser::Chrome::new_page`] makes one.
#[derive(Clone, Debug)]
pub struct Tab {
    page: Page,
    life: Life,
}

impl Tab {
    pub(crate) fn new(page: Page, life: Life) -> Self {
        Self { page, life }
    }

    /// The browser's life, for a wait of the caller's own on this page.
    #[must_use]
    pub fn life(&self) -> &Life {
        &self.life
    }

    /// Sends `method` with `params` to the page's target and returns its result object.
    ///
    /// # Errors
    /// When Chromium answers with an error, does not answer within the limit, or ends.
    pub async fn send(&self, method: &'static str, params: Value) -> Result<Value, Error> {
        self.send_within(method, params, self.life.limit).await
    }

    /// [`Tab::send`] with a limit of the caller's, for a command that legitimately runs long.
    ///
    /// # Errors
    /// As [`Tab::send`].
    pub async fn send_within(
        &self,
        method: &'static str,
        params: Value,
        limit: Duration,
    ) -> Result<Value, Error> {
        let call = self.page.execute(Raw { method, params }).map(|r| {
            r.map(|r| r.result)
                .map_err(|e| Error::Browser(format!("{method}: {e}")))
        });
        self.life.within(method, limit, call).await
    }

    /// Evaluates `expr` in the page's main world, waits for a promise it returns, and returns the
    /// value.
    ///
    /// # Errors
    /// [`Error::Page`] when the expression throws or rejects; as [`Tab::send`] otherwise.
    pub async fn evaluate(&self, expr: impl Into<String>) -> Result<Value, Error> {
        let r = self
            .send(
                "Runtime.evaluate",
                json!({"expression": expr.into(), "returnByValue": true, "awaitPromise": true}),
            )
            .await?;
        if let Some(d) = r.get("exceptionDetails") {
            return Err(Error::Page(describe_exception(d)));
        }
        Ok(r["result"]["value"].clone())
    }

    /// Replaces the page's document with `html` and waits for it to load.
    ///
    /// # Errors
    /// As [`Tab::send`].
    pub async fn set_content(&self, html: impl AsRef<str>) -> Result<(), Error> {
        let load = self
            .page
            .set_content(html)
            .map(|r| r.map(|_| ()).map_err(|e| Error::Browser(e.to_string())));
        self.life
            .within("loading the page's content", self.life.limit, load)
            .await
    }

    /// Navigates to `url` and waits for it to load.
    ///
    /// # Errors
    /// As [`Tab::send`].
    pub async fn goto(&self, url: impl Into<String>) -> Result<(), Error> {
        let url = url.into();
        let load = self
            .page
            .goto(url.clone())
            .map(|r| r.map(|_| ()).map_err(|e| Error::Browser(e.to_string())));
        self.life
            .within(&format!("loading {url}"), self.life.limit, load)
            .await
    }

    /// The main world's execution context id.
    ///
    /// # Errors
    /// As [`Tab::send`].
    pub async fn execution_context(&self) -> Result<Option<Value>, Error> {
        let ctx = self.page.execution_context().map(|r| {
            r.map(|c| c.and_then(|c| serde_json::to_value(c).ok()))
                .map_err(|e| Error::Browser(e.to_string()))
        });
        self.life
            .within("the page's execution context", self.life.limit, ctx)
            .await
    }

    /// The page's target id.
    #[must_use]
    pub fn target_id(&self) -> String {
        self.page.target_id().as_ref().to_string()
    }

    /// Starts listening for events of type `T`.
    ///
    /// # Errors
    /// As [`Tab::send`].
    pub async fn events<T: IntoEventKind + Unpin>(&self) -> Result<Events<T>, Error> {
        let listen = self
            .page
            .event_listener::<T>()
            .map(|r| r.map_err(|e| Error::Browser(e.to_string())));
        let stream = self
            .life
            .within("adding an event listener", self.life.limit, listen)
            .await?;
        Ok(Events {
            stream,
            life: self.life.clone(),
        })
    }

    /// Closes the page; one that does not close within the limit is left to the browser's end.
    pub async fn close(self) {
        let close = self
            .page
            .close()
            .map(|r| r.map_err(|e| Error::Browser(e.to_string())));
        let _ = self
            .life
            .within("Target.closeTarget", self.life.limit, close)
            .await;
    }
}

/// Events of one type from a page.
pub struct Events<T: IntoEventKind + Unpin> {
    stream: EventStream<T>,
    life: Life,
}

impl<T: IntoEventKind + Unpin> Events<T> {
    /// An event that has already arrived, without waiting.
    pub fn ready(&mut self) -> Option<Arc<T>> {
        self.stream.next().now_or_never().flatten()
    }

    /// The next event, waiting at most `limit`.
    ///
    /// # Errors
    /// When none arrives within `limit`, the page's events end, or Chromium ends.
    pub async fn next_within(&mut self, what: &str, limit: Duration) -> Result<Arc<T>, Error> {
        let life = self.life.clone();
        let next = self
            .stream
            .next()
            .map(|e| e.ok_or_else(|| Error::Browser(format!("{what}: the page's events ended"))));
        life.within(what, limit, next).await
    }

    /// The next event, for a listener that lives as long as the browser: `None` once the page's
    /// events end or Chromium ends.
    pub async fn next_while_running(&mut self) -> Option<Arc<T>> {
        let life = self.life.clone();
        tokio::select! {
            biased;
            e = self.stream.next() => e,
            _ = life.until_ended() => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime")
    }

    /// Runs a test body under a bound of the test's own, so a wait with no deadline fails the test
    /// instead of hanging it.
    fn bounded(body: impl Future<Output = ()>) {
        rt().block_on(async {
            tokio::time::timeout(Duration::from_secs(5), body)
                .await
                .expect("the wait outlived the test's 5 s bound: it had no deadline");
        });
    }

    fn pending() -> impl Future<Output = Result<(), Error>> {
        std::future::pending()
    }

    /// A call that never answers fails at the limit and names what it waited on.
    #[test]
    fn a_wait_that_never_ends_fails_at_its_limit_naming_what_it_waited_on() {
        bounded(async {
            let (life, _ender) = Life::new(Duration::from_millis(50));
            let start = Instant::now();
            let r = life
                .within("Runtime.evaluate", life.limit(), pending())
                .await;
            let took = start.elapsed();
            let e = r.expect_err("a pending call must not succeed").to_string();
            assert!(
                e.contains("Runtime.evaluate") && e.contains("no answer in 50 ms"),
                "{e}"
            );
            assert!(took < Duration::from_secs(2), "took {took:?}");
        });
    }

    /// A call to a Chromium that ends fails at once with the reason, not at the limit.
    #[test]
    fn a_wait_fails_at_once_when_chromium_ends() {
        bounded(async {
            let (life, ender) = Life::new(Duration::from_secs(600));
            let start = Instant::now();
            let waiting = life.within("Target.createTarget", life.limit(), pending());
            let end = async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                ender.end("Chromium exited: Check failed: has_site_");
            };
            let (r, ()) = tokio::join!(waiting, end);
            let e = r
                .expect_err("a call to an ended browser must fail")
                .to_string();
            assert!(
                e.contains("Target.createTarget") && e.contains("has_site_"),
                "{e}"
            );
            assert!(start.elapsed() < Duration::from_secs(2));
        });
    }

    /// Dropping the sender counts as Chromium's end, so a browser dropped without a reason does
    /// not leave its waits open.
    #[test]
    fn a_dropped_browser_ends_its_waits() {
        bounded(async {
            let (life, ender) = Life::new(Duration::from_secs(600));
            drop(ender);
            let r = life.within("Page.navigate", life.limit(), pending()).await;
            let e = r.expect_err("must fail").to_string();
            assert!(
                e.contains("Page.navigate") && e.contains("Chromium was closed"),
                "{e}"
            );
        });
    }

    /// A finished call wins over the end and the limit.
    #[test]
    fn an_answer_is_returned() {
        bounded(async {
            let (life, _ender) = Life::new(Duration::from_millis(50));
            let v = life
                .within("x", life.limit(), async { Ok::<_, Error>(7) })
                .await
                .expect("answer");
            assert_eq!(v, 7);
        });
    }
}
