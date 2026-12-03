//! Server detection and the context window, the Responses API check and the long-prompt
//! confirmation: every refusal reason of the steps before the probes.
#![allow(clippy::disallowed_methods)]

mod common;

use common::{Env, FakeBuilder, FakeServer, Kind, Lines, Responses, Spec, tokens_of};
use qualify::{Qualification, ServerKind, qualify};
use serde_json::json;

async fn run(env: &Env, server: &FakeServer, rounds: u32) -> (Qualification, Vec<String>) {
    let lines = Lines::default();
    let builder = FakeBuilder::passing_first(16);
    let q = qualify(&env.config(server), &builder, rounds, &lines.progress())
        .await
        .unwrap();
    assert!(
        builder.seen.lock().unwrap().is_empty(),
        "no sample is built when an earlier step is missed"
    );
    (q, lines.get())
}

/// Stops right after the context step: the Responses API is absent, so the second line
/// is the refusal.
async fn context_only(
    kind: Kind,
    context: Option<u64>,
) -> (Qualification, Vec<String>, FakeServer) {
    let env = Env::new();
    let server = FakeServer::start(
        Spec::new(kind)
            .context(context)
            .responses(Responses::Absent),
    )
    .await;
    let (q, lines) = run(&env, &server, 5).await;
    (q, lines, server)
}

const WINDOW: &str = "pass  context window 65,536 tokens (32,000 needed)";

/// Every advice line joined, to look for what a refusal tells the person to do.
fn advice(q: &Qualification) -> String {
    assert!(!q.advice.is_empty(), "a refusal says what to do: {q:?}");
    q.advice.join(" ")
}

#[tokio::test]
async fn ollama_is_loaded_then_asked_for_its_running_context() {
    let (q, lines, server) = context_only(Kind::Ollama, Some(65_536)).await;
    assert_eq!(q.server, Some(ServerKind::Ollama));
    assert_eq!(q.context_window, Some(65_536));
    assert_eq!(lines[0], WINDOW);
    let seen = server.seen();
    let load = seen
        .iter()
        .find(|s| s.path == "/api/generate")
        .expect("the model is loaded first");
    assert_eq!(load.body["model"], "coder:30b");
    let order: Vec<&str> = seen.iter().map(|s| s.path.as_str()).collect();
    let generate = order.iter().position(|p| *p == "/api/generate").unwrap();
    assert_eq!(
        order[generate + 1],
        "/api/ps",
        "the context is read after loading: {order:?}"
    );
}

#[tokio::test]
async fn llama_cpp_reports_the_slot_context_from_props() {
    let (q, lines, server) = context_only(Kind::LlamaCpp, Some(65_536)).await;
    assert_eq!(q.server, Some(ServerKind::LlamaCpp));
    assert_eq!(q.context_window, Some(65_536));
    assert_eq!(lines[0], WINDOW);
    assert!(
        server
            .paths()
            .iter()
            .any(|p| p == "/props?model=coder%3A30b"),
        "router mode needs the model: {:?}",
        server.paths()
    );
}

#[tokio::test]
async fn lm_studio_reports_the_loaded_instance_context() {
    let (q, lines, _) = context_only(Kind::LmStudio, Some(65_536)).await;
    assert_eq!(q.server, Some(ServerKind::LmStudio));
    assert_eq!(q.context_window, Some(65_536));
    assert_eq!(lines[0], WINDOW);
}

#[tokio::test]
async fn vllm_reports_max_model_len_of_the_named_model() {
    let (q, lines, _) = context_only(Kind::Vllm, Some(65_536)).await;
    assert_eq!(q.server, Some(ServerKind::Vllm));
    assert_eq!(q.context_window, Some(65_536));
    assert_eq!(lines[0], WINDOW);
}

#[tokio::test]
async fn the_window_needs_32000_tokens_and_32000_is_enough() {
    for kind in [Kind::Ollama, Kind::LlamaCpp, Kind::LmStudio, Kind::Vllm] {
        let (q, lines, _) = context_only(kind, Some(31_999)).await;
        assert!(!q.qualified);
        assert_eq!(
            lines[0],
            "FAIL  context window 31,999 tokens (32,000 needed)"
        );
        assert_eq!(
            lines[1],
            "Refused. A window this small cannot hold a build."
        );
        assert_eq!(lines.len(), 2);
        let flag = match kind {
            Kind::Ollama => "OLLAMA_CONTEXT_LENGTH",
            Kind::LlamaCpp => "--parallel",
            Kind::LmStudio => "--context-length",
            _ => "--max-model-len",
        };
        assert!(advice(&q).contains(flag), "{kind:?}: {:?}", q.advice);

        let (_, lines, _) = context_only(kind, Some(32_000)).await;
        assert_eq!(
            lines[0], "pass  context window 32,000 tokens (32,000 needed)",
            "{kind:?}"
        );
    }
}

