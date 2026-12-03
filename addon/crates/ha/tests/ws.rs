#![allow(clippy::disallowed_methods)]
mod common;

use std::time::Duration;

use common::{Fake, TOKEN};
use ha::{Error, Mode, WsClient, WsOptions};
use serde_json::json;

fn fast() -> WsOptions {
    WsOptions {
        command_timeout: Duration::from_millis(600),
        reconnect_min: Duration::from_millis(40),
        reconnect_max: Duration::from_millis(200),
        ping_every: Duration::from_secs(30),
        dead_after: Duration::from_secs(90),
        event_buffer: 16,
    }
}

async fn connect(fake: &Fake) -> WsClient {
    let e = fake.endpoint(Mode::Supervisor);
    WsClient::connect(&e.ws_url, e.token, fast()).await.unwrap()
}

#[tokio::test]
async fn authenticates_and_numbers_requests() {
    let fake = Fake::start().await;
    let ws = connect(&fake).await;
    assert_eq!(fake.with(|s| s.auth_ok), 1);
    let user = ws
        .command(json!({"type": "auth/current_user"}))
        .await
        .unwrap();
    assert_eq!(user["is_admin"], true);
    ws.command(json!({"type": "get_config"})).await.unwrap();
    let ids: Vec<u64> = fake
        .received("ws", "auth/current_user")
        .iter()
        .chain(fake.received("ws", "get_config").iter())
        .map(|m| m["id"].as_u64().unwrap())
        .collect();
    assert_eq!(ids, [1, 2], "ids count up from 1 on a connection");
}

#[tokio::test]
async fn a_wrong_token_is_an_auth_failure_that_does_not_echo_it() {
    let fake = Fake::start().await;
    let wrong = "wrong-token-9876543210";
    let e = fake.endpoint_with(Mode::Supervisor, wrong);
    let Err(error) = WsClient::connect(&e.ws_url, e.token.clone(), fast()).await else {
        panic!("a wrong token must not connect");
    };
    assert!(matches!(error, Error::AuthFailed), "{error:?}");
    let shown = format!("{error} {error:?} {e:?}");
    assert!(!shown.contains(wrong) && !shown.contains(TOKEN));
    assert_eq!(fake.with(|s| (s.auth_ok, s.auth_invalid)), (0, 1));
}

#[tokio::test]
async fn refused_commands_carry_the_code() {
    let fake = Fake::start().await;
    let ws = connect(&fake).await;
    let error = ws
        .command(json!({"type": "config/entity_registry/get", "entity_id": "light.nope"}))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some("not_found"));
    let error = ws.command(json!({"type": "app_builder/admin/list"})).await;
    assert!(error.is_ok());
    assert!(ws.command(json!({"no_type": 1})).await.is_err());
}

#[tokio::test]
async fn a_command_times_out_and_later_ones_still_work() {
    let fake = Fake::start().await;
    let ws = connect(&fake).await;
    let error = ws
        .command_within(json!({"type": "test/hang"}), Duration::from_millis(150))
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Timeout(_)), "{error:?}");
    assert!(ws.command(json!({"type": "get_config"})).await.is_ok());
}

#[tokio::test]
async fn subscriptions_deliver_events_and_unsubscribe_on_drop() {
    let fake = Fake::start().await;
    let ws = connect(&fake).await;
    let mut sub = ws
        .subscribe(json!({"type": "subscribe_events", "event_type": "entity_registry_updated"}))
        .await
        .unwrap();
    fake.emit_registry_event();
    let event = tokio::time::timeout(Duration::from_secs(2), sub.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(event["event_type"], "entity_registry_updated");
    drop(sub);
    for _ in 0..50 {
        if fake.with(|s| s.unsubscribes) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(fake.with(|s| s.unsubscribes), 1);
    let sent = fake.received("ws", "unsubscribe_events");
    assert_eq!(
        sent[0]["subscription"], 1,
        "names the wire id of the subscribe"
    );
}

#[tokio::test]
async fn reconnects_and_resubscribes_after_a_drop() {
    let fake = Fake::start().await;
    let ws = connect(&fake).await;
    let mut sub = ws
        .subscribe(json!({"type": "subscribe_events", "event_type": "entity_registry_updated"}))
        .await
        .unwrap();
    assert_eq!(ws.state().generation, 1);

    // A command in flight when the link drops fails; it is not replayed.
    let hung = {
        let ws = ws.clone();
        tokio::spawn(async move {
            ws.command_within(json!({"type": "test/hang"}), Duration::from_secs(5))
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    fake.drop_connections();
    let error = hung.await.unwrap().unwrap_err();
    assert!(matches!(error, Error::Disconnected), "{error:?}");

    // A command sent during the outage goes out after the reconnect.
    let config = ws
        .command_within(json!({"type": "get_config"}), Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(config["version"], "2026.10.4");
    assert_eq!(ws.state().generation, 2);
    assert!(ws.state().connected);
    assert_eq!(fake.with(|s| s.auth_ok), 2);
    assert_eq!(
        fake.with(|s| s.subscriptions),
        2,
        "the subscription was sent again"
    );
    assert_eq!(
        fake.received("ws", "test/hang").len(),
        1,
        "the hung command was not replayed"
    );

    fake.emit_registry_event();
    let event = tokio::time::timeout(Duration::from_secs(2), sub.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(event["event_type"], "entity_registry_updated");
}

#[tokio::test]
async fn gives_up_when_the_token_is_revoked() {
    let fake = Fake::start().await;
    let ws = connect(&fake).await;
    fake.with(|s| s.token = "rotated-token-000000".into());
    fake.drop_connections();
    let mut error = None;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if let Err(e) = ws
            .command_within(json!({"type": "get_config"}), Duration::from_millis(200))
            .await
            && matches!(e, Error::Closed(_))
        {
            error = Some(e);
            break;
        }
    }
    let error = error.expect("the client should stop after an auth failure");
    assert!(
        error.to_string().contains("authentication failed"),
        "{error}"
    );
    assert!(fake.with(|s| s.auth_invalid) >= 1);
}
