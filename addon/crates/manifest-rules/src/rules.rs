//! The decisions: selector parsing, what an access object covers, which services a target
//! fits, what needs an admin grant, and the errors a manifest earns.

use crate::access::{Access, Grant};
use crate::call::{
    Devices, Members, expand_members, intrinsically_sensitive, mobile_app_description, no_members,
    read_matches, service_reasons, sibling_sensitive,
};
use crate::catalogue::{Catalogue, HELPER_DOMAINS};
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

pub const OWNABLE: &[&str] = &["automation", "script"];
pub const SENSITIVE_DOMAINS: &[&str] = &["lock", "alarm_control_panel"];
/// Entities that run actions of their own: a call on one the app does not own is sensitive.
pub const PROXY_DOMAINS: &[&str] = &["script", "automation", "scene"];
pub const SENSITIVE_SERVICES: &[&str] = &[
    "update.install",
    "homeassistant.restart",
    "homeassistant.stop",
    "remote.send_command",
    "remote.learn_command",
    "remote.delete_command",
];
pub const SENSITIVE_SERVICE_DOMAINS: &[&str] = &["hassio", "backup"];
pub const RISKY_COVER_CLASSES: &[&str] = &["garage", "gate", "door"];
pub const MOBILE_APP: &str = "notify.mobile_app_";
/// Domains whose read itself needs a grant (decision 1a: reading a lock, a garage door or the
/// alarm is free, reading a camera is not). One row, so it changes in one place.
pub const SENSITIVE_READS: &[&str] = &["camera"];
/// Trigger platforms an owned automation's walk knows, by how they are read; any other
/// platform (but a target trigger, `domain.name` with a `target`) needs a grant and reads
/// every state. Mirrors `owned.TRIGGER_PLATFORMS` in the integration.
pub const OWNED_TRIGGER_PLATFORMS: &[(&str, &str)] = &[
    ("state", "entities"),
    ("numeric_state", "numeric"),
    ("template", "template"),
    ("event", "event"),
    ("homeassistant", "none"),
    ("time", "time"),
    ("time_pattern", "none"),
    ("sun", "none"),
    ("zone", "zone"),
    ("geo_location", "geo_location"),
    ("device", "device"),
    ("calendar", "calendar"),
    ("conversation", "grant"),
    ("persistent_notification", "none"),
    ("tag", "none"),
    ("mqtt", "none"),
];

/// A read or owned entry: `*`, `domain.*`, `domain.*[class]` or `domain.object_id`.
#[derive(Debug, PartialEq, Eq)]
pub enum Sel<'s> {
    All,
    Domain(&'s str, Option<&'s str>),
    Entity(&'s str, &'s str),
}

#[must_use]
pub fn is_slug(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

#[must_use]
pub fn parse_sel(s: &str) -> Option<Sel<'_>> {
    if s == "*" {
        return Some(Sel::All);
    }
    let (domain, rest) = s.split_once('.')?;
    if !is_slug(domain) {
        return None;
    }
    if rest == "*" {
        return Some(Sel::Domain(domain, None));
    }
    if let Some(class) = rest.strip_prefix("*[").and_then(|r| r.strip_suffix(']')) {
        return is_slug(class).then_some(Sel::Domain(domain, Some(class)));
    }
    is_slug(rest).then_some(Sel::Entity(domain, rest))
}

#[must_use]
pub fn parse_entity(s: &str) -> Option<(&str, &str)> {
    match parse_sel(s)? {
        Sel::Entity(d, o) => Some((d, o)),
        _ => None,
    }
}

/// A bare DNS host name of two or more labels. An IP literal is refused, and so is a name
/// whose last label is all digits, which some resolvers read as an address (`127.1`).
#[must_use]
pub fn is_host(s: &str) -> bool {
    if s.parse::<IpAddr>().is_ok() {
        return false;
    }
    let labels: Vec<_> = s.split('.').collect();
    labels.len() >= 2
        && !labels
            .last()
            .is_some_and(|l| l.chars().all(|c| c.is_ascii_digit()))
        && labels.iter().all(|l| {
            !l.is_empty()
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        })
}

