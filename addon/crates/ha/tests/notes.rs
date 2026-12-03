//! What the HA broker keeps of what each app owns: the
//! record of a create is durable before Home Assistant is asked, a create is adopted only
//! through its nonce, an item is the app's only while its live registry entry carries the mark
//! noted when the broker made it or the integration's record names, and notes the broker cannot
//! keep stop every owned create and removal with an error, never a grant request.
#![allow(clippy::disallowed_methods)]
mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{Fake, Hang};
use ha::broker::{Client, Kept, in_process, in_process_kept};
use ha::{
    Access, AppScope, ConfigKind, Error, HelperDomain, HomeAssistant as _, Mode, OwnedDef,
    OwnedOptions, OwnedWrite, PublishJob, PublishRequest, create_owned, publish_version,
};
use serde_json::{Value, json};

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

fn opts() -> OwnedOptions {
    OwnedOptions {
        registry_wait: Duration::from_secs(2),
        app: Some(app()),
        ..OwnedOptions::default()
    }
}

fn wait_def(entity_id: &str) -> OwnedDef {
    OwnedDef {
        entity_id: entity_id.into(),
        config: json!({"name": "Wait", "duration": "0:05:00"}),
    }
}

fn create_timer(entity_id: &str) -> OwnedWrite {
    OwnedWrite::HelperCreate {
        entity_id: entity_id.into(),
        domain: HelperDomain::Timer,
        config: json!({"name": "Wait", "duration": "0:05:00"}),
    }
}

fn delete_timer(item_id: &str) -> OwnedWrite {
    OwnedWrite::HelperDelete {
        entity_id: format!("timer.{item_id}"),
        domain: HelperDomain::Timer,
        item_id: item_id.into(),
    }
}

/// A person's things the app does not own, each of them sensitive to the stand-in judge.
fn a_home(s: &mut ha::testing::FakeState) {
    s.sensitive = vec!["lock.front_door".into(), "automation.alarm_disarm".into()];
    s.registry.push(json!({
        "entity_id": "automation.locks_at_night", "platform": "automation",
        "unique_id": "locks_at_night", "options": {"app_builder": {"instance": "f".repeat(32)}},
    }));
    s.automations.insert(
        "locks_at_night".into(),
        json!({"id": "locks_at_night", "alias": "Locks at night", "actions": []}),
    );
}

/// A state directory of the broker's own: closed to everyone else.
fn state_dir() -> (tempfile::TempDir, PathBuf) {
    let state = tempfile::tempdir().unwrap();
    let dir = state.path().join("broker");
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    (state, dir)
}

async fn opened(dir: &Path, tune: impl FnOnce(Kept) -> Kept) -> Kept {
    let dir = dir.to_path_buf();
    let kept = rootfs::blocking::run(move || Kept::open(&dir))
        .await
        .unwrap();
    tune(kept)
}

async fn served(fake: &Fake, kept: Kept) -> Client {
    let client = in_process_kept(fake.endpoint(Mode::Supervisor), kept).unwrap();
    client.connect().await.unwrap();
    client
}

fn notes(dir: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(dir.join("owned.json")).unwrap()).unwrap()
}

fn timers(fake: &Fake) -> Vec<Value> {
    fake.with(|s| s.helpers.get("timer").cloned().unwrap_or_default())
}

fn asked(fake: &Fake, name: &str) -> usize {
    fake.names("ws")
        .iter()
        .chain(fake.names("rest").iter())
        .filter(|n| n.as_str() == name)
        .count()
}

fn is_ledger(error: &Error) -> bool {
    matches!(error, Error::Ledger(_))
}

