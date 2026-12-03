//! The checks of architecture section 12 over a workspace: the static checks against a live
//! Home Assistant snapshot, then the browser checks in Chromium. The build loop and the
//! agent's `run_checks` tool both use it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use agents::{CheckOutcome, CheckRunner, PlanEntity, PlanRole};
use async_trait::async_trait;
use checks::{CheckResult, Diagnostic, EntityFact, Input, Report, Status};
use harness::browser::{Chrome, ChromeConfig};
use harness::fixtures::Fixtures;
use harness::run::{BrowserInput, SampleCheck, run_browser_checks};
use manifest_rules::{Catalogue, Service, ServiceResponse};
use rootfs::Dir;
use serde_json::{Value, json};

use ha::{HomeAssistant, ResponseSupport};

use crate::ha_handle::HaHandle;
use crate::ownership::Ownership;

#[derive(Debug)]
pub enum EngineError {
    /// Home Assistant could not be read.
    Ha(String),
    /// The workspace could not be read.
    Workspace(String),
    /// Chromium is missing or would not start, so the browser checks could not run.
    Browser(String),
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ha(m) => write!(f, "The checks could not read Home Assistant: {m}"),
            Self::Workspace(m) => write!(f, "The checks could not read the app's files: {m}"),
            Self::Browser(m) => write!(
                f,
                "The browser checks could not run: {m} Reinstall the add-on if Chromium is missing."
            ),
        }
    }
}

pub struct Evaluation {
    pub report: Report,
    /// The app, parsed from `app.json`, when it parsed.
    pub app_json: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepeatNotice {
    pub check: String,
    pub output: String,
}

impl RepeatNotice {
    #[must_use]
    pub fn sentence(&self) -> String {
        format!(
            "`{}` failed the same way 3 times. Try a different approach.",
            self.check
        )
    }
}

#[derive(Default)]
struct RepeatTracker {
    streaks: BTreeMap<String, (String, u32)>,
}

impl RepeatTracker {
    fn observe(&mut self, evaluation: &Evaluation) -> Vec<RepeatNotice> {
        let mut next = BTreeMap::new();
        let mut notices = Vec::new();
        for result in evaluation
            .report
            .results
            .iter()
            .filter(|r| r.status == Status::Fail)
        {
            let output = output_of(result);
            let first = output.lines().next().unwrap_or("").to_owned();
            let count = match self.streaks.get(result.id) {
                Some((previous, n)) if previous == &first => n.saturating_add(1),
                _ => 1,
            };
            if count == 3 {
                notices.push(RepeatNotice {
                    check: result.id.to_owned(),
                    output,
                });
            }
            next.insert(result.id.to_owned(), (first, count));
        }
        self.streaks = next;
        notices
    }
}

impl Evaluation {
    #[must_use]
    pub fn passed(&self) -> bool {
        self.report.passed()
    }

    /// What goes back to the agent, or a line saying every check passed.
    #[must_use]
    pub fn text(&self) -> String {
        self.text_with(false)
    }

