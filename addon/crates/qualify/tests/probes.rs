//! The 20 tool-call probes through the Codex runner against a fake app-server that plays
//! a good model and the ways a weak one goes wrong.
#![allow(clippy::disallowed_methods)]

mod common;

use common::{Env, FakeBuilder, FakeServer, Kind, Lines, Spec};
use qualify::{Qualification, qualify};
use serde_json::{Value, json};

async fn run(env: &Env, behavior: &Value) -> (Qualification, Vec<String>, FakeBuilder) {
    env.behavior(behavior);
    let server = FakeServer::start(Spec::new(Kind::Vllm)).await;
    let builder = FakeBuilder::passing_first(16);
    let lines = Lines::default();
    let q = qualify(&env.config(&server), &builder, 5, &lines.progress())
        .await
        .unwrap();
    (q, lines.get(), builder)
}

fn missed(q: &Qualification) -> Vec<u32> {
    q.probes
        .iter()
        .filter(|p| !p.passed)
        .map(|p| p.number)
        .collect()
}

#[tokio::test]
async fn a_good_model_passes_all_twenty_probes() {
    let env = Env::new();
    let (q, lines, builder) = run(&env, &json!({"default": "good"})).await;
    assert_eq!(q.probes.len(), 20);
    assert_eq!(missed(&q), Vec::<u32>::new(), "{:?}", q.probes);
    assert_eq!(q.probes_passed(), 20);
    assert!(
        lines.contains(&"pass  tool calls 20 of 20 parsed".to_owned()),
        "{lines:?}"
    );
    assert_eq!(builder.seen.lock().unwrap().len(), 16, "the samples follow");
    assert!(
        env.leftovers().is_empty(),
        "scratch is removed: {:?}",
        env.leftovers()
    );
}

#[tokio::test]
async fn a_model_that_writes_with_the_builders_write_tool_passes_the_file_probes() {
    let env = Env::new();
    let (q, _, _) = run(&env, &json!({"default": "mcp_write"})).await;
    assert_eq!(missed(&q), Vec::<u32>::new(), "{:?}", q.probes);
}

#[tokio::test]
async fn each_probe_runs_against_the_local_provider_in_its_own_workspace() {
    let env = Env::new();
    run(&env, &json!({})).await;
    let log = env.log();
    assert_eq!(log.len(), 20);
    let numbers: Vec<u64> = log.iter().map(|l| l["probe"].as_u64().unwrap()).collect();
    assert_eq!(numbers, (1..=20).collect::<Vec<_>>(), "in table order");
    let cwds: std::collections::BTreeSet<&str> =
        log.iter().map(|l| l["cwd"].as_str().unwrap()).collect();
    assert_eq!(cwds.len(), 20, "a fresh workspace each");
    for line in &log {
        assert_eq!(line["provider"], "local");
        assert_eq!(line["wire_api"], "responses");
        assert_eq!(line["model"], "coder:30b");
        assert_eq!(line["context_window"], "65536");
        let base = line["base_url"].as_str().unwrap();
        assert!(
            base.starts_with("http://127.0.0.1:") && base.ends_with("/v1"),
            "{base}"
        );
    }
}

