function(act, arg) {
  // One helper for select, typed fill, upload, drag and scroll. It runs in
  // the isolated world: the page cannot see or replace it. Text it returns is
  // the page's own and is cleaned and redacted by the engine, never cut here.
  const el = this;
  const tag = (el.tagName || '').toLowerCase();
  const type = tag === 'input' ? String(el.type || '').toLowerCase() : '';
  const text = function(s) { s = String(s || '').replace(/\s+/g, ' ').trim(); return s.length > 512 ? '' : s; };
  const up = function(n) { return n.parentElement || (n.parentNode && n.parentNode.host) || null; };
  // Offset of an element's own frame inside the main view.
  const frameOffset = function(n) {
    let x = 0, y = 0, v = n.ownerDocument.defaultView;
    for (let i = 0; i < 8 && v && v.frameElement; i++) {
      const f = v.frameElement, r = f.getBoundingClientRect();
      x += r.left + f.clientLeft; y += r.top + f.clientTop;
      v = f.ownerDocument.defaultView;
    }
    return { x: x, y: y };
  };
  const box = function(n) {
    const r = n.getBoundingClientRect(), o = frameOffset(n);
    return { x: r.left + o.x, y: r.top + o.y, w: r.width, h: r.height };
  };
  const seen = function(b) {
    const cx = b.x + b.w / 2, cy = b.y + b.h / 2;
    return cx >= 0 && cy >= 0 && cx < innerWidth && cy < innerHeight;
  };
  const unusable = function() {
    if (el.nodeType !== 1 || !el.isConnected) return 'detached';
    if (el.matches(':disabled') || el.getAttribute('aria-disabled') === 'true') return 'disabled';
    for (let n = el; n; n = up(n)) if (n.matches('[inert]')) return 'disabled';
    // An open modal dialog makes the rest of its document inert, with no attribute.
    const modals = Array.from(el.ownerDocument.querySelectorAll('dialog:modal'));
    if (modals.length) {
      let n = el;
      while (n && !modals.some(function(m) { return m.contains(n); })) n = n.getRootNode().host || null;
      if (!n) return 'disabled';
    }
    if (!el.getClientRects().length ||
        el.ownerDocument.defaultView.getComputedStyle(el).visibility !== 'visible') return 'hidden';
    return null;
  };
  const show = function(n, block) {
    if (!seen(box(n))) n.scrollIntoView({ block: block, inline: block, behavior: 'instant' });
  };
  const tell = function() {
    for (const t of ['input', 'change']) el.dispatchEvent(new Event(t, { bubbles: true, composed: true }));
  };
  const kind = function() {
    if (tag === 'select') return 'select';
    if (type === 'file') return 'upload';
    if (tag === 'input' && ['checkbox', 'radio', 'button', 'submit', 'reset', 'image'].indexOf(type) < 0) return 'fill';
    return tag === 'textarea' || el.isContentEditable ? 'fill' : 'click';
  };

  if (act === 'select') {
    const bad = unusable();
    if (bad) return { ok: false, reason: bad };
    if (tag !== 'select') return { ok: false, reason: 'wrong_control', useOp: kind() };
    const opts = Array.from(el.options);
    const key = function(o) { return arg.by === 'value' ? o.value : text(o.label || o.text); };
    const off = function(o) { return o.disabled || Boolean(o.parentElement && o.parentElement.disabled); };
    const no = function(reason) {
      return { ok: false, reason: reason, count: opts.length, options: opts.slice(0, 50).map(function(o) {
        return { value: text(o.value), label: text(o.label || o.text), disabled: off(o) };
      }) };
    };
    if (!el.multiple && arg.items.length !== 1) return no('single_choice');
    const chosen = [];
    for (const want of arg.items) {
      const w = arg.by === 'value' ? want : text(want);
      const hits = opts.filter(function(o) { return key(o) === w; });
      if (!hits.length) return no('not_found');
      if (hits.length > 1) return no('ambiguous');
      if (off(hits[0])) return no('disabled');
      chosen.push(hits[0]);
    }
    const now = Array.from(el.selectedOptions);
    globalThis.__nxChosen = chosen.map(function(o) { return o.value; });
    if (now.length === chosen.length && chosen.every(function(o) { return now.indexOf(o) >= 0; })) {
      return { ok: true, changed: false };
    }
    show(el, 'center');
    el.focus();
    if (el.multiple) opts.forEach(function(o) { o.selected = chosen.indexOf(o) >= 0; });
    else el.selectedIndex = opts.indexOf(chosen[0]);
    tell();
    return { ok: true, changed: true };
  }
  if (act === 'selected') {
    const want = (globalThis.__nxChosen || []).slice().sort();
    const got = Array.from(el.selectedOptions || []).map(function(o) { return o.value; }).sort();
    return { ok: el.isConnected && want.length === got.length &&
      want.every(function(v, i) { return v === got[i]; }) };
  }

  if (act === 'typed') {
    const bad = unusable();
    if (bad) return { ok: false, reason: bad };
    // Tried on a copy first, so that a refused value never touches the page.
    const probe = document.createElement('input');
    const rule = {};
    probe.type = type;
    for (const a of ['min', 'max', 'step']) {
      const v = el.getAttribute(a);
      if (v !== null) { rule[a] = text(v); probe.setAttribute(a, v); }
    }
    const no = function(reason) { return { ok: false, reason: 'value', why: reason, inputType: type, rule: rule }; };
    if (type === 'range') {
      // A slider moves a bad value to the nearest good one without a word.
      const n = Number(arg);
      if (String(arg).trim() === '' || !Number.isFinite(n)) return no('format');
      if (n < Number(probe.min || 0)) return no('below_min');
      if (n > Number(probe.max || 100)) return no('above_max');
      probe.value = arg;
      if (Number(probe.value) !== n) return no('step');
    } else {
      probe.value = arg;
      if (type === 'color' ? probe.value !== String(arg).toLowerCase() : (arg !== '' && probe.value === '')) return no('format');
      if (probe.validity.rangeUnderflow) return no('below_min');
      if (probe.validity.rangeOverflow) return no('above_max');
      if (probe.validity.stepMismatch) return no('step');
    }
    show(el, 'center');
    el.focus();
    const same = el.value === probe.value;
    el.value = probe.value;
    if (!same) tell();
    return { ok: true, value: probe.value, inputType: type };
  }

  if (act === 'file') {
    if (tag !== 'input' || type !== 'file') return { ok: false, reason: 'wrong_control', useOp: kind() };
    if (!el.isConnected) return { ok: false, reason: 'detached' };
    // The field itself is often hidden behind a styled button: only disabled counts.
    if (el.disabled || el.getAttribute('aria-disabled') === 'true') return { ok: false, reason: 'disabled' };
    if (arg > 1 && !el.multiple) return { ok: false, reason: 'single_file' };
    const w = globalThis.__nxFile = { got: null };
    const list = function() { return Array.from(el.files || []).map(function(f) { return [f.name, f.size]; }); };
    // Pages often empty the field as soon as they hold the file.
    el.addEventListener('change', function(e) { if (e.isTrusted) w.got = list(); }, { capture: true, once: true });
    return { ok: true };
  }
  if (act === 'filed') {
    const w = globalThis.__nxFile || {};
    const same = function(l) { return JSON.stringify(l) === JSON.stringify(arg); };
    return { ok: same(w.got) || same(Array.from(el.files || []).map(function(f) { return [f.name, f.size]; })) };
  }

  // What a drag can change, read before and after it.
  const state = function(n) {
    if (!n) return {};
    const p = n.parentNode, b = box(n), body = n.textContent || '';
    let h = 0;
    for (let i = 0; i < body.length && i < 65536; i++) h = (h * 31 + body.charCodeAt(i)) | 0;
    return { parent: p, index: p ? Array.prototype.indexOf.call(p.childNodes, n) : -1,
      place: Math.round(b.x + scrollX) + ',' + Math.round(b.y + scrollY) + ',' + Math.round(b.w) + ',' + Math.round(b.h),
      value: String(n.value === undefined ? '' : n.value) + '|' + (n.getAttribute('aria-valuenow') || ''),
      content: n.childElementCount + '|' + body.length + '|' + h };
  };
  if (act === 'dragEnd') { globalThis.__nxDragTo = el; return { ok: true }; }
  if (act === 'drag') {
    const bad = unusable();
    if (bad) return { ok: false, reason: bad };
    const to = arg ? null : globalThis.__nxDragTo;
    globalThis.__nxDragTo = null;
    if (!arg && (!to || !to.isConnected)) return { ok: false, reason: 'detached' };
    show(el, 'center');
    if (to) show(to, 'nearest');
    const a = box(el), b = to ? box(to) : null;
    const x = a.x + a.w / 2, y = a.y + a.h / 2;
    let tx = to ? b.x + b.w / 2 : x + arg.x, ty = to ? b.y + b.h / 2 : y + arg.y;
    if (type === 'range' && arg) {
      // The handle of a slider is not in its middle.
      const lo = Number(el.min || 0), hi = Number(el.max || 100);
      const k = 16, at = a.x + k / 2 + (a.w - k) * (hi > lo ? (Number(el.value) - lo) / (hi - lo) : 0);
      tx += at - x;
      if (!seen({ x: tx, y: ty, w: 0, h: 0 })) return { ok: false, reason: 'out_of_view' };
      return Object.assign({ ok: true, tx: tx, ty: ty }, arm(at, y));
    }
    if (!seen(a) || !seen({ x: tx, y: ty, w: 0, h: 0 })) return { ok: false, reason: 'out_of_view' };
    return Object.assign({ ok: true, tx: tx, ty: ty }, arm(x, y));
    function arm(px, py) {
      const w = globalThis.__nxDrag = { to: to, from: state(el), dest: state(to), down: 0, start: 0, drop: 0, stop: [] };
      const views = [window];
      for (const n of [el, to]) if (n && views.indexOf(n.ownerDocument.defaultView) < 0) views.push(n.ownerDocument.defaultView);
      const on = function(t, f, bubble) {
        for (const v of views) {
          v.addEventListener(t, f, !bubble);
          w.stop.push(function() { v.removeEventListener(t, f, !bubble); });
        }
      };
      const inside = function(e, n) { return Boolean(n) && e.composedPath().indexOf(n) >= 0; };
      on('mousedown', function(e) { if (e.isTrusted && inside(e, el)) w.down++; });
      on('pointerdown', function(e) { if (e.isTrusted && inside(e, el)) w.down++; });
      on('dragstart', function(e) { if (e.isTrusted && !e.defaultPrevented) w.start++; }, true);
      on('drop', function(e) { if (e.isTrusted && (!w.to || inside(e, w.to))) w.drop++; });
      // Press and release on one element is a click too. A drag has no such say.
      on('click', function(e) { if (e.isTrusted) { e.stopImmediatePropagation(); e.preventDefault(); } });
      return { x: px, y: py };
    }
  }
  if (act === 'dragging') {
    const w = globalThis.__nxDrag || {};
    return { down: w.down > 0, start: w.start > 0 };
  }
  if (act === 'dragged') {
    const w = globalThis.__nxDrag;
    if (!w) return { ok: false };
    w.stop.forEach(function(f) { f(); });
    delete globalThis.__nxDrag;
    const changed = [];
    if (!el.isConnected) changed.push('replaced');
    const a = state(el), b = state(w.to);
    if (a.parent !== w.from.parent || a.index !== w.from.index) changed.push('order');
    if (a.place !== w.from.place) changed.push('place');
    if (a.value !== w.from.value) changed.push('value');
    if (w.to && (b.content !== w.dest.content || b.value !== w.dest.value)) changed.push('target');
    return { ok: true, down: w.down > 0, drop: w.drop > 0, changed: changed };
  }
  if (act === 'over') {
    // Is this element (or what is being dragged) what lies under the point?
    let d = document, x = arg.x, y = arg.y, hit = d.elementFromPoint(x, y);
    for (let i = 0; i < 16 && hit; i++) {
      if (hit.shadowRoot) {
        const h = hit.shadowRoot.elementFromPoint(x, y);
        if (!h || h === hit) break;
        hit = h;
      } else if (hit !== el && hit.contentDocument) {
        const r = hit.getBoundingClientRect();
        x -= r.left + hit.clientLeft; y -= r.top + hit.clientTop;
        hit = hit.contentDocument.elementFromPoint(x, y);
      } else break;
    }
    for (let n = hit; n; n = up(n)) if (n === el) return { ok: true };
    return { ok: false };
  }

  if (act === 'scroll') {
    const page = document.scrollingElement || document.documentElement;
    const can = function(n) {
      if (n === page) return n.scrollHeight > innerHeight || n.scrollWidth > innerWidth;
      const s = n.ownerDocument.defaultView.getComputedStyle(n);
      return (n.scrollHeight > n.clientHeight && /auto|scroll|overlay/.test(s.overflowY)) ||
        (n.scrollWidth > n.clientWidth && /auto|scroll|overlay/.test(s.overflowX));
    };
    let box1 = null;
    if (arg.whole) {
      box1 = page;
      if (!can(page)) {
        // An app with a fixed frame scrolls an inner part instead.
        for (let n = document.elementFromPoint(innerWidth / 2, innerHeight / 2); n; n = up(n)) {
          if (can(n)) { box1 = n; break; }
        }
      }
    } else if (arg.to || arg.by) {
      if (!can(el)) return { ok: false, reason: 'not_scrollable' };
      box1 = el;
    } else {
      const bad = unusable();
      if (bad && bad !== 'disabled') return { ok: false, reason: bad };
      for (let n = up(el); n && !box1; n = up(n)) if (can(n)) box1 = n;
      box1 = box1 || page;
    }
    const x0 = box1.scrollLeft, y0 = box1.scrollTop, wy = scrollY, wx = scrollX;
    const go = { behavior: 'instant' };
    if (arg.by) { go.left = arg.by.x; go.top = arg.by.y; box1.scrollBy(go); }
    else if (arg.to) {
      if (arg.to === 'top') go.top = 0;
      if (arg.to === 'bottom') go.top = box1.scrollHeight;
      if (arg.to === 'left') go.left = 0;
      if (arg.to === 'right') go.left = box1.scrollWidth;
      box1.scrollTo(go);
    } else el.scrollIntoView({ block: 'center', inline: 'nearest', behavior: 'instant' });
    // Pages load more on scroll events, which come with the next frame.
    return new Promise(function(done) {
      let over = false;
      const end = function() {
        if (over) return;
        over = true;
        const sideways = arg.to === 'left' || arg.to === 'right' || (arg.by && !arg.by.y);
        const pos = sideways ? box1.scrollLeft : box1.scrollTop;
        const room = sideways ? box1.scrollWidth - box1.clientWidth : box1.scrollHeight - box1.clientHeight;
        const out = { ok: true, moved: box1.scrollLeft !== x0 || box1.scrollTop !== y0 || scrollY !== wy || scrollX !== wx,
          x: Math.round(box1.scrollLeft), y: Math.round(box1.scrollTop),
          atStart: pos <= 1, atEnd: pos >= room - 1 };
        if (!arg.whole && !arg.to && !arg.by) {
          const b = box(el);
          out.inView = b.x + b.w > 0 && b.y + b.h > 0 && b.x < innerWidth && b.y < innerHeight;
        }
        done(out);
      };
      requestAnimationFrame(function() { requestAnimationFrame(function() { setTimeout(end, 0); }); });
      setTimeout(end, 250);
    });
  }
  return { ok: false, reason: 'unknown' };
}
