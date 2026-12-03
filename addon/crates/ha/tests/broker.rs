//! The builder's client of the HA broker against the mock Home Assistant, over a channel of its
//! own: owned writes are judged by the integration's judge before they are made, a flagged one
//! comes back as `GrantNeeded` and runs with its grant, one no grant fixes comes back as
//! `Judged`, and nothing but a typed operation with its arguments checked reaches the broker.
#![allow(clippy::disallowed_methods)]
mod common;

use std::collections::BTreeMap;
use std::time::Duration;

use common::Fake;
use ha::broker::{Client, in_process};
use ha::{
    Access, AppScope, ConfigKind, Error, HelperDomain, HomeAssistant as _, Mode, OwnedDef,
    OwnedOptions, OwnedRecord, OwnedWrite, PublishJob, PublishRequest, create_owned,
    publish_version,
};
use serde_json::{Value, json};

const LOCK: &str = "lock.front_door";

async fn broker(fake: &Fake) -> Client {
    let client = in_process(fake.endpoint(Mode::Supervisor)).unwrap();
    client.connect().await.unwrap();
    client
}

fn app() -> AppScope {
    AppScope {
        app_id: "door".into(),
        acting_user_id: "u-admin".into(),
        manifest: json!({"access": {}}),
        grants: Vec::new(),
        access: Access::Admins,
        users: Vec::new(),
    }
}

fn unlock_config() -> serde_json::Value {
    json!({
        "alias": "Night unlock",
        "triggers": [{"trigger": "time", "at": "03:00:00"}],
        "actions": [{"action": "lock.unlock", "target": {"entity_id": LOCK}}],
    })
}

fn unlock() -> OwnedWrite {
    OwnedWrite::ConfigCreate {
        entity_id: "automation.ab_door_night".into(),
        kind: ConfigKind::Automation,
        config: unlock_config(),
    }
}

