//! The read routes, settings and the secrets they must not show.
#![allow(clippy::disallowed_methods)]

mod support;

use ha::Mode;
use reqwest::{Method, StatusCode};
use serde_json::json;
use support::Env;

#[tokio::test(flavor = "multi_thread")]
async fn home_data_comes_from_the_live_home() {
    let env = Env::start(Mode::Supervisor).await;
    let (status, found) = env.get("/api/entities?q=kitch").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(found[0]["entity_id"], "light.kitchen");
    let (_, none) = env.get("/api/entities?q=zzzz").await;
    assert_eq!(none, json!([]));
    let (status, scan) = env.get("/api/library/scan").await;
    assert_eq!(status, StatusCode::OK, "{scan}");
    let (status, library) = env.get("/api/library").await;
    assert_eq!(status, StatusCode::OK);
    assert!(library.is_object(), "{library}");
    let (status, users) = env.get("/api/users").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        users.as_array().unwrap().iter().any(|u| u["name"] == "Sam"),
        "{users}"
    );
    let (status, usage) = env.get("/api/usage").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(usage["builds"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_code_for_an_app_is_an_svg_of_its_link() {
    let env = Env::start(Mode::Supervisor).await;
    env.core.store.create_app("lamp").unwrap();
    let response = env
        .http
        .get(format!(
            "{}/api/apps/lamp/qr.svg?origin=http://ha.example:8123",
            env.base
        ))
        .headers(
            env.headers
                .iter()
                .map(|(k, v)| (k.parse().unwrap(), v.parse().unwrap()))
                .collect(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "image/svg+xml");
    assert!(response.text().await.unwrap().starts_with("<?xml"));
    let (status, body) = env
        .get("/api/apps/lamp/qr.svg?origin=javascript:alert(1)")
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "origin_missing");
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_and_providers_never_show_a_key() {
    let env = Env::start(Mode::Supervisor).await;
    let (_, settings) = env.get("/api/settings").await;
    assert!(
        settings.get("allow_script_agent").is_none(),
        "the switch is hidden"
    );
    assert!(settings["rounds"].is_number());
    assert_eq!(settings["assist"], json!({}));
    let (status, assist) = env
        .send(
            Method::PUT,
            "/api/settings",
            Some(json!({"assist": {"local": {
                "starter_files": true, "short_output": true, "repeat_warning": true,
                "turn_minutes": 60, "helper": null, "helper_hints": 3
            }}})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{assist}");
    assert_eq!(assist["assist"]["local"]["turn_minutes"], 60);
    assert_eq!(
        env.core
            .store
            .load_settings()
            .unwrap()
            .assist_for(store::Provider::Local)
            .turn_minutes,
        60
    );
    let (status, body) = env
        .send(
            Method::PUT,
            "/api/settings",
            Some(json!({"assist": {"local": {
                "starter_files": true, "short_output": true, "repeat_warning": true,
                "turn_minutes": 20, "helper": null, "helper_hints": 3
            }}})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = env
        .send(Method::PUT, "/api/settings", Some(json!({"rounds": 99})))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "invalid_settings");
    let (status, changed) = env
        .send(Method::PUT, "/api/settings", Some(json!({"rounds": 2})))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(changed["rounds"], 2);
    // The hidden switch survives a save from the page.
    assert!(env.core.store.load_settings().unwrap().allow_script_agent);
    // The live pass turns the switch off and on; the page still never sees it.
    for allow in [false, true] {
        let (status, body) = env
            .send(
                Method::PUT,
                "/api/settings",
                Some(json!({"allow_script_agent": allow})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.get("allow_script_agent").is_none(), "{body}");
        assert_eq!(
            env.core.store.load_settings().unwrap().allow_script_agent,
            allow
        );
    }

    let (status, providers) = env.get("/api/providers").await;
    assert_eq!(status, StatusCode::OK);
    let list = providers.as_array().unwrap();
    let ids: Vec<&str> = list.iter().filter_map(|p| p["id"].as_str()).collect();
    for id in ["claude_api_key", "codex_api_key", "local"] {
        assert!(ids.contains(&id), "{ids:?}");
    }
    let key = list.iter().find(|p| p["id"] == "claude_api_key").unwrap();
    assert!(
        matches!(key["status"].as_str(), Some("set" | "not_set")),
        "{key}"
    );

    let (status, report) = env.get("/api/diagnostics").await;
    assert_eq!(status, StatusCode::OK);
    let text = report.to_string();
    assert!(
        !text.contains(ha::testing::TOKEN),
        "the report carries no token"
    );
    assert_eq!(report["mode"], "supervisor");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_local_model_has_no_qualifier_yet() {
    let env = Env::start(Mode::Supervisor).await;
    let (status, body) = env
        .post(
            "/api/providers/local",
            json!({"base_url": "http://models.example:11434", "model": "m"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = env
        .post(
            "/api/providers/local",
            json!({"base_url": "ftp://x", "model": ""}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "invalid_local_model");
}
