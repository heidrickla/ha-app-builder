//! Tables and pins the harness keeps in step with other files in the repository.
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use harness::assets::{AXE_TARBALL_SHA256, AXE_VERSION, BOOTSTRAP_JS, HEAD_PREFIX, PAGE_OPEN};
use harness::icons::{BY_CLASS, BY_DOMAIN, icon_set};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(repo().join(rel))
        .unwrap_or_else(|e| panic!("{rel}: {e}"))
        .replace("\r\n", "\n")
}

#[test]
fn the_head_prefix_is_the_integrations() {
    let text = read("custom_components/app_builder/integrity.py");
    let start = text
        .find("HEAD_PREFIX: Final = (")
        .expect("HEAD_PREFIX in integrity.py");
    let mut prefix = String::new();
    for line in text[start..].lines().skip(1) {
        let line = line.trim();
        if line == ")" {
            break;
        }
        let quote = line.chars().next().expect("a literal line");
        assert!(quote == '\'' || quote == '"', "unexpected line {line}");
        let inner = &line[1..line.len() - 1];
        prefix.push_str(&inner.replace("\\\"", "\"").replace("\\'", "'"));
    }
    assert_eq!(prefix, HEAD_PREFIX);
}

#[test]
fn the_head_prefix_allows_exactly_the_bootstrap_by_its_hash() {
    use base64::Engine as _;
    use sha2::{Digest, Sha256};
    let hash = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(BOOTSTRAP_JS));
    let policy = HEAD_PREFIX
        .split("script-src ")
        .nth(1)
        .and_then(|rest| rest.split(';').next())
        .expect("a script-src directive");
    assert_eq!(
        policy,
        format!("'sha256-{hash}' 'strict-dynamic'"),
        "script-src must allow the bootstrap by its hash and nothing else"
    );
    assert!(
        HEAD_PREFIX.ends_with(&format!("<script>{BOOTSTRAP_JS}</script>")),
        "the prefix ends with the bootstrap"
    );
}

#[test]
fn the_sdk_suite_frames_its_page_with_the_head_prefix() {
    let page = harness::suite::build_page(&repo()).expect("the suite page builds");
    let data = serde_json::to_string(HEAD_PREFIX)
        .expect("json")
        .replace("</", "<\\/");
    assert!(
        page.contains(&format!("\"head\":{data}")),
        "the suite hands its page the head prefix"
    );
    assert!(
        read("addon/sdk/test/panel.js").contains("'<!doctype html><html><head>' + D.head +"),
        "addon/sdk/test/panel.js opens its frame with that prefix"
    );
}

#[test]
fn the_page_opening_is_the_integrations() {
    let text = read("custom_components/app_builder/integrity.py");
    let line = text
        .lines()
        .find_map(|l| l.strip_prefix("PAGE_OPEN: Final = "))
        .expect("PAGE_OPEN in integrity.py");
    let literal = line
        .trim()
        .strip_prefix('"')
        .and_then(|l| l.strip_suffix('"'))
        .expect("a double-quoted literal");
    assert_eq!(literal, PAGE_OPEN);
}

/// `name: 'value'` pairs inside the object literal that starts at `marker`.
fn pairs_after(text: &str, marker: &str) -> BTreeSet<(String, String)> {
    let start = text
        .find(marker)
        .unwrap_or_else(|| panic!("{marker} in icons.js"))
        + marker.len();
    let end = start + text[start..].find('}').expect("object end");
    let mut out = BTreeSet::new();
    for piece in text[start..end].split(',') {
        let Some((k, v)) = piece.split_once(':') else {
            continue;
        };
        let key = k.trim().to_string();
        let value = v.trim().trim_matches('\'').to_string();
        if !key.is_empty() {
            out.insert((key, value));
        }
    }
    out
}

fn table(rows: &[(&str, &str)]) -> BTreeSet<(String, String)> {
    rows.iter()
        .map(|(a, b)| ((*a).to_string(), (*b).to_string()))
        .collect()
}

