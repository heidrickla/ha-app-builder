/* Element lookup and page facts for the check harness. Evaluated once in an isolated world of
   the app frame, so the app cannot see it. A locator is {text}, {role, name} or {css}. */
globalThis.__ab = (function () {
  'use strict';
  var norm = function (s) { return String(s == null ? '' : s).replace(/\s+/g, ' ').trim(); };

  function visible(el) {
    if (!(el instanceof Element)) return false;
    var r = el.getBoundingClientRect();
    if (r.width <= 0 || r.height <= 0) return false;
    for (var n = el; n && n.nodeType === 1; n = n.parentElement) {
      var cs = getComputedStyle(n);
      if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return false;
    }
    return true;
  }

  var IMPLICIT = {
    button: function () { return true; },
    a: function (el) { return el.hasAttribute('href') ? 'link' : null; },
    h1: 'heading', h2: 'heading', h3: 'heading', h4: 'heading', h5: 'heading', h6: 'heading',
    img: 'img', ul: 'list', ol: 'list', li: 'listitem', dialog: 'dialog', progress: 'progressbar',
    textarea: 'textbox', table: 'table', nav: 'navigation', main: 'main',
  };

  function roleOf(el) {
    var explicit = el.getAttribute('role');
    if (explicit) return explicit.split(/\s+/)[0];
    var tag = el.tagName.toLowerCase();
    if (tag === 'input') {
      var t = (el.getAttribute('type') || 'text').toLowerCase();
      if (['button', 'submit', 'reset', 'image'].indexOf(t) >= 0) return 'button';
      if (t === 'checkbox') return 'checkbox';
      if (t === 'radio') return 'radio';
      if (t === 'range') return 'slider';
      if (t === 'number') return 'spinbutton';
      if (t === 'hidden') return null;
      return 'textbox';
    }
    if (tag === 'select') return el.multiple ? 'listbox' : 'combobox';
    var m = IMPLICIT[tag];
    if (m === undefined) return null;
    if (typeof m === 'function') return tag === 'button' ? 'button' : m(el);
    return m;
  }

  function nameOf(el) {
    var by = el.getAttribute('aria-labelledby');
    if (by) {
      var parts = by.split(/\s+/).map(function (id) { var r = document.getElementById(id); return r ? norm(r.textContent) : ''; });
      if (parts.join('').length) return norm(parts.join(' '));
    }
    var al = el.getAttribute('aria-label');
    if (al && norm(al)) return norm(al);
    if (el.labels && el.labels.length) return norm(Array.prototype.map.call(el.labels, function (l) { return l.textContent; }).join(' '));
    var tag = el.tagName.toLowerCase();
    if (tag === 'img') return norm(el.getAttribute('alt'));
    if (tag === 'input') {
      var t = (el.getAttribute('type') || 'text').toLowerCase();
      if (['button', 'submit', 'reset'].indexOf(t) >= 0) return norm(el.value);
      return norm(el.getAttribute('placeholder') || el.getAttribute('title'));
    }
    var text = norm(el.innerText || el.textContent);
    if (text) return text;
    var title = el.getAttribute('title');
    if (title) return norm(title);
    var svg = el.querySelector('svg title');
    return svg ? norm(svg.textContent) : '';
  }

  function allVisible(root) {
    return Array.prototype.filter.call((root || document).querySelectorAll('*'), visible);
  }

  function byText(text) {
    var want = norm(text);
    var hits = allVisible().filter(function (el) {
      var t = norm(el.innerText);
      return t === want || (el.tagName === 'INPUT' && norm(el.value) === want);
    });
    // The deepest elements: those with no matching descendant.
    return hits.filter(function (el) { return !hits.some(function (o) { return o !== el && el.contains(o); }); });
  }

  function find(loc) {
    if (loc.css !== undefined) {
      var all = Array.prototype.slice.call(document.querySelectorAll(loc.css));
      var vis = all.filter(visible);
      return vis.length ? vis : all;
    }
    if (loc.text !== undefined) return byText(loc.text);
    if (loc.role !== undefined) {
      var want = norm(loc.name);
      return allVisible().filter(function (el) { return roleOf(el) === loc.role && nameOf(el) === want; });
    }
    return [];
  }

  function interactive(el) {
    var tag = el.tagName.toLowerCase();
    return ['button', 'a', 'input', 'select', 'textarea', 'summary'].indexOf(tag) >= 0 || el.hasAttribute('tabindex') || !!roleOf(el) && ['button', 'link', 'checkbox', 'radio', 'switch', 'slider', 'tab', 'menuitem', 'option'].indexOf(roleOf(el)) >= 0;
  }

  function focusable(el) {
    if (!visible(el) || el.disabled || el.getAttribute('aria-hidden') === 'true') return false;
    if (el.closest('[inert]')) return false;
    var tag = el.tagName.toLowerCase();
    var ti = el.getAttribute('tabindex');
    if (ti !== null && parseInt(ti, 10) < 0) return false;
    if (tag === 'a') return el.hasAttribute('href');
    if (tag === 'input') return (el.getAttribute('type') || '').toLowerCase() !== 'hidden';
    if (['button', 'select', 'textarea', 'summary'].indexOf(tag) >= 0) return true;
    return ti !== null || el.isContentEditable;
  }

  // Mouse events that reached this document, counted in the first capture phase of the window.
  // One the browser routed to the page behind the frame never shows up here.
  var seen = { move: 0, down: 0, up: 0, click: 0 };
  [['mousemove', 'move'], ['mousedown', 'down'], ['mouseup', 'up'], ['click', 'click']].forEach(function (p) {
    window.addEventListener(p[0], function () { seen[p[1]] += 1; }, true);
  });

  return {
    seen: function () { return { move: seen.move, down: seen.down, up: seen.up, click: seen.click }; },
    visible: visible,
    // The element a locator names and where to click it.
    target: function (loc) {
      var found = find(loc);
      if (!found.length) return { found: 0 };
      var el = found[0];
      el.scrollIntoView({ block: 'center', inline: 'center' });
      var r = el.getBoundingClientRect();
      var x = Math.round(r.left + r.width / 2), y = Math.round(r.top + r.height / 2);
      var top = document.elementFromPoint(x, y);
      return {
        found: found.length, x: x, y: y, tag: el.tagName.toLowerCase(), disabled: !!el.disabled,
        covered: !!top && top !== el && !el.contains(top) && !top.contains(el),
        coveredBy: top ? (top.className && String(top.className) || top.tagName.toLowerCase()) : null,
      };
    },
    focusOn: function (loc) {
      var found = find(loc);
      if (!found.length) return false;
      found[0].focus();
      if (found[0].select) { try { found[0].select(); } catch (e) { /* not selectable */ } }
      return document.activeElement === found[0];
    },
    choose: function (loc, value) {
      var found = find(loc);
      if (!found.length) return 'none';
      var el = found[0];
      if (el.tagName !== 'SELECT') return 'not a select';
      var opt = Array.prototype.find.call(el.options, function (o) { return o.value === value || norm(o.text) === norm(value); });
      if (!opt) return 'no option ' + value;
      el.value = opt.value;
      el.dispatchEvent(new Event('input', { bubbles: true }));
      el.dispatchEvent(new Event('change', { bubbles: true }));
      return 'ok';
    },
    text: function () { return document.body ? document.body.innerText : ''; },
    // Facts for the render checks.
    facts: function () {
      var de = document.documentElement;
      var anyContent = !!(document.body && (norm(document.body.innerText).length || document.body.querySelector('svg,canvas,img,input,select,textarea,video')));
      return {
        scrollWidth: de.scrollWidth, innerWidth: window.innerWidth, innerHeight: window.innerHeight,
        content: anyContent, errorCards: Array.prototype.map.call(document.querySelectorAll('.ab-errorcard'), function (c) { return norm(c.textContent); }),
        title: document.title,
      };
    },
    // Widget roots whose content is wider than the root.
    overflowing: function () {
      return Array.prototype.filter.call(document.querySelectorAll('.ab-root, .ab-w, .ab-pcard, [class*="ab-"]'), function (el) {
        return el.scrollWidth > el.clientWidth + 1 && getComputedStyle(el).overflowX === 'visible' && visible(el) && el.clientWidth > 0;
      }).slice(0, 5).map(function (el) { return { tag: el.tagName.toLowerCase(), cls: String(el.className).slice(0, 60), sw: el.scrollWidth, cw: el.clientWidth, text: norm(el.innerText).slice(0, 60) }; });
    },
    // Tab order walk: every visible focusable element, in document order, for the focus check.
    focusables: function () {
      return allVisible().filter(focusable).map(function (el) {
        var r = el.getBoundingClientRect();
        return { id: (el.id ? '#' + el.id : '') + el.tagName.toLowerCase() + (el.className && typeof el.className === 'string' ? '.' + el.className.trim().split(/\s+/)[0] : ''), name: nameOf(el).slice(0, 40), top: r.top + window.scrollY, left: r.left, bottom: r.bottom + window.scrollY };
      });
    },
    // Index of the focused element within focusables(), or -1.
    activeIndex: function () {
      var list = allVisible().filter(focusable);
      return list.indexOf(document.activeElement);
    },
    // Visible elements that act as controls by role but cannot take focus.
    unfocusable: function () {
      var roles = ['button', 'link', 'checkbox', 'radio', 'switch', 'slider', 'tab', 'menuitem', 'option', 'textbox', 'combobox'];
      return allVisible().filter(function (el) {
        var r = el.getAttribute('role');
        return r && roles.indexOf(r.split(/\s+/)[0]) >= 0 && !focusable(el) && !el.disabled
          && el.getAttribute('aria-disabled') !== 'true' && el.getAttribute('aria-hidden') !== 'true' && !el.closest('[inert]')
          && el.getAttribute('tabindex') === null;
      }).slice(0, 10).map(function (el) { return { id: el.tagName.toLowerCase() + (typeof el.className === 'string' && el.className ? '.' + el.className.trim().split(/\s+/)[0] : ''), name: nameOf(el).slice(0, 40) }; });
    },
    activeId: function () {
      var el = document.activeElement;
      if (!el || el === document.body) return null;
      var r = el.getBoundingClientRect();
      return { id: (el.id ? '#' + el.id : '') + el.tagName.toLowerCase() + (el.className && typeof el.className === 'string' ? '.' + el.className.trim().split(/\s+/)[0] : ''), name: nameOf(el).slice(0, 40), top: r.top + window.scrollY, left: r.left, bottom: r.bottom + window.scrollY, visible: visible(el) };
    },
    blurAll: function () {
      if (document.activeElement && document.activeElement.blur) document.activeElement.blur();
      window.scrollTo(0, 0);
      return true;
    },
    interactive: interactive,
  };
})();
