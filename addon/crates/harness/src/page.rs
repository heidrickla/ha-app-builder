//! Page composition (architecture section 7): every module is parsed with oxc and its static
//! import specifiers rewritten to `@app/<path>`, an import map points each at a `data:` module
//! with its integrity, stylesheets and images are inlined, and the page begins at byte 0 with
//! `PAGE_OPEN`, the head prefix, the script policy that lists the hash of every script and
//! module, the SDK, the icons the app uses and the widget styles. The app's own doctype, `<html>`
//! and `<head>` tags are dropped (the attributes of `<html>` are kept), so nothing the app wrote
//! comes before the policy. The same bytes are checked, previewed and published.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use lol_html::html_content::{ContentType, Element, TextChunk};
use lol_html::{RewriteStrSettings, doc_comments, doctype, element, rewrite_str, text};
use oxc_allocator::Allocator;
use oxc_ast::ast::{ExportAllDeclaration, ExportFromDeclaration, ImportDeclaration, StringLiteral};
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::SourceType;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::assets::{
    HEAD_PREFIX, MARK_CLASSIC, MARK_IMPORTMAP, MARK_MODULE, PAGE_OPEN, SDK_CSS, SDK_JS,
};
use crate::icons::{default_icons, icon_set};

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ComposeError(pub String);

fn err<T>(message: impl Into<String>) -> Result<T, ComposeError> {
    Err(ComposeError(message.into()))
}

/// A bundle path resolved from the directory of `from` (a file path) and a relative specifier;
/// `None` when it is not relative or climbs out of the bundle.
fn resolve(from: &str, specifier: &str) -> Option<String> {
    if !(specifier.starts_with("./") || specifier.starts_with("../")) {
        return None;
    }
    let mut parts: Vec<&str> = from.split('/').collect();
    parts.pop();
    for seg in specifier.split('/') {
        match seg {
            "." | "" => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

fn mime_of(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("");
    match ext {
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "bmp" => "image/bmp",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

fn data_url(path: &str, bytes: &[u8]) -> String {
    format!("data:{};base64,{}", mime_of(path), STANDARD.encode(bytes))
}

/// `</script` and `<!--` cannot appear inside an inline script element.
fn script_safe(code: &str) -> String {
    code.replace("</script", "<\\/script")
        .replace("<!--", "<\\!--")
}

struct Edit {
    start: usize,
    end: usize,
    text: String,
}

/// Static import sources and every string literal of a module.
struct Scan<'f> {
    from: &'f str,
    edits: Vec<Edit>,
    deps: Vec<String>,
    strings: BTreeSet<String>,
}

impl Scan<'_> {
    fn source(&mut self, s: &StringLiteral<'_>) {
        let Some(spec) = s.value.as_str() else { return };
        if let Some(path) = resolve(self.from, spec) {
            self.edits.push(Edit {
                start: s.span.start as usize,
                end: s.span.end as usize,
                text: json!(format!("@app/{path}")).to_string(),
            });
            self.deps.push(path);
        }
    }
}

impl<'a> Visit<'a> for Scan<'_> {
    fn visit_string_literal(&mut self, it: &StringLiteral<'a>) {
        if let Some(v) = it.value.as_str() {
            self.strings.insert(v.to_string());
        }
    }
    fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
        self.source(&it.source);
        walk::walk_import_declaration(self, it);
    }
    fn visit_export_from_declaration(&mut self, it: &ExportFromDeclaration<'a>) {
        self.source(&it.source);
        walk::walk_export_from_declaration(self, it);
    }
    fn visit_export_all_declaration(&mut self, it: &ExportAllDeclaration<'a>) {
        self.source(&it.source);
        walk::walk_export_all_declaration(self, it);
    }
}

struct Module {
    code: String,
    deps: Vec<String>,
    strings: BTreeSet<String>,
}

/// Rewrites the import specifiers of one module. `from` is the module's own bundle path (or the
/// page's, for an inline script).
fn rewrite_module(from: &str, code: &str) -> Result<Module, ComposeError> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, code, SourceType::mjs()).parse();
    if let Some(e) = parsed.diagnostics.errors().next() {
        return err(format!("{from}: {}", e.message));
    }
    let mut scan = Scan {
        from,
        edits: Vec::new(),
        deps: Vec::new(),
        strings: BTreeSet::new(),
    };
    scan.visit_program(&parsed.program);
    let mut edits = std::mem::take(&mut scan.edits);
    edits.sort_by_key(|e| e.start);
    let mut out = String::with_capacity(code.len() + 64);
    let mut at = 0;
    for e in edits {
        out.push_str(&code[at..e.start]);
        out.push_str(&e.text);
        at = e.end;
    }
    out.push_str(&code[at..]);
    Ok(Module {
        code: out,
        deps: scan.deps,
        strings: scan.strings,
    })
}

