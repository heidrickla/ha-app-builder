//! The builder's side: [`Client`] asks the broker for each operation and implements
//! [`HomeAssistant`] with them.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use protocol::{Channel, Piece, RecvError, Writer};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::oneshot;

use super::link::{self, MAX_REPLY, MAX_REQUEST, Pieces};
use super::{Connected, Fault, Op, Outcome, WRITE_LIMIT};
use crate::api::{ConfigKind, HomeAssistant};
use crate::error::{Error, Result};
use crate::types::{
    Access, Activity, AppRecord, AppScope, AreaEntry, CurrentUser, DeviceEntry, EntityEntry,
    FloorEntry, HaConfig, HaState, HaUser, HelperDomain, LabelEntry, OwnedWrite, PublishRequest,
    ServiceMap, Upload,
};

struct Inner {
    writer: Writer,
    next: AtomicU64,
    pending: Mutex<HashMap<u64, oneshot::Sender<Outcome>>>,
    closed: AtomicBool,
}

impl Inner {
    fn pending(&self) -> std::sync::MutexGuard<'_, HashMap<u64, oneshot::Sender<Outcome>>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Hands each reply to whoever waits for it, until the broker closes the channel; then
    /// every call still waiting fails.
    fn read(&self, chan: &Channel) {
        let mut open = Pieces::new(MAX_REPLY, MAX_REPLY);
        loop {
            match chan.recv::<Piece>() {
                Ok((piece, _)) => match open.add(&piece) {
                    Ok(Some((id, bytes))) => {
                        let outcome =
                            serde_json::from_slice::<Outcome>(&bytes).unwrap_or_else(|e| {
                                Outcome::Failed(Fault::Protocol(format!(
                                    "the broker's reply does not parse: {e}"
                                )))
                            });
                        if let Some(waiter) = self.pending().remove(&id) {
                            let _ = waiter.send(outcome);
                        }
                    }
                    Ok(None) => {}
                    Err((id, why)) => {
                        if let Some(waiter) = self.pending().remove(&id) {
                            let _ = waiter.send(Outcome::Failed(Fault::Protocol(why)));
                        }
                    }
                },
                Err(RecvError::Refused { id: Some(id), why }) => {
                    if let Some(waiter) = self.pending().remove(&id) {
                        let _ = waiter.send(Outcome::Failed(Fault::Protocol(why)));
                    }
                }
                Err(RecvError::Refused { id: None, .. }) => {}
                Err(RecvError::Closed | RecvError::Io(_)) => break,
            }
        }
        self.closed.store(true, Ordering::SeqCst);
        // Dropping the senders fails every call that waits.
        self.pending().clear();
    }
}

/// The builder's handle on the broker. Clones share the channel; when the last is dropped the
/// channel is shut down, so the broker sees it close and ends.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
    _open: Arc<Open>,
}

/// A copy of the channel's descriptor, which shuts the channel down when the last client goes:
/// the thread that reads the replies holds the channel too, so it would never close.
struct Open(Channel);

impl Drop for Open {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

impl Client {
    /// Takes the builder's end of the channel to the broker and starts the thread that reads
    /// its replies.
    pub fn new(chan: Channel) -> std::io::Result<Self> {
        let open = Arc::new(Open(Channel::new(
            std::os::fd::AsFd::as_fd(&chan).try_clone_to_owned()?,
        )?));
        let inner = Arc::new(Inner {
            writer: chan.writer()?,
            next: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
        });
        let reading = inner.clone();
        std::thread::Builder::new()
            .name("broker-replies".to_owned())
            .spawn(move || reading.read(&chan))?;
        Ok(Self { inner, _open: open })
    }

    /// As [`Client::new`], from the descriptor the warden gave ([`protocol::Op::Broker`]).
    pub fn from_fd(fd: std::os::fd::OwnedFd) -> std::io::Result<Self> {
        Self::new(Channel::new(fd)?)
    }

    /// Whether the broker has closed the channel.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::SeqCst)
    }

    /// Sends `bytes` and waits for the answer until `deadline`, past which the call fails and a
    /// late answer is dropped.
    async fn send_bytes(&self, bytes: &[u8], deadline: Duration) -> Result<Value> {
        if bytes.len() > MAX_REQUEST {
            return Err(Error::Protocol(format!(
                "a request of {} bytes is over the broker's limit of {MAX_REQUEST}",
                bytes.len()
            )));
        }
        if self.is_closed() {
            return Err(Error::Closed("the HA broker has gone".into()));
        }
        let id = self.inner.next.fetch_add(1, Ordering::Relaxed);
        let (reply, answer) = oneshot::channel();
        self.inner.pending().insert(id, reply);
        if let Err(e) = link::send(&self.inner.writer, id, bytes) {
            self.inner.pending().remove(&id);
            return Err(Error::Closed(format!(
                "the HA broker cannot be reached: {e}"
            )));
        }
        match tokio::time::timeout(deadline, answer).await {
            Ok(Ok(Outcome::Done(value))) => Ok(value),
            Ok(Ok(Outcome::Failed(fault))) => Err(fault.into()),
            Ok(Err(_)) => Err(Error::Disconnected),
            Err(_) => {
                self.inner.pending().remove(&id);
                Err(Error::Timeout(deadline))
            }
        }
    }

