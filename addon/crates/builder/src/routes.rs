//! The builder's HTTP API (architecture section 15), apart from the providers and settings
//! routes in `routes_settings`.

use std::sync::Arc;

use axum::Json;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get, post, put};
use axum::{Router, middleware};
use ha::{HomeAssistant as _, Mode};
use serde::Deserialize;
use serde_json::{Value, json};
use store::{Rev, diff_manifests};

use crate::asks;
use crate::auth::{self, Identity};
use crate::build::{self, StartBody};
use crate::checks_engine::build_catalogue;
use crate::error::{Action, ApiError, ApiResult};
use crate::publish::{self, PublishBody};
use crate::state::{Core, blocking};
use crate::util::{iso_at, iso_now, mask, title_of};
use crate::{peer, plan, preview, regression, routes_settings, sse, summary, ui};

type Shared = State<Arc<Core>>;

/// Who may call a route. One middleware (`auth::guard`) enforces the class of the row a request
/// matched, before the handler reads a word of it: [`Access::Public`] passes unchecked, every
/// other class needs a signed-in person, [`Access::Builder`] and the rows below it also need the
/// right to build (an admin always has it), and the last two narrow it further. What a handler
/// returns to a builder is cut to what is theirs; a handler's own check of its row is a second
/// layer. `tests/routes.rs` calls every row as every kind of person to prove it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Anyone, signed in or not: the health check, the sign-in, the page and its files.
    Public,
    /// Any signed-in person, builder or not.
    Person,
    /// A person who may build. What they get back is limited to what is theirs.
    Builder,
    /// The person who started the build or app the path names, and admins.
    Owner(Of),
    /// Admins only.
    Admin,
}

/// The kind of thing an [`Access::Owner`] row is about. Each kind has its path parameter and
/// one resolver that says who owns what the parameter names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Of {
    /// A build, named by `{build_id}`; its starter owns it.
    Build,
}

impl Of {
    /// The name of the path parameter that holds the id.
    #[must_use]
    pub const fn param(self) -> &'static str {
        match self {
            Self::Build => "build_id",
        }
    }

    /// Lets `who` act on what the id names.
    ///
    /// # Errors
    /// The thing does not exist (404), or `who` neither owns it nor is an admin (403).
    pub async fn authorize(self, core: &Arc<Core>, who: &Identity, id: &str) -> ApiResult<()> {
        match self {
            Self::Build => build::authorize(core, who, id).await,
        }
    }
}

/// The method a row answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Get,
    Post,
    Put,
}

impl Verb {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
        }
    }

    /// The verb a request with this method is served as: HEAD is answered by the GET handler,
    /// so it is a GET here; any method the table has no verb for is `None`.
    #[must_use]
    pub fn of(method: &axum::http::Method) -> Option<Self> {
        match *method {
            axum::http::Method::GET | axum::http::Method::HEAD => Some(Self::Get),
            axum::http::Method::POST => Some(Self::Post),
            axum::http::Method::PUT => Some(Self::Put),
            _ => None,
        }
    }
}

/// One route of the API: what it answers, to whom, and the handler.
pub struct Route {
    pub verb: Verb,
    pub path: &'static str,
    pub access: Access,
    /// The handler, as the method router that answers this row's verb.
    pub mount: fn() -> MethodRouter<Arc<Core>>,
}

const fn row(
    verb: Verb,
    path: &'static str,
    access: Access,
    mount: fn() -> MethodRouter<Arc<Core>>,
) -> Route {
    Route {
        verb,
        path,
        access,
        mount,
    }
}

