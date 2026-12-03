//! The class test for "root acting on a path a lower user controls" (architecture section 2).
//!
//! The mechanism: only `rootfs`, `protocol`, `supervise` and `warden` may call the standard file,
//! socket and process APIs. Two things refuse them everywhere else, and this test keeps both
//! whole from what cargo and the sources say, not from lists of paths:
//!
//! - clippy, with `disallowed_methods` and `disallowed_types` at deny in the workspace lints and
//!   `addon/clippy.toml` as the one configuration, for methods and functions on types;
//! - a source scan that refuses whole modules by prefix (`std::fs`, `tokio::fs`, `std::process`,
//!   the Unix sockets, `nix`, `rustix`, `libc`, `tempfile`, `portable_pty`, `filedescriptor`), so
//!   a function added to one of them tomorrow is covered without a list.
//!
//! The test checks that:
//!
//! - every package's lints are the workspace's, except the four crates, which differ in
//!   those two lints and in nothing else;
//! - no attribute anywhere allows a lint group that holds a refused call, and the two lints are
//!   allowed only in test targets, in unit-test builds and in the four crates;
//! - there is one clippy configuration, and nothing points clippy at another;
//! - no text in a `.rs` file of the add-on or `tools/`, whatever its spelling, allows a refusing
//!   lint outside the places above (this covers a `macro_rules!` body and the singular lint
//!   name), and nothing but the gate script and the CI workflows names the variable that points
//!   clippy at a configuration directory (a build script and a cargo config included);
//! - the shipping source of every package but the four, from the crate roots that `cargo
//!   metadata` lists, names no refused module;
//! - only the four crates depend on the system libraries, and `tempfile` is a dev-dependency
//!   elsewhere;
//! - `clippy.toml` lists exactly the calls of the table below, and clippy refuses each in a
//!   generated crate.
#![allow(clippy::disallowed_methods)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use proc_macro2::{TokenStream, TokenTree};
use serde_json::Value;
use syn::punctuated::Punctuated;
use syn::visit::Visit;
use syn::visit_mut::VisitMut;
use syn::{AttrStyle, Attribute, Item, Meta, Token, UseTree};

/// The crates that implement the rule and so call the standard APIs.
const IMPLEMENTS_THE_RULE: [&str; 4] = ["rootfs", "protocol", "supervise", "warden"];

/// The lints that refuse the calls.
const REFUSING_LINTS: [&str; 2] = ["clippy::disallowed_methods", "clippy::disallowed_types"];

/// Names that allow the refusing lints along with others.
const LINT_GROUPS: [&str; 3] = ["clippy::all", "clippy::style", "warnings"];

/// Modules and crates whose every item is refused outside the four crates. A segment ending in
/// `*` matches any name that starts so.
const REFUSED_PREFIXES: &[&[&str]] = &[
    &["std", "fs"],
    &["std", "os", "unix", "fs"],
    &["std", "os", "unix", "net"],
    &["std", "process"],
    &["std", "env", "set_current_dir"],
    &["tokio", "fs"],
    &["tokio", "process"],
    &["tokio", "net", "Unix*"],
    &["tokio", "net", "unix"],
    &["nix"],
    &["rustix"],
    &["libc"],
    &["tempfile"],
    &["portable_pty"],
    &["filedescriptor"],
    &["gix"],
];

/// Items under a refused prefix that start nothing and open nothing: a process id, an exit code,
/// the handles of a child that `supervise` started, and the types of `gix` that the store reads
/// a repository through (the calls that name a path are in `clippy.toml`).
const HARMLESS: &[&[&str]] = &[
    &["std", "process", "ExitCode"],
    &["std", "process", "id"],
    &["tokio", "process", "ChildStdin"],
    &["tokio", "process", "ChildStdout"],
    &["tokio", "process", "ChildStderr"],
    &["gix", "ObjectId"],
    &["gix", "Tree"],
    &["gix", "Commit"],
    &["gix", "Repository"],
    &["gix", "bstr", "ByteSlice"],
    &["gix", "objs", "Kind"],
    &["gix", "objs", "tree", "EntryKind"],
    &["gix", "refs", "transaction", "PreviousValue"],
    &["gix", "date", "Time"],
    &["gix", "date", "parse", "TimeBuf"],
    &["gix", "actor", "Signature"],
];

/// Binaries that only the tests run (a fake agent CLI); the image never builds them. A binary
/// outside this list is shipping source wherever its file lies.
const TEST_HELPER_BINS: &[(&str, &str)] = &[
    ("agents", "fake-claude"),
    ("agents", "fake-codex"),
    ("qualify", "fake-codex-probe"),
    ("warden", "planted-builder"),
];

/// Build scripts that read the source tree while cargo builds. They run on the build host and
/// are not part of the add-on.
const BUILD_SCRIPTS_OF_THE_SOURCE_TREE: &[&str] = &["harness"];

/// The kinds of target that make code the add-on runs, or runs at build time.
const SHIPPING_KINDS: [&str; 8] = [
    "lib",
    "rlib",
    "dylib",
    "cdylib",
    "staticlib",
    "proc-macro",
    "bin",
    "custom-build",
];

/// Crates that give a process reach into the system.
const SYSTEM_CRATES: [&str; 5] = ["nix", "rustix", "libc", "portable_pty", "filedescriptor"];