    async fn call(&self, op: &Op) -> Result<Value> {
        self.send_bytes(&serde_json::to_vec(op)?, deadline(op))
            .await
    }

    async fn get<T: DeserializeOwned>(&self, op: &Op) -> Result<T> {
        Ok(serde_json::from_value(self.call(op).await?)?)
    }

    async fn done(&self, op: &Op) -> Result<()> {
        self.call(op).await.map(|_| ())
    }

    /// Tests only: sends `bytes` as a message, whatever they are.
    #[cfg(feature = "testing")]
    pub async fn call_untyped(&self, bytes: &[u8]) -> Result<Value> {
        self.send_bytes(bytes, DEADLINE).await
    }

    /// Has the broker connect, if it has not, and says how it reached Home Assistant.
    pub async fn connect(&self) -> Result<Connected> {
        self.get(&Op::Connect).await
    }

    /// How the broker reaches Home Assistant, without connecting: its mode and, in a container,
    /// the address people sign in at.
    pub async fn address(&self) -> Result<Connected> {
        self.get(&Op::Address).await
    }

    /// The address, asked again with a growing pause until the broker answers; `None` once the
    /// broker has closed the channel.
    pub async fn address_until_known(&self) -> Option<Connected> {
        let mut pause = Duration::from_millis(250);
        loop {
            match self.address().await {
                Ok(address) => return Some(address),
                Err(_) if self.is_closed() => return None,
                Err(_) => {
                    tokio::time::sleep(pause).await;
                    pause = (pause * 2).min(Duration::from_secs(30));
                }
            }
        }
    }

    /// Home Assistant's `validate_config` of the parts given.
    pub async fn validate_config(
        &self,
        triggers: Option<Value>,
        conditions: Option<Value>,
        actions: Option<Value>,
    ) -> Result<Value> {
        self.call(&Op::ValidateConfig {
            triggers,
            conditions,
            actions,
        })
        .await
    }

    /// Raises the persistent notification `app_builder_<code>`.
    pub async fn notify(&self, code: &str, message: &str) -> Result<()> {
        self.done(&Op::Notify {
            code: code.to_owned(),
            message: message.to_owned(),
        })
        .await
    }

    /// Dismisses the persistent notification `app_builder_<code>`.
    pub async fn dismiss(&self, code: &str) -> Result<()> {
        self.done(&Op::Dismiss {
            code: code.to_owned(),
        })
        .await
    }

    /// Supervisor mode: announces the integration through discovery; the answer is the slug.
    pub async fn announce(&self) -> Result<String> {
        self.get(&Op::Announce).await
    }

    /// Container mode: who signed in with `code`. The message of an `Error::SignIn` is for them.
    pub async fn sign_in(&self, code: &str, client_id: &str) -> Result<CurrentUser> {
        self.get(&Op::SignIn {
            code: code.to_owned(),
            client_id: client_id.to_owned(),
        })
        .await
    }
}

/// How long an answer may take: room for the Home Assistant calls an operation makes, each of
/// which has a timeout of its own in the broker.
const DEADLINE: Duration = Duration::from_secs(90);

/// The margin a wait for a registry entry gets beyond its own timeout.
pub const WAIT_MARGIN: Duration = Duration::from_secs(30);

/// The room an owned write leaves past the last moment the broker may start it: the write's own
/// limit and a margin, so the write has ended before the builder stops waiting.
const START_ROOM: Duration = WRITE_LIMIT.saturating_add(Duration::from_secs(15));

/// The last moment the broker may start an owned write sent now.
fn start_by() -> u64 {
    let room = (2 * DEADLINE).saturating_sub(START_ROOM);
    protocol::monotonic_ms().saturating_add(u64::try_from(room.as_millis()).unwrap_or(0))
}

/// The deadline of `op`: the address the broker knows at once, a wait its own timeout and the
/// margin, the operations that make several calls (a change weighed by the judge, a publish
/// with its records, a sign-in, the first connect) longer, and the rest [`DEADLINE`].
fn deadline(op: &Op) -> Duration {
    match op {
        Op::Address => Duration::from_secs(5),
        Op::WaitRegistryEntry { timeout_ms, .. } => {
            Duration::from_millis(*timeout_ms).saturating_add(WAIT_MARGIN)
        }
        Op::OwnedWrite { .. } | Op::SignIn { .. } | Op::Connect => 2 * DEADLINE,
        Op::AdminPublish { .. } => 4 * DEADLINE,
        _ => DEADLINE,
    }
}

