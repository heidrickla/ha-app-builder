//! Settings and provider routes: sign-in, the Claude terminal, tests and the local model.

use std::sync::Arc;

use axum::Json;
use axum::extract::ws::Message;
use axum::extract::ws::{WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use futures_util::SinkExt as _;
use serde::Deserialize;
use serde_json::{Value, json};
use store::{Assist, BuildAccess, Caps, Price, Provider};

use crate::auth::Identity;
use crate::error::{ApiError, ApiResult};
use crate::providers;
use crate::publish::audit;
use crate::routes::origin_ok;
use crate::sse;
use crate::state::{Core, blocking};

type Shared = State<Arc<Core>>;

async fn load_settings(core: &Core) -> ApiResult<store::Settings> {
    let store = core.store.clone();
    blocking(move || store.load_settings()).await
}

async fn settings_json(core: &Core) -> ApiResult<Value> {
    let mut value = serde_json::to_value(load_settings(core).await?)?;
    if let Some(object) = value.as_object_mut() {
        // The scripted agent's switch is not shown.
        object.remove("allow_script_agent");
        object.insert(
            "local_model".into(),
            json!(core.qualifier.entered().map(|(_, model)| model)),
        );
    }
    Ok(value)
}

pub async fn get_settings(State(core): Shared) -> ApiResult<Json<Value>> {
    Ok(Json(settings_json(&core).await?))
}

/// The settings a person may change; fields left out stay as they are.
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct SettingsBody {
    rounds: Option<u8>,
    build_access: Option<BuildAccess>,
    #[expect(
        clippy::option_option,
        reason = "an absent field keeps the provider, null clears it"
    )]
    provider: Option<Option<Provider>>,
    codex_client_id: Option<String>,
    caps: Option<Caps>,
    prices: Option<std::collections::BTreeMap<String, Price>>,
    assist: Option<std::collections::BTreeMap<Provider, Assist>>,
    /// The scripted agent's switch: set by the live pass, never shown.
    allow_script_agent: Option<bool>,
}

pub async fn put_settings(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Json(body): Json<SettingsBody>,
) -> ApiResult<Json<Value>> {
    who.require_admin()?;
    let mut settings = load_settings(&core).await?;
    let rounds_before = settings.rounds;
    let local_before = settings.assist.get(&Provider::Local).cloned();
    if let Some(rounds) = body.rounds {
        settings.rounds = rounds;
    }
    if let Some(access) = body.build_access {
        settings.build_access = access;
    }
    if let Some(provider) = body.provider {
        settings.provider = provider;
    }
    if let Some(id) = body.codex_client_id {
        id.trim().clone_into(&mut settings.codex_client_id);
    }
    if let Some(caps) = body.caps {
        settings.caps = caps;
    }
    if let Some(prices) = body.prices {
        settings.prices = prices;
    }
    if let Some(assist) = body.assist {
        settings.assist = assist;
    }
    if let Some(allow) = body.allow_script_agent {
        settings.allow_script_agent = allow;
    }
    settings.validate().map_err(|e| {
        ApiError::bad_request(
            "invalid_settings",
            format!("These settings cannot be saved: {e}"),
        )
    })?;
    let store = core.store.clone();
    let to_save = settings.clone();
    blocking(move || store.save_settings(&to_save)).await?;
    if settings.rounds != rounds_before
        || settings.assist.get(&Provider::Local) != local_before.as_ref()
    {
        // A qualification covers the rounds it was run with.
        core.qualifier.clear();
        core.providers.forget_check();
    }
    core.providers.forget_status();
    audit(
        &core,
        &who,
        "settings",
        "",
        json!({"rounds": settings.rounds, "allow_script_agent": settings.allow_script_agent}),
    )
    .await;
    Ok(Json(settings_json(&core).await?))
}

pub async fn providers(State(core): Shared) -> Json<Value> {
    Json(Value::Array(providers::statuses(&core).await))
}

pub async fn claude_login(
    State(core): Shared,
    Extension(who): Extension<Identity>,
) -> ApiResult<Json<Value>> {
    who.require_admin()?;
    let reply = providers::start_claude_login(&core).await?;
    audit(
        &core,
        &who,
        "provider_login",
        "",
        json!({"provider": "claude"}),
    )
    .await;
    Ok(Json(reply))
}

pub async fn codex_login(
    State(core): Shared,
    Extension(who): Extension<Identity>,
) -> ApiResult<Json<Value>> {
    who.require_admin()?;
    let reply = providers::start_codex_login(&core).await?;
    audit(
        &core,
        &who,
        "provider_login",
        "",
        json!({"provider": "codex"}),
    )
    .await;
    Ok(Json(reply))
}

pub async fn logout(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    who.require_admin()?;
    providers::logout(&core, &id).await?;
    audit(&core, &who, "provider_logout", "", json!({"provider": id})).await;
    Ok(Json(json!({})))
}

pub async fn test(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    who.require_admin()?;
    Ok(Json(providers::test(&core, &id).await?))
}

#[derive(Deserialize)]
pub struct LocalBody {
    base_url: String,
    model: String,
}

pub async fn local_model(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    Json(body): Json<LocalBody>,
) -> ApiResult<Json<Value>> {
    who.require_admin()?;
    let base_url = body.base_url.trim().trim_end_matches('/').to_owned();
    let model = body.model.trim().to_owned();
    if !(base_url.starts_with("http://") || base_url.starts_with("https://")) || model.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_local_model",
            "Enter the server address, starting with http:// or https://, and the model name.",
        ));
    }
    let reply = providers::start_qualification(&core, base_url, model).await?;
    audit(&core, &who, "qualify_local", "", json!({})).await;
    Ok(Json(reply))
}

pub async fn events(State(core): Shared) -> Response {
    sse::from_broadcast(core.providers.subscribe()).into_response()
}

pub async fn claude_terminal(
    State(core): Shared,
    Extension(who): Extension<Identity>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    who.require_admin()?;
    if !origin_ok(&core, &headers) {
        return Err(ApiError::forbidden(
            "origin_refused",
            "That page may not open the terminal.",
        ));
    }
    let terminal = core
        .providers
        .take_terminal()
        .ok_or_else(|| ApiError::conflict("no_terminal", "Start the sign-in first."))?;
    Ok(ws.on_upgrade(move |socket| relay(socket, terminal, core)))
}

/// Relays raw terminal bytes both ways; nothing that passes is logged or kept.
async fn relay(mut socket: WebSocket, mut terminal: providers::Terminal, core: Arc<Core>) {
    let mut done = false;
    let exit = loop {
        tokio::select! {
            out = terminal.output.recv() => if let Some(bytes) = out {
                if socket.send(Message::Binary(bytes.into())).await.is_err() {
                    break None;
                }
            } else {
                done = true;
                break (&mut terminal.done).await.ok().flatten();
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Binary(bytes))) => {
                    if terminal.input.send(bytes.to_vec()).await.is_err() {
                        break None;
                    }
                }
                Some(Ok(Message::Text(text))) => {
                    if terminal.input.send(text.as_bytes().to_vec()).await.is_err() {
                        break None;
                    }
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => break None,
                Some(Ok(_)) => {}
            },
        }
    };
    terminal.cancel();
    if done {
        let success = exit == Some(0);
        core.providers.forget_status();
        core.providers.emit(
            "login",
            json!({
                "provider": "claude", "success": success,
                "error": (!success).then_some("The Claude sign-in did not finish."),
            }),
        );
    }
    let _ = socket.close().await;
}