/// One row per refused call: the path `clippy.toml` lists and a statement that calls it. A path
/// outside the standard library cannot be called in a crate with no dependencies, so its row
/// carries no statement and is only checked against `clippy.toml`.
const REFUSED: &[(&str, &str)] = &[
    ("std::fs::read", r#"let _ = std::fs::read("x");"#),
    (
        "std::fs::read_to_string",
        r#"let _ = std::fs::read_to_string("x");"#,
    ),
    ("std::fs::write", r#"let _ = std::fs::write("x", "y");"#),
    (
        "std::fs::create_dir",
        r#"let _ = std::fs::create_dir("x");"#,
    ),
    (
        "std::fs::create_dir_all",
        r#"let _ = std::fs::create_dir_all("x");"#,
    ),
    (
        "std::fs::remove_file",
        r#"let _ = std::fs::remove_file("x");"#,
    ),
    (
        "std::fs::remove_dir",
        r#"let _ = std::fs::remove_dir("x");"#,
    ),
    (
        "std::fs::remove_dir_all",
        r#"let _ = std::fs::remove_dir_all("x");"#,
    ),
    ("std::fs::read_dir", r#"let _ = std::fs::read_dir("x");"#),
    ("std::fs::metadata", r#"let _ = std::fs::metadata("x");"#),
    (
        "std::fs::symlink_metadata",
        r#"let _ = std::fs::symlink_metadata("x");"#,
    ),
    (
        "std::fs::canonicalize",
        r#"let _ = std::fs::canonicalize("x");"#,
    ),
    ("std::fs::rename", r#"let _ = std::fs::rename("x", "y");"#),
    ("std::fs::copy", r#"let _ = std::fs::copy("x", "y");"#),
    (
        "std::fs::hard_link",
        r#"let _ = std::fs::hard_link("x", "y");"#,
    ),
    ("std::fs::read_link", r#"let _ = std::fs::read_link("x");"#),
    (
        "std::fs::set_permissions",
        r#"let _ = std::fs::set_permissions("x", std::fs::metadata(".").unwrap().permissions());"#,
    ),
    (
        "std::fs::soft_link",
        r#"#[allow(deprecated)] let _ = std::fs::soft_link("x", "y");"#,
    ),
    ("std::fs::exists", r#"let _ = std::fs::exists("x");"#),
    (
        "std::fs::File::open",
        r#"let _ = std::fs::File::open("x");"#,
    ),
    (
        "std::fs::File::create",
        r#"let _ = std::fs::File::create("x");"#,
    ),
    (
        "std::fs::File::create_new",
        r#"let _ = std::fs::File::create_new("x");"#,
    ),
    (
        "std::fs::File::options",
        "let _ = std::fs::File::options();",
    ),
    (
        "std::fs::OpenOptions::open",
        r#"let _ = std::fs::OpenOptions::new().read(true).open("x");"#,
    ),
    (
        "std::fs::DirBuilder::create",
        r#"let _ = std::fs::DirBuilder::new().create("x");"#,
    ),
    (
        "std::path::Path::exists",
        r#"let _ = std::path::Path::new("x").exists();"#,
    ),
    (
        "std::path::Path::try_exists",
        r#"let _ = std::path::Path::new("x").try_exists();"#,
    ),
    (
        "std::path::Path::is_file",
        r#"let _ = std::path::Path::new("x").is_file();"#,
    ),
    (
        "std::path::Path::is_dir",
        r#"let _ = std::path::Path::new("x").is_dir();"#,
    ),
    (
        "std::path::Path::is_symlink",
        r#"let _ = std::path::Path::new("x").is_symlink();"#,
    ),
    (
        "std::path::Path::metadata",
        r#"let _ = std::path::Path::new("x").metadata();"#,
    ),
    (
        "std::path::Path::symlink_metadata",
        r#"let _ = std::path::Path::new("x").symlink_metadata();"#,
    ),
    (
        "std::path::Path::canonicalize",
        r#"let _ = std::path::Path::new("x").canonicalize();"#,
    ),
    (
        "std::path::Path::read_dir",
        r#"let _ = std::path::Path::new("x").read_dir();"#,
    ),
    (
        "std::path::Path::read_link",
        r#"let _ = std::path::Path::new("x").read_link();"#,
    ),
    (
        "std::os::unix::fs::chown",
        r#"let _ = std::os::unix::fs::chown("x", None, None);"#,
    ),
    (
        "std::os::unix::fs::lchown",
        r#"let _ = std::os::unix::fs::lchown("x", None, None);"#,
    ),
    (
        "std::os::unix::fs::fchown",
        "let _ = std::os::unix::fs::fchown(std::io::stdin(), None, None);",
    ),
    (
        "std::os::unix::fs::symlink",
        r#"let _ = std::os::unix::fs::symlink("x", "y");"#,
    ),
    (
        "std::os::unix::fs::chroot",
        r#"let _ = std::os::unix::fs::chroot("x");"#,
    ),
    (
        "std::env::set_current_dir",
        r#"let _ = std::env::set_current_dir("x");"#,
    ),
    (
        "std::os::unix::net::UnixListener::bind",
        r#"let _ = std::os::unix::net::UnixListener::bind("x");"#,
    ),
    (
        "std::os::unix::net::UnixStream::connect",
        r#"let _ = std::os::unix::net::UnixStream::connect("x");"#,
    ),
    (
        "std::os::unix::net::UnixDatagram::bind",
        r#"let _ = std::os::unix::net::UnixDatagram::bind("x");"#,
    ),
    (
        "std::process::Command::new",
        r#"let _ = std::process::Command::new("x");"#,
    ),
    ("tokio::fs::read", ""),
    ("tokio::fs::read_to_string", ""),
    ("tokio::fs::write", ""),
    ("tokio::fs::create_dir", ""),
    ("tokio::fs::create_dir_all", ""),
    ("tokio::fs::remove_file", ""),
    ("tokio::fs::remove_dir", ""),
    ("tokio::fs::remove_dir_all", ""),
    ("tokio::fs::read_dir", ""),
    ("tokio::fs::metadata", ""),
    ("tokio::fs::symlink_metadata", ""),
    ("tokio::fs::canonicalize", ""),
    ("tokio::fs::rename", ""),
    ("tokio::fs::copy", ""),
    ("tokio::fs::hard_link", ""),
    ("tokio::fs::read_link", ""),
    ("tokio::fs::set_permissions", ""),
    ("tokio::fs::symlink", ""),
    ("tokio::fs::try_exists", ""),
    ("tokio::fs::File::open", ""),
    ("tokio::fs::File::create", ""),
    ("tokio::fs::File::create_new", ""),
    ("tokio::fs::OpenOptions::open", ""),
    ("tokio::fs::DirBuilder::create", ""),
    ("tokio::net::UnixListener::bind", ""),
    ("tokio::net::UnixStream::connect", ""),
    ("tokio::net::UnixDatagram::bind", ""),
    ("tokio::process::Command::new", ""),
    ("portable_pty::SlavePty::spawn_command", ""),
    ("chromiumoxide::browser::Browser::launch", ""),
    (
        "chromiumoxide::page::Page::save_screenshot",
        r#"let _ = |p: &chromiumoxide::page::Page| { let _ = p.save_screenshot(chromiumoxide::page::ScreenshotParams::default(), "x"); };"#,
    ),
    (
        "chromiumoxide::page::Page::save_pdf",
        r#"let _ = |p: &chromiumoxide::page::Page| { let _ = p.save_pdf(unreachable!(), "x"); };"#,
    ),
    (
        "chromiumoxide::element::Element::save_screenshot",
        r#"let _ = |e: &chromiumoxide::element::Element| { let _ = e.save_screenshot(unreachable!(), "x"); };"#,
    ),
    (
        "chromiumoxide::async_process::Command::new",
        r#"let _ = chromiumoxide::async_process::Command::new("x");"#,
    ),
    ("gix::open", r#"let _ = gix::open("x");"#),
    (
        "gix::open_opts",
        r#"let _ = gix::open_opts("x", Default::default());"#,
    ),
    (
        "gix::open_with_environment_overrides",
        r#"let _ = gix::open_with_environment_overrides("x");"#,
    ),
    ("gix::init", r#"let _ = gix::init("x");"#),
    ("gix::init_bare", r#"let _ = gix::init_bare("x");"#),
    ("gix::discover", r#"let _ = gix::discover("x");"#),
    (
        "gix::discover_opts",
        r#"let _ = gix::discover_opts("x", Default::default(), Default::default());"#,
    ),
    (
        "gix::discover_with_environment_overrides",
        r#"let _ = gix::discover_with_environment_overrides("x");"#,
    ),
    (
        "gix::discover_with_environment_overrides_opts",
        r#"let _ = gix::discover_with_environment_overrides_opts("x", Default::default(), Default::default());"#,
    ),
    (
        "gix::prepare_clone",
        r#"let _ = gix::prepare_clone("https://x", "y");"#,
    ),
    (
        "gix::prepare_clone_bare",
        r#"let _ = gix::prepare_clone_bare("https://x", "y");"#,
    ),
    (
        "gix::config",
        r"let _ = gix::config(None, &Default::default());",
    ),
    (
        "gix::ThreadSafeRepository::open",
        r#"let _ = gix::ThreadSafeRepository::open("x");"#,
    ),
    (
        "gix::ThreadSafeRepository::open_opts",
        r#"let _ = gix::ThreadSafeRepository::open_opts("x", Default::default());"#,
    ),
    (
        "gix::ThreadSafeRepository::open_with_environment_overrides",
        r#"let _ = gix::ThreadSafeRepository::open_with_environment_overrides("x", |options, _| options);"#,
    ),
    (
        "gix::ThreadSafeRepository::init",
        r#"let _ = gix::ThreadSafeRepository::init("x", gix::create::Kind::Bare, Default::default());"#,
    ),
    (
        "gix::ThreadSafeRepository::init_opts",
        r#"let _ = gix::ThreadSafeRepository::init_opts("x", gix::create::Kind::Bare, Default::default(), Default::default());"#,
    ),
    (
        "gix::ThreadSafeRepository::discover",
        r#"let _ = gix::ThreadSafeRepository::discover("x");"#,
    ),
    (
        "gix::ThreadSafeRepository::discover_opts",
        r#"let _ = gix::ThreadSafeRepository::discover_opts("x", Default::default(), |options, _| options);"#,
    ),
    (
        "gix::ThreadSafeRepository::discover_with_environment_overrides",
        r#"let _ = gix::ThreadSafeRepository::discover_with_environment_overrides("x");"#,
    ),
    (
        "gix::ThreadSafeRepository::discover_with_environment_overrides_opts",
        r#"let _ = gix::ThreadSafeRepository::discover_with_environment_overrides_opts("x", Default::default(), |options, _| options);"#,
    ),
    (
        "gix::open::Options::discover",
        r#"let _ = |o: gix::open::Options| { let _ = o.discover("x"); };"#,
    ),
    (
        "gix::open::Options::discover_with_environment_overrides",
        r#"let _ = |o: gix::open::Options| { let _ = o.discover_with_environment_overrides("x"); };"#,
    ),
    (
        "gix::open::Options::open",
        r#"let _ = |o: gix::open::Options| { let _ = o.open("x"); };"#,
    ),
    (
        "gix::Repository::set_workdir",
        r"let _ = |r: &mut gix::Repository| { let _ = r.set_workdir(None::<std::path::PathBuf>); };",
    ),
    (
        "gix::Repository::config_file_mut",
        r#"let _ = |r: &gix::Repository| { let _ = r.config_file_mut("x"); };"#,
    ),
    (
        "gix::Repository::interpolate_path",
        r#"let _ = |r: &gix::Repository| { let _ = r.interpolate_path("x"); };"#,
    ),
    // Behind features of reqwest and gix that the add-on does not enable, so no probe can call them.
    ("reqwest::multipart::Form::file", ""),
    ("reqwest::multipart::Part::file", ""),
    ("reqwest::blocking::multipart::Form::file", ""),
    ("reqwest::blocking::multipart::Part::file", ""),
    ("gix::Repository::fsmonitor_daemon_execute", ""),
    ("gix::Repository::add_worktree", ""),
    ("gix::Repository::prepare_add_worktree", ""),
    ("gix::Repository::remove_worktree", ""),
    ("gix::Repository::prepare_remove_worktree", ""),
    ("gix::AttributeStack::at_path", ""),
    ("gix::filter::Pipeline::convert_to_git", ""),
    ("gix::clone::PrepareFetch::new", ""),
    ("tokio::task::spawn_blocking", ""),
    ("tokio::task::block_in_place", ""),
    ("tokio::runtime::Handle::spawn_blocking", ""),
    ("tempfile::tempdir", ""),
    ("tempfile::tempdir_in", ""),
    ("tempfile::tempfile", ""),
    ("tempfile::tempfile_in", ""),
    ("tempfile::spooled_tempfile", ""),
    ("tempfile::spooled_tempfile_in", ""),
    ("tempfile::Builder::tempdir", ""),
    ("tempfile::Builder::tempdir_in", ""),
    ("tempfile::Builder::tempfile", ""),
    ("tempfile::Builder::tempfile_in", ""),
    ("tempfile::TempDir::new", ""),
    ("tempfile::TempDir::new_in", ""),
    ("tempfile::TempDir::with_prefix", ""),
    ("tempfile::TempDir::with_prefix_in", ""),
    ("tempfile::TempDir::with_suffix", ""),
    ("tempfile::TempDir::with_suffix_in", ""),
    ("tempfile::NamedTempFile::new", ""),
    ("tempfile::NamedTempFile::new_in", ""),
    ("tempfile::NamedTempFile::with_prefix", ""),
    ("tempfile::NamedTempFile::with_prefix_in", ""),
    ("tempfile::NamedTempFile::with_suffix", ""),
    ("tempfile::NamedTempFile::with_suffix_in", ""),
];

// ---- the workspace, from cargo and from disk ----

fn addon_dir() -> PathBuf {
    // The runtime value, so a copy of the tree is read as that copy.
    let manifest =
        std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| env!("CARGO_MANIFEST_DIR").into());
    fs::canonicalize(Path::new(&manifest).join("../..")).unwrap()
}

fn shown(path: &Path) -> String {
    path.strip_prefix(addon_dir())
        .unwrap_or(path)
        .display()
        .to_string()
}

struct Target {
    name: String,
    kinds: Vec<String>,
    src: PathBuf,
}

struct Dep {
    name: String,
    kind: Option<String>,
}

struct Package {
    name: String,
    dir: PathBuf,
    manifest: PathBuf,
    targets: Vec<Target>,
    deps: Vec<Dep>,
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Every package of the add-on workspace, with every target, from `cargo metadata`.
fn packages() -> &'static Vec<Package> {
    static PACKAGES: OnceLock<Vec<Package>> = OnceLock::new();
    PACKAGES.get_or_init(|| {
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let out = Command::new(cargo)
            .args([
                "metadata",
                "--format-version",
                "1",
                "--no-deps",
                "--offline",
            ])
            .arg("--manifest-path")
            .arg(addon_dir().join("Cargo.toml"))
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let meta: Value = serde_json::from_slice(&out.stdout).unwrap();
        let mut found: Vec<Package> = meta["packages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                let manifest = PathBuf::from(p["manifest_path"].as_str().unwrap());
                Package {
                    name: p["name"].as_str().unwrap().to_owned(),
                    dir: manifest.parent().unwrap().to_path_buf(),
                    manifest,
                    targets: p["targets"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|t| Target {
                            name: t["name"].as_str().unwrap().to_owned(),
                            kinds: strings(&t["kind"]),
                            src: PathBuf::from(t["src_path"].as_str().unwrap()),
                        })
                        .collect(),
                    deps: p["dependencies"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|d| Dep {
                            name: d["name"].as_str().unwrap().replace('-', "_"),
                            kind: d["kind"].as_str().map(str::to_owned),
                        })
                        .collect(),
                }
            })
            .collect();
        found.sort_by(|a, b| a.name.cmp(&b.name));
        assert!(found.len() >= 11, "cargo metadata lists too few packages");
        found
    })
}

fn skipped_dir(name: &str) -> bool {
    matches!(name, "target" | ".git" | "node_modules")
}

fn files_under(dir: &Path, keep: &dyn Fn(&Path) -> bool, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if !skipped_dir(&path.file_name().unwrap().to_string_lossy()) {
                files_under(&path, keep, out);
            }
        } else if keep(&path) {
            out.push(path);
        }
    }
    out.sort();
}

fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    files_under(dir, &|p| p.extension().is_some_and(|e| e == "rs"), &mut out);
    out
}

fn is_implementing(name: &str) -> bool {
    IMPLEMENTS_THE_RULE.contains(&name)
}

// ---- lints tables ----

/// `tool.lint` to its level, from a `[lints]`-shaped table.
fn flatten_lints(table: &toml::Table) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (tool, lints) in table {
        let Some(lints) = lints.as_table() else {
            continue;
        };
        for (lint, value) in lints {
            let level = match value {
                toml::Value::String(level) => level.clone(),
                toml::Value::Table(t) => t
                    .get("level")
                    .and_then(toml::Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                other => other.to_string(),
            };
            out.insert(format!("{tool}.{lint}"), level);
        }
    }
    out
}

fn read_toml(path: &Path) -> toml::Table {
    fs::read_to_string(path).unwrap().parse().unwrap()
}

fn workspace_lints() -> BTreeMap<String, String> {
    let manifest = read_toml(&addon_dir().join("Cargo.toml"));
    flatten_lints(
        manifest["workspace"]["lints"]
            .as_table()
            .expect("the workspace has a [workspace.lints] table"),
    )
}

/// What a package's lints come to: the workspace's table when it says `workspace = true`,
/// else its own. The flag says which.
fn effective_lints(package: &Package) -> (bool, BTreeMap<String, String>) {
    let manifest = read_toml(&package.manifest);
    let Some(lints) = manifest.get("lints").and_then(toml::Value::as_table) else {
        return (false, BTreeMap::new());
    };
    if lints.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
        return (true, workspace_lints());
    }
    (false, flatten_lints(lints))
}

fn refusing_keys() -> [String; 2] {
    REFUSING_LINTS.map(|l| l.replacen("::", ".", 1))
}

#[test]
fn only_the_two_crates_differ_from_the_workspace_lints_and_only_in_the_two_refusing_lints() {
    let workspace = workspace_lints();
    let keys = refusing_keys();
    let mut failures = Vec::new();
    for key in &keys {
        let level = workspace.get(key).map_or("", String::as_str);
        if level != "deny" && level != "forbid" {
            failures.push(format!(
                "[workspace.lints] has {key} at {level:?}, not deny: the lint is on only where a crate turns it on"
            ));
        }
    }
    for package in packages() {
        let (inherits, own) = effective_lints(package);
        if is_implementing(&package.name) {
            if inherits {
                failures.push(format!(
                    "{} inherits the workspace lints but must allow {keys:?}",
                    package.name
                ));
            }
            for key in &keys {
                if own.get(key).map(String::as_str) != Some("allow") {
                    failures.push(format!("{} must set {key} to allow", package.name));
                }
            }
            let strip = |map: &BTreeMap<String, String>| -> BTreeMap<String, String> {
                map.iter()
                    .filter(|(k, _)| !keys.contains(k))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            };
            if strip(&own) != strip(&workspace) {
                failures.push(format!(
                    "{} differs from the workspace lints in more than {keys:?}: {:?} against {:?}",
                    package.name,
                    strip(&own),
                    strip(&workspace)
                ));
            }
        } else if !inherits {
            failures.push(format!(
                "{} must have `[lints] workspace = true`; its own table is {own:?}",
                package.name
            ));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

// ---- attributes ----

/// A lint attribute: the lints it names and where it stands.
struct LintAttr {
    lints: Vec<String>,
    /// Inside `cfg_attr(test, ...)` and nothing else: it applies to a unit-test build only.
    in_test_build: bool,
    inner: bool,
    line: usize,
}

fn path_text(path: &syn::Path) -> String {
    path.segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect::<Vec<_>>()
        .join("::")
}

fn predicate_is_test(meta: &Meta) -> bool {
    match meta {
        Meta::Path(p) => p.is_ident("test"),
        Meta::List(list) => {
            let inner = list
                .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                .map(|p| p.into_iter().collect::<Vec<_>>())
                .unwrap_or_default();
            if list.path.is_ident("all") {
                inner.iter().any(predicate_is_test)
            } else if list.path.is_ident("any") {
                !inner.is_empty() && inner.iter().all(predicate_is_test)
            } else {
                false
            }
        }
        Meta::NameValue(_) => false,
    }
}

fn lint_attrs(attr: &Attribute, in_test_build: bool, out: &mut Vec<LintAttr>) {
    let inner = matches!(attr.style, AttrStyle::Inner(_));
    let line = attr.pound_token.spans[0].start().line;
    let Meta::List(list) = &attr.meta else {
        return;
    };
    let name = path_text(&list.path);
    let parsed = list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated);
    let Ok(args) = parsed else {
        return;
    };
    match name.as_str() {
        "allow" | "expect" | "warn" => {
            let lints = args
                .iter()
                .filter_map(|m| match m {
                    Meta::Path(p) => Some(path_text(p)),
                    _ => None,
                })
                .collect();
            out.push(LintAttr {
                lints,
                in_test_build,
                inner,
                line,
            });
        }
        "cfg_attr" => {
            let mut parts = args.iter();
            let Some(condition) = parts.next() else {
                return;
            };
            let test_only = predicate_is_test(condition);
            for part in parts {
                // Rebuild the nested attribute so one routine reads every form.
                let nested = Attribute {
                    pound_token: attr.pound_token,
                    style: attr.style,
                    bracket_token: attr.bracket_token,
                    meta: part.clone(),
                };
                lint_attrs(&nested, test_only, out);
            }
        }
        _ => {}
    }
}

struct Attrs(Vec<LintAttr>);

impl<'ast> Visit<'ast> for Attrs {
    fn visit_attribute(&mut self, attr: &'ast Attribute) {
        lint_attrs(attr, false, &mut self.0);
    }
}

fn lint_attrs_of(source: &str) -> Result<Vec<LintAttr>, String> {
    let file = syn::parse_file(source).map_err(|e| e.to_string())?;
    let mut found = Attrs(Vec::new());
    found.visit_file(&file);
    Ok(found.0)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Place {
    ImplementingCrate,
    /// A file the add-on never ships: a package's `tests/`, a test helper binary, a build script
    /// that reads the source tree.
    NotShipped,
    /// The root file of a lib, bin or build script.
    ShippingRoot,
    ShippingModule,
}

/// Why an attribute is refused where it stands; `None` when it is fine.
fn attribute_problem(attr: &LintAttr, place: Place) -> Option<String> {
    if let Some(group) = attr
        .lints
        .iter()
        .find(|l| LINT_GROUPS.contains(&l.as_str()))
    {
        return Some(format!("allows {group}, which holds the refusing lints"));
    }
    let refusing = attr
        .lints
        .iter()
        .find(|l| REFUSING_LINTS.contains(&l.as_str()))?;
    let allowed = match place {
        Place::ImplementingCrate | Place::NotShipped => true,
        Place::ShippingRoot => attr.in_test_build && attr.inner,
        Place::ShippingModule => false,
    };
    (!allowed).then(|| {
        format!("allows {refusing} outside test code, a unit-test crate root and the four crates")
    })
}

fn place_of(package: &Package, file: &Path) -> Place {
    if is_implementing(&package.name) {
        return Place::ImplementingCrate;
    }
    let root = package.targets.iter().find(|t| t.src == file);
    if file.starts_with(package.dir.join("tests"))
        || root.is_some_and(|t| !is_shipping_root(package, t))
    {
        return Place::NotShipped;
    }
    if root.is_some() {
        return Place::ShippingRoot;
    }
    Place::ShippingModule
}

#[test]
fn no_attribute_allows_a_lint_group_that_holds_a_refusing_lint_and_the_lints_are_allowed_only_in_test_code_and_the_two_crates()
 {
    let mut failures = Vec::new();
    let mut seen = 0;
    for package in packages() {
        for file in rust_files(&package.dir) {
            seen += 1;
            let source = fs::read_to_string(&file).unwrap();
            let attrs = match lint_attrs_of(&source) {
                Ok(a) => a,
                Err(e) => {
                    failures.push(format!("{}: not parsed: {e}", shown(&file)));
                    continue;
                }
            };
            let place = place_of(package, &file);
            for attr in attrs {
                if let Some(why) = attribute_problem(&attr, place) {
                    failures.push(format!("{}:{}: {why}", shown(&file), attr.line));
                }
            }
        }
    }
    assert!(seen > 100, "only {seen} source files were read");
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn the_attribute_check_refuses_each_way_round_the_lints() {
    let refused = [
        ("#[allow(clippy::style)] fn f() {}", Place::ShippingModule),
        ("#[allow(clippy::all)] fn f() {}", Place::NotShipped),
        ("#![allow(warnings)]", Place::ShippingRoot),
        ("#[expect(clippy::style)] fn f() {}", Place::ShippingModule),
        (
            "#[cfg_attr(unix, allow(clippy::style))] fn f() {}",
            Place::NotShipped,
        ),
        (
            "#[allow(dead_code, clippy::disallowed_methods)] fn f() {}",
            Place::ShippingModule,
        ),
        (
            "#[cfg_attr(test, allow(clippy::disallowed_types))] fn f() {}",
            Place::ShippingModule,
        ),
        (
            "#![cfg_attr(unix, allow(clippy::disallowed_methods))]",
            Place::ShippingRoot,
        ),
        ("#![allow(clippy::disallowed_methods)]", Place::ShippingRoot),
    ];
    for (source, place) in refused {
        let attrs = lint_attrs_of(source).unwrap();
        assert!(
            attrs.iter().any(|a| attribute_problem(a, place).is_some()),
            "{source} in {place:?} was not refused"
        );
    }
    let fine = [
        ("#![allow(clippy::disallowed_methods)]", Place::NotShipped),
        (
            "#![cfg_attr(test, allow(clippy::disallowed_methods))]",
            Place::ShippingRoot,
        ),
        (
            "#![allow(clippy::disallowed_methods)]",
            Place::ImplementingCrate,
        ),
        (
            "#[allow(clippy::cast_precision_loss, dead_code)] fn f() {}",
            Place::ShippingModule,
        ),
        ("#![deny(clippy::disallowed_methods)]", Place::ShippingRoot),
    ];
    for (source, place) in fine {
        for attr in lint_attrs_of(source).unwrap() {
            assert_eq!(
                attribute_problem(&attr, place),
                None,
                "{source} in {place:?} was refused"
            );
        }
    }
}

// ---- one clippy configuration ----

/// Text with the comment lines removed.
fn code_text(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Strings that point clippy at another configuration or switch the refusal off.
const POINTS_ELSEWHERE: [&str; 6] = [
    "clippy_conf_dir",
    "clippy.toml",
    "disallowed_methods",
    "disallowed_types",
    "disallowed-methods",
    "cap-lints",
];

/// Cargo configuration and workflow files that apply to the add-on: a `.cargo` directory at the
/// add-on, at the repository root or anywhere below the add-on, and the CI workflows.
fn files_that_configure_the_build() -> Vec<PathBuf> {
    let addon = addon_dir();
    let repo = addon.parent().unwrap().to_path_buf();
    let mut found = Vec::new();
    for dir in [&addon, &repo] {
        for name in ["config.toml", "config"] {
            let path = dir.join(".cargo").join(name);
            if path.is_file() {
                found.push(path);
            }
        }
    }
    files_under(
        &addon,
        &|p| {
            p.parent()
                .and_then(Path::file_name)
                .is_some_and(|n| n == ".cargo")
        },
        &mut found,
    );
    for ci in [".gitea", ".github", ".forgejo"] {
        files_under(
            &repo.join(ci),
            &|p| p.extension().is_some_and(|e| e == "yml" || e == "yaml"),
            &mut found,
        );
    }
    found.sort();
    found.dedup();
    found
}

fn clippy_configurations(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    files_under(
        dir,
        &|p| {
            p.file_name()
                .is_some_and(|n| n == "clippy.toml" || n == ".clippy.toml")
        },
        &mut out,
    );
    out
}

#[test]
fn there_is_one_clippy_configuration_and_nothing_points_clippy_elsewhere() {
    let addon = addon_dir();
    let configs = clippy_configurations(&addon);
    assert_eq!(
        configs,
        vec![addon.join("clippy.toml")],
        "addon/clippy.toml must be the only clippy configuration: clippy uses the nearest one to a crate and ignores the rest"
    );
    let mut failures = Vec::new();
    let files = files_that_configure_the_build();
    assert!(
        files
            .iter()
            .any(|f| f.extension().is_some_and(|e| e == "yml")),
        "no CI workflow was found to check"
    );
    for file in files {
        let text = code_text(&file).to_lowercase();
        for needle in POINTS_ELSEWHERE {
            if text.contains(needle) {
                failures.push(format!("{} mentions {needle}", file.display()));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

// ---- the text checks that no syntax defence is needed for ----

/// Rust source with every comment blanked (newlines kept, so line numbers hold) and every string
/// and character literal left as written.
fn without_comments(source: &str) -> String {
    let b = source.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    while i < b.len() {
        let c = b[i];
        if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                out.push(b' ');
                i += 1;
            }
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let mut depth = 0;
            while i < b.len() {
                if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    out.extend_from_slice(b"  ");
                    i += 2;
                } else if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    out.extend_from_slice(b"  ");
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    out.push(if b[i] == b'\n' { b'\n' } else { b' ' });
                    i += 1;
                }
            }
        } else if (c == b'r' || (c == b'b' && b.get(i + 1) == Some(&b'r')))
            && (i == 0 || !ident(b[i - 1]))
            && {
                let mut j = i + usize::from(c == b'b') + 1;
                while b.get(j) == Some(&b'#') {
                    j += 1;
                }
                b.get(j) == Some(&b'"')
            }
        {
            let mut j = i + usize::from(c == b'b') + 1;
            let mut hashes = 0;
            while b.get(j) == Some(&b'#') {
                hashes += 1;
                j += 1;
            }
            let mut closing = vec![b'"'];
            closing.extend(std::iter::repeat_n(b'#', hashes));
            let end = b[j + 1..]
                .windows(closing.len())
                .position(|w| w == closing.as_slice())
                .map_or(b.len(), |p| j + 1 + p + closing.len());
            out.extend_from_slice(&b[i..end]);
            i = end;
        } else if c == b'"' {
            out.push(c);
            i += 1;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' && i + 1 < b.len() {
                    out.push(b[i]);
                    i += 1;
                }
                out.push(b[i]);
                i += 1;
            }
            if i < b.len() {
                out.push(b'"');
                i += 1;
            }
        } else if c == b'\'' && (i == 0 || !ident(b[i - 1])) {
            // A character literal, or a lifetime, which has no closing quote.
            let end = if b.get(i + 1) == Some(&b'\\') {
                b[i + 2..]
                    .iter()
                    .position(|&x| x == b'\'')
                    .map(|p| i + 2 + p + 1)
            } else if b.get(i + 2) == Some(&b'\'') {
                Some(i + 3)
            } else {
                None
            };
            let end = end.unwrap_or(i + 1);
            out.extend_from_slice(&b[i..end]);
            i = end;
        } else {
            out.push(c);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Where an `allow`, `expect` or `warn` names `disallowed_method(s)` or `disallowed_type(s)`.
struct LintHit {
    line: usize,
    /// Inside the body of a `macro_rules!`.
    in_macro: bool,
    /// The line is exactly the unit-test crate-root form, at the start of the line.
    root_form: bool,
}

/// The `macro_rules!` bodies of a text, as byte ranges.
fn macro_bodies(text: &str) -> Vec<std::ops::Range<usize>> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(at) = text[from..].find("macro_rules") {
        let start = from + at;
        from = start + "macro_rules".len();
        let Some(open) = b[from..]
            .iter()
            .position(|c| matches!(c, b'{' | b'(' | b'['))
            .map(|p| from + p)
        else {
            break;
        };
        let mut depth = 0_usize;
        let mut end = b.len();
        for (k, c) in b.iter().enumerate().skip(open) {
            match c {
                b'{' | b'(' | b'[' => depth += 1,
                b'}' | b')' | b']' => {
                    depth -= 1;
                    if depth == 0 {
                        end = k + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        out.push(open..end);
    }
    out
}

/// Every place the refusing lints are named inside an `allow`, `expect` or `warn`, in any
/// spelling: with or without the `clippy::` prefix, singular or plural, spaced or split over
/// lines, inside `cfg_attr`, inside a macro body. Comments are blanked first. The text is read as
/// text, so no way of writing the attribute can get past it.
fn lint_hits(source: &str) -> Vec<LintHit> {
    let text = without_comments(source);
    let b = text.as_bytes();
    let bodies = macro_bodies(&text);
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut hits = Vec::new();
    for needle in ["disallowed_method", "disallowed_type"] {
        let mut from = 0;
        while let Some(at) = text[from..].find(needle) {
            let pos = from + at;
            from = pos + needle.len();
            let mut end = pos + needle.len();
            if b.get(end) == Some(&b's') {
                end += 1;
            }
            if (pos > 0 && ident(b[pos - 1])) || b.get(end).is_some_and(|c| ident(*c)) {
                continue;
            }
            // Walk out through the enclosing parentheses to the call each one belongs to.
            let mut depth = 0_usize;
            let mut named = false;
            for k in (0..pos).rev() {
                match b[k] {
                    b')' => depth += 1,
                    b'(' if depth > 0 => depth -= 1,
                    b'(' => {
                        let before = text[..k].trim_end();
                        let word = before
                            .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                            .next()
                            .unwrap_or("");
                        named |= matches!(word, "allow" | "expect" | "warn");
                    }
                    b';' | b'{' | b'}' if depth == 0 => break,
                    _ => {}
                }
            }
            if !named {
                continue;
            }
            let line_start = text[..pos].rfind('\n').map_or(0, |n| n + 1);
            let line_end = text[pos..].find('\n').map_or(text.len(), |n| pos + n);
            let line_text = &text[line_start..line_end];
            hits.push(LintHit {
                line: text[..pos].matches('\n').count() + 1,
                in_macro: bodies.iter().any(|r| r.contains(&pos)),
                root_form: REFUSING_LINTS.iter().any(|lint| {
                    line_text.trim_end() == format!("#![cfg_attr(test, allow({lint}))]")
                }),
            });
        }
    }
    hits
}

/// Files that may carry such an attribute although the rule would refuse it, each with the
/// reason. The path is from the repository root. Empty: the tree needs none.
const ALLOWED_LINT_TEXT: &[(&str, &str)] = &[];

/// Why a hit is refused where it stands; `None` when it is fine. `place` is `None` for a file
/// that belongs to no package of the add-on workspace.
fn lint_hit_problem(hit: &LintHit, place: Option<Place>) -> Option<String> {
    let ok = match place {
        Some(Place::NotShipped) => true,
        Some(Place::ImplementingCrate) => !hit.in_macro,
        Some(Place::ShippingRoot) => hit.root_form && !hit.in_macro,
        Some(Place::ShippingModule) | None => false,
    };
    (!ok).then(|| {
        if hit.in_macro {
            "a macro_rules! body allows a refusing lint".to_owned()
        } else {
            "allows a refusing lint outside test targets, a unit-test crate root and the four crates"
                .to_owned()
        }
    })
}

#[test]
fn no_text_allows_a_refusing_lint_outside_test_targets_the_unit_test_root_and_the_two_crates() {
    let addon = addon_dir();
    let repo = addon.parent().unwrap().to_path_buf();
    let mut files = rust_files(&addon);
    files.extend(rust_files(&repo.join("tools")));
    let mut failures = Vec::new();
    let mut named = 0;
    for file in &files {
        let hits = lint_hits(&fs::read_to_string(file).unwrap());
        let rel = file
            .strip_prefix(&repo)
            .unwrap_or(file)
            .to_string_lossy()
            .replace('\\', "/");
        if ALLOWED_LINT_TEXT.iter().any(|(path, _)| *path == rel) {
            continue;
        }
        named += hits.len();
        let place = packages()
            .iter()
            .filter(|p| file.starts_with(&p.dir))
            .max_by_key(|p| p.dir.components().count())
            .map(|p| place_of(p, file));
        for hit in hits {
            if let Some(why) = lint_hit_problem(&hit, place) {
                failures.push(format!("{rel}:{}: {why}", hit.line));
            }
        }
    }
    let unused: Vec<_> = ALLOWED_LINT_TEXT
        .iter()
        .filter(|(path, _)| !repo.join(path).is_file())
        .collect();
    assert!(
        files.len() > 100,
        "only {} source files were read",
        files.len()
    );
    assert!(
        named >= 20,
        "only {named} attributes were found; the text scan reads nothing"
    );
    assert!(unused.is_empty(), "listed files that are gone: {unused:?}");
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn the_text_scan_finds_each_spelling_of_the_allow_and_passes_the_ones_that_are_not() {
    let refused = [
        "#![allow(clippy::disallowed_methods)]",
        "#![allow(clippy::disallowed_method)]",
        "#![allow(disallowed_types)]",
        "#[expect(clippy :: disallowed_types)] fn f() {}",
        "#[warn(\n    dead_code,\n    clippy::disallowed_methods,\n)]\nfn f() {}",
        "#![cfg_attr(feature = \"x\", allow(clippy::disallowed_methods))]",
        "#![cfg_attr(not(test), allow(clippy::disallowed_methods))]",
        "#[allow(dead_code, clippy::pedantic, clippy::disallowed_types)]",
        "macro_rules! m { () => { #[allow(clippy::disallowed_methods)] fn f() {} }; }",
        "macro_rules! m { ($x:item) => { #[allow(clippy::disallowed_method)] $x }; }",
        "macro_rules! m {\n    () => {\n        #![cfg_attr(test, allow(clippy::disallowed_methods))]\n    };\n}",
    ];
    for source in refused {
        let hits = lint_hits(source);
        assert!(!hits.is_empty(), "the text scan passed: {source}");
        assert!(
            hits.iter()
                .all(|h| lint_hit_problem(h, Some(Place::ShippingModule)).is_some()),
            "a module accepted: {source}"
        );
    }
    let fine = [
        "// #![allow(clippy::disallowed_methods)]",
        "/* #![allow(clippy::disallowed_methods)] */",
        "/* /* nested */ #![allow(clippy::disallowed_methods)] */",
        "#![deny(clippy::disallowed_methods)]",
        "#![forbid(clippy::disallowed_types)]",
        "const NAME: &str = \"disallowed_methods\";",
        "fn my_disallowed_methods_list() {}",
        "#![allow(clippy::my_disallowed_methods)]",
        "#![allow(dead_code)]",
        "/// the lint `#[allow(clippy::disallowed_methods)]` is refused\nfn f() {}",
    ];
    for source in fine {
        assert!(
            lint_hits(source).is_empty(),
            "the text scan refused: {source}"
        );
    }
    // The places: a test target may allow, a crate root only in the unit-test form, a module
    // and a file in no package never, and no place inside a macro body.
    let root = "#![cfg_attr(test, allow(clippy::disallowed_methods))]";
    let at = |source: &str, place| {
        lint_hits(source)
            .iter()
            .find_map(|h| lint_hit_problem(h, place))
    };
    assert!(at(root, Some(Place::ShippingRoot)).is_none());
    assert!(at(root, Some(Place::ShippingModule)).is_some());
    assert!(at(root, None).is_some());
    assert!(
        at(
            " #![cfg_attr(test, allow(clippy::disallowed_methods))]",
            Some(Place::ShippingRoot)
        )
        .is_some()
    );
    assert!(
        at(
            "#![allow(clippy::disallowed_methods)]",
            Some(Place::ShippingRoot)
        )
        .is_some()
    );
    assert!(
        at(
            "#![allow(clippy::disallowed_methods)]",
            Some(Place::ImplementingCrate)
        )
        .is_none()
    );
    assert!(
        at(
            "#![allow(clippy::disallowed_methods)]",
            Some(Place::NotShipped)
        )
        .is_none()
    );
    let in_macro = "macro_rules! m { () => { #![allow(clippy::disallowed_methods)] }; }";
    assert!(at(in_macro, Some(Place::ImplementingCrate)).is_some());
    assert!(at(in_macro, Some(Place::NotShipped)).is_none());
}

/// The variable that points clippy at a configuration directory, in pieces so that this file
/// does not name it.
fn conf_dir_variable() -> String {
    ["CLIPPY", "CONF", "DIR"].join("_")
}

/// The files that may name it: the gate script and the CI workflows.
fn may_name_the_variable(rel: &str) -> bool {
    rel == "tests/gate.sh"
        || [".gitea/", ".github/", ".forgejo/"]
            .iter()
            .any(|dir| rel.starts_with(dir))
}

/// Files of the repository as (path from the root, bytes), everything but build output, caches and
/// Markdown, which no tool runs.
fn repository_files(repo: &Path) -> Vec<(String, Vec<u8>)> {
    let mut paths = Vec::new();
    files_under(
        repo,
        &|p| p.extension().is_none_or(|e| e != "md"),
        &mut paths,
    );
    paths
        .into_iter()
        .filter_map(|p| {
            let rel = p
                .strip_prefix(repo)
                .ok()?
                .to_string_lossy()
                .replace('\\', "/");
            Some((rel, fs::read(&p).ok()?))
        })
        .collect()
}

fn names_the_variable(bytes: &[u8]) -> bool {
    let needle = conf_dir_variable();
    bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
}

#[test]
fn nothing_but_the_gate_and_the_workflows_names_the_clippy_configuration_variable() {
    let repo = addon_dir().parent().unwrap().to_path_buf();
    let files = repository_files(&repo);
    let failures: Vec<_> = files
        .iter()
        .filter(|(rel, bytes)| !may_name_the_variable(rel) && names_the_variable(bytes))
        .map(|(rel, _)| rel.clone())
        .collect();
    assert!(files.len() > 200, "only {} files were read", files.len());
    for must_exist in ["tests/gate.sh", "addon/clippy.toml", "addon/config.yaml"] {
        assert!(
            files.iter().any(|(rel, _)| rel == must_exist),
            "{must_exist} was not read"
        );
    }
    assert!(
        files.iter().any(|(rel, _)| rel.ends_with("build.rs")),
        "no build script was read"
    );
    assert!(failures.is_empty(), "names the variable: {failures:#?}");
}

#[test]
fn the_variable_scan_sees_a_build_script_a_cargo_config_and_a_shell_line() {
    let name = conf_dir_variable();
    for text in [
        format!("fn main() {{ println!(\"cargo:rustc-env={name}=/x\"); }}"),
        format!("[env]\n{name} = \"/x\""),
        format!("{name}=/x cargo clippy"),
        format!("std::env::set_var(\"{name}\", \"/x\");"),
    ] {
        assert!(names_the_variable(text.as_bytes()), "missed: {text}");
    }
    assert!(!names_the_variable(
        b"fn main() { println!(\"cargo:rerun-if-changed=x\"); }"
    ));
    assert!(may_name_the_variable("tests/gate.sh"));
    assert!(may_name_the_variable(".gitea/workflows/ci.yml"));
    assert!(!may_name_the_variable("addon/crates/harness/build.rs"));
    assert!(!may_name_the_variable("addon/.cargo/config.toml"));
    assert!(!may_name_the_variable("tools/gate.sh"));
}

// ---- the module-prefix scan ----

/// A path as segments, with the line it stands on.
type Found = (Vec<String>, usize);

fn matches_prefix(path: &[String], pattern: &[&str]) -> bool {
    path.len() >= pattern.len()
        && pattern.iter().zip(path).all(|(want, got)| {
            want.strip_suffix('*')
                .map_or(want == got, |stem| got.starts_with(stem))
        })
}

fn is_refused(path: &[String]) -> bool {
    !HARMLESS.iter().any(|h| matches_prefix(path, h))
        && REFUSED_PREFIXES.iter().any(|p| matches_prefix(path, p))
}

/// Whether `path` is a module above a refused one, so a glob of it reaches the refused item
/// under a bare name.
fn is_parent_of_refused(path: &[String]) -> bool {
    REFUSED_PREFIXES.iter().any(|pattern| {
        path.len() < pattern.len()
            && pattern.iter().zip(path).all(|(want, got)| {
                want.strip_suffix('*')
                    .map_or(want == got, |stem| got.starts_with(stem))
            })
    })
}

struct UseLeaf {
    path: Vec<String>,
    binding: Option<String>,
    glob: bool,
    line: usize,
}

fn flatten_use(tree: &UseTree, prefix: &[String], out: &mut Vec<UseLeaf>) {
    match tree {
        UseTree::Path(p) => {
            let mut next = prefix.to_vec();
            next.push(p.ident.to_string());
            flatten_use(&p.tree, &next, out);
        }
        UseTree::Name(n) => {
            let name = n.ident.to_string();
            let line = n.ident.span().start().line;
            if name == "self" {
                out.push(UseLeaf {
                    path: prefix.to_vec(),
                    binding: prefix.last().cloned(),
                    glob: false,
                    line,
                });
            } else {
                let mut path = prefix.to_vec();
                path.push(name.clone());
                out.push(UseLeaf {
                    path,
                    binding: Some(name),
                    glob: false,
                    line,
                });
            }
        }
        UseTree::Rename(r) => {
            let name = r.ident.to_string();
            let mut path = prefix.to_vec();
            if name != "self" {
                path.push(name);
            }
            out.push(UseLeaf {
                path,
                binding: Some(r.rename.to_string()),
                glob: false,
                line: r.ident.span().start().line,
            });
        }
        UseTree::Glob(g) => out.push(UseLeaf {
            path: prefix.to_vec(),
            binding: None,
            glob: true,
            line: g.star_token.spans[0].start().line,
        }),
        UseTree::Group(g) => {
            for item in &g.items {
                flatten_use(item, prefix, out);
            }
        }
    }
}

/// Names a crate's `use` items bind, to the paths they stand for.
#[derive(Default)]
struct Aliases(BTreeMap<String, BTreeSet<Vec<String>>>);

impl Aliases {
    fn add(&mut self, name: &str, path: &[String]) {
        let own = matches!(
            path.first().map(String::as_str),
            Some("crate" | "super" | "self") | None
        );
        if name != "_" && !own {
            self.0
                .entry(name.to_owned())
                .or_default()
                .insert(path.to_vec());
        }
    }

    /// Every full path `path` can stand for once its first name is followed through the aliases.
    fn expand(&self, path: &[String]) -> Vec<Vec<String>> {
        let mut out = vec![path.to_vec()];
        let mut frontier = vec![path.to_vec()];
        for _ in 0..4 {
            let mut next = Vec::new();
            for current in &frontier {
                let Some(targets) = current.first().and_then(|first| self.0.get(first)) else {
                    continue;
                };
                for target in targets {
                    let mut full = target.clone();
                    full.extend_from_slice(&current[1..]);
                    if !out.contains(&full) {
                        out.push(full.clone());
                        next.push(full);
                    }
                }
            }
            frontier = next;
        }
        out
    }
}

struct CollectAliases<'a>(&'a mut Aliases);

impl<'ast> Visit<'ast> for CollectAliases<'_> {
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        let mut leaves = Vec::new();
        flatten_use(&item.tree, &[], &mut leaves);
        for leaf in leaves {
            if let Some(binding) = &leaf.binding {
                self.0.add(binding, &leaf.path);
            }
        }
    }

    fn visit_item_extern_crate(&mut self, item: &'ast syn::ItemExternCrate) {
        if let Some((_, rename)) = &item.rename {
            self.0.add(&rename.to_string(), &[item.ident.to_string()]);
        }
    }
}

/// Finds the refused module names in one file.
struct Refusals<'a> {
    aliases: &'a Aliases,
    found: Vec<(String, usize)>,
}

impl Refusals<'_> {
    fn check_path(&mut self, path: &[String], line: usize) {
        for full in self.aliases.expand(path) {
            if is_refused(&full) {
                self.found.push((full.join("::"), line));
                return;
            }
        }
    }
}

impl<'ast> Visit<'ast> for Refusals<'_> {
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        let mut leaves = Vec::new();
        flatten_use(&item.tree, &[], &mut leaves);
        for leaf in leaves {
            for full in self.aliases.expand(&leaf.path) {
                if is_refused(&full) || (leaf.glob && is_parent_of_refused(&full)) {
                    let glob = if leaf.glob { "::*" } else { "" };
                    self.found
                        .push((format!("use {}{glob}", full.join("::")), leaf.line));
                    break;
                }
            }
        }
    }

    /// Every path, whether it stands in an expression, a type (an alias, a field, a bound), a
    /// pattern or the self-type of a qualified path.
    fn visit_path(&mut self, path: &'ast syn::Path) {
        let segments: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        if let Some(first) = path.segments.first() {
            self.check_path(&segments, first.ident.span().start().line);
        }
        syn::visit::visit_path(self, path);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        let line = mac.path.segments[0].ident.span().start().line;
        if path_text(&mac.path) == "include" {
            self.found
                .push(("include! of Rust source".to_owned(), line));
        }
        for (path, line) in paths_in_tokens(mac.tokens.clone()) {
            self.check_path(&path, line);
        }
        syn::visit::visit_macro(self, mac);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tok {
    Ident,
    Colon,
    Other,
}

/// The `a::b::c` runs among the tokens of a macro call, which syn does not parse.
fn paths_in_tokens(stream: TokenStream) -> Vec<Found> {
    fn flatten(stream: TokenStream, out: &mut Vec<(Tok, String, usize)>) {
        for tree in stream {
            match tree {
                TokenTree::Group(group) => {
                    out.push((Tok::Other, String::new(), 0));
                    flatten(group.stream(), out);
                    out.push((Tok::Other, String::new(), 0));
                }
                TokenTree::Ident(ident) => {
                    out.push((Tok::Ident, ident.to_string(), ident.span().start().line));
                }
                TokenTree::Punct(p) if p.as_char() == ':' => {
                    out.push((Tok::Colon, String::new(), 0));
                }
                _ => out.push((Tok::Other, String::new(), 0)),
            }
        }
    }
    let mut tokens = Vec::new();
    flatten(stream, &mut tokens);
    let mut found = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if tokens[i].0 != Tok::Ident {
            i += 1;
            continue;
        }
        let line = tokens[i].2;
        let mut path = vec![tokens[i].1.clone()];
        i += 1;
        while i + 2 < tokens.len()
            && tokens[i].0 == Tok::Colon
            && tokens[i + 1].0 == Tok::Colon
            && tokens[i + 2].0 == Tok::Ident
        {
            path.push(tokens[i + 2].1.clone());
            i += 3;
        }
        found.push((path, line));
    }
    found
}

fn test_only(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("cfg")
            && a.parse_args::<Meta>()
                .is_ok_and(|meta| predicate_is_test(&meta))
    })
}

fn item_attrs(item: &Item) -> &[Attribute] {
    match item {
        Item::Const(i) => &i.attrs,
        Item::Enum(i) => &i.attrs,
        Item::ExternCrate(i) => &i.attrs,
        Item::Fn(i) => &i.attrs,
        Item::ForeignMod(i) => &i.attrs,
        Item::Impl(i) => &i.attrs,
        Item::Macro(i) => &i.attrs,
        Item::Mod(i) => &i.attrs,
        Item::Static(i) => &i.attrs,
        Item::Struct(i) => &i.attrs,
        Item::Trait(i) => &i.attrs,
        Item::TraitAlias(i) => &i.attrs,
        Item::Type(i) => &i.attrs,
        Item::Union(i) => &i.attrs,
        Item::Use(i) => &i.attrs,
        _ => &[],
    }
}

/// Removes what only a unit-test build compiles: it is not part of the add-on.
struct StripTests;

impl VisitMut for StripTests {
    fn visit_file_mut(&mut self, file: &mut syn::File) {
        file.items.retain(|i| !test_only(item_attrs(i)));
        syn::visit_mut::visit_file_mut(self, file);
    }

    fn visit_item_mod_mut(&mut self, item: &mut syn::ItemMod) {
        if let Some((_, items)) = &mut item.content {
            items.retain(|i| !test_only(item_attrs(i)));
        }
        syn::visit_mut::visit_item_mod_mut(self, item);
    }

    fn visit_item_impl_mut(&mut self, item: &mut syn::ItemImpl) {
        item.items.retain(|i| match i {
            syn::ImplItem::Fn(f) => !test_only(&f.attrs),
            syn::ImplItem::Const(c) => !test_only(&c.attrs),
            syn::ImplItem::Type(t) => !test_only(&t.attrs),
            _ => true,
        });
        syn::visit_mut::visit_item_impl_mut(self, item);
    }

    fn visit_block_mut(&mut self, block: &mut syn::Block) {
        block.stmts.retain(|s| match s {
            syn::Stmt::Local(l) => !test_only(&l.attrs),
            syn::Stmt::Item(i) => !test_only(item_attrs(i)),
            syn::Stmt::Macro(m) => !test_only(&m.attrs),
            syn::Stmt::Expr(..) => true,
        });
        syn::visit_mut::visit_block_mut(self, block);
    }
}

fn parse_shipping(source: &str) -> Result<syn::File, String> {
    let mut file = syn::parse_file(source).map_err(|e| e.to_string())?;
    StripTests.visit_file_mut(&mut file);
    Ok(file)
}

/// The sources of one crate, from its root file through its `mod` declarations.
struct CrateSources {
    files: Vec<(PathBuf, syn::File)>,
    problems: Vec<String>,
}

fn string_attr(attrs: &[Attribute], name: &str) -> Option<String> {
    attrs.iter().find_map(|a| match &a.meta {
        Meta::NameValue(nv) if nv.path.is_ident(name) => match &nv.value {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(s),
                ..
            }) => Some(s.value()),
            _ => None,
        },
        _ => None,
    })
}

/// Adds the files that `items` declare as modules. `module_dir` is where the children of a
/// module declared here live; `path_dir` is what a `#[path]` is relative to.
fn follow(
    items: &[Item],
    file: &Path,
    module_dir: &Path,
    path_dir: &Path,
    into: &mut CrateSources,
    package_dir: &Path,
) {
    for item in items {
        let Item::Mod(module) = item else {
            continue;
        };
        let name = module.ident.to_string();
        if let Some((_, inner)) = &module.content {
            follow(
                inner,
                file,
                &module_dir.join(&name),
                &path_dir.join(&name),
                into,
                package_dir,
            );
            continue;
        }
        let (target, child_dir) = if let Some(explicit) = string_attr(&module.attrs, "path") {
            let target = path_dir.join(explicit);
            let dir = target.parent().unwrap().to_path_buf();
            (target, dir)
        } else {
            let plain = module_dir.join(format!("{name}.rs"));
            let nested = module_dir.join(&name).join("mod.rs");
            if plain.is_file() {
                (plain, module_dir.join(&name))
            } else if nested.is_file() {
                (nested, module_dir.join(&name))
            } else {
                into.problems
                    .push(format!("{}: module {name} has no file", shown(file)));
                continue;
            }
        };
        let Ok(target) = fs::canonicalize(&target) else {
            into.problems
                .push(format!("{}: module {name} has no file", shown(file)));
            continue;
        };
        if into.files.iter().any(|(f, _)| *f == target) {
            continue;
        }
        if target.starts_with(package_dir.join("tests")) {
            into.problems.push(format!(
                "{}: module {name} is a file under tests/, which a shipping crate must not include",
                shown(file)
            ));
            continue;
        }
        match fs::read_to_string(&target)
            .map_err(|e| e.to_string())
            .and_then(|s| parse_shipping(&s))
        {
            Ok(parsed) => {
                let items = parsed.items.clone();
                into.files.push((target.clone(), parsed));
                let here = target.parent().unwrap().to_path_buf();
                follow(&items, &target, &child_dir, &here, into, package_dir);
            }
            Err(e) => into
                .problems
                .push(format!("{}: not parsed: {e}", shown(&target))),
        }
    }
}

fn crate_sources(root: &Path, package_dir: &Path) -> CrateSources {
    let mut sources = CrateSources {
        files: Vec::new(),
        problems: Vec::new(),
    };
    match fs::read_to_string(root)
        .map_err(|e| e.to_string())
        .and_then(|s| parse_shipping(&s))
    {
        Ok(parsed) => {
            let items = parsed.items.clone();
            sources.files.push((root.to_path_buf(), parsed));
            let dir = root.parent().unwrap().to_path_buf();
            follow(&items, root, &dir, &dir, &mut sources, package_dir);
        }
        Err(e) => sources
            .problems
            .push(format!("{}: not parsed: {e}", shown(root))),
    }
    sources
}

/// The refused names in a crate's shipping source.
fn refusals_in(sources: &CrateSources) -> Vec<String> {
    let mut aliases = Aliases::default();
    for (_, file) in &sources.files {
        CollectAliases(&mut aliases).visit_file(file);
    }
    let mut out = sources.problems.clone();
    for (path, file) in &sources.files {
        let mut refusals = Refusals {
            aliases: &aliases,
            found: Vec::new(),
        };
        refusals.visit_file(file);
        for (what, line) in refusals.found {
            out.push(format!("{}:{line}: {what}", shown(path)));
        }
    }
    out
}

/// The refused names in source text standing alone as a crate root.
fn refusals_in_text(source: &str) -> Vec<String> {
    let parsed = parse_shipping(source).unwrap();
    let sources = CrateSources {
        files: vec![(PathBuf::from("snippet.rs"), parsed)],
        problems: Vec::new(),
    };
    refusals_in(&sources)
}

fn is_shipping_root(package: &Package, target: &Target) -> bool {
    target
        .kinds
        .iter()
        .any(|k| SHIPPING_KINDS.contains(&k.as_str()))
        && !TEST_HELPER_BINS
            .iter()
            .any(|(p, b)| *p == package.name && *b == target.name)
        && !(target.kinds.iter().any(|k| k == "custom-build")
            && BUILD_SCRIPTS_OF_THE_SOURCE_TREE.contains(&package.name.as_str()))
}

#[test]
fn no_shipping_source_names_a_refused_module() {
    let mut failures = Vec::new();
    let mut roots = 0;
    let mut files = 0;
    let mut bins = BTreeSet::new();
    for package in packages() {
        if is_implementing(&package.name) {
            continue;
        }
        for target in &package.targets {
            if !is_shipping_root(package, target) {
                continue;
            }
            roots += 1;
            if target.kinds.iter().any(|k| k == "bin") {
                bins.insert(target.name.clone());
            }
            let sources = crate_sources(&target.src, &package.dir);
            files += sources.files.len();
            failures.extend(refusals_in(&sources));
        }
    }
    // A scan that reads nothing passes; these floors keep it from.
    assert!(roots >= 10 && files >= 80, "{roots} roots, {files} files");
    assert!(
        bins.contains("app-builder") && bins.contains("harness-suite"),
        "the binaries were not found among {bins:?}"
    );
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn the_scan_refuses_each_way_to_reach_a_refused_module_and_passes_the_harmless_ones() {
    let refused = [
        "fn f() { let _ = std::fs::read(\"x\"); }",
        "use std::fs;",
        "use std::fs as f;",
        "use std::{fs, io};",
        "use std::fs::*;",
        "use std::os::unix::fs::symlink;",
        "use std::os::unix::net::UnixListener;",
        "fn f() { let _ = std::process::Command::new(\"x\"); }",
        "use std::process::{self, ExitCode};",
        "use std::env; fn f() { let _ = env::set_current_dir(\"x\"); }",
        "use std as s; fn f() { let _ = s::fs::read(\"x\"); }",
        "use std::os::unix as u; fn f() { let _ = u::fs::symlink(\"a\", \"b\"); }",
        "use std::os::unix::*; fn f() {}",
        "use tokio::net; fn f() { let _ = net::UnixListener::bind(\"x\"); }",
        "use tokio::net::UnixStream;",
        "use tokio::fs::File;",
        "fn f() { let _ = tokio::fs::try_exists(\"x\"); }",
        "use tokio::process::Command;",
        "use rustix::fs::openat;",
        "fn f() { let _ = libc::getuid(); }",
        "use nix::sys::signal;",
        "use tempfile::TempDir;",
        "use portable_pty::CommandBuilder;",
        "extern crate rustix as r; fn f() { let _ = r::process::getpid(); }",
        "fn f() { println!(\"{:?}\", std::fs::read(\"x\")); }",
        "fn f() { tokio::select! { r = tokio::fs::read(\"x\") => drop(r) } }",
        "mod m { pub fn f() { let _ = std::fs::read(\"x\"); } }",
        "#[cfg(not(test))] fn f() { let _ = std::fs::read(\"x\"); }",
        "#[cfg(unix)] use std::fs::File;",
        "include!(\"other.rs\");",
        "type F = std::fs::File;",
        "fn f(p: &str) { let _ = <std::fs::File>::open(p); }",
        "struct S { f: std::fs::File }",
        "fn f(_: Vec<std::process::Child>) {}",
        "fn f<T: std::os::unix::fs::MetadataExt>(_: T) {}",
        "use std as s; type F = s::fs::File;",
    ];
    for source in refused {
        assert!(
            !refusals_in_text(source).is_empty(),
            "the scan passed: {source}"
        );
    }
    let fine = [
        "use std::process::ExitCode;",
        "fn f() -> u32 { std::process::id() }",
        "use tokio::process::{ChildStdin, ChildStderr};",
        "use std::env; fn f() { let _ = env::var(\"X\"); }",
        "use tokio::net::TcpListener;",
        "#[cfg(test)] mod tests { use std::fs; fn f() { let _ = std::fs::read(\"x\"); } }",
        "#[cfg(test)] fn f() { let _ = std::fs::read(\"x\"); }",
        "fn f() { let fs = 1; let _ = fs + 1; }",
        "use rootfs::local; fn f() { let _ = local::read(\"x\"); }",
        "fn f(_: std::process::ExitCode) -> u32 { std::process::id() }",
    ];
    for source in fine {
        assert_eq!(
            refusals_in_text(source),
            Vec::<String>::new(),
            "the scan refused: {source}"
        );
    }
}

// ---- dependencies ----

#[test]
fn only_the_two_crates_depend_on_the_system_libraries_and_tempfile_is_a_dev_dependency() {
    let mut failures = Vec::new();
    for package in packages() {
        if is_implementing(&package.name) {
            continue;
        }
        for dep in &package.deps {
            let normal = dep.kind.is_none() || dep.kind.as_deref() == Some("build");
            if normal && SYSTEM_CRATES.contains(&dep.name.as_str()) {
                failures.push(format!(
                    "{} depends on {}; only the crates that implement the rule reach the system",
                    package.name, dep.name
                ));
            }
            if normal && dep.name == "tempfile" {
                failures.push(format!(
                    "{} has tempfile as a dependency; it belongs in [dev-dependencies]",
                    package.name
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
    // The check can see the four crates' own dependencies, so it cannot pass by reading none.
    let supervise = packages()
        .iter()
        .find(|p| p.name == "supervise")
        .expect("supervise is a package");
    assert!(
        supervise
            .deps
            .iter()
            .any(|d| d.name == "rustix" && d.kind.is_none()),
        "cargo metadata shows no dependencies"
    );
}

// ---- the list of calls ----

fn code_lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.lines()
        .enumerate()
        .map(|(i, l)| (i + 1, l.trim()))
        .filter(|(_, l)| !l.starts_with("//"))
}

#[test]
fn spawn_blocking_is_called_only_by_rootfs() {
    let mut failures = Vec::new();
    for package in packages() {
        if package.name == "rootfs" {
            continue;
        }
        for file in rust_files(&package.dir.join("src")) {
            let text = fs::read_to_string(&file).unwrap();
            for (n, line) in code_lines(&text) {
                if line.contains("spawn_blocking(") || line.contains("block_in_place(") {
                    failures.push(format!("{}:{n}: {line}", shown(&file)));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// The files that call `rootfs::blocking::allow_here`, which switches the stall check off for the
/// calling thread. Each is a thread that is not an async task, or a function that runs under
/// the runtime's `block_on` and may wait for the disk. Paths are relative to the add-on.
const MAY_ALLOW_BLOCKING: &[&str] = &[
    // The thread that owns the events file.
    "crates/builder/src/events.rs",
];

/// Finds the lines that name `allow_here` in one file, however it is reached.
struct AllowHere<'a> {
    aliases: &'a Aliases,
    lines: Vec<usize>,
}

impl AllowHere<'_> {
    fn check_path(&mut self, path: &[String], line: usize) {
        if self
            .aliases
            .expand(path)
            .iter()
            .any(|full| full.last().is_some_and(|name| name == "allow_here"))
        {
            self.lines.push(line);
        }
    }
}

impl<'ast> Visit<'ast> for AllowHere<'_> {
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        let mut leaves = Vec::new();
        flatten_use(&item.tree, &[], &mut leaves);
        for leaf in leaves {
            self.check_path(&leaf.path, leaf.line);
        }
    }

    fn visit_expr_path(&mut self, expr: &'ast syn::ExprPath) {
        let path: Vec<String> = expr
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect();
        self.check_path(&path, expr.path.segments[0].ident.span().start().line);
        syn::visit::visit_expr_path(self, expr);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        for (path, line) in paths_in_tokens(mac.tokens.clone()) {
            self.check_path(&path, line);
        }
        syn::visit::visit_macro(self, mac);
    }
}

/// Every place a crate's shipping source names `allow_here`: the file and the line.
fn allow_here_in(sources: &CrateSources) -> Vec<(String, usize)> {
    let mut aliases = Aliases::default();
    for (_, file) in &sources.files {
        CollectAliases(&mut aliases).visit_file(file);
    }
    let mut out = Vec::new();
    for (path, file) in &sources.files {
        let mut scan = AllowHere {
            aliases: &aliases,
            lines: Vec::new(),
        };
        scan.visit_file(file);
        out.extend(scan.lines.into_iter().map(|line| (shown(path), line)));
    }
    out
}

#[test]
fn the_stall_check_is_switched_off_only_by_the_listed_files() {
    let mut used = BTreeSet::new();
    let mut failures = Vec::new();
    for package in packages() {
        if package.name == "rootfs" {
            continue;
        }
        for target in &package.targets {
            if !is_shipping_root(package, target) {
                continue;
            }
            let sources = crate_sources(&target.src, &package.dir);
            failures.extend(sources.problems.clone());
            for (file, line) in allow_here_in(&sources) {
                if MAY_ALLOW_BLOCKING.contains(&file.as_str()) {
                    used.insert(file);
                } else {
                    failures.push(format!("{file}:{line}: names allow_here"));
                }
            }
        }
    }
    let unused: Vec<_> = MAY_ALLOW_BLOCKING
        .iter()
        .filter(|f| !used.contains(**f))
        .collect();
    assert!(
        unused.is_empty(),
        "listed files that no longer call allow_here: {unused:?}"
    );
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn the_allow_here_scan_finds_each_way_to_reach_it() {
    let lines = |source: &str| {
        let sources = CrateSources {
            files: vec![(PathBuf::from("snippet.rs"), parse_shipping(source).unwrap())],
            problems: Vec::new(),
        };
        allow_here_in(&sources).len()
    };
    for source in [
        "fn f() { rootfs::blocking::allow_here(|| 1); }",
        "use rootfs::blocking::allow_here; fn f() { allow_here(|| 1); }",
        "use rootfs::blocking::allow_here as quiet; fn f() { quiet(|| 1); }",
        "use rootfs::blocking as b; fn f() { b::allow_here(|| 1); }",
        "use rootfs::blocking::*; fn f() { allow_here(|| 1); }",
        "fn f() { let g = rootfs::blocking::allow_here::<u8>; }",
        "fn f() { tracing::info!(\"{}\", rootfs::blocking::allow_here(|| 1)); }",
        "#[cfg(not(test))] fn f() { rootfs::blocking::allow_here(|| 1); }",
    ] {
        assert!(lines(source) > 0, "the scan missed: {source}");
    }
    for source in [
        "fn f() { rootfs::blocking::run(|| 1); }",
        "fn f() { rootfs::blocking::detach(|| ()); }",
        "#[cfg(test)] fn f() { rootfs::blocking::allow_here(|| 1); }",
        "fn allow() {}",
    ] {
        assert_eq!(lines(source), 0, "the scan refused: {source}");
    }
}

fn listed_in_clippy_toml() -> BTreeSet<String> {
    let text = fs::read_to_string(addon_dir().join("clippy.toml")).unwrap();
    text.lines()
        .filter_map(|line| {
            let rest = line.trim().strip_prefix("{ path = \"")?;
            Some(rest.split('"').next()?.to_owned())
        })
        .collect()
}

#[test]
fn clippy_toml_lists_exactly_the_refused_calls() {
    let table: BTreeSet<String> = REFUSED.iter().map(|(p, _)| (*p).to_owned()).collect();
    let listed = listed_in_clippy_toml();
    let missing: Vec<_> = table.difference(&listed).collect();
    let extra: Vec<_> = listed.difference(&table).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "clippy.toml and the table differ; missing from clippy.toml: {missing:?}; not in the table: {extra:?}"
    );
}

/// The version Cargo.lock holds of a package, so the probe crate builds against the same one.
fn locked_version(package: &str) -> String {
    let lock = fs::read_to_string(addon_dir().join("Cargo.lock")).unwrap();
    let stanza = format!("name = \"{package}\"\nversion = \"");
    let rest = lock
        .split_once(&stanza)
        .unwrap_or_else(|| panic!("Cargo.lock has no {package}"))
        .1;
    rest.split('"').next().unwrap().to_owned()
}

#[test]
fn clippy_refuses_each_dependency_call_that_names_a_path_in_a_generated_crate() {
    // Both are in the add-on's lock; the features are the ones the workspace builds them with.
    let dependencies = format!(
        "gix = {{ version = \"={}\", default-features = false, features = [\"sha1\"] }}\nchromiumoxide = {{ version = \"={}\", default-features = false }}\n",
        locked_version("gix"),
        locked_version("chromiumoxide")
    );
    probe(&dependencies, |path| {
        path.starts_with("gix::") || path.starts_with("chromiumoxide::")
    });
}

#[test]
fn clippy_refuses_each_standard_call_in_a_generated_crate() {
    probe("", |path| {
        !path.starts_with("gix::") && !path.starts_with("chromiumoxide::")
    });
}

/// Builds a crate that calls each row of `REFUSED` that `wanted` picks and that has a statement,
/// with `dependencies` in its manifest, and fails when clippy leaves one of them unrefused.
fn probe(dependencies: &str, wanted: impl Fn(&str) -> bool) {
    let version = Command::new("cargo").args(["clippy", "--version"]).output();
    assert!(
        version.is_ok_and(|o| o.status.success()),
        "cargo clippy is needed to prove the lint refuses each call"
    );
    let dir = std::env::temp_dir().join(format!("ab-root-paths-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        format!(
            "[package]\nname = \"probe\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\n[dependencies]\n{dependencies}\n[workspace]\n"
        ),
    )
    .unwrap();
    fs::copy(addon_dir().join("clippy.toml"), dir.join("clippy.toml")).unwrap();
    if !dependencies.is_empty() {
        fs::copy(addon_dir().join("Cargo.lock"), dir.join("Cargo.lock")).unwrap();
    }
    let mut source = String::from(
        "#![deny(clippy::disallowed_methods)]\n#![allow(unused, deprecated, unreachable_code)]\n",
    );
    let mut expected = Vec::new();
    for (i, (path, statement)) in REFUSED.iter().enumerate() {
        if statement.is_empty() || !wanted(path) {
            continue;
        }
        writeln!(source, "pub fn call_{i}() {{ {statement} }}").unwrap();
        expected.push(*path);
    }
    fs::write(dir.join("src/lib.rs"), source).unwrap();
    let out = Command::new("cargo")
        .args(["clippy", "--offline", "--quiet", "--message-format=short"])
        .current_dir(&dir)
        // Kept between runs, so the dependencies are checked once.
        .env(
            "CARGO_TARGET_DIR",
            Path::new(env!("CARGO_TARGET_TMPDIR")).join("root-paths-probe"),
        )
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
    let unrefused: Vec<String> = expected
        .iter()
        .filter(|path| !text.contains(&format!("`{path}`")))
        .map(|path| (*path).to_owned())
        .collect();
    assert!(
        !text.contains("error[E"),
        "the probe crate did not compile:\n{text}"
    );
    assert!(
        unrefused.is_empty(),
        "clippy did not refuse these calls: {unrefused:?}\n{text}"
    );
}
