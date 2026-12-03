//! The broker's side: each [`Op`] checked, weighed when it changes an owned entity or names
//! what an app owns, and run with the one [`HaClient`] that holds the token.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use protocol::{Channel, Piece, RecvError, Writer};
use reqwest::header::CONTENT_TYPE;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};
use tracing::warn;

use super::link::{self, MAX_HELD, MAX_REPLY, MAX_REQUEST, Pieces};
use super::owners::{self, Intent, Item, Kept, Owners, Registry, Touches};
use super::{Connected, Fault, Op, Outcome, WRITE_LIMIT};
use crate::api::HomeAssistant as _;
use crate::client::HaClient;
use crate::endpoint::{Endpoint, Secret};
use crate::error::{Error, Result};
use crate::supervisor::Supervisor;
use crate::types::{AppScope, CurrentUser, HaState, Judgement, OwnedWrite, PublishRequest, Upload};
use crate::ws::{WsClient, WsOptions};

/// The most operations running at once; one more is refused.
const MAX_RUNNING: usize = 32;

/// The most bytes of answers held on their way out, counted in [`UNIT`]s.
const ANSWER_BUDGET: usize = 2 * MAX_REPLY;
const UNIT: usize = 1024;

/// The longest wait for a registry entry an operation may ask for.
const MAX_WAIT: Duration = Duration::from_mins(2);

/// How long a create waits for its item's registry entry, which carries the integration's mark.
const BIND_WAIT: Duration = Duration::from_secs(10);

/// The broker's serving, which ends when the builder closes its end of the channel.
pub struct Served {
    done: oneshot::Receiver<()>,
}

impl Served {
    /// Resolves once the channel has closed.
    pub async fn closed(self) {
        let _ = self.done.await;
    }
}

struct State {
    address: Connected,
    /// The endpoint, or why the handoff names none: every operation that needs it says why.
    endpoint: std::result::Result<Endpoint, String>,
    client: tokio::sync::Mutex<Option<HaClient>>,
    http: reqwest::Client,
    running: AtomicUsize,
    owners: Owners,
}

/// Serves `chan` for `endpoint` on the tokio runtime this is called from: a thread reads the
/// requests, each runs as a task, and its answer goes back as pieces. Without an endpoint it
/// still serves, and each operation that needs Home Assistant fails with the reason. What each
/// app owns is kept in `kept`.
pub fn serve(
    chan: Channel,
    address: Connected,
    endpoint: std::result::Result<Endpoint, String>,
    kept: Kept,
) -> io::Result<Served> {
    let runtime = tokio::runtime::Handle::try_current().map_err(io::Error::other)?;
    crate::ws::ensure_crypto();
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(io::Error::other)?;
    let state = Arc::new(State {
        address,
        endpoint,
        client: tokio::sync::Mutex::new(None),
        http,
        running: AtomicUsize::new(0),
        owners: Owners::kept_in(kept),
    });
    let outbox = Outbox::new(chan.writer()?, ANSWER_BUDGET)?;
    let (finished, done) = oneshot::channel();
    std::thread::Builder::new()
        .name("broker-requests".to_owned())
        .spawn(move || {
            read(&chan, &outbox, &state, &runtime);
            let _ = finished.send(());
        })?;
    Ok(Served { done })
}

/// The answers on their way to the builder, held within a budget of bytes: a builder that does
/// not read them stops the broker taking requests, and never makes it hold more.
struct Outbox {
    queue: mpsc::Sender<(u64, Vec<u8>, OwnedSemaphorePermit)>,
    budget: Arc<Semaphore>,
    units: usize,
    queued: Arc<AtomicUsize>,
    /// Answers are serialized one at a time, each once the one before has its room, so at most
    /// one serialized answer waits outside the budget.
    serializing: tokio::sync::Mutex<()>,
    waiting: AtomicUsize,
}

impl Outbox {
    /// One thread sends the answers in turn, each until it is out on the channel.
    fn new(writer: Writer, budget: usize) -> io::Result<Arc<Self>> {
        let (queue, mut answers) = mpsc::channel::<(u64, Vec<u8>, OwnedSemaphorePermit)>(64);
        let queued = Arc::new(AtomicUsize::new(0));
        let sent = queued.clone();
        std::thread::Builder::new()
            .name("broker-answers".to_owned())
            .spawn(move || {
                while let Some((id, bytes, room)) = answers.blocking_recv() {
                    let _ = link::send_waiting(&writer, id, &bytes);
                    sent.fetch_sub(bytes.len(), Ordering::SeqCst);
                    drop(room);
                }
            })?;
        let units = (budget / UNIT).max(1);
        Ok(Arc::new(Self {
            queue,
            budget: Arc::new(Semaphore::new(units)),
            units,
            queued,
            serializing: tokio::sync::Mutex::new(()),
            waiting: AtomicUsize::new(0),
        }))
    }