/// The automation Home Assistant holds under `entity_id`, found through its registry entry.
fn automation(fake: &Fake, entity_id: &str) -> Option<Value> {
    fake.with(|s| {
        let entry = s.registry.iter().find(|e| e["entity_id"] == entity_id)?;
        s.automations.get(entry["unique_id"].as_str()?).cloned()
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_flagged_owned_write_needs_its_grant_and_runs_with_it() {
    let fake = Fake::start_with(|s| s.sensitive = vec![LOCK.to_owned()]).await;
    let client = broker(&fake).await;
    let Err(Error::GrantNeeded { needs, problems }) = client.owned_write(&app(), &unlock()).await
    else {
        panic!("the write that unlocks a lock was not answered grant-needed");
    };
    assert_eq!(needs.sensitive, [LOCK]);
    assert!(!problems.is_empty());
    assert!(
        fake.with(|s| s.automations.is_empty()),
        "the flagged write was made"
    );

    let granted = app().granting(&needs, "u-admin", "2026-10-28T00:00:00+00:00");
    client.owned_write(&granted, &unlock()).await.unwrap();
    assert!(automation(&fake, "automation.night_unlock").is_some());
    let judged = fake.received("ws", "app_builder/admin/judge");
    assert_eq!(judged.len(), 2);
    assert_eq!(judged[0]["acting_user_id"], "u-admin");
    assert_eq!(judged[0]["effect"]["entity_id"], "automation.ab_door_night");
    assert_eq!(judged[1]["grants"][0]["item"], LOCK);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_no_grant_fixes_comes_back_judged_and_is_not_made() {
    let fake = Fake::start_with(|s| s.judge_problem = Some("it does not validate".into())).await;
    let client = broker(&fake).await;
    let error = client.owned_write(&app(), &unlock()).await.unwrap_err();
    let Error::Judged(problems) = error else {
        panic!("{error}");
    };
    assert_eq!(problems, ["it does not validate"]);
    assert!(fake.with(|s| s.automations.is_empty()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_publish_through_the_broker_is_judged_and_runs_once_granted() {
    let fake = Fake::start_with(|s| s.sensitive = vec![LOCK.to_owned()]).await;
    let client = broker(&fake).await;
    let target = [OwnedDef {
        entity_id: "automation.ab_door_night".into(),
        config: unlock_config(),
    }];
    let page = b"<!doctype html><html><head></head><body>door</body></html>".to_vec();
    let baselines = BTreeMap::new();
    let request = |manifest: serde_json::Value, grants: Vec<ha::Grant>| PublishRequest {
        app_id: "door".into(),
        version: 1,
        name: "Door".into(),
        icon: "mdi:door".into(),
        manifest,
        grants,
        access: Access::Admins,
        users: vec![],
        owned: vec![],
        acting_user_id: "u-admin".into(),
    };
    let opts = OwnedOptions {
        registry_wait: Duration::from_millis(400),
        ..OwnedOptions::default()
    };
    let job = |request| PublishJob {
        request,
        page: &page,
        target: &target,
        current: &[],
        baselines: &baselines,
        missing: &[],
    };
    let manifest = json!({"schema": 1, "access": {"owns": ["automation.ab_door_night"]}});
    let error = publish_version(&client, job(request(manifest.clone(), vec![])), &opts)
        .await
        .unwrap_err();
    let Error::GrantNeeded { needs, .. } = error else {
        panic!("{error}");
    };
    assert!(fake.with(|s| s.automations.is_empty()));
    assert!(fake.received("ws", "app_builder/admin/publish").is_empty());

    let mut scope = app();
    scope.manifest = manifest;
    let granted = scope.granting(&needs, "u-admin", "2026-10-28T00:00:00+00:00");
    let published = publish_version(
        &client,
        job(request(granted.manifest, granted.grants)),
        &opts,
    )
    .await
    .unwrap();
    assert_eq!(published.owned.len(), 1);
    assert!(automation(&fake, "automation.ab_door_night").is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_typed_operation_with_its_own_arguments_reaches_home_assistant() {
    let fake = Fake::start().await;
    let client = broker(&fake).await;
    let before = fake.with(|s| s.received.len());
    for (bytes, said) in [
        (
            &br#"{"type": "call_service", "domain": "lock", "service": "unlock"}"#[..],
            "not a typed operation",
        ),
        (
            &br#"{"state": {"entity_id": "lock.front_door", "path": "/api/services/lock/unlock"}}"#
                [..],
            "not a typed operation",
        ),
        (
            &br#"{"state": {"entity_id": "../config"}}"#[..],
            "is not an entity id",
        ),
        (
            &br#"{"config_item_get": {"kind": "automation", "id": "a/../../x"}}"#[..],
            "is not a plain id",
        ),
        (
            &br#"{"registry_rename": {"entity_id": "lock.a", "new_entity_id": "lock.b"}}"#[..],
            "not a typed operation",
        ),
        (
            &br#"{"helper_list": {"domain": "lock"}}"#[..],
            "not a typed operation",
        ),
    ] {
        let error = client.call_untyped(bytes).await.unwrap_err();
        assert!(
            matches!(&error, Error::Refused(why) if why.contains(said)),
            "{}: {error}",
            String::from_utf8_lossy(bytes)
        );
    }
    assert_eq!(
        fake.with(|s| s.received.len()),
        before,
        "a refused message reached it"
    );
    // A plain write carries no app, so it is never made unjudged.
    let unjudged = client.helper_create("timer", &json!({"name": "a"})).await;
    assert!(
        matches!(unjudged, Err(Error::Unsupported(_))),
        "{unjudged:?}"
    );
    assert!(
        client.states().await.is_ok(),
        "the broker serves after the refusals"
    );
}

fn granted(scope: &AppScope, needs: &ha::Needs) -> AppScope {
    scope.granting(needs, "u-admin", "2026-10-28T00:00:00+00:00")
}

/// What Home Assistant holds that no app owns: two locks, a person's automation that locks the
/// front door at night, and a person's helper.
fn a_home(s: &mut ha::testing::FakeState) {
    s.sensitive = vec![LOCK.to_owned(), "lock.shed".to_owned()];
    for (entity_id, platform, unique_id) in [
        (LOCK, "template", "front"),
        ("lock.shed", "template", "shed"),
        ("automation.locks_at_night", "automation", "locks_at_night"),
        ("input_boolean.guest_mode", "input_boolean", "guest_mode"),
    ] {
        s.registry
            .push(json!({"entity_id": entity_id, "platform": platform, "unique_id": unique_id}));
    }
    s.automations.insert(
        "locks_at_night".into(),
        json!({
            "id": "locks_at_night", "alias": "Locks at night",
            "triggers": [{"trigger": "time", "at": "23:00:00"}],
            "actions": [{"action": "lock.lock", "target": {"entity_id": LOCK}}],
        }),
    );
    s.helpers.insert(
        "input_boolean".into(),
        vec![json!({"id": "guest_mode", "name": "Guest mode"})],
    );
}

fn registry_ids(fake: &Fake) -> Vec<String> {
    let mut ids: Vec<String> = fake.with(|s| {
        s.registry
            .iter()
            .filter_map(|e| e["entity_id"].as_str().map(str::to_owned))
            .collect()
    });
    ids.sort();
    ids
}

/// A grant keeps the users it names on its way through the builder and the broker,
/// and one that covers only some of the app's audience is granted again for all of it.
#[test]
fn a_scoped_grant_keeps_its_users_and_is_widened_to_the_audience() {
    let record: ha::AppRecord = serde_json::from_value(json!({
        "app_id": "door", "name": "Door", "icon": "mdi:door", "version": 1,
        "manifest": {"access": {"sensitive": [LOCK]}},
        "grants": [{"item": LOCK, "by": "u-admin", "at": "then", "users": ["alice"]}],
        "access": "users", "users": ["alice", "bob"],
    }))
    .unwrap();
    let scope = AppScope::of_record(&record, "u-admin");
    assert_eq!(
        serde_json::to_value(&scope).unwrap()["grants"],
        json!([{"item": LOCK, "by": "u-admin", "at": "then", "users": ["alice"]}])
    );
    let needs: ha::Needs = serde_json::from_value(json!({
        "reads": [], "calls": [], "sensitive": [LOCK], "users": ["alice", "bob"],
    }))
    .unwrap();
    let granted = scope.granting(&needs, "u-admin", "now");
    assert_eq!(
        serde_json::to_value(&granted).unwrap()["grants"],
        json!([{"item": LOCK, "by": "u-admin", "at": "now", "users": ["alice", "bob"]}])
    );
    // The control: a grant that covers the audience already is kept as it is.
    assert_eq!(
        granted.granting(&needs, "u-admin", "later").grants,
        granted.grants
    );
}

/// Through the broker: a write the app's audience needs a grant for comes back
/// naming that audience, and runs once its grant covers every one of them.
#[tokio::test(flavor = "multi_thread")]
async fn a_grant_for_fewer_users_than_the_audience_asks_for_all_of_them() {
    let fake = Fake::start_with(|s| s.sensitive = vec![LOCK.to_owned()]).await;
    let client = broker(&fake).await;
    let mut scope = app();
    scope.access = Access::Users;
    scope.users = vec!["alice".into(), "bob".into()];
    scope.manifest = json!({"access": {"sensitive": [LOCK]}});
    scope.grants = vec![ha::Grant {
        users: Some(vec!["alice".into()]),
        ..grant(LOCK)
    }];
    let error = client.owned_write(&scope, &unlock()).await.unwrap_err();
    let Error::GrantNeeded { needs, .. } = error else {
        panic!("the write was answered {error}");
    };
    assert_eq!(needs.sensitive, [LOCK]);
    assert_eq!(needs.users[..], ["alice", "bob"]);
    assert!(
        needs.describe().contains("each grant for: alice, bob"),
        "{needs:?}"
    );
    let granted = scope.granting(&needs, "u-admin", "2026-10-29T00:00:00+00:00");
    client.owned_write(&granted, &unlock()).await.unwrap();
    let judged = fake.received("ws", "app_builder/admin/judge");
    assert_eq!(judged[0]["grants"][0]["users"], json!(["alice"]));
    assert_eq!(judged[1]["grants"][0]["users"], json!(["alice", "bob"]));
}

/// A rename moves a grant keyed by entity id, so a rename of what the app does not
/// own (a lock, granted or not) needs the grant, and an owned helper's rename runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_rename_of_what_the_app_does_not_own_needs_a_grant_and_an_owned_helpers_runs() {
    let fake = Fake::start_with(a_home).await;
    let client = broker(&fake).await;
    let mut scope = app();
    scope.manifest = json!({"access": {"sensitive": ["lock.shed"]}});
    scope.grants = vec![ha::Grant {
        item: "lock.shed".into(),
        by: "u-admin".into(),
        at: "2026-10-28T00:00:00+00:00".into(),
        users: None,
    }];
    let before = registry_ids(&fake);
    for (from, to, needs) in [
        ("lock.shed", "lock.shed_old", "lock.shed_old"),
        (LOCK, "lock.shed", LOCK),
    ] {
        let rename = OwnedWrite::Rename {
            entity_id: from.into(),
            new_entity_id: to.into(),
        };
        let error = client.owned_write(&scope, &rename).await.unwrap_err();
        let Error::GrantNeeded { needs: asked, .. } = error else {
            panic!("the rename of {from} was answered {error}");
        };
        assert_eq!(asked.sensitive, [needs], "{from}");
    }
    assert_eq!(registry_ids(&fake), before, "a lock was renamed");

    // The control: a helper the app made is renamed to the id it was built with.
    let opts = OwnedOptions {
        registry_wait: Duration::from_secs(2),
        app: Some(scope),
        ..OwnedOptions::default()
    };
    let wait = OwnedDef {
        entity_id: "timer.ab_door_wait".into(),
        config: json!({"name": "Wait", "duration": "0:05:00"}),
    };
    create_owned(&client, &wait, &opts).await.unwrap();
    assert!(registry_ids(&fake).contains(&"timer.ab_door_wait".to_owned()));
}

/// An overwrite or a delete of what the app does not own needs a grant on it, and
/// what it does now is judged; the same op on what the broker made for the app runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_to_what_the_app_does_not_own_needs_a_grant_and_one_to_its_own_runs() {
    let fake = Fake::start_with(a_home).await;
    let client = broker(&fake).await;
    let light = json!({
        "alias": "Locks at night",
        "triggers": [{"trigger": "time", "at": "23:00:00"}],
        "actions": [{"action": "light.turn_on", "target": {"entity_id": "light.kitchen"}}],
    });
    let theirs = [
        OwnedWrite::ConfigSet {
            entity_id: "automation.locks_at_night".into(),
            kind: ConfigKind::Automation,
            id: "locks_at_night".into(),
            config: light.clone(),
        },
        OwnedWrite::ConfigDelete {
            entity_id: "automation.locks_at_night".into(),
            kind: ConfigKind::Automation,
            id: "locks_at_night".into(),
        },
        OwnedWrite::HelperUpdate {
            entity_id: "input_boolean.guest_mode".into(),
            domain: HelperDomain::InputBoolean,
            item_id: "guest_mode".into(),
            config: json!({"name": "Away"}),
        },
        OwnedWrite::HelperDelete {
            entity_id: "input_boolean.guest_mode".into(),
            domain: HelperDomain::InputBoolean,
            item_id: "guest_mode".into(),
        },
    ];
    let held = |fake: &Fake| fake.with(|s| (s.automations.clone(), s.helpers.clone()));
    let before = held(&fake);
    for write in &theirs {
        let error = client.owned_write(&app(), write).await.unwrap_err();
        let Error::GrantNeeded { needs, .. } = error else {
            panic!("{write:?} was answered {error}");
        };
        assert!(
            needs.sensitive.contains(&write.entity_id().to_owned()),
            "{write:?}: {needs:?}"
        );
        if write.entity_id() == "automation.locks_at_night" {
            // What the automation does now: it locks the front door.
            assert!(needs.sensitive.contains(&LOCK.to_owned()), "{needs:?}");
        }
    }
    assert_eq!(
        held(&fake),
        before,
        "a change of what the app does not own was made"
    );
    // With the grant, the same delete runs.
    let Err(Error::GrantNeeded { needs, .. }) = client.owned_write(&app(), &theirs[1]).await else {
        panic!("the delete was not answered grant-needed");
    };
    client
        .owned_write(&granted(&app(), &needs), &theirs[1])
        .await
        .unwrap();
    assert!(fake.with(|s| !s.automations.contains_key("locks_at_night")));

    // The controls: the same ops on what the broker made for the app run unweighed by a grant.
    let item = client
        .owned_write(
            &app(),
            &OwnedWrite::HelperCreate {
                entity_id: "input_boolean.ab_door_away".into(),
                domain: HelperDomain::InputBoolean,
                config: json!({"name": "Away"}),
            },
        )
        .await
        .unwrap();
    let item_id = item["id"].as_str().unwrap().to_owned();
    let made = OwnedWrite::ConfigCreate {
        entity_id: "automation.ab_door_light".into(),
        kind: ConfigKind::Automation,
        config: light.clone(),
    };
    let made = client.owned_write(&app(), &made).await.unwrap();
    let id = made["id"].as_str().unwrap().to_owned();
    let made = OwnedWrite::ConfigSet {
        entity_id: "automation.ab_door_light".into(),
        kind: ConfigKind::Automation,
        id: id.clone(),
        config: light.clone(),
    };
    for write in [
        OwnedWrite::HelperUpdate {
            entity_id: "input_boolean.ab_door_away".into(),
            domain: HelperDomain::InputBoolean,
            item_id: item_id.clone(),
            config: json!({"name": "Away now"}),
        },
        OwnedWrite::HelperDelete {
            entity_id: "input_boolean.ab_door_away".into(),
            domain: HelperDomain::InputBoolean,
            item_id,
        },
        made.clone(),
        made,
        OwnedWrite::ConfigDelete {
            entity_id: "automation.ab_door_light".into(),
            kind: ConfigKind::Automation,
            id,
        },
    ] {
        client
            .owned_write(&app(), &write)
            .await
            .unwrap_or_else(|e| panic!("{write:?}: {e}"));
    }
}

/// A publish that names a record of what the app does not own goes to the judge, so
/// the integration's record holds only what the app owns.
#[tokio::test(flavor = "multi_thread")]
async fn a_publish_that_claims_what_the_app_does_not_own_needs_a_grant() {
    let fake = Fake::start_with(a_home).await;
    let client = broker(&fake).await;
    let page = b"<!doctype html><html><head></head><body>door</body></html>".to_vec();
    let upload = ha::upload_page(&client, &page).await.unwrap();
    let request = PublishRequest {
        app_id: "door".into(),
        version: 1,
        name: "Door".into(),
        icon: "mdi:door".into(),
        manifest: json!({"access": {"owns": ["automation.ab_door_night"]}}),
        grants: vec![],
        access: Access::Admins,
        users: vec![],
        owned: vec![OwnedRecord {
            entity_id: "automation.ab_door_night".into(),
            kind: "automation".into(),
            unique_id: "locks_at_night".into(),
            item_id: "locks_at_night".into(),
            instance: None,
        }],
        acting_user_id: "u-admin".into(),
    };
    let error = client.admin_publish(&request, &upload).await.unwrap_err();
    let Error::GrantNeeded { needs, .. } = error else {
        panic!("{error}");
    };
    assert!(needs.sensitive.contains(&LOCK.to_owned()), "{needs:?}");
    assert!(fake.with(|s| s.apps.is_empty()), "the claim was published");
}

fn door_request(version: u32, owns: &[&str], grants: Vec<ha::Grant>) -> PublishRequest {
    PublishRequest {
        app_id: "door".into(),
        version,
        name: "Door".into(),
        icon: "mdi:door".into(),
        manifest: json!({"schema": 1, "access": {"owns": owns, "sensitive": grants.iter().map(|g| g.item.clone()).collect::<Vec<_>>()}}),
        grants,
        access: Access::Admins,
        users: vec![],
        owned: vec![],
        acting_user_id: "u-admin".into(),
    }
}

fn grant(item: &str) -> ha::Grant {
    ha::Grant {
        item: item.into(),
        by: "u-admin".into(),
        at: "2026-10-28T00:00:00+00:00".into(),
        users: None,
    }
}

/// What a version owns stays the app's across a restart of the broker: the next publish removes
/// what it no longer has.
#[tokio::test(flavor = "multi_thread")]
async fn a_publish_after_a_restart_removes_what_the_version_before_owned() {
    let fake = Fake::start().await;
    let page = b"<!doctype html><html><head></head><body>door</body></html>".to_vec();
    let opts = OwnedOptions {
        registry_wait: Duration::from_secs(2),
        ..OwnedOptions::default()
    };
    let wait = [OwnedDef {
        entity_id: "timer.ab_door_wait".into(),
        config: json!({"name": "Wait", "duration": "0:05:00"}),
    }];
    let baselines = BTreeMap::new();
    let first = publish_version(
        &broker(&fake).await,
        PublishJob {
            request: door_request(1, &["timer.ab_door_wait"], vec![]),
            page: &page,
            target: &wait,
            current: &[],
            baselines: &baselines,
            missing: &[],
        },
        &opts,
    )
    .await
    .unwrap();
    // A new broker, as after a restart of the add-on.
    let second = publish_version(
        &broker(&fake).await,
        PublishJob {
            request: door_request(2, &[], vec![]),
            page: &page,
            target: &[],
            current: &first.owned,
            baselines: &first.baselines,
            missing: &[],
        },
        &opts,
    )
    .await
    .unwrap();
    assert!(second.stale.is_empty(), "{:?}", second.stale);
    assert!(fake.with(|s| s.helpers.get("timer").is_none_or(Vec::is_empty)));
}

/// A publish that fails at a write that needs a grant is undone under the live
/// version's scope, so the entity it updated first gets its earlier config back.
#[tokio::test(flavor = "multi_thread")]
async fn a_publish_that_fails_at_a_grant_restores_what_it_updated_first() {
    let garage = "cover.garage_door";
    let fake = Fake::start_with(|s| s.sensitive = vec![LOCK.to_owned(), garage.to_owned()]).await;
    let client = broker(&fake).await;
    let page = b"<!doctype html><html><head></head><body>door</body></html>".to_vec();
    let opts = OwnedOptions {
        registry_wait: Duration::from_secs(2),
        ..OwnedOptions::default()
    };
    let night = OwnedDef {
        entity_id: "automation.ab_door_night".into(),
        config: unlock_config(),
    };
    let baselines = BTreeMap::new();
    let first = publish_version(
        &client,
        PublishJob {
            request: door_request(1, &["automation.ab_door_night"], vec![grant(LOCK)]),
            page: &page,
            target: std::slice::from_ref(&night),
            current: &[],
            baselines: &baselines,
            missing: &[],
        },
        &opts,
    )
    .await
    .unwrap();
    // The next version turns a light on at night, and opens the garage, which needs a grant.
    let light = OwnedDef {
        entity_id: "automation.ab_door_night".into(),
        config: json!({
            "alias": "Night unlock",
            "triggers": [{"trigger": "time", "at": "03:00:00"}],
            "actions": [{"action": "light.turn_on", "target": {"entity_id": "light.kitchen"}}],
        }),
    };
    let open = OwnedDef {
        entity_id: "automation.ab_door_garage".into(),
        config: json!({
            "alias": "Garage",
            "triggers": [{"trigger": "time", "at": "07:00:00"}],
            "actions": [{"action": "cover.open_cover", "target": {"entity_id": garage}}],
        }),
    };
    let error = publish_version(
        &client,
        PublishJob {
            request: door_request(
                2,
                &["automation.ab_door_night", "automation.ab_door_garage"],
                vec![],
            ),
            page: &page,
            target: &[light, open],
            current: &first.owned,
            baselines: &first.baselines,
            missing: &[],
        },
        &opts,
    )
    .await
    .unwrap_err();
    assert!(matches!(error, Error::GrantNeeded { .. }), "{error}");
    let night_now = automation(&fake, "automation.ab_door_night").unwrap();
    assert_eq!(
        night_now["actions"][0]["target"]["entity_id"], LOCK,
        "the first write was left half-applied: {night_now}"
    );
    assert!(fake.with(|s| s.automations.values().all(|a| a["alias"] != "Garage")));
}

/// A state the broker answers with holds every attribute Home Assistant reports, a name and
/// one no list declares among them, and never the access token: neither the camera's
/// `access_token` nor the `token` of its picture's address.
#[tokio::test(flavor = "multi_thread")]
async fn a_state_leaves_the_broker_whole_but_for_the_access_token() {
    let fake = Fake::start_with(|s| {
        s.states = vec![
            json!({
                "entity_id": "camera.porch", "state": "idle",
                "attributes": {
                    "friendly_name": "Porch",
                    "access_token": "secret-1",
                    "entity_picture": "/api/camera_proxy/camera.porch?token=secret-2",
                    "brand": ["Acme", "Cam 2"],
                    "motion_detection": true,
                    "zone_profile": {"night": [1, 2]},
                },
            }),
            json!({
                "entity_id": "media_player.den", "state": "playing",
                "attributes": {
                    "entity_picture": "/api/media_player_proxy/media_player.den?token=secret-3&cache=1",
                    "entity_picture_local": "/api/media_player_proxy/media_player.den?token=secret-4",
                },
            }),
        ];
    })
    .await;
    let client = broker(&fake).await;
    let camera = json!({
        "friendly_name": "Porch",
        "entity_picture": "/api/camera_proxy/camera.porch",
        "brand": ["Acme", "Cam 2"],
        "motion_detection": true,
        "zone_profile": {"night": [1, 2]},
    });
    let player = json!({
        "entity_picture": "/api/media_player_proxy/media_player.den?cache=1",
        "entity_picture_local": "/api/media_player_proxy/media_player.den",
    });
    let all = client.states().await.unwrap();
    let one = client.state("camera.porch").await.unwrap().unwrap();
    for (state, want) in [(&all[0], &camera), (&one, &camera), (&all[1], &player)] {
        assert_eq!(&Value::Object(state.attributes.clone()), want);
        let sent = serde_json::to_string(state).unwrap();
        assert!(!sent.contains("secret-"), "{sent}");
    }
}

/// A broker that does not answer fails each call at its deadline, and a wait for a
/// registry entry at its own timeout and the margin.
#[tokio::test(start_paused = true)]
async fn a_broker_that_does_not_answer_fails_each_call_at_its_deadline() {
    let (ours, theirs) = protocol::Channel::pair().unwrap();
    let _wedged = protocol::Channel::new(theirs).unwrap();
    let client = Client::new(ours).unwrap();
    let started = tokio::time::Instant::now();
    let error = client.states().await.unwrap_err();
    assert!(matches!(error, Error::Timeout(_)), "{error}");
    assert!(
        started.elapsed() >= Duration::from_secs(90),
        "{:?}",
        started.elapsed()
    );
    let started = tokio::time::Instant::now();
    let error = client
        .wait_registry_entry("timer", "a", Duration::from_secs(200))
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Timeout(_)), "{error}");
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_secs(200) + ha::broker::WAIT_MARGIN,
        "{waited:?}"
    );
}

const CHIME: &str = "script.ab_door_chime";
const ARMED: &str = "input_boolean.ab_door_armed";

/// An automation of the app that starts the app's own script and turns on its own helper.
fn chime_then_arm() -> Value {
    json!({
        "alias": "Chime then arm",
        "triggers": [{"trigger": "time", "at": "03:00:00"}],
        "actions": [
            {"action": "script.turn_on", "target": {"entity_id": CHIME}},
            {"action": "input_boolean.turn_on", "target": {"entity_id": ARMED}},
        ],
    })
}

/// The broker tells the judge what the app owns from its own record, so an automation
/// that starts the app's own script and turns on its own helper needs no grant. The automation
/// comes first, as a bundle's files sort, so every item is made before a configuration names it.
#[tokio::test(flavor = "multi_thread")]
async fn an_automation_that_starts_the_apps_own_script_and_helper_publishes_without_a_grant() {
    let fake = Fake::start().await;
    let client = broker(&fake).await;
    let target = [
        OwnedDef {
            entity_id: "automation.ab_door_night".into(),
            config: chime_then_arm(),
        },
        OwnedDef {
            entity_id: CHIME.into(),
            config: json!({"alias": "Chime", "sequence": [{"delay": 1}]}),
        },
        OwnedDef {
            entity_id: ARMED.into(),
            config: json!({"name": "Armed"}),
        },
    ];
    let owns = ["automation.ab_door_night", CHIME, ARMED];
    let page = b"<!doctype html><html><head></head><body>door</body></html>".to_vec();
    let baselines = BTreeMap::new();
    let opts = OwnedOptions {
        registry_wait: Duration::from_secs(2),
        ..OwnedOptions::default()
    };
    let published = publish_version(
        &client,
        PublishJob {
            request: door_request(1, &owns, vec![]),
            page: &page,
            target: &target,
            current: &[],
            baselines: &baselines,
            missing: &[],
        },
        &opts,
    )
    .await
    .unwrap();
    assert_eq!(published.owned.len(), 3);
    assert_eq!(
        automation(&fake, "automation.ab_door_night").unwrap()["actions"],
        chime_then_arm()["actions"]
    );
    // What the judge was told the app owns when it judged the automation: the three items,
    // under the entity ids Home Assistant gave them.
    let judged = fake.received("ws", "app_builder/admin/judge");
    let last = judged
        .iter()
        .rfind(|j| j["effect"]["config"]["actions"] == chime_then_arm()["actions"])
        .expect("the automation was judged");
    let mut told: Vec<&str> = last["owned"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["entity_id"].as_str())
        .collect();
    told.sort_unstable();
    let mut want = owns.to_vec();
    want.sort_unstable();
    assert_eq!(told, want);
}

/// The stand-in judge honours `owned` as the integration's does: the integration's answers on the
/// same messages (`tests/fixtures/judge_owns.json`, which `tests/test_judge.py` writes and checks).
#[tokio::test(flavor = "multi_thread")]
async fn the_stand_in_judge_takes_owned_records_as_the_integrations_judge_does() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures/judge_owns.json");
    let cases: Vec<Value> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(cases.len(), 5);
    for case in cases {
        let registry = case["registry"].as_array().unwrap().clone();
        let fake = Fake::start_with(|s| s.registry = registry).await;
        let ha = ha::HaClient::connect(&fake.endpoint(Mode::Supervisor), ha::WsOptions::default())
            .await
            .unwrap();
        let mut message = case["message"].clone();
        message["type"] = json!("app_builder/admin/judge");
        let answer = ha.ws().command(message).await.unwrap();
        let has = |row: &str, item: &str| {
            answer["needs"][row]
                .as_array()
                .is_some_and(|items| items.iter().any(|i| i == item))
        };
        let name = &case["name"];
        assert_eq!(answer["allowed"], case["allowed"], "{name}: {answer}");
        assert_eq!(
            json!(has("sensitive", CHIME)),
            case["script_needs_a_grant"],
            "{name}: {answer}"
        );
    }
}

/// A record a publish names binds as Home Assistant binds an entity to its item, so
/// the app's own entity paired with a person's automation is judged as that automation, under
/// the entity id Home Assistant has for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_record_that_pairs_the_apps_entity_with_a_persons_item_is_judged_as_that_item() {
    let fake = Fake::start_with(a_home).await;
    let client = broker(&fake).await;
    let own = OwnedWrite::ConfigCreate {
        entity_id: "automation.ab_door_night".into(),
        kind: ConfigKind::Automation,
        config: json!({"alias": "Ab door night", "triggers": [], "actions": []}),
    };
    client.owned_write(&app(), &own).await.unwrap();
    let page = b"<!doctype html><html><head></head><body>door</body></html>".to_vec();
    let upload = ha::upload_page(&client, &page).await.unwrap();
    // Granted the app's own entity and the lock the person's automation locks.
    let mut request = door_request(
        1,
        &["automation.ab_door_night"],
        vec![grant("automation.ab_door_night"), grant(LOCK)],
    );
    request.owned = vec![OwnedRecord {
        entity_id: "automation.ab_door_night".into(),
        kind: "automation".into(),
        unique_id: "locks_at_night".into(),
        item_id: "locks_at_night".into(),
        instance: None,
    }];
    let error = client.admin_publish(&request, &upload).await.unwrap_err();
    let Error::GrantNeeded { needs, .. } = error else {
        panic!("the claim was answered {error}");
    };
    assert_eq!(needs.sensitive, ["automation.locks_at_night"], "{needs:?}");
    assert!(fake.with(|s| s.apps.is_empty()), "the claim was published");
}

/// A change names its item, and the entity it is judged under is the one Home
/// Assistant has for that item: a helper update that names an app's-looking entity with a
/// person's helper is judged as the person's helper.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_is_judged_under_the_entity_of_its_item_not_the_name_it_carries() {
    let fake = Fake::start_with(a_home).await;
    let client = broker(&fake).await;
    let mut scope = app();
    scope.manifest = json!({"access": {"sensitive": ["input_boolean.ab_door_guest"]}});
    scope.grants = vec![grant("input_boolean.ab_door_guest")];
    let update = OwnedWrite::HelperUpdate {
        entity_id: "input_boolean.ab_door_guest".into(),
        domain: HelperDomain::InputBoolean,
        item_id: "guest_mode".into(),
        config: json!({"name": "Away"}),
    };
    let error = client.owned_write(&scope, &update).await.unwrap_err();
    let Error::GrantNeeded { needs, .. } = error else {
        panic!("the update was answered {error}");
    };
    assert_eq!(needs.sensitive, ["input_boolean.guest_mode"], "{needs:?}");
    assert_eq!(
        fake.with(|s| s.helpers["input_boolean"][0]["name"].clone()),
        "Guest mode",
        "the person's helper was changed"
    );
}

/// What the broker made for an app is kept in its own state, so after a prune that
/// failed and a restart of the broker, the stale item is still the app's and its removal runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_stale_item_left_by_a_failed_prune_is_removed_after_a_restart() {
    let fake = Fake::start().await;
    let state = tempfile::tempdir().unwrap();
    std::fs::set_permissions(
        state.path(),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let dir = state.path().to_path_buf();
    let restarted = || {
        let dir = dir.clone();
        let endpoint = fake.endpoint(Mode::Supervisor);
        async move {
            let kept = rootfs::blocking::run(move || ha::broker::Kept::open(&dir))
                .await
                .unwrap();
            assert_eq!(kept.fault(), None);
            let client = ha::broker::in_process_kept(endpoint, kept).unwrap();
            client.connect().await.unwrap();
            client
        }
    };
    let page = b"<!doctype html><html><head></head><body>door</body></html>".to_vec();
    let opts = OwnedOptions {
        registry_wait: Duration::from_secs(2),
        ..OwnedOptions::default()
    };
    let wait = [OwnedDef {
        entity_id: "timer.ab_door_wait".into(),
        config: json!({"name": "Wait", "duration": "0:05:00"}),
    }];
    let baselines = BTreeMap::new();
    let first = publish_version(
        &restarted().await,
        PublishJob {
            request: door_request(1, &["timer.ab_door_wait"], vec![]),
            page: &page,
            target: &wait,
            current: &[],
            baselines: &baselines,
            missing: &[],
        },
        &opts,
    )
    .await
    .unwrap();
    // The next version drops the timer, and Home Assistant fails its removal.
    fake.with(|s| s.undeletable = vec!["timer.ab_door_wait".into()]);
    let second = publish_version(
        &restarted().await,
        PublishJob {
            request: door_request(2, &[], vec![]),
            page: &page,
            target: &[],
            current: &first.owned,
            baselines: &first.baselines,
            missing: &[],
        },
        &opts,
    )
    .await
    .unwrap();
    assert_eq!(second.stale.len(), 1, "the control: the prune failed");
    fake.with(|s| s.undeletable.clear());
    // After a restart, the integration's record no longer names the timer; the broker's does.
    ha::unpublish_app(&restarted().await, "door", "u-admin", &second.stale)
        .await
        .unwrap();
    assert!(fake.with(|s| s.helpers.get("timer").is_none_or(Vec::is_empty)));
    assert!(fake.with(|s| s.apps.is_empty()));
}

/// An owned write is not started after the moment the builder gave, so a builder
/// that stopped waiting can undo what came before without the write landing after the undo.
#[tokio::test(flavor = "multi_thread")]
async fn an_owned_write_past_its_start_by_is_not_made() {
    let fake = Fake::start().await;
    let client = broker(&fake).await;
    let create = |start_by: u64| {
        serde_json::to_vec(&ha::broker::Op::OwnedWrite {
            app: app(),
            write: OwnedWrite::HelperCreate {
                entity_id: "timer.ab_door_wait".into(),
                domain: HelperDomain::Timer,
                config: json!({"name": "Wait"}),
            },
            start_by,
        })
        .unwrap()
    };
    let error = client.call_untyped(&create(0)).await.unwrap_err();
    assert!(
        matches!(&error, Error::Refused(why) if why.contains("last moment")),
        "{error}"
    );
    assert!(
        fake.with(|s| s.helpers.get("timer").is_none_or(Vec::is_empty)),
        "the late write was made"
    );
    // The control: the same write in time is made.
    client.call_untyped(&create(u64::MAX)).await.unwrap();
    assert!(fake.with(|s| s.helpers.get("timer").is_some_and(|t| t.len() == 1)));
}
