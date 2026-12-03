//! The sentence the person reads for each item a version asks to be granted (architecture
//! section 15, Asking for grants). It is made from the item, the version's access object, the
//! live home and the catalogue, never from what the agent wrote.

use std::collections::BTreeSet;

use ha::Snapshot;
use manifest_rules::{
    Access, Catalogue, DATA_REACH_SERVICES, MOBILE_APP, PROXY_DOMAINS, Sel, cover_sensitive,
    domain_of, expand_members, hands_text_to_agent, intrinsically_sensitive, is_host, parse_entity,
    parse_sel, service_reasons,
};
use serde::Serialize;

/// One fresh item and the sentence that names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Ask {
    pub item: String,
    pub sentence: String,
}

/// What the sentences are made from. Without a live home the ids stand alone.
pub struct Context<'a> {
    pub access: &'a Access,
    pub live: Option<&'a Snapshot>,
    pub catalogue: Option<&'a Catalogue>,
}

/// One ask per item, in the order given.
#[must_use]
pub fn asks(items: &[String], cx: &Context<'_>) -> Vec<Ask> {
    items
        .iter()
        .map(|item| Ask {
            item: item.clone(),
            sentence: sentence(item, cx),
        })
        .collect()
}

/// Why each service the rules always treat as sensitive is, in the person's words; a domain
/// entry covers every service of the domain.
const SERVICE_WHY: &[(&str, &str)] = &[
    ("update.install", "installs updates"),
    ("homeassistant.restart", "restarts Home Assistant"),
    ("homeassistant.stop", "stops Home Assistant"),
    (
        "remote.send_command",
        "sends whatever codes a remote was taught, so it can reach any device the remote controls, a garage door opener included",
    ),
    (
        "remote.learn_command",
        "teaches a remote new codes and so changes what it can send",
    ),
    (
        "remote.delete_command",
        "deletes codes a remote holds and so changes what it can send",
    ),
    (
        "hassio",
        "is a Supervisor service that can manage add-ons, backups and the host",
    ),
    ("backup", "makes or restores backups of Home Assistant"),
];

/// The sentence for one item.
#[must_use]
pub fn sentence(item: &str, cx: &Context<'_>) -> String {
    if let Some(platform) = item.strip_prefix("trigger:") {
        return trigger(platform, cx);
    }
    if let Some(event) = item.strip_prefix("event:") {
        return format!(
            "{} can fire the event {}, and anything that listens for it may act on it.",
            owned_subject(cx, false),
            code(event)
        );
    }
    if let Some(device) = item.strip_prefix("device:") {
        return device_action(device, cx);
    }
    if let Some(kind) = item.strip_prefix("step:") {
        return step(kind, cx);
    }
    if cx.access.internet.iter().any(|h| h == item) {
        return format!("This app can fetch from {}.", code(item));
    }
    if cx.access.calls.iter().any(|c| c == item) {
        return service(item, cx);
    }
    match parse_sel(item) {
        Some(Sel::All) => every_state(cx),
        Some(Sel::Domain(domain, class)) => selector(domain, class, cx),
        Some(Sel::Entity(..)) => entity(item, cx),
        None if is_host(item) => format!("This app can fetch from {}.", code(item)),
        None => format!("This app asks for {}.", code(item)),
    }
}

// ---- text ----

/// A name or id from the home or the manifest, with nothing a browser reads as markup.
fn clean(text: &str) -> String {
    text.chars().filter(|c| !matches!(c, '<' | '>')).collect()
}

fn code(text: &str) -> String {
    format!("<code>{}</code>", clean(text))
}