/// `<code>` is the only markup a reply or a grant text may carry.
#[must_use]
pub fn markup_ok(s: &str) -> bool {
    let stripped = s.replace("<code>", "").replace("</code>", "");
    !stripped.contains('<') && !stripped.contains('>')
}

#[must_use]
pub fn domain_of(s: &str) -> &str {
    s.split_once('.').map_or(s, |(d, _)| d)
}

/// The fields a call may carry; `None` when the service is unknown.
#[must_use]
pub fn service_fields(cat: &Catalogue, call: &str) -> Option<Vec<String>> {
    if call.starts_with(MOBILE_APP) {
        let desc = mobile_app_description();
        let mut fields: Vec<String> = desc["fields"]
            .as_object()
            .map(|f| f.keys().cloned().collect())
            .unwrap_or_default();
        fields.sort();
        return Some(fields);
    }
    cat.services.get(call).map(|s| s.fields.clone())
}

/// Whether the access object owns the entity or a read matches it (statically: a
/// `domain.*[class]` read matches the whole domain).
#[must_use]
pub fn covered(access: &Access, entity: &str) -> bool {
    let Some((d, _)) = parse_entity(entity) else {
        return false;
    };
    access.owns.iter().any(|o| o == entity)
        || access.reads.iter().any(|r| match parse_sel(r) {
            Some(Sel::All) => true,
            Some(Sel::Domain(rd, _)) => rd == d,
            Some(Sel::Entity(..)) => r == entity,
            None => false,
        })
}

/// # Errors
/// Returns the reason a call may not target the entity.
pub fn target_ok(cat: &Catalogue, access: &Access, call: &str, target: &str) -> Result<(), String> {
    if parse_entity(target).is_none() {
        return Err(format!("target `{target}` is not an entity id"));
    }
    if !covered(access, target) {
        return Err(format!("target `{target}` is neither read nor owned"));
    }
    target_fits(cat, call, target)
}

/// Whether the service takes an entity of the target's domain, leaving coverage aside.
///
/// # Errors
/// Returns the reason the service does not fit the target.
pub fn target_fits(cat: &Catalogue, call: &str, target: &str) -> Result<(), String> {
    let Some((d, _)) = parse_entity(target) else {
        return Err(format!("target `{target}` is not an entity id"));
    };
    match cat.services.get(call).and_then(|s| s.target.as_ref()) {
        Some(domains) if !domains.is_empty() && !domains.iter().any(|x| x == d) => Err(format!(
            "`{call}` targets {} entities, not `{target}`",
            domains.join(", ")
        )),
        None if !call.starts_with(MOBILE_APP) && cat.services.contains_key(call) => {
            Err(format!("`{call}` takes no target"))
        }
        _ => Ok(()),
    }
}

/// The live device class of an entity, when the caller knows it.
pub type ClassOf<'a> = &'a dyn Fn(&str) -> Option<String>;

/// A lookup that knows no class: the entity's name decides.
#[must_use]
pub fn no_class(_entity_id: &str) -> Option<String> {
    None
}

/// Whether a call to the service needs a grant whatever it carries ([`service_reasons`]). A
/// service the catalogue does not list is not decided here, but for a system service and a
/// phone notification; the manifest check reports it as unknown.
#[must_use]
pub fn service_needs_grant(cat: &Catalogue, service: &str) -> bool {
    if SENSITIVE_SERVICES.contains(&service)
        || SENSITIVE_SERVICE_DOMAINS.contains(&domain_of(service))
        || service.starts_with(MOBILE_APP)
    {
        return !service_reasons(service, None).is_empty();
    }
    cat.services
        .get(service)
        .is_some_and(|s| !service_reasons(service, Some(&s.description())).is_empty())
}

/// An app id as the part of an owned id after `ab_`: `-` becomes `_`.
#[must_use]
pub fn app_key(app_id: &str) -> String {
    app_id.replace('-', "_")
}

/// What every owned entity id of the app starts with after its domain.
#[must_use]
pub fn owned_prefix(app_id: &str) -> String {
    format!("ab_{}_", app_key(app_id))
}

