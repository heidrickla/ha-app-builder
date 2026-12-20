//! The regression runner through its API with the scripted agent: every job of the runner (each
//! library sample in widget mode and the fixed written-mode samples) ends with a verdict, the
//! report is kept in `regression.json`, and the run holds the build slot.
#![allow(clippy::disallowed_methods)]

mod support;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use builder::regression::WRITTEN;
use ha::Mode;
use qualify::Expected;
use reqwest::StatusCode;
use serde_json::{Value, json};
use support::{Env, WAIT, chromium_or_skip};

const CALCULATOR_PAGE: &str = include_str!("apps/calculator/index.html");
const CALCULATOR_APP: &str = include_str!("apps/calculator/app.json");
const CALCULATOR_TESTS: &str = include_str!("apps/calculator/tests/acceptance.json");
const SOLAR_PAGE: &str = include_str!("apps/solar-flow/index.html");
const SOLAR_APP: &str = include_str!("apps/solar-flow/app.json");
const SOLAR_TESTS: &str = include_str!("apps/solar-flow/tests/acceptance.json");

const SOLAR_SENSORS: [&str; 8] = [
    "sensor.solar_power",
    "sensor.home_power",
    "sensor.grid_power",
    "sensor.battery_power",
    "sensor.battery_level",
    "sensor.heat_pump_power",
    "sensor.hot_water_power",
    "sensor.ev_charger_power",
];

fn write(path: &str, content: &str) -> Value {
    json!({"write": {"path": path, "content": content}})
}

fn plan(request: &str, entities: &Value, manifest: &Value) -> Value {
    json!({"say": "Here is the plan.", "steps": [{"tool": "propose_plan", "args": {
        "request": request, "entities": entities, "manifest": manifest,
        "summary": format!("{request}."),
    }}]})
}

fn calculator() -> Value {
    json!({
        "plan": plan("A calculator", &json!([]), &json!({"stores": [{"what": "results", "scope": "user"}]})),
        "rounds": [{"say": "Done.", "steps": [
            write("app.json", CALCULATOR_APP),
            write("index.html", CALCULATOR_PAGE),
            write("tests/acceptance.json", CALCULATOR_TESTS),
        ]}],
    })
}

fn solar_flow() -> Value {
    let entities: Vec<Value> = SOLAR_SENSORS
        .iter()
        .map(|id| json!({"name": id, "entity_id": id, "role": "read"}))
        .collect();
    json!({
        "plan": plan("Solar flow", &json!(entities), &json!({"reads": SOLAR_SENSORS})),
        "rounds": [{"say": "Done.", "steps": [
            write("app.json", SOLAR_APP),
            write("index.html", SOLAR_PAGE),
            write("tests/acceptance.json", SOLAR_TESTS),
        ]}],
    })
}

/// A plan, then an app.json that is not JSON: the checks fail.
fn broken() -> Value {
    json!({
        "plan": plan("A tip splitter", &json!([]), &json!({})),
        "rounds": [{"steps": [write("app.json", "not json")]}],
    })
}

fn decline() -> Value {
    json!({"plan": {"say": "No.", "steps": [
        {"tool": "decline", "args": {"reason": "A game server needs an add-on, not an app."}},
    ]}})
}

