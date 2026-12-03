//! Who is asking, and whether they may (architecture section 2): ingress headers and the
//! admin decision in Supervisor mode, Home Assistant's OAuth login in Container mode, and the
//! `X-Requested-With` rule for every change.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::{FromRequestParts as _, MatchedPath, Query, RawPathParams, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use ha::Mode;
use serde::{Deserialize, Serialize};

use store::BuildAccess;

use crate::error::{Action, ApiError};
use crate::routes::{self, Access, Route, Verb};
use crate::state::Core;

pub const SESSION_COOKIE: &str = "ab_session";
const STATE_COOKIE: &str = "ab_state";
const SESSION_LIFETIME: Duration = Duration::from_hours(12);
const STATE_LIFETIME: Duration = Duration::from_secs(600);
/// The header every changing request carries.
pub const REQUESTED_WITH: &str = "app-builder";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Identity {
    pub id: String,
    pub name: String,
    pub is_admin: bool,
}

impl Identity {
    /// # Errors
    /// The person is not an admin.
    pub fn require_admin(&self) -> Result<(), ApiError> {
        if self.is_admin {
            Ok(())
        } else {
            Err(ApiError::forbidden(
                "admin_only",
                "Only an admin can do that. Ask an admin.",
            ))
        }
    }
}

/// Signed-in people in Container mode, and the login attempts under way.
#[derive(Default)]
pub struct Sessions {
    people: Mutex<HashMap<String, (Identity, Instant)>>,
    attempts: Mutex<HashMap<String, Instant>>,
}

impl Sessions {
    fn create(&self, identity: Identity) -> String {
        let token = agents::random_token();
        let mut people = self.people.lock().unwrap_or_else(PoisonError::into_inner);
        people.retain(|_, (_, at)| at.elapsed() < SESSION_LIFETIME);
        people.insert(token.clone(), (identity, Instant::now()));
        token
    }

    fn get(&self, token: &str) -> Option<Identity> {
        let people = self.people.lock().unwrap_or_else(PoisonError::into_inner);
        people
            .get(token)
            .filter(|(_, at)| at.elapsed() < SESSION_LIFETIME)
            .map(|(identity, _)| identity.clone())
    }

    fn begin_attempt(&self) -> String {
        let state = agents::random_token();
        let mut attempts = self.attempts.lock().unwrap_or_else(PoisonError::into_inner);
        attempts.retain(|_, at| at.elapsed() < STATE_LIFETIME);
        attempts.insert(state.clone(), Instant::now());
        state
    }

    fn finish_attempt(&self, state: &str) -> bool {
        self.attempts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(state)
            .is_some_and(|at| at.elapsed() < STATE_LIFETIME)
    }
}

fn header_text(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

pub fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.to_owned())
}

/// The ingress base path Supervisor sends, to be used as the `<base>` of the page.
#[must_use]
pub fn ingress_path(headers: &HeaderMap) -> String {
    header_text(headers, "x-ingress-path")
        .map_or_else(|| "/".into(), |p| format!("{}/", p.trim_end_matches('/')))
}

fn unauthorized(core: &Core) -> ApiError {
    let action = match core.cfg.mode {
        Mode::Container => Action::href("Sign in", "/auth/login"),
        Mode::Supervisor => Action::op("Reload", "reload"),
    };
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        "unauthorized",
        match core.cfg.mode {
            Mode::Container => "Sign in with Home Assistant to use the builder.",
            Mode::Supervisor => "Open the builder from the Home Assistant sidebar.",
        },
    )
    .with_action(action)
}

/// Who is behind the request, or `None` when nobody is signed in.
///
/// # Errors
/// Home Assistant cannot say whether the person is an admin.
pub async fn who(core: &Core, headers: &HeaderMap) -> Result<Option<Identity>, ApiError> {
    match core.cfg.mode {
        Mode::Supervisor => {
            let Some(id) = header_text(headers, "x-remote-user-id") else {
                return Ok(None);
            };
            let name = header_text(headers, "x-remote-user-display-name")
                .or_else(|| header_text(headers, "x-remote-user-name"))
                .unwrap_or_else(|| id.clone());
            let groups = header_text(headers, "x-remote-user-groups");
            let is_admin = core.resolver.is_admin(&id, groups.as_deref()).await?;
            Ok(Some(Identity { id, name, is_admin }))
        }
        Mode::Container => {
            let Some(session) = cookie(headers, SESSION_COOKIE).and_then(|t| core.sessions.get(&t))
            else {
                return Ok(None);
            };
            // The session proves who the person is; whether they are an admin is asked of Home
            // Assistant on each request, so a demotion does not wait out the 12-hour session.
            let is_admin = core.resolver.is_admin(&session.id, None).await?;
            Ok(Some(Identity {
                is_admin,
                ..session
            }))
        }
    }
}

