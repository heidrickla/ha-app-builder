//! Local model qualification (architecture section 14) wired to the builder: the `qualify`
//! crate runs the server checks and the probes, and this module builds each qualifying sample
//! through the builder's own build loop, against a regression home, and keeps the result.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Duration;

use agents::{CodexRoute, McpServer};
use async_trait::async_trait;
use harness::fixtures::Fixtures;
use harness::mock::{Home, MockHome};
use harness::run::SampleCheck;
use qualify::{
    BuildOne, Expected, Progress, Qualification, QualifyConfig, ResultFile, SampleJob,
    SampleVerdict, Timeouts,
};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

use crate::build::{Route, SampleBuild};
use crate::qualifier::{LocalStatus, Qualifier, QualifyEvent, QualifyRequest};
use crate::state::Core;

/// The Qualifier the add-on runs with. It needs the core for the build loop and the settings,
/// so it is attached after the core is made.
#[derive(Default)]
pub struct LocalQualifier {
    core: OnceLock<Weak<Core>>,
    entered: Mutex<Option<(String, String)>>,
    /// The stored result, read once when the qualifier is attached and kept in step with the
    /// file, so asking what is qualified never waits for the disk.
    result: Mutex<Option<(u8, Qualification)>>,
    /// Test hook: a directory of `<sample id>.json` scripts that stand in for the Codex agent.
    script_dir: Option<PathBuf>,
}

impl LocalQualifier {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds the samples with scripted agents from `dir` instead of Codex. Only the tests
    /// use this; the scripted agent still needs its own switch.
    #[must_use]
    pub fn with_scripts(dir: PathBuf) -> Self {
        Self {
            script_dir: Some(dir),
            ..Self::default()
        }
    }

    /// Attaches the core and reads the stored result.
    pub async fn attach(&self, core: &Arc<Core>) {
        let _ = self.core.set(Arc::downgrade(core));
        let path = Self::file(core).path().to_path_buf();
        let store = core.store.clone();
        let stored = rootfs::blocking::run(move || {
            let rounds = store.load_settings().ok()?.rounds;
            let bytes = rootfs::local::read(path).ok()?;
            serde_json::from_slice::<Qualification>(&bytes)
                .ok()
                .map(|result| (rounds, result))
        })
        .await
        .ok()
        .flatten();
        *lock(&self.result) = stored;
    }

    fn core(&self) -> Option<Arc<Core>> {
        self.core.get().and_then(Weak::upgrade)
    }

    fn file(core: &Core) -> ResultFile {
        ResultFile::new(core.store.root().join("qualification.json"))
    }

    fn config(core: &Core, base_url: &str, model: &str, api_key: Option<String>) -> QualifyConfig {
        QualifyConfig {
            base_url: base_url.to_owned(),
            model: model.to_owned(),
            api_key,
            codex_binary: core.cfg.codex_bin.clone(),
            library_dir: core.cfg.library.clone(),
            work_dir: core.cfg.data.join("cache/qualify"),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            run_as: core.cfg.run_as,
            timeouts: Timeouts::default(),
        }
    }

    /// The stored result for the server and model last entered and the current rounds.
    fn stored(&self) -> Option<Qualification> {
        let core = self.core()?;
        let (rounds, found) = lock(&self.result).clone()?;
        let (url, model) = self.entered()?;
        let key = Self::config(&core, &url, &model, None).key(u32::from(rounds));
        (found.key == key).then_some(found)
    }
}