fn list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [a, b] => format!("{a} and {b}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

/// "Front door (`lock.front_door`)", or the id alone when the home has no name for it.
fn named(id: &str, cx: &Context<'_>) -> String {
    let name = cx
        .live
        .and_then(|l| l.entities.get(id))
        .and_then(|e| e.name.clone().or_else(|| e.friendly_name.clone()))
        .filter(|n| !n.trim().is_empty());
    match name {
        Some(name) => format!("{} ({})", clean(name.trim()), code(id)),
        None => code(id),
    }
}

fn class_of(id: &str, cx: &Context<'_>) -> Option<String> {
    cx.live
        .and_then(|l| l.entities.get(id))
        .and_then(|e| e.device_class.clone())
}

/// What kind of sensitive thing an entity is, for a sentence that names it beside another.
fn noun(id: &str, cx: &Context<'_>) -> Option<&'static str> {
    let (domain, object) = parse_entity(id)?;
    Some(match domain {
        "lock" => "the lock",
        "alarm_control_panel" => "the alarm panel",
        "camera" => "the camera",
        "script" => "the script",
        "scene" => "the scene",
        "automation" => "the automation",
        "cover" => match class_of(id, cx).as_deref() {
            Some("garage") => "the garage door",
            Some("gate") => "the gate",
            Some("door") => "the door",
            Some(_) => "the cover",
            None if object.contains("gate") => "the gate",
            None => "the garage door",
        },
        _ => return None,
    })
}

/// "the lock Front door (`lock.front_door`)".
fn thing(id: &str, cx: &Context<'_>) -> String {
    match noun(id, cx) {
        Some(noun) => format!("{noun} {}", named(id, cx)),
        None => named(id, cx),
    }
}

// ---- what the calls do ----

/// The person's word for what a service does to an entity.
fn verb(service: &str) -> String {
    let name = service.split_once('.').map_or(service, |(_, n)| n);
    match name {
        "turn_on" => "turn on".into(),
        "turn_off" => "turn off".into(),
        "open_cover" => "open".into(),
        "close_cover" => "close".into(),
        "stop_cover" => "stop".into(),
        "set_cover_position" => "move".into(),
        "alarm_disarm" => "disarm".into(),
        "alarm_trigger" => "trigger".into(),
        n if n.starts_with("alarm_arm") => "arm".into(),
        n if n.ends_with("_cover_tilt") || n == "set_cover_tilt_position" => "tilt".into(),
        n => n.replace('_', " "),
    }
}

const VERB_ORDER: &[&str] = &[
    "lock", "unlock", "open", "close", "stop", "move", "tilt", "arm", "disarm", "trigger",
    "turn on", "turn off", "toggle",
];

/// What the manifest's calls do to an entity of `domain`, in a plain order: each call whose
/// target takes the domain, or, for a service the catalogue lacks, each call of the domain
/// (a script's own service, `script.<name>`, is not one). Empty when none acts on it.
fn verbs(domain: &str, cx: &Context<'_>) -> Vec<String> {
    let accepts = |call: &str| match cx.catalogue.and_then(|c| c.services.get(call)) {
        Some(s) => s
            .target
            .as_ref()
            .is_some_and(|t| t.is_empty() || t.iter().any(|d| d == domain)),
        None => domain_of(call) == domain && domain != "script",
    };
    let mut out: Vec<String> = Vec::new();
    for call in cx.access.calls.iter().filter(|c| accepts(c)) {
        let v = verb(call);
        if !out.contains(&v) {
            out.push(v);
        }
    }
    let rank = |v: &String| {
        VERB_ORDER
            .iter()
            .position(|o| o == v)
            .unwrap_or(VERB_ORDER.len())
    };
    out.sort_by_key(rank);
    out
}

fn verbs_or(domain: &str, fallback: &str, cx: &Context<'_>) -> String {
    let found = verbs(domain, cx);
    if found.is_empty() {
        fallback.to_owned()
    } else {
        list(&found)
    }
}

// ---- entities ----

/// Sensitive on its own, whatever links to it, or a script, scene or automation the app does
/// not own.
fn sensitive_itself(id: &str, cx: &Context<'_>) -> bool {
    intrinsically_sensitive(id, &|e: &str| class_of(e, cx))
        || (PROXY_DOMAINS.contains(&domain_of(id)) && !cx.access.owns.iter().any(|o| o == id))
}

/// A sensitive member of a group, followed through groups.
fn sensitive_member(id: &str, cx: &Context<'_>) -> Option<String> {
    let live = cx.live?;
    let members = |e: &str| {
        live.entities
            .get(e)
            .map(|x| x.members.clone())
            .unwrap_or_default()
    };
    let all = expand_members(&BTreeSet::from([id.to_owned()]), &members).ok()?;
    all.into_iter().find(|m| m != id && sensitive_itself(m, cx))
}

/// A sensitive entity on the same device.
fn sensitive_sibling(id: &str, cx: &Context<'_>) -> Option<String> {
    let live = cx.live?;
    let device = live.entities.get(id)?.device_id.as_deref()?;
    live.entities
        .values()
        .filter(|e| e.device_id.as_deref() == Some(device) && e.entity_id != id)
        .map(|e| e.entity_id.clone())
        .find(|e| sensitive_itself(e, cx))
}

fn risky_cover(id: &str, cx: &Context<'_>) -> bool {
    parse_entity(id).is_some_and(|(d, object)| {
        d == "cover" && cover_sensitive(&|e: &str| class_of(e, cx), object)
    })
}

fn entity(id: &str, cx: &Context<'_>) -> String {
    let domain = domain_of(id);
    match domain {
        "camera" => return format!("This app can see {}.", thing(id, cx)),
        "lock" => {
            return format!(
                "This app can {} {}.",
                verbs_or(domain, "act on", cx),
                named(id, cx)
            );
        }
        "alarm_control_panel" => {
            return format!(
                "This app can {} {}.",
                verbs_or(domain, "act on", cx),
                thing(id, cx)
            );
        }
        "cover" if risky_cover(id, cx) => {
            return format!(
                "This app can {} {}.",
                verbs_or(domain, "act on", cx),
                thing(id, cx)
            );
        }
        _ => {}
    }
    if PROXY_DOMAINS.contains(&domain) && !cx.access.owns.iter().any(|o| o == id) {
        return proxy(id, cx);
    }
    if let Some(member) = sensitive_member(id, cx) {
        if domain_of(&member) == "camera" {
            return format!(
                "This app can see {}, which shows {}.",
                named(id, cx),
                thing(&member, cx)
            );
        }
        return format!(
            "This app can {} {}, which holds {}.",
            verbs_or(domain, "act on", cx),
            named(id, cx),
            thing(&member, cx)
        );
    }
    if let Some(sibling) = sensitive_sibling(id, cx) {
        return format!(
            "This app can {} {}, which is linked to {}.",
            verbs_or(domain, "act on", cx),
            named(id, cx),
            thing(&sibling, cx)
        );
    }
    format!(
        "This app can {} {}.",
        verbs_or(domain, "act on", cx),
        named(id, cx)
    )
}

/// A script, scene or automation the app did not make.
fn proxy(id: &str, cx: &Context<'_>) -> String {
    let domain = domain_of(id);
    let (fallback, does) = match domain {
        "scene" => ("turn on", "sets whatever that scene sets"),
        "automation" => ("trigger", "does whatever that automation does"),
        _ => ("run", "does whatever that script does"),
    };
    format!(
        "This app can {} {}, which it did not make, so it {does}.",
        verbs_or(domain, fallback, cx),
        thing(id, cx)
    )
}

// ---- read selectors ----

fn plural_noun(domain: &str, class: Option<&str>) -> String {
    match (domain, class) {
        ("cover", Some("garage")) => "garage door".into(),
        ("cover", Some(c)) => c.replace('_', " "),
        ("alarm_control_panel", _) => "alarm panel".into(),
        (d, _) => d.replace('_', " "),
    }
}

fn selector(domain: &str, class: Option<&str>, cx: &Context<'_>) -> String {
    let every = format!("every {}", plural_noun(domain, class));
    match domain {
        "camera" => return format!("This app can see {every}."),
        "lock" | "alarm_control_panel" => {
            return format!("This app can {} {every}.", verbs_or(domain, "act on", cx));
        }
        "cover" => {
            let risky = if class.is_none() {
                ", garage doors, gates and doors included"
            } else {
                ""
            };
            return format!(
                "This app can {} {every}{risky}.",
                verbs_or(domain, "act on", cx)
            );
        }
        d if PROXY_DOMAINS.contains(&d) => {
            let fallback = match d {
                "scene" => "turn on",
                "automation" => "trigger",
                _ => "run",
            };
            return format!(
                "This app can {} {every}, including ones it did not make.",
                verbs_or(domain, fallback, cx)
            );
        }
        _ => {}
    }
    let verbs = verbs_or(domain, "act on", cx);
    let example = cx.live.and_then(|live| {
        live.entities
            .values()
            .filter(|e| {
                e.domain == domain && class.is_none_or(|c| e.device_class.as_deref() == Some(c))
            })
            .find_map(|e| {
                let linked = sensitive_member(&e.entity_id, cx)
                    .or_else(|| sensitive_sibling(&e.entity_id, cx))?;
                Some((e.entity_id.clone(), linked))
            })
    });
    match example {
        Some((id, linked)) => format!(
            "This app can {verbs} {every}, including {}, which is linked to {}.",
            named(&id, cx),
            thing(&linked, cx)
        ),
        None => format!(
            "This app can {verbs} {every}, and some of them are linked to a lock, an alarm panel, a camera or a garage door."
        ),
    }
}

fn every_state(cx: &Context<'_>) -> String {
    let targeted = cx.access.calls.iter().any(|call| {
        cx.catalogue
            .and_then(|c| c.services.get(call))
            .is_some_and(|s| s.target.is_some())
    });
    if targeted {
        "This app can read every entity in your home, and the services it calls can then act on any of them, locks included.".into()
    } else {
        "This app can read every entity in your home.".into()
    }
}

// ---- services ----

fn service(name: &str, cx: &Context<'_>) -> String {
    let domain = domain_of(name);
    if domain == "script" {
        return proxy(name, cx);
    }
    let description = cx
        .catalogue
        .and_then(|c| c.services.get(name))
        .map(manifest_rules::Service::description);
    let why = SERVICE_WHY
        .iter()
        .chain(DATA_REACH_SERVICES)
        .find(|(key, _)| *key == name || *key == domain)
        .map(|(_, why)| (*why).to_owned())
        .or_else(|| {
            name.starts_with(MOBILE_APP).then(|| {
                "sends a notification to a phone, and a notification can show any camera of this home, open any link and run commands on the phone"
                    .to_owned()
            })
        })
        .or_else(|| {
            // The agent is the larger reach, so it is named before a missing target.
            hands_text_to_agent(name, description.as_ref()).then(|| {
                "hands text to a conversation agent that can act, so words such as \"open the garage door\" become an instruction"
                    .to_owned()
            })
        })
        .or_else(|| {
            service_reasons(name, description.as_ref())
                .iter()
                .find_map(|reason| reason_clause(name, reason, cx))
        });
    match why {
        Some(why) => format!("This app can run {}, which {why}.", code(name)),
        None => format!("This app can run {}.", code(name)),
    }
}

/// The catalogue's reason for a service in the person's words. A missing description is
/// a reason only when the builder could ask Home Assistant.
fn reason_clause(name: &str, reason: &str, cx: &Context<'_>) -> Option<String> {
    if reason.contains("takes no target") {
        let act = if domain_of(name) == "scene" {
            "set"
        } else {
            "act on"
        };
        return Some(format!(
            "takes no target, so it can {act} any device, locks included"
        ));
    }
    if reason.contains("has no description") {
        return cx.catalogue.map(|_| {
            "Home Assistant does not describe, so what it reaches cannot be checked".into()
        });
    }
    if reason.contains("needs a grant whatever it carries") {
        return Some("is a system service".into());
    }
    if reason.contains("integration's own service") {
        return Some(format!(
            "is a service of the {} integration, which does what that integration decides with what it is given, so what it reaches cannot be checked",
            code(domain_of(name))
        ));
    }
    if reason.contains("answers with a response") {
        return Some(
            "answers with whatever its integration puts in its response, which can hold more than the entities it is aimed at"
                .into(),
        );
    }
    None
}

// ---- what only an owned configuration needs ----

/// "This app's own automation", or the plural when it has more than one.
fn owned_subject(cx: &Context<'_>, automations_only: bool) -> String {
    let count = |d: &str| cx.access.owns.iter().filter(|o| domain_of(o) == d).count();
    let (autos, scripts) = (
        count("automation"),
        if automations_only { 0 } else { count("script") },
    );
    match (autos, scripts) {
        (1, 0) => "This app's own automation".into(),
        (0, 1) => "This app's own script".into(),
        (_, 0) => "One of this app's own automations".into(),
        (0, _) => "One of this app's own scripts".into(),
        _ => "One of this app's own automations or scripts".into(),
    }
}

fn trigger(platform: &str, cx: &Context<'_>) -> String {
    let who = owned_subject(cx, true);
    match platform {
        "conversation" => {
            format!("{who} can start when someone says or types a sentence to Assist.")
        }
        "event:call_service" => format!(
            "{who} can start on any service call in Home Assistant, and sees what each call carries."
        ),
        other => format!(
            "{who} uses the {} trigger, which the add-on cannot check, so it can see every entity.",
            code(other)
        ),
    }
}

fn device_action(device: &str, cx: &Context<'_>) -> String {
    let who = owned_subject(cx, false);
    if device == "*" {
        return format!("{who} can run a device action on a device it picks when it runs.");
    }
    let on_device = cx.live.and_then(|live| {
        live.entities
            .values()
            .find(|e| e.device_id.as_deref() == Some(device))
            .map(|e| e.entity_id.clone())
    });
    match on_device {
        Some(id) => format!(
            "{who} can run a device action on the device of {}.",
            named(&id, cx)
        ),
        None => format!(
            "{who} can run a device action on the device {}.",
            code(device)
        ),
    }
}

fn step(kind: &str, cx: &Context<'_>) -> String {
    let who = owned_subject(cx, false);
    match kind {
        "computed-service" => format!(
            "{who} has a step whose service a template picks when it runs, so it can call any service."
        ),
        "computed-target" => format!(
            "{who} has a step whose target a template picks when it runs, so it can act on any device, locks included."
        ),
        other => format!(
            "{who} has a {} step the add-on does not know, so what it does cannot be checked.",
            code(other)
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use ha::{EntityEntry, HaConfig, HaState, ServiceMap};
    use manifest_rules::{SENSITIVE_SERVICE_DOMAINS, SENSITIVE_SERVICES, markup_ok};
    use serde_json::{Value, json};

    use super::*;
    use crate::checks_engine::build_catalogue;

    fn home() -> Snapshot {
        let states: Vec<HaState> = serde_json::from_value(json!([
            {"entity_id": "lock.front_door", "state": "locked", "attributes": {"friendly_name": "Front door"}},
            {"entity_id": "alarm_control_panel.home", "state": "disarmed", "attributes": {"friendly_name": "Home alarm"}},
            {"entity_id": "cover.garage", "state": "closed", "attributes": {"friendly_name": "Garage", "device_class": "garage"}},
            {"entity_id": "cover.blind", "state": "open", "attributes": {"friendly_name": "Blind", "device_class": "blind"}},
            {"entity_id": "camera.porch", "state": "idle", "attributes": {"friendly_name": "Porch"}},
            {"entity_id": "group.porch", "state": "on", "attributes": {"friendly_name": "Porch things", "entity_id": ["camera.porch", "light.porch"]}},
            {"entity_id": "group.doors", "state": "on", "attributes": {"friendly_name": "Doors", "entity_id": ["lock.front_door"]}},
            {"entity_id": "light.porch", "state": "on", "attributes": {"friendly_name": "Porch light"}},
            {"entity_id": "switch.strike", "state": "off", "attributes": {"friendly_name": "Strike"}},
            {"entity_id": "lock.strike", "state": "locked", "attributes": {"friendly_name": "Strike lock"}},
            {"entity_id": "script.bedtime", "state": "off", "attributes": {"friendly_name": "Bedtime"}},
            {"entity_id": "scene.movie", "state": "unknown", "attributes": {"friendly_name": "Movie <night>"}},
            {"entity_id": "automation.lights_out", "state": "on", "attributes": {"friendly_name": "Lights out"}},
        ]))
        .unwrap();
        let entry = |id: &str, device: &str| EntityEntry {
            entity_id: id.into(),
            device_id: Some(device.into()),
            ..EntityEntry::default()
        };
        let services: ServiceMap = serde_json::from_value(json!({
            "lock": {
                "lock": {"fields": {}, "target": {"entity": [{"domain": ["lock"]}]}},
                "unlock": {"fields": {}, "target": {"entity": [{"domain": ["lock"]}]}},
            },
            "alarm_control_panel": {
                "alarm_arm_away": {"fields": {}, "target": {"entity": [{"domain": ["alarm_control_panel"]}]}},
                "alarm_disarm": {"fields": {}, "target": {"entity": [{"domain": ["alarm_control_panel"]}]}},
            },
            "cover": {
                "open_cover": {"fields": {}, "target": {"entity": [{"domain": ["cover"]}]}},
                "close_cover": {"fields": {}, "target": {"entity": [{"domain": ["cover"]}]}},
            },
            "switch": {"turn_on": {"fields": {}, "target": {"entity": [{"domain": ["switch"]}]}}},
            "light": {"turn_on": {"fields": {}, "target": {"entity": [{"domain": ["light"]}]}}},
            "scene": {
                "apply": {"fields": {"entities": {"selector": {"object": {}}}}},
                "turn_on": {"fields": {}, "target": {"entity": [{"domain": ["scene"]}]}},
            },
            "script": {"bedtime": {"fields": {}}, "turn_on": {"fields": {}, "target": {"entity": [{"domain": ["script"]}]}}},
            "automation": {"trigger": {"fields": {}, "target": {"entity": [{"domain": ["automation"]}]}}},
            "conversation": {"process": {"fields": {"text": {"selector": {"text": {}}}}}},
            "remote": {
                "send_command": {"fields": {}, "target": {"entity": [{"domain": ["remote"]}]}},
                "learn_command": {"fields": {}, "target": {"entity": [{"domain": ["remote"]}]}},
                "delete_command": {"fields": {}, "target": {"entity": [{"domain": ["remote"]}]}},
            },
            "homeassistant": {"restart": {"fields": {}}},
            "shell_command": {"wipe": {"fields": {}}},
            "zwave_js": {"set_lock_usercode": {"fields": {}, "target": {"entity": [{"domain": ["lock"]}]}}},
            "media_player": {"browse_media": {"fields": {}, "target": {"entity": [{"domain": ["media_player"]}]}, "response": {"optional": false}}},
            "lookup": {"find": {"fields": {}, "target": {"entity": [{"domain": ["lookup"]}]}, "response": {"optional": false}}},
        }))
        .unwrap();
        Snapshot::build(
            HaConfig::default(),
            &services,
            &states,
            &[
                entry("switch.strike", "door"),
                entry("lock.strike", "door"),
                entry("lock.front_door", "front"),
            ],
            &[],
            vec![],
            vec![],
            vec![],
        )
    }

    fn say(item: &str, access: &Value) -> String {
        let live = home();
        let cat = build_catalogue(&live, &[], &BTreeMap::new());
        let access: Access = serde_json::from_value(access.clone()).unwrap();
        let text = sentence(
            item,
            &Context {
                access: &access,
                live: Some(&live),
                catalogue: Some(&cat),
            },
        );
        assert!(markup_ok(&text), "{text}");
        text
    }

    #[test]
    fn a_lock_is_named_with_what_the_calls_do_to_it() {
        let access = json!({"reads": ["lock.front_door"], "calls": ["lock.unlock", "lock.lock"], "sensitive": ["lock.front_door"]});
        assert_eq!(
            say("lock.front_door", &access),
            "This app can lock and unlock Front door (<code>lock.front_door</code>)."
        );
    }

    #[test]
    fn an_alarm_panel_is_armed_and_disarmed() {
        let access = json!({"reads": ["alarm_control_panel.home"], "calls": ["alarm_control_panel.alarm_arm_away", "alarm_control_panel.alarm_disarm"]});
        assert_eq!(
            say("alarm_control_panel.home", &access),
            "This app can arm and disarm the alarm panel Home alarm (<code>alarm_control_panel.home</code>)."
        );
    }

    #[test]
    fn a_risky_cover_is_named_by_its_class() {
        let access =
            json!({"reads": ["cover.garage"], "calls": ["cover.open_cover", "cover.close_cover"]});
        assert_eq!(
            say("cover.garage", &access),
            "This app can open and close the garage door Garage (<code>cover.garage</code>)."
        );
    }

    #[test]
    fn a_camera_is_seen() {
        let access = json!({"reads": ["camera.porch"]});
        assert_eq!(
            say("camera.porch", &access),
            "This app can see the camera Porch (<code>camera.porch</code>)."
        );
    }

    #[test]
    fn an_entity_linked_to_something_sensitive_names_what_it_is_linked_to() {
        let access = json!({"reads": ["switch.strike"], "calls": ["switch.turn_on"]});
        assert_eq!(
            say("switch.strike", &access),
            "This app can turn on Strike (<code>switch.strike</code>), which is linked to the lock Strike lock (<code>lock.strike</code>)."
        );
        let group = json!({"reads": ["group.porch"]});
        assert_eq!(
            say("group.porch", &group),
            "This app can see Porch things (<code>group.porch</code>), which shows the camera Porch (<code>camera.porch</code>)."
        );
        let doors = json!({"reads": ["group.doors"], "calls": ["homeassistant.turn_on"]});
        assert_eq!(
            say("group.doors", &doors),
            "This app can act on Doors (<code>group.doors</code>), which holds the lock Front door (<code>lock.front_door</code>)."
        );
    }

    #[test]
    fn a_script_scene_or_automation_the_app_did_not_make_says_so() {
        let script = json!({"calls": ["script.bedtime"]});
        assert_eq!(
            say("script.bedtime", &script),
            "This app can run the script Bedtime (<code>script.bedtime</code>), which it did not make, so it does whatever that script does."
        );
        let scene = json!({"reads": ["scene.movie"], "calls": ["scene.turn_on"]});
        assert_eq!(
            say("scene.movie", &scene),
            "This app can turn on the scene Movie night (<code>scene.movie</code>), which it did not make, so it sets whatever that scene sets."
        );
        let automation =
            json!({"reads": ["automation.lights_out"], "calls": ["automation.trigger"]});
        assert_eq!(
            say("automation.lights_out", &automation),
            "This app can trigger the automation Lights out (<code>automation.lights_out</code>), which it did not make, so it does whatever that automation does."
        );
    }

    #[test]
    fn a_read_selector_names_every_entity_it_covers() {
        assert_eq!(
            say("camera.*", &json!({"reads": ["camera.*"]})),
            "This app can see every camera."
        );
        assert_eq!(
            say(
                "lock.*",
                &json!({"reads": ["lock.*"], "calls": ["lock.lock", "lock.unlock"]})
            ),
            "This app can lock and unlock every lock."
        );
        assert_eq!(
            say(
                "cover.*",
                &json!({"reads": ["cover.*"], "calls": ["cover.open_cover"]})
            ),
            "This app can open every cover, garage doors, gates and doors included."
        );
        assert_eq!(
            say(
                "switch.*",
                &json!({"reads": ["switch.*"], "calls": ["switch.turn_on"]})
            ),
            "This app can turn on every switch, including Strike (<code>switch.strike</code>), which is linked to the lock Strike lock (<code>lock.strike</code>)."
        );
        assert_eq!(
            say(
                "script.*",
                &json!({"reads": ["script.*"], "calls": ["script.turn_on"]})
            ),
            "This app can turn on every script, including ones it did not make."
        );
    }

    #[test]
    fn every_state_with_targeted_calls_can_reach_anything() {
        assert_eq!(
            say("*", &json!({"reads": ["*"], "calls": ["light.turn_on"]})),
            "This app can read every entity in your home, and the services it calls can then act on any of them, locks included."
        );
        assert_eq!(
            say("*", &json!({"reads": ["*"]})),
            "This app can read every entity in your home."
        );
    }

    #[test]
    fn a_service_says_why_it_is_sensitive() {
        let call = |s: &str| say(s, &json!({"calls": [s]}));
        assert_eq!(
            call("homeassistant.restart"),
            "This app can run <code>homeassistant.restart</code>, which restarts Home Assistant."
        );
        assert_eq!(
            call("scene.apply"),
            "This app can run <code>scene.apply</code>, which takes no target, so it can set any device, locks included."
        );
        assert_eq!(
            call("conversation.process"),
            "This app can run <code>conversation.process</code>, which hands text to a conversation agent that can act, so words such as \"open the garage door\" become an instruction."
        );
        assert_eq!(
            call("shell_command.wipe"),
            "This app can run <code>shell_command.wipe</code>, which takes no target, so it can act on any device, locks included."
        );
        assert_eq!(
            call("remote.send_command"),
            "This app can run <code>remote.send_command</code>, which sends whatever codes a remote was taught, so it can reach any device the remote controls, a garage door opener included."
        );
        assert_eq!(
            call("remote.learn_command"),
            "This app can run <code>remote.learn_command</code>, which teaches a remote new codes and so changes what it can send."
        );
        assert_eq!(
            call("remote.delete_command"),
            "This app can run <code>remote.delete_command</code>, which deletes codes a remote holds and so changes what it can send."
        );
        assert_eq!(
            call("hassio.addon_stop"),
            "This app can run <code>hassio.addon_stop</code>, which is a Supervisor service that can manage add-ons, backups and the host."
        );
        assert_eq!(
            call("media_player.play_media"),
            "This app can run <code>media_player.play_media</code>, which plays any media on the player, a camera of this home or a file Home Assistant serves among them."
        );
        assert_eq!(
            call("camera.snapshot"),
            "This app can run <code>camera.snapshot</code>, which writes a picture to any file Home Assistant may write to, replacing what is there, and renders the file name as a template, which can read any state."
        );
        assert_eq!(
            call("notify.mobile_app_pixel"),
            "This app can run <code>notify.mobile_app_pixel</code>, which sends a notification to a phone, and a notification can show any camera of this home, open any link and run commands on the phone."
        );
        assert_eq!(
            call("zwave_js.set_lock_usercode"),
            "This app can run <code>zwave_js.set_lock_usercode</code>, which is a service of the <code>zwave_js</code> integration, which does what that integration decides with what it is given, so what it reaches cannot be checked."
        );
        assert_eq!(
            call("media_player.browse_media"),
            "This app can run <code>media_player.browse_media</code>, which lists and shows any media source the player can reach, the cameras of this home among them."
        );
        assert_eq!(
            call("lookup.find"),
            "This app can run <code>lookup.find</code>, which answers with whatever its integration puts in its response, which can hold more than the entities it is aimed at."
        );
        assert_eq!(
            call("unknown.thing"),
            "This app can run <code>unknown.thing</code>, which Home Assistant does not describe, so what it reaches cannot be checked."
        );
    }

    #[test]
    fn every_service_the_rules_always_treat_as_sensitive_has_words() {
        for name in SENSITIVE_SERVICES {
            assert!(
                SERVICE_WHY.iter().any(|(k, _)| k == name),
                "{name} has no words"
            );
        }
        for domain in SENSITIVE_SERVICE_DOMAINS {
            assert!(
                SERVICE_WHY.iter().any(|(k, _)| k == domain),
                "{domain} has no words"
            );
        }
    }

    #[test]
    fn a_host_is_fetched_from() {
        assert_eq!(
            say(
                "api.open-meteo.com",
                &json!({"internet": ["api.open-meteo.com"]})
            ),
            "This app can fetch from <code>api.open-meteo.com</code>."
        );
        // A host that also reads as an entity id is a host when the manifest lists it so.
        assert_eq!(
            say("example.com", &json!({"internet": ["example.com"]})),
            "This app can fetch from <code>example.com</code>."
        );
    }

    #[test]
    fn what_only_an_owned_configuration_needs_is_named() {
        let one = json!({"owns": ["automation.ab_x_a"]});
        assert_eq!(
            say("trigger:conversation", &one),
            "This app's own automation can start when someone says or types a sentence to Assist."
        );
        assert_eq!(
            say("trigger:event:call_service", &one),
            "This app's own automation can start on any service call in Home Assistant, and sees what each call carries."
        );
        assert_eq!(
            say("trigger:webhook", &one),
            "This app's own automation uses the <code>webhook</code> trigger, which the add-on cannot check, so it can see every entity."
        );
        let both = json!({"owns": ["automation.ab_x_a", "script.ab_x_s"]});
        assert_eq!(
            say("event:doorbell_<rang>", &both),
            "One of this app's own automations or scripts can fire the event <code>doorbell_rang</code>, and anything that listens for it may act on it."
        );
        assert_eq!(
            say("device:front", &both),
            "One of this app's own automations or scripts can run a device action on the device of Front door (<code>lock.front_door</code>)."
        );
        let script = json!({"owns": ["script.ab_x_s"]});
        assert_eq!(
            say("step:computed-service", &script),
            "This app's own script has a step whose service a template picks when it runs, so it can call any service."
        );
        assert_eq!(
            say("step:computed-target", &script),
            "This app's own script has a step whose target a template picks when it runs, so it can act on any device, locks included."
        );
        assert_eq!(
            say("step:parallel", &script),
            "This app's own script has a <code>parallel</code> step the add-on does not know, so what it does cannot be checked."
        );
    }

    #[test]
    fn without_the_home_the_ids_stand_alone() {
        let access: Access = serde_json::from_value(
            json!({"reads": ["lock.front_door"], "calls": ["lock.unlock", "scene.apply"]}),
        )
        .unwrap();
        let cx = Context {
            access: &access,
            live: None,
            catalogue: None,
        };
        let got = asks(&["lock.front_door".into(), "scene.apply".into()], &cx);
        assert_eq!(got[0].item, "lock.front_door");
        assert_eq!(
            got[0].sentence,
            "This app can unlock <code>lock.front_door</code>."
        );
        // Without the home the builder cannot tell a missing description from a lost link.
        assert_eq!(
            got[1].sentence,
            "This app can run <code>scene.apply</code>."
        );
    }
}