/// Whether this person may build under the current setting. The settings file is read on a
/// worker thread, not on the executor.
pub async fn can_build(core: &Core, identity: &Identity) -> bool {
    if identity.is_admin {
        return true;
    }
    let store = core.store.clone();
    rootfs::blocking::run(move || {
        store
            .load_settings()
            .is_ok_and(|s| s.build_access == BuildAccess::Everyone)
    })
    .await
    .unwrap_or(false)
}

/// The one place a request is let through to a handler. It finds the row of the route table the
/// request matched and enforces that row's access class, in this order, before the handler
/// reads a word of the request:
///
/// - a request with no row (an unknown method, or a path some other service answers) is
///   refused, so the table is the whole of what the builder serves;
/// - every row that is not a read needs the `X-Requested-With` header;
/// - `Public` rows pass;
/// - the rest need a signed-in person, and `Builder` and above need the right to build;
/// - `Admin` rows need an admin and `Owner` rows the owner of what the path names, or an admin.
pub async fn guard(State(core): State<Arc<Core>>, request: Request, next: Next) -> Response {
    let (mut parts, body) = request.into_parts();
    let matched = parts
        .extensions
        .get::<MatchedPath>()
        .map(|m| m.as_str().to_owned());
    let Some(route) = routes::route_of(&parts.method, matched.as_deref()) else {
        return ApiError::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "The builder does not answer that.",
        )
        .into_response();
    };
    if route.verb != Verb::Get
        && parts
            .headers
            .get("x-requested-with")
            .is_none_or(|v| v != REQUESTED_WITH)
    {
        return ApiError::forbidden(
            "request_refused",
            "The request was refused because it did not come from the builder's page.",
        )
        .into_response();
    }
    if route.access == Access::Public {
        return next.run(Request::from_parts(parts, body)).await;
    }
    let identity = match who(&core, &parts.headers).await {
        Ok(Some(identity)) => identity,
        Ok(None) => return unsigned(&core, route),
        Err(error) => return error.into_response(),
    };
    if let Err(error) = admit(&core, &mut parts, route, &identity).await {
        return error.into_response();
    }
    parts.extensions.insert(identity);
    next.run(Request::from_parts(parts, body)).await
}

/// What a request with no signed-in person gets on a row that needs one: the page is sent to
/// the sign-in in Container mode, everything else is told to sign in.
fn unsigned(core: &Core, route: &Route) -> Response {
    if !route.path.starts_with("/api/") && core.cfg.mode == Mode::Container {
        return Redirect::to("/auth/login").into_response();
    }
    unauthorized(core).into_response()
}

/// Whether `identity` may call `route`, by the row's class. `Person` needs nothing more than
/// being signed in.
async fn admit(
    core: &Arc<Core>,
    parts: &mut Parts,
    route: &Route,
    identity: &Identity,
) -> Result<(), ApiError> {
    if route.access == Access::Person {
        return Ok(());
    }
    if !can_build(core, identity).await {
        return Err(ApiError::forbidden(
            "not_allowed",
            "Only admins can use the builder. An admin can change Build access in Builder settings.",
        ));
    }
    match route.access {
        Access::Public | Access::Person | Access::Builder => Ok(()),
        Access::Admin => identity.require_admin(),
        Access::Owner(of) => {
            let params = RawPathParams::from_request_parts(parts, &())
                .await
                .map_err(|_| ApiError::internal("The route has no path parameters."))?;
            let id = params
                .iter()
                .find_map(|(name, value)| (name == of.param()).then(|| value.to_owned()))
                .ok_or_else(|| ApiError::internal("The route does not name what it is about."))?;
            of.authorize(core, identity, &id).await
        }
    }
}

/// Percent-encoding for a query value or a form field.
#[must_use]
pub fn pct_encode(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn secure_flag(core: &Core) -> &'static str {
    if core
        .cfg
        .public_url
        .as_deref()
        .is_some_and(|u| u.starts_with("https://"))
    {
        "; Secure"
    } else {
        ""
    }
}

fn refuse_login(message: &str) -> Response {
    (StatusCode::BAD_REQUEST, message.to_owned()).into_response()
}

