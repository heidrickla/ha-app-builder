//! Who may use the API: ingress identity, the build-access setting, the request header, the
//! Supervisor-only peer, and the Container-mode sign-in against the fake Home Assistant.
#![allow(clippy::disallowed_methods)]

mod support;

use std::net::{IpAddr, Ipv4Addr};

use ha::Mode;
use reqwest::{Method, StatusCode, header};
use serde_json::json;
use support::Env;

#[tokio::test(flavor = "multi_thread")]
async fn only_an_admin_builds_until_the_setting_changes() {
    let mut env = Env::start(Mode::Supervisor).await;
    let (status, session) = env.get("/api/session").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(session["user"]["is_admin"], true);
    assert_eq!(session["can_build"], true);

    env.as_person("u-guest", "Sam", "system-users");
    let (status, session) = env.get("/api/session").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a non-admin may still open the page"
    );
    assert_eq!(session["can_build"], false);
    assert_eq!(session["user"]["is_admin"], false);
    let (status, body) = env.get("/api/apps").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "not_allowed");
    let (status, body) = env
        .post(
            "/api/apps",
            json!({"prompt": "A lamp", "provider": "script", "script": "x"}),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "not_allowed");

    // An admin opens the builder to everyone; publishing stays with admins.
    env.as_person("u-admin", "Alex", "system-admin");
    let (status, _) = env
        .send(
            Method::PUT,
            "/api/settings",
            Some(json!({"build_access": "everyone"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    env.as_person("u-guest", "Sam", "system-users");
    let (status, _) = env.get("/api/apps").await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = env.post("/api/apps/x/publish", json!({"version": 1})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "admin_only");
    let (status, _) = env
        .send(
            Method::PUT,
            "/api/settings",
            Some(json!({"build_access": "admins"})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "only an admin changes the setting"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_needs_the_requested_with_header() {
    let mut env = Env::start(Mode::Supervisor).await;
    env.headers.retain(|(name, _)| *name != "x-requested-with");
    let (status, body) = env.post("/api/apps", json!({"prompt": "A lamp"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "request_refused");
    let (status, body) = env.post("/api/builds/none/cancel", json!({})).await;
    assert_eq!(
        (status, &body["error"]["code"]),
        (StatusCode::FORBIDDEN, &json!("request_refused"))
    );
    // Reading needs no header.
    let (status, _) = env.get("/api/apps").await;
    assert_eq!(status, StatusCode::OK);
    env.headers.push(("x-requested-with", "other".into()));
    let (status, _) = env.post("/api/apps", json!({"prompt": "A lamp"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_is_signed_in_without_the_ingress_headers() {
    let mut env = Env::start(Mode::Supervisor).await;
    env.headers.clear();
    let (status, body) = env.get("/api/apps").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"]["code"], "unauthorized");
    let (status, health) = env.get("/api/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(health["ok"], true);
    assert_eq!(health["mode"], "supervisor");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peer_other_than_the_supervisor_is_refused() {
    let env = Env::start_as(
        Mode::Supervisor,
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, 9)),
        |_| {},
    )
    .await;
    let (status, _) = env.get("/api/health").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = env.get("/api/apps").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = env.get("/").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // In a container install any peer reaches the sign-in.
    let env = Env::start_as(
        Mode::Container,
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, 9)),
        |_| {},
    )
    .await;
    let (status, _) = env.get("/api/health").await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_carries_the_ingress_base() {
    let env = Env::start(Mode::Supervisor).await;
    let page = env
        .http
        .get(format!("{}/", env.base))
        .header("x-ingress-path", "/api/hassio_ingress/abc123")
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let html = page.text().await.unwrap();
    assert!(
        html.contains("<base href=\"/api/hassio_ingress/abc123/\">"),
        "{}",
        &html[..300.min(html.len())]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_container_install_signs_in_through_home_assistant() {
    let env = Env::start_as(
        Mode::Container,
        builder::peer::SUPERVISOR_PEER.into(),
        add_signed_in_admin,
    )
    .await;
    let (status, body) = env.get("/api/session").await;
    // No cookie yet: the headers of the Supervisor path do not count here.
    let bare = env
        .http
        .get(format!("{}/api/session", env.base))
        .send()
        .await
        .unwrap();
    assert_eq!(bare.status(), StatusCode::UNAUTHORIZED);
    drop((status, body));

    let login = env
        .http
        .get(format!("{}/auth/login", env.base))
        .send()
        .await
        .unwrap();
    assert!(login.status().is_redirection());
    let target = login.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        target.starts_with(&format!("http://{}/auth/authorize?", env.fake.addr)),
        "{target}"
    );
    let state = target
        .split('&')
        .find_map(|part| part.strip_prefix("state="))
        .unwrap()
        .to_owned();
    let cookie = login.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        cookie.starts_with(&format!("ab_state={state};")),
        "{cookie}"
    );

    // A callback with another state is refused and spends nothing.
    let wrong = env
        .http
        .get(format!(
            "{}/auth/callback?code=good-code&state=other",
            env.base
        ))
        .header(header::COOKIE, format!("ab_state={state}"))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::BAD_REQUEST);

    let back = env
        .http
        .get(format!(
            "{}/auth/callback?code=good-code&state={state}",
            env.base
        ))
        .header(header::COOKIE, format!("ab_state={state}"))
        .send()
        .await
        .unwrap();
    assert!(back.status().is_redirection(), "{}", back.status());
    let session_cookie = back
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|c| c.strip_prefix("ab_session="))
        .map(|c| c.split(';').next().unwrap().to_owned())
        .expect("a session cookie");
    // The tokens Home Assistant issued were revoked, not kept.
    assert_eq!(env.fake.received("rest", "POST auth/revoke").len(), 1);
    // The state is single use.
    let again = env
        .http
        .get(format!(
            "{}/auth/callback?code=good-code&state={state}",
            env.base
        ))
        .header(header::COOKIE, format!("ab_state={state}"))
        .send()
        .await
        .unwrap();
    assert_eq!(again.status(), StatusCode::BAD_REQUEST);

    let me = env
        .http
        .get(format!("{}/api/session", env.base))
        .header(header::COOKIE, format!("ab_session={session_cookie}"))
        .send()
        .await
        .unwrap();
    assert_eq!(me.status(), StatusCode::OK);
    let me: serde_json::Value = me.json().await.unwrap();
    assert_eq!(me["user"]["name"], "Builder");
    assert_eq!(me["user"]["is_admin"], true);
    assert_eq!(me["mode"], "container");

    // A change from a page of another origin is refused by the header rule.
    let refused = env
        .http
        .post(format!("{}/api/apps", env.base))
        .header(header::COOKIE, format!("ab_session={session_cookie}"))
        .json(&json!({"prompt": "A lamp"}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_sent_admin_group_does_not_make_a_member_an_admin() {
    let mut env = Env::start(Mode::Supervisor).await;
    env.as_person("u-guest", "Sam", "system-users,system-admin");
    let (status, session) = env.get("/api/session").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(session["user"]["is_admin"], false);
    assert_eq!(session["can_publish"], false);
    let (status, body) = env.get("/api/apps").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"]["code"], "not_allowed");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_person_who_started_a_build_or_an_admin_can_act_on_it() {
    let mut env = Env::start(Mode::Supervisor).await;
    let (status, _) = env
        .send(
            Method::PUT,
            "/api/settings",
            Some(json!({"build_access": "everyone"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let script = env.script(
        "decline.json",
        &json!({"plan": {"say": "No.", "steps": [
            {"tool": "decline", "args": {"reason": "Nothing to do."}},
        ]}}),
    );
    env.as_person("u-guest", "Sam", "system-users");
    let (_, build_id) = env.create("A lamp", "a-lamp", &script).await;
    env.finished(&build_id).await;

    env.as_person("u-other", "Kim", "system-users");
    for (method, path) in [
        (Method::POST, format!("/api/builds/{build_id}/cancel")),
        (Method::GET, format!("/api/builds/{build_id}/plan")),
        (Method::POST, format!("/api/builds/{build_id}/plan")),
    ] {
        let (status, body) = env.send(method, &path, Some(json!({}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {body}");
        assert_eq!(body["error"]["code"], "not_your_build", "{path}");
    }
    let (status, _) = env
        .send(Method::GET, &format!("/api/builds/{build_id}/events"), None)
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "another person cannot stream it"
    );

    env.as_person("u-guest", "Sam", "system-users");
    let (status, body) = env
        .post(&format!("/api/builds/{build_id}/cancel"), json!({}))
        .await;
    assert_ne!(status, StatusCode::FORBIDDEN, "the starter may: {body}");

    env.as_person("u-admin", "Alex", "system-admin");
    let (status, body) = env
        .post(&format!("/api/builds/{build_id}/cancel"), json!({}))
        .await;
    assert_ne!(status, StatusCode::FORBIDDEN, "an admin may: {body}");
}

/// The user the fake's sign-in returns (`u-me`), listed as an admin.
fn add_signed_in_admin(state: &mut ha::testing::FakeState) {
    state.users.push(json!({
        "id": "u-me", "name": "Builder", "is_active": true,
        "group_ids": ["system-admin"], "system_generated": false,
    }));
}

/// Signs in through the fake Home Assistant and returns the session cookie value.
async fn sign_in(env: &Env) -> String {
    let login = env
        .http
        .get(format!("{}/auth/login", env.base))
        .send()
        .await
        .unwrap();
    let target = login.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned();
    let state = target
        .split('&')
        .find_map(|part| part.strip_prefix("state="))
        .unwrap()
        .to_owned();
    let back = env
        .http
        .get(format!(
            "{}/auth/callback?code=good-code&state={state}",
            env.base
        ))
        .header(header::COOKIE, format!("ab_state={state}"))
        .send()
        .await
        .unwrap();
    back.headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|c| c.strip_prefix("ab_session="))
        .map(|c| c.split(';').next().unwrap().to_owned())
        .expect("a session cookie")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_demoted_admin_loses_admin_on_the_next_request() {
    let env = Env::start_as(
        Mode::Container,
        builder::peer::SUPERVISOR_PEER.into(),
        add_signed_in_admin,
    )
    .await;
    let cookie = sign_in(&env).await;
    let env_ref = &env;
    let session = |cookie: String| async move {
        let response = env_ref
            .http
            .get(format!("{}/api/session", env_ref.base))
            .header(header::COOKIE, format!("ab_session={cookie}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        response.json::<serde_json::Value>().await.unwrap()
    };
    assert_eq!(session(cookie.clone()).await["user"]["is_admin"], true);

    // Home Assistant demotes the person; the same session, with no new sign-in, follows.
    env.fake.with(|state| {
        for user in &mut state.users {
            if user["id"] == "u-me" {
                user["group_ids"] = json!(["system-users"]);
            }
        }
    });
    env.core.resolver.invalidate();
    let after = session(cookie.clone()).await;
    assert_eq!(after["user"]["is_admin"], false, "{after}");
    assert_eq!(after["can_publish"], false);

    // Removed from Home Assistant altogether: no admin either.
    env.fake.with(|state| state.users.clear());
    env.core.resolver.invalidate();
    assert_eq!(session(cookie).await["user"]["is_admin"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_persons_thread_is_not_shown_to_another() {
    let mut env = Env::start(Mode::Supervisor).await;
    let (status, _) = env
        .send(
            Method::PUT,
            "/api/settings",
            Some(json!({"build_access": "everyone"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let script = env.script(
        "decline.json",
        &json!({"plan": {"say": "No.", "steps": [
            {"tool": "decline", "args": {"reason": "Nothing to do."}},
        ]}}),
    );
    env.as_person("u-guest", "Sam", "system-users");
    let (app_id, build_id) = env.create("A private lamp", "a-lamp", &script).await;
    env.finished(&build_id).await;

    let (status, body) = env.get(&format!("/api/apps/{app_id}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let own = body["thread"].as_array().unwrap();
    assert_eq!(own.len(), 1, "{body}");
    assert!(!own[0]["events"].as_array().unwrap().is_empty());

    env.as_person("u-other", "Kim", "system-users");
    let (status, body) = env.get(&format!("/api/apps/{app_id}")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(
        !body.to_string().contains("private lamp"),
        "Kim was shown Sam's request: {body}"
    );

    env.as_person("u-admin", "Alex", "system-admin");
    let (status, body) = env.get(&format!("/api/apps/{app_id}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["thread"].as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_build_with_no_record_is_refused_as_missing_not_let_through() {
    let mut env = Env::start(Mode::Supervisor).await;
    let (status, _) = env
        .send(
            Method::PUT,
            "/api/settings",
            Some(json!({"build_access": "everyone"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    env.as_person("u-guest", "Sam", "system-users");
    let (status, body) = env.get("/api/builds/no-such-build/plan").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "not_found");
    let who = builder::auth::Identity {
        id: "u-guest".into(),
        name: "Sam".into(),
        is_admin: false,
    };
    let refused = builder::build::authorize(&env.core, &who, "no-such-build").await;
    assert_eq!(refused.unwrap_err().code, "not_found");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_words_of_a_running_build_are_shown_to_its_owner_and_admins_only() {
    let mut env = Env::start_as(
        Mode::Supervisor,
        builder::peer::SUPERVISOR_PEER.into(),
        |state| {
            state.users.push(json!({"id": "u-pat", "name": "Pat", "is_active": true, "group_ids": ["system-users"], "system_generated": false}));
        },
    )
    .await;
    let (status, _) = env
        .send(
            Method::PUT,
            "/api/settings",
            Some(json!({"build_access": "everyone"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let script = env.script(
        "plan-only.json",
        &json!({"plan": {"say": "Here is the plan.", "steps": [{"tool": "propose_plan", "args": {
            "request": "Surprise party lights",
            "entities": [{"name": "Kitchen light", "entity_id": "light.kitchen", "role": "call"}],
            "manifest": {"reads": ["light.kitchen"], "calls": ["light.turn_off"], "owns": []},
            "summary": "A button that switches the kitchen light off.",
        }}]}}),
    );
    env.as_person("u-guest", "Sam", "system-users");
    let (app_id, build_id) = env
        .create("Secret birthday surprise for Dana", "a-lamp", &script)
        .await;
    env.until_event(&build_id, "plan").await;

    let name_of = |apps: &serde_json::Value| {
        apps.as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == app_id.as_str())
            .map(|a| a["name"].as_str().unwrap().to_owned())
    };
    let (_, apps) = env.get("/api/apps").await;
    assert_eq!(name_of(&apps).as_deref(), Some("Secret birthday surprise"));
    env.as_person("u-admin", "Alex", "system-admin");
    let (_, apps) = env.get("/api/apps").await;
    assert_eq!(name_of(&apps).as_deref(), Some("Secret birthday surprise"));
    env.as_person("u-pat", "Pat", "system-users");
    let (status, apps) = env.get("/api/apps").await;
    assert_eq!(status, StatusCode::OK, "{apps}");
    assert_eq!(name_of(&apps).as_deref(), Some("A new app"), "{apps}");
    assert!(!apps.to_string().contains("Secret"), "{apps}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_stops_saying_the_integration_is_missing_once_it_answers() {
    // The health check found no integration; the person then added it before the next pass.
    let env = Env::start(Mode::Supervisor).await;
    env.core.set_integration_missing(true);
    env.core
        .health
        .faults
        .write()
        .unwrap()
        .push(builder::state::Fault {
            code: "integration_missing".into(),
            message: "missing".into(),
            action: None,
            issue_id: None,
        });
    let (status, session) = env.get("/api/session").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(session["integration"], "ok");
    let codes: Vec<&str> = session["faults"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["code"].as_str())
        .collect();
    assert!(!codes.contains(&"integration_missing"), "{codes:?}");
}
