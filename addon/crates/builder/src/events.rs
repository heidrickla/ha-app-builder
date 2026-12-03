//! The events of a build: kept in memory for the stream, appended to `events.jsonl` so a
//! finished build can be replayed after a restart (architecture section 15, build events).

use std::collections::HashMap;
use std::io::Write as _;
use std::path::Path;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use serde_json::{Value, json};
use tokio::sync::Notify;

#[derive(Default)]
struct Inner {
    events: Vec<(String, Value)>,
    closed: bool,
    /// Lines for the writer thread, which owns the file: the executor never waits on the disk.
    lines: Option<mpsc::Sender<String>>,
}

#[derive(Default)]
pub struct EventLog {
    inner: Mutex<Inner>,
    notify: Notify,
    /// The writer thread, which ends with whether every line reached the file.
    writer: Mutex<Option<JoinHandle<std::io::Result<()>>>>,
}

impl EventLog {
    /// A new log that also appends to `path`.
    #[must_use]
    pub fn create(path: Option<&Path>) -> Arc<Self> {
        let (lines, writer) = match path {
            Some(path) => {
                let (tx, rx) = mpsc::channel::<String>();
                let path = path.to_path_buf();
                let thread = std::thread::spawn(move || {
                    rootfs::blocking::allow_here(|| {
                        // The first failure ends the writer; `wait_written` reports it.
                        let mut file = rootfs::local::open_append(&path, 0o644)?;
                        while let Ok(line) = rx.recv() {
                            writeln!(file, "{line}")?;
                        }
                        Ok(())
                    })
                });
                (Some(tx), Some(thread))
            }
            None => (None, None),
        };
        Arc::new(Self {
            inner: Mutex::new(Inner {
                lines,
                ..Inner::default()
            }),
            notify: Notify::new(),
            writer: Mutex::new(writer),
        })
    }

    /// A log read back from `path`; `closed` says no more events will come.
    #[must_use]
    pub fn load(path: &Path, closed: bool) -> Arc<Self> {
        let events = rootfs::local::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter_map(|v| Some((v.get("event")?.as_str()?.to_owned(), v.get("data")?.clone())))
            .collect();
        Arc::new(Self {
            inner: Mutex::new(Inner {
                events,
                closed,
                lines: None,
            }),
            notify: Notify::new(),
            writer: Mutex::new(None),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn emit(&self, name: &str, data: Value) {
        {
            let mut inner = self.lock();
            if inner.closed {
                return;
            }
            if let Some(lines) = inner.lines.as_ref() {
                // A writer that has stopped holds its error for `wait_written`.
                let _ = lines.send(json!({"event": name, "data": data}).to_string());
            }
            inner.events.push((name.to_owned(), data));
        }
        self.notify.notify_waiters();
    }

    /// Ends the log; a reader that has seen every event ends its stream.
    pub fn close(&self) {
        {
            let mut inner = self.lock();
            inner.closed = true;
            inner.lines = None;
        }
        self.notify.notify_waiters();
    }

    /// Waits, after `close`, until everything emitted is on disk, and says whether it all got
    /// there: the writer's first error otherwise. Blocking.
    ///
    /// # Errors
    /// The file could not be opened or written, or the writer stopped.
    pub fn wait_written(&self) -> std::io::Result<()> {
        let writer = self
            .writer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        match writer {
            Some(writer) => writer
                .join()
                .unwrap_or_else(|_| Err(std::io::Error::other("the log writer stopped"))),
            None => Ok(()),
        }
    }

    #[must_use]
    pub fn all(&self) -> Vec<(String, Value)> {
        self.lock().events.clone()
    }

    /// The last event of this name.
    #[must_use]
    pub fn last(&self, name: &str) -> Option<Value> {
        self.lock()
            .events
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, d)| d.clone())
    }

    /// The event at `index`, once there is one; `None` when the log is closed without one.
    ///
    /// The event and the close are read in one look at the log. A reader that looked for the
    /// event and then, separately, for the close could miss `done`, which the build emits just
    /// before it closes the log.
    pub async fn next(&self, index: usize) -> Option<(String, Value)> {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let inner = self.lock();
                if let Some(event) = inner.events.get(index) {
                    return Some(event.clone());
                }
                if inner.closed {
                    return None;
                }
            }
            notified.await;
        }
    }
}

/// The logs of the builds running now.
#[derive(Default)]
pub struct Hub {
    live: Mutex<HashMap<String, Arc<EventLog>>>,
}

impl Hub {
    pub fn insert(&self, build_id: &str, log: Arc<EventLog>) {
        self.live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(build_id.to_owned(), log);
    }

    pub fn remove(&self, build_id: &str) {
        self.live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(build_id);
    }

    #[must_use]
    pub fn get(&self, build_id: &str) -> Option<Arc<EventLog>> {
        self.live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(build_id)
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn readers_replay_then_follow_and_end_on_close() {
        let log = EventLog::create(None);
        log.emit("step", json!({"label": "a"}));
        let reader = {
            let log = log.clone();
            tokio::spawn(async move {
                let mut seen = Vec::new();
                while let Some((name, _)) = log.next(seen.len()).await {
                    seen.push(name);
                }
                seen
            })
        };
        tokio::task::yield_now().await;
        log.emit("agent", json!({"text": "b"}));
        log.close();
        assert_eq!(reader.await.unwrap(), vec!["step", "agent"]);
        log.emit("late", json!({}));
        assert_eq!(log.all().len(), 2, "a closed log takes nothing more");
    }

    #[test]
    fn a_file_replays_after_a_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("events.jsonl");
        let log = EventLog::create(Some(&path));
        log.emit("step", json!({"label": "a", "status": "done"}));
        log.emit("done", json!({"result": "passed"}));
        log.close();
        log.wait_written().unwrap();
        let again = EventLog::load(&path, true);
        assert_eq!(again.all().len(), 2);
        assert_eq!(again.last("done").unwrap()["result"], "passed");
    }

    #[test]
    fn a_log_that_cannot_be_written_says_so() {
        let tmp = tempfile::tempdir().unwrap();
        let log = EventLog::create(Some(&tmp.path().join("missing/events.jsonl")));
        log.emit("done", json!({"result": "passed"}));
        log.close();
        assert!(log.wait_written().is_err());
        assert_eq!(log.all().len(), 1, "the stream still has every event");
    }
}
