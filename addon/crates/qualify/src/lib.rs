//! Local model qualification (architecture section 14): a local model is refused unless the
//! server reports a context window of at least 32,000 tokens and keeps it, offers the
//! Responses API, makes 20 of 20 tool-call probes through the Codex agent, and builds 12 of
//! the 16 qualifying samples within the configured correction rounds.
//!
//! [`qualify`] runs the steps in order and stops at the first one missed. The build loop is
//! the builder's, so the samples are built through the [`BuildOne`] trait it implements.
//! Dropping the future stops the run: the probes' agent processes are killed and the
//! scratch directories removed.
#![deny(clippy::disallowed_methods)]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod advice;
mod config;
mod error;
mod http;
mod probes;
mod progress;
mod responses;
mod result;
mod samples;
mod server;
mod text;

use std::time::Duration;

use agents::LocalModel;

pub use config::{
    Key, MAX_ROUNDS, MIN_CONTEXT, PROBE_COUNT, QualifyConfig, SAMPLE_COUNT, SAMPLES_NEEDED,
    Timeouts,
};
pub use error::{Error, Result};
pub use probes::{ProbeResult, run_probes};
pub use progress::Progress;
pub use responses::{LongPrompt, MIN_INPUT_TOKENS, ResponsesCheck, TARGET_TOKENS};
pub use result::{Qualification, ResultFile, SampleResult};
pub use samples::{
    BuildOne, Expected, QUALIFYING, Sample, SampleJob, SampleVerdict, load_all, load_qualifying,
};
pub use server::{ContextRead, ServerKind};

use http::Http;
use text::thousands;

/// Collects the lines of the requirement list as they are shown.
struct Report<'a> {
    progress: &'a dyn Progress,
    lines: Vec<String>,
}

impl Report<'_> {
    fn line(&mut self, text: impl Into<String>) {
        let text = text.into();
        self.progress.line(&text);
        self.lines.push(text);
    }
}

/// The partly filled result, turned into the final one by [`Run::refuse`] or [`Run::accept`].
struct Run<'a> {
    report: Report<'a>,
    key: Key,
    server: Option<ServerKind>,
    context_window: Option<u64>,
    long_prompt_tokens: Option<u64>,
    probes: Vec<ProbeResult>,
    samples: Vec<SampleResult>,
}

impl Run<'_> {
    fn probes_ok(&self) -> u32 {
        u32::try_from(self.probes.iter().filter(|p| p.passed).count()).unwrap_or(0)
    }

    fn refuse(
        mut self,
        failed: impl Into<String>,
        sentence: &str,
        advice: Vec<String>,
    ) -> Qualification {
        self.report.line(failed);
        self.report.line(sentence);
        self.finish(false, sentence, advice)
    }

    fn finish(self, qualified: bool, sentence: &str, advice: Vec<String>) -> Qualification {
        Qualification {
            key: self.key,
            qualified,
            server: self.server,
            context_window: self.context_window,
            long_prompt_tokens: self.long_prompt_tokens,
            probes: self.probes,
            samples: self.samples,
            lines: self.report.lines,
            summary: sentence.to_owned(),
            advice,
        }
    }
}

fn rounds_text(rounds: u32) -> String {
    format!("{rounds} {}", if rounds == 1 { "round" } else { "rounds" })
}

