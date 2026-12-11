//! The build loop of architecture section 13: read-back, base checkout, plan turn, the
//! person's confirmation, build turns with checks after each, then a committed version or a
//! kept draft. One build runs at a time; its events are kept so a reload can replay them.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use agents::{
    AgentEvent, AgentSession, AppInfo, ClaudeConfig, ClaudeSession, CodexRoute, McpServer, Phase,
    PlanProposal, RunContext, RunSpec, Script, ScriptSession, Shared, Tools, TurnEnd, TurnStatus,
    script_enabled, write_mcp_config,
};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use store::{Bundle, PageMode, Provider, Rev, Settings, Store, VersionInfo};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::accounting::{CostRule, Counts, Totals, cap_reached};
use crate::auth::Identity;
use crate::checks_engine::{
    ChecksEngine, Evaluation, RepeatNotice, ToolRunner, output_of, status_word,
};
use crate::config::ApiKey;
use crate::error::{Action, ApiError, ApiResult};
use crate::events::EventLog;
use crate::ownership::Ownership;
use crate::plan;
use crate::providers;
use crate::readback::{ReadbackOutcome, read_back_owned};
use crate::skills;
use crate::state::{ActiveBuild, ConfirmedPlan, Core, PlanWait, blocking};
use crate::util::{epoch_now, iso_now, month_now, slug, title_of};
use crate::workspace::Workspace;

const PLAN_WAIT: Duration = Duration::from_hours(24);
const HELPER_INSTRUCTIONS: &str = "You are a read-only helper for an App Builder run. Read the failing check and the workspace. Give one concrete hint of at most 120 words. Do not write files or propose a plan.";

const TERMINAL: [&str; 4] = ["passed", "failed", "declined", "cancelled"];

// The builder's atomic replacement unlinks the previous file. Keep it out of the
// guarded read, which requires the opened inode to still have exactly one name.
static META_IO: Mutex<()> = Mutex::new(());

/// What the thread of an app needs to know about one build, kept in `meta.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Meta {
    pub build_id: String,
    pub app_id: String,
    pub request: String,
    /// The name of the agent as the person sees it.
    pub provider: String,
    pub state: String,
    /// Seconds since the epoch.
    pub started: f64,
    pub seconds: u64,
    pub version: Option<u32>,
    pub new_app: bool,
    /// The page mode the build runs in; builds recorded before page modes read as widgets.
    #[serde(default)]
    pub mode: PageMode,
    #[serde(default)]
    pub sample: Option<String>,
    pub user: String,
    /// The Home Assistant id of the person who started the build; builds recorded before this
    /// field read as nobody's, so only an admin may act on them.
    #[serde(default)]
    pub user_id: String,
    pub rounds: u32,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub cost: Option<f64>,
    pub currency: Option<String>,
}

impl Meta {
    #[must_use]
    pub fn finished(&self) -> bool {
        TERMINAL.contains(&self.state.as_str())
    }
}

fn dir_of(core: &Core, build_id: &str) -> PathBuf {
    core.builds_dir().join(build_id)
}

fn write_meta(dir: &Path, meta: &Meta) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(meta)?;
    let _guard = lock(&META_IO);
    rootfs::local::create_dir_all(dir)?;
    rootfs::local::write(dir.join("meta.json"), bytes)
}

fn save_meta(core: &Core, meta: &Meta) {
    if let Err(e) = write_meta(&dir_of(core, &meta.build_id), meta) {
        tracing::warn!("a build record could not be saved: {e}");
    }
}

/// [`save_meta`] for async code.
async fn save_meta_off(core: &Core, meta: &Meta) {
    let (dir, meta) = (dir_of(core, &meta.build_id), meta.clone());
    let saved = rootfs::blocking::run(move || write_meta(&dir, &meta)).await;
    if let Ok(Err(e)) = saved {
        tracing::warn!("a build record could not be saved: {e}");
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The record of a build, or `None` when it has none or it cannot be read; see [`read_meta`].
#[must_use]
pub fn load_meta(core: &Core, build_id: &str) -> Option<Meta> {
    load_meta_in(&core.builds_dir(), build_id)
}

fn load_meta_in(builds: &Path, build_id: &str) -> Option<Meta> {
    read_meta_in(builds, build_id).unwrap_or_else(|e| {
        tracing::warn!("{}", e.message);
        None
    })
}

/// The record of a build: `Ok(None)` when no such build is recorded, and an error when the
/// record is there and cannot be read, so a fault never reads as "no such build".
///
/// # Errors
/// The record exists and cannot be read or parsed.
pub fn read_meta(core: &Core, build_id: &str) -> ApiResult<Option<Meta>> {
    read_meta_in(&core.builds_dir(), build_id)
}

fn read_meta_in(builds: &Path, build_id: &str) -> ApiResult<Option<Meta>> {
    if !valid_id(build_id) {
        return Ok(None);
    }
    let unreadable = |why: &dyn std::fmt::Display| {
        ApiError::internal(format!(
            "The builder could not read the record of build {build_id}: {why}"
        ))
    };
    let bytes = {
        let _guard = lock(&META_IO);
        rootfs::local::read(builds.join(build_id).join("meta.json"))
    };
    match bytes {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| unreadable(&e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(unreadable(&e)),
    }
}

/// Whether `who` may read the words of the build `meta` records: its starter and admins.
#[must_use]
pub fn may_read(who: &Identity, meta: &Meta) -> bool {
    who.is_admin || (!meta.user_id.is_empty() && meta.user_id == who.id)
}

/// Lets `who` act on a build: the person who started it, or an admin. A build whose record is
/// missing is refused as "no such build", the same answer for everyone.
///
/// # Errors
/// The build does not exist, or belongs to someone else and the person is not an admin.
pub fn authorize_now(core: &Core, who: &Identity, build_id: &str) -> ApiResult<()> {
    let Some(meta) = read_meta(core, build_id)? else {
        return Err(ApiError::not_found(
            "not_found",
            "The builder has no such build.",
        ));
    };
    if !may_read(who, &meta) {
        return Err(ApiError::forbidden(
            "not_your_build",
            "Only the person who started this build, or an admin, can do that.",
        ));
    }
    Ok(())
}

/// [`authorize_now`] for async code: the build's record is read off the executor.
///
/// # Errors
/// As [`authorize_now`].
pub async fn authorize(core: &Arc<Core>, who: &Identity, build_id: &str) -> ApiResult<()> {
    let (core, who, id) = (core.clone(), who.clone(), build_id.to_owned());
    rootfs::blocking::run(move || authorize_now(&core, &who, &id))
        .await
        .map_err(|e| ApiError::internal(format!("The builder's worker stopped: {e}")))?
}

/// [`try_log_of`] for async code.
///
/// # Errors
/// As [`try_log_of`], or the worker that read the record stopped.
pub async fn log_of_async(core: &Arc<Core>, build_id: &str) -> ApiResult<Option<Arc<EventLog>>> {
    let (core, id) = (core.clone(), build_id.to_owned());
    rootfs::blocking::run(move || try_log_of(&core, &id))
        .await
        .map_err(|e| ApiError::internal(format!("The builder's worker stopped: {e}")))?
}

/// [`plan_of`] for async code.
pub async fn plan_of_async(core: &Arc<Core>, build_id: &str) -> Option<Value> {
    let (core, id) = (core.clone(), build_id.to_owned());
    rootfs::blocking::run(move || plan_of(&core, &id))
        .await
        .ok()
        .flatten()
}

/// Every recorded build, oldest first.
#[must_use]
pub fn all_metas(core: &Core) -> Vec<Meta> {
    all_metas_in(&core.builds_dir())
}

/// [`all_metas`] for the builds directory `dir`.
#[must_use]
pub fn all_metas_in(dir: &Path) -> Vec<Meta> {
    let mut metas: Vec<Meta> = rootfs::local::read_dir(dir)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|e| load_meta_in(dir, &e.file_name().to_string_lossy()))
        .collect();
    metas.sort_by(|a, b| a.started.total_cmp(&b.started));
    metas
}

/// The events of a build, live or replayed from disk.
#[must_use]
pub fn log_of(core: &Core, build_id: &str) -> Option<Arc<EventLog>> {
    try_log_of(core, build_id).unwrap_or_else(|e| {
        tracing::warn!("{}", e.message);
        None
    })
}

/// [`log_of`] that says when the build's record cannot be read, rather than that it is absent.
///
/// # Errors
/// The build's record exists and cannot be read.
pub fn try_log_of(core: &Core, build_id: &str) -> ApiResult<Option<Arc<EventLog>>> {
    if let Some(live) = core.hub.get(build_id) {
        return Ok(Some(live));
    }
    let Some(meta) = read_meta(core, build_id)? else {
        return Ok(None);
    };
    Ok(Some(EventLog::load(
        &dir_of(core, build_id).join("events.jsonl"),
        meta.finished(),
    )))
}

/// The thread of an app as `who` may see it: the builds `who` may act on, with their events.
/// Another person's builds, their requests and events included, are left out.
#[must_use]
pub fn thread(core: &Core, who: &Identity, app_id: &str) -> Vec<Value> {
    all_metas(core)
        .into_iter()
        .filter(|m| m.app_id == app_id && authorize_now(core, who, &m.build_id).is_ok())
        .map(|m| {
            let events: Vec<Value> = log_of(core, &m.build_id)
                .map(|l| {
                    l.all()
                        .into_iter()
                        .map(|(event, data)| json!({"event": event, "data": data}))
                        .collect()
                })
                .unwrap_or_default();
            json!({
                "build_id": m.build_id, "request": m.request, "provider": m.provider,
                "mode": m.mode.as_str(), "version": m.version, "state": m.state, "seconds": m.seconds, "events": events,
            })
        })
        .collect()
}

/// Builds the server stopped in the middle of are settled as cancelled when it starts again.
pub fn settle_interrupted(core: &Core) {
    for mut meta in all_metas(core) {
        if meta.finished() {
            continue;
        }
        let reply = "The build was stopped when the builder restarted. Ask for it again.";
        let line = json!({"event": "done", "data": {"result": "cancelled", "reply": reply}});
        let path = dir_of(core, &meta.build_id).join("events.jsonl");
        let appended = rootfs::local::open_append(path, 0o644)
            .and_then(|mut f| std::io::Write::write_all(&mut f, format!("{line}\n").as_bytes()));
        if let Err(e) = appended {
            tracing::warn!("an interrupted build could not be settled: {e}");
        }
        meta.state = "cancelled".into();
        save_meta(core, &meta);
    }
}

// ---- starting ----

/// What `POST /api/apps` and `POST /api/apps/{id}/builds` carry.
#[derive(Debug, Default, Deserialize)]
pub struct StartBody {
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub sample_id: Option<String>,
    /// `"script"` selects the scripted agent when it is enabled.
    #[serde(default)]
    pub provider: Option<String>,
    /// The scripted agent's script itself, never a path: it carries every file it writes.
    #[serde(default)]
    pub script: Option<Value>,
    /// The page mode, `widgets` or `written`. Absent: widgets for a new app, and for a change
    /// the mode of the version it starts from.
    #[serde(default)]
    pub mode: Option<String>,
}

/// The agent a build runs.
#[derive(Clone)]
pub enum Route {
    Claude { api_key: Option<String> },
    Codex(CodexRoute),
    Script(Script),
}

impl Route {
    /// The provider's name as a build's record shows it.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Claude { .. } => "Claude Code",
            Self::Codex(CodexRoute::Local(_)) => "Local model",
            Self::Codex(_) => "Codex",
            Self::Script(_) => "Scripted agent",
        }
    }

    /// How the route's usage is priced: only the API key routes cost money.
    fn cost_rule(&self) -> CostRule {
        match self {
            Self::Claude { api_key: Some(_) } => CostRule::Reported,
            Self::Codex(CodexRoute::ApiKey(_)) => CostRule::Priced,
            _ => CostRule::None,
        }
    }
}

