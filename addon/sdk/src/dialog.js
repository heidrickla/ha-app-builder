/* ha.ui.dialog: a native <dialog> opened with showModal(); Esc and a tap outside close it and focus goes back. */
function dialogApi(config) {
  const c = config || {};
  const opener = document.activeElement;
  const dlg = document.createElement('dialog');
  dlg.className = 'ab-dialog';
  const titleId = `ab-dt-${++uid}`;
  if (c.title) dlg.setAttribute('aria-labelledby', titleId);
  const form = document.createElement('div');
  form.className = 'ab-dialog-body';
  if (c.title) { const h = document.createElement('h2'); h.id = titleId; h.textContent = c.title; form.appendChild(h); }
  if (c.body !== undefined && c.body !== null) {
    const b = document.createElement('div');
    b.className = 'ab-dialog-content';
    if (typeof c.body === 'string') b.textContent = c.body;
    else if (c.body instanceof Node) b.appendChild(c.body);
    else if (typeof c.body === 'function') c.body(b);
    form.appendChild(b);
  }
  const actions = Array.isArray(c.actions) && c.actions.length ? c.actions : [{ label: 'Close' }];
  const bar = document.createElement('div');
  bar.className = 'ab-dialog-actions';
  let settle;
  const done = new Promise(res => { settle = res; });
  let closed = false;
  const close = value => {
    if (closed) return;
    closed = true;
    if (dlg.open) dlg.close();
    dlg.remove();
    if (opener && opener.isConnected && typeof opener.focus === 'function') opener.focus();
    settle(value);
  };
  actions.forEach((a, i) => {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = `ab-btn${a.style === 'primary' ? ' ab-primary' : a.style === 'danger' ? ' ab-danger' : ''}`;
    b.textContent = a.label;
    b.addEventListener('click', () => close('value' in a ? a.value : a.label));
    if (i === actions.length - 1) b.dataset.abDefault = '1';
    bar.appendChild(b);
  });
  form.appendChild(bar);
  dlg.appendChild(form);
  dlg.addEventListener('cancel', e => { e.preventDefault(); close(undefined); });
  dlg.addEventListener('click', e => { if (e.target === dlg) close(undefined); });
  document.body.appendChild(dlg);
  dlg.showModal();
  const first = dlg.querySelector('[data-ab-default]') || dlg;
  if (first && first.focus) first.focus();
  done.close = close;
  done.element = dlg;
  return done;
}
