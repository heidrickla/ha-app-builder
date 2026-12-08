//! The HA broker's operations (architecture section 2, "Processes"). The broker is a process of
//! its own, the one that holds Home Assistant's token; the builder reaches Home Assistant only
//! by asking it for one of these, over a channel the warden made.
//!
//! Every call the builder makes is one [`Op`] with typed arguments. There is no raw URL, method
//! or websocket message: a message that does not parse as an `Op`, or an `Op` whose argument
//! would name more than its operation (a path in an id, an entity id of another domain), is
//! refused. Every change to an owned entity (a create, update, delete or rename) names its app
//! ([`crate::AppScope`]). The broker finds whether the app owns what the change touches, from
//! the items it made for the app and the integration's record of the app, and asks the
//! integration's judge (`app_builder/admin/judge`) before it makes it: what the app owns is
//! judged by its configuration, and anything else needs a grant on it. A change the judge flags
//! comes back as [`crate::Error::GrantNeeded`] with what a grant would cover.
//!
//! A message travels as [`protocol::Piece`]s on the channel, so one may be larger than a packet.

mod client;
mod link;
mod owners;
mod server;

use std::collections::BTreeMap;
use std::fmt;

use protocol::supervisor::Connector;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::api::ConfigKind;
use crate::endpoint::{Endpoint, Mode, Secret};
use crate::error::{Error, Result};
use crate::types::{Access, AppScope, HelperDomain, Needs, OwnedWrite, PublishRequest};

pub use client::{Client, WAIT_MARGIN};
#[cfg(feature = "testing")]
pub use client::{in_process, in_process_kept};
pub use link::{MAX_REPLY, MAX_REQUEST, ready};
pub use owners::Kept;
pub(crate) use owners::{config_id, fresh_nonce};
pub use server::{Served, serve};

/// The longest an owned write runs in the broker once it has started.
const WRITE_LIMIT: std::time::Duration = std::time::Duration::from_secs(45);

/// One operation of the broker. Each is one call the builder made to Home Assistant itself
/// before the broker existed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    /// Connect if it has not yet, and say how: the mode and, in Container mode, Home
    /// Assistant's address for a person's browser.
    Connect,
    /// Say the same without connecting.
    Address,
    States,
    State {
        entity_id: String,
    },
    Config,
    Services,
    EntityRegistry,
    DeviceRegistry,
    AreaRegistry,
    FloorRegistry,
    LabelRegistry,
    Users,
    CurrentUser,
    AdminList,
    AdminGet {
        app_id: String,
    },
    AdminUpload {
        upload_id: String,
        seq: u32,
        data: String,
        last: bool,
    },
    AdminPublish {
        request: PublishRequest,
        upload_id: String,
        sha256: String,
        size: u64,
    },
    AdminUnpublish {
        app_id: String,
        acting_user_id: String,
    },
    AdminSetAccess {
        app_id: String,
        access: Access,
        users: Vec<String>,
        acting_user_id: String,
    },
    AdminActivity {
        app_id: String,
        limit: u32,
    },
    IssueCreate {
        issue_id: String,
        placeholders: BTreeMap<String, String>,
    },
    IssueDelete {
        issue_id: String,
    },
    RegistryGet {
        entity_id: String,
    },
    WaitRegistryEntry {
        platform: String,
        unique_id: String,
        timeout_ms: u64,
    },
    HelperList {
        domain: HelperDomain,
    },
    ConfigItemGet {
        kind: ConfigKind,
        id: String,
    },
    /// A change to an owned entity, weighed for its app before it is made. It is not started
    /// after `start_by` ([`protocol::monotonic_ms`]), so the builder that gave up on it can undo
    /// what came before without the change landing after the undo.
    OwnedWrite {
        app: AppScope,
        write: OwnedWrite,
        start_by: u64,
    },
    /// Home Assistant's `validate_config` of an owned automation's or script's parts.
    ValidateConfig {
        triggers: Option<Value>,
        conditions: Option<Value>,
        actions: Option<Value>,
    },
    /// The builder's own persistent notification `app_builder_<code>`, raised when the
    /// integration is not set up.
    Notify {
        code: String,
        message: String,
    },
    Dismiss {
        code: String,
    },
    /// Supervisor mode: the add-on's slug, then the discovery message.
    Announce,
    /// Container mode: a person's sign-in code traded for who they are. Their tokens are
    /// revoked and never leave the broker.
    SignIn {
        code: String,
        client_id: String,
    },
}

/// How the broker reaches Home Assistant, the answer to [`Op::Connect`] and [`Op::Address`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connected {
    pub mode: Mode,
    /// Container mode: Home Assistant's address, where a person's browser signs in.
    pub ha_url: Option<String>,
}

