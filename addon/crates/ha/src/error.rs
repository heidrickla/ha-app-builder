use std::fmt;

/// Failures of the Home Assistant client. Messages never carry a token.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not reach Home Assistant: {0}")]
    Transport(String),
    #[error("Home Assistant refused the access token")]
    AuthFailed,
    #[error("the access token belongs to a user who is not an administrator")]
    NotAdmin,
    #[error("Home Assistant answered {code}: {message}")]
    Command { code: String, message: String },
    #[error("Home Assistant answered HTTP {status}: {body}")]
    Status { status: u16, body: String },
    #[error("no answer within {0:?}")]
    Timeout(std::time::Duration),
    #[error("the connection to Home Assistant was lost before the answer arrived")]
    Disconnected,
    #[error("the Home Assistant connection is closed: {0}")]
    Closed(String),
    #[error("unexpected reply: {0}")]
    Protocol(String),
    #[error("invalid configuration: {0}")]
    Config(String),
    #[error("{0} is not available on this client")]
    Unsupported(&'static str),
    #[error("{entity_id} already exists in Home Assistant and is not owned by this app")]
    OwnedConflict { entity_id: String },
    #[error(
        "{entity_id} did not appear in Home Assistant: automations.yaml is not included from configuration.yaml"
    )]
    AutomationsNotIncluded { entity_id: String },
    #[error("{entity_id} did not appear in Home Assistant's entity registry in time")]
    RegistryTimeout { entity_id: String },
    #[error("{0} is not a kind of entity an app can own")]
    UnsupportedKind(String),
    #[error("the page is {size} bytes; the limit is {limit}")]
    PageTooLarge { size: usize, limit: usize },
    #[error("could not remove {} owned entities: {}", .0.len(), .0.join(", "))]
    RemoveFailed(Vec<String>),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    /// The judge flagged the operation; a grant of `needs` lets the same operation run.
    #[error("a grant is needed ({}): {}", .needs.describe(), .problems.join("; "))]
    GrantNeeded {
        needs: crate::types::Needs,
        problems: Vec<String>,
    },
    /// The judge found the operation cannot run, and no grant would change that.
    #[error("Home Assistant's App Builder integration found: {}", .0.join("; "))]
    Judged(Vec<String>),
    /// The HA broker refused a message that is not a typed operation, or a typed one with an
    /// argument it does not take.
    #[error("the HA broker refused the request: {0}")]
    Refused(String),
    /// The HA broker cannot keep its record of what apps own, or the record is full: it makes
    /// and removes no owned item until that is fixed. Not a refusal: no grant changes it.
    #[error("the HA broker's record of what apps own: {0}")]
    Ledger(String),
    /// A person's sign-in did not finish; the message is for them.
    #[error("{0}")]
    SignIn(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// The HA error code of a refused command, such as `not_found` or `unknown_command`.
    #[must_use]
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Command { code, .. } => Some(code),
            _ => None,
        }
    }

    /// True when the integration holds no app of that id (`app_not_found`).
    #[must_use]
    pub fn is_app_not_found(&self) -> bool {
        self.code() == Some("app_not_found")
    }

    pub(crate) fn transport(error: impl fmt::Display) -> Self {
        Self::Transport(error.to_string())
    }
}