fn helper(domain: &str) -> Result<HelperDomain> {
    HelperDomain::parse(domain).ok_or_else(|| Error::UnsupportedKind(domain.to_owned()))
}

/// The plain helper, configuration and registry changes carry no app; every change to an owned
/// entity goes through [`HomeAssistant::owned_write`] so the broker can weigh it.
fn unjudged() -> Error {
    Error::Unsupported("an owned write without its app")
}

#[async_trait]
impl HomeAssistant for Client {
    async fn states(&self) -> Result<Vec<HaState>> {
        self.get(&Op::States).await
    }
    async fn state(&self, entity_id: &str) -> Result<Option<HaState>> {
        self.get(&Op::State {
            entity_id: entity_id.to_owned(),
        })
        .await
    }
    async fn config(&self) -> Result<HaConfig> {
        self.get(&Op::Config).await
    }
    async fn services(&self) -> Result<ServiceMap> {
        self.get(&Op::Services).await
    }
    async fn entity_registry(&self) -> Result<Vec<EntityEntry>> {
        self.get(&Op::EntityRegistry).await
    }
    async fn device_registry(&self) -> Result<Vec<DeviceEntry>> {
        self.get(&Op::DeviceRegistry).await
    }
    async fn area_registry(&self) -> Result<Vec<AreaEntry>> {
        self.get(&Op::AreaRegistry).await
    }
    async fn floor_registry(&self) -> Result<Vec<FloorEntry>> {
        self.get(&Op::FloorRegistry).await
    }
    async fn label_registry(&self) -> Result<Vec<LabelEntry>> {
        self.get(&Op::LabelRegistry).await
    }
    async fn users(&self) -> Result<Vec<HaUser>> {
        self.get(&Op::Users).await
    }
    async fn current_user(&self) -> Result<CurrentUser> {
        self.get(&Op::CurrentUser).await
    }

    async fn admin_list(&self) -> Result<Vec<AppRecord>> {
        self.get(&Op::AdminList).await
    }
    async fn admin_get(&self, app_id: &str) -> Result<AppRecord> {
        self.get(&Op::AdminGet {
            app_id: app_id.to_owned(),
        })
        .await
    }
    async fn admin_upload_chunk(
        &self,
        upload_id: &str,
        seq: u32,
        data_b64: &str,
        last: bool,
    ) -> Result<u64> {
        self.get(&Op::AdminUpload {
            upload_id: upload_id.to_owned(),
            seq,
            data: data_b64.to_owned(),
            last,
        })
        .await
    }
    async fn admin_publish(&self, request: &PublishRequest, upload: &Upload) -> Result<AppRecord> {
        self.get(&Op::AdminPublish {
            request: request.clone(),
            upload_id: upload.upload_id.clone(),
            sha256: upload.sha256.clone(),
            size: upload.size,
        })
        .await
    }
    async fn admin_unpublish(&self, app_id: &str, acting_user_id: &str) -> Result<()> {
        self.done(&Op::AdminUnpublish {
            app_id: app_id.to_owned(),
            acting_user_id: acting_user_id.to_owned(),
        })
        .await
    }
    async fn admin_set_access(
        &self,
        app_id: &str,
        access: Access,
        users: &[String],
        acting_user_id: &str,
    ) -> Result<AppRecord> {
        self.get(&Op::AdminSetAccess {
            app_id: app_id.to_owned(),
            access,
            users: users.to_vec(),
            acting_user_id: acting_user_id.to_owned(),
        })
        .await
    }
    async fn admin_activity(&self, app_id: &str, limit: u32) -> Result<Vec<Activity>> {
        self.get(&Op::AdminActivity {
            app_id: app_id.to_owned(),
            limit,
        })
        .await
    }
    async fn issue_create(
        &self,
        issue_id: &str,
        placeholders: &BTreeMap<String, String>,
    ) -> Result<()> {
        self.done(&Op::IssueCreate {
            issue_id: issue_id.to_owned(),
            placeholders: placeholders.clone(),
        })
        .await
    }
    async fn issue_delete(&self, issue_id: &str) -> Result<()> {
        self.done(&Op::IssueDelete {
            issue_id: issue_id.to_owned(),
        })
        .await
    }

    async fn registry_get(&self, entity_id: &str) -> Result<Option<EntityEntry>> {
        self.get(&Op::RegistryGet {
            entity_id: entity_id.to_owned(),
        })
        .await
    }
    async fn registry_rename(&self, _entity_id: &str, _new_entity_id: &str) -> Result<()> {
        Err(unjudged())
    }
    async fn wait_registry_entry(
        &self,
        platform: &str,
        unique_id: &str,
        timeout: Duration,
    ) -> Result<Option<EntityEntry>> {
        self.get(&Op::WaitRegistryEntry {
            platform: platform.to_owned(),
            unique_id: unique_id.to_owned(),
            timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
        })
        .await
    }

