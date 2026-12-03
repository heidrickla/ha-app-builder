//! The owned-entity lifecycle of architecture section 9: automations, scripts and helpers
//! an app owns are created at publish and removed with the app.
//!
//! Home Assistant picks the entity id of a storage helper or an automation itself, and an
//! automation's or a script's id is made under a nonce (`ab_` and 32 hex digits), so every
//! create waits for the registry entry and renames it to the id the app was built with. A
//! script's service is named by its id, so an app runs its own scripts by entity
//! (`script.turn_on`).

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::warn;

use crate::admin::publish_page;
use crate::api::{ConfigKind, HomeAssistant};
use crate::error::{Error, Result};
use crate::types::{AppRecord, AppScope, HelperDomain, OwnedRecord, OwnedWrite, PublishRequest};

/// One file `owned/<entity_id>.json` of a bundle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OwnedDef {
    pub entity_id: String,
    pub config: Value,
}

impl OwnedDef {
    pub fn from_json(bytes: &[u8]) -> Result<Self> {
        Ok(serde_json::from_slice(bytes)?)
    }
}

#[derive(Debug, Clone)]
pub struct OwnedOptions {
    /// How long to wait for a created entity to reach the registry.
    pub registry_wait: Duration,
    /// The app the writes are for. With one, each create, update, rename and delete goes
    /// through [`HomeAssistant::owned_write`], which the HA broker weighs; a publish sets it.
    pub app: Option<AppScope>,
    /// The scope of the version that is live, which a failed publish is undone under: what
    /// it restores was published under it. None for a first publish, whose undo only deletes
    /// what it created.
    pub published: Option<AppScope>,
}

