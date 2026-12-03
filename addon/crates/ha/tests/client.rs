#![allow(clippy::disallowed_methods)]
mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use common::{Fake, TOKEN};
use ha::{
    Access, AdminResolver, AreaEntry, CurrentUser, DeviceEntry, EntityEntry, Error, FloorEntry,
    HaClient, HaConfig, HaState, HaUser, HomeAssistant, LabelEntry, Mode, PublishRequest, Result,
    ServiceMap, Supervisor, UPLOAD_CHUNK_BYTES, WsOptions, publish_page, selectable_users,
    snapshot, upload_page,
};
use serde_json::json;
use sha2::{Digest, Sha256};

fn fast() -> WsOptions {
    WsOptions {
        command_timeout: Duration::from_secs(3),
        ..WsOptions::default()
    }
}

#[tokio::test]
async fn container_mode_refuses_a_token_that_is_not_an_admin() {
    let fake = Fake::start_with(|s| s.current_user_admin = false).await;
    let Err(error) = HaClient::connect(&fake.endpoint(Mode::Container), fast()).await else {
        panic!("a non-admin token must be refused");
    };
    assert!(matches!(error, Error::NotAdmin), "{error:?}");
    assert_eq!(fake.received("ws", "auth/current_user").len(), 1);
}

#[tokio::test]
async fn container_mode_accepts_an_admin_and_supervisor_mode_does_not_ask() {
    let fake = Fake::start().await;
    let client = HaClient::connect(&fake.endpoint(Mode::Container), fast())
        .await
        .unwrap();
    assert_eq!(client.mode(), Mode::Container);
    let supervisor = Fake::start_with(|s| s.current_user_admin = false).await;
    HaClient::connect(&supervisor.endpoint(Mode::Supervisor), fast())
        .await
        .unwrap();
    assert!(supervisor.received("ws", "auth/current_user").is_empty());
}

#[tokio::test]
async fn registers_with_discovery_using_the_slug() {
    let fake = Fake::start().await;
    let supervisor = Supervisor::new(&fake.endpoint(Mode::Supervisor)).unwrap();
    assert_eq!(supervisor.register().await.unwrap(), "0f1e2d3c_app_builder");
    assert_eq!(
        fake.received("supervisor", "POST discovery"),
        [json!({"service": "app_builder", "config": {"builder_url": "/0f1e2d3c_app_builder"}})]
    );
    assert!(Supervisor::new(&fake.endpoint(Mode::Container)).is_err());
}

#[tokio::test]
async fn a_rest_call_with_a_bad_token_is_refused_without_echoing_it() {
    let fake = Fake::start().await;
    let ws_ok = fake.endpoint(Mode::Supervisor);
    let mut bad = fake.endpoint_with(Mode::Supervisor, "wrong-token-9876543210");
    bad.ws_url = ws_ok.ws_url.clone();
    let supervisor = Supervisor::new(&bad).unwrap();
    let error = supervisor.slug().await.unwrap_err();
    assert!(
        matches!(error, Error::Status { status: 401, .. }),
        "{error:?}"
    );
    assert!(!format!("{error:?}").contains("wrong-token") && !format!("{error:?}").contains(TOKEN));
}

fn seeded() -> impl FnOnce(&mut common::FakeState) {
    |s| {
        s.states = vec![
            json!({"entity_id": "light.kitchen", "state": "on", "attributes": {"friendly_name": "Kitchen Lamp"}}),
            json!({"entity_id": "binary_sensor.front_door", "state": "off", "attributes": {"device_class": "door"}}),
        ];
        s.registry = vec![
            json!({"entity_id": "light.kitchen", "platform": "hue", "unique_id": "k1", "device_id": "d1", "labels": ["cozy"], "original_name": "Lamp"}),
            json!({"entity_id": "binary_sensor.front_door", "platform": "zha", "unique_id": "f1", "area_id": "hall"}),
        ];
        s.devices = vec![json!({"id": "d1", "name": "Lamp", "area_id": "kitchen"})];
        s.areas = vec![
            json!({"area_id": "kitchen", "name": "Kitchen", "floor_id": "ground"}),
            json!({"area_id": "hall", "name": "Hall"}),
        ];
        s.floors = vec![json!({"floor_id": "ground", "name": "Ground floor", "level": 0})];
        s.labels = vec![json!({"label_id": "cozy", "name": "Cozy"})];
        s.services = json!({"light": {"turn_on": {
            "name": "Turn on", "fields": {"brightness": {"selector": {"number": {}}}},
            "target": {"entity": [{"domain": ["light"]}]},
        }}});
    }
}