/// `GET /auth/login`: sends the browser to Home Assistant's sign-in.
pub async fn login(State(core): State<Arc<Core>>) -> Response {
    if core.cfg.mode != Mode::Container {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (Some(ha_url), Some(public)) = (core.ha_url(), core.cfg.public_url.clone()) else {
        return refuse_login(
            "Set the Home Assistant address and the builder's own address in the add-on options.",
        );
    };
    let state = core.sessions.begin_attempt();
    let target = format!(
        "{ha_url}/auth/authorize?response_type=code&client_id={}&redirect_uri={}&state={}",
        pct_encode(&format!("{public}/")),
        pct_encode(&format!("{public}/auth/callback")),
        pct_encode(&state),
    );
    let mut response = Redirect::to(&target).into_response();
    let cookie = format!(
        "{STATE_COOKIE}={state}; Path=/auth; HttpOnly; SameSite=Lax; Max-Age=600{}",
        secure_flag(&core)
    );
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
}

/// `GET /auth/callback`: trades the code for who the person is, then drops the tokens.
pub async fn callback(
    State(core): State<Arc<Core>>,
    Query(query): Query<CallbackQuery>,
    headers: HeaderMap,
) -> Response {
    if core.cfg.mode != Mode::Container {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (Some(auth_code), Some(state)) = (query.code, query.state) else {
        return refuse_login("Home Assistant did not send a sign-in code. Try again.");
    };
    let cookie_ok = cookie(&headers, STATE_COOKIE).is_some_and(|c| c == state);
    if !cookie_ok || !core.sessions.finish_attempt(&state) {
        return refuse_login("The sign-in took too long or came from another page. Try again.");
    }
    match complete_login(&core, &auth_code).await {
        Ok(identity) => {
            let token = core.sessions.create(identity);
            let mut response = Redirect::to("/").into_response();
            let cookies = [
                format!(
                    "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}{}",
                    SESSION_LIFETIME.as_secs(),
                    secure_flag(&core)
                ),
                format!("{STATE_COOKIE}=; Path=/auth; HttpOnly; Max-Age=0"),
            ];
            for cookie in cookies {
                if let Ok(value) = HeaderValue::from_str(&cookie) {
                    response.headers_mut().append(header::SET_COOKIE, value);
                }
            }
            response
        }
        Err(message) => refuse_login(&message),
    }
}

/// The broker trades the code for the person's tokens, reads who they are and revokes the
/// refresh token; neither token reaches the builder.
async fn complete_login(core: &Core, auth_code: &str) -> Result<Identity, String> {
    let public = core
        .cfg
        .public_url
        .clone()
        .ok_or("Set the builder's own address in the add-on options.")?;
    let user = core
        .ha
        .sign_in(auth_code, &format!("{public}/"))
        .await
        .map_err(|e| match e {
            ha::Error::SignIn(message) => message,
            _ => "The builder cannot reach Home Assistant to finish the sign-in.".to_owned(),
        })?;
    Ok(Identity {
        id: user.id,
        name: user.name,
        is_admin: user.is_admin || user.is_owner,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_encoding_keeps_unreserved_characters() {
        assert_eq!(pct_encode("a-b_c.d~e"), "a-b_c.d~e");
        assert_eq!(pct_encode("http://x/ y"), "http%3A%2F%2Fx%2F%20y");
    }

    #[test]
    fn cookies_are_found_by_name() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("a=1; ab_session=tok; b=2"),
        );
        assert_eq!(cookie(&headers, "ab_session").as_deref(), Some("tok"));
        assert_eq!(cookie(&headers, "missing"), None);
    }

    #[test]
    fn the_ingress_path_becomes_a_base() {
        let mut headers = HeaderMap::new();
        assert_eq!(ingress_path(&headers), "/");
        headers.insert(
            "x-ingress-path",
            HeaderValue::from_static("/api/hassio_ingress/abc"),
        );
        assert_eq!(ingress_path(&headers), "/api/hassio_ingress/abc/");
    }

    #[test]
    fn sessions_expire_and_attempts_are_single_use() {
        let sessions = Sessions::default();
        let who = Identity {
            id: "u".into(),
            name: "Alex".into(),
            is_admin: true,
        };
        let token = sessions.create(who.clone());
        assert_eq!(sessions.get(&token), Some(who));
        assert_eq!(sessions.get("other"), None);
        let state = sessions.begin_attempt();
        assert!(sessions.finish_attempt(&state));
        assert!(!sessions.finish_attempt(&state));
    }
}