/// Notes the broker cannot write stop the create before Home Assistant is asked,
/// with an error that says why, and every later owned write too; reads go on.
#[tokio::test(flavor = "multi_thread")]
async fn a_create_the_broker_cannot_note_is_never_sent_and_says_why() {
    let fake = Fake::start().await;
    let (_state, dir) = state_dir();
    let client = served(&fake, opened(&dir, |k| k).await).await;
    // The notes file cannot be replaced: a directory holds its name. (The suite runs as root,
    // which a mode does not stop.)
    std::fs::create_dir(dir.join("owned.json")).unwrap();
    let error = client
        .owned_write(&app(), &create_timer("timer.ab_door_wait"))
        .await
        .unwrap_err();
    assert!(is_ledger(&error), "{error}");
    assert!(error.to_string().contains("owned.json"), "{error}");
    assert_eq!(asked(&fake, "timer/create"), 0, "the create was sent");
    // Every later write stops at once, and reads go on.
    std::fs::remove_dir(dir.join("owned.json")).unwrap();
    let error = client
        .owned_write(&app(), &create_timer("timer.ab_door_wait"))
        .await
        .unwrap_err();
    assert!(is_ledger(&error), "{error}");
    assert_eq!(asked(&fake, "timer/create"), 0);
    client.states().await.unwrap();
}

/// A state directory replaced under the broker would hold notes the next broker
/// never reads, so the broker writes none there and makes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_notes_directory_replaced_under_the_broker_stops_its_creates() {
    let fake = Fake::start().await;
    let (_state, dir) = state_dir();
    let client = served(&fake, opened(&dir, |k| k).await).await;
    std::fs::rename(&dir, dir.with_file_name("moved")).unwrap();
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let error = client
        .owned_write(&app(), &create_timer("timer.ab_door_wait"))
        .await
        .unwrap_err();
    assert!(
        is_ledger(&error) && error.to_string().contains("no longer the directory"),
        "{error}"
    );
    assert_eq!(asked(&fake, "timer/create"), 0, "the create was sent");
    assert!(!dir.join("owned.json").exists());
}

fn door_request(version: u32, owns: &[&str]) -> PublishRequest {
    PublishRequest {
        app_id: "door".into(),
        version,
        name: "Door".into(),
        icon: "mdi:door".into(),
        manifest: json!({"schema": 1, "access": {"owns": owns}}),
        grants: vec![],
        access: Access::Admins,
        users: vec![],
        owned: vec![],
        acting_user_id: "u-admin".into(),
    }
}

/// A torn notes file is never read as no notes. The broker makes and
/// removes nothing and says why; once the file is gone, the items the integration's record
/// names with their marks are the app's again, and its removal runs without a grant.
#[tokio::test(flavor = "multi_thread")]
async fn torn_notes_stop_owned_writes_until_fixed_and_the_apps_items_stay_removable() {
    let fake = Fake::start().await;
    let (_state, dir) = state_dir();
    let page = b"<!doctype html><html><head></head><body>door</body></html>".to_vec();
    let baselines = std::collections::BTreeMap::new();
    let published = publish_version(
        &served(&fake, opened(&dir, |k| k).await).await,
        PublishJob {
            request: door_request(1, &["timer.ab_door_wait"]),
            page: &page,
            target: &[wait_def("timer.ab_door_wait")],
            current: &[],
            baselines: &baselines,
            missing: &[],
        },
        &opts(),
    )
    .await
    .unwrap();
    let item_id = published.owned[0].item_id.clone();
    let whole = std::fs::read(dir.join("owned.json")).unwrap();
    std::fs::write(dir.join("owned.json"), &whole[..whole.len() / 2]).unwrap();

    let kept = opened(&dir, |k| k).await;
    assert!(kept.fault().is_some_and(|f| f.contains("does not parse")));
    let client = served(&fake, kept).await;
    let removal = OwnedWrite::HelperDelete {
        entity_id: "timer.ab_door_wait".into(),
        domain: HelperDomain::Timer,
        item_id: item_id.clone(),
    };
    let error = client.owned_write(&app(), &removal).await.unwrap_err();
    assert!(is_ledger(&error), "{error}");
    let error = client
        .owned_write(&app(), &create_timer("timer.ab_door_other"))
        .await
        .unwrap_err();
    assert!(is_ledger(&error), "{error}");
    assert_eq!(timers(&fake).len(), 1, "an owned item was removed or made");
    client.states().await.unwrap();

    std::fs::remove_file(dir.join("owned.json")).unwrap();
    let client = served(&fake, opened(&dir, |k| k).await).await;
    client.owned_write(&app(), &removal).await.unwrap();
    assert!(timers(&fake).is_empty());
}

