//! `js`: parse every module with oxc, build its scoping, and apply the builder's own rules
//! (section 12) over it. The same walk collects the call sites and `ha.ui` spec literals that the
//! `calls`, `services`, `entities` and `icons` checks read.

use crate::html::HtmlScan;
use crate::model::{Diagnostic, Input, ext_is};
use crate::text::LineIndex;
use oxc_allocator::Allocator;
use oxc_ast::ast::{
    Argument, AssignmentExpression, AssignmentTarget, AssignmentTargetProperty,
    AssignmentTargetPropertyIdentifier, AssignmentTargetPropertyProperty, BinaryOperator,
    BindingPattern, BindingProperty, CallExpression, ComputedMemberExpression,
    ExportAllDeclaration, ExportFromDeclaration, Expression, IdentifierReference,
    ImportDeclaration, ImportExpression, ImportMeta, ObjectExpression, ObjectPropertyKind,
    PropertyKey, SimpleAssignmentTarget, StaticMemberExpression, StringLiteral, VariableDeclarator,
};
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_semantic::{Scoping, SemanticBuilder};
use oxc_span::{GetSpan, SourceType};
use std::collections::BTreeSet;

/// Browser globals an app may use besides `ha`. Network, storage, eval and navigation names are
/// not here: each has its own rule.
const ALLOWED: &[&str] = &[
    "undefined",
    "NaN",
    "Infinity",
    "globalThis",
    "window",
    "self",
    "document",
    "navigator",
    "console",
    "Object",
    "Array",
    "String",
    "Number",
    "Boolean",
    "Symbol",
    "BigInt",
    "Math",
    "JSON",
    "Date",
    "RegExp",
    "Map",
    "Set",
    "WeakMap",
    "WeakSet",
    "WeakRef",
    "Promise",
    "Proxy",
    "Reflect",
    "Error",
    "TypeError",
    "RangeError",
    "SyntaxError",
    "ReferenceError",
    "EvalError",
    "URIError",
    "AggregateError",
    "Intl",
    "ArrayBuffer",
    "DataView",
    "Uint8Array",
    "Int8Array",
    "Uint16Array",
    "Int16Array",
    "Uint32Array",
    "Int32Array",
    "Float32Array",
    "Float64Array",
    "Uint8ClampedArray",
    "BigInt64Array",
    "BigUint64Array",
    "isNaN",
    "isFinite",
    "parseInt",
    "parseFloat",
    "encodeURIComponent",
    "decodeURIComponent",
    "encodeURI",
    "decodeURI",
    "escape",
    "unescape",
    "structuredClone",
    "queueMicrotask",
    "setTimeout",
    "clearTimeout",
    "setInterval",
    "clearInterval",
    "requestAnimationFrame",
    "cancelAnimationFrame",
    "requestIdleCallback",
    "cancelIdleCallback",
    "getComputedStyle",
    "matchMedia",
    "performance",
    "crypto",
    "AbortController",
    "AbortSignal",
    "URL",
    "URLSearchParams",
    "TextEncoder",
    "TextDecoder",
    "Blob",
    "File",
    "FileReader",
    "FormData",
    "Headers",
    "atob",
    "btoa",
    "Event",
    "CustomEvent",
    "EventTarget",
    "KeyboardEvent",
    "MouseEvent",
    "PointerEvent",
    "TouchEvent",
    "InputEvent",
    "FocusEvent",
    "WheelEvent",
    "DragEvent",
    "ClipboardEvent",
    "Node",
    "Element",
    "HTMLElement",
    "SVGElement",
    "Document",
    "DocumentFragment",
    "ShadowRoot",
    "Text",
    "Comment",
    "NodeList",
    "HTMLCollection",
    "DOMParser",
    "XMLSerializer",
    "DOMRect",
    "DOMTokenList",
    "CSS",
    "CSSStyleSheet",
    "ResizeObserver",
    "IntersectionObserver",
    "MutationObserver",
    "PerformanceObserver",
    "Image",
    "Audio",
    "Option",
    "DOMException",
    "ha",
    "location",
    "history",
    "screen",
    "innerWidth",
    "innerHeight",
    "devicePixelRatio",
    "scrollX",
    "scrollY",
    "pageXOffset",
    "pageYOffset",
    "scrollTo",
    "scrollBy",
    "addEventListener",
    "removeEventListener",
    "dispatchEvent",
    "alert",
    "confirm",
    "prompt",
    "getSelection",
    "focus",
    "blur",
    "print",
    "visualViewport",
    "customElements",
    "HTMLInputElement",
    "HTMLButtonElement",
    "HTMLSelectElement",
    "HTMLTextAreaElement",
    "HTMLDialogElement",
    "HTMLCanvasElement",
    "CanvasRenderingContext2D",
    "Path2D",
    "OffscreenCanvas",
    "ImageData",
    "SVGSVGElement",
    "requestAnimationFrame",
    "Iterator",
    "FinalizationRegistry",
    "SharedArrayBuffer",
    "Atomics",
    "globalThis",
];