/// `url(...)` references to bundle files replaced by `data:` URLs. `from` is the file the CSS
/// is in.
fn inline_css_urls(
    from: &str,
    css: &str,
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<String, ComposeError> {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(i) = rest.find("url(") {
        out.push_str(&rest[..i + 4]);
        let after = &rest[i + 4..];
        let Some(close) = after.find(')') else {
            out.push_str(after);
            return Ok(out);
        };
        let raw = after[..close].trim();
        let (quote, value) = match raw.chars().next() {
            Some(q @ ('"' | '\'')) if raw.len() >= 2 && raw.ends_with(q) => {
                (q.to_string(), &raw[1..raw.len() - 1])
            }
            _ => (String::new(), raw),
        };
        match resolve(from, value) {
            Some(path) => {
                let Some(bytes) = files.get(&path) else {
                    return err(format!(
                        "{from}: url({value}) names {path}, which is not in the bundle"
                    ));
                };
                let _ = write!(out, "{quote}{}{quote}", data_url(&path, bytes));
            }
            None => out.push_str(&after[..close]),
        }
        out.push(')');
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// What the first pass over `index.html` found.
#[derive(Default)]
struct Pre {
    /// `src` of each module script, in order; `None` for an inline one.
    scripts: Vec<Option<String>>,
    /// The code of each inline module script, in order.
    inline: Vec<String>,
    /// The attributes of the app's `<html>` element, except event handlers.
    html_attrs: Vec<(String, String)>,
}

fn prescan(html: &str) -> Result<Pre, ComposeError> {
    let pre = RefCell::new(Pre::default());
    let open = RefCell::new(false);
    let settings = RewriteStrSettings::new()
        .append_element_content_handler(element!("html", |el: &mut Element<'_, '_>| {
            pre.borrow_mut().html_attrs = el
                .attributes()
                .iter()
                .map(|a| (a.name(), a.value()))
                .filter(|(name, _)| !name.starts_with("on"))
                .collect();
            Ok(())
        }))
        .append_element_content_handler(element!("script", |el: &mut Element<'_, '_>| {
            let module = el
                .get_attribute("type")
                .is_some_and(|t| t.eq_ignore_ascii_case("module"));
            if module {
                let src = el.get_attribute("src");
                *open.borrow_mut() = src.is_none();
                if src.is_none() {
                    pre.borrow_mut().inline.push(String::new());
                }
                pre.borrow_mut().scripts.push(src);
            } else {
                *open.borrow_mut() = false;
            }
            Ok(())
        }))
        .append_element_content_handler(text!("script", |chunk: &mut TextChunk<'_>| {
            if *open.borrow()
                && let Some(last) = pre.borrow_mut().inline.last_mut()
            {
                last.push_str(chunk.as_str());
            }
            Ok(())
        }));
    rewrite_str(html, settings).map_err(|e| ComposeError(format!("index.html: {e}")))?;
    Ok(pre.into_inner())
}

/// Composes `index.html` of the bundle into the page that is checked and published.
///
/// # Errors
/// Returns the reason when a file is missing, a module does not parse or the page has no `<head>`.
pub fn compose(files: &BTreeMap<String, Vec<u8>>) -> Result<String, ComposeError> {
    let Some(index) = files.get("index.html") else {
        return err("the bundle has no index.html");
    };
    let html = String::from_utf8(index.clone())
        .map_err(|_| ComposeError("index.html is not UTF-8 text".into()))?;
    let pre = prescan(&html)?;

    // Modules: every one reachable from the page.
    let mut modules: BTreeMap<String, Module> = BTreeMap::new();
    let mut inline: Vec<Module> = Vec::new();
    let mut queue: Vec<String> = Vec::new();
    for code in &pre.inline {
        let m = rewrite_module("index.html", code)?;
        queue.extend(m.deps.iter().cloned());
        inline.push(m);
    }
    for src in pre.scripts.iter().flatten() {
        match resolve("index.html", src) {
            Some(p) => queue.push(p),
            None => return err(format!("index.html: script src {src} is not a bundle file")),
        }
    }
    while let Some(path) = queue.pop() {
        if modules.contains_key(&path) {
            continue;
        }
        let Some(bytes) = files.get(&path) else {
            return err(format!("{path} is imported but is not in the bundle"));
        };
        let code = std::str::from_utf8(bytes)
            .map_err(|_| ComposeError(format!("{path} is not UTF-8 text")))?;
        let m = rewrite_module(&path, code)?;
        queue.extend(m.deps.iter().cloned());
        modules.insert(path, m);
    }

    // The icons: names used as string literals, and the defaults for the domains in the manifest.
    let known = icon_set();
    let mut used: BTreeSet<String> = BTreeSet::new();
    for m in modules.values().chain(&inline) {
        used.extend(m.strings.iter().filter(|s| known.contains_key(*s)).cloned());
    }
    if let Some(app) = files
        .get("app.json")
        .and_then(|b| serde_json::from_slice::<Value>(b).ok())
    {
        used.extend(default_icons(&app["access"]));
    }
    let icons: BTreeMap<&str, &str> = used
        .iter()
        .filter_map(|n| {
            known
                .get_key_value(n)
                .map(|(k, v)| (k.as_str(), v.as_str()))
        })
        .collect();

    let imports: BTreeMap<String, String> = modules
        .iter()
        .map(|(p, m)| (format!("@app/{p}"), data_url(p, m.code.as_bytes())))
        .collect();
    // A module loads only when its bytes match a hash of the script policy, which the map's
    // integrity entries hand to the module fetch.
    let integrity: BTreeMap<String, String> = modules
        .iter()
        .map(|(p, m)| (data_url(p, m.code.as_bytes()), sri(m.code.as_bytes())))
        .collect();
    let mut hashes: Vec<String> = integrity.values().cloned().collect();
    // The page's own `<html>` tag is dropped, so its attributes (`lang`) are set by a script.
    let html_attrs = if pre.html_attrs.is_empty() {
        String::new()
    } else {
        let attrs: BTreeMap<&str, &str> = pre
            .html_attrs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        marked(
            MARK_CLASSIC,
            &format!(
                "for (const [k, v] of Object.entries({})) document.documentElement.setAttribute(k, v);",
                serde_json::to_string(&attrs).unwrap_or_default()
            ),
            &mut hashes,
        )
    };
    let sdk = marked(MARK_CLASSIC, SDK_JS, &mut hashes);
    let icons = marked(
        MARK_CLASSIC,
        &format!(
            "ha.ui.registerIcons({});",
            serde_json::to_string(&icons).unwrap_or_default()
        ),
        &mut hashes,
    );
    let map = marked(
        MARK_IMPORTMAP,
        &json!({ "imports": imports, "integrity": integrity })
            .to_string()
            .replace("</", "<\\/"),
        &mut hashes,
    );
    let head_scripts = format!(
        "{html_attrs}{sdk}{icons}<style>{}</style>{map}",
        SDK_CSS.replace("</style", "<\\/style"),
    );
    let hashes = RefCell::new(hashes);

    // The page itself. Module scripts leave their places and follow the page in order, so no app
    // code runs before the whole page is parsed and the bootstrap has seen every element of it.
    // Other scripts, links other than stylesheets and the elements the bootstrap refuses are
    // dropped, as are declarative shadow roots, which would hide elements from it.
    let inline_out: RefCell<std::vec::IntoIter<Module>> = RefCell::new(inline.into_iter());
    let tail = RefCell::new(String::new());
    let first_error: RefCell<Option<ComposeError>> = RefCell::new(None);
    let fail = |e: ComposeError| {
        first_error.borrow_mut().get_or_insert(e);
    };
    let style_buf = RefCell::new(String::new());
    let settings = RewriteStrSettings::new()
        .append_document_content_handler(doctype!(|d| {
            d.remove();
            Ok(())
        }))
        // Comments go, so the integration's scan of the page sees only what the parser builds.
        .append_document_content_handler(doc_comments!(|c| {
            c.remove();
            Ok(())
        }))
        .append_element_content_handler(element!("html", |el: &mut Element<'_, '_>| {
            el.remove_and_keep_content();
            Ok(())
        }))
        .append_element_content_handler(element!("head", |el: &mut Element<'_, '_>| {
            el.remove_and_keep_content();
            Ok(())
        }))
        .append_element_content_handler(element!("link", |el: &mut Element<'_, '_>| {
            let stylesheet = el.get_attribute("rel").is_some_and(|r| {
                r.split_whitespace()
                    .any(|t| t.eq_ignore_ascii_case("stylesheet"))
            });
            if !stylesheet {
                el.remove();
                return Ok(());
            }
            let Some(href) = el.get_attribute("href") else {
                return Ok(());
            };
            let Some(path) = resolve("index.html", &href) else {
                fail(ComposeError(format!(
                    "index.html: stylesheet {href} is not a bundle file"
                )));
                return Ok(());
            };
            let css = files
                .get(&path)
                .and_then(|b| std::str::from_utf8(b).ok())
                .ok_or_else(|| ComposeError(format!("{path} is not in the bundle as text")))
                .and_then(|css| inline_css_urls(&path, css, files));
            match css {
                Ok(css) => el.replace(
                    &format!("<style>{}</style>", css.replace("</style", "<\\/style")),
                    ContentType::Html,
                ),
                Err(e) => fail(e),
            }
            Ok(())
        }))
        .append_element_content_handler(element!("img", |el: &mut Element<'_, '_>| {
            if let Some(src) = el.get_attribute("src")
                && let Some(path) = resolve("index.html", &src)
            {
                match files.get(&path) {
                    Some(bytes) => {
                        let _ = el.set_attribute("src", &data_url(&path, bytes));
                    }
                    None => fail(ComposeError(format!(
                        "index.html: image {src} is not in the bundle"
                    ))),
                }
            }
            Ok(())
        }))
        .append_element_content_handler(element!("style", |_el: &mut Element<'_, '_>| {
            style_buf.borrow_mut().clear();
            Ok(())
        }))
        .append_element_content_handler(text!("style", |chunk: &mut TextChunk<'_>| {
            style_buf.borrow_mut().push_str(chunk.as_str());
            chunk.remove();
            if chunk.last_in_text_node() {
                let css = style_buf.borrow().clone();
                match inline_css_urls("index.html", &css, files) {
                    Ok(out) => chunk.after(&out, ContentType::Html),
                    Err(e) => fail(e),
                }
            }
            Ok(())
        }))
        .append_element_content_handler(element!("script", |el: &mut Element<'_, '_>| {
            let module = el
                .get_attribute("type")
                .is_some_and(|t| t.eq_ignore_ascii_case("module"));
            let code = match (module, el.get_attribute("src")) {
                (false, _) => None,
                (true, Some(src)) => {
                    resolve("index.html", &src).map(|p| format!("import \"@app/{p}\";"))
                }
                (true, None) => inline_out.borrow_mut().next().map(|m| m.code),
            };
            if let Some(code) = code {
                let script = marked(MARK_MODULE, &code, &mut hashes.borrow_mut());
                tail.borrow_mut().push_str(&script);
            }
            el.remove();
            Ok(())
        }))
        .append_element_content_handler(element!(DROPPED, |el: &mut Element<'_, '_>| {
            el.remove();
            Ok(())
        }))
        .append_element_content_handler(element!("template", |el: &mut Element<'_, '_>| {
            el.remove_attribute("shadowrootmode");
            el.remove_attribute("shadowroot");
            Ok(())
        }));
    let page =
        rewrite_str(&html, settings).map_err(|e| ComposeError(format!("index.html: {e}")))?;
    if let Some(e) = first_error.into_inner() {
        return Err(e);
    }
    let policy = script_policy(&hashes.into_inner());
    Ok(format!(
        "{PAGE_OPEN}{HEAD_PREFIX}{policy}{head_scripts}{page}{}",
        tail.into_inner()
    ))
}

/// The second policy, right after the head prefix: scripts run only by the hash of their text,
/// with no host, no scheme and no `'strict-dynamic'`, so nothing loads code from a URL.
#[must_use]
pub fn script_policy(hashes: &[String]) -> String {
    let mut sources: Vec<&str> = Vec::new();
    for h in hashes {
        if !sources.contains(&h.as_str()) {
            sources.push(h);
        }
    }
    let list: Vec<String> = sources.iter().map(|h| format!("'{h}'")).collect();
    format!("{SCRIPT_POLICY_OPEN}{}\">", list.join(" "))
}

/// How the script policy begins; its sources and `">` follow.
pub const SCRIPT_POLICY_OPEN: &str =
    "<meta http-equiv=\"Content-Security-Policy\" content=\"script-src ";

/// `sha256-<base64>` of some bytes, as CSP and subresource integrity write it.
fn sri(bytes: &[u8]) -> String {
    format!("sha256-{}", STANDARD.encode(Sha256::digest(bytes)))
}

/// A marked script element with `code` as its exact text, its hash added to `hashes`. The text
/// is what the parser will hand the bootstrap: line ends are LF and there is no NUL.
fn marked(kind: &str, code: &str, hashes: &mut Vec<String>) -> String {
    let text = script_safe(code)
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\0', "\u{FFFD}");
    hashes.push(sri(text.as_bytes()));
    format!("<script type=\"{kind}\">{text}</script>")
}

/// Elements that open a child document; the bootstrap refuses them too.
const DROPPED: &str = "iframe, frame, frameset, object, embed, fencedframe, portal";

#[cfg(test)]
mod tests {
    use super::*;

    fn page_of(index: &str) -> String {
        let mut files = BTreeMap::new();
        files.insert("index.html".to_string(), index.as_bytes().to_vec());
        compose(&files).expect("composes")
    }

    const START: &str = "<!doctype html><html><head>";

    fn begins_right(page: &str) {
        let want = format!("{START}{HEAD_PREFIX}");
        assert!(
            page.starts_with(&want),
            "page begins with {:?}",
            &page[..60.min(page.len())]
        );
        assert_eq!(PAGE_OPEN, START);
    }

    #[test]
    fn every_page_begins_with_the_start_and_the_head_prefix_at_byte_zero() {
        for index in [
            "<!doctype html><html><head><title>t</title></head><body>x</body></html>",
            "<html lang=\"en\"><head><title>t</title></head><body>x</body></html>",
            "<head><title>t</title></head><body>x</body>",
            "<body>x</body>",
            "<title>t</title><p>x</p>",
            "",
            "\u{feff}<!doctype html><html><head></head><body></body></html>",
            "<!-- hello --><!doctype html><html><head></head><body></body></html>",
            "<script>go()</script><head><title>t</title></head><body></body>",
            "<script type=\"module\">go()</script><head></head>",
            "<html><!--<head>--><head><script>go()</script></head><body></body></html>",
            "<!--<html><head>--><html><body></body></html>",
            "<HTML><HEAD></HEAD><BODY></BODY></HTML>",
            "<html><head lang=\"en\" onload=\"x()\"></head><body></body></html>",
        ] {
            begins_right(&page_of(index));
        }
    }

    #[test]
    fn what_the_app_wrote_comes_after_the_policy() {
        let page = page_of(
            "<script type=\"module\">go()</script><head><title>t</title></head><body>x</body>",
        );
        let policy = page.find("Content-Security-Policy").expect("policy");
        let go = page.find("go()").expect("app script");
        assert!(policy < go);
        assert_eq!(page.matches("<head").count(), 1);
        assert_eq!(page.matches("<html").count(), 1);
        assert_eq!(page.to_ascii_lowercase().matches("<!doctype").count(), 1);
    }

    #[test]
    fn the_composers_scripts_are_marked_and_the_modules_follow_the_page_in_order() {
        let mut files = BTreeMap::new();
        files.insert(
            "index.html".to_string(),
            b"<html lang=\"en\"><head><script type=\"module\" src=\"./a.js\"></script></head><body><p id=\"one\">x</p><script type=\"module\">two()</script><p id=\"three\">y</p></body></html>"
                .to_vec(),
        );
        files.insert("a.js".to_string(), b"one();".to_vec());
        let page = compose(&files).expect("composes");
        let body = &page[PAGE_OPEN.len() + HEAD_PREFIX.len()..];
        // Every script after the prefix carries a marker type; none is left to run on its own.
        for (i, _) in body.match_indices("<script") {
            let tag = &body[i..i + body[i..].find('>').expect("tag end")];
            assert!(
                [MARK_CLASSIC, MARK_MODULE, MARK_IMPORTMAP]
                    .iter()
                    .any(|m| tag == format!("<script type=\"{m}\"")),
                "unmarked script: {tag}"
            );
        }
        let a = page
            .find(&format!(
                "<script type=\"{MARK_MODULE}\">import \"@app/a.js\";"
            ))
            .expect("the src module");
        let two = page.find("two()").expect("the inline module");
        let three = page.find("id=\"three\"").expect("the markup");
        assert!(three < a && a < two, "modules follow the page in order");
        assert!(page.find(MARK_IMPORTMAP).expect("import map") < a);
    }

    #[test]
    fn what_the_bootstrap_refuses_is_dropped_from_the_page() {
        let page = page_of(
            "<body><script>classic()</script><script type=\"importmap\">{}</script>\
             <iframe srcdoc=\"x\"></iframe><object data=\"d\"></object><embed src=\"e\"><fencedframe></fencedframe>\
             <link rel=\"modulepreload\" href=\"./m.js\"><link rel=\"icon\" href=\"./i.png\">\
             <template shadowrootmode=\"closed\"><p>in</p></template><p>kept</p><frameset><frame></frameset></body>",
        );
        // What follows the composer's own head scripts.
        let map = page
            .find(&format!("<script type=\"{MARK_IMPORTMAP}\">"))
            .expect("import map");
        let body = &page[map + page[map..].find("</script>").expect("map end")..];
        for gone in [
            "<iframe",
            "<frame",
            "<object",
            "<embed",
            "<fencedframe",
            "classic()",
            "importmap\">{}",
            "<link",
            "shadowrootmode",
        ] {
            assert!(!body.contains(gone), "{gone} is still in the page");
        }
        assert!(body.contains("<template><p>in</p></template>"));
        assert!(body.contains("<p>kept</p>"));
    }

    #[test]
    fn the_attributes_of_the_html_element_are_kept_but_not_event_handlers() {
        let page = page_of(
            "<!doctype html><html lang=\"en\" dir=\"ltr\" onload=\"x()\"><head></head><body></body></html>",
        );
        begins_right(&page);
        assert!(page.contains(r#"{"dir":"ltr","lang":"en"}"#));
        assert!(!page.contains("onload"));
        let plain = page_of("<html><head></head><body></body></html>");
        assert!(!plain.contains("document.documentElement.setAttribute(k, v)"));
    }

    #[test]
    fn a_page_with_no_head_still_opens_with_the_policy() {
        let page = page_of("<body><main>x</main></body>");
        begins_right(&page);
        assert!(page.contains("<main>x</main>"));
    }
}
