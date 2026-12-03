//! What one service call reaches and which of its items need a grant, decided the same way for
//! the mock home, the integration's port and the static checks.
//!
//! Three invariants hold by construction, not by a list of cases:
//!
//! * Items, not data. A grant is on the service and on each entity the call reaches, never on
//!   the call's data, which goes to Home Assistant as the app sent it.
//! * Effect closure. A service is bounded by its target only when Home Assistant's own entity
//!   component acts on what the target names and its response, if it answers one, is reviewed
//!   as holding only what the target holds; every other service (one with no target, an
//!   integration's own, one whose data or response reaches further) needs a grant that covers
//!   whatever it reaches. A call on a script, automation or scene the app does not own, and a
//!   call whose entities include a member of a group, are decided on the full set the call
//!   reaches.
//! * Targets as Home Assistant reads them. Each target key and each field whose selector names
//!   entities, devices, areas, floors, labels or a whole target is read as
//!   `cv.TARGET_SERVICE_FIELDS` reads it, and what the call's own target reaches through a
//!   device, an area, a floor or a label is kept to what Home Assistant's handler acts on
//!   ([`acts_indirectly`]).

use crate::access::Access;
use crate::rules::{
    ClassOf, MOBILE_APP, PROXY_DOMAINS, RISKY_COVER_CLASSES, SENSITIVE_DOMAINS,
    SENSITIVE_SERVICE_DOMAINS, SENSITIVE_SERVICES, Sel, domain_of, parse_entity, parse_sel,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The keys that select entities in a service call.
pub const TARGET_KEYS: &[&str] = &["entity_id", "device_id", "area_id", "floor_id", "label_id"];

/// Services that take no target and are still not sensitive, each with the reason.
pub const NO_TARGET_ALLOWED: &[(&str, &str)] = &[(
    "homeassistant.update_entity",
    "asks the entities named in its entity field to refresh; every one is checked against the manifest",
)];

/// Services whose target names entities of any domain and that act on each through that
/// entity's own domain, so the target bounds them as it does that domain's services.
pub const GENERIC_TARGET_SERVICES: &[&str] = &[
    "homeassistant.toggle",
    "homeassistant.turn_off",
    "homeassistant.turn_on",
];

/// Services of Home Assistant's entity components whose data or response reaches past their
/// target, each with what it reaches. Reviewed against Home Assistant core's services of every
/// entity domain; the integration's tests fail when a service there takes free data or answers
/// with a response and is neither here nor reviewed as bounded.
pub const DATA_REACH_SERVICES: &[(&str, &str)] = &[
    (
        "assist_satellite.announce",
        "plays any media on the satellite, a camera of this home among them",
    ),
    (
        "camera.record",
        "writes a recording to any file Home Assistant may write to, replacing what is there, and renders the file name as a template, which can read any state",
    ),
    (
        "camera.snapshot",
        "writes a picture to any file Home Assistant may write to, replacing what is there, and renders the file name as a template, which can read any state",
    ),
    (
        "image.snapshot",
        "writes the image to any file Home Assistant may write to, replacing what is there",
    ),
    (
        "media_player.browse_media",
        "lists and shows any media source the player can reach, the cameras of this home among them",
    ),
    (
        "media_player.play_media",
        "plays any media on the player, a camera of this home or a file Home Assistant serves among them",
    ),
    (
        "media_player.search_media",
        "finds and shows any media source the player can reach, the cameras of this home among them",
    ),
];

/// Services of Home Assistant's entity components that answer with a response holding only what
/// the entities their target names hold, each with what it answers. Any other service that
/// answers with a response needs a grant: what a response holds is the service's own. Reviewed
/// against core's response services of every entity domain; the integration's tests fail when
/// one is neither here nor in [`DATA_REACH_SERVICES`].
pub const BOUNDED_RESPONSE_SERVICES: &[(&str, &str)] = &[
    (
        "calendar.get_events",
        "answers the events of the calendars the target names",
    ),
    (
        "schedule.get_schedule",
        "answers the schedule of the helpers the target names",
    ),
    (
        "todo.get_items",
        "answers the items of the lists the target names",
    ),
    (
        "weather.get_forecasts",
        "answers the forecasts of the weather entities the target names",
    ),
];

/// Whether a service without a target may be called without a grant: one on
/// [`NO_TARGET_ALLOWED`].
#[must_use]
pub fn no_target_allowed(service: &str) -> bool {
    NO_TARGET_ALLOWED.iter().any(|(s, _)| *s == service)
}

/// What a field's value reaches when the field resolves into entities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolve {
    Entity,
    Device,
    Area,
    Floor,
    Label,
    /// A whole target: an object holding any of [`TARGET_KEYS`].
    Target,
}