    /// Queues the answer once the budget has room for it.
    async fn answer(&self, id: u64, outcome: &Outcome) {
        let one = self.serializing.lock().await;
        let bytes = serde_json::to_vec(outcome)
            .ok()
            .filter(|b| b.len() <= MAX_REPLY)
            .unwrap_or_else(|| {
                let too_big = Outcome::Failed(Fault::Protocol(format!(
                    "the answer is over the limit of {MAX_REPLY} bytes"
                )));
                serde_json::to_vec(&too_big).unwrap_or_default()
            });
        let units = bytes.len().div_ceil(UNIT).clamp(1, self.units);
        self.waiting.fetch_add(bytes.len(), Ordering::SeqCst);
        let room = self
            .budget
            .clone()
            .acquire_many_owned(u32::try_from(units).unwrap_or(u32::MAX))
            .await;
        self.waiting.fetch_sub(bytes.len(), Ordering::SeqCst);
        drop(one);
        let Ok(room) = room else {
            return;
        };
        self.queued.fetch_add(bytes.len(), Ordering::SeqCst);
        let _ = self.queue.send((id, bytes, room)).await;
    }

    /// The bytes of answers queued and not yet out.
    #[cfg(test)]
    fn queued(&self) -> usize {
        self.queued.load(Ordering::SeqCst)
    }

    /// The bytes of answers serialized and waiting for room in the budget.
    #[cfg(test)]
    fn waiting(&self) -> usize {
        self.waiting.load(Ordering::SeqCst)
    }
}

fn refuse(outbox: &Outbox, runtime: &tokio::runtime::Handle, id: u64, why: String) {
    runtime.block_on(outbox.answer(id, &Outcome::Failed(Fault::Refused(why))));
}