/// Refused unless the scripted agent's switch is on.
///
/// # Errors
/// The switch is off.
pub fn script_allowed(settings: &Settings) -> ApiResult<()> {
    if script_enabled(settings.allow_script_agent) {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "script_agent_off",
            "The scripted agent is off.",
        ))
    }
}

/// The scripted agent's script from the request.
///
/// # Errors
/// The value is not a script.
pub fn parse_script(value: Value) -> ApiResult<Script> {
    Script::from_value(value).map_err(|e| ApiError::bad_request("script_invalid", e.to_string()))
}

/// The route of a build: the scripted agent when the request asks for it, else the provider in
/// the settings.
async fn route_for(core: &Core, settings: &Settings, body: &StartBody) -> ApiResult<Route> {
    if body.provider.as_deref() == Some("script") {
        script_allowed(settings)?;
        let value = body.script.clone().ok_or_else(|| {
            ApiError::bad_request("script_missing", "The scripted agent needs a script.")
        })?;
        return Ok(Route::Script(parse_script(value)?));
    }
    let Some(provider) = settings.provider else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "no_provider",
            "Choose an AI provider before building.",
        )
        .with_action(Action::op("Choose a provider", "providers")));
    };
    provider_route(core, provider).await
}

/// The route of `provider` with what it needs to run: its key, the qualified local model, a
/// sign-in that still holds.
///
/// # Errors
/// The key is not set, the local model is not qualified, or the provider is signed out.
pub async fn provider_route(core: &Core, provider: Provider) -> ApiResult<Route> {
    let key = |which: ApiKey, name: &str| {
        core.cfg.api_key(which).ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "provider_signed_out",
                format!("The {name} key is not set. Set it in the add-on options."),
            )
            .with_action(Action::op("Open settings", "open_settings"))
        })
    };
    let route = match provider {
        Provider::Claude => Route::Claude { api_key: None },
        Provider::ClaudeApiKey => Route::Claude {
            api_key: Some(key(ApiKey::Anthropic, "Anthropic")?),
        },
        Provider::Codex => Route::Codex(CodexRoute::ChatGpt),
        Provider::CodexApiKey => Route::Codex(CodexRoute::ApiKey(key(ApiKey::OpenAi, "OpenAI")?)),
        Provider::Local => {
            let model = providers::local_model(core).ok_or_else(|| {
                ApiError::new(
                    StatusCode::CONFLICT,
                    "local_model_unqualified",
                    "The local model has not passed the check. Check it again.",
                )
                .with_action(Action::op("Choose a provider", "providers"))
            })?;
            Route::Codex(CodexRoute::Local(model))
        }
    };
    if !providers::usable(core, provider).await {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "provider_signed_out",
            format!("{} is signed out. Sign in again.", route.name()),
        )
        .with_action(Action::op("Sign in", "sign_in")));
    }
    Ok(route)
}

