//! The results of a run and the text that goes back to the model.

use crate::model::{BROWSER_CHECKS, CheckResult, Diagnostic, Status};
use std::fmt::Write as _;

#[derive(Debug, Clone)]
pub struct Report {
    pub results: Vec<CheckResult>,
}

impl Report {
    /// When a check failed, the browser checks that follow are added as not run.
    pub(crate) fn new(mut results: Vec<CheckResult>) -> Self {
        if results.iter().any(|r| r.status == Status::Fail) {
            results.extend(BROWSER_CHECKS.iter().map(|id| CheckResult::not_run(id)));
        }
        Self { results }
    }

    #[must_use]
    pub fn failed(&self) -> usize {
        self.results
            .iter()
            .filter(|r| r.status == Status::Fail)
            .count()
    }

    #[must_use]
    pub fn passed(&self) -> bool {
        self.failed() == 0
    }

    #[must_use]
    pub fn result(&self, id: &str) -> Option<&CheckResult> {
        self.results.iter().find(|r| r.id == id)
    }

    /// The text given to the model, or `None` when every check passed.
    #[must_use]
    pub fn model_text(&self) -> Option<String> {
        self.model_text_with(false)
    }

    #[must_use]
    pub fn model_text_with(&self, short: bool) -> Option<String> {
        if self.passed() {
            return None;
        }
        let mut out = format!(
            "The builder ran the checks on your app: {} of {} failed. {}\n",
            self.failed(),
            self.results.len(),
            if short {
                "Fix this failure, then end your turn."
            } else {
                "Fix every failure below, then end your turn."
            }
        );
        let mut shown = 0;
        for r in &self.results {
            match r.status {
                Status::Pass => {}
                Status::Fail => {
                    if short && shown > 0 {
                        continue;
                    }
                    shown += 1;
                    let _ = write!(out, "\ncheck {}: fail", r.id);
                    for d in &r.diagnostics {
                        let _ = write!(out, "\n{}", line(d));
                    }
                }
                Status::NotRun => {
                    if !short {
                        let _ = write!(out, "\ncheck {}: not run (a check above failed)", r.id);
                    }
                }
            }
        }
        if short && self.failed() > 1 {
            let _ = write!(
                out,
                "\n{} more checks failed; fix this one first.",
                self.failed() - 1
            );
        }
        out.push('\n');
        Some(out)
    }
}

/// `<path>:<line>:<column>: <rule>: <message>`, without the position when there is none.
fn line(d: &Diagnostic) -> String {
    match (d.line, d.column) {
        (Some(l), Some(c)) => format!("{}:{l}:{c}: {}: {}", d.path, d.rule, d.message),
        _ => format!("{}: {}: {}", d.path, d.rule, d.message),
    }
}
