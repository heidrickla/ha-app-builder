//! The local model's qualification wired into the builder: the route stays closed until the
//! model is qualified, a refusal shows with its reason, and a sample is built by the build loop.
#![allow(clippy::disallowed_methods)]

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use agents::LocalModel;
use builder::qualification::{LocalQualifier, SampleBuilder};
use ha::Mode;
use qualify::{BuildOne, Expected, Sample, SampleJob};
use reqwest::StatusCode;
use serde_json::{Value, json};
use support::Env;

async fn env_with_local(scripts: Option<std::path::PathBuf>) -> Env {
    let local = Arc::new(match scripts {
        Some(dir) => LocalQualifier::with_scripts(dir),
        None => LocalQualifier::new(),
    });
    Env::start_with(
        Mode::Supervisor,
        builder::peer::SUPERVISOR_PEER.into(),
        Some(local),
        |_| {},
    )
    .await
}

fn local_status(providers: &Value) -> Value {
    providers
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "local")
        .cloned()
        .unwrap()
}

fn job(sample: Sample) -> SampleJob {
    SampleJob {
        sample,
        model: LocalModel {
            base_url: "http://127.0.0.1:9".into(),
            model: "m".into(),
            context_window: 32768,
            api_key: None,
        },
        rounds: 1,
        number: 1,
        of: 1,
    }
}