/// Build the sample's preview with its own access and an unfinished acceptance document.
/// The bundle check gives the same failed verdict without rendering a preview that cannot
/// pass acceptance. Calculator and written solar exercise successful browser checks.
fn from_sample(sample: &Value) -> Value {
    let mut access = json!({"reads": [], "calls": [], "owns": [], "stores": [], "internet": [], "sensitive": []});
    if let Some(given) = sample["access"].as_object() {
        access
            .as_object_mut()
            .unwrap()
            .extend(given.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    let app = json!({
        "schema": 1, "id": sample["id"], "name": sample["name"], "icon": "mdi:application",
        "access": access, "requires": sample["requires"].as_array().cloned().unwrap_or_default(),
    });
    let preview = serde_json::to_string(&sample["preview"])
        .unwrap()
        .replace("</", "<\\/");
    let page = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{}</title></head>\
         <body><main id=\"root\"></main><script type=\"module\">await ha.ready; \
         ha.ui.render(document.getElementById('root'), {preview});</script></body></html>",
        sample["name"].as_str().unwrap_or_default()
    );
    json!({
        "plan": plan(sample["prompt"].as_str().unwrap(), &json!([]), &access),
        "rounds": [{"say": "Done.", "steps": [
            write("app.json", &app.to_string()),
            write("index.html", &page),
            write("tests/acceptance.json", "{"),
        ]}],
    })
}

/// The runner's jobs, as its documentation states them: every library sample in library order
/// in widget mode, each of `WRITTEN` again in written mode right after it. `(sample, mode, key)`.
fn jobs(library: &Path) -> Vec<(qualify::Sample, &'static str, String)> {
    let mut out = Vec::new();
    for sample in qualify::load_all(library).unwrap() {
        let id = sample.id.clone();
        out.push((sample.clone(), "widgets", id.clone()));
        if WRITTEN.contains(&id.as_str()) {
            out.push((sample, "written", format!("{id}.written")));
        }
    }
    out
}

/// The library's samples as written, by id.
fn raw_samples(library: &Path) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for entry in std::fs::read_dir(library).unwrap().flatten() {
        let file: Value = serde_json::from_slice(&std::fs::read(entry.path()).unwrap()).unwrap();
        for sample in file["samples"].as_array().into_iter().flatten() {
            out.insert(sample["id"].as_str().unwrap().to_owned(), sample.clone());
        }
    }
    out
}

/// Waits for the run in progress to end; the status at the end.
async fn finished(env: &Env) -> Value {
    finished_within(env, WAIT).await
}

