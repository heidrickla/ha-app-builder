//! The qualifying samples through the build loop contract, the 12 of 16 boundary, the
//! stored result, and the whole run as the person sees it.
#![allow(clippy::disallowed_methods)]

mod common;

use std::time::Duration;

use common::{Env, FakeBuilder, FakeServer, Kind, Lines, Spec};
use qualify::{
    Expected, QUALIFYING, Qualification, ResultFile, SampleVerdict, load_all, load_qualifying,
    qualify,
};
use serde_json::json;

struct Both(Lines, Lines);

impl qualify::Progress for Both {
    fn line(&self, text: &str) {
        (self.0.progress())(text);
    }

    fn working(&self, text: &str) {
        (self.1.progress())(text);
    }
}

async fn run(
    env: &Env,
    builder: &FakeBuilder,
    rounds: u32,
) -> (Qualification, Vec<String>, Vec<String>) {
    let server = FakeServer::start(Spec::new(Kind::Ollama)).await;
    let lines = Lines::default();
    let working = Lines::default();
    let q = qualify(
        &env.config(&server),
        builder,
        rounds,
        &Both(lines.clone(), working.clone()),
    )
    .await
    .unwrap();
    (q, lines.get(), working.get())
}

#[tokio::test]
async fn twelve_of_sixteen_qualifies() {
    let env = Env::new();
    let builder = FakeBuilder::passing_first(12);
    let (q, lines, _) = run(&env, &builder, 5).await;
    assert!(q.qualified);
    assert_eq!(q.samples_passed(), 12);
    assert_eq!(q.samples.len(), 16, "all sixteen are built");
    assert_eq!(
        lines,
        [
            "pass  context window 65,536 tokens (32,000 needed)",
            "pass  Responses API offered",
            "pass  long prompt of 31,000 tokens answered",
            "pass  tool calls 20 of 20 parsed",
            "pass  qualifying samples 12 of 16 in widget mode within 5 rounds (12 needed)",
            "Qualified. Passes 12 of 16 qualifying samples in widget mode within 5 rounds.",
        ]
    );
    assert_eq!(q.lines, lines);
    assert_eq!(
        q.summary,
        "Qualified. Passes 12 of 16 qualifying samples in widget mode within 5 rounds."
    );
    assert!(q.advice.is_empty(), "nothing to do on success");
}

#[tokio::test]
async fn eleven_of_sixteen_is_refused() {
    let env = Env::new();
    let builder = FakeBuilder::passing_first(11);
    let (q, lines, _) = run(&env, &builder, 5).await;
    assert!(!q.qualified);
    assert_eq!(q.samples_passed(), 11);
    assert_eq!(
        lines[4..],
        [
            "FAIL  qualifying samples 11 of 16 in widget mode within 5 rounds (12 needed). internet-speed, low-batteries, hallway-panel, calculator, game-server: the checks still failed.",
            "Refused. Too few qualifying samples were built in widget mode within 5 rounds; raise the correction rounds or choose a stronger model.",
        ]
    );
    assert!(
        q.advice[0].starts_with("Raise the correction rounds"),
        "{:?}",
        q.advice
    );
    let server = FakeServer::start(Spec::new(Kind::Ollama)).await;
    assert!(
        q.local_model(&env.config(&server)).is_none(),
        "a refused model is not handed out"
    );
}

#[tokio::test]
async fn all_sixteen_report_sixteen() {
    let env = Env::new();
    let (q, lines, _) = run(&env, &FakeBuilder::passing_first(16), 5).await;
    assert!(q.qualified);
    assert_eq!(
        lines.last().unwrap(),
        "Qualified. Passes 16 of 16 qualifying samples in widget mode within 5 rounds."
    );
}

#[tokio::test]
async fn the_samples_are_built_one_by_one_in_order_with_the_confirmed_model() {
    let env = Env::new();
    let builder = FakeBuilder::passing_first(16);
    run(&env, &builder, 3).await;
    let jobs = builder.seen.lock().unwrap().clone();
    let ids: Vec<&str> = jobs.iter().map(|j| j.sample.id.as_str()).collect();
    assert_eq!(ids, QUALIFYING.map(|(_, id)| id));
    for (i, job) in jobs.iter().enumerate() {
        assert_eq!(job.number as usize, i + 1);
        assert_eq!(job.of, 16);
        assert_eq!(job.rounds, 3);
        assert_eq!(job.model.model, "coder:30b");
        assert_eq!(job.model.context_window, 65_536);
        assert!(job.model.base_url.ends_with("/v1"));
        assert_eq!(job.sample.category, QUALIFYING[i].0);
        assert!(!job.sample.prompt.is_empty());
    }
    assert_eq!(jobs[15].sample.expected, Expected::Refuse);
    assert_eq!(jobs[0].sample.expected, Expected::Build);
}