impl Resolve {
    /// The target key a value of this kind is filed under; `None` for a whole target.
    #[must_use]
    pub fn key(self) -> Option<&'static str> {
        match self {
            Self::Entity => Some("entity_id"),
            Self::Device => Some("device_id"),
            Self::Area => Some("area_id"),
            Self::Floor => Some("floor_id"),
            Self::Label => Some("label_id"),
            Self::Target => None,
        }
    }
}

/// The selector types whose field resolves into entities, and what each value names. Every
/// other field's value passes to Home Assistant as the app sent it.
pub const RESOLVING_SELECTORS: &[(&str, Resolve)] = &[
    ("entity", Resolve::Entity),
    ("device", Resolve::Device),
    ("area", Resolve::Area),
    ("floor", Resolve::Floor),
    ("label", Resolve::Label),
    ("target", Resolve::Target),
];

/// What a field of this selector type resolves into; `None` when its value passes untouched.
#[must_use]
pub fn resolving(selector: Option<&str>) -> Option<Resolve> {
    let selector = selector?;
    RESOLVING_SELECTORS
        .iter()
        .find(|(s, _)| *s == selector)
        .map(|(_, how)| *how)
}

/// The description of a companion app notify service, which Home Assistant builds per device.
#[must_use]
pub fn mobile_app_description() -> Value {
    json!({"fields": {
        "message": {"selector": {"text": {}}},
        "title": {"selector": {"text": {}}},
        "data": {"selector": {"notification_data": {}}},
    }})
}

fn selector_kind(spec: &Value) -> Option<&str> {
    spec.get("selector")?
        .as_object()?
        .keys()
        .next()
        .map(String::as_str)
}

/// Every field of a description with its selector type, sections flattened.
fn flat_fields<'d>(desc: &'d Value, out: &mut BTreeMap<&'d str, Option<&'d str>>) {
    let Some(fields) = desc.get("fields").and_then(Value::as_object) else {
        return;
    };
    for (name, spec) in fields {
        if spec.get("fields").is_some_and(Value::is_object) {
            flat_fields(spec, out);
        } else {
            out.insert(name, selector_kind(spec));
        }
    }
}

/// Integrations whose services hand text to a conversation or LLM agent, which may act on the
/// home with the tools its owner gave it. A service of these that [`AGENT_SERVICES`] does not
/// classify counts as handing text to an agent.
pub const AGENT_DOMAINS: &[&str] = &["ai_task", "assist_satellite", "conversation"];

/// Reviewed against Home Assistant core's `services.yaml` of those domains: `true` when the
/// service gives free text to an agent that can act, `false` when it only speaks it, plays it,
/// generates an image or reloads. The integration's tests fail when a service is missing.
pub const AGENT_SERVICES: &[(&str, bool)] = &[
    ("ai_task.generate_data", true),
    ("ai_task.generate_image", false),
    ("assist_satellite.announce", false),
    ("assist_satellite.ask_question", false),
    ("assist_satellite.start_conversation", true),
    ("conversation.process", true),
    ("conversation.reload", false),
];