impl Default for OwnedOptions {
    fn default() -> Self {
        Self {
            registry_wait: Duration::from_secs(10),
            app: None,
            published: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind<'a> {
    Automation,
    Script,
    Helper(&'a str),
}

fn kind_of(domain: &str) -> Result<Kind<'_>> {
    match domain {
        "automation" => Ok(Kind::Automation),
        "script" => Ok(Kind::Script),
        d if HelperDomain::parse(d).is_some() => Ok(Kind::Helper(d)),
        other => Err(Error::UnsupportedKind(other.to_owned())),
    }
}

fn helper_domain(domain: &str) -> Result<HelperDomain> {
    HelperDomain::parse(domain).ok_or_else(|| Error::UnsupportedKind(domain.to_owned()))
}

/// Makes `write`: for the app of `opts` when it names one, else as it stands.
async fn write(ha: &dyn HomeAssistant, opts: &OwnedOptions, write: OwnedWrite) -> Result<Value> {
    match &opts.app {
        Some(app) => ha.owned_write(app, &write).await,
        None => crate::api::make(ha, &write).await,
    }
}

fn split_entity_id(entity_id: &str) -> Result<(&str, &str)> {
    entity_id
        .split_once('.')
        .filter(|(d, o)| !d.is_empty() && !o.is_empty())
        .ok_or_else(|| Error::Protocol(format!("{entity_id} is not an entity id")))
}

fn config_kind(kind: Kind<'_>) -> Option<ConfigKind> {
    match kind {
        Kind::Automation => Some(ConfigKind::Automation),
        Kind::Script => Some(ConfigKind::Script),
        Kind::Helper(_) => None,
    }
}

/// A created entity and the config read back right after, the baseline for later read-backs.
#[derive(Debug, Clone, PartialEq)]
pub struct Created {
    pub record: OwnedRecord,
    pub baseline: Value,
}

/// Creates one owned entity and leaves nothing behind when a step fails.
pub async fn create_owned(
    ha: &dyn HomeAssistant,
    def: &OwnedDef,
    opts: &OwnedOptions,
) -> Result<Created> {
    let (domain, _) = split_entity_id(&def.entity_id)?;
    let kind = kind_of(domain)?;
    if ha.registry_get(&def.entity_id).await?.is_some() || ha.state(&def.entity_id).await?.is_some()
    {
        return Err(Error::OwnedConflict {
            entity_id: def.entity_id.clone(),
        });
    }
    let item_id = match kind {
        Kind::Helper(d) => {
            let made = OwnedWrite::HelperCreate {
                entity_id: def.entity_id.clone(),
                domain: helper_domain(d)?,
                config: def.config.clone(),
            };
            let item = write(ha, opts, made).await?;
            item["id"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| Error::Protocol("a created helper has no id".into()))?
        }
        Kind::Automation | Kind::Script => {
            let config_kind =
                config_kind(kind).ok_or_else(|| Error::UnsupportedKind(domain.to_owned()))?;
            let made = OwnedWrite::ConfigCreate {
                entity_id: def.entity_id.clone(),
                kind: config_kind,
                config: def.config.clone(),
            };
            let made = write(ha, opts, made).await?;
            made["id"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| Error::Protocol("a created configuration has no id".into()))?
        }
    };
    let record = OwnedRecord {
        entity_id: def.entity_id.clone(),
        kind: domain.to_owned(),
        unique_id: item_id.clone(),
        item_id,
        instance: None,
    };
    match settle(ha, &record, opts).await {
        Ok(baseline) => Ok(Created { record, baseline }),
        Err(error) => {
            if let Err(cleanup) = delete_owned(ha, &record, opts).await {
                warn!(
                    "could not remove {} after a failed create: {cleanup}",
                    record.entity_id
                );
            }
            Err(error)
        }
    }
}

/// Waits for the registry entry, renames it to the owned id, and reads the config back.
async fn settle(
    ha: &dyn HomeAssistant,
    record: &OwnedRecord,
    opts: &OwnedOptions,
) -> Result<Value> {
    let entry = ha
        .wait_registry_entry(&record.kind, &record.unique_id, opts.registry_wait)
        .await?;
    let Some(entry) = entry else {
        let entity_id = record.entity_id.clone();
        return Err(if record.kind == "automation" {
            Error::AutomationsNotIncluded { entity_id }
        } else {
            Error::RegistryTimeout { entity_id }
        });
    };
    if entry.entity_id != record.entity_id {
        let renamed = OwnedWrite::Rename {
            entity_id: entry.entity_id.clone(),
            new_entity_id: record.entity_id.clone(),
        };
        write(ha, opts, renamed).await?;
    }
    read_config(ha, record).await?.ok_or_else(|| {
        Error::Protocol(format!(
            "{} cannot be read back after it was created",
            record.entity_id
        ))
    })
}

/// The config of an owned entity as Home Assistant holds it; `None` when it is gone.
async fn read_config(ha: &dyn HomeAssistant, record: &OwnedRecord) -> Result<Option<Value>> {
    match kind_of(&record.kind)? {
        Kind::Helper(d) => Ok(ha
            .helper_list(d)
            .await?
            .into_iter()
            .find(|item| item["id"].as_str() == Some(record.item_id.as_str()))),
        kind => match config_kind(kind) {
            Some(config_kind) => ha.config_item_get(config_kind, &record.item_id).await,
            None => Ok(None),
        },
    }
}

/// Writes a new config to an existing owned entity and returns the new baseline.
pub async fn update_owned(
    ha: &dyn HomeAssistant,
    record: &OwnedRecord,
    def: &OwnedDef,
    opts: &OwnedOptions,
) -> Result<Value> {
    match kind_of(&record.kind)? {
        Kind::Helper(d) => {
            let made = OwnedWrite::HelperUpdate {
                entity_id: record.entity_id.clone(),
                domain: helper_domain(d)?,
                item_id: record.item_id.clone(),
                config: def.config.clone(),
            };
            write(ha, opts, made).await?;
        }
        kind => {
            if let Some(config_kind) = config_kind(kind) {
                let made = OwnedWrite::ConfigSet {
                    entity_id: record.entity_id.clone(),
                    kind: config_kind,
                    id: record.item_id.clone(),
                    config: def.config.clone(),
                };
                write(ha, opts, made).await?;
            }
        }
    }
    read_config(ha, record).await?.ok_or_else(|| {
        Error::Protocol(format!(
            "{} cannot be read back after it was updated",
            record.entity_id
        ))
    })
}

/// Removes an owned entity, for the app of `opts` when it names one; one that is already gone
/// counts as removed.
pub async fn delete_owned(
    ha: &dyn HomeAssistant,
    record: &OwnedRecord,
    opts: &OwnedOptions,
) -> Result<()> {
    let removal = match kind_of(&record.kind)? {
        Kind::Helper(d) => OwnedWrite::HelperDelete {
            entity_id: record.entity_id.clone(),
            domain: helper_domain(d)?,
            item_id: record.item_id.clone(),
        },
        kind => match config_kind(kind) {
            Some(config_kind) => OwnedWrite::ConfigDelete {
                entity_id: record.entity_id.clone(),
                kind: config_kind,
                id: record.item_id.clone(),
            },
            None => return Ok(()),
        },
    };
    match write(ha, opts, removal).await {
        Err(error) if error.is_not_found() => Ok(()),
        other => other.map(|_| ()),
    }
}

/// What Home Assistant says about an owned entity now, against the baseline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadBackChange {
    /// The config no longer exists: deleted in Home Assistant.
    pub missing: bool,
    pub config_changed: bool,
    /// The entity id it has now, when someone renamed it.
    pub renamed_to: Option<String>,
}

impl ReadBackChange {
    #[must_use]
    pub fn is_unchanged(&self) -> bool {
        !self.missing && !self.config_changed && self.renamed_to.is_none()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReadBack {
    pub record: OwnedRecord,
    pub config: Option<Value>,
    pub change: ReadBackChange,
}

/// Reads one owned entity's config and registry entry and compares with `baseline`.
pub async fn read_back(
    ha: &dyn HomeAssistant,
    record: &OwnedRecord,
    baseline: Option<&Value>,
) -> Result<ReadBack> {
    let config = read_config(ha, record).await?;
    let entry = ha.registry_find(&record.kind, &record.unique_id).await?;
    let renamed_to = entry
        .map(|e| e.entity_id)
        .filter(|id| *id != record.entity_id);
    let change = ReadBackChange {
        missing: config.is_none(),
        config_changed: config.as_ref().is_some_and(|c| baseline != Some(c)),
        renamed_to,
    };
    Ok(ReadBack {
        record: record.clone(),
        config,
        change,
    })
}

/// The outcome of bringing Home Assistant to a version's owned set.
#[derive(Debug, Clone, PartialEq)]
pub struct Applied {
    /// One record per target entity, in target order.
    pub records: Vec<OwnedRecord>,
    pub baselines: BTreeMap<String, Value>,
    /// Created by this call; deleted again if the publish fails.
    pub created: Vec<OwnedRecord>,
    /// Updated by this call with the config each had before; written back if the publish fails.
    pub updated: Vec<(OwnedRecord, Value)>,
    /// Owned before but not in the target; removed by [`prune`] once the publish succeeded.
    pub extras: Vec<OwnedRecord>,
}

/// The live record of `def` in `current`, unless Home Assistant no longer has it.
fn live<'a>(
    current: &'a [OwnedRecord],
    missing: &[String],
    def: &OwnedDef,
) -> Option<&'a OwnedRecord> {
    current
        .iter()
        .find(|r| r.entity_id == def.entity_id)
        .filter(|r| !missing.contains(&r.entity_id))
}

/// What `def` is first made as: a helper as it is, an automation or a script with its alias
/// and an empty body, which names nothing.
fn first_form(def: &OwnedDef) -> Result<OwnedDef> {
    let (domain, object_id) = split_entity_id(&def.entity_id)?;
    let alias = def
        .config
        .get("alias")
        .cloned()
        .unwrap_or_else(|| Value::String(object_id.to_owned()));
    let config = match kind_of(domain)? {
        Kind::Automation => {
            serde_json::json!({"alias": alias, "triggers": [], "conditions": [], "actions": []})
        }
        Kind::Script => serde_json::json!({"alias": alias, "sequence": []}),
        Kind::Helper(_) => return Ok(def.clone()),
    };
    Ok(OwnedDef {
        entity_id: def.entity_id.clone(),
        config,
    })
}

/// Creates the target entities that are missing and updates the ones whose config differs.
/// Every missing entity is made first, an automation or a script with an empty body, and each
/// configuration is written after, so the judge of each finds everything the version owns
/// there and the app's. Nothing is deleted here: the previous version stays live until the
/// publish returns. When a step fails, the entities created so far are deleted again and the
/// updated ones get their earlier config back.
pub async fn apply(
    ha: &dyn HomeAssistant,
    current: &[OwnedRecord],
    baselines: &BTreeMap<String, Value>,
    missing: &[String],
    target: &[OwnedDef],
    opts: &OwnedOptions,
) -> Result<Applied> {
    let mut applied = Applied {
        records: Vec::new(),
        baselines: BTreeMap::new(),
        created: Vec::new(),
        updated: Vec::new(),
        extras: current
            .iter()
            .filter(|r| !target.iter().any(|d| d.entity_id == r.entity_id))
            .cloned()
            .collect(),
    };
    let mut made = BTreeMap::new();
    for def in target
        .iter()
        .filter(|d| live(current, missing, d).is_none())
    {
        let created = match first_form(def) {
            Ok(first) => create_owned(ha, &first, opts).await,
            Err(error) => Err(error),
        };
        match created {
            Ok(created) => {
                applied.created.push(created.record.clone());
                made.insert(def.entity_id.clone(), created);
            }
            Err(error) => {
                undo(ha, &applied, opts).await;
                return Err(error);
            }
        }
    }
    for def in target {
        if let Err(error) = apply_one(
            ha,
            current,
            baselines,
            missing,
            &made,
            def,
            opts,
            &mut applied,
        )
        .await
        {
            undo(ha, &applied, opts).await;
            return Err(error);
        }
    }
    Ok(applied)
}

#[allow(clippy::too_many_arguments)]
async fn apply_one(
    ha: &dyn HomeAssistant,
    current: &[OwnedRecord],
    baselines: &BTreeMap<String, Value>,
    missing: &[String],
    made: &BTreeMap<String, Created>,
    def: &OwnedDef,
    opts: &OwnedOptions,
    applied: &mut Applied,
) -> Result<()> {
    if let Some(created) = made.get(&def.entity_id) {
        let record = &created.record;
        // A helper was made as it is; an automation's or a script's body is written now.
        let baseline = match kind_of(&record.kind)? {
            Kind::Helper(_) => created.baseline.clone(),
            Kind::Automation | Kind::Script => update_owned(ha, record, def, opts).await?,
        };
        applied.baselines.insert(record.entity_id.clone(), baseline);
        applied.records.push(record.clone());
        return Ok(());
    }
    if let Some(record) = live(current, missing, def) {
        let baseline = match baselines.get(&record.entity_id) {
            Some(have) if is_subset(&def.config, have) => have.clone(),
            _ => {
                let prior = read_config(ha, record).await?;
                let new = update_owned(ha, record, def, opts).await;
                // Even a failed write may have changed the entity, so the snapshot is kept first.
                if let Some(prior) = prior {
                    applied.updated.push((record.clone(), prior));
                }
                new?
            }
        };
        applied.baselines.insert(record.entity_id.clone(), baseline);
        applied.records.push(record.clone());
        return Ok(());
    }
    Err(Error::Protocol(format!(
        "{} is neither live nor made",
        def.entity_id
    )))
}

/// True when every field of `want` is present in `have` with the same value.
fn is_subset(want: &Value, have: &Value) -> bool {
    match (want, have) {
        (Value::Object(w), Value::Object(h)) => w
            .iter()
            .all(|(k, v)| h.get(k).is_some_and(|hv| is_subset(v, hv))),
        _ => want == have,
    }
}

/// Puts Home Assistant back as it was before `apply`: updated entities get their earlier
/// config and created ones are deleted. A step that fails is logged and the rest go on.
///
/// The earlier configs are written under the live version's scope, which they were published
/// under; the new version's scope could refuse them. With an app and no live version (a first
/// publish) nothing was there before, so only what was created is deleted.
async fn undo(ha: &dyn HomeAssistant, applied: &Applied, opts: &OwnedOptions) {
    let restore = OwnedOptions {
        app: opts.published.clone().or_else(|| opts.app.clone()),
        ..opts.clone()
    };
    let restores = opts.app.is_none() || opts.published.is_some();
    for (record, prior) in applied.updated.iter().rev().filter(|_| restores) {
        let mut def = OwnedDef {
            entity_id: record.entity_id.clone(),
            config: prior.clone(),
        };
        if let Some(fields) = def.config.as_object_mut() {
            fields.remove("id");
        }
        if let Err(error) = update_owned(ha, record, &def, &restore).await {
            warn!(
                "could not restore {} while undoing a failed publish: {error}",
                record.entity_id
            );
        }
    }
    undo_created(ha, &applied.created, &restore).await;
}

async fn undo_created(ha: &dyn HomeAssistant, created: &[OwnedRecord], opts: &OwnedOptions) {
    for record in created.iter().rev() {
        if let Err(error) = delete_owned(ha, record, opts).await {
            warn!(
                "could not remove {} while undoing a failed publish: {error}",
                record.entity_id
            );
        }
    }
}

/// Deletes owned entities a version no longer has. Returns those that could not be removed.
pub async fn prune(
    ha: &dyn HomeAssistant,
    extras: &[OwnedRecord],
    opts: &OwnedOptions,
) -> Vec<OwnedRecord> {
    let mut failed = Vec::new();
    for record in extras {
        if let Err(error) = delete_owned(ha, record, opts).await {
            warn!("could not remove {}: {error}", record.entity_id);
            failed.push(record.clone());
        }
    }
    failed
}

/// Everything a publish or a rollback needs.
pub struct PublishJob<'a> {
    /// `owned` is replaced with the records this job produces.
    pub request: PublishRequest,
    /// The composed page, `.build/page.html`.
    pub page: &'a [u8],
    /// The target version's `owned/*.json`.
    pub target: &'a [OwnedDef],
    pub current: &'a [OwnedRecord],
    pub baselines: &'a BTreeMap<String, Value>,
    pub missing: &'a [String],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Published {
    pub record: AppRecord,
    pub owned: Vec<OwnedRecord>,
    pub baselines: BTreeMap<String, Value>,
    /// Entities of the old version that could not be removed; keep them to try again.
    pub stale: Vec<OwnedRecord>,
}