/// Every route the builder answers, the page and its files and the paths that answer "no such
/// route" included. The router is made from this table and from nothing else, and a request
/// that matches no row of it is refused whatever else the router holds (`auth::guard`).
pub static ROUTES: &[Route] = &[
    // The page and its files: static, and they hold nothing of anyone's.
    row(Verb::Get, "/", Access::Public, || get(ui::serve)),
    row(Verb::Get, "/{*file}", Access::Public, || get(ui::serve)),
    // A path of the API that has no row of its own.
    row(Verb::Get, "/api/{*unknown}", Access::Builder, || {
        get(no_such_route)
    }),
    row(Verb::Get, "/api/health", Access::Public, || get(health)),
    row(Verb::Get, "/auth/login", Access::Public, || {
        get(auth::login)
    }),
    row(Verb::Get, "/auth/callback", Access::Public, || {
        get(auth::callback)
    }),
    row(Verb::Get, "/api/session", Access::Person, || get(session)),
    row(Verb::Get, "/api/apps", Access::Builder, || get(list_apps)),
    row(Verb::Post, "/api/apps", Access::Builder, || {
        post(create_app)
    }),
    row(Verb::Get, "/api/apps/{id}", Access::Builder, || {
        get(get_app)
    }),
    row(Verb::Post, "/api/apps/{id}/builds", Access::Builder, || {
        post(create_build)
    }),
    row(
        Verb::Get,
        "/api/builds/{build_id}/events",
        Access::Owner(Of::Build),
        || get(build_events),
    ),
    row(
        Verb::Post,
        "/api/builds/{build_id}/cancel",
        Access::Owner(Of::Build),
        || post(cancel_build),
    ),
    row(
        Verb::Get,
        "/api/builds/{build_id}/plan",
        Access::Owner(Of::Build),
        || get(get_plan),
    ),
    row(
        Verb::Post,
        "/api/builds/{build_id}/plan",
        Access::Owner(Of::Build),
        || post(confirm_plan),
    ),
    row(
        Verb::Get,
        "/api/apps/{id}/versions/{n}",
        Access::Builder,
        || get(version_detail),
    ),
    row(
        Verb::Get,
        "/api/apps/{id}/versions/{n}/page",
        Access::Builder,
        || get(version_page),
    ),
    row(
        Verb::Get,
        "/api/apps/{id}/versions/{n}/preview",
        Access::Builder,
        || get(version_preview),
    ),
    row(Verb::Get, "/api/apps/{id}/activity", Access::Admin, || {
        get(activity)
    }),
    row(Verb::Get, "/api/apps/{id}/qr.svg", Access::Builder, || {
        get(qr)
    }),
    row(Verb::Post, "/api/apps/{id}/publish", Access::Admin, || {
        post(publish_app)
    }),
    row(Verb::Post, "/api/apps/{id}/access", Access::Admin, || {
        post(set_access)
    }),
    row(Verb::Post, "/api/apps/{id}/rollback", Access::Admin, || {
        post(rollback)
    }),
    row(
        Verb::Post,
        "/api/apps/{id}/unpublish",
        Access::Admin,
        || post(unpublish),
    ),
    row(Verb::Post, "/api/apps/{id}/delete", Access::Admin, || {
        post(delete_app)
    }),
    row(Verb::Get, "/api/regression", Access::Admin, || {
        get(regression_status)
    }),
    row(Verb::Post, "/api/regression", Access::Admin, || {
        post(start_regression)
    }),
    row(Verb::Post, "/api/regression/cancel", Access::Admin, || {
        post(cancel_regression)
    }),
    row(
        Verb::Get,
        "/api/regression/logs/{run}/{key}",
        Access::Admin,
        || get(regression_log),
    ),
    row(Verb::Get, "/api/users", Access::Admin, || get(users)),
    row(Verb::Get, "/api/library", Access::Builder, || get(library)),
    row(Verb::Get, "/api/library/scan", Access::Builder, || {
        get(scan)
    }),
    row(Verb::Get, "/api/entities", Access::Builder, || {
        get(entities)
    }),
    row(Verb::Get, "/api/usage", Access::Builder, || get(usage)),
    row(Verb::Get, "/api/diagnostics", Access::Admin, || {
        get(diagnostics)
    }),
    row(Verb::Get, "/api/settings", Access::Builder, || {
        get(routes_settings::get_settings)
    }),
    row(Verb::Put, "/api/settings", Access::Admin, || {
        put(routes_settings::put_settings)
    }),
    row(Verb::Get, "/api/providers", Access::Builder, || {
        get(routes_settings::providers)
    }),
    row(
        Verb::Post,
        "/api/providers/claude/login",
        Access::Admin,
        || post(routes_settings::claude_login),
    ),
    row(
        Verb::Get,
        "/api/providers/claude/terminal",
        Access::Admin,
        || get(routes_settings::claude_terminal),
    ),
    row(
        Verb::Post,
        "/api/providers/codex/login",
        Access::Admin,
        || post(routes_settings::codex_login),
    ),
    row(Verb::Post, "/api/providers/local", Access::Admin, || {
        post(routes_settings::local_model)
    }),
    row(Verb::Get, "/api/providers/events", Access::Builder, || {
        get(routes_settings::events)
    }),
    row(
        Verb::Post,
        "/api/providers/{id}/logout",
        Access::Admin,
        || post(routes_settings::logout),
    ),
    row(
        Verb::Post,
        "/api/providers/{id}/test",
        Access::Admin,
        || post(routes_settings::test),
    ),
];

