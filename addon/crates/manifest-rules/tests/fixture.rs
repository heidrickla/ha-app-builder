//! Writes and checks `tests/fixtures/manifest_rules.json`, the decisions the integration's
//! Python port must reproduce. Each case's expected output is written here by hand and
//! asserted against the library; the committed file must equal what these cases render.
//! Run with `UPDATE_FIXTURES=1` to rewrite it after a deliberate change.
#![allow(clippy::disallowed_methods)]

use manifest_rules::{
    Access, BOUNDED_RESPONSE_SERVICES, CallPlan, Catalogue, DATA_REACH_SERVICES, Devices,
    GENERIC_TARGET_SERVICES, Grant, MAX_EXPANDED, MOBILE_APP, NO_TARGET_ALLOWED, OWNABLE,
    OWNED_TRIGGER_PLATFORMS, PROXY_DOMAINS, RESOLVING_SELECTORS, RISKY_COVER_CLASSES,
    SENSITIVE_DOMAINS, SENSITIVE_READS, SENSITIVE_SERVICE_DOMAINS, SENSITIVE_SERVICES, Sel,
    Service, TARGET_KEYS, access_errors_needing, acts_indirectly, call_plan, call_refusal,
    catalogue_spec, covered, covered_runtime, domain_of, entity_id_arg, entity_needs_grant,
    expand_members, grant_errors, has_grant, is_host, is_slug, markup_ok, no_target_allowed,
    owned_prefix, owns_errors, parse_entity, parse_sel, prefix_conflict, read_matches,
    required_sensitive, requires_errors, resolving, service_fields, service_needs_grant,
    service_reasons, target_fits, target_ids, target_ok,
    {CORE_SERVICE_DOMAINS, HELPER_DOMAINS, OTHER_ENTITY_DOMAINS},
};
use serde_json::{Value, json};
use std::path::PathBuf;

type Runner = Box<dyn Fn(&Catalogue, &Value) -> Value>;
type Cases = Vec<(Value, Value)>;

fn catalogue_json() -> Value {
    json!({
        "ha_version": "2026.9.2",
        "platforms": ["alarm_control_panel", "automation", "camera", "climate", "cover", "light", "lock", "media_player", "remote", "scene", "script", "sensor", "switch", "tts", "update"],
        "device_classes": {
            "cover": ["blind", "door", "garage", "gate"],
            "sensor": ["battery", "temperature"]
        },
        "services": {
            "alarm_control_panel.alarm_disarm": {"fields": ["code"], "selectors": {"code": "text"}, "target": ["alarm_control_panel"]},
            "automation.turn_on": {"fields": [], "target": ["automation"]},
            "backup.create": {"fields": []},
            "camera.turn_on": {"fields": [], "target": ["camera"]},
            "climate.set_temperature": {"fields": ["temperature"], "selectors": {"temperature": "number"}, "target": ["climate"]},
            "conversation.process": {"fields": ["language", "text"], "selectors": {"language": "language", "text": "text"}},
            "cover.open_cover": {"fields": [], "target": ["cover"]},
            "demo.aim": {"fields": ["count", "device", "level", "room", "scope", "tag"], "selectors": {"count": "number", "device": "device", "level": "floor", "room": "area", "scope": "target", "tag": "label"}, "target": []},
            "hassio.host_reboot": {"fields": []},
            "homeassistant.restart": {"fields": []},
            "homeassistant.stop": {"fields": []},
            "homeassistant.toggle": {"fields": [], "target": []},
            "homeassistant.turn_on": {"fields": [], "target": []},
            "homeassistant.update_entity": {"fields": ["entity_id"], "selectors": {"entity_id": "entity"}},
            "light.turn_off": {"fields": ["transition"], "selectors": {"transition": "number"}, "target": ["light"]},
            "light.turn_on": {"fields": ["brightness_pct", "color_name", "transition", "xy_color"], "selectors": {"brightness_pct": "number", "color_name": "select", "transition": "number", "xy_color": "object"}, "target": ["light"]},
            "lock.lock": {"fields": ["code"], "selectors": {"code": "text"}, "target": ["lock"]},
            "lookup.find": {"fields": ["query"], "selectors": {"query": "text"}, "target": ["lookup"], "response": {"optional": false}},
            "media_player.browse_media": {"fields": ["media_content_id", "media_content_type"], "selectors": {"media_content_id": "text", "media_content_type": "text"}, "target": ["media_player"], "response": {"optional": false}},
            "media_player.play_media": {"fields": ["media"], "selectors": {"media": "media"}, "target": ["media_player"]},
            "camera.snapshot": {"fields": ["filename"], "selectors": {"filename": "text"}, "target": ["camera"]},
            "persistent_notification.create": {"fields": ["message", "title"], "selectors": {"message": "text", "title": "text"}},
            "remote.learn_command": {"fields": ["command"], "selectors": {"command": "object"}, "target": ["remote"]},
            "remote.send_command": {"fields": ["command", "device", "num_repeats"], "selectors": {"command": "object", "device": "text", "num_repeats": "number"}, "target": ["remote"]},
            "scene.apply": {"fields": ["entities", "transition"], "selectors": {"entities": "object", "transition": "number"}},
            "scene.turn_on": {"fields": ["transition"], "selectors": {"transition": "number"}, "target": ["scene"]},
            "script.turn_on": {"fields": ["variables"], "selectors": {"variables": "object"}, "target": ["script"]},
            "switch.toggle": {"fields": [], "target": ["switch"]},
            "tts.speak": {"fields": ["media_player_entity_id", "message", "options"], "selectors": {"media_player_entity_id": "entity", "message": "text", "options": "object"}, "target": ["tts"]},
            "update.install": {"fields": ["backup"], "selectors": {"backup": "boolean"}, "target": ["update"]},
            "weather.get_forecasts": {"fields": ["type"], "selectors": {"type": "select"}, "target": ["weather"], "response": {"optional": false}},
            "zwave_js.set_lock_usercode": {"fields": ["code_slot", "usercode"], "selectors": {"code_slot": "number", "usercode": "text"}, "target": ["lock"]}
        }
    })
}

fn sel_json(s: Option<&Sel<'_>>) -> Value {
    match s {
        None => Value::Null,
        Some(Sel::All) => json!({"kind": "all"}),
        Some(Sel::Domain(d, c)) => json!({"kind": "domain", "domain": d, "class": c}),
        Some(Sel::Entity(d, o)) => json!({"kind": "entity", "domain": d, "object": o}),
    }
}

fn access_of(v: &Value) -> Access {
    serde_json::from_value(v.clone()).expect("access parses")
}

fn str_of(v: &Value) -> &str {
    v.as_str().expect("string input")
}

fn strings(v: &Value) -> Vec<String> {
    serde_json::from_value(v.clone()).expect("string list")
}

/// The live classes an input names in `classes` (entity id to device class), if any.
fn class_lookup(v: &Value) -> impl Fn(&str) -> Option<String> + use<> {
    let map: std::collections::BTreeMap<String, String> = v
        .get("classes")
        .map(|c| serde_json::from_value(c.clone()).expect("classes"))
        .unwrap_or_default();
    move |id| map.get(id).cloned()
}

/// The members an input names in `members` (entity id to the entities it lists), if any.
fn member_lookup(v: &Value) -> impl Fn(&str) -> Vec<String> + use<> {
    let map: std::collections::BTreeMap<String, Vec<String>> = v
        .get("members")
        .map(|c| serde_json::from_value(c.clone()).expect("members"))
        .unwrap_or_default();
    move |id| map.get(id).cloned().unwrap_or_default()
}