/// A broker killed after it noted its intent and before Home Assistant got the
/// create leaves the intent; a later broker keeps it while the create could still land, and
/// drops it once it cannot.
#[tokio::test(flavor = "multi_thread")]
async fn a_broker_killed_before_its_create_leaves_an_intent_that_is_dropped_later() {
    let fake = Fake::start_with(|s| s.hang_create = Some(Hang::BeforeMade)).await;
    let (_state, dir) = state_dir();
    let hung = fake.with(|s| s.hung.clone());
    let client = served(&fake, opened(&dir, |k| k).await).await;
    let create = tokio::spawn(async move {
        client
            .owned_write(&app(), &create_timer("timer.ab_door_wait"))
            .await
    });
    hung.notified().await;
    create.abort();
    let held = notes(&dir);
    assert_eq!(held["apps"]["door"]["intents"].as_array().unwrap().len(), 1);
    assert!(timers(&fake).is_empty());

    // A later broker, with the create still possibly on its way: the intent stays.
    let client = served(&fake, opened(&dir, |k| k).await).await;
    create_owned(&client, &wait_def("timer.ab_door_bell"), &opts())
        .await
        .unwrap();
    let held = notes(&dir);
    assert_eq!(held["apps"]["door"]["intents"].as_array().unwrap().len(), 1);
    assert_eq!(held["apps"]["door"]["made"].as_array().unwrap().len(), 1);
    // Past the time a create can take, nothing made it: the intent goes.
    let client = served(
        &fake,
        opened(&dir, |k| k.with_inflight(Duration::ZERO)).await,
    )
    .await;
    create_owned(&client, &wait_def("timer.ab_door_hall"), &opts())
        .await
        .unwrap();
    let held = notes(&dir);
    assert_eq!(held["apps"]["door"]["intents"], json!([]));
    assert_eq!(held["apps"]["door"]["made"].as_array().unwrap().len(), 2);
}

/// A broker killed after Home Assistant made the item and before its made note
/// leaves the intent, and a later broker finds the item the app's: its removal runs without
/// a grant, for a helper and for an automation, while a person's automation still needs one.
#[tokio::test(flavor = "multi_thread")]
async fn a_broker_killed_after_its_create_finds_the_item_the_apps() {
    let fake = Fake::start_with(a_home).await;
    let (_state, dir) = state_dir();
    let hung = fake.with(|s| s.hung.clone());
    let night = OwnedWrite::ConfigCreate {
        entity_id: "automation.ab_door_night".into(),
        kind: ConfigKind::Automation,
        config: json!({"alias": "Ab door night", "triggers": [], "conditions": [], "actions": []}),
    };
    for write in [create_timer("timer.ab_door_wait"), night] {
        fake.with(|s| s.hang_create = Some(Hang::AfterMade));
        let client = served(&fake, opened(&dir, |k| k).await).await;
        let create = tokio::spawn(async move { client.owned_write(&app(), &write).await });
        hung.notified().await;
        create.abort();
    }
    // The second broker settled the first one's helper before its own create: the helper
    // is noted made, the automation is still an intent.
    let held = notes(&dir);
    assert_eq!(held["apps"]["door"]["intents"].as_array().unwrap().len(), 1);
    assert_eq!(held["apps"]["door"]["made"].as_array().unwrap().len(), 1);
    let item_id = timers(&fake)[0]["id"].as_str().unwrap().to_owned();

    let client = served(&fake, opened(&dir, |k| k).await).await;
    client
        .owned_write(&app(), &delete_timer(&item_id))
        .await
        .unwrap();
    let removal = |id: &str| OwnedWrite::ConfigDelete {
        entity_id: format!("automation.{id}"),
        kind: ConfigKind::Automation,
        id: id.into(),
    };
    let night = fake.with(|s| {
        s.automations
            .keys()
            .find(|id| id.starts_with("ab_"))
            .cloned()
    });
    let night = night.expect("the automation was made");
    client.owned_write(&app(), &removal(&night)).await.unwrap();
    assert!(timers(&fake).is_empty());
    assert!(fake.with(|s| !s.automations.contains_key(&night)));
    assert_eq!(notes(&dir)["apps"], json!({}));
    // The control: a person's automation is not the app's.
    let error = client
        .owned_write(&app(), &removal("locks_at_night"))
        .await
        .unwrap_err();
    assert!(matches!(error, Error::GrantNeeded { .. }), "{error}");
}

