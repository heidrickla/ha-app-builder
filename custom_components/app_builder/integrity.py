"""The integrity of a published page (architecture section 7, page integrity).

The add-on composes the page; this module does not trust it. A page is served only when it starts
with the head prefix, the script policy follows at once and lists only hashes, every script is one
of the composer's marked scripts, and the one import map names only `data:` modules whose bytes
match their integrity. The same check runs at publish and whenever a stored page is loaded.
"""

from __future__ import annotations

import base64
import hashlib
import json
import re
from typing import Any, Final

# The policy and the bootstrap of architecture section 7, byte for byte as the add-on's
# addon/crates/harness/src/assets.rs composes them (pinned by its tests/pins.rs).
HEAD_PREFIX: Final = (
    '<meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="'
    "default-src 'none'; "
    "script-src 'sha256-GpI49up5VdOTglZYiy6eCXhz1c82La77APQ/qkZd6/w=' 'strict-dynamic';"
    " style-src 'unsafe-inline'; img-src data: blob:; font-src data:; "
    "media-src data: blob:; connect-src 'none'; frame-src 'none'; child-src 'none'; "
    "worker-src 'none'; object-src 'none'; manifest-src 'none'; form-action 'none'; "
    "base-uri 'none'\">"
    '<meta name="viewport" content="width=device-width, initial-scale=1"><script>'
    "(() => {'use strict';"
    "const W = window, D = document, O = Object, apply = Reflect.apply;"
    "const own = O.getOwnPropertyDescriptor, define = O.defineProperty;"
    "for (const k of O.getOwnPropertyNames(W)) {"
    "if (k.startsWith('RTC') || k.startsWith('webkitRTC')) {delete W[k];"
    "define(W, k, { value: undefined, writable: false, enumerable: false, configurable:"
    " false });}}const call = (f, self, ...a) => apply(f, self, a);"
    "const getter = (P, k) => own(P, k).get;"
    "const N = Node.prototype, E = Element.prototype, Doc = Document.prototype, Frag = "
    "DocumentFragment.prototype;const HTML = 'http://www.w3.org/1999/xhtml';"
    "const nodeType = getter(N, 'nodeType'), connected = getter(N, 'isConnected'), pare"
    "ntOf = getter(N, 'parentNode');"
    "const firstChild = getter(N, 'firstChild'), nextSibling = getter(N, 'nextSibling')"
    ", ownerDoc = getter(N, 'ownerDocument');"
    "const localName = getter(E, 'localName'), nsOf = getter(E, 'namespaceURI'), shadow"
    "Of = getter(E, 'shadowRoot');"
    "const hostOf = getter(ShadowRoot.prototype, 'host'), contentOf = getter(HTMLTempla"
    "teElement.prototype, 'content');"
    "const listLength = getter(NodeList.prototype, 'length'), addedNodes = getter(Mutat"
    "ionRecord.prototype, 'addedNodes');"
    "const setText = own(N, 'textContent').set, setAsync = own(HTMLScriptElement.protot"
    "ype, 'async').set;"
    "const getAttr = E.getAttribute, setAttr = E.setAttribute, remove = E.remove, repla"
    "ceWith = E.replaceWith;"
    "const appendChild = N.appendChild, insertBefore = N.insertBefore, replaceChild = N"
    ".replaceChild;"
    "const replaceChildren = E.replaceChildren, fragReplaceChildren = Frag.replaceChild"
    "ren;"
    "const createElement = Doc.createElement, createElementNS = Doc.createElementNS, cr"
    "eateFragment = Doc.createDocumentFragment;"
    "const innerHTML = own(E, 'innerHTML').set, parseFromString = DOMParser.prototype.p"
    "arseFromString, Parser = DOMParser;"
    "const lower = String.prototype.toLowerCase, indexOf = String.prototype.indexOf, sl"
    "ice = String.prototype.slice;"
    "const has = WeakSet.prototype.has, add = WeakSet.prototype.add, Ex = DOMException;"
    "const all = { 1: E.querySelectorAll, 9: Doc.querySelectorAll, 11: Frag.querySelect"
    "orAll };"
    "const REFUSED = O.freeze({ __proto__: null, iframe: 1, frame: 1, object: 1, embed:"
    " 1, fencedframe: 1, portal: 1, script: 1, link: 1 });const refuse = () => {"
    "throw new Ex('This page cannot add iframe, frame, object, embed, script or link el"
    "ements.', 'NotSupportedError');};const kind = (n) => {"
    "try { return call(nodeType, n); } catch (e) { return 0; }};"
    "const nameOf = (e) => call(lower, call(localName, e));"
    "const isTemplate = (e) => call(localName, e) === 'template' && call(nsOf, e) === H"
    "TML;const holds = (n) => {const k = kind(n);"
    "if (k === 1 && refused(n)) return true;"
    "if (k !== 1 && k !== 9 && k !== 11) return false;"
    "const list = call(all[k], n, '*');"
    "for (let i = 0, m = call(listLength, list); i < m; i++) if (refused(list[i])) retu"
    "rn true;return false;};const refused = (e) => {"
    "if (REFUSED[nameOf(e)] === 1) return true;"
    "if (isTemplate(e) && holds(call(contentOf, e))) return true;"
    "const root = call(shadowOf, e);return !!root && holds(root);};"
    "const checked = (args) => {"
    "for (let i = 0; i < args.length; i++) if (holds(args[i])) refuse();};"
    "const lock = (P, k, d) => {const was = own(P, k);"
    "if (was) define(P, k, O.assign(d, { enumerable: was.enumerable, configurable: fals"
    "e }));};const method = (P, k, make) => {const was = own(P, k);"
    "if (was) lock(P, k, { value: make(was.value), writable: false });};"
    "const setter = (P, k, make) => {const was = own(P, k);"
    "if (was) lock(P, k, { get: was.get, set: make(was.set) });};"
    "const parse = (doc, ns, name, html) => {"
    "const stand = call(createElementNS, doc, ns, ns === HTML && call(indexOf, name, '-"
    "') >= 0 ? 'div' : name);call(innerHTML, stand, html);"
    "const from = isTemplate(stand) ? call(contentOf, stand) : stand;"
    "const f = call(createFragment, doc);"
    "for (let c = call(firstChild, from); c; c = call(firstChild, from)) call(appendChi"
    "ld, f, c);if (holds(f)) refuse();return f;};"
    "const parseIn = (el, html) => parse(call(ownerDoc, el), call(nsOf, el), call(local"
    "Name, el), html);const text = (v) => (v === null ? '' : String(v));"
    "method(Doc, 'createElement', (orig) => function (name, options) {"
    "const n = String(name);if (REFUSED[call(lower, n)] === 1) refuse();"
    "return call(orig, this, n, options);});"
    "method(Doc, 'createElementNS', (orig) => function (ns, qname, options) {"
    "const q = String(qname);"
    "if (REFUSED[call(lower, call(slice, q, call(indexOf, q, ':') + 1))] === 1) refuse("
    ");return call(orig, this, ns, q, options);});"
    "method(DOMImplementation.prototype, 'createDocument', (orig) => function (ns, qnam"
    "e, doctype) {const q = text(qname);"
    "if (REFUSED[call(lower, call(slice, q, call(indexOf, q, ':') + 1))] === 1) refuse("
    ");return call(orig, this, ns, q, doctype);});"
    "method(CustomElementRegistry.prototype, 'define', (orig) => function (name, ctor, "
    "options) {const ext = options == null ? undefined : options.extends;"
    "if (ext !== undefined && REFUSED[call(lower, String(ext))] === 1) refuse();"
    "return call(orig, this, name, ctor, ext === undefined ? undefined : { extends: Str"
    "ing(ext) });});setter(E, 'innerHTML', () => function (v) {"
    "const f = parseIn(this, text(v));"
    "call(isTemplate(this) ? fragReplaceChildren : replaceChildren, isTemplate(this) ? "
    "call(contentOf, this) : this, f);});"
    "setter(ShadowRoot.prototype, 'innerHTML', () => function (v) {"
    "call(fragReplaceChildren, this, parseIn(call(hostOf, this), text(v)));});"
    "setter(E, 'outerHTML', (orig) => function (v) {"
    "const html = text(v), p = call(parentOf, this);"
    "if (p === null || kind(p) === 9) return call(orig, this, html);"
    "const f = kind(p) === 1 ? parseIn(p, html) : parse(call(ownerDoc, this), HTML, 'bo"
    "dy', html);call(replaceChild, p, f, this);});"
    "method(E, 'insertAdjacentHTML', (orig) => function (where, markup) {"
    "const w = call(lower, String(where)), html = String(markup);"
    "const outside = w === 'beforebegin' || w === 'afterend';"
    "const p = call(parentOf, this);"
    "if ((!outside && w !== 'afterbegin' && w !== 'beforeend') || (outside && (p === nu"
    "ll || kind(p) === 9))) return call(orig, this, w, html);"
    "const ctx = outside ? p : this;"
    "const plain = kind(ctx) !== 1 || (call(localName, ctx) === 'html' && call(nsOf, ct"
    "x) === HTML);"
    "const f = plain ? parse(call(ownerDoc, this), HTML, 'body', html) : parseIn(ctx, h"
    "tml);if (w === 'beforebegin') call(insertBefore, p, f, this);"
    "else if (w === 'afterend') call(insertBefore, p, f, call(nextSibling, this));"
    "else if (w === 'afterbegin') call(insertBefore, this, f, call(firstChild, this));"
    "else call(appendChild, this, f);});for (const P of [E, ShadowRoot.prototype]) {"
    "for (const k of ['setHTMLUnsafe', 'setHTML']) {"
    "method(P, k, (orig) => function (markup, options) {const html = String(markup);"
    "parseIn(P === E ? this : call(hostOf, this), html);"
    "return call(orig, this, html, options);});}}"
    "for (const k of ['parseHTMLUnsafe', 'parseHTML']) {"
    "method(Document, k, (orig) => function (markup, options) {"
    "const html = String(markup);"
    "if (holds(call(parseFromString, new Parser(), html, 'text/html'))) refuse();"
    "return call(orig, this, html, options);});}"
    "method(Range.prototype, 'createContextualFragment', (orig) => function (markup) {"
    "const f = call(orig, this, String(markup));if (holds(f)) refuse();return f;});"
    "method(DOMParser.prototype, 'parseFromString', (orig) => function (markup, type) {"
    "const d = call(orig, this, String(markup), String(type));if (holds(d)) refuse();"
    "return d;});if (W.XSLTProcessor) {"
    "for (const k of ['transformToFragment', 'transformToDocument']) {"
    "method(XSLTProcessor.prototype, k, (orig) => function () {"
    "const r = apply(orig, this, arguments);if (holds(r)) refuse();return r;});}}"
    "for (const k of ['write', 'writeln']) method(Doc, k, () => () => refuse());"
    "method(Doc, 'execCommand', (orig) => function (command, ui, value) {"
    "const c = String(command);if (call(lower, c) === 'inserthtml') refuse();"
    "return call(orig, this, c, ui, value);});"
    "const insert = (P, k) => method(P, k, (orig) => function () {checked(arguments);"
    "return apply(orig, this, arguments);});"
    "for (const k of ['appendChild', 'insertBefore', 'replaceChild']) insert(N, k);"
    "for (const P of [E, Doc, Frag]) for (const k of ['append', 'prepend', 'replaceChil"
    "dren', 'moveBefore']) insert(P, k);"
    "for (const P of [E, CharacterData.prototype, DocumentType.prototype]) for (const k"
    " of ['before', 'after', 'replaceWith']) insert(P, k);"
    "for (const k of ['insertAdjacentElement', 'insertNode', 'surroundContents']) inser"
    "t(k === 'insertAdjacentElement' ? E : Range.prototype, k);"
    "for (const C of [W.HTMLIFrameElement, W.HTMLFrameElement, W.HTMLObjectElement, W.H"
    "TMLEmbedElement]) {if (!C) continue;"
    "for (const k of ['contentWindow', 'contentDocument']) lock(C.prototype, k, { get: "
    "() => null });method(C.prototype, 'getSVGDocument', () => () => null);}"
    "const block = call(createElement, D, 'script');"
    "call(setAttr, block, 'type', 'importmap');"
    "call(setText, block, JSON.stringify({ imports: { 'http:/': null, 'https:/': null }"
    " }));const ours = new WeakSet([block]);"
    "call(appendChild, D.head || D.documentElement, block);"
    "const MARKS = { __proto__: null, 'text/ab-classic': '', 'text/ab-module': 'module'"
    ", 'text/ab-importmap': 'importmap' };let parsing = true;"
    "const getText = own(N, 'textContent').get;const activate = (e, mark) => {"
    "const s = call(createElement, D, 'script');call(add, ours, s);"
    "if (mark) call(setAttr, s, 'type', mark);call(setAsync, s, false);"
    "call(setText, s, call(getText, e));call(replaceWith, e, s);};"
    "const queue = { __proto__: null };let first = 0, next = 0;const closed = (e) => {"
    "for (let n = e; n; n = call(parentOf, n)) if (call(nextSibling, n)) return true;"
    "return false;};const flush = (all) => {"
    "while (first < next && (all || closed(queue[first]))) {const e = queue[first];"
    "queue[first++] = undefined;"
    "if (call(connected, e)) activate(e, MARKS[call(getAttr, e, 'type')]);}};"
    "const handle = (e, live) => {"
    "if (call(has, ours, e) || (live && !call(connected, e))) return;"
    "const name = nameOf(e);"
    "const mark = name === 'script' ? MARKS[call(getAttr, e, 'type')] : undefined;"
    "if (live && parsing && mark !== undefined) queue[next++] = e;"
    "else if (REFUSED[name] === 1) call(remove, e);"
    "else if (isTemplate(e)) sweep(call(contentOf, e), false);};"
    "const sweep = (n, live) => {const k = kind(n);if (k === 1) handle(n, live);"
    "if (k !== 1 && k !== 11) return;const list = call(all[k], n, '*');"
    "for (let i = 0, m = call(listLength, list); i < m; i++) handle(list[i], live);};"
    "const records = (rs) => {for (let i = 0; i < rs.length; i++) {"
    "const nodes = call(addedNodes, rs[i]);"
    "for (let j = 0, m = call(listLength, nodes); j < m; j++) sweep(nodes[j], true);}"
    "flush(false);};const mo = new MutationObserver(records);"
    "mo.observe(D, { childList: true, subtree: true });"
    "D.addEventListener('DOMContentLoaded', (e) => {if (!e.isTrusted) return;"
    "records(mo.takeRecords());flush(true);parsing = false;});})();</script>"
)
# A page starts at byte 0 with this, so nothing runs or hides before the CSP.
PAGE_OPEN: Final = "<!doctype html><html><head>"


