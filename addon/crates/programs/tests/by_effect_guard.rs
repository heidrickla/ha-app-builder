//! Finding 5: the by-effect test of the privilege split cannot leave the gate unnoticed. It
//! exists, it is not ignored or compiled out, its crate is a workspace member, the gate runs the
//! whole workspace with nothing filtered and with skipping refused, and its probe list is the
//! one the design names in docs/architecture.md.
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const TEST: &str = "a_planted_builder_reaches_only_what_the_split_still_leaves_open";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(repo().join(rel))
        .unwrap_or_else(|e| panic!("{rel}: {e}"))
        .replace("\r\n", "\n")
}

/// The names in the `REQUIRED` table of the by-effect test.
fn required(source: &str) -> BTreeSet<String> {
    let start = source
        .find("const REQUIRED: &[(&str, Probe)] = &[")
        .expect("the by-effect test has its REQUIRED table");
    let body = &source[start..];
    let body = &body[..body.find("];").expect("the table ends")];
    body.lines()
        .filter_map(|l| l.trim().strip_prefix("(\""))
        .filter_map(|l| l.split('"').next())
        .map(str::to_owned)
        .collect()
}

/// The probes the design names: the backquoted names of the line that starts with
/// `By-effect probes:` in section 2.
fn designed(doc: &str) -> BTreeSet<String> {
    let line = doc
        .lines()
        .find(|l| l.starts_with("By-effect probes:"))
        .expect("docs/architecture.md lists the by-effect probes");
    line.split('`')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_by_effect_test_runs_in_the_gate_with_every_probe_the_design_names() {
    let source = read("addon/crates/warden/tests/by_effect.rs");
    let at = source
        .find(&format!("fn {TEST}()"))
        .unwrap_or_else(|| panic!("by_effect.rs has no {TEST}"));
    let attrs: Vec<&str> = source[..at]
        .lines()
        .rev()
        .take_while(|l| l.trim_start().starts_with("#[") || l.trim_start().starts_with("///"))
        .map(str::trim)
        .filter(|l| l.starts_with("#["))
        .collect();
    assert_eq!(attrs, ["#[test]"], "{TEST} carries {attrs:?}");
    for word in ["#[ignore", "#![cfg", "#[cfg(", "cfg_attr("] {
        assert!(!source.contains(word), "by_effect.rs holds {word}");
    }

    let manifest = read("addon/Cargo.toml");
    assert!(
        manifest.contains("\"crates/warden\""),
        "the warden is not a workspace member"
    );
    let nextest = read("addon/.config/nextest.toml");
    assert!(
        !nextest.contains("default-filter"),
        "a nextest default filter could leave the test out"
    );
    let workflow = read(".gitea/workflows/addon.yml");
    assert!(
        workflow.contains("AB_REQUIRE_CHROMIUM: 1"),
        "the gate must refuse a test that skips for want of root"
    );
    let runs: Vec<&str> = workflow
        .lines()
        .filter(|l| l.contains("cargo nextest run") || l.contains("nextest.sh"))
        .collect();
    assert_eq!(
        runs,
        [
            "        run: sh addon/test-support/nextest.sh --manifest-path addon/Cargo.toml --locked --workspace"
        ],
        "the gate's nextest run must be the whole workspace, unfiltered, through the test script"
    );
    // The script runs nextest with nothing added but --no-fail-fast, under an init that reaps,
    // and as root only with the add-on's capabilities.
    let script = read("addon/test-support/nextest.sh");
    let runs: Vec<&str> = script
        .lines()
        .filter(|l| l.contains("cargo nextest run"))
        .collect();
    assert_eq!(runs, [r#"exec cargo nextest run --no-fail-fast "$@""#]);
    let execs: Vec<&str> = script
        .lines()
        .filter(|l| l.starts_with("    exec ") || l.starts_with("exec env"))
        .collect();
    assert_eq!(execs.len(), 2, "{execs:?}");
    for line in &execs {
        assert!(line.contains("tini -s -- sh -c \"$run\""), "{line}");
    }
    assert!(
        execs[0].contains("setpriv --bounding-set \"$caps\" --inh-caps -all"),
        "root runs without the add-on's capabilities: {}",
        execs[0]
    );

    let have = required(&source);
    let want = designed(&read("docs/architecture.md"));
    assert!(want.len() >= 20, "the doc's list is short: {want:?}");
    assert_eq!(
        have, want,
        "the by-effect REQUIRED table and the design's list differ"
    );
}

#[test]
fn the_guard_reads_the_table_and_the_list() {
    let source = "const REQUIRED: &[(&str, Probe)] = &[\n    (\"a\", Probe::Measured),\n    // note\n    (\"b-c\", Probe::At(Step::C)),\n];\n(\"d\", x)";
    assert_eq!(required(source), BTreeSet::from(["a".into(), "b-c".into()]));
    let doc = "x\nBy-effect probes: `a` (now), `b-c`.\n";
    assert_eq!(designed(doc), BTreeSet::from(["a".into(), "b-c".into()]));
}
