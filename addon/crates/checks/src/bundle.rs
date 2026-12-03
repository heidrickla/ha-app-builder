//! `bundle`: layout, names, sizes and the shape of `app.json` and the owned files (section 8).

use crate::app::App;
use crate::model::{Diagnostic, Input, Snapshot};
use manifest_rules::owns_errors;
use serde_json::Value;
use std::collections::BTreeSet;

const MAX_FILES: usize = 64;
const MAX_FILE: usize = 1 << 20;
const MAX_BUNDLE: usize = 4 << 20;
const TEXT_EXTENSIONS: &[&str] = &["html", "js", "css", "json", "svg"];

pub fn check(input: &Input<'_>, app: Option<&App>) -> Vec<Diagnostic> {
    let bundle = input.bundle;
    let mut out = Vec::new();
    let mut d = |path: &str, rule: &str, m: String| out.push(Diagnostic::new(path, rule, m));

    let files: Vec<_> = bundle.authored().collect();
    if files.len() > MAX_FILES {
        d(
            "bundle",
            "limits",
            format!("{} files; a bundle holds at most {MAX_FILES}", files.len()),
        );
    }
    let total: usize = files.iter().map(|(_, b)| b.len()).sum();
    if total > MAX_BUNDLE {
        d(
            "bundle",
            "limits",
            format!("the bundle is {total} bytes; at most {MAX_BUNDLE}"),
        );
    }
    for (path, bytes) in &files {
        if let Some(why) = bad_name(path) {
            d(path, "names", why);
        }
        if bytes.len() > MAX_FILE {
            d(
                path,
                "limits",
                format!("{} bytes; a file is at most {MAX_FILE}", bytes.len()),
            );
        }
        let ext = path.rsplit_once('.').map_or("", |(_, e)| e);
        if TEXT_EXTENSIONS.contains(&ext) && std::str::from_utf8(bytes).is_err() {
            d(path, "encoding", "not valid UTF-8".into());
        }
    }
    if !bundle.files.contains_key("index.html") {
        d(
            "index.html",
            "layout",
            "the bundle has no index.html".into(),
        );
    }

    match app {
        None => {
            // app.json is missing or unreadable; run() reports why through the app load.
            if let Err(e) = crate::app::load(bundle) {
                out.push(e);
            }
        }
        Some(app) => app_rules(app, input.snapshot, &mut out),
    }
    if let Some(app) = app {
        owned_files(input, app, &mut out);
    }
    if let Some(bytes) = bundle.files.get("tests/acceptance.json")
        && serde_json::from_slice::<Value>(bytes).is_err()
    {
        out.push(Diagnostic::new(
            "tests/acceptance.json",
            "json",
            "not valid JSON",
        ));
    }
    out
}

fn bad_name(path: &str) -> Option<String> {
    if path.is_empty() || path.starts_with('/') || path.ends_with('/') {
        return Some("a file name is a relative path".into());
    }
    if let Some(c) = path.chars().find(|c| {
        !(c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '/' | '-'))
    }) {
        return Some(format!(
            "`{c}` is not allowed; names use a-z, 0-9, `_`, `.`, `/` and `-`"
        ));
    }
    path.split('/').find_map(|seg| match seg {
        "" => Some("an empty folder name".into()),
        ".." => Some("`..` is not allowed".into()),
        s if s.starts_with('.') => {
            Some(format!("`{s}` starts with a dot; dotfiles are not allowed"))
        }
        _ => None,
    })
}

fn is_kebab(s: &str) -> bool {
    !s.is_empty()
        && s.split('-').all(|p| {
            !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

fn app_rules(app: &App, snapshot: &Snapshot, out: &mut Vec<Diagnostic>) {
    let mut d = |m: String| out.push(Diagnostic::new("app.json", "app-json", m));
    if app.schema != 1 {
        d(format!(
            "schema is {}; this builder writes schema 1",
            app.schema
        ));
    }
    if !is_kebab(&app.id) || app.id.len() > 40 {
        d("id is kebab-case, 1 to 40 characters".into());
    }
    let name_len = app.name.chars().count();
    if name_len == 0 || name_len > 32 {
        d("name is 1 to 32 characters".into());
    }
    let icon_ok = app.icon.strip_prefix("mdi:").is_some_and(|n| {
        !n.is_empty()
            && n.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    });
    if !icon_ok {
        d(format!("icon `{}` is `mdi:<name>`", app.icon));
    }
    for message in owns_errors(&app.id, &app.access.owns, &snapshot.other_apps) {
        out.push(Diagnostic::new("app.json", "owned-id", message));
    }
}

/// One `owned/<entity_id>.json` per owned entity, each `{"entity_id", "config"}`.
fn owned_files(input: &Input<'_>, app: &App, out: &mut Vec<Diagnostic>) {
    let owns: BTreeSet<&str> = app.access.owns.iter().map(String::as_str).collect();
    let mut seen = BTreeSet::new();
    for (path, bytes) in input.bundle.authored() {
        let Some(rest) = path.strip_prefix("owned/") else {
            continue;
        };
        let Some(id) = rest.strip_suffix(".json").filter(|i| !i.contains('/')) else {
            out.push(Diagnostic::new(
                path,
                "owned-file",
                "owned files are `owned/<entity_id>.json`",
            ));
            continue;
        };
        seen.insert(id.to_string());
        if !owns.contains(id) {
            out.push(Diagnostic::new(
                path,
                "owned-file",
                format!(
                    "`{id}` is not in access.owns: add it there, or remove this file with workspace_remove if the app no longer owns it"
                ),
            ));
        }
        match serde_json::from_slice::<Value>(bytes) {
            Ok(Value::Object(map)) => {
                let keys_ok =
                    map.len() == 2 && map.contains_key("entity_id") && map.contains_key("config");
                if !keys_ok || !map["config"].is_object() {
                    out.push(Diagnostic::new(
                        path,
                        "owned-file",
                        "an owned file is `{\"entity_id\": ..., \"config\": {...}}`",
                    ));
                } else if map["entity_id"].as_str() != Some(id) {
                    out.push(Diagnostic::new(
                        path,
                        "owned-file",
                        format!("entity_id must be `{id}`, the file's name"),
                    ));
                }
            }
            _ => out.push(Diagnostic::new(
                path,
                "owned-file",
                "not a JSON object: write `{\"entity_id\": ..., \"config\": {...}}`, or remove this file with workspace_remove if the app no longer owns it",
            )),
        }
    }
    for id in owns {
        if !seen.contains(id) {
            out.push(Diagnostic::new(
                "app.json",
                "owned-file",
                format!("`{id}` is owned but owned/{id}.json is missing"),
            ));
        }
    }
}
