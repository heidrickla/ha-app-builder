//! The builder's state under `/data/builder`: per-app git repositories, `state.json`,
//! `settings.json` and the append-only usage and audit logs.
//!
//! The API is synchronous; async callers run it on a blocking thread.
#![deny(clippy::disallowed_methods)]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod bundle;
mod diff;
mod error;
mod fsutil;
mod logs;
mod mode;
mod repo;
mod settings;
mod state;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

pub use bundle::Bundle;
pub use diff::{ManifestDiff, RowDiff, diff_manifests};
pub use error::{Error, Result};
pub use logs::{AuditLine, MonthTotals, UsageLine, month_totals};
pub use mode::PageMode;
pub use repo::{AppRepo, Rev, VersionInfo};
pub use settings::{Assist, BuildAccess, Caps, Price, Provider, Settings};
pub use state::AppState;

/// Subdirectory of the data root that the builder owns.
const BUILDER_DIR: &str = "builder";

/// The builder's data root, `/data/builder` in the add-on.
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
    /// The settings as last read or written. The file changes only through this store, so a
    /// read from async code is a memory read and never waits for the disk.
    settings: Arc<RwLock<Option<Settings>>>,
}

impl Store {
    /// Opens the store at `root`, creating the directory (mode 0700 on Unix).
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        fsutil::create_private_dir(&root)?;
        fsutil::create_private_dir(&root.join("apps"))?;
        let store = Self {
            root,
            settings: Arc::default(),
        };
        // A file that is not valid stays uncached, so every read reports it.
        if let Ok(settings) = store.read_settings_file() {
            store.cache_settings(Some(settings));
        }
        Ok(store)
    }

    /// Opens the store at `<data>/builder`.
    pub fn open_in_data(data: &Path) -> Result<Self> {
        Self::open(data.join(BUILDER_DIR))
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Directory of one app: its repository and `state.json`.
    pub fn app_dir(&self, app_id: &str) -> Result<PathBuf> {
        check_app_id(app_id)?;
        Ok(self.root.join("apps").join(app_id))
    }

    /// The ids of every app that has a repository, sorted.
    pub fn app_ids(&self) -> Result<Vec<String>> {
        let mut ids = Vec::new();
        for entry in rootfs::local::read_dir(self.root.join("apps"))? {
            if rootfs::local::is_dir(entry.path().join("repo.git"))
                && let Some(name) = entry.file_name().to_str()
            {
                ids.push(name.to_owned());
            }
        }
        ids.sort();
        Ok(ids)
    }

    /// Creates the repository of a new app; fails when it exists.
    pub fn create_app(&self, app_id: &str) -> Result<AppRepo> {
        let dir = self.app_dir(app_id)?;
        if rootfs::local::exists(dir.join("repo.git")) {
            return Err(Error::Exists(app_id.to_owned()));
        }
        // An owned id is told to its app by its prefix, so no app's prefix may start another's.
        if let Some(other) = self
            .app_ids()?
            .into_iter()
            .find(|o| manifest_rules::prefix_conflict(app_id, o))
        {
            return Err(Error::Invalid(format!(
                "app id {app_id:?} and app {other:?} would share owned ids: choose an id that is not a prefix of another app's, with `-` read as `_`"
            )));
        }
        fsutil::create_private_dir(&dir)?;
        AppRepo::init(&dir.join("repo.git"))
    }

    /// For every app but `except`, the entity ids it owns: its records and the `owns` of its
    /// live version.
    pub fn other_apps_owned(&self, except: &str) -> Result<BTreeMap<String, Vec<String>>> {
        let mut out = BTreeMap::new();
        for id in self.app_ids()?.into_iter().filter(|i| i != except) {
            let state = self.load_state(&id)?;
            let mut owned: Vec<String> = state.owned.iter().map(|o| o.entity_id.clone()).collect();
            if let Some(n) = state.live_version
                && let Some(bytes) = self.app(&id)?.read_file(&Rev::Version(n), "app.json")?
                && let Ok(json) = serde_json::from_slice::<serde_json::Value>(&bytes)
            {
                let owns = json["access"]["owns"].as_array().into_iter().flatten();
                owned.extend(owns.filter_map(|o| o.as_str().map(str::to_owned)));
            }
            owned.sort();
            owned.dedup();
            out.insert(id, owned);
        }
        Ok(out)
    }

    /// Opens the repository of an existing app.
    pub fn app(&self, app_id: &str) -> Result<AppRepo> {
        let dir = self.app_dir(app_id)?;
        if !rootfs::local::is_dir(dir.join("repo.git")) {
            return Err(Error::NotFound(format!("app {app_id}")));
        }
        AppRepo::open(&dir.join("repo.git"))
    }

    /// Removes an app's repository and state for good (unpublish and delete).
    pub fn delete_app(&self, app_id: &str) -> Result<()> {
        let dir = self.app_dir(app_id)?;
        if rootfs::local::exists(&dir) {
            rootfs::local::remove_dir_all(dir)?;
        }
        Ok(())
    }

    /// State of an app; an app with no `state.json` yet has the default state.
    pub fn load_state(&self, app_id: &str) -> Result<AppState> {
        fsutil::read_json_or_default(&self.app_dir(app_id)?.join("state.json"))
    }

    pub fn save_state(&self, app_id: &str, state: &AppState) -> Result<()> {
        let dir = self.app_dir(app_id)?;
        fsutil::create_private_dir(&dir)?;
        fsutil::write_json_atomic(&dir.join("state.json"), state)
    }

    /// The settings: from memory once read, from `settings.json` until then.
    pub fn load_settings(&self) -> Result<Settings> {
        let cached = self
            .settings
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(settings) = cached {
            return Ok(settings);
        }
        let settings = self.read_settings_file()?;
        self.cache_settings(Some(settings.clone()));
        Ok(settings)
    }

    /// Reads `settings.json` again, for a file changed outside this store.
    pub fn reload_settings(&self) -> Result<Settings> {
        self.cache_settings(None);
        self.load_settings()
    }

    fn read_settings_file(&self) -> Result<Settings> {
        let settings: Settings = fsutil::read_json_or_default(&self.root.join("settings.json"))?;
        settings.validate()?;
        Ok(settings)
    }

    fn cache_settings(&self, settings: Option<Settings>) {
        *self
            .settings
            .write()
            .unwrap_or_else(PoisonError::into_inner) = settings;
    }

    /// Validates, then writes `settings.json`.
    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        settings.validate()?;
        fsutil::write_json_atomic(&self.root.join("settings.json"), settings)?;
        self.cache_settings(Some(settings.clone()));
        Ok(())
    }

    pub fn append_usage(&self, line: &UsageLine) -> Result<()> {
        fsutil::append_json_line(&self.root.join("usage.jsonl"), line)
    }

    /// Every usage line, oldest first; a line that does not parse is skipped.
    pub fn read_usage(&self) -> Result<Vec<UsageLine>> {
        fsutil::read_json_lines(&self.root.join("usage.jsonl"))
    }

    pub fn append_audit(&self, line: &AuditLine) -> Result<()> {
        fsutil::append_json_line(&self.root.join("audit.jsonl"), line)
    }

    pub fn read_audit(&self) -> Result<Vec<AuditLine>> {
        fsutil::read_json_lines(&self.root.join("audit.jsonl"))
    }
}

/// App ids are kebab-case, 1 to 40 characters; the check keeps an id from escaping the apps directory.
fn check_app_id(app_id: &str) -> Result<()> {
    let ok = !app_id.is_empty()
        && app_id.len() <= 40
        && app_id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !app_id.starts_with('-')
        && !app_id.ends_with('-');
    if ok {
        Ok(())
    } else {
        Err(Error::Invalid(format!("app id {app_id:?}")))
    }
}
