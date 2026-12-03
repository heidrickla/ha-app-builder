//! API errors: one sentence and one action (architecture section 15, Errors).

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::{Value, json};

/// What the UI offers beside an error: a built-in operation or a link.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Action {
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
}

impl Action {
    #[must_use]
    pub fn op(label: &str, op: &str) -> Self {
        Self {
            label: label.into(),
            op: Some(op.into()),
            href: None,
        }
    }

    #[must_use]
    pub fn href(label: &str, href: &str) -> Self {
        Self {
            label: label.into(),
            op: None,
            href: Some(href.into()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
    /// Boxed so a `Result` carrying an error stays small.
    pub action: Option<Box<Action>>,
}

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    #[must_use]
    pub fn new(status: StatusCode, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
            action: None,
        }
    }

    #[must_use]
    pub fn with_action(mut self, action: Action) -> Self {
        self.action = Some(Box::new(action));
        self
    }

    #[must_use]
    pub fn bad_request(code: &str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
            .with_action(Action::op("Try again", "retry"))
    }

    #[must_use]
    pub fn not_found(code: &str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, code, message).with_action(Action::op("Reload", "reload"))
    }

    #[must_use]
    pub fn conflict(code: &str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, message).with_action(Action::op("Try again", "retry"))
    }

    #[must_use]
    pub fn forbidden(code: &str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, code, message)
    }

    #[must_use]
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", message)
            .with_action(Action::op("Reload", "reload"))
    }

    /// The JSON body, also used for the faults of `GET /api/session`.
    #[must_use]
    pub fn body(&self) -> Value {
        json!({"error": {"code": self.code, "message": self.message, "action": self.action}})
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self.body())).into_response()
    }
}

/// Maps a Home Assistant failure to the sentence the person sees.
impl From<ha::Error> for ApiError {
    fn from(error: ha::Error) -> Self {
        use ha::Error as E;
        match &error {
            E::Transport(_) | E::Timeout(_) | E::Disconnected | E::Closed(_) => Self::new(
                StatusCode::BAD_GATEWAY,
                "ha_unreachable",
                "The builder cannot reach Home Assistant right now.",
            )
            .with_action(Action::op("Try again", "retry")),
            E::AuthFailed | E::NotAdmin => Self::new(
                StatusCode::BAD_GATEWAY,
                "ha_refused",
                "Home Assistant did not accept the builder's access token.",
            )
            .with_action(Action::op("Open settings", "open_settings")),
            E::Command { code, message } => command_error(code, message),
            E::OwnedConflict { entity_id } => Self::conflict(
                "owned_conflict",
                format!(
                    "{entity_id} already exists in Home Assistant and does not belong to this app. Rename it in the app and build again."
                ),
            ),
            E::AutomationsNotIncluded { .. } => Self::new(
                StatusCode::CONFLICT,
                "automations_not_included",
                "Home Assistant does not load automations.yaml, so the app's automations cannot be created. Add the include to configuration.yaml.",
            ),
            E::RegistryTimeout { entity_id } => Self::new(
                StatusCode::BAD_GATEWAY,
                "registry_timeout",
                format!("{entity_id} did not appear in Home Assistant in time."),
            )
            .with_action(Action::op("Try again", "retry")),
            E::RemoveFailed(ids) => Self::new(
                StatusCode::BAD_GATEWAY,
                "remove_failed",
                format!(
                    "Home Assistant would not remove {}. The app stays published; try again.",
                    ids.join(", ")
                ),
            )
            .with_action(Action::op("Try again", "retry")),
            E::GrantNeeded { needs, .. } => Self::conflict(
                "grant_needed",
                format!(
                    "Home Assistant's App Builder integration asks for a grant first: {}. Grant it in the app's permissions and publish again.",
                    needs.describe()
                ),
            ),
            E::Judged(problems) => Self::bad_request(
                "judged",
                format!(
                    "Home Assistant's App Builder integration found problems no grant would fix: {}",
                    problems.join("; ")
                ),
            ),
            E::SignIn(message) => Self::bad_request("sign_in", message.clone()),
            E::Unsupported(_) => integration_missing(),
            E::PageTooLarge { .. } => Self::bad_request(
                "page_too_large",
                "The app's page is larger than Home Assistant accepts.",
            ),
            other => Self::new(StatusCode::BAD_GATEWAY, "ha_error", other.to_string())
                .with_action(Action::op("Try again", "retry")),
        }
    }
}

fn command_error(code: &str, message: &str) -> ApiError {
    match code {
        "unknown_command" => integration_missing(),
        "grant_missing" => ApiError::bad_request(
            "grant_missing",
            "Allow each sensitive item and internet host before publishing.",
        ),
        "upload_incomplete" => ApiError::bad_request(
            "upload_incomplete",
            "Home Assistant did not receive the whole page. Try publishing again.",
        ),
        "page_rejected" => ApiError::bad_request(
            "page_rejected",
            "Home Assistant refused the page because it does not start with the expected head.",
        ),
        "invalid_manifest" => ApiError::bad_request(
            "invalid_manifest",
            format!("Home Assistant refused the permissions: {message}"),
        ),
        "owned_conflict" => ApiError::conflict(
            "owned_conflict",
            "An entity the app owns clashes with one in Home Assistant.",
        ),
        "app_not_found" => ApiError::not_found("app_not_published", "That app is not published."),
        _ => ApiError::new(
            StatusCode::BAD_GATEWAY,
            "ha_error",
            format!("Home Assistant said: {message}"),
        )
        .with_action(Action::op("Try again", "retry")),
    }
}

/// What the panel and the health check say while the integration is missing: where to get it
/// and where to add it.
pub const INTEGRATION_MISSING: &str = "The App Builder integration is not set up in Home Assistant. Install it from Marketplace (HACS on older Home Assistant versions) and restart Home Assistant, then add it under Settings, Devices and services (with the add-on it is already listed there as discovered).";

fn integration_missing() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "integration_missing",
        INTEGRATION_MISSING,
    )
    .with_action(Action::href(
        "Open integrations",
        "/config/integrations/dashboard",
    ))
}

impl From<store::Error> for ApiError {
    fn from(error: store::Error) -> Self {
        match error {
            store::Error::NotFound(what) => {
                Self::not_found("not_found", format!("The builder has no {what}."))
            }
            other => Self::internal(format!("The builder could not read its data: {other}")),
        }
    }
}

impl From<std::io::Error> for ApiError {
    fn from(error: std::io::Error) -> Self {
        Self::internal(format!(
            "The builder could not read or write a file: {error}"
        ))
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(error: serde_json::Error) -> Self {
        Self::internal(format!("The builder could not read some data: {error}"))
    }
}
