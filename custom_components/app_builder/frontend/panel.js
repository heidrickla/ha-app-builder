/* The app-builder-panel element: one published app in a sandboxed frame.
 *
 * The app frame sits inside an outer sandboxed frame whose CSP is `frame-src 'none'`. A frame
 * may navigate itself anywhere, which would let an app send data out in a URL; the embedder's
 * frame-src is checked on that navigation, so the app frame cannot leave, while its srcdoc
 * load, which that policy exempts, still works. The outer frame only relays the hello and the
 * init with its port.
 *
 * The frame holds no token. It speaks a small protocol over a MessagePort and
 * this element forwards each request to the integration's websocket commands,
 * adding the app id itself. No build step: this file is served as written.
 */
const TOKENS = [
  "--primary-color",
  "--primary-background-color",
  "--card-background-color",
  "--secondary-background-color",
  "--primary-text-color",
  "--secondary-text-color",
  "--disabled-text-color",
  "--divider-color",
  "--accent-color",
  "--error-color",
  "--warning-color",
  "--success-color",
  "--info-color",
  "--ha-card-border-radius",
  "--ha-font-family-body",
];
const MAX_REQUEST_BYTES = 320 * 1024;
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
const ENCODER = new TextEncoder();
const LOST = { code: "connection_lost", message: "Home Assistant's connection closed." };
const CANCELLED = { code: "cancelled", message: "The subscription was closed." };
// Why a subscription attempt ended. A drop (the page released it, or the load was torn down) owns Home
// Assistant's close function: now, or when it lands. A closed socket or a refusal has nothing to close.
const DROPPED = { error: CANCELLED, closes: true };
const SOCKET_LOST = { error: LOST, closes: false };
const refused = (error) => ({ error, closes: false });
// Home Assistant's close function returns a promise that fails when the socket is gone; nothing waits on it.
const close = (unsub) => unsub && Promise.resolve().then(unsub).catch(() => {});

const TEXT = {
  denied: "This app is open to chosen users. Ask an admin to add you.",
  missing: "This app is not published.",
  failed: "The app could not be opened.",
  left: "The app tried to leave its page and was stopped",
  republish: "This app must be published again before it can open. An admin can do that in the builder.",
};

class AppBuilderPanel extends HTMLElement {
  constructor() {
    super();
    this.attachShadow({ mode: "open" });
    this._hass = null;
    this._panel = null;
    this._narrow = false;
    this._started = false;
    this._iframe = null;
    this._port = null;
    this._loads = 0;
    // Request id to its attempt (see _subscribe): nothing of an earlier load reaches the next page.
    this._subs = new Map();
    this._conn = null;
    this._onReady = () => this._post({ event: "connection", state: "ready" });
    // A closed socket dropped every subscription; the page subscribes again (replay is off).
    this._sockets = 0;
    this._onDisconnected = () => {
      this._sockets += 1;
      for (const sub of this._subs.values()) sub.end(SOCKET_LOST);
    };
    this._session = null;
    this._ctxKey = "";
    this._onMessage = this._onMessage.bind(this);
    this.shadowRoot.innerHTML = `
      <style>
        /* Home Assistant's ha-panel-custom has no height of its own, so 100% would collapse the page to its content. */
        :host { display: flex; flex-direction: column; height: 100vh; height: 100dvh; color: var(--primary-text-color); }
        header { display: flex; align-items: center; gap: 8px; padding: 0 12px; min-height: 56px; background: var(--app-header-background-color, var(--primary-color)); color: var(--app-header-text-color, #fff); flex: none; }
        header h1 { font-size: 20px; font-weight: 400; margin: 0; flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
        header a { color: inherit; font-size: 14px; }
        main { flex: 1; min-height: 0; position: relative; }
        iframe { border: 0; width: 100%; height: 100%; display: block; background: transparent; }
        .note { padding: 32px 16px; text-align: center; }
        button { margin-top: 12px; padding: 8px 16px; font: inherit; cursor: pointer; }
      </style>
      <header><ha-menu-button></ha-menu-button><h1></h1><a hidden target="_blank" rel="noopener noreferrer">Edit in builder</a></header>
      <main></main>`;
    this._menu = this.shadowRoot.querySelector("ha-menu-button");
    this._title = this.shadowRoot.querySelector("h1");
    this._link = this.shadowRoot.querySelector("a");
    this._main = this.shadowRoot.querySelector("main");
  }

  connectedCallback() {
    window.addEventListener("message", this._onMessage);
  }

  disconnectedCallback() {
    window.removeEventListener("message", this._onMessage);
    this._teardown();
    this._started = false;
  }

