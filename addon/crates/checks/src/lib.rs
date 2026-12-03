//! The static checks of an app bundle against a Home Assistant snapshot, and the text of the
//! failures that goes back to the model. The browser checks belong to the harness; this crate
//! only names them so a failed static check can report them as not run.
//!
//! Inputs are plain data: the bundle as path to bytes, and a [`Snapshot`] the Home Assistant
//! client fills. Nothing here reads a network, a clock or a directory except
//! [`Bundle::read_dir`].
#![deny(clippy::disallowed_methods)]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod app;
mod bundle;
mod calls;
mod entities;
mod html;
mod icons;
mod js;
mod manifest;
mod model;
mod owned;
mod report;
mod services;
mod text;

pub use model::{
    BROWSER_CHECKS, Bundle, CheckResult, Diagnostic, EntityFact, Input, STATIC_CHECKS, Snapshot,
    Status,
};
pub use report::Report;

pub use owned::OwnedCall;

/// Each call the app's owned automations and scripts make when they run, as Home Assistant makes
/// it (`owned::executed_calls`). These calls are Home Assistant's to make, not the page's, so no
/// page test sees them.
#[must_use]
pub fn owned_calls(bundle: &Bundle, catalogue: &manifest_rules::Catalogue) -> Vec<OwnedCall> {
    owned::files(bundle)
        .iter()
        .flat_map(|file| owned::executed_calls(file, catalogue))
        .collect()
}

/// Runs the static checks in the order of `STATIC_CHECKS`. A check that needs a parsed
/// `app.json` is not run when the bundle check could not produce one; if any check fails, the
/// browser checks are reported as not run.
#[must_use]
pub fn run(input: &Input<'_>) -> Report {
    let app = app::load(input.bundle);
    let html = html::scan_all(input.bundle);
    let js = js::analyze_all(input, &html);

    let mut results = vec![CheckResult::new(
        "bundle",
        bundle::check(input, app.as_ref().ok()),
    )];
    let needs_app = |id: &'static str, diags: Option<Vec<Diagnostic>>| match diags {
        Some(d) => CheckResult::new(id, d),
        None => CheckResult::not_run(id),
    };
    let app_ref = app.as_ref().ok();
    results.push(needs_app(
        "manifest",
        app_ref.map(|a| manifest::check(input, a)),
    ));
    results.push(CheckResult::new("html", html.diagnostics()));
    results.push(CheckResult::new("js", js.diagnostics.clone()));
    results.push(needs_app("calls", app_ref.map(|a| calls::check(a, &js))));
    results.push(needs_app(
        "services",
        app_ref.map(|a| services::check(input, a, &js)),
    ));
    results.push(needs_app("owned", app_ref.map(|a| owned::check(input, a))));
    results.push(needs_app(
        "entities",
        app_ref.map(|a| entities::check(input, a, &js)),
    ));
    results.push(CheckResult::new("icons", icons::check(input, &js)));
    Report::new(results)
}