/// What the warden hands the broker at its start, on a pipe: the mode and the secrets. It never
/// prints its token.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Handoff {
    pub mode: Mode,
    #[serde(default)]
    pub ha_url: Option<String>,
    /// Empty when the add-on is not configured; the broker then says so to each operation.
    #[serde(default)]
    pub token: String,
    /// A stand-in Supervisor's address; only a stand-in build of the broker accepts one.
    #[serde(default)]
    pub supervisor_base: Option<String>,
    #[serde(default)]
    pub supervisor_socket: bool,
    /// The broker's own state directory, where what each app owns outlives the broker.
    #[serde(default)]
    pub state: Option<String>,
}

impl fmt::Debug for Handoff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Handoff")
            .field("mode", &self.mode)
            .field("ha_url", &self.ha_url)
            .field("token", &format_args!("{} chars", self.token.len()))
            .field("supervisor_base", &self.supervisor_base)
            .field("supervisor_socket", &self.supervisor_socket)
            .field("state", &self.state)
            .finish()
    }
}

impl Handoff {
    /// The mode and address, which the builder may know.
    #[must_use]
    pub fn address(&self) -> Connected {
        Connected {
            mode: self.mode,
            ha_url: self
                .ha_url
                .as_deref()
                .map(|u| u.trim().trim_end_matches('/').to_owned())
                .filter(|u| !u.is_empty()),
        }
    }

    /// The endpoint the handoff names.
    pub fn endpoint(&self, socket: Option<Connector>) -> Result<Endpoint> {
        let token = Secret::new(self.token.clone());
        match (self.mode, &self.supervisor_base, self.supervisor_socket, socket) {
            (Mode::Supervisor, None, true, Some(socket)) if token.is_empty() => {
                Ok(Endpoint::supervisor(socket))
            }
            (Mode::Supervisor, Some(base), false, None) => Endpoint::supervisor_at(base, token),
            (Mode::Supervisor, None, false, None) => Err(Error::Config(
                "Supervisor did not supply its API socket. Update Supervisor and restart App Builder.".into(),
            )),
            (Mode::Container, None, false, None) => Endpoint::container(
                self.ha_url
                    .as_deref()
                    .ok_or_else(|| Error::Config("no Home Assistant address".into()))?,
                token,
            ),
            _ => Err(Error::Config(
                "the handoff names incompatible Home Assistant connections".into(),
            )),
        }
    }
}

/// A failure as it crosses the channel: every [`Error`], rebuilt on the other side.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Fault {
    Transport(String),
    AuthFailed,
    NotAdmin,
    Command { code: String, message: String },
    Status { status: u16, body: String },
    Timeout { ms: u64 },
    Disconnected,
    Closed(String),
    Protocol(String),
    Config(String),
    Unsupported(String),
    OwnedConflict { entity_id: String },
    AutomationsNotIncluded { entity_id: String },
    RegistryTimeout { entity_id: String },
    UnsupportedKind(String),
    PageTooLarge { size: usize, limit: usize },
    RemoveFailed(Vec<String>),
    GrantNeeded { needs: Needs, problems: Vec<String> },
    Judged(Vec<String>),
    Refused(String),
    Ledger(String),
    SignIn(String),
}

impl From<Error> for Fault {
    fn from(error: Error) -> Self {
        match error {
            Error::Transport(m) => Self::Transport(m),
            Error::AuthFailed => Self::AuthFailed,
            Error::NotAdmin => Self::NotAdmin,
            Error::Command { code, message } => Self::Command { code, message },
            Error::Status { status, body } => Self::Status { status, body },
            Error::Timeout(d) => Self::Timeout {
                ms: u64::try_from(d.as_millis()).unwrap_or(u64::MAX),
            },
            Error::Disconnected => Self::Disconnected,
            Error::Closed(m) => Self::Closed(m),
            Error::Protocol(m) => Self::Protocol(m),
            Error::Json(e) => Self::Protocol(e.to_string()),
            Error::Config(m) => Self::Config(m),
            Error::Unsupported(what) => Self::Unsupported(what.to_owned()),
            Error::OwnedConflict { entity_id } => Self::OwnedConflict { entity_id },
            Error::AutomationsNotIncluded { entity_id } => {
                Self::AutomationsNotIncluded { entity_id }
            }
            Error::RegistryTimeout { entity_id } => Self::RegistryTimeout { entity_id },
            Error::UnsupportedKind(kind) => Self::UnsupportedKind(kind),
            Error::PageTooLarge { size, limit } => Self::PageTooLarge { size, limit },
            Error::RemoveFailed(ids) => Self::RemoveFailed(ids),
            Error::GrantNeeded { needs, problems } => Self::GrantNeeded { needs, problems },
            Error::Judged(problems) => Self::Judged(problems),
            Error::Refused(m) => Self::Refused(m),
            Error::Ledger(m) => Self::Ledger(m),
            Error::SignIn(m) => Self::SignIn(m),
        }
    }
}