/// Whether the owned prefix of one app starts the other's, so a name could belong to both.
#[must_use]
pub fn prefix_conflict(a: &str, b: &str) -> bool {
    let (pa, pb) = (owned_prefix(a), owned_prefix(b));
    a != b && (pa.starts_with(&pb) || pb.starts_with(&pa))
}

/// What is wrong with the app's `owns` against the other apps: `others` maps each other app id
/// to the entity ids it owns. An id owned is the app's by its prefix and by no other app's
/// record or prefix.
#[must_use]
pub fn owns_errors(
    app_id: &str,
    owns: &[String],
    others: &BTreeMap<String, Vec<String>>,
) -> Vec<String> {
    let prefix = owned_prefix(app_id);
    let mut errs = Vec::new();
    for other in others.keys().filter(|o| prefix_conflict(app_id, o)) {
        errs.push(format!(
            "app id `{app_id}` and app `{other}` have owned prefixes that start one another: choose an id that is not a prefix of another app's, with `-` read as `_`"
        ));
    }
    for owned in owns {
        let Some((_, object)) = parse_entity(owned) else {
            continue;
        };
        if !object.starts_with(&prefix) {
            errs.push(format!(
                "owned id `{owned}` must start with `{prefix}` after the domain"
            ));
        }
        for (other, theirs) in others.iter().filter(|(o, _)| o.as_str() != app_id) {
            if theirs.contains(owned) {
                errs.push(format!("owned id `{owned}` is owned by app `{other}`"));
            } else if object.starts_with(&owned_prefix(other)) {
                errs.push(format!(
                    "owned id `{owned}` falls under the prefix of app `{other}`"
                ));
            }
        }
    }
    errs
}

/// The domains the calls of an access can act on.
struct Reach {
    affected: BTreeSet<String>,
    // A service that takes any entity can reach every domain.
    any_domain: bool,
    // What the app owns: a script, scene or automation reached beside it that is not here is not its own.
    owns: Vec<String>,
}

impl Reach {
    fn of(cat: &Catalogue, access: &Access) -> Self {
        let mut affected = BTreeSet::new();
        let mut any_domain = false;
        for call in &access.calls {
            affected.insert(domain_of(call).to_string());
            match cat.services.get(call).and_then(|s| s.target.as_ref()) {
                Some(t) if t.is_empty() => any_domain = true,
                Some(t) => affected.extend(t.iter().cloned()),
                None => {}
            }
        }
        Self {
            affected,
            any_domain,
            owns: access.owns.clone(),
        }
    }

    fn affects(&self, domain: &str) -> bool {
        self.any_domain || self.affected.contains(domain)
    }

    fn guarded(domain: &str) -> bool {
        SENSITIVE_DOMAINS.contains(&domain) || PROXY_DOMAINS.contains(&domain)
    }

    /// Whether the entity needs a grant to be acted on: a camera, a guarded or proxy domain
    /// the calls affect, a cover by device class or name, or an entity whose device also
    /// carries one of those.
    fn entity_sensitive(&self, id: &str, class_of: ClassOf<'_>, devices: Devices<'_>) -> bool {
        let Some((d, _)) = parse_entity(id) else {
            return false;
        };
        if SENSITIVE_READS.contains(&d) {
            return true;
        }
        if Self::guarded(d) {
            return self.affects(d);
        }
        self.affects(d)
            && (intrinsically_sensitive(id, class_of)
                || sibling_sensitive(id, class_of, devices, &self.owns))
    }
}