/// A field of this selector type names the agent that takes the text, in any integration.
pub const AGENT_SELECTORS: &[&str] = &["conversation_agent", "assist_pipeline"];

/// Keys of a selector's configuration that name an entity domain (of the selector or of each of
/// its filters), and keys that list entity ids.
const AGENT_DOMAIN_KEYS: &[&str] = &["domain"];
const AGENT_ID_KEYS: &[&str] = &["entity_id", "include_entities"];

fn texts(value: &Value) -> Vec<&str> {
    match value {
        Value::String(s) => vec![s.as_str()],
        Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

/// Whether a selector, a target or any configuration inside one names an agent: a
/// `conversation_agent` or `assist_pipeline` selector, or any other selector (`entity`,
/// `target`, `device`, `area`, `attribute`, an `object` or `choose` holding one, in any filter
/// shape) whose configuration lists an agent domain or an entity of one.
#[must_use]
pub fn names_agent(node: &Value) -> bool {
    match node {
        Value::Object(map) => map.iter().any(|(key, value)| {
            let key = key.as_str();
            AGENT_SELECTORS.contains(&key)
                || (AGENT_DOMAIN_KEYS.contains(&key)
                    && texts(value).iter().any(|d| AGENT_DOMAINS.contains(d)))
                || (AGENT_ID_KEYS.contains(&key)
                    && texts(value)
                        .iter()
                        .any(|e| AGENT_DOMAINS.contains(&domain_of(e))))
                || names_agent(value)
        }),
        Value::Array(items) => items.iter().any(names_agent),
        _ => false,
    }
}

/// Whether any field of a description, sections flattened, has a selector that names an agent.
fn field_names_agent(desc: &Value) -> bool {
    let Some(fields) = desc.get("fields").and_then(Value::as_object) else {
        return false;
    };
    fields.values().any(|spec| {
        if spec.get("fields").is_some_and(Value::is_object) {
            field_names_agent(spec)
        } else {
            spec.get("selector").is_some_and(names_agent)
        }
    })
}

/// Whether the service gives free text to a conversation or LLM agent that can act: a service
/// of the reviewed table by its entry, one of an agent domain the table lacks, and any other
/// whose target or a field's selector names an agent.
#[must_use]
pub fn hands_text_to_agent(service: &str, desc: Option<&Value>) -> bool {
    if let Some((_, takes)) = AGENT_SERVICES.iter().find(|(s, _)| *s == service) {
        return *takes;
    }
    if AGENT_DOMAINS.contains(&domain_of(service)) {
        return true;
    }
    desc.is_some_and(|d| d.get("target").is_some_and(names_agent) || field_names_agent(d))
}

/// The entity domains a description's target filters name, in any of Home Assistant's shapes
/// (one filter or a list, each `domain` a text or a list).
fn target_domains(target: &Value) -> BTreeSet<&str> {
    let filters = match target.get("entity") {
        Some(Value::Array(items)) => items.iter().collect(),
        Some(one @ Value::Object(_)) => vec![one],
        _ => Vec::new(),
    };
    filters
        .into_iter()
        .filter_map(|f| f.get("domain"))
        .flat_map(texts)
        .collect()
}

/// Whether the target bounds the service: Home Assistant's entity component of the service's
/// own domain, or a service on [`GENERIC_TARGET_SERVICES`], acts on what the target names.
fn bounded_by_target(service: &str, target: &Value) -> bool {
    GENERIC_TARGET_SERVICES.contains(&service)
        || target_domains(target).contains(domain_of(service))
}

/// Whether a call acts on an entity its own target reaches only through a device, an area, a
/// floor or a label, as Home Assistant's handler selects it. An entity component's service acts
/// on the entities of its own domain (`_get_permissible_entity_candidates`); a service on
/// [`GENERIC_TARGET_SERVICES`] on each entity of a domain that has that service
/// (`homeassistant.async_handle_turn_service`). Any other service does with its target what it
/// decides, so it acts on every entity. `has_service` tells whether Home Assistant has a
/// service, by its full name.
#[must_use]
pub fn acts_indirectly(
    service: &str,
    desc: Option<&Value>,
    entity_id: &str,
    has_service: &dyn Fn(&str) -> bool,
) -> bool {
    let domain = domain_of(entity_id);
    if GENERIC_TARGET_SERVICES.contains(&service) {
        let name = service.split_once('.').map_or("", |(_, n)| n);
        return domain != "homeassistant" && has_service(&format!("{domain}.{name}"));
    }
    match desc.and_then(|d| d.get("target")) {
        Some(target) if target_domains(target).contains(domain_of(service)) => {
            domain == domain_of(service)
        }
        _ => true,
    }
}

/// Why a service needs a grant whatever a call carries. Empty when it needs none. `desc` is the
/// service as Home Assistant describes it (see `Service::description`); `None` means no
/// description is known. A service needs one when it is a system service, its data or response
/// reaches past its target ([`DATA_REACH_SERVICES`]), it has no description, it sends a phone
/// notification, it takes no target off [`NO_TARGET_ALLOWED`], it is an integration's own
/// (its target does not bound it), it answers with a response not on
/// [`BOUNDED_RESPONSE_SERVICES`], or it hands text to an agent.
#[must_use]
pub fn service_reasons(service: &str, desc: Option<&Value>) -> Vec<String> {
    let mut out = Vec::new();
    if SENSITIVE_SERVICES.contains(&service)
        || SENSITIVE_SERVICE_DOMAINS.contains(&domain_of(service))
    {
        out.push(format!("`{service}` needs a grant whatever it carries"));
    }
    if let Some((_, reach)) = DATA_REACH_SERVICES.iter().find(|(s, _)| *s == service) {
        out.push(format!(
            "`{service}` {reach}, so it needs a grant whatever it carries"
        ));
    }
    if service.starts_with(MOBILE_APP) {
        out.push(format!(
            "`{service}` sends a notification to a phone, which can show any camera, open any link and run commands on the phone"
        ));
        return out;
    }
    let Some(desc) = desc else {
        out.push(format!(
            "`{service}` has no description to check a call against"
        ));
        return out;
    };
    match desc.get("target") {
        None if !no_target_allowed(service) => out.push(format!(
            "`{service}` takes no target, so what it reaches cannot be checked"
        )),
        Some(target) if !bounded_by_target(service, target) => out.push(format!(
            "`{service}` is the `{}` integration's own service, which does what the integration decides with what it is given, so what it reaches cannot be checked",
            domain_of(service)
        )),
        _ => {}
    }
    if out.is_empty()
        && desc.get("response").is_some()
        && !BOUNDED_RESPONSE_SERVICES.iter().any(|(s, _)| *s == service)
    {
        out.push(format!(
            "`{service}` answers with a response that no review shows holds only what its target holds, so what it answers cannot be checked"
        ));
    }
    if out.is_empty() && hands_text_to_agent(service, Some(desc)) {
        out.push(format!(
            "`{service}` hands text to a conversation agent that can act, so it needs a grant whatever it carries"
        ));
    }
    out
}

fn shorten(s: &str) -> String {
    let mut out: String = s.chars().take(40).collect();
    if out.len() < s.len() {
        out.push_str("...");
    }
    out
}

fn is_template(s: &str) -> bool {
    s.contains("{{") || s.contains("{%")
}

/// The ids a target key holds, read as Home Assistant's `cv.TARGET_SERVICE_FIELDS` reads them
/// (`helpers/config_validation.py`, `comp_entity_ids` and `ENTITY_SERVICE_FIELDS`). An
/// `entity_id` is a text, split at commas with each part trimmed, or a list of texts; each id
/// is lowered and must be an entity id. `none` in any case, or null, names nothing, and `all`
/// is refused, since it names no entity a check can see. The other keys take `none`, null, a
/// text or a list of texts, each kept as it is.
///
/// # Errors
/// Returns the reason Home Assistant's validator rejects the value, or why `all` is refused.
pub fn target_ids(key: &str, value: &Value) -> Result<Vec<String>, String> {
    let not_texts = || format!("`{key}` is not a text or a list of texts");
    if key != "entity_id" {
        return match value {
            Value::Null => Ok(Vec::new()),
            Value::String(s) if s == "none" => Ok(Vec::new()),
            Value::String(s) => Ok(vec![s.clone()]),
            Value::Array(items) => items
                .iter()
                .map(|i| i.as_str().map(str::to_string).ok_or_else(not_texts))
                .collect(),
            _ => Err(not_texts()),
        };
    }
    let parts: Vec<&str> = match value {
        Value::Null => return Ok(Vec::new()),
        Value::String(s) if s.eq_ignore_ascii_case("none") => return Ok(Vec::new()),
        Value::String(s) if s.eq_ignore_ascii_case("all") => {
            return Err(
                "`entity_id: all` names every entity, which the app cannot be checked against: list the entities".into(),
            );
        }
        Value::String(s) if is_template(s) => {
            return Err("`entity_id` holds a template, which a call does not render".into());
        }
        Value::String(s) => s.split(',').map(str::trim).collect(),
        Value::Array(items) => items
            .iter()
            .map(|i| i.as_str().ok_or_else(not_texts))
            .collect::<Result<_, _>>()?,
        _ => return Err(not_texts()),
    };
    parts
        .into_iter()
        .map(|part| {
            let id = part.to_lowercase();
            if is_template(part) {
                Err("`entity_id` holds a template, which a call does not render".into())
            } else if valid_entity_id(&id) {
                Ok(id)
            } else {
                Err(format!(
                    "`entity_id` holds `{}`, which is not an entity id",
                    shorten(part)
                ))
            }
        })
        .collect()
}

/// An entity id as Home Assistant's `VALID_ENTITY_ID` (`core.py`) takes it, narrower than
/// [`parse_entity`]: neither part starts or ends with `_`, and no `__` appears anywhere.
fn valid_entity_id(id: &str) -> bool {
    let edges = |part: &str| !part.starts_with('_') && !part.ends_with('_');
    !id.contains("__") && parse_entity(id).is_some_and(|(d, o)| edges(d) && edges(o))
}

/// A single entity id argument, such as the entity of a history request: a text read as
/// [`target_ids`] reads an `entity_id`, naming exactly one entity.
///
/// # Errors
/// Returns the reason the value does not name exactly one entity.
pub fn entity_id_arg(value: &Value) -> Result<String, String> {
    if !value.is_string() {
        return Err("`entity_id` is not a text".into());
    }
    let mut ids = target_ids("entity_id", value)?;
    match ids.len() {
        1 => Ok(ids.remove(0)),
        n => Err(format!("`entity_id` names {n} entities, not one")),
    }
}

/// What a call asks of the checks: the targets to resolve and why its service needs a grant.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CallPlan {
    /// Target maps to resolve into entities, each holding only [`TARGET_KEYS`] with lists of
    /// ids: the call's own target keys first, then one per resolving field.
    pub targets: Vec<Map<String, Value>>,
    /// Why the service needs a grant that names it ([`service_reasons`]); empty when it needs
    /// none.
    pub sensitive: Vec<String>,
    /// The service takes a target, or the call names one: resolving to no entity is a refusal.
    pub expects_entities: bool,
}

/// The target map of one resolving field; a whole target keeps its target keys and leaves the
/// rest to Home Assistant.
fn resolve_field(field: &str, how: Resolve, value: &Value) -> Result<Map<String, Value>, String> {
    let mut map = Map::new();
    if let Some(key) = how.key() {
        map.insert(key.into(), json!(target_ids(key, value)?));
        return Ok(map);
    }
    let Some(object) = value.as_object() else {
        return Err(format!("`{field}` is not a target"));
    };
    for (key, inner) in object {
        if TARGET_KEYS.contains(&key.as_str()) {
            map.insert(key.clone(), json!(target_ids(key, inner)?));
        }
    }
    Ok(map)
}

/// Plans one call. `data` is the service data with the target merged in, as Home Assistant
/// merges them. `desc` is the service's description, or `None` when none is known. Every field
/// that does not resolve passes untouched.
///
/// # Errors
/// Returns the reason a target is one Home Assistant rejects, or `all`; the call is
/// `invalid_target`.
pub fn call_plan(
    service: &str,
    desc: Option<&Value>,
    data: &Map<String, Value>,
) -> Result<CallPlan, String> {
    let mobile = mobile_app_description();
    let desc = if service.starts_with(MOBILE_APP) {
        Some(&mobile)
    } else {
        desc
    };
    let mut plan = CallPlan {
        sensitive: service_reasons(service, desc),
        expects_entities: desc.is_some_and(|d| d.get("target").is_some()),
        ..CallPlan::default()
    };
    let mut own = Map::new();
    for key in TARGET_KEYS {
        if let Some(value) = data.get(*key) {
            own.insert((*key).into(), json!(target_ids(key, value)?));
            plan.expects_entities = true;
        }
    }
    if !own.is_empty() {
        plan.targets.push(own);
    }
    let mut fields = BTreeMap::new();
    if let Some(d) = desc {
        flat_fields(d, &mut fields);
    }
    for (key, value) in data {
        if TARGET_KEYS.contains(&key.as_str()) {
            continue;
        }
        if let Some(how) = fields.get(key.as_str()).and_then(|kind| resolving(*kind)) {
            plan.targets.push(resolve_field(key, how, value)?);
            plan.expects_entities = true;
        }
    }
    Ok(plan)
}

/// The entities a lookup names as members of an entity: its `entity_id` attribute.
pub type Members<'a> = &'a dyn Fn(&str) -> Vec<String>;

/// What a lookup knows of devices: `siblings(entity_id)` the other entities on the same device,
/// `entities(domain)` every known entity of a domain.
#[derive(Clone, Copy)]
pub struct Devices<'a> {
    pub siblings: &'a dyn Fn(&str) -> Vec<String>,
    pub entities: &'a dyn Fn(&str) -> Vec<String>,
}