/// A pending create is adopted only through its nonce. A person's automation and
/// script under the id and configuration the app would have chosen, live and marked, stay the
/// person's once the broker that asked for the creates is gone; the app's own is adopted.
#[tokio::test(flavor = "multi_thread")]
async fn a_persons_item_like_a_pending_create_is_never_adopted() {
    let fake = Fake::start_with(a_home).await;
    let (_state, dir) = state_dir();
    let hung = fake.with(|s| s.hung.clone());
    let cases = [
        (
            ConfigKind::Automation,
            "automation.ab_door_night",
            "ab_door_night",
            json!({"alias": "Ab door night", "triggers": [], "conditions": [], "actions": []}),
        ),
        (
            ConfigKind::Script,
            "script.ab_door_chime",
            "ab_door_chime",
            json!({"alias": "Ab door chime", "sequence": []}),
        ),
    ];
    for (kind, entity_id, _, config) in &cases {
        fake.with(|s| s.hang_create = Some(Hang::BeforeMade));
        let client = served(&fake, opened(&dir, |k| k).await).await;
        let write = OwnedWrite::ConfigCreate {
            entity_id: (*entity_id).into(),
            kind: *kind,
            config: config.clone(),
        };
        let create = tokio::spawn(async move { client.owned_write(&app(), &write).await });
        hung.notified().await;
        create.abort();
    }
    let intents = notes(&dir)["apps"]["door"]["intents"].clone();
    assert_eq!(intents.as_array().unwrap().len(), 2, "{intents}");
    // A person makes each under the id and the configuration the app would pick.
    let person = ha::HaClient::connect(&fake.endpoint(Mode::Supervisor), ha::WsOptions::default())
        .await
        .unwrap();
    for (kind, _, id, config) in &cases {
        person.config_item_set(*kind, id, config).await.unwrap();
    }
    // The control: the app's own create, made and never answered, is adopted.
    fake.with(|s| s.hang_create = Some(Hang::AfterMade));
    let client = served(&fake, opened(&dir, |k| k).await).await;
    let own = OwnedWrite::ConfigCreate {
        entity_id: "automation.ab_door_later".into(),
        kind: ConfigKind::Automation,
        config: json!({"alias": "Ab door later", "triggers": [], "actions": []}),
    };
    let create = tokio::spawn(async move { client.owned_write(&app(), &own).await });
    hung.notified().await;
    create.abort();

    let client = served(
        &fake,
        opened(&dir, |k| k.with_inflight(Duration::ZERO)).await,
    )
    .await;
    for (kind, entity_id, id, _) in &cases {
        let removal = OwnedWrite::ConfigDelete {
            entity_id: (*entity_id).into(),
            kind: *kind,
            id: (*id).into(),
        };
        let error = client.owned_write(&app(), &removal).await.unwrap_err();
        assert!(matches!(error, Error::GrantNeeded { .. }), "{id}: {error}");
    }
    assert!(fake.with(|s| s.automations.contains_key("ab_door_night")));
    assert!(fake.with(|s| s.scripts.contains_key("ab_door_chime")));
    let later = fake.with(|s| {
        s.automations
            .iter()
            .find(|(_, a)| a["alias"] == "Ab door later")
            .map(|(id, _)| id.clone())
    });
    let later = later.expect("the app's automation was made");
    client
        .owned_write(
            &app(),
            &OwnedWrite::ConfigDelete {
                entity_id: "automation.ab_door_later".into(),
                kind: ConfigKind::Automation,
                id: later,
            },
        )
        .await
        .unwrap();
    assert_eq!(notes(&dir)["apps"], json!({}));
}

