//! The regression runner (architecture section 15, "Regression runs"): every sample of the
//! library built by one provider in widget mode, and the fixed four in written mode too, each
//! through the build loop against its regression home and judged as qualification judges it.
//! One run at a time, in the build slot; the last report is kept in `regression.json`, and
//! each build's events in its run's own folder, `regression/<run>/<sample>[.written].jsonl`, so
//! a failed sample can be read.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use agents::Script;
use qualify::{ResultFile, Sample, SampleVerdict};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use store::{PageMode, Provider};
use tokio_util::sync::CancellationToken;

use crate::build::{self, Route, SampleBuild, SampleOutcome};
use crate::error::{ApiError, ApiResult};
use crate::state::{Core, Slot};
use crate::util::iso_now;

/// The samples also built in written mode (architecture section 13, page modes).
pub const WRITTEN: [&str; 4] = ["hallway-panel", "solar-flow", "room-scenes", "chore-chart"];

const CANCELLED: &str = "The run was cancelled before this sample finished.";
const NO_SCRIPT: &str = "No script was given for this sample in this mode.";

/// What `POST /api/regression` carries.
#[derive(Debug, Deserialize)]
pub struct RunBody {
    /// `claude`, `claude_api_key`, `codex`, `codex_api_key`, `local` or `script`.
    pub provider: String,
    /// The sample ids to build; absent: every sample.
    #[serde(default)]
    pub samples: Option<Vec<String>>,
    /// Whether the fixed four are also built in written mode.
    #[serde(default = "yes")]
    pub written: bool,
    /// The scripted agent's scripts, by `<sample id>` for widget mode and
    /// `<sample id>.written` for written mode.
    #[serde(default)]
    pub scripts: BTreeMap<String, Value>,
}

const fn yes() -> bool {
    true
}

/// How one sample came out in one mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub sample: String,
    pub category: String,
    pub mode: PageMode,
    /// `None` when the sample was not built: no script for it, or the run was cancelled first.
    pub passed: Option<bool>,
    pub rounds_used: u32,
    pub detail: String,
    pub seconds: u64,
    /// Each round as the build recorded it: `{n, of, failing: [{id, output}], decision}`.
    #[serde(default)]
    pub rounds: Vec<Value>,
    /// `<run>/<key>`, the build's event log in this row's run (`GET /api/regression/logs/{run}/{key}`),
    /// when every event of the build was written.
    #[serde(default)]
    pub log: Option<String>,
    /// Why a built sample's log was not written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Totals {
    pub passed: u32,
    pub failed: u32,
    pub not_run: u32,
}

/// A run's report: every row so far, and when the run ended its totals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// The run's id, which names the folder of its logs.
    #[serde(default)]
    pub run: String,
    pub provider: String,
    pub started: String,
    pub seconds: u64,
    pub cancelled: bool,
    pub rows: Vec<Row>,
    pub totals: Totals,
}

impl Report {
    fn push(&mut self, row: Row) {
        match row.passed {
            Some(true) => self.totals.passed += 1,
            Some(false) => self.totals.failed += 1,
            None => self.totals.not_run += 1,
        }
        self.rows.push(row);
    }
}

/// The run in progress.
struct Running {
    report: Report,
    of: usize,
    current: Option<(String, PageMode)>,
    cancel: CancellationToken,
}

#[derive(Default)]
struct State {
    running: Option<Running>,
    last: Option<Report>,
}

/// The runner's state, held by the core.
#[derive(Default)]
pub struct Regression {
    state: Mutex<State>,
}

impl Regression {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One build of the run: a sample in a mode.
struct Job {
    sample: Sample,
    mode: PageMode,
}

impl Job {
    /// The key of the job's script: the sample id, with `.written` for written mode.
    fn key(&self) -> String {
        match self.mode {
            PageMode::Widgets => self.sample.id.clone(),
            PageMode::Written => format!("{}.written", self.sample.id),
        }
    }

