//! Publish, rollback, unpublish and access (architecture sections 9 and 13). The previous
//! version stays live until the integration confirms the new one.

use std::collections::BTreeMap;

use ha::{
    Access, AppRecord, Grant, HomeAssistant as _, OwnedDef, OwnedOptions, OwnedRecord, PublishJob,
    PublishRequest,
};
use serde_json::{Value, json};
use store::{AuditLine, Rev, diff_manifests};

use crate::auth::Identity;
use crate::error::{ApiError, ApiResult};
use crate::state::{Core, blocking};
use crate::util::iso_now;

/// What `POST /api/apps/{id}/publish` carries.
#[derive(Debug, Default, serde::Deserialize)]
pub struct PublishBody {
    pub version: u32,
    #[serde(default)]
    pub access: Access,
    #[serde(default)]
    pub users: Vec<String>,
    /// The admin's answer for each sensitive item and internet host it allows.
    #[serde(default)]
    pub grants: Vec<GrantAnswer>,
}

/// An admin's answer to one ask: allow the item, for whom.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantAnswer {
    pub item: String,
    pub who: Who,
    /// The chosen people when `who` is `users`.
    #[serde(default)]
    pub users: Vec<String>,
}

/// Who among the app's users gets a granted item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Who {
    /// Everyone who may open the app.
    Everyone,
    /// The chosen people.
    Users,
    /// The admins at the time of the answer.
    Admins,
}

/// The `users` of a fresh grant from its answer: none for everyone, the chosen people, or the
/// active admins now. `people` are the users the access picker lists.
///
/// # Errors
/// Chosen people are missing or not among `people`, or there is no admin to give it to.
pub fn grant_users(answer: &GrantAnswer, people: &[ha::HaUser]) -> ApiResult<Option<Vec<String>>> {
    let item = &answer.item;
    let mut ids: Vec<String> = match answer.who {
        Who::Everyone => return Ok(None),
        Who::Users => {
            if answer.users.is_empty() {
                return Err(ApiError::bad_request(
                    "no_grant_users",
                    format!("Choose at least one person to get {item}."),
                ));
            }
            if let Some(unknown) = answer
                .users
                .iter()
                .find(|id| !people.iter().any(|p| &p.id == *id))
            {
                return Err(ApiError::bad_request(
                    "unknown_user",
                    format!(
                        "The person {unknown} chosen for {item} is not an active user of Home Assistant."
                    ),
                ));
            }
            answer.users.clone()
        }
        Who::Admins => people
            .iter()
            .filter(|p| p.is_admin())
            .map(|p| p.id.clone())
            .collect(),
    };
    if ids.is_empty() {
        return Err(ApiError::bad_request(
            "no_admins",
            format!("Home Assistant has no active admin to give {item} to."),
        ));
    }
    ids.sort();
    ids.dedup();
    Ok(Some(ids))
}

/// One version's files, read from the repository.
struct Loaded {
    app_json: Value,
    page: Vec<u8>,
    owned: Vec<OwnedDef>,
}

async fn load_version(core: &Core, app_id: &str, n: u32) -> ApiResult<Loaded> {
    let store = core.store.clone();
    let id = app_id.to_owned();
    blocking(move || {
        let bundle = store.app(&id)?.bundle_at(&Rev::Version(n))?;
        let app_json = bundle
            .get("app.json")
            .and_then(|b| serde_json::from_slice(b).ok())
            .ok_or_else(|| store::Error::Invalid("app.json is missing".into()))?;
        let page = bundle
            .get(".build/page.html")
            .ok_or_else(|| store::Error::Invalid("the page is missing".into()))?
            .to_vec();
        let mut owned = Vec::new();
        for (path, bytes) in bundle.iter() {
            if path.starts_with("owned/")
                && std::path::Path::new(path)
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("json"))
            {
                owned.push(
                    OwnedDef::from_json(bytes)
                        .map_err(|e| store::Error::Invalid(format!("{path}: {e}")))?,
                );
            }
        }
        Ok(Loaded {
            app_json,
            page,
            owned,
        })
    })
    .await
    .map_err(|e| {
        if e.status == axum::http::StatusCode::NOT_FOUND {
            ApiError::not_found("version_not_found", "The builder has no such version.")
        } else {
            e
        }
    })
}

