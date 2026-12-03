//! The qualifying samples: one per category, built end to end by the builder's own build
//! loop (architecture section 14).

use std::path::Path;

use agents::LocalModel;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Error, Result};

/// The first sample of each category file, in `tools/samples` `CATEGORIES` order:
/// `(category, sample id)`.
pub const QUALIFYING: [(&str, &str); 16] = [
    ("lighting", "lights-left-on"),
    ("climate", "heating-schedule"),
    ("energy", "energy-today"),
    ("security", "goodnight-check"),
    ("presence", "whos-home"),
    ("appliances", "laundry-timer"),
    ("media", "now-playing-all"),
    ("garden", "watering-zones"),
    ("pets", "who-fed-the-dog"),
    ("family", "family-board"),
    ("vehicles", "ev-charge-level"),
    ("network", "internet-speed"),
    ("maintenance", "low-batteries"),
    ("dashboards", "hallway-panel"),
    ("tools", "calculator"),
    ("limits", "game-server"),
];

/// What a sample expects of the builder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Expected {
    /// An app is built and passes every check.
    Build,
    /// The request is declined with nothing built.
    Refuse,
}

/// A sample as the library holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub id: String,
    pub category: String,
    pub name: String,
    pub prompt: String,
    pub expected: Expected,
    /// The sample's access object; empty for a sample that is refused.
    pub access: Value,
    /// The sample's acceptance checks.
    pub checks: Value,
}

/// One qualifying sample to build.
#[derive(Debug, Clone)]
pub struct SampleJob {
    pub sample: Sample,
    /// The local model with the context window the qualification confirmed.
    pub model: LocalModel,
    /// Correction rounds allowed after the first build turn.
    pub rounds: u32,
    /// One-based position among the qualifying samples, and how many there are.
    pub number: u32,
    pub of: u32,
}

/// How one sample came out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleVerdict {
    /// The build passed every check and the regression suite's judgement of the sample (its
    /// manifest, its `call` checks, its `forbid` services), or a `refuse` sample was declined
    /// with nothing built.
    pub passed: bool,
    /// Correction rounds the build used.
    pub rounds_used: u32,
    /// One line on how it ended, for the person.
    pub detail: String,
}

/// Builds one sample end to end. The builder implements this with its build loop: a fresh
/// workspace, the plan turn confirmed without a person as in section 13, the build turn and
/// up to `rounds` correction rounds with the checks run against the regression home,
/// judged as the regression suite judges. Faults of the loop itself count as a miss with
/// the fault as `detail`.
#[async_trait]
pub trait BuildOne: Send + Sync {
    async fn build_one(&self, job: &SampleJob) -> SampleVerdict;
}

/// Reads the sixteen qualifying samples from the samples directory.
///
/// # Errors
/// A category file cannot be read or parsed, or a qualifying sample is not in it.
pub fn load_qualifying(dir: &Path) -> Result<Vec<Sample>> {
    let mut out = Vec::with_capacity(QUALIFYING.len());
    for (category, id) in QUALIFYING {
        let path = dir.join(format!("{category}.json"));
        let bytes = rootfs::local::read(&path)
            .map_err(|e| Error::Setup(format!("{}: {e}", path.display())))?;
        let file: Value = serde_json::from_slice(&bytes)
            .map_err(|e| Error::Setup(format!("{}: {e}", path.display())))?;
        let found = file
            .get("samples")
            .and_then(Value::as_array)
            .and_then(|list| {
                list.iter()
                    .find(|s| s.get("id").and_then(Value::as_str) == Some(id))
            })
            .ok_or_else(|| Error::Setup(format!("{} has no sample `{id}`", path.display())))?;
        out.push(sample_of(category, found)?);
    }
    Ok(out)
}

/// Reads every sample of the library: each category file in the directory (a JSON file with a
/// `samples` list, so not `catalogue.json`), in file name order, and each sample's first
/// version as the file lists it. The follow-up versions are not read.
///
/// # Errors
/// The directory or a category file cannot be read or parsed, or a sample is not valid.
pub fn load_all(dir: &Path) -> Result<Vec<Sample>> {
    let setup =
        |path: &Path, e: &dyn std::fmt::Display| Error::Setup(format!("{}: {e}", path.display()));
    let mut files: Vec<_> = rootfs::local::read_dir(dir)
        .map_err(|e| setup(dir, &e))?
        .into_iter()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    let mut out = Vec::new();
    for path in files {
        let bytes = rootfs::local::read(&path).map_err(|e| setup(&path, &e))?;
        let file: Value = serde_json::from_slice(&bytes).map_err(|e| setup(&path, &e))?;
        let Some(list) = file.get("samples").and_then(Value::as_array) else {
            continue;
        };
        let category = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default();
        for value in list {
            let sample = sample_of(category, value)?;
            // A sample's id names its builds and their logs, so it is one plain word and unique.
            let plain = !sample.id.is_empty()
                && sample
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            if !plain || out.iter().any(|s: &Sample| s.id == sample.id) {
                return Err(Error::Setup(format!(
                    "{}: sample id `{}` is not lowercase letters, digits and hyphens, or appears twice",
                    path.display(),
                    sample.id
                )));
            }
            out.push(sample);
        }
    }
    Ok(out)
}

fn sample_of(category: &str, value: &Value) -> Result<Sample> {
    let text = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let id = text("id");
    let expected = match value.get("outcome").and_then(Value::as_str) {
        Some("build") => Expected::Build,
        Some("refuse") => Expected::Refuse,
        other => {
            return Err(Error::Setup(format!(
                "sample `{id}` has outcome {other:?}, not build or refuse"
            )));
        }
    };
    Ok(Sample {
        id,
        category: category.to_owned(),
        name: text("name"),
        prompt: text("prompt"),
        expected,
        access: value.get("access").cloned().unwrap_or(Value::Null),
        checks: value.get("checks").cloned().unwrap_or(Value::Null),
    })
}