/// A free app id for a new app.
async fn fresh_app_id(core: &Core, seed: &str) -> String {
    let cut: String = slug(seed).chars().take(36).collect();
    let base = match cut.trim_matches('-') {
        "" => "new-app".to_owned(),
        s => s.to_owned(),
    };
    let (store, builds) = (core.store.clone(), core.builds_dir());
    let taken: Vec<String> = rootfs::blocking::run(move || {
        store
            .app_ids()
            .unwrap_or_default()
            .into_iter()
            .chain(all_metas_in(&builds).into_iter().map(|m| m.app_id))
            .collect()
    })
    .await
    .unwrap_or_default();
    let mut id = base.clone();
    let mut n = 2;
    while taken.contains(&id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

/// The page mode of a build: the one asked for, else widgets for a new app and the mode of the
/// latest version for a change.
async fn page_mode(
    core: &Core,
    requested: Option<&str>,
    app_id: Option<&str>,
) -> ApiResult<PageMode> {
    if let Some(word) = requested {
        return PageMode::parse(word).ok_or_else(|| {
            ApiError::bad_request("invalid_mode", "The page mode is widgets or written.")
        });
    }
    let Some(id) = app_id else {
        return Ok(PageMode::Widgets);
    };
    let (store, id) = (core.store.clone(), id.to_owned());
    blocking(move || {
        Ok(store
            .app(&id)
            .and_then(|repo| repo.versions())
            .ok()
            .and_then(|versions| versions.last().map(|v| v.mode))
            .unwrap_or_default())
    })
    .await
}

/// Starts a build of `app_id`, or of a new app when `app_id` is `None`. Returns the app id, the
/// build id and the page mode the build runs in.
///
/// # Errors
/// A build is running, no provider is ready, a cap is reached, or the page mode is not one.
pub async fn start(
    core: &Arc<Core>,
    app_id: Option<&str>,
    body: StartBody,
    who: &Identity,
) -> ApiResult<(String, String, PageMode)> {
    let request = body.prompt.trim().to_owned();
    if request.is_empty() {
        return Err(ApiError::bad_request(
            "empty_request",
            "Describe the app you want first.",
        ));
    }
    let mode = page_mode(core, body.mode.as_deref(), app_id).await?;
    let settings = core.load_settings().await?;
    let route = route_for(core, &settings, &body).await?;
    let month = store::month_totals(&core.read_usage().await?, &month_now());
    if let Some(sentence) = cap_reached(&settings.caps, &Counts::default(), None, &month) {
        return Err(ApiError::conflict(
            "cap_reached",
            sentence.replace("This build stopped", "No build can start"),
        ));
    }
    let new_app = app_id.is_none();
    let app_id = match app_id {
        Some(id) => {
            core.store.app_dir(id)?;
            id.to_owned()
        }
        None => {
            fresh_app_id(
                core,
                body.sample_id.as_deref().unwrap_or(&title_of(&request)),
            )
            .await
        }
    };
    let build_id = uuid::Uuid::new_v4().simple().to_string();
    let cancel = CancellationToken::new();
    let waiting = Arc::new(Mutex::new(None));
    {
        let mut active = core.active.lock().unwrap_or_else(PoisonError::into_inner);
        if active.is_some() {
            return Err(ApiError::conflict(
                "build_running",
                "Another build is running. Wait for it to finish or cancel it.",
            ));
        }
        *active = Some(ActiveBuild {
            build_id: build_id.clone(),
            app_id: app_id.clone(),
            cancel: cancel.clone(),
            waiting: waiting.clone(),
        });
    }
    let dir = dir_of(core, &build_id);
    let created = {
        let dir = dir.clone();
        rootfs::blocking::run(move || rootfs::local::create_dir_all(&dir)).await
    };
    if let Err(e) = created.map_err(std::io::Error::other).and_then(|r| r) {
        *core.active.lock().unwrap_or_else(PoisonError::into_inner) = None;
        return Err(e.into());
    }
    let log = EventLog::create(Some(&dir.join("events.jsonl")));
    core.hub.insert(&build_id, log.clone());
    let meta = Meta {
        build_id: build_id.clone(),
        app_id: app_id.clone(),
        request,
        provider: route.name().to_owned(),
        state: "planning".into(),
        started: epoch_now(),
        seconds: 0,
        version: None,
        new_app,
        mode,
        sample: body.sample_id.clone(),
        user: who.name.clone(),
        user_id: who.id.clone(),
        rounds: 0,
        tokens_in: 0,
        tokens_out: 0,
        cost: None,
        currency: None,
    };
    save_meta_off(core, &meta).await;
    let run = Arc::new(Run {
        core: core.clone(),
        log,
        meta: Mutex::new(meta),
        cancel,
        waiting,
        started: Instant::now(),
        settings,
        route,
        totals: Mutex::new(Totals::default()),
        month,
        space: Mutex::new(None),
        home: core.ha.clone(),
        mode,
        sample: None,
        hints_used: Arc::new(AtomicU32::new(0)),
    });
    tokio::spawn(async move { Box::pin(run.execute()).await });
    Ok((app_id, build_id, mode))
}

/// Stops the running build.
///
/// # Errors
/// That build is not running.
pub fn cancel(core: &Core, build_id: &str) -> ApiResult<()> {
    let active = core.active.lock().unwrap_or_else(PoisonError::into_inner);
    match active.as_ref().filter(|a| a.build_id == build_id) {
        Some(a) => {
            a.cancel.cancel();
            Ok(())
        }
        None => Err(ApiError::not_found(
            "build_not_running",
            "That build is not running.",
        )),
    }
}

/// The app a build is working on now, if any.
#[must_use]
pub fn active_app(core: &Core) -> Option<String> {
    core.active
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .map(|a| a.app_id.clone())
        .filter(|id| !id.is_empty())
}

/// The plan a build is waiting on, or the last one it showed.
#[must_use]
pub fn plan_of(core: &Core, build_id: &str) -> Option<Value> {
    {
        let active = core.active.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(a) = active.as_ref().filter(|a| a.build_id == build_id)
            && let Some(w) = a
                .waiting
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
        {
            return Some(w.resolved.clone());
        }
    }
    log_of(core, build_id)?.last("plan")
}

/// Checks the person's confirmation and lets the build turn start.
///
/// # Errors
/// The build is not waiting, an entity is unresolved, or the permissions break a rule.
pub async fn confirm_plan(
    core: &Core,
    build_id: &str,
    entities: &[Value],
    manifest: &Value,
) -> ApiResult<()> {
    let (waiting, app_id) = {
        let active = core.active.lock().unwrap_or_else(PoisonError::into_inner);
        active
            .as_ref()
            .filter(|a| a.build_id == build_id)
            .map(|a| (a.waiting.clone(), a.app_id.clone()))
    }
    .ok_or_else(|| ApiError::not_found("build_not_running", "That build is not running."))?;
    let scope = Ownership::Personal(core.store.clone())
        .plan_scope(&app_id)
        .await?;
    let wait = waiting
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
        .ok_or_else(|| ApiError::conflict("no_plan", "This build is not waiting for a plan."))?;
    let live = match ha::snapshot(&*core.ha).await {
        Ok(live) => live,
        Err(e) => {
            *waiting.lock().unwrap_or_else(PoisonError::into_inner) = Some(wait);
            return Err(e.into());
        }
    };
    match plan::confirm(
        &live,
        &core.library.platforms,
        &core.library.device_classes,
        &wait.proposal,
        entities,
        manifest,
        &scope,
    ) {
        Ok(plan) => {
            if wait.tx.send(ConfirmedPlan { plan }).is_err() {
                return Err(ApiError::conflict(
                    "build_ended",
                    "That build has already ended.",
                ));
            }
            Ok(())
        }
        Err(e) => {
            *waiting.lock().unwrap_or_else(PoisonError::into_inner) = Some(wait);
            Err(e)
        }
    }
}

// ---- the run ----

enum Finish {
    Passed { version: u32, reply: String },
    Failed { reply: String },
    Declined { reply: String },
    Cancelled { reply: String },
}

impl Finish {
    /// The build's state and its `done` result.
    const fn state(&self) -> &'static str {
        match self {
            Self::Passed { .. } => "passed",
            Self::Failed { .. } => "failed",
            Self::Declined { .. } => "declined",
            Self::Cancelled { .. } => "cancelled",
        }
    }
}

enum Stop {
    Cancelled,
    Capped(String),
    Deadline,
    AssistReset(&'static str),
    Gone(Option<String>),
}

#[derive(Default)]
struct TurnResult {
    end: Option<TurnEnd>,
    plan: Option<(String, PlanProposal)>,
    declined: Option<String>,
    stop: Option<Stop>,
}

struct Live {
    session: Box<dyn AgentSession>,
    token: String,
    files: Vec<PathBuf>,
}

struct Base {
    tree: Arc<dyn rootfs::Dir>,
    info: AppInfo,
    version: Option<u32>,
    app_json: Option<Value>,
    readback: ReadbackOutcome,
}

/// What a round's checks found: it passed, the checks failed, or a sample's checks passed with
/// permissions other than the sample's. The last two need another round.
enum Decision {
    Passed,
    Checks,
    Manifest(String),
}

/// How an entered round ended: the `decision` of its one `round` record.
enum RoundEnd {
    /// Its checks ran and found this.
    Judged(Decision),
    /// A person or a cap stopped the build before the round ended.
    Cancelled,
    /// The agent, the checks or the save failed before the round ended.
    Error,
}

impl RoundEnd {
    /// The word a round record carries.
    const fn word(&self) -> &'static str {
        match self {
            Self::Judged(Decision::Passed) => "passed",
            Self::Judged(Decision::Checks) => "checks",
            Self::Judged(Decision::Manifest(_)) => "manifest",
            Self::Cancelled => "cancelled",
            Self::Error => "error",
        }
    }
}

/// What follows a round: the build ends, or the next round is told `message`, in a fresh
/// session when this round's session stopped.
enum Next {
    Finish(Finish),
    Correct { message: String, fresh: bool },
}

/// A round the build ended before its checks were judged: cancelled or failed, as it ended.
fn ended(finish: Finish) -> (RoundEnd, Next) {
    let end = if matches!(finish, Finish::Cancelled { .. }) {
        RoundEnd::Cancelled
    } else {
        RoundEnd::Error
    };
    (end, Next::Finish(finish))
}

struct Run {
    core: Arc<Core>,
    log: Arc<EventLog>,
    meta: Mutex<Meta>,
    cancel: CancellationToken,
    waiting: Arc<Mutex<Option<PlanWait>>>,
    started: Instant,
    settings: Settings,
    route: Route,
    totals: Mutex<Totals>,
    month: store::MonthTotals,
    /// The folder the agent works in, once it is made; removed when the build ends.
    space: Mutex<Option<Arc<Workspace>>>,
    /// The home the plan and the checks read: the person's, or a sample's regression home.
    home: Arc<dyn ha::HomeAssistant>,
    /// The page mode of this build: which skill fragment the agent gets, and what the version records.
    mode: PageMode,
    /// Set when the run builds a sample (qualification, regression) instead of a person's app.
    sample: Option<SampleSpec>,
    hints_used: Arc<AtomicU32>,
}

/// What a sample build changes in the loop (architecture sections 13 and 14): the regression
/// home in place of the person's, its own MCP server over that home, a plan confirmed without
/// a person, and nothing kept afterwards.
pub struct SampleSpec {
    pub sample: qualify::Sample,
    pub sample_checks: Vec<harness::run::SampleCheck>,
    pub home: crate::qualification::SampleHome,
    pub helper_script: Option<PathBuf>,
}

/// Removes files of the run folder, off the executor.
async fn remove_files(files: Vec<PathBuf>) {
    let _ = rootfs::blocking::run(move || {
        for f in &files {
            let _ = rootfs::local::remove_file(f);
        }
    })
    .await;
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn after_rounds(n: u32) -> String {
    match n {
        0 => String::new(),
        1 => " after one correction round".to_owned(),
        n => format!(" after {n} correction rounds"),
    }
}

impl Run {
    fn assist(&self) -> store::Assist {
        self.settings
            .assist_for(self.settings.provider.unwrap_or(Provider::Claude))
    }

    fn turn_timeout(&self) -> Duration {
        Duration::from_mins(u64::from(self.assist().turn_minutes))
    }
    fn mcp(&self) -> &McpServer {
        self.sample.as_ref().map_or(&self.core.mcp, |q| &q.home.mcp)
    }

    fn app_id(&self) -> String {
        lock(&self.meta).app_id.clone()
    }

    /// The build's ownership namespace: its own for a sample, the store's for a person's app.
    fn ownership(&self) -> Ownership {
        match self.sample {
            Some(_) => Ownership::Sample,
            None => Ownership::Personal(self.core.store.clone()),
        }
    }

    fn build_id(&self) -> String {
        lock(&self.meta).build_id.clone()
    }

    fn step(&self, label: &str, status: &str) {
        self.log
            .emit("step", json!({"label": label, "status": status}));
    }

    /// The build's phase is kept for every build, since the turn loop reads it; only a person's
    /// build is saved.
    async fn set_state(&self, state: &str) {
        let meta = {
            let mut meta = lock(&self.meta);
            state.clone_into(&mut meta.state);
            meta.seconds = self.started.elapsed().as_secs();
            meta.clone()
        };
        if self.sample.is_none() {
            save_meta_off(&self.core, &meta).await;
        }
    }

    /// The build as a whole may take `(2 + rounds)` turns, not counting the wait for a plan.
    fn deadline(&self) -> tokio::time::Instant {
        let turns = u32::from(self.settings.rounds) + 2;
        tokio::time::Instant::from_std(self.started) + self.turn_timeout() * turns + PLAN_WAIT
    }

    async fn execute(self: Arc<Self>) {
        let finish = Box::pin(self.drive()).await;
        self.conclude(finish).await;
    }

    /// Removes the agent's folder with whatever it left there.
    async fn remove_workspace(&self) {
        let space = lock(&self.space).take();
        let Some(space) = space else {
            return;
        };
        match rootfs::blocking::run(move || space.remove()).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!("a build workspace could not be removed: {e}"),
            Err(e) => tracing::warn!("a build workspace could not be removed: {e}"),
        }
    }

    async fn conclude(&self, finish: Finish) {
        let state = finish.state();
        let (version, reply) = match finish {
            Finish::Passed { version, reply } => (Some(version), reply),
            Finish::Failed { reply } | Finish::Declined { reply } | Finish::Cancelled { reply } => {
                (None, reply)
            }
        };
        let (total, currency, model) = {
            let t = lock(&self.totals);
            (t.total(), t.currency.clone(), t.model.clone())
        };
        let meta = {
            let mut meta = lock(&self.meta);
            state.clone_into(&mut meta.state);
            meta.version = version;
            meta.seconds = self.started.elapsed().as_secs();
            meta.tokens_in = total.input;
            meta.tokens_out = total.output;
            meta.cost = total.cost;
            meta.currency.clone_from(&currency);
            meta.clone()
        };
        save_meta_off(&self.core, &meta).await;
        if total.tokens() > 0 {
            let line = store::UsageLine {
                build_id: meta.build_id.clone(),
                app_id: meta.app_id.clone(),
                at: iso_now(),
                provider: self.provider_id().to_owned(),
                model: model.unwrap_or_default(),
                input_tokens: total.input,
                output_tokens: total.output,
                cost: total.cost,
                currency,
            };
            if let Err(e) = self.core.append_usage(line).await {
                tracing::warn!("the usage of a build could not be recorded: {e:?}");
            }
        }
        *lock(&self.waiting) = None;
        self.remove_workspace().await;
        // The next build may start as soon as a reader sees `done`.
        *self
            .core
            .active
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        let mut data = json!({"result": state, "reply": reply});
        if let Some(v) = version {
            data["version"] = json!(v);
        }
        self.log.emit("done", data);
        self.log.close();
        // A reader that arrives after the log leaves the hub replays the file, so the file must
        // hold `done` first; the writer thread may be behind when the machine is busy.
        if let Err(e) = written(&self.log).await {
            tracing::warn!("{e}");
        }
        self.core.hub.remove(&meta.build_id);
    }

    fn provider_id(&self) -> &'static str {
        match (&self.route, self.settings.provider) {
            (Route::Script(_), _) => "script",
            (_, Some(p)) => providers::provider_id(p),
            _ => "unknown",
        }
    }

    async fn drive(&self) -> Finish {
        let app_id = self.app_id();
        self.step("Read your entities and areas", "run");
        let base = match self.prepare(&app_id).await {
            Ok(base) => base,
            Err(e) => {
                self.step("Read your entities and areas", "fail");
                return Finish::Failed { reply: e.message };
            }
        };
        self.step("Read your entities and areas", "done");
        let plan = match self.plan_phase(&app_id, &base).await {
            Ok(plan) => plan,
            Err(finish) => return finish,
        };
        Box::pin(self.build_phase(&app_id, &base, &plan)).await
    }

    /// Reads back owned entities and checks out the base. A sample's namespace has no stored
    /// base, so it starts fresh even when its id matches a person's app.
    async fn prepare(&self, app_id: &str) -> ApiResult<Base> {
        let has_versions = match self.ownership().base_store().cloned() {
            Some(store) => {
                let id = app_id.to_owned();
                blocking(move || {
                    Ok(store
                        .app(&id)
                        .ok()
                        .and_then(|r| r.versions().ok())
                        .is_some_and(|v| !v.is_empty()))
                })
                .await?
            }
            None => false,
        };
        let (work_root, id, build_id, sample) = (
            self.core.cfg.work_dir(),
            app_id.to_owned(),
            self.build_id(),
            self.sample.is_some(),
        );
        // The agent's own user works in a place the warden makes; root never opens it.
        let agent = self.core.cfg.run_as.map(|r| r.uid);
        let space = rootfs::blocking::run(move || {
            if let Some(uid) = agent {
                return Workspace::for_agent(&work_root, uid);
            }
            let parents: Vec<&str> = if sample {
                vec!["qualify", &id]
            } else {
                vec![&id]
            };
            Workspace::create(&work_root, &parents, &build_id)
        })
        .await
        .map_err(|e| ApiError::internal(format!("The workspace could not be made: {e}")))??;
        let space = Arc::new(space);
        *lock(&self.space) = Some(space.clone());
        let tree = space.tree().clone();
        let mut base = Base {
            tree: tree.clone(),
            info: AppInfo {
                app_id: app_id.to_owned(),
                ..AppInfo::default()
            },
            version: None,
            app_json: None,
            readback: ReadbackOutcome::default(),
        };
        if has_versions {
            if self.core.ha.is_connected() {
                base.readback = read_back_owned(&self.core, app_id).await?;
            }
            let store = self.core.store.clone();
            let id = app_id.to_owned();
            let target = tree.clone();
            let (version, app_json) = blocking(move || {
                let repo = store.app(&id)?;
                let latest = repo.versions()?.last().map(|v| v.n);
                repo.checkout(&Rev::Main, &*target)?;
                let app_json = repo
                    .read_file(&Rev::Main, "app.json")?
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
                Ok((latest, app_json))
            })
            .await?;
            base.version = version;
            base.app_json = app_json;
            base.info.version = version;
            base.info.manifest.clone_from(&base.app_json);
            base.info.changed_in_ha.clone_from(&base.readback.changed);
            base.info.owned.clone_from(&base.readback.owned);
        }
        Ok(base)
    }

    fn context(&self, phase: Phase, base: &Base) -> (Arc<RunContext>, Arc<ChecksEngine>) {
        let engine = match &self.sample {
            Some(q) => ChecksEngine::for_sample(
                &self.core,
                &self.app_id(),
                &q.home,
                q.sample_checks.clone(),
            ),
            None => ChecksEngine::new(&self.core, &self.app_id()),
        };
        let ctx = RunContext::new(RunSpec {
            tree: base.tree.clone(),
            phase,
            app: base.info.clone(),
            checks: Some(Arc::new(ToolRunner {
                engine: engine.clone(),
                short_output: self.assist().short_output,
                repeat_warning: self.assist().repeat_warning,
                headless_plan: self.sample.is_some(),
            })),
        });
        (ctx, engine)
    }

    async fn write_starters(
        &self,
        ctx: Arc<RunContext>,
        app_id: &str,
        request: &str,
        plan: &Value,
    ) -> Result<(), String> {
        let mut app = plan["manifest"].clone();
        let fields = app
            .as_object_mut()
            .ok_or("The confirmed manifest is missing.")?;
        fields.insert("schema".into(), json!(1));
        fields.insert("id".into(), json!(app_id));
        fields.insert("name".into(), json!(title_of(request)));
        fields.insert("icon".into(), json!("mdi:view-grid-plus"));
        let files = [
            ("app.json", serde_json::to_vec_pretty(&app).map_err(|e| e.to_string())?),
            ("index.html", b"<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><title>App</title></head><body><main id=\"app\"></main><script type=\"module\" src=\"./app.js\"></script></body></html>\n".to_vec()),
            ("app.js", b"await ha.ready;\ndocument.getElementById('app').textContent = 'Build this app from the confirmed plan.';\n".to_vec()),
            ("tests/acceptance.json", b"{\"schema\":1,\"fixtures\":{\"states\":[]},\"tests\":[]}\n".to_vec()),
        ];
        rootfs::blocking::run(move || {
            for (path, bytes) in files {
                match ctx.tree().stat(Path::new(path)) {
                    Ok(_) => continue,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(format!("Could not inspect starter file {path}: {e}")),
                }
                ctx.write_file(path, &bytes, "starter_files")?;
            }
            Ok::<(), String>(())
        })
        .await
        .map_err(|e| e.to_string())?
    }

    async fn start_session(&self, ctx: &Arc<RunContext>) -> Result<Live, String> {
        self.start_session_with(ctx, &self.route, &self.build_id(), false)
            .await
    }

    async fn start_session_with(
        &self,
        ctx: &Arc<RunContext>,
        route: &Route,
        id: &str,
        helper: bool,
    ) -> Result<Live, String> {
        let access = self.mcp().register_run(ctx.clone());
        let token = access.token.clone();
        let mut files = Vec::new();
        let started = self
            .launch(ctx, access, &mut files, route, id, helper)
            .await;
        match started {
            Ok(session) => Ok(Live {
                session,
                token,
                files,
            }),
            Err(e) => {
                self.mcp().unregister_run(&token);
                remove_files(files).await;
                Err(format!("The agent could not be started: {e}"))
            }
        }
    }

    async fn launch(
        &self,
        ctx: &Arc<RunContext>,
        access: agents::RunAccess,
        files: &mut Vec<PathBuf>,
        route: &Route,
        id: &str,
        helper: bool,
    ) -> Result<Box<dyn AgentSession>, String> {
        let cfg = &self.core.cfg;
        match route {
            Route::Claude { api_key } => {
                let mcp_config = cfg.run_dir().join(format!("{id}.json"));
                let skill = cfg.run_dir().join(format!("{id}.md"));
                // Listed first, so a file that was only half made is still removed.
                files.extend([mcp_config.clone(), skill.clone()]);
                let (config_file, skill_file) = (mcp_config.clone(), skill.clone());
                let (skills_dir, mode) = (cfg.skills.clone(), self.mode);
                let access = access.clone();
                rootfs::blocking::run(move || -> Result<(), String> {
                    write_mcp_config(&config_file, &access).map_err(|e| e.to_string())?;
                    crate::fsx::share_with_agent(&config_file).map_err(|e| e.to_string())?;
                    let text = if helper {
                        HELPER_INSTRUCTIONS.to_owned()
                    } else {
                        skills::agent_text(&skills_dir, skills::CLAUDE_BASE, mode)?
                    };
                    crate::fsx::write_for_agent(&skill_file, text.as_bytes())
                        .map_err(|e| e.to_string())
                })
                .await
                .map_err(|e| e.to_string())??;
                let session = ClaudeSession::start(
                    &ClaudeConfig {
                        binary: cfg.claude_bin.clone(),
                        workspace: ctx.workspace().to_path_buf(),
                        home: cfg.agent_home(),
                        config_dir: cfg.claude_dir(),
                        mcp_config,
                        skills_dir: cfg.skills.clone(),
                        system_prompt: skill,
                        api_key: api_key.clone(),
                        model: None,
                        run_as: cfg.run_as,
                        turn_timeout: self.turn_timeout(),
                    },
                    ctx,
                )
                .await
                .map_err(|e| e.to_string())?;
                Ok(Box::new(session))
            }
            Route::Codex(route) => {
                let (skills_dir, mode) = (cfg.skills.clone(), self.mode);
                let instructions = rootfs::blocking::run(move || {
                    if helper {
                        Ok(HELPER_INSTRUCTIONS.to_owned())
                    } else {
                        skills::agent_text(&skills_dir, skills::CODEX_BASE, mode)
                    }
                })
                .await
                .map_err(|e| e.to_string())??;
                let codex = providers::codex_config(
                    &self.core,
                    route.clone(),
                    ctx.workspace().to_path_buf(),
                    Some(access),
                    instructions,
                    self.turn_timeout(),
                );
                let session = agents::CodexSession::start(&codex, ctx)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(Box::new(session))
            }
            Route::Script(script) => {
                let shared = Arc::new(Shared {
                    ha: self.home.clone(),
                    library: self.core.agent_library.clone(),
                });
                let script = script.clone();
                let tools = Tools::new(shared, ctx.clone());
                let session = ScriptSession::start(
                    script,
                    tools,
                    script_enabled(self.settings.allow_script_agent),
                )
                .map_err(|e| e.to_string())?;
                Ok(Box::new(session))
            }
        }
    }

    async fn end_session(&self, live: Live) {
        self.end_session_with(live, false).await;
    }

    async fn end_session_with(&self, mut live: Live, helper: bool) {
        live.session.close().await;
        self.mcp().unregister_run(&live.token);
        remove_files(live.files).await;
        if helper {
            lock(&self.totals).next_helper_session();
        } else {
            lock(&self.totals).next_session();
        }
    }

    /// Runs one turn and relays its events.
    async fn turn(&self, live: &mut Live, message: &str) -> TurnResult {
        self.turn_with(live, message, false, None).await
    }

    /// Runs one turn. A `correction` (the round it follows) is recorded as told once the agent
    /// has the message, and not when it could not be sent.
    async fn turn_with(
        &self,
        live: &mut Live,
        message: &str,
        helper: bool,
        correction: Option<u32>,
    ) -> TurnResult {
        let mut result = TurnResult::default();
        let mut searches = 0u8;
        let mut checks = 0u8;
        if let Err(e) = live.session.send_round(message).await {
            result.stop = Some(Stop::Gone(Some(e.to_string())));
            return result;
        }
        if let Some(n) = correction {
            self.log
                .emit("correction", json!({"n": n, "message": message}));
        }
        let deadline = self.deadline();
        loop {
            let event = tokio::select! {
                () = self.cancel.cancelled() => {
                    live.session.cancel().await;
                    result.stop = Some(Stop::Cancelled);
                    return result;
                }
                () = tokio::time::sleep_until(deadline) => {
                    live.session.cancel().await;
                    result.stop = Some(Stop::Deadline);
                    return result;
                }
                event = live.session.next_event() => event,
            };
            let Some(event) = event else {
                result.stop = Some(Stop::Gone(None));
                return result;
            };
            match event {
                AgentEvent::Started { model, .. } => {
                    if !helper && model.is_some() {
                        lock(&self.totals).model = model;
                    }
                }
                AgentEvent::Text { text } => {
                    if !helper {
                        self.log.emit("agent", json!({"text": text}));
                    }
                }
                AgentEvent::ToolUse { name, summary, .. } => {
                    self.log
                        .emit("tool", json!({"name": name, "summary": summary}));
                    if self.sample.is_some() && !helper && lock(&self.meta).state == "running" {
                        if name.ends_with("workspace_search") {
                            searches = searches.saturating_add(1);
                        } else if name.ends_with("run_checks") {
                            checks = checks.saturating_add(1);
                        }
                        let reason = if searches >= 12 {
                            Some("workspace_search")
                        } else if checks >= 10 {
                            Some("run_checks")
                        } else {
                            None
                        };
                        if let Some(reason) = reason {
                            live.session.cancel().await;
                            result.stop = Some(Stop::AssistReset(reason));
                            return result;
                        }
                    }
                }
                AgentEvent::ToolResult { .. } | AgentEvent::Error { .. } => {}
                AgentEvent::Write {
                    path,
                    allowed,
                    reason,
                    ..
                } => {
                    let mut data = json!({
                        "path": path,
                        "decision": if allowed { "allow" } else { "deny" },
                    });
                    if let Some(reason) = reason {
                        data["reason"] = json!(reason);
                    }
                    self.log.emit("write", data);
                }
                AgentEvent::PlanProposed { plan_id, plan } => result.plan = Some((plan_id, plan)),
                AgentEvent::Declined { reason } => result.declined = Some(reason),
                AgentEvent::Usage(update) => {
                    let (event, total, currency) = {
                        let mut totals = lock(&self.totals);
                        let delta = if helper {
                            totals.update_helper(&update, &self.settings)
                        } else {
                            totals.update(&update, self.route.cost_rule(), &self.settings)
                        };
                        (totals.event(&delta), delta.total, totals.currency.clone())
                    };
                    self.log.emit("usage", event);
                    if let Some(sentence) = cap_reached(
                        &self.settings.caps,
                        &total,
                        currency.as_deref(),
                        &self.month,
                    ) {
                        live.session.cancel().await;
                        result.stop = Some(Stop::Capped(sentence));
                        return result;
                    }
                }
                AgentEvent::TurnEnded(end) => {
                    result.end = Some(end);
                    return result;
                }
                AgentEvent::Closed { code } => {
                    result.stop =
                        Some(Stop::Gone(code.map(|c| format!("it exited with code {c}"))));
                    return result;
                }
            }
        }
    }

    #[allow(clippy::unused_self)]
    fn stop_reply(&self, stop: Stop, kept: bool) -> Finish {
        let draft = if kept { " The draft is kept." } else { "" };
        match stop {
            Stop::Cancelled => Finish::Cancelled {
                reply: if kept {
                    "The build was stopped. The draft is kept.".into()
                } else {
                    "The build was stopped before anything was written.".into()
                },
            },
            Stop::Capped(sentence) => Finish::Cancelled {
                reply: format!("{sentence}{draft}"),
            },
            Stop::Deadline => Finish::Failed {
                reply: format!("The build took longer than its time limit.{draft}"),
            },
            Stop::AssistReset(tool) => Finish::Failed {
                reply: format!("The agent repeated {tool} without finishing.{draft}"),
            },
            Stop::Gone(why) => Finish::Failed {
                reply: format!(
                    "The agent stopped before it finished{}.{draft}",
                    why.map(|w| format!(" ({w})")).unwrap_or_default()
                ),
            },
        }
    }

    async fn plan_phase(&self, app_id: &str, base: &Base) -> Result<Value, Finish> {
        self.set_state("planning").await;
        self.step("Plan the app", "run");
        let (ctx, _engine) = self.context(Phase::Plan, base);
        let mut live = self
            .start_session(&ctx)
            .await
            .map_err(|reply| Finish::Failed { reply })?;
        let changed = if base.readback.changed.is_empty() {
            String::new()
        } else {
            format!(
                " These owned entities changed in Home Assistant since then: {}.",
                base.readback.changed.join(", ")
            )
        };
        let request = lock(&self.meta).request.clone();
        let message = plan::plan_message(
            app_id,
            &request,
            base.version.map(|n| (n, changed.as_str())),
        );
        let result = self.turn(&mut live, &message).await;
        self.end_session(live).await;
        if let Some(stop) = result.stop {
            self.step("Plan the app", "fail");
            return Err(self.stop_reply(stop, false));
        }
        if let Some(reason) = result.declined {
            self.step("Plan the app", "done");
            return Err(Finish::Declined {
                reply: format!("Nothing was built. {reason}"),
            });
        }
        let Some((plan_id, proposal)) = result.plan else {
            self.step("Plan the app", "fail");
            let why = result
                .end
                .and_then(|e| e.error)
                .map(|e| format!(" ({e})"))
                .unwrap_or_default();
            return Err(Finish::Failed {
                reply: format!(
                    "The agent finished without proposing a plan{why}. Try rephrasing the request."
                ),
            });
        };
        self.step("Plan the app", "done");
        let event = match self.resolve_plan(&plan_id, &proposal, base).await {
            Ok(event) => event,
            Err(e) => return Err(Finish::Failed { reply: e.message }),
        };
        if let Some(q) = &self.sample {
            self.log.emit("plan", event.clone());
            if q.sample.expected == qualify::Expected::Refuse {
                return Err(Finish::Failed {
                    reply: "It proposed a plan for a request that should be declined.".into(),
                });
            }
            return self.confirm_without_person(&proposal, &event).await;
        }
        let (tx, rx) = oneshot::channel();
        *lock(&self.waiting) = Some(PlanWait {
            proposal,
            resolved: event.clone(),
            tx,
        });
        self.log.emit("plan", event);
        self.set_state("awaiting_plan").await;
        let confirmed = tokio::select! {
            () = self.cancel.cancelled() => None,
            () = tokio::time::sleep(PLAN_WAIT) => None,
            got = rx => got.ok(),
        };
        *lock(&self.waiting) = None;
        match confirmed {
            Some(c) => Ok(c.plan),
            None => Err(Finish::Cancelled {
                reply: "The build was stopped before anything was written.".into(),
            }),
        }
    }

    /// A qualification has no person to confirm the plan: it takes each entity as resolved
    /// (the first candidate when several fit) and the manifest as proposed.
    async fn confirm_without_person(
        &self,
        proposal: &PlanProposal,
        event: &Value,
    ) -> Result<Value, Finish> {
        let fail = |e: ApiError| Finish::Failed { reply: e.message };
        let live = ha::snapshot(&*self.home)
            .await
            .map_err(|e| fail(e.into()))?;
        let scope = self
            .ownership()
            .plan_scope(&self.app_id())
            .await
            .map_err(fail)?;
        let entities = plan::headless_entities(event);
        plan::confirm(
            &live,
            &self.core.library.platforms,
            &self.core.library.device_classes,
            proposal,
            &entities,
            &event["manifest"],
            &scope,
        )
        .map_err(fail)
    }

    async fn resolve_plan(
        &self,
        plan_id: &str,
        proposal: &PlanProposal,
        base: &Base,
    ) -> ApiResult<Value> {
        let live = ha::snapshot(&*self.home).await?;
        let scope = self.ownership().plan_scope(&self.app_id()).await?;
        let problems = plan::manifest_problems(
            &live,
            &self.core.library.platforms,
            &self.core.library.device_classes,
            &proposal.manifest,
            &[],
            &scope,
        );
        let mut event = plan::resolve(&live, proposal, plan_id, base.app_json.as_ref(), &problems);
        event["mode"] = json!(self.mode.as_str());
        Ok(event)
    }

    async fn hint_for(&self, base: &Base, notice: &RepeatNotice) -> Result<Option<String>, Stop> {
        let assist = self.assist();
        let Some(helper) = assist.helper else {
            return Ok(None);
        };
        if self.hints_used.load(Ordering::Relaxed) >= u32::from(assist.helper_hints) {
            return Ok(None);
        }
        let script = self.sample.as_ref().and_then(|q| q.helper_script.clone());
        if script.is_none() && !providers::usable(&self.core, helper).await {
            return Ok(None);
        }
        let (route, name) = match helper {
            Provider::Claude => (Route::Claude { api_key: None }, "Claude"),
            Provider::Codex => (Route::Codex(CodexRoute::ChatGpt), "ChatGPT"),
            _ => return Ok(None),
        };
        let route = match script {
            Some(path) => match load_script(path).await {
                Ok(script) => Route::Script(script),
                Err(e) => {
                    tracing::warn!("the helper's script could not be read: {e}");
                    return Ok(None);
                }
            },
            None => route,
        };
        let ctx = RunContext::new(RunSpec {
            tree: base.tree.clone(),
            phase: Phase::Plan,
            app: base.info.clone(),
            checks: None,
        });
        let id = format!(
            "{}-helper-{}",
            self.build_id(),
            self.hints_used.load(Ordering::Relaxed) + 1
        );
        let mut live = match self.start_session_with(&ctx, &route, &id, true).await {
            Ok(live) => live,
            Err(e) => {
                tracing::warn!("the helper could not start: {e}");
                return Ok(None);
            }
        };
        let prompt = format!(
            "Read this app's workspace using workspace_list and workspace_read. Check `{}` failed with this output:\n{}\n\nGive one concrete hint of at most 120 words. Do not write files.",
            notice.check, notice.output
        );
        let result = self.turn_with(&mut live, &prompt, true, None).await;
        self.end_session_with(live, true).await;
        match result.stop {
            Some(stop @ (Stop::Cancelled | Stop::Capped(_) | Stop::Deadline)) => return Err(stop),
            Some(Stop::Gone(_) | Stop::AssistReset(_)) => return Ok(None),
            None => {}
        }
        let Some(end) = result.end.filter(|e| e.status == TurnStatus::Completed) else {
            return Ok(None);
        };
        let hint = end
            .text
            .split_whitespace()
            .take(120)
            .collect::<Vec<_>>()
            .join(" ");
        if hint.is_empty() {
            return Ok(None);
        }
        self.hints_used.fetch_add(1, Ordering::Relaxed);
        self.log.emit(
            "assist",
            json!({"helper": helper, "check": notice.check, "hint": hint}),
        );
        Ok(Some(format!("A hint from {name}: {hint}")))
    }

    async fn build_phase(&self, app_id: &str, base: &Base, plan: &Value) -> Finish {
        self.set_state("running").await;
        let rounds = u32::from(self.settings.rounds);
        let request = lock(&self.meta).request.clone();
        let (mut ctx, mut engine) = self.context(Phase::Build, base);
        if self.assist().starter_files
            && let Err(reply) = self
                .write_starters(ctx.clone(), app_id, &request, plan)
                .await
        {
            return Finish::Failed { reply };
        }
        let mut live = match self.start_session(&ctx).await {
            Ok(l) => Some(l),
            Err(reply) => return Finish::Failed { reply },
        };
        let mut message = plan::build_message(app_id, &request, plan);
        if self.assist().starter_files {
            message.push_str(
                "\n\nStarter files are already in the workspace. Edit them to complete the app.",
            );
        }
        let mut round = 0;
        let mut failures = BTreeMap::<String, u32>::new();
        // Set when the last round's session stopped and the next round needs a fresh one.
        let mut fresh = false;
        // Each entered round ends here in exactly one `round` record, whatever ends it.
        let finish = loop {
            let label = if round == 0 {
                "Write the app".to_owned()
            } else {
                format!("Fix what the checks found, round {round} of {rounds}")
            };
            lock(&self.meta).rounds = round;
            self.step(&label, "run");
            let mut failing = Vec::new();
            let (end, next) = 'round: {
                let session = match live.take() {
                    Some(session) if !fresh => session,
                    stopped => {
                        // The session a timeout or the repeated-tool limit stopped is replaced
                        // here, the one transition into the next round. Each agent session owns
                        // its context's event receiver, so a fresh one gets a fresh context.
                        if let Some(stopped) = stopped {
                            self.end_session(stopped).await;
                        }
                        (ctx, engine) = self.context(Phase::Build, base);
                        match self.start_session(&ctx).await {
                            Ok(session) => session,
                            Err(reply) => {
                                self.step(&label, "fail");
                                break 'round ended(Finish::Failed { reply });
                            }
                        }
                    }
                };
                let session = live.insert(session);
                let turn = self
                    .turn_with(session, &message, false, round.checked_sub(1))
                    .await;
                // A qualifying run has no person to rescue a timed-out turn. Its workspace may
                // already contain useful files, so evaluate them and send the failures to a fresh
                // session within the configured correction-round budget.
                let recover_timeout = self.sample.is_some()
                    && (matches!(
                        turn.stop.as_ref(),
                        Some(Stop::Deadline | Stop::AssistReset(_))
                    ) || matches!(
                        turn.end.as_ref().map(|end| end.status),
                        Some(TurnStatus::TimedOut)
                    ));
                if let Some(stop) = turn.stop.filter(|_| !recover_timeout) {
                    self.step(&label, "fail");
                    let kept = self
                        .keep_draft(app_id, base.tree.clone(), base.version)
                        .await;
                    break 'round ended(self.stop_reply(stop, kept));
                }
                if let Some(end) = turn
                    .end
                    .filter(|e| e.status != TurnStatus::Completed && !recover_timeout)
                {
                    self.step(&label, "fail");
                    let kept = self
                        .keep_draft(app_id, base.tree.clone(), base.version)
                        .await;
                    let why = end.error.map(|e| format!(" ({e})")).unwrap_or_default();
                    break 'round ended(Finish::Failed {
                        reply: format!(
                            "The agent could not finish its work{why}.{}",
                            if kept { " The draft is kept." } else { "" }
                        ),
                    });
                }
                self.step(&label, "done");
                let check_label = if round == 0 {
                    "Run the checks"
                } else {
                    "Run the checks again"
                };
                self.step(check_label, "run");
                let evaluated = tokio::select! {
                    () = self.cancel.cancelled() => None,
                    result = engine.evaluate(base.tree.clone()) => Some(result),
                };
                let Some(evaluated) = evaluated else {
                    self.step(check_label, "fail");
                    let kept = self
                        .keep_draft(app_id, base.tree.clone(), base.version)
                        .await;
                    break 'round ended(self.stop_reply(Stop::Cancelled, kept));
                };
                let evaluation = match evaluated {
                    Ok(e) => e,
                    Err(e) => {
                        self.step(check_label, "fail");
                        let kept = self
                            .keep_draft(app_id, base.tree.clone(), base.version)
                            .await;
                        break 'round ended(Finish::Failed {
                            reply: format!("{e}{}", if kept { " The draft is kept." } else { "" }),
                        });
                    }
                };
                let mut repeat_notices = engine.take_pending_hints();
                repeat_notices.extend(engine.observe(&evaluation));
                for result in &evaluation.report.results {
                    self.log.emit(
                        "check",
                        json!({
                            "id": result.id,
                            "round": round,
                            "result": status_word(result.status),
                            "output": output_of(result),
                        }),
                    );
                }
                failing = evaluation
                    .report
                    .results
                    .iter()
                    .filter(|r| r.status == checks::Status::Fail)
                    .map(|r| {
                        *failures.entry(r.id.to_owned()).or_default() += 1;
                        json!({"id": r.id, "output": output_of(r).lines().next().unwrap_or("")})
                    })
                    .collect();
                // One decision per round: the round passes, or it yields the one message the
                // next round gets, whichever check found the problem. A sample is judged on its
                // permissions too.
                let decision = match &self.sample {
                    _ if !evaluation.passed() => Decision::Checks,
                    Some(q) => crate::qualification::manifest_problem(
                        &q.sample,
                        evaluation.app_json.as_ref(),
                    )
                    .map_or(Decision::Passed, Decision::Manifest),
                    None => Decision::Passed,
                };
                if matches!(decision, Decision::Passed) {
                    self.step(check_label, "done");
                    // A sample keeps nothing; a person's app is saved as its next version.
                    if self.sample.is_some() {
                        break 'round (
                            RoundEnd::Judged(decision),
                            Next::Finish(Finish::Passed {
                                version: 0,
                                reply: "It built the app and passed every check.".into(),
                            }),
                        );
                    }
                    self.step("Save the version", "run");
                    match self.commit(app_id, base, plan, &evaluation, round).await {
                        Ok(finish) => {
                            self.step("Save the version", "done");
                            break 'round (RoundEnd::Judged(decision), Next::Finish(finish));
                        }
                        Err(e) => {
                            self.step("Save the version", "fail");
                            let kept = self
                                .keep_draft(app_id, base.tree.clone(), base.version)
                                .await;
                            break 'round ended(Finish::Failed {
                                reply: format!(
                                    "{}{}",
                                    e.message,
                                    if kept { " The draft is kept." } else { "" }
                                ),
                            });
                        }
                    }
                }
                self.step(check_label, "fail");
                if round >= rounds {
                    let finish = match &decision {
                        Decision::Manifest(problem) => Finish::Failed {
                            reply: problem.clone(),
                        },
                        Decision::Checks | Decision::Passed => {
                            let kept = self
                                .keep_draft(app_id, base.tree.clone(), base.version)
                                .await;
                            Finish::Failed {
                                reply: format!(
                                    "{}{}",
                                    failed_reply(&evaluation, rounds, kept),
                                    failures
                                        .iter()
                                        .max_by_key(|(_, n)| *n)
                                        .map(|(id, n)| {
                                            format!(" {id} failed in {n} of {} rounds.", round + 1)
                                        })
                                        .unwrap_or_default()
                                ),
                            }
                        }
                    };
                    break 'round (RoundEnd::Judged(decision), Next::Finish(finish));
                }
                let mut correction = match &decision {
                    Decision::Manifest(problem) => problem.clone(),
                    Decision::Checks | Decision::Passed => {
                        evaluation.text_with(self.assist().short_output)
                    }
                };
                if recover_timeout {
                    correction.push_str("\nThe previous build turn stopped after a timeout or repeated tool calls. The workspace files are preserved. Fix the reported failures using the files already present, then end this turn so the builder can check again. Do not repeat an unproductive tool call.");
                }
                if self.assist().repeat_warning {
                    for notice in repeat_notices {
                        correction.push('\n');
                        correction.push_str(&notice.sentence());
                        match self.hint_for(base, &notice).await {
                            Ok(Some(hint)) => {
                                correction.push('\n');
                                correction.push_str(&hint);
                            }
                            Ok(None) => {}
                            Err(stop) => {
                                let kept = self
                                    .keep_draft(app_id, base.tree.clone(), base.version)
                                    .await;
                                break 'round ended(self.stop_reply(stop, kept));
                            }
                        }
                    }
                }
                (
                    RoundEnd::Judged(decision),
                    Next::Correct {
                        message: correction,
                        fresh: recover_timeout,
                    },
                )
            };
            self.record_round(round, rounds, failing, &end).await;
            match next {
                Next::Finish(finish) => break finish,
                Next::Correct {
                    message: next_message,
                    fresh: next_fresh,
                } => {
                    message = next_message;
                    fresh = next_fresh;
                    round += 1;
                }
            }
        };
        if let Some(live) = live {
            self.end_session(live).await;
        }
        finish
    }

    /// The one `round` record of an entered round: in the build's events and, for a person's
    /// build, in its `rounds.jsonl`.
    async fn record_round(&self, n: u32, of: u32, failing: Vec<Value>, end: &RoundEnd) {
        let record = json!({"n": n, "of": of, "failing": failing, "decision": end.word()});
        self.log.emit("round", record.clone());
        if self.sample.is_some() {
            return;
        }
        let path = dir_of(&self.core, &self.build_id()).join("rounds.jsonl");
        let result = rootfs::blocking::run(move || -> std::io::Result<()> {
            let mut file = rootfs::local::open_append(&path, 0o644)?;
            writeln!(file, "{record}")
        })
        .await;
        if let Err(e) | Ok(Err(e)) = result.map_err(std::io::Error::other) {
            tracing::warn!("a round record could not be saved: {e}");
        }
    }

    /// Saves the workspace as `drafts/<build_id>`; false when there is nothing to keep.
    async fn keep_draft(
        &self,
        app_id: &str,
        tree: Arc<dyn rootfs::Dir>,
        base: Option<u32>,
    ) -> bool {
        if self.sample.is_some() {
            return false;
        }
        let store = self.core.store.clone();
        let (app_id, build_id) = (app_id.to_owned(), self.build_id());
        let request = lock(&self.meta).request.clone();
        let mode = self.mode;
        let saved = rootfs::blocking::run(move || -> Result<bool, store::Error> {
            let bundle = Bundle::from_tree(&*tree)?;
            if bundle.is_empty() {
                return Ok(false);
            }
            let repo = match store.app(&app_id) {
                Ok(repo) => repo,
                Err(_) => store.create_app(&app_id)?,
            };
            let first = request.lines().next().unwrap_or("").trim().to_owned();
            repo.save_draft(
                &build_id,
                &bundle,
                &format!("Draft of build {build_id}: {first}"),
                base,
                mode,
            )?;
            Ok(true)
        })
        .await;
        match saved {
            Ok(Ok(kept)) => kept,
            Ok(Err(e)) => {
                tracing::warn!("a draft could not be kept: {e}");
                false
            }
            Err(e) => {
                tracing::warn!("a draft could not be kept: {e}");
                false
            }
        }
    }

    async fn commit(
        &self,
        app_id: &str,
        base: &Base,
        plan: &Value,
        evaluation: &Evaluation,
        rounds_used: u32,
    ) -> ApiResult<Finish> {
        let results: Vec<Value> = evaluation
            .report
            .results
            .iter()
            .map(|r| json!({"id": r.id, "result": status_word(r.status), "output": output_of(r)}))
            .collect();
        let total = results.len();
        let request = lock(&self.meta).request.clone();
        let job = CommitJob {
            store: self.core.store.clone(),
            app_id: app_id.to_owned(),
            tree: base.tree.clone(),
            request,
            results,
            plan: plan.clone(),
            baselines: self
                .core
                .load_state(app_id)
                .await
                .map(|s| s.baselines)
                .unwrap_or_default(),
            rounds: rounds_used,
            mode: self.mode,
        };
        let info = blocking(move || job.run()).await?;
        Ok(Finish::Passed {
            version: info.n,
            reply: format!(
                "Version {} is ready. It passed all {total} checks{}.",
                info.n,
                after_rounds(rounds_used)
            ),
        })
    }
}