/// What the integration's record of an app binds with its live mark is the app's
/// whatever the notes hold. A broker whose notes take no more items removes each without a
/// grant, and one whose notes cannot take the record at a publish answers a ledger fault,
/// never a grant request, and publishes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn the_apps_recorded_items_are_its_own_past_the_notes_cap() {
    let fake = Fake::start().await;
    let page = b"<!doctype html><html><head></head><body>door</body></html>".to_vec();
    let names = ["timer.ab_door_a", "timer.ab_door_b", "timer.ab_door_c"];
    let target: Vec<OwnedDef> = names.iter().map(|n| wait_def(n)).collect();
    let none = std::collections::BTreeMap::new();
    let published = publish_version(
        &served(&fake, Kept::memory()).await,
        PublishJob {
            request: door_request(1, &names),
            page: &page,
            target: &target,
            current: &[],
            baselines: &none,
            missing: &[],
        },
        &opts(),
    )
    .await
    .unwrap();
    assert_eq!(published.owned.len(), 3);

    let client = served(&fake, Kept::memory().with_max_notes(64)).await;
    let error = publish_version(
        &client,
        PublishJob {
            request: door_request(2, &names),
            page: &page,
            target: &target,
            current: &published.owned,
            baselines: &published.baselines,
            missing: &[],
        },
        &opts(),
    )
    .await
    .unwrap_err();
    assert!(
        is_ledger(&error) && error.to_string().contains("cannot hold what door owns"),
        "{error}"
    );
    assert_eq!(asked(&fake, "app_builder/admin/publish"), 1);

    let client = served(&fake, Kept::memory().with_max_items(0)).await;
    for record in &published.owned {
        let removal = OwnedWrite::HelperDelete {
            entity_id: record.entity_id.clone(),
            domain: HelperDomain::Timer,
            item_id: record.item_id.clone(),
        };
        client
            .owned_write(&app(), &removal)
            .await
            .unwrap_or_else(|e| panic!("{}: {e}", record.entity_id));
    }
    assert!(timers(&fake).is_empty());
}

/// For notes of the second form: the file is copied aside and rewritten, keeping
/// each made note and each helper's intent by the nonce its name carries, and dropping a
/// configuration's intent, whose id a person may share.
#[tokio::test(flavor = "multi_thread")]
async fn second_form_notes_are_copied_aside_and_rewritten() {
    let (_state, dir) = state_dir();
    let nonce = "0123456789abcdef0123456789abcdef";
    let v2 = json!({"version": 2, "apps": {"door": {
        "made": [{"kind": "timer", "id": "wait", "instance": "m1"}],
        "intents": [
            {"helper": {"domain": "timer", "name": format!("App Builder {nonce}")}},
            {"config": {"kind": "automation", "id": "ab_door_night", "sha256": "0".repeat(64)}},
        ],
    }}});
    let bytes = serde_json::to_vec(&v2).unwrap();
    std::fs::write(dir.join("owned.json"), &bytes).unwrap();
    let kept = opened(&dir, |k| k).await;
    assert_eq!(kept.fault(), None);
    assert_eq!(std::fs::read(dir.join("owned.v2.json")).unwrap(), bytes);
    let held = notes(&dir);
    assert_eq!(held["version"], 3);
    assert_eq!(
        held["apps"]["door"],
        json!({
            "made": [{"kind": "timer", "id": "wait", "instance": "m1"}],
            "intents": [{"helper": {"domain": "timer", "nonce": nonce}}],
        })
    );
}

