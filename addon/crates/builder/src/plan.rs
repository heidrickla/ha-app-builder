//! The plan of architecture section 13: each entity the agent names is resolved against the
//! live home, the draft manifest is checked and compared with the current version, and the
//! person's confirmation is checked before the build turn starts.

use agents::{PlanEntity, PlanProposal, PlanRole};
use ha::{Snapshot, SnapshotEntity};
use manifest_rules::{Access, Devices, Sel, access_errors_with, owns_errors, parse_sel};
use serde_json::{Map, Value, json};
use store::{ManifestDiff, diff_manifests};

use crate::checks_engine::build_catalogue;
use crate::error::ApiError;

fn fold(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[must_use]
pub fn role_text(role: PlanRole) -> &'static str {
    match role {
        PlanRole::Read => "The app reads it.",
        PlanRole::Call => "The app controls it.",
        PlanRole::Own => "The app creates and keeps it.",
    }
}

fn role_word(role: PlanRole) -> &'static str {
    match role {
        PlanRole::Read => "read",
        PlanRole::Call => "call",
        PlanRole::Own => "own",
    }
}

fn candidate(e: &SnapshotEntity) -> Value {
    json!({
        "entity_id": e.entity_id,
        "name": e.name.clone().or_else(|| e.friendly_name.clone()).unwrap_or_else(|| e.entity_id.clone()),
        "area": e.area,
    })
}

/// Whether a read row such as `light.*` or `sensor.*[battery]` matches any live entity.
fn selector_matches(live: &Snapshot, row: &str) -> bool {
    match parse_sel(row) {
        Some(Sel::All) => !live.entities.is_empty(),
        Some(Sel::Domain(domain, class)) => live.entities.values().any(|e| {
            !e.disabled
                && e.domain == domain
                && class.is_none_or(|c| e.device_class.as_deref() == Some(c))
        }),
        _ => false,
    }
}

pub(crate) fn resolve_entity(live: &Snapshot, entity: &PlanEntity) -> Value {
    let mut out = json!({"name": entity.name, "role": role_text(entity.role)});
    let given = entity.entity_id.as_deref().filter(|s| !s.is_empty());
    let found = given.and_then(|id| live.entities.get(id));
    let ok = |out: &mut Value, id: &str, area: Option<&String>| {
        out["status"] = json!("ok");
        out["entity_id"] = json!(id);
        if let Some(area) = area {
            out["area"] = json!(area);
        }
    };
    if let Some(id) = given {
        // An entity the app will own does not exist yet; its id is the agent's to choose.
        if entity.role == PlanRole::Own {
            ok(&mut out, id, None);
            return out;
        }
        if let Some(e) = found {
            ok(&mut out, id, e.area.as_ref());
            return out;
        }
        if selector_matches(live, id) {
            ok(&mut out, id, None);
            return out;
        }
    }
    // An owned row must name the new id. It cannot fall back to an unrelated existing entity
    // that happens to have the same friendly name.
    if entity.role == PlanRole::Own {
        out["status"] = json!("missing");
        return out;
    }
    let wanted = fold(&entity.name);
    let matches: Vec<&SnapshotEntity> = live
        .entities
        .values()
        .filter(|e| {
            !e.disabled
                && (e.name.as_deref().is_some_and(|n| fold(n) == wanted)
                    || e.friendly_name
                        .as_deref()
                        .is_some_and(|n| fold(n) == wanted))
        })
        .collect();
    match matches.as_slice() {
        [] => out["status"] = json!("missing"),
        [one] => ok(&mut out, &one.entity_id, one.area.as_ref()),
        many => {
            out["status"] = json!("choose");
            out["candidates"] = Value::Array(many.iter().take(8).map(|e| candidate(e)).collect());
        }
    }
    out
}