/// What a version touches that only an admin grant allows. `class_of(entity_id)` gives an
/// entity's live device class where the caller has one, and `members(entity_id)` the entities a
/// group lists, so a read of a group that holds a lock or a garage door is listed too.
/// `devices` gives the entities on each entity's device: an entity whose device carries a lock,
/// an alarm panel, a camera or a risky cover is sensitive too, and a selector read is listed
/// when it matches such an entity.
#[must_use]
pub fn required_sensitive(
    cat: &Catalogue,
    access: &Access,
    class_of: ClassOf<'_>,
    members: Members<'_>,
    devices: Devices<'_>,
) -> BTreeSet<String> {
    let reach = Reach::of(cat, access);
    let mut out: BTreeSet<String> = access
        .calls
        .iter()
        .filter(|c| service_needs_grant(cat, c))
        .cloned()
        .collect();
    let affects = |d: &str| reach.affects(d);
    let guarded = Reach::guarded;
    let entity_sensitive = |id: &str| reach.entity_sensitive(id, class_of, devices);
    for read in &access.reads {
        let sensitive = match parse_sel(read) {
            // Every state, with calls that act on entities: the calls can reach anything.
            Some(Sel::All) => access
                .calls
                .iter()
                .any(|c| cat.services.get(c).is_some_and(|s| s.target.is_some())),
            Some(Sel::Domain(d, _)) if SENSITIVE_READS.contains(&d) => true,
            Some(Sel::Domain(d, _)) if guarded(d) => affects(d),
            Some(Sel::Domain("cover", class)) => {
                affects("cover") && class.is_none_or(|c| RISKY_COVER_CLASSES.contains(&c))
            }
            Some(Sel::Entity(..)) => {
                let start = BTreeSet::from([read.clone()]);
                // A group too large to expand cannot be shown safe.
                expand_members(&start, members)
                    .map_or(true, |all| all.iter().any(|m| entity_sensitive(m)))
            }
            Some(Sel::Domain(d, _)) if affects(d) => (devices.entities)(d)
                .iter()
                .any(|e| read_matches(read, e, class_of) && entity_sensitive(e)),
            _ => false,
        };
        if sensitive {
            out.insert(read.clone());
        }
    }
    out
}

/// Every error the access object earns against the catalogue, from its reads through its
/// sensitive list; `requires` names the integrations the app declares. Cover sensitivity
/// is decided by name, as the sample checker has no live classes, and no group has members.
#[must_use]
pub fn access_errors(cat: &Catalogue, a: &Access, requires: &[String]) -> Vec<String> {
    access_errors_with(cat, a, requires, &no_class, &no_members, Devices::NONE)
}

/// [`access_errors`] with the live device class of each entity and the members of each group
/// where known.
#[must_use]
pub fn access_errors_with(
    cat: &Catalogue,
    a: &Access,
    requires: &[String],
    class_of: ClassOf<'_>,
    members: Members<'_>,
    devices: Devices<'_>,
) -> Vec<String> {
    access_errors_needing(cat, a, requires, class_of, members, devices, &[])
}