fn no_ids(_: &str) -> Vec<String> {
    Vec::new()
}

impl Devices<'static> {
    /// No device is known: the sample checker, and any caller without a registry.
    pub const NONE: Self = Self {
        siblings: &no_ids,
        entities: &no_ids,
    };
}

/// Whether an entity needs a grant on its own: a lock, an alarm panel, a camera, or a cover
/// whose class (by name where there is none) is risky.
#[must_use]
pub fn intrinsically_sensitive(id: &str, class_of: ClassOf<'_>) -> bool {
    match parse_entity(id) {
        Some((d, _)) if SENSITIVE_DOMAINS.contains(&d) || d == "camera" => true,
        Some(("cover", object)) => cover_sensitive(class_of, object),
        _ => false,
    }
}

/// Whether another entity linked to the entity is sensitive, so acting on the entity may act on
/// it (a switch wrapped as a lock, a relay behind a garage door), or is a script, automation or
/// scene the app does not own (acting on the entity may run it).
#[must_use]
pub fn sibling_sensitive(
    id: &str,
    class_of: ClassOf<'_>,
    devices: Devices<'_>,
    owns: &[String],
) -> bool {
    (devices.siblings)(id).iter().any(|s| {
        s != id
            && (intrinsically_sensitive(s, class_of)
                || (PROXY_DOMAINS.contains(&domain_of(s)) && !owns.contains(s)))
    })
}