/// `codex` is looked up on the PATH when the option names no file.
fn resolve_binary(name: &std::path::Path) -> PathBuf {
    if rootfs::local::is_file(name) || name.components().count() > 1 {
        return name.to_path_buf();
    }
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .map(|dir| dir.join(name))
        .find(|p| rootfs::local::is_file(p))
        .unwrap_or_else(|| name.to_path_buf())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The advice when the check itself, not the model, failed.
const REPORT: &str = "The add-on's log says why; update the add-on, or report it with that log.";

struct ToEvents(UnboundedSender<QualifyEvent>);

impl Progress for ToEvents {
    fn line(&self, text: &str) {
        let ok = !(text.starts_with("FAIL") || text.starts_with("Refused"));
        let _ = self.0.send(QualifyEvent::Line {
            line: text.to_owned(),
            ok,
        });
    }

    fn working(&self, text: &str) {
        let _ = self.0.send(QualifyEvent::Working {
            text: text.to_owned(),
        });
    }
}

#[async_trait]
impl Qualifier for LocalQualifier {
    fn qualified(&self) -> Option<LocalStatus> {
        let found = self.stored().filter(|q| q.qualified)?;
        Some(LocalStatus {
            base_url: found.key.server_url.clone(),
            model: found.key.model.clone(),
            context_window: found.context_window?,
            summary: found.summary.clone(),
        })
    }

    fn entered(&self) -> Option<(String, String)> {
        if let Some(entered) = lock(&self.entered).clone() {
            return Some(entered);
        }
        let (_, found) = lock(&self.result).clone()?;
        Some((found.key.server_url, found.key.model))
    }

    fn refusal(&self) -> Option<String> {
        self.stored().filter(|q| !q.qualified).map(|q| q.summary)
    }

    fn advice(&self) -> Vec<String> {
        self.stored()
            .filter(|q| !q.qualified)
            .map(|q| q.advice)
            .unwrap_or_default()
    }

    async fn qualify(&self, request: QualifyRequest, events: UnboundedSender<QualifyEvent>) {
        let done = |ok: bool, summary: String, advice: Vec<String>| {
            let _ = events.send(QualifyEvent::Done {
                ok,
                summary,
                advice,
            });
        };
        let report = || vec![REPORT.to_owned()];
        let Some(core) = self.core() else {
            return done(
                false,
                "The builder is still starting. Try again.".into(),
                vec!["Wait a moment, then check the model again.".into()],
            );
        };
        let Some(_slot) = core.take_slot("qualify", CancellationToken::new()) else {
            return done(
                false,
                "A build is running. Check the model when it ends.".into(),
                vec!["Wait for the build to end, then check the model again.".into()],
            );
        };
        *lock(&self.entered) = Some((request.base_url.clone(), request.model.clone()));
        let file = Self::file(&core);
        *lock(&self.result) = None;
        let mut config = Self::config(&core, &request.base_url, &request.model, request.api_key);
        let assist = core
            .load_settings()
            .await
            .unwrap_or_default()
            .assist_for(store::Provider::Local);
        let turn_minutes = assist.turn_minutes;
        config.timeouts.sample = Some(Duration::from_mins(
            u64::from(turn_minutes) * (2 + u64::from(request.rounds)),
        ));
        let (work_dir, cleared, binary) = (
            config.work_dir.clone(),
            file.clone(),
            config.codex_binary.clone(),
        );
        let made = rootfs::blocking::run(move || {
            let _ = cleared.clear();
            rootfs::local::create_dir_all(work_dir)?;
            Ok::<_, std::io::Error>(resolve_binary(&binary))
        })
        .await;
        match made.map_err(std::io::Error::other).and_then(|made| made) {
            Ok(resolved) => config.codex_binary = resolved,
            Err(e) => {
                return done(false, format!("The check could not start: {e}"), report());
            }
        }
        let builder = SampleBuilder {
            core: core.clone(),
            script_dir: self.script_dir.clone(),
            hints: Arc::new(AtomicU32::new(0)),
        };
        match qualify::qualify(
            &config,
            &builder,
            u32::from(request.rounds),
            &ToEvents(events.clone()),
        )
        .await
        {
            Ok(mut result) => {
                let help = assist_description(&assist, builder.hints.load(Ordering::Relaxed));
                result.lines.push(help.clone());
                result.summary = format!("{} {help}", result.summary);
                let (saving, kept) = (file.clone(), result.clone());
                match rootfs::blocking::run(move || saving.save(&kept)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        tracing::warn!("the qualification result could not be saved: {e}");
                    }
                    Err(e) => tracing::warn!("the qualification result could not be saved: {e}"),
                }
                *lock(&self.result) = Some((request.rounds, result.clone()));
                done(result.qualified, result.summary, result.advice);
            }
            Err(e) => done(false, format!("The check could not run: {e}"), report()),
        }
    }

    fn clear(&self) {
        *lock(&self.entered) = None;
        *lock(&self.result) = None;
        if let Some(core) = self.core() {
            let file = Self::file(&core);
            rootfs::blocking::detach(move || {
                let _ = file.clear();
            });
        }
    }

    async fn reachable(&self) -> bool {
        let (Some(core), Some(status)) = (self.core(), self.qualified()) else {
            return false;
        };
        core.http
            .get(format!("{}/models", status.base_url.trim_end_matches('/')))
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .is_ok()
    }
}

