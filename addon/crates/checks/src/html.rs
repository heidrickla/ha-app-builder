//! `html`: what an app page may not carry (section 12), found with `lol_html`; and the inline
//! module scripts, which the `js` check parses.

use crate::model::{Bundle, Diagnostic, ext_is};
use crate::text::LineIndex;
use lol_html::html_content::Element;
use lol_html::{RewriteStrSettings, element, rewrite_str, text};
use std::cell::RefCell;

const URL_ATTRS: &[&str] = &["src", "href", "action", "srcset", "poster"];
/// Elements that change where the page loads from, or open a child document.
const FORBIDDEN: &[&str] = &[
    "base",
    "iframe",
    "frame",
    "frameset",
    "object",
    "embed",
    "fencedframe",
    "portal",
];

/// A `<script type="module">` with its code inline.
pub struct InlineScript {
    pub path: String,
    /// Byte offset of the code in the page.
    pub offset: usize,
    pub code: String,
}

#[derive(Default)]
pub struct HtmlScan {
    diagnostics: Vec<Diagnostic>,
    pub scripts: Vec<InlineScript>,
}

impl HtmlScan {
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        self.diagnostics.clone()
    }
}

/// Scans every `.html` file of the bundle.
pub fn scan_all(bundle: &Bundle) -> HtmlScan {
    let mut all = HtmlScan::default();
    for (path, _) in bundle.authored() {
        if ext_is(path, "html")
            && let Some(text) = bundle.text(path)
        {
            let one = scan(path, text);
            all.diagnostics.extend(one.diagnostics);
            all.scripts.extend(one.scripts);
        }
    }
    all
}

fn is_external(url: &str) -> bool {
    let u = url.trim_start().to_ascii_lowercase();
    u.starts_with("http:") || u.starts_with("https:") || u.starts_with("//")
}

fn scan(path: &str, text: &str) -> HtmlScan {
    let lines = LineIndex::new(text);
    let diags = RefCell::new(Vec::new());
    let scripts = RefCell::new(Vec::<InlineScript>::new());
    // Set by the element handler of an inline module script, filled by its text handler.
    let open_script = RefCell::new(false);
    let report = |rule: &str, message: String, offset: usize| {
        diags
            .borrow_mut()
            .push(Diagnostic::new(path, rule, message).at(lines.pos(offset)));
    };

    let element_handler = |el: &mut Element<'_, '_>| {
        let tag = el.tag_name();
        let start = el.source_location().bytes().start;
        if FORBIDDEN.contains(&tag.as_str()) {
            report(
                "forbidden-element",
                format!("`<{tag}>` is not allowed"),
                start,
            );
        }
        if tag == "meta" && el.get_attribute("http-equiv").is_some() {
            report(
                "forbidden-element",
                "`<meta http-equiv>` is not allowed".into(),
                start,
            );
        }
        if tag == "form" && el.get_attribute("action").is_some() {
            report(
                "form-action",
                "`<form action>` is not allowed".into(),
                start,
            );
        }
        for attr in el.attributes() {
            let name = attr.name();
            let at = attr
                .name_source_location()
                .map_or(start, |l| l.bytes().start);
            if name.starts_with("on") {
                report(
                    "event-handler",
                    format!("`{name}` is an inline event handler; add the listener in a module"),
                    at,
                );
            }
            if URL_ATTRS.contains(&name.as_str()) {
                let value = attr.value();
                let urls: Vec<&str> = if name == "srcset" {
                    value
                        .split(',')
                        .filter_map(|c| c.split_whitespace().next())
                        .collect()
                } else {
                    vec![value.as_str()]
                };
                if let Some(u) = urls.into_iter().find(|u| is_external(u)) {
                    report(
                        "external-url",
                        format!(
                            "`{name}` points to {u}; the page loads nothing from outside the app"
                        ),
                        at,
                    );
                }
            }
        }
        if tag == "script" {
            let module = el
                .get_attribute("type")
                .is_some_and(|t| t.eq_ignore_ascii_case("module"));
            if !module {
                report("script-type", "scripts are `type=\"module\"`".into(), start);
            }
            *open_script.borrow_mut() = module && el.get_attribute("src").is_none();
        }
        Ok(())
    };

    let script_text = |chunk: &mut lol_html::html_content::TextChunk<'_>| {
        if !*open_script.borrow() {
            return Ok(());
        }
        let mut list = scripts.borrow_mut();
        let offset = chunk.source_location().bytes().start;
        match list.last_mut() {
            Some(s) if s.path == path && s.offset + s.code.len() == offset => {
                s.code.push_str(chunk.as_str());
            }
            _ => list.push(InlineScript {
                path: path.to_string(),
                offset,
                code: chunk.as_str().to_string(),
            }),
        }
        Ok(())
    };

    let settings = RewriteStrSettings::new()
        .append_element_content_handler(element!("*", element_handler))
        .append_element_content_handler(text!("script", script_text));
    // The rewrite output is discarded; a page lol_html cannot read is reported as such.
    if let Err(e) = rewrite_str(text, settings) {
        diags
            .borrow_mut()
            .push(Diagnostic::new(path, "parse", e.to_string()));
    }
    HtmlScan {
        diagnostics: diags.into_inner(),
        scripts: scripts.into_inner(),
    }
}
