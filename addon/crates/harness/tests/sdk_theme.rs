//! The widget styles wear airgap-theme: the SDK stylesheet every page carries opens with the token
//! section of the add-on's vendored theme, leaves out the theme's element and component rules, and
//! the SDK's own rules name tokens instead of colors.
#![allow(clippy::disallowed_methods)]

use std::path::Path;

use harness::assets::SDK_CSS;

const BASE: &str = "/* ---------- base ---------- */";

fn read(rel: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .join(rel),
    )
    .unwrap_or_else(|e| panic!("{rel}: {e}"))
    .replace("\r\n", "\n")
}

#[test]
fn the_sdk_styles_open_with_the_vendored_theme_tokens() {
    let theme = read("addon/ui/airgap-theme/theme.css");
    let end = theme.find(BASE).expect("the theme has a base section");
    let version = theme.lines().next().expect("a header line");
    assert!(
        SDK_CSS.starts_with(&format!("{version} tokens */\n")),
        "the theme version opens the SDK styles"
    );
    // Every rule line of the token section is there, in order.
    let mut at = 0;
    for line in theme[..end].lines().map(str::trim_end) {
        // Declarations and selectors; the prose of the theme's comments is left out of the build.
        let rule = line.split("/*").next().unwrap_or_default().trim_end();
        let code = rule.trim_start();
        if !(code.starts_with("--")
            || code.ends_with('{')
            || code == "}"
            || code.starts_with("color-scheme"))
        {
            continue;
        }
        let found = SDK_CSS[at..]
            .find(rule)
            .unwrap_or_else(|| panic!("token rule missing or out of order: {rule}"));
        at += found + rule.len();
    }
    // The composed page holds one <html> and one <head>; the stylesheet must not name either.
    assert!(
        !SDK_CSS.contains("<html") && !SDK_CSS.contains("<head"),
        "the SDK styles name no element tag in angle brackets"
    );
    assert!(
        !SDK_CSS.contains(BASE) && !SDK_CSS.contains("\nbutton,.btn{"),
        "the theme's element and component rules stay out of app pages"
    );
}

#[test]
fn the_sdk_rules_name_tokens_not_colors() {
    let css = read("addon/sdk/src/sdk.css");
    // White and black stay for marks drawn over pictures (camera names, the switch knob, masks).
    let allowed = ["#fff", "#000"];
    let mut found = Vec::new();
    for (n, line) in css.lines().enumerate() {
        let mut rest = line;
        while let Some(i) = rest.find('#') {
            let hex: String = rest[i + 1..]
                .chars()
                .take_while(char::is_ascii_hexdigit)
                .collect();
            let lit = format!("#{hex}");
            if (3..=8).contains(&hex.len()) && !allowed.contains(&lit.as_str()) {
                found.push(format!("{}: {lit}", n + 1));
            }
            rest = &rest[i + 1..];
        }
    }
    assert!(found.is_empty(), "color literals in sdk.css: {found:?}");
}