    async fn helper_create(&self, _domain: &str, _config: &Value) -> Result<Value> {
        Err(unjudged())
    }
    async fn helper_list(&self, domain: &str) -> Result<Vec<Value>> {
        self.get(&Op::HelperList {
            domain: helper(domain)?,
        })
        .await
    }
    async fn helper_update(&self, _domain: &str, _item_id: &str, _config: &Value) -> Result<Value> {
        Err(unjudged())
    }
    async fn helper_delete(&self, _domain: &str, _item_id: &str) -> Result<()> {
        Err(unjudged())
    }

    async fn config_item_get(&self, kind: ConfigKind, id: &str) -> Result<Option<Value>> {
        self.get(&Op::ConfigItemGet {
            kind,
            id: id.to_owned(),
        })
        .await
    }
    async fn config_item_set(&self, _kind: ConfigKind, _id: &str, _config: &Value) -> Result<()> {
        Err(unjudged())
    }
    async fn config_item_delete(&self, _kind: ConfigKind, _id: &str) -> Result<()> {
        Err(unjudged())
    }

    async fn owned_write(&self, app: &AppScope, write: &OwnedWrite) -> Result<Value> {
        self.call(&Op::OwnedWrite {
            app: app.clone(),
            write: write.clone(),
            start_by: start_by(),
        })
        .await
    }
}

/// Tests only: a broker served in this process for `endpoint`, over a channel of its own, and
/// the client of it. The builder's tests reach their mock Home Assistant through it.
#[cfg(feature = "testing")]
pub fn in_process(endpoint: crate::endpoint::Endpoint) -> std::io::Result<Client> {
    in_process_kept(endpoint, super::Kept::memory())
}

/// Tests only: as [`in_process`], with the broker's notes kept in `kept`.
#[cfg(feature = "testing")]
pub fn in_process_kept(
    endpoint: crate::endpoint::Endpoint,
    kept: super::Kept,
) -> std::io::Result<Client> {
    let (ours, theirs) = Channel::pair()?;
    let address = Connected {
        mode: endpoint.mode,
        ha_url: endpoint.ha_url(),
    };
    let served = super::serve(Channel::new(theirs)?, address, Ok(endpoint), kept)?;
    drop(served);
    Client::new(ours)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A write the broker may still start has ended, within its limit, before the
    /// builder stops waiting for it.
    #[test]
    fn an_owned_write_ends_before_the_builder_stops_waiting() {
        let op = Op::OwnedWrite {
            app: AppScope {
                app_id: "a".into(),
                acting_user_id: "u".into(),
                manifest: Value::Null,
                grants: Vec::new(),
                access: Access::Admins,
                users: Vec::new(),
            },
            write: OwnedWrite::HelperDelete {
                entity_id: "timer.a".into(),
                domain: HelperDomain::Timer,
                item_id: "a".into(),
            },
            start_by: 0,
        };
        let sent = protocol::monotonic_ms();
        let latest_end = start_by().saturating_add(u64::try_from(WRITE_LIMIT.as_millis()).unwrap());
        let given_up = sent + u64::try_from(deadline(&op).as_millis()).unwrap();
        assert!(latest_end < given_up, "{latest_end} against {given_up}");
    }

    /// The address is asked again until the broker answers it.
    #[tokio::test]
    async fn the_address_is_asked_again_until_it_is_known() {
        let (ours, theirs) = Channel::pair().unwrap();
        let theirs = Channel::new(theirs).unwrap();
        let writer = theirs.writer().unwrap();
        let answering = std::thread::spawn(move || {
            let mut open = Pieces::new(MAX_REQUEST, MAX_REQUEST);
            let mut asked = 0;
            while let Ok((piece, _)) = theirs.recv::<Piece>() {
                let Ok(Some((id, _))) = open.add(&piece) else {
                    continue;
                };
                asked += 1;
                let outcome = if asked < 3 {
                    Outcome::Failed(Fault::Transport("not yet".into()))
                } else {
                    Outcome::Done(serde_json::json!({"mode": "container", "ha_url": "http://ha"}))
                };
                let bytes = serde_json::to_vec(&outcome).unwrap();
                link::send_waiting(&writer, id, &bytes).unwrap();
            }
            asked
        });
        let client = Client::new(ours).unwrap();
        let known = tokio::time::timeout(Duration::from_secs(20), client.address_until_known())
            .await
            .expect("the address was never known");
        assert_eq!(known.and_then(|a| a.ha_url).as_deref(), Some("http://ha"));
        drop(client);
        assert_eq!(answering.join().unwrap(), 3);
    }
}