#[tokio::test]
async fn a_server_that_does_not_report_its_window_is_refused() {
    let (q, lines, _) = context_only(Kind::Other, Some(65_536)).await;
    assert!(!q.qualified);
    assert_eq!(q.server, None);
    assert_eq!(
        lines,
        [
            "FAIL  context window: the server does not report its context window",
            "Refused. The server does not report its context window.",
        ]
    );
    assert_eq!(q.summary, lines[1]);
    assert!(
        advice(&q).contains("Ollama, llama.cpp's llama-server, LM Studio and vLLM"),
        "{:?}",
        q.advice
    );
}

#[tokio::test]
async fn a_known_server_without_the_field_is_refused_the_same_way() {
    for kind in [Kind::Ollama, Kind::LlamaCpp, Kind::LmStudio, Kind::Vllm] {
        let (q, lines, _) = context_only(kind, None).await;
        assert!(!q.qualified, "{kind:?}");
        assert!(q.server.is_some());
        assert_eq!(
            lines[1],
            "Refused. The server does not report its context window."
        );
        let name = q.server.unwrap().to_string();
        assert!(
            q.advice[0].starts_with(&format!("Update {name}: ")),
            "{:?}",
            q.advice
        );
    }
}

#[tokio::test]
async fn lm_studio_with_the_model_not_loaded_says_to_load_it() {
    let env = Env::new();
    let mut spec = Spec::new(Kind::LmStudio);
    spec.loaded = false;
    let server = FakeServer::start(spec).await;
    let (q, lines) = run(&env, &server, 5).await;
    assert!(!q.qualified);
    assert_eq!(
        lines,
        [
            "FAIL  context window: the model is not loaded; load the model first",
            "Refused. Load the model first, then check it again.",
        ]
    );
    assert!(advice(&q).contains("lms load"), "{:?}", q.advice);
}

#[tokio::test]
async fn ollama_that_will_not_load_or_does_not_have_the_model_is_refused() {
    let env = Env::new();
    let mut spec = Spec::new(Kind::Ollama);
    spec.loaded = false;
    let server = FakeServer::start(spec).await;
    let (q, lines) = run(&env, &server, 5).await;
    assert_eq!(
        lines,
        [
            "FAIL  context window: Ollama did not load the model",
            "Refused. The server would not load the model.",
        ]
    );
    assert!(advice(&q).contains("ollama run"), "{:?}", q.advice);

    let mut spec = Spec::new(Kind::Ollama);
    spec.unknown_model = true;
    let server = FakeServer::start(spec).await;
    let (q, lines) = run(&env, &server, 5).await;
    assert_eq!(
        lines,
        [
            "FAIL  context window: Ollama does not have the model `coder:30b`",
            "Refused. The server does not have this model.",
        ]
    );
    assert!(advice(&q).contains("ollama pull"), "{:?}", q.advice);
}

#[tokio::test]
async fn a_model_the_server_does_not_list_is_refused() {
    let env = Env::new();
    for kind in [Kind::LmStudio, Kind::Vllm] {
        let server = FakeServer::start(Spec::new(kind)).await;
        let mut config = env.config(&server);
        config.model = "not-there".into();
        let lines = Lines::default();
        let q = qualify(
            &config,
            &FakeBuilder::passing_first(16),
            5,
            &lines.progress(),
        )
        .await
        .unwrap();
        assert!(!q.qualified);
        assert_eq!(
            lines.get()[1],
            "Refused. The server does not have this model."
        );
        assert!(
            q.advice[0].starts_with("Enter the model's name exactly"),
            "{:?}",
            q.advice
        );
    }
}

#[tokio::test]
async fn a_server_that_does_not_answer_is_refused() {
    let env = Env::new();
    let dead = FakeServer::start(Spec::new(Kind::Ollama)).await;
    let mut config = env.config(&dead);
    drop(dead);
    config.base_url = "http://127.0.0.1:1/v1".into();
    let lines = Lines::default();
    let q = qualify(
        &config,
        &FakeBuilder::passing_first(16),
        5,
        &lines.progress(),
    )
    .await
    .unwrap();
    assert!(!q.qualified);
    let lines = lines.get();
    assert!(
        lines[0].starts_with("FAIL  server not reached: "),
        "{lines:?}"
    );
    assert_eq!(
        lines[1],
        "Refused. The server did not answer; check its address and that it is running."
    );
    assert!(advice(&q).contains("OLLAMA_HOST=0.0.0.0"), "{:?}", q.advice);
}