/// The cap is met before a create, with an error and nothing sent, and the app's
/// own items stay removable at it.
#[tokio::test(flavor = "multi_thread")]
async fn a_create_past_the_cap_is_an_error_before_home_assistant_is_asked() {
    let fake = Fake::start().await;
    let client = served(&fake, Kept::memory().with_max_items(2)).await;
    let first = create_owned(&client, &wait_def("timer.ab_door_a"), &opts())
        .await
        .unwrap();
    create_owned(&client, &wait_def("timer.ab_door_b"), &opts())
        .await
        .unwrap();
    let error = client
        .owned_write(&app(), &create_timer("timer.ab_door_c"))
        .await
        .unwrap_err();
    assert!(
        is_ledger(&error) && error.to_string().contains("the most it keeps"),
        "{error}"
    );
    assert_eq!(
        asked(&fake, "timer/create"),
        2,
        "the create past the cap was sent"
    );
    client
        .owned_write(&app(), &delete_timer(&first.record.item_id))
        .await
        .unwrap();
    create_owned(&client, &wait_def("timer.ab_door_c"), &opts())
        .await
        .unwrap();
    assert_eq!(timers(&fake).len(), 2);
}

/// An integration without the listener gives the new entry no mark: the create is undone and
/// answered as an error, never kept as the app's without Home Assistant's word.
#[tokio::test(flavor = "multi_thread")]
async fn an_entry_without_a_mark_is_not_kept_and_the_create_is_undone() {
    let fake = Fake::start_with(|s| s.mark_instances = false).await;
    let client = in_process(fake.endpoint(Mode::Supervisor)).unwrap();
    let error = client
        .owned_write(&app(), &create_timer("timer.ab_door_wait"))
        .await
        .unwrap_err();
    assert!(
        is_ledger(&error) && error.to_string().contains("no mark"),
        "{error}"
    );
    assert!(timers(&fake).is_empty(), "the unmarked helper was left");
}

/// A helper deleted outside the broker and made again by a person under the same
/// id is not the app's: its registry entry has a new mark.
#[tokio::test(flavor = "multi_thread")]
async fn a_helper_made_again_under_the_apps_id_is_not_the_apps() {
    let fake = Fake::start().await;
    let client = in_process(fake.endpoint(Mode::Supervisor)).unwrap();
    let made = create_owned(&client, &wait_def("timer.ab_door_wait"), &opts())
        .await
        .unwrap();
    let id = made.record.item_id.clone();
    let update = OwnedWrite::HelperUpdate {
        entity_id: "timer.ab_door_wait".into(),
        domain: HelperDomain::Timer,
        item_id: id.clone(),
        config: json!({"name": "Longer wait", "duration": "0:10:00"}),
    };
    // The control: the app's own helper changes without a grant.
    client.owned_write(&app(), &update).await.unwrap();
    // A person deletes it and makes their own under the same id, as Home Assistant allows.
    fake.with(|s| {
        s.helpers.get_mut("timer").unwrap().clear();
        s.registry.retain(|e| e["unique_id"] != id.as_str());
        let options = s.fresh_options("timer");
        s.helpers
            .get_mut("timer")
            .unwrap()
            .push(json!({"id": id, "name": "Tea", "duration": "0:03:00"}));
        s.registry.push(json!({
            "entity_id": "timer.tea", "platform": "timer", "unique_id": id, "options": options,
        }));
    });
    for write in [update, delete_timer(&id)] {
        let error = client.owned_write(&app(), &write).await.unwrap_err();
        let Error::GrantNeeded { needs, .. } = error else {
            panic!("the person's helper was answered {error}");
        };
        assert_eq!(needs.sensitive, ["timer.tea"], "{needs:?}");
    }
    assert_eq!(
        timers(&fake)[0]["name"],
        "Tea",
        "the person's helper was changed"
    );
}

