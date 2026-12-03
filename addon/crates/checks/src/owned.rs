//! `owned`: each owned automation, script and helper is valid, and an automation or script
//! does only what the manifest allows, because it runs without a user (section 5 rules).
//!
//! This is an early advisory: it gives the person the reason before a publish. The decision is
//! the integration's, made at publish on the configuration Home Assistant loads; a template in
//! a trigger, a condition or a step's data is analysed there.

use crate::app::App;
use crate::model::{Bundle, Diagnostic, Input};
use manifest_rules::{
    Catalogue, Devices, OWNED_TRIGGER_PLATFORMS, SENSITIVE_READS, Sel, Service, TARGET_KEYS,
    call_plan, covered, domain_of, entity_needs_grant, expand_members, parse_entity, parse_sel,
    resolving, service_needs_grant, target_ids,
};
use serde_json::{Map, Value};
use std::collections::BTreeSet;

/// The step that carries a rendered call of an owned run, checked when its values are known.
pub const PROXY_SERVICE: &str = "app_builder.call";
/// The grant item a step whose service name is a template needs.
pub const COMPUTED_SERVICE: &str = "step:computed-service";
/// The grant item a step needs whose target a template picks when it runs.
pub const COMPUTED_TARGET: &str = "step:computed-target";
/// Events that carry states in their data.
const STATE_EVENTS: &[&str] = &["state_changed", "state_reported", "*"];

/// A parsed `owned/<entity_id>.json`.
pub struct OwnedFile {
    pub path: String,
    pub entity_id: String,
    pub config: Map<String, Value>,
}

/// What an `app_builder.call` step names beside its call.
#[derive(Debug, Default)]
pub struct Proxy {
    /// `None` when the value is missing or not plain text.
    pub app_id: Option<String>,
    pub step_id: Option<String>,
    /// Its data or target renders a template: the values are checked when rendered.
    pub rendered: bool,
}

/// One service call found in an owned configuration.
#[derive(Debug, Default)]
pub struct ServiceUse {
    pub path: String,
    pub service: String,
    pub templated_service: bool,
    /// The entity ids its target keys name, as Home Assistant reads them.
    pub entities: Vec<String>,
    /// Its target, a target key, a whole `data` or `target`, `data_template` or a data key
    /// renders a template.
    pub computed_target: bool,
    /// Data fields whose value renders a template; one the service resolves picks a target.
    pub templated_data: Vec<String>,
    /// `device_id`, `area_id`, `floor_id`, `label_id`: targets the manifest cannot cover.
    pub unnamed_targets: Vec<String>,
    pub data_fields: Vec<String>,
    /// The step's service data with its target merged in, as Home Assistant merges them.
    pub data: Map<String, Value>,
    /// Set for an `app_builder.call` step; `service` and the rest are then its inner call.
    pub proxy: Option<Proxy>,
}

impl ServiceUse {
    /// A template picks what the call acts on, so no static check bounds it.
    #[must_use]
    pub fn computes_target(&self, cat: &Catalogue) -> bool {
        let selectors = cat.services.get(&self.service).map(|s| &s.selectors);
        self.computed_target
            || self
                .templated_data
                .iter()
                .any(|k| resolving(selectors.and_then(|s| s.get(k)).map(String::as_str)).is_some())
    }
}

fn is_template(s: &str) -> bool {
    s.contains("{{") || s.contains("{%")
}

fn holds_template(v: &Value) -> bool {
    match v {
        Value::String(s) => is_template(s),
        Value::Array(items) => items.iter().any(holds_template),
        Value::Object(map) => map.iter().any(|(k, v)| is_template(k) || holds_template(v)),
        _ => false,
    }
}

/// The owned files that parse as `{entity_id, config}`; the bundle check reports the rest.
pub fn files(bundle: &Bundle) -> Vec<OwnedFile> {
    bundle
        .authored()
        .filter_map(|(path, bytes)| {
            let rest = path.strip_prefix("owned/")?;
            let id = rest.strip_suffix(".json")?;
            let Value::Object(map) = serde_json::from_slice(bytes).ok()? else {
                return None;
            };
            let Some(Value::Object(config)) = map.get("config") else {
                return None;
            };
            Some(OwnedFile {
                path: path.clone(),
                entity_id: id.to_string(),
                config: config.clone(),
            })
        })
        .collect()
}