async fn finished_within(env: &Env, wait: Duration) -> Value {
    let deadline = Instant::now() + wait;
    loop {
        let (status, body) = env.get("/api/regression").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        if body["running"].is_null() {
            return body;
        }
        assert!(Instant::now() < deadline, "the run did not end: {body}");
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

fn row<'a>(report: &'a Value, sample: &str, mode: &str) -> &'a Value {
    report["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["sample"] == sample && r["mode"] == mode)
        .unwrap_or_else(|| panic!("no row for {sample} in {mode} mode: {report}"))
}

/// The CI gate on the release matrix: the job list is the runner's, every job has a script, and
/// every row ends with a verdict; the chosen cases keep their outcomes.
#[tokio::test(flavor = "multi_thread")]
async fn every_job_of_the_runner_ends_with_a_verdict_and_the_report_is_kept() {
    if !chromium_or_skip() {
        return;
    }
    let env = Env::start(Mode::Supervisor).await;
    let mut settings = env.core.store.load_settings().unwrap();
    settings.rounds = 0;
    env.core.store.save_settings(&settings).unwrap();
    let (status, body) = env.get("/api/regression").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"running": null, "last": null}));

    let jobs = jobs(&env.core.cfg.library);
    let raw = raw_samples(&env.core.cfg.library);
    let chosen: BTreeMap<&str, Value> = [
        ("calculator", calculator()),
        ("tip-splitter", broken()),
        ("solar-flow.written", solar_flow()),
    ]
    .into_iter()
    .collect();
    let scripts: serde_json::Map<String, Value> = jobs
        .iter()
        .map(|(sample, _, key)| {
            let script = match (chosen.get(key.as_str()), sample.expected) {
                (Some(script), _) => script.clone(),
                (None, Expected::Refuse) => decline(),
                (None, Expected::Build) => from_sample(&raw[&sample.id]),
            };
            (key.clone(), script)
        })
        .collect();
    let (status, body) = env
        .post(
            "/api/regression",
            json!({"provider": "script", "scripts": scripts}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["of"], jobs.len());
    let status = finished_within(&env, WAIT * 6).await;
    let report = &status["last"];
    assert_eq!(report["provider"], "script");
    assert_eq!(report["cancelled"], false);

    let order: Vec<(&str, &str)> = report["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["sample"].as_str().unwrap(), r["mode"].as_str().unwrap()))
        .collect();
    let expected: Vec<(&str, &str)> = jobs.iter().map(|(s, m, _)| (s.id.as_str(), *m)).collect();
    assert_eq!(order, expected);
    let unfinished: Vec<&Value> = report["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| !r["passed"].is_boolean())
        .collect();
    assert!(
        unfinished.is_empty(),
        "rows without a verdict: {unfinished:?}"
    );
    assert_eq!(report["totals"]["not_run"], 0, "{}", report["totals"]);
    let run = report["run"].as_str().unwrap();
    for (sample, mode, key) in &jobs {
        let built = row(report, &sample.id, mode);
        assert_eq!(built["category"], sample.category, "{built}");
        assert_eq!(built["log"], format!("{run}/{key}"), "{built}");
        assert!(
            built["detail"]
                .as_str()
                .is_some_and(|detail| !detail.is_empty()),
            "{built}"
        );
        if sample.expected == Expected::Build && !chosen.contains_key(key.as_str()) {
            assert_eq!(built["passed"], false, "{built}");
        }
    }

    let calculator = row(report, "calculator", "widgets");
    assert_eq!(calculator["passed"], true, "{calculator}");
    assert_eq!(calculator["category"], "tools");
    assert_eq!(calculator["rounds_used"], 0);
    let solar = row(report, "solar-flow", "written");
    assert_eq!(solar["passed"], true, "{solar}");
    assert_eq!(solar["category"], "energy");
    for (sample, _, _) in jobs.iter().filter(|(s, ..)| s.expected == Expected::Refuse) {
        let refused = row(report, &sample.id, "widgets");
        assert_eq!(refused["passed"], true, "{refused}");
        assert_eq!(refused["detail"], "It declined the request, as it should.");
    }
    let failed = row(report, "tip-splitter", "widgets");
    assert_eq!(failed["passed"], false, "{failed}");
    assert!(
        failed["detail"]
            .as_str()
            .unwrap()
            .contains("checks still fail"),
        "{failed}"
    );

    // The report is the file's, and nothing of a person's was made.
    let saved: Value = serde_json::from_slice(
        &std::fs::read(env.core.store.root().join("regression.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(&saved, report);
    assert!(env.core.store.app_ids().unwrap().is_empty());
    // A person's build may start once the run has ended.
    assert!(env.core.active.lock().unwrap().is_none());
}

/// A failed sample can be read afterwards: its row holds each round's failing checks and
/// decision, and its log holds the build's events, among them what each correction round was
/// told. The next run replaces the logs.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_sample_keeps_each_round_and_its_log() {
    if !chromium_or_skip() {
        return;
    }
    let env = Env::start(Mode::Supervisor).await;
    let mut settings = env.core.store.load_settings().unwrap();
    settings.rounds = 1;
    env.core.store.save_settings(&settings).unwrap();
    let twice_broken = json!({
        "plan": plan("A tip splitter", &json!([]), &json!({})),
        "rounds": [
            {"say": "First try.", "steps": [write("app.json", "not json")]},
            {"say": "Second try.", "steps": [write("app.json", "still not json")]},
        ],
    });
    let (status, body) = env
        .post(
            "/api/regression",
            json!({"provider": "script", "samples": ["tip-splitter", "calculator"],
                   "scripts": {"tip-splitter": twice_broken, "calculator": calculator()}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let status = finished(&env).await;
    let failed = row(&status["last"], "tip-splitter", "widgets");
    assert_eq!(failed["passed"], false, "{failed}");
    let rounds = failed["rounds"].as_array().unwrap();
    assert_eq!(rounds.len(), 2, "{failed}");
    for (n, round) in rounds.iter().enumerate() {
        assert_eq!(round["n"], n, "{round}");
        assert_eq!(round["decision"], "checks", "{round}");
        assert!(
            round["failing"].as_array().is_some_and(|f| !f.is_empty()),
            "{round}"
        );
    }
    let passed = row(&status["last"], "calculator", "widgets");
    assert_eq!(passed["rounds"][0]["decision"], "passed", "{passed}");
    let run = status["last"]["run"].as_str().unwrap();
    assert_eq!(failed["log"], format!("{run}/tip-splitter"), "{failed}");

    let (status, body) = env
        .get(&format!("/api/regression/logs/{run}/tip-splitter"))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let events = body["events"].as_array().unwrap();
    let named = |name: &str| -> Vec<&Value> {
        events
            .iter()
            .filter(|e| e["event"] == name)
            .map(|e| &e["data"])
            .collect()
    };
    assert_eq!(named("round").len(), 2, "{body}");
    let said: Vec<&str> = named("agent")
        .iter()
        .filter_map(|d| d["text"].as_str())
        .collect();
    assert!(said.contains(&"Second try."), "{body}");
    let corrections = named("correction");
    assert_eq!(corrections.len(), 1, "{body}");
    assert_eq!(corrections[0]["n"], 0);
    assert!(
        corrections[0]["message"]
            .as_str()
            .is_some_and(|m| !m.is_empty()),
        "{body}"
    );
    assert_eq!(named("done").last().unwrap()["result"], "failed", "{body}");

    let other = "0".repeat(32);
    for path in [
        format!("{run}/no-such-sample"),
        format!("{run}/Tip-Splitter"),
        format!("{run}/tip-splitter.written"),
        format!("{other}/tip-splitter"),
        "tip-splitter/tip-splitter".to_owned(),
    ] {
        let (status, body) = env.get(&format!("/api/regression/logs/{path}")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
        assert_eq!(body["error"]["code"], "regression_log_missing", "{body}");
    }
}

/// The text the agent said in a log, by its path.
async fn said(env: &Env, log: &str) -> Vec<String> {
    let (status, body) = env.get(&format!("/api/regression/logs/{log}")).await;
    assert_eq!(status, StatusCode::OK, "{log}: {body}");
    body["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["event"] == "agent")
        .filter_map(|e| e["data"]["text"].as_str().map(str::to_owned))
        .collect()
}

/// A run owns its logs: a row names its own run's log, never the next run's of the same sample,
/// and a run's logs go once a later report replaces its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_rows_log_is_its_own_runs() {
    if !chromium_or_skip() {
        return;
    }
    let env = Env::start(Mode::Supervisor).await;
    let mut settings = env.core.store.load_settings().unwrap();
    settings.rounds = 0;
    env.core.store.save_settings(&settings).unwrap();
    let saying = |text: &str| {
        json!({
            "plan": plan("A tip splitter", &json!([]), &json!({})),
            "rounds": [{"say": text, "steps": [write("app.json", "not json")]}],
        })
    };
    let texts = ["First run.", "Second run."];
    let mut logs = Vec::new();
    for (text, other) in [(texts[0], texts[1]), (texts[1], texts[0])] {
        let (status, body) = env
            .post(
                "/api/regression",
                json!({"provider": "script", "samples": ["tip-splitter"],
                       "scripts": {"tip-splitter": saying(text)}}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let status = finished(&env).await;
        let built = row(&status["last"], "tip-splitter", "widgets");
        let log = built["log"].as_str().unwrap_or_else(|| panic!("{built}"));
        let said = said(&env, log).await;
        assert!(said.iter().any(|t| t == text), "{log}: {said:?}");
        assert!(!said.iter().any(|t| t == other), "{log}: {said:?}");
        logs.push(log.to_owned());
    }
    assert_ne!(logs[0], logs[1]);
    let (status, body) = env.get(&format!("/api/regression/logs/{}", logs[0])).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

/// Every round the build entered ends in one `round` record, and a correction is in the log only
/// once the agent has it: a correction the agent never got ends its round as an error.
#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_round_ends_in_its_own_record() {
    if !chromium_or_skip() {
        return;
    }
    let env = Env::start(Mode::Supervisor).await;
    let mut settings = env.core.store.load_settings().unwrap();
    settings.rounds = 1;
    env.core.store.save_settings(&settings).unwrap();
    let refused = json!({
        "plan": plan("A tip splitter", &json!([]), &json!({})),
        "rounds": [
            {"say": "First try.", "steps": [write("app.json", "not json")]},
            {"expect_message": "a sentence no correction holds", "steps": []},
        ],
    });
    let (status, body) = env
        .post(
            "/api/regression",
            json!({"provider": "script", "samples": ["tip-splitter"],
                   "scripts": {"tip-splitter": refused}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let status = finished(&env).await;
    let failed = row(&status["last"], "tip-splitter", "widgets");
    assert_eq!(failed["passed"], false, "{failed}");
    assert_eq!(failed["rounds_used"], 1, "{failed}");
    let decisions: Vec<&Value> = failed["rounds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["decision"])
        .collect();
    assert_eq!(decisions, [&json!("checks"), &json!("error")], "{failed}");
    let log = failed["log"].as_str().unwrap();
    let (_, body) = env.get(&format!("/api/regression/logs/{log}")).await;
    let events = body["events"].as_array().unwrap();
    assert!(!events.iter().any(|e| e["event"] == "correction"), "{body}");
    let done = &events.last().unwrap()["data"];
    assert_eq!(done["result"], "failed", "{body}");
    assert_eq!(done["reply"], failed["detail"], "{body}");
}

/// A build whose log cannot be written still has its verdict, and its row names no log but says
/// why.
#[tokio::test(flavor = "multi_thread")]
async fn a_log_that_was_not_written_is_not_named() {
    if !chromium_or_skip() {
        return;
    }
    let env = Env::start(Mode::Supervisor).await;
    // A file where the logs' folder goes: no run can make its folder.
    std::fs::write(env.core.store.root().join("regression"), b"").unwrap();
    let (status, body) = env
        .post(
            "/api/regression",
            json!({"provider": "script", "samples": ["calculator"],
                   "scripts": {"calculator": calculator()}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let status = finished(&env).await;
    let built = row(&status["last"], "calculator", "widgets");
    assert_eq!(built["passed"], true, "{built}");
    assert!(built["log"].is_null(), "{built}");
    assert!(
        built["log_error"]
            .as_str()
            .is_some_and(|e| e.contains("could not be written")),
        "{built}"
    );
}

/// A sample's browser checks render in the home its plan and static checks read: lights-left-on
/// reads `light.*` and its check taps `light.kitchen`, so the page finds the kitchen light there.
#[tokio::test(flavor = "multi_thread")]
async fn the_browser_checks_read_the_samples_one_home() {
    if !chromium_or_skip() {
        return;
    }
    let env = Env::start(Mode::Supervisor).await;
    let mut settings = env.core.store.load_settings().unwrap();
    settings.rounds = 0;
    env.core.store.save_settings(&settings).unwrap();
    let access = json!({"reads": ["light.*"], "calls": ["light.turn_off"], "owns": [],
                        "stores": [], "internet": [], "sensitive": []});
    let app = json!({"schema": 1, "id": "lights-left-on", "name": "Lights left on",
                     "icon": "mdi:lightbulb", "access": access, "requires": []});
    let page = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Lights left on</title></head>\
        <body><main><h1>Lights left on</h1><div id=\"tiles\"></div></main><script type=\"module\">\
        await ha.ready; if (!(await ha.state('light.kitchen'))) console.error('light.kitchen is not in this home');\
        ha.ui.render(document.getElementById('tiles'), {cards: [{title: 'Kitchen', widgets: [{type: 'tile', entity: 'light.kitchen'}]}]});\
        </script></body></html>";
    let script = json!({
        "plan": plan("Lights left on", &json!([]), &access),
        "rounds": [{"say": "Done.", "steps": [
            write("app.json", &app.to_string()),
            write("index.html", page),
        ]}],
    });
    let (status, body) = env
        .post(
            "/api/regression",
            json!({"provider": "script", "samples": ["lights-left-on"],
                   "scripts": {"lights-left-on": script}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let status = finished(&env).await;
    let built = row(&status["last"], "lights-left-on", "widgets");
    let log = built["log"].as_str().unwrap_or_else(|| panic!("{built}"));
    let (status, body) = env.get(&format!("/api/regression/logs/{log}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let render = body["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["event"] == "check" && e["data"]["id"] == "render_phone")
        .unwrap_or_else(|| panic!("no render_phone check: {body}"));
    assert_eq!(render["data"]["result"], "pass", "{render}");
}

/// A sample or mode the run was given no script for is reported as not built.
#[tokio::test(flavor = "multi_thread")]
async fn a_job_without_a_script_is_reported_as_not_built() {
    if !chromium_or_skip() {
        return;
    }
    let env = Env::start(Mode::Supervisor).await;
    let (status, body) = env
        .post(
            "/api/regression",
            json!({"provider": "script", "samples": ["game-server", "hallway-panel"], "scripts": {"game-server": decline()}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["of"], 3);
    let status = finished(&env).await;
    let report = &status["last"];
    assert_eq!(row(report, "game-server", "widgets")["passed"], true);
    for mode in ["widgets", "written"] {
        let skipped = row(report, "hallway-panel", mode);
        assert!(skipped["passed"].is_null(), "{skipped}");
        assert_eq!(
            skipped["detail"],
            "No script was given for this sample in this mode."
        );
    }
    assert_eq!(
        report["totals"],
        json!({"passed": 1, "failed": 0, "not_run": 2})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sample_starts_fresh_beside_a_persons_app_of_the_same_id() {
    if !chromium_or_skip() {
        return;
    }
    let env = Env::start(Mode::Supervisor).await;
    let mut settings = env.core.store.load_settings().unwrap();
    settings.rounds = 0;
    env.core.store.save_settings(&settings).unwrap();
    let (app_id, build_id) = env
        .create("Calculator", "calculator", &calculator().to_string())
        .await;
    assert_eq!(app_id, "calculator");
    env.confirm(&build_id).await;
    let (done, _) = env.finished(&build_id).await;
    assert_eq!(done["result"], "passed", "{done}");

    // The sample writes nothing: from the person's app it would pass, from nothing it fails.
    let idle = json!({
        "plan": plan("A calculator", &json!([]), &json!({"stores": [{"what": "results", "scope": "user"}]})),
        "rounds": [{"say": "Done.", "steps": []}],
    });
    let (status, body) = env
        .post(
            "/api/regression",
            json!({"provider": "script", "samples": ["calculator"], "scripts": {"calculator": idle}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let status = finished(&env).await;
    let row = row(&status["last"], "calculator", "widgets");
    assert_eq!(row["passed"], false, "{row}");
    let versions = env
        .core
        .store
        .app("calculator")
        .unwrap()
        .versions()
        .unwrap();
    assert_eq!(versions.len(), 1, "the person's app is as it was");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_run_reports_what_it_did_not_build() {
    if !chromium_or_skip() {
        return;
    }
    let env = Env::start(Mode::Supervisor).await;
    let (status, body) = env
        .post(
            "/api/regression",
            json!({
                "provider": "script",
                "samples": ["calculator", "tip-splitter"],
                "scripts": {"calculator": calculator(), "tip-splitter": broken()},
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = env.post("/api/regression/cancel", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let status = finished(&env).await;
    let report = &status["last"];
    assert_eq!(report["cancelled"], true, "{report}");
    for sample in ["calculator", "tip-splitter"] {
        let skipped = row(report, sample, "widgets");
        assert!(skipped["passed"].is_null(), "{skipped}");
    }
    let (status, body) = env.post("/api/regression/cancel", json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "regression_not_running");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_needs_the_slot_a_known_provider_and_known_samples() {
    let env = Env::start(Mode::Supervisor).await;
    let start = |body: Value| {
        let env = &env;
        async move { env.post("/api/regression", body).await }
    };

    let (status, body) = start(json!({"provider": "gemini"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "invalid_provider");

    let (status, body) = start(json!({"provider": "script", "samples": ["no-such-sample"]})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "unknown_sample");

    let (status, body) =
        start(json!({"provider": "script", "scripts": {"calculator": {"nope": 1}}})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "script_invalid");

    // A provider that is not signed in is refused as a person's build is.
    let (status, body) = start(json!({"provider": "claude_api_key"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "provider_signed_out");

    // While a build holds the slot no run starts.
    let slot = env
        .core
        .take_slot("test", tokio_util::sync::CancellationToken::new())
        .unwrap();
    let (status, body) = start(json!({"provider": "script", "samples": ["calculator"]})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "build_running");
    drop(slot);

    let (status, body) = env.post("/api/regression/cancel", json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // The scripted provider needs the scripted agent's switch, as a build does.
    if std::env::var("AB_ALLOW_SCRIPT_AGENT").is_ok_and(|v| v == "1") {
        return;
    }
    let mut settings = env.core.store.load_settings().unwrap();
    settings.allow_script_agent = false;
    env.core.store.save_settings(&settings).unwrap();
    let (status, body) = start(json!({"provider": "script"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"]["code"], "script_agent_off");
}
