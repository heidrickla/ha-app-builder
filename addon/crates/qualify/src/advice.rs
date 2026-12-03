//! What the person can do about each refusal, one sentence a line. Only what holds for the
//! server named; where a server's setting is not known here, the advice says less.

use crate::probes::ProbeResult;
use crate::result::SampleResult;
use crate::server::ServerKind;

fn lines(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

pub(crate) fn unreachable() -> Vec<String> {
    lines(&[
        "Check that the model server is running and that the address and port are right; App Builder adds /v1 when it is missing.",
        "The address is reached from the add-on, where localhost is the add-on itself; use the server's network address instead.",
        "A server on another machine must listen on the network, not only on its own machine: for example OLLAMA_HOST=0.0.0.0 for Ollama, --host 0.0.0.0 for llama-server, or Serve on Local Network in LM Studio's server settings.",
    ])
}

pub(crate) fn unknown_server() -> Vec<String> {
    lines(&[
        "App Builder reads the context window from Ollama, llama.cpp's llama-server, LM Studio and vLLM, and cannot check another server.",
        "If the server is one of these, enter its own address rather than that of a proxy in front of it.",
    ])
}

pub(crate) fn no_field(kind: ServerKind) -> Vec<String> {
    let place = match kind {
        ServerKind::Ollama => "context_length in GET /api/ps",
        ServerKind::LlamaCpp => "default_generation_settings.n_ctx in GET /props",
        ServerKind::LmStudio => "the loaded instance's context_length in GET /api/v1/models",
        ServerKind::Vllm => "max_model_len in GET /v1/models",
    };
    vec![format!(
        "Update {kind}: App Builder reads the context window from {place}, and this server did not report it there."
    )]
}

pub(crate) fn not_loaded(kind: ServerKind) -> Vec<String> {
    match kind {
        ServerKind::LmStudio => lines(&[
            "Load the model in LM Studio, or run lms load with the model's key, then check it again.",
            "Load it with a context length of 32,768 tokens or more.",
        ]),
        ServerKind::Ollama => lines(&[
            "Ollama could not load the model; its server log says why. A model too large for the memory is one cause.",
            "Check that ollama run with this model works on the server, then check it again.",
        ]),
        ServerKind::LlamaCpp | ServerKind::Vllm => lines(&[
            "The server's log says why the model did not load; fix that, then check it again.",
        ]),
    }
}

pub(crate) fn model_missing(kind: ServerKind) -> Vec<String> {
    let mut out = lines(&["Enter the model's name exactly as the server lists it."]);
    out.push(
        match kind {
            ServerKind::Ollama => {
                "ollama list on the server shows the names; ollama pull fetches a model it does not have."
            }
            ServerKind::LmStudio => "lms ls shows the models' keys.",
            ServerKind::Vllm => {
                "vLLM lists the model under the name it was started with, or under --served-model-name when that is set."
            }
            ServerKind::LlamaCpp => "GET /v1/models on the server lists the names.",
        }
        .to_owned(),
    );
    out
}

/// How to give the model a larger window on `kind`.
pub(crate) fn window(kind: Option<ServerKind>) -> Vec<String> {
    let mut out = Vec::new();
    match kind {
        Some(ServerKind::LlamaCpp) => out.push(
            "Start llama-server with a larger --ctx-size (-c). It divides --ctx-size among its --parallel slots, so each slot needs 32,000 tokens: for example -c 32768 with --parallel 1, or -c 65536 with --parallel 2.".to_owned(),
        ),
        Some(ServerKind::Ollama) => out.push(
            "Raise Ollama's context length: set OLLAMA_CONTEXT_LENGTH=32768 on the Ollama server and restart it, or give the model PARAMETER num_ctx 32768 in a Modelfile.".to_owned(),
        ),
        Some(ServerKind::LmStudio) => out.push(
            "Load the model in LM Studio with a context length of 32,768 or more: the Context Length setting when loading it, or lms load with --context-length 32768.".to_owned(),
        ),
        Some(ServerKind::Vllm) => out.push(
            "Start vLLM with --max-model-len 32768 or more; the model and the GPU memory must allow it.".to_owned(),
        ),
        None => out.push(
            "Give the model a context window of at least 32,000 tokens in the server's settings.".to_owned(),
        ),
    }
    out.push(
        "A larger window needs more memory; if it does not fit, choose a smaller model.".to_owned(),
    );
    out
}

pub(crate) fn responses_not_offered() -> Vec<String> {
    lines(&[
        "Codex reaches a local model only through POST /v1/responses. Update the server to a version that offers it; recent versions of Ollama, llama.cpp's llama-server, LM Studio and vLLM do.",
        "If a proxy sits in front of the server, it must pass /v1/responses through.",
    ])
}

pub(crate) fn responses_failed() -> Vec<String> {
    lines(&[
        "The model server's log says why a plain POST /v1/responses request failed; fix that, then check it again.",
        "Updating the server can help.",
    ])
}

pub(crate) fn long_prompt_cut(kind: Option<ServerKind>) -> Vec<String> {
    let mut out = lines(&[
        "The server reports a larger window than it runs the model with. Give the model a window of at least 32,000 tokens for each request:",
    ]);
    out.extend(window(kind));
    out
}

pub(crate) fn long_prompt_not_recalled() -> Vec<String> {
    lines(&[
        "Choose a model trained for a context of 32,000 tokens or more; a window set above what the model was trained for loses the start of long prompts.",
        "Heavy quantization of the model or of its KV cache can also cause this.",
    ])
}

pub(crate) fn long_prompt_no_usage() -> Vec<String> {
    lines(&[
        "The server's Responses API must report usage.input_tokens, so App Builder can see that nothing was cut. Update the server; a server that never reports it cannot be used.",
    ])
}

pub(crate) fn long_prompt_failed(kind: Option<ServerKind>) -> Vec<String> {
    let mut out = lines(&[
        "The model server's log says why the long request failed.",
        "On slow hardware the request can run out of time; a smaller model answers sooner.",
        "If the log says the prompt is too long, the window is smaller than the server reports:",
    ]);
    out.extend(window(kind));
    out
}

/// Every failed probe failed because the agent did not start: App Builder's fault.
pub(crate) fn agent_did_not_start(probes: &[ProbeResult]) -> bool {
    let mut failed = probes.iter().filter(|p| !p.passed).peekable();
    failed.peek().is_some() && failed.all(|p| p.detail.starts_with("the agent would not start"))
}

pub(crate) fn agent_fault() -> Vec<String> {
    lines(&[
        "Update the App Builder add-on, then check the model again.",
        "If it is up to date, report this with the add-on's log.",
        "Do not change the model or the server for this; the model was never asked.",
    ])
}

pub(crate) fn probes(kind: Option<ServerKind>) -> Vec<String> {
    let mut out = lines(&[
        "Choose a model trained for tool calling; base models and small models often are not.",
    ]);
    match kind {
        Some(ServerKind::LlamaCpp) => out.push(
            "Run llama-server with --jinja, so it uses the model's chat template, which tool calls need.".to_owned(),
        ),
        Some(ServerKind::Ollama) => out.push(
            "On Ollama, choose a model whose page in the Ollama library lists tools.".to_owned(),
        ),
        _ => {}
    }
    out.push("A less heavily quantized build of the same model can help.".to_owned());
    out
}

pub(crate) fn samples(samples: &[SampleResult]) -> Vec<String> {
    let missed = |text: &str| {
        samples
            .iter()
            .any(|s| !s.verdict.passed && s.verdict.detail.contains(text))
    };
    let mut out = Vec::new();
    if missed("The browser checks could not run") {
        out.push(
            "The browser checks could not run, which is App Builder's fault, not the model's: update the add-on, or report it with the add-on's log."
                .to_owned(),
        );
    }
    if missed("did not end within") {
        out.push(
            "A sample that ran out of time names the calls the model made: many calls of one tool mean the model was stuck on it, which a faster server will not fix; few calls mean the server was too slow."
                .to_owned(),
        );
    }
    out.extend(lines(&[
        "Raise the correction rounds in this sheet; each sample may then take longer.",
        "Or choose a stronger model.",
    ]));
    out
}

/// The longest a probe's reason is shown, in characters.
const DETAIL_MAX: usize = 240;
/// The longest a sample's reason is shown: it can name the calls a stuck model kept making.
const SAMPLE_DETAIL_MAX: usize = 520;
/// The most distinct reasons named.
const REASONS_MAX: usize = 3;

fn tidy(detail: &str, max: usize) -> String {
    let mut text = detail.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > max {
        text = text.chars().take(max).collect::<String>();
        text.push_str("...");
    }
    if text.is_empty() {
        text.push_str("no reason was given");
    }
    if !text.ends_with(['.', '!', '?']) {
        text.push('.');
    }
    text
}

/// `1 to 3, 5, 7 to 9`.
fn numbers(list: &[u32]) -> String {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for &n in list {
        match runs.last_mut() {
            Some((_, end)) if *end + 1 == n => *end = n,
            _ => runs.push((n, n)),
        }
    }
    runs.iter()
        .map(|&(a, b)| {
            if a == b {
                a.to_string()
            } else {
                format!("{a} to {b}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The reasons the failed probes give, each with the probes that gave it: at most three, then
/// how many more. Empty when none failed.
pub(crate) fn probe_reasons(probes: &[ProbeResult]) -> String {
    let mut groups: Vec<(String, Vec<u32>)> = Vec::new();
    for probe in probes.iter().filter(|p| !p.passed) {
        let detail = tidy(&probe.detail, DETAIL_MAX);
        match groups.iter_mut().find(|(d, _)| *d == detail) {
            Some((_, list)) => list.push(probe.number),
            None => groups.push((detail, vec![probe.number])),
        }
    }
    let mut parts: Vec<String> = groups
        .iter()
        .take(REASONS_MAX)
        .map(|(detail, list)| {
            let word = if list.len() == 1 { "Probe" } else { "Probes" };
            format!("{word} {}: {detail}", numbers(list))
        })
        .collect();
    let more = groups.len().saturating_sub(REASONS_MAX);
    if more > 0 {
        parts.push(format!(
            "And {more} more {}.",
            if more == 1 { "reason" } else { "reasons" }
        ));
    }
    parts.join(" ")
}

/// The reasons the missed samples give, each with the samples that gave it: at most three,
/// then how many more. Empty when none missed.
pub(crate) fn sample_reasons(samples: &[SampleResult]) -> String {
    let mut groups: Vec<(String, Vec<&str>)> = Vec::new();
    for sample in samples.iter().filter(|s| !s.verdict.passed) {
        let detail = tidy(&sample.verdict.detail, SAMPLE_DETAIL_MAX);
        match groups.iter_mut().find(|(d, _)| *d == detail) {
            Some((_, ids)) => ids.push(&sample.id),
            None => groups.push((detail, vec![&sample.id])),
        }
    }
    let mut parts: Vec<String> = groups
        .iter()
        .take(REASONS_MAX)
        .map(|(detail, ids)| format!("{}: {detail}", ids.join(", ")))
        .collect();
    let more = groups.len().saturating_sub(REASONS_MAX);
    if more > 0 {
        parts.push(format!(
            "And {more} more {}.",
            if more == 1 { "reason" } else { "reasons" }
        ));
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(number: u32, detail: &str) -> ProbeResult {
        ProbeResult {
            number,
            passed: false,
            detail: detail.into(),
        }
    }

    fn passed(number: u32) -> ProbeResult {
        ProbeResult {
            number,
            passed: true,
            detail: String::new(),
        }
    }

    #[test]
    fn the_reasons_name_their_probes_and_stop_at_three() {
        let probes = vec![
            failed(1, "it made no tool call"),
            failed(2, "it made no tool call"),
            failed(3, "it made no tool call"),
            passed(4),
            failed(5, "it made no tool call"),
            failed(6, "it called `ha_config`, not `ha_entity`"),
            failed(7, "the turn timed out"),
            failed(8, "the turn would not start: x"),
            failed(9, "it wrote no file"),
        ];
        assert_eq!(
            probe_reasons(&probes),
            "Probes 1 to 3, 5: it made no tool call. Probe 6: it called `ha_config`, not `ha_entity`. Probe 7: the turn timed out. And 2 more reasons."
        );
        assert_eq!(probe_reasons(&[passed(1)]), "");
    }

    #[test]
    fn a_long_reason_is_cut_and_its_whitespace_folded() {
        let long = format!("first\nsecond {}", "x".repeat(400));
        let text = probe_reasons(&[failed(1, &long)]);
        assert!(text.starts_with("Probe 1: first second xxx"), "{text}");
        assert!(text.ends_with("x..."), "{text}");
        assert!(text.chars().count() < DETAIL_MAX + 20, "{text}");
    }

    #[test]
    fn only_an_agent_that_never_started_is_the_add_ons_fault() {
        let start = "the agent would not start: initialize: the connection closed";
        assert!(agent_did_not_start(&[failed(1, start), failed(2, start)]));
        assert!(agent_did_not_start(&[failed(1, start), passed(2)]));
        assert!(!agent_did_not_start(&[
            failed(1, start),
            failed(2, "it made no tool call")
        ]));
        assert!(!agent_did_not_start(&[passed(1)]));
        assert!(!agent_did_not_start(&[]));
    }

    #[test]
    fn llama_cpp_window_advice_names_the_slots() {
        let text = window(Some(ServerKind::LlamaCpp)).join(" ");
        assert!(
            text.contains("--ctx-size") && text.contains("--parallel"),
            "{text}"
        );
    }
}
