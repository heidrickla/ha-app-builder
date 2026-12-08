//! `HaClient`: the real client, REST and websocket, in either run mode.

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::api::{ConfigKind, HomeAssistant};
use crate::endpoint::{Endpoint, Mode};
use crate::error::{Error, Result};
use crate::rest::Rest;
use crate::types::{
    Access, Activity, AppRecord, AreaEntry, CurrentUser, DeviceEntry, EntityEntry, FloorEntry,
    HaConfig, HaState, HaUser, LabelEntry, OwnedRecord, PublishRequest, ServiceMap, Upload,
};
use crate::ws::{WsClient, WsOptions};

#[derive(Clone)]
pub struct HaClient {
    mode: Mode,
    ws: WsClient,
    rest: Rest,
    rest_timeout: Duration,
}

impl HaClient {
    /// Connects to Home Assistant. In Container mode the token must belong to an admin;
    /// the client is refused otherwise.
    pub async fn connect(endpoint: &Endpoint, opts: WsOptions) -> Result<Self> {
        let rest_timeout = opts.command_timeout;
        let ws = WsClient::connect_endpoint(endpoint, opts).await?;
        let rest = Rest::new(
            &endpoint.rest_base,
            &endpoint.token,
            endpoint.socket.clone(),
            rest_timeout,
        )?;
        let client = Self {
            mode: endpoint.mode,
            ws,
            rest,
            rest_timeout,
        };
        if endpoint.mode == Mode::Container && !client.current_user().await?.is_admin {
            return Err(Error::NotAdmin);
        }
        Ok(client)
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The websocket handle, for subscriptions and its connection state.
    pub fn ws(&self) -> &WsClient {
        &self.ws
    }

    pub fn rest_timeout(&self) -> Duration {
        self.rest_timeout
    }

    async fn call<T: DeserializeOwned>(&self, payload: Value) -> Result<T> {
        Ok(serde_json::from_value(self.ws.command(payload).await?)?)
    }

    async fn call_value(&self, payload: Value) -> Result<Value> {
        self.ws.command(payload).await
    }
}

fn helper_key(domain: &str) -> String {
    format!("{domain}_id")
}

/// Merges the config's fields into a command object.
fn with_fields(mut command: Value, fields: &Value) -> Result<Value> {
    let (Some(target), Some(source)) = (command.as_object_mut(), fields.as_object()) else {
        return Err(Error::Protocol("a helper config is a JSON object".into()));
    };
    for (key, value) in source {
        target.entry(key.clone()).or_insert_with(|| value.clone());
    }
    Ok(command)
}

#[async_trait]
impl HomeAssistant for HaClient {
    async fn states(&self) -> Result<Vec<HaState>> {
        self.call(json!({"type": "get_states"})).await
    }

