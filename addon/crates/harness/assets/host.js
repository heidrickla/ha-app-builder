/* The panel's side of protocol v1 (architecture section 7), run in the harness host page.
   It frames the composed page like the panel element does, hands out one port per load, blanks
   the frame on a second load, and forwards each request to the Rust mock through the binding
   __abOp. Rust answers with abHost.reply and abHost.event. */
(function () {
  'use strict';
  var st = { frame: null, port: null, handed: false, loads: 0, blanked: false, init: null };

  function post(text) {
    if (st.port) st.port.postMessage(JSON.parse(text));
  }

  function blank() {
    if (st.frame) st.frame.remove();
    st.frame = null;
    if (st.port) st.port.close();
    st.port = null;
    st.blanked = true;
    var note = document.createElement('p');
    note.id = 'ab-blanked';
    note.textContent = 'The app tried to leave its page and was stopped';
    document.body.appendChild(note);
  }

  function forward(m) {
    if (!m || typeof m.op !== 'string' || typeof m.id !== 'number') return;
    var text = JSON.stringify(m);
    if (text.length > 320 * 1024) {
      post(JSON.stringify({ id: m.id, ok: false, error: { code: 'too_large', message: 'A request is at most 320 KiB.' } }));
      return;
    }
    window.__abOp(text);
  }

  window.addEventListener('message', function (e) {
    var f = st.frame;
    var d = e.data;
    if (!f || e.source !== f.contentWindow || e.origin !== 'null') return;
    if (!d || d.ab !== 1 || d.type !== 'hello' || st.handed) return;
    st.handed = true;
    var ch = new MessageChannel();
    st.port = ch.port1;
    ch.port1.onmessage = function (ev) { forward(ev.data); };
    f.contentWindow.postMessage({ ab: 1, type: 'init', session: st.init.session, ctx: st.init.ctx }, '*', [ch.port2]);
  });

  window.abHost = {
    load: function (html, init) {
      if (st.frame) st.frame.remove();
      st.init = init;
      st.handed = false;
      st.loads = 0;
      st.blanked = false;
      st.port = null;
      var f = document.createElement('iframe');
      f.setAttribute('sandbox', 'allow-scripts');
      f.setAttribute('referrerpolicy', 'no-referrer');
      f.title = 'app';
      f.addEventListener('load', function () {
        st.loads += 1;
        if (st.loads > 1) blank();
      });
      f.srcdoc = html;
      st.frame = f;
      document.body.appendChild(f);
    },
    reply: post,
    event: post,
    state: function () {
      return { loads: st.loads, blanked: st.blanked, handed: st.handed };
    },
  };
})();