/// Runs `f` with the devices an input names in `siblings` (entity id to the entities on its
/// device); the entities of a domain are the ids that map holds.
fn with_devices<T>(v: &Value, f: impl FnOnce(Devices<'_>) -> T) -> T {
    let map: std::collections::BTreeMap<String, Vec<String>> = v
        .get("siblings")
        .map(|c| serde_json::from_value(c.clone()).expect("siblings"))
        .unwrap_or_default();
    let siblings = |id: &str| map.get(id).cloned().unwrap_or_default();
    let entities = |domain: &str| {
        map.keys()
            .filter(|k| domain_of(k) == domain)
            .cloned()
            .collect::<Vec<_>>()
    };
    f(Devices {
        siblings: &siblings,
        entities: &entities,
    })
}

/// The items an input names in `granted`, if any.
fn grant_lookup(v: &Value) -> impl Fn(&str) -> bool + use<> {
    let set: std::collections::BTreeSet<String> = v
        .get("granted")
        .map(|c| serde_json::from_value(c.clone()).expect("granted"))
        .unwrap_or_default();
    move |item| set.contains(item)
}

/// The description an input gives for its service: `description` when present (null means the
/// service has no description), else the catalogue's, else none.
fn description_of(cat: &Catalogue, i: &Value) -> Option<Value> {
    match i.get("description") {
        Some(Value::Null) => None,
        Some(d) => Some(d.clone()),
        None => cat
            .services
            .get(str_of(&i["service"]))
            .map(Service::description),
    }
}

fn ok_or_error<T: serde::Serialize>(r: Result<T, String>) -> Value {
    match r {
        Ok(v) => json!({"ok": v}),
        Err(e) => json!({"error": e}),
    }
}

fn plan_json(p: &CallPlan) -> Value {
    json!({
        "targets": p.targets,
        "sensitive": p.sensitive,
        "expects_entities": p.expects_entities,
    })
}

fn plan_of(v: &Value) -> CallPlan {
    CallPlan {
        targets: serde_json::from_value(v["targets"].clone()).expect("targets"),
        sensitive: strings(&v["sensitive"]),
        expects_entities: v["expects_entities"].as_bool().expect("expects_entities"),
    }
}

fn set_of(v: &Value) -> std::collections::BTreeSet<String> {
    strings(v).into_iter().collect()
}

/// The generic shape: an input is a bare string, or an object of named arguments.
fn runners() -> Vec<(&'static str, Runner)> {
    let r = |name, f: Runner| (name, f);
    vec![
        r("is_slug", Box::new(|_, i| json!(is_slug(str_of(i))))),
        r(
            "parse_sel",
            Box::new(|_, i| sel_json(parse_sel(str_of(i)).as_ref())),
        ),
        r(
            "parse_entity",
            Box::new(|_, i| json!(parse_entity(str_of(i)).map(|(d, o)| [d, o]))),
        ),
        r("is_host", Box::new(|_, i| json!(is_host(str_of(i))))),
        r("markup_ok", Box::new(|_, i| json!(markup_ok(str_of(i))))),
        r("domain_of", Box::new(|_, i| json!(domain_of(str_of(i))))),
        r(
            "service_fields",
            Box::new(|c, i| json!(service_fields(c, str_of(i)))),
        ),
        r(
            "covered",
            Box::new(|_, i| json!(covered(&access_of(&i["access"]), str_of(&i["entity"])))),
        ),
        r(
            "target_ok",
            Box::new(|c, i| {
                match target_ok(
                    c,
                    &access_of(&i["access"]),
                    str_of(&i["call"]),
                    str_of(&i["target"]),
                ) {
                    Ok(()) => json!({"ok": true}),
                    Err(e) => json!({"ok": false, "error": e}),
                }
            }),
        ),
        r(
            "target_fits",
            Box::new(
                |c, i| match target_fits(c, str_of(&i["call"]), str_of(&i["target"])) {
                    Ok(()) => json!({"ok": true}),
                    Err(e) => json!({"ok": false, "error": e}),
                },
            ),
        ),
        r(
            "required_sensitive",
            Box::new(|c, i| match i.get("access") {
                Some(a) => with_devices(i, |d| {
                    json!(required_sensitive(
                        c,
                        &access_of(a),
                        &class_lookup(i),
                        &member_lookup(i),
                        d
                    ))
                }),
                None => json!(required_sensitive(
                    c,
                    &access_of(i),
                    &manifest_rules::no_class,
                    &manifest_rules::no_members,
                    Devices::NONE
                )),
            }),
        ),
        r(
            "access_errors",
            Box::new(|c, i| {
                with_devices(i, |d| {
                    json!(access_errors_needing(
                        c,
                        &access_of(&i["access"]),
                        &strings(&i["requires"]),
                        &class_lookup(i),
                        &member_lookup(i),
                        d,
                        &i.get("needed_elsewhere").map(strings).unwrap_or_default()
                    ))
                })
            }),
        ),
        r(
            "grant_errors",
            Box::new(|_, i| {
                let grant: Option<Grant> =
                    serde_json::from_value(i["grant"].clone()).expect("grant");
                json!(grant_errors(&access_of(&i["access"]), grant.as_ref()))
            }),
        ),
        r(
            "requires_errors",
            Box::new(|c, i| json!(requires_errors(c, &strings(i)))),
        ),
        r(
            "Service.description",
            Box::new(|c, i| json!(c.services.get(str_of(i)).map(Service::description))),
        ),
        r("catalogue_spec", Box::new(|_, i| json!(catalogue_spec(i)))),
        r(
            "prefix_conflict",
            Box::new(|_, i| json!(prefix_conflict(str_of(&i["a"]), str_of(&i["b"])))),
        ),
        r(
            "owned_prefix",
            Box::new(|_, i| json!(owned_prefix(str_of(i)))),
        ),
        r(
            "owns_errors",
            Box::new(|_, i| {
                let others: std::collections::BTreeMap<String, Vec<String>> =
                    serde_json::from_value(i["others"].clone()).expect("others");
                json!(owns_errors(
                    str_of(&i["app_id"]),
                    &strings(&i["owns"]),
                    &others
                ))
            }),
        ),
        r(
            "resolving",
            Box::new(|_, i| {
                json!(resolving(i.as_str()).map(|how| {
                    RESOLVING_SELECTORS
                        .iter()
                        .find(|(_, h)| *h == how)
                        .map_or("", |(name, _)| *name)
                }))
            }),
        ),
        r(
            "target_ids",
            Box::new(|_, i| ok_or_error(target_ids(str_of(&i["key"]), &i["value"]))),
        ),
        r(
            "entity_id_arg",
            Box::new(|_, i| ok_or_error(entity_id_arg(i))),
        ),
        r(
            "no_target_allowed",
            Box::new(|_, i| json!(no_target_allowed(str_of(i)))),
        ),
        r(
            "service_reasons",
            Box::new(|c, i| {
                json!(service_reasons(
                    str_of(&i["service"]),
                    description_of(c, i).as_ref()
                ))
            }),
        ),
        r(
            "acts_indirectly",
            Box::new(|c, i| {
                json!(acts_indirectly(
                    str_of(&i["service"]),
                    description_of(c, i).as_ref(),
                    str_of(&i["entity"]),
                    &|s| c.services.contains_key(s)
                ))
            }),
        ),
        r(
            "call_plan",
            Box::new(|c, i| {
                let data = i["data"].as_object().expect("data object").clone();
                ok_or_error(
                    call_plan(str_of(&i["service"]), description_of(c, i).as_ref(), &data)
                        .map(|p| plan_json(&p)),
                )
            }),
        ),
        r(
            "expand_members",
            Box::new(|_, i| {
                ok_or_error(
                    expand_members(&set_of(&i["ids"]), &member_lookup(i))
                        .map(|s| s.into_iter().collect::<Vec<_>>()),
                )
            }),
        ),
        r(
            "read_matches",
            Box::new(|_, i| {
                json!(read_matches(
                    str_of(&i["read"]),
                    str_of(&i["entity"]),
                    &class_lookup(i)
                ))
            }),
        ),
        r(
            "covered_runtime",
            Box::new(|_, i| {
                json!(covered_runtime(
                    &access_of(&i["access"]),
                    str_of(&i["entity"]),
                    &class_lookup(i),
                    &grant_lookup(i),
                    i["camera_needs_grant"]
                        .as_bool()
                        .expect("camera_needs_grant"),
                ))
            }),
        ),
        r(
            "entity_needs_grant",
            Box::new(|_, i| {
                with_devices(i, |d| {
                    json!(entity_needs_grant(
                        &access_of(&i["access"]),
                        str_of(&i["entity"]),
                        &class_lookup(i),
                        d
                    ))
                })
            }),
        ),
        r(
            "has_grant",
            Box::new(|_, i| {
                json!(has_grant(
                    &access_of(&i["access"]),
                    str_of(&i["entity"]),
                    &class_lookup(i),
                    &grant_lookup(i)
                ))
            }),
        ),
        r(
            "call_refusal",
            Box::new(|_, i| {
                match with_devices(i, |d| {
                    call_refusal(
                        &access_of(&i["access"]),
                        str_of(&i["service"]),
                        &plan_of(&i["plan"]),
                        &set_of(&i["reached"]),
                        &class_lookup(i),
                        d,
                        &grant_lookup(i),
                    )
                }) {
                    None => Value::Null,
                    Some(r) => json!({"code": r.code, "message": r.message}),
                }
            }),
        ),
        r(
            "service_needs_grant",
            Box::new(|c, i| json!(service_needs_grant(c, str_of(i)))),
        ),
        r(
            "Catalogue.is_entity_domain",
            Box::new(|c, i| json!(c.is_entity_domain(str_of(i)))),
        ),
        r(
            "Catalogue.is_core_domain",
            Box::new(|c, i| json!(c.is_core_domain(str_of(i)))),
        ),
    ]
}

fn cases() -> Vec<(&'static str, Cases)> {
    let acc = |v: Value| v;
    let mut all: Vec<(&'static str, Cases)> = Vec::new();

    all.push((
        "is_slug",
        vec![
            (json!(""), json!(false)),
            (json!("kitchen"), json!(true)),
            (json!("a_1"), json!(true)),
            (json!("Kitchen"), json!(false)),
            (json!("a-b"), json!(false)),
            (json!("a b"), json!(false)),
            (json!("a.b"), json!(false)),
        ],
    ));
    all.push((
        "parse_sel",
        vec![
            (json!("*"), json!({"kind": "all"})),
            (
                json!("light.*"),
                json!({"kind": "domain", "domain": "light", "class": null}),
            ),
            (
                json!("sensor.*[battery]"),
                json!({"kind": "domain", "domain": "sensor", "class": "battery"}),
            ),
            (
                json!("light.kitchen"),
                json!({"kind": "entity", "domain": "light", "object": "kitchen"}),
            ),
            (json!(""), json!(null)),
            (json!("light"), json!(null)),
            (json!("**"), json!(null)),
            (json!(".kitchen"), json!(null)),
            (json!("Light.kitchen"), json!(null)),
            (json!("light."), json!(null)),
            (json!("light.Kitchen"), json!(null)),
            (json!("light.kit.chen"), json!(null)),
            (json!("light.*[]"), json!(null)),
            (json!("light.*[Bad]"), json!(null)),
            (json!("light.*[battery"), json!(null)),
            (json!("*.kitchen"), json!(null)),
        ],
    ));
    all.push((
        "parse_entity",
        vec![
            (json!("light.kitchen"), json!(["light", "kitchen"])),
            (json!("light.*"), json!(null)),
            (json!("sensor.*[battery]"), json!(null)),
            (json!("*"), json!(null)),
            (json!("kitchen"), json!(null)),
        ],
    ));
    all.push((
        "is_host",
        vec![
            (json!("api.example.com"), json!(true)),
            (json!("example.com"), json!(true)),
            (json!("a.b"), json!(true)),
            (json!("1.example.com"), json!(true)),
            (json!("10.0.0.1.example.com"), json!(true)),
            (json!("my-site.example.com"), json!(true)),
            (json!(""), json!(false)),
            (json!("localhost"), json!(false)),
            (json!("a..b.com"), json!(false)),
            (json!(".example.com"), json!(false)),
            (json!("example.com."), json!(false)),
            (json!("-a.example.com"), json!(false)),
            (json!("a-.example.com"), json!(false)),
            (json!("Example.com"), json!(false)),
            (json!("ex ample.com"), json!(false)),
            (json!("example_site.com"), json!(false)),
            (json!("https://example.com"), json!(false)),
            (json!("example.com:8080"), json!(false)),
            (json!("example.com/path"), json!(false)),
            (json!("1.2.3.4"), json!(false)),
            (json!("192.168.0.1"), json!(false)),
            (json!("0.0.0.0"), json!(false)),
            (json!("127.1"), json!(false)),
            (json!("a.b.123"), json!(false)),
            (json!("::1"), json!(false)),
            (json!("2001:db8::1"), json!(false)),
            (json!("[::1]"), json!(false)),
            (json!("::ffff:192.0.2.1"), json!(false)),
        ],
    ));
    all.push((
        "markup_ok",
        vec![
            (json!("plain text"), json!(true)),
            (json!("<code>light.kitchen</code> is read"), json!(true)),
            (json!("<b>bold</b>"), json!(false)),
            (json!("<code>x</code><i>y</i>"), json!(false)),
            (json!("a < b"), json!(false)),
            (json!("a > b"), json!(false)),
        ],
    ));
    all.push((
        "domain_of",
        vec![
            (json!("light.turn_on"), json!("light")),
            (json!("light"), json!("light")),
            (json!(""), json!("")),
            (json!("a.b.c"), json!("a")),
        ],
    ));
    all.push((
        "service_fields",
        vec![
            (
                json!("light.turn_on"),
                json!(["brightness_pct", "color_name", "transition", "xy_color"]),
            ),
            (json!("alarm_control_panel.alarm_disarm"), json!(["code"])),
            (json!("backup.create"), json!([])),
            (
                json!("notify.mobile_app_pixel"),
                json!(["data", "message", "title"]),
            ),
            (
                json!("notify.mobile_app_"),
                json!(["data", "message", "title"]),
            ),
            (json!("nope.nothing"), json!(null)),
            (json!(""), json!(null)),
        ],
    ));

    let reads = |r: Value| acc(json!({"reads": r}));
    all.push(("covered", vec![
        (json!({"access": {"owns": ["automation.ab_x_done"]}, "entity": "automation.ab_x_done"}), json!(true)),
        (json!({"access": reads(json!(["*"])), "entity": "light.kitchen"}), json!(true)),
        (json!({"access": reads(json!(["light.*"])), "entity": "light.kitchen"}), json!(true)),
        (json!({"access": reads(json!(["light.*"])), "entity": "switch.fan"}), json!(false)),
        (json!({"access": reads(json!(["sensor.*[battery]"])), "entity": "sensor.anything"}), json!(true)),
        (json!({"access": reads(json!(["sensor.*[battery]"])), "entity": "light.kitchen"}), json!(false)),
        (json!({"access": reads(json!(["light.kitchen"])), "entity": "light.kitchen"}), json!(true)),
        (json!({"access": reads(json!(["light.kitchen"])), "entity": "light.porch"}), json!(false)),
        (json!({"access": {"owns": ["automation.ab_x_done"]}, "entity": "automation.ab_x_other"}), json!(false)),
        (json!({"access": reads(json!(["*"])), "entity": "light.*"}), json!(false)),
        (json!({"access": reads(json!(["*"])), "entity": "kitchen"}), json!(false)),
        (json!({"access": reads(json!(["Bad.read", "light"])), "entity": "light.kitchen"}), json!(false)),
        (json!({"access": {}, "entity": "light.kitchen"}), json!(false)),
    ]));

    let tgt = |access: Value, call: &str, target: &str| json!({"access": access, "call": call, "target": target});
    let ok = json!({"ok": true});
    all.push(("target_ok", vec![
        (tgt(reads(json!(["light.*"])), "light.turn_off", "light.kitchen"), ok.clone()),
        (tgt(reads(json!(["light.*"])), "light.turn_off", "light.*"), json!({"ok": false, "error": "target `light.*` is not an entity id"})),
        (tgt(reads(json!(["light.*"])), "light.turn_off", "kitchen"), json!({"ok": false, "error": "target `kitchen` is not an entity id"})),
        (tgt(reads(json!(["light.porch"])), "light.turn_off", "light.kitchen"), json!({"ok": false, "error": "target `light.kitchen` is neither read nor owned"})),
        (tgt(reads(json!(["*"])), "light.turn_off", "switch.fan"), json!({"ok": false, "error": "`light.turn_off` targets light entities, not `switch.fan`"})),
        (tgt(reads(json!(["*"])), "zwave_js.set_lock_usercode", "light.kitchen"), json!({"ok": false, "error": "`zwave_js.set_lock_usercode` targets lock entities, not `light.kitchen`"})),
        (tgt(reads(json!(["*"])), "homeassistant.turn_on", "light.kitchen"), ok.clone()),
        (tgt(reads(json!(["*"])), "persistent_notification.create", "light.kitchen"), json!({"ok": false, "error": "`persistent_notification.create` takes no target"})),
        (tgt(acc(json!({"owns": ["script.ab_x_run"]})), "light.turn_on", "script.ab_x_run"), json!({"ok": false, "error": "`light.turn_on` targets light entities, not `script.ab_x_run`"})),
        (tgt(reads(json!(["*"])), "notify.mobile_app_pixel", "light.kitchen"), ok.clone()),
        (tgt(reads(json!(["*"])), "unknown.service", "light.kitchen"), ok),
    ]));

    let fit = |call: &str, target: &str| json!({"call": call, "target": target});
    all.push(("target_fits", vec![
        (fit("light.turn_off", "light.kitchen"), json!({"ok": true})),
        (fit("light.turn_off", "light.*"), json!({"ok": false, "error": "target `light.*` is not an entity id"})),
        (fit("light.turn_off", "switch.fan"), json!({"ok": false, "error": "`light.turn_off` targets light entities, not `switch.fan`"})),
        (fit("homeassistant.turn_on", "switch.fan"), json!({"ok": true})),
        (fit("persistent_notification.create", "light.kitchen"), json!({"ok": false, "error": "`persistent_notification.create` takes no target"})),
        (fit("notify.mobile_app_pixel", "light.kitchen"), json!({"ok": true})),
        (fit("unknown.service", "light.kitchen"), json!({"ok": true})),
    ]));

    let sens = |a: Value, want: Value| (a, want);
    let mem = |access: Value, members: Value, want: Value| {
        (json!({"access": access, "members": members}), want)
    };
    let live = |reads: Value, classes: Value, want: Value| {
        (
            json!({"access": {"reads": reads, "calls": ["cover.open_cover"]}, "classes": classes}),
            want,
        )
    };
    all.push(("required_sensitive", vec![
        (json!({"access": {"reads": ["switch.door"], "calls": ["switch.toggle"]}, "siblings": {"switch.door": ["lock.door"], "lock.door": ["switch.door"], "switch.lamp": ["sensor.x"]}}), json!(["switch.door"])),
        (json!({"access": {"reads": ["switch.*"], "calls": ["switch.toggle"]}, "siblings": {"switch.door": ["lock.door"], "lock.door": ["switch.door"], "switch.lamp": ["sensor.x"]}}), json!(["switch.*"])),
        (json!({"access": {"reads": ["switch.*"], "calls": ["switch.toggle"]}, "siblings": {"switch.lamp": ["sensor.x"]}}), json!([])),
        (json!({"access": {"reads": ["switch.*"], "calls": ["light.turn_off"]}, "siblings": {"switch.door": ["lock.door"], "lock.door": ["switch.door"], "switch.lamp": ["sensor.x"]}}), json!([])),
        (json!({"access": {"reads": ["switch.g"], "calls": ["switch.toggle"]}, "siblings": {"switch.g": ["cover.g"]}, "classes": {"cover.g": "garage"}}), json!(["switch.g"])),
        (json!({"access": {"reads": ["switch.g"], "calls": ["switch.toggle"]}, "siblings": {"switch.g": ["cover.g"]}, "classes": {"cover.g": "blind"}}), json!([])),
        sens(json!({}), json!([])),
        sens(json!({"reads": ["*"], "calls": ["light.turn_off"]}), json!(["*"])),
        sens(json!({"reads": ["*"], "calls": ["homeassistant.turn_on"]}), json!(["*"])),
        sens(json!({"reads": ["*"], "calls": ["homeassistant.update_entity", "persistent_notification.create"]}), json!(["persistent_notification.create"])),
        sens(json!({"reads": ["*"]}), json!([])),
        sens(json!({"reads": ["camera.porch"]}), json!(["camera.porch"])),
        sens(json!({"reads": ["camera.*"]}), json!(["camera.*"])),
        sens(json!({"reads": ["camera.*[x]"], "calls": ["light.turn_on"]}), json!(["camera.*[x]"])),
        sens(json!({"reads": ["lock.front", "light.kitchen"], "calls": ["lock.lock"]}), json!(["lock.front"])),
        sens(json!({"reads": ["lock.front"], "calls": ["light.turn_on"]}), json!([])),
        sens(json!({"reads": ["lock.*"], "calls": ["zwave_js.set_lock_usercode"]}), json!(["lock.*", "zwave_js.set_lock_usercode"])),
        sens(json!({"reads": ["media_player.*"], "calls": ["media_player.play_media"]}), json!(["media_player.play_media"])),
        sens(json!({"reads": ["camera.porch"], "calls": ["camera.snapshot"]}), json!(["camera.porch", "camera.snapshot"])),
        sens(json!({"reads": ["alarm_control_panel.home"], "calls": ["alarm_control_panel.alarm_disarm"]}), json!(["alarm_control_panel.home"])),
        sens(json!({"reads": ["alarm_control_panel.home"]}), json!([])),
        sens(json!({"reads": ["cover.*"], "calls": ["cover.open_cover"]}), json!(["cover.*"])),
        sens(json!({"reads": ["cover.*[garage]"], "calls": ["cover.open_cover"]}), json!(["cover.*[garage]"])),
        sens(json!({"reads": ["cover.*[gate]"], "calls": ["cover.open_cover"]}), json!(["cover.*[gate]"])),
        sens(json!({"reads": ["cover.*[door]"], "calls": ["cover.open_cover"]}), json!(["cover.*[door]"])),
        sens(json!({"reads": ["cover.*[blind]"], "calls": ["cover.open_cover"]}), json!([])),
        sens(json!({"reads": ["cover.*[garage]"]}), json!([])),
        sens(json!({"reads": ["cover.garage_door"], "calls": ["cover.open_cover"]}), json!(["cover.garage_door"])),
        sens(json!({"reads": ["cover.main_gate"], "calls": ["cover.open_cover"]}), json!(["cover.main_gate"])),
        sens(json!({"reads": ["cover.blinds"], "calls": ["cover.open_cover"]}), json!([])),
        sens(json!({"calls": ["update.install"]}), json!(["update.install"])),
        sens(json!({"calls": ["homeassistant.restart", "homeassistant.stop"]}), json!(["homeassistant.restart", "homeassistant.stop"])),
        sens(json!({"calls": ["homeassistant.turn_on"]}), json!([])),
        sens(json!({"calls": ["hassio.host_reboot", "backup.create"]}), json!(["backup.create", "hassio.host_reboot"])),
        sens(json!({"calls": ["unknown.service"]}), json!([])),
        live(json!(["cover.main_door"]), json!({"cover.main_door": "door"}), json!(["cover.main_door"])),
        live(json!(["cover.side"]), json!({"cover.side": "garage"}), json!(["cover.side"])),
        live(json!(["cover.side"]), json!({"cover.side": "gate"}), json!(["cover.side"])),
        live(json!(["cover.side"]), json!({"cover.side": "blind"}), json!([])),
        live(json!(["cover.garage_door"]), json!({"cover.garage_door": "blind"}), json!([])),
        live(json!(["cover.main_gate"]), json!({"cover.main_gate": "shutter"}), json!([])),
        live(json!(["cover.garage_door"]), json!({"cover.other": "door"}), json!(["cover.garage_door"])),
        live(json!(["cover.side"]), json!({}), json!([])),
        live(json!(["cover.*"]), json!({"cover.side": "blind"}), json!(["cover.*"])),
        sens(json!({"calls": ["scene.apply"]}), json!(["scene.apply"])),
        sens(json!({"calls": ["conversation.process"]}), json!(["conversation.process"])),
        sens(json!({"calls": ["persistent_notification.create"]}), json!(["persistent_notification.create"])),
        sens(json!({"calls": ["homeassistant.update_entity"]}), json!([])),
        sens(json!({"calls": ["notify.mobile_app_pixel"]}), json!(["notify.mobile_app_pixel"])),
        sens(json!({"calls": ["light.turn_on"]}), json!([])),
        sens(json!({"reads": ["script.*"], "calls": ["script.turn_on"]}), json!(["script.*"])),
        sens(json!({"reads": ["script.bedtime"], "calls": ["script.turn_on"]}), json!(["script.bedtime"])),
        sens(json!({"reads": ["automation.*"], "calls": ["automation.turn_on"]}), json!(["automation.*"])),
        sens(json!({"reads": ["scene.*"], "calls": ["scene.turn_on"]}), json!(["scene.*"])),
        sens(json!({"reads": ["script.*"], "calls": ["light.turn_on"]}), json!([])),
        sens(json!({"reads": ["script.*"], "calls": ["homeassistant.turn_on"]}), json!(["script.*"])),
        sens(json!({"reads": ["lock.front"], "calls": ["homeassistant.toggle"]}), json!(["lock.front"])),
        sens(json!({"reads": ["cover.blinds"], "calls": ["homeassistant.toggle"]}), json!([])),
        sens(json!({"owns": ["script.ab_x_run"], "calls": ["script.turn_on"]}), json!([])),
        mem(json!({"reads": ["cover.all_doors"], "calls": ["cover.open_cover"]}), json!({"cover.all_doors": ["cover.garage_door"]}), json!(["cover.all_doors"])),
        mem(json!({"reads": ["cover.all_doors"], "calls": ["cover.open_cover"]}), json!({}), json!([])),
        mem(json!({"reads": ["group.house"], "calls": ["homeassistant.toggle"]}), json!({"group.house": ["group.floor"], "group.floor": ["lock.front"]}), json!(["group.house"])),
        mem(json!({"reads": ["cover.all_blinds"], "calls": ["cover.open_cover"]}), json!({"cover.all_blinds": ["cover.blind_a"]}), json!([])),
        mem(json!({"reads": ["group.x"], "calls": ["light.turn_on"]}), json!({"group.x": ["lock.front"]}), json!([])),
        mem(json!({"reads": ["group.x"], "calls": ["light.turn_on"]}), json!({"group.x": ["script.bedtime"]}), json!([])),
        mem(json!({"reads": ["group.*"], "calls": ["homeassistant.toggle"]}), json!({"group.a": ["lock.front"]}), json!([])),
        mem(json!({"reads": ["group.x"], "calls": ["homeassistant.toggle"]}), json!({"group.x": ["group.x"]}), json!([])),
        (json!({"access": {"reads": ["cover.all"], "calls": ["cover.open_cover"]}, "classes": {"cover.side": "door"}, "members": {"cover.all": ["cover.side"]}}), json!(["cover.all"])),
    ]));

    let ae = |access: Value, requires: Value| json!({"access": access, "requires": requires});
    let ae_live = |access: Value, classes: Value| json!({"access": access, "requires": [], "classes": classes});
    let clean = json!({"reads": ["light.*"], "calls": ["light.turn_off"]});
    all.push(("access_errors", vec![
        (json!({"access": {"reads": ["switch.*"], "calls": ["switch.toggle"], "sensitive": ["switch.door"]}, "requires": [], "siblings": {"switch.door": ["lock.door"], "lock.door": ["switch.door"], "switch.lamp": ["sensor.x"]}}), json!([])),
        (json!({"access": {"reads": ["switch.*"], "calls": ["switch.toggle"]}, "requires": [], "siblings": {"switch.door": ["lock.door"], "lock.door": ["switch.door"], "switch.lamp": ["sensor.x"]}}), json!(["`switch.*` is sensitive: list it in access.sensitive"])),
        (json!({"access": {"reads": ["switch.*"], "calls": ["switch.toggle"], "sensitive": ["switch.lamp"]}, "requires": [], "siblings": {"switch.door": ["lock.door"], "lock.door": ["switch.door"], "switch.lamp": ["sensor.x"]}}), json!(["`switch.*` is sensitive: list it in access.sensitive","`switch.lamp` is in access.sensitive but nothing here makes it sensitive"])),
        (json!({"access": {"reads": ["switch.*"], "calls": ["switch.toggle"], "sensitive": ["switch.*"]}, "requires": [], "siblings": {"switch.door": ["lock.door"], "lock.door": ["switch.door"], "switch.lamp": ["sensor.x"]}}), json!([])),
        (ae(clean.clone(), json!([])), json!([])),
        (ae(json!({"reads": ["light.*"], "calls": ["light.turn_off"], "sensitive": ["exact:light.turn_off:00000000000000000000000000000000"]}), json!([])), json!(["`exact:light.turn_off:00000000000000000000000000000000` is in access.sensitive but nothing here makes it sensitive"])),
        (ae(json!({"reads": ["remote.*"], "calls": ["remote.learn_command"]}), json!([])), json!(["`remote.learn_command` is sensitive: list it in access.sensitive"])),
        (ae(json!({"reads": ["remote.*"], "calls": ["remote.learn_command"], "sensitive": ["remote.learn_command"]}), json!([])), json!([])),
        (ae(json!({"reads": ["Light.x"]}), json!([])), json!(["read `Light.x` is not `*`, `domain.*`, `domain.*[class]` or an entity id"])),
        (ae(json!({"reads": ["*"], "calls": ["light.turn_off"]}), json!([])), json!(["`*` is sensitive: list it in access.sensitive"])),
        (ae(json!({"reads": ["*"], "calls": ["light.turn_off"], "sensitive": ["*"]}), json!([])), json!([])),
        (ae(json!({"reads": ["*"], "calls": ["homeassistant.update_entity"], "sensitive": ["*"]}), json!([])), json!(["`*` is in access.sensitive but nothing here makes it sensitive"])),
        (json!({"access": {"reads": ["*"], "calls": ["homeassistant.update_entity"], "sensitive": ["*"]}, "requires": [], "needed_elsewhere": ["*"]}), json!([])),
        (ae(json!({"reads": ["light.*"], "calls": ["light.turn_off"], "sensitive": ["trigger:conversation"]}), json!([])), json!(["`trigger:conversation` is in access.sensitive but nothing here makes it sensitive"])),
        (json!({"access": {"reads": ["light.*"], "calls": ["light.turn_off"], "sensitive": ["trigger:conversation"]}, "requires": [], "needed_elsewhere": ["trigger:conversation", "event:x"]}), json!([])),
        (json!({"access": {"reads": ["light.*"], "calls": ["light.turn_off"], "sensitive": ["trigger:conversation", "light.kitchen"]}, "requires": [], "needed_elsewhere": ["trigger:conversation"]}), json!(["`light.kitchen` is in access.sensitive but nothing here makes it sensitive"])),
        (ae(json!({"reads": ["*"], "calls": ["homeassistant.update_entity"]}), json!([])), json!([])),
        (ae(json!({"reads": ["*"], "calls": ["persistent_notification.create"], "sensitive": ["persistent_notification.create"]}), json!([])), json!([])),
        (ae(json!({"reads": ["toaster.*"]}), json!([])), json!(["read `toaster.*`: `toaster` is not an entity domain"])),
        (ae(json!({"reads": ["sensor.*[loud]"]}), json!([])), json!(["read `sensor.*[loud]`: `loud` is not a sensor device class"])),
        (ae(json!({"reads": ["light.*[x]"]}), json!([])), json!(["read `light.*[x]`: `x` is not a light device class"])),
        (ae(json!({"reads": ["sensor.*[battery]", "input_number.level", "person.alex"]}), json!([])), json!([])),
        (ae(json!({"reads": ["toaster.main"]}), json!([])), json!(["read `toaster.main`: `toaster` is not an entity domain"])),
        (ae(json!({"owns": ["light.porch"]}), json!([])), json!(["owns `light.porch`: an app owns automations, scripts and helpers only"])),
        (ae(json!({"owns": ["timer.*"]}), json!([])), json!(["owns `timer.*`: an app owns automations, scripts and helpers only"])),
        (ae(json!({"owns": ["automation.ab_x_a", "script.ab_x_b", "timer.ab_x_t"]}), json!([])), json!([])),
        (ae(json!({"reads": ["timer.ab_x_t"], "owns": ["timer.ab_x_t"]}), json!([])), json!(["`timer.ab_x_t` is owned, so it is not also listed as a read"])),
        (ae(json!({"calls": ["notify.mobile_app_pixel"]}), json!([])), json!(["`notify.mobile_app_pixel` is sensitive: list it in access.sensitive"])),
        (ae(json!({"calls": ["notify.mobile_app_pixel"], "sensitive": ["notify.mobile_app_pixel"]}), json!([])), json!([])),
        (ae(json!({"calls": ["notify.mobile_app_Pixel 7"]}), json!([])), json!(["call `notify.mobile_app_Pixel 7` is not a mobile app notify service", "`notify.mobile_app_Pixel 7` is sensitive: list it in access.sensitive"])),
        (ae(json!({"calls": ["lock.unlock"]}), json!([])), json!(["`lock.unlock` is not a service in Home Assistant 2026.9.2"])),
        (ae(json!({"reads": ["lock.front"], "calls": ["zwave_js.set_lock_usercode"], "sensitive": ["lock.front", "zwave_js.set_lock_usercode"]}), json!([])), json!(["`zwave_js.set_lock_usercode` comes from the `zwave_js` integration: add it to `requires`"])),
        (ae(json!({"reads": ["lock.front"], "calls": ["zwave_js.set_lock_usercode"], "sensitive": ["lock.front", "zwave_js.set_lock_usercode"]}), json!(["zwave_js"])), json!([])),
        (ae(json!({"reads": ["lock.front"], "calls": ["zwave_js.set_lock_usercode"], "sensitive": ["lock.front"]}), json!(["zwave_js"])), json!(["`zwave_js.set_lock_usercode` is sensitive: list it in access.sensitive"])),
        (ae(json!({"calls": ["light.turn_on"]}), json!([])), json!(["`light.turn_on` acts on light entities, and the app reads or owns none"])),
        (ae(json!({"reads": ["switch.fan"], "calls": ["light.turn_on"]}), json!([])), json!(["`light.turn_on` acts on light entities, and the app reads or owns none"])),
        (ae(json!({"reads": ["bad"], "calls": ["homeassistant.turn_on"]}), json!([])), json!(["read `bad` is not `*`, `domain.*`, `domain.*[class]` or an entity id", "`homeassistant.turn_on` acts on any entities, and the app reads or owns none"])),
        (ae(json!({"reads": ["light.*"], "calls": ["homeassistant.turn_on"]}), json!([])), json!([])),
        (ae(json!({"owns": ["script.ab_x_run"], "calls": ["light.turn_on"]}), json!([])), json!(["`light.turn_on` acts on light entities, and the app reads or owns none"])),
        (ae(json!({"reads": ["light.a", "light.a"], "calls": ["light.turn_on", "light.turn_on"]}), json!([])), json!(["`light.a` is listed twice", "`light.turn_on` is listed twice"])),
        (ae(json!({"reads": ["camera.a"], "sensitive": ["camera.a", "camera.a"]}), json!([])), json!([])),
        (ae(json!({"stores": [{"what": "  ", "scope": "user"}]}), json!([])), json!(["a store's `what` is 1 to 40 characters"])),
        (ae(json!({"stores": [{"what": "x".repeat(41), "scope": "shared"}]}), json!([])), json!(["a store's `what` is 1 to 40 characters"])),
        (ae(json!({"stores": [{"what": "history", "scope": "user"}]}), json!([])), json!([])),
        (ae(json!({"internet": ["api.example.com"], "sensitive": []}), json!([])), json!([])),
        (ae(json!({"internet": ["1.2.3.4"]}), json!([])), json!(["internet `1.2.3.4` is not a bare host name"])),
        (ae(json!({"internet": ["https://api.example.com"]}), json!([])), json!(["internet `https://api.example.com` is not a bare host name"])),
        (ae(json!({"reads": ["camera.porch"]}), json!([])), json!(["`camera.porch` is sensitive: list it in access.sensitive"])),
        (ae(json!({"reads": ["light.*"], "sensitive": ["light.*"]}), json!([])), json!(["`light.*` is in access.sensitive but nothing here makes it sensitive"])),
        (ae(json!({"reads": ["camera.porch"], "sensitive": ["camera.porch"]}), json!([])), json!([])),
        (ae_live(json!({"reads": ["cover.main_door"], "calls": ["cover.open_cover"], "sensitive": ["cover.main_door"]}), json!({"cover.main_door": "door"})), json!([])),
        (ae_live(json!({"reads": ["cover.main_door"], "calls": ["cover.open_cover"], "sensitive": []}), json!({"cover.main_door": "door"})), json!(["`cover.main_door` is sensitive: list it in access.sensitive"])),
        (ae_live(json!({"reads": ["cover.garage_door"], "calls": ["cover.open_cover"], "sensitive": ["cover.garage_door"]}), json!({"cover.garage_door": "blind"})), json!(["`cover.garage_door` is in access.sensitive but nothing here makes it sensitive"])),
        (ae_live(json!({"reads": ["cover.garage_door"], "calls": ["cover.open_cover"], "sensitive": ["cover.garage_door"]}), json!({})), json!([])),
        (ae(json!({"reads": ["scene.*"], "calls": ["scene.turn_on"], "sensitive": ["scene.a", "scene.b"]}), json!([])), json!([])),
        (ae(json!({"reads": ["scene.*"], "calls": ["scene.turn_on"], "sensitive": []}), json!([])), json!(["`scene.*` is sensitive: list it in access.sensitive"])),
        (ae(json!({"reads": ["scene.*"], "calls": ["scene.turn_on"], "sensitive": ["scene.*"]}), json!([])), json!([])),
        (ae(json!({"reads": ["scene.a"], "calls": ["scene.turn_on"], "sensitive": ["scene.b"]}), json!([])), json!(["`scene.a` is sensitive: list it in access.sensitive", "`scene.b` is in access.sensitive but nothing here makes it sensitive"])),
        (ae(json!({"reads": ["light.*"], "calls": ["light.turn_off"], "sensitive": ["light.kitchen"]}), json!([])), json!(["`light.kitchen` is in access.sensitive but nothing here makes it sensitive"])),
        (ae(json!({"reads": ["cover.*"], "calls": ["cover.open_cover"], "sensitive": ["cover.garage_door"]}), json!([])), json!([])),
        (ae(json!({"reads": ["cover.*"], "calls": ["cover.open_cover"], "sensitive": ["cover.kitchen_blind"]}), json!([])), json!(["`cover.*` is sensitive: list it in access.sensitive", "`cover.kitchen_blind` is in access.sensitive but nothing here makes it sensitive"])),
        (ae_live(json!({"reads": ["cover.*[garage]"], "calls": ["cover.open_cover"], "sensitive": ["cover.side"]}), json!({"cover.side": "garage"})), json!([])),
        (ae_live(json!({"reads": ["cover.*[garage]"], "calls": ["cover.open_cover"], "sensitive": ["cover.side"]}), json!({"cover.side": "blind"})), json!(["`cover.*[garage]` is sensitive: list it in access.sensitive", "`cover.side` is in access.sensitive but nothing here makes it sensitive"])),
        (ae(json!({"calls": ["persistent_notification.create"]}), json!([])), json!(["`persistent_notification.create` is sensitive: list it in access.sensitive"])),
        (ae(json!({"reads": ["light.*"], "calls": ["scene.apply"]}), json!([])), json!(["`scene.apply` is sensitive: list it in access.sensitive"])),
        (ae(json!({"reads": ["light.*"], "calls": ["scene.apply"], "sensitive": ["scene.apply"]}), json!([])), json!([])),
        (ae(json!({"reads": ["light.*"], "calls": ["light.turn_on"], "sensitive": ["light.turn_on"]}), json!([])), json!(["`light.turn_on` is in access.sensitive but nothing here makes it sensitive"])),
        (ae(json!({"reads": ["light.*"], "calls": ["light.turn_off"], "sensitive": ["light.turn_off"]}), json!([])), json!(["`light.turn_off` is in access.sensitive but nothing here makes it sensitive"])),
        (ae(json!({"reads": ["light.*"], "sensitive": ["light.turn_on"]}), json!([])), json!(["`light.turn_on` is in access.sensitive but nothing here makes it sensitive"])),
        (ae(json!({"reads": ["script.*"], "calls": ["script.turn_on"]}), json!([])), json!(["`script.*` is sensitive: list it in access.sensitive"])),
        (ae(json!({"reads": ["script.*"], "calls": ["script.turn_on"], "sensitive": ["script.*"]}), json!([])), json!([])),
        (ae(json!({"reads": ["script.*"], "calls": ["script.turn_on"], "sensitive": ["script.*", "script.turn_on"]}), json!([])), json!(["`script.turn_on` is in access.sensitive but nothing here makes it sensitive"])),
        (ae(json!({"owns": ["script.ab_x_run"], "calls": ["script.turn_on"]}), json!([])), json!([])),
        (ae(json!({"reads": ["lock.front"], "calls": ["homeassistant.toggle"]}), json!([])), json!(["`lock.front` is sensitive: list it in access.sensitive"])),
        (json!({"access": {"reads": ["cover.all_doors"], "calls": ["cover.open_cover"]}, "requires": [], "members": {"cover.all_doors": ["cover.garage_door"]}}), json!(["`cover.all_doors` is sensitive: list it in access.sensitive"])),
        (json!({"access": {"reads": ["cover.all_doors"], "calls": ["cover.open_cover"], "sensitive": ["cover.all_doors"]}, "requires": [], "members": {"cover.all_doors": ["cover.garage_door"]}}), json!([])),
        (json!({"access": {"reads": ["cover.all_doors"], "calls": ["cover.open_cover"], "sensitive": ["cover.all_doors"]}, "requires": []}), json!(["`cover.all_doors` is in access.sensitive but nothing here makes it sensitive"])),
    ]));

    let grant = json!({"text": "Shows <code>camera.porch</code>.", "err": "Without it the porch is hidden."});
    let ge = |a: Value, g: Value| json!({"access": a, "grant": g});
    all.push((
        "grant_errors",
        vec![
            (ge(json!({}), json!(null)), json!([])),
            (
                ge(json!({"sensitive": ["camera.porch"]}), grant.clone()),
                json!([]),
            ),
            (
                ge(json!({"internet": ["api.example.com"]}), grant.clone()),
                json!([]),
            ),
            (
                ge(json!({"sensitive": ["camera.porch"]}), json!(null)),
                json!(["sensitive access or an internet site needs a `grant`"]),
            ),
            (
                ge(json!({"internet": ["api.example.com"]}), json!(null)),
                json!(["sensitive access or an internet site needs a `grant`"]),
            ),
            (
                ge(json!({}), grant.clone()),
                json!(["a `grant` is only for sensitive access or an internet site"]),
            ),
            (
                ge(
                    json!({"sensitive": ["camera.porch"]}),
                    json!({"text": "<b>x</b>", "err": "y"}),
                ),
                json!(["grant text carries markup other than <code>"]),
            ),
            (
                ge(
                    json!({"sensitive": ["camera.porch"]}),
                    json!({"text": "x", "err": "<i>y</i>"}),
                ),
                json!(["grant text carries markup other than <code>"]),
            ),
        ],
    ));

    all.push((
        "requires_errors",
        vec![
            (json!([]), json!([])),
            (json!(["zwave_js"]), json!([])),
            (
                json!(["light"]),
                json!(["requires `light`: not an integration with services outside core"]),
            ),
            (
                json!(["notify"]),
                json!(["requires `notify`: not an integration with services outside core"]),
            ),
            (
                json!(["nope"]),
                json!(["requires `nope`: not an integration with services outside core"]),
            ),
            (
                json!(["zwave_js", "nope", "backup"]),
                json!([
                    "requires `nope`: not an integration with services outside core",
                    "requires `backup`: not an integration with services outside core"
                ]),
            ),
        ],
    ));

    // ---- the call rules ----
    let mut resolves: Cases = vec![(json!(null), json!(null))];
    for (sel, want) in [
        ("entity", json!("entity")),
        ("device", json!("device")),
        ("area", json!("area")),
        ("floor", json!("floor")),
        ("label", json!("label")),
        ("target", json!("target")),
        ("number", json!(null)),
        ("text", json!(null)),
        ("select", json!(null)),
        ("object", json!(null)),
        ("template", json!(null)),
        ("media", json!(null)),
        ("notification_data", json!(null)),
        ("conversation_agent", json!(null)),
        ("unheard_of", json!(null)),
        ("", json!(null)),
    ] {
        resolves.push((json!(sel), want));
    }
    all.push(("resolving", resolves));

    let conversation = json!({"selector": {"entity": {"filter": [{"domain": "conversation"}]}}});
    all.push((
        "catalogue_spec",
        vec![
            (
                json!({"description": "Path to the file", "selector": {"text": {}}}),
                json!(null),
            ),
            (
                json!({"selector": {"select": {"options": ["a"], "custom_value": true}}}),
                json!(null),
            ),
            (
                json!({"selector": {"entity": {"domain": "light"}}}),
                json!(null),
            ),
            (json!({"description": "No selector"}), json!(null)),
            (
                json!({"description": "Which agent", "selector": {"conversation_agent": {}}}),
                json!({"selector": {"conversation_agent": {}}}),
            ),
            (conversation.clone(), conversation),
        ],
    ));

    let ids = |key: &str, value: Value| json!({"key": key, "value": value});
    let ok = |v: Value| json!({"ok": v});
    let bad = |m: &str| json!({"error": m});
    let long = "A".repeat(50);
    all.push((
        "prefix_conflict",
        vec![
            (json!({"a": "kitchen", "b": "kitchen-run"}), json!(true)),
            (json!({"a": "kitchen-run", "b": "kitchen"}), json!(true)),
            (json!({"a": "kitchen", "b": "kitchen"}), json!(false)),
            (json!({"a": "kitchen", "b": "bath"}), json!(false)),
            (json!({"a": "a-b", "b": "a-c"}), json!(false)),
            (json!({"a": "a-b", "b": "a"}), json!(true)),
            (json!({"a": "ab", "b": "a"}), json!(false)),
        ],
    ));
    all.push((
        "owned_prefix",
        vec![
            (json!("kitchen"), json!("ab_kitchen_")),
            (json!("kitchen-run"), json!("ab_kitchen_run_")),
        ],
    ));
    all.push(("owns_errors", vec![
        (json!({"app_id": "kitchen", "owns": ["script.ab_kitchen_run_unlock"], "others": {"kitchen-run": ["script.ab_kitchen_run_unlock"]}}), json!(["app id `kitchen` and app `kitchen-run` have owned prefixes that start one another: choose an id that is not a prefix of another app's, with `-` read as `_`","owned id `script.ab_kitchen_run_unlock` is owned by app `kitchen-run`"])),
        (json!({"app_id": "kitchen", "owns": ["script.ab_kitchen_run_unlock"], "others": {"kitchen-run": []}}), json!(["app id `kitchen` and app `kitchen-run` have owned prefixes that start one another: choose an id that is not a prefix of another app's, with `-` read as `_`","owned id `script.ab_kitchen_run_unlock` falls under the prefix of app `kitchen-run`"])),
        (json!({"app_id": "kitchen", "owns": ["script.ab_kitchen_x"], "others": {"bath": ["script.ab_bath_x"]}}), json!([])),
        (json!({"app_id": "kitchen", "owns": ["script.ab_kitchen_x"], "others": {"kitchen": ["script.ab_kitchen_x"]}}), json!([])),
        (json!({"app_id": "kitchen", "owns": ["script.ab_bath_x"], "others": {"bath": ["script.ab_bath_x"]}}), json!(["owned id `script.ab_bath_x` must start with `ab_kitchen_` after the domain","owned id `script.ab_bath_x` is owned by app `bath`"])),
        (json!({"app_id": "kitchen", "owns": ["script.other"], "others": {}}), json!(["owned id `script.other` must start with `ab_kitchen_` after the domain"])),
        (json!({"app_id": "kitchen", "owns": ["bogus"], "others": {}}), json!([])),
    ]));
    let all_ids = "`entity_id: all` names every entity, which the app cannot be checked against: list the entities";
    let template = "`entity_id` holds a template, which a call does not render";
    let not_id = |part: &str| format!("`entity_id` holds `{part}`, which is not an entity id");
    let not_texts = |key: &str| format!("`{key}` is not a text or a list of texts");
    all.push((
        "target_ids",
        vec![
            (
                ids("entity_id", json!("light.kitchen")),
                ok(json!(["light.kitchen"])),
            ),
            (
                ids("entity_id", json!(["light.a", "switch.b"])),
                ok(json!(["light.a", "switch.b"])),
            ),
            (ids("entity_id", json!([])), ok(json!([]))),
            (
                ids("entity_id", json!("light.a, Light.B")),
                ok(json!(["light.a", "light.b"])),
            ),
            (
                ids("entity_id", json!("light.kitchen,cover.garage_door")),
                ok(json!(["light.kitchen", "cover.garage_door"])),
            ),
            (
                ids("entity_id", json!(" Light.Kitchen ")),
                ok(json!(["light.kitchen"])),
            ),
            (ids("entity_id", json!(["Light.A"])), ok(json!(["light.a"]))),
            (
                ids("entity_id", json!(["light.a, light.b"])),
                bad(&not_id("light.a, light.b")),
            ),
            (
                ids("entity_id", json!([" light.a"])),
                bad(&not_id(" light.a")),
            ),
            (ids("entity_id", json!("")), bad(&not_id(""))),
            (ids("entity_id", json!("light.a,")), bad(&not_id(""))),
            (
                ids("entity_id", json!("light._a")),
                bad(&not_id("light._a")),
            ),
            (
                ids("entity_id", json!("light.a__b")),
                bad(&not_id("light.a__b")),
            ),
            (
                ids("entity_id", json!(long)),
                bad(&not_id(&format!("{}...", "A".repeat(40)))),
            ),
            (ids("entity_id", json!("none")), ok(json!([]))),
            (ids("entity_id", json!("NONE")), ok(json!([]))),
            (ids("entity_id", json!(null)), ok(json!([]))),
            (ids("entity_id", json!(["none"])), bad(&not_id("none"))),
            (ids("entity_id", json!("all")), bad(all_ids)),
            (ids("entity_id", json!("All")), bad(all_ids)),
            (ids("entity_id", json!(["all"])), bad(&not_id("all"))),
            (ids("entity_id", json!("all, light.a")), bad(&not_id("all"))),
            (ids("entity_id", json!("{{ states.light }}")), bad(template)),
            (
                ids("entity_id", json!(["light.a", "{{ x }}"])),
                bad(template),
            ),
            (
                ids("entity_id", json!([["light.a"]])),
                bad(&not_texts("entity_id")),
            ),
            (ids("entity_id", json!(5)), bad(&not_texts("entity_id"))),
            (ids("entity_id", json!(true)), bad(&not_texts("entity_id"))),
            (
                ids("entity_id", json!({"light.a": 1})),
                bad(&not_texts("entity_id")),
            ),
            (
                ids("entity_id", json!(["light.a", null])),
                bad(&not_texts("entity_id")),
            ),
            (
                ids("device_id", json!("0123456789abcdef0123456789abcdef")),
                ok(json!(["0123456789abcdef0123456789abcdef"])),
            ),
            (ids("device_id", json!("none")), ok(json!([]))),
            (ids("device_id", json!("NONE")), ok(json!(["NONE"]))),
            (ids("device_id", json!(null)), ok(json!([]))),
            (
                ids("area_id", json!("living_room")),
                ok(json!(["living_room"])),
            ),
            (
                ids("area_id", json!("Living Room")),
                ok(json!(["Living Room"])),
            ),
            (
                ids("area_id", json!("kitchen,garage")),
                ok(json!(["kitchen,garage"])),
            ),
            (ids("floor_id", json!("all")), ok(json!(["all"]))),
            (
                ids("label_id", json!(["cosy", "bright"])),
                ok(json!(["cosy", "bright"])),
            ),
            (
                ids("label_id", json!("{% if x %}a{% endif %}")),
                ok(json!(["{% if x %}a{% endif %}"])),
            ),
            (ids("device_id", json!(5)), bad(&not_texts("device_id"))),
            (ids("area_id", json!(["a", 5])), bad(&not_texts("area_id"))),
            (ids("area_id", json!([["a"]])), bad(&not_texts("area_id"))),
            (ids("area_id", json!({"a": 1})), bad(&not_texts("area_id"))),
        ],
    ));

    all.push((
        "entity_id_arg",
        vec![
            (json!("light.kitchen"), ok(json!("light.kitchen"))),
            (json!("Light.Kitchen"), ok(json!("light.kitchen"))),
            (json!(" light.kitchen "), ok(json!("light.kitchen"))),
            (json!(["light.kitchen"]), bad("`entity_id` is not a text")),
            (json!(null), bad("`entity_id` is not a text")),
            (
                json!("light.kitchen,light.porch"),
                bad("`entity_id` names 2 entities, not one"),
            ),
            (json!("none"), bad("`entity_id` names 0 entities, not one")),
            (json!("all"), bad(all_ids)),
            (json!(""), bad(&not_id(""))),
        ],
    ));

    all.push((
        "no_target_allowed",
        vec![
            (json!("notify.mobile_app_pixel"), json!(false)),
            (json!("notify.mobile_app_"), json!(false)),
            (json!("homeassistant.update_entity"), json!(true)),
            (json!("scene.apply"), json!(false)),
            (json!("persistent_notification.create"), json!(false)),
            (json!("notify.send_message"), json!(false)),
        ],
    ));

    let sel = |kind: &str| json!({"selector": {kind: {}}});
    all.push(("Service.description", vec![
        (json!("light.turn_on"), json!({
            "fields": {"brightness_pct": sel("number"), "color_name": sel("select"), "transition": sel("number"), "xy_color": sel("object")},
            "target": {"entity": [{"domain": ["light"]}]}
        })),
        (json!("homeassistant.turn_on"), json!({"fields": {}, "target": {}})),
        (json!("backup.create"), json!({"fields": {}})),
        (json!("scene.apply"), json!({"fields": {"entities": sel("object"), "transition": sel("number")}})),
        (json!("weather.get_forecasts"), json!({
            "fields": {"type": sel("select")},
            "target": {"entity": [{"domain": ["weather"]}]},
            "response": {"optional": false}
        })),
        (json!("nope.nothing"), json!(null)),
    ]));

    let sys = |s: &str| format!("`{s}` needs a grant whatever it carries");
    let notarget = |s: &str| format!("`{s}` takes no target, so what it reaches cannot be checked");
    let nodesc = |s: &str| format!("`{s}` has no description to check a call against");
    let svc = |s: &str| json!({"service": s});
    let reach = |s: &str| {
        let why = DATA_REACH_SERVICES
            .iter()
            .find(|(n, _)| *n == s)
            .expect("reviewed")
            .1;
        format!("`{s}` {why}, so it needs a grant whatever it carries")
    };
    let own = |s: &str| {
        format!(
            "`{s}` is the `{}` integration's own service, which does what the integration decides with what it is given, so what it reaches cannot be checked",
            domain_of(s)
        )
    };
    let phone = |s: &str| {
        format!(
            "`{s}` sends a notification to a phone, which can show any camera, open any link and run commands on the phone"
        )
    };
    let answers = |s: &str| {
        format!(
            "`{s}` answers with a response that no review shows holds only what its target holds, so what it answers cannot be checked"
        )
    };
    all.push((
        "service_reasons",
        vec![
            (
                svc("homeassistant.restart"),
                json!([
                    sys("homeassistant.restart"),
                    notarget("homeassistant.restart")
                ]),
            ),
            (
                svc("hassio.host_reboot"),
                json!([sys("hassio.host_reboot"), notarget("hassio.host_reboot")]),
            ),
            (svc("update.install"), json!([sys("update.install")])),
            (svc("light.turn_on"), json!([])),
            (svc("scene.apply"), json!([notarget("scene.apply")])),
            (
                svc("conversation.process"),
                json!([notarget("conversation.process")]),
            ),
            (svc("homeassistant.update_entity"), json!([])),
            (svc("homeassistant.toggle"), json!([])),
            (
                json!({"service": "notify.mobile_app_pixel", "description": null}),
                json!([phone("notify.mobile_app_pixel")]),
            ),
            (
                svc("media_player.play_media"),
                json!([reach("media_player.play_media")]),
            ),
            (svc("camera.snapshot"), json!([reach("camera.snapshot")])),
            (svc("camera.turn_on"), json!([])),
            (
                svc("zwave_js.set_lock_usercode"),
                json!([own("zwave_js.set_lock_usercode")]),
            ),
            (svc("demo.aim"), json!([own("demo.aim")])),
            (svc("homeassistant.turn_on"), json!([])),
            (
                json!({"service": "sonos.join", "description": {"fields": {}, "target": {"entity": [{"integration": "sonos", "domain": ["media_player"]}]}}}),
                json!([own("sonos.join")]),
            ),
            (
                json!({"service": "demo.x", "description": {"fields": {}, "target": {"entity": {"domain": "demo"}}}}),
                json!([]),
            ),
            (
                json!({"service": "demo.x", "description": {"fields": {}, "target": {"entity": [{"domain": ["light"]}, {"domain": ["demo"]}]}}}),
                json!([]),
            ),
            (
                json!({"service": "light.turn_on", "description": null}),
                json!([nodesc("light.turn_on")]),
            ),
            (
                json!({"service": "demo.x", "description": {"fields": {}}}),
                json!([notarget("demo.x")]),
            ),
            (
                json!({"service": "demo.x", "description": {"fields": {}, "target": {}}}),
                json!([own("demo.x")]),
            ),
            (
                json!({"service": "hassio.nothing", "description": null}),
                json!([sys("hassio.nothing"), nodesc("hassio.nothing")]),
            ),
            (
                svc("remote.learn_command"),
                json!([sys("remote.learn_command")]),
            ),
            (
                json!({"service": "remote.delete_command", "description": {"fields": {}, "target": {"entity": [{"domain": ["remote"]}]}}}),
                json!([sys("remote.delete_command")]),
            ),
            // A response is bounded only when reviewed; one that reaches further says what.
            (
                svc("media_player.browse_media"),
                json!([reach("media_player.browse_media")]),
            ),
            (svc("weather.get_forecasts"), json!([])),
            (svc("lookup.find"), json!([answers("lookup.find")])),
            (
                json!({"service": "light.turn_on", "description": {"fields": {}, "target": {"entity": [{"domain": ["light"]}]}, "response": {"optional": true}}}),
                json!([answers("light.turn_on")]),
            ),
            (
                json!({"service": "demo.x", "description": {"fields": {}, "response": {"optional": false}}}),
                json!([notarget("demo.x")]),
            ),
        ],
    ));

    let indirect = |s: &str, e: &str| json!({"service": s, "entity": e});
    all.push((
        "acts_indirectly",
        vec![
            // An entity component's service acts on the entities of its own domain.
            (indirect("light.turn_on", "light.kitchen"), json!(true)),
            (indirect("light.turn_on", "camera.porch"), json!(false)),
            (indirect("lock.lock", "lock.front_door"), json!(true)),
            (indirect("lock.lock", "light.kitchen"), json!(false)),
            // A generic service acts on each entity of a domain that has that service.
            (indirect("homeassistant.turn_on", "light.kitchen"), json!(true)),
            (indirect("homeassistant.turn_on", "camera.porch"), json!(true)),
            (indirect("homeassistant.turn_on", "lock.front_door"), json!(false)),
            (indirect("homeassistant.turn_on", "homeassistant.x"), json!(false)),
            (indirect("homeassistant.toggle", "switch.lamp"), json!(true)),
            (indirect("homeassistant.toggle", "light.kitchen"), json!(false)),
            // Any other service does with its target what it decides.
            (indirect("zwave_js.set_lock_usercode", "light.kitchen"), json!(true)),
            (indirect("demo.aim", "camera.porch"), json!(true)),
            (indirect("scene.apply", "lock.front_door"), json!(true)),
            (
                json!({"service": "light.turn_on", "description": null, "entity": "camera.porch"}),
                json!(true),
            ),
            (
                json!({"service": "demo.x", "description": {"fields": {}, "target": {"entity": {"domain": "demo"}}}, "entity": "light.a"}),
                json!(false),
            ),
        ],
    ));

    let plan = |targets: Value, sensitive: Value, expects: bool| {
        ok(json!({"targets": targets, "sensitive": sensitive, "expects_entities": expects}))
    };
    let call = |s: &str, data: Value| json!({"service": s, "data": data});
    let show = |data: Value| json!({"service": "demo.show", "description": {"fields": {"payload": {"selector": {"object": {}}}}, "target": {}}, "data": data});
    let area_id = "0123456789abcdef0123456789abcdef";
    all.push(("call_plan", vec![
        (call("media_player.play_media", json!({"entity_id": "media_player.den", "media": {"media_content_id": "media-source://camera/camera.porch", "media_content_type": "image/jpeg"}})), plan(json!([{"entity_id": ["media_player.den"]}]), json!([reach("media_player.play_media")]), true)),
        (call("media_player.play_media", json!({"entity_id": "media_player.den", "media": "media-source://camera"})), plan(json!([{"entity_id": ["media_player.den"]}]), json!([reach("media_player.play_media")]), true)),
        (call("media_player.play_media", json!({"entity_id": "media_player.den", "media": "/api/camera_proxy/camera.porch"})), plan(json!([{"entity_id": ["media_player.den"]}]), json!([reach("media_player.play_media")]), true)),
        (call("tts.speak", json!({"entity_id": "tts.cloud", "message": "media-source://camera/camera.porch"})), plan(json!([{"entity_id": ["tts.cloud"]}]), json!([]), true)),
        (show(json!({"entity_id": "light.a", "payload": {"image": ["x", "media-source://camera/camera.porch"]}})), plan(json!([{"entity_id": ["light.a"]}]), json!([own("demo.show")]), true)),
        (show(json!({"entity_id": "light.a", "payload": {"anything": {"nested": [1, true, null]}}})), plan(json!([{"entity_id": ["light.a"]}]), json!([own("demo.show")]), true)),
        (call("camera.snapshot", json!({"entity_id": "camera.porch", "filename": "/config/www/{{ now() }}.jpg"})), plan(json!([{"entity_id": ["camera.porch"]}]), json!([reach("camera.snapshot")]), true)),
        (call("light.turn_on", json!({"entity_id": "light.kitchen", "brightness_pct": 50})), plan(json!([{"entity_id": ["light.kitchen"]}]), json!([]), true)),
        (call("light.turn_on", json!({"entity_id": ["light.a", "light.b"], "transition": 2, "color_name": "red"})), plan(json!([{"entity_id": ["light.a", "light.b"]}]), json!([]), true)),
        (call("light.turn_on", json!({})), plan(json!([]), json!([]), true)),
        (call("light.turn_on", json!({"entity_id": [], "area_id": "kitchen"})), plan(json!([{"entity_id": [], "area_id": ["kitchen"]}]), json!([]), true)),
        (call("light.turn_on", json!({"entity_id": "light.a, Light.B"})), plan(json!([{"entity_id": ["light.a", "light.b"]}]), json!([]), true)),
        (call("light.turn_on", json!({"entity_id": "light.kitchen,cover.garage_door"})), plan(json!([{"entity_id": ["light.kitchen", "cover.garage_door"]}]), json!([]), true)),
        (call("light.turn_on", json!({"entity_id": "all"})), bad(all_ids)),
        (call("light.turn_on", json!({"entity_id": "none"})), plan(json!([{"entity_id": []}]), json!([]), true)),
        (call("light.turn_on", json!({"entity_id": "{{ x }}"})), bad(template)),
        (call("light.turn_on", json!({"entity_id": [["light.a"]]})), bad(&not_texts("entity_id"))),
        (call("light.turn_on", json!({"device_id": "Dev 1"})), plan(json!([{"device_id": ["Dev 1"]}]), json!([]), true)),
        (call("light.turn_on", json!({"entity_id": "light.a", "xy_color": [0.1, 0.2]})), plan(json!([{"entity_id": ["light.a"]}]), json!([]), true)),
        (call("light.turn_on", json!({"entity_id": "light.a", "bogus": {"any": "thing"}})), plan(json!([{"entity_id": ["light.a"]}]), json!([]), true)),
        (call("scene.apply", json!({"entities": {"lock.front_door": "unlocked", "light.a": {"state": "on"}}})), plan(json!([]), json!([notarget("scene.apply")]), false)),
        (call("remote.learn_command", json!({"entity_id": "remote.tv", "command": ["a", "b"]})), plan(json!([{"entity_id": ["remote.tv"]}]), json!([sys("remote.learn_command")]), true)),
        (call("conversation.process", json!({"text": "unlock the front door"})), plan(json!([]), json!([notarget("conversation.process")]), false)),
        (call("homeassistant.restart", json!({})), plan(json!([]), json!([sys("homeassistant.restart"), notarget("homeassistant.restart")]), false)),
        (call("homeassistant.update_entity", json!({"entity_id": "light.a"})), plan(json!([{"entity_id": ["light.a"]}]), json!([]), true)),
        (call("homeassistant.update_entity", json!({})), plan(json!([]), json!([]), false)),
        (call("zwave_js.set_lock_usercode", json!({"entity_id": "lock.front", "code_slot": 1, "usercode": "1234"})), plan(json!([{"entity_id": ["lock.front"]}]), json!([own("zwave_js.set_lock_usercode")]), true)),
        (call("demo.aim", json!({"device": area_id, "room": "kitchen", "level": "ground", "tag": "cosy", "scope": {"entity_id": "light.a", "area_id": "hall"}, "count": 3})), plan(json!([{"device_id": [area_id]}, {"floor_id": ["ground"]}, {"area_id": ["kitchen"]}, {"entity_id": ["light.a"], "area_id": ["hall"]}, {"label_id": ["cosy"]}]), json!([own("demo.aim")]), true)),
        (call("demo.aim", json!({"entity_id": "light.b", "room": ["a", "b"]})), plan(json!([{"entity_id": ["light.b"]}, {"area_id": ["a", "b"]}]), json!([own("demo.aim")]), true)),
        (call("demo.aim", json!({"scope": {"entity_id": "light.a", "gizmo": "x"}})), plan(json!([{"entity_id": ["light.a"]}]), json!([own("demo.aim")]), true)),
        (call("demo.aim", json!({"scope": {"entity_id": "all"}})), bad(all_ids)),
        (call("demo.aim", json!({"scope": "light.a"})), bad("`scope` is not a target")),
        (call("demo.aim", json!({"device": 7})), bad(&not_texts("device_id"))),
        (call("demo.aim", json!({"room": "Hall"})), plan(json!([{"area_id": ["Hall"]}]), json!([own("demo.aim")]), true)),
        (call("tts.speak", json!({"entity_id": "tts.cloud", "media_player_entity_id": "media_player.kitchen", "message": "hi"})), plan(json!([{"entity_id": ["tts.cloud"]}, {"entity_id": ["media_player.kitchen"]}]), json!([]), true)),
        (call("tts.speak", json!({"entity_id": "tts.cloud", "message": "hi", "options": {"voice": "x"}})), plan(json!([{"entity_id": ["tts.cloud"]}]), json!([]), true)),
        (call("tts.speak", json!({"entity_id": "tts.cloud", "media_player_entity_id": "Media_Player.X"})), plan(json!([{"entity_id": ["tts.cloud"]}, {"entity_id": ["media_player.x"]}]), json!([]), true)),
        (call("notify.mobile_app_pixel", json!({"message": "hi", "title": "t", "data": {"image": "/api/camera_proxy/camera.porch"}})), plan(json!([]), json!([phone("notify.mobile_app_pixel")]), false)),
        (call("notify.mobile_app_pixel", json!({"message": "hi", "data": {"entity_id": "camera.porch"}})), plan(json!([]), json!([phone("notify.mobile_app_pixel")]), false)),
        (call("notify.mobile_app_pixel", json!({"message": "hi", "entity_id": "light.a"})), plan(json!([{"entity_id": ["light.a"]}]), json!([phone("notify.mobile_app_pixel")]), true)),
        (call("notify.mobile_app_pixel", json!({"message": "hi", "bogus": 1})), plan(json!([]), json!([phone("notify.mobile_app_pixel")]), false)),
        (json!({"service": "nope.nothing", "description": null, "data": {"entity_id": "light.a", "x": 1}}), plan(json!([{"entity_id": ["light.a"]}]), json!([nodesc("nope.nothing")]), true)),
        (json!({"service": "demo.sec", "description": {"fields": {"adv": {"collapsed": true, "fields": {"where": {"selector": {"area": {}}}}}}, "target": {"entity": {"domain": "demo"}}}, "data": {"where": "hall"}}), plan(json!([{"area_id": ["hall"]}]), json!([]), true)),
        (json!({"service": "demo.sec", "description": {"fields": {"adv": {"collapsed": true, "fields": {"where": {"selector": {"area": {}}}}}}, "target": {"entity": {"domain": "demo"}}}, "data": {"adv": {"where": "hall"}}}), plan(json!([]), json!([]), true)),
        (json!({"service": "demo.t", "description": {"fields": {"entity_id": {"selector": {"text": {}}}}, "target": {}}, "data": {"entity_id": "light.a"}}), plan(json!([{"entity_id": ["light.a"]}]), json!([own("demo.t")]), true)),
        (json!({"service": "demo.t", "description": {"fields": {"entity_id": {"selector": {"object": {}}}}, "target": {}}, "data": {"entity_id": "light.a"}}), plan(json!([{"entity_id": ["light.a"]}]), json!([own("demo.t")]), true)),
    ]));

    let expand = |ids: Value, members: Value| json!({"ids": ids, "members": members});
    all.push((
        "expand_members",
        vec![
            (
                expand(json!(["light.a"]), json!({})),
                ok(json!(["light.a"])),
            ),
            (
                expand(
                    json!(["cover.all_doors"]),
                    json!({"cover.all_doors": ["cover.garage_door", "cover.front_door"]}),
                ),
                ok(json!([
                    "cover.all_doors",
                    "cover.front_door",
                    "cover.garage_door"
                ])),
            ),
            (
                expand(
                    json!(["group.house"]),
                    json!({"group.house": ["group.floor"], "group.floor": ["lock.front"]}),
                ),
                ok(json!(["group.floor", "group.house", "lock.front"])),
            ),
            (
                expand(
                    json!(["group.a"]),
                    json!({"group.a": ["group.b"], "group.b": ["group.a", "light.x"]}),
                ),
                ok(json!(["group.a", "group.b", "light.x"])),
            ),
            (
                expand(
                    json!(["group.a"]),
                    json!({"group.a": ["Bad.Id", "x", "light.ok", "light.a,light.b"]}),
                ),
                ok(json!(["group.a", "light.ok"])),
            ),
            (
                expand(
                    json!(["light.a", "light.b"]),
                    json!({"light.a": ["light.b"]}),
                ),
                ok(json!(["light.a", "light.b"])),
            ),
            (expand(json!([]), json!({})), ok(json!([]))),
        ],
    ));

    let rm = |read: &str, entity: &str, classes: Value| json!({"read": read, "entity": entity, "classes": classes});
    all.push((
        "read_matches",
        vec![
            (rm("*", "light.a", json!({})), json!(true)),
            (rm("light.*", "light.a", json!({})), json!(true)),
            (rm("light.*", "switch.a", json!({})), json!(false)),
            (
                rm("cover.*[garage]", "cover.x", json!({"cover.x": "garage"})),
                json!(true),
            ),
            (
                rm("cover.*[garage]", "cover.x", json!({"cover.x": "door"})),
                json!(false),
            ),
            (rm("cover.*[garage]", "cover.x", json!({})), json!(false)),
            (rm("light.kitchen", "light.kitchen", json!({})), json!(true)),
            (rm("light.kitchen", "light.porch", json!({})), json!(false)),
            (rm("bad", "light.kitchen", json!({})), json!(false)),
        ],
    ));

    let cr = |access: Value, entity: &str, granted: Value, camera: bool| json!({"access": access, "entity": entity, "granted": granted, "camera_needs_grant": camera, "classes": {"cover.x": "garage"}});
    all.push((
        "covered_runtime",
        vec![
            (
                cr(
                    json!({"reads": ["camera.*"], "sensitive": ["camera.porch"]}),
                    "camera.porch",
                    json!(["camera.porch"]),
                    true,
                ),
                json!(true),
            ),
            (
                cr(
                    json!({"reads": ["camera.*"], "sensitive": ["camera.porch"]}),
                    "camera.yard",
                    json!(["camera.porch"]),
                    true,
                ),
                json!(false),
            ),
            (
                cr(
                    json!({"owns": ["automation.ab_x_a"]}),
                    "automation.ab_x_a",
                    json!([]),
                    true,
                ),
                json!(true),
            ),
            (
                cr(json!({"reads": ["light.*"]}), "light.a", json!([]), true),
                json!(true),
            ),
            (
                cr(json!({"reads": ["light.*"]}), "switch.a", json!([]), true),
                json!(false),
            ),
            (
                cr(
                    json!({"reads": ["cover.*[garage]"]}),
                    "cover.x",
                    json!([]),
                    true,
                ),
                json!(true),
            ),
            (
                cr(
                    json!({"reads": ["cover.*[door]"]}),
                    "cover.x",
                    json!([]),
                    true,
                ),
                json!(false),
            ),
            (
                cr(
                    json!({"reads": ["camera.porch"]}),
                    "camera.porch",
                    json!([]),
                    true,
                ),
                json!(false),
            ),
            (
                cr(
                    json!({"reads": ["camera.porch"], "sensitive": ["camera.porch"]}),
                    "camera.porch",
                    json!([]),
                    true,
                ),
                json!(false),
            ),
            (
                cr(
                    json!({"reads": ["camera.porch"], "sensitive": ["camera.porch"]}),
                    "camera.porch",
                    json!(["camera.porch"]),
                    true,
                ),
                json!(true),
            ),
            (
                cr(
                    json!({"reads": ["camera.porch"]}),
                    "camera.porch",
                    json!(["camera.porch"]),
                    true,
                ),
                json!(false),
            ),
            (
                cr(
                    json!({"reads": ["camera.porch"]}),
                    "camera.porch",
                    json!([]),
                    false,
                ),
                json!(true),
            ),
            (
                cr(
                    json!({"reads": ["camera.*"], "sensitive": ["camera.*"]}),
                    "camera.porch",
                    json!(["camera.*"]),
                    true,
                ),
                json!(true),
            ),
            (cr(json!({}), "light.a", json!([]), true), json!(false)),
        ],
    ));

    let en = |access: Value, entity: &str, classes: Value| json!({"access": access, "entity": entity, "classes": classes});
    all.push((
        "entity_needs_grant",
        vec![
        (json!({"access": {}, "entity": "switch.door", "siblings": {"switch.door": ["lock.door"], "lock.door": ["switch.door"], "switch.lamp": ["sensor.x"]}}), json!(true)),
        (json!({"access": {}, "entity": "switch.lamp", "siblings": {"switch.door": ["lock.door"], "lock.door": ["switch.door"], "switch.lamp": ["sensor.x"]}}), json!(false)),
        (json!({"access": {}, "entity": "switch.g", "siblings": {"switch.g": ["cover.g"]}, "classes": {"cover.g": "garage"}}), json!(true)),
        (json!({"access": {}, "entity": "switch.g", "siblings": {"switch.g": ["cover.g"]}, "classes": {"cover.g": "blind"}}), json!(false)),
        (json!({"access": {}, "entity": "switch.c", "siblings": {"switch.c": ["camera.porch"]}}), json!(true)),
        (json!({"access": {}, "entity": "switch.door", "siblings": {"switch.door": ["switch.door"]}}), json!(false)),
        (json!({"access": {}, "entity": "switch.relay", "siblings": {"switch.relay": ["scene.welcome"]}}), json!(true)),
        (json!({"access": {}, "entity": "switch.relay", "siblings": {"switch.relay": ["script.panic"]}}), json!(true)),
        (json!({"access": {"owns": ["script.ab_x_run"]}, "entity": "switch.relay", "siblings": {"switch.relay": ["script.ab_x_run"]}}), json!(false)),
        (json!({"access": {"owns": ["script.ab_x_run"]}, "entity": "switch.relay", "siblings": {"switch.relay": ["script.ab_x_run", "automation.porch"]}}), json!(true)),
            (en(json!({}), "lock.front", json!({})), json!(true)),
            (
                en(json!({}), "alarm_control_panel.home", json!({})),
                json!(true),
            ),
            (en(json!({}), "camera.porch", json!({})), json!(true)),
            (
                en(
                    json!({}),
                    "cover.main_door",
                    json!({"cover.main_door": "door"}),
                ),
                json!(true),
            ),
            (
                en(json!({}), "cover.side", json!({"cover.side": "garage"})),
                json!(true),
            ),
            (
                en(json!({}), "cover.side", json!({"cover.side": "gate"})),
                json!(true),
            ),
            (en(json!({}), "cover.garage_door", json!({})), json!(true)),
            (en(json!({}), "cover.main_gate", json!({})), json!(true)),
            (
                en(
                    json!({}),
                    "cover.garage_door",
                    json!({"cover.garage_door": "blind"}),
                ),
                json!(false),
            ),
            (en(json!({}), "cover.blinds", json!({})), json!(false)),
            (en(json!({}), "cover.all_doors", json!({})), json!(false)),
            (en(json!({}), "script.bedtime", json!({})), json!(true)),
            (en(json!({}), "automation.porch", json!({})), json!(true)),
            (en(json!({}), "scene.relax", json!({})), json!(true)),
            (
                en(
                    json!({"owns": ["script.ab_x_run"]}),
                    "script.ab_x_run",
                    json!({}),
                ),
                json!(false),
            ),
            (
                en(
                    json!({"owns": ["script.ab_x_run"]}),
                    "script.bedtime",
                    json!({}),
                ),
                json!(true),
            ),
            (en(json!({}), "light.kitchen", json!({})), json!(false)),
            (en(json!({}), "script", json!({})), json!(false)),
        ],
    ));

    let hg = |access: Value, entity: &str, granted: Value| json!({"access": access, "entity": entity, "granted": granted, "classes": {}});
    all.push((
        "has_grant",
        vec![
            (hg(json!({"reads": ["scene.*"], "calls": ["scene.turn_on"], "sensitive": ["scene.movie"]}), "scene.movie", json!(["scene.movie"])), json!(true)),
            (hg(json!({"reads": ["scene.*"], "calls": ["scene.turn_on"], "sensitive": ["scene.movie"]}), "scene.party", json!(["scene.movie"])), json!(false)),
            (hg(json!({"reads": ["scene.*"], "calls": ["scene.turn_on"], "sensitive": ["scene.movie"]}), "scene.movie", json!([])), json!(false)),
            (hg(json!({"reads": ["script.*"], "calls": ["script.turn_on"], "sensitive": ["script.turn_on"]}), "script.turn_on", json!(["script.turn_on"])), json!(false)),
            (
                hg(
                    json!({"reads": ["lock.*"], "sensitive": ["lock.*"]}),
                    "lock.front",
                    json!(["lock.*"]),
                ),
                json!(true),
            ),
            (
                hg(
                    json!({"reads": ["lock.*"], "sensitive": ["lock.*"]}),
                    "lock.front",
                    json!([]),
                ),
                json!(false),
            ),
            (
                hg(
                    json!({"reads": ["lock.*"]}),
                    "lock.front",
                    json!(["lock.*"]),
                ),
                json!(false),
            ),
            (
                hg(
                    json!({"reads": ["lock.back"], "sensitive": ["lock.back"]}),
                    "lock.front",
                    json!(["lock.back"]),
                ),
                json!(false),
            ),
            (
                hg(
                    json!({"reads": ["script.*"], "sensitive": ["script.*"]}),
                    "script.bedtime",
                    json!(["script.*"]),
                ),
                json!(true),
            ),
        ],
    ));

    let refusal = |access: Value,
                   service: &str,
                   plan: Value,
                   reached: Value,
                   classes: Value,
                   granted: Value| json!({"access": access, "service": service, "plan": plan, "reached": reached, "classes": classes, "granted": granted});
    let any_target = json!({"targets": [], "sensitive": [], "expects_entities": true});
    let none_plan = json!({"targets": [], "sensitive": [], "expects_entities": false});
    let sensitive_plan =
        |why: &str| json!({"targets": [], "sensitive": [why], "expects_entities": false});
    // As call_plan plans `scene.apply` with any `entities` data.
    let apply = sensitive_plan(&notarget("scene.apply"));
    let r = |code: &str, message: &str| json!({"code": code, "message": message});
    let lights = json!({"reads": ["light.*"], "calls": ["light.turn_on"]});
    all.push(("call_refusal", vec![
        (json!({"access": {"reads": ["switch.*"], "calls": ["switch.toggle"]}, "service": "switch.toggle", "plan": {"targets": [], "sensitive": [], "expects_entities": true}, "reached": ["switch.door"], "classes": {}, "granted": [], "siblings": {"switch.door": ["lock.door"], "lock.door": ["switch.door"], "switch.lamp": ["sensor.x"]}}), json!({"code":"not_granted","message":"`switch.door` needs an admin grant"})),
        (json!({"access": {"reads": ["media_player.*", "camera.*"], "calls": ["camera.play_stream"]}, "service": "camera.play_stream", "plan": {"targets": [], "sensitive": [], "expects_entities": true}, "reached": ["media_player.den", "camera.porch"], "classes": {}, "granted": [], "siblings": {}}), json!({"code":"not_granted","message":"`camera.porch` needs an admin grant"})),
        (json!({"access": {"reads": ["media_player.*", "camera.*"], "calls": ["camera.play_stream"], "sensitive": ["camera.*"]}, "service": "camera.play_stream", "plan": {"targets": [], "sensitive": [], "expects_entities": true}, "reached": ["media_player.den", "camera.porch"], "classes": {}, "granted": ["camera.*"], "siblings": {}}), json!(null)),
        (json!({"access": {"reads": ["media_player.*"], "calls": ["camera.play_stream"]}, "service": "camera.play_stream", "plan": {"targets": [], "sensitive": [], "expects_entities": true}, "reached": ["media_player.den", "camera.porch"], "classes": {}, "granted": [], "siblings": {}}), json!({"code":"outside_manifest","message":"`camera.porch` is not in the app's reads or owns"})),
        (json!({"access": {"reads": ["switch.*"], "calls": ["switch.toggle"], "sensitive": ["switch.door"]}, "service": "switch.toggle", "plan": {"targets": [], "sensitive": [], "expects_entities": true}, "reached": ["switch.door"], "classes": {}, "granted": ["switch.door"], "siblings": {"switch.door": ["lock.door"], "lock.door": ["switch.door"], "switch.lamp": ["sensor.x"]}}), json!(null)),
        (refusal(lights.clone(), "light.turn_on", any_target.clone(), json!(["light.a"]), json!({}), json!([])), json!(null)),
        (refusal(lights.clone(), "light.turn_off", any_target.clone(), json!(["light.a"]), json!({}), json!([])), r("outside_manifest", "`light.turn_off` is not in the app's calls")),
        (refusal(json!({"reads": ["light.*"], "calls": ["scene.apply"]}), "scene.apply", apply.clone(), json!([]), json!({}), json!([])), r("not_granted", "`scene.apply` needs an admin grant")),
        (refusal(json!({"reads": ["light.*"], "calls": ["scene.apply"], "sensitive": ["scene.apply"]}), "scene.apply", apply.clone(), json!([]), json!({}), json!([])), r("not_granted", "`scene.apply` needs an admin grant")),
        (refusal(json!({"reads": ["light.*"], "calls": ["scene.apply"], "sensitive": ["scene.apply"]}), "scene.apply", apply.clone(), json!([]), json!({}), json!(["scene.apply"])), json!(null)),
        (refusal(json!({"reads": ["light.*"], "calls": ["scene.apply"]}), "scene.apply", apply.clone(), json!([]), json!({}), json!(["scene.apply"])), r("not_granted", "`scene.apply` needs an admin grant")),
        (refusal(json!({"reads": ["light.*"], "calls": ["scene.apply"], "sensitive": ["scene.apply"]}), "scene.apply", sensitive_plan("x"), json!([]), json!({}), json!(["scene.apply"])), json!(null)),
        (refusal(lights.clone(), "light.turn_on", any_target.clone(), json!(["light.a", "switch.b", "switch.c"]), json!({}), json!([])), r("outside_manifest", "`switch.b` is not in the app's reads or owns")),
        (refusal(lights.clone(), "light.turn_on", any_target.clone(), json!([]), json!({}), json!([])), r("invalid_target", "the target resolves to no entity")),
        (refusal(lights.clone(), "light.turn_on", none_plan.clone(), json!([]), json!({}), json!([])), json!(null)),
        (refusal(json!({"reads": ["lock.*"], "calls": ["lock.lock"]}), "lock.lock", any_target.clone(), json!(["lock.front"]), json!({}), json!([])), r("not_granted", "`lock.front` needs an admin grant")),
        (refusal(json!({"reads": ["lock.*"], "calls": ["lock.lock"], "sensitive": ["lock.*"]}), "lock.lock", any_target.clone(), json!(["lock.front"]), json!({}), json!([])), r("not_granted", "`lock.front` needs an admin grant")),
        (refusal(json!({"reads": ["lock.*"], "calls": ["lock.lock"], "sensitive": ["lock.*"]}), "lock.lock", any_target.clone(), json!(["lock.front"]), json!({}), json!(["lock.*"])), json!(null)),
        (refusal(json!({"reads": ["script.*"], "calls": ["script.turn_on"]}), "script.turn_on", any_target.clone(), json!(["script.bedtime"]), json!({}), json!([])), r("not_granted", "`script.bedtime` needs an admin grant")),
        (refusal(json!({"reads": ["script.*"], "calls": ["script.turn_on"], "sensitive": ["script.*"]}), "script.turn_on", any_target.clone(), json!(["script.bedtime"]), json!({}), json!(["script.*"])), json!(null)),
        (refusal(json!({"owns": ["script.ab_x_run"], "calls": ["script.turn_on"]}), "script.turn_on", any_target.clone(), json!(["script.ab_x_run"]), json!({}), json!([])), json!(null)),
        (refusal(json!({"reads": ["cover.all_doors"], "calls": ["cover.open_cover"]}), "cover.open_cover", any_target.clone(), json!(["cover.all_doors", "cover.garage_door"]), json!({"cover.garage_door": "garage"}), json!([])), r("outside_manifest", "`cover.garage_door` is not in the app's reads or owns")),
        (refusal(json!({"reads": ["cover.*"], "calls": ["cover.open_cover"], "sensitive": ["cover.*"]}), "cover.open_cover", any_target.clone(), json!(["cover.all_doors", "cover.garage_door"]), json!({"cover.garage_door": "garage"}), json!(["cover.*"])), json!(null)),
        (refusal(json!({"reads": ["cover.*"], "calls": ["cover.open_cover"]}), "cover.open_cover", any_target.clone(), json!(["cover.all_doors", "cover.garage_door"]), json!({"cover.garage_door": "garage"}), json!([])), r("not_granted", "`cover.garage_door` needs an admin grant")),
        (refusal(json!({"reads": ["camera.porch"], "calls": ["camera.turn_on"], "sensitive": ["camera.porch"]}), "camera.turn_on", any_target.clone(), json!(["camera.porch"]), json!({}), json!([])), r("not_granted", "`camera.porch` needs an admin grant")),
        (refusal(json!({"reads": ["camera.porch"], "calls": ["camera.turn_on"], "sensitive": ["camera.porch"]}), "camera.turn_on", any_target.clone(), json!(["camera.porch"]), json!({}), json!(["camera.porch"])), json!(null)),
        (refusal(json!({"reads": ["media_player.*"], "calls": ["media_player.play_media"]}), "media_player.play_media", sensitive_plan(&reach("media_player.play_media")), json!(["media_player.den"]), json!({}), json!([])), r("not_granted", "`media_player.play_media` needs an admin grant")),
        (refusal(json!({"reads": ["media_player.*"], "calls": ["media_player.play_media"], "sensitive": ["media_player.play_media"]}), "media_player.play_media", sensitive_plan(&reach("media_player.play_media")), json!(["media_player.den"]), json!({}), json!(["media_player.play_media"])), json!(null)),
    ]));

    let names = |s: &str| json!(s);
    all.push((
        "service_needs_grant",
        vec![
            (names("update.install"), json!(true)),
            (names("remote.learn_command"), json!(true)),
            (names("remote.send_command"), json!(true)),
            (names("backup.create"), json!(true)),
            (names("hassio.host_reboot"), json!(true)),
            (names("hassio.not_listed"), json!(true)),
            (names("homeassistant.restart"), json!(true)),
            (names("scene.apply"), json!(true)),
            (names("conversation.process"), json!(true)),
            (names("persistent_notification.create"), json!(true)),
            (names("light.turn_on"), json!(false)),
            (names("homeassistant.update_entity"), json!(false)),
            (names("homeassistant.toggle"), json!(false)),
            (names("script.turn_on"), json!(false)),
            (names("notify.mobile_app_pixel"), json!(true)),
            (names("media_player.play_media"), json!(true)),
            (names("camera.snapshot"), json!(true)),
            (names("camera.turn_on"), json!(false)),
            (names("zwave_js.set_lock_usercode"), json!(true)),
            (names("demo.aim"), json!(true)),
            (names("nope.nothing"), json!(false)),
        ],
    ));
    all.push((
        "Catalogue.is_entity_domain",
        vec![
            (json!("light"), json!(true)),
            (json!("timer"), json!(true)),
            (json!("person"), json!(true)),
            (json!("hassio"), json!(false)),
            (json!("toaster"), json!(false)),
        ],
    ));
    all.push((
        "Catalogue.is_core_domain",
        vec![
            (json!("light"), json!(true)),
            (json!("counter"), json!(true)),
            (json!("zone"), json!(true)),
            (json!("hassio"), json!(true)),
            (json!("notify"), json!(true)),
            (json!("zwave_js"), json!(false)),
        ],
    ));
    all
}

fn render() -> String {
    let cat_json = catalogue_json();
    let cat: Catalogue = serde_json::from_value(cat_json.clone()).expect("catalogue parses");
    let runners = runners();
    let mut functions = serde_json::Map::new();
    for (name, list) in cases() {
        let (_, run) = runners
            .iter()
            .find(|(n, _)| *n == name)
            .unwrap_or_else(|| panic!("no runner for {name}"));
        let mut out = Vec::new();
        for (input, expected) in list {
            let actual = run(&cat, &input);
            assert_eq!(actual, expected, "{name}({input})");
            out.push(json!({"input": input, "output": expected}));
        }
        functions.insert(name.to_string(), Value::Array(out));
    }
    assert_eq!(functions.len(), runners.len(), "a function has no cases");
    let list = |names: &[&str]| json!(names);
    let doc = json!({
        "schema": 1,
        "note": "Generated by addon/crates/manifest-rules/tests/fixture.rs. functions.<name> is an array of {input, output}. A bare input is the function's one argument; an object input names the arguments; required_sensitive takes a bare access object, or {access, classes, members, siblings} where classes maps an entity id to its live device class, members maps an entity id to the entities it lists in its entity_id attribute, and siblings maps an entity id to the other entities on its device (the entities of a domain are the ids the map holds); entity_needs_grant and call_refusal take the same classes and siblings; access_errors takes {access, requires} and the same optional classes, members and siblings, and an optional needed_elsewhere list of sensitive items something other than the access rows needs; owns_errors takes {app_id, owns, others} with others mapping each other app id to the entity ids it owns; prefix_conflict takes {a, b}; owned_prefix takes an app id. Functions that read a service take {service, description?, ...}: description is the service as Home Assistant describes it ({fields: {name: {selector: {type: {}}} | {fields: {...}} for a section}, target?, response?}); absent, it is Service.description of the catalogue entry; null, the service has no description. acts_indirectly takes {service, description?, entity}, and Home Assistant has a service when the catalogue lists it. granted lists the items an admin granted. target_ids, entity_id_arg, call_plan and expand_members output {ok} or {error}; the plan holds targets (the call's own target keys, then one map per resolving field), sensitive (service_reasons: why the service needs a grant) and expects_entities; resolving takes a selector type or null and outputs the RESOLVING_SELECTORS name or null; RESOLVING_SELECTORS maps a selector type to the target key its value is filed under (null: a whole target, whose target keys are read and whose other keys are ignored); call_refusal outputs null or {code, message} and takes the plan as call_plan gives it. The catalogue argument of every function that takes one is the top-level catalogue. target_ok outputs {ok: true} or {ok: false, error}. parse_sel outputs null or {kind: all | domain | entity, ...}.",
        "catalogue": cat_json,
        "constants": {
            "OWNABLE": list(OWNABLE),
            "SENSITIVE_DOMAINS": list(SENSITIVE_DOMAINS),
            "SENSITIVE_SERVICES": list(SENSITIVE_SERVICES),
            "SENSITIVE_SERVICE_DOMAINS": list(SENSITIVE_SERVICE_DOMAINS),
            "RISKY_COVER_CLASSES": list(RISKY_COVER_CLASSES),
            "HELPER_DOMAINS": list(HELPER_DOMAINS),
            "OTHER_ENTITY_DOMAINS": list(OTHER_ENTITY_DOMAINS),
            "CORE_SERVICE_DOMAINS": list(CORE_SERVICE_DOMAINS),
            "MOBILE_APP": MOBILE_APP,
            "PROXY_DOMAINS": list(PROXY_DOMAINS),
            "TARGET_KEYS": list(TARGET_KEYS),
            "RESOLVING_SELECTORS": RESOLVING_SELECTORS
                .iter()
                .map(|(name, how)| ((*name).to_string(), json!(how.key())))
                .collect::<serde_json::Map<_, _>>(),
            "NO_TARGET_ALLOWED": NO_TARGET_ALLOWED.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
            "GENERIC_TARGET_SERVICES": list(GENERIC_TARGET_SERVICES),
            "DATA_REACH_SERVICES": DATA_REACH_SERVICES
                .iter()
                .map(|(k, v)| ((*k).to_string(), json!(v)))
                .collect::<serde_json::Map<_, _>>(),
            "BOUNDED_RESPONSE_SERVICES": BOUNDED_RESPONSE_SERVICES
                .iter()
                .map(|(k, v)| ((*k).to_string(), json!(v)))
                .collect::<serde_json::Map<_, _>>(),
            "MAX_EXPANDED": MAX_EXPANDED,
            "SENSITIVE_READS": list(SENSITIVE_READS),
            "OWNED_TRIGGER_PLATFORMS": OWNED_TRIGGER_PLATFORMS
                .iter()
                .map(|(k, v)| ((*k).to_string(), json!(v)))
                .collect::<serde_json::Map<_, _>>()
        },
        "functions": Value::Object(functions)
    });
    serde_json::to_string_pretty(&doc).expect("renders") + "\n"
}

fn path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/manifest_rules.json")
}

#[test]
fn the_committed_fixture_matches_the_rules() {
    let text = render();
    if std::env::var_os("UPDATE_FIXTURES").is_some() {
        std::fs::write(path(), &text).expect("write fixture");
    }
    let committed = std::fs::read_to_string(path())
        .expect("tests/fixtures/manifest_rules.json is missing: run with UPDATE_FIXTURES=1");
    // A Windows checkout may turn the file's line feeds into CRLF.
    assert!(
        committed.replace("\r\n", "\n") == text,
        "tests/fixtures/manifest_rules.json is stale: run with UPDATE_FIXTURES=1"
    );
}
