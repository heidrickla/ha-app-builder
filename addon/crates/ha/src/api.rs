//! The operations the builder needs from Home Assistant, as one trait. `HaClient` implements
//! it over REST and the websocket; the mock home implements the read side and may leave the
//! admin and owned-entity operations at their default, which refuses them.

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;

use crate::error::{Error, Result};
use crate::types::{
    Access, Activity, AppRecord, AppScope, AreaEntry, CurrentUser, DeviceEntry, EntityEntry,
    FloorEntry, HaConfig, HaState, HaUser, LabelEntry, OwnedRecord, OwnedWrite, PublishRequest,
    ServiceMap, Upload,
};

/// The two kinds of owned entity that are stored as configuration files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigKind {
    Automation,
    Script,
}

impl ConfigKind {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Automation => "automation",
            Self::Script => "script",
        }
    }
}

#[async_trait]
pub trait HomeAssistant: Send + Sync {
    // Reads.
    async fn states(&self) -> Result<Vec<HaState>>;
    async fn state(&self, entity_id: &str) -> Result<Option<HaState>>;
    async fn config(&self) -> Result<HaConfig>;
    async fn services(&self) -> Result<ServiceMap>;
    async fn entity_registry(&self) -> Result<Vec<EntityEntry>>;
    async fn device_registry(&self) -> Result<Vec<DeviceEntry>>;
    async fn area_registry(&self) -> Result<Vec<AreaEntry>>;
    async fn floor_registry(&self) -> Result<Vec<FloorEntry>>;
    async fn label_registry(&self) -> Result<Vec<LabelEntry>>;
    /// `config/auth/list`; needs an admin token.
    async fn users(&self) -> Result<Vec<HaUser>>;
    async fn current_user(&self) -> Result<CurrentUser>;

    // The integration's admin commands (architecture section 4).
    async fn admin_list(&self) -> Result<Vec<AppRecord>> {
        Err(Error::Unsupported("app_builder/admin/list"))
    }
    async fn admin_get(&self, _app_id: &str) -> Result<AppRecord> {
        Err(Error::Unsupported("app_builder/admin/get"))
    }
    /// Sends one chunk of at most 1 MiB decoded; returns the bytes received so far.
    async fn admin_upload_chunk(
        &self,
        _upload_id: &str,
        _seq: u32,
        _data_b64: &str,
        _last: bool,
    ) -> Result<u64> {
        Err(Error::Unsupported("app_builder/admin/upload"))
    }
    async fn admin_publish(
        &self,
        _request: &PublishRequest,
        _upload: &Upload,
    ) -> Result<AppRecord> {
        Err(Error::Unsupported("app_builder/admin/publish"))
    }
    async fn admin_unpublish(&self, _app_id: &str, _acting_user_id: &str) -> Result<()> {
        Err(Error::Unsupported("app_builder/admin/unpublish"))
    }
    async fn admin_set_access(
        &self,
        _app_id: &str,
        _access: Access,
        _users: &[String],
        _acting_user_id: &str,
    ) -> Result<AppRecord> {
        Err(Error::Unsupported("app_builder/admin/set_access"))
    }
    async fn admin_set_owned(
        &self,
        _app_id: &str,
        _owned: &[OwnedRecord],
        _acting_user_id: &str,
    ) -> Result<AppRecord> {
        Err(Error::Unsupported("app_builder/admin/set_owned"))
    }
    async fn admin_activity(&self, _app_id: &str, _limit: u32) -> Result<Vec<Activity>> {
        Err(Error::Unsupported("app_builder/admin/activity"))
    }
    async fn issue_create(
        &self,
        _issue_id: &str,
        _placeholders: &BTreeMap<String, String>,
    ) -> Result<()> {
        Err(Error::Unsupported("app_builder/admin/issue/create"))
    }
    async fn issue_delete(&self, _issue_id: &str) -> Result<()> {
        Err(Error::Unsupported("app_builder/admin/issue/delete"))
    }