    async fn state(&self, entity_id: &str) -> Result<Option<HaState>> {
        match self.rest.get(&format!("/states/{entity_id}")).await {
            Ok(value) => Ok(Some(serde_json::from_value(value)?)),
            Err(error) if error.is_not_found() => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn config(&self) -> Result<HaConfig> {
        self.call(json!({"type": "get_config"})).await
    }

    async fn services(&self) -> Result<ServiceMap> {
        self.call(json!({"type": "get_services"})).await
    }

    async fn entity_registry(&self) -> Result<Vec<EntityEntry>> {
        self.call(json!({"type": "config/entity_registry/list"}))
            .await
    }

    async fn device_registry(&self) -> Result<Vec<DeviceEntry>> {
        self.call(json!({"type": "config/device_registry/list"}))
            .await
    }

    async fn area_registry(&self) -> Result<Vec<AreaEntry>> {
        self.call(json!({"type": "config/area_registry/list"}))
            .await
    }

    async fn floor_registry(&self) -> Result<Vec<FloorEntry>> {
        self.call(json!({"type": "config/floor_registry/list"}))
            .await
    }

    async fn label_registry(&self) -> Result<Vec<LabelEntry>> {
        self.call(json!({"type": "config/label_registry/list"}))
            .await
    }

    async fn users(&self) -> Result<Vec<HaUser>> {
        self.call(json!({"type": "config/auth/list"})).await
    }

    async fn current_user(&self) -> Result<CurrentUser> {
        self.call(json!({"type": "auth/current_user"})).await
    }

    async fn admin_list(&self) -> Result<Vec<AppRecord>> {
        let reply = self
            .call_value(json!({"type": "app_builder/admin/list"}))
            .await?;
        Ok(serde_json::from_value(reply["apps"].clone())?)
    }

    async fn admin_get(&self, app_id: &str) -> Result<AppRecord> {
        self.call(json!({"type": "app_builder/admin/get", "app_id": app_id}))
            .await
    }

    async fn admin_upload_chunk(
        &self,
        upload_id: &str,
        seq: u32,
        data_b64: &str,
        last: bool,
    ) -> Result<u64> {
        let reply = self
            .call_value(json!({
                "type": "app_builder/admin/upload",
                "upload_id": upload_id, "seq": seq, "data": data_b64, "last": last,
            }))
            .await?;
        reply["received"]
            .as_u64()
            .ok_or_else(|| Error::Protocol("upload reply has no byte count".into()))
    }

    async fn admin_publish(&self, request: &PublishRequest, upload: &Upload) -> Result<AppRecord> {
        let mut command = serde_json::to_value(request)?;
        let fields = command
            .as_object_mut()
            .ok_or_else(|| Error::Protocol("publish request is not an object".into()))?;
        fields.insert("type".into(), json!("app_builder/admin/publish"));
        fields.insert("upload_id".into(), json!(upload.upload_id));
        fields.insert("sha256".into(), json!(upload.sha256));
        fields.insert("size".into(), json!(upload.size));
        self.call(command).await
    }

    async fn admin_unpublish(&self, app_id: &str, acting_user_id: &str) -> Result<()> {
        self.call_value(json!({"type": "app_builder/admin/unpublish", "app_id": app_id, "acting_user_id": acting_user_id}))
            .await
            .map(|_| ())
    }

    async fn admin_set_access(
        &self,
        app_id: &str,
        access: Access,
        users: &[String],
        acting_user_id: &str,
    ) -> Result<AppRecord> {
        self.call(json!({
            "type": "app_builder/admin/set_access", "app_id": app_id,
            "access": access, "users": users, "acting_user_id": acting_user_id,
        }))
        .await
    }

    async fn admin_set_owned(
        &self,
        app_id: &str,
        owned: &[OwnedRecord],
        acting_user_id: &str,
    ) -> Result<AppRecord> {
        self.call(json!({
            "type": "app_builder/admin/set_owned", "app_id": app_id,
            "owned": owned, "acting_user_id": acting_user_id,
        }))
        .await
    }

    async fn admin_activity(&self, app_id: &str, limit: u32) -> Result<Vec<Activity>> {
        let reply = self
            .call_value(
                json!({"type": "app_builder/admin/activity", "app_id": app_id, "limit": limit}),
            )
            .await?;
        Ok(serde_json::from_value(reply["entries"].clone())?)
    }

    async fn issue_create(
        &self,
        issue_id: &str,
        placeholders: &BTreeMap<String, String>,
    ) -> Result<()> {
        self.call_value(json!({"type": "app_builder/admin/issue/create", "issue_id": issue_id, "placeholders": placeholders}))
            .await
            .map(|_| ())
    }

    async fn issue_delete(&self, issue_id: &str) -> Result<()> {
        self.call_value(json!({"type": "app_builder/admin/issue/delete", "issue_id": issue_id}))
            .await
            .map(|_| ())
    }

    async fn registry_get(&self, entity_id: &str) -> Result<Option<EntityEntry>> {
        match self
            .call(json!({"type": "config/entity_registry/get", "entity_id": entity_id}))
            .await
        {
            Ok(entry) => Ok(Some(entry)),
            Err(error) if error.is_not_found() => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn registry_rename(&self, entity_id: &str, new_entity_id: &str) -> Result<()> {
        self.call_value(json!({
            "type": "config/entity_registry/update",
            "entity_id": entity_id, "new_entity_id": new_entity_id,
        }))
        .await
        .map(|_| ())
    }

    async fn wait_registry_entry(
        &self,
        platform: &str,
        unique_id: &str,
        timeout: Duration,
    ) -> Result<Option<EntityEntry>> {
        // Subscribe before looking, so an entry created in between is not missed.
        let mut events = self
            .ws
            .subscribe(json!({"type": "subscribe_events", "event_type": "entity_registry_updated"}))
            .await?;
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Some(entry) = self.registry_find(platform, unique_id).await? {
                return Ok(Some(entry));
            }
            match tokio::time::timeout_at(deadline, events.recv()).await {
                Err(_) => return self.registry_find(platform, unique_id).await,
                Ok(None) => return Err(Error::Closed("the event stream ended".into())),
                Ok(Some(_)) => {}
            }
        }
    }

    async fn helper_create(&self, domain: &str, config: &Value) -> Result<Value> {
        self.call_value(with_fields(
            json!({"type": format!("{domain}/create")}),
            config,
        )?)
        .await
    }

    async fn helper_list(&self, domain: &str) -> Result<Vec<Value>> {
        self.call(json!({"type": format!("{domain}/list")})).await
    }

    async fn helper_update(&self, domain: &str, item_id: &str, config: &Value) -> Result<Value> {
        let base = json!({"type": format!("{domain}/update"), helper_key(domain): item_id});
        self.call_value(with_fields(base, config)?).await
    }

    async fn helper_delete(&self, domain: &str, item_id: &str) -> Result<()> {
        self.call_value(json!({"type": format!("{domain}/delete"), helper_key(domain): item_id}))
            .await
            .map(|_| ())
    }

    async fn config_item_get(&self, kind: ConfigKind, id: &str) -> Result<Option<Value>> {
        match self
            .rest
            .get(&format!("/config/{}/config/{id}", kind.name()))
            .await
        {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.is_not_found() => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn config_item_set(&self, kind: ConfigKind, id: &str, config: &Value) -> Result<()> {
        self.rest
            .post(&format!("/config/{}/config/{id}", kind.name()), config)
            .await
            .map(|_| ())
    }

    async fn config_item_delete(&self, kind: ConfigKind, id: &str) -> Result<()> {
        match self
            .rest
            .delete(&format!("/config/{}/config/{id}", kind.name()))
            .await
        {
            Ok(_) => Ok(()),
            Err(error) if error.is_not_found() => Ok(()),
            Err(error) => Err(error),
        }
    }
}

/// Base64 for upload chunks.
pub(crate) fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}