/// What a listener other than the builder's own asks of every request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListenerAccess {
    /// The bearer token that was made for one agent run and stops working when the run ends.
    RunToken,
}

/// A socket the add-on listens on besides the builder's HTTP API, whose requests the route
/// table does not see.
#[derive(Debug, Clone, Copy)]
pub struct Listener {
    pub name: &'static str,
    /// The source file that binds it, relative to `addon/crates`.
    pub site: &'static str,
    pub access: ListenerAccess,
}

/// Every other listener. `tests/routes.rs` fails on a socket that is bound anywhere else, and
/// calls each listener as a caller without its credential.
pub static LISTENERS: &[Listener] = &[Listener {
    name: "the agents' MCP server, on loopback",
    site: "agents/src/mcp.rs",
    access: ListenerAccess::RunToken,
}];

/// The row a request is answered by: the one for the matched path and the verb of the method.
/// `None` when the table has no such row, which the guard refuses.
#[must_use]
pub fn route_of(method: &axum::http::Method, path: Option<&str>) -> Option<&'static Route> {
    let (verb, path) = (Verb::of(method)?, path?);
    ROUTES.iter().find(|r| r.path == path && r.verb == verb)
}

/// The handlers of the table, each on its path and nothing else: no access check yet.
pub fn table_router() -> Router<Arc<Core>> {
    ROUTES.iter().fold(Router::new(), |router, row| {
        router.route(row.path, (row.mount)())
    })
}

/// `router` behind the checks every request passes: the Supervisor peer, then the guard that
/// enforces the access class of the matched row. Whatever `router` holds, a request that is not
/// a row of the table is refused here.
pub fn guarded(router: Router<Arc<Core>>, core: Arc<Core>) -> Router {
    let supervisor = core.cfg.mode == Mode::Supervisor;
    router
        .layer(middleware::from_fn_with_state(core.clone(), auth::guard))
        .layer(middleware::from_fn_with_state(supervisor, peer::guard))
        .with_state(core)
}

pub fn router(core: Arc<Core>) -> Router {
    guarded(table_router(), core)
}

/// What the `/api/{*unknown}` row answers: the same for everyone who may build.
async fn no_such_route() -> ApiError {
    ApiError::not_found("not_found", "The builder has no such route.")
}

async fn health(State(core): Shared) -> Json<Value> {
    Json(json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "mode": mode_word(&core),
        "home_assistant": core.ha.is_connected(),
    }))
}

fn mode_word(core: &Core) -> &'static str {
    match core.cfg.mode {
        Mode::Supervisor => "supervisor",
        Mode::Container => "container",
    }
}

async fn session(
    State(core): Shared,
    Extension(who): Extension<Identity>,
) -> ApiResult<Json<Value>> {
    // The integration may have been added since the last health check: ask again rather than
    // show the banner until the next pass.
    if core.integration_missing() {
        crate::health::probe_integration(&core).await;
    }
    let mut faults = core.faults();
    if !core.integration_missing() {
        faults.retain(|f| f.code != "integration_missing");
    }
    if !core.ha.is_connected() {
        faults.push(crate::state::Fault {
            code: "ha_unreachable".into(),
            message: "The builder cannot reach Home Assistant right now.".into(),
            action: Some(Action::op("Try again", "retry")),
            issue_id: None,
        });
    }
    Ok(Json(json!({
        "user": {"id": who.id, "name": who.name, "is_admin": who.is_admin},
        "can_build": auth::can_build(&core, &who).await,
        "can_publish": who.is_admin,
        "mode": mode_word(&core),
        "integration": if core.integration_missing() { "missing" } else { "ok" },
        "first_run": crate::providers::first_run(&core).await,
        "ha_url": core.ha_url(),
        "faults": faults,
    })))
}

// ---- apps ----

fn version_request(v: &store::VersionInfo) -> String {
    v.summary["request"].as_str().map_or_else(
        || {
            v.message
                .split_once(": ")
                .map_or(v.message.clone(), |(_, r)| r.to_owned())
        },
        str::to_owned,
    )
}

/// `{name, icon}` of the newest version, else `None`.
fn identity_of(versions: &[store::VersionInfo]) -> Option<(String, String)> {
    let last = versions.last()?;
    Some((
        last.summary["name"].as_str()?.to_owned(),
        last.summary["icon"]
            .as_str()
            .unwrap_or("mdi:application-outline")
            .to_owned(),
    ))
}