/// For an automation: one made again under the app's configuration id is the
/// person's.
#[tokio::test(flavor = "multi_thread")]
async fn an_automation_made_again_under_the_apps_id_is_not_the_apps() {
    let fake = Fake::start().await;
    let client = in_process(fake.endpoint(Mode::Supervisor)).unwrap();
    let made = OwnedWrite::ConfigCreate {
        entity_id: "automation.ab_door_night".into(),
        kind: ConfigKind::Automation,
        config: json!({"alias": "Ab door night", "triggers": [], "actions": []}),
    };
    let made = client.owned_write(&app(), &made).await.unwrap();
    let id = made["id"].as_str().unwrap().to_owned();
    let night = |alias: &str| OwnedWrite::ConfigSet {
        entity_id: "automation.ab_door_night".into(),
        kind: ConfigKind::Automation,
        id: id.clone(),
        config: json!({"alias": alias, "triggers": [], "actions": []}),
    };
    // The control: the app's own automation changes without a grant.
    client
        .owned_write(&app(), &night("Ab door later"))
        .await
        .unwrap();
    fake.with(|s| {
        s.registry.retain(|e| e["unique_id"] != id.as_str());
        let options = s.fresh_options("automation");
        s.automations.insert(
            id.clone(),
            json!({"id": id, "alias": "Porch", "actions": []}),
        );
        s.registry.push(json!({
            "entity_id": "automation.porch", "platform": "automation",
            "unique_id": id, "options": options,
        }));
    });
    let error = client
        .owned_write(&app(), &night("Ab door night"))
        .await
        .unwrap_err();
    let Error::GrantNeeded { needs, .. } = error else {
        panic!("the person's automation was answered {error}");
    };
    assert_eq!(needs.sensitive, ["automation.porch"], "{needs:?}");
    assert_eq!(fake.with(|s| s.automations[&id]["alias"].clone()), "Porch");
}

/// A person's configuration with no registry entry is judged under the id
/// its own configuration id gives, never under the entity id the builder's write carries:
/// neither a name the app holds a grant on nor a sensitive one stands in for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_configuration_with_no_entry_is_judged_under_its_own_id_not_the_builders() {
    let fake = Fake::start_with(|s| {
        a_home(s);
        s.automations.insert(
            "vacation".into(),
            json!({"id": "vacation", "alias": "Vacation", "actions": [
                {"action": "light.turn_on", "target": {"entity_id": "light.porch"}},
            ]}),
        );
    })
    .await;
    let client = in_process(fake.endpoint(Mode::Supervisor)).unwrap();
    let mut scope = app();
    scope.manifest = json!({"access": {"sensitive": ["automation.ab_door_night"]}});
    scope.grants = vec![ha::Grant {
        item: "automation.ab_door_night".into(),
        by: "u-admin".into(),
        at: "2026-10-29T00:00:00+00:00".into(),
        users: None,
    }];
    for named in ["automation.ab_door_night", "automation.alarm_disarm"] {
        let removal = OwnedWrite::ConfigDelete {
            entity_id: named.into(),
            kind: ConfigKind::Automation,
            id: "vacation".into(),
        };
        let error = client.owned_write(&scope, &removal).await.unwrap_err();
        let Error::GrantNeeded { needs, .. } = error else {
            panic!("the removal naming {named} was answered {error}");
        };
        assert_eq!(
            needs.sensitive,
            ["automation.vacation"],
            "{named}: {needs:?}"
        );
        let judged = fake.received("ws", "app_builder/admin/judge");
        assert_eq!(
            judged.last().unwrap()["effect"]["entity_id"],
            "automation.vacation"
        );
    }
    assert!(
        fake.with(|s| s.automations.contains_key("vacation")),
        "it was removed"
    );
}
