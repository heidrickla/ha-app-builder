//! `entities`: every entity id written in the app exists in Home Assistant.

use crate::app::App;
use crate::js::{JsFacts, LitKind};
use crate::model::{Diagnostic, Input};
use crate::owned;
use crate::text::nearest;
use manifest_rules::{Sel, parse_entity, parse_sel};
use serde_json::Value;
use std::collections::BTreeSet;

pub fn check(input: &Input<'_>, app: &App, js: &JsFacts) -> Vec<Diagnostic> {
    let snap = input.snapshot;
    let known: BTreeSet<&str> = snap.entity_ids().collect();
    let own: BTreeSet<&str> = app.access.owns.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut check_id = |path: &str, pos: Option<(u32, u32)>, id: &str| {
        if known.contains(id)
            || own.contains(id)
            || !seen.insert((path.to_string(), pos, id.to_string()))
        {
            return;
        }
        let hint = nearest(
            id,
            known
                .iter()
                .copied()
                .filter(|k| k.split('.').next() == id.split('.').next()),
        )
        .map_or(String::new(), |n| format!(" Did you mean `{n}`?"));
        let d = Diagnostic::new(
            path,
            "unknown-entity",
            format!("`{id}` is not in Home Assistant.{hint}"),
        );
        out.push(match pos {
            Some(p) => d.at(p),
            None => d,
        });
    };

    for r in &app.access.reads {
        if let Some(Sel::Entity(..)) = parse_sel(r) {
            check_id("app.json", None, r);
        }
    }
    for lit in &js.lits {
        match lit.kind {
            LitKind::TargetEntity | LitKind::SpecEntity => {
                if parse_entity(&lit.value).is_some() {
                    check_id(&lit.path, Some(lit.pos), &lit.value);
                }
            }
            LitKind::SoftEntity => {
                if let Some((d, _)) = parse_entity(&lit.value)
                    && snap.catalogue.is_entity_domain(d)
                {
                    check_id(&lit.path, Some(lit.pos), &lit.value);
                }
            }
            _ => {}
        }
    }
    for file in owned::files(input.bundle) {
        for u in owned::service_uses(&file) {
            for e in u.entities.iter().filter(|e| parse_entity(e).is_some()) {
                check_id(&file.path, None, e);
            }
        }
        for e in owned::condition_entities(&file) {
            if parse_entity(&e).is_some() {
                check_id(&file.path, None, &e);
            }
        }
    }
    if let Some(bytes) = input.bundle.files.get("tests/acceptance.json")
        && let Ok(doc) = serde_json::from_slice::<Value>(bytes)
    {
        for id in acceptance_entities(&doc) {
            if parse_entity(&id).is_some() {
                check_id("tests/acceptance.json", None, &id);
            }
        }
    }
    out
}

/// Entity ids in the fixtures and in the expectations of `tests/acceptance.json`.
fn acceptance_entities(doc: &Value) -> Vec<String> {
    let mut ids = Vec::new();
    let fixtures = &doc["fixtures"];
    for s in fixtures["states"].as_array().into_iter().flatten() {
        ids.extend(s["entity_id"].as_str().map(str::to_string));
    }
    for key in ["registry", "entity_areas", "history"] {
        if let Some(map) = fixtures[key].as_object() {
            ids.extend(map.keys().cloned());
        }
    }
    for t in doc["tests"].as_array().into_iter().flatten() {
        for step in t["steps"].as_array().into_iter().flatten() {
            ids.extend(step["state"]["entity_id"].as_str().map(str::to_string));
        }
        for c in t["expect"]["calls"].as_array().into_iter().flatten() {
            match &c["target"] {
                Value::String(s) => ids.push(s.clone()),
                Value::Array(a) => {
                    ids.extend(a.iter().filter_map(Value::as_str).map(str::to_string));
                }
                _ => {}
            }
        }
    }
    ids
}