#[tokio::test]
async fn reads_and_the_snapshot_come_from_the_registries() {
    let fake = Fake::start_with(seeded()).await;
    let ha = HaClient::connect(&fake.endpoint(Mode::Supervisor), fast())
        .await
        .unwrap();
    assert_eq!(ha.states().await.unwrap().len(), 2);
    assert_eq!(
        ha.state("light.kitchen").await.unwrap().unwrap().state,
        "on"
    );
    assert!(
        ha.state("light.nope").await.unwrap().is_none(),
        "a 404 is an absent state"
    );
    assert_eq!(ha.config().await.unwrap().version, "2026.10.4");

    let snap = snapshot(&ha).await.unwrap();
    let kitchen = &snap.entities["light.kitchen"];
    assert_eq!(kitchen.domain, "light");
    assert_eq!(
        kitchen.area.as_deref(),
        Some("Kitchen"),
        "the device's area"
    );
    assert_eq!(kitchen.floor.as_deref(), Some("Ground floor"));
    assert_eq!(kitchen.labels, ["cozy"]);
    let door = &snap.entities["binary_sensor.front_door"];
    assert_eq!(door.device_class.as_deref(), Some("door"));
    assert_eq!(door.area.as_deref(), Some("Hall"));
    assert_eq!(
        snap.services["light.turn_on"]
            .target
            .as_ref()
            .unwrap()
            .entity_domains,
        ["light"]
    );
    assert_eq!(snap.config.currency, "USD");
}

#[tokio::test]
async fn the_admin_commands_round_trip() {
    let fake = Fake::start().await;
    let ha = HaClient::connect(&fake.endpoint(Mode::Supervisor), fast())
        .await
        .unwrap();
    let request = PublishRequest {
        app_id: "laundry".into(),
        version: 1,
        name: "Laundry".into(),
        icon: "mdi:washing-machine".into(),
        manifest: json!({"schema": 1}),
        grants: vec![],
        access: Access::Admins,
        users: vec![],
        owned: vec![],
        acting_user_id: "u-admin".into(),
    };
    let record = publish_page(&ha, &request, b"<html></html>").await.unwrap();
    assert_eq!(record.app_id, "laundry");
    assert_eq!(record.url_path, "ab-laundry");
    assert_eq!(ha.admin_list().await.unwrap().len(), 1);
    assert_eq!(ha.admin_get("laundry").await.unwrap().version, 1);
    let shared = ha
        .admin_set_access("laundry", Access::Users, &["u1".to_owned()], "u-admin")
        .await
        .unwrap();
    assert_eq!(
        (shared.access, shared.users.as_slice()),
        (Access::Users, ["u1".to_owned()].as_slice())
    );
    assert_eq!(
        ha.admin_activity("laundry", 50).await.unwrap()[0]
            .code
            .as_deref(),
        Some("outside_manifest")
    );
    ha.issue_create(
        "disk_full",
        &BTreeMap::from([("free".to_owned(), "100 MiB".to_owned())]),
    )
    .await
    .unwrap();
    ha.issue_delete("disk_full").await.unwrap();
    let issue = fake.received("ws", "app_builder/admin/issue/create");
    assert_eq!(issue[0]["placeholders"]["free"], "100 MiB");
    assert_eq!(
        ha.admin_get("nope").await.unwrap_err().code(),
        Some("app_not_found")
    );
}

