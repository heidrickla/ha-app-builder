//! The plain data types the checks take and give.

use manifest_rules::Catalogue;
use rootfs::{Dir, Limits, Tree};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;

/// The static checks in the order they run.
pub const STATIC_CHECKS: &[&str] = &[
    "bundle", "manifest", "html", "js", "calls", "services", "owned", "entities", "icons",
];

/// The checks that need Chromium; reported as not run when a static check fails.
pub const BROWSER_CHECKS: &[&str] = &[
    "render_phone",
    "render_desktop",
    "render_unavailable",
    "render_empty",
    "render_long_names",
    "render_budget",
    "accessibility",
    "acceptance",
];

/// The app's files: path from the bundle root (forward slashes) to bytes. Files under
/// `.build/` are the builder's own output and are left out of every check.
#[derive(Debug, Default, Clone)]
pub struct Bundle {
    pub files: BTreeMap<String, Vec<u8>>,
}

impl Bundle {
    #[must_use]
    pub fn new(files: BTreeMap<String, Vec<u8>>) -> Self {
        Self { files }
    }

    /// Reads every file below `root`. For fixtures and trees no lower user can write; the
    /// builder's workspaces go through [`Bundle::from_tree`].
    ///
    /// # Errors
    /// Returns the first I/O error.
    pub fn read_dir(root: &Path) -> io::Result<Self> {
        Self::from_tree(&Tree::open(root)?)
    }

    /// Reads every file of `tree`: regular files with one link only, so a link the agent left
    /// in the workspace is an error and never a read of what it points at.
    ///
    /// # Errors
    /// An entry is not a regular file, a limit is passed, or a read fails.
    pub fn from_tree(tree: &dyn Dir) -> io::Result<Self> {
        Ok(Self {
            files: tree.read_files(Path::new(""), Limits::default())?,
        })
    }

    pub(crate) fn text(&self, path: &str) -> Option<&str> {
        std::str::from_utf8(self.files.get(path)?).ok()
    }

    /// The files the agent wrote: everything but `.build/`.
    pub(crate) fn authored(&self) -> impl Iterator<Item = (&String, &Vec<u8>)> {
        self.files.iter().filter(|(p, _)| !p.starts_with(".build/"))
    }
}

/// One entity in Home Assistant: its id and, when it has one, its device class.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EntityFact {
    pub entity_id: String,
    #[serde(default)]
    pub device_class: Option<String>,
    /// The entities a group lists in its `entity_id` attribute.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<String>,
    /// The registry device the entity belongs to, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
}

/// What the Home Assistant client read: the services and platforms (the catalogue), the entities
/// with states, the entity registry, and the results of Home Assistant's own validation of the
/// owned configurations, keyed by owned entity id.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub catalogue: Catalogue,
    #[serde(default)]
    pub states: Vec<EntityFact>,
    #[serde(default)]
    pub registry: Vec<EntityFact>,
    #[serde(default)]
    pub config_errors: BTreeMap<String, Vec<String>>,
    /// The other apps the builder holds: app id to the entity ids it owns.
    #[serde(default)]
    pub other_apps: BTreeMap<String, Vec<String>>,
}

impl Snapshot {
    pub(crate) fn entity(&self, id: &str) -> Option<&EntityFact> {
        self.states
            .iter()
            .chain(&self.registry)
            .find(|e| e.entity_id == id)
    }

    /// The members a group lists, from the state or the registry fact that names any.
    pub(crate) fn members_of(&self, id: &str) -> Vec<String> {
        self.states
            .iter()
            .chain(&self.registry)
            .filter(|e| e.entity_id == id)
            .flat_map(|e| e.members.iter().cloned())
            .collect()
    }

    /// The other entities on the same registry device as `id`.
    pub(crate) fn siblings_of(&self, id: &str) -> Vec<String> {
        let device = self
            .states
            .iter()
            .chain(&self.registry)
            .find(|e| e.entity_id == id)
            .and_then(|e| e.device_id.as_deref());
        let Some(device) = device else {
            return Vec::new();
        };
        let mut out: Vec<String> = self
            .states
            .iter()
            .chain(&self.registry)
            .filter(|e| e.device_id.as_deref() == Some(device) && e.entity_id != id)
            .map(|e| e.entity_id.clone())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Every entity of a domain that has a state or a registry entry.
    pub(crate) fn entities_in(&self, domain: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .entity_ids()
            .filter(|e| manifest_rules::domain_of(e) == domain)
            .map(str::to_string)
            .collect();
        out.sort();
        out.dedup();
        out
    }

    pub(crate) fn entity_ids(&self) -> impl Iterator<Item = &str> {
        self.states
            .iter()
            .chain(&self.registry)
            .map(|e| e.entity_id.as_str())
    }
}

/// Everything a run reads.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    pub bundle: &'a Bundle,
    pub snapshot: &'a Snapshot,
    /// The names in `addon/sdk/icons/icons.json`.
    pub icons: &'a BTreeSet<String>,
}

/// One finding, shown to the model as `<path>:<line>:<column>: <rule>: <message>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub path: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub rule: String,
    pub message: String,
}

impl Diagnostic {
    pub(crate) fn new(path: &str, rule: &str, message: impl Into<String>) -> Self {
        Self {
            path: path.to_string(),
            line: None,
            column: None,
            rule: rule.to_string(),
            message: message.into(),
        }
    }

    pub(crate) fn at(mut self, (line, column): (u32, u32)) -> Self {
        self.line = Some(line);
        self.column = Some(column);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Pass,
    Fail,
    NotRun,
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckResult {
    pub id: &'static str,
    pub status: Status,
    pub diagnostics: Vec<Diagnostic>,
}

impl CheckResult {
    pub(crate) fn new(id: &'static str, diagnostics: Vec<Diagnostic>) -> Self {
        let status = if diagnostics.is_empty() {
            Status::Pass
        } else {
            Status::Fail
        };
        Self {
            id,
            status,
            diagnostics,
        }
    }

    pub(crate) fn not_run(id: &'static str) -> Self {
        Self {
            id,
            status: Status::NotRun,
            diagnostics: Vec::new(),
        }
    }
}

/// Whether a bundle path ends in `.<ext>` (bundle names are lower-case, so the match is exact).
pub(crate) fn ext_is(path: &str, ext: &str) -> bool {
    Path::new(path).extension().is_some_and(|e| e == ext)
}
