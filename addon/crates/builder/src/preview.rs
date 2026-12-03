//! The panel side of the preview (architecture sections 7 and 15): the app's page runs in the
//! person's browser, and this websocket answers its ops from the harness's mock home filled
//! with the live states. Service calls are recorded and never sent; stores are a scratch
//! that ends with the socket; `fetch` is answered from the app's own fixtures.

use std::time::Instant;

use axum::extract::ws::{Message, WebSocket};
use ha::HomeAssistant as _;
use harness::fixtures::{
    AreaFixture, Fixtures, FloorFixture, LabelFixture, RegistryFixture, StateFixture, UserFixture,
};
use harness::mock::{Home, services_from_catalogue};
use manifest_rules::Access;
use serde_json::{Value, json};
use store::Rev;

use crate::auth::Identity;
use crate::checks_engine::build_catalogue;
use crate::error::{ApiError, ApiResult};
use crate::state::{Core, blocking};
use crate::util::iso_now;

/// Everything a preview socket needs, read before the socket opens so a failure is an
/// ordinary error response.
pub struct Preview {
    home: Home,
    session: Value,
}

fn registry_fixtures(live: &ha::Snapshot) -> std::collections::BTreeMap<String, RegistryFixture> {
    live.entities
        .values()
        .filter(|e| e.in_registry)
        .map(|e| {
            (
                e.entity_id.clone(),
                RegistryFixture {
                    name: e.name.clone(),
                    original_name: e.friendly_name.clone(),
                    labels: e.labels.clone(),
                    device_class: e.device_class.clone(),
                    entity_category: e.entity_category.clone(),
                    hidden: e.hidden,
                    ..RegistryFixture::default()
                },
            )
        })
        .collect()
}

/// # Errors
/// The version or Home Assistant cannot be read.
pub async fn prepare(core: &Core, app_id: &str, n: u32, who: &Identity) -> ApiResult<Preview> {
    let store = core.store.clone();
    let id = app_id.to_owned();
    let (app_json, acceptance) = blocking(move || {
        let bundle = store.app(&id)?.bundle_at(&Rev::Version(n))?;
        let app_json: Value = bundle
            .get("app.json")
            .and_then(|b| serde_json::from_slice(b).ok())
            .ok_or_else(|| store::Error::Invalid("app.json is missing".into()))?;
        let acceptance: Value = bundle
            .get("tests/acceptance.json")
            .and_then(|b| serde_json::from_slice(b).ok())
            .unwrap_or(Value::Null);
        Ok((app_json, acceptance))
    })
    .await?;
    let access: Access = serde_json::from_value(app_json["access"].clone()).unwrap_or_default();
    let live = ha::snapshot(&*core.ha).await?;
    let states = core.ha.states().await?;
    let fetch = acceptance["fixtures"]["fetch"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|f| serde_json::from_value(f.clone()).ok())
                .collect()
        })
        .unwrap_or_default();
    let fixtures = Fixtures {
        states: states
            .iter()
            .map(|s| StateFixture {
                entity_id: s.entity_id.clone(),
                state: s.state.clone(),
                attributes: s.attributes.clone(),
            })
            .collect(),
        areas: live
            .areas
            .iter()
            .map(|a| AreaFixture {
                area_id: a.area_id.clone(),
                name: a.name.clone(),
                floor_id: a.floor_id.clone(),
            })
            .collect(),
        entity_areas: live
            .entities
            .values()
            .filter_map(|e| Some((e.entity_id.clone(), e.area_id.clone()?)))
            .collect(),
        user: UserFixture {
            id: who.id.clone(),
            name: who.name.clone(),
            is_admin: who.is_admin,
        },
        fetch,
        registry: registry_fixtures(&live),
        floors: live
            .floors
            .iter()
            .map(|f| FloorFixture {
                floor_id: f.floor_id.clone(),
                name: f.name.clone(),
                level: f.level,
            })
            .collect(),
        labels: live
            .labels
            .iter()
            .map(|l| LabelFixture {
                label_id: l.label_id.clone(),
                name: l.name.clone(),
            })
            .collect(),
        now: Some(iso_now()),
        ..Fixtures::default()
    };
    let catalogue = build_catalogue(&live, &core.library.platforms, &core.library.device_classes);
    let home = Home::new(&fixtures, &access, services_from_catalogue(&catalogue));
    let config = &live.config;
    let session = json!({
        "app": {
            "id": app_id,
            "name": app_json["name"],
            "version": n,
        },
        "user": {"id": who.id, "name": who.name, "is_admin": who.is_admin},
        "config": {
            "time_zone": config.time_zone,
            "units": config.unit_system,
            "currency": config.currency,
            "country": config.country,
        },
    });
    Ok(Preview { home, session })
}

fn call_event(record: &harness::mock::CallRecord) -> Value {
    let (domain, service) = record
        .service
        .split_once('.')
        .unwrap_or(("", &record.service));
    json!({
        "event": "call", "domain": domain, "service": service,
        "target": {"entity_id": record.entities}, "data": record.data,
    })
}

/// Answers the frame's ops until the socket closes.
pub async fn serve(mut socket: WebSocket, preview: Preview) {
    let Preview { mut home, session } = preview;
    let opened = Instant::now();
    let first = json!({"event": "session", "session": session});
    if socket
        .send(Message::Text(first.to_string().into()))
        .await
        .is_err()
    {
        return;
    }
    let mut seen = 0;
    while let Some(Ok(message)) = socket.recv().await {
        let text = match message {
            Message::Text(t) => t.to_string(),
            Message::Close(_) => break,
            _ => continue,
        };
        let Ok(request) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let id = request["id"].as_u64().unwrap_or(0);
        let op = request["op"].as_str().unwrap_or_default().to_owned();
        home.clock_ms = u64::try_from(opened.elapsed().as_millis()).unwrap_or(u64::MAX);
        let (result, outcome) = home.handle(id, &op, &request["args"]);
        let reply = match result {
            Ok(value) => json!({"id": id, "ok": true, "result": value}),
            Err(e) => {
                json!({"id": id, "ok": false, "error": {"code": e.code, "message": e.message}})
            }
        };
        let mut out = outcome.before;
        out.push(reply);
        out.extend(outcome.events);
        for record in home.log.iter().skip(seen).filter(|r| !r.reads) {
            out.push(call_event(record));
        }
        seen = home.log.len();
        for value in out {
            if socket
                .send(Message::Text(value.to_string().into()))
                .await
                .is_err()
            {
                return;
            }
        }
    }
}

/// The error for a preview of a version that does not exist.
#[must_use]
pub fn missing_version() -> ApiError {
    ApiError::not_found("version_not_found", "The builder has no such version.")
}
