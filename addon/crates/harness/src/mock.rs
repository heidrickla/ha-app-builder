//! The mock home (architecture section 12): fixture states, areas, stores and fetch answers,
//! the built-in effects of the common services, a call log, and the integration's section 5
//! enforcement on every op, through `manifest-rules`, so a call outside the manifest fails here
//! exactly as it does in Home Assistant.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use ha::{
    AreaEntry, CurrentUser, DeviceEntry, EntityEntry, FloorEntry, HaConfig, HaState, HaUser,
    HomeAssistant, LabelEntry, ServiceDesc, ServiceMap,
};
use manifest_rules::{
    Access, Catalogue, Devices, MOBILE_APP, TARGET_KEYS, acts_indirectly, call_plan, call_refusal,
    covered_runtime, domain_of, entity_id_arg, expand_members, mobile_app_description,
};
use serde_json::{Map, Value, json};

use crate::fixtures::{DEFAULT_NOW, Fixtures, RegistryFixture};
use crate::history;
use crate::time::{format_iso, parse_iso};

/// An error reply: a code of architecture section 4 and a message naming the item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpError {
    pub code: String,
    pub message: String,
}

impl OpError {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

pub type OpResult = Result<Value, OpError>;

/// One service call that reached Home Assistant.
#[derive(Debug, Clone, PartialEq)]
pub struct CallRecord {
    /// `domain.service`.
    pub service: String,
    /// The service data without the target.
    pub data: Map<String, Value>,
    /// The entities the call resolved to.
    pub entities: Vec<String>,
    /// Virtual milliseconds since the page loaded.
    pub at_ms: u64,
    /// The call asked for a response and changes nothing, such as `weather.get_forecasts`.
    pub reads: bool,
}

/// A `diag` report from the SDK.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diag {
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sub {
    States,
    Entities,
}

/// The order of a facts subscription's first event and its reply on the port. The panel promises
/// neither: Home Assistant can send a subscription's result and its first event in separate frames.
/// (A states snapshot always comes first: the panel holds that reply until it has passed.)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Ack {
    #[default]
    EventFirst,
    ReplyFirst,
}

/// What an op did besides answering: events to post to the frame around the reply.
#[derive(Debug, Default)]
pub struct Outcome {
    /// Events delivered before the reply.
    pub before: Vec<Value>,
    /// Events delivered after the reply.
    pub events: Vec<Value>,
}

const ON_OFF: &[&str] = &[
    "light",
    "switch",
    "fan",
    "input_boolean",
    "humidifier",
    "siren",
    "automation",
    "valve",
    "script",
];

const RESPONSE_ONLY: &[&str] = &[
    "weather.get_forecasts",
    "calendar.get_events",
    "todo.get_items",
];

const LIMITS: &[(&str, usize, u64)] = &[
    ("call", 20, 1_000),
    ("fetch", 30, 60_000),
    ("store_set", 10, 1_000),
    ("history", 30, 60_000),
];

const MAX_VALUE: usize = 256 * 1024;
const MAX_BODY: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResponseSupport {
    None,
    Optional,
    Only,
}

pub struct Home {
    states: BTreeMap<String, HaState>,
    registry: BTreeMap<String, RegistryFixture>,
    entity_areas: BTreeMap<String, String>,
    areas: Vec<crate::fixtures::AreaFixture>,
    floors: Vec<crate::fixtures::FloorFixture>,
    labels: Vec<crate::fixtures::LabelFixture>,
    user: crate::fixtures::UserFixture,
    stores_user: Map<String, Value>,
    stores_shared: Map<String, Value>,
    fetch: Vec<crate::fixtures::FetchFixture>,
    history: BTreeMap<String, Vec<(f64, Value)>>,
    responses: BTreeMap<String, Map<String, Value>>,
    now: f64,
    services: ServiceMap,
    access: Access,
    grants: BTreeSet<String>,
    subs: BTreeMap<u64, Sub>,
    hits: BTreeMap<&'static str, VecDeque<u64>>,
    /// Virtual milliseconds since the page loaded, set by the driver before each op.
    pub clock_ms: u64,
    pub log: Vec<CallRecord>,
    pub diags: Vec<Diag>,
    /// Ops the harness counts for the render budget: `(op, canonical args)`.
    pub ops: Vec<(String, String)>,
    /// Things that fail a test without failing the op, such as a fetch no fixture answers.
    pub violations: Vec<String>,
    /// Every refusal the enforcement made.
    pub refusals: Vec<(String, OpError)>,
    /// Answers every entity query with nothing, for the empty-home render check.
    pub empty_queries: bool,
    /// Where the facts event goes against its reply.
    pub ack: Ack,
}

fn state_dict(s: &HaState) -> Value {
    json!({
        "entity_id": s.entity_id,
        "state": s.state,
        "attributes": s.attributes,
        "last_changed": s.last_changed,
        "last_reported": s.last_updated,
        "last_updated": s.last_updated,
        "context": {"id": "mock", "parent_id": null, "user_id": null},
    })
}

