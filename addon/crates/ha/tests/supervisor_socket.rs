#![allow(clippy::disallowed_methods)]

use std::os::unix::fs::PermissionsExt as _;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, header::AUTHORIZATION};
use axum::routing::{get, post};
use axum::{Json, Router};
use ha::broker::{self, Handoff};
use ha::{Error, HomeAssistant as _, Mode};
use protocol::Channel;
use protocol::supervisor::{self, Connector};
use serde_json::{Value, json};
use tokio::net::UnixListener;

fn assert_socket_request(headers: &HeaderMap) {
    assert!(!headers.contains_key(AUTHORIZATION));
    assert!(!headers.contains_key("x-ha-access"));
    assert_eq!(headers["host"], "supervisor");
}

async fn websocket(mut socket: WebSocket) {
    let send = |value: &Value| Message::Text(value.to_string().into());
    socket
        .send(send(&json!({"type": "auth_required"})))
        .await
        .unwrap();
    let auth = socket.recv().await.unwrap().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(auth.to_text().unwrap()).unwrap(),
        json!({"type": "auth"})
    );
    socket
        .send(send(&json!({"type": "auth_ok"})))
        .await
        .unwrap();
    let command = socket.recv().await.unwrap().unwrap();
    let command: Value = serde_json::from_str(command.to_text().unwrap()).unwrap();
    assert_eq!(command["type"], "get_states");
    let result = json!({
        "id": command["id"],
        "type": "result",
        "success": true,
        "result": [{"entity_id": "sensor.probe", "state": "on", "attributes": {}}]
    });
    socket.send(send(&result)).await.unwrap();
}

#[tokio::test]
async fn typed_supervisor_and_core_calls_use_the_same_unix_socket_without_a_token() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("supervisor.sock");
    let socket = UnixListener::bind(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let app = Router::new()
        .route("/addons/self/info", get(|headers: HeaderMap| async move {
            assert_socket_request(&headers);
            Json(json!({"data": {"slug": "test_app_builder"}}))
        }))
        .route("/discovery", post(|headers: HeaderMap, Json(body): Json<Value>| async move {
            assert_socket_request(&headers);
            assert_eq!(body, json!({"service": "app_builder", "config": {"builder_url": "/test_app_builder"}}));
            Json(json!({"result": "ok"}))
        }))
        .route("/core/api/states/sensor.probe", get(|headers: HeaderMap| async move {
            assert_socket_request(&headers);
            Json(json!({"entity_id": "sensor.probe", "state": "on", "attributes": {}}))
        }))
        .route("/core/websocket", get(|headers: HeaderMap, upgrade: WebSocketUpgrade| async move {
            assert_socket_request(&headers);
            upgrade.on_upgrade(websocket)
        }));
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let (warden, broker_end) = Channel::pair().unwrap();
    let dialer =
        std::thread::spawn(move || supervisor::serve(&warden, path.to_str().unwrap()).unwrap());
    let handoff: Handoff =
        serde_json::from_value(json!({"mode": "supervisor", "supervisor_socket": true})).unwrap();
    let connector = Connector::new(Channel::new(broker_end).unwrap());
    let endpoint = handoff.endpoint(Some(connector.clone())).unwrap();
    let client = broker::in_process(endpoint).unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        assert_eq!(client.connect().await.unwrap().mode, Mode::Supervisor);
        assert_eq!(client.announce().await.unwrap(), "test_app_builder");
        let state = client.state("sensor.probe").await.unwrap().unwrap();
        assert_eq!(state.state, "on");
        assert_eq!(client.states().await.unwrap()[0].entity_id, "sensor.probe");
    })
    .await
    .unwrap();

    drop(client);
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
    let client = broker::in_process(handoff.endpoint(Some(connector)).unwrap()).unwrap();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), client.connect())
            .await
            .unwrap(),
        Err(Error::Transport(_))
    ));
    drop(client);
    tokio::task::spawn_blocking(move || dialer.join().unwrap())
        .await
        .unwrap();
}
