//! The widget types and fields in the two widget tables of `samples/SCHEMA.md` equal
//! `addon/sdk/widgets.json`: the comparison the SDK suite makes, in Rust.
#![allow(clippy::disallowed_methods)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// The top-level field names of a Fields cell: the first backticked word of each comma-separated
/// piece, with an `or` alternative counting as a second name.
fn field_names(cell: &str) -> Vec<String> {
    let mut pieces = Vec::new();
    let (mut depth, mut tick, mut cur) = (0_i32, false, String::new());
    for ch in cell.chars() {
        match ch {
            '`' => tick = !tick,
            '(' | '{' | '[' if !tick => depth += 1,
            ')' | '}' | ']' if !tick => depth -= 1,
            ',' if !tick && depth == 0 => {
                pieces.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(ch);
    }
    pieces.push(cur);
    let mut out = Vec::new();
    for piece in pieces {
        let Some(rest) = piece.trim_start().strip_prefix('`') else {
            continue;
        };
        let Some((name, after)) = rest.split_once('`') else {
            continue;
        };
        if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            continue;
        }
        out.push(name.to_string());
        let after = after.strip_prefix('?').unwrap_or(after);
        if let Some(alt) = after.strip_prefix(" or `").and_then(|a| a.split_once('`')) {
            out.push(alt.0.to_string());
        }
    }
    out
}

/// Rows of the Widgets and Graphic widgets tables: `| `type` | Fields | Draws |`.
fn schema_tables() -> BTreeMap<String, BTreeSet<String>> {
    let text = fs::read_to_string(repo().join("samples/SCHEMA.md")).expect("SCHEMA.md");
    let start = text.find("### Widgets").expect("Widgets section");
    let end = text.find("### Extensions").expect("Extensions section");
    let mut types = BTreeMap::new();
    for line in text[start..end].lines() {
        let Some(row) = line.strip_prefix("| `") else {
            continue;
        };
        let Some((kind, rest)) = row.split_once("` | ") else {
            continue;
        };
        if kind == "type" {
            continue;
        }
        // The Draws cell holds no pipe, so the Fields cell ends at the last cell separator.
        let Some(fields) = rest.strip_suffix(" |").and_then(|r| r.rsplit_once(" | ")) else {
            continue;
        };
        types.insert(
            kind.to_string(),
            field_names(fields.0).into_iter().collect(),
        );
    }
    types
}

fn widgets_json() -> BTreeMap<String, BTreeSet<String>> {
    let text = fs::read_to_string(repo().join("addon/sdk/widgets.json")).expect("widgets.json");
    let doc: serde_json::Value = serde_json::from_str(&text).expect("widgets.json parses");
    doc.as_object()
        .expect("an object of types")
        .iter()
        .map(|(kind, v)| {
            let fields = v["fields"]
                .as_array()
                .expect("fields array")
                .iter()
                .map(|f| f.as_str().expect("field name").to_string())
                .collect();
            (kind.clone(), fields)
        })
        .collect()
}

#[test]
fn the_field_parser_reads_a_cell() {
    assert_eq!(
        field_names("`icon`, `name`, `on`?, `feature`?: `{ kind }` (below), `action`?"),
        ["icon", "name", "on", "feature", "action"]
    );
    assert_eq!(
        field_names("`items`: `{ a, b }`, `limit`?, `values` or `series`"),
        ["items", "limit", "values", "series"]
    );
    assert!(field_names("none").is_empty());
}

#[test]
fn schema_widget_tables_equal_widgets_json() {
    let schema = schema_tables();
    let sdk = widgets_json();
    assert!(
        schema.len() >= 40,
        "SCHEMA.md lists {} widget types",
        schema.len()
    );
    let only_schema: Vec<_> = schema.keys().filter(|k| !sdk.contains_key(*k)).collect();
    let only_sdk: Vec<_> = sdk.keys().filter(|k| !schema.contains_key(*k)).collect();
    assert!(
        only_schema.is_empty(),
        "types in SCHEMA.md but not widgets.json: {only_schema:?}"
    );
    assert!(
        only_sdk.is_empty(),
        "types in widgets.json but not SCHEMA.md: {only_sdk:?}"
    );
    let differ: Vec<String> = schema
        .iter()
        .filter(|(k, fields)| &sdk[*k] != *fields)
        .map(|(k, fields)| format!("{k}: SCHEMA.md {fields:?} vs widgets.json {:?}", sdk[k]))
        .collect();
    assert!(differ.is_empty(), "{}", differ.join("\n"));
}