    #[must_use]
    pub fn text_with(&self, short: bool) -> String {
        self.report
            .model_text_with(short)
            .unwrap_or_else(|| format!("All {} checks passed.\n", self.report.results.len()))
    }
}

/// `<path>:<line>:<column>: <rule>: <message>` for each finding of a check.
#[must_use]
pub fn output_of(result: &CheckResult) -> String {
    result
        .diagnostics
        .iter()
        .map(|d| match (d.line, d.column) {
            (Some(l), Some(c)) => format!("{}:{l}:{c}: {}: {}", d.path, d.rule, d.message),
            _ => format!("{}: {}: {}", d.path, d.rule, d.message),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[must_use]
pub fn status_word(status: Status) -> &'static str {
    match status {
        Status::Pass => "pass",
        Status::Fail => "fail",
        Status::NotRun => "not_run",
    }
}

pub struct ChecksEngine {
    ha: Arc<dyn HomeAssistant>,
    /// Home Assistant's own config validation; a regression home has none.
    validator: Option<Arc<HaHandle>>,
    /// A sample's home, the fixtures `ha` serves, which the browser checks render against too.
    home: Option<Arc<Fixtures>>,
    sample_checks: Vec<SampleCheck>,
    app_id: String,
    ownership: Ownership,
    base_platforms: Vec<String>,
    base_classes: BTreeMap<String, Vec<String>>,
    axe: Option<PathBuf>,
    chromium_dir: PathBuf,
    /// The last evaluation of the `run_checks` tool, for the build loop to read.
    last: Mutex<Option<Arc<Evaluation>>>,
    repeats: Mutex<RepeatTracker>,
    pending_hints: Mutex<Vec<RepeatNotice>>,
}

impl ChecksEngine {
    #[must_use]
    pub fn new(core: &crate::state::Core, app_id: &str) -> Arc<Self> {
        Arc::new(Self {
            ha: core.ha.clone(),
            validator: Some(core.ha.clone()),
            home: None,
            sample_checks: Vec::new(),
            app_id: app_id.to_owned(),
            ownership: Ownership::Personal(core.store.clone()),
            base_platforms: core.library.platforms.clone(),
            base_classes: core.library.device_classes.clone(),
            axe: core.cfg.axe.clone(),
            chromium_dir: core.cfg.chromium_dir(),
            last: Mutex::new(None),
            repeats: Mutex::new(RepeatTracker::default()),
            pending_hints: Mutex::new(Vec::new()),
        })
    }

    /// The checks of a qualifying sample: the static and browser checks against the sample's one
    /// home, with the sample's own checks mapped onto the app's tests, in the sample's own
    /// ownership namespace.
    #[must_use]
    pub fn for_sample(
        core: &crate::state::Core,
        app_id: &str,
        home: &crate::qualification::SampleHome,
        sample_checks: Vec<SampleCheck>,
    ) -> Arc<Self> {
        Arc::new(Self {
            ha: home.mock.clone(),
            validator: None,
            home: Some(home.fixtures.clone()),
            sample_checks,
            app_id: app_id.to_owned(),
            ownership: Ownership::Sample,
            base_platforms: core.library.platforms.clone(),
            base_classes: core.library.device_classes.clone(),
            axe: core.cfg.axe.clone(),
            chromium_dir: core.cfg.chromium_dir(),
            last: Mutex::new(None),
            repeats: Mutex::new(RepeatTracker::default()),
            pending_hints: Mutex::new(Vec::new()),
        })
    }

    /// The problems the plan step finds in a proposed manifest against this run's home. When
    /// the home or the store cannot be read it finds none; the plan step reports that itself.
    pub async fn plan_problems(&self, manifest: &Value) -> Vec<String> {
        let Ok(live) = ha::snapshot(&*self.ha).await else {
            return Vec::new();
        };
        let Ok(scope) = self.ownership.plan_scope(&self.app_id).await else {
            return Vec::new();
        };
        crate::plan::manifest_problems(
            &live,
            &self.base_platforms,
            &self.base_classes,
            manifest,
            &[],
            &scope,
        )
    }

    /// A headless qualification cannot ask a person to fill a missing entity row.
    pub async fn plan_entity_problems(&self, entities: &[PlanEntity]) -> Vec<String> {
        let Ok(live) = ha::snapshot(&*self.ha).await else {
            return Vec::new();
        };
        entities
            .iter()
            .filter(|entity| crate::plan::resolve_entity(&live, entity)["status"] == "missing")
            .map(|entity| {
                if entity.role == PlanRole::Own {
                    format!("The owned entity '{}' needs an exact new entity_id.", entity.name)
                } else {
                    format!("The entity '{}' has no match. Use ha_entities to find an exact entity_id, use a valid group selector, or remove the row if it is unnecessary.", entity.name)
                }
            })
            .collect()
    }

    #[must_use]
    pub fn last(&self) -> Option<Arc<Evaluation>> {
        self.last
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn observe(&self, evaluation: &Evaluation) -> Vec<RepeatNotice> {
        self.repeats
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .observe(evaluation)
    }

    pub fn take_pending_hints(&self) -> Vec<RepeatNotice> {
        std::mem::take(
            &mut *self
                .pending_hints
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    /// Runs every check over the files in `workspace`. A link, a pipe or a second name for a
    /// file elsewhere that the agent left there is removed and reported as a finding of the
    /// `bundle` check: it is never followed and never fatal.
    ///
    /// # Errors
    /// Home Assistant, the files or Chromium cannot be reached.
    pub async fn evaluate(&self, workspace: Arc<dyn Dir>) -> Result<Evaluation, EngineError> {
        let (bundle, removed) = rootfs::blocking::run(move || {
            let removed = workspace.remove_unexpected()?;
            Ok::<_, std::io::Error>((checks::Bundle::from_tree(&*workspace)?, removed))
        })
        .await
        .map_err(|e| EngineError::Workspace(e.to_string()))?
        .map_err(|e| EngineError::Workspace(e.to_string()))?;
        let live = ha::snapshot(&*self.ha)
            .await
            .map_err(|e| EngineError::Ha(e.to_string()))?;
        let config_errors = self.owned_config_errors(&bundle).await?;
        let other_apps = self
            .ownership
            .others(&self.app_id)
            .await
            .map_err(|e| EngineError::Workspace(e.message))?;
        let snapshot = checks::Snapshot {
            catalogue: self.catalogue(&live),
            states: facts(&live, |e| e.state.is_some()),
            registry: facts(&live, |e| e.in_registry),
            config_errors,
            other_apps,
        };
        let icons: BTreeSet<String> = harness::icons::icon_set().keys().cloned().collect();
        let mut report = checks::run(&Input {
            bundle: &bundle,
            snapshot: &snapshot,
            icons: &icons,
        });
        let app_json = bundle
            .files
            .get("app.json")
            .and_then(|b| serde_json::from_slice::<Value>(b).ok());
        self.require_app_id(&mut report, app_json.as_ref());
        report_removed(&mut report, &removed);
        if report.passed() {
            let chrome = Chrome::launch(&ChromeConfig {
                base_dir: Some(self.chromium_dir.clone()),
                ..ChromeConfig::default()
            })
            .await;
            let chrome = match chrome {
                Ok(chrome) => chrome,
                Err(_) if !crate::fsx::has_chromium().await => {
                    return Err(EngineError::Browser("Chromium was not found.".into()));
                }
                Err(e) => return Err(EngineError::Browser(e.to_string())),
            };
            // Boxed: the browser checks' state (chromiumoxide's and the side connection's) would
            // otherwise sit inline in every future that awaits an evaluation.
            let results = Box::pin(run_browser_checks(
                &chrome,
                &BrowserInput {
                    bundle: &bundle,
                    catalogue: &snapshot.catalogue,
                    home: self.home.as_deref(),
                    sample_checks: &self.sample_checks,
                    axe: self.axe.clone(),
                    screenshots: None,
                },
            ))
            .await;
            chrome.close().await;
            report.results.extend(results);
        }
        Ok(Evaluation { report, app_json })
    }

    /// The app keeps the id it was started with; a different one would publish as another app.
    fn require_app_id(&self, report: &mut Report, app_json: Option<&Value>) {
        let Some(found) = app_json.and_then(|a| a["id"].as_str()) else {
            return;
        };
        if found == self.app_id {
            return;
        }
        if let Some(bundle) = report.results.iter_mut().find(|r| r.id == "bundle") {
            bundle.status = Status::Fail;
            bundle.diagnostics.push(Diagnostic {
                path: "app.json".into(),
                line: None,
                column: None,
                rule: "app-id".into(),
                message: format!(
                    "`id` must be `{}`, the id this app already has",
                    self.app_id
                ),
            });
        }
        if !report.results.iter().any(|r| r.id == "render_phone") {
            report
                .results
                .extend(checks::BROWSER_CHECKS.iter().map(|&id| CheckResult {
                    id,
                    status: Status::NotRun,
                    diagnostics: Vec::new(),
                }));
        }
    }

    /// Home Assistant's own validation of each owned automation and script.
    async fn owned_config_errors(
        &self,
        bundle: &checks::Bundle,
    ) -> Result<BTreeMap<String, Vec<String>>, EngineError> {
        let mut errors = BTreeMap::new();
        for (path, bytes) in &bundle.files {
            let Some(id) = path
                .strip_prefix("owned/")
                .and_then(|p| p.strip_suffix(".json"))
            else {
                continue;
            };
            let Ok(doc) = serde_json::from_slice::<Value>(bytes) else {
                continue;
            };
            let config = &doc["config"];
            let payload = match id.split('.').next() {
                Some("automation") => json!({
                    "type": "validate_config",
                    "triggers": config.get("triggers").or_else(|| config.get("trigger")),
                    "conditions": config.get("conditions").or_else(|| config.get("condition")),
                    "actions": config.get("actions").or_else(|| config.get("action")),
                }),
                Some("script") => json!({
                    "type": "validate_config",
                    "actions": config.get("sequence"),
                }),
                _ => continue,
            };
            let payload = drop_nulls(payload);
            let Some(validator) = &self.validator else {
                continue;
            };
            let reply = validator
                .validate_config(payload)
                .await
                .map_err(|e| EngineError::Ha(e.to_string()))?;
            let mut found = Vec::new();
            for part in ["triggers", "conditions", "actions"] {
                let verdict = &reply[part];
                if verdict["valid"] == json!(false) {
                    found.push(format!(
                        "{part}: {}",
                        verdict["error"]
                            .as_str()
                            .unwrap_or("Home Assistant refused them")
                    ));
                }
            }
            if !found.is_empty() {
                errors.insert(id.to_owned(), found);
            }
        }
        Ok(errors)
    }

    fn catalogue(&self, live: &ha::Snapshot) -> Catalogue {
        build_catalogue(live, &self.base_platforms, &self.base_classes)
    }
}

/// Reports what was removed from the workspace as findings of the `bundle` check.
fn report_removed(report: &mut Report, removed: &[String]) {
    if removed.is_empty() {
        return;
    }
    if let Some(bundle) = report.results.iter_mut().find(|r| r.id == "bundle") {
        bundle.status = Status::Fail;
        bundle.diagnostics.extend(removed.iter().map(|path| Diagnostic {
            path: path.clone(),
            line: None,
            column: None,
            rule: "not-a-regular-file".into(),
            message: "this was a link, a pipe or a second name for another file, so it was removed; write a regular file instead".into(),
        }));
    }
    if !report.results.iter().any(|r| r.id == "render_phone") {
        report
            .results
            .extend(checks::BROWSER_CHECKS.iter().map(|&id| CheckResult {
                id,
                status: Status::NotRun,
                diagnostics: Vec::new(),
            }));
    }
}

/// Home Assistant's services and entity domains, with the platforms and device classes of the
/// library's catalogue added so a home without a device still accepts its class.
#[must_use]
pub fn build_catalogue(
    live: &ha::Snapshot,
    base_platforms: &[String],
    base_classes: &BTreeMap<String, Vec<String>>,
) -> Catalogue {
    let mut platforms: BTreeSet<String> = base_platforms.iter().cloned().collect();
    let mut classes = base_classes.clone();
    for entity in live.entities.values() {
        platforms.insert(entity.domain.clone());
        if let Some(class) = &entity.device_class {
            let list = classes.entry(entity.domain.clone()).or_default();
            if !list.contains(class) {
                list.push(class.clone());
            }
        }
    }
    let services = live
        .services
        .iter()
        .map(|(key, s)| {
            let mut service = Service::from_specs(
                s.fields
                    .iter()
                    .map(|(name, f)| (name.clone(), json!({"selector": f.selector}))),
                s.target.as_ref().map(|t| t.entity_domains.clone()),
            );
            service.response = match s.response {
                ResponseSupport::None => None,
                ResponseSupport::Optional => Some(ServiceResponse { optional: true }),
                ResponseSupport::Only => Some(ServiceResponse { optional: false }),
            };
            (key.clone(), service)
        })
        .collect();
    Catalogue {
        ha_version: live.config.version.clone(),
        platforms: platforms.into_iter().collect(),
        device_classes: classes,
        services,
    }
}

fn drop_nulls(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            Value::Object(map.into_iter().filter(|(_, v)| !v.is_null()).collect())
        }
        other => other,
    }
}

fn facts(live: &ha::Snapshot, keep: impl Fn(&ha::SnapshotEntity) -> bool) -> Vec<EntityFact> {
    live.entities
        .values()
        .filter(|e| keep(e))
        .map(|e| EntityFact {
            entity_id: e.entity_id.clone(),
            device_class: e.device_class.clone(),
            members: e.members.clone(),
            device_id: e.device_id.clone(),
        })
        .collect()
}

/// The `run_checks` tool: the same evaluation, remembered for the build loop.
pub struct ToolRunner {
    pub engine: Arc<ChecksEngine>,
    pub short_output: bool,
    pub repeat_warning: bool,
    pub headless_plan: bool,
}

#[async_trait]
impl CheckRunner for ToolRunner {
    async fn plan_problems(&self, manifest: &Value) -> Vec<String> {
        self.engine.plan_problems(manifest).await
    }

    async fn plan_entity_problems(&self, entities: &[PlanEntity]) -> Vec<String> {
        if self.headless_plan {
            self.engine.plan_entity_problems(entities).await
        } else {
            Vec::new()
        }
    }

    async fn run(&self, workspace: Arc<dyn Dir>) -> Result<CheckOutcome, String> {
        let evaluation = self
            .engine
            .evaluate(workspace)
            .await
            .map_err(|e| e.to_string())?;
        let notices = self.engine.observe(&evaluation);
        let mut output = evaluation.text_with(self.short_output);
        if self.repeat_warning {
            self.engine
                .pending_hints
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend(notices.iter().cloned());
            for notice in notices {
                output.push('\n');
                output.push_str(&notice.sentence());
            }
        }
        let outcome = CheckOutcome {
            passed: evaluation.passed(),
            output,
        };
        *self
            .engine
            .last
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(evaluation));
        Ok(outcome)
    }
}

#[cfg(test)]
mod repeat_tests {
    use super::*;

    fn failure(line: &str) -> Evaluation {
        Evaluation {
            app_json: None,
            report: Report {
                results: vec![CheckResult {
                    id: "js",
                    status: Status::Fail,
                    diagnostics: vec![Diagnostic {
                        path: "app.js".into(),
                        line: Some(1),
                        column: Some(1),
                        rule: "syntax".into(),
                        message: line.into(),
                    }],
                }],
            },
        }
    }

    #[test]
    fn the_streak_needs_the_same_check_and_first_line_three_times() {
        let mut tracker = RepeatTracker::default();
        assert!(tracker.observe(&failure("one")).is_empty());
        assert!(tracker.observe(&failure("one")).is_empty());
        assert_eq!(
            tracker.observe(&failure("one"))[0].sentence(),
            "`js` failed the same way 3 times. Try a different approach."
        );
        assert!(tracker.observe(&failure("one")).is_empty());
        assert!(tracker.observe(&failure("different")).is_empty());
        assert!(tracker.observe(&failure("different")).is_empty());
        assert_eq!(tracker.observe(&failure("different")).len(), 1);
        tracker.observe(&Evaluation {
            app_json: None,
            report: Report { results: vec![] },
        });
        assert!(tracker.observe(&failure("different")).is_empty());
    }
}