    // Entity registry operations used by the owned-entity lifecycle (architecture section 9).
    /// `None` when the entity has no registry entry.
    async fn registry_get(&self, _entity_id: &str) -> Result<Option<EntityEntry>> {
        Err(Error::Unsupported("config/entity_registry/get"))
    }
    async fn registry_find(&self, platform: &str, unique_id: &str) -> Result<Option<EntityEntry>> {
        Ok(self
            .entity_registry()
            .await?
            .into_iter()
            .find(|e| e.platform == platform && e.unique_id.as_deref() == Some(unique_id)))
    }
    async fn registry_rename(&self, _entity_id: &str, _new_entity_id: &str) -> Result<()> {
        Err(Error::Unsupported("config/entity_registry/update"))
    }
    /// Waits for the registry entry of `platform` and `unique_id`; `None` after `timeout`.
    /// The default polls; `HaClient` listens for `entity_registry_updated` instead.
    async fn wait_registry_entry(
        &self,
        platform: &str,
        unique_id: &str,
        timeout: Duration,
    ) -> Result<Option<EntityEntry>> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Some(entry) = self.registry_find(platform, unique_id).await? {
                return Ok(Some(entry));
            }
            if tokio::time::Instant::now() >= deadline {
                return Ok(None);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    // Helpers, through their storage collections.
    /// `<domain>/create`; the result is the item with its `id`.
    async fn helper_create(&self, _domain: &str, _config: &Value) -> Result<Value> {
        Err(Error::Unsupported("helper create"))
    }
    async fn helper_list(&self, _domain: &str) -> Result<Vec<Value>> {
        Err(Error::Unsupported("helper list"))
    }
    async fn helper_update(&self, _domain: &str, _item_id: &str, _config: &Value) -> Result<Value> {
        Err(Error::Unsupported("helper update"))
    }
    async fn helper_delete(&self, _domain: &str, _item_id: &str) -> Result<()> {
        Err(Error::Unsupported("helper delete"))
    }

    // Automation and script configuration, through the config REST API.
    async fn config_item_get(&self, _kind: ConfigKind, _id: &str) -> Result<Option<Value>> {
        Err(Error::Unsupported("config item get"))
    }
    async fn config_item_set(&self, _kind: ConfigKind, _id: &str, _config: &Value) -> Result<()> {
        Err(Error::Unsupported("config item set"))
    }
    /// Deleting an item that is already gone succeeds.
    async fn config_item_delete(&self, _kind: ConfigKind, _id: &str) -> Result<()> {
        Err(Error::Unsupported("config item delete"))
    }

    /// An owned entity's change for `app`. A client that weighs it first (the HA broker's)
    /// checks that the app owns what it changes and asks the integration's judge, and answers
    /// `GrantNeeded` with what a grant would cover; the default makes it. The answer is the
    /// helper item for a helper's create or update, else null.
    async fn owned_write(&self, _app: &AppScope, write: &OwnedWrite) -> Result<Value> {
        make(self, write).await
    }
}

/// Makes `write` as it stands, with the plain calls of `ha`.
pub(crate) async fn make<H: HomeAssistant + ?Sized>(ha: &H, write: &OwnedWrite) -> Result<Value> {
    match write {
        OwnedWrite::HelperCreate { domain, config, .. } => {
            ha.helper_create(domain.name(), config).await
        }
        OwnedWrite::HelperUpdate {
            domain,
            item_id,
            config,
            ..
        } => ha.helper_update(domain.name(), item_id, config).await,
        OwnedWrite::HelperDelete {
            domain, item_id, ..
        } => ha
            .helper_delete(domain.name(), item_id)
            .await
            .map(|()| Value::Null),
        OwnedWrite::ConfigCreate { kind, config, .. } => {
            let id = crate::broker::config_id(&crate::broker::fresh_nonce());
            ha.config_item_set(*kind, &id, config).await?;
            Ok(serde_json::json!({"id": id}))
        }
        OwnedWrite::ConfigSet {
            kind, id, config, ..
        } => ha
            .config_item_set(*kind, id, config)
            .await
            .map(|()| Value::Null),
        OwnedWrite::ConfigDelete { kind, id, .. } => {
            ha.config_item_delete(*kind, id).await.map(|()| Value::Null)
        }
        OwnedWrite::Rename {
            entity_id,
            new_entity_id,
        } => ha
            .registry_rename(entity_id, new_entity_id)
            .await
            .map(|()| Value::Null),
    }
}
