/* The frame wrapper shared with the integration's panel: the outer frame with `frame-src 'none'`,
 * its relay, and the hello check. The block between the markers is pinned to panel.js. */
// ---- BEGIN shared frame wrapper. Byte for byte the same in custom_components/app_builder/frontend/
// panel.js and addon/ui/js/frame.js (pinned by addon/crates/harness/tests/pins.rs).
const OUTER_CSP = "frame-src 'none'";
// Runs in the outer frame. It forwards the app's hello and the panel's init with its port, and
// nothing else, each only from the window it expects.
const RELAY = `
const inner = document.createElement("iframe");
inner.setAttribute("sandbox", "allow-scripts");
inner.setAttribute("referrerpolicy", "no-referrer");
inner.style.cssText = "border:0;width:100%;height:100%;display:block;background:transparent";
inner.srcdoc = JSON.parse(document.getElementById("page").textContent);
addEventListener("message", (e) => {
  const d = e.data;
  if (e.source === inner.contentWindow) {
    if (d && d.ab === 1 && d.type === "hello") {
      parent.postMessage({ ab: 1, type: "hello" }, "*");
    }
  } else if (e.source === parent) {
    if (d && d.ab === 1 && d.type === "init" && e.ports.length === 1) {
      inner.contentWindow.postMessage(d, "*", [e.ports[0]]);
    }
  }
});
document.body.append(inner);
`;

// The outer frame's document: the page travels as JSON in a data block, so nothing in it can
// close the block or run in the outer frame.
function outerDoc(html) {
  const data = JSON.stringify(html)
    .replace(/</g, "\\u003c")
    .replace(/\u2028/g, "\\u2028")
    .replace(/\u2029/g, "\\u2029");
  return (
    '<!doctype html><html style="height:100%"><head>' +
    `<meta http-equiv="Content-Security-Policy" content="${OUTER_CSP}">` +
    '</head><body style="margin:0;height:100%">' +
    `<script type="application/json" id="page">${data}</script>` +
    `<script>${RELAY}</script></body></html>`
  );
}

// The outer frame's hello: from that frame's window, from an opaque origin, in protocol v1.
function isHello(event, frame) {
  return (
    !!frame &&
    event.source === frame.contentWindow &&
    event.origin === "null" &&
    event.data?.ab === 1 &&
    event.data?.type === "hello"
  );
}
// ---- END shared frame wrapper

export { OUTER_CSP, RELAY, outerDoc, isHello };