async fn upload_sizes(len: usize) -> (Vec<(u64, usize, bool)>, String, String, u64) {
    let fake = Fake::start().await;
    let ha = HaClient::connect(&fake.endpoint(Mode::Supervisor), fast())
        .await
        .unwrap();
    let page: Vec<u8> = (0..len).map(|i| u8::try_from(i % 251).unwrap()).collect();
    let upload = upload_page(&ha, &page).await.unwrap();
    assert_eq!(upload.size, len as u64);
    let digest = common::hex(&Sha256::digest(&page));
    let stored = fake.with(|s| {
        let u = s.uploads.get(&upload.upload_id).unwrap();
        assert_eq!(u.data, page, "the server rebuilt the page byte for byte");
        u.chunks.clone()
    });
    (stored, upload.sha256, digest, upload.size)
}

#[tokio::test]
async fn a_page_is_sent_in_chunks_of_one_mebibyte() {
    let (chunks, sha, expected, size) = upload_sizes(2 * UPLOAD_CHUNK_BYTES + 500).await;
    assert_eq!(
        chunks,
        [
            (0, UPLOAD_CHUNK_BYTES, false),
            (1, UPLOAD_CHUNK_BYTES, false),
            (2, 500, true)
        ]
    );
    assert_eq!(sha, expected);
    assert_eq!(size, 2 * UPLOAD_CHUNK_BYTES as u64 + 500);
}

#[tokio::test]
async fn chunk_boundaries_are_exact() {
    let (chunks, ..) = upload_sizes(UPLOAD_CHUNK_BYTES).await;
    assert_eq!(chunks, [(0, UPLOAD_CHUNK_BYTES, true)]);
    let (chunks, ..) = upload_sizes(UPLOAD_CHUNK_BYTES + 1).await;
    assert_eq!(chunks, [(0, UPLOAD_CHUNK_BYTES, false), (1, 1, true)]);
    let (chunks, ..) = upload_sizes(0).await;
    assert_eq!(chunks, [(0, 0, true)]);
}

#[tokio::test]
async fn a_page_over_sixteen_mebibytes_is_not_sent() {
    let fake = Fake::start().await;
    let ha = HaClient::connect(&fake.endpoint(Mode::Supervisor), fast())
        .await
        .unwrap();
    let page = vec![0_u8; 16 * 1024 * 1024 + 1];
    assert!(matches!(
        upload_page(&ha, &page).await,
        Err(Error::PageTooLarge { .. })
    ));
    assert!(fake.received("ws", "app_builder/admin/upload").is_empty());
}

#[tokio::test]
async fn a_publish_with_the_wrong_hash_is_refused_by_the_server() {
    let fake = Fake::start().await;
    let ha = HaClient::connect(&fake.endpoint(Mode::Supervisor), fast())
        .await
        .unwrap();
    let mut upload = upload_page(&ha, b"<html></html>").await.unwrap();
    upload.sha256 = "0".repeat(64);
    let request = PublishRequest {
        app_id: "x".into(),
        version: 1,
        name: "X".into(),
        icon: "mdi:x".into(),
        manifest: json!({}),
        grants: vec![],
        access: Access::Admins,
        users: vec![],
        owned: vec![],
        acting_user_id: "u".into(),
    };
    assert_eq!(
        ha.admin_publish(&request, &upload)
            .await
            .unwrap_err()
            .code(),
        Some("upload_incomplete")
    );
}

/// A home that implements only the read side, as the mock home will.
struct CountingHome {
    users: Vec<HaUser>,
    calls: AtomicUsize,
}

fn user(id: &str, owner: bool, active: bool, groups: &[&str]) -> HaUser {
    HaUser {
        id: id.into(),
        name: id.into(),
        is_owner: owner,
        is_active: active,
        group_ids: groups.iter().map(|g| (*g).to_owned()).collect(),
        ..HaUser::default()
    }
}

