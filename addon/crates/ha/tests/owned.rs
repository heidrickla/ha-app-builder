#![allow(clippy::disallowed_methods)]
mod common;

use std::collections::BTreeMap;
use std::time::Duration;

use common::Fake;
use ha::{
    Access, Error, HaClient, HomeAssistant, Mode, OwnedDef, OwnedOptions, OwnedRecord, PublishJob,
    PublishRequest, WsOptions, apply, create_owned, publish_version, read_back, unpublish_app,
};
use serde_json::{Value, json};

fn fast() -> WsOptions {
    WsOptions {
        command_timeout: Duration::from_secs(3),
        reconnect_min: Duration::from_millis(40),
        ..WsOptions::default()
    }
}

fn opts() -> OwnedOptions {
    OwnedOptions {
        registry_wait: Duration::from_millis(400),
        ..OwnedOptions::default()
    }
}

async fn client(fake: &Fake) -> HaClient {
    HaClient::connect(&fake.endpoint(Mode::Supervisor), fast())
        .await
        .unwrap()
}

fn timer(name: &str, duration: &str) -> OwnedDef {
    OwnedDef {
        entity_id: format!("timer.ab_laundry_{name}"),
        config: json!({"name": name, "duration": duration}),
    }
}

fn automation() -> OwnedDef {
    OwnedDef {
        entity_id: "automation.ab_laundry_done".into(),
        config: json!({"alias": "Laundry done", "description": "", "triggers": [], "conditions": [], "actions": [], "mode": "single"}),
    }
}

fn request(owned: Vec<OwnedRecord>) -> PublishRequest {
    PublishRequest {
        app_id: "laundry".into(),
        version: 2,
        name: "Laundry".into(),
        icon: "mdi:washing-machine".into(),
        manifest: json!({"schema": 1, "access": {"owns": []}}),
        grants: vec![],
        access: Access::Admins,
        users: vec![],
        owned,
        acting_user_id: "u-admin".into(),
    }
}

fn page() -> Vec<u8> {
    b"<!doctype html><html><head></head><body>laundry</body></html>".to_vec()
}

fn entity_ids(fake: &Fake) -> Vec<String> {
    fake.with(|s| {
        s.registry
            .iter()
            .map(|e| e["entity_id"].as_str().unwrap().to_owned())
            .collect()
    })
}

#[tokio::test]
async fn a_helper_is_created_and_renamed_to_the_owned_id() {
    let fake = Fake::start().await;
    let ha = client(&fake).await;
    let created = create_owned(&ha, &timer("washer", "0:45:00"), &opts())
        .await
        .unwrap();
    assert_eq!(created.record.entity_id, "timer.ab_laundry_washer");
    assert_eq!(created.record.kind, "timer");
    assert_eq!(created.record.unique_id, "washer");
    assert_eq!(created.record.item_id, "washer");
    assert_eq!(created.baseline["duration"], "0:45:00");

    // Home Assistant named it timer.washer; the registry was asked to rename it.
    let renames = fake.received("ws", "config/entity_registry/update");
    assert_eq!(renames.len(), 1);
    assert_eq!(
        (
            renames[0]["entity_id"].as_str(),
            renames[0]["new_entity_id"].as_str()
        ),
        (Some("timer.washer"), Some("timer.ab_laundry_washer"))
    );
    assert_eq!(entity_ids(&fake), ["timer.ab_laundry_washer"]);
    // The id was checked free first.
    assert_eq!(fake.received("ws", "config/entity_registry/get").len(), 1);
}