const NETWORK: &[&str] = &[
    "fetch",
    "XMLHttpRequest",
    "WebSocket",
    "EventSource",
    "Worker",
    "SharedWorker",
    "importScripts",
];
const STORAGE: &[&str] = &["localStorage", "sessionStorage", "indexedDB", "caches"];
const EVAL: &[&str] = &["eval", "Function"];
const NAVIGATION: &[&str] = &["top", "parent", "opener", "postMessage"];
const HISTORY_NAV: &[&str] = &["pushState", "replaceState", "back", "forward", "go"];
const LOCATION_NAV: &[&str] = &["assign", "replace", "reload"];
const WINDOWS: &[&str] = &["window", "self", "globalThis"];
/// Names that are the page's window object itself.
const WINDOW_OBJECTS: &[&str] = &["window", "self", "globalThis", "top", "parent", "frames"];
/// Members that reach a child document, on whatever object they are read.
const FRAME_MEMBERS: &[&str] = &["contentWindow", "contentDocument", "srcdoc"];
/// Members that load code from a URL outside the page's scripts, on whatever object they are read.
const LOADER_MEMBERS: &[&str] = &[
    "paintWorklet",
    "layoutWorklet",
    "animationWorklet",
    "audioWorklet",
    "sharedStorage",
    "serviceWorker",
];
const WRITES: &[&str] = &["write", "writeln"];