/// A lookup that knows no members.
#[must_use]
pub fn no_members(_entity_id: &str) -> Vec<String> {
    Vec::new()
}

/// The most entities a call may reach through groups.
pub const MAX_EXPANDED: usize = 2048;

/// The entities and, through `members`, every member of a group among them, recursively.
/// A member that is not a canonical entity id is ignored; a cycle ends where it began.
///
/// # Errors
/// Returns the reason when the groups reach more than [`MAX_EXPANDED`] entities.
pub fn expand_members(
    ids: &BTreeSet<String>,
    members: Members<'_>,
) -> Result<BTreeSet<String>, String> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut queue: Vec<String> = ids.iter().cloned().collect();
    while let Some(id) = queue.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        if seen.len() > MAX_EXPANDED {
            return Err(format!(
                "the groups reach more than {MAX_EXPANDED} entities"
            ));
        }
        queue.extend(
            members(&id)
                .into_iter()
                .filter(|m| parse_entity(m).is_some() && !seen.contains(m)),
        );
    }
    Ok(seen)
}

/// Whether a read entry matches an entity, with the entity's live device class.
#[must_use]
pub fn read_matches(read: &str, entity: &str, class_of: ClassOf<'_>) -> bool {
    match parse_sel(read) {
        None => false,
        Some(Sel::All) => true,
        Some(Sel::Entity(..)) => read == entity,
        Some(Sel::Domain(d, class)) => {
            domain_of(entity) == d && class.is_none_or(|c| class_of(entity).as_deref() == Some(c))
        }
    }
}