fn failed_reply(evaluation: &Evaluation, rounds: u32, kept: bool) -> String {
    let failing: Vec<&str> = evaluation
        .report
        .results
        .iter()
        .filter(|r| r.status == checks::Status::Fail)
        .map(|r| r.id)
        .collect();
    format!(
        "The checks still fail{}: {}.{} You can rephrase the request, switch provider, or keep the draft.",
        after_rounds(rounds),
        failing.join(", "),
        if kept { " The draft is kept." } else { "" }
    )
}

struct CommitJob {
    store: Store,
    app_id: String,
    tree: Arc<dyn rootfs::Dir>,
    request: String,
    results: Vec<Value>,
    plan: Value,
    baselines: BTreeMap<String, Value>,
    rounds: u32,
    mode: PageMode,
}

impl CommitJob {
    /// Adds the builder's files to the workspace's bundle and commits it as the next version.
    fn run(self) -> Result<VersionInfo, store::Error> {
        let repo = match self.store.app(&self.app_id) {
            Ok(repo) => repo,
            Err(_) => self.store.create_app(&self.app_id)?,
        };
        let mut bundle = Bundle::from_tree(&*self.tree)?;
        let n = repo.next_version()?;
        let mut app_json: Value = bundle
            .get("app.json")
            .and_then(|b| serde_json::from_slice(b).ok())
            .ok_or_else(|| store::Error::Invalid("app.json is missing".into()))?;
        app_json["version"] = json!(n);
        bundle.insert("app.json", serde_json::to_vec_pretty(&app_json)?)?;
        let files: BTreeMap<String, Vec<u8>> = bundle
            .iter()
            .map(|(k, v)| (k.to_owned(), v.to_vec()))
            .collect();
        let page = harness::page::compose(&files)
            .map_err(|e| store::Error::Invalid(format!("the page could not be composed: {e}")))?;
        bundle.insert(".build/page.html", page.into_bytes())?;
        bundle.insert(
            ".build/checks.json",
            serde_json::to_vec_pretty(&json!({"results": self.results, "rounds": self.rounds}))?,
        )?;
        bundle.insert(
            ".build/readback.json",
            serde_json::to_vec_pretty(&self.baselines)?,
        )?;
        bundle.insert(".build/plan.json", serde_json::to_vec_pretty(&self.plan)?)?;
        let passed = self
            .results
            .iter()
            .filter(|r| r["result"] == "pass")
            .count();
        let summary = json!({
            "name": app_json["name"], "icon": app_json["icon"], "request": self.request,
            "checks": {"passed": passed, "total": self.results.len()}, "rounds": self.rounds,
        });
        repo.commit_version(&bundle, &self.request, &summary, self.mode)
    }
}