/// The mode of the newest version, which a change starts from; widgets while there is none.
fn current_mode(versions: &[store::VersionInfo]) -> store::PageMode {
    versions.last().map(|v| v.mode).unwrap_or_default()
}

async fn list_apps(
    State(core): Shared,
    Extension(who): Extension<Identity>,
) -> ApiResult<Json<Value>> {
    let store = core.store.clone();
    let mut apps = blocking(move || {
        let mut out = Vec::new();
        for id in store.app_ids()? {
            let versions = store.app(&id)?.versions()?;
            let state = store.load_state(&id)?;
            let (name, icon) = identity_of(&versions)
                .unwrap_or_else(|| (id.clone(), "mdi:application-outline".into()));
            out.push(json!({
                "id": id, "name": name, "icon": icon,
                "versions": versions.iter().map(|v| v.n).collect::<Vec<_>>(),
                "live": state.live_version, "access": state.access,
                "mode": current_mode(&versions).as_str(),
            }));
        }
        Ok(out)
    })
    .await?;
    if let Some(running) = build::active_app(&core)
        && !apps.iter().any(|a| a["id"] == running.as_str())
    {
        let (c, app) = (core.clone(), running.clone());
        // The words of a request belong to the person who wrote it, and to admins.
        let request = blocking(move || {
            Ok(build::all_metas(&c)
                .into_iter()
                .rev()
                .find(|m| m.app_id == app)
                .filter(|m| build::may_read(&who, m))
                .map(|m| m.request))
        })
        .await?;
        apps.push(json!({
            "id": running,
            "name": request.as_deref().map_or_else(|| "A new app".to_owned(), title_of),
            "icon": "mdi:application-outline",
            "versions": [], "live": null, "access": "admins", "mode": "widgets",
        }));
    }
    Ok(Json(Value::Array(apps)))
}

async fn create_app(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Json(body): Json<StartBody>,
) -> ApiResult<Json<Value>> {
    let sample = body.sample_id.clone();
    let (app_id, build_id, mode) = build::start(&core, None, body, &who).await?;
    publish::audit(
        &core,
        &who,
        "build",
        &app_id,
        json!({"build_id": build_id, "sample": sample}),
    )
    .await;
    Ok(Json(
        json!({"app_id": app_id, "build_id": build_id, "mode": mode.as_str()}),
    ))
}

async fn create_build(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Path(id): Path<String>,
    Json(body): Json<StartBody>,
) -> ApiResult<Json<Value>> {
    let known = {
        let store = core.store.clone();
        let id = id.clone();
        blocking(move || Ok(store.app(&id).is_ok())).await?
    };
    if !known {
        return Err(ApiError::not_found(
            "not_found",
            "The builder has no such app.",
        ));
    }
    let (app_id, build_id, mode) = build::start(&core, Some(&id), body, &who).await?;
    publish::audit(
        &core,
        &who,
        "build",
        &app_id,
        json!({"build_id": build_id, "mode": mode.as_str()}),
    )
    .await;
    Ok(Json(json!({"build_id": build_id, "mode": mode.as_str()})))
}

