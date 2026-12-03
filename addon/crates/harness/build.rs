//! Concatenates addon/sdk/src in the order of its ORDER file into `$OUT_DIR/sdk.js`, and the vendored
//! airgap-theme tokens with addon/sdk/src/sdk.css into `$OUT_DIR/sdk.css`, so the SDK the harness
//! loads is the bytes the composer puts in every page.
#![allow(clippy::disallowed_methods)]

use std::env;
use std::fs;
use std::path::PathBuf;

/// Where airgap-theme's base styles start; the tokens are everything before it.
const THEME_BASE: &str = "/* ---------- base ---------- */";

fn main() {
    let manifest =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets the manifest dir"));
    let src = manifest.join("../../sdk/src");
    let order = fs::read_to_string(src.join("ORDER")).expect("addon/sdk/src/ORDER is readable");
    let mut parts = Vec::new();
    for line in order.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let text = fs::read_to_string(src.join(line))
            .unwrap_or_else(|e| panic!("addon/sdk/src/{line}: {e}"));
        parts.push(text.replace("\r\n", "\n"));
    }
    let out = PathBuf::from(env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join("sdk.js");
    let out_dir = out.parent().expect("OUT_DIR is a directory").to_path_buf();
    fs::write(out, parts.join("\n")).expect("sdk.js is writable");
    // Same bytes on a CRLF checkout.
    let read = |from: &PathBuf| {
        fs::read_to_string(from)
            .unwrap_or_else(|e| panic!("{}: {e}", from.display()))
            .replace("\r\n", "\n")
    };
    // The widget styles sit on airgap-theme's tokens: the token section of the add-on's one vendored
    // copy (everything before the base styles, which would restyle the app's own elements) goes first.
    let theme_path = manifest.join("../../ui/airgap-theme/theme.css");
    let theme = read(&theme_path);
    let Some(end) = theme.find(THEME_BASE) else {
        panic!("{}: no `{THEME_BASE}`", theme_path.display());
    };
    let version = theme.lines().next().unwrap_or_default().trim_end();
    let css = format!(
        "{version} tokens */\n{}{}",
        theme_tokens(&theme[..end]),
        read(&src.join("sdk.css"))
    );
    fs::write(out_dir.join("sdk.css"), css).expect("sdk.css is writable");
    let icons = manifest.join("../../sdk/icons/icons.json");
    fs::write(out_dir.join("icons.json"), read(&icons)).expect("icons.json is writable");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../ui/airgap-theme/theme.css");
    println!("cargo:rerun-if-changed=../../sdk/src");
    println!("cargo:rerun-if-changed=../../sdk/icons");
}

/// The theme's token rules without its comments: the page check counts `<html` and `<head` in the
/// composed page, and the theme's prose names them.
fn theme_tokens(css: &str) -> String {
    let mut out = String::new();
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        rest = rest[start + 2..]
            .find("*/")
            .map_or("", |close| &rest[start + 2 + close + 2..]);
    }
    out.push_str(rest);
    let mut tokens = String::new();
    for line in out
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
    {
        tokens.push_str(line);
        tokens.push('\n');
    }
    tokens
}