    /// A row for a job that was not built.
    fn not_built(&self, detail: &str) -> Row {
        Row {
            sample: self.sample.id.clone(),
            category: self.sample.category.clone(),
            mode: self.mode,
            passed: None,
            rounds_used: 0,
            detail: detail.to_owned(),
            seconds: 0,
            rounds: Vec::new(),
            log: None,
            log_error: None,
        }
    }
}

/// Who builds the samples: one provider's route, or the scripted agent with a script per job.
enum Agent {
    Provider(Route),
    Script(BTreeMap<String, Script>),
}

impl Agent {
    fn route(&self, job: &Job) -> Option<Route> {
        match self {
            Self::Provider(route) => Some(route.clone()),
            Self::Script(scripts) => scripts.get(&job.key()).cloned().map(Route::Script),
        }
    }
}

fn file(core: &Core) -> ResultFile {
    ResultFile::new(core.store.root().join("regression.json"))
}

/// The folder of the runs' log folders.
fn logs(core: &Core) -> PathBuf {
    core.store.root().join("regression")
}

/// Whether `run` is a run id: 32 lowercase hex digits.
fn valid_run(run: &str) -> bool {
    run.len() == 32 && run.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether `key` names a log: a sample id, with `.written` for written mode.
fn valid_key(key: &str) -> bool {
    let id = key.strip_suffix(".written").unwrap_or(key);
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Removes every run's log folder but `keep`'s, and anything else in the folder: a set goes
/// only once no report names it. Run under the slot of the run that keeps its own.
fn retire_logs(root: &std::path::Path, keep: &[&str]) -> std::io::Result<()> {
    let entries = match rootfs::local::read_dir(root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let path = entry.path();
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| keep.contains(&n))
        {
            continue;
        }
        if entry.kind() == rootfs::Kind::Dir {
            rootfs::local::remove_dir_all(&path)?;
        } else {
            rootfs::local::remove_file(&path)?;
        }
    }
    Ok(())
}

/// The jobs for `samples` in library order: each in widget mode, and the fixed four also in
/// written mode when `written` is set.
fn jobs(samples: Vec<Sample>, written: bool) -> Vec<Job> {
    let mut out = Vec::new();
    for sample in samples {
        let also_written = written && WRITTEN.contains(&sample.id.as_str());
        out.push(Job {
            sample: sample.clone(),
            mode: PageMode::Widgets,
        });
        if also_written {
            out.push(Job {
                sample,
                mode: PageMode::Written,
            });
        }
    }
    out
}

/// Starts a run: `{of}`, the number of builds it holds.
///
/// # Errors
/// The provider is unknown or not ready, the scripted agent is off or a script is not one, a
/// sample id is unknown, the library cannot be read, or a build or run holds the slot.
pub async fn start(core: &Arc<Core>, body: RunBody) -> ApiResult<Value> {
    let settings = core.load_settings().await?;
    let provider_name = body.provider.clone();
    let (agent, assist) = if body.provider == "script" {
        build::script_allowed(&settings)?;
        let scripts = body
            .scripts
            .into_iter()
            .map(|(key, value)| Ok((key, build::parse_script(value)?)))
            .collect::<ApiResult<_>>()?;
        (
            Agent::Script(scripts),
            settings.provider.unwrap_or(Provider::Claude),
        )
    } else {
        let provider: Provider = serde_json::from_value(json!(body.provider)).map_err(|_| {
            ApiError::bad_request(
                "invalid_provider",
                "The provider is claude, claude_api_key, codex, codex_api_key, local or script.",
            )
        })?;
        (
            Agent::Provider(build::provider_route(core, provider).await?),
            provider,
        )
    };
    let library = core.cfg.library.clone();
    let all = rootfs::blocking::run(move || qualify::load_all(&library))
        .await
        .map_err(|e| ApiError::internal(format!("The builder's worker stopped: {e}")))?
        .map_err(|e| ApiError::internal(format!("The sample library could not be read: {e}")))?;
    let samples = match body.samples {
        None => all,
        Some(ids) => {
            if let Some(unknown) = ids.iter().find(|id| !all.iter().any(|s| &s.id == *id)) {
                return Err(ApiError::bad_request(
                    "unknown_sample",
                    format!("The library has no sample `{unknown}`."),
                ));
            }
            all.into_iter().filter(|s| ids.contains(&s.id)).collect()
        }
    };
    let jobs = jobs(samples, body.written);
    let cancel = CancellationToken::new();
    let slot = core
        .take_slot("regression", cancel.clone())
        .ok_or_else(|| {
            ApiError::conflict(
                "build_running",
                "A build is running. Start the regression run when it ends.",
            )
        })?;
    let of = jobs.len();
    let id = uuid::Uuid::new_v4().simple().to_string();
    core.regression.state().running = Some(Running {
        report: Report {
            run: id.clone(),
            provider: provider_name,
            started: iso_now(),
            seconds: 0,
            cancelled: false,
            rows: Vec::new(),
            totals: Totals::default(),
        },
        of,
        current: None,
        cancel: cancel.clone(),
    });
    let run = Run {
        core: core.clone(),
        id,
        agent,
        assist,
        rounds: u32::from(settings.rounds),
        cancel,
    };
    tokio::spawn(async move { Box::pin(run.run(jobs, slot)).await });
    Ok(json!({"of": of}))
}

/// Stops the run in progress; the sample being built stops too.
///
/// # Errors
/// No run is in progress.
pub fn cancel(core: &Core) -> ApiResult<()> {
    match &core.regression.state().running {
        Some(running) => {
            running.cancel.cancel();
            Ok(())
        }
        None => Err(ApiError::not_found(
            "regression_not_running",
            "No regression run is in progress.",
        )),
    }
}

/// `{running, last}`: the run in progress (`{provider, started, of, done, current, rows}`, or
/// null) and the last finished run's report (or null), read from its file after a restart.
pub async fn status(core: &Arc<Core>) -> Value {
    let (running, last) = {
        let state = core.regression.state();
        let running = state.running.as_ref().map(|r| {
            json!({
                "provider": r.report.provider,
                "started": r.report.started,
                "of": r.of,
                "done": r.report.rows.len(),
                "current": r.current.as_ref().map(|(sample, mode)| json!({"sample": sample, "mode": mode})),
                "rows": r.report.rows,
            })
        });
        (running, state.last.clone())
    };
    let last = if last.is_some() {
        last
    } else {
        stored(core).await
    };
    json!({"running": running, "last": last})
}

/// The events of one build of run `run`, as `{event, data}` lines: the last run's or the one in
/// progress, whose reports name them.
///
/// # Errors
/// No report names this log, or it cannot be read.
pub async fn log(core: &Core, run: &str, key: &str) -> ApiResult<Value> {
    let missing = || {
        ApiError::not_found(
            "regression_log_missing",
            "No build of the last regression run has this log.",
        )
    };
    if !valid_run(run) || !valid_key(key) {
        return Err(missing());
    }
    let path = logs(core).join(run).join(format!("{key}.jsonl"));
    let text = match rootfs::blocking::run(move || rootfs::local::read_to_string(path))
        .await
        .map_err(|e| ApiError::internal(format!("The builder's worker stopped: {e}")))?
    {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(missing()),
        Err(e) => {
            return Err(ApiError::internal(format!(
                "The log could not be read: {e}"
            )));
        }
    };
    let events = text
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<Vec<Value>, _>>()
        .map_err(|e| ApiError::internal(format!("The log is damaged: {e}")))?;
    Ok(json!({"run": run, "key": key, "events": events}))
}

/// The report in the file, kept in memory once read.
async fn stored(core: &Core) -> Option<Report> {
    let path = file(core).path().to_path_buf();
    let report = rootfs::blocking::run(move || {
        serde_json::from_slice::<Report>(&rootfs::local::read(path).ok()?).ok()
    })
    .await
    .ok()
    .flatten()?;
    Some(core.regression.state().last.get_or_insert(report).clone())
}

struct Run {
    core: Arc<Core>,
    /// The run's id: its report's `run` and its log folder's name.
    id: String,
    agent: Agent,
    /// Whose model-assist profile the builds use.
    assist: Provider,
    rounds: u32,
    cancel: CancellationToken,
}

impl Run {
    async fn run(self, jobs: Vec<Job>, slot: Slot) {
        let started = Instant::now();
        // The last report's logs stay while this run writes its own: a report is only ever read
        // with its own run's logs.
        let last = stored(&self.core).await.map(|r| r.run);
        self.logs(last.as_deref(), true).await;
        for job in jobs {
            let row = self.build(&job).await;
            if let Some(running) = &mut self.core.regression.state().running {
                running.report.push(row);
            }
        }
        let report = {
            let mut state = self.core.regression.state();
            let Some(running) = state.running.as_mut() else {
                return;
            };
            running.current = None;
            running.report.seconds = started.elapsed().as_secs();
            running.report.cancelled = self.cancel.is_cancelled();
            running.report.clone()
        };
        let (saving, kept) = (file(&self.core), report.clone());
        match rootfs::blocking::run(move || saving.save(&kept)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!("the regression report could not be saved: {e}"),
            Err(e) => tracing::warn!("the regression report could not be saved: {e}"),
        }
        {
            let mut state = self.core.regression.state();
            state.running = None;
            state.last = Some(report);
        }
        // No report names the last run's logs now. Freed after this, the slot keeps the next
        // run from starting before they are gone.
        self.logs(None, false).await;
        drop(slot);
    }

    /// Removes every log folder but this run's and `keep`'s, and makes this run's when `make`
    /// is set. A failure costs only the logs: each row says it has none, and why.
    async fn logs(&self, keep: Option<&str>, make: bool) {
        let root = logs(&self.core);
        let mine = root.join(&self.id);
        let keep: Vec<String> = [Some(self.id.as_str()), keep]
            .into_iter()
            .flatten()
            .map(str::to_owned)
            .collect();
        let work = move || {
            let keep: Vec<&str> = keep.iter().map(String::as_str).collect();
            retire_logs(&root, &keep)?;
            if make {
                rootfs::local::create_dir_all(&mine)?;
            }
            Ok::<_, std::io::Error>(())
        };
        match rootfs::blocking::run(work).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!("the regression logs could not be kept in order: {e}"),
            Err(e) => tracing::warn!("the regression logs could not be kept in order: {e}"),
        }
    }

    async fn build(&self, job: &Job) -> Row {
        if self.cancel.is_cancelled() {
            return job.not_built(CANCELLED);
        }
        let Some(route) = self.agent.route(job) else {
            return job.not_built(NO_SCRIPT);
        };
        let key = job.key();
        if let Some(running) = &mut self.core.regression.state().running {
            running.current = Some((job.sample.id.clone(), job.mode));
        }
        let started = Instant::now();
        let SampleOutcome {
            verdict:
                SampleVerdict {
                    passed,
                    rounds_used,
                    detail,
                },
            cancelled,
            rounds,
            written,
        } = Box::pin(build::build_sample(
            &self.core,
            SampleBuild {
                sample: job.sample.clone(),
                rounds: self.rounds,
                route,
                assist: self.assist,
                mode: job.mode,
                helper_script: None,
                hints_used: Arc::default(),
                log: Some(logs(&self.core).join(&self.id).join(format!("{key}.jsonl"))),
            },
            self.cancel.child_token(),
        ))
        .await;
        // The row says what the build's `done` event says.
        Row {
            sample: job.sample.id.clone(),
            category: job.sample.category.clone(),
            mode: job.mode,
            passed: (!cancelled).then_some(passed),
            rounds_used,
            detail: if cancelled {
                CANCELLED.to_owned()
            } else {
                detail
            },
            seconds: started.elapsed().as_secs(),
            rounds,
            log: written.is_ok().then(|| format!("{}/{key}", self.id)),
            log_error: written.err(),
        }
    }
}