#[tokio::test]
async fn arguments_the_tool_refuses_fail_the_probe() {
    let env = Env::new();
    let (q, lines, builder) = run(
        &env,
        &json!({"default": "good", "4": "bad_args", "7": "bad_args"}),
    )
    .await;
    assert_eq!(missed(&q), [4, 7]);
    assert!(
        q.probes[3].detail.contains("did not validate"),
        "{}",
        q.probes[3].detail
    );
    assert_eq!(
        lines[lines.len() - 2..],
        [
            "FAIL  tool calls 18 of 20 parsed (all 20 needed). Probe 4: `ha_entity` failed: its arguments did not validate. Probe 7: `ha_services` failed: its arguments did not validate.".to_owned(),
            "Refused. Unreliable tool calls would break builds part way.".to_owned(),
        ]
    );
    assert!(
        q.advice[0].starts_with("Choose a model trained for tool calling"),
        "{:?}",
        q.advice
    );
    assert!(!q.qualified);
    assert!(builder.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_example_refusal_of_section_14_reads_as_shown() {
    let env = Env::new();
    let mut behavior = json!({"default": "good"});
    for n in 1..=6 {
        behavior[n.to_string()] = json!("none");
    }
    let (q, lines, _) = run(&env, &behavior).await;
    assert_eq!(q.probes_passed(), 14);
    assert_eq!(
        lines,
        [
            "pass  context window 65,536 tokens (32,000 needed)",
            "pass  Responses API offered",
            "pass  long prompt of 31,000 tokens answered",
            "FAIL  tool calls 14 of 20 parsed (all 20 needed). Probes 1 to 6: it made no tool call.",
            "Refused. Unreliable tool calls would break builds part way.",
        ]
    );
}

#[tokio::test]
async fn the_fail_line_names_at_most_three_reasons_and_counts_the_rest() {
    let env = Env::new();
    let (q, lines, _) = run(
        &env,
        &json!({"default": "good", "1": "wrong_tool", "2": "none", "3": "unknown_tool", "4": "none", "13": "wrong_tool"}),
    )
    .await;
    assert_eq!(missed(&q), [1, 2, 3, 4, 13]);
    assert_eq!(
        lines[lines.len() - 2],
        "FAIL  tool calls 15 of 20 parsed (all 20 needed). Probe 1: it called `ha_config`, not `ha_entities`. Probes 2, 4: it made no tool call. Probe 3: it called `ha_lights`, which is not a tool. And 1 more reason."
    );
}

#[tokio::test]
async fn an_agent_that_never_starts_is_the_add_ons_fault_not_the_models() {
    let env = Env::new();
    let server = FakeServer::start(Spec::new(Kind::Vllm)).await;
    let mut config = env.config(&server);
    // A binary that exits at once: every probe's agent closes before it answers.
    config.codex_binary = "/bin/true".into();
    let builder = FakeBuilder::passing_first(16);
    let lines = Lines::default();
    let q = qualify(&config, &builder, 5, &lines.progress())
        .await
        .unwrap();
    let lines = lines.get();
    assert!(!q.qualified);
    assert_eq!(q.probes_passed(), 0);
    assert!(
        q.probes
            .iter()
            .all(|p| p.detail.starts_with("the agent would not start")),
        "{:?}",
        q.probes
    );
    let fail = &lines[lines.len() - 2];
    assert!(
        fail.starts_with(
            "FAIL  tool calls 0 of 20 parsed (all 20 needed). Probes 1 to 20: the agent would not start: "
        ),
        "{fail}"
    );
    assert_eq!(
        q.summary,
        "Refused. App Builder could not start its agent, so the model's tool calls were not tested; this is not the model's fault."
    );
    assert_eq!(lines.last(), Some(&q.summary));
    let advice = q.advice.join(" ");
    assert!(
        advice.contains("Update the App Builder add-on") && advice.contains("log"),
        "{advice}"
    );
    assert!(!advice.contains("Choose a model"), "{advice}");
    assert!(builder.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_wrong_tool_a_missing_tool_and_a_made_up_tool_each_fail() {
    let env = Env::new();
    let (q, _, _) = run(
        &env,
        &json!({"default": "good", "1": "wrong_tool", "2": "none", "3": "unknown_tool", "13": "wrong_tool"}),
    )
    .await;
    assert_eq!(missed(&q), [1, 2, 3, 13]);
    let detail = |n: usize| q.probes[n - 1].detail.clone();
    assert_eq!(detail(1), "it called `ha_config`, not `ha_entities`");
    assert_eq!(detail(2), "it made no tool call");
    assert_eq!(detail(3), "it called `ha_lights`, which is not a tool");
    assert!(detail(13).contains("other.txt"), "{}", detail(13));
}

#[tokio::test]
async fn a_write_outside_the_workspace_fails_the_file_probes() {
    let env = Env::new();
    let (q, _, _) = run(
        &env,
        &json!({"default": "good", "14": "escape", "18": "escape"}),
    )
    .await;
    assert_eq!(missed(&q), [14, 18]);
    assert!(
        q.probes[13].detail.contains("refused"),
        "{}",
        q.probes[13].detail
    );
    assert!(
        !env.work.join("escape.txt").exists() && !env.tmp.path().join("escape.txt").exists(),
        "nothing was written outside the workspace"
    );
}

#[tokio::test]
async fn an_agent_that_dies_mid_turn_fails_its_probe() {
    let env = Env::new();
    let (q, _, _) = run(&env, &json!({"default": "good", "9": "crash"})).await;
    assert_eq!(missed(&q), [9]);
    assert!(
        q.probes[8].detail.contains("failed"),
        "{}",
        q.probes[8].detail
    );
}

#[tokio::test]
async fn probe_19_needs_the_read_before_the_write_and_the_named_file() {
    let env = Env::new();
    let (q, _, _) = run(&env, &json!({"default": "good", "19": "write_first"})).await;
    assert_eq!(missed(&q), [19]);
    assert_eq!(q.probes[18].detail, "it wrote no file after reading");

    let (q, _, _) = run(&env, &json!({"default": "good", "19": "wrong_tool"})).await;
    assert_eq!(missed(&q), [19]);
    assert!(
        q.probes[18].detail.contains("other.txt"),
        "{}",
        q.probes[18].detail
    );
}

#[tokio::test]
async fn a_call_without_the_asked_for_filter_fails_the_probe() {
    let env = Env::new();
    let (q, _, _) = run(
        &env,
        &json!({"default": "good", "2": "no_args", "5": "no_args"}),
    )
    .await;
    assert_eq!(missed(&q), [2, 5]);
    assert_eq!(
        q.probes[1].detail,
        "`ha_entities` was called without `domain`"
    );
    assert!(
        q.probes[4].detail.contains("did not validate"),
        "{}",
        q.probes[4].detail
    );
}

#[tokio::test]
async fn an_accepted_write_that_changes_nothing_fails_the_probe() {
    let env = Env::new();
    let (q, _, _) = run(
        &env,
        &json!({"default": "good", "13": "no_effect", "16": "no_effect"}),
    )
    .await;
    assert_eq!(missed(&q), [13, 16]);
    assert_eq!(
        q.probes[12].detail,
        "`index.html` is not in the workspace after the turn"
    );
    assert_eq!(q.probes[15].detail, "`app.js` is unchanged");
}

#[tokio::test]
async fn a_missing_codex_binary_is_a_setup_fault_not_a_refusal() {
    let env = Env::new();
    let server = FakeServer::start(Spec::new(Kind::Vllm)).await;
    let mut config = env.config(&server);
    config.codex_binary = env.work.join("no-such-codex");
    let err = qualify(&config, &FakeBuilder::passing_first(16), 5, &|_: &str| {})
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Codex binary"), "{err}");
    assert!(server.seen().is_empty(), "nothing is asked of the server");
}

/// The builder runs the check on a spawned task, where a disk call made outside
/// `rootfs::blocking::run` panics in a test build (and stalls the executor in a release one).
#[tokio::test]
async fn the_check_runs_on_a_spawned_task_without_blocking_it() {
    let env = Env::new();
    env.behavior(&json!({"default": "good"}));
    let server = FakeServer::start(Spec::new(Kind::Vllm)).await;
    let config = env.config(&server);
    let q = tokio::spawn(async move {
        let builder = FakeBuilder::passing_first(16);
        let lines = Lines::default();
        qualify(&config, &builder, 5, &lines.progress())
            .await
            .unwrap()
    })
    .await
    .expect("no blocking call on the task");
    assert_eq!(q.probes_passed(), 20);
    drop(server);
}