fn strings(v: &Value) -> Vec<&str> {
    match v {
        Value::String(s) => vec![s.as_str()],
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

fn service_use(path: &str, map: &Map<String, Value>, service: &str, templated: bool) -> ServiceUse {
    let mut u = ServiceUse {
        path: path.to_string(),
        service: service.to_string(),
        templated_service: templated,
        ..ServiceUse::default()
    };
    let target = map.get("target");
    let data = map.get("data");
    // A target is only target keys; a whole data written as one template, or the legacy
    // rendered data, can name any of them.
    u.computed_target = map.contains_key("data_template")
        || target.is_some_and(holds_template)
        || data.is_some_and(|v| !v.is_object() && holds_template(v));
    let target = target.and_then(Value::as_object);
    let data = data.and_then(Value::as_object);
    for source in [Some(map), target, data].into_iter().flatten() {
        for (key, value) in source {
            if !TARGET_KEYS.contains(&key.as_str()) {
                continue;
            }
            if holds_template(value) {
                u.computed_target = true;
            } else if let Ok(ids) = target_ids(key, value) {
                // A target Home Assistant rejects is the call plan's finding.
                if key == "entity_id" {
                    u.entities.extend(ids);
                } else if !ids.is_empty() {
                    u.unnamed_targets.push(key.clone());
                }
            }
        }
    }
    for (key, value) in data.into_iter().flatten() {
        if TARGET_KEYS.contains(&key.as_str()) {
            continue;
        }
        // Home Assistant renders a data key too, so a templated key can be a target key.
        if is_template(key) {
            u.computed_target = true;
        } else if holds_template(value) {
            u.templated_data.push(key.clone());
        }
    }
    for (source, only_targets) in [(Some(map), true), (target, false), (data, false)] {
        for (key, value) in source.into_iter().flatten() {
            if !only_targets || TARGET_KEYS.contains(&key.as_str()) {
                u.data.insert(key.clone(), value.clone());
            }
        }
    }
    if let Some(d) = data {
        u.data_fields = d
            .keys()
            .filter(|k| !TARGET_KEYS.contains(&k.as_str()))
            .cloned()
            .collect();
    }
    u
}

fn plain(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .filter(|s| !is_template(s))
        .map(str::to_string)
}

/// An `app_builder.call` step, as the call its data names.
fn proxy_use(path: &str, map: &Map<String, Value>) -> ServiceUse {
    let empty = Map::new();
    let outer = map.get("data").and_then(Value::as_object).unwrap_or(&empty);
    let mut inner = Map::new();
    for key in ["data", "target"] {
        if let Some(v) = outer.get(key) {
            inner.insert(key.to_string(), v.clone());
        }
    }
    let service = plain(outer.get("service"));
    let mut u = service_use(
        path,
        &inner,
        service.as_deref().unwrap_or(""),
        service.is_none(),
    );
    u.proxy = Some(Proxy {
        app_id: plain(outer.get("app_id")),
        step_id: plain(outer.get("step_id")),
        rendered: u.computed_target || !u.templated_data.is_empty(),
    });
    u
}

fn collect_uses(path: &str, v: &Value, out: &mut Vec<ServiceUse>) {
    match v {
        Value::Array(items) => items.iter().for_each(|i| collect_uses(path, i, out)),
        Value::Object(map) => {
            let named = map
                .get("action")
                .or_else(|| map.get("service"))
                .and_then(Value::as_str);
            if named == Some(PROXY_SERVICE) {
                out.push(proxy_use(path, map));
            } else if let Some(svc) = named {
                out.push(service_use(path, map, svc, is_template(svc)));
            } else if let Some(t) = map.get("service_template").and_then(Value::as_str) {
                out.push(service_use(path, map, t, true));
            }
            for (key, value) in map {
                // Service data and targets are values, not nested steps.
                if !matches!(key.as_str(), "data" | "target" | "data_template") {
                    collect_uses(path, value, out);
                }
            }
        }
        _ => {}
    }
}

/// A call an owned automation or script makes when it runs, as Home Assistant makes it: a
/// literal service on the entity ids of its effective target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedCall {
    pub service: String,
    pub entities: Vec<String>,
}

/// The calls the enabled steps of an owned run make, for acceptance credit. Unlike
/// [`service_uses`], which bounds every reference for authorization, this follows only the
/// steps Home Assistant runs and leaves out a call whose service or target a template picks.
pub fn executed_calls(file: &OwnedFile, cat: &Catalogue) -> Vec<OwnedCall> {
    let mut out = Vec::new();
    // An automation that starts off never runs on its own.
    if file.entity_id.starts_with("automation.")
        && file.config.get("initial_state") == Some(&Value::Bool(false))
    {
        return out;
    }
    for key in ["actions", "action", "sequence"] {
        if let Some(v) = file.config.get(key) {
            executed(&file.path, v, cat, &mut out);
        }
    }
    out
}

/// The keys of a step that hold the steps it runs (`choose` options and `parallel` branches
/// carry theirs under `sequence`).
const NESTED_STEPS: [&str; 7] = [
    "sequence", "choose", "default", "then", "else", "parallel", "repeat",
];

fn executed(path: &str, v: &Value, cat: &Catalogue, out: &mut Vec<OwnedCall>) {
    match v {
        Value::Array(items) => items.iter().for_each(|i| executed(path, i, cat, out)),
        Value::Object(step) => {
            // Home Assistant skips a disabled step with everything under it; a templated
            // `enabled` is decided when it runs.
            if step.get("enabled").is_some_and(|e| e != &Value::Bool(true)) {
                return;
            }
            let named = step
                .get("action")
                .or_else(|| step.get("service"))
                .and_then(Value::as_str);
            if let Some(svc) = named.filter(|s| *s != PROXY_SERVICE && !is_template(s)) {
                let u = service_use(path, step, svc, false);
                if !u.computes_target(cat) {
                    out.push(OwnedCall {
                        service: svc.to_owned(),
                        entities: effective_entities(step),
                    });
                }
            }
            for key in NESTED_STEPS {
                if let Some(nested) = step.get(key) {
                    executed(path, nested, cat, out);
                }
            }
        }
        _ => {}
    }
}

/// The entity ids a call step acts on, with Home Assistant's precedence: the step's own
/// `entity_id` replaces its target's, and the target's keys replace the same keys of `data`.
fn effective_entities(step: &Map<String, Value>) -> Vec<String> {
    let within = |key: &str| step.get(key).and_then(Value::as_object);
    step.get("entity_id")
        .or_else(|| within("target").and_then(|t| t.get("entity_id")))
        .or_else(|| within("data").and_then(|d| d.get("entity_id")))
        .and_then(|v| target_ids("entity_id", v).ok())
        .unwrap_or_default()
}

/// Every service call in an automation's or script's steps.
pub fn service_uses(file: &OwnedFile) -> Vec<ServiceUse> {
    let mut out = Vec::new();
    for key in ["actions", "action", "sequence"] {
        if let Some(v) = file.config.get(key) {
            collect_uses(&file.path, v, &mut out);
        }
    }
    out
}

fn refs_in(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Array(items) => items.iter().for_each(|i| refs_in(i, out)),
        Value::Object(map) => {
            for (key, value) in map {
                if key == "entity_id" {
                    // A template is read by the integration's analysis at publish.
                    out.extend(
                        strings(value)
                            .into_iter()
                            .filter(|s| !is_template(s))
                            .map(str::to_string),
                    );
                } else {
                    refs_in(value, out);
                }
            }
        }
        _ => {}
    }
}