  set hass(value) {
    this._hass = value;
    this._menu.hass = value;
    if (this._panel && !this._started) {
      this._start();
    } else {
      this._maybeSendCtx();
    }
  }

  get hass() {
    return this._hass;
  }

  set narrow(value) {
    this._narrow = value;
    this._menu.narrow = value;
  }

  set route(_value) {}

  set panel(value) {
    this._panel = value;
    this._title.textContent = value?.title || "";
    const url = value?.config?.builder_url;
    this._link.hidden = !url;
    if (url) {
      this._link.href = url;
    }
    if (this._hass && !this._started) {
      this._start();
    }
  }

  get _appId() {
    return this._panel.config.app_id;
  }

  _send(type, extra = {}) {
    return this._hass.connection.sendMessagePromise({
      type: `app_builder/app/${type}`,
      app_id: this._appId,
      ...extra,
    });
  }

  _note(text, withReload) {
    this._main.textContent = "";
    const box = document.createElement("div");
    box.className = "note";
    const p = document.createElement("p");
    p.textContent = text;
    box.append(p);
    if (withReload) {
      const button = document.createElement("button");
      button.textContent = "Reload";
      button.addEventListener("click", () => {
        this._started = false;
        this._start();
      });
      box.append(button);
    }
    this._main.append(box);
  }

  async _start() {
    this._started = true;
    this._teardown();
    this._main.textContent = "";
    try {
      const [page, session] = await Promise.all([
        this._send("page"),
        this._send("session"),
      ]);
      this._session = session;
      this._mount(page);
    } catch (err) {
      if (err?.code === "access_denied") {
        this._note(TEXT.denied, false);
      } else if (err?.code === "app_not_found") {
        this._note(TEXT.missing, false);
      } else if (err?.code === "page_rejected") {
        this._note(TEXT.republish, false);
      } else {
        this._note(TEXT.failed, true);
      }
    }
  }

  _mount(page) {
    const iframe = document.createElement("iframe");
    iframe.setAttribute("sandbox", "allow-scripts");
    iframe.setAttribute("referrerpolicy", "no-referrer");
    iframe.setAttribute("title", page.name);
    this._loads = 0;
    this._port = null;
    this._handedOver = false;
    iframe.addEventListener("load", () => {
      this._loads += 1;
      if (this._loads > 1) {
        this._blank();
      }
    });
    iframe.srcdoc = outerDoc(page.html);
    this._iframe = iframe;
    this._main.textContent = "";
    this._main.append(iframe);
  }

  _blank() {
    this._teardown();
    this._note(TEXT.left, true);
  }

  _teardown() {
    for (const sub of this._subs.values()) sub.end(DROPPED);
    if (this._conn) {
      this._conn.removeEventListener("ready", this._onReady);
      this._conn.removeEventListener("disconnected", this._onDisconnected);
      this._conn = null;
    }
    if (this._port) {
      this._port.onmessage = null;
      this._port.close();
      this._port = null;
    }
    if (this._iframe) {
      this._iframe.remove();
      this._iframe = null;
    }
  }

  // ---- context

  _ctx() {
    const hass = this._hass;
    const style = getComputedStyle(this);
    const tokens = {};
    for (const name of TOKENS) {
      const value = style.getPropertyValue(name).trim();
      if (value) {
        tokens[name] = value;
      }
    }
    const locale = hass.locale || {};
    const tz =
      locale.time_zone === "server"
        ? this._session.config.time_zone
        : Intl.DateTimeFormat().resolvedOptions().timeZone;
    return {
      user: this._session.user,
      app: this._session.app,
      locale,
      time_zone: tz,
      units: this._session.config.units,
      currency: this._session.config.currency,
      country: this._session.config.country,
      theme: { mode: hass.themes?.darkMode ? "dark" : "light", tokens },
      reduced_motion: matchMedia("(prefers-reduced-motion: reduce)").matches,
    };
  }

  _maybeSendCtx() {
    if (!this._port || !this._session) {
      return;
    }
    const ctx = this._ctx();
    const key = JSON.stringify([ctx.locale, ctx.time_zone, ctx.theme, ctx.reduced_motion]);
    if (key !== this._ctxKey) {
      this._ctxKey = key;
      this._post({ event: "ctx", ctx });
    }
  }

  // ---- handshake and port

  _onMessage(event) {
    const iframe = this._iframe;
    if (this._handedOver || !isHello(event, iframe)) {
      return;
    }
    this._handedOver = true;
    const channel = new MessageChannel();
    this._port = channel.port1;
    this._port.onmessage = (ev) => this._request(ev.data);
    // The page is told of a reconnect and subscribes and reads afresh.
    this._conn = this._hass.connection;
    this._conn.addEventListener("ready", this._onReady);
    this._conn.addEventListener("disconnected", this._onDisconnected);
    const ctx = this._ctx();
    this._ctxKey = JSON.stringify([ctx.locale, ctx.time_zone, ctx.theme, ctx.reduced_motion]);
    iframe.contentWindow.postMessage(
      { ab: 1, type: "init", session: this._session, ctx },
      "*",
      [channel.port2],
    );
  }

