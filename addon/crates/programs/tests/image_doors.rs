//! Finding 12: the test doors cannot reach the image. The warden's `run` and `serve`, the
//! client's private warden and `AB_WARDEN`, and the fake binaries exist only with the
//! `stand-in` feature; the image builds without it, and its build stops when either binary
//! says it has the feature or the warden takes `run` or `serve`.
#![allow(clippy::disallowed_methods)]

use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(repo().join(rel))
        .unwrap_or_else(|e| panic!("{rel}: {e}"))
        .replace("\r\n", "\n")
}

/// The line before `needle` in `text`, trimmed.
fn line_before<'a>(text: &'a str, needle: &str) -> &'a str {
    let at = text
        .find(needle)
        .unwrap_or_else(|| panic!("{needle} is gone"));
    text[..at].trim_end().lines().last().map_or("", str::trim)
}

#[test]
fn the_image_build_has_no_test_door_and_stops_if_one_appears() {
    let docker = read("addon/Dockerfile");
    let build = docker
        .lines()
        .find(|l| l.contains("cargo build --release"))
        .expect("the image builds the binaries");
    for flag in ["--features", "--all-features", " -F"] {
        assert!(!build.contains(flag), "the image build passes {flag}");
    }
    for check in [
        "for bin in ab-warden app-builder ab-broker; do",
        "*stand-in*) echo \"$bin was built with its stand-in feature: $version\" >&2; exit 1 ;;",
        "for door in \"run /bin/true\" \"held run /bin/true\" \"serve\"; do",
        "if said=\"$(/out/ab-warden $door 2>&1)\"; then echo \"ab-warden took $door\" >&2; exit 1; fi;",
        "\"ab-warden: usage\"*) ;;",
    ] {
        assert!(docker.contains(check), "the image build lost: {check}");
    }

    // The two binaries say what the build checks.
    let warden = read("addon/crates/warden/src/lib.rs");
    for door in [
        "[\"run\", ..]",
        "[handoff::HELD, \"run\", program, rest @ ..]",
        "[\"serve\"]",
    ] {
        assert_eq!(
            line_before(&warden, door),
            "#[cfg(feature = \"stand-in\")]",
            "{door} is not behind the feature"
        );
    }
    assert!(warden.contains("_ => fail(\"usage: ab-warden [--version]\"),"));
    assert!(warden.contains("let stand_in = if cfg!(feature = \"stand-in\") {"));
    // The broker's stand-in user and stand-in Supervisor are the feature's, and it says so.
    let broker = read("addon/crates/broker/src/lib.rs");
    for check in [
        "if !cfg!(feature = \"stand-in\") && uid != programs::BROKER_ID {",
        "if !cfg!(feature = \"stand-in\") && handoff.supervisor_base.is_some() {",
        "let stand_in = if cfg!(feature = \"stand-in\") {",
    ] {
        assert!(broker.contains(check), "the broker lost: {check}");
    }
    let client = read("addon/crates/supervise/src/lib.rs");
    assert!(client.contains("pub const STAND_IN: bool = cfg!(feature = \"stand-in\");"));
    let builder = read("addon/crates/builder/src/main.rs");
    assert!(
        builder.contains("let stand_in = if supervise::STAND_IN { \" stand-in\" } else { \"\" };")
    );

    // The client's private warden and AB_WARDEN are the feature's.
    let conn = read("addon/crates/supervise/src/conn.rs");
    for item in ["fn warden_program() -> PathBuf {", "pub fn use_warden("] {
        assert_eq!(
            line_before(&conn, item),
            "#[cfg(feature = \"stand-in\")]",
            "{item} is not behind the feature"
        );
    }

    // The fake binaries build only with the feature.
    for (manifest, bin) in [
        ("addon/crates/warden/Cargo.toml", "planted-builder"),
        ("addon/crates/supervise/Cargo.toml", "hostile-warden"),
    ] {
        let text = read(manifest);
        let at = text
            .find(&format!("name = \"{bin}\""))
            .unwrap_or_else(|| panic!("{manifest} has no {bin}"));
        let section = &text[at..text[at..].find("\n\n").map_or(text.len(), |e| at + e)];
        assert!(
            section.contains("required-features = [\"stand-in\"]"),
            "{bin} builds without the feature"
        );
    }
}