/// Whether the app may read the entity: owned, or matched by a read. A camera read counts only
/// when it is listed as sensitive and granted, unless the caller leaves that to the grant check
/// of a call (`camera_needs_grant` false).
#[must_use]
pub fn covered_runtime(
    access: &Access,
    entity: &str,
    class_of: ClassOf<'_>,
    granted: &dyn Fn(&str) -> bool,
    camera_needs_grant: bool,
) -> bool {
    if access.owns.iter().any(|o| o == entity) {
        return true;
    }
    let mut reads = access
        .reads
        .iter()
        .filter(|r| read_matches(r, entity, class_of));
    if camera_needs_grant && domain_of(entity) == "camera" {
        return reads.next().is_some() && has_grant(access, entity, class_of, granted);
    }
    reads.next().is_some()
}

/// A cover is sensitive when its live class is risky; with no class the name decides.
#[must_use]
pub fn cover_sensitive(class_of: ClassOf<'_>, object: &str) -> bool {
    match class_of(&format!("cover.{object}")) {
        Some(class) => RISKY_COVER_CLASSES.contains(&class.as_str()),
        None => object.contains("garage") || object.contains("gate"),
    }
}

/// Whether a call that reaches the entity needs a grant: a lock, an alarm panel, a camera, a
/// cover with a risky class, or a script, automation or scene the app does not own (it runs
/// actions the manifest does not name; an owned one is checked when it is published).
#[must_use]
pub fn entity_needs_grant(
    access: &Access,
    entity: &str,
    class_of: ClassOf<'_>,
    devices: Devices<'_>,
) -> bool {
    if parse_entity(entity).is_none() {
        return false;
    }
    intrinsically_sensitive(entity, class_of)
        || sibling_sensitive(entity, class_of, devices, &access.owns)
        || (PROXY_DOMAINS.contains(&domain_of(entity)) && !access.owns.iter().any(|o| o == entity))
}

