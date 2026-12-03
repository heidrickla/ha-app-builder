//! Local model qualification (architecture section 14) is built apart from the server and
//! reached through this trait. Until it is connected the builder reports it as not available.

use async_trait::async_trait;
use serde::Serialize;
use tokio::sync::mpsc::UnboundedSender;

/// A qualified local model: what Codex needs to run against it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LocalStatus {
    pub base_url: String,
    pub model: String,
    /// The context window the qualification confirmed.
    pub context_window: u64,
    pub summary: String,
}

#[derive(Debug, Clone)]
pub struct QualifyRequest {
    pub base_url: String,
    pub model: String,
    /// The correction rounds a sample may use.
    pub rounds: u8,
    pub api_key: Option<String>,
}

/// Lines of progress and the step being worked on, then the verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QualifyEvent {
    Line {
        line: String,
        ok: bool,
    },
    /// The step being worked on, for the status under the lines.
    Working {
        text: String,
    },
    Done {
        ok: bool,
        summary: String,
        /// What the person can do about a refusal; empty on success.
        advice: Vec<String>,
    },
}

#[async_trait]
pub trait Qualifier: Send + Sync {
    /// The saved result while the model is qualified.
    fn qualified(&self) -> Option<LocalStatus>;

    /// The server and model last entered, qualified or not.
    fn entered(&self) -> Option<(String, String)>;

    /// Why the last check refused the model, while that result still stands.
    fn refusal(&self) -> Option<String> {
        None
    }

    /// What to do about that refusal, while it stands.
    fn advice(&self) -> Vec<String> {
        Vec::new()
    }

    /// Runs the qualification, sending progress to `events`; the last event is `Done`.
    async fn qualify(&self, request: QualifyRequest, events: UnboundedSender<QualifyEvent>);

    /// Forgets the result, as changing the server, the model or the rounds does.
    fn clear(&self);

    /// Whether the qualified model's server still answers.
    async fn reachable(&self) -> bool {
        true
    }
}

/// The stand-in until qualification is connected: it qualifies nothing.
#[derive(Debug, Default)]
pub struct NotAvailable;

#[async_trait]
impl Qualifier for NotAvailable {
    fn qualified(&self) -> Option<LocalStatus> {
        None
    }

    fn entered(&self) -> Option<(String, String)> {
        None
    }

    async fn qualify(&self, _request: QualifyRequest, events: UnboundedSender<QualifyEvent>) {
        let _ = events.send(QualifyEvent::Done {
            ok: false,
            summary: "Local model qualification is not available in this build.".into(),
            advice: vec!["Update the App Builder add-on.".into()],
        });
    }

    fn clear(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_stand_in_refuses_with_a_sentence() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        NotAvailable
            .qualify(
                QualifyRequest {
                    base_url: "http://model.example/v1".into(),
                    model: "m".into(),
                    rounds: 5,
                    api_key: None,
                },
                tx,
            )
            .await;
        match rx.recv().await {
            Some(QualifyEvent::Done { ok, summary, .. }) => {
                assert!(!ok);
                assert!(summary.contains("not available"));
            }
            other => panic!("{other:?}"),
        }
        assert!(NotAvailable.qualified().is_none());
    }
}