impl From<Fault> for Error {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::Transport(m) => Self::Transport(m),
            Fault::AuthFailed => Self::AuthFailed,
            Fault::NotAdmin => Self::NotAdmin,
            Fault::Command { code, message } => Self::Command { code, message },
            Fault::Status { status, body } => Self::Status { status, body },
            Fault::Timeout { ms } => Self::Timeout(std::time::Duration::from_millis(ms)),
            Fault::Disconnected => Self::Disconnected,
            Fault::Closed(m) => Self::Closed(m),
            Fault::Protocol(m) => Self::Protocol(m),
            Fault::Config(m) => Self::Config(m),
            // The defaults of the trait name what they lack; across the channel the name is
            // one of Home Assistant's operations.
            Fault::Unsupported(_) => Self::Unsupported("a Home Assistant operation"),
            Fault::OwnedConflict { entity_id } => Self::OwnedConflict { entity_id },
            Fault::AutomationsNotIncluded { entity_id } => {
                Self::AutomationsNotIncluded { entity_id }
            }
            Fault::RegistryTimeout { entity_id } => Self::RegistryTimeout { entity_id },
            Fault::UnsupportedKind(kind) => Self::UnsupportedKind(kind),
            Fault::PageTooLarge { size, limit } => Self::PageTooLarge { size, limit },
            Fault::RemoveFailed(ids) => Self::RemoveFailed(ids),
            Fault::GrantNeeded { needs, problems } => Self::GrantNeeded { needs, problems },
            Fault::Judged(problems) => Self::Judged(problems),
            Fault::Refused(m) => Self::Refused(m),
            Fault::Ledger(m) => Self::Ledger(m),
            Fault::SignIn(m) => Self::SignIn(m),
        }
    }
}

/// The answer to one operation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Done(Value),
    Failed(Fault),
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_operation_round_trips_and_anything_else_does_not_parse() {
        let op = Op::OwnedWrite {
            app: AppScope {
                app_id: "a".into(),
                acting_user_id: "u".into(),
                manifest: json!({"access": {}}),
                grants: Vec::new(),
                access: Access::Admins,
                users: Vec::new(),
            },
            write: OwnedWrite::ConfigSet {
                entity_id: "automation.a".into(),
                kind: ConfigKind::Automation,
                id: "a".into(),
                config: json!({}),
            },
            start_by: 1,
        };
        let text = serde_json::to_string(&op).unwrap();
        assert_eq!(serde_json::from_str::<Op>(&text).unwrap(), op);
        assert_eq!(serde_json::to_string(&Op::States).unwrap(), "\"states\"");
        for raw in [
            json!({"type": "call_service", "domain": "lock", "service": "unlock"}),
            json!({"rest": {"method": "POST", "path": "/api/services/lock/unlock"}}),
            json!({"state": {"entity_id": "lock.door", "path": "/api/x"}}),
            json!({"helper_list": {"domain": "lock"}}),
            json!({"config_item_get": {"kind": "scene", "id": "x"}}),
            json!({"registry_rename": {"entity_id": "lock.a", "new_entity_id": "lock.b"}}),
            json!({"helper_delete": {"domain": "timer", "item_id": "a"}}),
            json!({"config_item_delete": {"kind": "automation", "id": "a"}}),
            json!("call_service"),
        ] {
            assert!(serde_json::from_value::<Op>(raw.clone()).is_err(), "{raw}");
        }
    }

    #[test]
    fn every_error_crosses_the_channel_as_itself() {
        let needs = Needs {
            sensitive: vec!["lock.door".into()],
            ..Needs::default()
        };
        for error in [
            Error::NotAdmin,
            Error::Command {
                code: "not_found".into(),
                message: "x".into(),
            },
            Error::GrantNeeded {
                needs: needs.clone(),
                problems: vec!["p".into()],
            },
            Error::OwnedConflict {
                entity_id: "timer.a".into(),
            },
        ] {
            let shown = error.to_string();
            let fault = Fault::from(error);
            let text = serde_json::to_string(&Outcome::Failed(fault)).unwrap();
            let Outcome::Failed(back) = serde_json::from_str(&text).unwrap() else {
                panic!("{text}");
            };
            assert_eq!(Error::from(back).to_string(), shown);
        }
    }

    #[test]
    fn a_handoff_never_prints_its_token_and_names_its_endpoint() {
        let handoff: Handoff = serde_json::from_value(
            json!({"mode": "container", "ha_url": "http://ha:8123", "token": "abcdefgh"}),
        )
        .unwrap();
        assert!(!format!("{handoff:?}").contains("abcdefgh"));
        assert_eq!(
            handoff.endpoint(None).unwrap().ws_url,
            "ws://ha:8123/api/websocket"
        );
        let unknown = json!({"mode": "supervisor", "token": "t", "path": "/x"});
        assert!(serde_json::from_value::<Handoff>(unknown).is_err());
    }

    #[test]
    fn a_missing_supervisor_socket_has_no_tcp_or_standalone_fallback() {
        let handoff: Handoff = serde_json::from_value(
            json!({"mode": "supervisor", "ha_url": "http://ha:8123", "token": "obsolete"}),
        )
        .unwrap();
        assert!(
            matches!(handoff.endpoint(None), Err(Error::Config(why)) if why.contains("API socket"))
        );
    }
}