fn is_webrtc(name: &str) -> bool {
    name.starts_with("RTC") || name.starts_with("webkitRTC")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LitKind {
    /// `domain.service` from `ha.call("domain", "service", ...)`.
    CallService,
    /// `what` of `ha.store.get` and `ha.store.set`.
    StoreWhat,
    FetchUrl,
    /// An entity id in a call's target, with the service in `Lit::service`.
    TargetEntity,
    /// A key of a call's `data`, with the service in `Lit::service`.
    DataField,
    /// A `call` field of an action in an `ha.ui` spec.
    SpecCall,
    /// An `entity` field, or a `state` binding naming `entity` or `history`.
    SpecEntity,
    /// A string in a `state` map that is an entity id only if its domain is one.
    SoftEntity,
    SpecIcon,
    IconCall,
}

#[derive(Debug, Clone)]
pub struct Lit {
    pub path: String,
    pub pos: (u32, u32),
    pub kind: LitKind,
    pub value: String,
    pub service: Option<String>,
}

#[derive(Debug, Default)]
pub struct JsFacts {
    pub diagnostics: Vec<Diagnostic>,
    pub lits: Vec<Lit>,
}

/// Parses and checks every `.js` file and every inline module script.
pub fn analyze_all(input: &Input<'_>, html: &HtmlScan) -> JsFacts {
    let files: BTreeSet<&str> = input.bundle.authored().map(|(p, _)| p.as_str()).collect();
    let mut out = JsFacts::default();
    for (path, _) in input.bundle.authored() {
        if ext_is(path, "js")
            && let Some(text) = input.bundle.text(path)
        {
            analyze(path, text, 0, text, &files, &mut out);
        }
    }
    for s in &html.scripts {
        if let Some(page) = input.bundle.text(&s.path) {
            analyze(&s.path, page, s.offset, &s.code, &files, &mut out);
        }
    }
    out
}

/// `code` is `full[base..]` up to its end: the whole file, or an inline script of a page.
fn analyze(
    path: &str,
    full: &str,
    base: usize,
    code: &str,
    files: &BTreeSet<&str>,
    out: &mut JsFacts,
) {
    let lines = LineIndex::new(full);
    let at = |offset: u32| lines.pos(base + offset as usize);
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, code, SourceType::mjs()).parse();
    let mut failed = false;
    for e in parsed.diagnostics.errors() {
        failed = true;
        out.diagnostics.push(diag(
            path,
            "parse",
            &e.message,
            e.labels.first().map(|l| at(l.offset())),
        ));
    }
    if failed {
        return;
    }
    let semantic = SemanticBuilder::new()
        .with_check_syntax_error(true)
        .build(&parsed.program);
    for e in semantic.diagnostics.errors() {
        out.diagnostics.push(diag(
            path,
            "semantic",
            &e.message,
            e.labels.first().map(|l| at(l.offset())),
        ));
    }
    let mut walker = Walker {
        scoping: semantic.semantic.scoping(),
        path,
        lines: &lines,
        base,
        files,
        out,
    };
    walker.visit_program(&parsed.program);
}

fn diag(path: &str, rule: &str, message: &str, pos: Option<(u32, u32)>) -> Diagnostic {
    let d = Diagnostic::new(path, rule, message);
    match pos {
        Some(p) => d.at(p),
        None => d,
    }
}

struct Walker<'s, 'o> {
    scoping: &'s Scoping,
    path: &'s str,
    lines: &'s LineIndex<'s>,
    base: usize,
    files: &'s BTreeSet<&'s str>,
    out: &'o mut JsFacts,
}

impl Walker<'_, '_> {
    fn pos(&self, offset: u32) -> (u32, u32) {
        self.lines.pos(self.base + offset as usize)
    }

    fn rule(&mut self, rule: &str, message: String, offset: u32) {
        let d = Diagnostic::new(self.path, rule, message).at(self.pos(offset));
        self.out.diagnostics.push(d);
    }

    fn lit(&mut self, kind: LitKind, value: String, service: Option<String>, offset: u32) {
        self.out.lits.push(Lit {
            path: self.path.to_string(),
            pos: self.pos(offset),
            kind,
            value,
            service,
        });
    }

    fn lit_s(&mut self, kind: LitKind, s: &StringLiteral<'_>, service: Option<String>) {
        if let Some(v) = str_val(s) {
            self.lit(kind, v, service, s.span.start);
        }
    }

    fn is_global(&self, id: &IdentifierReference<'_>) -> bool {
        id.reference_id
            .get()
            .is_none_or(|r| self.scoping.get_reference(r).symbol_id().is_none())
    }

    /// The names of `a.b.c` rooted at a global, without a leading `window`, `self` or
    /// `globalThis`.
    fn chain(&self, e: &Expression<'_>) -> Option<Vec<String>> {
        let mut names = Vec::new();
        let mut cur = e;
        loop {
            match cur {
                Expression::ParenthesizedExpression(p) => cur = &p.expression,
                Expression::StaticMemberExpression(m) => {
                    names.push(m.property.name.as_str().to_string());
                    cur = &m.object;
                }
                Expression::Identifier(id) if self.is_global(id) => {
                    names.push(id.name.as_str().to_string());
                    break;
                }
                _ => return None,
            }
        }
        names.reverse();
        while names.len() > 1 && WINDOWS.contains(&names[0].as_str()) {
            names.remove(0);
        }
        Some(names)
    }