/// The ids of one target key in a plan's target map, which holds lists of canonical ids.
fn ids_of(map: &Map<String, Value>, key: &str) -> Vec<String> {
    map.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn strip_prefix(text: &str, prefix: &str) -> String {
    match text.strip_prefix(&format!("{prefix} ")) {
        Some(rest) if !prefix.is_empty() && !rest.trim().is_empty() => rest.trim().to_string(),
        _ => text.to_string(),
    }
}

/// A service description from the catalogue the checks use: fields with their selectors, and
/// the target domains.
#[must_use]
pub fn services_from_catalogue(cat: &Catalogue) -> ServiceMap {
    let mut map: ServiceMap = BTreeMap::new();
    for (key, svc) in &cat.services {
        let Some((domain, name)) = key.split_once('.') else {
            continue;
        };
        let mut described = svc.description();
        map.entry(domain.to_string()).or_default().insert(
            name.to_string(),
            ServiceDesc {
                fields: described["fields"].as_object().cloned().unwrap_or_default(),
                target: described.get_mut("target").map(Value::take),
                response: described.get_mut("response").map(Value::take),
                ..ServiceDesc::default()
            },
        );
    }
    map
}

impl Home {
    /// # Panics
    /// Never: a malformed fixture time falls back to the default clock.
    #[must_use]
    pub fn new(fixtures: &Fixtures, access: &Access, mut services: ServiceMap) -> Self {
        // Home Assistant builds a companion app's notify service per phone, so no catalogue
        // holds one: the home has each one the app calls, as it has each entity the app reads.
        for call in &access.calls {
            if let Some(device) = call.strip_prefix(MOBILE_APP) {
                let mut desc = mobile_app_description();
                services.entry("notify".to_owned()).or_default().insert(
                    format!("mobile_app_{device}"),
                    ServiceDesc {
                        fields: desc["fields"]
                            .as_object_mut()
                            .map(std::mem::take)
                            .unwrap_or_default(),
                        ..ServiceDesc::default()
                    },
                );
            }
        }
        let now = parse_iso(fixtures.now.as_deref().unwrap_or(DEFAULT_NOW))
            .or_else(|| parse_iso(DEFAULT_NOW))
            .unwrap_or(0.0);
        let stamp = format_iso(now);
        let states = fixtures
            .states
            .iter()
            .map(|s| {
                (
                    s.entity_id.clone(),
                    HaState {
                        entity_id: s.entity_id.clone(),
                        state: s.state.clone(),
                        attributes: s.attributes.clone(),
                        last_changed: Some(stamp.clone()),
                        last_updated: Some(stamp.clone()),
                    },
                )
            })
            .collect();
        let history = fixtures
            .history
            .iter()
            .map(|(id, points)| {
                let mut list: Vec<(f64, Value)> = points
                    .iter()
                    .filter_map(|p| Some((parse_iso(&p.t)?, p.v.clone().unwrap_or(Value::Null))))
                    .collect();
                list.sort_by(|a, b| a.0.total_cmp(&b.0));
                (id.clone(), list)
            })
            .collect();
        let grants = access
            .sensitive
            .iter()
            .chain(&access.internet)
            .cloned()
            .collect();
        Self {
            states,
            registry: fixtures.registry.clone(),
            entity_areas: fixtures.entity_areas.clone(),
            areas: fixtures.areas.clone(),
            floors: fixtures.floors.clone(),
            labels: fixtures.labels.clone(),
            user: fixtures.user.clone(),
            stores_user: fixtures.stores.user.clone(),
            stores_shared: fixtures.stores.shared.clone(),
            fetch: fixtures.fetch.clone(),
            history,
            responses: fixtures.responses.clone(),
            now,
            services,
            access: access.clone(),
            grants,
            subs: BTreeMap::new(),
            hits: BTreeMap::new(),
            clock_ms: 0,
            log: Vec::new(),
            diags: Vec::new(),
            ops: Vec::new(),
            violations: Vec::new(),
            refusals: Vec::new(),
            empty_queries: false,
            ack: Ack::default(),
        }
    }

    #[must_use]
    pub fn user_json(&self) -> Value {
        json!({"id": self.user.id, "name": self.user.name, "is_admin": self.user.is_admin})
    }

    #[must_use]
    pub fn now(&self) -> f64 {
        self.now
    }

    #[must_use]
    pub fn entity_ids(&self) -> Vec<String> {
        self.states.keys().cloned().collect()
    }

    #[must_use]
    pub fn state_of(&self, id: &str) -> Option<&HaState> {
        self.states.get(id)
    }

    // ---- matching ----

    fn device_class_of(&self, id: &str) -> Option<String> {
        if let Some(c) = self
            .states
            .get(id)
            .and_then(|s| s.attributes.get("device_class"))
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
        {
            return Some(c.to_string());
        }
        self.registry.get(id).and_then(|r| r.device_class.clone())
    }

    /// The other entities on the same registry device.
    fn siblings_of(&self, id: &str) -> Vec<String> {
        let Some(device) = self.registry.get(id).and_then(|r| r.device_id.as_deref()) else {
            return Vec::new();
        };
        self.registry
            .iter()
            .filter(|(k, r)| k.as_str() != id && r.device_id.as_deref() == Some(device))
            .map(|(k, _)| k.clone())
            .collect()
    }

    fn entities_in(&self, domain: &str) -> Vec<String> {
        self.states
            .keys()
            .chain(self.registry.keys())
            .filter(|k| domain_of(k) == domain)
            .cloned()
            .collect()
    }

    fn granted(&self, item: &str) -> bool {
        self.grants.contains(item)
    }

    fn covered_runtime(&self, id: &str, camera_needs_grant: bool) -> bool {
        covered_runtime(
            &self.access,
            id,
            &|e| self.device_class_of(e),
            &|item| self.granted(item),
            camera_needs_grant,
        )
    }

    /// The entities a group lists in its `entity_id` attribute.
    fn members_of(&self, id: &str) -> Vec<String> {
        match self
            .states
            .get(id)
            .and_then(|s| s.attributes.get("entity_id"))
        {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            Some(Value::String(one)) => vec![one.clone()],
            _ => Vec::new(),
        }
    }

    fn area_of(&self, id: &str) -> Option<&crate::fixtures::AreaFixture> {
        let area_id = self.entity_areas.get(id)?;
        self.areas.iter().find(|a| &a.area_id == area_id)
    }

    // ---- facts ----

    fn clean_name(&self, id: &str) -> String {
        let reg = self.registry.get(id);
        let friendly = self
            .states
            .get(id)
            .and_then(|s| s.attributes.get("friendly_name"))
            .and_then(Value::as_str)
            .unwrap_or(id)
            .to_string();
        let part = reg.and_then(|r| r.name.clone().or_else(|| r.original_name.clone()));
        let device = reg.and_then(|r| r.device_name.clone());
        let mut name = if let Some(device_name) = device {
            let stripped = part.as_deref().map(|p| strip_prefix(p, &device_name));
            match stripped {
                Some(s) if !s.is_empty() && s != device_name => s,
                _ => device_name,
            }
        } else {
            part.unwrap_or(friendly)
        };
        if let Some(area) = self.area_of(id) {
            name = strip_prefix(&name, &area.name);
        }
        name
    }

    /// `{entities, areas, floors, labels}` for the entities the app may read.
    #[must_use]
    pub fn facts(&self) -> Value {
        if self.empty_queries {
            return json!({"entities": [], "areas": [], "floors": [], "labels": []});
        }
        let ids: BTreeSet<&String> = self.states.keys().chain(self.registry.keys()).collect();
        let mut entities = Vec::new();
        let mut area_ids = BTreeSet::new();
        let mut label_ids = BTreeSet::new();
        for id in ids {
            if !self.covered_runtime(id, true) {
                continue;
            }
            let reg = self.registry.get(id);
            let state = self.states.get(id);
            let area = self.area_of(id);
            let mut labels: Vec<String> = reg.map(|r| r.labels.clone()).unwrap_or_default();
            labels.sort();
            let unit = state
                .and_then(|s| s.attributes.get("unit_of_measurement"))
                .and_then(Value::as_str);
            entities.push(json!({
                "entity_id": id,
                "name": self.clean_name(id),
                "device_name": reg.and_then(|r| r.device_name.clone()),
                "area_id": area.map(|a| a.area_id.clone()),
                "floor_id": area.and_then(|a| a.floor_id.clone()),
                "labels": labels,
                "device_class": self.device_class_of(id),
                "unit": unit,
                "entity_category": reg.and_then(|r| r.entity_category.clone()),
                "hidden": reg.is_some_and(|r| r.hidden),
            }));
            if let Some(a) = area {
                area_ids.insert(a.area_id.clone());
            }
            label_ids.extend(labels);
        }
        let areas: Vec<&crate::fixtures::AreaFixture> = self
            .areas
            .iter()
            .filter(|a| area_ids.contains(&a.area_id))
            .collect();
        let floor_ids: BTreeSet<&str> =
            areas.iter().filter_map(|a| a.floor_id.as_deref()).collect();
        json!({
            "entities": entities,
            "areas": areas.iter().map(|a| json!({"area_id": a.area_id, "name": a.name, "floor_id": a.floor_id})).collect::<Vec<_>>(),
            "floors": self.floors.iter().filter(|f| floor_ids.contains(f.floor_id.as_str())).map(|f| json!({"floor_id": f.floor_id, "name": f.name, "level": f.level})).collect::<Vec<_>>(),
            "labels": self.labels.iter().filter(|l| label_ids.contains(&l.label_id)).map(|l| json!({"label_id": l.label_id, "name": l.name})).collect::<Vec<_>>(),
        })
    }

    // ---- ops ----

    fn limit(&mut self, op: &'static str) -> Result<(), OpError> {
        let &(_, count, window) = LIMITS.iter().find(|(o, ..)| *o == op).expect("limited op");
        let now = self.clock_ms;
        let hits = self.hits.entry(op).or_default();
        while hits
            .front()
            .is_some_and(|t| now.saturating_sub(*t) >= window)
        {
            hits.pop_front();
        }
        if hits.len() >= count {
            return Err(OpError::new(
                "rate_limited",
                format!("`{op}` is limited to {count} in {} s", window / 1000),
            ));
        }
        hits.push_back(now);
        Ok(())
    }

    /// Answers one op of protocol v1. `request_id` names a subscription the op opens.
    pub fn handle(&mut self, request_id: u64, op: &str, args: &Value) -> (OpResult, Outcome) {
        self.ops.push((op.to_string(), args.to_string()));
        let mut out = Outcome::default();
        let states = || {
            let readable = self.states.values();
            let readable = readable.filter(|s| self.covered_runtime(&s.entity_id, true));
            readable.map(state_dict).collect::<Vec<_>>()
        };
        let result = match op {
            "states" => Ok(json!({ "states": states() })),
            "subscribe" => {
                // As the integration answers it: with `snapshot`, the states are the first event.
                if args["snapshot"] == true {
                    out.before
                        .push(json!({"event": "states", "sub": request_id, "states": states()}));
                }
                self.subs.insert(request_id, Sub::States);
                Ok(Value::Null)
            }
            "entities" => {
                // The facts come as an event and the reply carries nothing, since Home Assistant's
                // subscribeMessage drops a result's payload; `ack` decides which the port carries first.
                self.subs.insert(request_id, Sub::Entities);
                let facts = json!({"event": "entities", "sub": request_id, "facts": self.facts()});
                match self.ack {
                    Ack::EventFirst => out.before.push(facts),
                    Ack::ReplyFirst => out.events.push(facts),
                }
                Ok(Value::Null)
            }
            "unsubscribe" => {
                if let Some(sub) = args["sub"].as_u64() {
                    self.subs.remove(&sub);
                }
                Ok(Value::Null)
            }
            "history" => self.history(args),
            "call" => self.call(args, &mut out),
            "store_get" => self.store_get(args),
            "store_set" => self.store_set(args),
            "fetch" => self.fetch(args),
            "diag" => {
                self.diags.push(Diag {
                    level: args["level"].as_str().unwrap_or("error").to_string(),
                    message: args["message"].as_str().unwrap_or_default().to_string(),
                });
                Ok(Value::Null)
            }
            other => Err(OpError::new(
                "unknown_command",
                format!("`{other}` is not an op"),
            )),
        };
        if let Err(e) = &result {
            self.refusals.push((op.to_string(), e.clone()));
        }
        (result, out)
    }

    fn history(&mut self, args: &Value) -> OpResult {
        self.limit("history")?;
        let id =
            entity_id_arg(&args["entity_id"]).map_err(|m| OpError::new("invalid_target", m))?;
        let id = id.as_str();
        if !self.covered_runtime(id, true) {
            return Err(OpError::new(
                "outside_manifest",
                format!("`{id}` is not in the app's reads"),
            ));
        }
        let (Some(start), Some(end)) = (
            args["start"].as_str().and_then(parse_iso),
            args["end"].as_str().and_then(parse_iso),
        ) else {
            return Err(OpError::new(
                "home_assistant_error",
                "start and end are times",
            ));
        };
        if end <= start || end - start > 8.0 * 86_400.0 {
            return Err(OpError::new(
                "history_unavailable",
                "the span is empty or over 8 days",
            ));
        }
        let every = args["every"].as_f64().unwrap_or(0.0);
        if !(300.0..=86_400.0).contains(&every) {
            return Err(OpError::new(
                "home_assistant_error",
                "every is 300 to 86,400 seconds",
            ));
        }
        let state = self.states.get(id);
        let class = state
            .and_then(|s| s.attributes.get("state_class"))
            .and_then(Value::as_str);
        let fn_name = args["fn"]
            .as_str()
            .map_or_else(|| history::default_fn(class), str::to_string);
        let points = self.history.get(id).map_or(&[][..], Vec::as_slice);
        let read = |s: f64, e: f64| history::read(points, s, e, every, &fn_name);
        let first = read(start, end);
        let previous = args["compare"]
            .as_bool()
            .unwrap_or(false)
            .then(|| read(start - (end - start), start).points);
        let unit = state
            .and_then(|s| s.attributes.get("unit_of_measurement"))
            .and_then(Value::as_str);
        Ok(json!({
            "entity_id": id,
            "unit": unit,
            "kind": first.kind,
            "points": first.points,
            "previous": previous,
            "source": "history",
        }))
    }

    fn store_entry(&self, what: &str) -> Result<manifest_rules::Scope, OpError> {
        self.access
            .stores
            .iter()
            .find(|s| s.what == what)
            .map(|s| s.scope)
            .ok_or_else(|| {
                OpError::new(
                    "outside_manifest",
                    format!("`{what}` is not one of the app's stores"),
                )
            })
    }

    fn store_get(&self, args: &Value) -> OpResult {
        let what = args["what"].as_str().unwrap_or_default();
        let scope = self.store_entry(what)?;
        let map = match scope {
            manifest_rules::Scope::User => &self.stores_user,
            manifest_rules::Scope::Shared => &self.stores_shared,
        };
        Ok(json!({"value": map.get(what).cloned().unwrap_or(Value::Null)}))
    }

    fn store_set(&mut self, args: &Value) -> OpResult {
        self.limit("store_set")?;
        let what = args["what"].as_str().unwrap_or_default();
        let scope = self.store_entry(what)?;
        let value = args.get("value").cloned().unwrap_or(Value::Null);
        if value.to_string().len() > MAX_VALUE {
            return Err(OpError::new(
                "too_large",
                "a stored value is at most 256 KiB",
            ));
        }
        let map = match scope {
            manifest_rules::Scope::User => &mut self.stores_user,
            manifest_rules::Scope::Shared => &mut self.stores_shared,
        };
        map.insert(what.to_string(), value);
        Ok(Value::Null)
    }

    fn fetch(&mut self, args: &Value) -> OpResult {
        self.limit("fetch")?;
        let url = args["url"].as_str().unwrap_or_default();
        let method = args["method"].as_str().unwrap_or("GET");
        if !matches!(method, "GET" | "POST") {
            return Err(OpError::new("home_assistant_error", "GET and POST only"));
        }
        let host = allowed_host(url, &self.access.internet)?;
        if !self.granted(&host) {
            return Err(OpError::new(
                "not_granted",
                format!("`{host}` needs an admin grant"),
            ));
        }
        if args["body"].as_str().is_some_and(|b| b.len() > MAX_BODY) {
            return Err(OpError::new(
                "too_large",
                "a request body is at most 64 KiB",
            ));
        }
        if let Some(f) = self
            .fetch
            .iter()
            .find(|f| f.method.eq_ignore_ascii_case(method) && f.url == url)
        {
            Ok(json!({
                "status": f.status,
                "content_type": f.content_type,
                "body": f.body,
                "encoding": "text",
                "truncated": false,
            }))
        } else {
            self.violations.push(format!(
                "fetch {method} {url} has no entry in fixtures.fetch"
            ));
            Err(OpError::new("fetch_failed", "the upstream did not answer"))
        }
    }

    /// Seconds since the epoch on the mock's clock.
    #[allow(clippy::cast_precision_loss)]
    fn clock_s(&self) -> f64 {
        self.now + self.clock_ms as f64 / 1000.0
    }

    /// The state events a change produces for the subscribed frame.
    fn state_events(&self, id: &str, new: Option<&HaState>, old: Option<&HaState>) -> Vec<Value> {
        if !self.covered_runtime(id, true) {
            return Vec::new();
        }
        self.subs
            .iter()
            .filter(|(_, k)| **k == Sub::States)
            .map(|(sub, _)| {
                json!({"event": "state", "sub": sub, "entity_id": id,
                       "new": new.map(state_dict), "old": old.map(state_dict)})
            })
            .collect()
    }

    /// Sets a state as a step or a test does, and returns the events for the frame.
    pub fn set_state(
        &mut self,
        id: &str,
        state: &str,
        attributes: Option<Map<String, Value>>,
    ) -> Vec<Value> {
        let old = self.states.get(id).cloned();
        let stamp = format_iso(self.clock_s());
        let mut next = old.clone().unwrap_or_else(|| HaState {
            entity_id: id.to_string(),
            state: String::new(),
            attributes: Map::new(),
            last_changed: Some(stamp.clone()),
            last_updated: Some(stamp.clone()),
        });
        if next.state != state {
            next.last_changed = Some(stamp.clone());
        }
        state.clone_into(&mut next.state);
        if let Some(a) = attributes {
            next.attributes = a;
        }
        next.last_updated = Some(stamp);
        self.states.insert(id.to_string(), next.clone());
        self.state_events(id, Some(&next), old.as_ref())
    }

    /// The facts event for subscribers of `entities`, after a registry change.
    #[must_use]
    pub fn facts_events(&self) -> Vec<Value> {
        let facts = self.facts();
        self.subs
            .iter()
            .filter(|(_, k)| **k == Sub::Entities)
            .map(|(sub, _)| json!({"event": "entities", "sub": sub, "facts": facts}))
            .collect()
    }

    fn support_of(&self, domain: &str, service: &str) -> ResponseSupport {
        let key = format!("{domain}.{service}");
        if RESPONSE_ONLY.contains(&key.as_str()) {
            return ResponseSupport::Only;
        }
        match self
            .services
            .get(domain)
            .and_then(|m| m.get(service))
            .and_then(|d| d.response.as_ref())
            .and_then(|r| r["optional"].as_bool())
        {
            Some(true) => ResponseSupport::Optional,
            Some(false) => ResponseSupport::Only,
            None => ResponseSupport::None,
        }
    }

    /// Entity ids a target map selects: its entities and those of the areas, floors and labels
    /// it names that `acts` keeps. Groups are expanded by the caller.
    fn referenced(
        &self,
        target: &Map<String, Value>,
        acts: &dyn Fn(&str) -> bool,
    ) -> BTreeSet<String> {
        let mut out: BTreeSet<String> = ids_of(target, "entity_id").into_iter().collect();
        let areas: BTreeSet<String> = ids_of(target, "area_id").into_iter().collect();
        let floors: BTreeSet<String> = ids_of(target, "floor_id").into_iter().collect();
        let labels: BTreeSet<String> = ids_of(target, "label_id").into_iter().collect();
        let all: BTreeSet<&String> = self.states.keys().chain(self.registry.keys()).collect();
        for id in all {
            let area = self.area_of(id);
            let hit = area.is_some_and(|a| {
                areas.contains(&a.area_id)
                    || a.floor_id.as_ref().is_some_and(|f| floors.contains(f))
            }) || self
                .registry
                .get(id)
                .is_some_and(|r| r.labels.iter().any(|l| labels.contains(l)));
            if hit && acts(id) {
                out.insert(id.clone());
            }
        }
        out
    }

    fn call(&mut self, args: &Value, out: &mut Outcome) -> OpResult {
        self.limit("call")?;
        let domain = args["domain"].as_str().unwrap_or_default();
        let service = args["service"].as_str().unwrap_or_default();
        let key = format!("{domain}.{service}");
        let refuse = |r: manifest_rules::Refusal| OpError::new(r.code, r.message);
        let invalid = |m: String| OpError::new("invalid_target", m);
        // 1. In calls.
        if !self.access.calls.contains(&key) {
            return Err(OpError::new(
                "outside_manifest",
                format!("`{key}` is not in the app's calls"),
            ));
        }
        // 3. Merge as HA does, then plan: the targets read as HA reads them; the data passes.
        let service_data = args["data"]
            .as_object()
            .or_else(|| args["service_data"].as_object())
            .cloned()
            .unwrap_or_default();
        let target = args["target"].as_object().cloned().unwrap_or_default();
        let mut data = service_data.clone();
        data.extend(target);
        let desc = self
            .services
            .get(domain)
            .and_then(|m| m.get(service))
            .map(|d| {
                let mut v = json!({"fields": d.fields});
                if let Some(t) = &d.target {
                    v["target"] = t.clone();
                }
                if let Some(r) = &d.response {
                    v["response"] = r.clone();
                }
                v
            });
        let plan = call_plan(&key, desc.as_ref(), &data).map_err(invalid)?;
        // 4. Resolve the call's own target, kept to what Home Assistant's handler acts on
        // through an area, a floor or a label, every resolving field, and the groups among them.
        let has_service = |s: &str| {
            s.split_once('.')
                .is_some_and(|(d, n)| self.services.get(d).is_some_and(|m| m.contains_key(n)))
        };
        let acts = |e: &str| acts_indirectly(&key, desc.as_ref(), e, &has_service);
        let own = if TARGET_KEYS.iter().any(|k| data.contains_key(*k)) {
            plan.targets.first().map(|t| self.referenced(t, &acts))
        } else {
            None
        };
        let mut resolved: BTreeSet<String> = own.clone().unwrap_or_default();
        for t in plan.targets.iter().skip(usize::from(own.is_some())) {
            resolved.extend(self.referenced(t, &|_| true));
        }
        let lookup = |id: &str| self.members_of(id);
        let reached = expand_members(&resolved, &lookup).map_err(invalid)?;
        // 2, 5, 6, 7. Grants, coverage and sensitive entities on everything the call reaches.
        if let Some(r) = call_refusal(
            &self.access,
            &key,
            &plan,
            &reached,
            &|e| self.device_class_of(e),
            Devices {
                siblings: &|e| self.siblings_of(e),
                entities: &|d| self.entities_in(d),
            },
            &|item| self.granted(item),
        ) {
            return Err(refuse(r));
        }
        // 8. Response.
        let want = args["return_response"].as_bool().unwrap_or(false);
        match (self.support_of(domain, service), want) {
            (ResponseSupport::None, true) => {
                return Err(OpError::new(
                    "service_validation_error",
                    format!("`{key}` does not return a response"),
                ));
            }
            (ResponseSupport::Only, false) => {
                return Err(OpError::new(
                    "service_validation_error",
                    format!("`{key}` needs return_response"),
                ));
            }
            _ => {}
        }
        // 9. Call. The effect lands on the call's own target and its group members.
        let own_reached = expand_members(&own.unwrap_or_default(), &lookup).map_err(invalid)?;
        let entities: Vec<String> = own_reached.iter().cloned().collect();
        let mut logged = service_data;
        for k in TARGET_KEYS {
            logged.remove(*k);
        }
        self.log.push(CallRecord {
            service: key.clone(),
            data: logged,
            entities: entities.clone(),
            at_ms: self.clock_ms,
            reads: want && matches!(self.support_of(domain, service), ResponseSupport::Only),
        });
        let merged = data;
        for id in &entities {
            let old = self.states.get(id).cloned();
            if let Some(new) = self.effect(domain, service, id, &merged) {
                out.events
                    .extend(self.state_events(id, Some(&new), old.as_ref()));
            }
        }
        if want {
            let mut response = Map::new();
            let fixture = self.responses.get(&key);
            for id in &entities {
                response.insert(
                    id.clone(),
                    fixture
                        .and_then(|f| f.get(id))
                        .cloned()
                        .unwrap_or_else(|| json!({})),
                );
            }
            Ok(json!({"response": response}))
        } else {
            Ok(json!({}))
        }
    }

    /// The built-in effect of a service on one entity; `None` when it changes nothing.
    fn effect(
        &mut self,
        domain: &str,
        service: &str,
        id: &str,
        data: &Map<String, Value>,
    ) -> Option<HaState> {
        let current = self.states.get(id)?.clone();
        let mut next = current.clone();
        let on_off = ON_OFF.contains(&domain_of(id))
            && matches!(domain, d if d == domain_of(id) || d == "homeassistant");
        match (domain, service) {
            (_, "turn_on") if on_off => {
                "on".clone_into(&mut next.state);
                if domain_of(id) == "light" {
                    if let Some(p) = data.get("brightness_pct").and_then(Value::as_f64) {
                        next.attributes
                            .insert("brightness".into(), json!((p * 2.55).round()));
                    } else if let Some(b) = data.get("brightness") {
                        next.attributes.insert("brightness".into(), b.clone());
                    }
                }
            }
            (_, "turn_off") if on_off => "off".clone_into(&mut next.state),
            (_, "toggle") if on_off => {
                next.state = if current.state == "on" { "off" } else { "on" }.to_string();
            }
            ("input_number" | "number", "set_value") => {
                next.state = value_text(data.get("value")?);
            }
            ("input_text" | "text", "set_value") => next.state = value_text(data.get("value")?),
            ("input_select" | "select", "select_option") => {
                next.state = value_text(data.get("option")?);
            }
            ("input_datetime", "set_datetime") => {
                next.state = ["datetime", "date", "time"]
                    .iter()
                    .find_map(|k| data.get(*k))
                    .map(value_text)?;
            }
            ("counter", "increment" | "decrement" | "reset") => {
                let step = next
                    .attributes
                    .get("step")
                    .and_then(Value::as_f64)
                    .unwrap_or(1.0);
                let value = current.state.parse::<f64>().unwrap_or(0.0);
                let result = match service {
                    "increment" => value + step,
                    "decrement" => value - step,
                    _ => next
                        .attributes
                        .get("initial")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0),
                };
                next.state = value_text(&json!(result));
            }
            ("timer", "start" | "cancel" | "pause" | "finish") => {
                next.state = match service {
                    "start" => "active",
                    "pause" => "paused",
                    _ => "idle",
                }
                .to_string();
                if service == "start" {
                    let secs = data
                        .get("duration")
                        .map(|d| duration_seconds(&value_text(d)))
                        .or_else(|| {
                            next.attributes
                                .get("duration")
                                .and_then(Value::as_str)
                                .map(duration_seconds)
                        })
                        .unwrap_or(0.0);
                    let at = self.clock_s() + secs;
                    next.attributes
                        .insert("finishes_at".into(), json!(format_iso(at)));
                }
            }
            ("cover", "open_cover") => "open".clone_into(&mut next.state),
            ("cover", "close_cover") => "closed".clone_into(&mut next.state),
            ("lock", "lock") => "locked".clone_into(&mut next.state),
            ("lock", "unlock") => "unlocked".clone_into(&mut next.state),
            ("climate", "set_temperature") => {
                next.attributes
                    .insert("temperature".into(), data.get("temperature")?.clone());
            }
            _ => return None,
        }
        let stamp = format_iso(self.clock_s());
        if next.state != current.state {
            next.last_changed = Some(stamp.clone());
        }
        next.last_updated = Some(stamp);
        self.states.insert(id.to_string(), next.clone());
        Some(next)
    }
}

fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

/// `0:05:00`, `00:00:30` or seconds.
fn duration_seconds(text: &str) -> f64 {
    let parts: Vec<f64> = text.split(':').filter_map(|p| p.parse().ok()).collect();
    match parts.as_slice() {
        [s] => *s,
        [m, s] => m * 60.0 + s,
        [h, m, s] => h * 3600.0 + m * 60.0 + s,
        _ => 0.0,
    }
}

/// The URL's host when it is one of `internet` over https (architecture section 5, `app/fetch`).
fn allowed_host(url: &str, internet: &[String]) -> Result<String, OpError> {
    let refuse = |m: &str| OpError::new("host_not_allowed", m);
    let Some(rest) = url.strip_prefix("https://") else {
        return Err(refuse("only https URLs are fetched"));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return Err(refuse("a URL carries no credentials"));
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !h.ends_with(']') || h.starts_with('[') => (h, Some(p)),
        _ => (authority, None),
    };
    if port.is_some_and(|p| p != "443") {
        return Err(refuse("only the default https port is used"));
    }
    let host = host.to_ascii_lowercase();
    let last = host.rsplit('.').next().unwrap_or_default();
    if host.is_empty() {
        return Err(refuse("only https URLs are fetched"));
    }
    if host
        .trim_matches(['[', ']'])
        .parse::<std::net::IpAddr>()
        .is_ok()
        || last.chars().all(|c| c.is_ascii_digit())
        || last.starts_with("0x")
    {
        return Err(refuse("an IP address is not a host"));
    }
    if !internet.contains(&host) {
        return Err(refuse(&format!(
            "`{host}` is not in the app's internet list"
        )));
    }
    Ok(host)
}