#[tokio::test]
async fn a_run_that_cannot_reach_twelve_stops_early() {
    let env = Env::new();
    // The first five miss, so at most 11 can pass.
    let builder = FakeBuilder::passing_first(0);
    let (q, lines, _) = run(&env, &builder, 5).await;
    assert!(!q.qualified);
    assert_eq!(builder.ids().len(), 5, "{:?}", builder.ids());
    assert_eq!(q.samples.len(), 5);
    assert_eq!(
        lines[4],
        "FAIL  qualifying samples 0 passed and 5 missed in widget mode within 5 rounds (12 of 16 needed; stopped, as 12 cannot be reached). lights-left-on, heating-schedule, energy-today, goodnight-check, whos-home: the checks still failed."
    );
}

/// What a check of a real local model met (2026-10-31): each reason with its samples, and the
/// advice for a fault of App Builder's and for a slow server before the generic lines.
#[tokio::test]
async fn the_refusal_names_why_each_sample_missed_and_what_to_do() {
    let env = Env::new();
    let builder = FakeBuilder::deciding(|job| {
        SampleVerdict {
        passed: false,
        rounds_used: 0,
        detail: match job.number {
            1 => "Pick an entity for each row or remove it.",
            2 | 3 => "The agent could not finish its work (The turn did not end within 15 minutes.).",
            4 => "The browser checks could not run: browser: Chromium ended before it said where it listens.",
            _ => "owned id `schedule.x` must start with `ab_x_` after the domain",
        }
        .into(),
    }
    });
    let (q, lines, _) = run(&env, &builder, 10).await;
    assert!(!q.qualified);
    let ids = builder.ids();
    let failed = &lines[4];
    assert!(
        failed.contains(&format!("{}: Pick an entity for each row", ids[0])),
        "{failed}"
    );
    assert!(
        failed.contains(&format!(
            "{}, {}: The agent could not finish its work",
            ids[1], ids[2]
        )),
        "{failed}"
    );
    assert!(failed.ends_with("And 1 more reason."), "{failed}");
    assert!(
        q.advice[0].starts_with("The browser checks could not run"),
        "{:?}",
        q.advice
    );
    assert!(
        q.advice[1].starts_with("A sample that ran out of time"),
        "{:?}",
        q.advice
    );
    assert!(
        q.advice[2].starts_with("Raise the correction rounds"),
        "{:?}",
        q.advice
    );
}

#[tokio::test]
async fn four_misses_still_leave_twelve_reachable() {
    let env = Env::new();
    // Samples 1 to 4 miss, 5 to 16 pass: exactly 12.
    let builder = FakeBuilder::deciding(|job| SampleVerdict {
        passed: job.number > 4,
        rounds_used: 1,
        detail: String::new(),
    });
    let (q, _, _) = run(&env, &builder, 5).await;
    assert!(q.qualified);
    assert_eq!(q.samples_passed(), 12);
    assert_eq!(builder.ids().len(), 16);
}

#[tokio::test]
async fn the_rounds_setting_is_named_and_a_single_round_is_singular() {
    let env = Env::new();
    let (q, lines, _) = run(&env, &FakeBuilder::passing_first(16), 1).await;
    assert_eq!(q.key.rounds, 1);
    assert_eq!(
        lines.last().unwrap(),
        "Qualified. Passes 16 of 16 qualifying samples in widget mode within 1 round."
    );
    let first_time = FakeBuilder::deciding(|_| SampleVerdict {
        passed: true,
        rounds_used: 0,
        detail: String::new(),
    });
    let (_, lines, _) = run(&env, &first_time, 0).await;
    assert_eq!(
        lines.last().unwrap(),
        "Qualified. Passes 16 of 16 qualifying samples in widget mode within 0 rounds."
    );
}