    /// Whether `e` is the browser's window object: `window`, `self.top` and the like, unbound.
    fn is_window(&self, e: &Expression<'_>) -> bool {
        self.chain(e)
            .is_some_and(|c| c.iter().all(|n| WINDOW_OBJECTS.contains(&n.as_str())))
    }

    /// Whether `e` is the browser's `document`, read directly or from the window object.
    fn is_document(&self, e: &Expression<'_>) -> bool {
        self.chain(e).is_some_and(|c| {
            c.split_last().is_some_and(|(last, rest)| {
                last == "document" && rest.iter().all(|n| WINDOW_OBJECTS.contains(&n.as_str()))
            })
        })
    }

    /// `contentWindow`, a worklet and their kin, on any object. Returns whether it was one.
    fn frame_member(&mut self, name: &str, offset: u32) -> bool {
        if FRAME_MEMBERS.contains(&name) {
            self.rule(
                "no-frames",
                format!("`{name}` reaches a child document; the page has no frames"),
                offset,
            );
            return true;
        }
        if LOADER_MEMBERS.contains(&name) {
            self.rule(
                "no-worklets",
                format!("`{name}` loads code from a URL; the page runs only its own modules"),
                offset,
            );
            return true;
        }
        false
    }

    /// The rules on a member `name` read from `object`, however the read is spelled.
    fn member(&mut self, object: &Expression<'_>, name: &str, offset: u32) {
        if self.frame_member(name, offset) {
            return;
        }
        if is_webrtc(name) && self.is_window(object) {
            self.rule(
                "no-webrtc",
                format!("`{name}` is WebRTC, which the page does not have"),
                offset,
            );
        } else if name == "frames" && self.is_window(object) {
            self.rule(
                "no-frames",
                "`frames` lists child windows; the page has no frames".into(),
                offset,
            );
        } else if WRITES.contains(&name) && self.is_document(object) {
            self.rule(
                "no-document-write",
                format!("`document.{name}` is not allowed; build elements with the DOM"),
                offset,
            );
        }
    }

    /// Destructuring from the window object or `document` reads the same members.
    fn destructured(&mut self, from: &Expression<'_>, keys: &[(String, u32)]) {
        let window = self.is_window(from);
        let document = self.is_document(from);
        for (k, at) in keys {
            if (window && (is_webrtc(k) || k == "frames"))
                || (document && WRITES.contains(&k.as_str()))
            {
                self.member(from, k, *at);
            }
        }
    }

    fn check_source(&mut self, source: &StringLiteral<'_>) {
        match str_val(source) {
            Some(spec) => self.check_import(&spec, source.span.start),
            None => self.rule(
                "import-path",
                "the import path is not valid text".into(),
                source.span.start,
            ),
        }
    }

    fn check_import(&mut self, specifier: &str, offset: u32) {
        let Some(rel) = specifier
            .strip_prefix("./")
            .or_else(|| specifier.starts_with("../").then_some(specifier))
        else {
            self.rule(
                "import-path",
                format!(
                    "`{specifier}` is not a relative path; import a bundle file as `./name.js`"
                ),
                offset,
            );
            return;
        };
        let _ = rel;
        let mut parts: Vec<&str> = self.path.split('/').collect();
        parts.pop();
        for seg in specifier.split('/') {
            match seg {
                "." | "" => {}
                ".." => {
                    if parts.pop().is_none() {
                        self.rule(
                            "import-path",
                            format!("`{specifier}` leaves the app's folder"),
                            offset,
                        );
                        return;
                    }
                }
                s => parts.push(s),
            }
        }
        let target = parts.join("/");
        if !self.files.contains(target.as_str()) {
            self.rule(
                "import-path",
                format!("`{specifier}` is not a file in the app (looked for {target})"),
                offset,
            );
        } else if !ext_is(&target, "js") {
            self.rule(
                "import-path",
                format!("`{specifier}` is not a JavaScript module"),
                offset,
            );
        }
    }