fn manifest_of(app_json: &Value) -> Value {
    let mut manifest = json!({"access": app_json["access"], "requires": app_json["requires"]});
    if manifest["requires"].is_null() {
        manifest["requires"] = json!([]);
    }
    if let Some(grant) = app_json.get("grant") {
        manifest["grant"] = grant.clone();
    }
    manifest
}

pub async fn audit(core: &Core, who: &Identity, action: &str, app_id: &str, detail: Value) {
    let line = AuditLine {
        at: iso_now(),
        user_id: who.id.clone(),
        name: who.name.clone(),
        action: action.to_owned(),
        app_id: Some(app_id.to_owned()),
        detail,
    };
    let store = core.store.clone();
    if let Err(e) = blocking(move || store.append_audit(&line)).await {
        tracing::warn!("an audit line could not be written: {e:?}");
    }
}

/// Publishes version `body.version`, or rolls back to it when `rollback` is set.
///
/// # Errors
/// The version is unknown, a fresh grant is not ticked, or Home Assistant refuses.
pub async fn publish(
    core: &Core,
    app_id: &str,
    who: &Identity,
    body: PublishBody,
    rollback: bool,
) -> ApiResult<AppRecord> {
    let _guard = core.app_lock.lock().await;
    let mut state = core.load_state(app_id).await?;
    let loaded = load_version(core, app_id, body.version).await?;
    let live_json = match state.live_version {
        Some(v) => Some(load_version(core, app_id, v).await?.app_json),
        None => None,
    };
    let diff = diff_manifests(live_json.as_ref(), &loaded.app_json, &state.grants);
    // A rollback asks nothing new: it carries no answers.
    let answers: &[GrantAnswer] = if rollback { &[] } else { &body.grants };
    let mut answered = Vec::new();
    for item in &diff.fresh_grants {
        let Some(answer) = answers.iter().find(|a| &a.item == item) else {
            return Err(ApiError::bad_request(
                "grant_missing",
                format!("Allow {item} before publishing this version."),
            ));
        };
        answered.push(answer);
    }
    let people = if answered.iter().any(|a| a.who != Who::Everyone) {
        ha::selectable_users(&core.ha.users().await?)
    } else {
        Vec::new()
    };
    let mut fresh_users = Vec::new();
    for answer in &answered {
        fresh_users.push(grant_users(answer, &people)?);
    }
    let now = iso_now();
    let needed: Vec<String> = ["sensitive", "internet"]
        .iter()
        .flat_map(|row| {
            loaded.app_json["access"][row]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_owned))
        })
        .collect();
    let mut grants: Vec<Grant> = state
        .grants
        .iter()
        .filter(|g| needed.contains(&g.item))
        .cloned()
        .collect();
    for (item, users) in diff.fresh_grants.iter().zip(fresh_users) {
        grants.push(Grant {
            item: item.clone(),
            by: who.id.clone(),
            at: now.clone(),
            users,
        });
    }
    let (access, users) = if rollback {
        (state.access, state.users.clone())
    } else {
        (body.access, body.users.clone())
    };
    if access == Access::Users && users.is_empty() {
        return Err(ApiError::bad_request(
            "no_users",
            "Choose at least one person who can open the app.",
        ));
    }
    let name = loaded.app_json["name"]
        .as_str()
        .unwrap_or(app_id)
        .to_owned();
    let icon = loaded.app_json["icon"]
        .as_str()
        .unwrap_or("mdi:application")
        .to_owned();
    let request = PublishRequest {
        app_id: app_id.to_owned(),
        version: body.version,
        name,
        icon,
        manifest: manifest_of(&loaded.app_json),
        grants: grants.clone(),
        access,
        users: users.clone(),
        owned: Vec::new(),
        acting_user_id: who.id.clone(),
    };
    let published = ha::publish_version(
        &*core.ha,
        PublishJob {
            request,
            page: &loaded.page,
            target: &loaded.owned,
            current: &state.owned,
            baselines: &state.baselines,
            missing: &state.missing_owned,
        },
        &OwnedOptions::default(),
    )
    .await?;
    let mut owned: Vec<OwnedRecord> = published.owned;
    owned.extend(published.stale);
    state.live_version = Some(body.version);
    state.grants = grants;
    state.access = access;
    state.users = users;
    state.owned = owned;
    state.baselines = published.baselines;
    state.missing_owned = Vec::new();
    core.save_state(app_id, &state).await?;
    audit(
        core,
        who,
        if rollback { "rollback" } else { "publish" },
        app_id,
        json!({"version": body.version, "fresh_grants": diff.fresh_grants}),
    )
    .await;
    Ok(published.record)
}