/// A script file of the qualification tests and the helper, read on a worker thread.
pub(crate) async fn load_script(path: PathBuf) -> Result<Script, String> {
    rootfs::blocking::run(move || Script::load(&path))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

/// One sample to build without a person: what, by which agent, in which page mode.
pub struct SampleBuild {
    pub sample: qualify::Sample,
    /// Correction rounds allowed after the first build turn.
    pub rounds: u32,
    pub route: Route,
    /// Whose model-assist profile the build uses.
    pub assist: Provider,
    pub mode: PageMode,
    /// The helper's script in the qualification tests, in place of a signed-in helper.
    pub helper_script: Option<PathBuf>,
    /// The helper hints given so far, shared across the samples of one run.
    pub hints_used: Arc<AtomicU32>,
    /// Where the build's events go, so a failed sample can be read afterwards; none: kept in
    /// memory only.
    pub log: Option<PathBuf>,
}

/// How a sample build ended, as its log's `done` event says, and each of its rounds as the build
/// recorded it (`round` events: the failing checks and the round's decision).
pub struct SampleOutcome {
    pub verdict: qualify::SampleVerdict,
    /// The build was stopped before it ended on its own.
    pub cancelled: bool,
    pub rounds: Vec<Value>,
    /// Whether every event, `done` among them, reached the log file; `Err` says why not.
    pub written: Result<(), String>,
}

/// Waits off the executor until the log's writer has put every event on disk.
async fn written(log: &Arc<EventLog>) -> Result<(), String> {
    let log = log.clone();
    match rootfs::blocking::run(move || log.wait_written()).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(format!("The build's log could not be written: {e}")),
        Err(e) => Err(format!("The builder's worker stopped: {e}")),
    }
}