    fn string_arg(
        &mut self,
        call: &CallExpression<'_>,
        index: usize,
        what: &str,
        who: &str,
    ) -> Option<String> {
        let arg = call.arguments.get(index).and_then(Argument::as_expression);
        let value = arg.and_then(literal);
        if value.is_none() {
            let offset = arg.map_or(call.span.start, |a| a.span().start);
            self.rule(
                "literal-call",
                format!("{who}: {what} must be a string literal so the manifest can be checked"),
                offset,
            );
        }
        value
    }

    fn ha_call(&mut self, call: &CallExpression<'_>, path: &[String]) {
        let who = path.join(".");
        match path
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            ["ha", "call"] => {
                let domain = self.string_arg(call, 0, "the domain", &who);
                let service = self.string_arg(call, 1, "the service", &who);
                let svc = domain.zip(service).map(|(d, s)| format!("{d}.{s}"));
                if let Some(svc) = &svc {
                    self.lit(LitKind::CallService, svc.clone(), None, call.span.start);
                }
                if let Some(Expression::ObjectExpression(o)) =
                    call.arguments.get(2).and_then(Argument::as_expression)
                {
                    for prop in &o.properties {
                        if let ObjectPropertyKind::ObjectProperty(p) = prop
                            && let Some(name) = key_name(&p.key)
                        {
                            self.lit(LitKind::DataField, name, svc.clone(), p.key.span().start);
                        }
                    }
                }
                if let Some(t) = call.arguments.get(3).and_then(Argument::as_expression) {
                    self.targets(t, svc.as_ref());
                }
            }
            ["ha", "store", "get" | "set"] => {
                if let Some(what) = self.string_arg(call, 0, "the store name", &who) {
                    self.lit(LitKind::StoreWhat, what, None, call.span.start);
                }
            }
            ["ha", "fetch"] => {
                if let Some(url) = self.string_arg(call, 0, "the URL", &who) {
                    self.lit(LitKind::FetchUrl, url, None, call.span.start);
                }
            }
            ["ha", "ui", "icon"] => {
                if let Some(Expression::StringLiteral(s)) =
                    call.arguments.first().and_then(Argument::as_expression)
                {
                    self.lit_s(LitKind::IconCall, s, None);
                }
            }
            ["ha", "ui", ..] => {
                for arg in &call.arguments {
                    if let Some(e) = arg.as_expression() {
                        self.spec(e);
                    }
                }
            }
            _ => {}
        }
    }

    /// Entity ids named by a call target: a string, an array of strings, or `{entity_id}`.
    fn targets(&mut self, e: &Expression<'_>, service: Option<&String>) {
        match e.get_inner_expression() {
            Expression::StringLiteral(s) => {
                self.lit_s(LitKind::TargetEntity, s, service.cloned());
            }
            Expression::ArrayExpression(a) => {
                for el in &a.elements {
                    if let Some(item) = el.as_expression() {
                        self.targets(item, service);
                    }
                }
            }
            Expression::ObjectExpression(o) => {
                for prop in &o.properties {
                    if let ObjectPropertyKind::ObjectProperty(p) = prop
                        && key_is(&p.key, "entity_id")
                    {
                        self.targets(&p.value, service);
                    }
                }
            }
            _ => {}
        }
    }

    /// Walks an `ha.ui` argument for `call`, `target`, `data`, `entity`, `state` and `icon`.
    fn spec(&mut self, e: &Expression<'_>) {
        match e.get_inner_expression() {
            Expression::ArrayExpression(a) => {
                for el in &a.elements {
                    if let Some(item) = el.as_expression() {
                        self.spec(item);
                    }
                }
            }
            Expression::ObjectExpression(o) => self.spec_object(o),
            _ => {}
        }
    }

    fn spec_object(&mut self, o: &ObjectExpression<'_>) {
        let mut service = None;
        for prop in &o.properties {
            if let ObjectPropertyKind::ObjectProperty(p) = prop
                && key_is(&p.key, "call")
                && let Some(v) = literal(&p.value)
            {
                self.lit(LitKind::SpecCall, v.clone(), None, p.value.span().start);
                service = Some(v);
            }
        }
        for prop in &o.properties {
            let ObjectPropertyKind::ObjectProperty(p) = prop else {
                continue;
            };
            let Some(name) = key_name(&p.key) else {
                continue;
            };
            match (name.as_str(), p.value.get_inner_expression()) {
                ("call", _) => {}
                ("target", v) => self.targets(v, service.as_ref()),
                ("data", Expression::ObjectExpression(data)) if service.is_some() => {
                    for d in &data.properties {
                        if let ObjectPropertyKind::ObjectProperty(dp) = d
                            && let Some(field) = key_name(&dp.key)
                        {
                            self.lit(
                                LitKind::DataField,
                                field,
                                service.clone(),
                                dp.key.span().start,
                            );
                        }
                    }
                }
                ("entity", Expression::StringLiteral(s)) => {
                    self.lit_s(LitKind::SpecEntity, s, None);
                }
                ("icon", Expression::StringLiteral(s)) => {
                    self.lit_s(LitKind::SpecIcon, s, None);
                }
                ("state", Expression::ObjectExpression(state)) => self.state_map(state),
                (_, v @ (Expression::ObjectExpression(_) | Expression::ArrayExpression(_))) => {
                    self.spec(v);
                }
                _ => {}
            }
        }
    }

    fn state_map(&mut self, state: &ObjectExpression<'_>) {
        for prop in &state.properties {
            let ObjectPropertyKind::ObjectProperty(p) = prop else {
                continue;
            };
            match p.value.get_inner_expression() {
                Expression::StringLiteral(s) => {
                    self.lit_s(LitKind::SoftEntity, s, None);
                }
                Expression::ObjectExpression(o) => {
                    for inner in &o.properties {
                        if let ObjectPropertyKind::ObjectProperty(ip) = inner
                            && (key_is(&ip.key, "entity") || key_is(&ip.key, "history"))
                            && let Expression::StringLiteral(s) = ip.value.get_inner_expression()
                        {
                            self.lit_s(LitKind::SpecEntity, s, None);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

fn str_val(s: &StringLiteral<'_>) -> Option<String> {
    s.value.as_str().map(str::to_owned)
}

fn key_name(k: &PropertyKey<'_>) -> Option<String> {
    k.static_name().and_then(|n| n.as_str().map(str::to_owned))
}

fn key_is(k: &PropertyKey<'_>, name: &str) -> bool {
    key_name(k).is_some_and(|n| n == name)
}

/// A string literal, or a template literal with no substitutions.
fn literal(e: &Expression<'_>) -> Option<String> {
    match e.get_inner_expression() {
        Expression::StringLiteral(s) => str_val(s),
        Expression::TemplateLiteral(t) if t.expressions.is_empty() && t.quasis.len() == 1 => t
            .quasis[0]
            .value
            .cooked
            .as_ref()
            .and_then(|c| c.as_str().map(str::to_owned)),
        _ => None,
    }
}

fn is_string_code(e: &Expression<'_>) -> bool {
    match e.get_inner_expression() {
        Expression::StringLiteral(_) | Expression::TemplateLiteral(_) => true,
        Expression::BinaryExpression(b) if b.operator == BinaryOperator::Addition => {
            is_string_code(&b.left) || is_string_code(&b.right)
        }
        _ => false,
    }
}

impl<'a> Visit<'a> for Walker<'_, '_> {
    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        if self.is_global(it) {
            let name = it.name.as_str();
            let offset = it.span.start;
            if NETWORK.contains(&name) {
                self.rule("no-network", format!("`{name}` is unavailable: the page has no network; use ha.fetch for an allowed host"), offset);
            } else if STORAGE.contains(&name) {
                self.rule(
                    "no-storage",
                    format!("`{name}` is unavailable: use ha.store"),
                    offset,
                );
            } else if EVAL.contains(&name) {
                self.rule(
                    "no-eval",
                    format!("`{name}` runs code from text and is not allowed"),
                    offset,
                );
            } else if NAVIGATION.contains(&name) {
                self.rule(
                    "no-navigation",
                    format!("`{name}` reaches outside the app's page and is not allowed"),
                    offset,
                );
            } else if is_webrtc(name) {
                self.rule(
                    "no-webrtc",
                    format!("`{name}` is WebRTC, which the page does not have"),
                    offset,
                );
            } else if name == "frames" {
                self.rule(
                    "no-frames",
                    "`frames` lists child windows; the page has no frames".into(),
                    offset,
                );
            } else if !ALLOWED.contains(&name) {
                self.rule("no-undef", format!("`{name}` is not defined"), offset);
            }
        }
        walk::walk_identifier_reference(self, it);
    }

    fn visit_static_member_expression(&mut self, it: &StaticMemberExpression<'a>) {
        let whole = |this: &Self| {
            this.chain(&it.object).map(|mut c| {
                c.push(it.property.name.as_str().to_string());
                if c.len() > 1 && WINDOWS.contains(&c[0].as_str()) {
                    c.remove(0);
                }
                c
            })
        };
        if let Some(path) = whole(self) {
            let p: Vec<&str> = path.iter().map(String::as_str).collect();
            let offset = it.span.start;
            match p.as_slice() {
                // A bare `window.X` is the global X; the identifier visit never sees it.
                [name] if NETWORK.contains(name) => self.rule(
                    "no-network",
                    format!("`window.{name}` is unavailable"),
                    offset,
                ),
                [name] if STORAGE.contains(name) => self.rule(
                    "no-storage",
                    format!("`window.{name}` is unavailable: use ha.store"),
                    offset,
                ),
                [name] if EVAL.contains(name) => self.rule(
                    "no-eval",
                    format!("`window.{name}` runs code from text and is not allowed"),
                    offset,
                ),
                [name] if NAVIGATION.contains(name) => self.rule(
                    "no-navigation",
                    format!("`window.{name}` reaches outside the app's page and is not allowed"),
                    offset,
                ),
                ["navigator", "sendBeacon"] => self.rule(
                    "no-network",
                    "`navigator.sendBeacon` is unavailable: the page has no network".into(),
                    offset,
                ),
                ["document", "cookie"] => self.rule(
                    "no-storage",
                    "`document.cookie` is unavailable: use ha.store".into(),
                    offset,
                ),
                _ => {}
            }
        }
        self.member(
            &it.object,
            it.property.name.as_str(),
            it.property.span.start,
        );
        walk::walk_static_member_expression(self, it);
    }

    fn visit_computed_member_expression(&mut self, it: &ComputedMemberExpression<'a>) {
        if let Some(name) = literal(&it.expression) {
            self.member(&it.object, &name, it.expression.span().start);
        } else if matches!(
            it.expression.get_inner_expression(),
            Expression::NumericLiteral(_)
        ) && self.is_window(&it.object)
        {
            self.rule(
                "no-frames",
                "an index of the window is a child window; the page has no frames".into(),
                it.span.start,
            );
        }
        walk::walk_computed_member_expression(self, it);
    }

    fn visit_binding_property(&mut self, it: &BindingProperty<'a>) {
        if let Some(k) = key_name(&it.key) {
            self.frame_member(&k, it.key.span().start);
        }
        walk::walk_binding_property(self, it);
    }

    fn visit_assignment_target_property_identifier(
        &mut self,
        it: &AssignmentTargetPropertyIdentifier<'a>,
    ) {
        self.frame_member(it.binding.name.as_str(), it.binding.span.start);
        walk::walk_assignment_target_property_identifier(self, it);
    }

    fn visit_assignment_target_property_property(
        &mut self,
        it: &AssignmentTargetPropertyProperty<'a>,
    ) {
        if let Some(k) = key_name(&it.name) {
            self.frame_member(&k, it.name.span().start);
        }
        walk::walk_assignment_target_property_property(self, it);
    }

    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if let (BindingPattern::ObjectPattern(p), Some(init)) = (&it.id, &it.init) {
            let keys: Vec<(String, u32)> = p
                .properties
                .iter()
                .filter_map(|b| key_name(&b.key).map(|k| (k, b.key.span().start)))
                .collect();
            self.destructured(init, &keys);
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if let Some(path) = self.chain(&it.callee) {
            self.ha_call(it, &path);
            let p: Vec<&str> = path.iter().map(String::as_str).collect();
            let offset = it.span.start;
            match p.as_slice() {
                ["open"] => self.rule(
                    "no-navigation",
                    "`window.open` is not allowed".into(),
                    offset,
                ),
                ["location", m] if LOCATION_NAV.contains(m) => {
                    self.rule(
                        "no-navigation",
                        format!("`location.{m}` navigates away from the app"),
                        offset,
                    );
                }
                ["history", m] if HISTORY_NAV.contains(m) => {
                    self.rule(
                        "no-navigation",
                        format!("`history.{m}` is not allowed"),
                        offset,
                    );
                }
                [name @ ("setTimeout" | "setInterval")]
                    if it
                        .arguments
                        .first()
                        .and_then(Argument::as_expression)
                        .is_some_and(is_string_code) =>
                {
                    self.rule(
                        "no-eval",
                        format!("`{name}` with a string runs code from text; pass a function"),
                        offset,
                    );
                }
                _ => {}
            }
        }
        walk::walk_call_expression(self, it);
    }

    fn visit_assignment_expression(&mut self, it: &AssignmentExpression<'a>) {
        let offset = it.span.start;
        let hit = match &it.left {
            AssignmentTarget::AssignmentTargetIdentifier(id) => {
                self.is_global(id) && id.name == "location"
            }
            target => target
                .as_simple_assignment_target()
                .is_some_and(|t| match t {
                    SimpleAssignmentTarget::StaticMemberExpression(m) => self
                        .chain(&m.object)
                        .is_some_and(|c| c.first().is_some_and(|n| n == "location")),
                    _ => false,
                }),
        };
        if hit {
            self.rule(
                "no-navigation",
                "assigning to `location` navigates away from the app".into(),
                offset,
            );
        }
        if let AssignmentTarget::ObjectAssignmentTarget(o) = &it.left {
            let keys: Vec<(String, u32)> = o
                .properties
                .iter()
                .filter_map(|p| match p {
                    AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(i) => {
                        Some((i.binding.name.as_str().to_string(), i.span.start))
                    }
                    AssignmentTargetProperty::AssignmentTargetPropertyProperty(p) => {
                        key_name(&p.name).map(|k| (k, p.name.span().start))
                    }
                })
                .collect();
            self.destructured(&it.right, &keys);
        }
        walk::walk_assignment_expression(self, it);
    }

    fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
        self.rule(
            "no-dynamic-import",
            "`import()` is not allowed; import statically at the top of the module".into(),
            it.span.start,
        );
        walk::walk_import_expression(self, it);
    }

    fn visit_import_meta(&mut self, it: &ImportMeta) {
        self.rule(
            "no-dynamic-import",
            "`import.meta` is not allowed".into(),
            it.span.start,
        );
    }

    fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
        self.check_source(&it.source);
        walk::walk_import_declaration(self, it);
    }

    fn visit_export_from_declaration(&mut self, it: &ExportFromDeclaration<'a>) {
        self.check_source(&it.source);
        walk::walk_export_from_declaration(self, it);
    }

    fn visit_export_all_declaration(&mut self, it: &ExportAllDeclaration<'a>) {
        self.check_source(&it.source);
        walk::walk_export_all_declaration(self, it);
    }
}
