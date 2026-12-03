//! Every check against known-good and known-bad bundles under `tests/fixtures/`.
//!
//! `good/<name>/` is a whole bundle that must pass every check. `bad/<check>/<rule>[--variant]/`
//! holds files laid over `good/laundry/`: it must fail `<check>` with a diagnostic of `<rule>`,
//! and fail no other check except those named in its `_also` file. `_delete` lists base files to
//! remove and `snapshot.json` replaces the shared snapshot; neither is part of the bundle.
#![allow(clippy::disallowed_methods)]

#[path = "../../../test-support/read_bundle.rs"]
mod read_bundle_support;
use read_bundle_support::read_bundle;

use checks::{Bundle, Input, Report, STATIC_CHECKS, Snapshot, Status, run};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn snapshot(path: &Path) -> Snapshot {
    let text = fs::read_to_string(path).expect("snapshot is readable");
    serde_json::from_str(&text).expect("snapshot parses")
}

/// The names in the SDK's icon set.
fn icons() -> BTreeSet<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../sdk/icons/icons.json");
    let text = fs::read_to_string(path).expect("icons.json is readable");
    let map: BTreeMap<String, serde_json::Value> =
        serde_json::from_str(&text).expect("icons parse");
    map.into_keys().collect()
}

fn subdirs(path: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(path)
        .expect("fixture folder")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs
}

fn name(path: &Path) -> String {
    path.file_name()
        .expect("name")
        .to_string_lossy()
        .into_owned()
}

fn run_with(bundle: &Bundle, snap: &Snapshot) -> Report {
    let icons = icons();
    run(&Input {
        bundle,
        snapshot: snap,
        icons: &icons,
    })
}

fn failed_ids(report: &Report) -> BTreeSet<String> {
    report
        .results
        .iter()
        .filter(|r| r.status == Status::Fail)
        .map(|r| r.id.to_string())
        .collect()
}

#[test]
fn known_good_bundles_pass_every_check() {
    let snap = snapshot(&dir().join("snapshot.json"));
    let goods = subdirs(&dir().join("good"));
    assert!(goods.len() >= 4, "expected the good bundles");
    for good in goods {
        let report = run_with(&read_bundle(&good).expect("bundle"), &snap);
        assert!(
            report.passed(),
            "good/{} failed:\n{}",
            name(&good),
            report.model_text().unwrap_or_default()
        );
        assert_eq!(report.results.len(), STATIC_CHECKS.len());
        assert!(report.results.iter().all(|r| r.status == Status::Pass));
        assert!(report.model_text().is_none());
    }
}

fn overlay(base: &Bundle, over: &Path, snap: Snapshot) -> (Bundle, Snapshot, BTreeSet<String>) {
    let mut files = base.files.clone();
    let mut snap = snap;
    let mut also = BTreeSet::new();
    for (path, bytes) in read_bundle(over).expect("overlay").files {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        match path.as_str() {
            "_delete" => text.lines().filter(|l| !l.is_empty()).for_each(|l| {
                assert!(files.remove(l).is_some(), "{l} is not in the base bundle");
            }),
            "_also" => also.extend(text.lines().filter(|l| !l.is_empty()).map(str::to_string)),
            "snapshot.json" => snap = serde_json::from_str(&text).expect("snapshot overlay"),
            _ => {
                files.insert(path, bytes);
            }
        }
    }
    (Bundle::new(files), snap, also)
}

