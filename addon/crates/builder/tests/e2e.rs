//! The builder end to end: the scripted agent, the real checks in Chromium, the git store and
//! an in-process Home Assistant with the integration's commands.
#![allow(clippy::disallowed_methods)]

mod support;

use ha::Mode;
use reqwest::StatusCode;
use serde_json::{Value, json};
use support::{Env, Ev, chromium_or_skip, has_step};

const V1_PAGE: &str = include_str!("apps/v1/index.html");
const V1_APP: &str = include_str!("apps/v1/app.json");
const V1_TESTS: &str = include_str!("apps/v1/tests/acceptance.json");
const V1_OWNED: &str = include_str!("apps/v1/owned/timer.ab_kitchen_lights_nap.json");
const V2_PAGE: &str = include_str!("apps/v2/index.html");
const V2_APP: &str = include_str!("apps/v2/app.json");
const V2_TESTS: &str = include_str!("apps/v2/tests/acceptance.json");

fn write(path: &str, content: &str) -> Value {
    json!({"write": {"path": path, "content": content}})
}

fn plan_v1() -> Value {
    json!({"say": "Here is the plan.", "steps": [{"tool": "propose_plan", "args": {
        "request": "Kitchen lights with a nap timer",
        "entities": [
            {"name": "Kitchen light", "entity_id": "light.kitchen", "role": "call"},
            {"name": "Nap timer", "entity_id": "timer.ab_kitchen_lights_nap", "role": "own"},
        ],
        "manifest": {
            "reads": ["light.kitchen"], "calls": ["light.turn_off"],
            "owns": ["timer.ab_kitchen_lights_nap"],
        },
        "summary": "A tile for the kitchen light, a button that switches it off, and a nap timer.",
    }}]})
}

fn build_v1(app_json: &str) -> Value {
    json!({"say": "The app is written.", "steps": [
        write("app.json", app_json),
        write("index.html", V1_PAGE),
        write("owned/timer.ab_kitchen_lights_nap.json", V1_OWNED),
        write("tests/acceptance.json", V1_TESTS),
    ]})
}

/// Round one has an icon the rules refuse; round two corrects it.
fn script_v1() -> Value {
    json!({
        "plan": plan_v1(),
        "rounds": [
            build_v1(&V1_APP.replace("mdi:lightbulb", "bulb")),
            {"say": "The icon is fixed.", "steps": [write("app.json", V1_APP)]},
        ],
    })
}