#[async_trait]
impl HomeAssistant for CountingHome {
    async fn states(&self) -> Result<Vec<HaState>> {
        Ok(vec![])
    }
    async fn state(&self, _: &str) -> Result<Option<HaState>> {
        Ok(None)
    }
    async fn config(&self) -> Result<HaConfig> {
        Ok(HaConfig::default())
    }
    async fn services(&self) -> Result<ServiceMap> {
        Ok(ServiceMap::new())
    }
    async fn entity_registry(&self) -> Result<Vec<EntityEntry>> {
        Ok(vec![])
    }
    async fn device_registry(&self) -> Result<Vec<DeviceEntry>> {
        Ok(vec![])
    }
    async fn area_registry(&self) -> Result<Vec<AreaEntry>> {
        Ok(vec![])
    }
    async fn floor_registry(&self) -> Result<Vec<FloorEntry>> {
        Ok(vec![])
    }
    async fn label_registry(&self) -> Result<Vec<LabelEntry>> {
        Ok(vec![])
    }
    async fn users(&self) -> Result<Vec<HaUser>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.users.clone())
    }
    async fn current_user(&self) -> Result<CurrentUser> {
        Ok(CurrentUser::default())
    }
}

fn home() -> Arc<CountingHome> {
    Arc::new(CountingHome {
        users: vec![
            user("owner", true, true, &["system-admin"]),
            user("admin", false, true, &["system-admin"]),
            user("member", false, true, &["system-users"]),
            user("gone", false, false, &["system-admin"]),
            HaUser {
                system_generated: true,
                ..user("sys", false, true, &["system-admin"])
            },
        ],
        calls: AtomicUsize::new(0),
    })
}

#[tokio::test]
async fn the_groups_header_can_narrow_but_never_grant() {
    let ha = home();
    let resolver = AdminResolver::new(ha.clone());
    assert!(
        !resolver
            .is_admin("member", Some("system-users, system-admin"))
            .await
            .unwrap(),
        "a spoofed system-admin header does not make a member an admin"
    );
    assert!(
        !resolver
            .is_admin("nobody", Some("system-admin"))
            .await
            .unwrap(),
        "an unknown id stays refused"
    );
    assert!(
        !resolver
            .is_admin("admin", Some("system-users"))
            .await
            .unwrap(),
        "a header without system-admin narrows an admin"
    );
    assert!(!resolver.is_admin("admin", Some("")).await.unwrap());
    assert!(
        resolver
            .is_admin("admin", Some("system-users, system-admin"))
            .await
            .unwrap()
    );
}

#[tokio::test(start_paused = true)]
async fn without_the_header_the_user_list_decides_and_is_cached_for_thirty_seconds() {
    let ha = home();
    let resolver = AdminResolver::new(ha.clone());
    assert!(resolver.is_admin("owner", None).await.unwrap());
    assert!(resolver.is_admin("admin", None).await.unwrap());
    assert!(!resolver.is_admin("member", None).await.unwrap());
    assert!(
        !resolver.is_admin("gone", None).await.unwrap(),
        "an inactive id is refused"
    );
    assert!(
        !resolver.is_admin("nobody", None).await.unwrap(),
        "an unknown id is refused"
    );
    assert_eq!(ha.calls.load(Ordering::SeqCst), 1);
    tokio::time::advance(Duration::from_secs(29)).await;
    resolver.is_admin("admin", None).await.unwrap();
    assert_eq!(ha.calls.load(Ordering::SeqCst), 1);
    tokio::time::advance(Duration::from_secs(2)).await;
    resolver.is_admin("admin", None).await.unwrap();
    assert_eq!(
        ha.calls.load(Ordering::SeqCst),
        2,
        "the list is read again after 30 s"
    );
}

#[tokio::test]
async fn the_picker_lists_active_non_system_users_and_the_mock_refuses_admin_calls() {
    let ha = home();
    let ids: Vec<String> = selectable_users(&ha.users().await.unwrap())
        .into_iter()
        .map(|u| u.id)
        .collect();
    assert_eq!(ids, ["owner", "admin", "member"]);
    assert!(matches!(ha.admin_list().await, Err(Error::Unsupported(_))));
}