/// Publish order of section 9: create or update the owned entities, upload and publish the
/// page, then remove what the new version no longer owns. If either of the first two fails,
/// the entities created for this attempt are deleted again, the ones it updated get their earlier config back, and the live version is untouched.
pub async fn publish_version(
    ha: &dyn HomeAssistant,
    job: PublishJob<'_>,
    opts: &OwnedOptions,
) -> Result<Published> {
    // Every write is for this app, so the broker weighs it before it is made; a failed
    // publish is undone under the live version's scope.
    let published = match ha.admin_get(&job.request.app_id).await {
        Ok(record) => Some(AppScope::of_record(&record, &job.request.acting_user_id)),
        Err(error) if error.is_app_not_found() => None,
        Err(error) => return Err(error),
    };
    let opts = &OwnedOptions {
        app: Some(AppScope::of(&job.request)),
        published,
        ..opts.clone()
    };
    let applied = apply(
        ha,
        job.current,
        job.baselines,
        job.missing,
        job.target,
        opts,
    )
    .await?;
    let mut request = job.request;
    request.owned.clone_from(&applied.records);
    match publish_page(ha, &request, job.page).await {
        Ok(record) => {
            let stale = prune(ha, &applied.extras, opts).await;
            Ok(Published {
                record,
                owned: applied.records,
                baselines: applied.baselines,
                stale,
            })
        }
        Err(error) => {
            undo(ha, &applied, opts).await;
            Err(error)
        }
    }
}

