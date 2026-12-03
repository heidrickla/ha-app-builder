//! The embedded UI (`addon/ui`, without `dev/`). The page gets the ingress base as its
//! `<base>` so relative requests reach the builder through Supervisor's proxy, and every response
//! carries the UI's content security policy; the page's carries a fresh nonce.

use std::sync::LazyLock;

use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use harness::assets::BOOTSTRAP_JS;
use sha2::{Digest, Sha256};

use crate::auth::ingress_path;

const HTML: &str = "text/html; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";

/// Every file served, as its path below the UI folder, its type and its text.
pub const FILES: &[(&str, &str, &str)] = &[
    ("index.html", HTML, include_str!("../../../ui/index.html")),
    ("style.css", CSS, include_str!("../../../ui/style.css")),
    (
        "airgap-theme/theme.css",
        CSS,
        include_str!("../../../ui/airgap-theme/theme.css"),
    ),
    (
        "airgap-theme/theme.js",
        JS,
        include_str!("../../../ui/airgap-theme/theme.js"),
    ),
    ("icons.js", JS, include_str!("../../../ui/icons.js")),
    ("js/api.js", JS, include_str!("../../../ui/js/api.js")),
    ("js/build.js", JS, include_str!("../../../ui/js/build.js")),
    ("js/frame.js", JS, include_str!("../../../ui/js/frame.js")),
    (
        "js/library.js",
        JS,
        include_str!("../../../ui/js/library.js"),
    ),
    ("js/main.js", JS, include_str!("../../../ui/js/main.js")),
    ("js/panel.js", JS, include_str!("../../../ui/js/panel.js")),
    (
        "js/preview.js",
        JS,
        include_str!("../../../ui/js/preview.js"),
    ),
    ("js/sheets.js", JS, include_str!("../../../ui/js/sheets.js")),
    ("js/state.js", JS, include_str!("../../../ui/js/state.js")),
    ("js/term.js", JS, include_str!("../../../ui/js/term.js")),
    ("js/util.js", JS, include_str!("../../../ui/js/util.js")),
];

/// A base the page may use: only path characters, ending in a slash.
fn safe_base(base: &str) -> &str {
    let ok = base.starts_with('/')
        && base.ends_with('/')
        && base
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'.'));
    if ok { base } else { "/" }
}

fn with_base(html: &str, base: &str) -> String {
    html.replacen(
        "<head>",
        &format!("<head>\n<base href=\"{}\">", safe_base(base)),
        1,
    )
}

/// The tag that starts the UI. It runs by this response's nonce, checked against the hash of
/// `js/main.js`, and its imports inherit the nonce.
const MAIN_TAG: &str = "<script type=\"module\" src=\"js/main.js\">";

fn with_nonce(html: &str, nonce: &str) -> String {
    html.replacen(
        MAIN_TAG,
        &format!(
            "<script type=\"module\" src=\"js/main.js\" nonce=\"{nonce}\" integrity=\"{}\">",
            hash_of(file("js/main.js"))
        ),
        1,
    )
}

fn file(name: &str) -> &'static str {
    FILES
        .iter()
        .find(|(n, _, _)| *n == name)
        .map_or("", |(_, _, text)| text)
}

fn hash_of(text: &str) -> String {
    format!(
        "sha256-{}",
        STANDARD.encode(Sha256::digest(text.as_bytes()))
    )
}

/// The relay the preview's outer frame runs: the text between the backquotes in frame.js, with
/// LF line ends as a template literal gives them.
fn relay() -> String {
    let frame = file("js/frame.js");
    frame
        .split_once("const RELAY = `")
        .and_then(|(_, rest)| rest.split_once("`;"))
        .map_or(String::new(), |(relay, _)| relay.replace("\r\n", "\n"))
}

static HASHES: LazyLock<String> =
    LazyLock::new(|| format!("'{}' '{}'", hash_of(&relay()), hash_of(BOOTSTRAP_JS)));

/// The UI's policy, with the nonce of the page it is sent with. A preview is a srcdoc frame and
/// inherits it, so it also allows the outer frame's relay and the page's bootstrap by their
/// hashes, and what those start through `'strict-dynamic'`; the page's own policies narrow that.
#[must_use]
pub fn policy(nonce: Option<&str>) -> String {
    let nonce = nonce.map(|n| format!("'nonce-{n}' ")).unwrap_or_default();
    format!(
        "default-src 'self'; script-src {nonce}{} 'strict-dynamic'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; media-src 'self' data: blob:; connect-src 'self'; frame-src 'self'; worker-src 'none'; object-src 'none'; base-uri 'self'; form-action 'self'",
        *HASHES
    )
}

/// The fallback route: the page and its files.
pub async fn serve(headers: HeaderMap, uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    let Some((_, content_type, text)) = FILES.iter().find(|(name, _, _)| *name == path) else {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    };
    let (body, policy) = if path == "index.html" {
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        (
            with_nonce(&with_base(text, &ingress_path(&headers)), &nonce),
            policy(Some(&nonce)),
        )
    } else {
        ((*text).to_owned(), policy(None))
    };
    let mut response = body.into_response();
    let h = response.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if let Ok(policy) = HeaderValue::from_str(&policy) {
        h.insert(header::CONTENT_SECURITY_POLICY, policy);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walk(dir: &std::path::Path, root: &std::path::Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().is_some_and(|n| n != "dev") {
                    walk(&path, root, out);
                }
            } else if !entry.file_name().to_string_lossy().starts_with('.') {
                out.push(
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }

    #[test]
    fn the_embedded_list_is_the_ui_folder_without_dev() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui");
        let mut found = Vec::new();
        walk(&root, &root, &mut found);
        found.sort();
        let mut listed: Vec<String> = FILES.iter().map(|(n, _, _)| (*n).to_owned()).collect();
        listed.sort();
        assert_eq!(listed, found);
    }

    #[test]
    fn the_base_is_taken_from_the_ingress_path_when_it_is_plain() {
        assert!(
            with_base("<head>x", "/api/hassio_ingress/abc/")
                .contains("<base href=\"/api/hassio_ingress/abc/\">")
        );
        assert!(with_base("<head>x", "/a\"><script>/").contains("<base href=\"/\">"));
    }

    #[test]
    fn the_page_starts_its_script_by_nonce_and_the_policy_allows_only_that_relay_and_the_bootstrap()
    {
        let page = with_nonce(&with_base(file("index.html"), "/"), "n0");
        let main = hash_of(file("js/main.js"));
        assert!(page.contains(&format!(
            "<script type=\"module\" src=\"js/main.js\" nonce=\"n0\" integrity=\"{main}\">"
        )));
        assert!(relay().contains("inner.srcdoc"), "frame.js holds the relay");
        let policy = policy(Some("n0"));
        let script = policy
            .split("; ")
            .find(|d| d.starts_with("script-src "))
            .expect("script-src");
        assert_eq!(
            script,
            format!(
                "script-src 'nonce-n0' '{}' '{}' 'strict-dynamic'",
                hash_of(&relay()),
                hash_of(BOOTSTRAP_JS)
            )
        );
    }
}