#[expect(
    clippy::cast_precision_loss,
    reason = "epoch seconds are exact in an f64"
)]
async fn get_app(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    core.store.app_dir(&id)?;
    let store = core.store.clone();
    let id2 = id.clone();
    let found = blocking(move || match store.app(&id2) {
        Ok(repo) => Ok(Some((repo.versions()?, store.load_state(&id2)?))),
        Err(store::Error::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    })
    .await?;
    // The words of a request belong to the person who wrote it, and to admins: they are in the
    // thread and in the version list, and both are cut to what `who` may read.
    let (thread, readable) = {
        let (c, app, me) = (core.clone(), id.clone(), who.clone());
        blocking(move || {
            let readable: std::collections::BTreeSet<u32> = build::all_metas(&c)
                .into_iter()
                .filter(|m| m.app_id == app && build::may_read(&me, m))
                .filter_map(|m| m.version)
                .collect();
            Ok((build::thread(&c, &me, &app), readable))
        })
        .await?
    };
    if let Some((versions, state)) = found {
        let (name, icon) = identity_of(&versions).unwrap_or_else(|| {
            let request = thread
                .first()
                .and_then(|t| t["request"].as_str())
                .unwrap_or_default();
            (title_of(request), "mdi:application-outline".into())
        });
        return Ok(Json(json!({
            "id": id, "name": name, "icon": icon, "mode": current_mode(&versions).as_str(),
            "versions": versions.iter().map(|v| json!({"n": v.n, "at": iso_at(v.at as f64), "request": if who.is_admin || readable.contains(&v.n) { version_request(v) } else { String::new() }, "mode": v.mode.as_str()})).collect::<Vec<_>>(),
            "live": state.live_version, "access": state.access, "users": state.users,
            "grants": state.grants, "thread": thread,
        })));
    }
    let Some(first) = thread.first() else {
        return Err(ApiError::not_found(
            "not_found",
            "The builder has no such app.",
        ));
    };
    Ok(Json(json!({
        "id": id, "name": title_of(first["request"].as_str().unwrap_or_default()),
        "icon": "mdi:application-outline", "mode": "widgets", "versions": [], "live": null,
        "access": "admins", "users": [], "grants": [], "thread": thread,
    })))
}

// ---- builds ----

async fn build_events(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Path(build_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(error) = build::authorize(&core, &who, &build_id).await {
        return error.into_response();
    }
    match build::log_of_async(&core, &build_id).await {
        Ok(Some(log)) => sse::from_log(log, sse::resume_index(&headers)).into_response(),
        Ok(None) => {
            ApiError::not_found("not_found", "The builder has no such build.").into_response()
        }
        Err(error) => error.into_response(),
    }
}

async fn cancel_build(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Path(build_id): Path<String>,
) -> ApiResult<Json<Value>> {
    build::authorize(&core, &who, &build_id).await?;
    build::cancel(&core, &build_id)?;
    publish::audit(&core, &who, "cancel", "", json!({"build_id": build_id})).await;
    Ok(Json(json!({})))
}

async fn get_plan(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Path(build_id): Path<String>,
) -> ApiResult<Json<Value>> {
    build::authorize(&core, &who, &build_id).await?;
    build::plan_of_async(&core, &build_id)
        .await
        .map(Json)
        .ok_or_else(|| ApiError::not_found("no_plan", "This build has no plan yet."))
}

#[derive(Deserialize)]
struct PlanBody {
    #[serde(default)]
    entities: Vec<Value>,
    #[serde(default)]
    manifest: Value,
}

async fn confirm_plan(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Path(build_id): Path<String>,
    Json(body): Json<PlanBody>,
) -> ApiResult<Json<Value>> {
    build::authorize(&core, &who, &build_id).await?;
    build::confirm_plan(&core, &build_id, &body.entities, &body.manifest).await?;
    publish::audit(
        &core,
        &who,
        "confirm_plan",
        "",
        json!({"build_id": build_id}),
    )
    .await;
    Ok(Json(json!({})))
}

// ---- versions ----

struct VersionFiles {
    app_json: Value,
    checks: Value,
    plan: Value,
    acceptance: Value,
    mode: store::PageMode,
}

async fn load_files(core: &Core, id: &str, n: u32) -> ApiResult<VersionFiles> {
    let store = core.store.clone();
    let id = id.to_owned();
    blocking(move || {
        let repo = store.app(&id)?;
        let bundle = repo.bundle_at(&Rev::Version(n))?;
        let mode = repo.version(n)?.mode;
        let read = |path: &str| -> Value {
            bundle
                .get(path)
                .and_then(|b| serde_json::from_slice(b).ok())
                .unwrap_or(Value::Null)
        };
        let app_json = read("app.json");
        if app_json.is_null() {
            return Err(store::Error::NotFound(format!("version {n}")));
        }
        Ok(VersionFiles {
            app_json,
            checks: read(".build/checks.json"),
            plan: read(".build/plan.json"),
            acceptance: read("tests/acceptance.json"),
            mode,
        })
    })
    .await
}

fn acceptance_rows(files: &VersionFiles) -> Vec<Value> {
    let overall = files.checks["results"]
        .as_array()
        .and_then(|r| r.iter().find(|c| c["id"] == "acceptance"))
        .and_then(|c| c["result"].as_str())
        .unwrap_or("not_run")
        .to_owned();
    files.acceptance["tests"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| {
            let calls = t["expect"]["calls"].as_array().cloned().unwrap_or_default();
            let first = calls.first();
            let mut row = json!({
                "when": t["name"],
                "then": first.map_or_else(
                    || "the page shows what it should".to_owned(),
                    |c| format!("it calls {}", c["service"].as_str().unwrap_or("a service")),
                ),
                "result": overall,
            });
            if let Some(c) = first {
                row["call"] = c["service"].clone();
                if !c["target"].is_null() {
                    row["target"] = c["target"].clone();
                }
            }
            if let Some(f) = t["expect"]["forbid"].as_array().filter(|f| !f.is_empty()) {
                row["forbid"] = json!(f);
            }
            row
        })
        .collect()
}

async fn version_detail(
    State(core): Shared,
    Path((id, n)): Path<(String, u32)>,
) -> ApiResult<Json<Value>> {
    let files = load_files(&core, &id, n).await.map_err(not_found_version)?;
    let state = {
        let (store, app) = (core.store.clone(), id.clone());
        blocking(move || store.load_state(&app)).await?
    };
    let live_json = match state.live_version.filter(|l| *l != n) {
        Some(l) => Some(
            load_files(&core, &id, l)
                .await
                .map_err(not_found_version)?
                .app_json,
        ),
        None => None,
    };
    let diff = diff_manifests(live_json.as_ref(), &files.app_json, &state.grants);
    let is_live = state.live_version == Some(n);
    let live = if core.ha.is_connected() {
        ha::snapshot(&*core.ha).await.ok()
    } else {
        None
    };
    let reads: Vec<String> = files.app_json["access"]["reads"]
        .as_array()
        .map(|l| {
            l.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let counts = summary::counts(&reads, live.as_ref());
    let text = summary::sentence(&files.app_json["access"], &counts);
    let checks = files.checks["results"].clone();
    let added = if files.plan.is_null() {
        Vec::new()
    } else {
        summary::added_since_plan(&files.plan["manifest"]["access"], &files.app_json["access"])
    };
    let fresh = if is_live {
        Vec::new()
    } else {
        diff.fresh_grants.clone()
    };
    let manifest: manifest_rules::Access =
        serde_json::from_value(files.app_json["access"].clone()).unwrap_or_default();
    let catalogue = live
        .as_ref()
        .map(|l| build_catalogue(l, &core.library.platforms, &core.library.device_classes));
    let asks = asks::asks(
        &fresh,
        &asks::Context {
            access: &manifest,
            live: live.as_ref(),
            catalogue: catalogue.as_ref(),
        },
    );
    Ok(Json(json!({
        "mode": files.mode.as_str(),
        "manifest": files.app_json,
        "summary": text,
        "counts": counts,
        "diff_from_live": if live_json.is_some() { plan::diff_map(&diff) } else { Value::Null },
        "added_since_plan": added,
        "fresh_grants": fresh,
        "asks": asks,
        "checks": if checks.is_null() { json!([]) } else { checks },
        "acceptance": acceptance_rows(&files),
        "screenshots": [],
    })))
}

fn not_found_version(e: ApiError) -> ApiError {
    if e.status == StatusCode::NOT_FOUND {
        ApiError::not_found("version_not_found", "The builder has no such version.")
    } else {
        e
    }
}

async fn version_page(
    State(core): Shared,
    Path((id, n)): Path<(String, u32)>,
) -> ApiResult<Response> {
    core.store.app_dir(&id)?;
    let store = core.store.clone();
    let page = blocking(move || {
        store
            .app(&id)?
            .read_file(&Rev::Version(n), ".build/page.html")
    })
    .await
    .map_err(not_found_version)?
    .ok_or_else(|| ApiError::not_found("version_not_found", "The builder has no such version."))?;
    let mut response = page.into_response();
    let h = response.headers_mut();
    // The page is what an agent wrote and this is Home Assistant's origin: it is served as
    // text a browser will not render, and the UI reads it as text.
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'"),
    );
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"page.html\""),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

/// A browser's websocket carries an `Origin`; in a container install it must be this host.
pub fn origin_ok(core: &Core, headers: &HeaderMap) -> bool {
    if core.cfg.mode != Mode::Container {
        return true;
    }
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    match headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        None => true,
        Some(origin) => origin.split_once("://").map(|(_, h)| h) == host,
    }
}

async fn version_preview(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Path((id, n)): Path<(String, u32)>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    if !origin_ok(&core, &headers) {
        return Err(ApiError::forbidden(
            "origin_refused",
            "That page may not open the preview.",
        ));
    }
    core.store.app_dir(&id)?;
    let prepared = preview::prepare(&core, &id, n, &who)
        .await
        .map_err(not_found_version)?;
    Ok(ws
        .max_message_size(512 * 1024)
        .on_upgrade(move |socket| preview::serve(socket, prepared)))
}

// ---- publish and access ----

async fn publish_app(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Path(id): Path<String>,
    Json(body): Json<PublishBody>,
) -> ApiResult<Json<Value>> {
    who.require_admin()?;
    core.store.app_dir(&id)?;
    let record = publish::publish(&core, &id, &who, body, false).await?;
    Ok(Json(serde_json::to_value(record)?))
}

#[derive(Deserialize)]
struct AccessBody {
    access: ha::Access,
    #[serde(default)]
    users: Vec<String>,
}

async fn set_access(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Path(id): Path<String>,
    Json(body): Json<AccessBody>,
) -> ApiResult<Json<Value>> {
    who.require_admin()?;
    core.store.app_dir(&id)?;
    Ok(Json(
        publish::set_access(&core, &id, &who, body.access, body.users).await?,
    ))
}

#[derive(Deserialize)]
struct RollbackBody {
    version: u32,
}

async fn rollback(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Path(id): Path<String>,
    Json(body): Json<RollbackBody>,
) -> ApiResult<Json<Value>> {
    who.require_admin()?;
    core.store.app_dir(&id)?;
    let body = PublishBody {
        version: body.version,
        ..PublishBody::default()
    };
    let record = publish::publish(&core, &id, &who, body, true).await?;
    Ok(Json(serde_json::to_value(record)?))
}

async fn unpublish(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    who.require_admin()?;
    core.store.app_dir(&id)?;
    publish::unpublish(&core, &id, &who).await?;
    Ok(Json(json!({})))
}

async fn delete_app(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    who.require_admin()?;
    core.store.app_dir(&id)?;
    publish::delete(&core, &id, &who).await?;
    Ok(Json(json!({})))
}

async fn regression_status(
    State(core): Shared,
    Extension(who): Extension<Identity>,
) -> ApiResult<Json<Value>> {
    who.require_admin()?;
    Ok(Json(regression::status(&core).await))
}

async fn start_regression(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Json(body): Json<regression::RunBody>,
) -> ApiResult<Json<Value>> {
    who.require_admin()?;
    Ok(Json(regression::start(&core, body).await?))
}

async fn regression_log(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Path((run, key)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    who.require_admin()?;
    Ok(Json(regression::log(&core, &run, &key).await?))
}

async fn cancel_regression(
    State(core): Shared,
    Extension(who): Extension<Identity>,
) -> ApiResult<Json<Value>> {
    who.require_admin()?;
    regression::cancel(&core)?;
    Ok(Json(json!({})))
}

async fn activity(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    who.require_admin()?;
    let state = {
        let (store, app) = (core.store.clone(), id.clone());
        blocking(move || store.load_state(&app)).await?
    };
    if state.live_version.is_none() {
        return Ok(Json(json!({"entries": []})));
    }
    let entries = core.ha.admin_activity(&id, 100).await?;
    Ok(Json(json!({"entries": entries})))
}

#[derive(Deserialize)]
struct QrQuery {
    origin: Option<String>,
}

/// `scheme://host[:port]` and nothing else.
fn valid_origin(origin: &str) -> bool {
    let rest = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"));
    rest.is_some_and(|r| {
        !r.is_empty()
            && r.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']'))
    })
}

async fn qr(
    State(core): Shared,
    Path(id): Path<String>,
    Query(query): Query<QrQuery>,
) -> ApiResult<Response> {
    core.store.app_dir(&id)?;
    let origin = match core.cfg.mode {
        Mode::Container => core.ha_url().or(query.origin),
        Mode::Supervisor => query.origin.or_else(|| core.ha_url()),
    }
    .filter(|o| valid_origin(o))
    .ok_or_else(|| {
        ApiError::bad_request(
            "origin_missing",
            "The link needs the address you open Home Assistant at.",
        )
    })?;
    let link = format!("{origin}/ab-{id}");
    let qr_code = qrcode::QrCode::new(link.as_bytes())
        .map_err(|e| ApiError::internal(format!("The code could not be drawn: {e}")))?;
    let svg = qr_code
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(220, 220)
        .quiet_zone(true)
        .build();
    let mut response = svg.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("image/svg+xml"),
    );
    Ok(response)
}