#[tokio::test]
async fn a_build_that_needed_more_rounds_than_allowed_does_not_count() {
    let env = Env::new();
    let builder = FakeBuilder::deciding(|job| SampleVerdict {
        passed: true,
        rounds_used: if job.number <= 5 {
            job.rounds + 1
        } else {
            job.rounds
        },
        detail: String::new(),
    });
    let (q, _, _) = run(&env, &builder, 2).await;
    assert!(!q.qualified);
    assert_eq!(q.samples_passed(), 0, "five over the setting, then stopped");
    assert_eq!(
        q.samples[0].verdict.detail,
        "It needed 3 rounds but the setting allows 2 rounds."
    );
}

#[tokio::test(start_paused = false)]
async fn a_build_that_never_ends_is_a_miss() {
    struct Stuck;
    #[async_trait::async_trait]
    impl qualify::BuildOne for Stuck {
        async fn build_one(&self, _: &qualify::SampleJob) -> SampleVerdict {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            unreachable!()
        }
    }
    let env = Env::new();
    let server = FakeServer::start(Spec::new(Kind::Vllm)).await;
    let mut config = env.config(&server);
    config.timeouts.sample = Some(Duration::from_millis(100));
    let q = qualify(&config, &Stuck, 5, &|_: &str| {}).await.unwrap();
    assert!(!q.qualified);
    assert_eq!(q.samples.len(), 5);
    assert!(
        q.samples[0]
            .verdict
            .detail
            .starts_with("The build did not end within")
    );
}

#[tokio::test]
async fn progress_reports_each_build_apart_from_the_requirement_lines() {
    let env = Env::new();
    let (_, lines, working) = run(&env, &FakeBuilder::passing_first(16), 5).await;
    assert_eq!(lines.len(), 6);
    assert!(
        working.iter().any(|w| w == "Tool-call probe 7 of 20"),
        "{working:?}"
    );
    assert!(
        working
            .iter()
            .any(|w| w == "Building qualifying sample 1 of 16: lights-left-on"),
        "{working:?}"
    );
    assert!(
        working
            .iter()
            .any(|w| w == "Sample game-server: passed. all checks passed"),
        "{working:?}"
    );
}

#[tokio::test]
async fn the_qualified_model_is_what_the_codex_runner_gets() {
    let env = Env::new();
    let server = FakeServer::start(Spec::new(Kind::Vllm)).await;
    let mut config = env.config(&server);
    config.api_key = Some("k".into());
    let q = qualify(&config, &FakeBuilder::passing_first(16), 5, &|_: &str| {})
        .await
        .unwrap();
    let model = q.local_model(&config).unwrap();
    assert_eq!(model.base_url, server.base_url());
    assert_eq!(model.model, "coder:30b");
    assert_eq!(model.context_window, 65_536);
    assert_eq!(model.api_key.as_deref(), Some("k"));
}

#[tokio::test]
async fn the_result_is_stored_per_server_model_and_rounds() {
    let env = Env::new();
    let server = FakeServer::start(Spec::new(Kind::Vllm)).await;
    let config = env.config(&server);
    let q = qualify(&config, &FakeBuilder::passing_first(16), 5, &|_: &str| {})
        .await
        .unwrap();
    let file = ResultFile::new(env.tmp.path().join("qualification.json"));
    assert!(file.load(&config.key(5)).is_none());
    file.save(&q).unwrap();
    assert_eq!(file.load(&config.key(5)), Some(q.clone()));
    assert!(file.path().exists());

    // The trailing slash and a missing /v1 are the same server.
    let mut same = config.clone();
    same.base_url = format!("{}/", server.host());
    assert_eq!(file.load(&same.key(5)), Some(q.clone()));

    // Another rounds setting clears it.
    assert!(file.load(&config.key(6)).is_none());
    assert!(!file.path().exists(), "the stale result is removed");

    for change in 0..2 {
        file.save(&q).unwrap();
        let mut other = config.clone();
        if change == 0 {
            other.model = "another:7b".into();
        } else {
            other.base_url = "http://10.1.2.3:8000/v1".into();
        }
        assert!(file.load(&other.key(5)).is_none());
        assert!(!file.path().exists());
    }
    file.clear().unwrap();
    file.clear().unwrap();
}