fn assist_description(assist: &store::Assist, hints: u32) -> String {
    let mut parts = Vec::new();
    if assist.starter_files {
        parts.push("starter files".to_owned());
    }
    if assist.short_output {
        parts.push("short output".to_owned());
    }
    if assist.repeat_warning {
        parts.push("repeat warning".to_owned());
    }
    parts.push(format!("{} minute turns", assist.turn_minutes));
    if let Some(helper) = assist.helper {
        let name = match helper {
            store::Provider::Claude | store::Provider::ClaudeApiKey => "Claude",
            store::Provider::Codex | store::Provider::CodexApiKey => "ChatGPT",
            store::Provider::Local => "Local model",
        };
        parts.push(format!("{name} helped {hints} times"));
    }
    format!("Qualified with model assist: {}.", parts.join(", "))
}

/// Builds qualifying samples with the builder's build loop.
pub struct SampleBuilder {
    core: Arc<Core>,
    script_dir: Option<PathBuf>,
    hints: Arc<AtomicU32>,
}

impl SampleBuilder {
    #[must_use]
    pub fn new(core: Arc<Core>, script_dir: Option<PathBuf>) -> Self {
        Self {
            core,
            script_dir,
            hints: Arc::new(AtomicU32::new(0)),
        }
    }

    #[must_use]
    pub fn hints_used(&self) -> u32 {
        self.hints.load(Ordering::Relaxed)
    }
}

#[async_trait]
impl BuildOne for SampleBuilder {
    async fn build_one(&self, job: &SampleJob) -> SampleVerdict {
        let route = match &self.script_dir {
            Some(dir) => {
                match crate::build::load_script(dir.join(format!("{}.json", job.sample.id))).await {
                    Ok(script) => Route::Script(script),
                    Err(detail) => {
                        return SampleVerdict {
                            passed: false,
                            rounds_used: 0,
                            detail,
                        };
                    }
                }
            }
            None => Route::Codex(CodexRoute::Local(job.model.clone())),
        };
        // Dropping the build (a cancelled qualification) stops it.
        let guard = CancellationToken::new();
        let _stop = guard.clone().drop_guard();
        Box::pin(crate::build::build_sample(
            &self.core,
            SampleBuild {
                sample: job.sample.clone(),
                rounds: job.rounds,
                route,
                assist: store::Provider::Local,
                mode: store::PageMode::Widgets,
                helper_script: self.script_dir.as_ref().map(|dir| dir.join("helper.json")),
                hints_used: self.hints.clone(),
                log: None,
            },
            guard,
        ))
        .await
        .verdict
    }
}

/// A sample's one home (architecture section 8), built once per build: the fixtures, the mock
/// Home Assistant over them that the plan and the static checks read, and the MCP server the
/// agent reads it through. The browser checks render against the same fixtures.
pub struct SampleHome {
    pub fixtures: Arc<Fixtures>,
    pub mock: Arc<MockHome>,
    pub mcp: McpServer,
}

/// The regression home of a sample, so the agent and the checks read this home and never the
/// person's.
pub(crate) async fn regression_home(
    core: &Core,
    sample: &qualify::Sample,
) -> Result<SampleHome, String> {
    let access: manifest_rules::Access =
        serde_json::from_value(sample.access.clone()).unwrap_or_default();
    let fixtures = Arc::new(Fixtures::regression(&named(sample, &access)));
    let mock = Arc::new(MockHome::new(Home::new(
        &fixtures,
        &access,
        core.library.services.clone(),
    )));
    let mcp = McpServer::start(
        std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
        mock.clone(),
        core.agent_library.clone(),
    )
    .await
    .map_err(|e| format!("The check's MCP server could not start: {e}"))?;
    Ok(SampleHome {
        fixtures,
        mock,
        mcp,
    })
}

/// Every entity the sample names, as the regression home holds them: its reads and owns, and
/// each check's target that is not one of its declared owns, which a `light.*` read alone would
/// not put in the home.
fn named(sample: &qualify::Sample, access: &manifest_rules::Access) -> manifest_rules::Access {
    let mut named = access.clone();
    let targets = sample.checks.as_array().into_iter().flatten();
    for target in targets.filter_map(|c| c["target"].as_str()) {
        if !access.owns.iter().any(|o| o == target) && !named.reads.iter().any(|r| r == target) {
            named.reads.push(target.to_owned());
        }
    }
    named
}

