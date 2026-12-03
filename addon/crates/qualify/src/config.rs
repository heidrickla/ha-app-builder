use std::path::PathBuf;
use std::time::Duration;

use agents::RunAs;
use serde::{Deserialize, Serialize};

/// The window a model must have, in tokens.
pub const MIN_CONTEXT: u64 = 32_000;
/// The tool-call probes, every one of which must pass.
pub const PROBE_COUNT: u32 = 20;
/// The qualifying samples.
pub const SAMPLE_COUNT: u32 = 16;
/// How many of the qualifying samples must pass.
pub const SAMPLES_NEEDED: u32 = 12;
/// The largest number of correction rounds an admin may set.
pub const MAX_ROUNDS: u32 = 20;

/// What a qualification result belongs to. Changing any part makes the result stale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Key {
    pub server_url: String,
    pub model: String,
    pub rounds: u32,
}

/// How long each kind of wait may last.
#[derive(Debug, Clone)]
pub struct Timeouts {
    /// A detection or information request.
    pub request: Duration,
    /// Loading a model into memory (Ollama's first request).
    pub load: Duration,
    /// A Responses request, the long prompt included.
    pub responses: Duration,
    /// One tool-call probe turn.
    pub probe_turn: Duration,
    /// One qualifying sample; `None` is the build timeout of architecture section 13,
    /// `(2 + rounds) * 15` minutes.
    pub sample: Option<Duration>,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            request: Duration::from_secs(30),
            load: Duration::from_mins(5),
            responses: Duration::from_mins(15),
            probe_turn: Duration::from_mins(5),
            sample: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct QualifyConfig {
    /// The server's OpenAI-compatible base URL, ending in `/v1`.
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
    /// The `codex` binary the probes run through.
    pub codex_binary: PathBuf,
    /// The samples directory (`samples/*.json`): the qualifying samples and the library the
    /// probes search.
    pub library_dir: PathBuf,
    /// A directory the qualification may make its own subdirectories in; they are removed
    /// when it ends.
    pub work_dir: PathBuf,
    pub app_version: String,
    pub run_as: Option<RunAs>,
    pub timeouts: Timeouts,
}

impl QualifyConfig {
    /// The server's address without `/v1` and without a trailing slash.
    #[must_use]
    pub fn host(&self) -> String {
        let url = self.base_url.trim_end_matches('/');
        url.strip_suffix("/v1").unwrap_or(url).to_owned()
    }

    /// The base URL, ending in `/v1`.
    #[must_use]
    pub fn base(&self) -> String {
        format!("{}/v1", self.host())
    }

    #[must_use]
    pub fn key(&self, rounds: u32) -> Key {
        Key {
            server_url: self.base(),
            model: self.model.clone(),
            rounds,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(url: &str) -> QualifyConfig {
        QualifyConfig {
            base_url: url.into(),
            model: "m".into(),
            api_key: None,
            codex_binary: "codex".into(),
            library_dir: "samples".into(),
            work_dir: "work".into(),
            app_version: "0.1.0".into(),
            run_as: None,
            timeouts: Timeouts::default(),
        }
    }

    #[test]
    fn the_host_and_base_are_normalised() {
        for url in [
            "http://box:11434/v1",
            "http://box:11434/v1/",
            "http://box:11434",
        ] {
            assert_eq!(config(url).host(), "http://box:11434");
            assert_eq!(config(url).base(), "http://box:11434/v1");
        }
    }

    #[test]
    fn the_key_ignores_spelling_of_the_url() {
        assert_eq!(
            config("http://box:11434/v1/").key(5),
            config("http://box:11434").key(5)
        );
        assert_ne!(
            config("http://box/v1").key(5),
            config("http://box/v1").key(6)
        );
    }
}