#[test]
fn known_bad_bundles_fail_the_check_and_rule_they_are_named_for() {
    let base = read_bundle(&dir().join("good/laundry")).expect("base bundle");
    let mut problems = Vec::new();
    let mut seen: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut cases = 0;
    for check_dir in subdirs(&dir().join("bad")) {
        let check = name(&check_dir);
        for case_dir in subdirs(&check_dir) {
            let case = name(&case_dir);
            cases += 1;
            let rule = case.split("--").next().expect("rule").to_string();
            let (bundle, snap, also) =
                overlay(&base, &case_dir, snapshot(&dir().join("snapshot.json")));
            let report = run_with(&bundle, &snap);
            let label = format!("bad/{check}/{case}");
            let hit = report
                .result(&check)
                .filter(|r| r.status == Status::Fail)
                .is_some_and(|r| r.diagnostics.iter().any(|d| d.rule == rule));
            if !hit {
                problems.push(format!(
                    "{label}: expected check {check} to fail with rule {rule}\n{}",
                    report
                        .model_text()
                        .unwrap_or_else(|| "(every check passed)".into())
                ));
                continue;
            }
            let mut want: BTreeSet<String> = also;
            want.insert(check.clone());
            let got = failed_ids(&report);
            if got != want {
                problems.push(format!(
                    "{label}: failed {got:?}, expected {want:?}\n{}",
                    report.model_text().unwrap_or_default()
                ));
            }
            let text = report.model_text().expect("a failure has text");
            assert!(text.contains(&format!("check {check}: fail")), "{label}");
            assert!(text.contains(&format!("{rule}: ")), "{label}");
            seen.entry(check.clone()).or_default().insert(rule);
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
    assert!(cases >= 120, "only {cases} bad bundles ran");

    // Every static check and every js rule has a bad bundle.
    for id in STATIC_CHECKS {
        assert!(seen.contains_key(*id), "no bad bundle for check {id}");
    }
    for rule in [
        "parse",
        "semantic",
        "no-undef",
        "no-network",
        "no-storage",
        "no-eval",
        "no-navigation",
        "no-webrtc",
        "no-frames",
        "no-document-write",
        "no-worklets",
        "no-dynamic-import",
        "import-path",
        "literal-call",
    ] {
        assert!(
            seen["js"].contains(rule),
            "no bad bundle for js rule {rule}"
        );
    }
}

#[test]
fn a_failure_reports_the_browser_checks_as_not_run_and_reads_as_section_12_says() {
    let snap = snapshot(&dir().join("snapshot.json"));
    let base = read_bundle(&dir().join("good/laundry")).expect("base bundle");
    let mut files = base.files;
    files.remove("index.html");
    let report = run_with(&Bundle::new(files), &snap);
    let text = report.model_text().expect("text");
    let want = "The builder ran the checks on your app: 1 of 17 failed. Fix every failure below, then end your turn.\n\
\n\
check bundle: fail\n\
index.html: layout: the bundle has no index.html\n\
check render_phone: not run (a check above failed)\n\
check render_desktop: not run (a check above failed)\n\
check render_unavailable: not run (a check above failed)\n\
check render_empty: not run (a check above failed)\n\
check render_long_names: not run (a check above failed)\n\
check render_budget: not run (a check above failed)\n\
check accessibility: not run (a check above failed)\n\
check acceptance: not run (a check above failed)\n";
    assert_eq!(text, want);
}

#[test]
fn short_output_shows_one_failure_and_counts_the_rest() {
    let snap = snapshot(&dir().join("snapshot.json"));
    let base = read_bundle(&dir().join("good/laundry")).expect("base bundle");
    let mut files = base.files;
    files.remove("index.html");
    files.insert("extra.js".into(), b"fetch('/x');\n".to_vec());
    let report = run_with(&Bundle::new(files), &snap);
    assert!(report.failed() >= 2);
    let text = report.model_text_with(true).unwrap();
    assert!(text.contains("check bundle: fail"), "{text}");
    assert!(!text.contains("check js: fail"), "{text}");
    assert!(
        text.contains(&format!(
            "{} more checks failed; fix this one first.",
            report.failed() - 1
        )),
        "{text}"
    );
    assert!(text.contains("index.html: layout:"), "{text}");
}

#[test]
fn diagnostics_carry_the_line_and_column_of_the_finding() {
    let snap = snapshot(&dir().join("snapshot.json"));
    let base = read_bundle(&dir().join("good/laundry")).expect("base bundle");
    let mut files = base.files;
    files.insert(
        "extra.js".into(),
        b"const a = 1;\n  export const r = fetch('/x');\n".to_vec(),
    );
    let report = run_with(&Bundle::new(files), &snap);
    let text = report.model_text().expect("text");
    assert!(
        text.contains("extra.js:2:20: no-network: "),
        "unexpected text:\n{text}"
    );
}

#[test]
fn a_missing_app_json_leaves_the_checks_that_need_it_not_run() {
    let snap = snapshot(&dir().join("snapshot.json"));
    let base = read_bundle(&dir().join("good/laundry")).expect("base bundle");
    let mut files = base.files;
    files.remove("app.json");
    let report = run_with(&Bundle::new(files), &snap);
    for id in ["manifest", "calls", "services", "owned", "entities"] {
        assert_eq!(report.result(id).expect(id).status, Status::NotRun, "{id}");
    }
    for id in ["html", "js", "icons"] {
        assert_eq!(report.result(id).expect(id).status, Status::Pass, "{id}");
    }
    assert_eq!(
        report.result("bundle").expect("bundle").status,
        Status::Fail
    );
}

#[test]
fn limits_names_and_encoding_are_enforced() {
    let snap = snapshot(&dir().join("snapshot.json"));
    let base = read_bundle(&dir().join("good/laundry")).expect("base bundle");
    let diag_rules = |files: BTreeMap<String, Vec<u8>>| -> BTreeSet<String> {
        let report = run_with(&Bundle::new(files), &snap);
        report
            .result("bundle")
            .expect("bundle")
            .diagnostics
            .iter()
            .map(|d| d.rule.clone())
            .collect()
    };

    let mut many = base.files.clone();
    for i in 0..64 {
        many.insert(format!("f{i}.txt"), vec![b'x']);
    }
    assert!(diag_rules(many).contains("limits"));

    let mut big = base.files.clone();
    big.insert("big.png".into(), vec![0; (1 << 20) + 1]);
    assert!(diag_rules(big).contains("limits"));

    let mut total = base.files.clone();
    for i in 0..5 {
        total.insert(format!("blob{i}.png"), vec![0; 1 << 20]);
    }
    assert!(diag_rules(total).contains("limits"));

    let mut binary = base.files.clone();
    binary.insert("bad.js".into(), vec![0xff, 0xfe, 0x00]);
    assert!(diag_rules(binary).contains("encoding"));

    let mut dots = base.files.clone();
    dots.insert("a/../b.js".into(), b"export const b = 1;\n".to_vec());
    assert!(diag_rules(dots).contains("names"));

    let mut built = base.files.clone();
    built.insert(".build/page.html".into(), vec![0xff]);
    assert!(
        diag_rules(built).is_empty(),
        "the builder's own .build/ files are not checked"
    );
}