/// `{row: {added, removed}}` for the six manifest rows.
#[must_use]
pub fn diff_map(diff: &ManifestDiff) -> Value {
    let mut map = Map::new();
    for row in &diff.rows {
        map.insert(
            row.row.to_owned(),
            json!({"added": row.added, "removed": row.removed}),
        );
    }
    Value::Object(map)
}

fn requires_of(manifest: &Value) -> Vec<String> {
    manifest
        .get("requires")
        .and_then(Value::as_array)
        .map(|l| {
            l.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The app a plan is for and the entity ids every other app owns.
#[derive(Debug, Clone, Default)]
pub struct PlanScope {
    pub app_id: String,
    pub others: std::collections::BTreeMap<String, Vec<String>>,
}

/// Problems with a draft manifest: not the right shape, or against the rules of section 5.
#[must_use]
pub fn manifest_problems(
    live: &Snapshot,
    base_platforms: &[String],
    base_classes: &std::collections::BTreeMap<String, Vec<String>>,
    access: &Value,
    requires: &[String],
    scope: &PlanScope,
) -> Vec<String> {
    let parsed: Access = match serde_json::from_value(access.clone()) {
        Ok(a) => a,
        Err(e) => return vec![format!("The permissions are not in the right shape: {e}.")],
    };
    let cat = build_catalogue(live, base_platforms, base_classes);
    let class_of = |id: &str| live.entities.get(id).and_then(|e| e.device_class.clone());
    let members = |id: &str| {
        live.entities
            .get(id)
            .map(|e| e.members.clone())
            .unwrap_or_default()
    };
    let siblings = |id: &str| {
        let Some(device) = live.entities.get(id).and_then(|e| e.device_id.as_deref()) else {
            return Vec::new();
        };
        live.entities
            .values()
            .filter(|e| e.device_id.as_deref() == Some(device) && e.entity_id != id)
            .map(|e| e.entity_id.clone())
            .collect()
    };
    let entities = |domain: &str| {
        live.entities
            .values()
            .filter(|e| e.domain == domain)
            .map(|e| e.entity_id.clone())
            .collect()
    };
    let mut problems = access_errors_with(
        &cat,
        &parsed,
        requires,
        &class_of,
        &members,
        Devices {
            siblings: &siblings,
            entities: &entities,
        },
    );
    problems.extend(owns_errors(&scope.app_id, &parsed.owns, &scope.others));
    problems
}

/// The `plan` event: entities resolved, the manifest to review and what differs from the
/// current version.
#[must_use]
pub fn resolve(
    live: &Snapshot,
    proposal: &PlanProposal,
    plan_id: &str,
    current_app_json: Option<&Value>,
    problems: &[String],
) -> Value {
    let manifest = json!({"access": proposal.manifest});
    let diff =
        current_app_json.map(|current| diff_map(&diff_manifests(Some(current), &manifest, &[])));
    let mut event = json!({
        "plan_id": plan_id,
        "request": proposal.request,
        "summary": proposal.summary,
        "entities": proposal.entities.iter().map(|e| resolve_entity(live, e)).collect::<Vec<_>>(),
        "manifest": manifest,
    });
    if let Some(diff) = diff {
        event["diff_from_current"] = diff;
    }
    if let Some(changes) = &proposal.changes {
        event["changes"] = json!(changes);
    }
    if !problems.is_empty() {
        event["problems"] = json!(problems);
    }
    event
}

/// The confirmed plan as the build session reads it: the entities the person settled on, each
/// with the role the agent proposed, and the manifest the person approved.
///
/// # Errors
/// An entity has no id, or the manifest is not an `access` object that follows the rules.
pub fn confirm(
    live: &Snapshot,
    base_platforms: &[String],
    base_classes: &std::collections::BTreeMap<String, Vec<String>>,
    proposal: &PlanProposal,
    entities: &[Value],
    manifest: &Value,
    scope: &PlanScope,
) -> Result<Value, ApiError> {
    let mut out = Vec::new();
    for e in entities {
        let name = e["name"].as_str().unwrap_or_default().trim();
        let id = e["entity_id"].as_str().unwrap_or_default().trim();
        if id.is_empty() {
            return Err(ApiError::bad_request(
                "plan_unresolved",
                "Pick an entity for each row or remove it.",
            ));
        }
        let given = e["role"].as_str().unwrap_or_default();
        let role = ["read", "call", "own"]
            .into_iter()
            .find(|r| *r == given)
            .map(str::to_owned)
            .or_else(|| {
                proposal
                    .entities
                    .iter()
                    .find(|p| p.name == name)
                    .map(|p| role_word(p.role).to_owned())
            })
            .unwrap_or_else(|| "read".to_owned());
        out.push(json!({"name": name, "entity_id": id, "role": role}));
    }
    let access = manifest
        .get("access")
        .cloned()
        .unwrap_or_else(|| manifest.clone());
    if !access.is_object() {
        return Err(ApiError::bad_request(
            "plan_invalid",
            "The permissions are missing from the plan.",
        ));
    }
    let requires = requires_of(manifest);
    let problems = manifest_problems(
        live,
        base_platforms,
        base_classes,
        &access,
        &requires,
        scope,
    );
    if let Some(first) = problems.first() {
        return Err(ApiError::bad_request(
            "plan_invalid",
            format!("The permissions need a change: {first}"),
        ));
    }
    let mut plan = json!({
        "request": proposal.request,
        "summary": proposal.summary,
        "entities": out,
        "manifest": {"access": access},
    });
    if !requires.is_empty() {
        plan["manifest"]["requires"] = json!(requires);
    }
    Ok(plan)
}

/// A headless plan has no person to choose an entity. Keep rows that resolved, choosing the
/// first candidate consistently, and omit unresolved explanatory rows. The access manifest is
/// still validated by `confirm` and remains the authority for what the app may use.
#[must_use]
pub(crate) fn headless_entities(event: &Value) -> Vec<Value> {
    event["entities"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entity| {
            let id = entity["entity_id"]
                .as_str()
                .or_else(|| entity["candidates"][0]["entity_id"].as_str())?;
            Some(json!({"name": entity["name"], "entity_id": id, "role": entity["role"]}))
        })
        .collect()
}

/// The first message of the plan turn.
#[must_use]
pub fn plan_message(app_id: &str, request: &str, base: Option<(u32, &str)>) -> String {
    let context = match base {
        Some((n, changed)) => format!(
            "This is a change to version {n} of the app. Read it with app_current and app_owned first.{changed}\n\n"
        ),
        None => String::new(),
    };
    format!(
        "Plan an app for this request. The app id is `{app_id}`; app.json must use it as `id`.\n\n{context}Request: {request}\n\nRead what you need with the builder tools, then call propose_plan, or call decline if the request cannot be an app. Do not write files yet."
    )
}

/// The first message of the build turn.
#[must_use]
pub fn build_message(app_id: &str, request: &str, plan: &Value) -> String {
    format!(
        "The person confirmed this plan. Build the app now. The app id is `{app_id}`; app.json must use it as `id`.\n\nRequest: {request}\n\nConfirmed plan:\n{}\n\nWrite every file of the app, then end your turn. The builder runs the checks and sends you any failures.",
        serde_json::to_string_pretty(plan).unwrap_or_default()
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use ha::{AreaEntry, HaConfig, HaState, ServiceMap};

    use super::*;

    fn state(id: &str, name: &str) -> HaState {
        let mut attributes = Map::new();
        attributes.insert("friendly_name".into(), json!(name));
        HaState {
            entity_id: id.into(),
            state: "on".into(),
            attributes,
            last_changed: None,
            last_updated: None,
        }
    }

    fn live() -> Snapshot {
        Snapshot::build(
            HaConfig::default(),
            &ServiceMap::new(),
            &[
                state("light.kitchen_ceiling", "Kitchen ceiling"),
                state("light.kitchen_counter", "Kitchen counter"),
                state("sensor.washer_power", "Washer power"),
                state("light.hall", "Kitchen counter"),
            ],
            &[],
            &[],
            vec![AreaEntry::default()],
            vec![],
            vec![],
        )
    }

    fn entity(name: &str, id: Option<&str>, role: PlanRole) -> PlanEntity {
        PlanEntity {
            name: name.into(),
            entity_id: id.map(str::to_owned),
            role,
        }
    }

    #[test]
    fn entities_resolve_to_ok_choose_or_missing() {
        let live = live();
        let given = resolve_entity(
            &live,
            &entity("Washer", Some("sensor.washer_power"), PlanRole::Read),
        );
        assert_eq!(given["status"], "ok");
        let by_name = resolve_entity(&live, &entity("washer  POWER", None, PlanRole::Read));
        assert_eq!(by_name["entity_id"], "sensor.washer_power");
        let several = resolve_entity(&live, &entity("Kitchen counter", None, PlanRole::Call));
        assert_eq!(several["status"], "choose");
        assert_eq!(several["candidates"].as_array().unwrap().len(), 2);
        let none = resolve_entity(&live, &entity("Dryer plug", None, PlanRole::Read));
        assert_eq!(none["status"], "missing");
        let owned = resolve_entity(&live, &entity("Timer", Some("timer.ab_x_t"), PlanRole::Own));
        assert_eq!(owned["status"], "ok");
        let unnamed_owned = resolve_entity(&live, &entity("Kitchen ceiling", None, PlanRole::Own));
        assert_eq!(unnamed_owned["status"], "missing");
        let selector = resolve_entity(
            &live,
            &entity("All lights", Some("light.*"), PlanRole::Read),
        );
        assert_eq!(selector["status"], "ok");
        let wrong = resolve_entity(
            &live,
            &entity("Washer power", Some("sensor.nope"), PlanRole::Read),
        );
        assert_eq!(
            wrong["entity_id"], "sensor.washer_power",
            "a wrong id falls back to the name"
        );
    }

    #[test]
    fn a_headless_plan_omits_unresolved_rows_but_keeps_resolved_entities() {
        let event = json!({"entities": [
            {"name": "Unresolved", "role": "read", "status": "missing"},
            {"name": "Lights", "role": "read", "status": "ok", "entity_id": "light.*"},
            {"name": "Kitchen", "role": "call", "status": "choose", "candidates": [
                {"entity_id": "light.kitchen_ceiling"}, {"entity_id": "light.kitchen_counter"}
            ]}
        ]});
        assert_eq!(
            headless_entities(&event),
            vec![
                json!({"name": "Lights", "role": "read", "entity_id": "light.*"}),
                json!({"name": "Kitchen", "role": "call", "entity_id": "light.kitchen_ceiling"}),
            ]
        );
    }

    #[test]
    fn a_change_shows_what_differs_from_the_current_version() {
        let live = live();
        let proposal = PlanProposal {
            request: "r".into(),
            entities: vec![],
            manifest: json!({"reads": ["light.*", "sensor.washer_power"], "calls": []}),
            summary: "s".into(),
            changes: Some(vec!["adds the washer".into()]),
        };
        let current = json!({"access": {"reads": ["light.*"], "calls": ["light.turn_on"]}});
        let event = resolve(&live, &proposal, "p1", Some(&current), &[]);
        assert_eq!(
            event["diff_from_current"]["reads"]["added"][0],
            "sensor.washer_power"
        );
        assert_eq!(
            event["diff_from_current"]["calls"]["removed"][0],
            "light.turn_on"
        );
        assert_eq!(event["manifest"]["access"]["reads"][0], "light.*");
        let fresh = resolve(&live, &proposal, "p1", None, &[]);
        assert!(fresh.get("diff_from_current").is_none());
    }

    #[test]
    fn the_confirmation_needs_an_id_for_every_row_and_a_lawful_manifest() {
        let live = live();
        let proposal = PlanProposal {
            request: "r".into(),
            entities: vec![entity("Washer", None, PlanRole::Read)],
            manifest: json!({}),
            summary: "s".into(),
            changes: None,
        };
        let classes = BTreeMap::new();
        let platforms = vec!["sensor".to_owned(), "light".to_owned()];
        let unresolved = confirm(
            &live,
            &platforms,
            &classes,
            &proposal,
            &[json!({"name": "Washer", "entity_id": null, "role": "The app reads it."})],
            &json!({"access": {}}),
            &PlanScope::default(),
        );
        assert_eq!(unresolved.unwrap_err().code, "plan_unresolved");
        let bad = confirm(
            &live,
            &platforms,
            &classes,
            &proposal,
            &[json!({"name": "Washer", "entity_id": "sensor.washer_power", "role": "x"})],
            &json!({"access": {"reads": ["nonsense"]}}),
            &PlanScope::default(),
        );
        assert_eq!(bad.unwrap_err().code, "plan_invalid");
        let ok = confirm(
            &live,
            &platforms,
            &classes,
            &proposal,
            &[json!({"name": "Washer", "entity_id": "sensor.washer_power", "role": "The app reads it."})],
            &json!({"access": {"reads": ["sensor.washer_power"]}}),
            &PlanScope::default(),
        )
        .unwrap();
        assert_eq!(ok["entities"][0]["role"], "read");
        assert_eq!(ok["manifest"]["access"]["reads"][0], "sensor.washer_power");
    }

    fn door_home() -> Snapshot {
        let services: ServiceMap = serde_json::from_value(json!({
            "switch": {"toggle": {"fields": {}, "target": {"entity": [{"domain": "switch"}]}}}
        }))
        .unwrap();
        let entry = |id: &str| ha::EntityEntry {
            entity_id: id.into(),
            device_id: Some("door".into()),
            ..ha::EntityEntry::default()
        };
        Snapshot::build(
            HaConfig::default(),
            &services,
            &[
                state("switch.strike", "Strike"),
                state("lock.strike", "Strike"),
            ],
            &[entry("switch.strike"), entry("lock.strike")],
            &[],
            vec![],
            vec![],
            vec![],
        )
    }

    #[test]
    fn a_switch_on_a_locks_device_needs_a_grant_in_the_plan() {
        let live = door_home();
        let platforms = vec!["switch".to_owned(), "lock".to_owned()];
        let classes = BTreeMap::new();
        let access = json!({"reads": ["switch.strike"], "calls": ["switch.toggle"]});
        let problems = manifest_problems(
            &live,
            &platforms,
            &classes,
            &access,
            &[],
            &PlanScope::default(),
        );
        assert!(
            problems
                .iter()
                .any(|p| p.contains("`switch.strike` is sensitive")),
            "{problems:?}"
        );
        let listed = json!({"reads": ["switch.strike"], "calls": ["switch.toggle"], "sensitive": ["switch.strike"]});
        assert!(
            manifest_problems(
                &live,
                &platforms,
                &classes,
                &listed,
                &[],
                &PlanScope::default()
            )
            .is_empty()
        );
    }

    #[test]
    fn an_app_cannot_own_another_apps_id_or_share_its_prefix() {
        let live = live();
        let classes = BTreeMap::new();
        let platforms = vec!["light".to_owned(), "script".to_owned()];
        let scope = PlanScope {
            app_id: "kitchen".into(),
            others: BTreeMap::from([(
                "kitchen-run".to_owned(),
                vec!["script.ab_kitchen_run_unlock".to_owned()],
            )]),
        };
        let access = json!({"owns": ["script.ab_kitchen_run_unlock"]});
        let problems = manifest_problems(&live, &platforms, &classes, &access, &[], &scope);
        assert!(
            problems
                .iter()
                .any(|p| p.contains("is owned by app `kitchen-run`")),
            "{problems:?}"
        );
        assert!(problems.iter().any(|p| p.contains("start one another")));
    }
}
