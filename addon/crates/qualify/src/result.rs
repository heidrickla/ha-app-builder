//! The result of a qualification and where it is kept.

use std::io;
use std::path::{Path, PathBuf};

use agents::LocalModel;
use serde::{Deserialize, Serialize};

use crate::config::{Key, QualifyConfig};
use crate::probes::ProbeResult;
use crate::samples::SampleVerdict;
use crate::server::ServerKind;

/// A sample's place in the result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleResult {
    pub id: String,
    pub category: String,
    pub verdict: SampleVerdict,
}

/// What a qualification found. `qualified` is the only thing that lets the model be chosen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Qualification {
    pub key: Key,
    pub qualified: bool,
    pub server: Option<ServerKind>,
    /// The context window the server reports, in tokens.
    pub context_window: Option<u64>,
    /// The tokens the server read of the long prompt.
    pub long_prompt_tokens: Option<u64>,
    /// The probes, once they ran.
    pub probes: Vec<ProbeResult>,
    /// The samples built, in order; fewer than 16 when the run stopped early.
    pub samples: Vec<SampleResult>,
    /// The requirement lines as shown, the refusal or success sentence last.
    pub lines: Vec<String>,
    /// The refusal or success sentence.
    pub summary: String,
    /// What the person can do about a refusal, one sentence a line; empty on success. Results
    /// saved before it existed load with none.
    #[serde(default)]
    pub advice: Vec<String>,
}

impl Qualification {
    #[must_use]
    pub fn probes_passed(&self) -> u32 {
        count(self.probes.iter().map(|p| p.passed))
    }

    #[must_use]
    pub fn samples_passed(&self) -> u32 {
        count(self.samples.iter().map(|s| s.verdict.passed))
    }

    /// The model as the Codex runner is given it, once it has qualified.
    #[must_use]
    pub fn local_model(&self, config: &QualifyConfig) -> Option<LocalModel> {
        let tokens = self.context_window.filter(|_| self.qualified)?;
        Some(LocalModel {
            base_url: self.key.server_url.clone(),
            model: self.key.model.clone(),
            context_window: tokens,
            api_key: config.api_key.clone(),
        })
    }
}

fn count(flags: impl Iterator<Item = bool>) -> u32 {
    u32::try_from(flags.filter(|f| *f).count()).unwrap_or(u32::MAX)
}

/// A stored result: one file, replaced whole. A qualification is kept for one server URL,
/// model and rounds; asking with another key clears it.
#[derive(Debug, Clone)]
pub struct ResultFile {
    path: PathBuf,
}

impl ResultFile {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The stored result when it belongs to `key`. A result for another key, or one that
    /// cannot be read, is removed.
    #[must_use]
    pub fn load(&self, key: &Key) -> Option<Qualification> {
        let bytes = rootfs::local::read(&self.path).ok()?;
        match serde_json::from_slice::<Qualification>(&bytes) {
            Ok(found) if found.key == *key => Some(found),
            _ => {
                let _ = self.clear();
                None
            }
        }
    }

    /// Replaces whatever is stored with `result`: a qualification, or a regression report.
    ///
    /// # Errors
    /// The file cannot be written.
    pub fn save(&self, result: &impl Serialize) -> io::Result<()> {
        let mut bytes = serde_json::to_vec_pretty(result)?;
        bytes.push(b'\n');
        let name = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("qualification.json");
        let tmp = self
            .path
            .with_file_name(format!(".{name}.{}.tmp", std::process::id()));
        let written = rootfs::local::write(&tmp, &bytes)
            .and_then(|()| rootfs::local::rename(&tmp, &self.path));
        if written.is_err() {
            let _ = rootfs::local::remove_file(&tmp);
        }
        written
    }

    /// Removes the stored result; none stored is fine.
    ///
    /// # Errors
    /// The file exists and cannot be removed.
    pub fn clear(&self) -> io::Result<()> {
        match rootfs::local::remove_file(&self.path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}