/// Unpublish: removes every owned entity, under the scope of the version that is live, then
/// the app. When any entity cannot be removed the app stays published so the call can be
/// repeated.
pub async fn unpublish_app(
    ha: &dyn HomeAssistant,
    app_id: &str,
    acting_user_id: &str,
    owned: &[OwnedRecord],
) -> Result<()> {
    let scope = match ha.admin_get(app_id).await {
        Ok(record) => AppScope::of_record(&record, acting_user_id),
        Err(error) if error.is_app_not_found() => AppScope::unpublished(app_id, acting_user_id),
        Err(error) => return Err(error),
    };
    let opts = OwnedOptions {
        app: Some(scope),
        ..OwnedOptions::default()
    };
    let mut failed = Vec::new();
    for record in owned {
        if delete_owned(ha, record, &opts).await.is_err() {
            failed.push(record.entity_id.clone());
        }
    }
    if !failed.is_empty() {
        return Err(Error::RemoveFailed(failed));
    }
    ha.admin_unpublish(app_id, acting_user_id).await
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn subset_ignores_extra_keys_but_not_changed_values() {
        let have =
            json!({"name": "A", "duration": "0:10:00", "id": "a", "nested": {"x": 1, "y": 2}});
        assert!(is_subset(&json!({"name": "A", "nested": {"x": 1}}), &have));
        assert!(!is_subset(&json!({"name": "B"}), &have));
        assert!(!is_subset(&json!({"nested": {"z": 1}}), &have));
        assert!(!is_subset(&json!({"missing": true}), &have));
    }

    #[test]
    fn entity_kinds_are_the_owned_set() {
        assert!(kind_of("timer").is_ok());
        assert!(kind_of("automation").is_ok());
        assert!(kind_of("light").is_err());
        assert!(split_entity_id("timer.").is_err());
    }
}