// ---- home data ----

async fn users(State(core): Shared, Extension(who): Extension<Identity>) -> ApiResult<Json<Value>> {
    who.require_admin()?;
    let list = ha::selectable_users(&core.ha.users().await?);
    Ok(Json(Value::Array(
        list.iter()
            .map(|u| json!({"id": u.id, "name": u.name, "is_admin": u.is_admin()}))
            .collect(),
    )))
}

#[derive(Deserialize)]
struct LibraryQuery {
    app_id: Option<String>,
}

async fn library(State(core): Shared, Query(q): Query<LibraryQuery>) -> ApiResult<Json<Value>> {
    let c = core.clone();
    let sample = blocking(move || {
        Ok(q.app_id.and_then(|app| {
            build::all_metas(&c)
                .into_iter()
                .find(|m| m.app_id == app && m.sample.is_some())
                .and_then(|m| m.sample)
        }))
    })
    .await?;
    Ok(Json(core.library.api(sample.as_deref())))
}

async fn scan(State(core): Shared) -> ApiResult<Json<Value>> {
    let states = core.ha.states().await?;
    let registry = core.ha.entity_registry().await?;
    Ok(Json(core.library.scan(&states, &registry, &iso_now())))
}

#[derive(Deserialize)]
struct EntityQuery {
    #[serde(default)]
    q: String,
}

