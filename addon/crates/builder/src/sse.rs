//! Server-sent event streams: a build's event log (with `id:` equal to the event index so a
//! reconnect resumes) and the provider events.

use std::convert::Infallible;
use std::sync::Arc;

use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::Stream;
use serde_json::Value;
use tokio::sync::broadcast;

use crate::events::EventLog;

/// Streams `log` from event `start`, ending when the log is closed and read to the end.
pub fn from_log(
    log: Arc<EventLog>,
    start: usize,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let stream = futures_util::stream::unfold((log, start), |(log, next)| async move {
        let (name, data) = log.next(next).await?;
        let event = Event::default()
            .id(next.to_string())
            .event(name)
            .data(data.to_string());
        Some((Ok(event), (log, next + 1)))
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

/// Streams the provider events (`login`, `qualify`) as they come.
pub fn from_broadcast(
    rx: broadcast::Receiver<(String, Value)>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok((name, data)) => {
                    let event = Event::default().event(name).data(data.to_string());
                    return Some((Ok(event), rx));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

/// The index to resume from: the event after the one named by `Last-Event-ID`, else 0.
#[must_use]
pub fn resume_index(headers: &axum::http::HeaderMap) -> usize {
    headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<usize>().ok())
        .map_or(0, |n| n + 1)
}

#[cfg(test)]
mod tests {
    use axum::response::IntoResponse as _;
    use serde_json::json;

    use super::*;

    /// A build emits `done` and closes its log back to back, and a reader may be at any point of
    /// its loop when that happens; each round races the two on different threads.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stream_ends_only_after_the_event_emitted_before_the_close() {
        const ROUNDS: usize = 20_000;
        let (send, receive) = std::sync::mpsc::channel::<(Arc<EventLog>, usize)>();
        let writer = std::thread::spawn(move || {
            for (log, round) in receive {
                for _ in 0..round % 256 {
                    std::hint::spin_loop();
                }
                log.emit("done", json!({}));
                log.close();
            }
        });
        let mut missed = 0;
        for round in 0..ROUNDS {
            let log = EventLog::create(None);
            log.emit("step", json!({}));
            send.send((Arc::clone(&log), round)).unwrap();
            let body = from_log(log, 0).into_response().into_body();
            let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
            if !String::from_utf8_lossy(&body).contains("event: done") {
                missed += 1;
            }
        }
        drop(send);
        writer.join().unwrap();
        assert_eq!(
            missed, 0,
            "{missed} of {ROUNDS} streams ended without `done`"
        );
    }
}