#[tokio::test]
async fn the_api_key_goes_to_the_server_as_a_bearer_token() {
    let env = Env::new();
    let server = FakeServer::start(Spec::new(Kind::Vllm).responses(Responses::Absent)).await;
    let mut config = env.config(&server);
    config.api_key = Some("sk-local".into());
    qualify(&config, &FakeBuilder::passing_first(16), 5, &|_: &str| {})
        .await
        .unwrap();
    let seen = server.seen();
    assert!(!seen.is_empty());
    assert!(
        seen.iter()
            .all(|s| s.authorization.as_deref() == Some("Bearer sk-local")),
        "{seen:?}"
    );
}

#[tokio::test]
async fn a_server_without_the_responses_api_is_refused_with_that_reason() {
    let env = Env::new();
    let server = FakeServer::start(Spec::new(Kind::Ollama).responses(Responses::Absent)).await;
    let (q, lines) = run(&env, &server, 5).await;
    assert!(!q.qualified);
    assert_eq!(
        lines,
        [
            WINDOW,
            "FAIL  Responses API not offered (POST /v1/responses answered 404)",
            "Refused. The Codex agent needs the OpenAI Responses API, which this server does not offer.",
        ]
    );
    assert!(advice(&q).contains("POST /v1/responses"), "{:?}", q.advice);
}

#[tokio::test]
async fn a_responses_api_that_errors_is_refused() {
    let env = Env::new();
    let server = FakeServer::start(Spec::new(Kind::Vllm).responses(Responses::Broken)).await;
    let (q, lines) = run(&env, &server, 5).await;
    assert!(!q.qualified);
    assert!(lines[1].starts_with("FAIL  Responses API did not answer a plain request (HTTP 500"));
    assert_eq!(
        lines[2],
        "Refused. The server's Responses API did not answer a plain request."
    );
    assert!(advice(&q).contains("log"), "{:?}", q.advice);
}

#[tokio::test]
async fn a_server_that_cuts_long_prompts_fails_the_confirmation() {
    let env = Env::new();
    let server =
        FakeServer::start(Spec::new(Kind::Vllm).responses(Responses::Truncate { keep: 4_096 }))
            .await;
    let (q, lines) = run(&env, &server, 5).await;
    assert!(!q.qualified);
    assert_eq!(q.long_prompt_tokens, Some(4_096));
    assert_eq!(
        &lines[2..],
        [
            "FAIL  long prompt of 31,000 tokens: the server read only 4,096 tokens",
            "Refused. The server cuts long prompts, so its real window is smaller than it reports.",
        ]
    );
    let text = advice(&q);
    assert!(
        text.contains("32,000 tokens for each request") && text.contains("--max-model-len"),
        "{:?}",
        q.advice
    );
}

#[tokio::test]
async fn a_model_that_ignores_the_code_word_fails_the_confirmation() {
    let env = Env::new();
    let server = FakeServer::start(Spec::new(Kind::Vllm).responses(Responses::IgnoreCode)).await;
    let (q, lines) = run(&env, &server, 5).await;
    assert!(!q.qualified);
    assert!(q.long_prompt_tokens.unwrap() >= 30_000);
    assert_eq!(
        &lines[2..],
        [
            "FAIL  long prompt of 31,000 tokens: the model did not give back the code word",
            "Refused. The model loses the start of a long prompt.",
        ]
    );
    assert!(
        advice(&q).contains("trained for a context"),
        "{:?}",
        q.advice
    );
}

#[tokio::test]
async fn a_server_that_reports_no_token_counts_fails_the_confirmation() {
    let env = Env::new();
    let server = FakeServer::start(Spec::new(Kind::Vllm).responses(Responses::NoUsage)).await;
    let (q, lines) = run(&env, &server, 5).await;
    assert!(!q.qualified);
    assert_eq!(
        &lines[2..],
        [
            "FAIL  long prompt: the server does not report how many tokens it read",
            "Refused. The server must report the tokens it reads.",
        ]
    );
    assert!(advice(&q).contains("usage.input_tokens"), "{:?}", q.advice);
}

#[tokio::test]
async fn the_long_prompt_is_about_31000_tokens_with_the_code_word_first() {
    let env = Env::new();
    let server = FakeServer::start(Spec::new(Kind::Vllm).responses(Responses::IgnoreCode)).await;
    run(&env, &server, 5).await;
    let seen = server.seen();
    let last = seen
        .iter()
        .rfind(|s| s.path == "/v1/responses")
        .expect("a responses request");
    let input = last.body["input"].as_str().unwrap();
    let tokens = tokens_of(input);
    assert!(
        (30_500..=31_500).contains(&tokens),
        "the prompt is {tokens} tokens by the server's count"
    );
    let first = input.lines().next().unwrap();
    assert_eq!(first.len(), 8);
    assert!(first.bytes().all(|b| b.is_ascii_lowercase()));
    assert!(
        input.ends_with("What was the code word on the first line? Answer with the word only.")
    );
    assert_eq!(last.body["max_output_tokens"], json!(64));
    assert_eq!(last.body["store"], json!(false));
    assert_eq!(last.body["model"], json!("coder:30b"));
}
