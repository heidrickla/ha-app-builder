//! The bytes compiled into the harness: the SDK, its styles and icon set, the head prefix of
//! architecture section 7 and the host page that plays the panel's side of the protocol.

/// The SDK: addon/sdk/src concatenated in the order of its ORDER file (see build.rs).
pub const SDK_JS: &str = include_str!(concat!(env!("OUT_DIR"), "/sdk.js"));

/// The widget styles.
pub const SDK_CSS: &str = include_str!(concat!(env!("OUT_DIR"), "/sdk.css"));

/// The icon set, `{name: "<svg inner markup>"}`.
pub const ICONS_JSON: &str = include_str!(concat!(env!("OUT_DIR"), "/icons.json"));

/// The first bytes of every composed page: the integration compares them, then `HEAD_PREFIX`,
/// at byte 0, so nothing the app wrote can run before the policy in the prefix.
pub const PAGE_OPEN: &str = "<!doctype html><html><head>";

/// The bootstrap of architecture section 7, as one line of JavaScript. The head prefix's
/// `script-src` allows this script by its hash and, through `'strict-dynamic'`, only what it
/// starts, so every script in the page and in any child document runs after it or not at all.
macro_rules! bootstrap {
    () => {
        concat!(
            "(() => {",
            "'use strict';",
            "const W = window, D = document, O = Object, apply = Reflect.apply;",
            "const own = O.getOwnPropertyDescriptor, define = O.defineProperty;",
            // Every RTC interface goes: Chromium has no switch that blocks WebRTC in one frame.
            "for (const k of O.getOwnPropertyNames(W)) {",
            "if (k.startsWith('RTC') || k.startsWith('webkitRTC')) {",
            "delete W[k];",
            "define(W, k, { value: undefined, writable: false, enumerable: false, configurable: false });",
            "}",
            "}",
            // The originals are kept here and called through apply, so nothing an app script redefines later
            // changes what the guards below see or do.
            "const call = (f, self, ...a) => apply(f, self, a);",
            "const getter = (P, k) => own(P, k).get;",
            "const N = Node.prototype, E = Element.prototype, Doc = Document.prototype, Frag = DocumentFragment.prototype;",
            "const HTML = 'http://www.w3.org/1999/xhtml';",
            "const nodeType = getter(N, 'nodeType'), connected = getter(N, 'isConnected'), parentOf = getter(N, 'parentNode');",
            "const firstChild = getter(N, 'firstChild'), nextSibling = getter(N, 'nextSibling'), ownerDoc = getter(N, 'ownerDocument');",
            "const localName = getter(E, 'localName'), nsOf = getter(E, 'namespaceURI'), shadowOf = getter(E, 'shadowRoot');",
            "const hostOf = getter(ShadowRoot.prototype, 'host'), contentOf = getter(HTMLTemplateElement.prototype, 'content');",
            "const listLength = getter(NodeList.prototype, 'length'), addedNodes = getter(MutationRecord.prototype, 'addedNodes');",
            "const setText = own(N, 'textContent').set, setAsync = own(HTMLScriptElement.prototype, 'async').set;",
            "const getAttr = E.getAttribute, setAttr = E.setAttribute, remove = E.remove, replaceWith = E.replaceWith;",
            "const appendChild = N.appendChild, insertBefore = N.insertBefore, replaceChild = N.replaceChild;",
            "const replaceChildren = E.replaceChildren, fragReplaceChildren = Frag.replaceChildren;",
            "const createElement = Doc.createElement, createElementNS = Doc.createElementNS, createFragment = Doc.createDocumentFragment;",
            "const innerHTML = own(E, 'innerHTML').set, parseFromString = DOMParser.prototype.parseFromString, Parser = DOMParser;",
            "const lower = String.prototype.toLowerCase, indexOf = String.prototype.indexOf, slice = String.prototype.slice;",
            "const has = WeakSet.prototype.has, add = WeakSet.prototype.add, Ex = DOMException;",
            "const all = { 1: E.querySelectorAll, 9: Doc.querySelectorAll, 11: Frag.querySelectorAll };",
            // Elements that open a child document or load code from a URL. None may exist in this page.
            "const REFUSED = O.freeze({ __proto__: null, iframe: 1, frame: 1, object: 1, embed: 1, fencedframe: 1, portal: 1, script: 1, link: 1 });",
            "const refuse = () => {",
            "throw new Ex('This page cannot add iframe, frame, object, embed, script or link elements.', 'NotSupportedError');",
            "};",
            "const kind = (n) => {",
            "try { return call(nodeType, n); } catch (e) { return 0; }",
            "};",
            "const nameOf = (e) => call(lower, call(localName, e));",
            "const isTemplate = (e) => call(localName, e) === 'template' && call(nsOf, e) === HTML;",
            // Whether n or anything under it, template contents and open shadow roots included, is refused.
            "const holds = (n) => {",
            "const k = kind(n);",
            "if (k === 1 && refused(n)) return true;",
            "if (k !== 1 && k !== 9 && k !== 11) return false;",
            "const list = call(all[k], n, '*');",
            "for (let i = 0, m = call(listLength, list); i < m; i++) if (refused(list[i])) return true;",
            "return false;",
            "};",
            "const refused = (e) => {",
            "if (REFUSED[nameOf(e)] === 1) return true;",
            "if (isTemplate(e) && holds(call(contentOf, e))) return true;",
            "const root = call(shadowOf, e);",
            "return !!root && holds(root);",
            "};",
            "const checked = (args) => {",
            "for (let i = 0; i < args.length; i++) if (holds(args[i])) refuse();",
            "};",
            "const lock = (P, k, d) => {",
            "const was = own(P, k);",
            "if (was) define(P, k, O.assign(d, { enumerable: was.enumerable, configurable: false }));",
            "};",
            "const method = (P, k, make) => {",
            "const was = own(P, k);",
            "if (was) lock(P, k, { value: make(was.value), writable: false });",
            "};",
            "const setter = (P, k, make) => {",
            "const was = own(P, k);",
            "if (was) lock(P, k, { get: was.get, set: make(was.set) });",
            "};",
            // The nodes ctx.innerHTML = html would make, parsed in a detached element of the same kind so
            // nothing connects before it is inspected. A custom element name parses as any unknown element.
            "const parse = (doc, ns, name, html) => {",
            "const stand = call(createElementNS, doc, ns, ns === HTML && call(indexOf, name, '-') >= 0 ? 'div' : name);",
            "call(innerHTML, stand, html);",
            "const from = isTemplate(stand) ? call(contentOf, stand) : stand;",
            "const f = call(createFragment, doc);",
            "for (let c = call(firstChild, from); c; c = call(firstChild, from)) call(appendChild, f, c);",
            "if (holds(f)) refuse();",
            "return f;",
            "};",
            "const parseIn = (el, html) => parse(call(ownerDoc, el), call(nsOf, el), call(localName, el), html);",
            "const text = (v) => (v === null ? '' : String(v));",
            // Names and markup that would create a refused element.
            "method(Doc, 'createElement', (orig) => function (name, options) {",
            "const n = String(name);",
            "if (REFUSED[call(lower, n)] === 1) refuse();",
            "return call(orig, this, n, options);",
            "});",
            "method(Doc, 'createElementNS', (orig) => function (ns, qname, options) {",
            "const q = String(qname);",
            "if (REFUSED[call(lower, call(slice, q, call(indexOf, q, ':') + 1))] === 1) refuse();",
            "return call(orig, this, ns, q, options);",
            "});",
            "method(DOMImplementation.prototype, 'createDocument', (orig) => function (ns, qname, doctype) {",
            "const q = text(qname);",
            "if (REFUSED[call(lower, call(slice, q, call(indexOf, q, ':') + 1))] === 1) refuse();",
            "return call(orig, this, ns, q, doctype);",
            "});",
            "method(CustomElementRegistry.prototype, 'define', (orig) => function (name, ctor, options) {",
            "const ext = options == null ? undefined : options.extends;",
            "if (ext !== undefined && REFUSED[call(lower, String(ext))] === 1) refuse();",
            "return call(orig, this, name, ctor, ext === undefined ? undefined : { extends: String(ext) });",
            "});",
            "setter(E, 'innerHTML', () => function (v) {",
            "const f = parseIn(this, text(v));",
            "call(isTemplate(this) ? fragReplaceChildren : replaceChildren, isTemplate(this) ? call(contentOf, this) : this, f);",
            "});",
            "setter(ShadowRoot.prototype, 'innerHTML', () => function (v) {",
            "call(fragReplaceChildren, this, parseIn(call(hostOf, this), text(v)));",
            "});",
            "setter(E, 'outerHTML', (orig) => function (v) {",
            "const html = text(v), p = call(parentOf, this);",
            "if (p === null || kind(p) === 9) return call(orig, this, html);",
            "const f = kind(p) === 1 ? parseIn(p, html) : parse(call(ownerDoc, this), HTML, 'body', html);",
            "call(replaceChild, p, f, this);",
            "});",
            "method(E, 'insertAdjacentHTML', (orig) => function (where, markup) {",
            "const w = call(lower, String(where)), html = String(markup);",
            "const outside = w === 'beforebegin' || w === 'afterend';",
            "const p = call(parentOf, this);",
            "if ((!outside && w !== 'afterbegin' && w !== 'beforeend') || (outside && (p === null || kind(p) === 9))) return call(orig, this, w, html);",
            "const ctx = outside ? p : this;",
            "const plain = kind(ctx) !== 1 || (call(localName, ctx) === 'html' && call(nsOf, ctx) === HTML);",
            "const f = plain ? parse(call(ownerDoc, this), HTML, 'body', html) : parseIn(ctx, html);",
            "if (w === 'beforebegin') call(insertBefore, p, f, this);",
            "else if (w === 'afterend') call(insertBefore, p, f, call(nextSibling, this));",
            "else if (w === 'afterbegin') call(insertBefore, this, f, call(firstChild, this));",
            "else call(appendChild, this, f);",
            "});",
            // These keep their own parsers, so the markup is inspected first with the same context.
            "for (const P of [E, ShadowRoot.prototype]) {",
            "for (const k of ['setHTMLUnsafe', 'setHTML']) {",
            "method(P, k, (orig) => function (markup, options) {",
            "const html = String(markup);",
            "parseIn(P === E ? this : call(hostOf, this), html);",
            "return call(orig, this, html, options);",
            "});",
            "}",
            "}",
            "for (const k of ['parseHTMLUnsafe', 'parseHTML']) {",
            "method(Document, k, (orig) => function (markup, options) {",
            "const html = String(markup);",
            "if (holds(call(parseFromString, new Parser(), html, 'text/html'))) refuse();",
            "return call(orig, this, html, options);",
            "});",
            "}",
            "method(Range.prototype, 'createContextualFragment', (orig) => function (markup) {",
            "const f = call(orig, this, String(markup));",
            "if (holds(f)) refuse();",
            "return f;",
            "});",
            "method(DOMParser.prototype, 'parseFromString', (orig) => function (markup, type) {",
            "const d = call(orig, this, String(markup), String(type));",
            "if (holds(d)) refuse();",
            "return d;",
            "});",
            "if (W.XSLTProcessor) {",
            "for (const k of ['transformToFragment', 'transformToDocument']) {",
            "method(XSLTProcessor.prototype, k, (orig) => function () {",
            "const r = apply(orig, this, arguments);",
            "if (holds(r)) refuse();",
            "return r;",
            "});",
            "}",
            "}",
            "for (const k of ['write', 'writeln']) method(Doc, k, () => () => refuse());",
            "method(Doc, 'execCommand', (orig) => function (command, ui, value) {",
            "const c = String(command);",
            "if (call(lower, c) === 'inserthtml') refuse();",
            "return call(orig, this, c, ui, value);",
            "});",
            // Every way of putting a node into a tree refuses one that holds a refused element.
            "const insert = (P, k) => method(P, k, (orig) => function () {",
            "checked(arguments);",
            "return apply(orig, this, arguments);",
            "});",
            "for (const k of ['appendChild', 'insertBefore', 'replaceChild']) insert(N, k);",
            "for (const P of [E, Doc, Frag]) for (const k of ['append', 'prepend', 'replaceChildren', 'moveBefore']) insert(P, k);",
            "for (const P of [E, CharacterData.prototype, DocumentType.prototype]) for (const k of ['before', 'after', 'replaceWith']) insert(P, k);",
            "for (const k of ['insertAdjacentElement', 'insertNode', 'surroundContents']) insert(k === 'insertAdjacentElement' ? E : Range.prototype, k);",
            // A frame element, should one exist, never hands out its document.
            "for (const C of [W.HTMLIFrameElement, W.HTMLFrameElement, W.HTMLObjectElement, W.HTMLEmbedElement]) {",
            "if (!C) continue;",
            "for (const k of ['contentWindow', 'contentDocument']) lock(C.prototype, k, { get: () => null });",
            "method(C.prototype, 'getSVGDocument', () => () => null);",
            "}",
            // Module specifiers that name a host resolve to nothing, so import() cannot fetch.
            "const block = call(createElement, D, 'script');",
            "call(setAttr, block, 'type', 'importmap');",
            "call(setText, block, JSON.stringify({ imports: { 'http:/': null, 'https:/': null } }));",
            "const ours = new WeakSet([block]);",
            "call(appendChild, D.head || D.documentElement, block);",
            // The composer's own scripts carry a marker type and run only once copied by this script, while
            // the page parses; anything refused that still appears is removed.
            "const MARKS = { __proto__: null, 'text/ab-classic': '', 'text/ab-module': 'module', 'text/ab-importmap': 'importmap' };",
            "let parsing = true;",
            "const getText = own(N, 'textContent').get;",
            "const activate = (e, mark) => {",
            "const s = call(createElement, D, 'script');",
            "call(add, ours, s);",
            "if (mark) call(setAttr, s, 'type', mark);",
            "call(setAsync, s, false);",
            "call(setText, s, call(getText, e));",
            "call(replaceWith, e, s);",
            "};",
            // The parser adds a script before all of its text, so a marked script waits, in page order, until
            // a node after it shows the parser has closed it, or until the page is parsed.
            "const queue = { __proto__: null };",
            "let first = 0, next = 0;",
            "const closed = (e) => {",
            "for (let n = e; n; n = call(parentOf, n)) if (call(nextSibling, n)) return true;",
            "return false;",
            "};",
            "const flush = (all) => {",
            "while (first < next && (all || closed(queue[first]))) {",
            "const e = queue[first];",
            "queue[first++] = undefined;",
            "if (call(connected, e)) activate(e, MARKS[call(getAttr, e, 'type')]);",
            "}",
            "};",
            // live: a node the parser or a script added to the page; otherwise the inert contents of a template.
            "const handle = (e, live) => {",
            "if (call(has, ours, e) || (live && !call(connected, e))) return;",
            "const name = nameOf(e);",
            "const mark = name === 'script' ? MARKS[call(getAttr, e, 'type')] : undefined;",
            "if (live && parsing && mark !== undefined) queue[next++] = e;",
            "else if (REFUSED[name] === 1) call(remove, e);",
            "else if (isTemplate(e)) sweep(call(contentOf, e), false);",
            "};",
            "const sweep = (n, live) => {",
            "const k = kind(n);",
            "if (k === 1) handle(n, live);",
            "if (k !== 1 && k !== 11) return;",
            "const list = call(all[k], n, '*');",
            "for (let i = 0, m = call(listLength, list); i < m; i++) handle(list[i], live);",
            "};",
            "const records = (rs) => {",
            "for (let i = 0; i < rs.length; i++) {",
            "const nodes = call(addedNodes, rs[i]);",
            "for (let j = 0, m = call(listLength, nodes); j < m; j++) sweep(nodes[j], true);",
            "}",
            "flush(false);",
            "};",
            "const mo = new MutationObserver(records);",
            "mo.observe(D, { childList: true, subtree: true });",
            "D.addEventListener('DOMContentLoaded', (e) => {",
            "if (!e.isTrusted) return;",
            "records(mo.takeRecords());",
            "flush(true);",
            "parsing = false;",
            "});",
            "})();",
        )
    };
}