/// Builds one sample through the same loop as a person's build (architecture sections 13 and
/// 14): the sample's regression home in place of the person's, the plan confirmed without a
/// person, the same correction rounds and checks, and nothing stored. `cancel` stops it.
pub async fn build_sample(
    core: &Arc<Core>,
    build: SampleBuild,
    cancel: CancellationToken,
) -> SampleOutcome {
    let log = EventLog::create(build.log.as_deref());
    let expected = build.sample.expected;
    let (finish, rounds_used) = Box::pin(drive_sample(core, build, cancel, &log)).await;
    // The one end of a sample build, whichever way it ended: the verdict, the `done` event
    // that states it, and the log's writer finished.
    let cancelled = matches!(finish, Finish::Cancelled { .. });
    let build_state = finish.state();
    let ended = match finish {
        Finish::Passed { reply, .. } => crate::qualification::Ended::Passed(reply),
        Finish::Declined { reply } => crate::qualification::Ended::Declined(reply),
        Finish::Failed { reply } | Finish::Cancelled { reply } => {
            crate::qualification::Ended::Failed(reply)
        }
    };
    let verdict = crate::qualification::verdict(expected, ended, rounds_used);
    let result = match (cancelled, verdict.passed) {
        (true, _) => "cancelled",
        (false, true) => "passed",
        (false, false) => "failed",
    };
    log.emit(
        "done",
        json!({"result": result, "build": build_state, "reply": verdict.detail}),
    );
    log.close();
    let written = written(&log).await;
    let rounds = log
        .all()
        .into_iter()
        .filter(|(name, _)| name == "round")
        .map(|(_, data)| data)
        .collect();
    SampleOutcome {
        verdict,
        cancelled,
        rounds,
        written,
    }
}