/// Whether a granted item matches the entity: a read listed as sensitive, or an entity id
/// listed as sensitive that is not a call (it grants just that entity under a wider read).
#[must_use]
pub fn has_grant(
    access: &Access,
    entity: &str,
    class_of: ClassOf<'_>,
    granted: &dyn Fn(&str) -> bool,
) -> bool {
    let listed = |r: &String| access.sensitive.contains(r) && granted(r);
    access
        .reads
        .iter()
        .any(|r| listed(r) && read_matches(r, entity, class_of))
        || access.sensitive.iter().any(|s| {
            !access.calls.contains(s)
                && s == entity
                && matches!(parse_sel(s), Some(Sel::Entity(..)))
                && granted(s)
        })
}

/// A refused call: an error code of architecture section 4 and a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub code: &'static str,
    pub message: String,
}

fn refuse(code: &'static str, message: String) -> Refusal {
    Refusal { code, message }
}

/// The decision on a planned call once its targets are resolved and the groups among them
/// expanded: `reached` is that full set. The first refusal, in the order of architecture
/// section 5, or `None` when the call may run.
#[must_use]
pub fn call_refusal(
    access: &Access,
    service: &str,
    plan: &CallPlan,
    reached: &BTreeSet<String>,
    class_of: ClassOf<'_>,
    devices: Devices<'_>,
    granted: &dyn Fn(&str) -> bool,
) -> Option<Refusal> {
    if !access.calls.iter().any(|c| c == service) {
        return Some(refuse(
            "outside_manifest",
            format!("`{service}` is not in the app's calls"),
        ));
    }
    let service_granted = access.sensitive.iter().any(|s| s == service) && granted(service);
    if !plan.sensitive.is_empty() && !service_granted {
        return Some(refuse(
            "not_granted",
            format!("`{service}` needs an admin grant"),
        ));
    }
    if let Some(e) = reached
        .iter()
        .find(|e| !covered_runtime(access, e, class_of, granted, false))
    {
        return Some(refuse(
            "outside_manifest",
            format!("`{e}` is not in the app's reads or owns"),
        ));
    }
    if reached.is_empty() && plan.expects_entities {
        return Some(refuse(
            "invalid_target",
            "the target resolves to no entity".into(),
        ));
    }
    if let Some(e) = reached.iter().find(|e| {
        entity_needs_grant(access, e, class_of, devices) && !has_grant(access, e, class_of, granted)
    }) {
        return Some(refuse("not_granted", format!("`{e}` needs an admin grant")));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(selector: &Value) -> Value {
        json!({"fields": {"agent": {"selector": selector}, "prompt": {"selector": {"text": {}}}}, "target": {}})
    }

    #[test]
    fn a_selector_that_names_an_agent_hands_text_to_one() {
        for domain in AGENT_DOMAINS {
            let id = format!("{domain}.helper");
            for selector in [
                json!({"entity": {"domain": domain}}),
                json!({"entity": {"domain": ["light", domain]}}),
                json!({"entity": {"filter": [{"domain": "light"}, {"domain": [domain]}]}}),
                json!({"entity": {"include_entities": [id]}}),
                json!({"target": {"entity": [{"domain": domain}]}}),
                json!({"device": {"entity": {"domain": domain}}}),
                json!({"attribute": {"entity_id": id}}),
                json!({"object": {"fields": {"a": {"selector": {"entity": {"domain": domain}}}}}}),
            ] {
                assert!(
                    hands_text_to_agent("llm_x.ask", Some(&service(&selector))),
                    "{selector}"
                );
            }
            let target = json!({"fields": {}, "target": {"entity": {"domain": domain}}});
            assert!(hands_text_to_agent("llm_x.ask", Some(&target)));
        }
        for selector in [
            json!({"conversation_agent": {}}),
            json!({"assist_pipeline": {}}),
        ] {
            assert!(hands_text_to_agent("llm_x.ask", Some(&service(&selector))));
        }
    }

    #[test]
    fn a_selector_that_names_no_agent_does_not() {
        for selector in [
            json!({"entity": {"domain": "light"}}),
            json!({"entity": {}}),
            json!({"target": {"entity": {"domain": "sensor"}}}),
            json!({"text": {}}),
            json!({"select": {"options": ["conversation"]}}),
        ] {
            assert!(
                !hands_text_to_agent("llm_x.ask", Some(&service(&selector))),
                "{selector}"
            );
        }
    }
}