/// The mock behind the `HomeAssistant` trait; the harness holds the same handle to drive it.
#[derive(Clone)]
pub struct MockHome {
    inner: Arc<Mutex<Home>>,
}

impl MockHome {
    #[must_use]
    pub fn new(home: Home) -> Self {
        Self {
            inner: Arc::new(Mutex::new(home)),
        }
    }

    /// # Panics
    /// When another thread panicked while holding the home.
    pub fn lock(&self) -> MutexGuard<'_, Home> {
        self.inner.lock().expect("the mock home is not poisoned")
    }
}

#[async_trait]
impl HomeAssistant for MockHome {
    async fn states(&self) -> ha::Result<Vec<HaState>> {
        Ok(self.lock().states.values().cloned().collect())
    }

    async fn state(&self, entity_id: &str) -> ha::Result<Option<HaState>> {
        Ok(self.lock().states.get(entity_id).cloned())
    }

    async fn config(&self) -> ha::Result<HaConfig> {
        Ok(HaConfig {
            version: "2026.9.2".into(),
            time_zone: "America/Chicago".into(),
            unit_system: json!({"temperature": "\u{b0}C", "length": "km", "mass": "kg", "volume": "L", "pressure": "hPa", "wind_speed": "km/h", "accumulated_precipitation": "mm", "area": "m\u{b2}"}),
            language: "en".into(),
            country: Some("US".into()),
            currency: "USD".into(),
        })
    }