fn read(
    chan: &Channel,
    outbox: &Arc<Outbox>,
    state: &Arc<State>,
    runtime: &tokio::runtime::Handle,
) {
    let mut open = Pieces::new(MAX_REQUEST, MAX_HELD);
    let refuse = |id, why| refuse(outbox, runtime, id, why);
    loop {
        let (id, bytes) = match chan.recv::<Piece>() {
            Ok((piece, _)) => match open.add(&piece) {
                Ok(Some(whole)) => whole,
                Ok(None) => continue,
                Err((id, why)) => {
                    refuse(id, why);
                    continue;
                }
            },
            Err(RecvError::Refused { id: Some(id), why }) => {
                refuse(id, why);
                continue;
            }
            Err(RecvError::Refused { id: None, .. }) => continue,
            Err(RecvError::Closed | RecvError::Io(_)) => return,
        };
        let op = match serde_json::from_slice::<Op>(&bytes) {
            Ok(op) => op,
            Err(e) => {
                refuse(id, format!("not a typed operation: {e}"));
                continue;
            }
        };
        if id == 0 {
            refuse(id, "request 0 is the broker's own".to_owned());
            continue;
        }
        if let Err(why) = check(&op) {
            refuse(id, why);
            continue;
        }
        if state.running.fetch_add(1, Ordering::SeqCst) >= MAX_RUNNING {
            state.running.fetch_sub(1, Ordering::SeqCst);
            refuse(id, format!("{MAX_RUNNING} operations are running already"));
            continue;
        }
        let state = state.clone();
        let outbox = outbox.clone();
        runtime.spawn(async move {
            let outcome = match state.run(op).await {
                Ok(value) => Outcome::Done(value),
                Err(error) => Outcome::Failed(error.into()),
            };
            // An operation counts as running until its answer is queued.
            outbox.answer(id, &outcome).await;
            state.running.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

fn is_entity_id(id: &str) -> bool {
    let plain = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    };
    id.len() <= 255
        && id
            .split_once('.')
            .is_some_and(|(d, o)| plain(d) && plain(o))
}

/// An id that becomes one segment of a path: letters, digits, `_` and `-`.
fn is_plain_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 255
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_text(text: &str, max: usize) -> bool {
    text.len() <= max && !text.chars().any(char::is_control)
}

fn is_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 64
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Checks the arguments of `op`: each names only what its operation is about.
fn check(op: &Op) -> std::result::Result<(), String> {
    let entity = |id: &str| {
        is_entity_id(id)
            .then_some(())
            .ok_or_else(|| format!("{id:?} is not an entity id"))
    };
    let plain = |id: &str| {
        is_plain_id(id)
            .then_some(())
            .ok_or_else(|| format!("{id:?} is not a plain id"))
    };
    let text = |t: &str, max: usize| {
        is_text(t, max)
            .then_some(())
            .ok_or_else(|| format!("a value of over {max} bytes or with a control character"))
    };
    match op {
        Op::State { entity_id } | Op::RegistryGet { entity_id } => entity(entity_id),
        Op::ConfigItemGet { id, .. } => plain(id),
        Op::OwnedWrite { app, write, .. } => {
            text(&app.app_id, 255)?;
            text(&app.acting_user_id, 255)?;
            entity(write.entity_id())?;
            if write.entity_id().split_once('.').map(|(d, _)| d) != Some(write.domain()) {
                return Err(format!(
                    "{} is not an entity of {}",
                    write.entity_id(),
                    write.domain()
                ));
            }
            match write {
                OwnedWrite::HelperCreate { .. } | OwnedWrite::ConfigCreate { .. } => Ok(()),
                OwnedWrite::HelperUpdate { item_id, .. }
                | OwnedWrite::HelperDelete { item_id, .. } => plain(item_id),
                OwnedWrite::ConfigSet { id, .. } | OwnedWrite::ConfigDelete { id, .. } => plain(id),
                OwnedWrite::Rename { new_entity_id, .. } => {
                    entity(new_entity_id)?;
                    if new_entity_id.split_once('.').map(|(d, _)| d) != Some(write.domain()) {
                        return Err("a rename keeps the entity's domain".to_owned());
                    }
                    Ok(())
                }
            }
        }
        Op::WaitRegistryEntry {
            platform,
            unique_id,
            timeout_ms,
        } => {
            text(platform, 255)?;
            text(unique_id, 255)?;
            if Duration::from_millis(*timeout_ms) > MAX_WAIT {
                return Err(format!("a wait of over {MAX_WAIT:?}"));
            }
            Ok(())
        }
        Op::Notify { code, message } => {
            if !is_code(code) {
                return Err(format!("{code:?} is not a notification code"));
            }
            if message.len() > 4096 {
                return Err("a notification of over 4096 bytes".to_owned());
            }
            Ok(())
        }
        Op::Dismiss { code } => is_code(code)
            .then_some(())
            .ok_or_else(|| format!("{code:?} is not a notification code")),
        Op::IssueCreate { issue_id, .. } | Op::IssueDelete { issue_id } => is_code(issue_id)
            .then_some(())
            .ok_or_else(|| format!("{issue_id:?} is not an issue id")),
        Op::AdminPublish { request, .. } => {
            text(&request.app_id, 255)?;
            text(&request.acting_user_id, 255)
        }
        Op::AdminGet { app_id }
        | Op::AdminUnpublish { app_id, .. }
        | Op::AdminSetAccess { app_id, .. }
        | Op::AdminActivity { app_id, .. } => text(app_id, 255),
        Op::AdminUpload { upload_id, .. } => text(upload_id, 255),
        Op::SignIn { code, client_id } => {
            text(code, 2048)?;
            text(client_id, 2048)?;
            if !(client_id.starts_with("http://") || client_id.starts_with("https://")) {
                return Err("the client id is the builder's own address".to_owned());
            }
            Ok(())
        }
        Op::Connect
        | Op::Address
        | Op::States
        | Op::Config
        | Op::Services
        | Op::EntityRegistry
        | Op::DeviceRegistry
        | Op::AreaRegistry
        | Op::FloorRegistry
        | Op::LabelRegistry
        | Op::Users
        | Op::CurrentUser
        | Op::AdminList
        | Op::HelperList { .. }
        | Op::ValidateConfig { .. }
        | Op::Announce => Ok(()),
    }
}

fn value<T: Serialize>(answer: T) -> Result<Value> {
    Ok(serde_json::to_value(answer)?)
}

/// Percent-encoding for a form value: every byte but the unreserved ones.
fn pct(text: &str) -> String {
    use std::fmt::Write as _;
    text.bytes().fold(String::new(), |mut out, b| {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
        out
    })
}

/// A builder that has stopped waiting may be undoing what came before: a change is not
/// started after the moment it gave.
fn in_time(start_by: u64) -> Result<()> {
    let now = protocol::monotonic_ms();
    if now > start_by {
        return Err(Error::Refused(format!(
            "the change came {} ms after the last moment it could start, and was not made",
            now - start_by
        )));
    }
    Ok(())
}

/// A change to Home Assistant, bounded once it is started.
async fn bounded<T>(change: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(WRITE_LIMIT, change)
        .await
        .map_err(|_| Error::Timeout(WRITE_LIMIT))?
}

/// Removes `item` from Home Assistant; one already gone counts as removed.
async fn remove(c: &HaClient, item: &Item) -> Result<()> {
    let removed = if let Some(helper) = crate::types::HelperDomain::parse(&item.kind) {
        c.helper_delete(helper.name(), &item.id).await
    } else {
        let kind = match item.kind.as_str() {
            "automation" => crate::api::ConfigKind::Automation,
            "script" => crate::api::ConfigKind::Script,
            other => return Err(Error::UnsupportedKind(other.to_owned())),
        };
        c.config_item_delete(kind, &item.id).await
    };
    match removed {
        Err(error) if error.is_not_found() => Ok(()),
        other => other,
    }
}

impl State {
    fn endpoint(&self) -> Result<&Endpoint> {
        self.endpoint
            .as_ref()
            .map_err(|why| Error::Config(why.clone()))
    }

    /// The connected client; the first operation connects.
    async fn ha(&self) -> Result<HaClient> {
        let endpoint = self.endpoint()?;
        let mut held = self.client.lock().await;
        if let Some(client) = held.as_ref() {
            return Ok(client.clone());
        }
        let client = HaClient::connect(endpoint, WsOptions::default()).await?;
        *held = Some(client.clone());
        Ok(client)
    }

    async fn run(&self, op: Op) -> Result<Value> {
        match &op {
            Op::SignIn { code, client_id } => return value(self.sign_in(code, client_id).await?),
            Op::Address => return value(&self.address),
            _ => {}
        }
        let c = self.ha().await?;
        match op {
            Op::Connect => value(&self.address),
            // A state reaches the builder whole but for the access token, so it builds for the
            // home as Home Assistant shows it.
            Op::States => value(
                c.states()
                    .await?
                    .into_iter()
                    .map(HaState::without_tokens)
                    .collect::<Vec<_>>(),
            ),
            Op::State { entity_id } => {
                value(c.state(&entity_id).await?.map(HaState::without_tokens))
            }
            Op::Config => value(c.config().await?),
            Op::Services => value(c.services().await?),
            Op::EntityRegistry => value(c.entity_registry().await?),
            Op::DeviceRegistry => value(c.device_registry().await?),
            Op::AreaRegistry => value(c.area_registry().await?),
            Op::FloorRegistry => value(c.floor_registry().await?),
            Op::LabelRegistry => value(c.label_registry().await?),
            Op::Users => value(c.users().await?),
            Op::CurrentUser => value(c.current_user().await?),
            Op::AdminList => value(c.admin_list().await?),
            Op::AdminGet { app_id } => value(c.admin_get(&app_id).await?),
            Op::AdminUpload {
                upload_id,
                seq,
                data,
                last,
            } => value(c.admin_upload_chunk(&upload_id, seq, &data, last).await?),
            Op::AdminPublish {
                request,
                upload_id,
                sha256,
                size,
            } => {
                let _turn = self.owners.writing().await?;
                let request = self.weigh_records(&c, &request).await?;
                let upload = Upload {
                    upload_id,
                    sha256,
                    size,
                };
                value(c.admin_publish(&request, &upload).await?)
            }
            Op::AdminUnpublish {
                app_id,
                acting_user_id,
            } => {
                let _turn = self.owners.writing().await?;
                c.admin_unpublish(&app_id, &acting_user_id).await?;
                self.owners.forget_app(&app_id).await?;
                value(())
            }
            Op::AdminSetAccess {
                app_id,
                access,
                users,
                acting_user_id,
            } => value(
                c.admin_set_access(&app_id, access, &users, &acting_user_id)
                    .await?,
            ),
            Op::AdminActivity { app_id, limit } => value(c.admin_activity(&app_id, limit).await?),
            Op::IssueCreate {
                issue_id,
                placeholders,
            } => value(c.issue_create(&issue_id, &placeholders).await?),
            Op::IssueDelete { issue_id } => value(c.issue_delete(&issue_id).await?),
            Op::RegistryGet { entity_id } => value(c.registry_get(&entity_id).await?),
            Op::WaitRegistryEntry {
                platform,
                unique_id,
                timeout_ms,
            } => value(
                c.wait_registry_entry(&platform, &unique_id, Duration::from_millis(timeout_ms))
                    .await?,
            ),
            Op::HelperList { domain } => value(c.helper_list(domain.name()).await?),
            Op::ConfigItemGet { kind, id } => value(c.config_item_get(kind, &id).await?),
            Op::OwnedWrite {
                app,
                write,
                start_by,
            } => self.owned_write(&c, &app, &write, start_by).await,
            Op::ValidateConfig {
                triggers,
                conditions,
                actions,
            } => {
                let mut command = json!({"type": "validate_config"});
                for (key, part) in [
                    ("triggers", triggers),
                    ("conditions", conditions),
                    ("actions", actions),
                ] {
                    if let Some(part) = part.filter(|p| !p.is_null()) {
                        command[key] = part;
                    }
                }
                c.ws().command(command).await
            }
            Op::Notify { code, message } => {
                c.ws()
                    .command(json!({
                        "type": "call_service", "domain": "persistent_notification",
                        "service": "create",
                        "service_data": {
                            "notification_id": format!("app_builder_{code}"),
                            "title": "App Builder",
                            "message": message,
                        },
                    }))
                    .await
            }
            Op::Dismiss { code } => {
                c.ws()
                    .command(json!({
                        "type": "call_service", "domain": "persistent_notification",
                        "service": "dismiss",
                        "service_data": {"notification_id": format!("app_builder_{code}")},
                    }))
                    .await
            }
            Op::Announce => value(Supervisor::new(self.endpoint()?)?.register().await?),
            Op::SignIn { .. } | Op::Address => {
                Err(Error::Protocol("this operation is answered before".into()))
            }
        }
    }

    async fn token_request(
        &self,
        base: &str,
        path: &str,
        form: String,
    ) -> std::result::Result<Value, String> {
        let response = self
            .http
            .post(format!("{base}{path}"))
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(form)
            .send()
            .await
            .map_err(|_| {
                "The builder cannot reach Home Assistant to finish the sign-in.".to_owned()
            })?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err("Home Assistant did not accept the sign-in. Try again.".into());
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// The person's code traded for their tokens, who they are read with the access token,
    /// and the refresh token revoked; neither token is kept.
    async fn sign_in(&self, code: &str, client_id: &str) -> Result<CurrentUser> {
        let Some(base) = self.endpoint()?.ha_url() else {
            return Err(Error::SignIn(
                "Signing in with Home Assistant is for a container install.".into(),
            ));
        };
        let form = format!(
            "grant_type=authorization_code&code={}&client_id={}",
            pct(code),
            pct(client_id)
        );
        let tokens = self
            .token_request(&base, "/auth/token", form)
            .await
            .map_err(Error::SignIn)?;
        let access = tokens["access_token"]
            .as_str()
            .ok_or_else(|| Error::SignIn("Home Assistant sent no access token.".into()))?
            .to_owned();
        let refresh = tokens["refresh_token"].as_str().map(str::to_owned);
        let user = self.who_is(access).await;
        if let Some(refresh) = refresh
            && self
                .token_request(&base, "/auth/revoke", format!("token={}", pct(&refresh)))
                .await
                .is_err()
        {
            warn!("Home Assistant did not confirm revoking the sign-in token");
        }
        user
    }

    async fn who_is(&self, access: String) -> Result<CurrentUser> {
        let ws = WsClient::connect(
            &self.endpoint()?.ws_url,
            Secret::new(access),
            WsOptions::default(),
        )
        .await
        .map_err(|_| Error::SignIn("Home Assistant did not accept the sign-in token.".into()))?;
        let reply = ws
            .command(json!({"type": "auth/current_user"}))
            .await
            .map_err(|_| Error::SignIn("Home Assistant did not say who signed in.".into()))?;
        serde_json::from_value(reply)
            .map_err(|_| Error::SignIn("Home Assistant sent an unreadable user.".into()))
    }
}

impl State {
    /// A change to an owned entity: one to what the app owns is judged by its configuration,
    /// one to anything else goes to the judge as a change of what is not the app's, which
    /// needs a grant on it. Either is judged under the entity id Home Assistant has for the
    /// item. A create is noted durably before it is asked for and becomes the app's once its
    /// marked entry is there; a delete of the app's own forgets it. Each runs alone, and none
    /// runs while the notes cannot be kept.
    async fn owned_write(
        &self,
        c: &HaClient,
        app: &AppScope,
        write: &OwnedWrite,
        start_by: u64,
    ) -> Result<Value> {
        let _turn = self.owners.writing().await?;
        let registry = Registry::read(c).await?;
        self.owners.settle(c, &registry).await?;
        match owners::touches(c, write, &registry).await? {
            Touches::Creates => {
                if let Some(effect) = owners::owned_effect(write, write.entity_id()) {
                    self.weigh(c, app, effect).await?;
                }
                in_time(start_by)?;
                self.create(c, &app.app_id, write).await
            }
            Touches::Missing(item) => Err(Error::Command {
                code: "not_found".into(),
                message: format!(
                    "there is no {} {}; a new one is made by its create, under an id the broker picks",
                    item.kind, item.id
                ),
            }),
            Touches::Nothing => {
                in_time(start_by)?;
                bounded(c.owned_write(app, write)).await
            }
            Touches::Changes {
                item,
                entity_id,
                current,
            } => {
                let mine = self
                    .owners
                    .owned_mark(c, &app.app_id, &item, &registry)
                    .await?
                    .is_some();
                let effect = if mine {
                    owners::owned_effect(write, &entity_id)
                } else {
                    Some(owners::foreign_effect(
                        write.domain(),
                        &entity_id,
                        Some(write),
                        current,
                    ))
                };
                if let Some(effect) = effect {
                    self.weigh(c, app, effect).await?;
                }
                in_time(start_by)?;
                let made = bounded(c.owned_write(app, write)).await;
                let removes = matches!(
                    write,
                    OwnedWrite::HelperDelete { .. } | OwnedWrite::ConfigDelete { .. }
                );
                let gone = match &made {
                    Ok(_) => true,
                    Err(error) => error.is_not_found(),
                };
                if mine && removes && gone {
                    self.owners.forget(&app.app_id, &item).await?;
                }
                made
            }
        }
    }

    /// Makes an item for `app_id`: the intent is kept first, then Home Assistant makes it under
    /// the intent's nonce, and it is the app's once its entry carries the integration's mark,
    /// which is noted. A helper is made under the nonce as its name and given its configuration
    /// once it is the app's; an automation or a script is made under the nonce as its id, which
    /// the answer names. An item that gets no marked entry is removed again and the create
    /// answers why.
    async fn create(&self, c: &HaClient, app_id: &str, write: &OwnedWrite) -> Result<Value> {
        match write {
            OwnedWrite::HelperCreate {
                entity_id,
                domain,
                config,
            } => {
                let mut first = config.clone();
                let Some(fields) = first.as_object_mut() else {
                    return Err(Error::Protocol(
                        "a helper's configuration is an object".into(),
                    ));
                };
                let nonce = owners::fresh_nonce();
                fields.insert("name".into(), json!(owners::helper_name(&nonce)));
                let intent = Intent::Helper {
                    domain: domain.name().to_owned(),
                    nonce,
                };
                self.owners.intend(app_id, &intent).await?;
                // A create that fails or is not answered leaves the intent, settled later.
                let made = bounded(c.helper_create(domain.name(), &first)).await?;
                let id = made["id"]
                    .as_str()
                    .ok_or_else(|| Error::Protocol("a created helper has no id".into()))?;
                let item = Item::new(domain.name(), id);
                self.bind(c, app_id, &intent, &item, entity_id).await?;
                match bounded(c.helper_update(domain.name(), id, config)).await {
                    Ok(updated) => Ok(updated),
                    Err(error) => {
                        self.unmake(c, app_id, &item).await;
                        Err(error)
                    }
                }
            }
            OwnedWrite::ConfigCreate {
                entity_id,
                kind,
                config,
            } => {
                let nonce = owners::fresh_nonce();
                let id = owners::config_id(&nonce);
                let intent = Intent::Config {
                    kind: kind.name().to_owned(),
                    nonce,
                };
                self.owners.intend(app_id, &intent).await?;
                bounded(c.config_item_set(*kind, &id, config)).await?;
                let item = Item::new(kind.name(), &id);
                self.bind(c, app_id, &intent, &item, entity_id).await?;
                Ok(json!({"id": id}))
            }
            _ => Err(Error::Protocol(
                "only a helper's or a configuration's create makes an item".into(),
            )),
        }
    }

    /// Notes `item`, just made by `intent`, as the app's once its marked entry is there; else
    /// removes it again and answers why it is not kept.
    async fn bind(
        &self,
        c: &HaClient,
        app_id: &str,
        intent: &Intent,
        item: &Item,
        entity_id: &str,
    ) -> Result<()> {
        let entry = c
            .wait_registry_entry(&item.kind, &item.id, BIND_WAIT)
            .await?;
        let why = match entry {
            Some(entry) => match entry.instance {
                Some(mark) => return self.owners.made(app_id, intent, item, &mark).await,
                None => Error::Ledger(format!(
                    "{} has no mark from the App Builder integration, so it cannot be kept as the app's; update the integration",
                    entry.entity_id
                )),
            },
            None if item.kind == "automation" => Error::AutomationsNotIncluded {
                entity_id: entity_id.to_owned(),
            },
            None => Error::RegistryTimeout {
                entity_id: entity_id.to_owned(),
            },
        };
        match bounded(remove(c, item)).await {
            Ok(()) => self.owners.drop_intent(app_id, intent).await?,
            Err(error) => warn!(
                "the HA broker could not remove {}.{} after its create was not kept: {error}",
                item.kind, item.id
            ),
        }
        Err(why)
    }

    /// Removes an item the app owns after a later step of its create failed, and forgets it;
    /// one that cannot be removed stays the app's, to be removed later.
    async fn unmake(&self, c: &HaClient, app_id: &str, item: &Item) {
        match bounded(remove(c, item)).await {
            Ok(()) => {
                if let Err(error) = self.owners.forget(app_id, item).await {
                    warn!("the HA broker could not forget {}: {error}", item.id);
                }
            }
            Err(error) => warn!(
                "the HA broker could not remove {}.{} after its create failed: {error}",
                item.kind, item.id
            ),
        }
    }

    /// Each owned record a publish names is the app's already, binds to its item as Home
    /// Assistant binds them and carries the mark the broker noted, or goes to the judge as an
    /// item that is not the app's, under the entity id Home Assistant has for it (or the one
    /// its own id gives) and with what it does now. The request comes back with the broker's
    /// marks on the app's records and none on the others, so the integration's record of the
    /// app owns only what the broker made.
    async fn weigh_records(
        &self,
        c: &HaClient,
        request: &PublishRequest,
    ) -> Result<PublishRequest> {
        let app = AppScope::of(request);
        let registry = Registry::read(c).await?;
        self.owners.settle(c, &registry).await?;
        // What the version before owns is noted first: it stays the app's for the removals
        // that follow the publish, once the integration's record no longer names it.
        self.owners.keep_recorded(c, &app.app_id, &registry).await?;
        let mut request = request.clone();
        for record in &mut request.owned {
            let item = Item::new(&record.kind, &record.item_id);
            record.instance = None;
            if registry.binds(record)
                && let Some(mark) = self
                    .owners
                    .owned_mark(c, &app.app_id, &item, &registry)
                    .await?
            {
                record.instance = Some(mark);
                continue;
            }
            let current = owners::existing(c, &record.kind, &record.item_id)
                .await?
                .filter(|_| matches!(record.kind.as_str(), "automation" | "script"));
            let entity_id = registry
                .entity_of(&item)
                .map_or_else(|| owners::derived_entity_id(&item), str::to_owned);
            self.weigh(
                c,
                &app,
                owners::foreign_effect(&record.kind, &entity_id, None, current),
            )
            .await?;
        }
        Ok(request)
    }

    /// The integration's judge of one effect for its app, told what the app owns from the
    /// broker's own record: it runs, or the answer says what a grant would cover, or why no
    /// grant would let it run.
    async fn weigh(&self, c: &HaClient, app: &AppScope, effect: Value) -> Result<()> {
        let named = effect["entity_id"].as_str().unwrap_or_default().to_owned();
        let registry = Registry::read(c).await?;
        let owned = self.owners.records(c, &app.app_id, &registry).await?;
        let reply = c
            .ws()
            .command(json!({
                "type": "app_builder/admin/judge",
                "app_id": app.app_id,
                "acting_user_id": app.acting_user_id,
                "manifest": app.manifest,
                "grants": app.grants,
                "access": app.access,
                "users": app.users,
                "owned": owned,
                "effect": effect,
            }))
            .await?;
        let judged: Judgement = serde_json::from_value(reply)?;
        if judged.allowed {
            return Ok(());
        }
        Err(if judged.needs.is_empty() {
            let mut problems = judged.problems;
            if problems.is_empty() {
                problems.push(format!("{named} was not allowed"));
            }
            Error::Judged(problems)
        } else {
            Error::GrantNeeded {
                needs: judged.needs,
                problems: judged.problems,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::api::ConfigKind;
    use crate::types::{Access, HelperDomain};

    fn app() -> AppScope {
        AppScope {
            app_id: "a".into(),
            acting_user_id: "u".into(),
            manifest: json!({}),
            grants: Vec::new(),
            access: Access::Admins,
            users: Vec::new(),
        }
    }

    #[test]
    fn an_argument_that_names_more_than_its_operation_is_refused() {
        for bad in [
            Op::State {
                entity_id: "../config".into(),
            },
            Op::State {
                entity_id: "lock.front/../../x".into(),
            },
            Op::ConfigItemGet {
                kind: ConfigKind::Automation,
                id: "a/../../../services/lock/unlock".into(),
            },
            Op::OwnedWrite {
                app: app(),
                start_by: 0,
                write: OwnedWrite::HelperDelete {
                    entity_id: "timer.a".into(),
                    domain: HelperDomain::Timer,
                    item_id: "a?b".into(),
                },
            },
            Op::OwnedWrite {
                app: app(),
                start_by: 0,
                write: OwnedWrite::Rename {
                    entity_id: "timer.a".into(),
                    new_entity_id: "lock.a".into(),
                },
            },
            Op::OwnedWrite {
                app: app(),
                start_by: 0,
                write: OwnedWrite::ConfigSet {
                    entity_id: "script.a".into(),
                    kind: ConfigKind::Automation,
                    id: "a".into(),
                    config: json!({}),
                },
            },
            Op::OwnedWrite {
                app: app(),
                start_by: 0,
                write: OwnedWrite::HelperUpdate {
                    entity_id: "timer.a".into(),
                    domain: HelperDomain::Timer,
                    item_id: "a/b".into(),
                    config: json!({}),
                },
            },
            Op::Notify {
                code: "x; rm".into(),
                message: String::new(),
            },
            Op::WaitRegistryEntry {
                platform: "timer".into(),
                unique_id: "a".into(),
                timeout_ms: 3_600_000,
            },
            Op::SignIn {
                code: "c".into(),
                client_id: "javascript:x".into(),
            },
        ] {
            assert!(check(&bad).is_err(), "{bad:?}");
        }
        for good in [
            Op::State {
                entity_id: "lock.front_door".into(),
            },
            Op::ConfigItemGet {
                kind: ConfigKind::Script,
                id: "wash-done_2".into(),
            },
            Op::OwnedWrite {
                app: app(),
                start_by: 0,
                write: OwnedWrite::HelperCreate {
                    entity_id: "timer.washer".into(),
                    domain: HelperDomain::Timer,
                    config: json!({"name": "Washer"}),
                },
            },
            Op::Notify {
                code: "low_disk".into(),
                message: "m".into(),
            },
        ] {
            assert!(check(&good).is_ok(), "{good:?}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn answers_the_builder_does_not_read_are_held_within_their_budget() {
        let (ours, theirs) = Channel::pair().unwrap();
        let _unread = Channel::new(theirs).unwrap();
        let budget = 64 * 1024;
        let outbox = Outbox::new(ours.writer().unwrap(), budget).unwrap();
        let big = Outcome::Done(Value::String("x".repeat(16 * 1024)));
        for id in 1..=80 {
            let (outbox, big) = (outbox.clone(), big.clone());
            tokio::spawn(async move { outbox.answer(id, &big).await });
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        let queued = outbox.queued();
        // The control: the channel is full, so answers are held.
        assert!(queued > 0, "no answer is held");
        assert!(queued <= budget, "{queued} bytes of answers held");
        // Past the budget, at most one answer is held serialized.
        let waiting = outbox.waiting();
        assert!(waiting > 0, "no answer waits for room");
        assert!(
            waiting <= 17 * 1024,
            "{waiting} bytes serialized outside the budget"
        );
    }

    #[test]
    fn a_form_value_is_percent_encoded() {
        assert_eq!(pct("a-b_c.d~e"), "a-b_c.d~e");
        assert_eq!(pct("http://x/ y"), "http%3A%2F%2Fx%2F%20y");
    }
}