/// Entity ids named by triggers and conditions, including conditions inside steps.
pub fn condition_entities(file: &OwnedFile) -> Vec<String> {
    let mut out = Vec::new();
    for key in ["triggers", "trigger", "conditions", "condition"] {
        if let Some(v) = file.config.get(key) {
            refs_in(v, &mut out);
        }
    }
    for key in ["actions", "action", "sequence"] {
        if let Some(v) = file.config.get(key) {
            step_conditions(v, &mut out);
        }
    }
    out
}

fn step_conditions(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Array(items) => items.iter().for_each(|i| step_conditions(i, out)),
        Value::Object(map) => {
            for (key, value) in map {
                if matches!(
                    key.as_str(),
                    "conditions" | "condition" | "if" | "wait_for_trigger"
                ) {
                    refs_in(value, out);
                } else if !matches!(key.as_str(), "data" | "target" | "data_template") {
                    step_conditions(value, out);
                }
            }
        }
        _ => {}
    }
}

fn as_list(v: &Value) -> Vec<&Value> {
    match v {
        Value::Array(items) => items.iter().collect(),
        Value::Null => Vec::new(),
        other => vec![other],
    }
}

/// Every trigger of the configuration: its own and those its steps wait for.
fn triggers(file: &OwnedFile) -> Vec<&Map<String, Value>> {
    fn waits<'v>(v: &'v Value, out: &mut Vec<&'v Map<String, Value>>) {
        match v {
            Value::Array(items) => items.iter().for_each(|i| waits(i, out)),
            Value::Object(map) => {
                for (key, value) in map {
                    if key == "wait_for_trigger" {
                        out.extend(as_list(value).into_iter().filter_map(Value::as_object));
                    } else if !matches!(key.as_str(), "data" | "target" | "data_template") {
                        waits(value, out);
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for key in ["triggers", "trigger"] {
        if let Some(v) = file.config.get(key) {
            out.extend(as_list(v).into_iter().filter_map(Value::as_object));
        }
    }
    for key in ["actions", "action", "sequence"] {
        if let Some(v) = file.config.get(key) {
            waits(v, &mut out);
        }
    }
    out
}

fn trigger_needs(t: &Map<String, Value>, out: &mut BTreeSet<String>) {
    let platform = t
        .get("trigger")
        .or_else(|| t.get("platform"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let how = OWNED_TRIGGER_PLATFORMS
        .iter()
        .find(|(p, _)| *p == platform)
        .map(|(_, how)| *how);
    match how {
        None if platform.contains('.') && t.contains_key("target") => {}
        None => {
            out.insert(format!("trigger:{platform}"));
            out.insert("*".into());
        }
        Some("grant") => {
            out.insert(format!("trigger:{platform}"));
        }
        Some("event") => {
            let types: Vec<&str> = t
                .get("event_type")
                .map(as_list)
                .unwrap_or_default()
                .into_iter()
                .map(|v| v.as_str().filter(|s| !is_template(s)).unwrap_or("*"))
                .collect();
            if types.iter().any(|e| *e == "call_service" || *e == "*") {
                out.insert("trigger:event:call_service".into());
            }
            if types.iter().any(|e| STATE_EVENTS.contains(e)) {
                // The trigger filters on a literal entity id before it delivers the event.
                let data = t.get("event_data");
                let bound = data.is_some_and(|d| {
                    !holds_template(d)
                        && d.get("entity_id")
                            .is_some_and(|e| strings(e).iter().any(|s| parse_entity(s).is_some()))
                });
                if !bound {
                    out.insert("*".into());
                }
            }
        }
        Some(_) => {}
    }
}

fn step_needs(v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::Array(items) => items.iter().for_each(|i| step_needs(i, out)),
        Value::Object(map) => {
            let calls = map.contains_key("action") || map.contains_key("service");
            if !calls && !map.contains_key("condition") {
                if let Some(event) = map.get("event").and_then(Value::as_str) {
                    // Home Assistant fires an event step's type as written.
                    out.insert(format!("event:{event}"));
                } else if let Some(device) = map.get("device_id") {
                    out.insert(format!("device:{}", device.as_str().unwrap_or("*")));
                }
            }
            for (key, value) in map {
                if !matches!(
                    key.as_str(),
                    "data"
                        | "target"
                        | "data_template"
                        | "variables"
                        | "wait_for_trigger"
                        | "conditions"
                        | "condition"
                        | "if"
                        | "while"
                        | "until"
                ) {
                    step_needs(value, out);
                }
            }
        }
        _ => {}
    }
}

/// The grant items only an owned configuration can need, besides the access rows, as far as
/// they show without Home Assistant: an unreviewed trigger platform (and every state), a
/// conversation trigger, an event trigger on service calls or on every state change, a fired
/// event, a device action, and a step whose service or target is a template.
#[must_use]
pub fn needs(file: &OwnedFile, cat: &Catalogue) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if !matches!(domain_of(&file.entity_id), "automation" | "script") {
        return out;
    }
    for t in triggers(file) {
        trigger_needs(t, &mut out);
    }
    for key in ["actions", "action", "sequence"] {
        if let Some(v) = file.config.get(key) {
            step_needs(v, &mut out);
        }
    }
    // An `app_builder.call` step has its rendered call checked each time it runs instead.
    for u in service_uses(file).iter().filter(|u| u.proxy.is_none()) {
        if u.templated_service {
            out.insert(COMPUTED_SERVICE.into());
        }
        if u.computes_target(cat) {
            out.insert(COMPUTED_TARGET.into());
        }
    }
    out
}

/// A sensitive entity is allowed when a listed sensitive read matches it.
fn is_granted(app: &App, entity: &str) -> bool {
    let Some((domain, _)) = parse_entity(entity) else {
        return false;
    };
    app.access.sensitive.iter().any(|s| match parse_sel(s) {
        Some(Sel::All) => true,
        Some(Sel::Domain(d, _)) => d == domain,
        Some(Sel::Entity(..)) => s == entity,
        None => false,
    })
}

const AUTOMATION_KEYS: &[&str] = &[
    "alias",
    "description",
    "triggers",
    "conditions",
    "actions",
    "mode",
];
const SCRIPT_KEYS: &[&str] = &["alias", "description", "sequence", "fields", "mode", "icon"];

fn schema_keys(domain: &str) -> Option<(&'static [&'static str], &'static [&'static str])> {
    // (allowed, required) per kind, from the storage schemas in section 8.
    Some(match domain {
        "automation" => (AUTOMATION_KEYS, &["alias", "triggers", "actions"]),
        "script" => (SCRIPT_KEYS, &["alias", "sequence"]),
        "input_boolean" => (&["name", "initial", "icon"], &["name"]),
        "input_button" => (&["name", "icon"], &["name"]),
        "input_number" => (
            &[
                "name",
                "min",
                "max",
                "step",
                "initial",
                "mode",
                "unit_of_measurement",
                "icon",
            ],
            &["name", "min", "max"],
        ),
        "input_text" => (
            &[
                "name",
                "min",
                "max",
                "initial",
                "pattern",
                "mode",
                "unit_of_measurement",
                "icon",
            ],
            &["name"],
        ),
        "input_select" => (
            &["name", "options", "initial", "icon"],
            &["name", "options"],
        ),
        "input_datetime" => (
            &["name", "has_date", "has_time", "initial", "icon"],
            &["name"],
        ),
        "counter" => (
            &[
                "name", "initial", "minimum", "maximum", "step", "restore", "icon",
            ],
            &["name"],
        ),
        "timer" => (&["name", "duration", "restore", "icon"], &["name"]),
        "schedule" => (
            &[
                "name",
                "icon",
                "monday",
                "tuesday",
                "wednesday",
                "thursday",
                "friday",
                "saturday",
                "sunday",
            ],
            &["name"],
        ),
        _ => return None,
    })
}

pub fn check(input: &Input<'_>, app: &App) -> Vec<Diagnostic> {
    let cat = &input.snapshot.catalogue;
    let mut out = Vec::new();
    for file in files(input.bundle) {
        let path = file.path.as_str();
        let domain = domain_of(&file.entity_id);
        let mut d = |rule: &str, m: String| out.push(Diagnostic::new(path, rule, m));
        match schema_keys(domain) {
            None => d(
                "config",
                format!("`{domain}` is not an automation, script or helper"),
            ),
            Some((allowed, required)) => {
                for k in file.config.keys() {
                    if !allowed.contains(&k.as_str()) {
                        d("config", format!("`{k}` is not a field of a {domain}"));
                    }
                }
                for k in required {
                    if !file.config.contains_key(*k) {
                        d("config", format!("a {domain} needs `{k}`"));
                    }
                }
            }
        }
        for m in input
            .snapshot
            .config_errors
            .get(&file.entity_id)
            .into_iter()
            .flatten()
        {
            d("config", m.clone());
        }
        let sensitive = |item: &str| app.access.sensitive.iter().any(|s| s == item);
        for item in needs(&file, cat) {
            if !sensitive(&item) {
                d(
                    "not-granted",
                    format!(
                        "this {domain} needs an admin grant on `{item}`: list it in access.sensitive"
                    ),
                );
            }
            if item == "*" && !app.access.reads.iter().any(|r| r == "*") {
                d(
                    "uncovered-entity",
                    format!("this {domain} reads every state: add `*` to access.reads"),
                );
            }
        }
        let mut step_ids = BTreeSet::new();
        for u in service_uses(&file) {
            if let Some(p) = &u.proxy {
                if p.app_id.as_deref() != Some(app.id.as_str()) {
                    d(
                        "proxy",
                        format!(
                            "an `{PROXY_SERVICE}` step calls for the app `{}`, not this one",
                            p.app_id.as_deref().unwrap_or("?")
                        ),
                    );
                }
                match &p.step_id {
                    None => d(
                        "proxy",
                        format!("an `{PROXY_SERVICE}` step's `step_id` is plain text"),
                    ),
                    Some(id) if !step_ids.insert(id.clone()) => d(
                        "proxy",
                        format!("two `{PROXY_SERVICE}` steps have the id `{id}`"),
                    ),
                    Some(_) => {}
                }
                if u.templated_service {
                    d(
                        "proxy",
                        format!("an `{PROXY_SERVICE}` step's `service` is plain text"),
                    );
                    continue;
                }
            } else if u.templated_service {
                continue; // its grant item is one of the needs above
            }
            let svc = u.service.as_str();
            if !svc.contains('.') {
                d("service-name", format!("`{svc}` is not `domain.service`"));
                continue;
            }
            if !app.access.calls.contains(&u.service) {
                d(
                    "service-not-in-calls",
                    format!("`{svc}` is not in access.calls"),
                );
            }
            if service_needs_grant(cat, svc) && !sensitive(svc) {
                d(
                    "not-granted",
                    format!("`{svc}` is sensitive: list it in access.sensitive"),
                );
            }
            if u.proxy.as_ref().is_some_and(|p| p.rendered) {
                continue; // the values are checked when they are rendered
            }
            let (reached, unnamed) = if u.computes_target(cat) {
                // Its grant item is one of the needs above; what it names literally is checked.
                (u.entities.clone(), u.unnamed_targets.clone())
            } else {
                let described = cat.services.get(svc).map(Service::description);
                match call_plan(svc, described.as_ref(), &u.data) {
                    Ok(plan) => {
                        let (reached, unnamed) = plan_targets(&plan.targets);
                        if plan.expects_entities && reached.is_empty() && unnamed.is_empty() {
                            d(
                                "target",
                                format!("`{svc}` acts on entities; give it an entity_id"),
                            );
                        }
                        (reached, unnamed)
                    }
                    Err(m) => {
                        d("target", m);
                        continue;
                    }
                }
            };
            for f in &unnamed {
                d(
                    "target",
                    format!(
                        "`{f}` cannot be checked against the manifest; name the entities instead"
                    ),
                );
            }
            for e in &reached {
                call_rules(input, app, e, None, &mut d);
                if parse_entity(e).is_some() {
                    // A group's members are reached with it, and each must be allowed.
                    let members = |id: &str| input.snapshot.members_of(id);
                    let start = BTreeSet::from([e.clone()]);
                    match expand_members(&start, &members) {
                        Ok(all) => {
                            for m in all.iter().filter(|m| *m != e) {
                                call_rules(input, app, m, Some(e), &mut d);
                            }
                        }
                        Err(m) => d("target", m),
                    }
                }
            }
        }
        for e in condition_entities(&file) {
            read_rules(input, app, &e, &mut d);
        }
    }
    out
}

/// The entity ids a call plan's targets name, once each in order, and the other target keys
/// it names ids under.
fn plan_targets(targets: &[Map<String, Value>]) -> (Vec<String>, Vec<String>) {
    let (mut reached, mut unnamed) = (Vec::new(), Vec::new());
    for map in targets {
        for (key, ids) in map {
            let ids = strings(ids);
            if key == "entity_id" {
                for id in ids {
                    if !reached.iter().any(|r| r == id) {
                        reached.push(id.to_string());
                    }
                }
            } else if !ids.is_empty() && !unnamed.contains(key) {
                unnamed.push(key.clone());
            }
        }
    }
    (reached, unnamed)
}

/// A trigger or condition reads the entity: it must be covered, and reading it needs a grant
/// only where it, or a member it shows, is of a domain in `SENSITIVE_READS` (decision 1a).
fn read_rules(input: &Input<'_>, app: &App, e: &str, d: &mut impl FnMut(&str, String)) {
    if parse_entity(e).is_none() {
        d("target", format!("`{e}` is not an entity id"));
        return;
    }
    if !covered(&app.access, e) {
        d(
            "uncovered-entity",
            format!("`{e}` is not in access.reads or access.owns"),
        );
        return;
    }
    if is_granted(app, e) {
        return; // a grant on the entity read covers what it shows
    }
    let members = |id: &str| input.snapshot.members_of(id);
    let start = BTreeSet::from([e.to_string()]);
    let shown = match expand_members(&start, &members) {
        Ok(all) => all,
        Err(m) => {
            d(
                "not-granted",
                format!("reading `{e}`: {m}; list it in access.sensitive"),
            );
            return;
        }
    };
    if let Some(m) = shown.iter().find(|m| {
        parse_entity(m).is_some_and(|(dom, _)| SENSITIVE_READS.contains(&dom))
            && !is_granted(app, m)
    }) {
        let via = if m == e {
            String::new()
        } else {
            format!(" (it shows `{m}`)")
        };
        d(
            "not-granted",
            format!("reading `{e}`{via} needs an admin grant: list it in access.sensitive"),
        );
    }
}

/// A service call acts on the entity, directly or as a member of the group given.
fn call_rules(
    input: &Input<'_>,
    app: &App,
    e: &str,
    group: Option<&str>,
    d: &mut impl FnMut(&str, String),
) {
    let from = group
        .map(|g| format!(" (a member of `{g}`)"))
        .unwrap_or_default();
    let class_of = |id: &str| {
        input
            .snapshot
            .entity(id)
            .and_then(|f| f.device_class.clone())
    };
    let siblings = |id: &str| input.snapshot.siblings_of(id);
    let entities = |domain: &str| input.snapshot.entities_in(domain);
    let devices = Devices {
        siblings: &siblings,
        entities: &entities,
    };
    if parse_entity(e).is_none() {
        d("target", format!("`{e}` is not an entity id"));
    } else if !covered(&app.access, e) {
        d(
            "uncovered-entity",
            format!("`{e}`{from} is not in access.reads or access.owns"),
        );
    } else if entity_needs_grant(&app.access, e, &class_of, devices) && !is_granted(app, e) {
        d(
            "not-granted",
            format!("`{e}`{from} is sensitive: its read must be listed in access.sensitive"),
        );
    }
}