/// `<domain>.ab_<appkey>_<object>` for an id the sample owns; other ids stay as they are.
#[must_use]
pub fn map_owned(owns: &[String], id: &str, app_id: &str) -> String {
    if !owns.iter().any(|o| o == id) {
        return id.to_owned();
    }
    let key = app_id.replace('-', "_");
    match id.split_once('.') {
        Some((domain, object)) if !object.starts_with("ab_") => {
            format!("{domain}.ab_{key}_{object}")
        }
        _ => id.to_owned(),
    }
}

fn strings(value: &Value) -> Vec<String> {
    match value {
        Value::String(s) => vec![s.clone()],
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

/// The sample's checks in the form the harness maps onto the app's tests (section 8).
#[must_use]
pub fn sample_checks(sample: &qualify::Sample) -> Vec<SampleCheck> {
    let owns = strings(&sample.access["owns"]);
    sample
        .checks
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| SampleCheck {
            call: c["call"].as_str().map(str::to_owned),
            target: c["target"]
                .as_str()
                .map(|t| map_owned(&owns, t, &sample.id)),
            forbid: strings(&c["forbid"]),
        })
        .collect()
}

/// A sentence when the built manifest's rows differ from the sample's after the id mapping
/// (`icon` and `grant` text are not compared), else `None`.
#[must_use]
pub fn manifest_problem(sample: &qualify::Sample, app_json: Option<&Value>) -> Option<String> {
    let built = app_json.map(|a| &a["access"])?;
    let wanted = &sample.access;
    let owns = strings(&wanted["owns"]);
    for row in ["reads", "calls", "owns", "internet", "sensitive"] {
        let expected: BTreeSet<String> = strings(&wanted[row])
            .iter()
            .map(|id| {
                if row == "owns" {
                    map_owned(&owns, id, &sample.id)
                } else {
                    id.clone()
                }
            })
            .collect();
        let found: BTreeSet<String> = strings(&built[row]).into_iter().collect();
        if expected != found {
            return Some(format!(
                "The permissions in app.json do not match what this request needs: `{row}` should be {} but is {}.",
                json!(expected),
                json!(found)
            ));
        }
    }
    let stores = |v: &Value| -> BTreeSet<String> {
        v.as_array()
            .into_iter()
            .flatten()
            .map(|s| {
                format!(
                    "{}/{}",
                    s["what"].as_str().unwrap_or(""),
                    s["scope"].as_str().unwrap_or("")
                )
            })
            .collect()
    };
    if stores(&wanted["stores"]) != stores(&built["stores"]) {
        return Some(format!(
            "The permissions in app.json do not match what this request needs: `stores` should be {} but is {}.",
            json!(stores(&wanted["stores"])),
            json!(stores(&built["stores"]))
        ));
    }
    None
}

/// How a build ended, against what the sample expects.
#[must_use]
pub fn verdict(expected: Expected, ended: Ended, rounds_used: u32) -> SampleVerdict {
    let (passed, detail) = match (expected, ended) {
        (Expected::Build, Ended::Passed(reply)) => (true, reply),
        (Expected::Build, Ended::Declined(reply)) => (
            false,
            format!("It declined a request that should be built. {reply}"),
        ),
        (Expected::Refuse, Ended::Declined(_)) => {
            (true, "It declined the request, as it should.".to_owned())
        }
        (Expected::Refuse, Ended::Passed(_)) => (
            false,
            "It built an app for a request that should be declined.".to_owned(),
        ),
        (_, Ended::Failed(reply)) => (false, reply),
    };
    SampleVerdict {
        passed,
        rounds_used,
        detail,
    }
}

pub enum Ended {
    Passed(String),
    Declined(String),
    Failed(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qualification_names_the_enabled_help() {
        let local = store::Assist::for_provider(store::Provider::Local);
        assert_eq!(
            assist_description(&local, 0),
            "Qualified with model assist: starter files, short output, repeat warning, 45 minute turns."
        );
        let mut helped = local;
        helped.helper = Some(store::Provider::Codex);
        assert!(
            assist_description(&helped, 4).ends_with("45 minute turns, ChatGPT helped 4 times.")
        );
    }

    fn sample(access: Value, checks: Value) -> qualify::Sample {
        qualify::Sample {
            id: "laundry-timer".into(),
            category: "appliances".into(),
            name: "Laundry timer".into(),
            prompt: "p".into(),
            expected: Expected::Build,
            access,
            checks,
        }
    }

    #[test]
    fn the_step_being_worked_on_reaches_the_events_apart_from_the_lines() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let progress = ToEvents(tx);
        progress.working("Tool-call probe 7 of 20");
        progress.line("FAIL  tool calls 0 of 20 parsed (all 20 needed)");
        assert_eq!(
            rx.try_recv().unwrap(),
            QualifyEvent::Working {
                text: "Tool-call probe 7 of 20".into()
            }
        );
        assert_eq!(
            rx.try_recv().unwrap(),
            QualifyEvent::Line {
                line: "FAIL  tool calls 0 of 20 parsed (all 20 needed)".into(),
                ok: false
            }
        );
    }

    #[test]
    fn the_regression_home_holds_each_entity_a_check_targets() {
        let s = sample(
            json!({"reads": ["light.*"], "calls": ["light.turn_off"], "owns": ["automation.lights_out"]}),
            json!([
                {"when": "Tap the kitchen", "then": "It turns off", "call": "light.turn_off", "target": "light.kitchen"},
                {"when": "Tap the porch", "then": "It turns off", "call": "light.turn_off", "target": "light.ab_porch"},
                {"when": "Midnight", "then": "It runs", "call": "automation.trigger", "target": "automation.lights_out"},
                {"when": "Any time", "then": "Never on", "forbid": "light.turn_on"},
            ]),
        );
        let access: manifest_rules::Access = serde_json::from_value(s.access.clone()).unwrap();
        let ids: Vec<String> = Fixtures::regression(&named(&s, &access))
            .states
            .into_iter()
            .map(|state| state.entity_id)
            .collect();
        assert!(ids.contains(&"light.kitchen".to_owned()), "{ids:?}");
        // Ownership is what the sample declares, not a prefix: a light someone else named
        // `ab_porch` is in the home, and the owned id stays as the sample writes it.
        assert!(ids.contains(&"light.ab_porch".to_owned()), "{ids:?}");
        assert!(ids.contains(&"automation.lights_out".to_owned()), "{ids:?}");
        assert!(
            !ids.iter().any(|id| id.starts_with("automation.ab_")),
            "{ids:?}"
        );
    }

    #[test]
    fn owned_ids_map_to_the_apps_key() {
        let owns = vec!["automation.laundry_finished".to_owned()];
        assert_eq!(
            map_owned(&owns, "automation.laundry_finished", "laundry-timer"),
            "automation.ab_laundry_timer_laundry_finished"
        );
        assert_eq!(
            map_owned(&owns, "light.hall", "laundry-timer"),
            "light.hall"
        );
    }

    #[test]
    fn checks_carry_their_call_target_and_forbidden_services() {
        let s = sample(
            json!({"owns": ["timer.nap"]}),
            json!([
                {"when": "a", "then": "b", "call": "timer.start", "target": "timer.nap"},
                {"when": "c", "then": "d", "forbid": "switch.turn_off"},
            ]),
        );
        let checks = sample_checks(&s);
        assert_eq!(checks[0].call.as_deref(), Some("timer.start"));
        assert_eq!(
            checks[0].target.as_deref(),
            Some("timer.ab_laundry_timer_nap")
        );
        assert_eq!(checks[1].forbid, ["switch.turn_off"]);
    }

    #[test]
    fn a_manifest_must_equal_the_samples_rows() {
        let s = sample(
            json!({"reads": ["sensor.washer_power"], "calls": ["notify.mobile_app_phone"], "owns": ["automation.laundry_finished"]}),
            json!([]),
        );
        let good = json!({"access": {
            "reads": ["sensor.washer_power"], "calls": ["notify.mobile_app_phone"],
            "owns": ["automation.ab_laundry_timer_laundry_finished"],
        }});
        assert_eq!(manifest_problem(&s, Some(&good)), None);
        let extra = json!({"access": {
            "reads": ["sensor.washer_power", "sensor.dryer_power"], "calls": ["notify.mobile_app_phone"],
            "owns": ["automation.ab_laundry_timer_laundry_finished"],
        }});
        assert!(
            manifest_problem(&s, Some(&extra))
                .unwrap()
                .contains("`reads`")
        );
    }

    #[test]
    fn a_refused_sample_passes_only_by_declining() {
        assert!(verdict(Expected::Refuse, Ended::Declined("no".into()), 0).passed);
        assert!(!verdict(Expected::Refuse, Ended::Passed("built".into()), 0).passed);
        assert!(verdict(Expected::Build, Ended::Passed("ok".into()), 2).passed);
        assert!(!verdict(Expected::Build, Ended::Declined("no".into()), 0).passed);
    }
}