# The script policy right after the prefix: the hash of every marked script and module, and
# nothing that names a URL, so no worklet, import or other loader reaches a host.
SCRIPT_POLICY_OPEN: Final = (
    '<meta http-equiv="Content-Security-Policy" content="script-src '
)
MARKS: Final = ("text/ab-classic", "text/ab-module", "text/ab-importmap")
_HASH: Final = re.compile(r"'(sha256-[A-Za-z0-9+/]{43}=)'")
_OPEN: Final = re.compile(r"<script", re.IGNORECASE | re.ASCII)
_CLOSE: Final = re.compile(r"</script", re.IGNORECASE | re.ASCII)
# Elements that load or embed another resource; the composer drops them, and a stored page
# that holds one is refused as defence in depth.
_EMBED: Final = re.compile(
    r"<(?:link|iframe|frame|object|embed|portal|fencedframe)", re.IGNORECASE | re.ASCII
)
_DATA: Final = re.compile(r"data:[a-z]+/[a-z0-9.+-]+;base64,([A-Za-z0-9+/]*={0,2})")


def sri(data: bytes) -> str:
    """`sha256-<base64>`, as CSP and subresource integrity write a hash."""
    return "sha256-" + base64.b64encode(hashlib.sha256(data).digest()).decode()


def _map_problem(text: str) -> tuple[str | None, set[str]]:
    """What is wrong with the composer's import map, and the module hashes it pins."""
    try:
        value: Any = json.loads(text)
    except ValueError:
        return "the import map is not JSON", set()
    if not isinstance(value, dict) or set(value) != {"imports", "integrity"}:
        return "the import map has other keys than imports and integrity", set()
    imports, integrity = value["imports"], value["integrity"]
    if not isinstance(imports, dict) or not isinstance(integrity, dict):
        return "the import map's imports or integrity is not an object", set()
    hashes: set[str] = set()
    for name, url in imports.items():
        if not name.startswith("@app/") or not isinstance(url, str):
            return f"the import map names `{name}`, which is not an app module", set()
        found = _DATA.fullmatch(url)
        if found is None:
            return (
                f"the import map points `{name}` at something other than a data: module",
                set(),
            )
        try:
            body = base64.b64decode(found.group(1), validate=True)
        except ValueError:
            return f"the module `{name}` is not base64", set()
        if integrity.get(url) != sri(body):
            return f"the module `{name}` does not match its integrity", set()
        hashes.add(sri(body))
    if set(integrity) != set(imports.values()):
        return "the import map pins a module it does not import", set()
    return None, hashes


