//! The builder's handle on Home Assistant. The server starts before the first connection
//! succeeds and keeps retrying, so every route answers even when Home Assistant is away.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use ha::broker::{Client, Connected};
use ha::{
    Access, Activity, AppRecord, AppScope, AreaEntry, ConfigKind, CurrentUser, DeviceEntry,
    EntityEntry, FloorEntry, HaConfig, HaState, HaUser, HomeAssistant, LabelEntry, OwnedWrite,
    PublishRequest, ServiceMap, Upload,
};
use serde_json::Value;

/// The builder reaches Home Assistant only through the HA broker (architecture section 2), which
/// holds the token; this is its client, and whether it has connected.
#[derive(Default)]
pub struct HaHandle {
    broker: RwLock<Option<Client>>,
    address: RwLock<Option<Connected>>,
    connected: AtomicBool,
}

impl HaHandle {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Takes the client of the broker, and learns in a task of its own how the broker reaches
    /// Home Assistant, asking until the broker answers: the start goes on to listen whatever the
    /// broker does.
    pub fn attach(self: &Arc<Self>, client: Client) {
        *self.broker.write().unwrap_or_else(PoisonError::into_inner) = Some(client.clone());
        let handle = self.clone();
        tokio::spawn(async move {
            if let Some(address) = client.address_until_known().await {
                handle
                    .address
                    .write()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get_or_insert(address);
            }
        });
    }

    fn broker(&self) -> ha::Result<Client> {
        self.broker
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or_else(|| ha::Error::Transport("there is no channel to the HA broker".into()))
    }

    /// Has the broker connect to Home Assistant; every other call waits for this.
    ///
    /// # Errors
    /// The broker cannot reach Home Assistant, or is not configured for it.
    pub async fn connect(&self) -> ha::Result<Connected> {
        let connected = self.broker()?.connect().await?;
        *self.address.write().unwrap_or_else(PoisonError::into_inner) = Some(connected.clone());
        self.connected.store(true, Ordering::SeqCst);
        Ok(connected)
    }

    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    /// Container mode: Home Assistant's address, where a person signs in.
    #[must_use]
    pub fn ha_url(&self) -> Option<String> {
        self.address
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .and_then(|a| a.ha_url.clone())
    }

    fn client(&self) -> ha::Result<Client> {
        if !self.is_connected() {
            return Err(ha::Error::Transport(
                "Home Assistant is not connected yet".into(),
            ));
        }
        self.broker()
    }

    /// Supervisor mode: announces the integration through discovery.
    ///
    /// # Errors
    /// The Supervisor did not take the discovery message.
    pub async fn announce(&self) -> ha::Result<String> {
        self.client()?.announce().await
    }

    /// Container mode: who signed in with `code`, the broker trading it for their tokens.
    ///
    /// # Errors
    /// The sign-in did not finish; an [`ha::Error::SignIn`] carries the person's message.
    pub async fn sign_in(&self, code: &str, client_id: &str) -> ha::Result<CurrentUser> {
        self.broker()?.sign_in(code, client_id).await
    }

    /// Home Assistant's own `validate_config` for the triggers, conditions and actions of an
    /// owned automation or script, given as one `validate_config` payload.
    pub async fn validate_config(&self, payload: Value) -> ha::Result<Value> {
        let part = |key: &str| payload.get(key).filter(|v| !v.is_null()).cloned();
        self.client()?
            .validate_config(part("triggers"), part("conditions"), part("actions"))
            .await
    }

    /// Raises the persistent notification `app_builder_<code>`: the fallback when the
    /// integration is not set up.
    pub async fn notify(&self, code: &str, message: &str) -> ha::Result<()> {
        self.client()?.notify(code, message).await
    }

    /// Dismisses the persistent notification `app_builder_<code>`.
    pub async fn dismiss(&self, code: &str) -> ha::Result<()> {
        self.client()?.dismiss(code).await
    }
}

macro_rules! forward {
    ($( $name:ident ( $( $arg:ident : $ty:ty ),* ) -> $ret:ty; )*) => {
        #[async_trait]
        impl HomeAssistant for HaHandle {
            $( async fn $name(&self, $( $arg: $ty ),* ) -> ha::Result<$ret> {
                self.client()?.$name($( $arg ),*).await
            } )*
        }
    };
}

forward! {
    states() -> Vec<HaState>;
    state(entity_id: &str) -> Option<HaState>;
    config() -> HaConfig;
    services() -> ServiceMap;
    entity_registry() -> Vec<EntityEntry>;
    device_registry() -> Vec<DeviceEntry>;
    area_registry() -> Vec<AreaEntry>;
    floor_registry() -> Vec<FloorEntry>;
    label_registry() -> Vec<LabelEntry>;
    users() -> Vec<HaUser>;
    current_user() -> CurrentUser;
    admin_list() -> Vec<AppRecord>;
    admin_get(app_id: &str) -> AppRecord;
    admin_upload_chunk(upload_id: &str, seq: u32, data_b64: &str, last: bool) -> u64;
    admin_publish(request: &PublishRequest, upload: &Upload) -> AppRecord;
    admin_unpublish(app_id: &str, acting_user_id: &str) -> ();
    admin_set_access(app_id: &str, access: Access, users: &[String], acting_user_id: &str) -> AppRecord;
    admin_activity(app_id: &str, limit: u32) -> Vec<Activity>;
    issue_create(issue_id: &str, placeholders: &BTreeMap<String, String>) -> ();
    issue_delete(issue_id: &str) -> ();
    registry_get(entity_id: &str) -> Option<EntityEntry>;
    registry_find(platform: &str, unique_id: &str) -> Option<EntityEntry>;
    registry_rename(entity_id: &str, new_entity_id: &str) -> ();
    wait_registry_entry(platform: &str, unique_id: &str, timeout: Duration) -> Option<EntityEntry>;
    helper_create(domain: &str, config: &Value) -> Value;
    helper_list(domain: &str) -> Vec<Value>;
    helper_update(domain: &str, item_id: &str, config: &Value) -> Value;
    helper_delete(domain: &str, item_id: &str) -> ();
    config_item_get(kind: ConfigKind, id: &str) -> Option<Value>;
    config_item_set(kind: ConfigKind, id: &str, config: &Value) -> ();
    config_item_delete(kind: ConfigKind, id: &str) -> ();
    owned_write(app: &AppScope, write: &OwnedWrite) -> Value;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_broker_that_does_not_answer_holds_up_no_start() {
        let (ours, theirs) = protocol::Channel::pair().unwrap();
        let _wedged = protocol::Channel::new(theirs).unwrap();
        let handle = HaHandle::new();
        let client = Client::new(ours).unwrap();
        let attached =
            tokio::time::timeout(Duration::from_secs(1), async { handle.attach(client) }).await;
        assert!(attached.is_ok(), "the start waited for the broker");
        assert!(handle.broker().is_ok(), "the client was not taken");
        assert_eq!(handle.ha_url(), None);
    }
}