  _post(message) {
    if (this._port) {
      this._port.postMessage(message);
    }
  }

  // ---- requests

  async _request(message) {
    const id = message?.id;
    if (!Number.isInteger(id) || typeof message.op !== "string") {
      return;
    }
    const args = message.args && typeof message.args === "object" ? message.args : {};
    // The answer goes to the port the request came on: a page loaded since never sees it.
    const port = this._port;
    try {
      if (ENCODER.encode(JSON.stringify(args)).length > MAX_REQUEST_BYTES) {
        throw { code: "too_large", message: "The request is over 320 KiB." };
      }
      const result = await this._dispatch(id, message.op, args);
      port?.postMessage({ id, ok: true, result });
    } catch (err) {
      port?.postMessage({
        id,
        ok: false,
        error: {
          code: typeof err?.code === "string" ? err.code : "home_assistant_error",
          message: typeof err?.message === "string" ? err.message : String(err),
        },
      });
    }
  }

  async _dispatch(id, op, args) {
    switch (op) {
      case "states":
        return this._send("states");
      case "history":
        return this._send("history", {
          entity_id: args.entity_id,
          start: args.start,
          end: args.end,
          every: args.every,
          ...(args.fn ? { fn: args.fn } : {}),
          compare: !!args.compare,
        });
      case "call":
        return this._send("call", {
          domain: args.domain,
          service: args.service,
          service_data: args.data || {},
          target: args.target || {},
          return_response: !!args.return_response,
        });
      case "store_get":
        return this._send("store/get", { what: args.what });
      case "store_set":
        return this._send("store/set", { what: args.what, value: args.value });
      case "fetch":
        return this._send("fetch", {
          url: args.url,
          method: args.method || "GET",
          headers: args.headers || {},
          ...(typeof args.body === "string" ? { body: args.body } : {}),
        });
      case "subscribe":
        return this._subscribe(id, "subscribe", (ev) =>
          ev.states
            ? { event: "states", sub: id, states: ev.states }
            : { event: "state", sub: id, entity_id: ev.entity_id, new: ev.new_state, old: ev.old_state },
          { snapshot: args.snapshot === true },
        );
      case "entities":
        return this._subscribe(id, "entities", (facts) => ({
          event: "entities",
          sub: id,
          facts,
        }));
      case "unsubscribe":
        this._subs.get(args.sub)?.end(DROPPED);
        return null;
      case "diag":
        return null;
      default:
        throw { code: "home_assistant_error", message: `Unknown op ${op}` };
    }
  }

  // One attempt per subscription request. It ends once, through `end`, for any reason: that stops its
  // events, removes it from the table, settles the page's reply and, for a drop, closes what Home
  // Assistant opened. The reply is ok only while live, once Home Assistant answered and any snapshot came.
  async _subscribe(id, type, shape, extra = {}) {
    const conn = this._hass.connection;
    if (!conn.connected) {
      throw LOST;
    }
    const socket = this._sockets;
    let unsub = null;
    let reason = null;
    let acknowledged;
    let first;
    const sub = {};
    const ended = new Promise((_, reject) => {
      sub.end = (why) => {
        if (reason) {
          return;
        }
        reason = why;
        if (this._subs.get(id) === sub) {
          this._subs.delete(id);
        }
        if (why.closes) {
          close(unsub);
        }
        reject(why.error);
      };
    });
    ended.catch(() => {});
    const answered = new Promise((resolve) => (acknowledged = resolve));
    const snapshot = new Promise((resolve) => (first = resolve));
    this._subs.set(id, sub);
    conn
      .subscribeMessage(
        (event) => !reason && (this._post(shape(event)), first()),
        { type: `app_builder/app/${type}`, app_id: this._appId, ...extra },
        { resubscribe: false },
      )
      .then(
        (handle) => {
          if (!reason) {
            unsub = handle;
            acknowledged();
          } else if (reason.closes && socket === this._sockets) {
            close(handle);
          }
        },
        (err) => sub.end(refused(err)),
      );
    await Promise.race([answered, ended]);
    await (extra.snapshot ? Promise.race([snapshot, ended]) : null);
    return null;
  }
}

if (!customElements.get("app-builder-panel")) {
  customElements.define("app-builder-panel", AppBuilderPanel);
}
