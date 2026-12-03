//! Asking for grants (architecture section 15): the version names each fresh item in a
//! sentence of its own, and publish writes each grant from the admin's answer of who gets it.
#![allow(clippy::disallowed_methods)]

mod support;

use ha::Mode;
use ha::testing::FakeState;
use reqwest::StatusCode;
use serde_json::{Value, json};
use store::{Bundle, PageMode};
use support::Env;

const APP: &str = "door-panel";

fn home(state: &mut FakeState) {
    state.states.extend([
        json!({"entity_id": "lock.front_door", "state": "locked", "attributes": {"friendly_name": "Front door"}}),
        json!({"entity_id": "camera.porch", "state": "idle", "attributes": {"friendly_name": "Porch"}}),
    ]);
    state.registry.extend([
        json!({"entity_id": "lock.front_door", "platform": "zwave_js", "unique_id": "l1", "original_name": "Front door"}),
        json!({"entity_id": "camera.porch", "platform": "onvif", "unique_id": "c1", "original_name": "Porch"}),
    ]);
    state.services["lock"] = json!({
        "lock": {"name": "Lock", "fields": {}, "target": {"entity": [{"domain": ["lock"]}]}},
        "unlock": {"name": "Unlock", "fields": {}, "target": {"entity": [{"domain": ["lock"]}]}},
    });
    // Neither of these can be chosen: one is no longer active, one is Home Assistant's own.
    state.users.extend([
        json!({"id": "u-gone", "name": "Old admin", "is_active": false, "group_ids": ["system-admin"], "system_generated": false}),
        json!({"id": "u-system", "name": "Supervisor", "is_active": true, "group_ids": ["system-admin"], "system_generated": true}),
    ]);
}

/// Commits a version of the app with this access object.
async fn version(env: &Env, access: Value) {
    let store = env.core.store.clone();
    rootfs::blocking::run(move || {
        let repo = store.app(APP).or_else(|_| store.create_app(APP)).unwrap();
        let mut bundle = Bundle::new();
        let app = json!({
            "schema": 1, "id": APP, "name": "Door panel", "icon": "mdi:lock", "access": access,
            "requires": [], "grant": {"text": "The panel locks the front door.", "err": "Without it the panel only shows the door."},
        });
        bundle
            .insert("app.json", app.to_string().into_bytes())
            .unwrap();
        bundle
            .insert("index.html", b"<p>door</p>".to_vec())
            .unwrap();
        bundle
            .insert(".build/page.html", b"<p>door</p>".to_vec())
            .unwrap();
        repo.commit_version(&bundle, "A door panel", &json!({}), PageMode::Widgets)
            .unwrap();
    })
    .await
    .unwrap();
}

fn v1() -> Value {
    json!({
        "reads": ["lock.front_door", "camera.porch"], "calls": ["lock.unlock", "lock.lock"],
        "internet": ["api.example.com"], "sensitive": ["lock.front_door", "camera.porch"],
    })
}

async fn publish(env: &Env, version: u32, grants: Value) -> (StatusCode, Value) {
    env.post(
        &format!("/api/apps/{APP}/publish"),
        json!({"version": version, "access": "everyone", "grants": grants}),
    )
    .await
}

fn granted(env: &Env) -> Vec<(String, Option<Vec<String>>)> {
    let state = env.core.store.load_state(APP).unwrap();
    state
        .grants
        .into_iter()
        .map(|g| (g.item, g.users))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn each_fresh_item_comes_with_a_sentence_the_builder_makes() {
    let env = Env::start_as(
        Mode::Supervisor,
        builder::peer::SUPERVISOR_PEER.into(),
        home,
    )
    .await;
    version(&env, v1()).await;
    let (status, detail) = env.get(&format!("/api/apps/{APP}/versions/1")).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(
        detail["fresh_grants"],
        json!(["lock.front_door", "camera.porch", "api.example.com"])
    );
    assert_eq!(
        detail["asks"],
        json!([
            {"item": "lock.front_door", "sentence": "This app can lock and unlock Front door (<code>lock.front_door</code>)."},
            {"item": "camera.porch", "sentence": "This app can see the camera Porch (<code>camera.porch</code>)."},
            {"item": "api.example.com", "sentence": "This app can fetch from <code>api.example.com</code>."},
        ])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn each_grant_is_written_for_whom_the_admin_chose() {
    let env = Env::start_as(
        Mode::Supervisor,
        builder::peer::SUPERVISOR_PEER.into(),
        home,
    )
    .await;
    version(&env, v1()).await;
    let lock = |who: Value| json!({"item": "lock.front_door", "who": "users", "users": who});
    let rest = [
        json!({"item": "camera.porch", "who": "admins"}),
        json!({"item": "api.example.com", "who": "everyone"}),
    ];
    let with = |first: Value| {
        let mut all = vec![first];
        all.extend(rest.iter().cloned());
        Value::Array(all)
    };

    // An item with no answer, chosen people with nobody in them, and a person who cannot be
    // chosen are each refused, and nothing goes live.
    for (grants, code) in [
        (Value::Array(rest.to_vec()), "grant_missing"),
        (with(lock(json!([]))), "no_grant_users"),
        (with(lock(json!(["u-guest", "u-nobody"]))), "unknown_user"),
        (with(lock(json!(["u-gone"]))), "unknown_user"),
        (with(lock(json!(["u-system"]))), "unknown_user"),
    ] {
        let (status, body) = publish(&env, 1, grants).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"]["code"], code, "{body}");
        assert_eq!(env.core.store.load_state(APP).unwrap().live_version, None);
    }

    // Chosen people, the admins of now, and everyone.
    let (status, body) = publish(&env, 1, with(lock(json!(["u-guest"])))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let expected = vec![
        (
            "lock.front_door".to_owned(),
            Some(vec!["u-guest".to_owned()]),
        ),
        ("camera.porch".to_owned(), Some(vec!["u-admin".to_owned()])),
        ("api.example.com".to_owned(), None),
    ];
    assert_eq!(granted(&env), expected);
    let sent = env.fake.with(|s| s.apps[APP]["grants"].clone());
    assert_eq!(sent[0]["users"], json!(["u-guest"]), "{sent}");
    assert_eq!(sent[1]["users"], json!(["u-admin"]), "{sent}");
    assert!(sent[2].get("users").is_none(), "{sent}");

    // A grant kept from the live version keeps its users; only the new host is asked about.
    let mut next = v1();
    next["internet"] = json!(["api.example.com", "tiles.example.org"]);
    version(&env, next).await;
    let (_, detail) = env.get(&format!("/api/apps/{APP}/versions/2")).await;
    assert_eq!(detail["fresh_grants"], json!(["tiles.example.org"]));
    assert_eq!(detail["asks"][0]["item"], "tiles.example.org");
    let (status, body) = publish(
        &env,
        2,
        json!([{"item": "tiles.example.org", "who": "users", "users": ["u-guest", "u-admin", "u-guest"]}]),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut expected_next = expected.clone();
    expected_next.push((
        "tiles.example.org".to_owned(),
        Some(vec!["u-admin".to_owned(), "u-guest".to_owned()]),
    ));
    assert_eq!(granted(&env), expected_next);

    // A rollback asks nothing new and keeps what the older version needs as it was granted.
    let (status, body) = env
        .post(&format!("/api/apps/{APP}/rollback"), json!({"version": 1}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(granted(&env), expected);
}