#[tokio::test]
async fn a_result_saved_before_advice_existed_still_loads() {
    let env = Env::new();
    let server = FakeServer::start(Spec::new(Kind::Vllm)).await;
    let config = env.config(&server);
    let q = qualify(&config, &FakeBuilder::passing_first(11), 5, &|_: &str| {})
        .await
        .unwrap();
    assert!(!q.advice.is_empty());
    let mut old = serde_json::to_value(&q).unwrap();
    old.as_object_mut().unwrap().remove("advice");
    let file = ResultFile::new(env.tmp.path().join("qualification.json"));
    std::fs::write(file.path(), old.to_string()).unwrap();
    let loaded = file.load(&config.key(5)).expect("the old file loads");
    assert!(loaded.advice.is_empty());
    assert_eq!(loaded.summary, q.summary);
}

#[tokio::test]
async fn an_unreadable_stored_result_is_dropped() {
    let env = Env::new();
    let server = FakeServer::start(Spec::new(Kind::Vllm)).await;
    let file = ResultFile::new(env.tmp.path().join("qualification.json"));
    std::fs::write(file.path(), "{not json").unwrap();
    assert!(file.load(&env.config(&server).key(5)).is_none());
    assert!(!file.path().exists());
}

#[tokio::test]
async fn rounds_above_twenty_are_a_configuration_fault() {
    let env = Env::new();
    let server = FakeServer::start(Spec::new(Kind::Vllm)).await;
    let err = qualify(
        &env.config(&server),
        &FakeBuilder::passing_first(16),
        21,
        &|_: &str| {},
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("0 to 20"), "{err}");
    assert!(server.seen().is_empty());
}

#[tokio::test]
async fn a_missing_qualifying_sample_is_a_setup_fault() {
    let env = Env::new();
    std::fs::write(
        env.library.join("tools.json"),
        json!({"category": {"id": "tools"}, "samples": [{"id": "other", "outcome": "build"}]})
            .to_string(),
    )
    .unwrap();
    let server = FakeServer::start(Spec::new(Kind::Vllm)).await;
    let err = qualify(
        &env.config(&server),
        &FakeBuilder::passing_first(16),
        5,
        &|_: &str| {},
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("no sample `calculator`"), "{err}");
}

/// The list in the crate is the first sample of each category file, in the order the sample
/// checker lists the categories.
#[test]
fn the_sixteen_are_the_first_sample_of_each_category_in_the_repository() {
    let samples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../samples");
    let checker = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tools/samples/src/check.rs"),
    )
    .unwrap();
    let start = checker.find("pub const CATEGORIES").unwrap();
    let block = &checker[start..start + checker[start..].find("];").unwrap()];
    let categories: Vec<&str> = block
        .lines()
        .filter_map(|l| l.trim().strip_prefix('"'))
        .map(|l| l.trim_end_matches("\","))
        .collect();
    assert_eq!(categories, QUALIFYING.map(|(c, _)| c));
    for (category, id) in QUALIFYING {
        let file: serde_json::Value = serde_json::from_slice(
            &std::fs::read(samples.join(format!("{category}.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(file["samples"][0]["id"], id, "{category}");
    }
    let loaded = load_qualifying(&samples).unwrap();
    assert_eq!(loaded.len(), 16);
    assert_eq!(
        loaded
            .iter()
            .filter(|s| s.expected == Expected::Refuse)
            .count(),
        1,
        "the limits sample is the one that must be declined"
    );
}

/// Every sample is every entry of every category file, first versions only, and the qualifying
/// sixteen are among them.
#[test]
fn every_sample_is_each_entry_of_each_category_file() {
    let samples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../samples");
    let mut expected = Vec::new();
    let mut names: Vec<_> = std::fs::read_dir(&samples)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    names.sort();
    for path in names {
        let file: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for sample in file["samples"].as_array().into_iter().flatten() {
            expected.push(sample["id"].as_str().unwrap().to_owned());
        }
    }
    let loaded = load_all(&samples).unwrap();
    let ids: Vec<&str> = loaded.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, expected);
    assert!(loaded.iter().all(|s| s.category != "catalogue"));
    for (category, id) in QUALIFYING {
        assert!(
            loaded.iter().any(|s| s.id == id && s.category == category),
            "{category}/{id}"
        );
    }
}