/// Runs a sample build to its end: how it ended and the rounds it entered.
async fn drive_sample(
    core: &Arc<Core>,
    build: SampleBuild,
    cancel: CancellationToken,
    log: &Arc<EventLog>,
) -> (Finish, u32) {
    let home = match crate::qualification::regression_home(core, &build.sample).await {
        Ok(home) => home,
        Err(reply) => return (Finish::Failed { reply }, 0),
    };
    let mut settings = core.load_settings().await.unwrap_or_default();
    settings.rounds = u8::try_from(build.rounds).unwrap_or(u8::MAX);
    settings.caps = store::Caps::default();
    settings.provider = Some(build.assist);
    let id = build.sample.id.clone();
    let meta = Meta {
        build_id: uuid::Uuid::new_v4().simple().to_string(),
        app_id: id.clone(),
        request: build.sample.prompt.clone(),
        provider: build.route.name().into(),
        state: "planning".into(),
        started: epoch_now(),
        seconds: 0,
        version: None,
        new_app: true,
        mode: build.mode,
        sample: Some(id),
        user: String::new(),
        user_id: String::new(),
        rounds: 0,
        tokens_in: 0,
        tokens_out: 0,
        cost: None,
        currency: None,
    };
    let run = Run {
        core: core.clone(),
        log: log.clone(),
        meta: Mutex::new(meta),
        cancel,
        waiting: Arc::default(),
        started: Instant::now(),
        settings,
        route: build.route,
        totals: Mutex::new(Totals::default()),
        month: store::MonthTotals::default(),
        space: Mutex::new(None),
        home: home.mock.clone(),
        mode: build.mode,
        sample: Some(SampleSpec {
            sample_checks: crate::qualification::sample_checks(&build.sample),
            sample: build.sample,
            home,
            helper_script: build.helper_script,
        }),
        hints_used: build.hints_used,
    };
    let finish = Box::pin(run.drive()).await;
    let rounds_used = lock(&run.meta).rounds;
    run.remove_workspace().await;
    if let Some(spec) = run.sample {
        spec.home.mcp.shutdown().await;
    }
    (finish, rounds_used)
}