#[test]
fn the_icon_tables_are_the_sdks() {
    let js = read("addon/sdk/src/icons.js");
    assert_eq!(table(BY_CLASS), pairs_after(&js, "const byClass = {"));
    assert_eq!(table(BY_DOMAIN), pairs_after(&js, "return {"));
    let set = icon_set();
    for (_, icon) in BY_CLASS.iter().chain(BY_DOMAIN) {
        assert!(set.contains_key(*icon), "icon {icon} is not in icons.json");
    }
    assert!(set.contains_key("dot"));
}

#[test]
fn the_axe_pin_agrees_in_the_dockerfile_and_the_fetch_script() {
    for rel in ["addon/Dockerfile", "addon/sdk/test/fetch-axe.sh"] {
        let text = read(rel);
        assert!(
            text.contains(AXE_TARBALL_SHA256),
            "{rel} does not pin {AXE_TARBALL_SHA256}"
        );
        assert!(
            text.contains(AXE_VERSION),
            "{rel} does not name axe-core {AXE_VERSION}"
        );
    }
}

#[test]
fn the_script_policy_opening_is_the_integrations() {
    let text = read("custom_components/app_builder/integrity.py");
    let at = text
        .find("SCRIPT_POLICY_OPEN: Final = (")
        .expect("SCRIPT_POLICY_OPEN in integrity.py");
    let literal = text[at..]
        .lines()
        .nth(1)
        .map(str::trim)
        .and_then(|l| l.strip_prefix('\''))
        .and_then(|l| l.strip_suffix('\''))
        .expect("a single-quoted literal on the next line");
    assert_eq!(literal, harness::page::SCRIPT_POLICY_OPEN);
}

/// The block between the wrapper markers in a file.
fn wrapper_block(rel: &str) -> String {
    let text = read(rel);
    let start = text
        .find("// ---- BEGIN shared frame wrapper")
        .unwrap_or_else(|| panic!("{rel} has the wrapper's begin marker"));
    let end = text
        .find("// ---- END shared frame wrapper")
        .unwrap_or_else(|| panic!("{rel} has the wrapper's end marker"));
    text[start..end].to_string()
}

#[test]
fn the_preview_frames_its_page_with_the_panels_wrapper() {
    assert_eq!(
        wrapper_block("custom_components/app_builder/frontend/panel.js"),
        wrapper_block("addon/ui/js/frame.js")
    );
    assert!(
        read("addon/ui/js/preview.js").contains("frame.srcdoc = outerDoc(page);"),
        "the preview frames the page through the shared wrapper"
    );
}

/// A bundle with every kind of script the composer writes: page attributes, a src module with a
/// static import, an inline module, CRLF line ends and a NUL.
fn sample_bundle() -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut files = std::collections::BTreeMap::new();
    files.insert(
        "index.html".to_string(),
        b"<!doctype html><html lang=\"en\"><head><title>t</title><!-- <script>x</script> --></head><body><p>hi</p><script type=\"module\" src=\"./a.js\"></script><script type=\"module\">import { b } from \"./b.js\";\r\nb('\0');</script></body></html>"
            .to_vec(),
    );
    files.insert("a.js".to_string(), b"import \"./b.js\";\r\n".to_vec());
    files.insert("b.js".to_string(), b"export const b = (x) => x;\n".to_vec());
    files
}

/// The page the integration's tests check with integrity.py, so both sides read the same bytes.
const COMPOSED_FIXTURE: &str = "tests/fixtures/composed_page.html";

#[test]
fn the_integrations_page_fixture_is_what_the_composer_writes() {
    let page = harness::page::compose(&sample_bundle()).expect("the sample composes");
    let path = repo().join(COMPOSED_FIXTURE);
    if std::env::var_os("AB_WRITE_FIXTURE").is_some() {
        std::fs::write(&path, &page).expect("write the fixture");
    }
    let stored = std::fs::read(&path).unwrap_or_else(|e| panic!("{COMPOSED_FIXTURE}: {e}"));
    assert!(
        stored == page.as_bytes(),
        "{COMPOSED_FIXTURE} is not the composer's output; rerun with AB_WRITE_FIXTURE=1"
    );
}