/// Qualifies the model on the server in `config` for `rounds` correction rounds.
///
/// A requirement the model misses is a refusal in the returned [`Qualification`], with its
/// lines. An `Err` means the qualification itself could not run: the rounds are out of
/// range, the Codex binary or a qualifying sample is missing, or the scratch space cannot be
/// made.
///
/// # Errors
/// See above.
pub async fn qualify(
    config: &QualifyConfig,
    build: &dyn BuildOne,
    rounds: u32,
    progress: &dyn Progress,
) -> Result<Qualification> {
    if rounds > MAX_ROUNDS {
        return Err(Error::Config(format!(
            "rounds is {rounds}; the setting runs from 0 to {MAX_ROUNDS}"
        )));
    }
    if config.model.trim().is_empty() {
        return Err(Error::Config("no model is named".into()));
    }
    let (binary, library) = (config.codex_binary.clone(), config.library_dir.clone());
    let (present, qualifying) =
        rootfs::blocking::run(move || (rootfs::local::is_file(&binary), load_qualifying(&library)))
            .await
            .map_err(|e| Error::Setup(format!("the setup checks stopped: {e}")))?;
    if !present {
        return Err(Error::Setup(format!(
            "the Codex binary {} is not there",
            config.codex_binary.display()
        )));
    }
    let qualifying = qualifying?;
    let http = Http::new(config.api_key.as_deref(), config.timeouts.request)
        .map_err(|e| Error::Setup(format!("the HTTP client: {e}")))?;
    let mut run = Run {
        report: Report {
            progress,
            lines: Vec::new(),
        },
        key: config.key(rounds),
        server: None,
        context_window: None,
        long_prompt_tokens: None,
        probes: Vec::new(),
        samples: Vec::new(),
    };
    let host = config.host();
    let base = config.base();
    let model = config.model.as_str();

    progress.working("Reading the server's context window");
    let read = server::read_context(&http, &host, model, config.timeouts.load).await;
    let tokens = match read {
        ContextRead::Window { server, tokens } => {
            run.server = Some(server);
            run.context_window = Some(tokens);
            tokens
        }
        ContextRead::Unreachable(why) => {
            return Ok(run.refuse(
                format!("FAIL  server not reached: {why}"),
                "Refused. The server did not answer; check its address and that it is running.",
                advice::unreachable(),
            ));
        }
        ContextRead::Other => {
            return Ok(run.refuse(
                "FAIL  context window: the server does not report its context window",
                "Refused. The server does not report its context window.",
                advice::unknown_server(),
            ));
        }
        ContextRead::NoField(kind) => {
            run.server = Some(kind);
            return Ok(run.refuse(
                format!("FAIL  context window: {kind} does not report its context window"),
                "Refused. The server does not report its context window.",
                advice::no_field(kind),
            ));
        }
        ContextRead::NotLoaded(kind) => {
            run.server = Some(kind);
            let (failed, sentence) = if kind == ServerKind::LmStudio {
                (
                    "FAIL  context window: the model is not loaded; load the model first"
                        .to_owned(),
                    "Refused. Load the model first, then check it again.",
                )
            } else {
                (
                    format!("FAIL  context window: {kind} did not load the model"),
                    "Refused. The server would not load the model.",
                )
            };
            return Ok(run.refuse(failed, sentence, advice::not_loaded(kind)));
        }
        ContextRead::ModelMissing(kind) => {
            run.server = Some(kind);
            return Ok(run.refuse(
                format!("FAIL  context window: {kind} does not have the model `{model}`"),
                "Refused. The server does not have this model.",
                advice::model_missing(kind),
            ));
        }
    };
    let kind = run.server;
    let shown = format!(
        "context window {} tokens ({} needed)",
        thousands(tokens),
        thousands(MIN_CONTEXT)
    );
    if tokens < MIN_CONTEXT {
        return Ok(run.refuse(
            format!("FAIL  {shown}"),
            "Refused. A window this small cannot hold a build.",
            advice::window(kind),
        ));
    }
    run.report.line(format!("pass  {shown}"));

    progress.working("Checking the Responses API");
    match responses::check_responses(&http, &base, model, config.timeouts.responses).await {
        ResponsesCheck::Offered => run.report.line("pass  Responses API offered"),
        ResponsesCheck::NotOffered(status) => {
            return Ok(run.refuse(
                format!("FAIL  Responses API not offered (POST /v1/responses answered {status})"),
                "Refused. The Codex agent needs the OpenAI Responses API, which this server does not offer.",
                advice::responses_not_offered(),
            ));
        }
        ResponsesCheck::Failed(why) => {
            return Ok(run.refuse(
                format!("FAIL  Responses API did not answer a plain request ({why})"),
                "Refused. The server's Responses API did not answer a plain request.",
                advice::responses_failed(),
            ));
        }
    }

    progress.working("Sending a long prompt");
    let target = thousands(TARGET_TOKENS);
    match responses::confirm_long_prompt(&http, &base, model, config.timeouts.responses).await {
        LongPrompt::Confirmed { input_tokens } => {
            run.long_prompt_tokens = Some(input_tokens);
            run.report
                .line(format!("pass  long prompt of {target} tokens answered"));
        }
        LongPrompt::Cut { read } => {
            run.long_prompt_tokens = Some(read);
            return Ok(run.refuse(
                format!(
                    "FAIL  long prompt of {target} tokens: the server read only {} tokens",
                    thousands(read)
                ),
                "Refused. The server cuts long prompts, so its real window is smaller than it reports.",
                advice::long_prompt_cut(kind),
            ));
        }
        LongPrompt::NotRecalled { read } => {
            run.long_prompt_tokens = Some(read);
            return Ok(run.refuse(
                format!("FAIL  long prompt of {target} tokens: the model did not give back the code word"),
                "Refused. The model loses the start of a long prompt.",
                advice::long_prompt_not_recalled(),
            ));
        }
        LongPrompt::NoUsage => {
            return Ok(run.refuse(
                "FAIL  long prompt: the server does not report how many tokens it read",
                "Refused. The server must report the tokens it reads.",
                advice::long_prompt_no_usage(),
            ));
        }
        LongPrompt::Failed(why) => {
            return Ok(run.refuse(
                format!("FAIL  long prompt of {target} tokens: {why}"),
                "Refused. The server could not answer a long prompt.",
                advice::long_prompt_failed(kind),
            ));
        }
    }

    let local = LocalModel {
        base_url: base,
        model: config.model.clone(),
        context_window: tokens,
        api_key: config.api_key.clone(),
    };
    run.probes = run_probes(config, &local, progress).await?;
    let probes_ok = run.probes_ok();
    if probes_ok == PROBE_COUNT {
        run.report.line(format!(
            "pass  tool calls {probes_ok} of {PROBE_COUNT} parsed"
        ));
    } else {
        let failed = format!(
            "FAIL  tool calls {probes_ok} of {PROBE_COUNT} parsed (all {PROBE_COUNT} needed). {}",
            advice::probe_reasons(&run.probes)
        );
        if advice::agent_did_not_start(&run.probes) {
            return Ok(run.refuse(
                failed,
                "Refused. App Builder could not start its agent, so the model's tool calls were not tested; this is not the model's fault.",
                advice::agent_fault(),
            ));
        }
        return Ok(run.refuse(
            failed,
            "Refused. Unreliable tool calls would break builds part way.",
            advice::probes(kind),
        ));
    }

    let mut passed = 0u32;
    let mut missed = 0u32;
    let too_many_misses = SAMPLE_COUNT - SAMPLES_NEEDED;
    for (index, sample) in qualifying.into_iter().enumerate() {
        let number = u32::try_from(index + 1).unwrap_or(u32::MAX);
        progress.working(&format!(
            "Building qualifying sample {number} of {SAMPLE_COUNT}: {}",
            sample.id
        ));
        let job = SampleJob {
            sample,
            model: local.clone(),
            rounds,
            number,
            of: SAMPLE_COUNT,
        };
        let verdict = build_one(config, build, &job).await;
        progress.working(&format!(
            "Sample {}: {}. {}",
            job.sample.id,
            if verdict.passed { "passed" } else { "missed" },
            verdict.detail
        ));
        if verdict.passed {
            passed += 1;
        } else {
            missed += 1;
        }
        run.samples.push(SampleResult {
            id: job.sample.id,
            category: job.sample.category,
            verdict,
        });
        if missed > too_many_misses {
            break;
        }
    }
    let within = rounds_text(rounds);
    if passed >= SAMPLES_NEEDED {
        run.report.line(format!(
            "pass  qualifying samples {passed} of {SAMPLE_COUNT} in widget mode within {within} ({SAMPLES_NEEDED} needed)"
        ));
        let sentence = format!(
            "Qualified. Passes {passed} of {SAMPLE_COUNT} qualifying samples in widget mode within {within}."
        );
        run.report.line(sentence.clone());
        return Ok(run.finish(true, &sentence, Vec::new()));
    }
    let failed = if run.samples.len() == SAMPLE_COUNT as usize {
        format!(
            "FAIL  qualifying samples {passed} of {SAMPLE_COUNT} in widget mode within {within} ({SAMPLES_NEEDED} needed). {}",
            advice::sample_reasons(&run.samples)
        )
    } else {
        format!(
            "FAIL  qualifying samples {passed} passed and {missed} missed in widget mode within {within} ({SAMPLES_NEEDED} of {SAMPLE_COUNT} needed; stopped, as {SAMPLES_NEEDED} cannot be reached). {}",
            advice::sample_reasons(&run.samples)
        )
    };
    let advice = advice::samples(&run.samples);
    Ok(run.refuse(
        failed,
        &format!(
            "Refused. Too few qualifying samples were built in widget mode within {within}; raise the correction rounds or choose a stronger model."
        ),
        advice,
    ))
}

async fn build_one(config: &QualifyConfig, build: &dyn BuildOne, job: &SampleJob) -> SampleVerdict {
    let limit = config
        .timeouts
        .sample
        .unwrap_or_else(|| Duration::from_mins(15 * (2 + u64::from(job.rounds))));
    let mut verdict = match tokio::time::timeout(limit, build.build_one(job)).await {
        Ok(verdict) => verdict,
        Err(_) => SampleVerdict {
            passed: false,
            rounds_used: job.rounds,
            detail: format!(
                "The build did not end within {} minutes.",
                limit.as_secs() / 60
            ),
        },
    };
    if verdict.passed && verdict.rounds_used > job.rounds {
        verdict.passed = false;
        verdict.detail = format!(
            "It needed {} but the setting allows {}.",
            rounds_text(verdict.rounds_used),
            rounds_text(job.rounds)
        );
    }
    verdict
}