async fn entities(State(core): Shared, Query(query): Query<EntityQuery>) -> ApiResult<Json<Value>> {
    let needle = query.q.trim().to_lowercase();
    let live = ha::snapshot(&*core.ha).await?;
    let found: Vec<Value> = live
        .entities
        .values()
        .filter(|e| !e.disabled)
        .filter(|e| {
            needle.is_empty()
                || e.entity_id.to_lowercase().contains(&needle)
                || e.name
                    .as_deref()
                    .is_some_and(|n| n.to_lowercase().contains(&needle))
                || e.friendly_name
                    .as_deref()
                    .is_some_and(|n| n.to_lowercase().contains(&needle))
                || e.area
                    .as_deref()
                    .is_some_and(|n| n.to_lowercase().contains(&needle))
        })
        .take(20)
        .map(|e| {
            json!({
                "entity_id": e.entity_id,
                "name": e.name.clone().or_else(|| e.friendly_name.clone()),
                "area": e.area,
            })
        })
        .collect();
    Ok(Json(Value::Array(found)))
}

async fn usage(State(core): Shared, Extension(who): Extension<Identity>) -> ApiResult<Json<Value>> {
    let c = core.clone();
    let report = blocking(move || {
        let lines = c.store.read_usage()?;
        let month = store::month_totals(&lines, &crate::util::month_now());
        let (cost, currency) = match month.cost.iter().collect::<Vec<_>>().as_slice() {
            [(currency, amount)] => (json!(**amount), json!(currency)),
            _ => (Value::Null, json!("USD")),
        };
        // The month's totals are the household's; the list of builds is each person's own.
        let builds: Vec<Value> = lines
            .iter()
            .rev()
            .map(|l| (l, build::load_meta(&c, &l.build_id)))
            .filter(|(_, meta)| {
                who.is_admin || meta.as_ref().is_some_and(|m| build::may_read(&who, m))
            })
            .take(50)
            .map(|(l, meta)| {
                json!({
                    "build_id": l.build_id, "app_id": l.app_id, "at": l.at,
                    "seconds": meta.as_ref().map_or(0, |m| m.seconds),
                    "rounds": meta.as_ref().map_or(0, |m| m.rounds),
                    "tokens_in": l.input_tokens, "tokens_out": l.output_tokens, "cost": l.cost,
                })
            })
            .collect();
        Ok(json!({
            "month": {"tokens_in": month.tokens_in, "tokens_out": month.tokens_out, "cost": cost, "currency": currency},
            "builds": builds,
        }))
    })
    .await?;
    Ok(Json(report))
}

async fn diagnostics(
    State(core): Shared,
    Extension(who): Extension<Identity>,
) -> ApiResult<Json<Value>> {
    who.require_admin()?;
    let c = core.clone();
    let (settings, last) = blocking(move || {
        let settings = c.store.load_settings()?;
        let last = build::all_metas(&c).pop().map(|m| {
            let events = build::log_of(&c, &m.build_id)
                .map(|l| {
                    l.all()
                        .into_iter()
                        .map(|(e, d)| json!({"event": e, "data": d}))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let mut build = serde_json::to_value(&m).unwrap_or(Value::Null);
            if let Some(o) = build.as_object_mut() {
                o.remove("user");
            }
            json!({"build": build, "events": events})
        });
        Ok((settings, last))
    })
    .await?;
    let settings = serde_json::to_value(settings)?;
    let report = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "mode": mode_word(&core),
        "home_assistant": core.ha.is_connected(),
        "integration": if core.integration_missing() { "missing" } else { "ok" },
        "settings": settings,
        "providers": crate::providers::statuses(&core).await,
        "local_model": core.qualifier.qualified(),
        "faults": core.faults(),
        "last_build": last,
        "uptime_seconds": core.started.elapsed().as_secs(),
    });
    Ok(Json(mask(&report)))
}