/// Removes the app's owned entities and then the app from Home Assistant.
///
/// # Errors
/// An owned entity cannot be removed (the app then stays published) or the integration is
/// absent.
pub async fn unpublish(core: &Core, app_id: &str, who: &Identity) -> ApiResult<()> {
    let _guard = core.app_lock.lock().await;
    unpublish_held(core, app_id, who).await
}

/// [`unpublish`] for a caller that holds the app lock.
async fn unpublish_held(core: &Core, app_id: &str, who: &Identity) -> ApiResult<()> {
    let mut state = core.load_state(app_id).await?;
    if state.live_version.is_none() {
        return Ok(());
    }
    ha::unpublish_app(&*core.ha, app_id, &who.id, &state.owned).await?;
    state.live_version = None;
    state.owned = Vec::new();
    state.baselines = BTreeMap::new();
    state.grants = Vec::new();
    state.missing_owned = Vec::new();
    core.save_state(app_id, &state).await?;
    audit(core, who, "unpublish", app_id, json!({})).await;
    Ok(())
}

/// Removes the app for good: it leaves Home Assistant as [`unpublish`] does, then its versions,
/// state and build records go, so its id is free again. A running build of the app is refused.
///
/// # Errors
/// A build of the app is running, the app is unknown, or unpublishing fails.
pub async fn delete(core: &Core, app_id: &str, who: &Identity) -> ApiResult<()> {
    // One hold of the lock from unpublish to removal: a publish or rollback in between would put
    // back in Home Assistant an app whose versions are then removed.
    let _guard = core.app_lock.lock().await;
    if crate::build::active_app(core).as_deref() == Some(app_id) {
        return Err(ApiError::conflict(
            "build_running",
            "A build of this app is running. Cancel it first.",
        ));
    }
    unpublish_held(core, app_id, who).await?;
    let (store, builds, id) = (core.store.clone(), core.builds_dir(), app_id.to_owned());
    let found = blocking(move || {
        let records: Vec<String> = crate::build::all_metas_in(&builds)
            .into_iter()
            .filter(|m| m.app_id == id)
            .map(|m| m.build_id)
            .collect();
        let had_app = store.app_ids()?.contains(&id);
        if !had_app && records.is_empty() {
            return Ok(false);
        }
        store.delete_app(&id)?;
        for build_id in records {
            rootfs::local::remove_dir_all(builds.join(build_id))?;
        }
        Ok(true)
    })
    .await?;
    if !found {
        return Err(ApiError::not_found("app_missing", "There is no such app."));
    }
    audit(core, who, "delete", app_id, json!({})).await;
    Ok(())
}

/// Changes who can open the app; Home Assistant is told only when the app is live.
///
/// # Errors
/// Home Assistant refuses.
pub async fn set_access(
    core: &Core,
    app_id: &str,
    who: &Identity,
    access: Access,
    users: Vec<String>,
) -> ApiResult<Value> {
    let _guard = core.app_lock.lock().await;
    let mut state = core.load_state(app_id).await?;
    if access == Access::Users && users.is_empty() {
        return Err(ApiError::bad_request(
            "no_users",
            "Choose at least one person who can open the app.",
        ));
    }
    let record = if state.live_version.is_some() {
        Some(
            core.ha
                .admin_set_access(app_id, access, &users, &who.id)
                .await?,
        )
    } else {
        None
    };
    state.access = access;
    state.users = users;
    core.save_state(app_id, &state).await?;
    audit(core, who, "access", app_id, json!({"access": access})).await;
    Ok(match record {
        Some(record) => serde_json::to_value(record)?,
        None => json!({"app_id": app_id, "access": state.access, "users": state.users}),
    })
}