#[tokio::test]
async fn a_slow_registry_is_waited_for() {
    let fake = Fake::start_with(|s| s.registry_delay = Duration::from_millis(150)).await;
    let ha = client(&fake).await;
    let created = create_owned(
        &ha,
        &timer("slow", "0:05:00"),
        &OwnedOptions {
            registry_wait: Duration::from_secs(3),
            ..OwnedOptions::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(created.record.entity_id, "timer.ab_laundry_slow");
}

#[tokio::test]
async fn an_automation_goes_through_the_config_api_and_is_renamed() {
    let fake = Fake::start().await;
    let ha = client(&fake).await;
    let created = create_owned(&ha, &automation(), &opts()).await.unwrap();
    assert_eq!(created.record.kind, "automation");
    // Made under an id the create picks: `ab_` and a 32-digit nonce.
    let id = created.record.item_id.clone();
    let nonce = id.strip_prefix("ab_").unwrap();
    assert!(
        nonce.len() == 32 && nonce.bytes().all(|b| b.is_ascii_hexdigit()),
        "{id}"
    );
    assert_eq!(created.record.unique_id, id);
    assert_eq!(
        fake.received("rest", &format!("POST config/automation/{id}"))
            .len(),
        1
    );
    // The fake names an automation after its alias.
    let renames = fake.received("ws", "config/entity_registry/update");
    assert_eq!(renames[0]["entity_id"], "automation.laundry_done");
    assert_eq!(created.baseline["alias"], "Laundry done");
    assert_eq!(entity_ids(&fake), ["automation.ab_laundry_done"]);
}

#[tokio::test]
async fn a_missing_automations_include_deletes_what_was_created_and_says_why() {
    let fake = Fake::start_with(|s| s.include_automations = false).await;
    let ha = client(&fake).await;
    let error = create_owned(
        &ha,
        &automation(),
        &OwnedOptions {
            registry_wait: Duration::from_millis(300),
            ..OwnedOptions::default()
        },
    )
    .await
    .unwrap_err();
    assert!(
        matches!(error, Error::AutomationsNotIncluded { .. }),
        "{error:?}"
    );
    assert!(error.to_string().contains("automations.yaml"));
    let sent = fake.names("rest");
    let made: Vec<_> = sent
        .iter()
        .filter_map(|n| n.strip_prefix("POST config/automation/"))
        .collect();
    let deleted: Vec<_> = sent
        .iter()
        .filter_map(|n| n.strip_prefix("DELETE config/automation/"))
        .collect();
    assert_eq!(made.len(), 1, "{sent:?}");
    assert_eq!(deleted, made, "{sent:?}");
    assert!(
        fake.with(|s| s.automations.is_empty()),
        "nothing is left behind"
    );
}

#[tokio::test]
async fn an_id_that_belongs_to_someone_else_is_a_conflict() {
    let fake = Fake::start_with(|s| {
        s.states.push(
            json!({"entity_id": "timer.ab_laundry_washer", "state": "idle", "attributes": {}}),
        );
    })
    .await;
    let ha = client(&fake).await;
    let error = create_owned(&ha, &timer("washer", "0:45:00"), &opts())
        .await
        .unwrap_err();
    assert!(matches!(error, Error::OwnedConflict { .. }), "{error:?}");
    assert!(
        fake.received("ws", "timer/create").is_empty(),
        "nothing was created"
    );
}

#[tokio::test]
async fn kinds_outside_the_owned_set_are_refused() {
    let fake = Fake::start().await;
    let ha = client(&fake).await;
    let def = OwnedDef {
        entity_id: "light.ab_laundry_lamp".into(),
        config: json!({}),
    };
    assert!(matches!(
        create_owned(&ha, &def, &opts()).await,
        Err(Error::UnsupportedKind(_))
    ));
}

#[tokio::test]
async fn a_failed_publish_undoes_the_helpers_it_created() {
    let fake = Fake::start_with(|s| s.fail_publish = true).await;
    let ha = client(&fake).await;
    let target = [
        timer("washer", "0:45:00"),
        timer("dryer", "1:00:00"),
        automation(),
    ];
    let baselines = BTreeMap::new();
    let error = publish_version(
        &ha,
        PublishJob {
            request: request(vec![]),
            page: &page(),
            target: &target,
            current: &[],
            baselines: &baselines,
            missing: &[],
        },
        &opts(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code(), Some("invalid_manifest"));
    assert!(entity_ids(&fake).is_empty(), "{:?}", entity_ids(&fake));
    assert!(fake.with(|s| s.helpers.get("timer").is_none_or(Vec::is_empty)));
    assert!(fake.with(|s| s.automations.is_empty()));
    assert_eq!(fake.received("ws", "timer/delete").len(), 2);
    assert!(fake.with(|s| s.apps.is_empty()));
}

#[tokio::test]
async fn a_failure_midway_through_creating_undoes_the_earlier_ones() {
    let fake = Fake::start_with(|s| s.include_automations = false).await;
    let ha = client(&fake).await;
    let target = [timer("washer", "0:45:00"), automation()];
    let error = apply(
        &ha,
        &[],
        &BTreeMap::new(),
        &[],
        &target,
        &OwnedOptions {
            registry_wait: Duration::from_millis(300),
            ..OwnedOptions::default()
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(error, Error::AutomationsNotIncluded { .. }));
    assert!(entity_ids(&fake).is_empty());
}

#[tokio::test]
async fn publish_reconciles_creates_updates_and_removes_only_afterwards() {
    let fake = Fake::start().await;
    let ha = client(&fake).await;
    // Version 1 owns the washer timer and the dryer timer.
    let v1 = [timer("washer", "0:45:00"), timer("dryer", "1:00:00")];
    let first = publish_version(
        &ha,
        PublishJob {
            request: request(vec![]),
            page: &page(),
            target: &v1,
            current: &[],
            baselines: &BTreeMap::new(),
            missing: &[],
        },
        &opts(),
    )
    .await
    .unwrap();
    assert_eq!(first.owned.len(), 2);
    assert_eq!(
        first.record.owned, first.owned,
        "the integration got the records"
    );
    assert!(first.stale.is_empty());

    // Version 2 keeps the washer with a longer duration, drops the dryer, adds the automation.
    let v2 = [timer("washer", "0:50:00"), automation()];
    let order_mark = fake.with(|s| s.received.len());
    let second = publish_version(
        &ha,
        PublishJob {
            request: request(vec![]),
            page: &page(),
            target: &v2,
            current: &first.owned,
            baselines: &first.baselines,
            missing: &[],
        },
        &opts(),
    )
    .await
    .unwrap();
    let ids: Vec<&str> = second.owned.iter().map(|r| r.entity_id.as_str()).collect();
    assert_eq!(
        ids,
        ["timer.ab_laundry_washer", "automation.ab_laundry_done"]
    );
    assert_eq!(
        second.baselines["timer.ab_laundry_washer"]["duration"],
        "0:50:00"
    );
    let mut now = entity_ids(&fake);
    now.sort();
    assert_eq!(
        now,
        ["automation.ab_laundry_done", "timer.ab_laundry_washer"]
    );

    // The dryer was deleted only after the publish went through.
    let names: Vec<String> = fake.with(|s| {
        s.received[order_mark..]
            .iter()
            .map(|r| r.name.clone())
            .collect()
    });
    let publish_at = names
        .iter()
        .position(|n| n == "app_builder/admin/publish")
        .unwrap();
    let delete_at = names.iter().position(|n| n == "timer/delete").unwrap();
    assert!(delete_at > publish_at, "{names:?}");
    assert_eq!(fake.received("ws", "timer/update").len(), 1);
}

#[tokio::test]
async fn an_unchanged_owned_entity_is_not_rewritten() {
    let fake = Fake::start().await;
    let ha = client(&fake).await;
    let target = [timer("washer", "0:45:00")];
    let first = apply(&ha, &[], &BTreeMap::new(), &[], &target, &opts())
        .await
        .unwrap();
    let again = apply(&ha, &first.records, &first.baselines, &[], &target, &opts())
        .await
        .unwrap();
    assert!(again.created.is_empty() && again.extras.is_empty());
    assert!(fake.received("ws", "timer/update").is_empty());
}

#[tokio::test]
async fn rollback_puts_the_older_set_back() {
    let fake = Fake::start().await;
    let ha = client(&fake).await;
    // Live is version 2 (washer + automation); roll back to version 1 (washer 0:45 + dryer).
    let live = apply(
        &ha,
        &[],
        &BTreeMap::new(),
        &[],
        &[timer("washer", "0:50:00"), automation()],
        &opts(),
    )
    .await
    .unwrap();
    let v1 = [timer("washer", "0:45:00"), timer("dryer", "1:00:00")];
    let published = publish_version(
        &ha,
        PublishJob {
            request: request(vec![]),
            page: &page(),
            target: &v1,
            current: &live.records,
            baselines: &live.baselines,
            missing: &[],
        },
        &opts(),
    )
    .await
    .unwrap();
    assert_eq!(
        published.baselines["timer.ab_laundry_washer"]["duration"],
        "0:45:00"
    );
    let mut now = entity_ids(&fake);
    now.sort();
    assert_eq!(now, ["timer.ab_laundry_dryer", "timer.ab_laundry_washer"]);
    assert!(fake.with(|s| s.automations.is_empty()));
}

#[tokio::test]
async fn a_missing_entity_is_created_again() {
    let fake = Fake::start().await;
    let ha = client(&fake).await;
    let target = [timer("washer", "0:45:00")];
    let first = apply(&ha, &[], &BTreeMap::new(), &[], &target, &opts())
        .await
        .unwrap();
    // Someone deleted it in Home Assistant.
    ha.helper_delete("timer", "washer").await.unwrap();
    let again = apply(
        &ha,
        &first.records,
        &first.baselines,
        &["timer.ab_laundry_washer".to_owned()],
        &target,
        &opts(),
    )
    .await
    .unwrap();
    assert_eq!(again.created.len(), 1);
    assert_eq!(entity_ids(&fake), ["timer.ab_laundry_washer"]);
}

#[tokio::test]
async fn read_back_sees_edits_renames_and_deletions() {
    let fake = Fake::start().await;
    let ha = client(&fake).await;
    let target = [timer("washer", "0:45:00"), automation()];
    let applied = apply(&ha, &[], &BTreeMap::new(), &[], &target, &opts())
        .await
        .unwrap();
    let timer_rec = applied.records[0].clone();
    let auto_rec = applied.records[1].clone();

    let same = read_back(&ha, &timer_rec, applied.baselines.get(&timer_rec.entity_id))
        .await
        .unwrap();
    assert!(same.change.is_unchanged());

    // Edited in Home Assistant's own editor.
    ha.helper_update("timer", "washer", &json!({"duration": "2:00:00"}))
        .await
        .unwrap();
    let edited = read_back(&ha, &timer_rec, applied.baselines.get(&timer_rec.entity_id))
        .await
        .unwrap();
    assert!(edited.change.config_changed && !edited.change.missing);
    assert_eq!(edited.config.unwrap()["duration"], "2:00:00");

    // Renamed in the entity registry.
    ha.registry_rename("automation.ab_laundry_done", "automation.laundry_finished")
        .await
        .unwrap();
    let renamed = read_back(&ha, &auto_rec, applied.baselines.get(&auto_rec.entity_id))
        .await
        .unwrap();
    assert_eq!(
        renamed.change.renamed_to.as_deref(),
        Some("automation.laundry_finished")
    );
    assert!(!renamed.change.config_changed);

    // Deleted.
    ha.config_item_delete(ha::ConfigKind::Automation, &auto_rec.item_id)
        .await
        .unwrap();
    let gone = read_back(&ha, &auto_rec, applied.baselines.get(&auto_rec.entity_id))
        .await
        .unwrap();
    assert!(gone.change.missing);
}

#[tokio::test]
async fn unpublish_removes_the_owned_entities_then_the_app() {
    let fake = Fake::start().await;
    let ha = client(&fake).await;
    let target = [timer("washer", "0:45:00"), automation()];
    let published = publish_version(
        &ha,
        PublishJob {
            request: request(vec![]),
            page: &page(),
            target: &target,
            current: &[],
            baselines: &BTreeMap::new(),
            missing: &[],
        },
        &opts(),
    )
    .await
    .unwrap();
    unpublish_app(&ha, "laundry", "u-admin", &published.owned)
        .await
        .unwrap();
    assert!(entity_ids(&fake).is_empty());
    assert!(fake.with(|s| s.apps.is_empty()));
    let names = fake.names("ws");
    assert!(
        names.iter().position(|n| n == "timer/delete")
            < names
                .iter()
                .position(|n| n == "app_builder/admin/unpublish")
    );
}

#[tokio::test]
async fn unpublish_stops_when_an_entity_cannot_be_removed() {
    let fake = Fake::start().await;
    let ha = client(&fake).await;
    let target = [timer("washer", "0:45:00"), timer("dryer", "1:00:00")];
    let published = publish_version(
        &ha,
        PublishJob {
            request: request(vec![]),
            page: &page(),
            target: &target,
            current: &[],
            baselines: &BTreeMap::new(),
            missing: &[],
        },
        &opts(),
    )
    .await
    .unwrap();
    fake.with(|s| s.undeletable.push("timer.ab_laundry_dryer".into()));
    let error = unpublish_app(&ha, "laundry", "u-admin", &published.owned)
        .await
        .unwrap_err();
    assert!(
        matches!(&error, Error::RemoveFailed(ids) if ids == &["timer.ab_laundry_dryer"]),
        "{error:?}"
    );
    assert!(
        fake.received("ws", "app_builder/admin/unpublish")
            .is_empty(),
        "the app stays published"
    );
    assert!(fake.with(|s| s.apps.contains_key("laundry")));
    let _: Value = json!(null);
}

async fn published_v1(ha: &HaClient) -> ha::Published {
    publish_version(
        ha,
        PublishJob {
            request: request(vec![]),
            page: &page(),
            target: &[timer("washer", "0:45:00")],
            current: &[],
            baselines: &BTreeMap::new(),
            missing: &[],
        },
        &opts(),
    )
    .await
    .unwrap()
}

async fn publish_v2(ha: &HaClient, first: &ha::Published) -> Result<ha::Published, Error> {
    publish_version(
        ha,
        PublishJob {
            request: request(vec![]),
            page: &page(),
            target: &[timer("washer", "0:50:00")],
            current: &first.owned,
            baselines: &first.baselines,
            missing: &[],
        },
        &opts(),
    )
    .await
}

fn washer_duration(fake: &Fake) -> Value {
    fake.with(|s| s.helpers["timer"][0]["duration"].clone())
}

#[tokio::test]
async fn a_failed_publish_puts_an_updated_entity_back() {
    let fake = Fake::start().await;
    let ha = client(&fake).await;
    let first = published_v1(&ha).await;
    fake.with(|s| s.fail_publish = true);
    let error = publish_v2(&ha, &first).await.unwrap_err();
    assert_eq!(error.code(), Some("invalid_manifest"));
    assert_eq!(washer_duration(&fake), "0:45:00");
    assert_eq!(fake.received("ws", "timer/update").len(), 2);
}

#[tokio::test]
async fn a_failed_restore_is_not_hidden_and_the_publish_error_stays() {
    let fake = Fake::start().await;
    let ha = client(&fake).await;
    let first = published_v1(&ha).await;
    fake.with(|s| {
        s.fail_publish = true;
        s.fail_helper_update_after = Some(1);
    });
    let error = publish_v2(&ha, &first).await.unwrap_err();
    assert_eq!(
        error.code(),
        Some("invalid_manifest"),
        "the caller sees why the publish failed"
    );
    assert_eq!(
        washer_duration(&fake),
        "0:50:00",
        "the restore failed, so the update stays; it is logged"
    );
}

#[tokio::test]
async fn a_failed_update_midway_puts_the_earlier_updates_back() {
    let fake = Fake::start().await;
    let ha = client(&fake).await;
    let v1 = [timer("washer", "0:45:00"), timer("dryer", "1:00:00")];
    let first = apply(&ha, &[], &BTreeMap::new(), &[], &v1, &opts())
        .await
        .unwrap();
    fake.with(|s| s.fail_helper_update_after = Some(1));
    let v2 = [timer("washer", "0:50:00"), timer("dryer", "1:30:00")];
    apply(&ha, &first.records, &first.baselines, &[], &v2, &opts())
        .await
        .unwrap_err();
    let durations: Vec<Value> = fake.with(|s| {
        s.helpers["timer"]
            .iter()
            .map(|t| t["duration"].clone())
            .collect()
    });
    assert_eq!(durations, ["0:45:00", "1:00:00"]);
}