fn script_v2() -> Value {
    json!({
        "plan": {"say": "Here is the change.", "steps": [{"tool": "propose_plan", "args": {
            "request": "Show a forecast note",
            "entities": [
                {"name": "Kitchen light", "entity_id": "light.kitchen", "role": "call"},
                {"name": "Nap timer", "entity_id": "timer.ab_kitchen_lights_nap", "role": "own"},
            ],
            "manifest": {
                "reads": ["light.kitchen"], "calls": ["light.turn_off"],
                "owns": ["timer.ab_kitchen_lights_nap"], "internet": ["api.example.com"],
            },
            "summary": "The page also reads a forecast from api.example.com.",
            "changes": ["Adds a forecast note"],
        }}]},
        "rounds": [{"say": "Done.", "steps": [
            write("app.json", V2_APP),
            write("index.html", V2_PAGE),
            write("tests/acceptance.json", V2_TESTS),
        ]}],
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn failing_rounds_are_kept_with_the_build() {
    let env = Env::start(Mode::Supervisor).await;
    let script = env.script(
        "failing-rounds.json",
        &json!({"plan": plan_v1(), "rounds": [
            {"steps": [write("app.json", "not json")]},
            {"steps": [write("app.json", "still not json")]}
        ]}),
    );
    let (app_id, build_id) = env
        .create("Kitchen lights", "kitchen-lights", &script)
        .await;
    assert_eq!(app_id, "kitchen-lights");
    env.confirm(&build_id).await;
    let (done, events) = env.finished(&build_id).await;
    assert_eq!(done["result"], "failed", "{done}");
    let lines = std::fs::read_to_string(env.core.builds_dir().join(&build_id).join("rounds.jsonl"))
        .unwrap();
    let records: Vec<Value> = lines
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(!records.is_empty());
    assert_eq!(records[0]["n"], 0);
    assert!(
        records[0]["failing"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["id"] == "bundle")
    );
    assert!(
        events
            .iter()
            .any(|e| e.name == "round" && e.data == records[0])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn starter_files_follow_the_profile_and_the_confirmed_plan() {
    let env = Env::start(Mode::Supervisor).await;
    let mut settings = env.core.store.load_settings().unwrap();
    settings.rounds = 0;
    env.core.store.save_settings(&settings).unwrap();
    let script = env.script(
        "starter.json",
        &json!({"plan": plan_v1(), "rounds": [
            {"steps": [write("app.js", "invalid (")]}
        ]}),
    );
    let (app_id, build_id) = env
        .create("Kitchen lights", "kitchen-lights", &script)
        .await;
    env.confirm(&build_id).await;
    let (done, events) = env.finished(&build_id).await;
    assert_eq!(done["result"], "failed", "{done}");
    let repo = env.core.store.app(&app_id).unwrap();
    let draft = store::Rev::Draft(build_id);
    let app: Value =
        serde_json::from_slice(&repo.read_file(&draft, "app.json").unwrap().unwrap()).unwrap();
    assert_eq!(app["id"], app_id);
    assert_eq!(app["access"]["calls"], json!(["light.turn_off"]));
    assert_eq!(
        app["access"]["owns"],
        json!(["timer.ab_kitchen_lights_nap"])
    );
    assert!(repo.read_file(&draft, "index.html").unwrap().is_some());
    assert!(
        repo.read_file(&draft, "tests/acceptance.json")
            .unwrap()
            .is_some()
    );
    assert_eq!(
        repo.read_file(&draft, "app.js").unwrap().unwrap(),
        b"invalid ("
    );
    assert!(events.iter().any(|e| e.name == "write"
        && e.data["path"] == "app.json"
        && e.data["decision"] == "allow"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeated_check_warns_the_next_correction_turn() {
    let env = Env::start(Mode::Supervisor).await;
    let mut settings = env.core.store.load_settings().unwrap();
    settings.rounds = 3;
    env.core.store.save_settings(&settings).unwrap();
    let warning = "`bundle` failed the same way 3 times. Try a different approach.";
    let script = env.script(
        "repeat.json",
        &json!({"plan": plan_v1(), "rounds": [
            {"steps": [write("app.json", "not json")]},
            {"steps": []},
            {"steps": []},
            {"expect_message": warning, "steps": []}
        ]}),
    );
    let (_, build_id) = env
        .create("Kitchen lights", "kitchen-lights", &script)
        .await;
    env.confirm(&build_id).await;
    let (done, _) = env.finished(&build_id).await;
    assert_eq!(done["result"], "failed", "{done}");
    assert!(
        done["reply"]
            .as_str()
            .unwrap()
            .contains("checks still fail"),
        "{done}"
    );
}

/// Round one owns a timer the manifest check refuses; round two renames it and removes the old
/// owned file with `workspace_remove`, which is the only way out of the bundle check's
/// "not in access.owns" for an agent without a shell.
#[tokio::test(flavor = "multi_thread")]
async fn a_build_that_renames_what_it_owns_removes_the_old_file_and_passes() {
    if !chromium_or_skip() {
        return;
    }
    let env = Env::start(Mode::Supervisor).await;
    let old = "owned/timer.kitchen_nap.json";
    let first = json!({"say": "The app is written.", "steps": [
        write("app.json", &V1_APP.replace("timer.ab_kitchen_lights_nap", "timer.kitchen_nap")),
        write("index.html", V1_PAGE),
        write(old, &V1_OWNED.replace("timer.ab_kitchen_lights_nap", "timer.kitchen_nap")),
        write("tests/acceptance.json", V1_TESTS),
    ]});
    let second = json!({"say": "The timer is renamed.", "steps": [
        write("app.json", V1_APP),
        write("owned/timer.ab_kitchen_lights_nap.json", V1_OWNED),
        {"tool": "workspace_remove", "args": {"path": old}},
    ]});
    let script = env.script(
        "rename.json",
        &json!({"plan": plan_v1(), "rounds": [first, second]}),
    );
    let (app_id, build_id) = env
        .create("Kitchen lights with a nap timer", "kitchen-lights", &script)
        .await;
    env.confirm(&build_id).await;
    let (done, events) = env.finished(&build_id).await;
    assert_eq!(done["result"], "passed", "{done}");
    assert_eq!(done["version"], 1);
    assert!(has_step(&events, "Run the checks", "fail"));
    assert!(
        events
            .iter()
            .any(|e| e.name == "write" && e.data["path"] == old && e.data["decision"] == "allow")
    );
    let repo = env.core.store.app(&app_id).unwrap();
    let version = store::Rev::Version(1);
    assert!(repo.read_file(&version, old).unwrap().is_none());
    assert!(
        repo.read_file(&version, "owned/timer.ab_kitchen_lights_nap.json")
            .unwrap()
            .is_some()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_is_built_published_changed_rolled_back_and_removed() {
    if !chromium_or_skip() {
        return;
    }
    let env = Env::start(Mode::Supervisor).await;
    let rounds = env.core.store.load_settings().unwrap().rounds;

    // Create from a prompt; the agent plans; the person confirms.
    let script = env.script("v1.json", &script_v1());
    let (app_id, build_id) = env
        .create("Kitchen lights with a nap timer", "kitchen-lights", &script)
        .await;
    assert_eq!(app_id, "kitchen-lights");
    let plan = env.confirm(&build_id).await;
    assert!(
        plan["entities"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["status"] == "ok"),
        "{plan}"
    );

    // Round one fails the manifest check, round two passes, version one is tagged.
    let (done, events) = env.finished(&build_id).await;
    assert_eq!(done["result"], "passed", "{done}");
    assert_eq!(done["version"], 1);
    assert!(has_step(&events, "Run the checks", "fail"));
    assert!(has_step(
        &events,
        &format!("Fix what the checks found, round 1 of {rounds}"),
        "run"
    ));
    assert!(has_step(&events, "Run the checks again", "done"));
    assert!(has_step(&events, "Save the version", "done"));
    let first_check = events
        .iter()
        .find(|e| e.name == "check" && e.data["result"] == "fail");
    assert!(first_check.is_some(), "a failing check was reported");
    for (i, event) in events.iter().enumerate() {
        assert_eq!(event.id, Some(i), "ids are the event index");
    }

    // A reader that reconnects resumes after the event it last saw.
    let resumed = env.events(&build_id, Some(2), |_| false).await;
    assert_eq!(resumed.first().and_then(|e| e.id), Some(3));
    assert_eq!(resumed.len(), events.len() - 3);

    // The app, its version and the page.
    let (_, apps) = env.get("/api/apps").await;
    assert_eq!(apps[0]["id"], "kitchen-lights");
    assert_eq!(apps[0]["versions"], json!([1]));
    assert!(apps[0]["live"].is_null());
    let (status, detail) = env.get("/api/apps/kitchen-lights/versions/1").await;
    assert_eq!(status, StatusCode::OK);
    let summary = detail["summary"].as_str().unwrap();
    assert!(summary.starts_with("Reads 1 light"), "{summary}");
    assert!(summary.contains("creates 1 timer"), "{summary}");
    assert_eq!(detail["counts"]["light.kitchen"], 1);
    assert!(detail["fresh_grants"].as_array().unwrap().is_empty());
    assert!(
        detail["checks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["result"] == "pass"),
        "{detail}"
    );
    let page = env
        .http
        .get(format!(
            "{}/api/apps/kitchen-lights/versions/1/page",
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
    assert_eq!(page.status(), StatusCode::OK);
    let header = |name: &str| page.headers()[name].to_str().unwrap().to_owned();
    assert_eq!(
        header("content-type"),
        "text/plain; charset=utf-8",
        "agent-written HTML is never served as a page"
    );
    assert_eq!(
        header("content-security-policy"),
        "sandbox; default-src 'none'"
    );
    assert!(header("content-disposition").starts_with("attachment"));
    assert_eq!(header("x-content-type-options"), "nosniff");
    assert!(
        page.text()
            .await
            .unwrap()
            .contains("Switch the kitchen off")
    );

    // Publish: the owned helper is created, the page uploaded, the integration told.
    let (status, body) = env
        .post(
            "/api/apps/kitchen-lights/publish",
            json!({"version": 1, "access": "admins"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        env.fake.received("ws", "app_builder/admin/publish").len(),
        1
    );
    assert!(
        !env.fake
            .received("ws", "app_builder/admin/upload")
            .is_empty()
    );
    let helpers = env
        .fake
        .with(|s| s.helpers.get("timer").cloned().unwrap_or_default());
    assert_eq!(helpers.len(), 1, "the owned timer exists");
    assert_eq!(helpers[0]["name"], "Nap");
    assert_eq!(
        env.fake
            .with(|s| s.apps["kitchen-lights"]["version"].clone()),
        1
    );
    let state = env.core.store.load_state("kitchen-lights").unwrap();
    assert_eq!(state.live_version, Some(1));
    assert_eq!(state.owned.len(), 1);

    // The integration judges the owned configurations when it is asked to publish, so every
    // owned entity is written first and nothing is written to Home Assistant after it.
    let sent: Vec<String> = env.fake.with(|s| {
        s.received
            .iter()
            .filter(|r| r.channel == "ws")
            .map(|r| r.name.clone())
            .collect()
    });
    let at = |name: &str| {
        sent.iter()
            .position(|n| n == name)
            .unwrap_or_else(|| panic!("{name} was never sent: {sent:?}"))
    };
    let (created, uploaded, published) = (
        at("timer/create"),
        at("app_builder/admin/upload"),
        at("app_builder/admin/publish"),
    );
    assert!(created < uploaded && uploaded < published, "{sent:?}");
    // The builder reaches Home Assistant through the HA broker, which has the integration
    // judge each owned write before it makes it.
    assert!(at("app_builder/admin/judge") < created, "{sent:?}");
    assert!(
        sent[published + 1..]
            .iter()
            .all(|n| !n.ends_with("/create") && !n.ends_with("/update")),
        "{sent:?}"
    );

    // The preview answers from the mock home; a call is recorded and never sent.
    preview_records_a_call(&env).await;

    // A change: a new internet host is a fresh grant the admin must tick.
    let script = env.script("v2.json", &script_v2());
    let build_id = env
        .change("kitchen-lights", "Show a forecast note", &script)
        .await;
    let plan = env.confirm(&build_id).await;
    assert_eq!(
        plan["diff_from_current"]["internet"]["added"][0], "api.example.com",
        "{plan}"
    );
    let (done, _) = env.finished(&build_id).await;
    assert_eq!(done["result"], "passed", "{done}");
    assert_eq!(done["version"], 2);
    let (_, detail) = env.get("/api/apps/kitchen-lights/versions/2").await;
    assert_eq!(detail["fresh_grants"], json!(["api.example.com"]));
    assert_eq!(
        detail["diff_from_live"]["internet"]["added"][0],
        "api.example.com"
    );
    let (status, body) = env
        .post(
            "/api/apps/kitchen-lights/publish",
            json!({"version": 2, "access": "admins"}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "grant_missing", "{body}");
    assert_eq!(
        env.core
            .store
            .load_state("kitchen-lights")
            .unwrap()
            .live_version,
        Some(1)
    );
    let (status, body) = env
        .post(
            "/api/apps/kitchen-lights/publish",
            json!({"version": 2, "access": "admins", "grants": [{"item": "api.example.com", "who": "everyone"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let state = env.core.store.load_state("kitchen-lights").unwrap();
    assert_eq!(state.live_version, Some(2));
    assert_eq!(state.grants.len(), 1);
    assert_eq!(state.grants[0].item, "api.example.com");

    // The activity log and the app link come from the integration.
    let (status, activity) = env.get("/api/apps/kitchen-lights/activity").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(activity["entries"][0]["code"], "outside_manifest");

    // Rollback to version one drops the grant it does not need.
    let (status, body) = env
        .post("/api/apps/kitchen-lights/rollback", json!({"version": 1}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let state = env.core.store.load_state("kitchen-lights").unwrap();
    assert_eq!(state.live_version, Some(1));
    assert!(state.grants.is_empty());
    assert_eq!(
        env.fake
            .with(|s| s.apps["kitchen-lights"]["version"].clone()),
        1
    );

    // Unpublish removes the owned helper and the app.
    let (status, body) = env
        .post("/api/apps/kitchen-lights/unpublish", json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(env.fake.with(|s| s.apps.is_empty()));
    assert!(
        env.fake
            .with(|s| s.helpers.get("timer").is_none_or(Vec::is_empty))
    );
    let state = env.core.store.load_state("kitchen-lights").unwrap();
    assert_eq!(state.live_version, None);
    assert!(state.owned.is_empty());

    // Delete takes the versions and the builds of the app; nothing of it is left to list.
    let (status, body) = env.post("/api/apps/kitchen-lights/delete", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(env.core.store.app("kitchen-lights").is_err());
    assert!(
        build_ids_of(&env, "kitchen-lights").is_empty(),
        "the app's build records are gone"
    );
    let (_, apps) = env.get("/api/apps").await;
    assert_eq!(apps, json!([]));

    // Every change left an audit line with no secret in it.
    let audit =
        std::fs::read_to_string(env.core.store.root().join("audit.jsonl")).unwrap_or_default();
    for action in [
        "build",
        "confirm_plan",
        "publish",
        "rollback",
        "unpublish",
        "delete",
    ] {
        assert!(
            audit.contains(&format!("\"{action}\"")),
            "no audit line for {action}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_build_keeps_a_draft() {
    if !chromium_or_skip() {
        return;
    }
    let env = Env::start(Mode::Supervisor).await;
    let script = env.script(
        "cancel.json",
        &json!({"plan": plan_v1(), "rounds": [build_v1(V1_APP)]}),
    );
    let (app_id, build_id) = env
        .create("Kitchen lights", "kitchen-lights", &script)
        .await;
    env.confirm(&build_id).await;
    env.events(&build_id, None, |e| has_step(e, "Run the checks", "run"))
        .await;
    let (status, body) = env
        .post(&format!("/api/builds/{build_id}/cancel"), json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (done, _) = env.finished(&build_id).await;
    assert_eq!(done["result"], "cancelled", "{done}");
    let drafts = env.core.store.app(&app_id).unwrap().drafts().unwrap();
    assert_eq!(drafts, std::slice::from_ref(&build_id));
    assert!(
        env.core
            .store
            .app(&app_id)
            .unwrap()
            .versions()
            .unwrap()
            .is_empty()
    );
    // The next build may start at once.
    let again = env.change(&app_id, "Try again", &script).await;
    assert_ne!(again, build_id);
    env.post(&format!("/api/builds/{again}/cancel"), json!({}))
        .await;
    env.finished(&again).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plan_with_a_service_home_assistant_lacks_is_not_proposed() {
    let env = Env::start(Mode::Supervisor).await;
    let plan = |calls: serde_json::Value| {
        json!({"tool": "propose_plan", "args": {
            "request": "Switch the kitchen light off",
            "entities": [{"name": "Kitchen light", "entity_id": "light.kitchen", "role": "call"}],
            "manifest": {"reads": ["light.kitchen"], "calls": calls},
            "summary": "A button that switches the kitchen light off.",
        }})
    };
    let script = env.script(
        "plan-again.json",
        &json!({"plan": {"say": "Here is the plan.", "steps": [
            plan(json!(["light.turn_off"])),
            plan(json!(["light.switch_off"])),
        ]}}),
    );
    let (_, build_id) = env
        .create("Switch the kitchen light off", "a-lamp", &script)
        .await;
    // The later proposal would replace the first, had the builder not sent it back.
    let events = env.until_event(&build_id, "plan").await;
    let shown = events.iter().find(|e| e.name == "plan").unwrap();
    assert_eq!(
        shown.data["manifest"]["access"]["calls"],
        json!(["light.turn_off"]),
        "{shown:?}"
    );
    assert!(shown.data.get("problems").is_none(), "{shown:?}");
    env.post(&format!("/api/builds/{build_id}/cancel"), json!({}))
        .await;
    env.finished(&build_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declined_request_builds_nothing() {
    let env = Env::start(Mode::Supervisor).await;
    let script = env.script(
        "decline.json",
        &json!({"plan": {"say": "No.", "steps": [
            {"tool": "decline", "args": {"reason": "That is not something an app can do."}},
        ]}}),
    );
    let (app_id, build_id) = env.create("Mow the lawn", "mow-the-lawn", &script).await;
    let (done, events) = env.finished(&build_id).await;
    assert_eq!(done["result"], "declined", "{done}");
    assert!(
        done["reply"]
            .as_str()
            .unwrap()
            .contains("not something an app can do")
    );
    assert!(!events.iter().any(|e| e.name == "plan"));
    assert!(env.core.store.app_ids().unwrap().is_empty());
    let (_, apps) = env.get("/api/apps").await;
    assert_eq!(apps, json!([]));
    assert!(env.core.store.app(&app_id).is_err());

    // Deleting the app takes its build record too, so its id is free again.
    let deleted = format!("/api/apps/{app_id}/delete");
    let (status, body) = env.post(&deleted, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!env.core.builds_dir().join(&build_id).exists());
    let (status, body) = env.post(&deleted, json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "app_missing");
    let (again, again_build) = env.create("Mow the lawn", "mow-the-lawn", &script).await;
    assert_eq!(again, app_id);
    env.finished(&again_build).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_scripted_agent_needs_its_switch() {
    let env = Env::start(Mode::Supervisor).await;
    let mut settings = env.core.store.load_settings().unwrap();
    settings.allow_script_agent = false;
    env.core.store.save_settings(&settings).unwrap();
    if std::env::var("AB_ALLOW_SCRIPT_AGENT").is_ok_and(|v| v == "1") {
        return;
    }
    let (status, body) = env
        .post(
            "/api/apps",
            json!({"prompt": "x", "provider": "script", "script": "/nowhere.json"}),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "script_agent_off");
}

/// The script is the request's own: a path names a file the builder could read, so it is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_script_comes_inline_never_as_a_path() {
    let env = Env::start(Mode::Supervisor).await;
    let (status, body) = env
        .post(
            "/api/apps",
            json!({"prompt": "x", "provider": "script", "script": "/data/options.json"}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "script_invalid");
    let (status, body) = env
        .post(
            "/api/apps",
            json!({"prompt": "x", "provider": "script", "script": {"rounds": [{"steps": [
                {"write": {"path": "app.json", "file": "/data/options.json"}}
            ]}]}}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "script_invalid");
}

/// The ids of the recorded builds of `app_id`.
fn build_ids_of(env: &Env, app_id: &str) -> Vec<String> {
    std::fs::read_dir(env.core.builds_dir())
        .map(|dir| {
            dir.filter_map(Result::ok)
                .filter(|e| {
                    std::fs::read(e.path().join("meta.json"))
                        .ok()
                        .and_then(|m| serde_json::from_slice::<Value>(&m).ok())
                        .is_some_and(|m| m["app_id"] == app_id)
                })
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

async fn preview_records_a_call(env: &Env) {
    use futures_util::{SinkExt as _, StreamExt as _};
    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest as _};

    let url = format!(
        "ws://{}/api/apps/kitchen-lights/versions/1/preview",
        env.base.trim_start_matches("http://")
    );
    let mut request = url.into_client_request().unwrap();
    for (name, value) in &env.headers {
        request.headers_mut().insert(*name, value.parse().unwrap());
    }
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    let mut next = async || -> Value {
        loop {
            match socket.next().await.unwrap().unwrap() {
                Message::Text(text) => return serde_json::from_str(text.as_str()).unwrap(),
                Message::Close(_) => panic!("the preview closed"),
                _ => {}
            }
        }
    };
    let session = next().await;
    assert_eq!(session["event"], "session");
    assert_eq!(session["session"]["app"]["id"], "kitchen-lights");
    assert_eq!(session["session"]["user"]["is_admin"], true);
    let call = json!({"id": 1, "op": "call", "args": {
        "domain": "light", "service": "turn_off", "target": {"entity_id": "light.kitchen"},
    }});
    socket.send(Message::text(call.to_string())).await.unwrap();
    let mut seen = Vec::new();
    while seen.len() < 2 {
        if let Message::Text(text) = socket.next().await.unwrap().unwrap() {
            seen.push(serde_json::from_str::<Value>(text.as_str()).unwrap());
        }
    }
    assert!(
        seen.iter().any(|m| m["id"] == 1 && m["ok"] == true),
        "{seen:?}"
    );
    assert!(
        seen.iter()
            .any(|m| m["event"] == "call" && m["service"] == "turn_off"),
        "{seen:?}"
    );
    socket.close(None).await.ok();
    assert!(
        !env.fake.names("ws").iter().any(|n| n == "call_service"),
        "a preview call must never reach Home Assistant"
    );
}

const WRITTEN_PAGE: &str = include_str!("apps/written/index.html");
const WRITTEN_TESTS: &str = include_str!("apps/written/tests/acceptance.json");

/// A change that rewrites the page of version one by hand, with the same permissions.
fn script_written() -> Value {
    let mut plan = plan_v1();
    plan["steps"][0]["args"]["request"] = json!("Write the page from scratch");
    plan["steps"][0]["args"]["summary"] =
        json!("The same light and button on a hand-written page.");
    json!({
        "plan": plan,
        "rounds": [{"say": "The page is written.", "steps": [
            write("app.json", V1_APP),
            write("index.html", WRITTEN_PAGE),
            write("tests/acceptance.json", WRITTEN_TESTS),
        ]}],
    })
}

fn modes(list: &Value, key: &str) -> Vec<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|v| v[key].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_written_page_builds_publishes_and_restores_across_modes() {
    if !chromium_or_skip() {
        return;
    }
    let env = Env::start(Mode::Supervisor).await;

    // A new app is built from widgets unless it asks otherwise, and the version records it.
    let first = env.script(
        "first.json",
        &json!({"plan": plan_v1(), "rounds": [build_v1(V1_APP)]}),
    );
    let (_, build_id) = env
        .create("Kitchen lights with a nap timer", "kitchen-lights", &first)
        .await;
    let plan = env.confirm(&build_id).await;
    assert_eq!(plan["mode"], "widgets", "{plan}");
    let (done, _) = env.finished(&build_id).await;
    assert_eq!(
        (done["result"].as_str(), done["version"].as_u64()),
        (Some("passed"), Some(1)),
        "{done}"
    );
    let (_, detail) = env.get("/api/apps/kitchen-lights/versions/1").await;
    assert_eq!(detail["mode"], "widgets");
    let (_, apps) = env.get("/api/apps").await;
    assert_eq!(apps[0]["mode"], "widgets");
    let (status, body) = env
        .post(
            "/api/apps/kitchen-lights/publish",
            json!({"version": 1, "access": "admins"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The next version is written by the AI: every check passes on the hand-written page, and
    // the version, the app, the plan and the thread all say so.
    let written = env.script("written.json", &script_written());
    let (status, body) = env
        .change_in_mode(
            "kitchen-lights",
            "Write the page from scratch",
            &written,
            Some("written"),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["mode"], "written");
    let build_id = body["build_id"].as_str().unwrap().to_owned();
    let plan = env.confirm(&build_id).await;
    assert_eq!(plan["mode"], "written", "{plan}");
    let (done, events) = env.finished(&build_id).await;
    assert_eq!(done["result"], "passed", "{done}");
    assert_eq!(done["version"], 2);
    assert!(has_step(&events, "Save the version", "done"));
    let checks: Vec<&Ev> = events.iter().filter(|e| e.name == "check").collect();
    assert!(
        !checks.is_empty() && checks.iter().all(|e| e.data["result"] == "pass"),
        "{checks:?}"
    );
    let (_, detail) = env.get("/api/apps/kitchen-lights/versions/2").await;
    assert_eq!(detail["mode"], "written");
    assert!(
        detail["checks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["result"] == "pass"),
        "{detail}"
    );
    let (_, app) = env.get("/api/apps/kitchen-lights").await;
    assert_eq!(
        app["mode"], "written",
        "the next change starts from the newest version's mode"
    );
    assert_eq!(modes(&app["versions"], "mode"), ["widgets", "written"]);
    assert_eq!(modes(&app["thread"], "mode"), ["widgets", "written"]);
    let repo = env.core.store.app("kitchen-lights").unwrap();
    assert_eq!(repo.version(2).unwrap().mode, store::PageMode::Written);
    let (status, body) = env
        .post(
            "/api/apps/kitchen-lights/publish",
            json!({"version": 2, "access": "admins"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        env.fake
            .with(|s| s.apps["kitchen-lights"]["version"].clone()),
        2
    );

    // A restore crosses modes: version one, built from widgets, goes live again.
    let (status, body) = env
        .post("/api/apps/kitchen-lights/rollback", json!({"version": 1}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        env.core
            .store
            .load_state("kitchen-lights")
            .unwrap()
            .live_version,
        Some(1)
    );
    assert_eq!(
        env.fake
            .with(|s| s.apps["kitchen-lights"]["version"].clone()),
        1
    );
    let (_, app) = env.get("/api/apps/kitchen-lights").await;
    assert_eq!(
        (app["live"].as_u64(), app["mode"].as_str()),
        (Some(1), Some("written"))
    );

    // A change with no mode follows the newest version; a mode asked for wins; a bad one is refused.
    let decline = env.script(
        "decline.json",
        &json!({"plan": {"say": "No.", "steps": [
            {"tool": "decline", "args": {"reason": "Nothing to change."}},
        ]}}),
    );
    for (asked, expected) in [
        (None, "written"),
        (Some("widgets"), "widgets"),
        (Some("written"), "written"),
    ] {
        let (status, body) = env
            .change_in_mode("kitchen-lights", "Nothing", &decline, asked)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["mode"], expected, "asked {asked:?}");
        let id = body["build_id"].as_str().unwrap().to_owned();
        let (_, app) = env.get("/api/apps/kitchen-lights").await;
        let entry = app["thread"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["build_id"] == id.as_str())
            .unwrap();
        assert_eq!(entry["mode"], expected);
        env.finished(&id).await;
    }
    let (status, body) = env
        .change_in_mode("kitchen-lights", "Nothing", &decline, Some("pretty"))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "invalid_mode");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_written_build_keeps_its_mode_on_the_draft() {
    if !chromium_or_skip() {
        return;
    }
    let env = Env::start(Mode::Supervisor).await;
    let script = env.script(
        "written-cancel.json",
        &json!({"plan": plan_v1(), "rounds": [build_v1(V1_APP)]}),
    );
    let (app_id, build_id) = env
        .create_in_mode("Kitchen lights", "kitchen-lights", &script, Some("written"))
        .await;
    env.confirm(&build_id).await;
    env.events(&build_id, None, |e| has_step(e, "Run the checks", "run"))
        .await;
    env.post(&format!("/api/builds/{build_id}/cancel"), json!({}))
        .await;
    let (done, _) = env.finished(&build_id).await;
    assert_eq!(done["result"], "cancelled", "{done}");
    let repo = env.core.store.app(&app_id).unwrap();
    assert_eq!(
        repo.draft_mode(&build_id).unwrap(),
        store::PageMode::Written
    );
}