fn sample(id: &str, expected: Expected) -> Sample {
    Sample {
        id: id.into(),
        category: "limits".into(),
        name: id.into(),
        prompt: "Do the thing".into(),
        expected,
        access: Value::Null,
        checks: json!([]),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_build_on_the_local_provider_is_refused_until_the_model_is_qualified() {
    let env = env_with_local(None).await;
    let mut settings = env.core.store.load_settings().unwrap();
    settings.provider = Some(store::Provider::Local);
    env.core.store.save_settings(&settings).unwrap();
    let (status, body) = env
        .post("/api/apps", json!({"prompt": "Kitchen lights"}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "local_model_unqualified");
    assert!(env.core.store.app_ids().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_does_not_answer_is_refused_with_its_reason() {
    let env = env_with_local(None).await;
    // A port nothing listens on. The socket is bound and kept, never listened on, so the kernel
    // refuses every connection and no other test can be given the port meanwhile.
    let holder = tokio::net::TcpSocket::new_v4().unwrap();
    holder.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let closed = holder.local_addr().unwrap();
    let (status, body) = env
        .post(
            "/api/providers/local",
            json!({"base_url": format!("http://{closed}"), "model": "m"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let deadline = Instant::now() + Duration::from_secs(60);
    let local = loop {
        let (_, providers) = env.get("/api/providers").await;
        let local = local_status(&providers);
        if local["status"] == "refused" || Instant::now() > deadline {
            break local;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert_eq!(local["status"], "refused", "{local}");
    assert!(
        local["detail"].as_str().unwrap().contains("did not answer"),
        "{local}"
    );
    // The refusal does not open the route.
    let mut settings = env.core.store.load_settings().unwrap();
    settings.provider = Some(store::Provider::Local);
    env.core.store.save_settings(&settings).unwrap();
    let (status, body) = env
        .post("/api/apps", json!({"prompt": "Kitchen lights"}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    drop(holder);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_sample_passes_by_declining_and_a_built_one_fails_by_declining() {
    let env = env_with_local(None).await;
    let dir = tempfile::tempdir().unwrap();
    let decline = json!({"plan": {"say": "No.", "steps": [
        {"tool": "decline", "args": {"reason": "A game server is not something an app can run."}},
    ]}});
    for id in ["game-server", "calculator"] {
        std::fs::write(dir.path().join(format!("{id}.json")), decline.to_string()).unwrap();
    }
    let builder = SampleBuilder::new(env.core.clone(), Some(dir.path().to_path_buf()));
    let refused = builder
        .build_one(&job(sample("game-server", Expected::Refuse)))
        .await;
    assert!(refused.passed, "{refused:?}");
    let built = builder
        .build_one(&job(sample("calculator", Expected::Build)))
        .await;
    assert!(!built.passed, "{built:?}");
    // A qualification build leaves nothing of the person's behind.
    assert!(env.core.store.app_ids().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_qualifying_sample_gets_one_read_only_helper_hint() {
    let env = env_with_local(None).await;
    let mut settings = env.core.store.load_settings().unwrap();
    let mut assist = settings.assist_for(store::Provider::Local);
    assist.helper = Some(store::Provider::Codex);
    assist.helper_hints = 1;
    settings.assist.insert(store::Provider::Local, assist);
    env.core.store.save_settings(&settings).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let script = json!({"plan": {"steps": [{"tool": "propose_plan", "args": {
        "request": "Calculator", "entities": [], "manifest": {}, "summary": "A calculator"
    }}]}, "rounds": [
        {"steps": [{"write": {"path": "app.json", "content": "not json"}}]},
        {"steps": []}, {"steps": []},
        {"expect_message": "A hint from ChatGPT: word", "forbid_message": "sentinel",
         "expect_file": {"path": "app.json", "content": "not json"}, "steps": []}
    ]});
    let long_hint = format!("{} sentinel", ["word"; 120].join(" "));
    let helper = json!({"plan": {"expect_message": "Check `bundle` failed", "say": long_hint, "steps": [
        {"tool": "workspace_read", "args": {"path": "app.json"}},
        {"tool": "workspace_write", "args": {"path": "app.json", "content": "helper changed"}}
    ]}});
    std::fs::write(dir.path().join("calculator.json"), script.to_string()).unwrap();
    std::fs::write(dir.path().join("helper.json"), helper.to_string()).unwrap();
    let builder = SampleBuilder::new(env.core.clone(), Some(dir.path().to_path_buf()));
    let mut job = job(sample("calculator", Expected::Build));
    job.rounds = 3;
    let result = builder.build_one(&job).await;
    assert!(!result.passed, "{result:?}");
    assert!(result.detail.contains("checks still fail"), "{result:?}");
    assert!(
        result.detail.contains("bundle failed in 4 of 4 rounds"),
        "{result:?}"
    );
    assert_eq!(builder.hints_used(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_qualifying_search_loop_uses_a_correction_round_with_a_new_session() {
    let env = env_with_local(None).await;
    let dir = tempfile::tempdir().unwrap();
    let mut steps = vec![json!({"write": {"path": "app.json", "content": "not json"}})];
    steps.extend(
        (0..12).map(|_| json!({"tool": "workspace_search", "args": {"pattern": "missing"}})),
    );
    // The session's next round would pass; the reset starts a fresh session, which begins the
    // script again, so only a build that never resets reaches it.
    let passing: Value = serde_json::from_str(include_str!(
        "../../agents/scripts/calculator-one-round.json"
    ))
    .unwrap();
    let script = json!({
        "plan": {"steps": [{"tool": "propose_plan", "args": {
            "request": "Calculator", "entities": [], "manifest": {}, "summary": "A calculator"
        }}]},
        "rounds": [{"steps": steps}, passing["rounds"][0]]
    });
    std::fs::write(dir.path().join("calculator.json"), script.to_string()).unwrap();
    let builder = SampleBuilder::new(env.core.clone(), Some(dir.path().to_path_buf()));
    let mut job = job(sample("calculator", Expected::Build));
    job.rounds = 1;
    let result = builder.build_one(&job).await;
    assert!(!result.passed, "{result:?}");
    assert_eq!(
        result.rounds_used, 1,
        "a fresh session receives the correction: {result:?}"
    );
    assert!(result.detail.contains("checks still fail"), "{result:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_persons_app_does_not_change_a_samples_verdict() {
    let env = env_with_local(None).await;
    // A person's app whose id starts with the sample's: in the person's namespace the two
    // would share owned ids, but a sample builds in its own.
    env.core.store.create_app("calculator-notes").unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("calculator.json"),
        include_str!("../../agents/scripts/calculator-one-round.json"),
    )
    .unwrap();
    let builder = SampleBuilder::new(env.core.clone(), Some(dir.path().to_path_buf()));
    let result = builder
        .build_one(&job(sample("calculator", Expected::Build)))
        .await;
    assert!(result.passed, "{result:?}");
    assert_eq!(
        env.core.store.app_ids().unwrap(),
        vec!["calculator-notes".to_owned()]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sample_with_the_wrong_permissions_after_a_search_loop_corrects_in_a_new_session() {
    let env = env_with_local(None).await;
    let dir = tempfile::tempdir().unwrap();
    let passing: Value = serde_json::from_str(include_str!(
        "../../agents/scripts/calculator-one-round.json"
    ))
    .unwrap();
    // The first round writes a page that passes its checks without the store the sample asks
    // for, then loops until the repeated-tool limit stops the session.
    let mut steps = passing["rounds"][0]["steps"].as_array().unwrap().clone();
    steps.extend(
        (0..12).map(|_| json!({"tool": "workspace_search", "args": {"pattern": "missing"}})),
    );
    // The stopped session's next round would write the right permissions; a fresh session
    // begins the script again, so only a build that never resets reaches it.
    let mut fixed = passing["rounds"][0].clone();
    for step in fixed["steps"].as_array_mut().unwrap() {
        if step["write"]["path"] == "app.json" {
            let text = step["write"]["content"].as_str().unwrap();
            let mut app: Value = serde_json::from_str(text).unwrap();
            app["access"]["stores"] = json!([{"what": "results", "scope": "user"}]);
            step["write"]["content"] = json!(app.to_string());
        }
    }
    let script = json!({
        "plan": passing["plan"],
        "rounds": [{"steps": steps}, fixed]
    });
    std::fs::write(dir.path().join("calculator.json"), script.to_string()).unwrap();
    let builder = SampleBuilder::new(env.core.clone(), Some(dir.path().to_path_buf()));
    let mut sample = sample("calculator", Expected::Build);
    sample.access = json!({"stores": [{"what": "results", "scope": "user"}]});
    let mut job = job(sample);
    job.rounds = 1;
    let result = builder.build_one(&job).await;
    assert!(!result.passed, "{result:?}");
    assert_eq!(
        result.rounds_used, 1,
        "a fresh session receives the correction: {result:?}"
    );
    assert!(result.detail.contains("`stores` should be"), "{result:?}");
}