    async fn services(&self) -> ha::Result<ServiceMap> {
        Ok(self.lock().services.clone())
    }

    async fn entity_registry(&self) -> ha::Result<Vec<EntityEntry>> {
        let home = self.lock();
        Ok(home
            .states
            .keys()
            .chain(home.registry.keys())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|id| {
                let reg = home.registry.get(id);
                EntityEntry {
                    entity_id: id.clone(),
                    platform: domain_of(id).to_string(),
                    unique_id: Some(id.clone()),
                    name: reg.and_then(|r| r.name.clone()),
                    original_name: reg.and_then(|r| r.original_name.clone()),
                    area_id: home.entity_areas.get(id).cloned(),
                    labels: reg.map(|r| r.labels.clone()).unwrap_or_default(),
                    device_class: reg.and_then(|r| r.device_class.clone()),
                    entity_category: reg.and_then(|r| r.entity_category.clone()),
                    hidden_by: reg.filter(|r| r.hidden).map(|_| "user".to_string()),
                    ..EntityEntry::default()
                }
            })
            .collect())
    }

    async fn device_registry(&self) -> ha::Result<Vec<DeviceEntry>> {
        Ok(Vec::new())
    }

    async fn area_registry(&self) -> ha::Result<Vec<AreaEntry>> {
        Ok(self
            .lock()
            .areas
            .iter()
            .map(|a| AreaEntry {
                area_id: a.area_id.clone(),
                name: a.name.clone(),
                floor_id: a.floor_id.clone(),
                labels: Vec::new(),
            })
            .collect())
    }

    async fn floor_registry(&self) -> ha::Result<Vec<FloorEntry>> {
        Ok(self
            .lock()
            .floors
            .iter()
            .map(|f| FloorEntry {
                floor_id: f.floor_id.clone(),
                name: f.name.clone(),
                level: f.level,
            })
            .collect())
    }

    async fn label_registry(&self) -> ha::Result<Vec<LabelEntry>> {
        Ok(self
            .lock()
            .labels
            .iter()
            .map(|l| LabelEntry {
                label_id: l.label_id.clone(),
                name: l.name.clone(),
            })
            .collect())
    }

    async fn users(&self) -> ha::Result<Vec<HaUser>> {
        let u = self.lock().user.clone();
        Ok(vec![HaUser {
            id: u.id,
            name: u.name,
            is_active: true,
            group_ids: if u.is_admin {
                vec!["system-admin".into()]
            } else {
                vec!["system-users".into()]
            },
            ..HaUser::default()
        }])
    }

    async fn current_user(&self) -> ha::Result<CurrentUser> {
        let u = self.lock().user.clone();
        Ok(CurrentUser {
            id: u.id,
            name: u.name,
            is_owner: false,
            is_admin: u.is_admin,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalogue() -> Catalogue {
        serde_json::from_value(json!({
            "ha_version": "2026.9.2",
            "platforms": ["camera", "cover", "light", "lock", "media_player", "switch", "tts"],
            "device_classes": {"cover": ["blind", "garage"]},
            "services": {
                "camera.turn_on": {"fields": [], "target": ["camera"]},
                "cover.open_cover": {"fields": [], "target": ["cover"]},
                "conversation.process": {"fields": ["text"], "selectors": {"text": "text"}},
                "demo.show": {"fields": ["payload"], "selectors": {"payload": "object"}, "target": ["light"]},
                "homeassistant.toggle": {"fields": [], "target": []},
                "homeassistant.turn_on": {"fields": [], "target": []},
                "light.turn_on": {"fields": ["brightness_pct", "xy_color"], "selectors": {"brightness_pct": "number", "xy_color": "object"}, "target": ["light"]},
                "media_player.browse_media": {"fields": ["media_content_id"], "selectors": {"media_content_id": "text"}, "target": ["media_player"], "response": {"optional": false}},
                "media_player.play_media": {"fields": ["media"], "selectors": {"media": "media"}, "target": ["media_player"]},
                "scene.apply": {"fields": ["entities"], "selectors": {"entities": "object"}},
                "switch.toggle": {"fields": [], "target": ["switch"]},
                "scene.turn_on": {"fields": [], "target": ["scene"]},
                "script.turn_on": {"fields": [], "target": ["script"]},
                "tts.speak": {"fields": ["media_player_entity_id", "message"], "selectors": {"media_player_entity_id": "entity", "message": "text"}, "target": ["tts"]}
            }
        }))
        .expect("catalogue")
    }

    fn home(access: Value) -> Home {
        let fixtures: Fixtures = serde_json::from_value(json!({"states": [
            {"entity_id": "light.kitchen", "state": "off"},
            {"entity_id": "light.porch", "state": "off"},
            {"entity_id": "lock.front_door", "state": "locked"},
            {"entity_id": "cover.garage_door", "state": "closed", "attributes": {"device_class": "garage"}},
            {"entity_id": "cover.all_doors", "state": "closed", "attributes": {"entity_id": ["cover.garage_door"]}},
            {"entity_id": "media_player.den", "state": "idle"},
            {"entity_id": "tts.cloud", "state": "unknown"},
            {"entity_id": "scene.movie", "state": "unknown"},
            {"entity_id": "scene.party", "state": "unknown"},
            {"entity_id": "script.bedtime", "state": "off"},
            {"entity_id": "script.ab_x_run", "state": "off"},
            {"entity_id": "script.ab_x_run_unlock", "state": "off"},
            {"entity_id": "camera.porch", "state": "idle"},
            {"entity_id": "switch.strike", "state": "off"},
            {"entity_id": "switch.lamp", "state": "off"}
        ], "registry": {
            "switch.strike": {"device_id": "door"},
            "lock.front_door": {"device_id": "door"},
            "switch.lamp": {"device_id": "lamp"}
        }}))
        .expect("fixtures");
        let access: Access = serde_json::from_value(access).expect("access");
        Home::new(&fixtures, &access, services_from_catalogue(&catalogue()))
    }

    fn call(h: &mut Home, service: &str, args: &Value) -> OpResult {
        let (domain, name) = service.split_once('.').expect("domain.service");
        let mut a = json!({"domain": domain, "service": name});
        a.as_object_mut()
            .expect("object")
            .extend(args.as_object().expect("object").clone());
        h.handle(1, "call", &a).0
    }

    fn code(r: &OpResult) -> &str {
        r.as_ref().err().map_or("ok", |e| e.code.as_str())
    }

    #[test]
    fn the_facts_go_either_side_of_their_reply_and_a_snapshot_always_ahead() {
        for ack in [Ack::EventFirst, Ack::ReplyFirst] {
            let mut h = home(json!({"reads": ["light.*"]}));
            h.ack = ack;
            let (r, out) = h.handle(7, "entities", &json!({}));
            assert_eq!(code(&r), "ok");
            let (facts, rest) = match ack {
                Ack::EventFirst => (&out.before, &out.events),
                Ack::ReplyFirst => (&out.events, &out.before),
            };
            assert_eq!(facts.len(), 1, "{ack:?}");
            assert_eq!(facts[0]["event"], "entities", "{ack:?}");
            assert!(rest.is_empty(), "{ack:?}");
            let (_, out) = h.handle(8, "subscribe", &json!({"snapshot": true}));
            assert_eq!(out.before.len(), 1, "{ack:?}");
            assert_eq!(out.before[0]["event"], "states", "{ack:?}");
        }
    }

    #[test]
    fn a_target_is_read_as_home_assistant_reads_it() {
        let mut h = home(json!({"reads": ["light.*"], "calls": ["homeassistant.toggle"]}));
        let r = call(
            &mut h,
            "homeassistant.toggle",
            &json!({"data": {"entity_id": "light.kitchen, Light.Porch"}}),
        );
        assert_eq!(code(&r), "ok");
        assert_eq!(h.log[0].entities, ["light.kitchen", "light.porch"]);
        // A comma list is split, so each part is checked: the garage door is not read.
        let r = call(
            &mut h,
            "homeassistant.toggle",
            &json!({"data": {"entity_id": "light.kitchen,cover.garage_door"}}),
        );
        assert_eq!(code(&r), "outside_manifest");
        assert!(r.unwrap_err().message.contains("cover.garage_door"));
        for bad in [
            json!("all"),
            json!("ALL"),
            json!(["light.kitchen", "light.porch,cover.garage_door"]),
            json!([["light.kitchen"]]),
            json!("{{ states.light | map(attribute='entity_id') | list }}"),
            json!(7),
        ] {
            let r = call(
                &mut h,
                "homeassistant.toggle",
                &json!({"data": {"entity_id": bad}}),
            );
            assert_eq!(code(&r), "invalid_target", "{bad}");
        }
        let r = call(
            &mut h,
            "homeassistant.toggle",
            &json!({"data": {"entity_id": "none"}}),
        );
        assert_eq!(code(&r), "invalid_target");
        assert_eq!(h.log.len(), 1);
        let r = h.handle(2, "history", &json!({"entity_id": "light.kitchen,light.porch", "start": "2026-01-01T00:00:00Z", "end": "2026-01-02T00:00:00Z", "every": 3600})).0;
        assert_eq!(code(&r), "invalid_target");
    }

    #[test]
    fn a_call_on_an_area_reaches_what_its_service_acts_on() {
        let fixtures: Fixtures = serde_json::from_value(json!({
            "states": [
                {"entity_id": "light.kitchen", "state": "off"},
                {"entity_id": "camera.porch", "state": "idle"},
                {"entity_id": "lock.front_door", "state": "locked"}
            ],
            "areas": [{"area_id": "kitchen", "name": "Kitchen"}],
            "entity_areas": {"light.kitchen": "kitchen", "camera.porch": "kitchen", "lock.front_door": "kitchen"}
        }))
        .expect("fixtures");
        let home_with = |sensitive: Value| {
            let access: Access = serde_json::from_value(json!({
                "reads": ["*"],
                "calls": ["light.turn_on", "homeassistant.turn_on"],
                "sensitive": sensitive
            }))
            .expect("access");
            Home::new(&fixtures, &access, services_from_catalogue(&catalogue()))
        };
        let mut h = home_with(json!([]));
        // The light's own service acts on the kitchen's lights, so neither the camera nor the
        // lock in the kitchen asks for a grant.
        let r = call(
            &mut h,
            "light.turn_on",
            &json!({"data": {"area_id": "kitchen"}}),
        );
        assert_eq!(code(&r), "ok");
        assert_eq!(h.log[0].entities, ["light.kitchen"]);
        // A generic service acts on each entity whose domain has it: the camera, not the lock.
        let r = call(
            &mut h,
            "homeassistant.turn_on",
            &json!({"data": {"area_id": "kitchen"}}),
        );
        assert_eq!(code(&r), "not_granted");
        assert!(r.unwrap_err().message.contains("camera.porch"));
        let mut h = home_with(json!(["camera.porch"]));
        let r = call(
            &mut h,
            "homeassistant.turn_on",
            &json!({"data": {"area_id": "kitchen"}}),
        );
        assert_eq!(code(&r), "ok");
        assert_eq!(h.log[0].entities, ["camera.porch", "light.kitchen"]);
    }

    #[test]
    fn a_service_whose_response_reaches_past_its_target_needs_its_grant() {
        let mut h =
            home(json!({"reads": ["media_player.*"], "calls": ["media_player.browse_media"]}));
        let browse = json!({"data": {"entity_id": "media_player.den"}, "return_response": true});
        let r = call(&mut h, "media_player.browse_media", &browse);
        assert_eq!(code(&r), "not_granted");
        let mut h = home(
            json!({"reads": ["media_player.*"], "calls": ["media_player.browse_media"], "sensitive": ["media_player.browse_media"]}),
        );
        assert_ne!(
            code(&call(&mut h, "media_player.browse_media", &browse)),
            "not_granted"
        );
    }

    #[test]
    fn a_service_without_a_target_needs_a_grant_naming_it() {
        let access =
            json!({"reads": ["light.*"], "calls": ["scene.apply", "conversation.process"]});
        let mut h = home(access);
        let r = call(
            &mut h,
            "scene.apply",
            &json!({"data": {"entities": {"lock.front_door": "unlocked"}}}),
        );
        assert_eq!(code(&r), "not_granted");
        let r = call(
            &mut h,
            "conversation.process",
            &json!({"data": {"text": "unlock the front door"}}),
        );
        assert_eq!(code(&r), "not_granted");
        assert!(h.log.is_empty());
        // The grant is on the service, so a granted `scene.apply` runs with whatever it sets.
        let mut h = home(
            json!({"reads": ["light.*"], "calls": ["scene.apply"], "sensitive": ["scene.apply"]}),
        );
        let entities = json!({"lock.front_door": "unlocked", "light.kitchen": {"state": "on", "brightness": 9}});
        let r = call(
            &mut h,
            "scene.apply",
            &json!({"data": {"entities": entities, "transition": 2}}),
        );
        assert_eq!(code(&r), "ok");
        assert_eq!(h.log[0].data["entities"], entities);
    }

    #[test]
    fn a_calls_data_passes_as_written() {
        let mut h = home(json!({"reads": ["light.*"], "calls": ["light.turn_on"]}));
        for data in [
            json!({"entity_id": "light.kitchen", "bogus": 1}),
            json!({"entity_id": "light.kitchen", "unheard_of": [0.1, 0.2]}),
            json!({"entity_id": "light.kitchen", "xy_color": {"any": ["shape"]}}),
        ] {
            let r = call(&mut h, "light.turn_on", &json!({"data": data}));
            assert_eq!(code(&r), "ok", "{data}");
        }
        assert_eq!(h.log[0].data["bogus"], 1);
        let mut speak = home(json!({"reads": ["tts.*"], "calls": ["tts.speak"]}));
        let r = call(
            &mut speak,
            "tts.speak",
            &json!({"data": {"entity_id": "tts.cloud", "message": "hi", "options": {"voice": "x"}}}),
        );
        assert_eq!(code(&r), "ok");
    }

    #[test]
    fn an_integrations_own_service_needs_a_grant_on_itself_and_then_runs_with_any_data() {
        let show = json!({"data": {"entity_id": "light.kitchen", "payload": {"frames": ["media-source://camera/camera.porch"]}}});
        let mut h = home(json!({"reads": ["light.*"], "calls": ["demo.show"]}));
        let r = call(&mut h, "demo.show", &show);
        assert_eq!(code(&r), "not_granted");
        assert!(r.unwrap_err().message.contains("demo.show"));
        let mut h =
            home(json!({"reads": ["light.*"], "calls": ["demo.show"], "sensitive": ["demo.show"]}));
        let r = call(&mut h, "demo.show", &show);
        assert_eq!(code(&r), "ok");
        assert_eq!(h.log[0].data["payload"], show["data"]["payload"]);
    }

    #[test]
    fn the_home_has_each_phone_notify_service_the_app_calls() {
        let h = home(json!({"reads": ["light.*"], "calls": ["notify.mobile_app_phone"]}));
        let phone = &h.services["notify"]["mobile_app_phone"];
        assert!(phone.fields.contains_key("message"), "{:?}", phone.fields);
        let h = home(json!({"reads": ["light.*"], "calls": ["light.turn_off"]}));
        assert!(
            !h.services
                .get("notify")
                .is_some_and(|n| n.keys().any(|k| k.starts_with("mobile_app_")))
        );
    }

    #[test]
    fn a_phone_notification_needs_a_grant_on_its_service_whatever_it_shows() {
        let note = json!({"data": {"message": "Someone is at the door", "data": {"entity_id": "camera.porch", "image": "/api/camera_proxy/camera.porch"}}});
        let mut h = home(json!({"reads": ["light.*"], "calls": ["notify.mobile_app_pixel"]}));
        let r = call(&mut h, "notify.mobile_app_pixel", &note);
        assert_eq!(code(&r), "not_granted");
        let mut h = home(
            json!({"reads": ["light.*"], "calls": ["notify.mobile_app_pixel"], "sensitive": ["notify.mobile_app_pixel"]}),
        );
        let r = call(&mut h, "notify.mobile_app_pixel", &note);
        assert_eq!(code(&r), "ok");
    }

    #[test]
    fn an_entity_field_outside_the_target_is_checked() {
        let mut h = home(json!({"reads": ["tts.*"], "calls": ["tts.speak"]}));
        let r = call(
            &mut h,
            "tts.speak",
            &json!({"data": {"entity_id": "tts.cloud", "media_player_entity_id": "media_player.den", "message": "hi"}}),
        );
        assert_eq!(code(&r), "outside_manifest");
        assert!(r.unwrap_err().message.contains("media_player.den"));
    }

    #[test]
    fn a_script_the_app_does_not_own_needs_a_grant_and_an_owned_one_does_not() {
        let mut h = home(
            json!({"reads": ["script.*"], "owns": ["script.ab_x_run"], "calls": ["script.turn_on"]}),
        );
        let r = call(
            &mut h,
            "script.turn_on",
            &json!({"data": {"entity_id": "script.bedtime"}}),
        );
        assert_eq!(code(&r), "not_granted");
        let r = call(
            &mut h,
            "script.turn_on",
            &json!({"data": {"entity_id": "script.ab_x_run"}}),
        );
        assert_eq!(code(&r), "ok");
        let mut h = home(
            json!({"reads": ["script.*"], "calls": ["script.turn_on"], "sensitive": ["script.*"]}),
        );
        let r = call(
            &mut h,
            "script.turn_on",
            &json!({"data": {"entity_id": "script.bedtime"}}),
        );
        assert_eq!(code(&r), "ok");
    }

    #[test]
    fn an_id_is_owned_only_when_the_app_lists_it_never_by_its_name() {
        let mut h = home(
            json!({"reads": ["script.*"], "owns": ["script.ab_x_run"], "calls": ["script.turn_on"]}),
        );
        let r = call(
            &mut h,
            "script.turn_on",
            &json!({"data": {"entity_id": "script.ab_x_run_unlock"}}),
        );
        assert_eq!(code(&r), "not_granted");
    }

    #[test]
    fn an_entity_on_a_device_with_a_lock_needs_a_grant() {
        let mut h = home(json!({"reads": ["switch.*"], "calls": ["switch.toggle"]}));
        let r = call(
            &mut h,
            "switch.toggle",
            &json!({"data": {"entity_id": "switch.strike"}}),
        );
        assert_eq!(code(&r), "not_granted");
        let r = call(
            &mut h,
            "switch.toggle",
            &json!({"data": {"entity_id": "switch.lamp"}}),
        );
        assert_eq!(code(&r), "ok");
        let mut h = home(
            json!({"reads": ["switch.*"], "calls": ["switch.toggle"], "sensitive": ["switch.strike"]}),
        );
        h.grants.insert("switch.strike".into());
        let r = call(
            &mut h,
            "switch.toggle",
            &json!({"data": {"entity_id": "switch.strike"}}),
        );
        assert_eq!(code(&r), "ok");
    }

    #[test]
    fn playing_media_needs_a_grant_on_the_service_whatever_it_plays() {
        let play = |media: &str| json!({"data": {"entity_id": "media_player.den", "media": media}});
        let mut h =
            home(json!({"reads": ["media_player.*"], "calls": ["media_player.play_media"]}));
        for media in [
            "media-source://local/x.mp3",
            "media-source://camera/camera.porch",
        ] {
            let r = call(&mut h, "media_player.play_media", &play(media));
            assert_eq!(code(&r), "not_granted", "{media}");
        }
        let mut h = home(
            json!({"reads": ["media_player.*"], "calls": ["media_player.play_media"], "sensitive": ["media_player.play_media"]}),
        );
        for media in [
            "media-source://local/x.mp3",
            " Media-Source://CAMERA/camera.porch",
            "/api/camera_proxy/camera.porch",
        ] {
            let r = call(&mut h, "media_player.play_media", &play(media));
            assert_eq!(code(&r), "ok", "{media}");
        }
    }

    #[test]
    fn a_readable_scene_needs_its_own_listing_to_be_called() {
        let mut h = home(
            json!({"reads": ["scene.*"], "calls": ["scene.turn_on"], "sensitive": ["scene.movie"]}),
        );
        let r = call(
            &mut h,
            "scene.turn_on",
            &json!({"data": {"entity_id": "scene.party"}}),
        );
        assert_eq!(code(&r), "not_granted");
        let r = call(
            &mut h,
            "scene.turn_on",
            &json!({"data": {"entity_id": "scene.movie"}}),
        );
        assert_eq!(code(&r), "ok");
    }

    #[test]
    fn the_members_of_a_group_are_checked_with_it() {
        let access = json!({"reads": ["cover.all_doors"], "calls": ["cover.open_cover"], "sensitive": ["cover.all_doors"]});
        let mut h = home(access);
        let r = call(
            &mut h,
            "cover.open_cover",
            &json!({"data": {"entity_id": "cover.all_doors"}}),
        );
        assert_eq!(code(&r), "outside_manifest");
        assert!(r.unwrap_err().message.contains("cover.garage_door"));
        assert!(h.log.is_empty());
        let access = json!({"reads": ["cover.*"], "calls": ["cover.open_cover"]});
        let mut h = home(access);
        let r = call(
            &mut h,
            "cover.open_cover",
            &json!({"data": {"entity_id": "cover.all_doors"}}),
        );
        assert_eq!(code(&r), "not_granted");
        let access =
            json!({"reads": ["cover.*"], "calls": ["cover.open_cover"], "sensitive": ["cover.*"]});
        let mut h = home(access);
        let r = call(
            &mut h,
            "cover.open_cover",
            &json!({"data": {"entity_id": "cover.all_doors"}}),
        );
        assert_eq!(code(&r), "ok");
        assert_eq!(
            h.state_of("cover.garage_door").map(|s| s.state.as_str()),
            Some("open")
        );
    }

    #[test]
    fn the_catalogue_fields_carry_their_selectors() {
        let map = services_from_catalogue(&catalogue());
        let field = &map["light"]["turn_on"].fields["xy_color"];
        assert_eq!(field["selector"], json!({"object": {}}));
        assert!(map["homeassistant"]["toggle"].target.is_some());
        assert!(map["scene"]["apply"].target.is_none());
    }
}
