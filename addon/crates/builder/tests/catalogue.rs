//! The catalogue the checks read is built from a live `get_services` answer. Whatever the
//! integration reads of a service (whether it takes a target, which fields resolve as targets,
//! which name an agent), the catalogue must keep, or the checks and the integration judge a call
//! differently on a home the shared tables do not cover.
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeMap;

use builder::checks_engine::build_catalogue;
use ha::{HaConfig, ServiceDesc, ServiceMap, Snapshot};
use manifest_rules::{call_plan, service_reasons};
use serde_json::{Map, Value, json};

/// Third-party services as Home Assistant words them: one hands text to an agent, one has an
/// entity field inside a section and a whole-target field, one takes no target.
fn live() -> Value {
    json!({
        "demo.ask": {
            "fields": {
                "agent": {"selector": {"conversation_agent": {}}},
                "prompt": {"selector": {"text": {"multiline": true}}},
            },
        },
        "demo.show": {
            "fields": {
                "payload": {"selector": {"object": {}}},
                "advanced": {
                    "collapsed": true,
                    "fields": {"camera": {"selector": {"entity": {"domain": "camera"}}}},
                },
                "also": {"selector": {"target": {}}},
            },
            "target": {"entity": [{"domain": "light"}]},
        },
        "demo.plain": {
            "fields": {"note": {"selector": {"text": {}}}},
        },
    })
}

fn answer(services: &Value) -> ServiceMap {
    let mut map = ServiceMap::new();
    for (service, desc) in services.as_object().expect("services") {
        let (domain, name) = service.split_once('.').expect("domain.service");
        map.entry(domain.to_owned()).or_default().insert(
            name.to_owned(),
            ServiceDesc {
                fields: desc["fields"].as_object().expect("fields").clone(),
                target: desc.get("target").cloned(),
                ..ServiceDesc::default()
            },
        );
    }
    map
}

fn data(value: Value) -> Map<String, Value> {
    let Value::Object(map) = value else {
        panic!("data is an object");
    };
    map
}

#[test]
fn a_catalogue_built_from_get_services_judges_every_call_as_the_live_description_does() {
    let services = live();
    let home = Snapshot::build(
        HaConfig::default(),
        &answer(&services),
        &[],
        &[],
        &[],
        vec![],
        vec![],
        vec![],
    );
    let cat = build_catalogue(&home, &[], &BTreeMap::new());
    let calls = [
        (
            "demo.ask",
            json!({"agent": "conversation.home", "prompt": "open the door"}),
        ),
        (
            "demo.show",
            json!({
                "entity_id": "light.kitchen",
                "payload": {"entity_id": "lock.front", "src": "media-source://camera/camera.porch"},
                "camera": "camera.yard",
                "also": {"entity_id": "light.den, light.hall", "colour": "red"},
            }),
        ),
        ("demo.plain", json!({"note": "{{ states('lock.front') }}"})),
    ];
    for (service, call) in calls {
        let desc = cat.services[service].description();
        let real = &services[service];
        assert_eq!(
            service_reasons(service, Some(&desc)),
            service_reasons(service, Some(real)),
            "{service}"
        );
        assert_eq!(
            call_plan(service, Some(&desc), &data(call.clone())),
            call_plan(service, Some(real), &data(call)),
            "{service}"
        );
    }
    // The comparison holds something: each service is judged for what it was made to show.
    assert!(!service_reasons("demo.ask", Some(&services["demo.ask"])).is_empty());
    assert!(!service_reasons("demo.plain", Some(&services["demo.plain"])).is_empty());
    let shown = call_plan(
        "demo.show",
        Some(&cat.services["demo.show"].description()),
        &data(json!({"camera": "camera.yard", "also": {"entity_id": "light.den, light.hall"}})),
    )
    .expect("a plan");
    assert_eq!(shown.targets.len(), 2, "{:?}", shown.targets);
    for want in [
        json!({"entity_id": ["camera.yard"]}),
        json!({"entity_id": ["light.den", "light.hall"]}),
    ] {
        assert!(shown.targets.contains(&data(want.clone())), "{want}");
    }
}
