//! The sample library the agent can search: `samples/<category>.json` files.

use std::path::Path;

use serde_json::{Value, json};

use crate::error::{Error, Result};

#[derive(Debug, Clone)]
struct Entry {
    id: String,
    name: String,
    prompt: String,
    outcome: String,
    access: Value,
    checks: Value,
    id_name: String,
    blurb: String,
    prompt_text: String,
}

#[derive(Debug, Clone, Default)]
pub struct Library {
    samples: Vec<Entry>,
}

impl Library {
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Reads every category file in `dir`; `catalogue.json` and other files without a
    /// `samples` array are skipped.
    ///
    /// # Errors
    /// The directory or a category file cannot be read or parsed.
    pub fn load(dir: &Path) -> Result<Self> {
        let mut paths: Vec<_> = rootfs::local::read_dir(dir)?
            .into_iter()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect();
        paths.sort();
        let mut samples = Vec::new();
        for path in paths {
            let value: Value = serde_json::from_slice(&rootfs::local::read(&path)?)
                .map_err(|e| Error::Config(format!("{}: {e}", path.display())))?;
            let Some(list) = value.get("samples").and_then(Value::as_array) else {
                continue;
            };
            samples.extend(list.iter().filter_map(entry));
        }
        Ok(Self { samples })
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// The best matches for `query`, at most `limit`.
    #[must_use]
    pub fn search(&self, query: &str, limit: usize) -> Vec<Value> {
        let tokens: Vec<String> = query
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| t.len() >= 2)
            .map(str::to_owned)
            .collect();
        let mut scored: Vec<(usize, &Entry)> = self
            .samples
            .iter()
            .filter_map(|e| {
                let score: usize = tokens
                    .iter()
                    .map(|t| {
                        3 * usize::from(e.id_name.contains(t.as_str()))
                            + 2 * usize::from(e.blurb.contains(t.as_str()))
                            + usize::from(e.prompt_text.contains(t.as_str()))
                    })
                    .sum();
                (score > 0).then_some((score, e))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
        scored
            .into_iter()
            .take(limit)
            .map(|(_, e)| {
                json!({
                    "id": e.id,
                    "name": e.name,
                    "prompt": e.prompt,
                    "outcome": e.outcome,
                    "access": e.access,
                    "checks": e.checks,
                })
            })
            .collect()
    }
}

fn entry(sample: &Value) -> Option<Entry> {
    let text = |key: &str| sample.get(key).and_then(Value::as_str).unwrap_or_default();
    let id = sample.get("id")?.as_str()?.to_owned();
    let name = text("name").to_owned();
    let chip = text("chip");
    Some(Entry {
        id_name: format!("{id} {name} {chip}").to_lowercase(),
        blurb: text("blurb").to_lowercase(),
        prompt_text: text("prompt").to_lowercase(),
        prompt: text("prompt").to_owned(),
        outcome: text("outcome").to_owned(),
        access: sample.get("access").cloned().unwrap_or(Value::Null),
        checks: sample.get("checks").cloned().unwrap_or(Value::Null),
        id,
        name,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn library() -> Library {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(
            tmp.path().join("tools.json"),
            json!({"samples": [
                {"id": "calculator", "name": "Calculator", "blurb": "A keypad", "prompt": "A calculator that keeps results", "outcome": "build", "access": {"stores": []}, "checks": []},
                {"id": "lights-left-on", "name": "Lights left on", "blurb": "Which lights are on", "prompt": "Show lights left on", "outcome": "build", "access": {"reads": ["light.*"]}, "checks": []}
            ]})
            .to_string(),
        )
        .unwrap();
        fs::write(tmp.path().join("catalogue.json"), r#"{"ha_version":"1"}"#).unwrap();
        fs::write(tmp.path().join("SCHEMA.md"), "# not json").unwrap();
        Library::load(tmp.path()).unwrap()
    }

    #[test]
    fn loads_category_files_only() {
        assert_eq!(library().len(), 2);
    }

    #[test]
    fn ranks_by_name_before_prompt() {
        let found = library().search("calculator results", 5);
        assert_eq!(found[0]["id"], "calculator");
        assert_eq!(library().search("zzz", 5).len(), 0);
        assert_eq!(library().search("light", 1).len(), 1);
    }
}