/// The bootstrap's text; `HEAD_PREFIX` allows it by its SHA-256.
pub const BOOTSTRAP_JS: &str = bootstrap!();

/// The marker types the composer gives its own scripts; only the bootstrap turns them into
/// running scripts, and only while the page parses.
pub const MARK_CLASSIC: &str = "text/ab-classic";
pub const MARK_MODULE: &str = "text/ab-module";
pub const MARK_IMPORTMAP: &str = "text/ab-importmap";

/// The first children of `<head>` in every published page, byte for byte: the policy, then the
/// bootstrap, so nothing the app wrote runs before either.
pub const HEAD_PREFIX: &str = concat!(
    "<meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"",
    "default-src 'none'; script-src 'sha256-GpI49up5VdOTglZYiy6eCXhz1c82La77APQ/qkZd6/w=' 'strict-dynamic'; ",
    "style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; ",
    "connect-src 'none'; frame-src 'none'; child-src 'none'; worker-src 'none'; ",
    "object-src 'none'; manifest-src 'none'; form-action 'none'; base-uri 'none'\">",
    "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><script>",
    bootstrap!(),
    "</script>"
);

/// The panel side of protocol v1, run in the host page.
pub const HOST_JS: &str = include_str!("../assets/host.js");

/// axe-core, published as an npm package and pinned here and in the Dockerfile.
pub const AXE_VERSION: &str = "4.14.0";
pub const AXE_TARBALL_SHA256: &str =
    "2277b0a3ef47af9b52497faa3e71598e86e0a0e5e6eb295207a5657ede4709af";
