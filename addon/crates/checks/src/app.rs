//! `app.json`, parsed.

use crate::model::{Bundle, Diagnostic};
use manifest_rules::{Access, Grant};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct App {
    pub schema: u32,
    pub id: String,
    pub name: String,
    pub icon: String,
    /// Written by the builder at commit; parsed so a value of the wrong type is reported.
    #[serde(default)]
    #[expect(dead_code, reason = "only its type is checked")]
    pub version: Option<u64>,
    pub access: Access,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub grant: Option<Grant>,
}

/// The parsed `app.json`, or the diagnostic that says why there is none.
pub fn load(bundle: &Bundle) -> Result<App, Diagnostic> {
    let Some(bytes) = bundle.files.get("app.json") else {
        return Err(Diagnostic::new(
            "app.json",
            "layout",
            "the bundle has no app.json",
        ));
    };
    serde_json::from_slice(bytes).map_err(|e| {
        let d = Diagnostic::new("app.json", "app-json", e.to_string());
        let (line, column) = (u32::try_from(e.line()).ok(), u32::try_from(e.column()).ok());
        match (line, column) {
            (Some(l), Some(c)) if l > 0 => d.at((l, c)),
            _ => d,
        }
    })
}