/// [`access_errors_with`], where `needed_elsewhere` are sensitive items something other than
/// the access rows needs, such as an owned automation's conversation trigger; they are not
/// reported as unneeded.
#[must_use]
pub fn access_errors_needing(
    cat: &Catalogue,
    a: &Access,
    requires: &[String],
    class_of: ClassOf<'_>,
    members: Members<'_>,
    devices: Devices<'_>,
    needed_elsewhere: &[String],
) -> Vec<String> {
    let mut errs = Vec::new();
    let mut e = |m: String| errs.push(m);

    for r in &a.reads {
        match parse_sel(r) {
            None => e(format!(
                "read `{r}` is not `*`, `domain.*`, `domain.*[class]` or an entity id"
            )),
            Some(Sel::All) => {}
            Some(Sel::Domain(d, class)) => {
                if !cat.is_entity_domain(d) {
                    e(format!("read `{r}`: `{d}` is not an entity domain"));
                }
                if let Some(c) = class
                    && !cat
                        .device_classes
                        .get(d)
                        .is_some_and(|cs| cs.iter().any(|x| x == c))
                {
                    e(format!("read `{r}`: `{c}` is not a {d} device class"));
                }
            }
            Some(Sel::Entity(d, _)) => {
                if !cat.is_entity_domain(d) {
                    e(format!("read `{r}`: `{d}` is not an entity domain"));
                }
            }
        }
    }
    for o in &a.owns {
        match parse_entity(o) {
            Some((d, _)) if OWNABLE.contains(&d) || HELPER_DOMAINS.contains(&d) => {}
            _ => e(format!(
                "owns `{o}`: an app owns automations, scripts and helpers only"
            )),
        }
        if a.reads.contains(o) {
            e(format!(
                "`{o}` is owned, so it is not also listed as a read"
            ));
        }
    }
    for c in &a.calls {
        if let Some(device) = c.strip_prefix(MOBILE_APP) {
            if !is_slug(device) {
                e(format!("call `{c}` is not a mobile app notify service"));
            }
            continue;
        }
        let Some(service) = cat.services.get(c) else {
            e(format!(
                "`{c}` is not a service in Home Assistant {}",
                cat.ha_version
            ));
            continue;
        };
        let d = domain_of(c);
        if !cat.is_core_domain(d) && !requires.iter().any(|r| r == d) {
            e(format!(
                "`{c}` comes from the `{d}` integration: add it to `requires`"
            ));
        }
        if let Some(domains) = &service.target {
            let touches = a.reads.iter().chain(&a.owns).any(|r| match parse_sel(r) {
                Some(Sel::All) => true,
                Some(Sel::Domain(rd, _) | Sel::Entity(rd, _)) => {
                    domains.is_empty() || domains.iter().any(|x| x == rd)
                }
                None => false,
            });
            if !touches {
                e(format!(
                    "`{c}` acts on {} entities, and the app reads or owns none",
                    if domains.is_empty() {
                        "any".to_string()
                    } else {
                        domains.join(", ")
                    }
                ));
            }
        }
    }
    let mut seen = BTreeSet::new();
    for list in [&a.reads, &a.calls, &a.owns, &a.internet, &a.sensitive] {
        for item in list {
            if !seen.insert(item.as_str()) && !a.sensitive.contains(item) {
                e(format!("`{item}` is listed twice"));
            }
        }
        seen.clear();
    }
    for s in &a.stores {
        if s.what.trim().is_empty() || s.what.len() > 40 {
            e("a store's `what` is 1 to 40 characters".into());
        }
    }
    for h in &a.internet {
        if !is_host(h) {
            e(format!("internet `{h}` is not a bare host name"));
        }
    }
    let needed = required_sensitive(cat, a, class_of, members, devices);
    let listed: BTreeSet<String> = a.sensitive.iter().cloned().collect();
    let reach = Reach::of(cat, a);
    // An explicit sensitive id that a needed selector matches grants just that entity.
    let names = |selector: &str, id: &str| {
        matches!(parse_sel(id), Some(Sel::Entity(..)))
            && read_matches(selector, id, class_of)
            && reach.entity_sensitive(id, class_of, devices)
    };
    for missing in needed.difference(&listed) {
        if matches!(parse_sel(missing), Some(Sel::Domain(..)))
            && listed.iter().any(|id| names(missing, id))
        {
            continue;
        }
        e(format!(
            "`{missing}` is sensitive: list it in access.sensitive"
        ));
    }
    for extra in listed.difference(&needed) {
        if needed_elsewhere.contains(extra) {
            continue;
        }
        if needed.iter().any(|n| {
            matches!(parse_sel(n), Some(Sel::Domain(..))) && !listed.contains(n) && names(n, extra)
        }) {
            continue;
        }
        e(format!(
            "`{extra}` is in access.sensitive but nothing here makes it sensitive"
        ));
    }
    errs
}

/// The grant is present exactly when the access has a sensitive or internet row, and carries
/// no markup but `<code>`.
#[must_use]
pub fn grant_errors(a: &Access, grant: Option<&Grant>) -> Vec<String> {
    let needs_grant = !a.sensitive.is_empty() || !a.internet.is_empty();
    match (needs_grant, grant) {
        (true, None) => vec!["sensitive access or an internet site needs a `grant`".into()],
        (false, Some(_)) => {
            vec!["a `grant` is only for sensitive access or an internet site".into()]
        }
        (_, Some(g)) if !markup_ok(&g.text) || !markup_ok(&g.err) => {
            vec!["grant text carries markup other than <code>".into()]
        }
        _ => Vec::new(),
    }
}

/// Each `requires` entry must be an integration with services outside core.
#[must_use]
pub fn requires_errors(cat: &Catalogue, requires: &[String]) -> Vec<String> {
    requires
        .iter()
        .filter(|r| cat.is_core_domain(r) || !cat.services.keys().any(|k| domain_of(k) == *r))
        .map(|r| format!("requires `{r}`: not an integration with services outside core"))
        .collect()
}