def page_problem(html: str) -> str | None:
    """Why the page may not be served, or None when it may."""
    head = PAGE_OPEN + HEAD_PREFIX
    if not html.startswith(head):
        return "the page does not start with the required document and head prefix"
    if _EMBED.search(html) is not None:
        return "the page holds an element that loads another resource"
    rest = html[len(head) :]
    if not rest.startswith(SCRIPT_POLICY_OPEN):
        return "the script policy does not follow the head prefix"
    end = rest.find('">')
    if end < 0:
        return "the script policy does not end"
    sources = rest[len(SCRIPT_POLICY_OPEN) : end].split(" ")
    listed: set[str] = set()
    for source in sources:
        found = _HASH.fullmatch(source)
        if found is None:
            return "the script policy lists something other than hashes"
        listed.add(found.group(1))
    body = rest[end + 2 :]
    scripts: set[str] = set()
    maps: list[str] = []
    at = 0
    while (start := _OPEN.search(body, at)) is not None:
        close = body.find(">", start.start())
        tag = body[start.start() : close + 1]
        mark = next((m for m in MARKS if tag == f'<script type="{m}">'), None)
        if close < 0 or mark is None:
            return "the page has a script the composer did not mark"
        stop = _CLOSE.search(body, close + 1)
        if stop is None or body[stop.end() : stop.end() + 1] != ">":
            return "a script in the page does not end with </script>"
        text = body[close + 1 : stop.start()]
        # The parser would change these, or read the end tag differently.
        if "<!--" in text or "\r" in text or "\0" in text:
            return "a script in the page holds text the parser would change"
        scripts.add(sri(text.encode()))
        if mark == "text/ab-importmap":
            maps.append(text)
        at = stop.end() + 1
    if len(maps) != 1:
        return "the page has no import map or more than one"
    problem, modules = _map_problem(maps[0])
    if problem is not None:
        return problem
    if listed != scripts | modules:
        return "the script policy does not list exactly the page's scripts and modules"
    return None
