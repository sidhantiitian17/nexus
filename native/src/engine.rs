use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use url::Url;

use crate::cdp::Chrome;

/// Learns a form task for the lane without a browser.
mod lane_learn;
/// select, typed fill, upload, drag, scroll.
mod page_actions;
/// WARM-RESET-01: `reset` = fresh BrowserContext per lease.
mod warm_reset;

const DEFAULT_TIMEOUT_MS: u64 = 5000;
const MIN_TIMEOUT_MS: u64 = 10;
const MAX_TIMEOUT_MS: u64 = 60000;

const DEFAULT_DISCOVER_LIMIT: usize = 64;
const MAX_DISCOVER_LIMIT: usize = 250;

const DEFAULT_EXTRACT_MAX_BYTES: usize = 4096;
const MIN_EXTRACT_MAX_BYTES: usize = 16;
const MAX_EXTRACT_MAX_BYTES: usize = 65536;

const DEFAULT_EXTRACT_MAX_ROWS: usize = 200;
const MIN_EXTRACT_MAX_ROWS: usize = 1;
const MAX_EXTRACT_MAX_ROWS: usize = 1000;

const REF_OBJECT_GROUP: &str = "nexus-refs";
const TMP_OBJECT_GROUP: &str = "nexus-tmp";

const JS_GET_URL_TITLE: &str = r#"function() {
  return {
    url: String(window.location && window.location.href ? window.location.href : ''),
    title: String(document && document.title ? document.title : '')
  };
}"#;

const JS_DISCOVER_ELEMENTS: &str = r#"function(opts) {
  const maxItems = (opts && typeof opts.maxItems === 'number') ? opts.maxItems : 64;
  const showHidden = Boolean(opts && opts.showHidden);
  const deep = Boolean(opts && opts.deep);
  const selector = [
    'a[href]',
    'button',
    'input:not([type="hidden"])',
    'select',
    'textarea',
    '[role="button"]',
    '[role="link"]',
    '[role="textbox"]',
    '[role="checkbox"]',
    '[role="radio"]',
    '[contenteditable="true"]',
    '[tabindex]',
    // CANVAS-01: visible canvas (chart/game/signature) discover
    // mein aata hai taaki agent ko pata chale page par canvas hai
    // aur ref se click kar sake. Sirf deep discover mein --
    // observe ka contract (light-DOM rows, drawn content kabhi
    // nahi) bilkul nahi badalta. Drawn pixels/controls ab bhi
    // DOM mein nahi hain; ye element ki maujoodgi hai, uske
    // andar ka semantic map nahi.
    // Entries of hand-made menus, and what can be dragged.
    ...(deep ? ['canvas', '[role="option"]', '[role="menuitem"]', '[role="tab"]',
      '[role="switch"]', 'summary', '[draggable="true"]'] : [])
  ].join(',');
  const root = opts?.root || document;
  // DISCOVER-DEEP-01: discover (opts.deep) open shadow roots aur
  // same-origin iframes ke andar bhi jaata hai -- web components aur
  // embedded same-origin frames ke controls pehle bilkul invisible
  // the. Closed shadow root JS ko milta hi nahi aur cross-origin
  // iframe ka contentDocument null hota hai, dono kabhi nahi dikhte.
  // Bounded: depth 8, kul 50000 visited elements; cap lage toh
  // __nxIncomplete se truncated sach bataata hai, chup-chaap aadha
  // jawab poora nahi kehlata. Observe deep nahi maangta (uska
  // contract top-document light DOM hi hai).
  const visible = [];
  let visited = 0;
  let incomplete = false;
  const consider = function(el) {
    if (visible.length >= maxItems + 1) return;
    if (el.tagName === 'CANVAS') {
      // CANVAS-01: decorative canvas agent ke liye shor hai --
      // aria-hidden / presentation / none author ka saaf ishara
      // hai ki ye assistive tech ke liye nahi hai.
      const role = String(el.getAttribute('role') || '').toLowerCase();
      if (el.getAttribute('aria-hidden') === 'true' ||
          role === 'presentation' || role === 'none') return;
    }
    if (!showHidden) {
      const view = (el.ownerDocument && el.ownerDocument.defaultView) || window;
      const style = view.getComputedStyle(el);
      const rect = el.getBoundingClientRect();
      if (
        style.display === 'none' ||
        style.visibility === 'hidden' ||
        (rect.width === 0 && rect.height === 0)
      ) {
        return;
      }
      // CANVAS-01: 1x1 tracking/fingerprint canvas discover ki
      // limit nahi khaayega; asli sparkline (200x6) bacha rahega.
      if (el.tagName === 'CANVAS' && (rect.width < 4 || rect.height < 4)) {
        return;
      }
    }
    visible.push(el);
  };
  if (!deep) {
    const nodes = Array.from(root.querySelectorAll(selector));
    if (root.nodeType===1 && root.matches(selector)) nodes.unshift(root);
    for (let i = 0; i < nodes.length; i++) {
      if (visible.length >= maxItems + 1) break;
      consider(nodes[i]);
    }
    return visible;
  }
  const frameHidden = function(el) {
    if (showHidden) return false;
    const view = (el.ownerDocument && el.ownerDocument.defaultView) || window;
    const style = view.getComputedStyle(el);
    const rect = el.getBoundingClientRect();
    return style.display === 'none' || style.visibility === 'hidden' ||
      rect.width === 0 || rect.height === 0;
  };
  const walk = function(scope, depth) {
    if (scope.nodeType === 1 && scope.matches(selector)) consider(scope);
    if (scope.nodeType === 1 && scope.shadowRoot) {
      if (depth < 8) walk(scope.shadowRoot, depth + 1);
      else incomplete = true;
    }
    const all = scope.querySelectorAll('*');
    for (let i = 0; i < all.length; i++) {
      if (visible.length >= maxItems + 1) return;
      if (++visited > 50000) { incomplete = true; return; }
      const el = all[i];
      if (el.matches(selector)) consider(el);
      if (el.shadowRoot) {
        if (depth < 8) walk(el.shadowRoot, depth + 1);
        else incomplete = true;
      } else if (el.tagName === 'IFRAME' || el.tagName === 'FRAME') {
        let doc = null;
        try { doc = el.contentDocument; } catch (_) { doc = null; }
        if (doc) {
          if (depth < 8) { if (!frameHidden(el)) walk(doc, depth + 1); }
          else incomplete = true;
        }
      }
    }
  };
  walk(root, 0);
  if (incomplete) visible.__nxIncomplete = true;
  return visible;
}"#;

const JS_COLLECT_DISCOVER_META: &str = r#"function(maxItems) {
  const arr = Array.isArray(this) ? this : [];
  const truncated = arr.length > maxItems || Boolean(arr.__nxIncomplete);
  const capped = arr.slice(0, maxItems);
  // DIFF-03 node identity: a WeakMap in the isolated world gives
  // every DOM node a stable token for this document's lifetime.
  // Same node -> same token across discovers; a replacement node
  // is a different WeakMap key -> new token. Page code cannot see
  // the isolated world's WeakMap, and tokens never leave the
  // engine. Navigation destroys the world, so tokens reset with
  // the document -- exactly the snapshot's reset boundary.
  const tokStore = globalThis.__nxNodeTokens ||
    (globalThis.__nxNodeTokens = { map: new WeakMap(), next: 1 });
  const tokOf = function(el) {
    let t = tokStore.map.get(el);
    if (t === undefined) { t = tokStore.next++; tokStore.map.set(el, t); }
    return t;
  };
  // REF-EFFECTIVE-DEST-01 (Dot 2026-12-18): the guard compares the
  // effective destination, full length, at issue and at dispatch --
  // never the raw attribute (a <base> change retargets a relative
  // href with the raw value unchanged) and never a display slice
  // (a difference past 1024 chars was invisible). IDL properties
  // implement the browser's own resolution, including <base>.
  const effectiveHref = function(hrefEl) {
    if (!hrefEl) return null;
    if (typeof hrefEl.href === 'string') return hrefEl.href;
    const raw = String(hrefEl.getAttribute('href') || '');
    try { return new URL(raw, document.baseURI).href; } catch (_) { return raw; }
  };
  const effectiveFormDest = function(el, tag) {
    if (el.getAttribute('formaction') !== null &&
        typeof el.formAction === 'string') return el.formAction;
    const t = String(el.getAttribute('type') || '').toLowerCase();
    const submitCapable = (tag === 'button' && (t === '' || t === 'submit')) ||
      (tag === 'input' && (t === 'submit' || t === 'image'));
    if (submitCapable && el.form && typeof el.form.action === 'string') {
      return el.form.action;
    }
    return null;
  };
  // REF-REDACT-02 (Dot 2026-12-19): bound destination transfer.
  // The 64 KiB per-destination cap counts UTF-8 bytes (JS string
  // length counts UTF-16 units), and a 256 KiB aggregate budget
  // bounds the whole reply, not each destination alone. Oversized
  // destinations travel as a marker and are rejected by the
  // guard, never truncate-compared. Must stay identical across
  // discover, revalidate and browse-discover.
  const byteLen = function(s) {
    let n = 0;
    for (let i = 0; i < s.length; i++) {
      const c = s.charCodeAt(i);
      if (c < 0x80) n += 1;
      else if (c < 0x800) n += 2;
      else if (c >= 0xd800 && c <= 0xdbff) { n += 4; i++; }
      else n += 3;
    }
    return n;
  };
  let destBudget = 262144;
  const destValue = function(s) {
    if (s === null) return null;
    const n = byteLen(s);
    if (n > 65536 || n > destBudget) return { oversized: true, len: n };
    destBudget -= n;
    return s;
  };
  // T2 (audit 2026-12-19): never cut the element name in-page.
  // Slicing before Rust redaction can split a mirrored secret so
  // the fragment no longer matches the registry and survives
  // whitespace collapse into the label. Return the full name up
  // to the cap; drop it entirely above the cap. Must stay
  // identical across discover, revalidate and browse-discover.
  const nameValue = function(s) {
    return s.length > 8192 ? '' : s;
  };
  // CANVAS-01 / EXTRACT-SCRIPT-01 ka label hissa: label visible
  // text hai, non-visible carriers (script/style/noscript/
  // template/hidden input) ka verbatim body kabhi nahi -- button
  // ke andar ka script discover label mein leak hota tha.
  // Clone par strip, page mutate nahi; saaf element par purana
  // raasta. Must stay identical across discover and revalidate,
  // warna REF_CHANGED false-positive hoga.
  const visibleText = function(node) {
    if (!node) return '';
    const stripSel = 'script, style, noscript, template, input[type="hidden" i]';
    if (!node.querySelector || !node.querySelector(stripSel)) {
      return node.textContent || '';
    }
    const clone = node.cloneNode(true);
    clone.querySelectorAll(stripSel).forEach(function(n) { n.remove(); });
    return clone.textContent || '';
  };
  const metadata = capped.map(function(el) {
    const tag = el.tagName.toLowerCase();
    const role = el.getAttribute('role') || (tag === 'a' ? 'link' : (tag === 'button' ? 'button' : tag));
    const typeAttr = el.getAttribute('type') || null;
    const id = el.id || null;
    const ariaLabel = el.getAttribute('aria-label') || '';
    const placeholder = el.getAttribute('placeholder') || '';
    let labelText = ariaLabel;
    if (!labelText && id) {
      try {
        const escaped = (typeof CSS !== 'undefined' && CSS.escape) ? CSS.escape(id) : id.replace(/["\\]/g, '\\$&');
        const labelRoot = (el.getRootNode && el.getRootNode()) || document;
        const assoc = labelRoot.querySelector ? labelRoot.querySelector('label[for="' + escaped + '"]') : null;
        if (assoc) labelText = visibleText(assoc);
      } catch (_) {}
    }
    if (!labelText && tag !== 'input' && tag !== 'textarea' && tag !== 'select' && !el.isContentEditable) {
      labelText = visibleText(el);
    }
    if (!labelText) {
      labelText = placeholder || (tag === 'canvas' ? (el.getAttribute('title') || '') : '') || el.getAttribute('name') || '';
    }
    const hrefEl = el.closest ? el.closest('a[href]') : null;
    return {
      tag: tag,
      type: typeAttr,
      role: role,
      id: id,
      name: nameValue(String(labelText || '')),
      disabled: Boolean(el.disabled || el.getAttribute('aria-disabled') === 'true'),
      href: destValue(effectiveHref(hrefEl)),
      formaction: destValue(effectiveFormDest(el, tag)),
      tok: tokOf(el)
    };
  });
  return {
    truncated: truncated,
    metadata: metadata,
    url: String(window.location && window.location.href ? window.location.href : ''),
    title: String(document && document.title ? document.title : ''),
    focusIndex: (function() {
      let cur = document.activeElement;
      for (let i = 0; i < 16 && cur; i++) {
        if (cur.shadowRoot && cur.shadowRoot.activeElement) {
          cur = cur.shadowRoot.activeElement;
        } else if ((cur.tagName === 'IFRAME' || cur.tagName === 'FRAME') &&
            cur.contentDocument && cur.contentDocument.activeElement &&
            cur.contentDocument.activeElement !== cur.contentDocument.body) {
          cur = cur.contentDocument.activeElement;
        } else break;
      }
      return capped.indexOf(cur);
    })()
  };
}"#;

const JS_IS_CONNECTED: &str = r#"function() {
  return Boolean(this && this.isConnected);
}"#;

// REF-REVALIDATE-01: re-read the observed fields of one ref target at
// act time, mirroring JS_COLLECT_DISCOVER_META's extraction for a
// single element. The engine compares them against the fields the
// ref was issued with; a mismatch fails closed with REF_CHANGED
// instead of acting on an element the agent no longer recognises.
const JS_REVALIDATE: &str = r#"function() {
  if (!this || !this.isConnected) return { connected: false };
  const el = this;
  // REF-EFFECTIVE-DEST-01 (Dot 2026-12-18): the guard compares the
  // effective destination, full length, at issue and at dispatch --
  // never the raw attribute (a <base> change retargets a relative
  // href with the raw value unchanged) and never a display slice
  // (a difference past 1024 chars was invisible). IDL properties
  // implement the browser's own resolution, including <base>.
  const effectiveHref = function(hrefEl) {
    if (!hrefEl) return null;
    if (typeof hrefEl.href === 'string') return hrefEl.href;
    const raw = String(hrefEl.getAttribute('href') || '');
    try { return new URL(raw, document.baseURI).href; } catch (_) { return raw; }
  };
  const effectiveFormDest = function(el, tag) {
    if (el.getAttribute('formaction') !== null &&
        typeof el.formAction === 'string') return el.formAction;
    const t = String(el.getAttribute('type') || '').toLowerCase();
    const submitCapable = (tag === 'button' && (t === '' || t === 'submit')) ||
      (tag === 'input' && (t === 'submit' || t === 'image'));
    if (submitCapable && el.form && typeof el.form.action === 'string') {
      return el.form.action;
    }
    return null;
  };
  // REF-REDACT-02 (Dot 2026-12-19): bound destination transfer.
  // The 64 KiB per-destination cap counts UTF-8 bytes (JS string
  // length counts UTF-16 units), and a 256 KiB aggregate budget
  // bounds the whole reply, not each destination alone. Oversized
  // destinations travel as a marker and are rejected by the
  // guard, never truncate-compared. Must stay identical across
  // discover, revalidate and browse-discover.
  const byteLen = function(s) {
    let n = 0;
    for (let i = 0; i < s.length; i++) {
      const c = s.charCodeAt(i);
      if (c < 0x80) n += 1;
      else if (c < 0x800) n += 2;
      else if (c >= 0xd800 && c <= 0xdbff) { n += 4; i++; }
      else n += 3;
    }
    return n;
  };
  let destBudget = 262144;
  const destValue = function(s) {
    if (s === null) return null;
    const n = byteLen(s);
    if (n > 65536 || n > destBudget) return { oversized: true, len: n };
    destBudget -= n;
    return s;
  };
  // T2 (audit 2026-12-19): never cut the element name in-page.
  // Slicing before Rust redaction can split a mirrored secret so
  // the fragment no longer matches the registry and survives
  // whitespace collapse into the label. Return the full name up
  // to the cap; drop it entirely above the cap. Must stay
  // identical across discover, revalidate and browse-discover.
  const nameValue = function(s) {
    return s.length > 8192 ? '' : s;
  };
  // CANVAS-01 / EXTRACT-SCRIPT-01 ka label hissa: label visible
  // text hai, non-visible carriers (script/style/noscript/
  // template/hidden input) ka verbatim body kabhi nahi -- button
  // ke andar ka script discover label mein leak hota tha.
  // Clone par strip, page mutate nahi; saaf element par purana
  // raasta. Must stay identical across discover and revalidate,
  // warna REF_CHANGED false-positive hoga.
  const visibleText = function(node) {
    if (!node) return '';
    const stripSel = 'script, style, noscript, template, input[type="hidden" i]';
    if (!node.querySelector || !node.querySelector(stripSel)) {
      return node.textContent || '';
    }
    const clone = node.cloneNode(true);
    clone.querySelectorAll(stripSel).forEach(function(n) { n.remove(); });
    return clone.textContent || '';
  };
  const tag = el.tagName.toLowerCase();
  const role = el.getAttribute('role') || (tag === 'a' ? 'link' : (tag === 'button' ? 'button' : tag));
  const typeAttr = el.getAttribute('type') || null;
  const id = el.id || null;
  const ariaLabel = el.getAttribute('aria-label') || '';
  const placeholder = el.getAttribute('placeholder') || '';
  let labelText = ariaLabel;
  if (!labelText && id) {
    try {
      const escaped = (typeof CSS !== 'undefined' && CSS.escape) ? CSS.escape(id) : id.replace(/["\\]/g, '\\$&');
      const labelRoot = (el.getRootNode && el.getRootNode()) || document;
      const assoc = labelRoot.querySelector ? labelRoot.querySelector('label[for="' + escaped + '"]') : null;
      if (assoc) labelText = visibleText(assoc);
    } catch (_) {}
  }
  if (!labelText && tag !== 'input' && tag !== 'textarea' && tag !== 'select' && !el.isContentEditable) {
    labelText = visibleText(el);
  }
  if (!labelText) {
    labelText = placeholder || (tag === 'canvas' ? (el.getAttribute('title') || '') : '') || el.getAttribute('name') || '';
  }
  const hrefEl = el.closest ? el.closest('a[href]') : null;
  return {
    connected: true,
    tag: tag,
    type: typeAttr,
    role: role,
    id: id,
    name: nameValue(String(labelText || '')),
    disabled: Boolean(el.disabled || el.getAttribute('aria-disabled') === 'true'),
    href: destValue(effectiveHref(hrefEl)),
    formaction: destValue(effectiveFormDest(el, tag)),
    sensitive: Boolean(el.matches && el.matches('input[type=password i],[autocomplete*="password" i],[autocomplete*="one-time-code" i]')),
    readOnly: Boolean(el.readOnly),
    contentEditable: Boolean(el.isContentEditable)
  };
}"#;

const JS_RESOLVE_TARGET_LIST: &str = r#"function(spec) {
  if (!spec || typeof spec !== 'object') return [];
  // CANVAS-01: text/role matching visible text par hi -- script
  // body needle se match karke oracle nahi banta.
  const visibleText = function(node) {
    if (!node) return '';
    const stripSel = 'script, style, noscript, template, input[type="hidden" i]';
    if (!node.querySelector || !node.querySelector(stripSel)) {
      return node.textContent || '';
    }
    const clone = node.cloneNode(true);
    clone.querySelectorAll(stripSel).forEach(function(n) { n.remove(); });
    return clone.textContent || '';
  };

  if (spec.kind === 'text') {
    const needle = String(spec.text || '');
    if (!needle) return [];
    const all = Array.from(document.querySelectorAll('*'));
    const candidates = [];
    for (let i = 0; i < all.length; i++) {
      const el = all[i];
      const tag = el.tagName ? el.tagName.toLowerCase() : '';
      if (tag === 'script' || tag === 'style' || tag === 'noscript' || tag === 'template') continue;
      const txt = visibleText(el);
      if (txt.indexOf(needle) === -1) continue;
      let childMatches = false;
      for (let j = 0; j < el.children.length; j++) {
        const c = el.children[j];
        const ctag = c.tagName ? c.tagName.toLowerCase() : '';
        if (ctag === 'script' || ctag === 'style' || ctag === 'noscript') continue;
        if (visibleText(c).indexOf(needle) !== -1) {
          childMatches = true;
          break;
        }
      }
      if (!childMatches) {
        candidates.push(el);
      }
    }
    return candidates;
  }
  if (spec.kind === 'role') {
    const wantedRole = String(spec.role || '').toLowerCase();
    const wantedName = spec.name !== undefined && spec.name !== null ? String(spec.name) : null;
    const all = Array.from(document.querySelectorAll('*'));
    const out = [];
    for (let i = 0; i < all.length; i++) {
      const el = all[i];
      const tag = el.tagName ? el.tagName.toLowerCase() : '';
      let role = (el.getAttribute('role') || '').toLowerCase();
      if (!role) {
        if (tag === 'a' && el.hasAttribute('href')) role = 'link';
        else if (tag === 'button') role = 'button';
        else if (tag === 'canvas') role = 'canvas';
        else if (tag === 'select') role = 'combobox';
        else if (tag === 'textarea') role = 'textbox';
        else if (tag === 'input') {
          const t = (el.getAttribute('type') || 'text').toLowerCase();
          if (t === 'button' || t === 'submit' || t === 'reset') role = 'button';
          else if (t === 'checkbox') role = 'checkbox';
          else if (t === 'radio') role = 'radio';
          else if (t !== 'hidden') role = 'textbox';
        }
      }
      if (role !== wantedRole) continue;
      if (wantedName !== null) {
        let name = el.getAttribute('aria-label') || '';
        if (!name && el.id) {
          try {
            const escaped = (typeof CSS !== 'undefined' && CSS.escape) ? CSS.escape(el.id) : el.id.replace(/["\\]/g, '\\$&');
            const assoc = document.querySelector('label[for="' + escaped + '"]');
            if (assoc) name = visibleText(assoc);
          } catch (_) {}
        }
        if (!name && tag !== 'input' && tag !== 'textarea' && tag !== 'select') {
          name = visibleText(el);
        }
        if (!name) name = el.getAttribute('placeholder') || el.getAttribute('title') || '';
        if (name.trim().indexOf(wantedName) === -1) continue;
      }
      out.push(el);
    }
    return out;
  }
  return [];
}"#;

const JS_ARRAY_LEN: &str = r#"function() {
  return Array.isArray(this) ? this.length : 0;
}"#;

/// PAY-01: a RESERVED/DEBITED journal entry younger than this
/// may belong to a concurrent in-flight pay in another process
/// (max op budget is 60s + settle); crash recovery must not
/// mutate it.
const PAY_APPROVAL_SECS: u64 = 300;
const PAY_RECOVERY_STALE_SECS: u64 = 180;

/// PAY-01: read the amount element text and pay-target label
/// from the live page in one synchronous snapshot.
const JS_PAY_READ: &str = r#"function(amountSel, targetSel) {
  const amt = document.querySelector(amountSel);
  const tgt = document.querySelector(targetSel);
  const textOf = (el) => {
    if (!el) return null;
    const t = (el.innerText !== undefined && el.innerText !== null && el.innerText !== '')
      ? el.innerText : (el.textContent || '');
    return String(t);
  };
  const labelOf = (el) => {
    if (!el) return null;
    const aria = el.getAttribute ? el.getAttribute('aria-label') : null;
    if (aria && aria.trim()) return aria;
    const t = textOf(el);
    if (t && t.trim()) return t;
    if (el.value) return String(el.value);
    return '';
  };
  return {
    amountFound: !!amt,
    amountText: textOf(amt),
    targetFound: !!tgt,
    targetLabel: labelOf(tgt)
  };
}"#;

/// PAY-01: confirmation marker check (element exists and its
/// whitespace-normalized text contains the needle).
/// Chrome does not let us pause a web socket like a request, and an order can
/// travel over one. So a page gets one only at a path that the person allowed.
const JS_NO_SOCKETS: &str = r#"function(allowed) {
  const Socket = globalThis.WebSocket;
  delete globalThis.WebTransport;
  delete globalThis.WebSocketStream;
  if (!Socket) return;
  const guarded = new Proxy(Socket, { construct(target, args, self) {
    let url = null;
    try { url = new URL(args[0], location.href); } catch (_) {}
    const own = url && /^(localhost|127(\.\d+){3}|\[::1\])$/.test(url.hostname);
    if (!url || !(allowed ? allowed.includes(url.pathname) : own)) {
      throw new DOMException('Not in the approved permission', 'SecurityError');
    }
    return Reflect.construct(target, args, self);
  }});
  Socket.prototype.constructor = guarded;
  globalThis.WebSocket = guarded;
}"#;

const JS_PAY_CONFIRM: &str = r#"function(sel, needle) {
  const el = document.querySelector(sel);
  if (!el) return false;
  const t = String((el.innerText !== undefined && el.innerText !== null && el.innerText !== '')
    ? el.innerText : (el.textContent || '')).replace(/\s+/g, ' ');
  return t.indexOf(needle) !== -1;
}"#;

// FALSE-CLICK-01: delivery watch, armed on the resolved target
// element before any mouse event is dispatched. Capture listeners
// bound to the element identity record whether a *trusted*
// mousedown/mouseup/click actually reached this element (or a
// non-interactive descendant of it). Page script cannot forge a
// trusted event, and the watch state lives in the isolated world,
// so the page cannot read or reset it. A click that lands on an
// overlay, a swapped-in decoy, or nowhere leaves ok === 0 and the
// caller must not report clicked:true. Statements only; `this` is
// the target element. Shared by JS_PREPARE_CLICK (arm) — the read
// side is JS_CLICK_WATCH_READ.
macro_rules! js_click_watch_arm_body {
    () => {
        r#"
  try {
    const prev = this.__nexusClickWatch;
    if (prev && prev.handlers) {
      for (const t of ['mousedown', 'mouseup', 'click']) {
        this.removeEventListener(t, prev.handlers[t], true);
      }
    }
    const self = this;
    const interactiveSel = 'iframe,frame,a[href],button,input,select,textarea,summary,[role="button" i],[role="link" i]';
    const classify = function(e) {
      let path = [];
      try { path = e.composedPath ? e.composedPath() : [e.target]; } catch (_) { return false; }
      const idx = path.indexOf(self);
      if (idx === -1) return false;
      for (let i = 0; i < idx; i++) {
        const node = path[i];
        if (!node || node.nodeType !== 1) continue;
        try {
          if (node.matches(interactiveSel) ||
              node.matches(':disabled,[aria-disabled="true" i],[inert]')) return false;
          if (getComputedStyle(node).position === 'fixed') return false;
        } catch (_) { return false; }
      }
      return true;
    };
    const watch = { down: 0, up: 0, seen: 0, ok: 0, classifiedOk: 0, handlers: {} };
    watch.handlers.mousedown = function(e) {
      if (e.isTrusted && classify(e)) watch.down++;
    };
    watch.handlers.mouseup = function(e) {
      if (e.isTrusted && classify(e)) watch.up++;
    };
    watch.handlers.click = function(e) {
      watch.seen++;
      if (classify(e)) {
        watch.classifiedOk++;
        if (e.isTrusted) watch.ok++;
      }
    };
    for (const t of ['mousedown', 'mouseup', 'click']) {
      this.addEventListener(t, watch.handlers[t], true);
    }
    this.__nexusClickWatch = watch;
  } catch (_) {}
"#
    };
}

// Read + disarm the delivery watch. Returns null when no watch is
// armed; a thrown/context-destroyed call is handled by the caller
// as "unreadable" (navigation), never as delivered.
const JS_CLICK_WATCH_READ: &str = r#"function() {
  const w = this.__nexusClickWatch;
  if (!w) return null;
  try {
    for (const t of ['mousedown', 'mouseup', 'click']) {
      this.removeEventListener(t, w.handlers[t], true);
    }
    delete this.__nexusClickWatch;
  } catch (_) {}
  return { down: w.down, up: w.up, seen: w.seen, ok: w.ok, classifiedOk: w.classifiedOk };
}"#;

// Element the hit-check found at the click point, when it could
// host an author closed shadow root (whose inner hit JS cannot
// verify). Null means no CDP closed-shadow check is needed.
const JS_CLICK_CLOSED_CHECK_TARGET: &str = r#"function() {
  return this.__nexusClosedCheckEl || null;
}"#;

// Prep body, then the delivery-watch arm spliced before the ok
// return, then the return itself.
const JS_PREPARE_CLICK: &str = concat!(
    r#"function() {
  if (!this || !this.isConnected) return { ok: false, reason: 'detached' };
  // DISCOVER-DEEP-01: iframe ke andar ke element ka rect frame ke
  // viewport ke hisaab se hota hai; CDP mouse main viewport mein
  // jaata hai, isliye har frameElement ka offset (border samet)
  // jodna padta hai. Shadow DOM mein offset zero hai.
  const frameOffset = function(el) {
    let x = 0, y = 0;
    let view = el.ownerDocument && el.ownerDocument.defaultView;
    for (let i = 0; i < 8 && view && view.frameElement; i++) {
      const fe = view.frameElement;
      const fr = fe.getBoundingClientRect();
      x += fr.left + (fe.clientLeft || 0);
      y += fr.top + (fe.clientTop || 0);
      view = fe.ownerDocument && fe.ownerDocument.defaultView;
    }
    return { x: x, y: y };
  };
  let rect = this.getBoundingClientRect();
  let off = frameOffset(this);
  const visible = rect.bottom + off.y > 0 && rect.right + off.x > 0 &&
    rect.top + off.y < window.innerHeight && rect.left + off.x < window.innerWidth;
  if (!visible && typeof this.scrollIntoView === 'function') {
    this.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
    rect = this.getBoundingClientRect();
    off = frameOffset(this);
  }
  if (rect.width === 0 && rect.height === 0) {
    return { ok: false, reason: 'zero_box' };
  }
  let navLikely = false;
  try {
    const a = this.closest ? this.closest('a[href]') : null;
    if (a) {
      const href = a.getAttribute('href') || '';
      const tgt = (a.getAttribute('target') || '').toLowerCase();
      navLikely = !!href && href.charAt(0) !== '#' &&
        !/^(javascript|mailto|tel):/i.test(href) && tgt !== '_blank';
    }
    if (!navLikely) {
      const form = this.closest ? this.closest('form') : null;
      const t = ((this.getAttribute && this.getAttribute('type')) || '').toLowerCase();
      const tag = (this.tagName || '').toLowerCase();
      if (this.getAttribute && this.getAttribute('formaction')) navLikely = true;
      else if (form && (t === 'submit' || t === 'image' ||
        (tag === 'button' && t !== 'button' && t !== 'reset'))) navLikely = true;
    }
  } catch (_) {}
"#,
    js_click_watch_arm_body!(),
    r#"  return {
    ok: true,
    x: rect.left + off.x + rect.width / 2,
    y: rect.top + off.y + rect.height / 2,
    navLikely: navLikely
  };
}"#
);

// Fail-closed pre-press hit-check shared by op_click_inner and
// op_pay, in ALL modes (plain, bundle, policy): FALSE-CLICK-01 —
// a permission bundle or plain session must not dispatch a press
// at a point where the target is covered, invisible, disabled, or
// otherwise not the element that will receive the click. The body
// defines __nexusHitCheck(el, x, y); wrappers bind `this`.
//
// Beyond elementFromPoint identity, the full elementsFromPoint
// stack is inspected: a non-interactive cover (light-DOM child
// overlay or open-shadow overlay div/span) sitting over an
// interactive element inside the target rejects, because the
// cover — not the inner control — receives the click. When the
// final hit element could host an author closed shadow root, it
// is stashed for the CDP closed-shadow check (JS cannot see
// inside a closed root, so that case fails closed in Rust).
macro_rules! js_click_hit_check_body {
    () => {
        r#"
  const __nexusHitCheck = function(el, x, y, weak) {
    const interactive = 'iframe,frame,a[href],button,input,select,textarea,summary,[role="button" i],[role="link" i]';
    const bad = ':disabled,[aria-disabled="true" i],[inert]';
    const insideTarget = function(node) {
      for (let cur = node; cur; cur = cur.parentNode || cur.host || null) {
        if (cur === el) return true;
      }
      return false;
    };
    const shadowCapable = function(node) {
      const tag = (node.tagName || '').toLowerCase();
      return tag.indexOf('-') !== -1 ||
        ['article','aside','blockquote','body','div','footer','h1','h2','h3','h4','h5','h6','header','main','nav','p','section','span'].indexOf(tag) !== -1;
    };
    try { el.__nexusClosedCheckEl = null; } catch (_) {}
    if (!el || el.nodeType !== 1 || !el.isConnected) return false;
    if (!Number.isFinite(x) || !Number.isFinite(y)) return false;
    if (el.matches(bad)) return false;
    // DISCOVER-DEEP-01: target open shadow ya same-origin iframe ke
    // andar ho sakta hai. x/y main viewport ke hain; hit-test
    // element ke apne document mein local coords se hota hai, aur
    // ancestor checks shadow host / frameElement chain paar karte
    // hain (closest/parentElement wahan ruk jaate the).
    const doc = el.ownerDocument || document;
    const view = doc.defaultView || window;
    let offX = 0, offY = 0;
    const frameChain = [];
    for (let v = view, i = 0; i < 8 && v && v.frameElement; i++) {
      const fe = v.frameElement;
      const fr = fe.getBoundingClientRect();
      offX += fr.left + (fe.clientLeft || 0);
      offY += fr.top + (fe.clientTop || 0);
      frameChain.push(fe);
      v = fe.ownerDocument && fe.ownerDocument.defaultView;
    }
    const lx = x - offX, ly = y - offY;
    const composedParent = function(node) {
      if (!node) return null;
      if (node.parentElement) return node.parentElement;
      const pn = node.parentNode;
      return (pn && pn.host) || null;
    };
    for (let cur = el; cur; cur = composedParent(cur)) {
      if (cur.matches('[aria-disabled="true" i],[inert]')) return false;
    }
    for (const fe of frameChain) {
      for (let cur = fe; cur; cur = composedParent(cur)) {
        if (cur.matches('[aria-disabled="true" i],[inert]')) return false;
      }
    }
    const r = el.getBoundingClientRect();
    if (r.width <= 0 || r.height <= 0 || lx < r.left || lx > r.right || ly < r.top || ly > r.bottom) {
      return false;
    }
    const hiddenByStyle = function(node, isTarget) {
      const nv = (node.ownerDocument && node.ownerDocument.defaultView) || view;
      const cs = nv.getComputedStyle(node);
      if (parseFloat(cs.opacity) === 0) return true;
      if (/\bopacity\(\s*0(?:\.0*)?%?\s*\)/i.test(cs.filter || '')) return true;
      if (isTarget && (cs.visibility !== 'visible' || cs.pointerEvents === 'none')) return true;
      return false;
    };
    // Clipped away or turned in 3D: this engine cannot tell what shows, so
    // the answer is no.
    const unseeable = function(node) {
      const nv = (node.ownerDocument && node.ownerDocument.defaultView) || view;
      const cs = nv.getComputedStyle(node);
      return (cs.clipPath || 'none') !== 'none' ||
        /3d/i.test(cs.transform || '') || /\b[xyz]\b|\s\S+\s/.test(cs.rotate || '') ||
        (cs.backfaceVisibility === 'hidden' && (cs.transform || 'none') !== 'none');
    };
    for (let cur = el; cur; cur = composedParent(cur)) {
      if (hiddenByStyle(cur, cur === el) || (weak && unseeable(cur))) return false;
    }
    for (const fe of frameChain) {
      for (let cur = fe; cur; cur = composedParent(cur)) {
        if (hiddenByStyle(cur, false) || (weak && unseeable(cur))) return false;
      }
    }
    const coveredInteractive = function(stack, hitNode) {
      let seenHit = false;
      for (const node of stack) {
        if (node === hitNode) { seenHit = true; continue; }
        if (!seenHit || node === el || node.nodeType !== 1) continue;
        if (insideTarget(node) && (node.matches(interactive) || node.matches(bad))) {
          return true;
        }
      }
      return false;
    };
    let hit = doc.elementFromPoint(lx, ly);
    // Shadow target par elementFromPoint host deta hai (retargeting);
    // host composed ancestor hai toh neeche shadow descent asal
    // inner hit tak jaata hai aur overlay wahan pakda jaata hai.
    let hitOk = Boolean(hit && el.contains(hit));
    if (hit && !hitOk) {
      for (let cur = composedParent(el); cur; cur = composedParent(cur)) {
        if (cur === hit) { hitOk = true; break; }
      }
    }
    if (!hitOk) return false;
    if (coveredInteractive(doc.elementsFromPoint(lx, ly), hit)) return false;
    let seen = 0;
    while (hit && hit.shadowRoot && seen++ < 16) {
      const stack = hit.shadowRoot.elementsFromPoint(lx, ly);
      if (!stack.length) return false;
      const inner = stack[0];
      if (coveredInteractive(stack, inner)) return false;
      if (inner === hit) break;
      hit = inner;
    }
    if (hit && hit.shadowRoot && seen >= 16) return false;
    let cur = hit;
    while (cur && cur !== el) {
      if (cur.nodeType === 1) {
        if (cur.matches(bad)) return false;
        if (cur.matches(interactive)) return false;
        if (view.getComputedStyle(cur).position === 'fixed') return false;
      }
      const next = cur.parentNode || cur.host || null;
      if (!next || next === cur) return false;
      cur = next;
    }
    if (cur !== el) return false;
    try { el.__nexusClosedCheckEl = shadowCapable(hit) ? hit : null; } catch (_) {}
    return true;
  };
"#
    };
}

const JS_CLICK_HIT_CHECK: &str = concat!(
    "function(x, y, weak) {",
    js_click_hit_check_body!(),
    "return __nexusHitCheck(this, x, y, weak); }"
);

// Post-press, pre-release recheck: a mousedown handler may have
// moved/swapped/removed/covered/disabled the target after the
// pre-press hit-check. Re-run the hit-check and report whether a
// trusted mousedown was delivered to the target, in one call.
const JS_CLICK_RECHECK: &str = concat!(
    "function(x, y, weak) {",
    js_click_hit_check_body!(),
    "const w = this.__nexusClickWatch;",
    "return { hit: __nexusHitCheck(this, x, y, weak), down: w ? w.down : 0 }; }"
);

/// Controls that take no typed text: some take a whole value at once
/// (`typed_value`, see `page_actions`), others need another op.
macro_rules! js_other_control {
    () => {
        r#"(function(n) {
    const tag = (n.tagName || '').toLowerCase();
    if (tag === 'select') return 'use_select';
    if (tag !== 'input') return null;
    const t = String(n.type || '').toLowerCase();
    if (t === 'file') return 'use_upload';
    if (['checkbox','radio','button','submit','reset','image'].indexOf(t) >= 0) return 'use_click';
    return ['date','time','datetime-local','month','week','range','color'].indexOf(t) >= 0 ? 'typed_value' : null;
  })"#
    };
}

// Plain fill credential field kabhi nahi bharega: password /
// one-time-code field sirf secretRef raaste se bharta hai, jahan
// value agent ko dikhti hi nahi. Sensitive ki paribhasha extract/
// assert/secret wali hi hai, taaki har jagah ek hi niyam ho.
const JS_PREPARE_FILL: &str = concat!(
    r#"function() {
  if (!this || !this.isConnected) return { ok: false, reason: 'detached' };
  const attrType = (this.getAttribute && this.getAttribute('type') || '').trim().toLowerCase();
  const propType = typeof this.type === 'string' ? this.type.trim().toLowerCase() : '';
  const ac = (this.getAttribute && this.getAttribute('autocomplete') || '').trim().toLowerCase();
  const tokens = ac ? ac.split(/\s+/) : [];
  if (attrType === 'password' || propType === 'password' ||
      tokens.indexOf('current-password') !== -1 ||
      tokens.indexOf('new-password') !== -1 ||
      tokens.indexOf('one-time-code') !== -1) {
    return { ok: false, reason: 'sensitive_field' };
  }
  if (this.disabled || this.getAttribute('aria-disabled') === 'true') {
    return { ok: false, reason: 'disabled' };
  }
  if (this.readOnly) {
    return { ok: false, reason: 'readonly' };
  }
  const other = "#,
    js_other_control!(),
    r#"(this);
  if (other) return { ok: false, reason: other };
  if (typeof this.scrollIntoView === 'function') {
    const r = this.getBoundingClientRect();
    const visible = r.bottom > 0 && r.right > 0 &&
      r.top < window.innerHeight && r.left < window.innerWidth;
    if (!visible) {
      this.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
    }
  }
  if (typeof this.focus === 'function') {
    this.focus();
  }
  let hadText = false;
  if ('value' in this && typeof this.value === 'string') {
    hadText = this.value.length > 0;
    if (typeof this.select === 'function') {
      this.select();
    }
    if (typeof this.setSelectionRange === 'function') {
      try {
        this.setSelectionRange(0, this.value.length);
      } catch (_) {}
    }
  } else if (this.isContentEditable) {
    hadText = (this.textContent || '').length > 0;
    try {
      const sel = window.getSelection();
      const range = document.createRange();
      range.selectNodeContents(this);
      sel.removeAllRanges();
      sel.addRange(range);
    } catch (_) {}
  } else {
    return { ok: false, reason: 'not_editable' };
  }
  return { ok: true, hadText: hadText };
}"#
);

// FILL-01: selector fill ka combined resolve+prepare — ek hi CDP
// turn mein unique element dhoondo aur JS_PREPARE_FILL wali taiyaari
// (focus + poora select) kar do. Jawab: node = taiyaar, number =
// match count (0 ya >1), string = prepare refusal reason. Sirf
// non-empty value par istemal hota hai: insertText selection ko
// badal deta hai, isliye hadText jaanna zaroori nahi (khaali value
// wala raasta purana sequential hi hai, jahan hadText par
// Backspace ka faisla hota hai).
const JS_UNIQUE_PREPARE_FILL: &str = concat!(
    r#"function(selector) {
  const nodes = document.querySelectorAll(selector);
  if (nodes.length !== 1) return nodes.length;
  const el = nodes[0];
  if (!el.isConnected) return 'detached';
  const attrType = (el.getAttribute && el.getAttribute('type') || '').trim().toLowerCase();
  const propType = typeof el.type === 'string' ? el.type.trim().toLowerCase() : '';
  const ac = (el.getAttribute && el.getAttribute('autocomplete') || '').trim().toLowerCase();
  const tokens = ac ? ac.split(/\s+/) : [];
  if (attrType === 'password' || propType === 'password' ||
      tokens.indexOf('current-password') !== -1 ||
      tokens.indexOf('new-password') !== -1 ||
      tokens.indexOf('one-time-code') !== -1) {
    return 'sensitive_field';
  }
  if (el.disabled || el.getAttribute('aria-disabled') === 'true') return 'disabled';
  if (el.readOnly) return 'readonly';
  const other = "#,
    js_other_control!(),
    r#"(el);
  if (other) return other;
  if (typeof el.scrollIntoView === 'function') {
    const r = el.getBoundingClientRect();
    const visible = r.bottom > 0 && r.right > 0 &&
      r.top < window.innerHeight && r.left < window.innerWidth;
    if (!visible) {
      el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
    }
  }
  if (typeof el.focus === 'function') el.focus();
  if ('value' in el && typeof el.value === 'string') {
    if (typeof el.select === 'function') el.select();
    if (typeof el.setSelectionRange === 'function') {
      try { el.setSelectionRange(0, el.value.length); } catch (_) {}
    }
  } else if (el.isContentEditable) {
    try {
      const sel = window.getSelection();
      const range = document.createRange();
      range.selectNodeContents(el);
      sel.removeAllRanges();
      sel.addRange(range);
    } catch (_) {}
  } else {
    return 'not_editable';
  }
  return el;
}"#
);

// SECRET-01: prepare a secret fill. The target must be a sensitive
// field (password / one-time-code); filling a secret into a visible
// field would let a later extract read it back, so that refuses
// before any text is inserted.
const JS_PREPARE_SECRET_FILL: &str = r#"function() {
  if (!this || !this.isConnected) return { ok: false, reason: 'detached' };
  const attrType = (this.getAttribute && this.getAttribute('type') || '').trim().toLowerCase();
  const propType = typeof this.type === 'string' ? this.type.trim().toLowerCase() : '';
  const ac = (this.getAttribute && this.getAttribute('autocomplete') || '').trim().toLowerCase();
  const tokens = ac ? ac.split(/\s+/) : [];
  const sensitive = (
    attrType === 'password' || propType === 'password' ||
    tokens.indexOf('current-password') !== -1 ||
    tokens.indexOf('new-password') !== -1 ||
    tokens.indexOf('one-time-code') !== -1
  );
  if (!sensitive) return { ok: false, reason: 'not_sensitive' };
  if (this.disabled || this.getAttribute('aria-disabled') === 'true') {
    return { ok: false, reason: 'disabled' };
  }
  if (this.readOnly) return { ok: false, reason: 'readonly' };
  if (typeof this.scrollIntoView === 'function') {
    this.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
  }
  if (typeof this.focus === 'function') this.focus();
  let hadText = false;
  if ('value' in this && typeof this.value === 'string') {
    hadText = this.value.length > 0;
    if (typeof this.select === 'function') this.select();
    if (typeof this.setSelectionRange === 'function') {
      try { this.setSelectionRange(0, this.value.length); } catch (_) {}
    }
  } else {
    return { ok: false, reason: 'not_editable' };
  }
  return { ok: true, hadText: hadText };
}"#;

// SECRET-01: confirm by length only. The secret value is never
// passed as a JS argument, so it never enters page-visible state.
const JS_CONFIRM_SECRET_LEN: &str = r#"function() {
  const actual = ('value' in this && typeof this.value === 'string')
    ? this.value
    : (this.textContent || '');
  return { actualLength: actual.length };
}"#;

const JS_CONFIRM_FILL: &str = r#"function(expected) {
  const actual = ('value' in this && typeof this.value === 'string')
    ? this.value
    : (this.textContent || '');
  return {
    confirmed: actual === String(expected),
    actualLength: actual.length
  };
}"#;

const JS_FOCUS_ELEMENT: &str = r#"function() {
  if (!this || !this.isConnected) return false;
  if (typeof this.focus === 'function') this.focus();
  return true;
}"#;

const JS_PRESS_NAV_LIKELY: &str = r#"function() {
  // SECRET-PRESS-01 (agent24): also classify the focused element
  // so a printable press cannot type a credential char-by-char
  // into a sensitive field, bypassing plain-fill/secretRef gates.
  // Open shadow roots are pierced via activeElement chains; an
  // iframe focus is unknown from the top document (fail closed
  // for printable keys in Rust).
  let el = document.activeElement;
  while (el && el.shadowRoot && el.shadowRoot.activeElement) {
    el = el.shadowRoot.activeElement;
  }
  if (!el || el === document.body) {
    return { inForm: false, textarea: false, buttonLike: false,
             sensitive: false, unknownFocus: false };
  }
  const tag = (el.tagName || '').toLowerCase();
  const t = ((el.getAttribute && el.getAttribute('type')) || '').toLowerCase();
  const role = ((el.getAttribute && el.getAttribute('role')) || '').toLowerCase();
  const ac = ((el.getAttribute && el.getAttribute('autocomplete')) || '')
    .trim().toLowerCase().split(/\s+/);
  const sensitive = t === 'password' ||
    ac.indexOf('current-password') !== -1 ||
    ac.indexOf('new-password') !== -1 ||
    ac.indexOf('one-time-code') !== -1 ||
    ac.indexOf('cc-number') !== -1 ||
    ac.indexOf('cc-csc') !== -1;
  return {
    inForm: !!(el.closest && el.closest('form')),
    textarea: tag === 'textarea',
    buttonLike: tag === 'button' || role === 'button' ||
      (tag === 'input' && (t === 'submit' || t === 'button' || t === 'image')),
    sensitive: sensitive,
    unknownFocus: tag === 'iframe' || tag === 'frame'
  };
}"#;

// EXTRACT-SCRIPT-01 / BLIND-READ-01: extract returns user-visible content only.
// Inline script/style/noscript/template bodies, HTML comments,
// hidden-input values (CSRF / idempotency tokens, embedded answers),
// display:none, visibility:hidden, [hidden], and aria-hidden="true" decoys
// are not visible page content and must never come back verbatim —
// registered-secret redaction cannot know them. Direct extract of
// non-visible carrier elements refuses, like password/one-time-code fields.
// Tables/lists render with deterministic separators in text mode, and
// mode === 'structured' returns bounded row arrays for tables/lists.
const JS_EXTRACT_ELEMENT: &str = r#"function(mode, maxRows) {
  const isSensitive = function(node) {
    if (!node || typeof node.getAttribute !== 'function') return false;
    const attrType = (node.getAttribute('type') || '').trim().toLowerCase();
    const propType = typeof node.type === 'string' ? node.type.trim().toLowerCase() : '';
    if (attrType === 'password' || propType === 'password') return true;
    const ac = (node.getAttribute('autocomplete') || '').trim().toLowerCase();
    if (!ac) return false;
    const tokens = ac.split(/\s+/);
    return (
      tokens.indexOf('current-password') !== -1 ||
      tokens.indexOf('new-password') !== -1 ||
      tokens.indexOf('one-time-code') !== -1
    );
  };
  const isCarrierTag = function(node) {
    if (!node || node.nodeType !== 1) return false;
    const t = (node.tagName || '').toLowerCase();
    const tp = (node.getAttribute && node.getAttribute('type') || '').trim().toLowerCase();
    return t === 'script' || t === 'style' || t === 'noscript' || t === 'template' ||
      (t === 'input' && tp === 'hidden');
  };
  const getStyle = function(node) {
    try {
      const view = (node.ownerDocument && node.ownerDocument.defaultView) || window;
      return view && view.getComputedStyle ? view.getComputedStyle(node) : null;
    } catch (_) {
      return null;
    }
  };
  const isSubtreeHidden = function(node) {
    if (!node || node.nodeType !== 1) return false;
    if (isCarrierTag(node) || isSensitive(node)) return true;
    const ariaHidden = node.getAttribute && node.getAttribute('aria-hidden');
    if (ariaHidden && ariaHidden.trim().toLowerCase() === 'true') return true;
    const cs = getStyle(node);
    if (cs && cs.display === 'none') return true;
    if (node.hasAttribute && node.hasAttribute('hidden') && (!cs || cs.display === 'none')) return true;
    return false;
  };
  const getVisHidden = function(node, inherited) {
    if (!node || node.nodeType !== 1) return inherited;
    const cs = getStyle(node);
    if (cs) {
      if (cs.visibility === 'hidden' || cs.visibility === 'collapse') return true;
      if (cs.visibility === 'visible') return false;
    }
    return inherited;
  };
  const MAX_SHADOW_DEPTH = 8;
  const MAX_SHADOW_NODES = 50000;
  const composedParent = function(node) {
    if (!node) return null;
    if (node.parentElement) return node.parentElement;
    const pn = node.parentNode;
    return (pn && pn.host) || null;
  };
  const hasOpenShadowRoot = function(root) {
    if (!root || root.nodeType !== 1) return false;
    if (root.shadowRoot) return true;
    if (!root.querySelectorAll) return false;
    const all = root.querySelectorAll('*');
    const limit = all.length < MAX_SHADOW_NODES ? all.length : MAX_SHADOW_NODES;
    for (let i = 0; i < limit; i++) {
      if (all[i].shadowRoot) return true;
    }
    return false;
  };
  const ancestorState = function(el) {
    let hiddenSubtree = false;
    const chain = [];
    for (let cur = el; cur && cur.nodeType === 1; cur = composedParent(cur)) {
      chain.push(cur);
      if (cur !== el && isSubtreeHidden(cur)) {
        hiddenSubtree = true;
        break;
      }
    }
    if (hiddenSubtree) return { hiddenSubtree: true, visHidden: true };
    let visHidden = false;
    for (let i = chain.length - 1; i >= 0; i--) {
      visHidden = getVisHidden(chain[i], visHidden);
    }
    return { hiddenSubtree: false, visHidden: visHidden };
  };
  const BLOCK_TAGS = {
    address: 1, article: 1, aside: 1, blockquote: 1, dd: 1, div: 1, dl: 1,
    dt: 1, fieldset: 1, figcaption: 1, figure: 1, footer: 1, form: 1,
    h1: 1, h2: 1, h3: 1, h4: 1, h5: 1, h6: 1, header: 1, hgroup: 1, hr: 1,
    li: 1, main: 1, nav: 1, ol: 1, p: 1, pre: 1, section: 1, table: 1,
    tbody: 1, tfoot: 1, thead: 1, tr: 1, ul: 1
  };
  const readVisibleText = function(root, initialVisHidden, useShadow) {
    let out = '';
    let hasStructure = false;
    let visited = 0;
    let capHit = false;
    const ensureSep = function(sep) {
      if (out.length === 0) return;
      if (sep === '\n') {
        if (!out.endsWith('\n')) out += '\n';
      } else if (!/\s$/.test(out)) {
        out += sep;
      }
    };
    const renderTable = function(tableEl, visHidden) {
      hasStructure = true;
      const trs = tableEl.querySelectorAll('tr');
      let rowCount = 0;
      for (let i = 0; i < trs.length; i++) {
        const tr = trs[i];
        if (tr.closest && tr.closest('table') !== tableEl) continue;
        let skip = false;
        let trVis = visHidden;
        const path = [];
        for (let cur = tr; cur && cur !== tableEl; cur = useShadow ? composedParent(cur) : cur.parentElement) {
          path.push(cur);
          if (isSubtreeHidden(cur)) { skip = true; break; }
        }
        if (skip) continue;
        for (let p = path.length - 1; p >= 0; p--) trVis = getVisHidden(path[p], trVis);
        const cells = [];
        const children = tr.children || [];
        for (let j = 0; j < children.length; j++) {
          const c = children[j];
          const ctag = (c.tagName || '').toLowerCase();
          if (ctag !== 'td' && ctag !== 'th') continue;
          if (isSubtreeHidden(c)) continue;
          const cVis = getVisHidden(c, trVis);
          const cellRes = readVisibleText(c, cVis, useShadow);
          if (cellRes.truncated) capHit = true;
          const cellTxt = cellRes.text.replace(/\s+/g, ' ').trim();
          if (cVis && cellTxt === '') continue;
          cells.push(cellTxt);
        }
        if (cells.length > 0) {
          if (rowCount > 0 || (out.length > 0 && !out.endsWith('\n'))) out += '\n';
          out += cells.join(' | ');
          rowCount++;
        }
      }
    };
    const walk = function(node, visHidden, depth) {
      if (!node) return;
      if (useShadow && ++visited > MAX_SHADOW_NODES) {
        capHit = true;
        return;
      }
      if (node.nodeType === 3) {
        if (!visHidden) out += node.nodeValue || '';
        return;
      }
      if (node.nodeType !== 1) return;
      if (node !== root && isSubtreeHidden(node)) return;
      const nextVis = node === root ? visHidden : getVisHidden(node, visHidden);
      const t = (node.tagName || '').toLowerCase();
      if (t === 'br') {
        if (!nextVis) out += '\n';
        return;
      }
      if (t === 'table') {
        renderTable(node, nextVis);
        return;
      }
      if (t === 'ul' || t === 'ol') {
        hasStructure = true;
      }
      const isBlock = Boolean(BLOCK_TAGS[t]) && node !== root;
      if (isBlock) ensureSep(t === 'li' || t === 'tr' ? '\n' : ' ');
      if (useShadow && node.shadowRoot) {
        if (depth < MAX_SHADOW_DEPTH) {
          const skids = node.shadowRoot.childNodes || [];
          for (let i = 0; i < skids.length; i++) {
            walk(skids[i], nextVis, depth + 1);
            if (capHit) break;
          }
        } else {
          capHit = true;
        }
      } else if (useShadow && t === 'slot') {
        const assigned = typeof node.assignedNodes === 'function'
          ? node.assignedNodes({ flatten: true })
          : [];
        const src = assigned && assigned.length > 0 ? assigned : (node.childNodes || []);
        for (let i = 0; i < src.length; i++) {
          walk(src[i], nextVis, depth);
          if (capHit) break;
        }
      } else {
        const kids = node.childNodes || [];
        for (let i = 0; i < kids.length; i++) {
          walk(kids[i], nextVis, depth);
          if (capHit) break;
        }
      }
      if (isBlock && t === 'li') ensureSep('\n');
      else if (isBlock) ensureSep(' ');
    };
    walk(root, initialVisHidden, 0);
    return { text: out, hasStructure: hasStructure, truncated: capHit };
  };
  const collectStructured = function(root, cap, useShadow) {
    const rows = [];
    let truncated = false;
    let visited = 0;
    const pushRow = function(cells) {
      if (rows.length >= cap) {
        truncated = true;
        return false;
      }
      rows.push(cells);
      return true;
    };
    const hiddenWithin = function(node) {
      for (let cur = node; cur && cur.nodeType === 1; cur = useShadow ? composedParent(cur) : cur.parentElement) {
        if (isSubtreeHidden(cur)) return true;
        if (cur === root) break;
      }
      return false;
    };
    const visWithin = function(node, baseVis) {
      const path = [];
      for (let cur = node; cur && cur.nodeType === 1; cur = useShadow ? composedParent(cur) : cur.parentElement) {
        path.push(cur);
        if (cur === root) break;
      }
      let v = baseVis;
      for (let i = path.length - 1; i >= 0; i--) v = getVisHidden(path[i], v);
      return v;
    };
    const rootState = ancestorState(root);
    if (rootState.hiddenSubtree) return { rows: [], truncated: false };
    const rtag = (root.tagName || '').toLowerCase();
    const tables = [];
    const lists = [];
    if (useShadow) {
      const collectDeep = function(node, depth) {
        if (!node || node.nodeType !== 1) return;
        if (++visited > MAX_SHADOW_NODES) { truncated = true; return; }
        if (node !== root && isSubtreeHidden(node)) return;
        const nt = (node.tagName || '').toLowerCase();
        if (nt === 'table') tables.push(node);
        else if (nt === 'ul' || nt === 'ol') lists.push(node);
        if (node.shadowRoot) {
          if (depth < MAX_SHADOW_DEPTH) {
            const skids = node.shadowRoot.childNodes || [];
            for (let i = 0; i < skids.length; i++) {
              collectDeep(skids[i], depth + 1);
              if (visited > MAX_SHADOW_NODES) return;
            }
          } else {
            truncated = true;
          }
          return;
        }
        if (nt === 'slot') {
          const assigned = typeof node.assignedNodes === 'function'
            ? node.assignedNodes({ flatten: true })
            : [];
          const src = assigned && assigned.length > 0 ? assigned : (node.childNodes || []);
          for (let i = 0; i < src.length; i++) {
            collectDeep(src[i], depth);
            if (visited > MAX_SHADOW_NODES) return;
          }
          return;
        }
        const kids = node.childNodes || [];
        for (let i = 0; i < kids.length; i++) {
          collectDeep(kids[i], depth);
          if (visited > MAX_SHADOW_NODES) return;
        }
      };
      collectDeep(root, 0);
    } else if (rtag === 'table') {
      tables.push(root);
    } else if (root.querySelectorAll) {
      const found = root.querySelectorAll('table');
      for (let i = 0; i < found.length; i++) tables.push(found[i]);
    }
    if (tables.length > 0) {
      for (let ti = 0; ti < tables.length; ti++) {
        const table = tables[ti];
        if (hiddenWithin(table)) continue;
        const trs = table.querySelectorAll('tr');
        for (let ri = 0; ri < trs.length; ri++) {
          const tr = trs[ri];
          if (tr.closest && tr.closest('table') !== table) continue;
          if (hiddenWithin(tr)) continue;
          const trVis = visWithin(tr, rootState.visHidden);
          const cells = [];
          const cellEls = tr.children || [];
          for (let ci = 0; ci < cellEls.length; ci++) {
            const c = cellEls[ci];
            const ctag = (c.tagName || '').toLowerCase();
            if (ctag !== 'td' && ctag !== 'th') continue;
            if (isSubtreeHidden(c)) continue;
            const cVis = getVisHidden(c, trVis);
            const cellRes = readVisibleText(c, cVis, useShadow);
            if (cellRes.truncated) truncated = true;
            const txt = cellRes.text.replace(/\s+/g, ' ').trim();
            if (cVis && txt === '') continue;
            cells.push(txt);
          }
          if (cells.length > 0 && !pushRow(cells)) {
            return { rows: rows, truncated: truncated };
          }
        }
      }
      return { rows: rows, truncated: truncated };
    }
    if (!useShadow) {
      if (rtag === 'ul' || rtag === 'ol') {
        lists.push(root);
      } else if (root.querySelectorAll) {
        const found = root.querySelectorAll('ul, ol');
        for (let i = 0; i < found.length; i++) lists.push(found[i]);
      }
    }
    for (let li = 0; li < lists.length; li++) {
      const list = lists[li];
      if (hiddenWithin(list)) continue;
      const items = list.children || [];
      for (let ii = 0; ii < items.length; ii++) {
        const item = items[ii];
        if ((item.tagName || '').toLowerCase() !== 'li') continue;
        if (isSubtreeHidden(item)) continue;
        const itemVis = visWithin(item, rootState.visHidden);
        const itemRes = readVisibleText(item, itemVis, useShadow);
        if (itemRes.truncated) truncated = true;
        const txt = itemRes.text.replace(/\s+/g, ' ').trim();
        if (itemVis && txt === '') continue;
        if (!pushRow([txt])) {
          return { rows: rows, truncated: truncated };
        }
      }
    }
    return { rows: rows, truncated: truncated };
  };
  const tag = (this.tagName || '').toLowerCase();
  const selfType = (this.getAttribute && this.getAttribute('type') || '').trim().toLowerCase();
  if (isSensitive(this) || tag === 'script' || tag === 'style' ||
      tag === 'noscript' || tag === 'template' ||
      (tag === 'input' && selfType === 'hidden')) {
    return { blocked: true, value: '' };
  }
  const state = ancestorState(this);
  if (mode === 'structured') {
    if (state.hiddenSubtree || isSubtreeHidden(this)) {
      return { blocked: false, value: '', rows: [], truncated: false, hasStructure: true };
    }
    const cap = (typeof maxRows === 'number' && maxRows > 0) ? Math.floor(maxRows) : 200;
    const useShadow = hasOpenShadowRoot(this);
    const res = collectStructured(this, cap, useShadow);
    return {
      blocked: false,
      value: '',
      rows: res.rows,
      truncated: res.truncated,
      hasStructure: true
    };
  }
  if (mode === 'value' && 'value' in this && typeof this.value === 'string') {
    if (state.hiddenSubtree || isSubtreeHidden(this) || state.visHidden) {
      return { blocked: false, value: '', hasStructure: false };
    }
    return { blocked: false, value: String(this.value), hasStructure: false };
  }
  if (mode === 'html') {
    if (state.hiddenSubtree || isSubtreeHidden(this)) {
      return { blocked: false, value: '', hasStructure: false };
    }
    const stripSel = 'script, style, noscript, template, input[type="hidden" i]';
    const sensitiveSel = 'input[type="password"], [type="password"], [autocomplete*="one-time-code"], [autocomplete*="current-password"], [autocomplete*="new-password"]';
    const hasStrip = typeof this.querySelector === 'function' &&
      Boolean(this.querySelector(stripSel + ', ' + sensitiveSel));
    let hasComment = false;
    if (this.ownerDocument) {
      const walker = this.ownerDocument.createTreeWalker(this, NodeFilter.SHOW_COMMENT);
      hasComment = Boolean(walker.nextNode());
    }
    if (!hasStrip && !hasComment) {
      return { blocked: false, value: this.innerHTML || '', hasStructure: false };
    }
    const clone = this.cloneNode(true);
    const doomed = clone.querySelectorAll(stripSel);
    for (let i = 0; i < doomed.length; i++) doomed[i].remove();
    if (hasComment && clone.ownerDocument) {
      const walker = clone.ownerDocument.createTreeWalker(clone, NodeFilter.SHOW_COMMENT);
      const comments = [];
      let node;
      while ((node = walker.nextNode())) comments.push(node);
      for (let i = 0; i < comments.length; i++) comments[i].remove();
    }
    const candidates = clone.querySelectorAll('input, textarea, [contenteditable], [autocomplete]');
    for (let i = 0; i < candidates.length; i++) {
      const desc = candidates[i];
      if (isSensitive(desc)) {
        desc.removeAttribute('value');
        const dtag = desc.tagName ? desc.tagName.toLowerCase() : '';
        if (dtag === 'textarea' || desc.isContentEditable) {
          desc.textContent = '';
        }
      }
    }
    return { blocked: false, value: clone.innerHTML || '', hasStructure: false };
  }
  if (state.hiddenSubtree || isSubtreeHidden(this)) {
    return { blocked: false, value: '', hasStructure: false };
  }
  // Keep stripSel + cloneNode(true) contract parity for non-visible carriers.
  const stripSel = 'script, style, noscript, template, input[type="hidden" i]';
  const sensitiveSel = 'input[type="password"], [type="password"], [autocomplete*="one-time-code"], [autocomplete*="current-password"], [autocomplete*="new-password"]';
  const useShadow = hasOpenShadowRoot(this);
  const vis = readVisibleText(this, state.visHidden, useShadow);
  if (!useShadow && !vis.hasStructure) {
    const hasStrip = typeof this.querySelector === 'function' &&
      Boolean(this.querySelector(stripSel + ', ' + sensitiveSel + ', [hidden], [aria-hidden="true"]'));
    if (!hasStrip && vis.text === (this.textContent || '')) {
      return { blocked: false, value: this.textContent || '', hasStructure: false };
    }
  }
  return { blocked: false, value: vis.text, hasStructure: vis.hasStructure, truncated: Boolean(vis.truncated) };
}"#;

const JS_ASSERT_SNAPSHOT: &str = r#"function(opts) {
  const attrType = (this.getAttribute('type') || '').trim().toLowerCase();
  const propType = typeof this.type === 'string' ? this.type.trim().toLowerCase() : '';
  const ac = (this.getAttribute('autocomplete') || '').trim().toLowerCase();
  const tokens = ac ? ac.split(/\s+/) : [];
  const isSensitive = (
    attrType === 'password' ||
    propType === 'password' ||
    tokens.indexOf('current-password') !== -1 ||
    tokens.indexOf('new-password') !== -1 ||
    tokens.indexOf('one-time-code') !== -1
  );
  const tag = (this.tagName || '').toLowerCase();
  const nonVisible = tag === 'script' || tag === 'style' ||
    tag === 'noscript' || tag === 'template' ||
    (tag === 'input' && attrType === 'hidden');
  if ((isSensitive || nonVisible) && (opts.mode === 'value' || opts.needsText)) {
    return { blocked: true, visible: false, text: '' };
  }
  const style = ((this.ownerDocument && this.ownerDocument.defaultView) || window).getComputedStyle(this);
  const rect = this.getBoundingClientRect();
  const visible = style.display !== 'none' && style.visibility !== 'hidden' && (rect.width > 0 || rect.height > 0);
  let text = '';
  if (opts.needsText) {
    if (opts.mode === 'value' && 'value' in this && typeof this.value === 'string') {
      text = this.value;
    } else if (typeof this.querySelector === 'function' &&
        this.querySelector('script, style, noscript, template, input[type="hidden" i]')) {
      // EXTRACT-SCRIPT-01: assert failure echoes actual text, so the
      // same non-visible stripping as extract applies here.
      const clone = this.cloneNode(true);
      const doomed = clone.querySelectorAll('script, style, noscript, template, input[type="hidden" i]');
      for (let i = 0; i < doomed.length; i++) doomed[i].remove();
      text = clone.textContent || '';
    } else {
      text = this.textContent || '';
    }
  }
  return { blocked: false, visible: visible, text: String(text) };
}"#;

const JS_WAIT_TEXT: &str = r#"function(opts) {
  return new Promise(function(resolve, reject) {
    const sel = opts.sel || null;
    const expected = String(opts.text || '');
    const timeout = Number(opts.timeout || 5000);
    const readText = function() {
      const root = sel ? document.querySelector(sel) : document.body;
      return root ? (root.textContent || '') : '';
    };
    if (readText().indexOf(expected) !== -1) {
      resolve(true);
      return;
    }
    let done = false;
    let observer = null;
    let timer = null;
    const finish = function(ok, msg) {
      if (done) return;
      done = true;
      if (observer) observer.disconnect();
      if (timer) clearTimeout(timer);
      if (ok) resolve(true);
      else reject(new Error(msg));
    };
    observer = new MutationObserver(function() {
      if (readText().indexOf(expected) !== -1) {
        finish(true);
      }
    });
    observer.observe(document.documentElement || document, {
      childList: true,
      subtree: true,
      characterData: true
    });
    timer = setTimeout(function() {
      finish(false, 'TIMEOUT');
    }, timeout);
  });
}"#;

const JS_READ_TEXT_FOR_WAIT: &str = r#"function(sel) {
  const root = sel ? document.querySelector(sel) : document.body;
  return root ? (root.textContent || '') : '';
}"#;

const JS_WAIT_DOM_CHANGE: &str = r#"function(opts) {
  return new Promise(function(resolve, reject) {
    const sel = opts.sel || null;
    const timeout = Number(opts.timeout || 5000);
    const root = sel ? document.querySelector(sel) : document.body;
    if (!root) {
      reject(new Error('TARGET_NOT_FOUND'));
      return;
    }
    let done = false;
    let observer = null;
    let timer = null;
    const finish = function(ok, msg) {
      if (done) return;
      done = true;
      if (observer) observer.disconnect();
      if (timer) clearTimeout(timer);
      if (ok) resolve(true);
      else reject(new Error(msg));
    };
    observer = new MutationObserver(function() {
      finish(true);
    });
    observer.observe(root, {
      childList: true,
      subtree: true,
      characterData: true,
      attributes: true
    });
    timer = setTimeout(function() {
      finish(false, 'TIMEOUT');
    }, timeout);
  });
}"#;

const JS_WAIT_SELECTOR: &str = r#"function(opts) {
  return new Promise(function(resolve, reject) {
    const sel = String(opts.sel || '');
    const state = String(opts.state || 'visible');
    const timeout = Number(opts.timeout || 5000);
    const check = function() {
      let el = null;
      try {
        el = document.querySelector(sel);
      } catch (e) {
        return { error: 'MALFORMED_INPUT' };
      }
      if (state === 'detached') {
        return { satisfied: !el };
      }
      if (state === 'attached') {
        return { satisfied: Boolean(el) };
      }
      if (!el) {
        return { satisfied: state === 'hidden' };
      }
      const style = window.getComputedStyle(el);
      const rect = el.getBoundingClientRect();
      const visible = style.display !== 'none' && style.visibility !== 'hidden' && (rect.width > 0 || rect.height > 0);
      if (state === 'hidden') return { satisfied: !visible };
      return { satisfied: visible };
    };
    const initial = check();
    if (initial.error) {
      reject(new Error(initial.error));
      return;
    }
    if (initial.satisfied) {
      resolve(true);
      return;
    }
    let done = false;
    let observer = null;
    let timer = null;
    const finish = function(ok, msg) {
      if (done) return;
      done = true;
      if (observer) observer.disconnect();
      if (timer) clearTimeout(timer);
      if (ok) resolve(true);
      else reject(new Error(msg));
    };
    observer = new MutationObserver(function() {
      const res = check();
      if (res.error) finish(false, res.error);
      else if (res.satisfied) finish(true);
    });
    observer.observe(document.documentElement || document, {
      childList: true,
      subtree: true,
      characterData: true,
      attributes: true
    });
    timer = setTimeout(function() {
      finish(false, 'TIMEOUT');
    }, timeout);
  });
}"#;

// Settled wait (Ringer OOPSLA'16 trigger-inference lineage, idea only):
// resolve only after a quiet window with no DOM mutations and no completed
// resource loads. Each mutation/resource resets the timer, so async SPA
// hydration extends the wait exactly as long as it is actually busy --
// no fixed sleep, no premature action. Stats make the wait auditable.
const JS_WAIT_SETTLED: &str = r#"function(opts) {
  return new Promise(function(resolve, reject) {
    const quietMs = Number(opts.quietMs || 150);
    const timeout = Number(opts.timeout || 5000);
    const started = Date.now();
    let mutations = 0;
    let resources = 0;
    let done = false;
    let quietTimer = null;
    let hardTimer = null;
    let mo = null;
    let po = null;
    const finish = function(ok, msg) {
      if (done) return;
      done = true;
      if (mo) mo.disconnect();
      if (po) { try { po.disconnect(); } catch (e) {} }
      if (quietTimer) clearTimeout(quietTimer);
      if (hardTimer) clearTimeout(hardTimer);
      if (ok) resolve({ mutations: mutations, resources: resources, quietMs: quietMs, waitedMs: Date.now() - started });
      else reject(new Error(msg));
    };
    const arm = function() {
      if (quietTimer) clearTimeout(quietTimer);
      quietTimer = setTimeout(function() { finish(true); }, quietMs);
    };
    mo = new MutationObserver(function(records) {
      mutations += records.length;
      arm();
    });
    mo.observe(document.documentElement || document, {
      childList: true, subtree: true, characterData: true, attributes: true
    });
    try {
      po = new PerformanceObserver(function(list) {
        resources += list.getEntries().length;
        arm();
      });
      po.observe({ entryTypes: ['resource'] });
    } catch (e) { po = null; }
    hardTimer = setTimeout(function() { finish(false, 'TIMEOUT'); }, timeout);
    arm();
  });
}"#;

fn parse_quiet_ms(obj: &Map<String, Value>, event: &str) -> Result<u64, EngineError> {
    match obj.get("quietMs") {
        None => Ok(if event == "networkidle" { 500 } else { 150 }),
        Some(v) => match v.as_u64() {
            Some(q) if (10..=5000).contains(&q) => Ok(q),
            _ => Err(EngineError::new(
                "MALFORMED_INPUT",
                "quietMs must be an integer between 10 and 5000",
            )),
        },
    }
}

const JS_READY_STATE: &str = r#"function() {
  return document ? String(document.readyState || '') : '';
}"#;

const JS_SANDBOX_TEXT: &str = r#"function() {
  return document && document.body ? String(document.body.innerText || document.body.textContent || '') : '';
}"#;

#[derive(Debug, Clone)]
struct EngineError {
    code: &'static str,
    message: String,
    details: Option<Value>,
}

impl EngineError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    fn with_details(code: &'static str, message: impl Into<String>, details: Value) -> Self {
        Self {
            code,
            message: message.into(),
            details: Some(details),
        }
    }

    #[allow(dead_code)]
    fn to_json(&self) -> Value {
        self.to_json_with_redactor(None)
    }

    fn to_json_with_redactor(&self, secrets: Option<&SecretRegistry>) -> Value {
        let message = match secrets {
            Some(s) if !s.is_empty() => s.redact(&self.message),
            _ => self.message.clone(),
        };
        let truncated = truncate_utf8(&message, 512).0;
        let contract = crate::errcontract::error_contract_for(self.code);
        let mut obj = Map::new();
        obj.insert("code".to_string(), Value::String(self.code.to_string()));
        obj.insert("message".to_string(), Value::String(truncated));
        // retryable = safe to resend after details.nextStep (see
        // errcontract); unknown codes fail closed to false.
        obj.insert(
            "retryable".to_string(),
            Value::Bool(contract.map(|c| c.retryable).unwrap_or(false)),
        );
        // Merge the typed nextStep unless the call site already set a
        // more specific one (e.g. ROOT_FORBIDDEN); never overwrite it,
        // never drop existing value-free details.
        let mut details = self.details.clone();
        if let Some(c) = contract {
            let step = json!({"kind": c.next_step_kind, "message": c.next_step_message});
            match details {
                Some(Value::Object(ref mut map)) => {
                    map.entry("nextStep".to_string()).or_insert(step);
                }
                None => details = Some(json!({"nextStep": step})),
                Some(_) => {} // non-object details: leave untouched
            }
        }
        if let Some(details) = details {
            obj.insert("details".to_string(), details);
        }
        Value::Object(obj)
    }
}

#[derive(Debug, Clone)]
enum TargetSpec {
    Ref(String),
    Selector(String),
    Text(String),
    Role { role: String, name: Option<String> },
}

/// REF-REDACT-02 (Dot 2026-12-19): a destination larger than this
/// is rejected fail-closed, never truncate-compared. The cap sits
/// far above legitimate URLs (presigned/OAuth URLs routinely run
/// to a few KiB) and far below anything that could pressure memory;
/// storage is digest-only regardless of length.
const MAX_DESTINATION_BYTES: usize = 64 * 1024;

/// Aggregate destination budget for one discovery reply
/// (REF-REDACT-02 acceptance, Dot 2026-12-19): the per-destination
/// cap alone would let 250 refs x 2 destinations x 64 KiB reach
/// ~32 MiB. Past this budget destinations downgrade to Oversized
/// and are rejected at act time, never truncated.
const MAX_DISCOVERY_DESTINATION_BYTES: usize = 256 * 1024;

/// Charge a destination against the discovery reply's aggregate
/// budget; downgrade to Oversized when it no longer fits.
fn apply_destination_budget(state: DestinationState, budget: &mut usize) -> DestinationState {
    match state {
        DestinationState::Present(d) if d.len_bytes <= *budget => {
            *budget -= d.len_bytes;
            DestinationState::Present(d)
        }
        DestinationState::Present(d) => DestinationState::Oversized {
            len_bytes: d.len_bytes,
        },
        other => other,
    }
}

/// Digest-only form of an effective destination. The raw URL text
/// is hashed at extraction and dropped: it is never stored in the
/// ref table and never echoed in REF_CHANGED details, where even a
/// sanitised URL can carry query values a denylist failed to
/// recognise as sensitive. Component digests let the error report
/// *what kind* of change happened (origin/path/query/fragment)
/// without revealing any value.
#[derive(Debug, Clone, PartialEq)]
struct DestinationDigest {
    full_sha256: String,
    len_bytes: usize,
    parsed: bool,
    origin_sha256: Option<String>,
    path_sha256: Option<String>,
    query_sha256: Option<String>,
    fragment_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
enum DestinationState {
    Absent,
    Present(DestinationDigest),
    Oversized { len_bytes: usize },
}

fn sha256_hex(raw: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, raw)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl DestinationState {
    fn from_str(raw: &str) -> Self {
        if raw.len() > MAX_DESTINATION_BYTES {
            return DestinationState::Oversized {
                len_bytes: raw.len(),
            };
        }
        let (parsed, origin, path, query, fragment) = match Url::parse(raw) {
            Ok(u) => (
                true,
                Some(sha256_hex(
                    format!(
                        "{}|{}|{}",
                        u.scheme(),
                        u.host_str().unwrap_or(""),
                        u.port().map(|p| p.to_string()).unwrap_or_default()
                    )
                    .as_bytes(),
                )),
                Some(sha256_hex(u.path().as_bytes())),
                u.query().map(|q| sha256_hex(q.as_bytes())),
                u.fragment().map(|f| sha256_hex(f.as_bytes())),
            ),
            Err(_) => (false, None, None, None, None),
        };
        DestinationState::Present(DestinationDigest {
            full_sha256: sha256_hex(raw.as_bytes()),
            len_bytes: raw.len(),
            parsed,
            origin_sha256: origin,
            path_sha256: path,
            query_sha256: query,
            fragment_sha256: fragment,
        })
    }

    /// Extraction JS returns a string, null, or an oversized marker
    /// object `{oversized: true, len: N}` so a pathological
    /// destination is never transferred or stored in full.
    fn from_value(v: Option<&Value>) -> Self {
        match v {
            Some(Value::String(s)) => DestinationState::from_str(s),
            Some(Value::Object(o)) if o.get("oversized").and_then(Value::as_bool) == Some(true) => {
                DestinationState::Oversized {
                    len_bytes: o
                        .get("len")
                        .and_then(Value::as_u64)
                        .map(|n| n as usize)
                        .unwrap_or(usize::MAX),
                }
            }
            _ => DestinationState::Absent,
        }
    }

    /// Exact full-length equality. Oversized never matches: its
    /// content was not verified, so the guard rejects instead of
    /// comparing a truncated prefix.
    fn matches(&self, other: &DestinationState) -> bool {
        match (self, other) {
            (DestinationState::Absent, DestinationState::Absent) => true,
            (DestinationState::Present(a), DestinationState::Present(b)) => {
                a.full_sha256 == b.full_sha256 && a.len_bytes == b.len_bytes
            }
            _ => false,
        }
    }

    fn is_oversized(&self) -> bool {
        matches!(self, DestinationState::Oversized { .. })
    }
}

/// Value-free classification of a destination change for
/// REF_CHANGED details: booleans only, null when a side could not
/// be parsed or was oversized.
fn destination_change(issued: &DestinationState, cur: &DestinationState) -> Value {
    let oversized = issued.is_oversized() || cur.is_oversized();
    let (origin, path, query, fragment) = match (issued, cur) {
        (DestinationState::Present(a), DestinationState::Present(b)) if a.parsed && b.parsed => {
            let cmp = |x: &Option<String>, y: &Option<String>| json!(x != y);
            (
                cmp(&a.origin_sha256, &b.origin_sha256),
                cmp(&a.path_sha256, &b.path_sha256),
                cmp(&a.query_sha256, &b.query_sha256),
                cmp(&a.fragment_sha256, &b.fragment_sha256),
            )
        }
        _ => (Value::Null, Value::Null, Value::Null, Value::Null),
    };
    json!({
        "origin_changed": origin,
        "path_changed": path,
        "query_changed": query,
        "fragment_changed": fragment,
        "oversized": oversized,
    })
}

/// REF_CHANGED details (REF-REDACT-02): changed field names, plus
/// value-free destination classification when a destination field
/// changed. No field values of any kind -- the agent re-discovers
/// to see current values through the normal observation path, so
/// the error is never a second disclosure channel.
#[cfg(test)]
fn ref_changed_details(ref_id: &str, issued: &IssuedFields, cur: &Value, cur_label: &str) -> Value {
    let changed = changed_fields(issued, cur, cur_label);
    ref_changed_details_for(ref_id, issued, cur, &changed)
}

fn ref_changed_details_for(
    ref_id: &str,
    issued: &IssuedFields,
    cur: &Value,
    changed: &[&str],
) -> Value {
    let mut details = json!({ "ref": ref_id, "changed": changed });
    let mut dc = Map::new();
    for f in changed {
        match *f {
            "href" => {
                dc.insert(
                    "href".to_string(),
                    destination_change(
                        &issued.href,
                        &DestinationState::from_value(cur.get("href")),
                    ),
                );
            }
            "formaction" => {
                dc.insert(
                    "formaction".to_string(),
                    destination_change(
                        &issued.formaction,
                        &DestinationState::from_value(cur.get("formaction")),
                    ),
                );
            }
            _ => {}
        }
    }
    if !dc.is_empty() {
        details["destination_change"] = Value::Object(dc);
    }
    details
}

/// Observed fields a ref was issued with (REF-REVALIDATE-01). A ref
/// identifies a DOM node, not an approved action: at act time the
/// engine re-reads these fields and fails closed with REF_CHANGED
/// when they no longer match what the agent saw at discover time.
/// `href`/`formaction` are internal only (never in the client row);
/// they hold digests of the *effective destination*
/// (browser-resolved -- REF-EFFECTIVE-DEST-01), so a <base>
/// retarget or a form-action swap is caught even when the raw
/// attribute the agent saw never changed. `formaction` is the
/// effective submission destination: the formaction attribute if
/// present, else the owning form's action for submit-capable
/// controls.
#[derive(Debug, Clone, PartialEq)]
struct IssuedFields {
    tag: Option<String>,
    type_: Option<String>,
    role: Option<String>,
    id: Option<String>,
    label: String,
    disabled: bool,
    href: DestinationState,
    formaction: DestinationState,
    /// Issued via semantic (browse) capture: role/label come from the
    /// semantic snapshot, not the DOM extraction JS_REVALIDATE uses,
    /// so those two are not compared for browse-issued refs.
    browse: bool,
}

/// Cap browse-discover applies to id/type (and role/name): full
/// value up to the cap, dropped entirely above it -- never cut
/// in-page before Rust redaction, or a mirrored secret splits
/// into a leaking fragment (T2 re-audit). JS `length` counts
/// UTF-16 units, so the mirror below counts UTF-16 too.
const MAX_BROWSE_FIELD_UTF16: usize = 8192;

/// Mirror the browse extractor's cap-and-drop for one field:
/// empty and over-cap values were issued as None, so the current
/// value must drop the same way instead of mismatching.
fn browse_field_value(v: Option<String>) -> Option<String> {
    v.filter(|s| !s.is_empty() && s.encode_utf16().count() <= MAX_BROWSE_FIELD_UTF16)
}

/// Field names whose current values differ from the issued ones.
/// `cur` is the JS_REVALIDATE result object; `cur_label` is its
/// `name` after the same sanitisation discover applies.
fn changed_fields(issued: &IssuedFields, cur: &Value, cur_label: &str) -> Vec<&'static str> {
    let opt = |k: &str| cur.get(k).and_then(Value::as_str).map(str::to_string);
    let flag = |k: &str| cur.get(k).and_then(Value::as_bool).unwrap_or(false);
    let mut changed = Vec::new();
    if opt("tag") != issued.tag {
        changed.push("tag");
    }
    // Browse capture returns type full up to the cap and drops it
    // above; mirror that before compare (never cut: a cut current
    // value against the full issued one false-positives, and the
    // old in-page cut leaked secret fragments).
    let cur_type = if issued.browse {
        browse_field_value(opt("type"))
    } else {
        opt("type")
    };
    if cur_type != issued.type_ {
        changed.push("type");
    }
    // Browse capture blanks id/label for sensitive inputs and blanks
    // the label for read-only/content-editable nodes; mirror that so
    // a blanked issuance does not false-positive at act time.
    let blanked = issued.browse && flag("sensitive");
    let cur_id = if blanked {
        None
    } else if issued.browse {
        // Same cap-and-drop mirror as type above.
        browse_field_value(opt("id"))
    } else {
        opt("id")
    };
    if cur_id != issued.id {
        changed.push("id");
    }
    if cur
        .get("disabled")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        != issued.disabled
    {
        changed.push("disabled");
    }
    if !issued
        .href
        .matches(&DestinationState::from_value(cur.get("href")))
    {
        changed.push("href");
    }
    if !issued
        .formaction
        .matches(&DestinationState::from_value(cur.get("formaction")))
    {
        changed.push("formaction");
    }
    if !issued.browse {
        if opt("role") != issued.role {
            changed.push("role");
        }
        if cur_label != issued.label {
            changed.push("label");
        }
    }
    changed
}

#[derive(Debug, Clone)]
struct RefEntry {
    object_id: String,
    epoch: u64,
    issued: Option<IssuedFields>,
}

struct ResolvedTarget {
    object_id: String,
    owned: bool,
}

struct OpSuccess {
    data: Value,
    dispatch_ms: f64,
    confirm_ms: f64,
}

/// FALSE-CLICK-01: post-dispatch delivery verdict. `clicked:true`
/// is only honest when a trusted click event reached the resolved
/// target element (delivery watch), or when the watch became
/// unreadable because the click navigated the document away after
/// a verified trusted mousedown on the target (reported with
/// deliveryVerified:false). Everything else is NotDelivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClickDelivery {
    Verified,
    UnverifiedNavigation,
    NotDelivered,
}

fn click_delivery_verdict(
    watch: Option<&Value>,
    down_verified: bool,
    navigated: bool,
) -> ClickDelivery {
    if let Some(w) = watch {
        if w.get("ok").and_then(Value::as_u64).unwrap_or(0) >= 1 {
            return ClickDelivery::Verified;
        }
        return ClickDelivery::NotDelivered;
    }
    if navigated && down_verified {
        ClickDelivery::UnverifiedNavigation
    } else {
        ClickDelivery::NotDelivered
    }
}

/// True when a CDP DOM.describeNode (pierce) node carries an
/// author closed shadow root. User-agent roots (input, video,
/// details internals) and open roots are not closed: open roots
/// are verified by the JS hit-check stack walk, UA roots are the
/// element's own native surface.
fn describe_node_has_closed_shadow(node: &Value) -> bool {
    node.get("shadowRoots")
        .and_then(Value::as_array)
        .map(|roots| {
            roots
                .iter()
                .any(|r| r.get("shadowRootType").and_then(Value::as_str) == Some("closed"))
        })
        .unwrap_or(false)
}

pub struct Engine {
    pub(crate) store: crate::artifact::Store,
    pub(crate) policy: Option<crate::protection::Policy>,
    pub(crate) precision: bool,
    pub(crate) eager: bool,
    pub(crate) headed: bool,
    pub(crate) profile: Option<String>,
    pub(crate) paused: Option<crate::workflow::Checkpoint>,
    pub(crate) fixture_api: Option<crate::worker::FixtureServer>,
    /// Permission bundle gate: when set, every op except ping/exit/reset
    /// must be authorized by this approved bundle (fail-closed).
    pub(crate) bundle_id: Option<String>,
    pub(crate) bundle_path: std::path::PathBuf,
    /// Agent47: exact-origin pin (`--bundle-origin scheme://host:port`,
    /// set by `nexus parallel` per task). When present, gate,
    /// landing and both egress guards additionally require this
    /// exact scheme-class/host/port — a bundle declaring several
    /// origins cannot leak one parallel task into another's port.
    pub(crate) bundle_origin_pin: Option<(String, String, u16)>,
    /// PAY-01: payment journal path (SQLite dispatch record).
    pub(crate) pay_journal_path: std::path::PathBuf,
    /// REPLAY-IDEMP-01: durable replay idempotency claims dir.
    pub(crate) replay_journal_dir: std::path::PathBuf,
    /// SECRET-01: host-bound secret vault directory.
    pub(crate) secrets_dir: std::path::PathBuf,
    /// T2/SECRET-02: registry of secret values to redact from every
    /// output. Seeded from the durable vault at construction and
    /// refreshed when the vault changes, so redaction survives a
    /// process restart; fill also registers before insert. Additive
    /// only — never cleared on reset, close, or vault removal (a
    /// page may still mirror an old value).
    secrets: SecretRegistry,
    /// Fingerprint of the vault state last loaded into `secrets`;
    /// None until the first successful load. A failed load leaves
    /// it untouched so the next op retries (and refuses meanwhile).
    secrets_vault_fingerprint: Option<Vec<(String, u64, Option<std::time::SystemTime>)>>,
    /// Document generation: bumps only when the main-frame
    /// document is replaced (navigate/reset/replacement), never
    /// on discover. Pay mandates bind to this revision: the
    /// approved offer must still be the same document at pay
    /// time. (epoch also bumps on discover, so it cannot serve
    /// as the mandate revision.)
    doc_gen: u64,
    /// FETCH-01: Fetch-domain document guard installed on Chrome.
    /// Bundle mode refuses to browse without it (fail-closed).
    fetch_guard_installed: bool,
    /// Stopped sends that an answer has already spoken of.
    sends_told: u64,
    /// Checked copies of the files that this session uploads.
    upload_stage: Option<tempfile::TempDir>,
    /// W4: consent hold mode to re-arm after a cold (re)launch.
    consent_hold_memory: crate::consent_hold::HoldMemory,
    /// Host of the current page, tracked from the live main-frame URL.
    /// Page ops authorize against it; no page means fail-closed.
    /// Updated on navigate, after click/press reconciliation, and
    /// refreshed from the live page inside the bundle gate.
    current_host: Option<String>,
    /// Sanitized URL of the current main-frame document.
    current_url: Option<String>,
    /// CDP loaderId of the current main-frame document. A changed
    /// loaderId proves document replacement (even same-URL reload);
    /// an unchanged loaderId proves same-document (pushState/hash).
    current_loader_id: Option<String>,
    snapshot: crate::ir::Snapshot,
    chrome: Option<Chrome>,
    closed: bool,
    epoch: u64,
    last_ref_num: u64,
    ref_map: HashMap<String, RefEntry>,
    has_ref_group: bool,
    isolated_context_id: Option<i64>,
    observer_ready: bool,
    helpers_ready: bool,
    form_ready: bool,
    cold_start_ms: Option<f64>,
    prelaunch_rx: Option<mpsc::Receiver<PrelaunchResult>>,
    prelaunch_state: PrelaunchState,
    prelaunch_error: Option<String>,
    sandbox_verified: bool,
    /// A page was too large for the light engine.
    chrome_only: bool,
    /// LATENCY-01: session per-op latency profile (wall/dispatch/confirm).
    /// REPLAY-GUARD-01 (agent09/agent42): claimed replay
    /// idempotency keys for this process. Interim in-memory
    /// registry: duplicate refusal is proven within one Engine
    /// lifetime; restart/cross-worker durability needs the
    /// journal/outbox-backed store (parked, see REPORT).
    replay_keys: crate::replay_guard::MemoryRegistry,
    latency: crate::latency::LatencyProfile,
    latency_cpu_start_ns: Option<i64>,
    /// LATENCY-02: launch -> ready -> first navigation marks.
    launch_marks: crate::latency::LaunchMarks,
}

/// Background launch outcome: the ready Chrome plus its measured
/// cold-start milliseconds, or the CDP launch error code.
type PrelaunchResult = Result<(Chrome, f64), String>;

/// Warm-start state for `--prelaunch`: Chrome launch + CDP init run on a
/// background thread from process start so the first browser operation
/// overlaps with client think time instead of paying the full cold cost.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PrelaunchState {
    Off,
    Pending,
    Ready,
    Failed,
}

impl PrelaunchState {
    fn as_str(self) -> &'static str {
        match self {
            PrelaunchState::Off => "off",
            PrelaunchState::Pending => "pending",
            PrelaunchState::Ready => "ready",
            PrelaunchState::Failed => "failed",
        }
    }
}

#[cfg(not(test))]
fn default_secrets_dir() -> std::path::PathBuf {
    crate::secret::secrets_dir()
}

/// Hermetic per-engine vault path in unit tests so Engine::new() never
/// depends on or is poisoned by the caller's real $HOME/.nexus/secrets
/// (or $NEXUS_HOME/secrets). Tests that exercise a populated or corrupt
/// vault override `engine.secrets_dir` explicitly.
#[cfg(test)]
fn default_secrets_dir() -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!("nexus-test-secrets-{}-{n}", std::process::id()))
}

impl Engine {
    /// Creates a lazy Engine instance; Chrome is launched on the first browser operation.
    /// Latency profiling is opt-in (LATENCY-03): it follows
    /// `NEXUS_LATENCY_PROFILE` (explicit on/1/true only).
    pub fn new() -> Self {
        Self::with_latency_enabled(crate::latency::enabled_from_env())
    }

    pub fn with_latency_enabled(latency_enabled: bool) -> Self {
        let mut engine = Self {
            chrome: None,
            closed: false,
            epoch: 0,
            store: Default::default(),
            policy: None,
            precision: false,
            eager: false,
            headed: false,
            profile: None,
            paused: None,
            fixture_api: None,
            bundle_id: None,
            bundle_path: crate::bundle::bundles_path(),
            bundle_origin_pin: None,
            pay_journal_path: crate::paybridge::journal_path(),
            replay_journal_dir: crate::paybridge::nexus_home().join("replay-idempotency"),
            secrets_dir: default_secrets_dir(),
            secrets: SecretRegistry::new(),
            secrets_vault_fingerprint: None,
            doc_gen: 0,
            fetch_guard_installed: false,
            sends_told: 0,
            upload_stage: None,
            consent_hold_memory: Default::default(),
            current_host: None,
            current_url: None,
            current_loader_id: None,
            snapshot: Default::default(),
            last_ref_num: 0,
            ref_map: HashMap::new(),
            has_ref_group: false,
            isolated_context_id: None,
            observer_ready: false,
            helpers_ready: false,
            form_ready: false,
            cold_start_ms: None,
            prelaunch_rx: None,
            prelaunch_state: PrelaunchState::Off,
            prelaunch_error: None,
            sandbox_verified: false,
            chrome_only: false,
            replay_keys: Default::default(),
            latency: crate::latency::LatencyProfile::with_enabled(latency_enabled),
            latency_cpu_start_ns: crate::latency::process_cpu_ns(),
            launch_marks: crate::latency::LaunchMarks {
                engine_start_ns: if latency_enabled {
                    crate::latency::monotonic_ns()
                } else {
                    None
                },
                ..Default::default()
            },
        };
        // SECRET-02: seed redaction from the durable vault so a
        // restarted process redacts provisioned values before any
        // fill. A corrupt vault does not panic construction; the
        // first content-bearing op retries and fails closed.
        let _ = engine.refresh_secret_registry();
        engine
    }

    /// REPLAY-GUARD-01: has this idempotency key already been
    /// claimed in this Engine lifetime?
    pub(crate) fn replay_key_claimed(&self, key: &str) -> bool {
        use crate::replay_guard::KeyRegistry;
        self.replay_keys.state(key).is_some()
    }

    /// Take the registry out so `execute_plan` can claim keys
    /// while its dispatch closure borrows `&mut Engine`.
    pub(crate) fn take_replay_registry(&mut self) -> crate::replay_guard::MemoryRegistry {
        std::mem::take(&mut self.replay_keys)
    }

    pub(crate) fn put_replay_registry(&mut self, r: crate::replay_guard::MemoryRegistry) {
        self.replay_keys = r;
    }

    /// SECRET-02: load provisioned vault values into the redaction
    /// registry when the vault changed since the last successful
    /// load. Additive only. Err (SECRET_STORE_CORRUPT) means the
    /// registry may be incomplete: callers must fail closed.
    fn refresh_secret_registry(&mut self) -> Result<(), EngineError> {
        let fingerprint = crate::secret::vault_fingerprint(&self.secrets_dir).map_err(|code| {
            EngineError::new(
                static_error_code(&code),
                "Secret vault unreadable; refusing to run without redaction",
            )
        })?;
        if self.secrets_vault_fingerprint.as_ref() == Some(&fingerprint) {
            return Ok(());
        }
        let values = crate::secret::values_for_redaction(&self.secrets_dir).map_err(|code| {
            EngineError::new(
                static_error_code(&code),
                "Secret vault unreadable; refusing to run without redaction",
            )
        })?;
        for value in &values {
            // Values under 4 chars are refused at fill and never
            // inserted by Nexus; registering them would corrupt
            // ordinary text, so they stay unregistered (same limit
            // as the in-process registry has always had).
            let _ = self.secrets.register(value);
        }
        self.secrets_vault_fingerprint = Some(fingerprint);
        Ok(())
    }

    /// Starts Chrome launch + CDP domain init in the background.
    /// No-op when a launch is already pending, Chrome is running, or
    /// the session is closed. The result is adopted by `ensure_ready`
    /// (or opportunistically by `poll_prelaunch` from ping).
    ///
    /// The process spawn happens on the calling thread: Chrome arms
    /// PR_SET_PDEATHSIG against the forking thread, so forking from
    /// the short-lived init thread would kill the browser the moment
    /// that thread exits. Only CDP session init (the slow part) runs
    /// on the background thread.
    fn launch_opts(&self) -> crate::cdp::LaunchOpts {
        let (egress_guard, egress_bundle_id) = match &self.bundle_id {
            Some(id) => (
                Some(bundle_host_guard(
                    self.bundle_path.clone(),
                    Some(id.clone()),
                    self.bundle_origin_pin.clone(),
                )),
                Some(id.clone()),
            ),
            None => (None, None),
        };
        crate::cdp::LaunchOpts {
            eager: self.eager,
            headed: self.headed,
            profile: self.profile.clone(),
            egress_guard,
            egress_bundle_id,
            chrome_only: self.chrome_only,
        }
    }

    pub(crate) fn start_prelaunch(&mut self) {
        if self.closed || self.chrome.is_some() || self.prelaunch_rx.is_some() {
            return;
        }
        let opts = self.launch_opts();
        let start = Instant::now();
        if self.latency.enabled() && self.launch_marks.chrome_launch_start_ns.is_none() {
            self.launch_marks.chrome_launch_start_ns = crate::latency::monotonic_ns();
        }
        let mut chrome = match Chrome::spawn(&opts) {
            Ok(chrome) => chrome,
            Err(code) => {
                self.prelaunch_state = PrelaunchState::Failed;
                self.prelaunch_error = Some(code);
                return;
            }
        };
        let (tx, rx) = mpsc::channel::<PrelaunchResult>();
        std::thread::spawn(move || {
            let init = chrome
                .finish_init()
                .and_then(|_| chrome.call("Page.enable", json!({}), 10_000))
                .and_then(|_| {
                    chrome.call(
                        "Page.setLifecycleEventsEnabled",
                        json!({ "enabled": true }),
                        10_000,
                    )
                })
                .and_then(|_| chrome.call("Runtime.enable", json!({}), 10_000))
                .and_then(|_| chrome.call("DOM.enable", json!({}), 10_000))
                .and_then(|_| chrome.call("Network.enable", json!({}), 10_000));
            let result = match init {
                Ok(_) => Ok((chrome, elapsed_ms(start))),
                Err(code) => {
                    chrome.close();
                    Err(code)
                }
            };
            let _ = tx.send(result);
        });
        self.prelaunch_rx = Some(rx);
        self.prelaunch_state = PrelaunchState::Pending;
        self.prelaunch_error = None;
    }

    /// COLD-03: target discovery ka saboot launch marks mein —
    /// event mode mein getTargetsCalls 0 hi poll-hatne ka saboot hai.
    fn record_target_stats(&mut self, chrome: &Chrome) {
        if !self.latency.enabled() {
            return;
        }
        self.launch_marks.target_discovery = chrome.target_stats.mode;
        self.launch_marks.target_wait_ms = chrome.target_stats.target_wait_ms;
        self.launch_marks.get_targets_calls = Some(chrome.target_stats.get_targets_calls);
        // COLD-04 named phases; residual gate latency.rs mein hai.
        // Dhyaan: prelaunch/sandbox path par ready mark adoption /
        // extra enables ke baad hai, woh samay residual mein aata
        // hai — phase sum use chhupata nahi.
        self.launch_marks.font_seed_ms = chrome.target_stats.font_seed_ms;
        self.launch_marks.attach_ms = chrome.target_stats.attach_ms;
        self.launch_marks.enables_ms = chrome.target_stats.enables_ms;
        self.launch_marks.harvest_ms = chrome.target_stats.harvest_ms;
    }

    fn adopt_prelaunch_result(&mut self, result: Result<(Chrome, f64), String>) {
        match result {
            Ok((chrome, cold_ms)) => {
                self.record_target_stats(&chrome);
                if self.latency.enabled() && self.launch_marks.chrome_ready_ns.is_none() {
                    // Adoption ka samay hai; asal ready background
                    // thread mein pehle ho sakta hai, isliye
                    // launchToReadyMs upar ki bound hai, exact nahi.
                    self.launch_marks.chrome_ready_ns = crate::latency::monotonic_ns();
                }
                self.cold_start_ms = Some(cold_ms);
                self.chrome = Some(chrome);
                self.prelaunch_state = PrelaunchState::Ready;
            }
            Err(code) => {
                self.prelaunch_state = PrelaunchState::Failed;
                self.prelaunch_error = Some(code);
            }
        }
    }

    /// Non-blocking adoption attempt for status reporting (ping). A
    /// disconnected channel means the launch thread died before
    /// reporting; that is a launch failure, never a silent retry.
    fn poll_prelaunch(&mut self) {
        let Some(rx) = &self.prelaunch_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(result) => {
                self.prelaunch_rx = None;
                self.adopt_prelaunch_result(result);
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.prelaunch_rx = None;
                self.adopt_prelaunch_result(Err("PRELAUNCH_LOST".to_string()));
            }
        }
    }

    /// Waits up to `timeout_ms` for a pending prelaunch. Returns
    /// `Ok(true)` when Chrome is ready, `Ok(false)` when no prelaunch
    /// is in play (caller falls through to inline launch), and `Err`
    /// when the op deadline expired (handle retained for the next op)
    /// or the prelaunch failed (surfaced once; the next op retries
    /// inline, preserving the existing retry semantics).
    fn await_prelaunch(&mut self, timeout_ms: u64) -> Result<bool, EngineError> {
        if self.chrome.is_some() {
            return Ok(true);
        }
        if let Some(rx) = self.prelaunch_rx.take() {
            match rx.recv_timeout(Duration::from_millis(timeout_ms.max(1))) {
                Ok(result) => self.adopt_prelaunch_result(result),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    self.prelaunch_rx = Some(rx);
                    return Err(map_cdp_error(
                        "CDP_TIMEOUT",
                        "TIMEOUT",
                        "Prelaunch still running",
                    ));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.adopt_prelaunch_result(Err("PRELAUNCH_LOST".to_string()));
                }
            }
        }
        if self.chrome.is_some() {
            return Ok(true);
        }
        if let Some(code) = self.prelaunch_error.take() {
            return Err(map_cdp_error(
                &code,
                "BROWSER_LAUNCH_FAILED",
                "Failed to initialize Chrome",
            ));
        }
        Ok(false)
    }

    /// Executes a single Nexus command JSON object and returns the protocol envelope.
    pub fn execute(&mut self, cmd: &Value) -> Value {
        let total_start = Instant::now();
        let cmd_id = extract_cmd_id(cmd);
        let mut op_name: Option<String> = None;

        // SECRET-02: refresh redaction from the vault before any
        // op can emit page content (covers restart, mid-process
        // provisioning, and a changed secrets_dir). A corrupt
        // vault fails closed for every op except ping/exit, which
        // emit no page content and stay available to diagnose and
        // close the session.
        let raw_op = cmd
            .get("op")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();
        if let Err(err) = self.refresh_secret_registry() {
            if !matches!(raw_op.as_str(), "ping" | "exit" | "quit") {
                let total_ms = elapsed_ms(total_start);
                let op_name = if raw_op.is_empty() {
                    None
                } else {
                    Some(raw_op)
                };
                return self.finalize_reply(cmd_id, op_name, Err(err), total_ms);
            }
        }

        let is_navigate = cmd.get("op").and_then(Value::as_str) == Some("navigate");
        if is_navigate
            && self.latency.enabled()
            && self.launch_marks.first_navigate_start_ns.is_none()
        {
            self.launch_marks.first_navigate_start_ns = crate::latency::monotonic_ns();
        }
        let outcome = self.execute_inner(cmd, &mut op_name, total_start);
        if is_navigate
            && self.latency.enabled()
            && self.launch_marks.first_navigate_end_ns.is_none()
        {
            self.launch_marks.first_navigate_end_ns = crate::latency::monotonic_ns();
        }
        let total_ms = elapsed_ms(total_start);
        // LATENCY-01: har op profile mein jaata hai; latency op khud
        // apne summary mein nahi aata (record summary ke baad hota hai,
        // isliye pehla latency call pichle ops hi dikhata hai).
        if let Some(op) = op_name.as_deref() {
            let (dispatch, confirm, ok) = match &outcome {
                Ok(success) => (Some(success.dispatch_ms), Some(success.confirm_ms), true),
                Err(_) => (None, None, false),
            };
            self.latency.record(op, total_ms, dispatch, confirm, ok);
        }

        match outcome {
            Ok(success) => self.finalize_reply(cmd_id, op_name, Ok(success), total_ms),
            Err(err) => self.finalize_reply(cmd_id, op_name, Err(err), total_ms),
        }
    }

    fn finalize_reply(
        &self,
        cmd_id: Value,
        op_name: Option<String>,
        outcome: Result<OpSuccess, EngineError>,
        total_ms: f64,
    ) -> Value {
        let mut resp = match outcome {
            Ok(success) => {
                let mut out = Map::new();
                out.insert("id".to_string(), cmd_id);
                out.insert(
                    "op".to_string(),
                    op_name.map(Value::String).unwrap_or(Value::Null),
                );
                out.insert("ok".to_string(), Value::Bool(true));
                if let Some(policy) = &self.policy {
                    out.insert("policy".into(), policy.report());
                }
                out.insert("result".to_string(), success.data);
                out.insert("modelCalls".to_string(), json!(0));
                out.insert(
                    "timing".to_string(),
                    json!({
                        "totalMs": total_ms,
                        "dispatchMs": success.dispatch_ms,
                        "confirmMs": success.confirm_ms,
                    }),
                );
                Value::Object(out)
            }
            Err(err) => {
                let mut out = Map::new();
                out.insert("id".to_string(), cmd_id);
                out.insert(
                    "op".to_string(),
                    op_name.map(Value::String).unwrap_or(Value::Null),
                );
                out.insert("ok".to_string(), Value::Bool(false));
                out.insert(
                    "error".to_string(),
                    err.to_json_with_redactor(Some(&self.secrets)),
                );
                out.insert("modelCalls".to_string(), json!(0));
                out.insert(
                    "timing".to_string(),
                    json!({
                        "totalMs": total_ms,
                        "dispatchMs": Value::Null,
                        "confirmMs": Value::Null,
                    }),
                );
                Value::Object(out)
            }
        };
        if !self.secrets.is_empty() {
            if let Some(obj) = resp.as_object_mut() {
                if let Some(res) = obj.get_mut("result") {
                    self.secrets.redact_value(res);
                }
                if let Some(err) = obj.get_mut("error") {
                    self.secrets.redact_value(err);
                }
            }
        }
        resp
    }

    /// Initializes Chrome on a fresh Engine, verifies native Chrome sandboxing via
    /// `verify_probe_sandbox`, enables required CDP domains, resets to `about:blank`
    /// with events cleared, and retains the verified browser for future actions.
    /// Closes the browser and session on any failure.
    pub fn sandbox(&mut self) -> Result<Value, String> {
        if self.closed {
            return Err("SESSION_CLOSED".to_string());
        }
        if self.chrome.is_some() || self.prelaunch_rx.is_some() {
            self.close();
            return Err("INTERNAL_ERROR".to_string());
        }

        let start = Instant::now();
        if self.latency.enabled() && self.launch_marks.chrome_launch_start_ns.is_none() {
            self.launch_marks.chrome_launch_start_ns = crate::latency::monotonic_ns();
        }
        let mut chrome = match Chrome::launch(&self.launch_opts()) {
            Ok(c) => c,
            Err(e) => {
                self.close();
                return Err(e);
            }
        };

        let res = (|| -> Result<Value, String> {
            let diag = self.verify_probe_sandbox(&mut chrome)?;
            chrome.call("DOM.enable", json!({}), 5000)?;
            chrome.call("Network.enable", json!({}), 5000)?;
            chrome.clear_events();
            chrome.call("Page.navigate", json!({ "url": "about:blank" }), 5000)?;
            chrome.wait_event("Page.domContentEventFired", 5000)?;
            chrome.clear_events();
            Ok(diag)
        })();

        match res {
            Ok(diag) => {
                self.record_target_stats(&chrome);
                if self.latency.enabled() && self.launch_marks.chrome_ready_ns.is_none() {
                    self.launch_marks.chrome_ready_ns = crate::latency::monotonic_ns();
                }
                self.cold_start_ms = Some(elapsed_ms(start));
                self.chrome = Some(chrome);
                self.sandbox_verified = true;
                Ok(diag)
            }
            Err(e) => {
                chrome.close();
                self.close();
                Err(e)
            }
        }
    }

    fn verify_probe_sandbox(&self, probe: &mut Chrome) -> Result<Value, String> {
        if probe.is_light() {
            return light_sandbox_evidence(probe);
        }
        probe.call("Page.enable", json!({}), 5000)?;
        probe.call("Runtime.enable", json!({}), 5000)?;
        probe.clear_events();

        probe.call("Page.navigate", json!({ "url": "chrome://sandbox" }), 5000)?;
        let _ = probe.wait_event("Page.loadEventFired", 5000);

        let frame_tree = probe.call("Page.getFrameTree", json!({}), 5000)?;
        let frame_id = frame_tree
            .get("frameTree")
            .and_then(|ft| ft.get("frame"))
            .and_then(|f| f.get("id"))
            .and_then(Value::as_str)
            .ok_or_else(|| "INTERNAL_ERROR".to_string())?
            .to_string();

        let world = probe.call(
            "Page.createIsolatedWorld",
            json!({
                "frameId": frame_id,
                "worldName": "nexus-sandbox-probe"
            }),
            5000,
        )?;
        let ctx_id = world
            .get("executionContextId")
            .and_then(Value::as_i64)
            .ok_or_else(|| "INTERNAL_ERROR".to_string())?;

        let eval = probe.call(
            "Runtime.callFunctionOn",
            json!({
                "executionContextId": ctx_id,
                "functionDeclaration": JS_SANDBOX_TEXT,
                "arguments": [],
                "returnByValue": true
            }),
            5000,
        )?;
        let page_text = eval
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        let chrome_sandbox_ok = page_text.contains("adequately sandboxed")
            && !page_text.contains("not adequately sandboxed");

        // Same-instance binding: renderer evidence must belong to
        // the browser process this probe spawned (SANDBOX-SAME-01).
        let proc_info = probe.browser_call("SystemInfo.getProcessInfo", json!({}), 5000)?;
        let browser_pid = probe
            .browser_pid()
            .ok_or_else(|| "SANDBOX_BROWSER_MISMATCH".to_string())?;
        let evidence =
            verify_same_instance_sandbox(&proc_info, browser_pid, &proc_status_of, &|pid| {
                proc_status_of(pid).and_then(|t| parse_proc_ppid(&t))
            })?;
        let renderer_count = evidence["rendererCount"].as_u64().unwrap_or(0);
        let verified_renderers = evidence["verifiedRenderers"].as_u64().unwrap_or(0);
        let proc_ok = evidence["ok"] == json!(true);
        let overall_ok = chrome_sandbox_ok && proc_ok;
        if !overall_ok {
            return Err("SANDBOX_FAILED".to_string());
        }

        Ok(json!({
            "ok": overall_ok,
            "sandboxed": overall_ok,
            "chromeSandboxOk": chrome_sandbox_ok,
            "procVerified": proc_ok,
            "sameInstance": true,
            "browserPid": evidence["browserPid"].clone(),
            "rendererCount": renderer_count,
            "verifiedRenderers": verified_renderers,
            "noNewPrivs": evidence["noNewPrivs"].clone(),
            "seccomp": evidence["seccomp"].clone(),
            "seccompFilters": evidence["seccompFilters"].clone(),
        }))
    }

    fn execute_inner(
        &mut self,
        raw_cmd: &Value,
        op_name: &mut Option<String>,
        _total_start: Instant,
    ) -> Result<OpSuccess, EngineError> {
        let obj = raw_cmd
            .as_object()
            .ok_or_else(|| EngineError::new("MALFORMED_INPUT", "Command must be a JSON object"))?;

        #[cfg(test)]
        let validation = timeline::span("validate");
        let raw_op = obj
            .get("op")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();

        let canonical_op = canonical_op(&raw_op);

        if canonical_op.is_empty() || !is_supported_op(canonical_op) {
            return Err(EngineError::new(
                "UNSUPPORTED_OP",
                format!("Unsupported operation \"{}\"", raw_op),
            ));
        }

        *op_name = Some(canonical_op.to_string());
        let timeout_ms = normalize_timeout_ms(obj.get("timeoutMs"))?;

        if self.closed && canonical_op != "exit" {
            return Err(EngineError::new(
                "SESSION_CLOSED",
                "Executor session is closed",
            ));
        }

        // Permission bundle gate runs before any browser work: an op
        // outside the approved bundle never launches Chrome, never
        // touches the page, and never asks again — it rejects.
        // pay_status is a journal read: it must work after a
        // restart with no page loaded, so it skips the host gate
        // and enforces bundle + journal audience itself.
        if self.bundle_id.is_some()
            && !matches!(
                canonical_op,
                "ping" | "exit" | "reset" | "replay" | "pay_status" | "latency"
            )
        {
            self.bundle_gate(canonical_op, obj, timeout_ms)?;
        }

        let route = op_route(canonical_op);
        if obj.get("path").is_some_and(|p| p != route) {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "Operation path mismatch",
            ));
        }
        #[cfg(test)]
        drop(validation);
        if route == "browser" || matches!(canonical_op, "reset" | "exit") {
            self.paused = None;
        }
        let protected = self.policy.is_some() && route == "browser";
        let guarded;
        let obj = if protected {
            self.policy
                .as_mut()
                .unwrap()
                .begin(canonical_op, obj)
                .map_err(|code| EngineError::new(code, "Account policy stopped action"))?;
            if canonical_op != "navigate" && !self.safe_page(timeout_ms) {
                self.policy.as_mut().unwrap().finish(false, true);
                return Err(EngineError::new(
                    "HANDOFF_REQUIRED",
                    "Check page and authorization",
                ));
            }
            guarded = if canonical_op == "fill" {
                let mut args = obj.clone();
                args.insert("browse".into(), json!(true));
                Some(args)
            } else {
                None
            };
            guarded.as_ref().unwrap_or(obj)
        } else {
            obj
        };
        // FETCH-01: snapshot main-frame document blocks so a
        // navigation op whose document (or redirect hop) was
        // stopped by the Fetch guard reports BUNDLE_NOT_ALLOWED,
        // never success on the old page or a generic nav failure.
        // Snapshot after the gate: a delayed foreign navigation
        // blocked during the gate refresh belongs to the previous
        // page, not to this op.
        let sends_before = match canonical_op {
            "click" | "press" | "select" | "upload" | "drag" => Some(self.sends_blocked()),
            _ => None,
        };
        let fetch_blocked_before = if matches!(
            canonical_op,
            "navigate" | "click" | "press" | "select" | "upload" | "drag"
        ) {
            Some(self.fetch_blocked_main())
        } else {
            None
        };
        let outcome = (|| match canonical_op {
            "ping" => {
                self.poll_prelaunch();
                // BROWSER-CLIENT-01: ping sach bole. chromiumSandbox
                // pehle literal true tha bina naape; ab sirf asal
                // sandbox probe pass hone par true. Baaki fields
                // saste checks se predicted/blocked/unknown batate
                // hain, ready sirf zinda browser par.
                let (inputs, assess) = crate::cdp::current_launch_assessment();
                let warm = self.chrome.is_some() && !self.closed;
                let launchable = if warm { "ready" } else { assess.launchable };
                let healthy = warm || assess.healthy;
                Ok(OpSuccess {
                    data: json!({
                        "pong": true,
                        "backend": "cdp-native",
                        "mode": "launch-sandboxed-pipe",
                        "chromiumSandbox": self.sandbox_verified,
                        "sandboxVerified": self.sandbox_verified,
                        "chromeFound": crate::cdp::chrome_found(),
                        "chromePath": inputs.chrome_path,
                        "engine": self.engine_name(),
                        "lightEngineRefused": self.chrome.as_ref().and_then(Chrome::light_refused),
                        "chromeExecutable": inputs.chrome_executable,
                        "runningAsRoot": inputs.uid == 0 || inputs.euid == 0,
                        "sandboxUsable": assess.sandbox_usable,
                        "launchable": launchable,
                        "healthy": healthy,
                        "blockers": assess.blockers,
                        "nextStep": assess.next_step,
                        "prelaunchError": self.prelaunch_error,
                        "coldStartMs": self.cold_start_ms,
                        "warm": warm,
                        "prelaunch": self.prelaunch_state.as_str(),
                        "epoch": self.epoch,
                        "bundle": self.bundle_status(),
                        "modelCalls": 0,
                    }),
                    dispatch_ms: 0.0,
                    confirm_ms: 0.0,
                })
            }
            "exit" => {
                let d_start = Instant::now();
                self.close();
                Ok(OpSuccess {
                    data: json!({ "exited": true }),
                    dispatch_ms: elapsed_ms(d_start),
                    confirm_ms: 0.0,
                })
            }
            "observe" => self.observe(obj, timeout_ms),
            "api" => {
                if obj.get("contract").and_then(Value::as_str) != Some("fixture.health")
                    || obj
                        .keys()
                        .any(|k| !matches!(k.as_str(), "id" | "op" | "path" | "contract"))
                {
                    return Err(EngineError::new("MALFORMED_INPUT", "Invalid API contract"));
                }
                let grant = self
                    .fixture_api
                    .as_ref()
                    .ok_or_else(|| EngineError::new("ACCESS_DENIED", "API grant required"))?;
                let start = Instant::now();
                if !grant.health().unwrap_or(false) {
                    return Err(EngineError::new("API_ERROR", "Health check failed"));
                }
                Ok(OpSuccess {
                    data: json!({"healthy":true}),
                    dispatch_ms: elapsed_ms(start),
                    confirm_ms: 0.0,
                })
            }
            "latency" => {
                let start = Instant::now();
                let mut summary = self.latency.summary_json();
                if let Some(obj) = summary.as_object_mut() {
                    // Seedha naapa process CPU (session shuru se), wall
                    // se andaza nahi. Chrome CPU ismein nahi hai.
                    let cpu_ms = match (self.latency_cpu_start_ns, crate::latency::process_cpu_ns())
                    {
                        (Some(a), Some(b)) if b >= a => {
                            json!(((b - a) as f64 / 1_000_000.0 * 1000.0).round() / 1000.0)
                        }
                        _ => Value::Null,
                    };
                    obj.insert("nexusCpuMs".to_string(), cpu_ms);
                    // CPU run-level hai; per-op CPU delta abhi nahi
                    // naapa jaata, isliye scope output mein saaf hai.
                    obj.insert("cpuScope".to_string(), json!("process_run_level"));
                    obj.insert("launchMarks".to_string(), self.launch_marks.json());
                    obj.insert(
                        "monotonicNs".to_string(),
                        crate::latency::monotonic_ns()
                            .map(|v| json!(v))
                            .unwrap_or(Value::Null),
                    );
                }
                Ok(OpSuccess {
                    data: summary,
                    dispatch_ms: elapsed_ms(start),
                    confirm_ms: 0.0,
                })
            }
            "reset" => self.op_reset_isolated(timeout_ms),
            "deadline_compile" | "deadline_run" => {
                let start = Instant::now();
                crate::deadline::op(canonical_op, obj, timeout_ms)
                    .map(|data| OpSuccess {
                        data,
                        dispatch_ms: elapsed_ms(start),
                        confirm_ms: 0.0,
                    })
                    .map_err(|e| EngineError::new(e.code, e.message))
            }
            "deadline_arm" | "deadline_status" | "deadline_cancel" => {
                let start = Instant::now();
                crate::deadline_sched::op(canonical_op, obj)
                    .map(|data| OpSuccess {
                        data,
                        dispatch_ms: elapsed_ms(start),
                        confirm_ms: 0.0,
                    })
                    .map_err(|e| EngineError::new(e.code, e.message))
            }
            "navigate" => self.navigate_and_weigh(obj, timeout_ms),
            "discover" => self.op_discover(obj, timeout_ms),
            "click" => self.op_click(obj, timeout_ms),
            "fill" => self.op_fill(obj, timeout_ms),
            "press" => self.op_press(obj, timeout_ms),
            "select" => self.op_select(obj, timeout_ms),
            "upload" => self.op_upload(obj, timeout_ms),
            "drag" => self.op_drag(obj, timeout_ms),
            "scroll" => self.op_scroll(obj, timeout_ms),
            "extract" => self.op_extract(obj, timeout_ms),
            "wait" => self.op_wait(obj, timeout_ms),
            "assert" => self.op_assert(obj, timeout_ms),
            "replay" => self.op_replay(obj),
            "spend" => self.op_spend(obj),
            "pay_preview" => self.op_pay_preview(obj, timeout_ms),
            "pay" => {
                let result = self.op_pay(obj, timeout_ms);
                if let Some(chrome) = self.chrome.as_mut() {
                    chrome.set_paying(false);
                }
                result
            }
            "pay_status" => self.op_pay_status(obj),
            "pay_reconcile" => self.op_pay_reconcile(obj, timeout_ms),
            // BET1-CONSENT-01: wire-bound consent (consent.rs).
            // BET1-CONSENT-02: browser consent hold (consent_hold.rs).
            "consent_hold" | "consent_held" | "consent_release" | "consent_deny"
            | "consent_run" => {
                let start = Instant::now();
                self.ensure_ready(timeout_ms)?;
                let chrome = self.chrome.as_mut().ok_or_else(|| {
                    EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running")
                })?;
                let res = crate::consent_hold::handle_op(chrome, canonical_op, obj, timeout_ms);
                if let Ok(data) = &res {
                    self.consent_hold_memory.observe(canonical_op, data);
                }
                res.map(|data| OpSuccess {
                    data,
                    dispatch_ms: elapsed_ms(start),
                    confirm_ms: 0.0,
                })
                .map_err(|(code, msg)| EngineError::new(code, msg))
            }
            "consent_preview" | "consent_approve" | "consent_send" | "consent_arm" => {
                let start = Instant::now();
                crate::consent::handle_op(canonical_op, obj, timeout_ms)
                    .map(|data| OpSuccess {
                        data,
                        dispatch_ms: elapsed_ms(start),
                        confirm_ms: 0.0,
                    })
                    .map_err(|(code, msg)| EngineError::new(code, msg))
            }
            _ => Err(EngineError::new("UNSUPPORTED_OP", "Unsupported operation")),
        })();
        let outcome = match (fetch_blocked_before, outcome) {
            (Some(before), Ok(success)) if self.fetch_blocked_main() > before => {
                let _ = success;
                Err(EngineError::new(
                    "BUNDLE_NOT_ALLOWED",
                    "Navigation document blocked outside the approved permission bundle",
                ))
            }
            (Some(before), Err(err))
                if err.code == "NAVIGATION_FAILED" && self.fetch_blocked_main() > before =>
            {
                Err(EngineError::new(
                    "BUNDLE_NOT_ALLOWED",
                    "Navigation document blocked outside the approved permission bundle",
                ))
            }
            (_, outcome) => outcome,
        };
        if sends_before.is_some_and(|before| self.sends_blocked() == before) && outcome.is_ok() {
            self.let_page_send();
        }
        // Whatever the page answered, it tried to change something that no
        // person approved. The request never left the browser.
        let outcome = match sends_before {
            Some(before) if self.sends_blocked() > before => Err(EngineError::new(
                "SEND_NOT_APPROVED",
                "The page tried to send something that the permission does not name; it was stopped",
            )),
            // One that an earlier action caused, but later than its answer.
            _ => outcome.map(|mut ok| {
                let late = self.sends_blocked().saturating_sub(self.sends_told);
                if let (true, Some(o)) = (late > 0, ok.data.as_object_mut()) {
                    o.insert("sendsStoppedSinceLastAnswer".into(), json!(late));
                }
                ok
            }),
        };
        self.sends_told = self.sends_blocked();
        if protected {
            let blocked = outcome
                .as_ref()
                .is_err_and(|e| e.code == "HANDOFF_REQUIRED")
                || outcome
                    .as_ref()
                    .is_ok_and(|v| v.data["status"].as_u64().is_some_and(|n| n >= 400))
                || !self.safe_page(timeout_ms);
            self.policy
                .as_mut()
                .unwrap()
                .finish(outcome.is_ok(), blocked);
            if blocked {
                return Err(EngineError::new(
                    "HANDOFF_REQUIRED",
                    "Review challenge, destination or response",
                ));
            }
        }
        outcome
    }

    /// Gives the page two turns of its own loop after an action. A request it
    /// makes in them is seen before the action is called a success. One that
    /// comes later is stopped too, and the next answer names it.
    fn let_page_send(&mut self) {
        if let Some(chrome) = self.chrome.as_mut() {
            let _ = chrome.call(
                "Runtime.evaluate",
                json!({"expression": "new Promise(r => setTimeout(() => setTimeout(r, 0), 0))",
                       "awaitPromise": true, "returnByValue": true}),
                500,
            );
        }
    }

    fn sends_blocked(&self) -> u64 {
        self.chrome.as_ref().map_or(0, |c| c.fetch_blocked().sends)
    }

    fn load_gate_bundle(&self) -> Result<crate::bundle::Bundle, EngineError> {
        let id = self.bundle_id.as_deref().unwrap_or_default();
        let load = || {
            let bundles = crate::bundle::load_bundles(&self.bundle_path).map_err(|code| {
                EngineError::new(static_error_code(&code), "Bundle store unreadable")
            })?;
            bundles
                .into_iter()
                .find(|b| b.id == id)
                .ok_or_else(|| EngineError::new("BUNDLE_NOT_FOUND", "Bundle id not found"))
        };
        let bundle = load()?;
        // The person may have signed since the last look.
        if bundle.approved_unix.is_none()
            && crate::human_approval::bundle_request::take_signed(&self.bundle_path, id).is_ok()
        {
            return load();
        }
        Ok(bundle)
    }

    fn bundle_status(&self) -> Value {
        match &self.bundle_id {
            None => Value::Null,
            Some(id) => match self.load_gate_bundle() {
                Ok(b) => {
                    let blocked = self
                        .chrome
                        .as_ref()
                        .map(|c| c.fetch_blocked())
                        .unwrap_or_default();
                    let proxy_egress = self
                        .chrome
                        .as_ref()
                        .and_then(|c| c.proxy_egress_stats())
                        .unwrap_or_default();
                    json!({
                        "id": id,
                        "approvals": b.approvals,
                        "spentMinor": b.spent_minor,
                        "remainingMinor": b.remaining_minor(),
                        "observedCount": b.observed_count,
                        "observedBytes": b.observed_bytes,
                        "fetchBlocked": {
                            "main": blocked.main,
                            "sub": blocked.sub,
                            "popup": blocked.popup,
                            "egress": blocked.egress,
                            "sends": blocked.sends,
                            "lastHost": blocked.last_host,
                        },
                        "proxyEgress": {
                            "allowed": proxy_egress.allowed,
                            "blocked": proxy_egress.blocked,
                            "lastBlockedHost": proxy_egress.last_blocked_host,
                        },
                    })
                }
                Err(e) => json!({"id": id, "error": e.code}),
            },
        }
    }

    /// Fail-closed bundle authorization for one op. Host source:
    /// navigate uses the target URL host; page ops use the live
    /// main-frame host, refreshed from Chrome when it is running
    /// (tracked host only before first launch; none yet = reject).
    /// Ops that are not bundle-grantable actions reject as
    /// BUNDLE_ACTION_NOT_ALLOWED.
    fn bundle_gate(
        &mut self,
        op: &str,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<(), EngineError> {
        // PAY-01: the pay family authorizes as the single
        // grantable "pay" action; a bundle either grants
        // payments on a host or it does not.
        let op = match op {
            "pay_preview" | "pay" | "pay_reconcile" => "pay",
            // BET1-CONSENT-02: the consent family is one grantable action.
            o if o.starts_with("consent_") => "consent",
            other => other,
        };
        if !crate::bundle::KNOWN_ACTIONS.contains(&op) {
            return Err(EngineError::new(
                "BUNDLE_ACTION_NOT_ALLOWED",
                "Op is not grantable under a permission bundle",
            ));
        }
        if op != "navigate" && self.chrome.is_some() {
            self.refresh_live_host(timeout_ms)?;
        }
        // Agent47: authorize the exact origin (scheme/host/port),
        // never host alone — agent23's alt-port/downgrade hole was
        // a host-only gate. No parseable origin = fail closed.
        let origin = if op == "navigate" {
            obj.get("url")
                .and_then(Value::as_str)
                .and_then(origin_from_url)
        } else {
            self.current_url.as_deref().and_then(origin_from_url)
        };
        let Some((scheme, host, port)) = origin else {
            return Err(EngineError::new(
                "BUNDLE_NOT_ALLOWED",
                "No authorized page origin for this op",
            ));
        };
        if !pin_allows(self.bundle_origin_pin.as_ref(), &scheme, &host, port) {
            return Err(EngineError::new(
                "BUNDLE_NOT_ALLOWED",
                "Page origin is outside the pinned task origin",
            ));
        }
        let bundle = self.load_gate_bundle()?;
        bundle
            .authorize_origin(op, &scheme, &host, port, crate::bundle::now_unix())
            .map(|_| ())
            .map_err(|code| {
                EngineError::new(
                    static_error_code(&code),
                    "Action outside the approved permission bundle",
                )
            })
    }

    /// Second authorization at the dispatch boundary. The gate at
    /// op start refreshes the live host, but a navigation can commit
    /// while the op resolves its target; re-checking right before
    /// dispatch/read narrows that window to the final CDP turn.
    /// No-op outside bundle mode. Callers compare epoch around this
    /// call: a bump means the document changed under a resolved
    /// target, which must fail as STALE_REF, never dispatch.
    fn reauthorize_before_dispatch(
        &mut self,
        op: &str,
        timeout_ms: u64,
    ) -> Result<(), EngineError> {
        if self.bundle_id.is_none() {
            return Ok(());
        }
        let obj = Map::new();
        self.bundle_gate(op, &obj, timeout_ms)
    }

    /// Post-navigation landing check. A click, press, or navigate
    /// (including server redirects) can land on a host the bundle
    /// never declared; the op must then report failure instead of
    /// success on a foreign page, and every later op stays blocked
    /// by the gate against the new tracked host. No-op outside
    /// bundle mode. The navigation itself already committed — this
    /// is fail-closed reporting plus containment, not prevention.
    /// Fail-closed landing check after a navigation (navigate,
    /// click, press): the landed host must be declared territory of
    /// the bundle (any chunk's sites). Per-action authorization
    /// still happens at the gate for the next op, so chunk-split
    /// flows (click on A, extract on B) keep working while an
    /// undeclared landing fails the op immediately instead of
    /// reporting success on a foreign page.
    fn authorize_landing(&mut self) -> Result<(), EngineError> {
        if self.bundle_id.is_none() {
            return Ok(());
        }
        let Some((scheme, host, port)) = self.current_url.as_deref().and_then(origin_from_url)
        else {
            return Err(EngineError::new(
                "BUNDLE_NOT_ALLOWED",
                "Landed page has no authorized origin",
            ));
        };
        if !pin_allows(self.bundle_origin_pin.as_ref(), &scheme, &host, port) {
            return Err(EngineError::new(
                "BUNDLE_NOT_ALLOWED",
                "Navigation landed outside the pinned task origin",
            ));
        }
        let bundle = self.load_gate_bundle()?;
        bundle
            .origin_declared(&scheme, &host, port, crate::bundle::now_unix())
            .map_err(|code| {
                EngineError::new(
                    static_error_code(&code),
                    "Navigation landed outside the approved permission bundle",
                )
            })
    }

    /// Spend from the budget envelope against the current page host.
    /// Check-and-debit is atomic under the bundle flock; the gate has
    /// already authorized the action, spend re-checks everything.
    fn op_spend(&mut self, obj: &Map<String, Value>) -> Result<OpSuccess, EngineError> {
        let start = Instant::now();
        if self.bundle_id.is_none() {
            return Err(EngineError::new(
                "BUNDLE_NOT_ALLOWED",
                "spend requires a permission bundle (--bundle <id>)",
            ));
        }
        let amount = obj
            .get("amountMinor")
            .and_then(Value::as_u64)
            .ok_or_else(|| EngineError::new("MALFORMED_INPUT", "spend requires amountMinor"))?;
        let currency = obj
            .get("currency")
            .and_then(Value::as_str)
            .ok_or_else(|| EngineError::new("MALFORMED_INPUT", "spend requires currency"))?
            .to_string();
        let spend_id = obj
            .get("spendId")
            .and_then(Value::as_str)
            .ok_or_else(|| EngineError::new("MALFORMED_INPUT", "spend requires spendId"))?
            .to_string();
        let (spend_scheme, host, spend_port) = self
            .current_url
            .as_deref()
            .and_then(origin_from_url)
            .map(|(scheme, host, port)| (Some(scheme), host, Some(port)))
            .or_else(|| self.current_host.clone().map(|host| (None, host, None)))
            .ok_or_else(|| {
                EngineError::new("BUNDLE_NOT_ALLOWED", "No authorized page host for spend")
            })?;
        let id = self.bundle_id.clone().unwrap_or_default();
        let now = crate::bundle::now_unix();
        let remaining = crate::bundle::with_locked_bundles(&self.bundle_path, |bundles| {
            let idx = bundles
                .iter()
                .position(|b| b.id == id)
                .ok_or_else(|| "BUNDLE_NOT_FOUND".to_string())?;
            let remaining = bundles[idx].spend_as(crate::bundle::SpendRequest {
                action: "spend",
                spend_id: &spend_id,
                host: &host,
                scheme: spend_scheme.as_deref(),
                port: spend_port,
                amount_minor: amount,
                currency: &currency,
                now,
            })?;
            let snapshot = bundles[idx].clone();
            Ok((remaining, Some(snapshot)))
        })
        .map_err(|code| {
            EngineError::new(
                static_error_code(&code),
                "Spend rejected by budget envelope",
            )
        })?;
        Ok(OpSuccess {
            data: json!({
                "spentMinor": amount,
                "remainingMinor": remaining,
                "currency": currency,
            }),
            dispatch_ms: elapsed_ms(start),
            confirm_ms: 0.0,
        })
    }

    // -----------------------------------------------------------------
    // PAY-01 payment bridge ops. See paybridge.rs for the design.
    // -----------------------------------------------------------------

    fn pay_req_str(
        obj: &Map<String, Value>,
        key: &str,
        max_len: usize,
    ) -> Result<String, EngineError> {
        let v = obj
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= max_len)
            .ok_or_else(|| {
                EngineError::new(
                    "MALFORMED_INPUT",
                    format!("pay requires a non-empty \"{key}\" (max {max_len} bytes)"),
                )
            })?;
        Ok(v.to_string())
    }

    fn pay_require_bundle(&self) -> Result<String, EngineError> {
        self.bundle_id.clone().ok_or_else(|| {
            EngineError::new(
                "BUNDLE_NOT_ALLOWED",
                "pay requires a permission bundle (--bundle <id>)",
            )
        })
    }

    /// Read amount + target label from the live page and build
    /// the canonical action. Used identically by preview and
    /// pay, so what the human approved is rebuilt from live
    /// values at dispatch time.
    fn pay_read_action(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<crate::paybridge::PayAction, EngineError> {
        let amount_selector = Self::pay_req_str(obj, "amountSelector", 512)?;
        let target_selector = Self::pay_req_str(obj, "targetSelector", 512)?;
        let confirm_selector = Self::pay_req_str(obj, "confirmSelector", 512)?;
        let confirm_text_raw = Self::pay_req_str(obj, "confirmText", 256)?;
        let currency = Self::pay_req_str(obj, "currency", 3)?;
        if currency.len() != 3 || !currency.chars().all(|c| c.is_ascii_uppercase()) {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "pay currency must be a 3-letter uppercase code",
            ));
        }
        let host = self.current_host.clone().ok_or_else(|| {
            EngineError::new("BUNDLE_NOT_ALLOWED", "No authorized page host for pay")
        })?;
        let res = self.call_in_world(
            JS_PAY_READ,
            vec![json!(amount_selector), json!(target_selector)],
            true,
            false,
            None,
            timeout_ms,
        )?;
        let val = res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null);
        if val.get("amountFound").and_then(Value::as_bool) != Some(true) {
            return Err(EngineError::new(
                "PAY_AMOUNT_UNREADABLE",
                "Amount element not found on the live page",
            ));
        }
        if val.get("targetFound").and_then(Value::as_bool) != Some(true) {
            return Err(EngineError::new(
                "PAY_TARGET_UNREADABLE",
                "Pay target element not found on the live page",
            ));
        }
        let amount_text = crate::paybridge::normalize_text(
            val.get("amountText").and_then(Value::as_str).unwrap_or(""),
        );
        let target_label = crate::paybridge::normalize_text(
            val.get("targetLabel").and_then(Value::as_str).unwrap_or(""),
        );
        if target_label.is_empty() {
            return Err(EngineError::new(
                "PAY_TARGET_UNREADABLE",
                "Pay target has no readable label",
            ));
        }
        let amount_minor =
            crate::paybridge::parse_amount_minor(&amount_text, &currency).map_err(|code| {
                EngineError::new(
                    static_error_code(code),
                    "Page amount could not be read as an exact price",
                )
            })?;
        // The confirmation marker must not already match before
        // payment: a pre-existing marker (previous order's
        // banner) would confirm this payment whether or not its
        // charge lands. The marker has to distinguish THIS
        // payment's outcome.
        let confirm_text = crate::paybridge::normalize_text(&confirm_text_raw);
        let marker_present = self
            .call_in_world(
                JS_PAY_CONFIRM,
                vec![json!(confirm_selector), json!(confirm_text)],
                true,
                false,
                None,
                timeout_ms,
            )
            .ok()
            .and_then(|v| v.get("result")?.get("value")?.as_bool())
            .unwrap_or(false);
        if marker_present {
            return Err(EngineError::new(
                "PAY_MARKER_PREEXISTING",
                "Confirmation marker already matches before payment; choose a marker that distinguishes this payment",
            ));
        }
        Ok(crate::paybridge::PayAction {
            host,
            amount_minor,
            amount_text,
            currency,
            amount_selector,
            target_selector,
            target_label,
            confirm_selector,
            confirm_text,
        })
    }

    fn op_pay_preview(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let start = Instant::now();
        let bundle_id = self.pay_require_bundle()?;
        self.ensure_ready(timeout_ms)?;
        self.reauthorize_before_dispatch("pay", timeout_ms)?;
        let action = self.pay_read_action(obj, timeout_ms)?;
        let hash = action.hash();
        let approval = self.pay_approval(&action, &bundle_id)?;
        Ok(OpSuccess {
            data: json!({
                "approval": approval,
                "preview": {
                    "action": action.to_value(),
                    "actionHash": hash,
                    "revision": self.doc_gen,
                    "bundleId": bundle_id,
                    "approvalText": action.approval_text(self.doc_gen, &hash),
                }
            }),
            dispatch_ms: elapsed_ms(start),
            confirm_ms: 0.0,
        })
    }

    /// The person's signature on exactly this payment, or the command with
    /// which they can give it. The engine has nothing to sign with.
    fn pay_approval(
        &self,
        action: &crate::paybridge::PayAction,
        bundle_id: &str,
    ) -> Result<Value, EngineError> {
        use crate::human_approval::payment_request::{pay, Asked, What};
        let journal = self.pay_open_journal()?;
        let unclear = journal.is_unclear(action).map_err(|code| {
            EngineError::new(static_error_code(code), "Payment journal read failed")
        })?;
        if unclear {
            return Err(EngineError::new(
                "PAY_UNKNOWN",
                "A payment of this amount to this site is still unclear; reconcile it first",
            ));
        }
        let what = What::Pay {
            action: action.clone(),
            revision: self.doc_gen,
            bundle: bundle_id.to_string(),
            ttl_secs: PAY_APPROVAL_SECS,
        };
        let used = |id: &str| !matches!(journal.get(id), Ok(None));
        let now = crate::bundle::now_unix();
        Ok(match pay(&self.pay_journal_path, what, now, used) {
            Ok(Asked::Approved(signed)) => json!({"approved": true, "mandate": signed.to_value()}),
            Ok(Asked::Waiting(command)) => json!({"approved": false, "humanCommand": command}),
            Err(why) => json!({"approved": false, "humanCommand": null, "why": why}),
        })
    }

    fn pay_parse_mandate(
        obj: &Map<String, Value>,
    ) -> Result<crate::paybridge::SignedPayment, EngineError> {
        let m = obj
            .get("mandate")
            .and_then(Value::as_object)
            .ok_or_else(|| EngineError::new("MALFORMED_INPUT", "pay requires a mandate object"))?;
        let get_str = |k: &str| -> Result<String, EngineError> {
            m.get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 256)
                .map(str::to_string)
                .ok_or_else(|| {
                    EngineError::new("MALFORMED_INPUT", format!("mandate requires \"{k}\""))
                })
        };
        let get_u64 = |k: &str| -> Result<u64, EngineError> {
            m.get(k).and_then(Value::as_u64).ok_or_else(|| {
                EngineError::new("MALFORMED_INPUT", format!("mandate requires \"{k}\""))
            })
        };
        Ok(crate::paybridge::SignedPayment {
            mandate: crate::mandate::ActionMandate {
                id: get_str("id")?,
                action_hash: get_str("actionHash")?,
                revision: get_u64("revision")?,
                expires_unix: get_u64("expiresUnix")?,
                audience: get_str("audience")?,
            },
            key_id: get_str("keyId")?,
            signature: get_str("signature")?,
        })
    }

    fn pay_open_journal(&self) -> Result<crate::paybridge::PayJournal, EngineError> {
        crate::paybridge::PayJournal::open(&self.pay_journal_path).map_err(|code| {
            EngineError::new(static_error_code(code), "Payment journal unavailable")
        })
    }

    /// Pre-dispatch failure: the DISPATCHED marker is absent,
    /// so the click provably never happened and the debit
    /// returns to the envelope. If the release itself fails,
    /// the entry goes UNKNOWN (debit held) — never silently
    /// dropped.
    fn pay_release_pre_dispatch(
        &mut self,
        journal: &crate::paybridge::PayJournal,
        mandate_id: &str,
        spend_id: &str,
        reason: &str,
    ) {
        let id = self.bundle_id.clone().unwrap_or_default();
        let released = crate::bundle::with_locked_bundles(&self.bundle_path, |bundles| {
            let idx = bundles
                .iter()
                .position(|b| b.id == id)
                .ok_or_else(|| "BUNDLE_NOT_FOUND".to_string())?;
            let remaining = bundles[idx].release_spend(spend_id)?;
            let snapshot = bundles[idx].clone();
            Ok((remaining, Some(snapshot)))
        });
        match released {
            Ok(_) => {
                let _ =
                    journal.mark_released(mandate_id, &format!("pre-dispatch failure: {reason}"));
            }
            Err(code) => {
                let _ = journal.mark_unknown(
                    mandate_id,
                    &format!("pre-dispatch failure ({reason}) but debit release failed: {code}"),
                );
            }
        }
    }

    fn pay_receipt_data(
        &self,
        entry: &crate::paybridge::JournalEntry,
        effect_id: &str,
        replayed: bool,
    ) -> Value {
        let remaining = self
            .load_gate_bundle()
            .map(|b| b.remaining_minor())
            .unwrap_or(0);
        json!({
            "paid": true,
            "replayed": replayed,
            "receipt": {
                "mandateId": entry.mandate_id,
                "effectId": effect_id,
            },
            "amountMinor": entry.amount_minor,
            "currency": entry.currency,
            "host": entry.host,
            "remainingMinor": remaining,
        })
    }

    fn op_pay(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let start = Instant::now();
        let bundle_id = self.pay_require_bundle()?;
        let signed = Self::pay_parse_mandate(obj)?;
        // Signature + caller first, then the journal: a mandate
        // the journal already knows must report its recorded
        // outcome (receipt / UNKNOWN / consumed) even after a
        // restart, when the live page and document revision no
        // longer match the crashed session. Reporting
        // REVISION_MISMATCH for an UNKNOWN payment would invite
        // a fresh approval and a double charge.
        crate::human_approval::payment_request::verify(&self.pay_journal_path, &signed).map_err(
            |code| {
                EngineError::new(
                    static_error_code(code),
                    "This is not a person's approval of this payment",
                )
            },
        )?;
        if signed.mandate.audience != bundle_id {
            return Err(EngineError::new(
                "CALLER_MISMATCH",
                "Payment mandate belongs to a different bundle",
            ));
        }
        let journal = self.pay_open_journal()?;
        let mandate_id = signed.mandate.id.clone();
        let spend_id = format!("pay:{mandate_id}");
        let now = crate::bundle::now_unix();
        if let Some(entry) = journal.get(&mandate_id).map_err(|code| {
            EngineError::new(static_error_code(code), "Payment journal read failed")
        })? {
            if entry.audience != bundle_id {
                return Err(EngineError::new(
                    "CALLER_MISMATCH",
                    "Payment mandate belongs to a different bundle",
                ));
            }
            match entry.state {
                crate::paybridge::JournalState::Confirmed => {
                    let effect_id = entry
                        .receipt_effect_id
                        .clone()
                        .unwrap_or_else(|| format!("pay-{mandate_id}"));
                    return Ok(OpSuccess {
                        data: self.pay_receipt_data(&entry, &effect_id, true),
                        dispatch_ms: elapsed_ms(start),
                        confirm_ms: 0.0,
                    });
                }
                crate::paybridge::JournalState::Dispatched
                | crate::paybridge::JournalState::Unknown => {
                    return Err(EngineError::new(
                        "PAY_UNKNOWN",
                        "Payment outcome unknown; reconcile before any retry",
                    ));
                }
                crate::paybridge::JournalState::Reserved => {
                    // Crashed before debit: nothing moved. Only
                    // recover stale entries: a fresh RESERVED may
                    // belong to a concurrent in-flight attempt in
                    // another process, and rejecting it here
                    // would corrupt that attempt.
                    if entry.updated_unix + PAY_RECOVERY_STALE_SECS <= now {
                        let _ = journal.mark_rejected(&mandate_id, "recovery: crash before debit");
                    }
                    return Err(EngineError::new(
                        "PAY_MANDATE_CONSUMED",
                        "Mandate consumed by a crashed attempt; a new preview and approval are required",
                    ));
                }
                crate::paybridge::JournalState::Debited => {
                    // Crashed after debit, before DISPATCHED:
                    // the click provably never happened, so the
                    // debit returns to the envelope — but only
                    // once stale, for the same concurrency
                    // reason. A fresh DEBITED is reported
                    // consumed without mutation; the operator
                    // release path remains available.
                    if entry.updated_unix + PAY_RECOVERY_STALE_SECS <= now {
                        self.pay_release_pre_dispatch(
                            &journal,
                            &mandate_id,
                            &spend_id,
                            "recovery: crash before dispatch",
                        );
                    }
                    return Err(EngineError::new(
                        "PAY_MANDATE_CONSUMED",
                        "Mandate consumed by a crashed attempt; a new preview and approval are required",
                    ));
                }
                crate::paybridge::JournalState::Rejected
                | crate::paybridge::JournalState::Released => {
                    return Err(EngineError::new(
                        "PAY_MANDATE_CONSUMED",
                        "Mandate already consumed; a new preview and approval are required",
                    ));
                }
            }
        }

        // Fresh mandate: rebuild the action from live page
        // values; drift from the approved offer fails
        // verification before any journal or budget side effect.
        self.ensure_ready(timeout_ms)?;
        self.reauthorize_before_dispatch("pay", timeout_ms)?;
        let action = self.pay_read_action(obj, timeout_ms)?;
        crate::paybridge::decide_payment(&signed.mandate, &bundle_id, &action, self.doc_gen, now)
            .map_err(|e| {
            EngineError::new(
                static_error_code(e.code()),
                "Payment mandate verification failed",
            )
        })?;

        match journal
            .reserve(&signed.mandate, &action, &bundle_id, now)
            .map_err(|code| {
                EngineError::new(static_error_code(code), "Payment journal reserve failed")
            })? {
            crate::paybridge::ReserveOutcome::AlreadyConfirmed { effect_id } => {
                let entry =
                    journal.get(&mandate_id).ok().flatten().ok_or_else(|| {
                        EngineError::new("PAY_NOT_FOUND", "Journal entry missing")
                    })?;
                return Ok(OpSuccess {
                    data: self.pay_receipt_data(&entry, &effect_id, true),
                    dispatch_ms: elapsed_ms(start),
                    confirm_ms: 0.0,
                });
            }
            crate::paybridge::ReserveOutcome::AlreadyUnknown => {
                return Err(EngineError::new(
                    "PAY_UNKNOWN",
                    "Payment outcome unknown; reconcile before any retry",
                ));
            }
            crate::paybridge::ReserveOutcome::AlreadyConsumed { .. } => {
                return Err(EngineError::new(
                    "PAY_MANDATE_CONSUMED",
                    "Mandate already consumed; a new preview and approval are required",
                ));
            }
            crate::paybridge::ReserveOutcome::Reserved => {}
        }

        // Agent47: pay debit authorizes against the exact page
        // origin when the page is on the mandate host; otherwise
        // host-only, which never matches an origin-pinned site.
        let (pay_scheme, pay_port) = match self.current_url.as_deref().and_then(origin_from_url) {
            Some((scheme, host, port)) if host == action.host => (Some(scheme), Some(port)),
            _ => (None, None),
        };
        // Debit-first: the envelope cap is a hard constraint, so
        // money is reserved before the effect.
        let debit = crate::bundle::with_locked_bundles(&self.bundle_path, |bundles| {
            let idx = bundles
                .iter()
                .position(|b| b.id == bundle_id)
                .ok_or_else(|| "BUNDLE_NOT_FOUND".to_string())?;
            let remaining = bundles[idx].spend_as(crate::bundle::SpendRequest {
                action: "pay",
                spend_id: &spend_id,
                host: &action.host,
                scheme: pay_scheme.as_deref(),
                port: pay_port,
                amount_minor: action.amount_minor,
                currency: &action.currency,
                now,
            })?;
            let snapshot = bundles[idx].clone();
            Ok((remaining, Some(snapshot)))
        });
        if let Err(code) = debit {
            let _ = journal.mark_rejected(&mandate_id, &code);
            return Err(EngineError::new(
                static_error_code(&code),
                "Payment rejected by budget envelope",
            ));
        }
        journal.mark_debited(&mandate_id).map_err(|code| {
            EngineError::new(static_error_code(code), "Payment journal update failed")
        })?;

        // Dispatch: resolve + reauthorize + epoch/doc guard.
        // Every failure before the mouse press releases the debit.
        let target = TargetSpec::Selector(action.target_selector.clone());
        let epoch_before = self.epoch;
        let doc_gen_before = self.doc_gen;
        let resolved = match self.resolve_target(&target, timeout_ms) {
            Ok(r) => r,
            Err(e) => {
                self.pay_release_pre_dispatch(&journal, &mandate_id, &spend_id, e.code);
                return Err(e);
            }
        };
        let reauth = self.reauthorize_before_dispatch("pay", timeout_ms);
        if reauth.is_err() || self.epoch != epoch_before || self.doc_gen != doc_gen_before {
            if resolved.owned {
                self.release_object(&resolved.object_id);
            }
            let code = reauth.as_ref().err().map(|e| e.code).unwrap_or("STALE_REF");
            self.pay_release_pre_dispatch(&journal, &mandate_id, &spend_id, code);
            reauth?;
            return Err(EngineError::new(
                "STALE_REF",
                "Document changed before payment dispatch",
            ));
        }
        let prep = match self.call_on_object(
            &resolved.object_id,
            JS_PREPARE_CLICK,
            vec![],
            true,
            timeout_ms,
        ) {
            Ok(p) => p,
            Err(e) => {
                if resolved.owned {
                    self.release_object(&resolved.object_id);
                }
                self.pay_release_pre_dispatch(&journal, &mandate_id, &spend_id, e.code);
                return Err(e);
            }
        };
        let prep_val = prep.get("result").and_then(|r| r.get("value")).cloned();
        let prep_ok = prep_val
            .as_ref()
            .and_then(|v| v.get("ok"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !prep_ok {
            if resolved.owned {
                self.release_object(&resolved.object_id);
            }
            self.pay_release_pre_dispatch(&journal, &mandate_id, &spend_id, "TARGET_NOT_FOUND");
            return Err(EngineError::new(
                "TARGET_NOT_FOUND",
                "Pay target cannot be clicked",
            ));
        }
        let prep_val = prep_val.unwrap_or(Value::Null);
        let x = prep_val.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let y = prep_val.get("y").and_then(Value::as_f64).unwrap_or(0.0);
        let nav_likely = prep_val
            .get("navLikely")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        // FALSE-CLICK-01: verified dispatch, same as op_click.
        // mouseMoved + pre-press hit-check + closed-shadow gate run
        // BEFORE the journal point of no return: a blocked pay
        // target releases the debit instead of stranding it as
        // UNKNOWN. Only the press is the point of no return.
        let fetch_blocked_before = self.fetch_blocked_main();
        if let Some(ref mut chrome) = self.chrome {
            chrome.clear_events();
        }
        let d_start = Instant::now();
        let policy_mode = self.policy.is_some();
        let blocked_code = if policy_mode {
            "HANDOFF_REQUIRED"
        } else {
            "CLICK_BLOCKED"
        };
        let pre_press = (|| -> Result<(), EngineError> {
            self.dispatch_mouse("mouseMoved", x, y, timeout_ms)?;
            let hit_ok = self.click_hit_ok(&resolved.object_id, x, y, timeout_ms)
                && (!policy_mode || self.safe_page(timeout_ms));
            if !hit_ok {
                return Err(EngineError::new(
                    blocked_code,
                    "Pay target is covered, invisible, disabled, or changed before press; click not dispatched",
                ));
            }
            if self.click_closed_shadow_blocked(&resolved.object_id, timeout_ms) {
                return Err(EngineError::new(
                    blocked_code,
                    "Pay target hit element hosts a closed shadow root; inner click recipient cannot be verified",
                ));
            }
            Ok(())
        })();
        if let Err(e) = pre_press {
            let _ = self.read_click_watch(&resolved.object_id, timeout_ms);
            if resolved.owned {
                self.release_object(&resolved.object_id);
            }
            self.pay_release_pre_dispatch(&journal, &mandate_id, &spend_id, e.code);
            return Err(e);
        }

        // Point of no return: journal DISPATCHED (fsync) before
        // the mouse press. A crash after this line reads as
        // UNKNOWN, never as safe-to-retry.
        journal.mark_dispatched(&mandate_id).map_err(|code| {
            EngineError::new(static_error_code(code), "Payment journal update failed")
        })?;
        // From here to the end of this op the page may send. Anything it tried
        // before was answered during the calls above, under the closed rule.
        if let Some(chrome) = self.chrome.as_mut() {
            chrome.set_paying(true);
        }
        let mut dispatch_err: Option<EngineError> = None;
        if let Err(e) = self.dispatch_mouse("mousePressed", x, y, timeout_ms) {
            dispatch_err = Some(e);
        }
        let mut down_verified = false;
        if dispatch_err.is_none() {
            let recheck = self
                .call_on_object(
                    &resolved.object_id,
                    JS_CLICK_RECHECK,
                    vec![json!(x), json!(y), json!(self.weak_hits())],
                    true,
                    timeout_ms,
                )
                .ok()
                .and_then(|res| res.get("result")?.get("value").cloned());
            down_verified = recheck
                .as_ref()
                .and_then(|v| v.get("down"))
                .and_then(Value::as_u64)
                .unwrap_or(0)
                >= 1;
            if let Err(e) = self.dispatch_mouse("mouseReleased", x, y, timeout_ms) {
                dispatch_err = Some(e);
            }
        }
        let watch = self.read_click_watch(&resolved.object_id, timeout_ms);
        let dispatch_ms = elapsed_ms(d_start);
        if let Some(e) = dispatch_err {
            let _ = journal.mark_unknown(&mandate_id, &format!("dispatch interrupted: {}", e.code));
            return Err(EngineError::new(
                "PAY_UNKNOWN",
                "Payment dispatch interrupted; outcome unknown, reconcile before retry",
            ));
        }
        // A readable watch with no trusted click on the pay target
        // means the click did not reach it — but a mousedown may
        // still have acted, so the outcome stays UNKNOWN, never
        // success and never safe-to-retry. An unreadable watch
        // (navigation) proceeds to the confirmation marker poll,
        // which remains the payment truth gate.
        if watch.is_some()
            && click_delivery_verdict(watch.as_ref(), down_verified, false)
                == ClickDelivery::NotDelivered
        {
            let _ = journal.mark_unknown(&mandate_id, "click not delivered to pay target");
            return Err(EngineError::new(
                "PAY_UNKNOWN",
                "Payment click did not reach the pay target; outcome unknown, reconcile before retry",
            ));
        }

        // Observe the post-click document, then poll the
        // approved confirmation marker.
        let c_start = Instant::now();
        let still_connected = self
            .call_on_object(
                &resolved.object_id,
                JS_IS_CONNECTED,
                vec![],
                true,
                timeout_ms,
            )
            .ok()
            .and_then(|v| v.get("result")?.get("value")?.as_bool())
            .unwrap_or(false);
        if resolved.owned {
            self.release_object(&resolved.object_id);
        }
        let reconcile = self.reconcile_after_action(
            timeout_ms,
            nav_likely,
            !still_connected,
            fetch_blocked_before,
        );
        match reconcile {
            Ok((_, navigated)) => {
                if navigated {
                    if let Err(e) = self.authorize_landing() {
                        let _ = journal.mark_unknown(
                            &mandate_id,
                            &format!("landing outside bundle: {}", e.code),
                        );
                        return Err(EngineError::new(
                            "PAY_UNKNOWN",
                            "Payment landed outside the bundle; outcome unknown",
                        ));
                    }
                }
            }
            Err(e) => {
                let _ = journal.mark_unknown(
                    &mandate_id,
                    &format!("post-dispatch reconcile failed: {}", e.code),
                );
                return Err(EngineError::new(
                    "PAY_UNKNOWN",
                    "Payment dispatched but page state unreadable; outcome unknown",
                ));
            }
        }
        if self.fetch_blocked_main() > fetch_blocked_before {
            let _ = journal.mark_unknown(&mandate_id, "payment navigation blocked by Fetch guard");
            return Err(EngineError::new(
                "PAY_UNKNOWN",
                "Payment navigation blocked; outcome unknown",
            ));
        }
        let deadline = Instant::now() + std::time::Duration::from_millis(timeout_ms);
        loop {
            let confirmed = self
                .call_in_world(
                    JS_PAY_CONFIRM,
                    vec![json!(action.confirm_selector), json!(action.confirm_text)],
                    true,
                    false,
                    None,
                    timeout_ms.min(2000),
                )
                .ok()
                .and_then(|v| v.get("result")?.get("value")?.as_bool())
                .unwrap_or(false);
            if confirmed {
                let effect_id = journal.mark_confirmed(&mandate_id).map_err(|code| {
                    EngineError::new(static_error_code(code), "Payment journal update failed")
                })?;
                let entry =
                    journal.get(&mandate_id).ok().flatten().ok_or_else(|| {
                        EngineError::new("PAY_NOT_FOUND", "Journal entry missing")
                    })?;
                return Ok(OpSuccess {
                    data: self.pay_receipt_data(&entry, &effect_id, false),
                    dispatch_ms,
                    confirm_ms: elapsed_ms(c_start),
                });
            }
            if Instant::now() >= deadline {
                let _ = journal.mark_unknown(&mandate_id, "confirmation marker not observed");
                return Err(EngineError::new(
                    "PAY_UNKNOWN",
                    "Payment dispatched but confirmation not observed; reconcile before retry",
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }

    fn op_pay_status(&mut self, obj: &Map<String, Value>) -> Result<OpSuccess, EngineError> {
        let start = Instant::now();
        let bundle_id = self.pay_require_bundle()?;
        let mandate_id = Self::pay_req_str(obj, "mandateId", 256)?;
        let journal = self.pay_open_journal()?;
        let entry = journal
            .get(&mandate_id)
            .map_err(|code| {
                EngineError::new(static_error_code(code), "Payment journal read failed")
            })?
            .ok_or_else(|| EngineError::new("PAY_NOT_FOUND", "No such payment mandate"))?;
        if entry.audience != bundle_id {
            return Err(EngineError::new(
                "CALLER_MISMATCH",
                "Payment mandate belongs to a different bundle",
            ));
        }
        Ok(OpSuccess {
            data: json!({
                "mandateId": entry.mandate_id,
                "state": entry.state.effective().as_str(),
                "amountMinor": entry.amount_minor,
                "currency": entry.currency,
                "host": entry.host,
                "receipt": entry.receipt_effect_id.as_ref().map(|e| json!({
                    "mandateId": entry.mandate_id,
                    "effectId": e,
                })),
                "detail": entry.detail,
            }),
            dispatch_ms: elapsed_ms(start),
            confirm_ms: 0.0,
        })
    }

    fn op_pay_reconcile(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let start = Instant::now();
        let bundle_id = self.pay_require_bundle()?;
        let mandate_id = Self::pay_req_str(obj, "mandateId", 256)?;
        let journal = self.pay_open_journal()?;
        let entry = journal
            .get(&mandate_id)
            .map_err(|code| {
                EngineError::new(static_error_code(code), "Payment journal read failed")
            })?
            .ok_or_else(|| EngineError::new("PAY_NOT_FOUND", "No such payment mandate"))?;
        if entry.audience != bundle_id {
            return Err(EngineError::new(
                "CALLER_MISMATCH",
                "Payment mandate belongs to a different bundle",
            ));
        }
        match entry.state.effective() {
            crate::paybridge::JournalState::Confirmed => {
                let effect_id = entry
                    .receipt_effect_id
                    .clone()
                    .unwrap_or_else(|| format!("pay-{}", entry.mandate_id));
                return Ok(OpSuccess {
                    data: self.pay_receipt_data(&entry, &effect_id, true),
                    dispatch_ms: elapsed_ms(start),
                    confirm_ms: 0.0,
                });
            }
            crate::paybridge::JournalState::Unknown => {}
            _ => {
                return Err(EngineError::new(
                    "PAY_MANDATE_CONSUMED",
                    "Only an UNKNOWN payment can be reconciled",
                ));
            }
        }
        self.ensure_ready(timeout_ms)?;
        self.reauthorize_before_dispatch("pay", timeout_ms)?;
        if self.current_host.as_deref() != Some(entry.host.as_str()) {
            return Err(EngineError::new(
                "PAY_STILL_UNKNOWN",
                "Live page is not on the merchant host; open the confirmation page first",
            ));
        }
        let confirmed = self
            .call_in_world(
                JS_PAY_CONFIRM,
                vec![json!(entry.confirm_selector), json!(entry.confirm_text)],
                true,
                false,
                None,
                timeout_ms.min(2000),
            )
            .ok()
            .and_then(|v| v.get("result")?.get("value")?.as_bool())
            .unwrap_or(false);
        if !confirmed {
            return Err(EngineError::new(
                "PAY_STILL_UNKNOWN",
                "Confirmation marker not present on the live page",
            ));
        }
        let effect_id = journal.mark_confirmed(&mandate_id).map_err(|code| {
            EngineError::new(static_error_code(code), "Payment journal update failed")
        })?;
        let entry = journal
            .get(&mandate_id)
            .ok()
            .flatten()
            .ok_or_else(|| EngineError::new("PAY_NOT_FOUND", "Journal entry missing"))?;
        Ok(OpSuccess {
            data: self.pay_receipt_data(&entry, &effect_id, false),
            dispatch_ms: elapsed_ms(start),
            confirm_ms: 0.0,
        })
    }

    fn safe_page(&mut self, timeout: u64) -> bool {
        let Some(page) = self.policy.as_ref().and_then(|p| p.page.clone()) else {
            return false;
        };
        self.chrome.is_some()
            && self
                .call_in_world(
                    include_str!("guard.js"),
                    vec![json!(page)],
                    true,
                    false,
                    None,
                    timeout,
                )
                .is_ok_and(|r| r["result"]["value"] == true)
    }

    fn ensure_ready(&mut self, timeout_ms: u64) -> Result<(), EngineError> {
        if self.closed {
            return Err(EngineError::new(
                "SESSION_CLOSED",
                "Browser session is already closed",
            ));
        }
        if self.chrome.is_some() {
            self.ensure_fetch_guard(timeout_ms)?;
            return self.ensure_consent_hold(timeout_ms);
        }
        if self.await_prelaunch(timeout_ms)? {
            self.ensure_fetch_guard(timeout_ms)?;
            return self.ensure_consent_hold(timeout_ms);
        }
        let start = Instant::now();
        if self.latency.enabled() && self.launch_marks.chrome_launch_start_ns.is_none() {
            self.launch_marks.chrome_launch_start_ns = crate::latency::monotonic_ns();
        }
        let mut chrome = Chrome::launch(&self.launch_opts()).map_err(|code| {
            map_cdp_error(
                &code,
                "BROWSER_LAUNCH_FAILED",
                "Failed to initialize Chrome",
            )
        })?;

        if let Err(code) = chrome
            .call("Page.enable", json!({}), timeout_ms)
            .and_then(|_| {
                chrome.call(
                    "Page.setLifecycleEventsEnabled",
                    json!({ "enabled": true }),
                    timeout_ms,
                )
            })
            .and_then(|_| chrome.call("Runtime.enable", json!({}), timeout_ms))
            .and_then(|_| chrome.call("DOM.enable", json!({}), timeout_ms))
            .and_then(|_| chrome.call("Network.enable", json!({}), timeout_ms))
        {
            chrome.close();
            return Err(map_cdp_error(
                &code,
                "BROWSER_LAUNCH_FAILED",
                "Failed to enable CDP domains",
            ));
        }

        self.record_target_stats(&chrome);
        if self.latency.enabled() && self.launch_marks.chrome_ready_ns.is_none() {
            // Ready = Chrome launch + CDP domains enabled; fetch
            // guard (bundle mode) iske baad hai, ismein nahi.
            self.launch_marks.chrome_ready_ns = crate::latency::monotonic_ns();
        }
        self.cold_start_ms = Some(elapsed_ms(start));
        self.chrome = Some(chrome);
        self.ensure_fetch_guard(timeout_ms)?;
        self.ensure_consent_hold(timeout_ms)
    }

    /// FETCH-01: in bundle mode, pause every Document request
    /// (main frame, subframes, every redirect hop) at the Fetch
    /// domain and authorize its host against the bundle before it
    /// loads. Foreign documents never fetch, never run scripts.
    /// Installed once Chrome exists and before any op dispatches a
    /// navigation; install failure is fail-closed — bundle mode
    /// never browses unguarded. Non-bundle mode pays nothing.
    fn ensure_fetch_guard(&mut self, timeout_ms: u64) -> Result<(), EngineError> {
        let Some(bundle_id) = self.bundle_id.clone() else {
            // No permission: every page may be read, none may send.
            if self.fetch_guard_installed {
                return Ok(());
            }
            return self.install_guards(
                std::sync::Arc::new(|_| true),
                std::sync::Arc::new(crate::bundle::send_allowed_unsigned),
                Value::Null,
                timeout_ms,
            );
        };
        if let Some(chrome) = self.chrome.as_ref() {
            if !chrome.has_egress_gate() || chrome.egress_bundle_id() != Some(bundle_id.as_str()) {
                self.ref_map.clear();
                self.has_ref_group = false;
                self.snapshot.invalidate();
                self.isolated_context_id = None;
                self.current_host = None;
                self.current_url = None;
                self.current_loader_id = None;
                self.fetch_guard_installed = false;
                self.sends_told = 0;
                if let Some(mut chrome) = self.chrome.take() {
                    chrome.close();
                }
                return Err(EngineError::new(
                    "EGRESS_GATE_REQUIRED",
                    "Chrome was launched without a matching egress gate for this bundle",
                ));
            }
        }
        if self.fetch_guard_installed {
            return Ok(());
        }
        let manifest = self.load_gate_bundle()?.manifest;
        let guard = bundle_document_guard(
            self.bundle_path.clone(),
            self.bundle_id.clone(),
            self.bundle_origin_pin.clone(),
        );
        // The signed manifest cannot change during the session.
        let rules = manifest.clone();
        let sockets: Vec<&str> = manifest
            .chunks
            .iter()
            .flat_map(|c| c.sends.iter().flatten())
            .filter_map(|s| s.strip_prefix("ws:"))
            .collect();
        self.install_guards(
            guard,
            std::sync::Arc::new(move |method, url| {
                crate::bundle::send_allowed(&rules, method, url)
            }),
            json!(sockets),
            timeout_ms,
        )
    }

    /// Pauses every request before it leaves: `guard` says which address may
    /// load, `sends` which request may change something. `sockets` lists the
    /// web socket paths, or is null for sockets to this machine only.
    fn install_guards(
        &mut self,
        guard: crate::cdp::FetchGuard,
        sends: crate::cdp::SendGuard,
        sockets: Value,
        timeout_ms: u64,
    ) -> Result<(), EngineError> {
        let chrome = self
            .chrome
            .as_mut()
            .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
        let main_frame_id = chrome
            .call("Page.getFrameTree", json!({}), timeout_ms)
            .ok()
            .and_then(|tree| {
                tree.get("frameTree")
                    .and_then(|ft| ft.get("frame"))
                    .and_then(|f| f.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
        chrome.set_fetch_guard(guard, main_frame_id);
        chrome.set_send_guard(sends);
        chrome
            .call(
                "Page.addScriptToEvaluateOnNewDocument",
                json!({"source": format!("({JS_NO_SOCKETS})({sockets});"),
                       "runImmediately": true}),
                timeout_ms,
            )
            .map_err(|code| {
                map_cdp_error(
                    &code,
                    "BROWSER_LAUNCH_FAILED",
                    "Failed to close web sockets",
                )
            })?;
        chrome
            .call(
                "Fetch.enable",
                json!({
                    // EGRESS-01: no resourceType filter — documents
                    // and subresources alike pause for the bundle
                    // territory check before any foreign server is
                    // hit. Non-bundle mode never enables Fetch.
                    "patterns": [{
                        "urlPattern": "*",
                        "requestStage": "Request"
                    }],
                    "handleAuthRequests": false
                }),
                timeout_ms,
            )
            .map_err(|code| {
                map_cdp_error(
                    &code,
                    "BROWSER_LAUNCH_FAILED",
                    "Failed to enable Fetch document guard",
                )
            })?;
        // POPUP-01: Fetch only guards sessions we attach to, so a
        // popup/new target would load foreign documents unguarded
        // (measured live: window.open + target=_blank + timer popups
        // all loaded and ran scripts in bundle mode). Auto-attach
        // with waitForDebuggerOnStart pauses every new target before
        // its document loads; cdp.rs closes foreign page targets,
        // arms the same Fetch guard on declared ones, and holds
        // foreign OOPIFs paused. Fail-closed like Fetch.enable.
        chrome
            .browser_call(
                "Target.setAutoAttach",
                json!({
                    "autoAttach": true,
                    "waitForDebuggerOnStart": true,
                    "flatten": true
                }),
                timeout_ms,
            )
            .map_err(|code| {
                map_cdp_error(
                    &code,
                    "BROWSER_LAUNCH_FAILED",
                    "Failed to enable popup target guard",
                )
            })?;
        self.fetch_guard_installed = true;
        Ok(())
    }

    fn format_extract_text(
        &self,
        raw_text: &str,
        max_bytes: usize,
        mode: &str,
    ) -> (String, usize, bool) {
        sanitize_page_text_with(raw_text, max_bytes, mode == "text", &self.secrets)
    }

    fn format_extract_text_structured(
        &self,
        raw_text: &str,
        max_bytes: usize,
        preserve_lines: bool,
    ) -> (String, usize, bool) {
        if !preserve_lines {
            return sanitize_page_text_with(raw_text, max_bytes, true, &self.secrets);
        }
        let mut lines = Vec::new();
        for line in raw_text.split('\n') {
            let (norm, _, _) =
                sanitize_page_text_with(line, raw_text.len().max(1), true, &self.secrets);
            if !norm.is_empty() {
                lines.push(norm);
            }
        }
        let joined = lines.join("\n");
        truncate_utf8(&joined, max_bytes)
    }

    fn format_extract_rows(
        &self,
        raw_rows: &[Value],
        max_rows: usize,
        max_bytes: usize,
        js_truncated: bool,
    ) -> (Vec<Vec<String>>, String, usize, bool) {
        let mut rows: Vec<Vec<String>> = Vec::new();
        let mut truncated = js_truncated;
        let mut used_bytes: usize = 0;

        for (ri, raw_row) in raw_rows.iter().enumerate() {
            if ri >= max_rows {
                truncated = true;
                break;
            }
            let Some(arr) = raw_row.as_array() else {
                continue;
            };
            let mut cells: Vec<String> = Vec::with_capacity(arr.len());
            for cell in arr {
                let raw = cell.as_str().unwrap_or("");
                let (clean, _, _) = sanitize_page_text_with(raw, max_bytes, true, &self.secrets);
                cells.push(clean);
            }
            let row_text = cells.join(" | ");
            let sep = if rows.is_empty() { 0 } else { 1 };
            if used_bytes + sep + row_text.len() > max_bytes {
                truncated = true;
                if rows.is_empty() {
                    let mut budget = max_bytes;
                    let mut fitted = Vec::new();
                    for c in cells {
                        if budget == 0 {
                            break;
                        }
                        let need = if fitted.is_empty() { 0 } else { 3 };
                        if need >= budget {
                            break;
                        }
                        budget -= need;
                        let (fc, flen, _) = truncate_utf8(&c, budget);
                        budget = budget.saturating_sub(flen);
                        fitted.push(fc);
                    }
                    let joined = fitted.join(" | ");
                    let len = joined.len();
                    rows.push(fitted);
                    return (rows, joined, len, true);
                }
                break;
            }
            used_bytes += sep + row_text.len();
            rows.push(cells);
        }

        let text = rows
            .iter()
            .map(|r| r.join(" | "))
            .collect::<Vec<_>>()
            .join("\n");
        let bytes = text.len();
        (rows, text, bytes, truncated)
    }

    /// T2-d: in-page wait-text compare is only allowed before any
    /// secret fill. After a fill, expected text must never enter
    /// the page (guessing oracle); Rust compares redacted text.
    fn wait_text_uses_page_compare(&self) -> bool {
        self.secrets.is_empty()
    }

    fn wait_text_matches(&self, raw_page_text: &str, expected: &str) -> bool {
        let redacted = self.secrets.redact(raw_page_text);
        redacted.contains(expected)
    }

    fn evaluate_assert_text(
        &self,
        raw_text: &str,
        actual_visible: bool,
        visible: Option<bool>,
        equals: Option<&str>,
        contains: Option<&str>,
        matches: Option<&str>,
    ) -> Result<(Value, bool), EngineError> {
        let (actual_text, actual_bytes, actual_truncated) =
            sanitize_page_text_with(raw_text, 1024, true, &self.secrets);
        let actual_obj = json!({
            "text": actual_text,
            "bytes": actual_bytes,
            "truncated": actual_truncated,
            "untrusted": true,
        });
        let redact_expected = !self.secrets.is_empty();

        if let Some(exp_vis) = visible {
            if actual_visible != exp_vis {
                return Err(EngineError::with_details(
                    "ASSERTION_FAILED",
                    format!("Expected visible={} but got {}", exp_vis, actual_visible),
                    json!({ "expectedVisible": exp_vis, "actualVisible": actual_visible }),
                ));
            }
        }
        if let Some(exp_eq) = equals {
            if actual_text != exp_eq {
                return Err(if redact_expected {
                    EngineError::with_details(
                        "ASSERTION_FAILED",
                        "Assertion failed (equals)",
                        json!({ "actual": actual_obj }),
                    )
                } else {
                    EngineError::with_details(
                        "ASSERTION_FAILED",
                        format!("Expected equals \"{}\" but got \"{}\"", exp_eq, actual_text),
                        json!({ "expected": exp_eq, "actual": actual_obj }),
                    )
                });
            }
        }
        if let Some(exp_sub) = contains {
            if !actual_text.contains(exp_sub) {
                return Err(if redact_expected {
                    EngineError::with_details(
                        "ASSERTION_FAILED",
                        "Assertion failed (contains)",
                        json!({ "actual": actual_obj }),
                    )
                } else {
                    EngineError::with_details(
                        "ASSERTION_FAILED",
                        format!("Expected text to contain \"{}\"", exp_sub),
                        json!({ "expectedContains": exp_sub, "actual": actual_obj }),
                    )
                });
            }
        }
        if let Some(pattern) = matches {
            let matched = regex_matches(pattern, &actual_text).map_err(|e| {
                if redact_expected {
                    EngineError::new(e.code, "Assertion regex invalid")
                } else {
                    e
                }
            })?;
            if !matched {
                return Err(if redact_expected {
                    EngineError::with_details(
                        "ASSERTION_FAILED",
                        "Assertion failed (matches)",
                        json!({ "actual": actual_obj }),
                    )
                } else {
                    EngineError::with_details(
                        "ASSERTION_FAILED",
                        format!("Expected text to match /{}/", pattern),
                        json!({ "pattern": pattern, "actual": actual_obj }),
                    )
                });
            }
        }
        Ok((actual_obj, actual_visible))
    }

    fn fetch_blocked_main(&self) -> u64 {
        self.chrome
            .as_ref()
            .map(|c| c.fetch_blocked().main)
            .unwrap_or(0)
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        // A prelaunch may still be running: never block exit on it and
        // never leak its Chrome. Adopt-and-close if it already landed;
        // otherwise hand the receiver to a reaper thread that closes
        // Chrome when the launch settles. If the whole process exits
        // first, Chrome's PR_SET_PDEATHSIG still applies.
        if let Some(rx) = self.prelaunch_rx.take() {
            match rx.try_recv() {
                Ok(Ok((mut chrome, _))) => chrome.close(),
                Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {}
                Err(mpsc::TryRecvError::Empty) => {
                    std::thread::spawn(move || {
                        if let Ok(Ok((mut chrome, _))) = rx.recv() {
                            chrome.close();
                        }
                    });
                }
            }
        }
        self.ref_map.clear();
        self.has_ref_group = false;
        self.snapshot.invalidate();
        self.isolated_context_id = None;
        self.current_host = None;
        self.current_url = None;
        self.current_loader_id = None;
        self.sends_told = 0;
        self.upload_stage = None;
        self.fetch_guard_installed = false;
        if let Some(mut chrome) = self.chrome.take() {
            chrome.close();
        }
    }

    fn clear_refs(&mut self) {
        self.ref_map.clear();
        if self.has_ref_group {
            self.has_ref_group = false;
            if let Some(ref mut chrome) = self.chrome {
                let _ = chrome.call(
                    "Runtime.releaseObjectGroup",
                    json!({ "objectGroup": REF_OBJECT_GROUP }),
                    1000,
                );
            }
        }
    }

    fn release_object(&mut self, object_id: &str) {
        // FILL-01: safai ka jawab kabhi padha nahi jata aur
        // objectId dobara istemal nahi hota — intezaar shudh
        // kharcha tha. Detached bhej do, jawab skip ho jayega.
        if let Some(ref mut chrome) = self.chrome {
            chrome.call_detached("Runtime.releaseObject", json!({ "objectId": object_id }));
        }
    }

    fn ensure_isolated_world(&mut self, timeout_ms: u64) -> Result<i64, EngineError> {
        if let Some(ctx_id) = self.isolated_context_id {
            return Ok(ctx_id);
        }
        let chrome = self
            .chrome
            .as_mut()
            .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
        let frame_tree = chrome
            .call("Page.getFrameTree", json!({}), timeout_ms)
            .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Failed to read frame tree"))?;
        let frame_id = frame_tree
            .get("frameTree")
            .and_then(|ft| ft.get("frame"))
            .and_then(|f| f.get("id"))
            .and_then(Value::as_str)
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Missing main frame id"))?
            .to_string();

        let world = chrome
            .call(
                "Page.createIsolatedWorld",
                json!({
                    "frameId": frame_id,
                    "worldName": "nexus-isolated"
                }),
                timeout_ms,
            )
            .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Failed to create isolated world"))?;

        let ctx_id = world
            .get("executionContextId")
            .and_then(Value::as_i64)
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Missing executionContextId"))?;

        self.observer_ready = false;
        self.helpers_ready = false;
        self.form_ready = false;
        self.isolated_context_id = Some(ctx_id);
        Ok(ctx_id)
    }

    fn call_in_world(
        &mut self,
        fn_decl: &str,
        args: Vec<Value>,
        return_by_value: bool,
        await_promise: bool,
        object_group: Option<&str>,
        timeout_ms: u64,
    ) -> Result<Value, EngineError> {
        let ctx_id = self.ensure_isolated_world(timeout_ms)?;
        let call_args: Vec<Value> = args.into_iter().map(|v| json!({ "value": v })).collect();
        let mut params = json!({
            "executionContextId": ctx_id,
            "functionDeclaration": fn_decl,
            "arguments": call_args,
            "returnByValue": return_by_value,
            "awaitPromise": await_promise,
        });
        if let Some(group) = object_group {
            if let Some(map) = params.as_object_mut() {
                map.insert("objectGroup".to_string(), Value::String(group.to_string()));
            }
        }

        let res = {
            let chrome = self
                .chrome
                .as_mut()
                .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
            chrome.call("Runtime.callFunctionOn", params, timeout_ms)
        };

        let res = match res {
            Ok(v) => v,
            Err(code) => {
                // Retry once only on CDP remote error (e.g. invalidated isolated context after navigation).
                // Never retry on timed-out calls or transport/session failures.
                if code == "CDP_REMOTE_ERROR" {
                    self.snapshot.invalidate();
                    self.isolated_context_id = None;
                    let new_ctx = self.ensure_isolated_world(timeout_ms)?;
                    // An unsolicited document replacement invalidates the old isolated world.
                    // Only rehydrate read-only helpers here, never redispatch an input action.
                    if fn_decl == crate::browse::DISCOVER
                        || fn_decl == crate::browse::INSTALL.as_str()
                    {
                        self.browse_ready(false, timeout_ms)?;
                    }
                    let retry_args: Vec<Value> = call_args;
                    let mut retry_params = json!({
                        "executionContextId": new_ctx,
                        "functionDeclaration": fn_decl,
                        "arguments": retry_args,
                        "returnByValue": return_by_value,
                        "awaitPromise": await_promise,
                    });
                    if let Some(group) = object_group {
                        if let Some(map) = retry_params.as_object_mut() {
                            map.insert("objectGroup".to_string(), Value::String(group.to_string()));
                        }
                    }
                    let chrome = self.chrome.as_mut().ok_or_else(|| {
                        EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running")
                    })?;
                    chrome
                        .call("Runtime.callFunctionOn", retry_params, timeout_ms)
                        .map_err(|c| {
                            map_cdp_error(&c, "INTERNAL_ERROR", "CDP Runtime call failed")
                        })?
                } else {
                    return Err(map_cdp_error(
                        &code,
                        "INTERNAL_ERROR",
                        "CDP Runtime call failed",
                    ));
                }
            }
        };

        if let Some(exc) = res.get("exceptionDetails") {
            let exc_text = exc
                .get("exception")
                .and_then(|e| e.get("description").or_else(|| e.get("value")))
                .and_then(Value::as_str)
                .or_else(|| exc.get("text").and_then(Value::as_str))
                .unwrap_or("Execution error");
            if exc_text.contains("TIMEOUT") {
                return Err(EngineError::new("TIMEOUT", "Operation timed out"));
            }
            if exc_text.contains("TARGET_NOT_FOUND") {
                return Err(EngineError::new(
                    "TARGET_NOT_FOUND",
                    "Wait root element not found",
                ));
            }
            if exc_text.contains("MALFORMED_INPUT") {
                return Err(EngineError::new(
                    "MALFORMED_INPUT",
                    "Invalid selector syntax",
                ));
            }
            return Err(EngineError::new("INTERNAL_ERROR", exc_text));
        }

        Ok(res)
    }

    fn call_on_object(
        &mut self,
        object_id: &str,
        fn_decl: &str,
        args: Vec<Value>,
        return_by_value: bool,
        timeout_ms: u64,
    ) -> Result<Value, EngineError> {
        let params = object_call_params(object_id, fn_decl, args, return_by_value);
        let chrome = self
            .chrome
            .as_mut()
            .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
        let res = chrome
            .call("Runtime.callFunctionOn", params, timeout_ms)
            .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "CDP object call failed"))?;

        if let Some(exc) = res.get("exceptionDetails") {
            let msg = exc
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("Object call exception");
            return Err(EngineError::new("INTERNAL_ERROR", msg));
        }
        Ok(res)
    }

    fn get_url_and_title(
        &mut self,
        timeout_ms: u64,
    ) -> Result<(String, (String, usize, bool)), EngineError> {
        let res = self.call_in_world(JS_GET_URL_TITLE, vec![], true, false, None, timeout_ms)?;
        let val = res.get("result").and_then(|r| r.get("value"));
        let raw_url = val
            .and_then(|v| v.get("url"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let raw_title = val
            .and_then(|v| v.get("title"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let safe_url = self.secrets.redact(&sanitize_observation_url(raw_url));
        let safe_title = sanitize_page_text_with(raw_title, 256, true, &self.secrets);
        Ok((safe_url, safe_title))
    }

    /// Live main-frame identity from CDP (committed URL + loaderId).
    /// One round trip, no JS evaluation, works while a navigation is
    /// committing and after the isolated world has been destroyed.
    fn main_frame_info(
        &mut self,
        timeout_ms: u64,
    ) -> Result<(String, Option<String>), EngineError> {
        let chrome = self
            .chrome
            .as_mut()
            .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
        let tree = chrome
            .call("Page.getFrameTree", json!({}), timeout_ms)
            .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Failed to read frame tree"))?;
        parse_main_frame(&tree)
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Missing main frame"))
    }

    /// Main-frame document identity from Page.getFrameTree:
    /// (frame id, loader id, url). Url stays internal; only the
    /// origin_changed boolean ever leaves in error details.
    fn current_document_identity(
        &mut self,
        timeout_ms: u64,
    ) -> Result<(Option<String>, Option<String>, String), EngineError> {
        let chrome = self
            .chrome
            .as_mut()
            .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
        let tree = chrome
            .call("Page.getFrameTree", json!({}), timeout_ms)
            .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Failed to read frame tree"))?;
        let frame = tree.get("frameTree").and_then(|ft| ft.get("frame"));
        Ok((
            frame
                .and_then(|f| f.get("id"))
                .and_then(Value::as_str)
                .map(str::to_string),
            frame
                .and_then(|f| f.get("loaderId"))
                .and_then(Value::as_str)
                .map(str::to_string),
            frame
                .and_then(|f| f.get("url"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        ))
    }

    /// Settled/networkidle fence: the quiet window must belong to
    /// the document first observed. On replacement, engine state
    /// is reconciled and the wait fails with value-free
    /// DOCUMENT_REPLACED; the caller re-waits on the new document.
    fn settled_replacement_check(
        &mut self,
        baseline: &(Option<String>, Option<String>),
        baseline_url: &str,
        event: &str,
    ) -> Result<(), EngineError> {
        let (frame, loader, url) = self.current_document_identity(5_000)?;
        let current = (frame, loader.clone());
        match wait_replacement_decision(baseline, &current) {
            WaitReplacement::Replaced => {
                let details = document_replaced_details(baseline_url, &url);
                self.note_document_replacement(&url, loader);
                Err(EngineError::with_details(
                    "DOCUMENT_REPLACED",
                    format!(
                        "Document was replaced while waiting for {event}; \
                         wait again on the new document"
                    ),
                    details,
                ))
            }
            // Adopt: baseline was unidentified; the first identified
            // document becomes the baseline (documented residual,
            // same as the lifecycle wait).
            WaitReplacement::Same | WaitReplacement::AdoptBaseline => Ok(()),
        }
    }

    /// FENCE-01 + WAIT-FOLLOW-STOP-01: standalone wait for a
    /// document's lifecycle. Contract (decided on evidence, see
    /// reports/WAIT-FOLLOW-STOP-01.md): STOP on replacement — the
    /// wait completes only on the document first observed. If the
    /// document is replaced mid-wait, engine state is reconciled
    /// (epoch bump, refs cleared, host updated) and the wait fails
    /// explicitly with DOCUMENT_REPLACED; the caller re-waits on
    /// the new document. Follow was measured silently PASSing on
    /// a foreign-host replacement document.
    /// Frame-tree identity and readyState are separate observations:
    /// identity is read before and after readyState, and if the
    /// loader changed in between the observations are discarded and
    /// re-taken — a replaced document can never be combined with
    /// the old document's readyState into a PASS.
    /// The wait itself is loader-fenced (buffered matching events
    /// accepted); slices re-check readyState so a lifecycle event
    /// evicted from the bounded buffer cannot hang the wait.
    fn wait_document_lifecycle(
        &mut self,
        lifecycle_name: &str,
        timeout_ms: u64,
    ) -> Result<(), EngineError> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut baseline: Option<(Option<String>, Option<String>)> = None;
        // Baseline URL stays internal: only the origin_changed
        // boolean ever leaves in DOCUMENT_REPLACED details.
        let mut baseline_url = String::new();
        loop {
            let remaining = deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as u64;
            if remaining == 0 {
                return Err(EngineError::new(
                    "TIMEOUT",
                    format!("Timed out waiting for {lifecycle_name}"),
                ));
            }
            let identity = |engine: &mut Self| -> Result<
                (Option<String>, Option<String>, String),
                EngineError,
            > {
                let chrome = engine.chrome.as_mut().ok_or_else(|| {
                    EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running")
                })?;
                let tree = chrome
                    .call("Page.getFrameTree", json!({}), remaining)
                    .map_err(|c| {
                        map_cdp_error(&c, "INTERNAL_ERROR", "Failed to read frame tree")
                    })?;
                let frame = tree.get("frameTree").and_then(|ft| ft.get("frame"));
                Ok((
                    frame
                        .and_then(|f| f.get("id"))
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    frame
                        .and_then(|f| f.get("loaderId"))
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    frame
                        .and_then(|f| f.get("url"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                ))
            };
            let (frame_before, loader_before, _url_before) = identity(self)?;
            let rs = self
                .call_in_world(JS_READY_STATE, vec![], true, false, None, remaining)?
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let (frame_after, loader_after, url_after) = identity(self)?;
            if frame_before != frame_after || loader_before != loader_after {
                continue;
            }
            // Stable observation: enforce stop-on-replacement
            // against the first document this wait observed.
            let current = (frame_after.clone(), loader_after.clone());
            match &baseline {
                None => {
                    baseline = Some(current);
                    baseline_url = url_after.clone();
                }
                Some(base) => match wait_replacement_decision(base, &current) {
                    WaitReplacement::Same => {}
                    WaitReplacement::AdoptBaseline => {
                        baseline = Some(current);
                        baseline_url = url_after.clone();
                    }
                    WaitReplacement::Replaced => {
                        let details = document_replaced_details(&baseline_url, &url_after);
                        self.note_document_replacement(&url_after, loader_after.clone());
                        return Err(EngineError::with_details(
                            "DOCUMENT_REPLACED",
                            format!(
                                "Document was replaced while waiting for {lifecycle_name}; \
                                 wait again on the new document"
                            ),
                            details,
                        ));
                    }
                },
            }
            let satisfied = match lifecycle_name {
                "load" => rs == "complete",
                _ => rs != "loading" && !rs.is_empty(),
            };
            if satisfied {
                return Ok(());
            }
            let slice = remaining.min(250);
            match loader_after.as_deref() {
                Some(loader) => {
                    let chrome = self.chrome.as_mut().ok_or_else(|| {
                        EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running")
                    })?;
                    if chrome
                        .wait_lifecycle(frame_after.as_deref(), loader, lifecycle_name, slice)
                        .is_ok()
                    {
                        return Ok(());
                    }
                }
                // No loader identity to fence on: poll readyState
                // rather than trusting an unscoped load event.
                None => std::thread::sleep(Duration::from_millis(slice.min(25))),
            }
        }
    }

    /// Records the live page identity without invalidating anything
    /// (same document: pushState, hash, or no change).
    fn sync_page_identity(&mut self, url: &str, loader: Option<String>) {
        self.current_host = host_from_url(url);
        self.current_url = Some(sanitize_observation_url(url));
        if loader.is_some() {
            self.current_loader_id = loader;
        }
    }

    /// The main-frame document was replaced: every ref, snapshot and
    /// isolated-world helper from the old document is stale. Mirrors
    /// what op_navigate does before dispatching its navigation.
    fn note_document_replacement(&mut self, new_url: &str, new_loader: Option<String>) {
        self.epoch += 1;
        self.doc_gen += 1;
        self.clear_refs();
        self.snapshot.invalidate();
        self.isolated_context_id = None;
        self.observer_ready = false;
        self.helpers_ready = false;
        self.form_ready = false;
        self.current_loader_id = new_loader;
        self.current_host = host_from_url(new_url);
        self.current_url = Some(sanitize_observation_url(new_url));
    }

    /// Compares the live main frame against tracked identity and
    /// applies replacement invalidation when the document changed.
    /// Returns (sanitized live URL, navigated).
    fn apply_live_frame(
        &mut self,
        url: &str,
        loader: Option<String>,
        frame_navigated: bool,
    ) -> (String, bool) {
        let navigated = navigation_detected(
            self.current_url.as_deref(),
            self.current_loader_id.as_deref(),
            url,
            loader.as_deref(),
            frame_navigated,
            false,
        );
        if navigated {
            self.note_document_replacement(url, loader);
        } else {
            self.sync_page_identity(url, loader);
        }
        (
            self.secrets.redact(&sanitize_observation_url(url)),
            navigated,
        )
    }

    /// Bundle-gate defense in depth: refresh the authorized host
    /// from the live page so delayed JS navigations (timers, async
    /// redirects) can never be authorized against a stale host.
    /// Fail-closed: a failed refresh rejects the op.
    fn refresh_live_host(&mut self, timeout_ms: u64) -> Result<(), EngineError> {
        let (url, loader) = self.main_frame_info(timeout_ms).map_err(|_| {
            EngineError::new(
                "BUNDLE_NOT_ALLOWED",
                "Live page host refresh failed; failing closed",
            )
        })?;
        let sig = self
            .chrome
            .as_ref()
            .map(|c| c.buffered_nav_signal())
            .unwrap_or_default();
        self.apply_live_frame(&url, loader, sig.frame_navigated);
        if let Some(ref mut chrome) = self.chrome {
            chrome.clear_events();
        }
        Ok(())
    }

    /// Post-click/press reconciliation. Observes the actual
    /// post-action main frame; when a navigation started (buffered
    /// CDP signal, loader change, or a nav-likely target with no
    /// signal yet) it settles until DOMContentLoaded within a
    /// bounded budget, then applies document-replacement
    /// invalidation. Non-navigating actions on non-nav targets pay
    /// only one getFrameTree probe (which replaces the previous
    /// get_url_and_title JS round trip in click).
    fn reconcile_after_action(
        &mut self,
        timeout_ms: u64,
        nav_likely: bool,
        target_disconnected: bool,
        fetch_blocked_before: u64,
    ) -> Result<(String, bool), EngineError> {
        self.reconcile_after_action_prefetched(
            timeout_ms,
            nav_likely,
            target_disconnected,
            fetch_blocked_before,
            None,
        )
    }

    /// CLICK-01: prefetched = confirm batch se aaya pehla frame
    /// probe. Baaki saari logic (nav detection, settle, landing
    /// identity) bilkul waisi hi — sirf ek roundtrip bacha.
    fn reconcile_after_action_prefetched(
        &mut self,
        timeout_ms: u64,
        nav_likely: bool,
        target_disconnected: bool,
        fetch_blocked_before: u64,
        prefetched: Option<(String, Option<String>)>,
    ) -> Result<(String, bool), EngineError> {
        let settle_budget = timeout_ms.clamp(50, 5000);
        let (mut url, mut loader) = match prefetched
            .map(Ok)
            .unwrap_or_else(|| self.main_frame_info(timeout_ms))
        {
            Ok(v) => v,
            Err(_) => {
                // Frame tree can transiently fail mid-commit; settle
                // briefly and probe once more before giving up.
                if let Some(ref mut chrome) = self.chrome {
                    let _ = chrome
                        .wait_any_event(&["Page.domContentEventFired", "Page.loadEventFired"], 300);
                }
                self.main_frame_info(timeout_ms)?
            }
        };
        let mut sig = self
            .chrome
            .as_ref()
            .map(|c| c.buffered_nav_signal())
            .unwrap_or_default();
        let mut detected = navigation_detected(
            self.current_url.as_deref(),
            self.current_loader_id.as_deref(),
            &url,
            loader.as_deref(),
            sig.frame_navigated,
            false,
        );
        // Navigation may not have signalled yet at first probe
        // (form submit commits after key dispatch returns). Only
        // nav-likely targets (anchors, submit controls, Enter in a
        // form) or a vanished target pay a bounded start-wait.
        // IDLE-P99-01: the wait returns early on a nav signal, so
        // only non-navigating clicks pay it in full. Bundle mode
        // keeps 250ms (the click-level landing verdict depends on
        // it); non-bundle uses 10ms because a later navigation is
        // already caught by the next op's reconcile — measured
        // stock-form click p50 255ms was this wait, not dispatch.
        if !detected && !sig.started && (nav_likely || target_disconnected) {
            let start_wait = nav_start_wait_ms(self.bundle_id.is_some(), target_disconnected);
            let waited = self.chrome.as_mut().and_then(|c| {
                c.wait_any_event(
                    &[
                        "Page.frameNavigated",
                        "Page.frameStartedLoading",
                        "Page.frameScheduledNavigation",
                        "Page.domContentEventFired",
                    ],
                    start_wait,
                )
            });
            if waited.is_some() {
                sig = self
                    .chrome
                    .as_ref()
                    .map(|c| c.buffered_nav_signal())
                    .unwrap_or_default();
                let (u, l) = self.main_frame_info(timeout_ms)?;
                url = u;
                loader = l;
                detected = navigation_detected(
                    self.current_url.as_deref(),
                    self.current_loader_id.as_deref(),
                    &url,
                    loader.as_deref(),
                    sig.frame_navigated,
                    false,
                );
            }
        }
        // Navigation started or already detected: settle until the
        // new document is readable, bounded by the op budget. A
        // settle timeout still records the committed host; the
        // bundle gate refresh re-verifies before the next op.
        if (detected || sig.started || sig.frame_navigated) && !sig.dom_content {
            // FETCH-01: a guard-blocked navigation (synthetic 204)
            // never fires DOMContentLoaded; slice the settle wait
            // and stop as soon as the block is observed instead of
            // burning the full settle budget (measured 5s).
            let deadline = Instant::now() + Duration::from_millis(settle_budget);
            loop {
                if self.fetch_blocked_main() > fetch_blocked_before {
                    break;
                }
                let slice = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis() as u64;
                if slice == 0 {
                    break;
                }
                let waited = self.chrome.as_mut().and_then(|c| {
                    c.wait_any_event(
                        &["Page.domContentEventFired", "Page.loadEventFired"],
                        slice.min(100),
                    )
                });
                if waited.is_some() {
                    break;
                }
            }
            let (u, l) = self.main_frame_info(timeout_ms)?;
            url = u;
            loader = l;
            sig = self
                .chrome
                .as_ref()
                .map(|c| c.buffered_nav_signal())
                .unwrap_or_default();
        }
        let (safe_url, navigated) = self.apply_live_frame(&url, loader, sig.frame_navigated);
        if let Some(ref mut chrome) = self.chrome {
            chrome.clear_events();
        }
        Ok((safe_url, navigated))
    }

    fn op_reset(&mut self, timeout_ms: u64) -> Result<OpSuccess, EngineError> {
        self.current_host = None;
        self.current_url = None;
        self.current_loader_id = None;
        self.clear_refs();
        self.epoch += 1;
        self.doc_gen += 1;
        self.snapshot.invalidate();
        self.isolated_context_id = None;
        if let Some(ref mut chrome) = self.chrome {
            chrome.clear_events();
            let _ = chrome.call("Page.navigate", json!({ "url": "about:blank" }), timeout_ms);
            let _ = chrome.wait_event("Page.domContentEventFired", timeout_ms.min(2000));
        }
        Ok(OpSuccess {
            data: json!({
                "reset": true,
                "epoch": self.epoch,
            }),
            dispatch_ms: 0.0,
            confirm_ms: 0.0,
        })
    }

    fn engine_name(&self) -> &'static str {
        match &self.chrome {
            Some(c) if c.is_light() => "moli",
            Some(_) => "chrome",
            None if crate::moli::wanted() && !self.chrome_only => "moli",
            None => "chrome",
        }
    }

    /// Opens the page, and in the light engine looks at what it costs. A first
    /// page over the limit is opened again in Chrome, where there is one.
    /// Later pages stay: moving would lose what the site keeps in the browser.
    fn navigate_and_weigh(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let first = self.epoch == 0;
        let mut done = self.op_navigate(obj, timeout_ms)?;
        let light = self.chrome.as_ref().filter(|c| c.is_light());
        let Some(mb) = light
            .and_then(Chrome::browser_pid)
            .and_then(crate::moli::pss_mb)
            .filter(|mb| *mb > crate::moli::limit_mb())
        else {
            return Ok(done);
        };
        if first && crate::cdp::chrome_found() {
            self.fetch_guard_installed = false;
            if let Some(mut c) = self.chrome.take() {
                c.close();
            }
            self.chrome_only = true;
            done = self.op_navigate(obj, timeout_ms)?;
            done.data["movedToChrome"] = json!(true);
        }
        done.data["lightEngineMb"] = json!(mb);
        Ok(done)
    }

    fn op_navigate(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let raw_url = obj
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                EngineError::new("MALFORMED_INPUT", "navigate requires a non-empty \"url\"")
            })?;

        let safe_url = validate_navigation_url(raw_url)?;
        // WAIT-RACE-01 (agent36 P1): a typo'd waitUntil used to
        // silently downgrade to domcontentloaded. Strict enum,
        // validated before any browser state changes. Note:
        // "networkidle" still waits for load only (pending-request
        // counter is parked; docs/SETTLED.md says so honestly).
        let wait_until = parse_wait_until(obj)?;

        self.ensure_ready(timeout_ms)?;
        if self.latency.enabled() && self.launch_marks.first_navigate_dispatch_ns.is_none() {
            self.launch_marks.first_navigate_dispatch_ns = crate::latency::monotonic_ns();
        }
        self.clear_refs();
        self.epoch += 1;
        self.doc_gen += 1;
        self.snapshot.invalidate();
        self.isolated_context_id = None;

        let d_start = Instant::now();
        let status = {
            let chrome = self
                .chrome
                .as_mut()
                .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
            chrome.clear_events();
            // FETCH-01: a redirect hop can be blocked while the
            // Page.navigate call itself is still in flight.
            let blocked_before_nav = chrome.fetch_blocked().main;
            let nav_res = chrome
                .call(
                    "Page.navigate",
                    json!({ "url": safe_url.as_str() }),
                    timeout_ms,
                )
                .map_err(|c| map_cdp_error(&c, "NAVIGATION_FAILED", "Navigation failed"))?;
            if chrome.fetch_blocked().main > blocked_before_nav {
                return Err(EngineError::new(
                    "BUNDLE_NOT_ALLOWED",
                    "Navigation document blocked outside the approved permission bundle",
                ));
            }
            if let Some(err_text) = nav_res.get("errorText").and_then(Value::as_str) {
                if !err_text.is_empty() {
                    return Err(EngineError::new("NAVIGATION_FAILED", "Navigation failed"));
                }
            }
            let nav_frame_id = nav_res
                .get("frameId")
                .and_then(Value::as_str)
                .map(str::to_string);
            let nav_loader_id = nav_res
                .get("loaderId")
                .and_then(Value::as_str)
                .map(str::to_string);

            let remaining = timeout_ms
                .saturating_sub(elapsed_ms(d_start) as u64)
                .max(10);
            // FENCE-01: completion is fenced to this navigation's
            // (frame, loader) via Page.lifecycleEvent; the plain
            // load/domContent events carry no document identity, so
            // a stale document finishing late must not complete this
            // navigate. No loaderId = same-document navigation:
            // completion is navigatedWithinDocument for the same
            // frame + expected destination. Events were cleared
            // before dispatch, but clearing is not an attempt fence:
            // a delayed identical event from an earlier attempt is
            // indistinguishable and would also complete this wait
            // (explicitly ambiguous, Dot review 2026-12-19).
            let lifecycle_name = match wait_until {
                "load" | "networkidle" => "load",
                _ => "DOMContentLoaded",
            };
            let wait_fenced = |chrome: &mut crate::cdp::Chrome, budget_ms: u64| match nav_loader_id
                .as_deref()
            {
                Some(loader) => chrome.wait_lifecycle(
                    nav_frame_id.as_deref(),
                    loader,
                    lifecycle_name,
                    budget_ms,
                ),
                None => chrome.wait_same_document(nav_frame_id.as_deref(), &safe_url, budget_ms),
            };
            if self.bundle_id.is_some() {
                // FETCH-01: a blocked main document may never fire
                // DOMContentLoaded; wait in slices and bail as soon
                // as the guard stops this navigation instead of
                // burning the whole op timeout.
                let deadline = Instant::now() + Duration::from_millis(remaining);
                loop {
                    if chrome.fetch_blocked().main > blocked_before_nav {
                        return Err(EngineError::new(
                            "BUNDLE_NOT_ALLOWED",
                            "Navigation document blocked outside the approved permission bundle",
                        ));
                    }
                    let slice = deadline
                        .saturating_duration_since(Instant::now())
                        .as_millis() as u64;
                    if slice == 0 {
                        return Err(EngineError::new(
                            "NAVIGATION_FAILED",
                            "Timed out waiting for navigation",
                        ));
                    }
                    if wait_fenced(chrome, slice.min(200)).is_ok() {
                        break;
                    }
                }
            } else {
                wait_fenced(chrome, remaining).map_err(|c| {
                    map_cdp_error(&c, "NAVIGATION_FAILED", "Timed out waiting for navigation")
                })?;
            }

            chrome.take_document_status(nav_frame_id.as_deref(), nav_loader_id.as_deref())
        };
        let dispatch_ms = elapsed_ms(d_start);

        let c_start = Instant::now();
        let (final_url, (title_text, title_bytes, title_truncated)) =
            self.get_url_and_title(timeout_ms)?;
        // Track the committed main-frame identity (URL + loaderId)
        // so later click/press reconciliation can prove replacement.
        // Epoch/refs were already invalidated before dispatch.
        match self.main_frame_info(timeout_ms) {
            Ok((frame_url, loader)) => {
                self.sync_page_identity(&frame_url, loader);
            }
            Err(_) => {
                self.current_host = host_from_url(&final_url);
                self.current_url = Some(final_url.clone());
                self.current_loader_id = None;
            }
        }
        if let Some(ref mut chrome) = self.chrome {
            chrome.clear_events();
        }
        // Redirects can land outside the bundle even when the
        // requested URL was declared: fail closed on final host.
        self.authorize_landing()?;
        let confirm_ms = elapsed_ms(c_start);

        Ok(OpSuccess {
            data: json!({
                "url": final_url,
                "status": status.map(Value::from).unwrap_or(Value::Null),
                "title": {
                    "text": title_text,
                    "bytes": title_bytes,
                    "truncated": title_truncated,
                    "untrusted": true,
                },
                "epoch": self.epoch,
            }),
            dispatch_ms,
            confirm_ms,
        })
    }

    fn browse_ready(&mut self, form: bool, timeout: u64) -> Result<(), EngineError> {
        self.ensure_isolated_world(timeout)?;
        if !self.helpers_ready {
            self.call_in_world(&crate::browse::BOOT, vec![], true, false, None, timeout)
                .map_err(|_| {
                    EngineError::new("INTERNAL_ERROR", "Semantic helper initialization failed")
                })?;
            self.helpers_ready = true;
        }
        if form && !self.form_ready {
            self.call_in_world(&crate::browse::INSTALL, vec![], true, false, None, timeout)
                .map_err(|_| {
                    EngineError::new("INTERNAL_ERROR", "Form helper initialization failed")
                })?;
            self.form_ready = true;
        }
        Ok(())
    }

    // Return the sole node directly. No cached selector result can outlive a mutation.
    fn unique_selector(
        &mut self,
        selector: &str,
        timeout: u64,
    ) -> Result<ResolvedTarget, EngineError> {
        let reply = self.call_in_world(
            crate::browse::UNIQUE,
            vec![json!(selector)],
            false,
            false,
            Some(TMP_OBJECT_GROUP),
            timeout,
        )?;
        let value = &reply["result"];
        if let Some(n) = value["value"].as_u64() {
            if n == 0 {
                return Err(EngineError::new(
                    "TARGET_NOT_FOUND",
                    "Target element not found",
                ));
            }
            return Err(EngineError::with_details(
                "AMBIGUOUS_TARGET",
                format!(
                    "Ambiguous target matched {} elements; refine target or use discover ref",
                    n
                ),
                json!({"count":n}),
            ));
        }
        let id = value["objectId"]
            .as_str()
            .filter(|_| value["subtype"] == "node")
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Expected node handle"))?;
        Ok(ResolvedTarget {
            object_id: id.to_owned(),
            owned: true,
        })
    }

    fn observe(
        &mut self,
        obj: &Map<String, Value>,
        timeout: u64,
    ) -> Result<OpSuccess, EngineError> {
        if obj.keys().any(|k| {
            !matches!(
                k.as_str(),
                "op" | "id" | "path" | "since" | "force" | "timeoutMs" | "fields"
            )
        }) || obj.get("force").is_some_and(|v| !v.is_boolean())
            || obj
                .get("since")
                .is_some_and(|v| !v.as_str().is_some_and(|s| s.len() <= 64))
        {
            return Err(EngineError::new("MALFORMED_INPUT", "Invalid observation"));
        }
        if let Some(fields_val) = obj.get("fields") {
            return self.observe_typed_fields(fields_val, obj, timeout);
        }
        static SCRIPT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let script = SCRIPT.get_or_init(|| {
            include_str!("observe.js").replace("__COLLECT__", JS_DISCOVER_ELEMENTS)
        });
        self.ensure_ready(timeout)?;
        // OBSERVE-GRANT-01: re-authorize at the dispatch boundary
        // like discover/extract, so a navigation that commits
        // between the op-start gate and the read cannot turn an
        // observe grant on the declared host into a read of a
        // foreign page's state rows.
        self.reauthorize_before_dispatch("observe", timeout)?;
        let start = Instant::now();
        self.ensure_isolated_world(timeout)?;
        let args = vec![
            obj.get("since").cloned().unwrap_or(Value::Null),
            json!(obj.get("force").and_then(Value::as_bool).unwrap_or(false)),
        ];
        let mut res = if self.observer_ready {
            self.call_in_world(
                "function(s,f){return globalThis.__nxObserve?.(s,f)}",
                args.clone(),
                true,
                false,
                None,
                timeout,
            )?
        } else {
            Value::Null
        };
        if !self.observer_ready {
            res = self.call_in_world(script, args, true, false, None, timeout)?;
        }
        if !res["result"]["value"].is_object() {
            self.observer_ready = false;
            return Err(EngineError::new(
                "INTERNAL_ERROR",
                "Observation unavailable",
            ));
        }
        self.observer_ready = true;
        Ok(OpSuccess {
            data: res["result"]["value"].take(),
            dispatch_ms: elapsed_ms(start),
            confirm_ms: 0.0,
        })
    }

    /// Lane 7 OBSERVE-GRANT: narrow typed observe path gated by an
    /// explicit `observeFields` grant on the approved bundle.
    /// Enforces exact origin, closed field enum, undeclared-field
    /// refusal, document-generation binding (fail closed with no data
    /// returned on change), sensitive-field and hidden-decoy filtering,
    /// and atomic cumulative observe/byte budget debit under flock.
    fn observe_typed_fields(
        &mut self,
        fields_val: &Value,
        obj: &Map<String, Value>,
        timeout: u64,
    ) -> Result<OpSuccess, EngineError> {
        if obj.contains_key("since") || obj.contains_key("force") {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "Typed observe fields cannot be combined with since/force",
            ));
        }
        let requested = parse_observe_fields(fields_val)?;
        if self.bundle_id.is_none() {
            return Err(EngineError::new(
                "BUNDLE_NOT_ALLOWED",
                "Typed observe fields require an approved permission bundle with observeFields",
            ));
        }
        // Fail fast before launching Chrome when we already have a tracked origin.
        if let Some((pre_scheme, pre_host, pre_port)) =
            self.current_url.as_deref().and_then(origin_from_url)
        {
            let pre_bundle = self.load_gate_bundle()?;
            pre_bundle
                .authorize_observe_fields(
                    &pre_scheme,
                    &pre_host,
                    pre_port,
                    &requested,
                    crate::bundle::now_unix(),
                )
                .map_err(|code| {
                    EngineError::new(
                        static_error_code(&code),
                        "Typed observe rejected by bundle observeFields grant",
                    )
                })?;
        }
        self.ensure_ready(timeout)?;
        self.reauthorize_before_dispatch("observe", timeout)?;
        let auth_doc_gen = self.doc_gen;
        let auth_loader = self.current_loader_id.clone();
        let Some((scheme, host, port)) = self.current_url.as_deref().and_then(origin_from_url)
        else {
            return Err(EngineError::new(
                "BUNDLE_NOT_ALLOWED",
                "No authorized page origin for typed observe",
            ));
        };
        let origin_str = if (scheme == "http" && port == 80) || (scheme == "https" && port == 443) {
            format!("{scheme}://{host}")
        } else {
            format!("{scheme}://{host}:{port}")
        };
        let now = crate::bundle::now_unix();
        let bundle = self.load_gate_bundle()?;
        bundle
            .authorize_observe_fields(&scheme, &host, port, &requested, now)
            .map_err(|code| {
                EngineError::new(
                    static_error_code(&code),
                    "Typed observe rejected by bundle observeFields grant",
                )
            })?;

        let start = Instant::now();
        self.ensure_isolated_world(timeout)?;
        let want_names: Vec<&str> = requested.iter().map(|f| f.as_str()).collect();
        let raw = self.call_in_world(
            JS_OBSERVE_FIELDS,
            vec![json!(want_names)],
            true,
            false,
            None,
            timeout,
        )?;
        let value = raw
            .get("result")
            .and_then(|r| r.get("value"))
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Typed observation unavailable"))?;

        // Re-check tab/document generation after read: fail closed with
        // no data returned and no budget debited if the document changed.
        let (live_url, live_loader) = self.main_frame_info(timeout).map_err(|_| {
            EngineError::new(
                "OBSERVE_GENERATION_MISMATCH",
                "Document identity could not be verified after observe read",
            )
        })?;
        let live_origin = origin_from_url(&live_url);
        let sig = self
            .chrome
            .as_ref()
            .map(|c| c.buffered_nav_signal())
            .unwrap_or_default();
        let live_navigated = navigation_detected(
            self.current_url.as_deref(),
            auth_loader.as_deref(),
            &live_url,
            live_loader.as_deref(),
            sig.frame_navigated,
            false,
        );
        let live_doc_gen = if live_navigated {
            self.doc_gen.saturating_add(1)
        } else {
            self.doc_gen
        };
        if live_origin.as_ref() != Some(&(scheme.clone(), host.clone(), port))
            || check_observe_generation(
                auth_doc_gen,
                live_doc_gen,
                auth_loader.as_deref(),
                live_loader.as_deref(),
            )
            .is_err()
        {
            if live_navigated {
                self.note_document_replacement(&live_url, live_loader);
            }
            return Err(EngineError::new(
                "OBSERVE_GENERATION_MISMATCH",
                "Document changed between authorization and observe read; no data returned",
            ));
        }

        // Project ONLY the requested typed fields and redact any registered secrets.
        let mut fields_out = Map::new();
        let want_elements = requested.iter().any(|f| {
            matches!(
                f,
                crate::bundle::ObserveField::Role
                    | crate::bundle::ObserveField::Label
                    | crate::bundle::ObserveField::Text
                    | crate::bundle::ObserveField::ValueOfNonsensitive
            )
        });
        if want_elements {
            let mut out_els: Vec<Value> = Vec::new();
            if let Some(arr) = value.get("elements").and_then(Value::as_array) {
                for item in arr {
                    let Some(src) = item.as_object() else {
                        continue;
                    };
                    let mut row = Map::new();
                    for f in &requested {
                        let key = f.as_str();
                        if matches!(f, crate::bundle::ObserveField::TableRows) {
                            continue;
                        }
                        if let Some(Value::String(s)) = src.get(key) {
                            row.insert(key.to_string(), Value::String(self.secrets.redact(s)));
                        }
                    }
                    if !row.is_empty() {
                        out_els.push(Value::Object(row));
                    }
                }
            }
            fields_out.insert("elements".to_string(), Value::Array(out_els));
        }
        if requested.contains(&crate::bundle::ObserveField::TableRows) {
            let mut out_rows: Vec<Value> = Vec::new();
            if let Some(rows) = value.get("tableRows").and_then(Value::as_array) {
                for row in rows {
                    let Some(cells) = row.as_array() else {
                        continue;
                    };
                    let redacted: Vec<Value> = cells
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|s| Value::String(self.secrets.redact(s)))
                        .collect();
                    if !redacted.is_empty() {
                        out_rows.push(Value::Array(redacted));
                    }
                }
            }
            fields_out.insert("table-rows".to_string(), Value::Array(out_rows));
        }

        let payload_bytes = serde_json::to_vec(&fields_out)
            .map(|v| v.len() as u64)
            .map_err(|_| EngineError::new("INTERNAL_ERROR", "Failed to measure observe bytes"))?;

        let id = self.bundle_id.clone().unwrap_or_default();
        let (rem_observes, rem_bytes) =
            crate::bundle::with_locked_bundles(&self.bundle_path, |bundles| {
                let idx = bundles
                    .iter()
                    .position(|b| b.id == id)
                    .ok_or_else(|| "BUNDLE_NOT_FOUND".to_string())?;
                let chunk_idx =
                    bundles[idx].authorize_observe_fields(&scheme, &host, port, &requested, now)?;
                let rem = bundles[idx].debit_observe(chunk_idx, payload_bytes, now)?;
                let snapshot = bundles[idx].clone();
                Ok((rem, Some(snapshot)))
            })
            .map_err(|code| {
                EngineError::new(
                    static_error_code(&code),
                    "Observe budget rejected typed read",
                )
            })?;

        Ok(OpSuccess {
            data: json!({
                "generation": auth_doc_gen,
                "origin": origin_str,
                "bytes": payload_bytes,
                "remainingObserves": rem_observes,
                "remainingBytes": rem_bytes,
                "requestedFields": want_names,
                "fields": Value::Object(fields_out),
            }),
            dispatch_ms: elapsed_ms(start),
            confirm_ms: 0.0,
        })
    }

    fn op_discover(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let limit = match obj.get("limit") {
            None | Some(Value::Null) => DEFAULT_DISCOVER_LIMIT,
            Some(v) => {
                let n = v
                    .as_u64()
                    .or_else(|| {
                        v.as_f64()
                            .filter(|f| f.is_finite() && *f >= 1.0)
                            .map(|f| f as u64)
                    })
                    .ok_or_else(|| {
                        EngineError::new(
                            "MALFORMED_INPUT",
                            format!(
                                "discover limit must be between 1 and {}",
                                MAX_DISCOVER_LIMIT
                            ),
                        )
                    })?;
                if n < 1 || n > MAX_DISCOVER_LIMIT as u64 {
                    return Err(EngineError::new(
                        "MALFORMED_INPUT",
                        format!(
                            "discover limit must be between 1 and {}",
                            MAX_DISCOVER_LIMIT
                        ),
                    ));
                }
                n as usize
            }
        };
        let delta = match obj.get("delta") {
            None => false,
            Some(Value::Bool(v)) => *v,
            _ => return Err(EngineError::new("MALFORMED_INPUT", "delta must be boolean")),
        };
        let include_hidden = obj
            .get("includeHidden")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let browse = browse_requested(obj)?;
        if browse && include_hidden {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "Semantic capture requires visible targets",
            ));
        }
        self.ensure_ready(timeout_ms)?;
        self.reauthorize_before_dispatch("discover", timeout_ms)?;
        self.clear_refs();
        self.epoch += 1;
        let current_epoch = self.epoch;

        let d_start = Instant::now();
        if browse {
            self.browse_ready(false, timeout_ms)?;
        }
        self.has_ref_group = true;
        // Keep metadata and handles from one synchronous DOM snapshot.
        static PACKED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let script = if browse {
            crate::browse::DISCOVER
        } else {
            PACKED.get_or_init(||format!(
            "function(opts){{const a=({})(opts);a.__nxMeta=JSON.stringify(({}).call(a,opts.maxItems));return a}}",
            JS_DISCOVER_ELEMENTS,JS_COLLECT_DISCOVER_META))
        };
        let array_res = self.call_in_world(
            script,
            vec![json!({ "maxItems": limit, "showHidden": include_hidden, "deep": !browse })],
            false,
            false,
            Some(REF_OBJECT_GROUP),
            timeout_ms,
        )?;
        let array_object_id = array_res
            .get("result")
            .and_then(|r| r.get("objectId"))
            .and_then(Value::as_str)
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Missing discovered array objectId"))?
            .to_string();
        let dispatch_ms = elapsed_ms(d_start);

        let c_start = Instant::now();
        let mut metadata: Option<Value> = None;

        let props_res = {
            let chrome = self
                .chrome
                .as_mut()
                .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
            chrome
                .call(
                    "Runtime.getProperties",
                    json!({
                        "objectId": array_object_id,
                        "ownProperties": true
                    }),
                    timeout_ms,
                )
                .map_err(|c| {
                    map_cdp_error(&c, "INTERNAL_ERROR", "Failed to read element properties")
                })
        };
        // The reference group owns the array until the next discovery.
        let props_val = props_res?;

        let mut index_to_oid: HashMap<usize, String> = HashMap::new();
        if let Some(prop_list) = props_val.get("result").and_then(Value::as_array) {
            for prop in prop_list {
                let name = match prop.get("name").and_then(Value::as_str) {
                    Some(n) => n,
                    None => continue,
                };
                if name == "__nxMeta" {
                    metadata = prop["value"]["value"]
                        .as_str()
                        .and_then(|raw| serde_json::from_str(raw).ok());
                }
                if let Ok(idx) = name.parse::<usize>() {
                    if let Some(oid) = prop
                        .get("value")
                        .and_then(|v| v.get("objectId"))
                        .and_then(Value::as_str)
                    {
                        index_to_oid.insert(idx, oid.to_string());
                    }
                }
            }
        }

        let mut meta_payload = metadata
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Missing semantic metadata"))?;
        let truncated = meta_payload["truncated"].as_bool().unwrap_or(false);
        let Value::Array(metadata_arr) = meta_payload["metadata"].take() else {
            return Err(EngineError::new(
                "INTERNAL_ERROR",
                "Malformed semantic metadata",
            ));
        };
        if metadata_arr.len() > limit || (browse && metadata_arr.len() != index_to_oid.len()) {
            return Err(EngineError::new(
                "INTERNAL_ERROR",
                "Semantic handle mismatch",
            ));
        }
        let mut rows = Vec::with_capacity(metadata_arr.len());
        let mut oids = Vec::with_capacity(metadata_arr.len());
        let mut tokens: Vec<Option<u64>> = Vec::with_capacity(metadata_arr.len());
        let mut issued_fields: Vec<IssuedFields> = Vec::with_capacity(metadata_arr.len());
        let mut dest_budget = MAX_DISCOVERY_DESTINATION_BYTES;
        for (i, meta) in metadata_arr.iter().enumerate() {
            let oid = match index_to_oid.remove(&i) {
                Some(o) => o,
                None => continue,
            };
            oids.push(oid);
            // DIFF-03: internal node token, aligned with rows.
            // Deliberately not copied into the client row below.
            tokens.push(meta.get("tok").and_then(Value::as_u64));
            let raw_name = meta.get("name").and_then(Value::as_str).unwrap_or("");
            let label_text = element_label(raw_name, &self.secrets);
            let raw_id = meta.get("id").and_then(Value::as_str);
            let safe_id = raw_id
                .map(|s| Value::String(self.secrets.redact(s)))
                .unwrap_or(Value::Null);
            // REF-REVALIDATE-01: remember the fields this ref is
            // issued with (href/formaction internal only).
            let meta_str = |k: &str| meta.get(k).and_then(Value::as_str).map(str::to_string);
            issued_fields.push(IssuedFields {
                tag: meta_str("tag"),
                type_: meta_str("type"),
                role: meta_str("role"),
                id: meta_str("id"),
                label: label_text.clone(),
                disabled: meta
                    .get("disabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                href: apply_destination_budget(
                    DestinationState::from_value(meta.get("href")),
                    &mut dest_budget,
                ),
                formaction: apply_destination_budget(
                    DestinationState::from_value(meta.get("formaction")),
                    &mut dest_budget,
                ),
                browse,
            });
            rows.push(json!({
                "tag": meta.get("tag").cloned().unwrap_or(Value::Null),
                "type": meta.get("type").cloned().unwrap_or(Value::Null),
                "role": meta.get("role").cloned().unwrap_or(Value::Null),
                "id": safe_id,
                "label": label_text,
                "disabled": meta.get("disabled").and_then(Value::as_bool).unwrap_or(false),
            }));
        }
        let title = sanitize_page_text_with(
            meta_payload
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or(""),
            120,
            true,
            &self.secrets,
        )
        .0;
        let focus_index = meta_payload
            .get("focusIndex")
            .and_then(Value::as_i64)
            .filter(|i| *i >= 0)
            .map(|i| i as usize);
        let raw_url = meta_payload
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("");
        let sanitized_url = sanitize_observation_url(raw_url);
        let current_url = self.secrets.redact(&sanitized_url);
        // Keep tracked page identity in step with the document just
        // read (discover already bumped epoch/cleared refs itself).
        match self.main_frame_info(timeout_ms) {
            Ok((frame_url, loader)) => self.sync_page_identity(&frame_url, loader),
            Err(_) => {
                self.current_host = host_from_url(&sanitized_url);
                self.current_url = Some(sanitized_url);
            }
        }
        if delta {
            let world = self
                .isolated_context_id
                .ok_or_else(|| EngineError::new("STALE_REF", "Document changed"))?;
            let count = rows.len();
            let (patch, refs) = self.snapshot.update(
                crate::ir::DiffInput {
                    world,
                    limit: if browse {
                        limit + MAX_DISCOVER_LIMIT
                    } else {
                        limit
                    },
                    hidden: include_hidden,
                    revision: current_epoch,
                    rows,
                    tokens,
                    url: &current_url,
                    title: &title,
                    focus_index,
                },
                &mut self.last_ref_num,
            );
            for ((ref_id, oid), issued) in refs.into_iter().zip(oids).zip(issued_fields) {
                self.ref_map.insert(
                    ref_id,
                    RefEntry {
                        object_id: oid,
                        epoch: current_epoch,
                        issued: Some(issued),
                    },
                );
            }
            return Ok(OpSuccess {
                data: json!({"epoch":current_epoch,"count":count,"truncated":truncated,"delta":patch}),
                dispatch_ms,
                confirm_ms: elapsed_ms(c_start),
            });
        }
        self.snapshot.invalidate();
        let mut elements = Vec::with_capacity(rows.len());
        for ((row, oid), issued) in rows.into_iter().zip(oids).zip(issued_fields) {
            self.last_ref_num += 1;
            let ref_id = format!("e{}", self.last_ref_num);
            self.ref_map.insert(
                ref_id.clone(),
                RefEntry {
                    object_id: oid,
                    epoch: current_epoch,
                    issued: Some(issued),
                },
            );
            let mut el = row;
            el["ref"] = json!(ref_id);
            elements.push(el);
        }
        let confirm_ms = elapsed_ms(c_start);
        Ok(OpSuccess {
            data: json!({
                "epoch": current_epoch,
                "url": current_url,
                "title": title,
                "count": elements.len(),
                "truncated": truncated,
                "elements": elements,
            }),
            dispatch_ms,
            confirm_ms,
        })
    }

    fn was_issued_ref(&self, ref_id: &str) -> bool {
        if let Some(rest) = ref_id.strip_prefix('e') {
            if !rest.is_empty()
                && rest.bytes().all(|b| b.is_ascii_digit())
                && !rest.starts_with('0')
            {
                if let Ok(num) = rest.parse::<u64>() {
                    return num <= self.last_ref_num;
                }
            }
        }
        false
    }

    fn resolve_target(
        &mut self,
        target: &TargetSpec,
        timeout_ms: u64,
    ) -> Result<ResolvedTarget, EngineError> {
        #[cfg(test)]
        let _span = timeline::span("resolve");
        match target {
            TargetSpec::Ref(ref_id) => {
                let entry = match self.ref_map.get(ref_id) {
                    Some(e) => e.clone(),
                    None => {
                        if self.was_issued_ref(ref_id) {
                            return Err(EngineError::with_details(
                                "STALE_REF",
                                format!("Reference \"{}\" is stale", ref_id),
                                json!({ "ref": ref_id, "epoch": self.epoch }),
                            ));
                        }
                        return Err(EngineError::with_details(
                            "UNKNOWN_REF",
                            format!("Unknown reference \"{}\"", ref_id),
                            json!({ "ref": ref_id }),
                        ));
                    }
                };
                if entry.epoch != self.epoch {
                    return Err(EngineError::with_details(
                        "STALE_REF",
                        format!("Reference \"{}\" belongs to old epoch", ref_id),
                        json!({
                            "ref": ref_id,
                            "refEpoch": entry.epoch,
                            "currentEpoch": self.epoch,
                        }),
                    ));
                }

                // REF-REVALIDATE-01: one act-time read proves both
                // connectedness and that the observed fields still
                // match the fields this ref was issued with. A node
                // identity (DIFF-03) says *which* node; it does not
                // say the node still is what the agent approved.
                let reval = match self.call_on_object(
                    &entry.object_id,
                    JS_REVALIDATE,
                    vec![],
                    true,
                    timeout_ms,
                ) {
                    Ok(v) => v
                        .get("result")
                        .and_then(|r| r.get("value"))
                        .cloned()
                        .unwrap_or(Value::Null),
                    Err(e)
                        if e.code == "TIMEOUT"
                            || e.code == "BROWSER_UNAVAILABLE"
                            || e.code == "SESSION_CLOSED" =>
                    {
                        return Err(e);
                    }
                    Err(_) => Value::Null,
                };
                let connected = reval
                    .get("connected")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);

                if !connected {
                    self.ref_map.remove(ref_id);
                    self.release_object(&entry.object_id);
                    return Err(EngineError::with_details(
                        "STALE_REF",
                        format!("Reference \"{}\" is detached from DOM", ref_id),
                        json!({ "ref": ref_id }),
                    ));
                }

                if let Some(issued) = &entry.issued {
                    let raw_name = reval.get("name").and_then(Value::as_str).unwrap_or("");
                    let cur_label = element_label(raw_name, &self.secrets);
                    let changed = changed_fields(issued, &reval, &cur_label);
                    if !changed.is_empty() {
                        return Err(EngineError::with_details(
                            "REF_CHANGED",
                            format!(
                                "Reference \"{}\" no longer matches the element it was issued for ({} changed); re-discover and re-decide before acting",
                                ref_id,
                                changed.join(", ")
                            ),
                            ref_changed_details_for(ref_id, issued, &reval, &changed),
                        ));
                    }
                }

                Ok(ResolvedTarget {
                    object_id: entry.object_id,
                    owned: false,
                })
            }
            TargetSpec::Selector(sel) => self.unique_selector(sel, timeout_ms),
            TargetSpec::Text(txt) => {
                self.resolve_query_target(json!({ "kind": "text", "text": txt }), timeout_ms)
            }
            TargetSpec::Role { role, name } => self.resolve_query_target(
                json!({ "kind": "role", "role": role, "name": name }),
                timeout_ms,
            ),
        }
    }

    fn resolve_query_target(
        &mut self,
        spec: Value,
        timeout_ms: u64,
    ) -> Result<ResolvedTarget, EngineError> {
        let arr_res = self.call_in_world(
            JS_RESOLVE_TARGET_LIST,
            vec![spec],
            false,
            false,
            Some(TMP_OBJECT_GROUP),
            timeout_ms,
        )?;
        let arr_oid = arr_res
            .get("result")
            .and_then(|r| r.get("objectId"))
            .and_then(Value::as_str)
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Missing target list objectId"))?
            .to_string();

        let len_res = self.call_on_object(&arr_oid, JS_ARRAY_LEN, vec![], true, timeout_ms);
        let count = match len_res {
            Ok(v) => v
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
            Err(e) => {
                self.release_object(&arr_oid);
                return Err(e);
            }
        };

        if count == 0 {
            self.release_object(&arr_oid);
            return Err(EngineError::new(
                "TARGET_NOT_FOUND",
                "Target element not found",
            ));
        }
        if count > 1 {
            self.release_object(&arr_oid);
            return Err(EngineError::with_details(
                "AMBIGUOUS_TARGET",
                format!(
                    "Ambiguous target matched {} elements; refine target or use discover ref",
                    count
                ),
                json!({ "count": count }),
            ));
        }

        let props_res = {
            let chrome = self
                .chrome
                .as_mut()
                .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
            chrome
                .call(
                    "Runtime.getProperties",
                    json!({ "objectId": arr_oid, "ownProperties": true }),
                    timeout_ms,
                )
                .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Failed to read target element"))
        };
        self.release_object(&arr_oid);
        let props = props_res?;

        let el_oid = props
            .get("result")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter().find_map(|p| {
                    if p.get("name").and_then(Value::as_str) == Some("0") {
                        p.get("value")
                            .and_then(|v| v.get("objectId"))
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    } else {
                        None
                    }
                })
            })
            .ok_or_else(|| {
                EngineError::new(
                    "TARGET_NOT_FOUND",
                    "Target element vanished before acquisition",
                )
            })?;

        Ok(ResolvedTarget {
            object_id: el_oid,
            owned: true,
        })
    }

    /// FALSE-CLICK-01 helpers shared by op_click_inner and op_pay.
    fn dispatch_mouse(
        &mut self,
        evt_type: &str,
        x: f64,
        y: f64,
        timeout_ms: u64,
    ) -> Result<(), EngineError> {
        let chrome = self
            .chrome
            .as_mut()
            .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
        let mut params = json!({
            "type": evt_type,
            "x": x,
            "y": y,
            "button": if evt_type == "mouseMoved" { "none" } else { "left" },
        });
        if evt_type != "mouseMoved" {
            if let Some(m) = params.as_object_mut() {
                m.insert("clickCount".to_string(), json!(1));
            }
        }
        chrome
            .call("Input.dispatchMouseEvent", params, timeout_ms)
            .map(|_| ())
            .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Failed to dispatch mouse event"))
    }

    /// The light engine finds what lies under a point without looking at
    /// `clip-path` or at 3D turns, so a button that nobody sees looks usable.
    fn weak_hits(&self) -> bool {
        self.chrome.as_ref().is_some_and(Chrome::is_light)
    }

    fn click_hit_ok(&mut self, object_id: &str, x: f64, y: f64, timeout_ms: u64) -> bool {
        self.call_on_object(
            object_id,
            JS_CLICK_HIT_CHECK,
            vec![json!(x), json!(y), json!(self.weak_hits())],
            true,
            timeout_ms,
        )
        .is_ok_and(|h| h["result"]["value"] == true)
    }

    /// Closed-shadow gate: when the hit element could host an
    /// author closed shadow root, JS cannot verify what inside it
    /// receives the click, so ask CDP (DOM.describeNode pierce).
    /// A closed root at the click point fails closed. Any CDP
    /// failure also fails closed — unverifiable is not clickable.
    fn click_closed_shadow_blocked(&mut self, object_id: &str, timeout_ms: u64) -> bool {
        let el_oid = match self.call_on_object(
            object_id,
            JS_CLICK_CLOSED_CHECK_TARGET,
            vec![],
            false,
            timeout_ms,
        ) {
            Ok(res) => res
                .get("result")
                .and_then(|r| r.get("objectId"))
                .and_then(Value::as_str)
                .map(str::to_string),
            Err(_) => return true,
        };
        let Some(el_oid) = el_oid else {
            return false;
        };
        let blocked = (|| -> Option<bool> {
            let chrome = self.chrome.as_mut()?;
            // describeNode by objectId directly: DOM.requestNode
            // nodeIds are only assigned after DOM.getDocument,
            // which this engine never calls.
            let desc = chrome
                .call(
                    "DOM.describeNode",
                    json!({ "objectId": el_oid, "depth": 1, "pierce": true }),
                    timeout_ms,
                )
                .ok()?;
            Some(describe_node_has_closed_shadow(desc.get("node")?))
        })()
        .unwrap_or(true);
        if el_oid != object_id {
            self.release_object(&el_oid);
        }
        blocked
    }

    /// Read + disarm the delivery watch. None = unreadable (no
    /// watch, context destroyed by navigation, or CDP failure);
    /// the verdict function decides what that may mean.
    fn read_click_watch(&mut self, object_id: &str, timeout_ms: u64) -> Option<Value> {
        let res = self
            .call_on_object(object_id, JS_CLICK_WATCH_READ, vec![], true, timeout_ms)
            .ok()?;
        let val = res.get("result")?.get("value")?.clone();
        if val.is_object() {
            Some(val)
        } else {
            None
        }
    }

    fn op_click(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let target = normalize_target(extract_target_value(obj)?)?;
        self.ensure_ready(timeout_ms)?;
        let resolved = self.resolve_target(&target, timeout_ms)?;

        let epoch_before = self.epoch;
        let reauth = self.reauthorize_before_dispatch("click", timeout_ms);
        if reauth.is_err() || self.epoch != epoch_before {
            if resolved.owned {
                self.release_object(&resolved.object_id);
            }
            reauth?;
            return Err(EngineError::new(
                "STALE_REF",
                "Document changed before click dispatch",
            ));
        }
        let result = self.op_click_inner(&resolved.object_id, timeout_ms);
        if resolved.owned {
            self.release_object(&resolved.object_id);
        }
        result
    }

    fn op_click_inner(
        &mut self,
        object_id: &str,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let d_start = Instant::now();
        let prep = self.call_on_object(object_id, JS_PREPARE_CLICK, vec![], true, timeout_ms)?;
        let prep_val = prep
            .get("result")
            .and_then(|r| r.get("value"))
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Failed to inspect click target"))?;

        if !prep_val.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            let reason = prep_val
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("unavailable");
            return Err(EngineError::new(
                if reason == "detached" {
                    "STALE_REF"
                } else {
                    "TARGET_NOT_FOUND"
                },
                format!("Target cannot be clicked ({})", reason),
            ));
        }

        let x = prep_val.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let y = prep_val.get("y").and_then(Value::as_f64).unwrap_or(0.0);
        let nav_likely = prep_val
            .get("navLikely")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        // Only post-dispatch CDP events may signal this click's
        // navigation during reconciliation.
        let fetch_blocked_before = self.fetch_blocked_main();
        if let Some(ref mut chrome) = self.chrome {
            chrome.clear_events();
        }
        // FALSE-CLICK-01: identical verified dispatch in plain,
        // bundle, and policy modes. Prep armed the delivery watch;
        // mouseMoved runs first so mousemove mutations are visible
        // to the pre-press hit-check; the closed-shadow gate fails
        // closed where JS cannot verify the inner hit; after the
        // press, a recheck catches mousedown mutations before the
        // release. Policy mode additionally requires safe_page and
        // keeps the HANDOFF_REQUIRED contract; plain/bundle get
        // honest CLICK_BLOCKED / CLICK_NOT_DELIVERED codes.
        let policy_mode = self.policy.is_some();
        let blocked_code = if policy_mode {
            "HANDOFF_REQUIRED"
        } else {
            "CLICK_BLOCKED"
        };
        self.dispatch_mouse("mouseMoved", x, y, timeout_ms)?;
        let hit_ok = self.click_hit_ok(object_id, x, y, timeout_ms)
            && (!policy_mode || self.safe_page(timeout_ms));
        if !hit_ok {
            let _ = self.read_click_watch(object_id, timeout_ms);
            return Err(EngineError::new(
                blocked_code,
                "Target is covered, invisible, disabled, or changed before press; click not dispatched",
            ));
        }
        if self.click_closed_shadow_blocked(object_id, timeout_ms) {
            let _ = self.read_click_watch(object_id, timeout_ms);
            return Err(EngineError::new(
                blocked_code,
                "Target hit element hosts a closed shadow root; inner click recipient cannot be verified",
            ));
        }
        self.dispatch_mouse("mousePressed", x, y, timeout_ms)?;
        let recheck = self
            .call_on_object(
                object_id,
                JS_CLICK_RECHECK,
                vec![json!(x), json!(y), json!(self.weak_hits())],
                true,
                timeout_ms,
            )
            .ok()
            .and_then(|res| res.get("result")?.get("value").cloned());
        let down_verified = recheck
            .as_ref()
            .and_then(|v| v.get("down"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
            >= 1;
        let recheck_hit = recheck
            .as_ref()
            .and_then(|v| v.get("hit"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        // Release always, even when the recheck failed, so the
        // page is never left with a stuck pressed button; the
        // delivery verdict below decides what may be reported.
        self.dispatch_mouse("mouseReleased", x, y, timeout_ms)?;
        let watch = self.read_click_watch(object_id, timeout_ms);
        let dispatch_ms = elapsed_ms(d_start);

        let c_start = Instant::now();
        // CLICK-01: isConnected + getFrameTree ek pipeline batch —
        // pehle do sequential roundtrip the. Chrome same session par
        // kram se chalata hai, beech ke nav events buffer hote hain,
        // aur reconcile ki saari safety logic waisi hi rehti hai.
        // Batch fail ho toh purana raasta: connected=false maan kar
        // reconcile khud probe karega (fail-closed, guess nahi).
        let (still_connected, prefetched) = match self.chrome.as_mut() {
            Some(chrome) => match chrome.call_batch(
                &[
                    (
                        "Runtime.callFunctionOn",
                        json!({
                            "awaitPromise": false,
                            "objectId": object_id,
                            "functionDeclaration": JS_IS_CONNECTED,
                            "arguments": [],
                            "returnByValue": true,
                        }),
                    ),
                    ("Page.getFrameTree", json!({})),
                ],
                timeout_ms,
            ) {
                Ok(mut rs) => {
                    let connected = rs
                        .first()
                        .and_then(|v| v.get("result")?.get("value")?.as_bool())
                        .unwrap_or(false);
                    let frame = rs.get_mut(1).and_then(|t| parse_main_frame(t));
                    (connected, frame)
                }
                Err(_) => (false, None),
            },
            None => (false, None),
        };
        // Observe the actual post-click document: update the tracked
        // host and, on navigation, bump epoch + clear refs so the
        // next op authorizes against the new page, never the old.
        let (url, navigated) = self.reconcile_after_action_prefetched(
            timeout_ms,
            nav_likely,
            !still_connected,
            fetch_blocked_before,
            prefetched,
        )?;
        if navigated {
            self.authorize_landing()?;
        }
        let confirm_ms = elapsed_ms(c_start);

        // FALSE-CLICK-01: dispatch is not delivery. Only a trusted
        // click recorded on the target (or a navigation after a
        // verified trusted mousedown, flagged unverified) may
        // report clicked:true.
        let verdict = click_delivery_verdict(watch.as_ref(), down_verified, navigated);
        if verdict == ClickDelivery::NotDelivered {
            return Err(EngineError::with_details(
                if policy_mode {
                    "HANDOFF_REQUIRED"
                } else {
                    "CLICK_NOT_DELIVERED"
                },
                "Click was dispatched but no trusted click event reached the target",
                json!({
                    "navigated": navigated,
                    "url": url,
                    "epoch": self.epoch,
                    "downVerified": down_verified,
                    "recheckHit": recheck_hit,
                }),
            ));
        }

        Ok(OpSuccess {
            data: json!({
                "clicked": true,
                "deliveryVerified": verdict == ClickDelivery::Verified,
                "stillConnected": still_connected,
                "url": url,
                "navigated": navigated,
                "epoch": self.epoch,
            }),
            dispatch_ms,
            confirm_ms,
        })
    }

    fn op_fill(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        // SECRET-01: fill takes either an agent-known `value` or a
        // `secretRef` the agent cannot read. Both together is
        // malformed. A secretRef resolves against the tracked host
        // before Chrome launches (fail-closed), and again against
        // the live-refreshed host at the dispatch boundary.
        let secret_ref = obj
            .get("secretRef")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let has_value = obj.get("value").map(|v| !v.is_null()).unwrap_or(false);
        if secret_ref.is_some() && has_value {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "fill takes either \"value\" or \"secretRef\", not both",
            ));
        }
        let value = if let Some(id) = &secret_ref {
            let host = self.current_host.clone().ok_or_else(|| {
                EngineError::new(
                    "SECRET_HOST_MISMATCH",
                    "Secret fill needs a navigated page host",
                )
            })?;
            match crate::secret::get_for_fill(&self.secrets_dir, id, &host) {
                Ok(v) => {
                    if v.chars().count() < 4 {
                        crate::secret::audit(
                            &self.secrets_dir,
                            id,
                            &host,
                            "rejected:SECRET_VALUE_TOO_SHORT",
                        );
                        return Err(EngineError::new(
                            "SECRET_VALUE_TOO_SHORT",
                            "Secret fill refused: value must be at least 4 characters",
                        ));
                    }
                    v
                }
                Err(code) => {
                    crate::secret::audit(&self.secrets_dir, id, &host, &format!("rejected:{code}"));
                    return Err(EngineError::new(
                        static_error_code(&code),
                        "Secret fill refused",
                    ));
                }
            }
        } else {
            let raw_val = obj.get("value").ok_or_else(|| {
                EngineError::new(
                    "MALFORMED_INPUT",
                    "fill requires \"value\" or \"secretRef\"",
                )
            })?;
            value_to_string(raw_val)
        };
        let target = normalize_target(extract_target_value(obj)?)?;

        let browse = browse_requested(obj)?;
        self.ensure_ready(timeout_ms)?;
        if self.policy.is_some() {
            self.chrome
                .as_mut()
                .unwrap()
                .call("Page.bringToFront", json!({}), timeout_ms)
                .map_err(|_| EngineError::new("HANDOFF_REQUIRED", "Unable to activate page"))?;
        }
        if browse {
            self.browse_ready(true, timeout_ms)?;
        }
        // FILL-01 fast path: selector + non-empty value, bina
        // bundle/policy/browse/secret ke. Resolve+prepare ek turn,
        // insert+confirm ek pipelined batch, release detached —
        // 5 sequential turn ki jagah 2. Bundle/policy par purana
        // raasta hi hai kyunki wahan reauth/hit-check ka kram
        // suraksha ka hissa hai; secret fill bhi sequential hai.
        if secret_ref.is_none()
            && !browse
            && self.policy.is_none()
            && self.bundle_id.is_none()
            && !value.is_empty()
        {
            if let TargetSpec::Selector(sel) = &target {
                let d_start = Instant::now();
                let reply = self.call_in_world(
                    JS_UNIQUE_PREPARE_FILL,
                    vec![json!(sel)],
                    false,
                    false,
                    Some(TMP_OBJECT_GROUP),
                    timeout_ms,
                )?;
                // A date and its like go the slower way below.
                if reply["result"]["value"] != "typed_value" {
                    let object_id = parse_unique_prepare(&reply["result"])?;
                    let result = self
                        .fill_dispatch_confirm(&object_id, &value, true, timeout_ms)
                        .and_then(|(_batch_ms, confirm_ms, confirmed, actual_len)| {
                            let expected_len = value.encode_utf16().count() as u64;
                            if !confirmed {
                                return Err(EngineError::with_details(
                                    "ASSERTION_FAILED",
                                    "Fill confirmation mismatch",
                                    json!({
                                        "expectedLength": expected_len,
                                        "actualLength": actual_len,
                                    }),
                                ));
                            }
                            Ok(OpSuccess {
                                data: json!({
                                    "filled": true,
                                    "confirmed": true,
                                    "length": expected_len,
                                }),
                                dispatch_ms: elapsed_ms(d_start) - confirm_ms,
                                confirm_ms,
                            })
                        });
                    self.release_object(&object_id);
                    return result.map_err(|mut err| {
                        err.message = redact_secret(&err.message, &value);
                        err
                    });
                }
            }
        }
        let resolved = self.resolve_target(&target, timeout_ms)?;

        // The lookup may itself have observed a document replacement.
        if browse && !self.form_ready {
            if resolved.owned {
                self.release_object(&resolved.object_id);
            }
            return Err(EngineError::new(
                "STALE_REF",
                "Document changed before fill",
            ));
        }
        let epoch_before = self.epoch;
        let reauth = self.reauthorize_before_dispatch("fill", timeout_ms);
        if reauth.is_err() || self.epoch != epoch_before {
            if resolved.owned {
                self.release_object(&resolved.object_id);
            }
            reauth?;
            return Err(EngineError::new(
                "STALE_REF",
                "Document changed before fill dispatch",
            ));
        }
        let result = if let Some(id) = &secret_ref {
            // Authoritative re-resolution at the dispatch boundary:
            // refresh the live host (a JS navigation may have moved
            // the page since the pre-check) and re-verify the
            // binding before any text is inserted.
            let resolved_value = (|| -> Result<String, EngineError> {
                if self.chrome.is_some() {
                    self.refresh_live_host(timeout_ms)?;
                }
                if self.epoch != epoch_before {
                    return Err(EngineError::new(
                        "STALE_REF",
                        "Document changed before secret fill dispatch",
                    ));
                }
                let host = self.current_host.clone().ok_or_else(|| {
                    EngineError::new(
                        "SECRET_HOST_MISMATCH",
                        "Secret fill needs a navigated page host",
                    )
                })?;
                crate::secret::get_for_fill(&self.secrets_dir, id, &host).map_err(|code| {
                    crate::secret::audit(&self.secrets_dir, id, &host, &format!("rejected:{code}"));
                    EngineError::new(static_error_code(&code), "Secret fill refused")
                })
            })();
            match resolved_value {
                Ok(v) => {
                    let host = self.current_host.clone().unwrap_or_default();
                    if v.chars().count() < 4 {
                        crate::secret::audit(
                            &self.secrets_dir,
                            id,
                            &host,
                            "rejected:SECRET_VALUE_TOO_SHORT",
                        );
                        Err(EngineError::new(
                            "SECRET_VALUE_TOO_SHORT",
                            "Secret fill refused: value must be at least 4 characters",
                        ))
                    } else {
                        // T2: register in memory strictly before dispatch
                        // (covers failed fills and survives reset).
                        let _ = self.secrets.register(&v);
                        let inner = self.op_fill_secret_inner(&resolved.object_id, &v, timeout_ms);
                        let outcome = if inner.is_ok() {
                            "filled".to_string()
                        } else {
                            "failed".to_string()
                        };
                        crate::secret::audit(&self.secrets_dir, id, &host, &outcome);
                        inner.map(|mut ok| {
                            if let Some(map) = ok.data.as_object_mut() {
                                map.insert("secretRef".into(), json!(id));
                            }
                            ok
                        })
                    }
                }
                Err(e) => Err(e),
            }
        } else {
            self.op_fill_inner(&resolved.object_id, &value, browse, timeout_ms)
        };
        if resolved.owned {
            self.release_object(&resolved.object_id);
        }
        result.map_err(|mut err| {
            err.message = redact_secret(&err.message, &value);
            err
        })
    }

    fn op_fill_inner(
        &mut self,
        object_id: &str,
        value: &str,
        browse: bool,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let d_start = Instant::now();
        let prep = self.call_on_object(
            object_id,
            if browse {
                crate::browse::PREPARE
            } else {
                JS_PREPARE_FILL
            },
            vec![],
            true,
            timeout_ms,
        )?;
        let prep_val = prep
            .get("result")
            .and_then(|r| r.get("value"))
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Failed to prepare fill target"))?;

        if !prep_val.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            let reason = prep_val
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("unavailable");
            if reason == "typed_value" {
                return self.fill_typed(object_id, value, timeout_ms);
            }
            return Err(fill_prepare_error(reason));
        }

        let had_text = prep_val
            .get("hadText")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if self.policy.is_some() {
            let focused=self.call_on_object(object_id,
                "function(){return document.hasFocus() && this.isConnected && document.activeElement===this && !this.matches(':disabled,[readonly],[type=password i],[autocomplete*=one-time-code i]')}",
                vec![],true,timeout_ms)?;
            if focused["result"]["value"] != true || !self.safe_page(timeout_ms) {
                return Err(EngineError::new(
                    "HANDOFF_REQUIRED",
                    "Field changed before input",
                ));
            }
        }

        let (batch_ms, confirm_ms, confirmed, actual_len) =
            self.fill_dispatch_confirm(object_id, value, had_text, timeout_ms)?;
        let dispatch_ms = elapsed_ms(d_start) - confirm_ms;
        let _ = batch_ms;

        let expected_len = value.encode_utf16().count() as u64;
        if !confirmed {
            return Err(EngineError::with_details(
                "ASSERTION_FAILED",
                "Fill confirmation mismatch",
                json!({
                    "expectedLength": expected_len,
                    "actualLength": actual_len,
                }),
            ));
        }

        Ok(OpSuccess {
            data: json!({
                "filled": true,
                "confirmed": true,
                "length": expected_len,
            }),
            dispatch_ms,
            confirm_ms,
        })
    }

    /// FILL-01: dispatch (insertText ya Backspace jodi) aur confirm
    /// ek hi pipelined batch mein — pehle ye 2-3 sequential CDP
    /// turn the. Confirm ab bhi har fill par exact value verify
    /// karta hai; batch wala confirm mismatch/exception de toh ek
    /// sequential re-confirm hota hai, tab jaakar ASSERTION_FAILED.
    /// Matlab ordering ki koi bhi gadbad accuracy nahi kha sakti —
    /// galat confirm kabhi success nahi banta, sirf ek extra turn
    /// lagta hai. Lautata hai (batch_ms, confirm_ms, confirmed,
    /// actual_len); confirm_ms sirf fallback re-confirm ka samay
    /// hai, pipelined confirm batch ke andar hai.
    fn fill_dispatch_confirm(
        &mut self,
        object_id: &str,
        value: &str,
        had_text: bool,
        timeout_ms: u64,
    ) -> Result<(f64, f64, bool, u64), EngineError> {
        let confirm_params = object_call_params(
            object_id,
            JS_CONFIRM_FILL,
            vec![Value::String(value.to_string())],
            true,
        );
        let mut cmds: Vec<(&str, Value)> = Vec::new();
        if value.is_empty() && had_text {
            for evt_type in ["keyDown", "keyUp"] {
                cmds.push((
                    "Input.dispatchKeyEvent",
                    json!({
                        "type": evt_type,
                        "key": "Backspace",
                        "code": "Backspace",
                        "windowsVirtualKeyCode": 8,
                    }),
                ));
            }
        } else if !value.is_empty() {
            cmds.push(("Input.insertText", json!({ "text": value })));
        }
        if cmds.is_empty() {
            // Kuch dispatch hi nahi hua (khaali value, khaali field):
            // confirm akela sequential, purana raasta.
            let c_start = Instant::now();
            let (confirmed, actual_len) = self.fill_confirm_once(object_id, value, timeout_ms)?;
            return Ok((0.0, elapsed_ms(c_start), confirmed, actual_len));
        }
        cmds.push(("Runtime.callFunctionOn", confirm_params));
        let b_start = Instant::now();
        let results = {
            let chrome = self
                .chrome
                .as_mut()
                .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
            chrome
                .call_batch(&cmds, timeout_ms)
                .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Failed to insert text"))?
        };
        let batch_ms = elapsed_ms(b_start);
        let conf_res = results.last().cloned().unwrap_or(Value::Null);
        let parsed = if conf_res.get("exceptionDetails").is_some() {
            None
        } else {
            conf_res
                .get("result")
                .and_then(|r| r.get("value"))
                .map(|v| {
                    (
                        v.get("confirmed").and_then(Value::as_bool).unwrap_or(false),
                        v.get("actualLength").and_then(Value::as_u64).unwrap_or(0),
                    )
                })
        };
        match parsed {
            Some((true, actual_len)) => Ok((batch_ms, 0.0, true, actual_len)),
            _ => {
                // Mismatch ya exception: ek sequential re-confirm.
                // Insert asal mein laga ho toh ye pass hoga; sach
                // mein mismatch ho toh wahi purana ASSERTION_FAILED.
                let c_start = Instant::now();
                let (confirmed, actual_len) =
                    self.fill_confirm_once(object_id, value, timeout_ms)?;
                Ok((batch_ms, elapsed_ms(c_start), confirmed, actual_len))
            }
        }
    }

    fn fill_confirm_once(
        &mut self,
        object_id: &str,
        value: &str,
        timeout_ms: u64,
    ) -> Result<(bool, u64), EngineError> {
        let conf_res = self.call_on_object(
            object_id,
            JS_CONFIRM_FILL,
            vec![Value::String(value.to_string())],
            true,
            timeout_ms,
        )?;
        let conf_val = conf_res
            .get("result")
            .and_then(|r| r.get("value"))
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Missing fill confirmation"))?;
        Ok((
            conf_val
                .get("confirmed")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            conf_val
                .get("actualLength")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        ))
    }

    /// SECRET-01 inner fill: sensitive targets only, insertion via
    /// Input.insertText (the value never becomes a JS argument),
    /// confirmation by length only. The reply carries no value.
    fn op_fill_secret_inner(
        &mut self,
        object_id: &str,
        value: &str,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let d_start = Instant::now();
        let prep =
            self.call_on_object(object_id, JS_PREPARE_SECRET_FILL, vec![], true, timeout_ms)?;
        let prep_val = prep
            .get("result")
            .and_then(|r| r.get("value"))
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Failed to prepare fill target"))?;
        if !prep_val.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            let reason = prep_val
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("unavailable");
            return Err(match reason {
                "not_sensitive" => EngineError::new(
                    "SECRET_TARGET_NOT_SENSITIVE",
                    "Secret fill target is not a password or one-time-code field",
                ),
                "detached" => EngineError::new("STALE_REF", "Target cannot be filled (detached)"),
                other => EngineError::new(
                    "UNSUPPORTED_OP",
                    format!("Target cannot be filled ({other})"),
                ),
            });
        }
        let had_text = prep_val
            .get("hadText")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        {
            let chrome = self
                .chrome
                .as_mut()
                .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
            if had_text {
                for evt_type in ["keyDown", "keyUp"] {
                    chrome
                        .call(
                            "Input.dispatchKeyEvent",
                            json!({
                                "type": evt_type,
                                "key": "Backspace",
                                "code": "Backspace",
                                "windowsVirtualKeyCode": 8,
                            }),
                            timeout_ms,
                        )
                        .map_err(|c| {
                            map_cdp_error(&c, "INTERNAL_ERROR", "Failed to clear input")
                        })?;
                }
            }
            let secrets = &mut self.secrets;
            let chrome = self
                .chrome
                .as_mut()
                .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
            register_secret_before_insert(secrets, value, |_| {
                chrome
                    .call("Input.insertText", json!({ "text": value }), timeout_ms)
                    .map(|_| ())
                    .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Failed to insert text"))
            })?;
        }
        let dispatch_ms = elapsed_ms(d_start);
        let c_start = Instant::now();
        let conf_res =
            self.call_on_object(object_id, JS_CONFIRM_SECRET_LEN, vec![], true, timeout_ms)?;
        let actual_len = conf_res
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(|v| v.get("actualLength"))
            .and_then(Value::as_u64)
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Missing fill confirmation"))?;
        let expected_len = value.encode_utf16().count() as u64;
        let confirm_ms = elapsed_ms(c_start);
        if actual_len != expected_len {
            return Err(EngineError::with_details(
                "ASSERTION_FAILED",
                "Secret fill confirmation mismatch",
                json!({
                    "expectedLength": expected_len,
                    "actualLength": actual_len,
                }),
            ));
        }
        Ok(OpSuccess {
            data: json!({
                "filled": true,
                "confirmed": true,
                "length": expected_len,
            }),
            dispatch_ms,
            confirm_ms,
        })
    }

    fn op_press(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let key = obj
            .get("key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| EngineError::new("MALFORMED_INPUT", "press requires non-empty \"key\""))?
            .to_string();

        let has_target =
            obj.contains_key("target") || obj.contains_key("ref") || obj.contains_key("selector");
        self.ensure_ready(timeout_ms)?;

        let mut resolved_owned: Option<String> = None;
        if has_target {
            let target = normalize_target(extract_target_value(obj)?)?;
            let resolved = self.resolve_target(&target, timeout_ms)?;
            let focus_res = self.call_on_object(
                &resolved.object_id,
                JS_FOCUS_ELEMENT,
                vec![],
                true,
                timeout_ms,
            );
            if resolved.owned {
                resolved_owned = Some(resolved.object_id);
            }
            if let Err(e) = focus_res {
                if let Some(oid) = resolved_owned {
                    self.release_object(&oid);
                }
                return Err(e);
            }
        }

        let epoch_before = self.epoch;
        let reauth = self.reauthorize_before_dispatch("press", timeout_ms);
        if reauth.is_err() || self.epoch != epoch_before {
            if let Some(oid) = resolved_owned.take() {
                self.release_object(&oid);
            }
            reauth?;
            return Err(EngineError::new(
                "STALE_REF",
                "Document changed before press dispatch",
            ));
        }

        // Enter in a form (or Space on a button) can submit/navigate;
        // probe the focused element so reconciliation knows to settle.
        let (nav_likely, press_focus, button_like) = {
            let probe = self
                .call_in_world(JS_PRESS_NAV_LIKELY, vec![], true, false, None, timeout_ms)
                .ok()
                .and_then(|v| v.get("result").and_then(|r| r.get("value")).cloned());
            match probe {
                Some(v) => {
                    let in_form = v.get("inForm").and_then(Value::as_bool).unwrap_or(false);
                    let textarea = v.get("textarea").and_then(Value::as_bool).unwrap_or(false);
                    let button_like = v
                        .get("buttonLike")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let focus = if v.get("sensitive").and_then(Value::as_bool).unwrap_or(false) {
                        PressFocus::Sensitive
                    } else if v
                        .get("unknownFocus")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        PressFocus::Unknown
                    } else {
                        PressFocus::NonSensitive
                    };
                    (
                        (key == "Enter" && in_form && !textarea)
                            || ((key == "Space" || key == " ") && button_like),
                        focus,
                        button_like,
                    )
                }
                // Probe failed: focus is unproven. Named keys keep
                // the old behaviour; printable keys fail closed.
                None => (key == "Enter", PressFocus::Unknown, false),
            }
        };
        // SECRET-PRESS-01: refuse printable insertion into a
        // sensitive or unproven focus before dispatch. Named
        // navigation/edit keys (Enter/Tab/Backspace/...) stay
        // allowed; secret entry belongs to secretRef fill.
        if let Err(code) = press_decision(&key, press_focus, button_like) {
            if let Some(oid) = resolved_owned.take() {
                self.release_object(&oid);
            }
            return Err(EngineError::new(
                code,
                "Printable press refused: focused field is sensitive or unproven; use secretRef fill for secrets",
            ));
        }

        let fetch_blocked_before = self.fetch_blocked_main();
        if let Some(ref mut chrome) = self.chrome {
            chrome.clear_events();
        }
        let d_start = Instant::now();
        let dispatch_res = self.dispatch_key_press(&key, timeout_ms);
        if let Some(oid) = resolved_owned {
            self.release_object(&oid);
        }
        dispatch_res?;
        let dispatch_ms = elapsed_ms(d_start);

        let c_start = Instant::now();
        // Form-submit navigation commits after key dispatch returns;
        // reconcile settles and updates host/epoch before reporting.
        let (url, navigated) =
            self.reconcile_after_action(timeout_ms, nav_likely, false, fetch_blocked_before)?;
        if navigated {
            self.authorize_landing()?;
        }
        let (_, (title_text, _, _)) = self.get_url_and_title(timeout_ms)?;
        let (safe_title, _, _) = sanitize_page_text_with(&title_text, 128, true, &self.secrets);
        let confirm_ms = elapsed_ms(c_start);

        Ok(OpSuccess {
            data: json!({
                // SECRET-PRESS-01: never echo the pressed char;
                // a reply/journal sequence must not reconstruct a
                // credential typed char-by-char.
                "pressed": press_key_kind(&key),
                "url": url,
                "title": safe_title,
                "navigated": navigated,
                "epoch": self.epoch,
            }),
            dispatch_ms,
            confirm_ms,
        })
    }

    fn dispatch_key_press(&mut self, key: &str, timeout_ms: u64) -> Result<(), EngineError> {
        let chrome = self
            .chrome
            .as_mut()
            .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;

        let (cdp_key, code, vk, text) = map_key_spec(key);
        let mut down_params = json!({
            "type": if text.is_some() { "keyDown" } else { "rawKeyDown" },
            "key": cdp_key,
            "code": code,
            "windowsVirtualKeyCode": vk,
        });
        if let Some(ref t) = text {
            if let Some(m) = down_params.as_object_mut() {
                m.insert("text".to_string(), Value::String(t.clone()));
                m.insert("unmodifiedText".to_string(), Value::String(t.clone()));
            }
        }
        let up_params = json!({
            "type": "keyUp",
            "key": cdp_key,
            "code": code,
            "windowsVirtualKeyCode": vk,
        });
        // TRADE-02: keyDown+keyUp pipeline — beech mein koi check
        // nahi hai, sequential roundtrip sirf deri tha.
        chrome
            .call_batch(
                &[
                    ("Input.dispatchKeyEvent", down_params),
                    ("Input.dispatchKeyEvent", up_params),
                ],
                timeout_ms,
            )
            .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Failed to dispatch key press"))?;
        Ok(())
    }

    fn op_extract(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let mode = obj
            .get("mode")
            .and_then(Value::as_str)
            .or_else(|| obj.get("attr").and_then(Value::as_str))
            .unwrap_or("text");
        if !matches!(mode, "text" | "value" | "html" | "structured") {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "extract mode must be text, value, html, or structured",
            ));
        }

        let max_rows = match obj.get("maxRows") {
            None | Some(Value::Null) => DEFAULT_EXTRACT_MAX_ROWS,
            Some(v) => {
                let n = v
                    .as_u64()
                    .or_else(|| {
                        v.as_f64()
                            .filter(|f| f.is_finite() && *f >= 1.0)
                            .map(|f| f as u64)
                    })
                    .ok_or_else(|| {
                        EngineError::new(
                            "MALFORMED_INPUT",
                            format!(
                                "extract maxRows must be between {} and {}",
                                MIN_EXTRACT_MAX_ROWS, MAX_EXTRACT_MAX_ROWS
                            ),
                        )
                    })?;
                if n < MIN_EXTRACT_MAX_ROWS as u64 || n > MAX_EXTRACT_MAX_ROWS as u64 {
                    return Err(EngineError::new(
                        "MALFORMED_INPUT",
                        format!(
                            "extract maxRows must be between {} and {}",
                            MIN_EXTRACT_MAX_ROWS, MAX_EXTRACT_MAX_ROWS
                        ),
                    ));
                }
                n as usize
            }
        };

        let max_bytes = match obj.get("maxBytes") {
            None | Some(Value::Null) => DEFAULT_EXTRACT_MAX_BYTES,
            Some(v) => {
                let n = v
                    .as_u64()
                    .or_else(|| {
                        v.as_f64()
                            .filter(|f| f.is_finite() && *f >= 1.0)
                            .map(|f| f as u64)
                    })
                    .ok_or_else(|| {
                        EngineError::new(
                            "MALFORMED_INPUT",
                            format!(
                                "extract maxBytes must be between {} and {}",
                                MIN_EXTRACT_MAX_BYTES, MAX_EXTRACT_MAX_BYTES
                            ),
                        )
                    })?;
                if n < MIN_EXTRACT_MAX_BYTES as u64 || n > MAX_EXTRACT_MAX_BYTES as u64 {
                    return Err(EngineError::new(
                        "MALFORMED_INPUT",
                        format!(
                            "extract maxBytes must be between {} and {}",
                            MIN_EXTRACT_MAX_BYTES, MAX_EXTRACT_MAX_BYTES
                        ),
                    ));
                }
                n as usize
            }
        };

        let target = normalize_target(extract_target_value(obj)?)?;
        self.ensure_ready(timeout_ms)?;
        self.reauthorize_before_dispatch("extract", timeout_ms)?;
        let d_start = Instant::now();
        let ext_val = if let TargetSpec::Selector(selector) = &target {
            // Query and read in a single isolated-world turn. Only static source is
            // composed here. The selector is always a structured CDP argument.
            static READ: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
                format!("function(sel,mode,maxRows) {{ const nodes=document.querySelectorAll(sel); if(nodes.length!==1) return {{matches:nodes.length}}; return ({}).call(nodes[0],mode,maxRows); }}",JS_EXTRACT_ELEMENT)
            });
            self.call_in_world(
                &READ,
                vec![json!(selector), json!(mode), json!(max_rows)],
                true,
                false,
                None,
                timeout_ms,
            )?
        } else {
            let resolved = self.resolve_target(&target, timeout_ms)?;
            let read = self.call_on_object(
                &resolved.object_id,
                JS_EXTRACT_ELEMENT,
                vec![json!(mode), json!(max_rows)],
                true,
                timeout_ms,
            );
            if resolved.owned {
                self.release_object(&resolved.object_id);
            }
            read?
        };
        let dispatch_ms = elapsed_ms(d_start);

        let payload = ext_val
            .get("result")
            .and_then(|r| r.get("value"))
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Missing extract result"))?;
        if let Some(n) = payload.get("matches").and_then(Value::as_u64) {
            if n == 0 {
                return Err(EngineError::new(
                    "TARGET_NOT_FOUND",
                    "Target element not found",
                ));
            }
            return Err(EngineError::with_details(
                "AMBIGUOUS_TARGET",
                format!(
                    "Ambiguous target matched {} elements; refine target or use discover ref",
                    n
                ),
                json!({"count":n}),
            ));
        }
        if payload
            .get("blocked")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Err(EngineError::new(
                "UNSUPPORTED_OP",
                "Extraction is blocked for password, one-time-code, hidden, and non-visible (script/style/noscript/template) elements",
            ));
        }

        let c_start = Instant::now();
        let (rows_opt, text, bytes, truncated) = if mode == "structured" {
            let raw_rows = payload
                .get("rows")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let js_trunc = payload
                .get("truncated")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let (rows, text, bytes, truncated) =
                self.format_extract_rows(raw_rows, max_rows, max_bytes, js_trunc);
            (Some(rows), text, bytes, truncated)
        } else {
            let raw_text = payload.get("value").and_then(Value::as_str).unwrap_or("");
            let has_structure = payload
                .get("hasStructure")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let js_trunc = payload
                .get("truncated")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let (text, bytes, truncated) = if mode == "text" {
                let (t, b, trunc) =
                    self.format_extract_text_structured(raw_text, max_bytes, has_structure);
                (t, b, trunc || js_trunc)
            } else {
                self.format_extract_text(raw_text, max_bytes, mode)
            };
            (None, text, bytes, truncated)
        };
        let confirm_ms = elapsed_ms(c_start);

        // Evidence binding (ADV-20261220 A11 core): record the extract
        // Nexus actually fetched so a later ledger FACT can cite it.
        // Registration lives here, inside the extract op — there is no
        // agent-facing register command to mint evidence by
        // declaration. A recording failure never fails the extract; it
        // is surfaced as evidenceRecorded:false and the result simply
        // cannot vouch for a FACT.
        let recorded = self.current_url.as_deref().and_then(|url| {
            crate::ledger::record_extract(
                &crate::ledger::extract_registry_path(),
                url,
                &text,
                truncated,
                crate::bundle::now_unix(),
            )
            .ok()
            .map(|hash| (hash, url.to_string()))
        });
        let mut data = json!({
            "mode": mode,
            "text": text,
            "bytes": bytes,
            "truncated": truncated,
            "untrusted": true,
            "evidenceRecorded": recorded.is_some(),
        });
        if let Some(rows) = rows_opt {
            data["rowCount"] = json!(rows.len());
            data["rows"] = json!(rows);
        }
        if let Some((hash, url)) = recorded {
            data["extractHash"] = json!(hash);
            data["citationUrl"] = json!(url);
        }

        Ok(OpSuccess {
            data,
            dispatch_ms,
            confirm_ms,
        })
    }

    fn op_wait(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let event = obj
            .get("event")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("selector");
        if !matches!(
            event,
            "selector"
                | "text"
                | "load"
                | "domcontentloaded"
                | "networkidle"
                | "dom_change"
                | "settled"
        ) {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                format!("Unsupported wait event \"{}\"", event),
            ));
        }

        let has_target =
            obj.contains_key("target") || obj.contains_key("ref") || obj.contains_key("selector");
        let target = if has_target {
            Some(normalize_target(extract_target_value(obj)?)?)
        } else {
            None
        };
        let text = obj.get("text").and_then(Value::as_str).map(str::to_string);
        let state = obj
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("visible");

        if event == "selector" && target.is_none() {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "wait event \"selector\" requires a target",
            ));
        }
        if event == "text" && text.as_deref().map(str::is_empty).unwrap_or(true) {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "wait event \"text\" requires \"text\"",
            ));
        }

        self.ensure_ready(timeout_ms)?;
        // Test-only marker (Dot review 2026-12-18): emitted when the
        // actual wait path is entered -- after validation and
        // ensure_ready, before dispatch -- never on request receipt.
        // A blocked ping alone cannot distinguish waiting from an
        // engine stall; this request-id marker can. Env-gated and
        // stderr-only, so the JSONL protocol is untouched.
        if std::env::var_os("NEXUS_TEST_MARKERS").is_some_and(|v| v == "1") {
            eprintln!(
                "{}",
                json!({
                    "marker": "wait_entered",
                    "id": obj.get("id").cloned().unwrap_or(Value::Null),
                    "event": event,
                })
            );
        }
        let d_start = Instant::now();

        let mut settle_stats: Option<Value> = None;
        match event {
            "settled" | "networkidle" => {
                // Bound to the observed document (Dot 2026-12-19):
                // the in-page quiet observer dies with its document,
                // so identity is read before and after the window.
                // A mid-window replacement stops with value-free
                // DOCUMENT_REPLACED; observed quiet is not proof
                // that all requests finished.
                let quiet_ms = parse_quiet_ms(obj, event)?;
                let (base_frame, base_loader, base_url) =
                    self.current_document_identity(timeout_ms)?;
                let baseline = (base_frame, base_loader);
                let call = self.call_in_world(
                    JS_WAIT_SETTLED,
                    vec![json!({ "quietMs": quiet_ms, "timeout": timeout_ms })],
                    true,
                    true,
                    None,
                    timeout_ms.saturating_add(500),
                );
                match call {
                    Ok(res) => {
                        self.settled_replacement_check(&baseline, &base_url, event)?;
                        settle_stats = res.get("result").and_then(|r| r.get("value")).cloned();
                    }
                    Err(e) => {
                        // Context destroyed by a replacement fails the
                        // call; identity decides DOCUMENT_REPLACED
                        // vs the original error.
                        match self.settled_replacement_check(&baseline, &base_url, event) {
                            Err(replaced) if replaced.code == "DOCUMENT_REPLACED" => {
                                return Err(replaced);
                            }
                            _ => return Err(e),
                        }
                    }
                }
            }
            "load" => {
                self.wait_document_lifecycle("load", timeout_ms)?;
            }
            "domcontentloaded" => {
                self.wait_document_lifecycle("DOMContentLoaded", timeout_ms)?;
            }
            "selector" => {
                let sel = match target {
                    Some(TargetSpec::Selector(s)) => s,
                    _ => {
                        return Err(EngineError::new(
                            "MALFORMED_INPUT",
                            "wait event \"selector\" requires a CSS selector",
                        ))
                    }
                };
                self.call_in_world(
                    JS_WAIT_SELECTOR,
                    vec![json!({ "sel": sel, "state": state, "timeout": timeout_ms })],
                    true,
                    true,
                    None,
                    timeout_ms.saturating_add(500),
                )?;
            }
            "text" => {
                let sel = match target {
                    Some(TargetSpec::Selector(s)) => Some(s),
                    _ => None,
                };
                let expected = text.unwrap_or_default();
                if self.wait_text_uses_page_compare() {
                    self.call_in_world(
                        JS_WAIT_TEXT,
                        vec![json!({ "sel": sel, "text": expected, "timeout": timeout_ms })],
                        true,
                        true,
                        None,
                        timeout_ms.saturating_add(500),
                    )?;
                } else {
                    // T2: after a secret fill, never pass expected text into
                    // the page; read text and compare against redacted text in Rust.
                    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
                    loop {
                        let remaining = deadline
                            .saturating_duration_since(Instant::now())
                            .as_millis() as u64;
                        let call_timeout = remaining.max(50).min(timeout_ms);
                        let res = self.call_in_world(
                            JS_READ_TEXT_FOR_WAIT,
                            vec![json!(sel)],
                            true,
                            false,
                            None,
                            call_timeout,
                        )?;
                        let raw_text = res
                            .get("result")
                            .and_then(|r| r.get("value"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if self.wait_text_matches(raw_text, &expected) {
                            break;
                        }
                        if Instant::now() >= deadline {
                            return Err(EngineError::new("TIMEOUT", "Timed out waiting for text"));
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }
                }
            }
            "dom_change" => {
                let sel = match target {
                    Some(TargetSpec::Selector(s)) => Some(s),
                    _ => None,
                };
                self.call_in_world(
                    JS_WAIT_DOM_CHANGE,
                    vec![json!({ "sel": sel, "timeout": timeout_ms })],
                    true,
                    true,
                    None,
                    timeout_ms.saturating_add(500),
                )?;
            }
            _ => {}
        }

        let dispatch_ms = elapsed_ms(d_start);
        Ok(OpSuccess {
            data: {
                let mut d = json!({
                    "waited": event,
                    "satisfied": true,
                });
                if let (Some(stats), Some(map)) = (settle_stats, d.as_object_mut()) {
                    map.insert("settle".to_string(), stats);
                }
                d
            },
            dispatch_ms,
            confirm_ms: 0.0,
        })
    }

    fn op_assert(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let target = normalize_target(extract_target_value(obj)?)?;
        let equals = obj
            .get("equals")
            .filter(|v| !v.is_null())
            .map(value_to_string);
        let contains = obj
            .get("contains")
            .filter(|v| !v.is_null())
            .map(value_to_string);
        let matches = obj
            .get("matches")
            .filter(|v| !v.is_null())
            .map(value_to_string);
        let visible = obj.get("visible").and_then(Value::as_bool);

        if equals.is_none() && contains.is_none() && matches.is_none() && visible.is_none() {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "assert requires at least one of equals, contains, matches, or visible",
            ));
        }

        let mode = obj.get("mode").and_then(Value::as_str).unwrap_or("text");
        let needs_text = equals.is_some() || contains.is_some() || matches.is_some();

        self.ensure_ready(timeout_ms)?;
        let resolved = self.resolve_target(&target, timeout_ms)?;

        let d_start = Instant::now();
        let snap_res = self.call_on_object(
            &resolved.object_id,
            JS_ASSERT_SNAPSHOT,
            vec![json!({ "mode": mode, "needsText": needs_text })],
            true,
            timeout_ms,
        );
        if resolved.owned {
            self.release_object(&resolved.object_id);
        }
        let snap_val = snap_res?;
        let dispatch_ms = elapsed_ms(d_start);

        let payload = snap_val
            .get("result")
            .and_then(|r| r.get("value"))
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Missing assert snapshot"))?;

        if payload
            .get("blocked")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Err(EngineError::new(
                "UNSUPPORTED_OP",
                "Value assertion is blocked for password and one-time-code fields",
            ));
        }

        let actual_visible = payload
            .get("visible")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let raw_text = payload.get("text").and_then(Value::as_str).unwrap_or("");

        let c_start = Instant::now();
        let (actual_obj, actual_visible) = self.evaluate_assert_text(
            raw_text,
            actual_visible,
            visible,
            equals.as_deref(),
            contains.as_deref(),
            matches.as_deref(),
        )?;
        let confirm_ms = elapsed_ms(c_start);

        Ok(OpSuccess {
            data: json!({
                "passed": true,
                "visible": actual_visible,
                "actual": actual_obj,
            }),
            dispatch_ms,
            confirm_ms,
        })
    }

    fn op_replay(&mut self, obj: &Map<String, Value>) -> Result<OpSuccess, EngineError> {
        let strict = match obj.get("strict") {
            None | Some(Value::Bool(false)) => false,
            Some(Value::Bool(true)) => true,
            Some(_) => {
                return Err(EngineError::with_details(
                    "MALFORMED_INPUT",
                    "replay \"strict\" must be a boolean",
                    json!({"stepsExecuted": 0}),
                ));
            }
        };
        if strict {
            return self.op_replay_strict(obj);
        }

        // Mainline-compatible default replay path (REPLAY-HONEST-01,
        // REPLAY-PREFLIGHT-01/02, REPLAY-IDEMP-01). `dryRun:true`
        // validates everything, executes zero steps, claims nothing.
        let steps = obj
            .get("steps")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                EngineError::new("MALFORMED_INPUT", "replay requires a \"steps\" array")
            })?
            .clone();

        let empty_params = Map::new();
        let params = obj
            .get("params")
            .and_then(Value::as_object)
            .unwrap_or(&empty_params);
        let stop_on_failure = obj
            .get("stopOnFailure")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let dry_run = match obj.get("dryRun") {
            None => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => {
                return Err(EngineError::with_details(
                    "MALFORMED_INPUT",
                    "replay \"dryRun\" must be a boolean",
                    json!({"stepsExecuted": 0}),
                ));
            }
        };
        // REPLAY-IDEMP-01: key shape pehle — galat key par zero steps.
        let idempotency_key = crate::replay_journal::validate_key(obj.get("idempotencyKey"))
            .map_err(|_| {
                EngineError::new(
                    "MALFORMED_INPUT",
                    "idempotencyKey must be a 1-128 char string without whitespace",
                )
            })?;

        // REPLAY-PREFLIGHT-01: pehle saare steps materialize +
        // validate; ek bhi invalid toh zero steps execute honge,
        // stopOnFailure kuch bhi ho.
        let mut materialized_steps: Vec<Value> = Vec::with_capacity(steps.len());
        let mut invalid_steps: Vec<Value> = Vec::new();
        for (i, raw_step) in steps.iter().enumerate() {
            match substitute_params(raw_step, params) {
                Ok(m) => {
                    if let Some((code, message)) = validate_replay_step(&m) {
                        invalid_steps.push(json!({
                            "step": i + 1,
                            "code": code,
                            "message": message,
                        }));
                    }
                    materialized_steps.push(m);
                }
                Err(e) => {
                    invalid_steps.push(json!({
                        "step": i + 1,
                        "code": e.code,
                        "message": e.message,
                    }));
                    materialized_steps.push(Value::Null);
                }
            }
        }
        if !invalid_steps.is_empty() {
            return Err(EngineError::with_details(
                "REPLAY_PREFLIGHT_FAILED",
                format!(
                    "Replay preflight failed: {} of {} step(s) invalid, no steps executed",
                    invalid_steps.len(),
                    steps.len()
                ),
                json!({
                    "invalidSteps": invalid_steps,
                    "stepsTotal": steps.len(),
                    "stepsExecuted": 0,
                }),
            ));
        }

        if dry_run {
            return Ok(OpSuccess {
                data: json!({
                    "dryRun": true,
                    "stepsTotal": steps.len(),
                    "stepsCompleted": 0,
                    "stepsExecuted": 0,
                    "stepsSucceeded": 0,
                    "stepsFailed": 0,
                    "modelCalls": 0,
                }),
                dispatch_ms: 0.0,
                confirm_ms: 0.0,
            });
        }

        // REPLAY-IDEMP-01: claim execution se pehle, disk par —
        // duplicate/conflict par zero steps, crash ke baad bhi
        // blind re-execute nahi (started_or_unknown).
        let claim = match &idempotency_key {
            Some(key) => {
                let fp = crate::replay_journal::fingerprint(&materialized_steps, stop_on_failure);
                match crate::replay_journal::claim(&self.replay_journal_dir, key, &fp) {
                    crate::replay_journal::Claim::Fresh(h) => Some(h),
                    crate::replay_journal::Claim::Duplicate { prior_outcome } => {
                        return Err(EngineError::with_details(
                            "REPLAY_DUPLICATE",
                            "Replay idempotency key already claimed; no steps executed",
                            json!({"priorOutcome": prior_outcome, "stepsExecuted": 0}),
                        ));
                    }
                    crate::replay_journal::Claim::Conflict => {
                        return Err(EngineError::with_details(
                            "REPLAY_IDEMPOTENCY_CONFLICT",
                            "Idempotency key was claimed for a different replay spec",
                            json!({"stepsExecuted": 0}),
                        ));
                    }
                    crate::replay_journal::Claim::Corrupt => {
                        return Err(EngineError::with_details(
                            "REPLAY_JOURNAL_CORRUPT",
                            "Replay idempotency record is corrupt; refusing to execute",
                            json!({"stepsExecuted": 0}),
                        ));
                    }
                    crate::replay_journal::Claim::Unavailable => {
                        return Err(EngineError::with_details(
                            "REPLAY_JOURNAL_UNAVAILABLE",
                            "Replay idempotency journal unavailable; refusing to execute",
                            json!({"stepsExecuted": 0}),
                        ));
                    }
                }
            }
            None => None,
        };

        let mut step_results = Vec::with_capacity(steps.len());

        for (i, materialized) in materialized_steps.iter().enumerate() {
            let step_num = i + 1;
            let res = self.execute(materialized);
            let ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let mut merged = Map::new();
            merged.insert("step".to_string(), json!(step_num));
            if let Some(res_obj) = res.as_object() {
                for (k, v) in res_obj {
                    merged.insert(k.clone(), v.clone());
                }
            }
            step_results.push(Value::Object(merged));

            if !ok && stop_on_failure {
                let step_op = res
                    .get("op")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string();
                let err_obj = res.get("error").cloned().unwrap_or_else(|| json!({}));
                let err_code_str = err_obj
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("INTERNAL_ERROR");
                if let Some(h) = &claim {
                    h.complete("failed");
                }
                let err_code = static_error_code(err_code_str);
                let err_msg = err_obj
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Step failed");

                return Err(EngineError::with_details(
                    err_code,
                    format!(
                        "Replay stopped at step {} ({}): {}",
                        step_num, step_op, err_msg
                    ),
                    json!({
                        "failedStep": step_num,
                        "op": res.get("op").cloned().unwrap_or(Value::Null),
                        "cause": err_obj,
                        "completedSteps": i,
                    }),
                ));
            }
        }

        // REPLAY-HONEST-01: stopOnFailure=false par bhi failed step
        // top-level ok ko false karega (main.rs execute_replay jaisa
        // hi niyam); poora step record error details mein rehta hai.
        let failed_steps: Vec<Value> = step_results
            .iter()
            .filter(|s| s.get("ok").and_then(Value::as_bool) != Some(true))
            .filter_map(|s| s.get("step").cloned())
            .collect();
        let steps_failed = failed_steps.len();
        let steps_succeeded = step_results.len() - steps_failed;
        if steps_failed > 0 {
            if let Some(h) = &claim {
                h.complete("failed");
            }
            return Err(EngineError::with_details(
                "REPLAY_STEP_FAILURES",
                format!(
                    "Replay finished with {steps_failed} of {} step(s) failed",
                    steps.len()
                ),
                json!({
                    "failedSteps": failed_steps,
                    "stepsTotal": steps.len(),
                    "stepsSucceeded": steps_succeeded,
                    "stepsFailed": steps_failed,
                    "steps": step_results,
                }),
            ));
        }
        if let Some(h) = &claim {
            h.complete("succeeded");
        }
        Ok(OpSuccess {
            data: json!({
                "stepsTotal": steps.len(),
                "stepsCompleted": step_results.len(),
                "stepsSucceeded": steps_succeeded,
                "stepsFailed": steps_failed,
                "modelCalls": 0,
                "steps": step_results,
            }),
            dispatch_ms: 0.0,
            confirm_ms: 0.0,
        })
    }

    fn op_replay_strict(&mut self, obj: &Map<String, Value>) -> Result<OpSuccess, EngineError> {
        // REPLAY-GUARD-01 (agent09, wired by agent42): opt-in strict
        // replay via `"strict": true`. Materialize ALL steps first,
        // preflight (effect classes, idempotency keys, duplicates,
        // forbidden/unknown ops, flag strictness), dry-run executes
        // nothing, execution claims each effect key before dispatch
        // and an ambiguous effect outcome is UNKNOWN (ok:false,
        // never blind-retry).
        let steps = obj
            .get("steps")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                EngineError::new("MALFORMED_INPUT", "replay requires a \"steps\" array")
            })?
            .clone();
        let empty_params = Map::new();
        let params = match obj.get("params") {
            None => &empty_params,
            Some(Value::Object(m)) => m,
            Some(_) => {
                return Err(EngineError::new(
                    "MALFORMED_INPUT",
                    "replay \"params\" must be an object",
                ))
            }
        };
        let mut materialized_steps = Vec::with_capacity(steps.len());
        for (i, raw_step) in steps.iter().enumerate() {
            match substitute_params(raw_step, params) {
                Ok(m) => materialized_steps.push(m),
                Err(e) => {
                    return Err(EngineError::with_details(
                        e.code,
                        format!("Replay preflight failed at step {}: {}", i + 1, e.message),
                        json!({
                            "failedStep": i + 1,
                            "completedSteps": 0,
                            "stepsExecuted": 0,
                        }),
                    ))
                }
            }
        }
        let mut cmd = Value::Object(obj.clone());
        if let Some(m) = cmd.as_object_mut() {
            m.insert(
                "steps".to_string(),
                Value::Array(materialized_steps.clone()),
            );
            // timeoutMs is an envelope field, not replay semantics;
            // strict selects this guarded path rather than a guard field.
            m.remove("timeoutMs");
            m.remove("strict");
        }
        // 1) REPLAY-GUARD-01: effect-class, key, flag and forbidden-op preflight.
        let plan = match crate::replay_guard::preflight(&cmd, &|k| self.replay_key_claimed(k)) {
            Ok(p) => p,
            Err(violations) => {
                return Err(EngineError::with_details(
                    "REPLAY_PREFLIGHT_REFUSED",
                    format!(
                        "Replay refused in preflight: {} violation(s), 0 steps executed",
                        violations.len()
                    ),
                    json!({
                        "violations": violations.iter().map(|v| v.to_json()).collect::<Vec<_>>(),
                        "stepsExecuted": 0,
                        "stepsTotal": steps.len(),
                    }),
                ))
            }
        };
        // 2) REPLAY-PREFLIGHT-01/02: per-op required fields, path match, timeoutMs.
        let mut invalid_steps: Vec<Value> = Vec::new();
        for (i, m) in materialized_steps.iter().enumerate() {
            if let Some((code, message)) = validate_replay_step(m) {
                invalid_steps.push(json!({
                    "step": i + 1,
                    "code": code,
                    "message": message,
                }));
            }
        }
        if !invalid_steps.is_empty() {
            return Err(EngineError::with_details(
                "REPLAY_PREFLIGHT_FAILED",
                format!(
                    "Replay preflight failed: {} of {} step(s) invalid, no steps executed",
                    invalid_steps.len(),
                    steps.len()
                ),
                json!({
                    "invalidSteps": invalid_steps,
                    "stepsTotal": steps.len(),
                    "stepsExecuted": 0,
                }),
            ));
        }
        if plan.dry_run {
            return Ok(OpSuccess {
                data: json!({
                    "dryRun": true,
                    "stepsTotal": steps.len(),
                    "stepsCompleted": 0,
                    "stepsExecuted": 0,
                    "stepsSucceeded": 0,
                    "stepsFailed": 0,
                    "modelCalls": 0,
                    "plan": plan.summary_json(),
                }),
                dispatch_ms: 0.0,
                confirm_ms: 0.0,
            });
        }
        // 3) REPLAY-IDEMP-01: durable disk claim when replay carries idempotencyKey.
        let idempotency_key = crate::replay_journal::validate_key(obj.get("idempotencyKey"))
            .map_err(|_| {
                EngineError::new(
                    "MALFORMED_INPUT",
                    "idempotencyKey must be a 1-128 char string without whitespace",
                )
            })?;
        let claim = match &idempotency_key {
            Some(key) => {
                let fp =
                    crate::replay_journal::fingerprint(&materialized_steps, plan.stop_on_failure);
                match crate::replay_journal::claim(&self.replay_journal_dir, key, &fp) {
                    crate::replay_journal::Claim::Fresh(h) => Some(h),
                    crate::replay_journal::Claim::Duplicate { prior_outcome } => {
                        return Err(EngineError::with_details(
                            "REPLAY_DUPLICATE",
                            "Replay idempotency key already claimed; no steps executed",
                            json!({"priorOutcome": prior_outcome, "stepsExecuted": 0}),
                        ));
                    }
                    crate::replay_journal::Claim::Conflict => {
                        return Err(EngineError::with_details(
                            "REPLAY_IDEMPOTENCY_CONFLICT",
                            "Idempotency key was claimed for a different replay spec",
                            json!({"stepsExecuted": 0}),
                        ));
                    }
                    crate::replay_journal::Claim::Corrupt => {
                        return Err(EngineError::with_details(
                            "REPLAY_JOURNAL_CORRUPT",
                            "Replay idempotency record is corrupt; refusing to execute",
                            json!({"stepsExecuted": 0}),
                        ));
                    }
                    crate::replay_journal::Claim::Unavailable => {
                        return Err(EngineError::with_details(
                            "REPLAY_JOURNAL_UNAVAILABLE",
                            "Replay idempotency journal unavailable; refusing to execute",
                            json!({"stepsExecuted": 0}),
                        ));
                    }
                }
            }
            None => None,
        };
        let mut registry = self.take_replay_registry();
        let report = crate::replay_guard::execute_plan(
            &plan,
            &materialized_steps,
            &mut registry,
            &mut |_planned, body| self.execute(body),
        );
        self.put_replay_registry(registry);
        let failed_steps: Vec<Value> = report
            .results
            .iter()
            .filter(|r| r.get("ok").and_then(Value::as_bool) != Some(true))
            .filter_map(|r| r.get("step").cloned())
            .collect();
        if report.ok {
            if let Some(h) = &claim {
                h.complete("succeeded");
            }
            return Ok(OpSuccess {
                data: json!({
                    "dryRun": false,
                    "stepsTotal": steps.len(),
                    "stepsCompleted": report.results.len(),
                    "stepsExecuted": report.executed,
                    "stepsSucceeded": report.succeeded,
                    "stepsFailed": report.failed,
                    "modelCalls": 0,
                    "steps": report.results,
                }),
                dispatch_ms: 0.0,
                confirm_ms: 0.0,
            });
        }
        if let Some(h) = &claim {
            h.complete(if report.unknown_step.is_some() {
                "started_or_unknown"
            } else {
                "failed"
            });
        }
        let stopped = report.stopped_at.unwrap_or(0);
        let failed_entry = report
            .results
            .iter()
            .find(|r| r.get("step").and_then(Value::as_u64) == Some(stopped as u64));
        let cause = failed_entry
            .and_then(|r| r.get("error").cloned())
            .unwrap_or(Value::Null);
        let base_details = json!({
            "failedSteps": failed_steps,
            "stepsTotal": steps.len(),
            "stepsExecuted": report.executed,
            "stepsSucceeded": report.succeeded,
            "stepsFailed": report.failed,
            "steps": report.results,
        });
        if let Some(unknown) = report.unknown_step {
            let mut details = base_details;
            if let Some(m) = details.as_object_mut() {
                m.insert("unknownStep".to_string(), json!(unknown));
                m.insert("failedStep".to_string(), json!(unknown));
                m.insert("retrySafe".to_string(), json!(false));
                m.insert("cause".to_string(), cause);
            }
            return Err(EngineError::with_details(
                "REPLAY_OUTCOME_UNKNOWN",
                format!(
                    "Replay stopped at step {unknown}: effect outcome unknown; verify state, do not blind-retry"
                ),
                details,
            ));
        }
        if matches!(
            report.code,
            Some("DUPLICATE_IDEMPOTENCY_KEY" | "IDEMPOTENCY_KEY_CONFLICT")
        ) {
            let code = report.code.unwrap();
            let mut details = base_details;
            if let Some(m) = details.as_object_mut() {
                m.insert("failedStep".to_string(), json!(stopped));
                m.insert("cause".to_string(), cause);
            }
            return Err(EngineError::with_details(
                static_error_code(code),
                format!("Replay stopped at step {stopped}: idempotencyKey already claimed; step not dispatched"),
                details,
            ));
        }
        if plan.stop_on_failure && stopped > 0 {
            // Preserve the pre-guard stop shape: top code is the
            // failed step's code, cause carries the step error.
            let err_code = cause
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("INTERNAL_ERROR")
                .to_string();
            let err_msg = cause
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Step failed")
                .to_string();
            let step_op = failed_entry
                .and_then(|r| r.get("op"))
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let mut details = base_details;
            if let Some(m) = details.as_object_mut() {
                m.insert("failedStep".to_string(), json!(stopped));
                m.insert("op".to_string(), json!(step_op));
                m.insert("cause".to_string(), cause);
                m.insert("completedSteps".to_string(), json!(stopped - 1));
            }
            return Err(EngineError::with_details(
                static_error_code(&err_code),
                format!("Replay stopped at step {stopped} ({step_op}): {err_msg}"),
                details,
            ));
        }
        // REPLAY-HONEST-01: continue-on-failure (read-only only
        // under the guard) still reports top-level failure.
        Err(EngineError::with_details(
            "REPLAY_STEP_FAILURES",
            format!(
                "Replay finished with {} of {} step(s) failed",
                report.failed,
                steps.len()
            ),
            base_details,
        ))
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.close();
    }
}

fn canonical_op(raw: &str) -> &str {
    match raw {
        "open" | "goto" => "navigate",
        "scan" => "discover",
        "quit" => "exit",
        other => other,
    }
}

fn op_route(canonical: &str) -> &'static str {
    match canonical {
        "api" => "api",
        "discover" | "observe" | "extract" | "assert" | "wait" => "semantic",
        "click" | "press" | "fill" | "select" | "upload" | "drag" | "scroll" | "navigate"
        | "spend" | "pay_preview" | "pay" | "pay_reconcile" => "browser",
        _ => "control",
    }
}

/// REPLAY-PREFLIGHT-01: ek materialized replay step ki structural
/// jaanch — bina execute kiye. Replay ke dono raaste (engine
/// op_replay, main execute_replay) pehle SAare steps par ye chalate
/// hain; ek bhi invalid ho toh zero steps execute hote hain.
/// Runtime failures (page state, bundle gate, per-op params) yahan
/// nahi hain — woh execution par hi fail-closed hote hain.
pub fn validate_replay_step(step: &Value) -> Option<(&'static str, String)> {
    let Some(obj) = step.as_object() else {
        return Some((
            "MALFORMED_INPUT",
            "Replay step must be a JSON object".to_string(),
        ));
    };
    let raw_op = obj
        .get("op")
        .and_then(Value::as_str)
        .map(|v| v.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let canonical = canonical_op(&raw_op);
    if canonical.is_empty() || !is_supported_op(canonical) {
        return Some((
            "UNSUPPORTED_OP",
            format!("Unsupported operation \"{}\"", raw_op),
        ));
    }
    if canonical == "replay" {
        return Some((
            "MALFORMED_INPUT",
            "Nested replay steps are not allowed".to_string(),
        ));
    }
    if canonical == "exit" {
        return Some((
            "MALFORMED_INPUT",
            "exit step is not allowed inside replay".to_string(),
        ));
    }
    if obj.get("path").is_some_and(|v| v != op_route(canonical)) {
        return Some(("MALFORMED_INPUT", "Operation path mismatch".to_string()));
    }
    if let Err(e) = normalize_timeout_ms(obj.get("timeoutMs")) {
        return Some((e.code, e.message));
    }
    // REPLAY-PREFLIGHT-02: per-op required fields bhi spec stage
    // par — runtime validators ka pure hissa mirror hai (wahi
    // code/message), state-dependent jaanch (page, bundle, host)
    // execution par hi fail-closed rehti hai.
    validate_replay_step_fields(canonical, obj)
}

/// REPLAY-PREFLIGHT-02 ka per-op hissa: sirf woh jaanch jo bina
/// engine state ke ho sakti hai. Har branch apne runtime handler
/// ki shuruaati validation ko mirror karta hai taaki preflight
/// kabhi woh step na roke jo runtime par chal sakta tha.
fn validate_replay_step_fields(
    canonical: &str,
    obj: &Map<String, Value>,
) -> Option<(&'static str, String)> {
    fn bad(message: String) -> Option<(&'static str, String)> {
        Some(("MALFORMED_INPUT", message))
    }
    fn non_empty_str<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
        obj.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
    fn target_error(obj: &Map<String, Value>) -> Option<(&'static str, String)> {
        match extract_target_value(obj).and_then(normalize_target) {
            Ok(_) => None,
            Err(e) => Some((e.code, e.message)),
        }
    }
    fn pay_str_error(
        obj: &Map<String, Value>,
        key: &str,
        max_len: usize,
    ) -> Option<(&'static str, String)> {
        match non_empty_str(obj, key) {
            Some(s) if s.len() <= max_len => None,
            _ => bad(format!(
                "pay requires a non-empty \"{key}\" (max {max_len} bytes)"
            )),
        }
    }
    fn pay_action_error(obj: &Map<String, Value>) -> Option<(&'static str, String)> {
        pay_str_error(obj, "amountSelector", 512)
            .or_else(|| pay_str_error(obj, "targetSelector", 512))
            .or_else(|| pay_str_error(obj, "confirmSelector", 512))
            .or_else(|| pay_str_error(obj, "confirmText", 256))
            .or_else(|| pay_str_error(obj, "currency", 3))
    }

    match canonical {
        "navigate" => match non_empty_str(obj, "url") {
            None => bad("navigate requires a non-empty \"url\"".to_string()),
            Some(url) => validate_navigation_url(url)
                .err()
                .map(|e| (e.code, e.message)),
        },
        "click" | "extract" => target_error(obj),
        "select" | "upload" | "drag" | "scroll" => page_actions::check_step(canonical, obj)
            .err()
            .map(|e| (e.code, e.message)),
        "fill" => {
            let secret_ref = non_empty_str(obj, "secretRef");
            let has_value = obj.get("value").map(|v| !v.is_null()).unwrap_or(false);
            if secret_ref.is_some() && has_value {
                return bad("fill takes either \"value\" or \"secretRef\", not both".to_string());
            }
            if secret_ref.is_none() && !has_value {
                return bad("fill requires \"value\" or \"secretRef\"".to_string());
            }
            target_error(obj)
        }
        "press" => {
            if non_empty_str(obj, "key").is_none() {
                return bad("press requires non-empty \"key\"".to_string());
            }
            let has_target = obj.contains_key("target")
                || obj.contains_key("ref")
                || obj.contains_key("selector");
            if has_target {
                return target_error(obj);
            }
            None
        }
        "assert" => {
            if let Some(e) = target_error(obj) {
                return Some(e);
            }
            let has_expectation = ["equals", "contains", "matches"]
                .iter()
                .any(|k| obj.get(*k).is_some_and(|v| !v.is_null()))
                || obj.get("visible").and_then(Value::as_bool).is_some();
            if !has_expectation {
                return bad(
                    "assert requires at least one of equals, contains, matches, or visible"
                        .to_string(),
                );
            }
            None
        }
        "wait" => {
            let event = obj
                .get("event")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("selector");
            if !matches!(
                event,
                "selector"
                    | "text"
                    | "load"
                    | "domcontentloaded"
                    | "networkidle"
                    | "dom_change"
                    | "settled"
            ) {
                return bad(format!("Unsupported wait event \"{event}\""));
            }
            let has_target = obj.contains_key("target")
                || obj.contains_key("ref")
                || obj.contains_key("selector");
            if event == "selector" && !has_target {
                return bad("wait event \"selector\" requires a target".to_string());
            }
            if has_target {
                if let Some(e) = target_error(obj) {
                    return Some(e);
                }
            }
            if event == "text"
                && obj
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::is_empty)
                    .unwrap_or(true)
            {
                return bad("wait event \"text\" requires \"text\"".to_string());
            }
            None
        }
        "spend" => {
            if obj.get("amountMinor").and_then(Value::as_u64).is_none() {
                return bad("spend requires amountMinor".to_string());
            }
            if obj.get("currency").and_then(Value::as_str).is_none() {
                return bad("spend requires currency".to_string());
            }
            if obj.get("spendId").and_then(Value::as_str).is_none() {
                return bad("spend requires spendId".to_string());
            }
            None
        }
        "api" => {
            if obj.get("contract").and_then(Value::as_str) != Some("fixture.health")
                || obj
                    .keys()
                    .any(|k| !matches!(k.as_str(), "id" | "op" | "path" | "contract"))
            {
                return bad("Invalid API contract".to_string());
            }
            None
        }
        "pay_preview" => pay_action_error(obj),
        "pay" => {
            let Some(m) = obj.get("mandate").and_then(Value::as_object) else {
                return bad("pay requires a mandate object".to_string());
            };
            for k in ["id", "actionHash", "audience", "signature"] {
                let ok = m
                    .get(k)
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty() && s.len() <= 256);
                if !ok {
                    return bad(format!("mandate requires \"{k}\""));
                }
            }
            for k in ["revision", "expiresUnix"] {
                if m.get(k).and_then(Value::as_u64).is_none() {
                    return bad(format!("mandate requires \"{k}\""));
                }
            }
            pay_action_error(obj)
        }
        "pay_status" | "pay_reconcile" => pay_str_error(obj, "mandateId", 256),
        _ => None,
    }
}

fn is_supported_op(op: &str) -> bool {
    matches!(
        op,
        "ping"
            | "navigate"
            | "observe"
            | "api"
            | "discover"
            | "click"
            | "fill"
            | "press"
            | "select"
            | "upload"
            | "drag"
            | "scroll"
            | "extract"
            | "wait"
            | "assert"
            | "replay"
            | "spend"
            | "pay_preview"
            | "pay"
            | "pay_status"
            | "pay_reconcile"
            | "consent_preview"
            | "consent_approve"
            | "consent_send"
            | "consent_arm"
            | "consent_hold"
            | "consent_held"
            | "consent_release"
            | "consent_deny"
            | "consent_run"
            | "reset"
            | "latency"
            | "exit"
            | "deadline_compile"
            | "deadline_run"
            | "deadline_arm"
            | "deadline_status"
            | "deadline_cancel"
    )
}

const JS_OBSERVE_FIELDS: &str = r#"function(requestedFields) {
  const want = new Set(Array.isArray(requestedFields) ? requestedFields : []);
  const wantRole = want.has('role');
  const wantLabel = want.has('label');
  const wantText = want.has('text');
  const wantValue = want.has('value-of-nonsensitive');
  const wantTable = want.has('table-rows');
  const isSensitive = function(node) {
    if (!node || typeof node.getAttribute !== 'function') return false;
    const attrType = (node.getAttribute('type') || '').trim().toLowerCase();
    const propType = typeof node.type === 'string' ? node.type.trim().toLowerCase() : '';
    if (attrType === 'password' || propType === 'password') return true;
    const ac = (node.getAttribute('autocomplete') || '').trim().toLowerCase();
    if (!ac) return false;
    const tokens = ac.split(/\s+/);
    return (
      tokens.indexOf('current-password') !== -1 ||
      tokens.indexOf('new-password') !== -1 ||
      tokens.indexOf('one-time-code') !== -1 ||
      tokens.indexOf('cc-number') !== -1 ||
      tokens.indexOf('cc-csc') !== -1
    );
  };
  const isCarrierTag = function(node) {
    if (!node || node.nodeType !== 1) return false;
    const t = (node.tagName || '').toLowerCase();
    const tp = ((node.getAttribute && node.getAttribute('type')) || '').trim().toLowerCase();
    return t === 'script' || t === 'style' || t === 'noscript' || t === 'template' ||
      (t === 'input' && tp === 'hidden');
  };
  const getStyle = function(node) {
    try {
      const view = (node.ownerDocument && node.ownerDocument.defaultView) || window;
      return view && view.getComputedStyle ? view.getComputedStyle(node) : null;
    } catch (_) {
      return null;
    }
  };
  const isAncestorHidden = function(el) {
    for (let cur = el; cur && cur.nodeType === 1; cur = cur.parentElement) {
      if (isCarrierTag(cur) || isSensitive(cur)) return true;
      if (cur.hasAttribute && cur.hasAttribute('hidden')) return true;
      const ariaHidden = cur.getAttribute && cur.getAttribute('aria-hidden');
      if (ariaHidden && ariaHidden.trim().toLowerCase() === 'true') return true;
      const cs = getStyle(cur);
      if (cs) {
        if (cs.display === 'none') return true;
        if (cs.visibility === 'hidden' || cs.visibility === 'collapse') return true;
        const op = parseFloat(cs.opacity);
        if (!Number.isNaN(op) && op === 0) return true;
      }
    }
    return false;
  };
  const isVisibleOnScreen = function(el) {
    if (!el || el.nodeType !== 1) return false;
    if (isAncestorHidden(el)) return false;
    const r = el.getBoundingClientRect();
    if (!r || r.width <= 0 || r.height <= 0) return false;
    const vw = window.innerWidth || document.documentElement.clientWidth || 0;
    const vh = window.innerHeight || document.documentElement.clientHeight || 0;
    if (vw > 0 && vh > 0) {
      if (r.right <= 0 || r.bottom <= 0 || r.left >= vw || r.top >= vh) return false;
    }
    return true;
  };
  const visibleText = function(root) {
    let out = '';
    const walk = function(node) {
      if (!node) return;
      if (node.nodeType === 3) {
        const p = node.parentElement;
        if (p && !isVisibleOnScreen(p)) return;
        out += node.nodeValue || '';
        return;
      }
      if (node.nodeType !== 1) return;
      if (isCarrierTag(node) || isSensitive(node)) return;
      if (node.hasAttribute && node.hasAttribute('hidden')) return;
      const ah = node.getAttribute && node.getAttribute('aria-hidden');
      if (ah && ah.trim().toLowerCase() === 'true') return;
      const cs = getStyle(node);
      if (cs) {
        if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return;
        const op = parseFloat(cs.opacity);
        if (!Number.isNaN(op) && op === 0) return;
      }
      const kids = node.childNodes || [];
      for (let i = 0; i < kids.length; i++) walk(kids[i]);
    };
    walk(root);
    return out.replace(/\s+/g, ' ').trim();
  };
  const roleOf = function(el) {
    const explicit = ((el.getAttribute && el.getAttribute('role')) || '').trim().toLowerCase();
    if (explicit) return explicit;
    const tag = (el.tagName || '').toLowerCase();
    const tp = ((el.getAttribute && el.getAttribute('type')) || '').trim().toLowerCase();
    if (tag === 'a' && el.hasAttribute('href')) return 'link';
    if (tag === 'button') return 'button';
    if (tag === 'textarea') return 'textbox';
    if (tag === 'select') return 'combobox';
    if (tag === 'input') {
      if (tp === 'checkbox') return 'checkbox';
      if (tp === 'radio') return 'radio';
      if (tp === 'submit' || tp === 'button' || tp === 'reset') return 'button';
      return 'textbox';
    }
    return tag;
  };
  const labelOf = function(el) {
    const al = ((el.getAttribute && el.getAttribute('aria-label')) || '').trim();
    if (al) return al;
    const id = el.getAttribute && el.getAttribute('id');
    if (id && document.querySelectorAll) {
      const labs = document.querySelectorAll('label[for]');
      for (let i = 0; i < labs.length; i++) {
        if (labs[i].getAttribute('for') === id && isVisibleOnScreen(labs[i])) {
          const t = visibleText(labs[i]);
          if (t) return t;
        }
      }
    }
    if (el.closest) {
      const lab = el.closest('label');
      if (lab && isVisibleOnScreen(lab)) {
        const t = visibleText(lab);
        if (t) return t;
      }
    }
    return '';
  };
  const elements = [];
  if (wantRole || wantLabel || wantText || wantValue) {
    const sel = 'a[href],button,input,select,textarea,h1,h2,h3,h4,h5,h6,p,span,div,li,td,th,label,[role]';
    const nodes = document.querySelectorAll(sel);
    for (let i = 0; i < nodes.length && elements.length < 256; i++) {
      const el = nodes[i];
      if (!isVisibleOnScreen(el)) continue;
      const row = {};
      if (wantRole) row['role'] = roleOf(el);
      if (wantLabel) {
        const l = labelOf(el);
        if (l) row['label'] = l;
      }
      if (wantText) {
        const t = visibleText(el);
        if (t) row['text'] = t;
      }
      if (wantValue) {
        const tag = (el.tagName || '').toLowerCase();
        if ((tag === 'input' || tag === 'textarea' || tag === 'select') &&
            !isSensitive(el) && typeof el.value === 'string') {
          row['value-of-nonsensitive'] = el.value;
        }
      }
      if (Object.keys(row).length > 0) elements.push(row);
    }
  }
  const tableRows = [];
  if (wantTable) {
    const tables = document.querySelectorAll('table');
    for (let ti = 0; ti < tables.length && tableRows.length < 200; ti++) {
      const table = tables[ti];
      if (!isVisibleOnScreen(table)) continue;
      const trs = table.querySelectorAll('tr');
      for (let ri = 0; ri < trs.length && tableRows.length < 200; ri++) {
        const tr = trs[ri];
        if (tr.closest && tr.closest('table') !== table) continue;
        if (!isVisibleOnScreen(tr)) continue;
        const cells = [];
        const kids = tr.children || [];
        for (let ci = 0; ci < kids.length; ci++) {
          const c = kids[ci];
          const ctag = (c.tagName || '').toLowerCase();
          if (ctag !== 'td' && ctag !== 'th') continue;
          if (!isVisibleOnScreen(c)) continue;
          cells.push(visibleText(c));
        }
        if (cells.length > 0) tableRows.push(cells);
      }
    }
  }
  return { elements: elements, tableRows: tableRows };
}"#;

fn parse_observe_fields(val: &Value) -> Result<Vec<crate::bundle::ObserveField>, EngineError> {
    let arr = val
        .as_array()
        .filter(|a| !a.is_empty() && a.len() <= 5)
        .ok_or_else(|| {
            EngineError::new(
                "MALFORMED_INPUT",
                "observe fields must be a non-empty array of typed field names",
            )
        })?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(raw) = item.as_str() else {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "observe fields entries must be strings",
            ));
        };
        let Some(field) = crate::bundle::ObserveField::parse(raw) else {
            return Err(EngineError::new(
                "OBSERVE_FIELD_NOT_ALLOWED",
                "Unknown or disallowed observe field",
            ));
        };
        if !out.contains(&field) {
            out.push(field);
        }
    }
    Ok(out)
}

fn check_observe_generation(
    auth_gen: u64,
    live_gen: u64,
    auth_loader: Option<&str>,
    live_loader: Option<&str>,
) -> Result<(), &'static str> {
    if auth_gen != live_gen || auth_loader != live_loader {
        Err("OBSERVE_GENERATION_MISMATCH")
    } else {
        Ok(())
    }
}

fn static_error_code(code: &str) -> &'static str {
    match code {
        "MALFORMED_INPUT" => "MALFORMED_INPUT",
        "REPLAY_PREFLIGHT_FAILED" => "REPLAY_PREFLIGHT_FAILED",
        "REPLAY_STEP_FAILURES" => "REPLAY_STEP_FAILURES",
        "REPLAY_DUPLICATE" => "REPLAY_DUPLICATE",
        "REPLAY_IDEMPOTENCY_CONFLICT" => "REPLAY_IDEMPOTENCY_CONFLICT",
        "REPLAY_JOURNAL_CORRUPT" => "REPLAY_JOURNAL_CORRUPT",
        "REPLAY_JOURNAL_UNAVAILABLE" => "REPLAY_JOURNAL_UNAVAILABLE",
        "UNSUPPORTED_OP" => "UNSUPPORTED_OP",
        "INVALID_URL" => "INVALID_URL",
        "INVALID_CDP_URL" => "INVALID_CDP_URL",
        "MISSING_PARAM" => "MISSING_PARAM",
        "UNKNOWN_REF" => "UNKNOWN_REF",
        "STALE_REF" => "STALE_REF",
        "AMBIGUOUS_TARGET" => "AMBIGUOUS_TARGET",
        "TARGET_NOT_FOUND" => "TARGET_NOT_FOUND",
        "TIMEOUT" => "TIMEOUT",
        "ASSERTION_FAILED" => "ASSERTION_FAILED",
        "NAVIGATION_FAILED" => "NAVIGATION_FAILED",
        "BROWSER_UNAVAILABLE" => "BROWSER_UNAVAILABLE",
        "BROWSER_LAUNCH_FAILED" => "BROWSER_LAUNCH_FAILED",
        "ROOT_FORBIDDEN" => "ROOT_FORBIDDEN",
        "CHROME_NOT_FOUND" => "CHROME_NOT_FOUND",
        "EGRESS_GATE_FAILED" => "EGRESS_GATE_FAILED",
        "EGRESS_GATE_REQUIRED" => "EGRESS_GATE_REQUIRED",
        "PROXY_BRIDGE_FAILED" => "PROXY_BRIDGE_FAILED",
        "PROXY_CONFIG_INVALID" => "PROXY_CONFIG_INVALID",
        "SESSION_CLOSED" => "SESSION_CLOSED",
        "BUNDLE_NOT_ALLOWED" => "BUNDLE_NOT_ALLOWED",
        "BUNDLE_NOT_APPROVED" => "BUNDLE_NOT_APPROVED",
        "BUNDLE_EXPIRED" => "BUNDLE_EXPIRED",
        "BUNDLE_ACTION_NOT_ALLOWED" => "BUNDLE_ACTION_NOT_ALLOWED",
        "BUNDLE_BUDGET_EXCEEDED" => "BUNDLE_BUDGET_EXCEEDED",
        "BUNDLE_DUPLICATE_SPEND" => "BUNDLE_DUPLICATE_SPEND",
        "BUNDLE_CURRENCY_MISMATCH" => "BUNDLE_CURRENCY_MISMATCH",
        "BUNDLE_INVALID" => "BUNDLE_INVALID",
        "BUNDLE_CORRUPT" => "BUNDLE_CORRUPT",
        "BUNDLE_NOT_FOUND" => "BUNDLE_NOT_FOUND",
        "BUNDLE_SPEND_NOT_FOUND" => "BUNDLE_SPEND_NOT_FOUND",
        "OBSERVE_FIELD_NOT_ALLOWED" => "OBSERVE_FIELD_NOT_ALLOWED",
        "OBSERVE_BUDGET_EXCEEDED" => "OBSERVE_BUDGET_EXCEEDED",
        "OBSERVE_GENERATION_MISMATCH" => "OBSERVE_GENERATION_MISMATCH",
        "SECRET_NOT_FOUND" => "SECRET_NOT_FOUND",
        "SECRET_HOST_MISMATCH" => "SECRET_HOST_MISMATCH",
        "SECRET_ID_INVALID" => "SECRET_ID_INVALID",
        "SECRET_HOST_INVALID" => "SECRET_HOST_INVALID",
        "SECRET_VALUE_EMPTY" => "SECRET_VALUE_EMPTY",
        "SECRET_STORE_CORRUPT" => "SECRET_STORE_CORRUPT",
        "SECRET_TARGET_NOT_SENSITIVE" => "SECRET_TARGET_NOT_SENSITIVE",
        "SECRET_VALUE_TOO_SHORT" => "SECRET_VALUE_TOO_SHORT",
        "BAD_SIGNATURE" => "BAD_SIGNATURE",
        "CALLER_MISMATCH" => "CALLER_MISMATCH",
        "HASH_MISMATCH" => "HASH_MISMATCH",
        "REVISION_MISMATCH" => "REVISION_MISMATCH",
        "EXPIRED" => "EXPIRED",
        "UNKNOWN_MANDATE" => "UNKNOWN_MANDATE",
        "PAY_AMOUNT_UNREADABLE" => "PAY_AMOUNT_UNREADABLE",
        "PAY_AMOUNT_INVALID" => "PAY_AMOUNT_INVALID",
        "PAY_CURRENCY_MISMATCH" => "PAY_CURRENCY_MISMATCH",
        "PAY_JOURNAL_UNAVAILABLE" => "PAY_JOURNAL_UNAVAILABLE",
        "PAY_NOT_FOUND" => "PAY_NOT_FOUND",
        "PAY_UNKNOWN" => "PAY_UNKNOWN",
        "PAY_STILL_UNKNOWN" => "PAY_STILL_UNKNOWN",
        "PAY_MANDATE_CONSUMED" => "PAY_MANDATE_CONSUMED",
        "PAY_INVALID_TRANSITION" => "PAY_INVALID_TRANSITION",
        "PAY_EVIDENCE_REQUIRED" => "PAY_EVIDENCE_REQUIRED",
        "REPLAY_PREFLIGHT_REFUSED" => "REPLAY_PREFLIGHT_REFUSED",
        "REPLAY_OUTCOME_UNKNOWN" => "REPLAY_OUTCOME_UNKNOWN",
        "MISSING_IDEMPOTENCY_KEY" => "MISSING_IDEMPOTENCY_KEY",
        "DUPLICATE_IDEMPOTENCY_KEY" => "DUPLICATE_IDEMPOTENCY_KEY",
        "IDEMPOTENCY_KEY_CONFLICT" => "IDEMPOTENCY_KEY_CONFLICT",
        "ALREADY_EXECUTED" => "ALREADY_EXECUTED",
        "FORBIDDEN_IN_REPLAY" => "FORBIDDEN_IN_REPLAY",
        "CONTINUATION_AFTER_FAILURE_FORBIDDEN" => "CONTINUATION_AFTER_FAILURE_FORBIDDEN",
        "PRESS_SENSITIVE_FIELD" => "PRESS_SENSITIVE_FIELD",
        "UPLOAD_NOT_APPROVED" => "UPLOAD_NOT_APPROVED",
        "PAY_TARGET_UNREADABLE" => "PAY_TARGET_UNREADABLE",
        "PAY_MARKER_PREEXISTING" => "PAY_MARKER_PREEXISTING",
        _ => "INTERNAL_ERROR",
    }
}

fn map_cdp_error(cdp_code: &str, fallback: &'static str, message: &str) -> EngineError {
    let trimmed = cdp_code.trim();
    // BROWSER-CLIENT-01: actionable errors. Root/Chrome-missing
    // passthrough with a typed nextStep; launch-phase EOF is a
    // launch failure (browser kabhi available tha hi nahi), not
    // generic unavailability. Details value-free hain.
    match trimmed {
        "ROOT_FORBIDDEN" => {
            return EngineError::with_details(
                "ROOT_FORBIDDEN",
                "Chrome root user ke saath sandbox mein nahi chal sakta, isliye browser start nahi hua. Nexus ko normal (non-root) user se chalao aur phir try karo.",
                json!({
                    "runningAsRoot": true,
                    "cause": "ROOT_FORBIDDEN",
                    "nextStep": {
                        "kind": "rerun_as_non_root",
                        "message": "Run Nexus as a normal non-root user, then retry. Do not add --no-sandbox."
                    }
                }),
            );
        }
        "CHROME_NOT_FOUND" => {
            return EngineError::with_details(
                "CHROME_NOT_FOUND",
                "Chrome/Chromium binary nahi mila, isliye browser start nahi hua.",
                json!({
                    "cause": "CHROME_NOT_FOUND",
                    "nextStep": {
                        "kind": "install_chrome_or_set_path",
                        "message": "Install Chrome/Chromium or set NEXUS_CHROME_PATH, then retry."
                    }
                }),
            );
        }
        "EGRESS_GATE_FAILED" => {
            return EngineError::new(
                "EGRESS_GATE_FAILED",
                format!("{}: EGRESS_GATE_FAILED", message),
            );
        }
        "PROXY_BRIDGE_FAILED" => {
            return EngineError::new(
                "PROXY_BRIDGE_FAILED",
                format!("{}: PROXY_BRIDGE_FAILED", message),
            );
        }
        "PROXY_CONFIG_INVALID" => {
            return EngineError::new(
                "PROXY_CONFIG_INVALID",
                format!("{}: PROXY_CONFIG_INVALID", message),
            );
        }
        _ => {}
    }
    let code = match trimmed {
        "TIMEOUT" | "CDP_TIMEOUT" => "TIMEOUT",
        "BROWSER_LAUNCH_FAILED" => "BROWSER_LAUNCH_FAILED",
        "CDP_EOF" | "CDP_NO_SESSION" if fallback == "BROWSER_LAUNCH_FAILED" => {
            "BROWSER_LAUNCH_FAILED"
        }
        "BROWSER_UNAVAILABLE" | "CDP_EOF" | "CDP_NO_SESSION" => "BROWSER_UNAVAILABLE",
        "SESSION_CLOSED" | "CDP_CLOSED" | "CDP_INTERRUPTED" => "SESSION_CLOSED",
        "NAVIGATION_FAILED" => "NAVIGATION_FAILED",
        _ => fallback,
    };
    if matches!(
        trimmed,
        "CDP_EOF" | "CDP_NO_SESSION" | "BROWSER_UNAVAILABLE"
    ) {
        let phase = if code == "BROWSER_LAUNCH_FAILED" {
            "launch"
        } else {
            "session"
        };
        return EngineError::with_details(
            code,
            format!("{}: {}", message, trimmed),
            json!({
                "cause": trimmed,
                "phase": phase,
                "nextStep": {
                    "kind": "restart_session",
                    "message": "Restart the Nexus session, then retry. If it repeats, run the sandbox probe."
                }
            }),
        );
    }
    EngineError::new(code, format!("{}: {}", message, trimmed))
}

fn extract_cmd_id(cmd: &Value) -> Value {
    match cmd.as_object().and_then(|o| o.get("id")) {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(s)) => Value::String(s.clone()),
        Some(other) => Value::String(value_to_string(other)),
    }
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_string(),
        other => other.to_string(),
    }
}

fn normalize_timeout_ms(raw: Option<&Value>) -> Result<u64, EngineError> {
    match raw {
        None | Some(Value::Null) => Ok(DEFAULT_TIMEOUT_MS),
        Some(v) => {
            let n = v
                .as_u64()
                .or_else(|| {
                    v.as_f64()
                        .filter(|f| f.is_finite() && *f >= 0.0)
                        .map(|f| f as u64)
                })
                .ok_or_else(|| {
                    EngineError::new(
                        "MALFORMED_INPUT",
                        format!(
                            "timeoutMs must be between {} and {}",
                            MIN_TIMEOUT_MS, MAX_TIMEOUT_MS
                        ),
                    )
                })?;
            if !(MIN_TIMEOUT_MS..=MAX_TIMEOUT_MS).contains(&n) {
                return Err(EngineError::new(
                    "MALFORMED_INPUT",
                    format!(
                        "timeoutMs must be between {} and {}",
                        MIN_TIMEOUT_MS, MAX_TIMEOUT_MS
                    ),
                ));
            }
            Ok(n)
        }
    }
}

fn extract_target_value(obj: &Map<String, Value>) -> Result<&Value, EngineError> {
    obj.get("target")
        .or_else(|| obj.get("ref"))
        .or_else(|| obj.get("selector"))
        .ok_or_else(|| {
            EngineError::new(
                "MALFORMED_INPUT",
                "Target must be a ref (e.g. \"e1\"), CSS selector, or { ref | selector | text | role } object",
            )
        })
}

fn normalize_target(raw: &Value) -> Result<TargetSpec, EngineError> {
    if let Some(s) = raw.as_str() {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "Target cannot be empty",
            ));
        }
        if is_ref_syntax(trimmed) {
            return Ok(TargetSpec::Ref(trimmed.to_string()));
        }
        return Ok(TargetSpec::Selector(trimmed.to_string()));
    }

    if let Some(obj) = raw.as_object() {
        if let Some(r) = obj
            .get("ref")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(TargetSpec::Ref(r.to_string()));
        }
        if let Some(sel) = obj
            .get("selector")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(TargetSpec::Selector(sel.to_string()));
        }
        if let Some(txt) = obj
            .get("text")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return Ok(TargetSpec::Text(txt.to_string()));
        }
        if let Some(role) = obj
            .get("role")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let name = obj.get("name").and_then(Value::as_str).map(str::to_string);
            return Ok(TargetSpec::Role {
                role: role.to_string(),
                name,
            });
        }
    }

    Err(EngineError::new(
        "MALFORMED_INPUT",
        "Target must be a ref (e.g. \"e1\"), CSS selector, or { ref | selector | text | role } object",
    ))
}

fn is_ref_syntax(s: &str) -> bool {
    if let Some(rest) = s.strip_prefix('e') {
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
    } else {
        false
    }
}

fn validate_navigation_url(raw: &str) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(EngineError::new(
            "INVALID_URL",
            "Navigation URL must be a non-empty string",
        ));
    }

    if has_authority_userinfo(trimmed) {
        return Err(EngineError::new(
            "INVALID_URL",
            "Navigation URL must not include userinfo credentials",
        ));
    }

    let parsed = Url::parse(trimmed)
        .map_err(|_| EngineError::new("INVALID_URL", "Malformed navigation URL"))?;

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(EngineError::new(
            "INVALID_URL",
            "Navigation URL must not include userinfo credentials",
        ));
    }

    let scheme = parsed.scheme();
    if !matches!(scheme, "http" | "https" | "about") {
        return Err(EngineError::with_details(
            "INVALID_URL",
            format!("Disallowed URL scheme \"{scheme}:\""),
            json!({ "protocol": format!("{}:", scheme) }),
        ));
    }

    if scheme == "about" && trimmed != "about:blank" {
        return Err(EngineError::new(
            "INVALID_URL",
            "Only about:blank is permitted for about: URLs",
        ));
    }

    Ok(parsed.to_string())
}

fn has_authority_userinfo(raw: &str) -> bool {
    if let Some(pos) = raw.find("://") {
        let after = &raw[pos + 3..];
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        return after[..end].contains('@');
    }
    false
}

fn is_sensitive_query_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "token"
            | "access_token"
            | "id_token"
            | "refresh_token"
            | "auth"
            | "secret"
            | "password"
            | "passwd"
            | "pwd"
            | "key"
            | "apikey"
            | "api_key"
            | "access_key"
            | "credential"
            | "session"
            | "sid"
            | "cookie"
            | "jwt"
            | "bearer"
            | "sig"
            | "signature"
            | "oauth"
    ) || lower.contains("token")
        || lower.contains("secret")
        || lower.contains("password")
        || lower.ends_with("_key")
        || lower.starts_with("key_")
}

/// EGRESS-02 host-level territory guard shared by the SOCKS5 egress
/// gate and `bundle_document_guard`. Fail-closed on every doubt:
/// empty host, missing/corrupt/symlinked store, unapproved or
/// expired bundle, undeclared host.
///
/// The parsed store is cached keyed by (mtime, len) from
/// `symlink_metadata`: any store write (spend, approve, tamper)
/// changes the key and the next request re-parses; a symlink swap
/// is refused the same way `load_bundles` refuses it. Expiry is
/// judged per request against the live clock. A failed load is
/// never cached.
fn bundle_host_guard(
    bundle_path: std::path::PathBuf,
    bundle_id: Option<String>,
    pin: Option<(String, String, u16)>,
) -> crate::proxy::HostGuard {
    type StoreKey = (std::time::SystemTime, u64);
    let cache: std::sync::Mutex<Option<(StoreKey, Vec<crate::bundle::Bundle>)>> =
        std::sync::Mutex::new(None);
    std::sync::Arc::new(move |host: &str, port: u16| {
        if host.is_empty() || port == 0 {
            return false;
        }
        // Agent47 pin: SOCKS sees host:port, so a parallel task
        // pinned to one origin cannot even open TCP to another
        // declared origin's port (Dream foreign-probe shape).
        if let Some((_, pin_host, pin_port)) = &pin {
            if host != pin_host || port != *pin_port {
                return false;
            }
        }
        let Some(id) = bundle_id.as_deref() else {
            return false;
        };
        let key: Option<StoreKey> = std::fs::symlink_metadata(&bundle_path).ok().and_then(|md| {
            if md.file_type().is_symlink() || !md.is_file() {
                return None;
            }
            md.modified().ok().map(|m| (m, md.len()))
        });
        let mut guard = match cache.lock() {
            Ok(g) => g,
            Err(_) => return false,
        };
        let fresh = match (&key, &*guard) {
            (Some(k), Some((ck, _))) => k == ck,
            _ => false,
        };
        if !fresh {
            match crate::bundle::load_bundles(&bundle_path) {
                Ok(bundles) => {
                    // Cache only under a stat key; an unstatable
                    // store is decided from this load alone.
                    *guard = key.map(|k| (k, bundles.clone()));
                    if guard.is_none() {
                        return bundles.iter().find(|b| b.id == id).is_some_and(|b| {
                            b.host_port_declared(host, port, crate::bundle::now_unix())
                                .is_ok()
                        });
                    }
                }
                Err(_) => {
                    *guard = None;
                    return false;
                }
            }
        }
        guard
            .as_ref()
            .and_then(|(_, bundles)| bundles.iter().find(|b| b.id == id))
            .is_some_and(|b| {
                b.host_port_declared(host, port, crate::bundle::now_unix())
                    .is_ok()
            })
    })
}

/// FETCH-01/EGRESS-01 territory guard: may this URL be requested
/// under the bundle? Wraps `bundle_host_guard`, preserving
/// about:blank (reset/initial), `blob:` inner-origin stripping, and
/// URL host extraction.
fn bundle_document_guard(
    bundle_path: std::path::PathBuf,
    bundle_id: Option<String>,
    pin: Option<(String, String, u16)>,
) -> crate::cdp::FetchGuard {
    // Agent47: judge the exact origin from the full URL. The
    // store-loading/cache logic lives in bundle_host_guard; this
    // wrapper additionally enforces scheme (downgrade, scheme
    // confusion, userinfo) which SOCKS cannot see. To reuse the
    // cached store, territory is checked as host:port through
    // the host guard plus scheme-class/port pinning here against
    // the declared patterns via a second origin check below.
    let host_guard = bundle_host_guard(bundle_path.clone(), bundle_id.clone(), pin.clone());
    let origin_guard = bundle_origin_guard(bundle_path, bundle_id);
    std::sync::Arc::new(move |url: &str| {
        let url = url.trim();
        if url == "about:blank" || url.starts_with("about:blank#") {
            return true;
        }
        let inner = url.strip_prefix("blob:").unwrap_or(url);
        let Some((scheme, host, port)) = origin_from_url(inner) else {
            return false;
        };
        if !pin_allows(pin.as_ref(), &scheme, &host, port) {
            return false;
        }
        host_guard(&host, port) && origin_guard(&scheme, &host, port)
    })
}

type OriginGuard = std::sync::Arc<dyn Fn(&str, &str, u16) -> bool + Send + Sync>;

/// Origin-exact territory guard over the bundle store (agent47).
/// Same fail-closed store handling as `bundle_host_guard`
/// (symlink/corrupt/unapproved/expired all refuse), judged on
/// scheme+host+effective port via `Bundle::origin_declared`.
fn bundle_origin_guard(bundle_path: std::path::PathBuf, bundle_id: Option<String>) -> OriginGuard {
    type StoreKey = (std::time::SystemTime, u64);
    let cache: std::sync::Mutex<Option<(StoreKey, Vec<crate::bundle::Bundle>)>> =
        std::sync::Mutex::new(None);
    std::sync::Arc::new(move |scheme: &str, host: &str, port: u16| {
        let Some(id) = bundle_id.as_deref() else {
            return false;
        };
        let key: Option<StoreKey> = std::fs::symlink_metadata(&bundle_path).ok().and_then(|md| {
            if md.file_type().is_symlink() || !md.is_file() {
                return None;
            }
            md.modified().ok().map(|m| (m, md.len()))
        });
        let mut guard = match cache.lock() {
            Ok(g) => g,
            Err(_) => return false,
        };
        let fresh = match (&key, &*guard) {
            (Some(k), Some((ck, _))) => k == ck,
            _ => false,
        };
        if !fresh {
            match crate::bundle::load_bundles(&bundle_path) {
                Ok(bundles) => {
                    *guard = key.map(|k| (k, bundles.clone()));
                    if guard.is_none() {
                        return bundles.iter().find(|b| b.id == id).is_some_and(|b| {
                            b.origin_declared(scheme, host, port, crate::bundle::now_unix())
                                .is_ok()
                        });
                    }
                }
                Err(_) => {
                    *guard = None;
                    return false;
                }
            }
        }
        guard
            .as_ref()
            .and_then(|(_, bundles)| bundles.iter().find(|b| b.id == id))
            .is_some_and(|b| {
                b.origin_declared(scheme, host, port, crate::bundle::now_unix())
                    .is_ok()
            })
    })
}

/// Agent47 pin check: exact host+port, scheme in the same
/// security class as the pin (`http` pin admits `ws` to the same
/// endpoint; `https` pin never admits plaintext).
fn pin_allows(pin: Option<&(String, String, u16)>, scheme: &str, host: &str, port: u16) -> bool {
    match pin {
        None => true,
        Some((pin_scheme, pin_host, pin_port)) => {
            host == pin_host
                && port == *pin_port
                && matches!(
                    (pin_scheme.as_str(), scheme),
                    ("https", "https" | "wss") | ("http", "http" | "ws")
                )
        }
    }
}

/// Exact origin of a URL for bundle authorization (agent47):
/// (scheme, lowercase host, effective port). Only web schemes;
/// userinfo, hostless and unparseable URLs are None
/// (fail-closed upstream). This is the agent23 fix at the
/// extraction layer: scheme confusion (`file://`, `ftp://`,
/// `chrome-extension://` with a declared host) and userinfo
/// lookalikes never produce an origin.
pub(crate) fn origin_from_url(raw: &str) -> Option<(String, String, u16)> {
    let url = Url::parse(raw.trim()).ok()?;
    let scheme = url.scheme();
    if !matches!(scheme, "http" | "https" | "ws" | "wss") {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let port = url.port_or_known_default()?;
    if port == 0 {
        return None;
    }
    Some((scheme.to_string(), host, port))
}

/// Host of a URL for bundle authorization. None for about:blank,
/// unparseable, or hostless URLs (fail-closed upstream).
fn host_from_url(raw: &str) -> Option<String> {
    Url::parse(raw.trim())
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
}

/// CLICK-01: Page.getFrameTree result se main-frame (url, loader).
/// Batch confirm mein yahi parse hota hai taaki reconcile ko dusra
/// roundtrip na karna pade. Malformed = None, caller probe karega.
/// Runtime.callFunctionOn params — call_on_object aur FILL-01 ke
/// insert+confirm batch dono yahi banate hain taaki batch wala
/// confirm sequential wale se kabhi alag na ho.
fn object_call_params(
    object_id: &str,
    fn_decl: &str,
    args: Vec<Value>,
    return_by_value: bool,
) -> Value {
    let call_args: Vec<Value> = args.into_iter().map(|v| json!({ "value": v })).collect();
    json!({
        "awaitPromise": fn_decl == crate::browse::PREPARE,
        "objectId": object_id,
        "functionDeclaration": fn_decl,
        "arguments": call_args,
        "returnByValue": return_by_value,
    })
}

/// Plain-fill prepare refusal ka error. Sensitive field ka
/// code alag aur saaf hai: caller ko pata chale ki raasta
/// secretRef hai, doosri koshish plain value se kabhi nahi.
fn fill_prepare_error(reason: &str) -> EngineError {
    if let Some(e) = page_actions::fill_wrong_control(reason) {
        return e;
    }
    match reason {
        "sensitive_field" => EngineError::new(
            "PLAIN_FILL_SENSITIVE_FIELD",
            "Plain fill refuses password/one-time-code fields; use secretRef",
        ),
        "detached" => EngineError::new("STALE_REF", "Target cannot be filled (detached)"),
        other => EngineError::new(
            "UNSUPPORTED_OP",
            format!("Target cannot be filled ({other})"),
        ),
    }
}

/// FILL-01: JS_UNIQUE_PREPARE_FILL ke jawab ko classify karo.
/// Node objectId = taiyaar element; number = match count;
/// string = prepare refusal reason. Baaki sab fail-closed.
fn parse_unique_prepare(value: &Value) -> Result<String, EngineError> {
    if let Some(n) = value.get("value").and_then(Value::as_u64) {
        if n == 0 {
            return Err(EngineError::new(
                "TARGET_NOT_FOUND",
                "Target element not found",
            ));
        }
        return Err(EngineError::with_details(
            "AMBIGUOUS_TARGET",
            format!(
                "Ambiguous target matched {} elements; refine target or use discover ref",
                n
            ),
            json!({ "count": n }),
        ));
    }
    if let Some(reason) = value.get("value").and_then(Value::as_str) {
        return Err(fill_prepare_error(reason));
    }
    value
        .get("objectId")
        .and_then(Value::as_str)
        .filter(|_| value.get("subtype").and_then(Value::as_str) == Some("node"))
        .map(str::to_string)
        .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Expected node handle"))
}

fn parse_main_frame(tree: &Value) -> Option<(String, Option<String>)> {
    let frame = tree.get("frameTree")?.get("frame")?;
    Some((
        frame
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        frame
            .get("loaderId")
            .and_then(Value::as_str)
            .map(str::to_string),
    ))
}

/// Document identity of a URL: everything except the fragment.
/// Fragment-only changes are same-document by definition.
fn url_document_key(raw: &str) -> String {
    match Url::parse(raw.trim()) {
        Ok(mut u) => {
            u.set_fragment(None);
            u.to_string()
        }
        Err(_) => raw.trim().to_string(),
    }
}

/// True when the main-frame document was replaced. LoaderId is
/// authoritative when both sides are known (changed = replaced,
/// same = same-document pushState/hash). Without loaders, fall back
/// to frameNavigated / context invalidation / document-key change.
/// IDLE-P99-01: bounded wait for a navigation to *start* after a
/// nav-likely click/press. Bundle mode keeps the full 250ms
/// window because the click-level landing verdict (BUNDLE-GATE-03)
/// depends on observing the landing; a vanished target keeps it
/// too (the click may have replaced the document). Non-bundle
/// nav-likely actions use 10ms: the wait returns early on a nav
/// signal, so only non-navigating actions pay it, and a
/// navigation starting later is caught by the next op's
/// reconcile exactly as one starting after 250ms already was.
fn nav_start_wait_ms(bundle_mode: bool, target_disconnected: bool) -> u64 {
    if bundle_mode || target_disconnected {
        250
    } else {
        10
    }
}

fn navigation_detected(
    prev_url: Option<&str>,
    prev_loader: Option<&str>,
    new_url: &str,
    new_loader: Option<&str>,
    frame_navigated: bool,
    context_changed: bool,
) -> bool {
    if let (Some(prev), Some(new)) = (prev_loader, new_loader) {
        return prev != new;
    }
    if frame_navigated || context_changed {
        return true;
    }
    match prev_url {
        Some(prev) => url_document_key(prev) != url_document_key(new_url),
        None => false,
    }
}

/// WAIT-FOLLOW-STOP-01 decision (evidence: reports/WAIT-FOLLOW-STOP-01.md):
/// a standalone lifecycle wait completes only on the document first
/// observed. Follow was measured silently PASSing on a foreign-host
/// replacement (extract then returned the foreign document); stop
/// costs the caller one explicit re-wait (~1ms once loaded).
#[derive(Debug, PartialEq, Eq)]
enum WaitReplacement {
    Same,
    AdoptBaseline,
    Replaced,
}

/// WAIT-RACE-01 (agent36 P1): navigate `waitUntil` is a strict
/// enum. Absent means domcontentloaded; anything else present
/// (typo, "settled", non-string) is malformed, never a silent
/// downgrade. Same allowlist apispec.rs already enforces.
fn parse_wait_until(obj: &Map<String, Value>) -> Result<&'static str, EngineError> {
    match obj.get("waitUntil") {
        None => Ok("domcontentloaded"),
        Some(Value::String(w)) => match w.as_str() {
            "domcontentloaded" => Ok("domcontentloaded"),
            "load" => Ok("load"),
            "networkidle" => Ok("networkidle"),
            _ => Err(EngineError::new(
                "MALFORMED_INPUT",
                "navigate \"waitUntil\" must be domcontentloaded|load|networkidle",
            )),
        },
        Some(_) => Err(EngineError::new(
            "MALFORMED_INPUT",
            "navigate \"waitUntil\" must be domcontentloaded|load|networkidle",
        )),
    }
}

fn wait_replacement_decision(
    baseline: &(Option<String>, Option<String>),
    current: &(Option<String>, Option<String>),
) -> WaitReplacement {
    let (bf, bl) = baseline;
    let (cf, cl) = current;
    if bf.is_some() && cf.is_some() && bf != cf {
        return WaitReplacement::Replaced;
    }
    match (bl, cl) {
        (Some(b), Some(c)) if b != c => WaitReplacement::Replaced,
        (Some(_), None) => WaitReplacement::Replaced,
        (None, Some(_)) => WaitReplacement::AdoptBaseline,
        _ => WaitReplacement::Same,
    }
}

/// DOCUMENT_REPLACED details are value-free by default (Dot
/// boundary, 2026-12-19): never echo the replacement destination,
/// only whether its origin differs from the baseline document's.
/// An unparseable side cannot prove same origin, so it reports
/// changed (fail closed). A re-wait confirms readiness only; it
/// is not permission to read the replacement — read/extract check
/// their own current scope.
fn document_replaced_details(baseline_url: &str, new_url: &str) -> Value {
    let origin = |raw: &str| {
        Url::parse(raw).ok().map(|u| {
            (
                u.scheme().to_string(),
                u.host_str().map(str::to_string),
                u.port_or_known_default(),
            )
        })
    };
    let origin_changed = match (origin(baseline_url), origin(new_url)) {
        (Some(a), Some(b)) => a != b,
        _ => true,
    };
    json!({
        "documentReplaced": true,
        "origin_changed": origin_changed,
    })
}

fn sanitize_observation_url(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let Ok(mut parsed) = Url::parse(raw) else {
        return String::new();
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        let _ = parsed.set_username("");
        let _ = parsed.set_password(None);
    }
    parsed.set_fragment(None);
    if parsed.query().is_some() {
        let kept: Vec<(String, String)> = parsed
            .query_pairs()
            .filter(|(k, _)| !is_sensitive_query_key(k))
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        if kept.is_empty() {
            parsed.set_query(None);
        } else {
            parsed.query_pairs_mut().clear().extend_pairs(kept);
        }
    }
    parsed.to_string()
}

/// Cap for an element name returned from the page. The page must
/// return the full name up to this cap and drop it entirely above
/// the cap: cutting a name in-page before Rust redaction can split
/// a mirrored secret so the fragment no longer matches the
/// registry and survives whitespace collapse into the label.
const MAX_ELEMENT_NAME_CHARS: usize = 8192;

fn element_label(raw_name: &str, secrets: &SecretRegistry) -> String {
    // Mirror the in-page cap-and-drop: an over-cap name is dropped
    // entirely, never cut, so no secret fragment can survive.
    if raw_name.chars().count() > MAX_ELEMENT_NAME_CHARS {
        return String::new();
    }
    sanitize_page_text_with(raw_name, 120, true, secrets).0
}

fn sanitize_page_text_with(
    raw: &str,
    max_bytes: usize,
    collapse_ws: bool,
    secrets: &SecretRegistry,
) -> (String, usize, bool) {
    let pre_redacted = if secrets.is_empty() {
        raw.to_string()
    } else {
        secrets.redact(raw)
    };
    let mut cleaned = String::with_capacity(pre_redacted.len().min(max_bytes + 64));
    for ch in pre_redacted.chars() {
        let code = ch as u32;
        let is_disallowed_ctrl =
            (code <= 0x08) || (0x0B..=0x1F).contains(&code) || (0x7F..=0x9F).contains(&code);
        if !is_disallowed_ctrl {
            cleaned.push(ch);
        }
    }
    let normalized = if collapse_ws {
        let mut out = String::with_capacity(cleaned.len());
        let mut in_ws = false;
        for ch in cleaned.trim().chars() {
            if ch.is_whitespace() {
                if !in_ws {
                    out.push(' ');
                    in_ws = true;
                }
            } else {
                out.push(ch);
                in_ws = false;
            }
        }
        out
    } else {
        cleaned
    };

    let redacted = if secrets.is_empty() {
        normalized
    } else {
        secrets.redact(&normalized)
    };
    truncate_utf8(&redacted, max_bytes)
}

fn truncate_utf8(input: &str, max_bytes: usize) -> (String, usize, bool) {
    let limit = max_bytes.max(1);
    if input.len() <= limit {
        return (input.to_string(), input.len(), false);
    }
    let mut end = limit;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    let sliced = &input[..end];
    (sliced.to_string(), sliced.len(), true)
}

const REDACTED_MARKER: &str = "[REDACTED]";

#[derive(Default)]
pub(crate) struct SecretRegistry {
    entries: Vec<SecretVariants>,
}

struct SecretVariants {
    raw: String,
    raw_lower: String,
    reversed_lower: String,
    literal_ci_patterns: Vec<String>,
    base64_patterns: Vec<String>,
}

impl std::fmt::Debug for SecretRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretRegistry")
            .field("count", &self.entries.len())
            .field("values", &REDACTED_MARKER)
            .finish()
    }
}

fn push_unique(list: &mut Vec<String>, value: String) {
    if !value.is_empty() && !list.contains(&value) {
        list.push(value);
    }
}

fn encode_base64(bytes: &[u8], alphabet: &[u8; 64], pad: bool) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };
        out.push(alphabet[(b0 >> 2) as usize] as char);
        out.push(alphabet[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(alphabet[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else if pad {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(alphabet[(b2 & 0x3f) as usize] as char);
        } else if pad {
            out.push('=');
        }
    }
    out
}

fn encode_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn url_encode_bytes(bytes: &[u8], space_as_plus: bool, encode_all: bool) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 3);
    for &b in bytes {
        if !encode_all && (b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~')) {
            out.push(b as char);
        } else if space_as_plus && b == b' ' {
            out.push('+');
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn html_escape_basic(s: &str, apos: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str(apos),
            _ => out.push(ch),
        }
    }
    out
}

fn json_escape_inner(s: &str) -> String {
    serde_json::to_string(s)
        .ok()
        .and_then(|j| j.strip_prefix('"')?.strip_suffix('"').map(str::to_string))
        .unwrap_or_default()
}

fn build_secret_variants(secret: &str) -> SecretVariants {
    const B64_STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    const B64_URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let bytes = secret.as_bytes();
    let raw_lower = secret.to_lowercase();
    let reversed: String = secret.chars().rev().collect();
    let reversed_lower = reversed.to_lowercase();

    let mut literal_ci_patterns = Vec::new();
    push_unique(&mut literal_ci_patterns, raw_lower.clone());
    push_unique(&mut literal_ci_patterns, reversed_lower.clone());
    push_unique(&mut literal_ci_patterns, encode_hex_lower(bytes));
    push_unique(
        &mut literal_ci_patterns,
        url_encode_bytes(bytes, false, false),
    );
    push_unique(
        &mut literal_ci_patterns,
        url_encode_bytes(bytes, true, false),
    );
    push_unique(
        &mut literal_ci_patterns,
        url_encode_bytes(bytes, false, true),
    );
    push_unique(
        &mut literal_ci_patterns,
        html_escape_basic(secret, "&#39;").to_lowercase(),
    );
    push_unique(
        &mut literal_ci_patterns,
        html_escape_basic(secret, "&#x27;").to_lowercase(),
    );
    push_unique(
        &mut literal_ci_patterns,
        html_escape_basic(secret, "&apos;").to_lowercase(),
    );
    push_unique(
        &mut literal_ci_patterns,
        json_escape_inner(secret).to_lowercase(),
    );
    // Keep longer patterns first so e.g. escaped forms match before shorter ones.
    literal_ci_patterns.sort_by_key(|a| std::cmp::Reverse(a.len()));

    let mut base64_patterns = Vec::new();
    push_unique(&mut base64_patterns, encode_base64(bytes, B64_STD, true));
    push_unique(&mut base64_patterns, encode_base64(bytes, B64_STD, false));
    push_unique(&mut base64_patterns, encode_base64(bytes, B64_URL, true));
    push_unique(&mut base64_patterns, encode_base64(bytes, B64_URL, false));
    base64_patterns.sort_by_key(|a| std::cmp::Reverse(a.len()));

    SecretVariants {
        raw: secret.to_string(),
        raw_lower,
        reversed_lower,
        literal_ci_patterns,
        base64_patterns,
    }
}

fn find_exact_spans(haystack: &str, needle: &str, out: &mut Vec<(usize, usize)>) {
    if needle.is_empty() || needle.len() > haystack.len() {
        return;
    }
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let end = abs + needle.len();
        out.push((abs, end));
        start = abs + needle.chars().next().map_or(1, char::len_utf8);
    }
}

fn find_ci_spans_mapped(
    haystack: &str,
    map: &[(usize, usize)],
    needle_lower: &str,
    out: &mut Vec<(usize, usize)>,
) {
    if needle_lower.is_empty() || needle_lower.len() > haystack.len() {
        return;
    }
    if needle_lower.is_ascii() && haystack.is_ascii() {
        let h = haystack.as_bytes();
        let n = needle_lower.as_bytes();
        let mut i = 0;
        while i + n.len() <= h.len() {
            if h[i..i + n.len()].eq_ignore_ascii_case(n) {
                let end = i + n.len();
                out.push((map[i].0, map[end - 1].1));
                i += 1;
            } else {
                i += 1;
            }
        }
        return;
    }
    let mut lower = String::with_capacity(haystack.len());
    let mut lower_map: Vec<(usize, usize)> = Vec::with_capacity(haystack.len());
    for (idx, ch) in haystack.char_indices() {
        let orig_span = map[idx];
        let last_end = map[idx + ch.len_utf8() - 1].1;
        let span = (orig_span.0, last_end);
        for lch in ch.to_lowercase() {
            let l_len = lch.len_utf8();
            lower.push(lch);
            for _ in 0..l_len {
                lower_map.push(span);
            }
        }
    }
    let mut start = 0;
    while let Some(pos) = lower[start..].find(needle_lower) {
        let abs = start + pos;
        let end = abs + needle_lower.len();
        out.push((lower_map[abs].0, lower_map[end - 1].1));
        start = abs + needle_lower.chars().next().map_or(1, char::len_utf8);
    }
}

fn find_exact_spans_mapped(
    haystack: &str,
    map: &[(usize, usize)],
    needle: &str,
    out: &mut Vec<(usize, usize)>,
) {
    if needle.is_empty() || needle.len() > haystack.len() {
        return;
    }
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let end = abs + needle.len();
        out.push((map[abs].0, map[end - 1].1));
        start = abs + needle.chars().next().map_or(1, char::len_utf8);
    }
}

fn identity_byte_map(s: &str) -> Vec<(usize, usize)> {
    let mut map = Vec::with_capacity(s.len());
    for (i, ch) in s.char_indices() {
        let span = (i, i + ch.len_utf8());
        for _ in 0..ch.len_utf8() {
            map.push(span);
        }
    }
    map
}

fn push_mapped_char(
    out: &mut String,
    map: &mut Vec<(usize, usize)>,
    ch: char,
    span: (usize, usize),
) {
    out.push(ch);
    for _ in 0..ch.len_utf8() {
        map.push(span);
    }
}

fn decode_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn project_url_decoded(input: &str, plus_as_space: bool) -> (String, Vec<(usize, usize)>) {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut map = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if plus_as_space && bytes[i] == b'+' {
            push_mapped_char(&mut out, &mut map, ' ', (i, i + 1));
            i += 1;
            continue;
        }
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (
                decode_hex_nibble(bytes[i + 1]),
                decode_hex_nibble(bytes[i + 2]),
            ) {
                let first = (hi << 4) | lo;
                if first < 0x80 {
                    push_mapped_char(&mut out, &mut map, first as char, (i, i + 3));
                    i += 3;
                    continue;
                }
                let group_start = i;
                let mut decoded = vec![first];
                i += 3;
                while i + 2 < bytes.len() && bytes[i] == b'%' {
                    if let (Some(h2), Some(l2)) = (
                        decode_hex_nibble(bytes[i + 1]),
                        decode_hex_nibble(bytes[i + 2]),
                    ) {
                        let b = (h2 << 4) | l2;
                        if b < 0x80 {
                            break;
                        }
                        decoded.push(b);
                        i += 3;
                    } else {
                        break;
                    }
                }
                let group_end = i;
                if let Ok(s) = std::str::from_utf8(&decoded) {
                    for ch in s.chars() {
                        push_mapped_char(&mut out, &mut map, ch, (group_start, group_end));
                    }
                } else {
                    for ch in input[group_start..group_end].chars() {
                        push_mapped_char(&mut out, &mut map, ch, (group_start, group_end));
                    }
                }
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        let len = ch.len_utf8();
        push_mapped_char(&mut out, &mut map, ch, (i, i + len));
        i += len;
    }
    (out, map)
}

fn try_decode_html_entity(input: &str, start: usize) -> Option<(char, usize)> {
    let rest = &input[start + 1..];
    let limit = rest.len().min(12);
    let semi = rest[..limit].find(';')?;
    let body = &rest[..semi];
    let ch = match body {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        _ => {
            if let Some(hex) = body.strip_prefix("#x").or_else(|| body.strip_prefix("#X")) {
                let code = u32::from_str_radix(hex, 16).ok()?;
                char::from_u32(code)?
            } else {
                let dec = body.strip_prefix('#')?;
                let code = dec.parse::<u32>().ok()?;
                char::from_u32(code)?
            }
        }
    };
    Some((ch, start + 1 + semi + 1))
}

fn project_html_decoded(input: &str) -> (String, Vec<(usize, usize)>) {
    let mut out = String::with_capacity(input.len());
    let mut map = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let ch = input[i..].chars().next().unwrap();
        if ch == '&' {
            if let Some((decoded, next)) = try_decode_html_entity(input, i) {
                push_mapped_char(&mut out, &mut map, decoded, (i, next));
                i = next;
                continue;
            }
        }
        let len = ch.len_utf8();
        push_mapped_char(&mut out, &mut map, ch, (i, i + len));
        i += len;
    }
    (out, map)
}

fn find_json_hex4(bytes: &[u8], start: usize) -> Option<u16> {
    if start + 4 > bytes.len() {
        return None;
    }
    let mut val = 0u16;
    for &b in &bytes[start..start + 4] {
        val = (val << 4) | u16::from(decode_hex_nibble(b)?);
    }
    Some(val)
}

fn project_json_unescaped(input: &str) -> (String, Vec<(usize, usize)>) {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut map = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let esc = bytes[i + 1];
            let decoded = match esc {
                b'"' => Some(('"', i + 2)),
                b'\\' => Some(('\\', i + 2)),
                b'/' => Some(('/', i + 2)),
                b'b' => Some(('\u{0008}', i + 2)),
                b'f' => Some(('\u{000c}', i + 2)),
                b'n' => Some(('\n', i + 2)),
                b'r' => Some(('\r', i + 2)),
                b't' => Some(('\t', i + 2)),
                b'u' => find_json_hex4(bytes, i + 2).and_then(|u1| {
                    if (0xD800..=0xDBFF).contains(&u1)
                        && i + 12 <= bytes.len()
                        && bytes[i + 6] == b'\\'
                        && bytes[i + 7] == b'u'
                    {
                        let u2 = find_json_hex4(bytes, i + 8)?;
                        if (0xDC00..=0xDFFF).contains(&u2) {
                            let cp =
                                0x10000 + ((u32::from(u1 - 0xD800)) << 10) + u32::from(u2 - 0xDC00);
                            return char::from_u32(cp).map(|c| (c, i + 12));
                        }
                        None
                    } else {
                        char::from_u32(u32::from(u1)).map(|c| (c, i + 6))
                    }
                }),
                _ => None,
            };
            if let Some((ch, next)) = decoded {
                push_mapped_char(&mut out, &mut map, ch, (i, next));
                i = next;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        let len = ch.len_utf8();
        push_mapped_char(&mut out, &mut map, ch, (i, i + len));
        i += len;
    }
    (out, map)
}

fn skip_html_tag_or_comment(input: &str, start: usize) -> Option<usize> {
    let rest = &input[start..];
    if let Some(stripped) = rest.strip_prefix("<!--") {
        let end = stripped.find("-->")?;
        return Some(start + 4 + end + 3);
    }
    let bytes = rest.as_bytes();
    if bytes.len() < 3 {
        return None;
    }
    let b1 = bytes[1];
    let looks_like_tag = b1.is_ascii_alphabetic()
        || ((b1 == b'/' || b1 == b'!' || b1 == b'?')
            && bytes
                .get(2)
                .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'-'));
    if !looks_like_tag {
        return None;
    }
    let mut quote: Option<u8> = None;
    for (idx, &b) in bytes.iter().enumerate().skip(1) {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(start + idx + 1),
            None => {}
        }
    }
    None
}

fn project_html_stripped(input: &str) -> (String, Vec<(usize, usize)>) {
    let mut out = String::with_capacity(input.len());
    let mut map = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let ch = input[i..].chars().next().unwrap();
        if ch == '<' {
            if let Some(next) = skip_html_tag_or_comment(input, i) {
                i = next;
                continue;
            }
        }
        if ch == '&' {
            if let Some((decoded, next)) = try_decode_html_entity(input, i) {
                push_mapped_char(&mut out, &mut map, decoded, (i, next));
                i = next;
                continue;
            }
        }
        let len = ch.len_utf8();
        push_mapped_char(&mut out, &mut map, ch, (i, i + len));
        i += len;
    }
    (out, map)
}

fn replace_spans_with_redacted(input: &str, mut spans: Vec<(usize, usize)>) -> String {
    if spans.is_empty() {
        return input.to_string();
    }
    spans.retain(|&(s, e)| {
        s < e && e <= input.len() && input.is_char_boundary(s) && input.is_char_boundary(e)
    });
    if spans.is_empty() {
        return input.to_string();
    }
    spans.sort_unstable_by_key(|&(s, e)| (s, e));
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(spans.len());
    for (s, e) in spans {
        if let Some(last) = merged.last_mut() {
            if s < last.1 {
                if e > last.1 {
                    last.1 = e;
                }
                continue;
            }
        }
        merged.push((s, e));
    }
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    for (s, e) in merged {
        out.push_str(&input[cursor..s]);
        out.push_str(REDACTED_MARKER);
        cursor = e;
    }
    out.push_str(&input[cursor..]);
    out
}

impl SecretRegistry {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn register(&mut self, secret: &str) -> Result<(), &'static str> {
        if secret.chars().count() < 4 {
            return Err("SECRET_VALUE_TOO_SHORT");
        }
        if self.entries.iter().any(|e| e.raw == secret) {
            return Ok(());
        }
        self.entries.push(build_secret_variants(secret));
        Ok(())
    }

    pub(crate) fn redact(&self, input: &str) -> String {
        if self.entries.is_empty() || input.is_empty() {
            return input.to_string();
        }
        let mut current = input.to_string();

        // Pass 1: direct literal matches (plain, reversed, hex, URL, HTML, JSON, case-changed, base64).
        let map = identity_byte_map(&current);
        let mut spans = Vec::new();
        for entry in &self.entries {
            for pat in &entry.literal_ci_patterns {
                find_ci_spans_mapped(&current, &map, pat, &mut spans);
            }
            for pat in &entry.base64_patterns {
                find_exact_spans(&current, pat, &mut spans);
            }
        }
        current = replace_spans_with_redacted(&current, spans);

        // Pass 2: URL-decoded projection (catches partial/mixed %XX encoding and form '+' spaces).
        if current.contains('%') {
            let (proj, pmap) = project_url_decoded(&current, false);
            let mut spans = Vec::new();
            for entry in &self.entries {
                find_ci_spans_mapped(&proj, &pmap, &entry.raw_lower, &mut spans);
                find_ci_spans_mapped(&proj, &pmap, &entry.reversed_lower, &mut spans);
                for pat in &entry.base64_patterns {
                    find_exact_spans_mapped(&proj, &pmap, pat, &mut spans);
                }
            }
            current = replace_spans_with_redacted(&current, spans);
        }
        if current.contains('+') {
            let (proj, pmap) = project_url_decoded(&current, true);
            let mut spans = Vec::new();
            for entry in &self.entries {
                find_ci_spans_mapped(&proj, &pmap, &entry.raw_lower, &mut spans);
                find_ci_spans_mapped(&proj, &pmap, &entry.reversed_lower, &mut spans);
            }
            current = replace_spans_with_redacted(&current, spans);
        }

        // Pass 3: JSON-unescaped projection (catches \/, \uXXXX, mixed escapes).
        if current.contains('\\') {
            let (proj, pmap) = project_json_unescaped(&current);
            let mut spans = Vec::new();
            for entry in &self.entries {
                find_ci_spans_mapped(&proj, &pmap, &entry.raw_lower, &mut spans);
                find_ci_spans_mapped(&proj, &pmap, &entry.reversed_lower, &mut spans);
                for pat in &entry.base64_patterns {
                    find_exact_spans_mapped(&proj, &pmap, pat, &mut spans);
                }
            }
            current = replace_spans_with_redacted(&current, spans);
        }

        // Pass 4: HTML-entity-decoded projection (catches numeric/hex/mixed HTML entities).
        if current.contains('&') {
            let (proj, pmap) = project_html_decoded(&current);
            let mut spans = Vec::new();
            for entry in &self.entries {
                find_ci_spans_mapped(&proj, &pmap, &entry.raw_lower, &mut spans);
                find_ci_spans_mapped(&proj, &pmap, &entry.reversed_lower, &mut spans);
                for pat in &entry.base64_patterns {
                    find_exact_spans_mapped(&proj, &pmap, pat, &mut spans);
                }
            }
            current = replace_spans_with_redacted(&current, spans);
        }

        // Pass 5: HTML-tag-stripped projection (catches tag/comment-split secrets in HTML mode).
        if current.contains('<') {
            let (proj, pmap) = project_html_stripped(&current);
            let mut spans = Vec::new();
            for entry in &self.entries {
                find_ci_spans_mapped(&proj, &pmap, &entry.raw_lower, &mut spans);
                find_ci_spans_mapped(&proj, &pmap, &entry.reversed_lower, &mut spans);
                for pat in &entry.literal_ci_patterns {
                    find_ci_spans_mapped(&proj, &pmap, pat, &mut spans);
                }
                for pat in &entry.base64_patterns {
                    find_exact_spans_mapped(&proj, &pmap, pat, &mut spans);
                }
            }
            current = replace_spans_with_redacted(&current, spans);
        }

        current
    }

    pub(crate) fn redact_value(&self, value: &mut Value) {
        if self.entries.is_empty() {
            return;
        }
        match value {
            Value::String(s) => {
                let redacted = self.redact(s);
                if redacted != *s {
                    *s = redacted;
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    self.redact_value(item);
                }
            }
            Value::Object(map) => {
                let key_changed = map.keys().any(|k| self.redact(k) != *k);
                if key_changed {
                    let old = std::mem::take(map);
                    for (k, mut v) in old {
                        let rk = self.redact(&k);
                        self.redact_value(&mut v);
                        map.insert(rk, v);
                    }
                } else {
                    for v in map.values_mut() {
                        self.redact_value(v);
                    }
                }
            }
            _ => {}
        }
    }
}

fn register_secret_before_insert<F>(
    secrets: &mut SecretRegistry,
    value: &str,
    insert: F,
) -> Result<(), EngineError>
where
    F: FnOnce(&SecretRegistry) -> Result<(), EngineError>,
{
    secrets.register(value).map_err(|code| {
        EngineError::new(
            static_error_code(code),
            "Secret fill refused: value must be at least 4 characters",
        )
    })?;
    insert(secrets)
}

fn redact_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        return text.to_string();
    }
    if secret.len() >= 4 {
        text.replace(secret, "[REDACTED]")
    } else {
        let mut out = text.to_string();
        for q in ['"', '\'', '`'] {
            let pat = format!("{}{}{}", q, secret, q);
            let rep = format!("{}[REDACTED]{}", q, q);
            out = out.replace(&pat, &rep);
        }
        out
    }
}

fn elapsed_ms(start: Instant) -> f64 {
    (start.elapsed().as_secs_f64() * 1000.0 * 1000.0).round() / 1000.0
}

fn parse_proc_ppid(status: &str) -> Option<u64> {
    for line in status.lines() {
        if let Some(val) = line.strip_prefix("PPid:") {
            return val.trim().parse::<u64>().ok();
        }
    }
    None
}

fn proc_status_of(pid: u64) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/status")).ok()
}

/// The light engine runs pages in its one process, which Nexus put in `jail`.
/// The process does not start when a part of the jail fails, so what the
/// kernel shows of that process here stands for all of it.
fn light_sandbox_evidence(engine: &Chrome) -> Result<Value, String> {
    let pid = engine.browser_pid().filter(|p| *p > 0);
    let pid = pid.ok_or("SANDBOX_BROWSER_MISMATCH")?;
    let status = proc_status_of(pid).ok_or("SANDBOX_EVIDENCE_MISSING")?;
    let (nnp, seccomp, filters) = parse_proc_sandbox_status(&status);
    if nnp != Some(1) || seccomp != Some(2) || filters.unwrap_or(0) < 1 {
        return Err("SANDBOX_FAILED".into());
    }
    Ok(json!({
        "ok": true, "sandboxed": true, "procVerified": true, "sameInstance": true,
        "engine": "moli", "browserPid": pid,
        "rendererCount": 1, "verifiedRenderers": 1,
        "noNewPrivs": nnp, "seccomp": seccomp, "seccompFilters": filters,
    }))
}

/// Same-instance sandbox proof (SANDBOX-SAME-01): the renderer
/// evidence must come from the browser process this handle
/// spawned, over that browser's own CDP connection.
///
/// A separate probe instance only proves the machine *can* run
/// Chrome sandboxed; it says nothing about the instance that
/// actually rendered the page under test. This verifier binds
/// three things together, fail-closed on any gap:
/// (1) the `SystemInfo.getProcessInfo` browser entry is exactly
/// `browser_pid` (the child we spawned), not another browser;
/// (2) every renderer is a descendant of that browser pid
/// (PPid chain), so an unrelated or stale pid cannot pass;
/// (3) every renderer's /proc status is readable (an exited
/// renderer is missing evidence, not a pass) and shows
/// NoNewPrivs=1, Seccomp=2 and at least one seccomp filter.
/// The status/ppid readers are injectable so refusal paths are
/// tested with mock records — proving the check can say no must
/// never require launching Chrome unsandboxed.
fn verify_same_instance_sandbox(
    process_info: &Value,
    browser_pid: u64,
    status_of: &dyn Fn(u64) -> Option<String>,
    ppid_of: &dyn Fn(u64) -> Option<u64>,
) -> Result<Value, String> {
    if browser_pid == 0 {
        return Err("SANDBOX_BROWSER_MISMATCH".to_string());
    }
    let processes = process_info
        .get("processInfo")
        .and_then(Value::as_array)
        .ok_or_else(|| "SANDBOX_EVIDENCE_MISSING".to_string())?;
    let browser_bound = processes.iter().any(|e| {
        e.get("type").and_then(Value::as_str) == Some("browser")
            && e.get("id").and_then(Value::as_u64) == Some(browser_pid)
    });
    if !browser_bound {
        return Err("SANDBOX_BROWSER_MISMATCH".to_string());
    }
    let mut renderer_pids: Vec<u64> = Vec::new();
    for entry in processes {
        if entry.get("type").and_then(Value::as_str) != Some("renderer") {
            continue;
        }
        let pid = entry
            .get("id")
            .and_then(Value::as_u64)
            .filter(|p| *p > 0)
            .ok_or_else(|| "SANDBOX_EVIDENCE_MISSING".to_string())?;
        renderer_pids.push(pid);
    }
    if renderer_pids.is_empty() {
        return Err("SANDBOX_EVIDENCE_MISSING".to_string());
    }
    let mut min_filters: Option<u64> = None;
    for pid in &renderer_pids {
        // Descendant binding: walk the PPid chain to the browser
        // pid. Missing links, init (1) without reaching the
        // browser, or a cycle all fail closed.
        let mut cur = *pid;
        let mut bound = false;
        for _ in 0..32 {
            match ppid_of(cur) {
                Some(parent) if parent == browser_pid => {
                    bound = true;
                    break;
                }
                Some(parent) if parent > 1 && parent != cur => cur = parent,
                _ => break,
            }
        }
        if !bound {
            return Err("SANDBOX_RENDERER_UNBOUND".to_string());
        }
        let status = status_of(*pid).ok_or_else(|| "SANDBOX_EVIDENCE_MISSING".to_string())?;
        let (nnp, seccomp, filters) = parse_proc_sandbox_status(&status);
        if nnp != Some(1) || seccomp != Some(2) || filters.unwrap_or(0) < 1 {
            return Err("SANDBOX_FAILED".to_string());
        }
        let f = filters.unwrap_or(0);
        min_filters = Some(min_filters.map_or(f, |prev: u64| prev.min(f)));
    }
    Ok(json!({
        "ok": true,
        "sameInstance": true,
        "browserPid": browser_pid,
        "rendererCount": renderer_pids.len(),
        "verifiedRenderers": renderer_pids.len(),
        "rendererPids": renderer_pids,
        "noNewPrivs": 1,
        "seccomp": 2,
        "seccompFilters": min_filters.unwrap_or(0),
    }))
}

fn parse_proc_sandbox_status(status: &str) -> (Option<u64>, Option<u64>, Option<u64>) {
    let mut nnp = None;
    let mut seccomp = None;
    let mut filters = None;
    for line in status.lines() {
        if let Some(val) = line.strip_prefix("NoNewPrivs:") {
            nnp = val.trim().parse::<u64>().ok();
        } else if let Some(val) = line.strip_prefix("Seccomp:") {
            seccomp = val.trim().parse::<u64>().ok();
        } else if let Some(val) = line.strip_prefix("Seccomp_filters:") {
            filters = val.trim().parse::<u64>().ok();
        }
    }
    (nnp, seccomp, filters)
}

fn substitute_params(value: &Value, params: &Map<String, Value>) -> Result<Value, EngineError> {
    match value {
        Value::String(s) => {
            if let Some(key) = exact_placeholder_key(s) {
                let val = params.get(key).filter(|v| !v.is_null()).ok_or_else(|| {
                    EngineError::with_details(
                        "MISSING_PARAM",
                        format!("Missing replay parameter \"{}\"", key),
                        json!({ "param": key }),
                    )
                })?;
                return Ok(val.clone());
            }
            let replaced = replace_placeholders(s, params)?;
            Ok(Value::String(replaced))
        }
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(substitute_params(item, params)?);
            }
            Ok(Value::Array(out))
        }
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), substitute_params(v, params)?);
            }
            Ok(Value::Object(out))
        }
        other => Ok(other.clone()),
    }
}

fn is_param_key_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-'
}

fn exact_placeholder_key(s: &str) -> Option<&str> {
    if let Some(inner) = s.strip_prefix("{{").and_then(|r| r.strip_suffix("}}")) {
        if !inner.is_empty() && inner.bytes().all(is_param_key_char) {
            return Some(inner);
        }
    }
    if let Some(inner) = s.strip_prefix("${").and_then(|r| r.strip_suffix('}')) {
        if !inner.is_empty() && inner.bytes().all(is_param_key_char) {
            return Some(inner);
        }
    }
    None
}

fn replace_placeholders(s: &str, params: &Map<String, Value>) -> Result<String, EngineError> {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 2 <= bytes.len() && &bytes[i..i + 2] == b"{{" {
            if let Some(rel_end) = s[i + 2..].find("}}") {
                let key = &s[i + 2..i + 2 + rel_end];
                if !key.is_empty() && key.bytes().all(is_param_key_char) {
                    append_param_str(&mut out, key, params)?;
                    i = i + 2 + rel_end + 2;
                    continue;
                }
            }
        }
        if i + 2 <= bytes.len() && &bytes[i..i + 2] == b"${" {
            if let Some(rel_end) = s[i + 2..].find('}') {
                let key = &s[i + 2..i + 2 + rel_end];
                if !key.is_empty() && key.bytes().all(is_param_key_char) {
                    append_param_str(&mut out, key, params)?;
                    i = i + 2 + rel_end + 1;
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    Ok(out)
}

fn append_param_str(
    out: &mut String,
    key: &str,
    params: &Map<String, Value>,
) -> Result<(), EngineError> {
    let val = params.get(key).filter(|v| !v.is_null()).ok_or_else(|| {
        EngineError::with_details(
            "MISSING_PARAM",
            format!("Missing replay parameter \"{}\"", key),
            json!({ "param": key }),
        )
    })?;
    if val.is_object() || val.is_array() {
        return Err(EngineError::new(
            "MALFORMED_INPUT",
            format!(
                "Replay parameter \"{}\" cannot be interpolated as object into string",
                key
            ),
        ));
    }
    out.push_str(&value_to_string(val));
    Ok(())
}

/// SECRET-PRESS-01 (agent24 safe subset): focus classification
/// for the press guard, from the JS_PRESS_NAV_LIKELY probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PressFocus {
    Sensitive,
    NonSensitive,
    Unknown,
}

const PRESS_NAMED_KEYS: &[&str] = &[
    "Enter",
    "Tab",
    "Escape",
    "Esc",
    "Backspace",
    "Delete",
    "ArrowUp",
    "ArrowDown",
    "ArrowLeft",
    "ArrowRight",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "Space",
];

/// Reply-safe key label: named keys keep their name, a single
/// printable char is only ever "char", anything else is "key".
/// The pressed character itself never reaches a reply or journal.
fn press_key_kind(key: &str) -> &str {
    if PRESS_NAMED_KEYS.contains(&key) {
        key
    } else if key.chars().count() == 1 {
        "char"
    } else {
        "key"
    }
}

fn press_is_printable(key: &str) -> bool {
    key == "Space" || key.chars().count() == 1
}

/// Printable insertion is typing: refused into sensitive focus
/// (credential bypass) and into unproven focus (iframe/probe
/// failure). Space on a button is activation, not typing.
/// Named navigation/edit keys are always allowed.
fn press_decision(key: &str, focus: PressFocus, button_like: bool) -> Result<(), &'static str> {
    if !press_is_printable(key) {
        return Ok(());
    }
    if (key == "Space" || key == " ") && button_like {
        return Ok(());
    }
    match focus {
        PressFocus::NonSensitive => Ok(()),
        PressFocus::Sensitive | PressFocus::Unknown => Err("PRESS_SENSITIVE_FIELD"),
    }
}

fn map_key_spec(key: &str) -> (&str, &str, u32, Option<String>) {
    match key {
        "Enter" => ("Enter", "Enter", 13, Some("\r".to_string())),
        "Tab" => ("Tab", "Tab", 9, None),
        "Escape" | "Esc" => ("Escape", "Escape", 27, None),
        "Backspace" => ("Backspace", "Backspace", 8, None),
        "Delete" => ("Delete", "Delete", 46, None),
        "ArrowUp" => ("ArrowUp", "ArrowUp", 38, None),
        "ArrowDown" => ("ArrowDown", "ArrowDown", 40, None),
        "ArrowLeft" => ("ArrowLeft", "ArrowLeft", 37, None),
        "ArrowRight" => ("ArrowRight", "ArrowRight", 39, None),
        "Home" => ("Home", "Home", 36, None),
        "End" => ("End", "End", 35, None),
        "PageUp" => ("PageUp", "PageUp", 33, None),
        "PageDown" => ("PageDown", "PageDown", 34, None),
        "Space" | " " => (" ", "Space", 32, Some(" ".to_string())),
        other => {
            let mut chars = other.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                let vk = ch.to_ascii_uppercase() as u32;
                (other, other, vk, Some(other.to_string()))
            } else {
                (other, other, 0, None)
            }
        }
    }
}

/// Lightweight bounded pure-Rust regex matcher for `assert.matches` (no external crate, no dynamic JS).
fn regex_matches(pattern: &str, text: &str) -> Result<bool, EngineError> {
    if pattern.len() > 256 {
        return Err(EngineError::new(
            "MALFORMED_INPUT",
            "Regex pattern exceeds 256 bytes",
        ));
    }
    let pat_chars: Vec<char> = pattern.chars().collect();
    let txt_chars: Vec<char> = text.chars().collect();
    let mut steps = 0usize;
    let max_steps = 50_000usize;

    let anchored_start = pat_chars.first() == Some(&'^');
    let p_start = if anchored_start { 1 } else { 0 };
    let starts = if anchored_start {
        0..1
    } else {
        0..txt_chars.len() + 1
    };

    for s in starts {
        if rx_match_here(
            &pat_chars[p_start..],
            &txt_chars[s..],
            &mut steps,
            max_steps,
        ) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn rx_match_here(pat: &[char], txt: &[char], steps: &mut usize, max_steps: usize) -> bool {
    *steps += 1;
    if *steps > max_steps {
        return false;
    }
    if pat.is_empty() {
        return true;
    }
    if pat.len() == 1 && pat[0] == '$' {
        return txt.is_empty();
    }

    let (unit_len, quant) = rx_next_unit(pat);
    let rest = &pat[unit_len + usize::from(quant.is_some())..];
    let unit = &pat[..unit_len];

    match quant {
        Some('*') => rx_match_star(unit, rest, txt, steps, max_steps),
        Some('+') => {
            if !txt.is_empty() && rx_unit_matches(unit, txt[0]) {
                rx_match_star(unit, rest, &txt[1..], steps, max_steps)
            } else {
                false
            }
        }
        Some('?') => {
            if !txt.is_empty()
                && rx_unit_matches(unit, txt[0])
                && rx_match_here(rest, &txt[1..], steps, max_steps)
            {
                return true;
            }
            rx_match_here(rest, txt, steps, max_steps)
        }
        _ => {
            !txt.is_empty()
                && rx_unit_matches(unit, txt[0])
                && rx_match_here(rest, &txt[1..], steps, max_steps)
        }
    }
}

fn rx_match_star(
    unit: &[char],
    rest: &[char],
    txt: &[char],
    steps: &mut usize,
    max_steps: usize,
) -> bool {
    let mut i = 0;
    while i < txt.len() && rx_unit_matches(unit, txt[i]) {
        i += 1;
    }
    loop {
        if rx_match_here(rest, &txt[i..], steps, max_steps) {
            return true;
        }
        if i == 0 {
            break;
        }
        i -= 1;
    }
    false
}

fn rx_next_unit(pat: &[char]) -> (usize, Option<char>) {
    let ulen = if pat[0] == '\\' && pat.len() >= 2 {
        2
    } else if pat[0] == '[' {
        if let Some(close) = pat[1..].iter().position(|&c| c == ']') {
            close + 2
        } else {
            1
        }
    } else {
        1
    };
    let quant = pat
        .get(ulen)
        .copied()
        .filter(|&c| matches!(c, '*' | '+' | '?'));
    (ulen, quant)
}

fn rx_unit_matches(unit: &[char], ch: char) -> bool {
    if unit.len() == 1 {
        return unit[0] == '.' || unit[0] == ch;
    }
    if unit[0] == '\\' && unit.len() == 2 {
        return match unit[1] {
            'd' => ch.is_ascii_digit(),
            'D' => !ch.is_ascii_digit(),
            'w' => ch.is_ascii_alphanumeric() || ch == '_',
            'W' => !(ch.is_ascii_alphanumeric() || ch == '_'),
            's' => ch.is_whitespace(),
            'S' => !ch.is_whitespace(),
            lit => ch == lit,
        };
    }
    if unit[0] == '[' && unit.last() == Some(&']') && unit.len() >= 2 {
        let inner = &unit[1..unit.len() - 1];
        let (negated, body) = if inner.first() == Some(&'^') {
            (true, &inner[1..])
        } else {
            (false, inner)
        };
        let mut matched = false;
        let mut idx = 0;
        while idx < body.len() {
            if idx + 2 < body.len() && body[idx + 1] == '-' {
                if ch >= body[idx] && ch <= body[idx + 2] {
                    matched = true;
                    break;
                }
                idx += 3;
            } else {
                if ch == body[idx] {
                    matched = true;
                    break;
                }
                idx += 1;
            }
        }
        return if negated { !matched } else { matched };
    }
    false
}

fn browse_requested(obj: &Map<String, Value>) -> Result<bool, EngineError> {
    match obj.get("browse") {
        None => Ok(false),
        Some(Value::Bool(v)) => Ok(*v),
        _ => Err(EngineError::new(
            "MALFORMED_INPUT",
            "browse must be boolean",
        )),
    }
}

#[cfg(test)]
#[path = "../../bench/timeline.rs"]
pub(crate) mod timeline;

#[cfg(test)]
mod prelaunch_tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    fn engine_with_pending() -> (Engine, mpsc::Sender<PrelaunchResult>) {
        let (tx, rx) = mpsc::channel();
        let mut engine = Engine::new();
        engine.prelaunch_rx = Some(rx);
        engine.prelaunch_state = PrelaunchState::Pending;
        (engine, tx)
    }

    #[test]
    fn prelaunch_failure_surfaces_launch_failed_without_inline_launch() {
        let (mut engine, tx) = engine_with_pending();
        tx.send(Err("CHROME_NOT_FOUND".to_string())).unwrap();
        let start = Instant::now();
        let err = engine.ensure_ready(1000).unwrap_err();
        assert_eq!(err.code, "CHROME_NOT_FOUND");
        assert_eq!(err.details.as_ref().unwrap()["cause"], "CHROME_NOT_FOUND");
        // Inline launch would block on Chrome spawn/session init; the
        // prelaunch failure must surface immediately instead.
        assert!(start.elapsed() < Duration::from_millis(2000));
        assert_eq!(engine.prelaunch_state, PrelaunchState::Failed);
    }

    #[test]
    fn latency_op_profiles_prior_ops_with_bottleneck() {
        let mut engine = Engine::with_latency_enabled(true);
        for i in 0..3 {
            let resp = engine.execute(&json!({"id": i, "op": "ping"}));
            assert_eq!(resp["ok"], true);
        }
        let bad = engine.execute(&json!({"id": "x", "op": "navigate", "url": "not a url"}));
        assert_eq!(bad["ok"], false);
        let resp = engine.execute(&json!({"id": "l", "op": "latency"}));
        assert_eq!(resp["ok"], true, "{resp}");
        let r = &resp["result"];
        assert_eq!(r["totalSamples"], 4);
        assert_eq!(r["chromePipeSplit"], "unattributed");
        assert!(r["bottleneck"].is_string());
        assert!(r["nexusCpuMs"].is_number());
        let ops = r["ops"].as_array().unwrap();
        let ping = ops.iter().find(|o| o["op"] == "ping").unwrap();
        assert_eq!(ping["n"], 3);
        assert!(ping["wallP50Ms"].is_number());
        let nav = ops.iter().find(|o| o["op"] == "navigate").unwrap();
        assert_eq!(nav["errors"], 1);
    }

    #[test]
    fn latency_summary_scopes_cpu_and_launch_marks() {
        // LATENCY-02: CPU run-level hai (per-op nahi), launch marks
        // Chrome se pehle null hain — overclaim output se hi ruke.
        let mut engine = Engine::with_latency_enabled(true);
        engine.execute(&json!({"id": 1, "op": "ping"}));
        let resp = engine.execute(&json!({"id": "l", "op": "latency"}));
        let r = &resp["result"];
        assert_eq!(r["cpuScope"], "process_run_level");
        assert_eq!(r["shareScope"], "session_samples_only");
        assert!(r["instrumentationEnabled"].is_boolean());
        let marks = &r["launchMarks"];
        assert!(marks["engineStartMonotonicNs"].is_number());
        assert!(marks["chromeReadyMonotonicNs"].is_null());
        assert!(marks["launchToReadyMs"].is_null());
        assert!(marks["firstNavigateWallMs"].is_null());
    }

    #[test]
    fn latency_profiling_is_opt_in_at_engine_level() {
        // LATENCY-03 (Dot review 2026-12-19): profiling default band
        // hai. Band engine mein koi sample record nahi hota, marks
        // null rehte hain, aur summary band hona saaf dikhata hai —
        // khaali profile ko "koi latency nahi" nahi padh sakte.
        let mut engine = Engine::with_latency_enabled(false);
        for i in 0..3 {
            let resp = engine.execute(&json!({"id": i, "op": "ping"}));
            assert_eq!(resp["ok"], true);
        }
        let resp = engine.execute(&json!({"id": "l", "op": "latency"}));
        assert_eq!(resp["ok"], true, "{resp}");
        let r = &resp["result"];
        assert_eq!(r["instrumentationEnabled"], false);
        assert_eq!(r["totalSamples"], 0);
        assert!(r["bottleneck"].is_null());
        assert!(r["launchMarks"]["engineStartMonotonicNs"].is_null());
        assert!(r["launchMarks"]["launchToReadyMs"].is_null());
    }

    #[test]
    fn prelaunch_pending_times_out_and_handle_retained() {
        let (mut engine, tx) = engine_with_pending();
        let err = engine.ensure_ready(60).unwrap_err();
        assert_eq!(err.code, "TIMEOUT");
        assert_eq!(engine.prelaunch_state, PrelaunchState::Pending);
        // The retained handle still delivers the eventual launch result.
        tx.send(Err("CHROME_NOT_FOUND".to_string())).unwrap();
        let err = engine.ensure_ready(1000).unwrap_err();
        assert_eq!(err.code, "CHROME_NOT_FOUND");
    }

    #[test]
    fn prelaunch_thread_loss_surfaces_launch_failed() {
        let (mut engine, tx) = engine_with_pending();
        drop(tx);
        let err = engine.ensure_ready(1000).unwrap_err();
        assert_eq!(err.code, "BROWSER_LAUNCH_FAILED");
        assert!(err.message.contains("PRELAUNCH_LOST"), "{}", err.message);
    }

    #[test]
    fn map_cdp_error_root_and_launch_eof_are_actionable() {
        let e = super::map_cdp_error("ROOT_FORBIDDEN", "BROWSER_LAUNCH_FAILED", "init");
        assert_eq!(e.code, "ROOT_FORBIDDEN");
        let d = e.details.expect("details");
        assert_eq!(d["nextStep"]["kind"], "rerun_as_non_root");
        assert_eq!(d["runningAsRoot"], true);

        let e = super::map_cdp_error("CDP_EOF", "BROWSER_LAUNCH_FAILED", "init");
        assert_eq!(e.code, "BROWSER_LAUNCH_FAILED");
        assert_eq!(e.details.expect("details")["phase"], "launch");

        let e = super::map_cdp_error("CDP_EOF", "NAVIGATION_FAILED", "nav");
        assert_eq!(e.code, "BROWSER_UNAVAILABLE");
        assert_eq!(e.details.expect("details")["phase"], "session");

        assert_eq!(super::static_error_code("ROOT_FORBIDDEN"), "ROOT_FORBIDDEN");
        assert_eq!(
            super::static_error_code("CHROME_NOT_FOUND"),
            "CHROME_NOT_FOUND"
        );
    }

    #[test]
    fn ping_never_claims_unverified_sandbox() {
        let mut engine = Engine::new();
        let resp = engine.execute(&json!({"id": "p", "op": "ping"}));
        let r = &resp["result"];
        assert_eq!(r["chromiumSandbox"], false);
        assert_eq!(r["sandboxVerified"], false);
        assert!(r.get("healthy").is_some());
        assert!(r.get("launchable").is_some());
        assert!(r.get("runningAsRoot").is_some());
        if r["runningAsRoot"] == true {
            assert_eq!(r["healthy"], false);
            assert_eq!(r["launchable"], "blocked");
        }
    }

    #[test]
    fn ping_reports_prelaunch_pending_then_failed() {
        let (mut engine, tx) = engine_with_pending();
        let resp = engine.execute(&json!({"id": "p1", "op": "ping"}));
        assert_eq!(resp["result"]["prelaunch"], "pending");
        assert_eq!(resp["result"]["warm"], false);
        tx.send(Err("CHROME_NOT_FOUND".to_string())).unwrap();
        let resp = engine.execute(&json!({"id": "p2", "op": "ping"}));
        assert_eq!(resp["result"]["prelaunch"], "failed");
        assert_eq!(resp["result"]["warm"], false);
    }

    #[test]
    fn close_with_pending_prelaunch_returns_promptly() {
        let (mut engine, tx) = engine_with_pending();
        let start = Instant::now();
        engine.close();
        assert!(start.elapsed() < Duration::from_millis(500));
        assert!(engine.closed);
        assert!(engine.prelaunch_rx.is_none());
        drop(tx);
    }

    #[test]
    fn start_prelaunch_is_noop_when_already_pending() {
        let (mut engine, tx) = engine_with_pending();
        engine.start_prelaunch();
        // Original channel retained: its result is the one adopted.
        tx.send(Err("CHROME_NOT_FOUND".to_string())).unwrap();
        let err = engine.ensure_ready(1000).unwrap_err();
        assert_eq!(err.code, "CHROME_NOT_FOUND");
        assert_eq!(err.details.as_ref().unwrap()["cause"], "CHROME_NOT_FOUND");
    }
}

#[cfg(test)]
mod bundle_gate_tests {
    use super::*;
    use crate::bundle::{append_bundle, Bundle, Chunk, Manifest};

    fn gated_engine(approved: bool) -> (Engine, tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bundles.jsonl");
        let now = crate::bundle::now_unix();
        let manifest = Manifest {
            task: "Fixture task".into(),
            currency: Some("INR".into()),
            expires_unix: now + 3600,
            chunks: vec![Chunk {
                title: "Fixture".into(),
                sites: vec!["127.0.0.1".into()],
                actions: vec![
                    "navigate".into(),
                    "discover".into(),
                    "fill".into(),
                    "click".into(),
                    "extract".into(),
                    "spend".into(),
                ],
                budget_minor: Some(10_000),
                observe_fields: None,
                sends: None,
                files: None,
            }],
        };
        let mut bundle = Bundle::declare(manifest, now).unwrap();
        if approved {
            bundle.approve_for(&path, now).unwrap();
        }
        let id = bundle.id.clone();
        append_bundle(&path, &bundle).unwrap();
        let mut engine = Engine::new();
        engine.bundle_id = Some(id.clone());
        engine.bundle_path = path;
        (engine, dir, id)
    }

    // FETCH-01: document guard decision table. Declared host and
    // about:blank load; foreign, hostless, and unapproved/expired
    // bundle documents never do.
    #[test]
    fn document_guard_allows_only_declared_territory() {
        let (engine, _dir, id) = gated_engine(true);
        let guard = bundle_document_guard(engine.bundle_path.clone(), Some(id.clone()), None);
        assert!(guard("http://127.0.0.1:8080/start"));
        assert!(guard("about:blank"));
        assert!(guard(
            "blob:http://127.0.0.1:8080/550e8400-e29b-41d4-a716-446655440000"
        ));
        assert!(!guard("http://localhost:8080/foreign"));
        assert!(!guard("https://127.0.0.1.evil.example.com/"));
        assert!(!guard("data:text/html,<script>1</script>"));
        assert!(!guard("file:///etc/passwd"));
        assert!(!guard("chrome-error://chromewebdata/"));
        assert!(!guard("blob:http://localhost:8080/x"));
        assert!(!guard(":::"));
        // Unknown bundle id / missing store: fail-closed.
        let guard = bundle_document_guard(engine.bundle_path.clone(), Some("nope".into()), None);
        assert!(!guard("http://127.0.0.1/start"));
        let guard = bundle_document_guard(_dir.path().join("absent.jsonl"), Some(id), None);
        assert!(!guard("http://127.0.0.1/start"));
        // Unapproved bundle declares nothing yet.
        let (engine, _dir2, id) = gated_engine(false);
        let guard = bundle_document_guard(engine.bundle_path.clone(), Some(id), None);
        assert!(!guard("http://127.0.0.1/start"));
    }

    // EGRESS-01: guard ab har subresource par chalega, isliye store
    // parse cache hota hai — lekin store badalte hi (len/mtime)
    // faisla fresh hona chahiye: tampered store par purana cached
    // allow kabhi nahi chalega.
    #[test]
    fn document_guard_cache_reloads_on_store_change() {
        let (engine, _dir, id) = gated_engine(true);
        let guard = bundle_document_guard(engine.bundle_path.clone(), Some(id), None);
        assert!(guard("http://127.0.0.1/start"));
        assert!(guard("http://127.0.0.1/start")); // cached path
                                                  // Store tamper: corrupt line append -> load fail-closed.
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&engine.bundle_path)
            .unwrap();
        writeln!(f, "{{corrupt").unwrap();
        drop(f);
        assert!(
            !guard("http://127.0.0.1/start"),
            "tampered store must fail closed, cache stale nahi chalega"
        );
    }

    #[test]
    fn host_guard_parity_and_cache_reload() {
        let (engine, _dir, id) = gated_engine(true);
        let host_guard = bundle_host_guard(engine.bundle_path.clone(), Some(id.clone()), None);
        let doc_guard = bundle_document_guard(engine.bundle_path.clone(), Some(id), None);
        for (host, url) in [
            ("127.0.0.1", "http://127.0.0.1:8080/ok"),
            ("localhost", "http://localhost:8080/no"),
            ("localhost.", "http://localhost./no"),
            ("[::1]", "http://[::1]/no"),
        ] {
            assert_eq!(host_guard(host, 8080), doc_guard(url), "host={host}");
        }
        assert!(!host_guard("", 8080));
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&engine.bundle_path)
            .unwrap();
        writeln!(f, "{{corrupt").unwrap();
        drop(f);
        assert!(!host_guard("127.0.0.1", 8080));
    }

    #[test]
    fn launch_opts_carries_guard_only_in_bundle_mode() {
        let ungated = Engine::new();
        let opts = ungated.launch_opts();
        assert!(opts.egress_guard.is_none());
        assert!(opts.egress_bundle_id.is_none());

        let (gated, _dir, id) = gated_engine(true);
        let opts = gated.launch_opts();
        assert_eq!(opts.egress_bundle_id.as_deref(), Some(id.as_str()));
        let guard = opts.egress_guard.expect("bundle mode must carry guard");
        assert!(guard("127.0.0.1", 8080));
        assert!(!guard("localhost", 8080));
    }

    #[test]
    fn ungated_chrome_rejected_in_bundle_mode() {
        let (mut engine, _dir, id) = gated_engine(true);
        // Chrome launched without an egress gate must be refused and closed.
        engine.chrome = Some(Chrome::test_bare_chrome(false, Some(id.clone())));
        let err = engine.ensure_fetch_guard(1000).unwrap_err();
        assert_eq!(err.code, "EGRESS_GATE_REQUIRED");
        assert!(engine.chrome.is_none());

        // Chrome launched for a different bundle id must be refused and closed.
        engine.chrome = Some(Chrome::test_bare_chrome(true, Some("other-bundle".into())));
        let err = engine.ensure_fetch_guard(1000).unwrap_err();
        assert_eq!(err.code, "EGRESS_GATE_REQUIRED");
        assert!(engine.chrome.is_none());

        // bundle_status exposes proxyEgress separate from fetchBlocked.
        engine.chrome = Some(Chrome::test_bare_chrome(true, Some(id)));
        let status = engine.bundle_status();
        assert_eq!(status["proxyEgress"]["allowed"], 0);
        assert_eq!(status["proxyEgress"]["blocked"], 0);
        assert!(status["proxyEgress"]["lastBlockedHost"].is_null());
        assert!(status["fetchBlocked"].is_object());
    }

    #[test]
    fn navigate_outside_bundle_rejected_without_launching_chrome() {
        let (mut engine, _dir, _id) = gated_engine(true);
        let resp =
            engine.execute(&json!({"id":"1","op":"navigate","url":"https://evil.example.com/"}));
        assert_eq!(resp["ok"], false);
        assert_eq!(resp["error"]["code"], "BUNDLE_NOT_ALLOWED");
        assert!(
            engine.chrome.is_none(),
            "gate must run before Chrome launch"
        );
    }

    // Decision rule (WHATWG URL normalization, exact host match):
    // "localhost", "0.0.0.0", "[::1]", and "localhost." normalize to
    // hosts different from "127.0.0.1" and must be refused fail-closed
    // with BUNDLE_NOT_ALLOWED without launching Chrome. Equivalent IPv4
    // spellings ("127.1", "2130706433", "127.0.0.1.") may be allowed
    // ONLY when WHATWG normalization produces exactly the declared host.
    #[test]
    fn navigate_localhost_refused_by_127_0_0_1_bundle() {
        let (mut engine, _dir, _id) = gated_engine(true);
        for op in ["navigate", "NAVIGATE", "open", "goto"] {
            let resp =
                engine.execute(&json!({"id":"1","op":op,"url":"http://localhost:47632/shop"}));
            assert_eq!(resp["ok"], false, "op={op} resp={resp}");
            assert_eq!(resp["error"]["code"], "BUNDLE_NOT_ALLOWED", "op={op}");
            assert!(
                engine.chrome.is_none(),
                "gate must run before Chrome launch for op={op}"
            );
        }
        assert_eq!(
            host_from_url("http://localhost:47632/shop").as_deref(),
            Some("localhost")
        );
    }

    #[test]
    fn navigate_non_matching_loopback_variants_refused_fail_closed() {
        let (mut engine, _dir, id) = gated_engine(true);
        let guard = bundle_document_guard(engine.bundle_path.clone(), Some(id), None);
        for (url, expected_host) in [
            ("http://0.0.0.0/", "0.0.0.0"),
            ("http://[::1]/", "[::1]"),
            ("http://localhost./", "localhost."),
        ] {
            assert_eq!(
                host_from_url(url).as_deref(),
                Some(expected_host),
                "url={url}"
            );
            let resp = engine.execute(&json!({"id":"1","op":"navigate","url":url}));
            assert_eq!(resp["ok"], false, "url={url} resp={resp}");
            assert_eq!(resp["error"]["code"], "BUNDLE_NOT_ALLOWED", "url={url}");
            assert!(
                engine.chrome.is_none(),
                "gate must run before Chrome launch for url={url}"
            );
            assert!(!guard(url), "document guard must refuse url={url}");
        }
    }

    #[test]
    fn navigate_equivalent_ipv4_normalizations_match_exact_declared_host() {
        let (mut engine_127, _dir1, id_127) = gated_engine(true);
        let guard_127 = bundle_document_guard(engine_127.bundle_path.clone(), Some(id_127), None);

        let dir2 = tempfile::tempdir().unwrap();
        let path2 = dir2.path().join("bundles.jsonl");
        let now = crate::bundle::now_unix();
        let manifest = Manifest {
            task: "Other IP".into(),
            currency: None,
            expires_unix: now + 3600,
            chunks: vec![Chunk {
                title: "Other".into(),
                sites: vec!["127.0.0.2".into()],
                actions: vec!["navigate".into()],
                budget_minor: None,
                observe_fields: None,
                sends: None,
                files: None,
            }],
        };
        let mut other = Bundle::declare(manifest, now).unwrap();
        other.approve_for(&path2, now).unwrap();
        let other_id = other.id.clone();
        append_bundle(&path2, &other).unwrap();
        let mut engine_other = Engine::new();
        engine_other.bundle_id = Some(other_id);
        engine_other.bundle_path = path2;

        for url in ["http://127.1/", "http://2130706433/", "http://127.0.0.1./"] {
            assert_eq!(
                host_from_url(url).as_deref(),
                Some("127.0.0.1"),
                "WHATWG URL normalization for {url}"
            );
            let nav = json!({ "url": url });
            assert!(
                engine_127
                    .bundle_gate("navigate", nav.as_object().unwrap(), 5000)
                    .is_ok(),
                "127.0.0.1 bundle allows normalized 127.0.0.1 URL {url}"
            );
            assert!(guard_127(url), "document guard allows normalized {url}");
            let resp = engine_other.execute(&json!({"id":"1","op":"navigate","url":url}));
            assert_eq!(resp["ok"], false, "other bundle must refuse {url}");
            assert_eq!(resp["error"]["code"], "BUNDLE_NOT_ALLOWED", "url={url}");
            assert!(engine_other.chrome.is_none());
        }
    }

    #[test]
    fn unapproved_bundle_rejects_everything_but_ping() {
        let (mut engine, _dir, _id) = gated_engine(false);
        let resp = engine.execute(&json!({"id":"1","op":"navigate","url":"http://127.0.0.1:9/"}));
        assert_eq!(resp["error"]["code"], "BUNDLE_NOT_APPROVED");
        let resp = engine.execute(&json!({"id":"2","op":"ping"}));
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["bundle"]["approvals"], 0);
    }

    #[test]
    fn ping_reports_bundle_presence_and_id() {
        let mut ungated = Engine::new();
        assert!(ungated.bundle_id.is_none());
        let resp = ungated.execute(&json!({"id":"1","op":"ping"}));
        assert_eq!(resp["ok"], true);
        assert!(resp["result"]["bundle"].is_null(), "{resp}");
        let (mut gated, _dir, id) = gated_engine(true);
        let resp = gated.execute(&json!({"id":"2","op":"ping"}));
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["bundle"]["id"], id, "{resp}");
    }

    #[test]
    fn page_ops_without_navigate_fail_closed() {
        let (mut engine, _dir, _id) = gated_engine(true);
        for op in ["discover", "fill", "click", "extract"] {
            let resp = engine.execute(&json!({"id":"1","op":op,"selector":"#x","value":"v"}));
            assert_eq!(resp["error"]["code"], "BUNDLE_NOT_ALLOWED", "op {op}");
        }
        assert!(engine.chrome.is_none());
    }

    #[test]
    fn unknown_and_control_ops_fail_closed_under_bundle() {
        let (mut engine, _dir, _id) = gated_engine(true);
        engine.current_host = Some("127.0.0.1".into());
        engine.current_url = Some("http://127.0.0.1:8080/".into());
        // api is not a bundle-grantable action. (replay is exempt at
        // the container level; its steps gate individually.)
        let resp = engine.execute(&json!({"id":"1","op":"api","steps":[]}));
        assert_eq!(resp["error"]["code"], "BUNDLE_ACTION_NOT_ALLOWED");
        // OBSERVE-GRANT-01: observe IS grantable, but this fixture
        // bundle does not declare it, so it rejects as not allowed
        // (explicit grant required), never as non-grantable.
        let resp = engine.execute(&json!({"id":"2","op":"observe","force":true}));
        assert_eq!(resp["error"]["code"], "BUNDLE_NOT_ALLOWED", "{resp}");
        assert!(engine.chrome.is_none());
    }

    // OBSERVE-GRANT-01: observe is the least-privilege op (numeric
    // rows only: no text, names, values or URLs), yet a bundle could
    // grant extract (full text) and not observe, forcing heavier
    // reads. A [navigate, observe] bundle must declare, approve and
    // gate observe on the declared host only.
    #[test]
    fn observe_is_bundle_grantable_least_privilege() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bundles.jsonl");
        let now = crate::bundle::now_unix();
        let manifest = Manifest {
            task: "Observe only".into(),
            currency: None,
            expires_unix: now + 3600,
            chunks: vec![Chunk {
                title: "Fixture".into(),
                sites: vec!["127.0.0.1".into()],
                actions: vec!["navigate".into(), "observe".into()],
                budget_minor: None,
                observe_fields: None,
                sends: None,
                files: None,
            }],
        };
        let mut bundle = Bundle::declare(manifest, now).unwrap();
        bundle.approve_for(&path, now).unwrap();
        let id = bundle.id.clone();
        append_bundle(&path, &bundle).unwrap();
        let mut engine = Engine::new();
        engine.bundle_id = Some(id);
        engine.bundle_path = path;
        let obj = Map::new();
        // No page yet: fail-closed.
        assert!(engine.bundle_gate("observe", &obj, 5000).is_err());
        engine.current_host = Some("127.0.0.1".into());
        engine.current_url = Some("http://127.0.0.1:8080/".into());
        assert!(engine.bundle_gate("observe", &obj, 5000).is_ok());
        // Heavier reads stay ungranted in this bundle.
        assert!(engine.bundle_gate("discover", &obj, 5000).is_err());
        assert!(engine.bundle_gate("extract", &obj, 5000).is_err());
        // Foreign host: observe rejects like every page op.
        engine.current_host = Some("evil.example.com".into());
        engine.current_url = Some("http://evil.example.com/".into());
        assert!(engine.bundle_gate("observe", &obj, 5000).is_err());
    }

    #[test]
    fn spend_op_debits_envelope_and_rejects_over_cap() {
        let (mut engine, _dir, _id) = gated_engine(true);
        engine.current_host = Some("127.0.0.1".into());
        engine.current_url = Some("http://127.0.0.1:8080/".into());
        let resp = engine.execute(
            &json!({"id":"1","op":"spend","amountMinor":6000,"currency":"INR","spendId":"s1"}),
        );
        assert_eq!(resp["ok"], true, "{resp}");
        assert_eq!(resp["result"]["remainingMinor"], 4000);
        // Split-over-cap and duplicate id both rejected, no debit.
        let resp = engine.execute(
            &json!({"id":"2","op":"spend","amountMinor":4001,"currency":"INR","spendId":"s2"}),
        );
        assert_eq!(resp["error"]["code"], "BUNDLE_BUDGET_EXCEEDED");
        let resp = engine.execute(
            &json!({"id":"3","op":"spend","amountMinor":1,"currency":"INR","spendId":"s1"}),
        );
        assert_eq!(resp["error"]["code"], "BUNDLE_DUPLICATE_SPEND");
        // Spend on a foreign host (page moved) rejected.
        engine.current_host = Some("evil.example.com".into());
        engine.current_url = Some("http://evil.example.com/".into());
        let resp = engine.execute(
            &json!({"id":"4","op":"spend","amountMinor":1,"currency":"INR","spendId":"s3"}),
        );
        assert_eq!(resp["error"]["code"], "BUNDLE_NOT_ALLOWED");
    }

    // PAY-01: pay family fails closed without a bundle, and the
    // bundle gate maps the family to the single "pay" action.
    #[test]
    fn pay_ops_require_bundle_and_pay_grant() {
        // No bundle at all: pay family rejected, no Chrome.
        let mut engine = Engine::new();
        for op in ["pay_preview", "pay", "pay_status", "pay_reconcile"] {
            let resp = engine.execute(&json!({"id":"1","op":op,"mandateId":"m1"}));
            assert_eq!(resp["error"]["code"], "BUNDLE_NOT_ALLOWED", "op {op}");
        }
        assert!(engine.chrome.is_none());
        // Bundle without "pay" grant: gate rejects before Chrome.
        let (mut engine, _dir, _id) = gated_engine(true);
        engine.current_host = Some("127.0.0.1".into());
        engine.current_url = Some("http://127.0.0.1:8080/".into());
        let resp = engine.execute(&json!({
            "id":"2","op":"pay_preview","amountSelector":"#p","currency":"INR",
            "targetSelector":"#pay","confirmSelector":"#s","confirmText":"OK"
        }));
        assert_eq!(resp["error"]["code"], "BUNDLE_NOT_ALLOWED");
        assert!(engine.chrome.is_none());
        // pay_status with bundle but unknown mandate: journal read,
        // no page needed, no Chrome.
        engine.pay_journal_path = _dir.path().join("pay.db");
        let resp = engine.execute(&json!({"id":"3","op":"pay_status","mandateId":"nope"}));
        assert_eq!(resp["error"]["code"], "PAY_NOT_FOUND");
        assert!(engine.chrome.is_none());
    }

    #[test]
    fn pay_status_enforces_journal_audience() {
        let (mut engine, dir, id) = gated_engine(true);
        engine.pay_journal_path = dir.path().join("pay.db");
        let journal = crate::paybridge::PayJournal::open(&engine.pay_journal_path).unwrap();
        let action = crate::paybridge::PayAction {
            host: "127.0.0.1".into(),
            amount_minor: 49900,
            amount_text: "499.00".into(),
            currency: "INR".into(),
            amount_selector: "#p".into(),
            target_selector: "#pay".into(),
            target_label: "Pay".into(),
            confirm_selector: "#s".into(),
            confirm_text: "OK".into(),
        };
        let mandate = crate::mandate::ActionMandate {
            id: "pay-m-aud".into(),
            action_hash: action.hash(),
            revision: 0,
            expires_unix: crate::bundle::now_unix() + 300,
            audience: id.clone(),
        };
        journal
            .reserve(&mandate, &action, &id, crate::bundle::now_unix())
            .unwrap();
        let resp = engine.execute(&json!({"id":"1","op":"pay_status","mandateId":"pay-m-aud"}));
        assert_eq!(resp["ok"], true, "{resp}");
        assert_eq!(resp["result"]["state"], "RESERVED");
        // A different bundle presenting the same mandate id gets
        // CALLER_MISMATCH, never the state.
        engine.bundle_id = Some("other-bundle".into());
        let resp = engine.execute(&json!({"id":"2","op":"pay_status","mandateId":"pay-m-aud"}));
        assert_eq!(resp["error"]["code"], "CALLER_MISMATCH");
    }

    // PAY-01 restart ordering: a journal-known mandate reports
    // its recorded outcome before any live-page verification,
    // so a crashed session's UNKNOWN can never be masked as
    // REVISION_MISMATCH (which would invite a double charge).
    #[test]
    fn pay_retry_after_restart_reports_journal_outcome_first() {
        let dir = tempfile::tempdir().unwrap();
        let now = crate::bundle::now_unix();
        let manifest = Manifest {
            task: "Pay fixture".into(),
            currency: Some("INR".into()),
            expires_unix: now + 3600,
            chunks: vec![Chunk {
                title: "Pay".into(),
                sites: vec!["127.0.0.1".into()],
                actions: vec!["navigate".into(), "pay".into()],
                budget_minor: Some(100_000),
                observe_fields: None,
                sends: None,
                files: None,
            }],
        };
        let mut bundle = Bundle::declare(manifest, now).unwrap();
        bundle
            .approve_for(&dir.path().join("bundles.jsonl"), now)
            .unwrap();
        let bundle_id = bundle.id.clone();
        let bundle_path = dir.path().join("bundles.jsonl");
        append_bundle(&bundle_path, &bundle).unwrap();
        let action = crate::paybridge::PayAction {
            host: "127.0.0.1".into(),
            amount_minor: 49900,
            amount_text: "499.00".into(),
            currency: "INR".into(),
            amount_selector: "#p".into(),
            target_selector: "#pay".into(),
            target_label: "Pay".into(),
            confirm_selector: "#s".into(),
            confirm_text: "OK".into(),
        };
        let journal_path = dir.path().join("pay.db");
        let journal = crate::paybridge::PayJournal::open(&journal_path).unwrap();
        let mk_signed = |id: &str| {
            crate::human_approval::payment_request::sign_for_test(
                &journal_path,
                crate::mandate::ActionMandate {
                    id: id.into(),
                    action_hash: action.hash(),
                    // Revision from the crashed session: does not
                    // match this engine's doc_gen.
                    revision: 99,
                    expires_unix: now + 300,
                    audience: bundle_id.clone(),
                },
            )
        };
        // Confirmed in the crashed session.
        let confirmed = mk_signed("pay-m-confirmed");
        journal
            .reserve(&confirmed.mandate, &action, &bundle_id, now)
            .unwrap();
        journal.mark_debited("pay-m-confirmed").unwrap();
        journal.mark_dispatched("pay-m-confirmed").unwrap();
        journal.mark_confirmed("pay-m-confirmed").unwrap();
        // Unknown in the crashed session.
        let unknown = mk_signed("pay-m-unknown");
        journal
            .reserve(&unknown.mandate, &action, &bundle_id, now)
            .unwrap();
        journal.mark_debited("pay-m-unknown").unwrap();
        journal.mark_dispatched("pay-m-unknown").unwrap();
        drop(journal);

        let mut engine = Engine::new();
        engine.bundle_id = Some(bundle_id.clone());
        engine.bundle_path = bundle_path;
        engine.pay_journal_path = journal_path;
        engine.current_host = Some("127.0.0.1".into());
        engine.current_url = Some("http://127.0.0.1:8080/".into());
        let pay_op = |s: &crate::paybridge::SignedPayment| {
            json!({
                "id": "1", "op": "pay",
                "amountSelector": "#p", "currency": "INR",
                "targetSelector": "#pay", "confirmSelector": "#s",
                "confirmText": "OK", "mandate": s.to_value(),
            })
        };
        // Confirmed replays its receipt with no Chrome, no page.
        let resp = engine.execute(&pay_op(&confirmed));
        assert_eq!(resp["ok"], true, "{resp}");
        assert_eq!(resp["result"]["replayed"], true);
        assert_eq!(resp["result"]["receipt"]["effectId"], "pay-pay-m-confirmed");
        assert!(engine.chrome.is_none());
        // A receipt, or anything else, only for what the person signed.
        let edits: [&dyn Fn(&mut crate::paybridge::SignedPayment); 4] = [
            &|s| s.mandate.action_hash = "0".repeat(64),
            &|s| s.mandate.expires_unix += 1,
            &|s| s.mandate.id = "pay-m-unknown".into(),
            &|s| s.signature = "00".repeat(64),
        ];
        for edit in edits {
            let mut changed = confirmed.clone();
            edit(&mut changed);
            let resp = engine.execute(&pay_op(&changed));
            assert_eq!(resp["error"]["code"], "BAD_SIGNATURE", "{resp}");
        }
        // Unknown stays UNKNOWN, never REVISION_MISMATCH.
        let resp = engine.execute(&pay_op(&unknown));
        assert_eq!(resp["error"]["code"], "PAY_UNKNOWN", "{resp}");
        assert!(engine.chrome.is_none());
    }

    #[test]
    fn gate_allows_declared_action_on_declared_host() {
        let (mut engine, _dir, _id) = gated_engine(true);
        let obj = Map::new();
        assert!(engine.bundle_gate("fill", &obj, 5000).is_err()); // no page yet
        engine.current_host = Some("127.0.0.1".into());
        engine.current_url = Some("http://127.0.0.1:8080/".into());
        assert!(engine.bundle_gate("fill", &obj, 5000).is_ok());
        assert!(engine.bundle_gate("press", &obj, 5000).is_err()); // not declared
        let nav = json!({"url":"http://127.0.0.1:8080/x"});
        assert!(engine
            .bundle_gate("navigate", nav.as_object().unwrap(), 5000)
            .is_ok());
        let nav = json!({"url":"https://127.0.0.1.evil.com/"});
        assert!(engine
            .bundle_gate("navigate", nav.as_object().unwrap(), 5000)
            .is_err());
        let nav = json!({"url":"not a url"});
        assert!(engine
            .bundle_gate("navigate", nav.as_object().unwrap(), 5000)
            .is_err());
    }

    // BUNDLE-GATE-02: after a click/press navigation to a foreign host,
    // the next page op and spend must authorize against the NEW host.
    #[test]
    fn gate_rejects_after_document_replacement_to_foreign_host() {
        let (mut engine, _dir, _id) = gated_engine(true);
        engine.note_document_replacement("http://127.0.0.1:8080/a.html", Some("L1".into()));
        let obj = Map::new();
        assert!(engine.bundle_gate("fill", &obj, 5000).is_ok());
        engine.note_document_replacement("http://localhost:8080/b.html", Some("L2".into()));
        assert_eq!(engine.current_host.as_deref(), Some("localhost"));
        let err = engine.bundle_gate("fill", &obj, 5000).unwrap_err();
        assert_eq!(err.code, "BUNDLE_NOT_ALLOWED");
        let resp = engine.execute(
            &json!({"id":"1","op":"spend","amountMinor":1,"currency":"INR","spendId":"g2"}),
        );
        assert_eq!(resp["error"]["code"], "BUNDLE_NOT_ALLOWED");
        // Same-host replacement keeps authorization working.
        engine.note_document_replacement("http://127.0.0.1:8080/c.html", Some("L3".into()));
        assert!(engine.bundle_gate("extract", &obj, 5000).is_ok());
    }

    #[test]
    fn landing_host_must_be_inside_bundle() {
        let (mut engine, _dir, _id) = gated_engine(true);
        // Landing on declared host: ok (per-action gate still applies
        // to the next op).
        engine.note_document_replacement("http://127.0.0.1:8080/b.html", Some("L1".into()));
        assert!(engine.authorize_landing().is_ok());
        // Redirect/link landing outside bundle: fail-closed, op must
        // report failure instead of success on a foreign page.
        engine.note_document_replacement("http://localhost:8080/evil.html", Some("L2".into()));
        let err = engine.authorize_landing().unwrap_err();
        assert_eq!(err.code, "BUNDLE_NOT_ALLOWED");
        // No bundle: no-op.
        engine.bundle_id = None;
        engine.note_document_replacement("http://localhost:8080/x.html", Some("L4".into()));
        assert!(engine.authorize_landing().is_ok());
    }

    // Agent47: origin pin + origin-pinned bundle territory.
    // Bundle declares BOTH fixture ports; the pin still confines
    // this worker to its task origin (Dream foreign-probe shape:
    // same host, next port), at gate, landing and both guards.
    #[test]
    fn origin_pin_confines_worker_to_task_origin() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bundles.jsonl");
        let now = crate::bundle::now_unix();
        let manifest = Manifest {
            task: "Dream".into(),
            currency: None,
            expires_unix: now + 3600,
            chunks: vec![Chunk {
                title: "Fixture".into(),
                sites: vec![
                    "http://127.0.0.1:19471".into(),
                    "http://127.0.0.1:19472".into(),
                ],
                actions: vec!["navigate".into(), "extract".into()],
                budget_minor: None,
                observe_fields: None,
                sends: None,
                files: None,
            }],
        };
        let mut bundle = Bundle::declare(manifest, now).unwrap();
        bundle.approve_for(&path, now).unwrap();
        let id = bundle.id.clone();
        append_bundle(&path, &bundle).unwrap();
        let pin = Some(("http".to_string(), "127.0.0.1".to_string(), 19471u16));
        let doc = bundle_document_guard(path.clone(), Some(id.clone()), pin.clone());
        assert!(doc("http://127.0.0.1:19471/task/D100-001"));
        assert!(!doc("http://127.0.0.1:19472/foreign-probe?kind=script"));
        assert!(!doc("https://127.0.0.1:19471/downgrade-class"));
        assert!(!doc("http://user@127.0.0.1:19471/userinfo"));
        assert!(!doc("file://127.0.0.1/etc/passwd"));
        assert!(doc("ws://127.0.0.1:19471/socket"));
        let host = bundle_host_guard(path.clone(), Some(id.clone()), pin.clone());
        assert!(host("127.0.0.1", 19471));
        assert!(!host("127.0.0.1", 19472));
        // Gate + landing under the pin.
        let mut engine = Engine::new();
        engine.bundle_id = Some(id);
        engine.bundle_path = path;
        engine.bundle_origin_pin = pin;
        let nav = json!({"url":"http://127.0.0.1:19471/x"});
        assert!(engine
            .bundle_gate("navigate", nav.as_object().unwrap(), 5000)
            .is_ok());
        let nav = json!({"url":"http://127.0.0.1:19472/x"});
        assert!(engine
            .bundle_gate("navigate", nav.as_object().unwrap(), 5000)
            .is_err());
        engine.note_document_replacement("http://127.0.0.1:19472/landed", Some("L1".into()));
        assert!(engine.authorize_landing().is_err());
        engine.note_document_replacement("http://127.0.0.1:19471/landed", Some("L2".into()));
        assert!(engine.authorize_landing().is_ok());
    }

    #[test]
    fn landing_allows_declared_host_of_another_chunk() {
        // Chunk-split flow: click granted on A, extract granted on B.
        // Landing on B after a click on A is declared territory and
        // must pass; the extract itself still gates per-action.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bundles.jsonl");
        let now = crate::bundle::now_unix();
        let manifest = Manifest {
            task: "split".into(),
            currency: Some("INR".into()),
            expires_unix: now + 3600,
            chunks: vec![
                Chunk {
                    title: "A".into(),
                    sites: vec!["127.0.0.1".into()],
                    actions: vec!["navigate".into(), "click".into()],
                    budget_minor: None,
                    observe_fields: None,
                    sends: None,
                    files: None,
                },
                Chunk {
                    title: "B".into(),
                    sites: vec!["b.example.com".into()],
                    actions: vec!["extract".into()],
                    budget_minor: None,
                    observe_fields: None,
                    sends: None,
                    files: None,
                },
            ],
        };
        let mut bundle = Bundle::declare(manifest, now).unwrap();
        bundle.approve_for(&path, now).unwrap();
        let id = bundle.id.clone();
        append_bundle(&path, &bundle).unwrap();
        let mut engine = Engine::new();
        engine.bundle_id = Some(id);
        engine.bundle_path = path;
        engine.note_document_replacement("https://b.example.com/x", Some("L1".into()));
        assert!(engine.authorize_landing().is_ok());
        let obj = Map::new();
        assert!(engine.bundle_gate("extract", &obj, 5000).is_ok());
        assert!(engine.bundle_gate("click", &obj, 5000).is_err());
        engine.note_document_replacement("https://evil.example.com/x", Some("L2".into()));
        assert!(engine.authorize_landing().is_err());
    }

    #[test]
    fn reauthorize_before_dispatch_tracks_live_host() {
        let (mut engine, _dir, _id) = gated_engine(true);
        engine.note_document_replacement("http://127.0.0.1:8080/a.html", Some("L1".into()));
        assert!(engine.reauthorize_before_dispatch("click", 5000).is_ok());
        engine.note_document_replacement("http://localhost:8080/b.html", Some("L2".into()));
        let err = engine
            .reauthorize_before_dispatch("click", 5000)
            .unwrap_err();
        assert_eq!(err.code, "BUNDLE_NOT_ALLOWED");
        // Outside bundle mode the recheck is a no-op.
        engine.bundle_id = None;
        assert!(engine.reauthorize_before_dispatch("click", 5000).is_ok());
    }

    #[test]
    fn extract_rejected_after_replacement_to_undeclared_host() {
        // Dot boundary (2026-12-19): a re-wait after
        // DOCUMENT_REPLACED confirms readiness, not permission to
        // read the replacement. Extract re-authorizes against the
        // replacement host at dispatch; a changed host in session
        // state is not a new grant.
        let (mut engine, _dir, _id) = gated_engine(true);
        engine.note_document_replacement("http://127.0.0.1:8080/a.html", Some("L1".into()));
        assert!(engine.reauthorize_before_dispatch("extract", 5000).is_ok());
        // Foreign replacement (the WAIT-FOLLOW-STOP-01 swap): the
        // wait stops, state reconciles to localhost, and extract
        // must refuse rather than return the foreign document.
        engine.note_document_replacement("http://localhost:8080/foreign.html", Some("L2".into()));
        let err = engine
            .reauthorize_before_dispatch("extract", 5000)
            .unwrap_err();
        assert_eq!(err.code, "BUNDLE_NOT_ALLOWED");
        // Same-host replacement: extract stays authorized.
        engine.note_document_replacement("http://127.0.0.1:8080/final.html", Some("L3".into()));
        assert!(engine.reauthorize_before_dispatch("extract", 5000).is_ok());
    }
}

#[cfg(test)]
mod nav_reconcile_tests {
    use super::*;

    #[test]
    fn host_extraction_cases() {
        assert_eq!(
            host_from_url("http://127.0.0.1:8080/a").as_deref(),
            Some("127.0.0.1")
        );
        assert_eq!(
            host_from_url("http://localhost:8080/b").as_deref(),
            Some("localhost")
        );
        assert_eq!(
            host_from_url("https://WWW.Example.COM/x").as_deref(),
            Some("www.example.com")
        );
        assert_eq!(host_from_url("about:blank"), None);
        assert_eq!(host_from_url("not a url"), None);
        assert_eq!(host_from_url(""), None);
    }

    #[test]
    fn parse_main_frame_extracts_url_and_loader() {
        // CLICK-01: confirm pipeline batch se aaya frameTree bina
        // dusre roundtrip ke parse ho; malformed par None (fallback
        // probe), kabhi guess nahi.
        let tree = json!({"frameTree":{"frame":{
            "url":"http://127.0.0.1:9/a","loaderId":"L1"}}});
        assert_eq!(
            parse_main_frame(&tree),
            Some(("http://127.0.0.1:9/a".to_string(), Some("L1".to_string())))
        );
        assert_eq!(parse_main_frame(&json!({})), None);
        assert_eq!(parse_main_frame(&json!({"frameTree":{}})), None);
    }

    #[test]
    fn nav_start_wait_bundle_keeps_landing_window() {
        // IDLE-P99-01: bundle mode ka click-level landing verdict
        // 250ms window par nirbhar hai — woh surakshit rahe.
        // Vanished target bhi poora window maangta hai. Sirf
        // non-bundle nav-likely click chhota window leta hai:
        // delayed nav wahan pehle se hi agle op ke reconcile par
        // pakda jaata hai, aur immediate nav event par wait
        // pehle hi laut aata hai.
        assert_eq!(nav_start_wait_ms(true, false), 250);
        assert_eq!(nav_start_wait_ms(true, true), 250);
        assert_eq!(nav_start_wait_ms(false, true), 250);
        assert_eq!(nav_start_wait_ms(false, false), 10);
    }

    #[test]
    fn document_key_ignores_fragment_only() {
        assert_eq!(
            url_document_key("http://127.0.0.1/a#frag"),
            url_document_key("http://127.0.0.1/a#other")
        );
        assert_ne!(
            url_document_key("http://127.0.0.1/a"),
            url_document_key("http://127.0.0.1/b")
        );
        assert_ne!(
            url_document_key("http://127.0.0.1/a?x=1"),
            url_document_key("http://127.0.0.1/a?x=2")
        );
    }

    #[test]
    fn navigation_detection_loader_is_authoritative() {
        // Loader changed: document replaced even at the same URL (reload).
        assert!(navigation_detected(
            Some("http://127.0.0.1/a"),
            Some("L1"),
            "http://127.0.0.1/a",
            Some("L2"),
            false,
            false
        ));
        // Loader same: pushState/hash change is same-document, no replacement.
        assert!(!navigation_detected(
            Some("http://127.0.0.1/a"),
            Some("L1"),
            "http://127.0.0.1/b",
            Some("L1"),
            false,
            false
        ));
        assert!(!navigation_detected(
            Some("http://127.0.0.1/a#x"),
            Some("L1"),
            "http://127.0.0.1/a#y",
            Some("L1"),
            false,
            false
        ));
    }

    #[test]
    fn navigation_detection_fallbacks_without_loader() {
        // URL document key changed.
        assert!(navigation_detected(
            Some("http://127.0.0.1/a"),
            None,
            "http://localhost/b",
            Some("L2"),
            false,
            false
        ));
        // Fragment-only change is not a document replacement.
        assert!(!navigation_detected(
            Some("http://127.0.0.1/a#x"),
            None,
            "http://127.0.0.1/a#y",
            None,
            false,
            false
        ));
        // Main-frame frameNavigated observed.
        assert!(navigation_detected(
            Some("http://127.0.0.1/a"),
            None,
            "http://127.0.0.1/a",
            None,
            true,
            false
        ));
        // Isolated context invalidated.
        assert!(navigation_detected(
            Some("http://127.0.0.1/a"),
            None,
            "http://127.0.0.1/a",
            None,
            false,
            true
        ));
        // Nothing changed.
        assert!(!navigation_detected(
            Some("http://127.0.0.1/a"),
            None,
            "http://127.0.0.1/a",
            None,
            false,
            false
        ));
        // No previous page tracked: only explicit signals count.
        assert!(!navigation_detected(
            None,
            None,
            "http://127.0.0.1/a",
            None,
            false,
            false
        ));
    }

    #[test]
    fn press_guard_refuses_printable_into_sensitive_or_unknown_focus() {
        // SECRET-PRESS-01 (agent24): typing into sensitive/unproven
        // focus refused; named/edit keys and button Space allowed.
        assert_eq!(
            super::press_decision("a", super::PressFocus::Sensitive, false),
            Err("PRESS_SENSITIVE_FIELD")
        );
        assert_eq!(
            super::press_decision("7", super::PressFocus::Unknown, false),
            Err("PRESS_SENSITIVE_FIELD")
        );
        assert!(super::press_decision("a", super::PressFocus::NonSensitive, false).is_ok());
        for key in ["Enter", "Tab", "Backspace", "Delete", "Escape", "ArrowDown"] {
            assert!(
                super::press_decision(key, super::PressFocus::Sensitive, false).is_ok(),
                "{key} must stay allowed"
            );
        }
        assert!(super::press_decision("Space", super::PressFocus::Sensitive, true).is_ok());
        assert_eq!(
            super::press_decision("Space", super::PressFocus::Sensitive, false),
            Err("PRESS_SENSITIVE_FIELD")
        );
        // Reply label never echoes the char or a multi-char string.
        assert_eq!(super::press_key_kind("x"), "char");
        assert_eq!(super::press_key_kind("Enter"), "Enter");
        assert_eq!(super::press_key_kind("hunter2"), "key");
    }

    #[test]
    fn navigate_wait_until_is_strict_enum() {
        // WAIT-RACE-01 (agent36 P1): typo/settled/non-string refuse.
        let obj = |v: Value| v.as_object().unwrap().clone();
        assert_eq!(
            super::parse_wait_until(&obj(json!({}))).unwrap(),
            "domcontentloaded"
        );
        assert_eq!(
            super::parse_wait_until(&obj(json!({"waitUntil": "load"}))).unwrap(),
            "load"
        );
        assert_eq!(
            super::parse_wait_until(&obj(json!({"waitUntil": "networkidle"}))).unwrap(),
            "networkidle"
        );
        for bad in [
            json!({"waitUntil": "settled"}),
            json!({"waitUntil": "loadx"}),
            json!({"waitUntil": ""}),
            json!({"waitUntil": 3}),
            json!({"waitUntil": null}),
        ] {
            assert_eq!(
                super::parse_wait_until(&obj(bad)).unwrap_err().code,
                "MALFORMED_INPUT"
            );
        }
    }

    #[test]
    fn wait_replacement_decision_stops_on_loader_or_frame_change() {
        // WAIT-FOLLOW-STOP-01: standalone wait completes only on the
        // document first observed. Same identity continues; a new
        // loader or frame is a replacement (stop), never a follow.
        let id = |f: Option<&str>, l: Option<&str>| (f.map(str::to_string), l.map(str::to_string));
        assert_eq!(
            wait_replacement_decision(&id(Some("F1"), Some("L1")), &id(Some("F1"), Some("L1"))),
            WaitReplacement::Same
        );
        assert_eq!(
            wait_replacement_decision(&id(Some("F1"), Some("L1")), &id(Some("F1"), Some("L2"))),
            WaitReplacement::Replaced
        );
        assert_eq!(
            wait_replacement_decision(&id(Some("F1"), Some("L1")), &id(Some("F2"), Some("L1"))),
            WaitReplacement::Replaced
        );
        // Identity lost after being known: cannot prove same document.
        assert_eq!(
            wait_replacement_decision(&id(Some("F1"), Some("L1")), &id(Some("F1"), None)),
            WaitReplacement::Replaced
        );
        // Baseline unidentified, later identified: adopt as baseline
        // (documented residual; no loader to fence on at start).
        assert_eq!(
            wait_replacement_decision(&id(Some("F1"), None), &id(Some("F1"), Some("L1"))),
            WaitReplacement::AdoptBaseline
        );
        assert_eq!(
            wait_replacement_decision(&id(None, None), &id(None, None)),
            WaitReplacement::Same
        );
    }

    #[test]
    fn document_replaced_details_are_value_free() {
        // Dot boundary (2026-12-19): the error must not echo the
        // replacement destination — only whether the origin changed.
        let foreign = document_replaced_details(
            "http://127.0.0.1:8000/slow?token=SECRETVAL123",
            "http://localhost:9000/foreign/path?x=OTHERSECRET456",
        );
        assert_eq!(foreign["documentReplaced"], json!(true));
        assert_eq!(foreign["origin_changed"], json!(true));
        let blob = foreign.to_string();
        for leak in [
            "SECRETVAL123",
            "OTHERSECRET456",
            "127.0.0.1",
            "localhost",
            "/slow",
            "/foreign",
            "url",
        ] {
            assert!(!blob.contains(leak), "details leaked {leak}: {blob}");
        }
        let same_origin =
            document_replaced_details("http://a.test/slow", "http://a.test/final?y=1");
        assert_eq!(same_origin["origin_changed"], json!(false));
        // Unparseable baseline cannot prove same origin: fail closed.
        let unknown = document_replaced_details("", "http://a.test/final");
        assert_eq!(unknown["origin_changed"], json!(true));
    }

    fn issued_pay() -> IssuedFields {
        IssuedFields {
            tag: Some("button".into()),
            type_: Some("button".into()),
            role: Some("button".into()),
            id: Some("pay".into()),
            label: "Pay A".into(),
            disabled: false,
            href: DestinationState::Absent,
            formaction: DestinationState::Absent,
            browse: false,
        }
    }

    fn issued_link(href: &str) -> IssuedFields {
        let mut link = issued_pay();
        link.tag = Some("a".into());
        link.type_ = None;
        link.role = Some("link".into());
        link.href = DestinationState::from_str(href);
        link
    }

    #[test]
    fn revalidate_unchanged_fields_pass() {
        let cur = json!({"connected":true,"tag":"button","type":"button",
            "role":"button","id":"pay","name":"Pay A","disabled":false,
            "href":null,"formaction":null,"sensitive":false});
        assert!(changed_fields(&issued_pay(), &cur, "Pay A").is_empty());
    }

    #[test]
    fn revalidate_label_and_href_changes_are_caught() {
        let cur = json!({"connected":true,"tag":"button","type":"button",
            "role":"button","id":"pay","name":"Delete A","disabled":false,
            "href":null,"formaction":null,"sensitive":false});
        assert_eq!(
            changed_fields(&issued_pay(), &cur, "Delete A"),
            vec!["label"]
        );
        let link = issued_link("/dest-a");
        let cur = json!({"connected":true,"tag":"a","type":null,
            "role":"link","id":"pay","name":"Pay A","disabled":false,
            "href":"/dest-b","formaction":null,"sensitive":false});
        assert_eq!(changed_fields(&link, &cur, "Pay A"), vec!["href"]);
    }

    #[test]
    fn revalidate_href_difference_past_1024_is_caught() {
        // REF-EFFECTIVE-DEST-01: full-length comparison; a tail
        // difference beyond the old 1024-char slice must register.
        let link = issued_link(&format!("http://x.test/dest?x={}-A", "a".repeat(1100)));
        let cur = json!({"connected":true,"tag":"a","type":null,
            "role":"link","id":"pay","name":"Pay A","disabled":false,
            "href":format!("http://x.test/dest?x={}-B", "a".repeat(1100)),
            "formaction":null,"sensitive":false});
        assert_eq!(changed_fields(&link, &cur, "Pay A"), vec!["href"]);
    }

    #[test]
    fn revalidate_long_legitimate_href_still_matches() {
        // REF-REDACT-02: a 5000-char destination (presigned/OAuth
        // URLs routinely exceed 1024 chars) must compare equal when
        // unchanged -- digest comparison, not a 1024-char reject.
        let href = format!("http://x.test/dest?x={}-A", "a".repeat(5000));
        let link = issued_link(&href);
        let cur = json!({"connected":true,"tag":"a","type":null,
            "role":"link","id":"pay","name":"Pay A","disabled":false,
            "href":href,"formaction":null,"sensitive":false});
        assert!(changed_fields(&link, &cur, "Pay A").is_empty());
    }

    #[test]
    fn revalidate_oversized_href_is_rejected_never_compared() {
        // REF-REDACT-02 (Dot 2026-12-19): above the destination cap
        // the guard rejects fail-closed. Even a byte-identical
        // oversized destination must not pass, because equality was
        // never verified -- and a same-length mutation must not
        // slip through a truncated comparison either.
        let big_a = format!("http://x.test/big?x={}-A", "b".repeat(70_000));
        let big_b = format!("http://x.test/big?x={}-B", "b".repeat(70_000));
        let link = issued_link(&big_a);
        for cur_href in [
            json!(big_a.clone()),
            json!(big_b),
            json!({"oversized": true, "len": big_a.len()}),
        ] {
            let cur = json!({"connected":true,"tag":"a","type":null,
                "role":"link","id":"pay","name":"Pay A","disabled":false,
                "href":cur_href,"formaction":null,"sensitive":false});
            assert_eq!(changed_fields(&link, &cur, "Pay A"), vec!["href"]);
        }
        // Oversized appearing at dispatch against a normal issuance.
        let link = issued_link("http://x.test/dest");
        let cur = json!({"connected":true,"tag":"a","type":null,
            "role":"link","id":"pay","name":"Pay A","disabled":false,
            "href":{"oversized": true, "len": 70_001},
            "formaction":null,"sensitive":false});
        assert_eq!(changed_fields(&link, &cur, "Pay A"), vec!["href"]);
    }

    #[test]
    fn destination_cap_counts_utf8_bytes_not_chars() {
        // REF-REDACT-02 acceptance (Dot 2026-12-19): the 64 KiB
        // cap counts UTF-8 bytes. 40,000 two-byte chars are 80,000
        // bytes -- over the cap even though the char count is not.
        let over = "é".repeat(40_000);
        assert!(matches!(
            DestinationState::from_str(&over),
            DestinationState::Oversized { len_bytes: 80_000 }
        ));
        let under = "é".repeat(30_000);
        assert!(matches!(
            DestinationState::from_str(&under),
            DestinationState::Present(_)
        ));
    }

    #[test]
    fn destination_budget_bounds_whole_discovery_reply() {
        // REF-REDACT-02 acceptance (Dot 2026-12-19): the cap must
        // bound the whole discovery reply, not each destination
        // alone -- 250 refs x 2 destinations x 64 KiB would
        // otherwise allow a ~32 MiB reply. Past the aggregate
        // budget, destinations downgrade to Oversized (rejected at
        // act time), never truncated.
        let mut budget = MAX_DISCOVERY_DESTINATION_BYTES;
        let big = format!("http://x.test/d?x={}", "a".repeat(40_000));
        let mut accepted = 0;
        for _ in 0..10 {
            match apply_destination_budget(DestinationState::from_str(&big), &mut budget) {
                DestinationState::Present(_) => accepted += 1,
                DestinationState::Oversized { .. } => {}
                DestinationState::Absent => panic!("destination vanished"),
            }
        }
        // 6 x ~40 KiB fits the 256 KiB budget; the 7th must not.
        assert_eq!(accepted, 6);
        assert!(budget < 40_000);
    }

    #[test]
    fn ref_changed_details_never_echo_destination_values() {
        // REF-REDACT-02 (Dot 2026-12-19): default REF_CHANGED
        // output is field names plus value-free classification.
        // Neither the old nor the new URL -- and no query value --
        // may appear anywhere in the details.
        let link = issued_link("http://x.test/a/dest?tok=SECRETVAL123");
        let cur = json!({"connected":true,"tag":"a","type":null,
            "role":"link","id":"pay","name":"Pay A","disabled":false,
            "href":"http://x.test/b/dest?tok=OTHERSECRET456",
            "formaction":null,"sensitive":false});
        let details = ref_changed_details("e1", &link, &cur, "Pay A");
        let blob = details.to_string();
        for leak in [
            "SECRETVAL123",
            "OTHERSECRET456",
            "/a/dest",
            "/b/dest",
            "x.test",
            "previous",
            "current",
        ] {
            assert!(!blob.contains(leak), "details leaked {leak}: {blob}");
        }
        assert_eq!(details["changed"], json!(["href"]));
        let dc = &details["destination_change"]["href"];
        assert_eq!(dc["path_changed"], json!(true));
        assert_eq!(dc["query_changed"], json!(true));
        assert_eq!(dc["origin_changed"], json!(false));
        assert_eq!(dc["oversized"], json!(false));
    }

    #[test]
    fn ref_changed_details_classify_origin_and_query_only_changes() {
        let link = issued_link("http://a.test/dest?x=1");
        let cur = json!({"connected":true,"tag":"a","type":null,
            "role":"link","id":"pay","name":"Pay A","disabled":false,
            "href":"http://b.test/dest?x=1",
            "formaction":null,"sensitive":false});
        let dc =
            ref_changed_details("e1", &link, &cur, "Pay A")["destination_change"]["href"].clone();
        assert_eq!(dc["origin_changed"], json!(true));
        assert_eq!(dc["path_changed"], json!(false));
        assert_eq!(dc["query_changed"], json!(false));

        let cur = json!({"connected":true,"tag":"a","type":null,
            "role":"link","id":"pay","name":"Pay A","disabled":false,
            "href":"http://a.test/dest?x=2",
            "formaction":null,"sensitive":false});
        let dc =
            ref_changed_details("e1", &link, &cur, "Pay A")["destination_change"]["href"].clone();
        assert_eq!(dc["origin_changed"], json!(false));
        assert_eq!(dc["path_changed"], json!(false));
        assert_eq!(dc["query_changed"], json!(true));
    }

    #[test]
    fn ref_changed_details_never_echo_label_values() {
        let cur = json!({"connected":true,"tag":"button","type":"button",
            "role":"button","id":"pay","name":"Delete A","disabled":false,
            "href":null,"formaction":null,"sensitive":false});
        let details = ref_changed_details("e1", &issued_pay(), &cur, "Delete A");
        let blob = details.to_string();
        assert!(!blob.contains("Delete A"), "details leaked label: {blob}");
        assert!(!blob.contains("Pay A"), "details leaked label: {blob}");
        assert_eq!(details["changed"], json!(["label"]));
        assert!(details.get("destination_change").is_none());
    }

    #[test]
    fn revalidate_browse_skips_semantic_label_and_role() {
        let mut issued = issued_pay();
        issued.browse = true;
        issued.label = "Semantic name".into();
        issued.role = Some("button".into());
        // DOM extraction disagrees on label/role: not compared.
        let cur = json!({"connected":true,"tag":"button","type":"button",
            "role":"button","id":"pay","name":"Raw text","disabled":true,
            "href":null,"formaction":null,"sensitive":false});
        assert_eq!(changed_fields(&issued, &cur, "Raw text"), vec!["disabled"]);
    }

    #[test]
    fn revalidate_browse_sensitive_id_blanking_is_mirrored() {
        let mut issued = issued_pay();
        issued.browse = true;
        issued.id = None; // blanked at browse issuance
        let cur = json!({"connected":true,"tag":"button","type":"button",
            "role":"button","id":"real-id","name":"x","disabled":false,
            "href":null,"formaction":null,"sensitive":true});
        assert!(changed_fields(&issued, &cur, "x").is_empty());
    }

    #[test]
    fn document_replacement_bumps_epoch_and_clears_refs() {
        let mut engine = Engine::new();
        engine.epoch = 5;
        engine.ref_map.insert(
            "e1".into(),
            RefEntry {
                object_id: "oid".into(),
                epoch: 5,
                issued: None,
            },
        );
        engine.isolated_context_id = Some(7);
        engine.helpers_ready = true;
        engine.form_ready = true;
        engine.observer_ready = true;
        engine.note_document_replacement("http://localhost:9/b.html", Some("L9".into()));
        assert_eq!(engine.epoch, 6);
        assert!(engine.ref_map.is_empty());
        assert_eq!(engine.isolated_context_id, None);
        assert!(!engine.helpers_ready && !engine.form_ready && !engine.observer_ready);
        assert_eq!(engine.current_host.as_deref(), Some("localhost"));
        assert_eq!(engine.current_loader_id.as_deref(), Some("L9"));
        assert!(engine
            .current_url
            .as_deref()
            .unwrap_or_default()
            .contains("localhost"));
    }

    #[test]
    fn plain_fill_refuses_sensitive_field() {
        // Blind-driver defect: plain JSONL `fill` password field
        // bhar deta tha — agent-known value credential field mein
        // jaana hi nahi chahiye, woh raasta sirf secretRef ka hai.
        // Teeno plain raaste (fast unique, sequential prepare)
        // sensitive field ko prepare par hi refuse karein, insert
        // se pehle. Browse raasta pehle se isSecret par refuse hai.
        for js in [JS_PREPARE_FILL, JS_UNIQUE_PREPARE_FILL] {
            assert!(
                js.contains("sensitive_field"),
                "prepare mein sensitive check nahi"
            );
            assert!(
                js.contains("current-password"),
                "autocomplete password check nahi"
            );
            assert!(js.contains("one-time-code"), "otp check nahi");
        }
        // Fast-path jawab classify: sensitive reason apna saaf code.
        let err = parse_unique_prepare(&json!({"value": "sensitive_field"})).unwrap_err();
        assert_eq!(err.code, "PLAIN_FILL_SENSITIVE_FIELD");
        // Sequential raasta bhi wahi code de.
        let err = fill_prepare_error("sensitive_field");
        assert_eq!(err.code, "PLAIN_FILL_SENSITIVE_FIELD");
        assert!(err.message.contains("secretRef"), "{}", err.message);
        // Secret raasta ulta hai: wahan sensitive lazmi hai, woh
        // prepare alag hai aur chalna chahiye.
        assert!(JS_PREPARE_SECRET_FILL.contains("not_sensitive"));
    }

    // SECRET-01: secretRef fill resolution is fail-closed before
    // any Chrome launch, and value+secretRef together is malformed.
    #[test]
    fn secret_fill_resolution_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        crate::secret::put_secret(
            dir.path(),
            "bank-login",
            "bank.example.com",
            "",
            "hunter2-value",
        )
        .unwrap();
        let mut engine = Engine::new();
        engine.secrets_dir = dir.path().to_path_buf();
        engine.current_host = Some("bank.example.com".into());
        // Both value and secretRef: malformed, no Chrome.
        let resp = engine.execute(&json!({
            "id":"1","op":"fill","selector":"#pw","value":"x","secretRef":"bank-login"
        }));
        assert_eq!(resp["error"]["code"], "MALFORMED_INPUT", "{resp}");
        // Unknown ref: SECRET_NOT_FOUND, no Chrome.
        let resp = engine.execute(&json!({
            "id":"2","op":"fill","selector":"#pw","secretRef":"nope"
        }));
        assert_eq!(resp["error"]["code"], "SECRET_NOT_FOUND", "{resp}");
        // Bound to another host: SECRET_HOST_MISMATCH, no Chrome.
        engine.current_host = Some("evil.example.com".into());
        engine.current_url = Some("http://evil.example.com/".into());
        let resp = engine.execute(&json!({
            "id":"3","op":"fill","selector":"#pw","secretRef":"bank-login"
        }));
        assert_eq!(resp["error"]["code"], "SECRET_HOST_MISMATCH", "{resp}");
        assert!(engine.chrome.is_none());
        // The value never appears in any response.
        assert!(!resp.to_string().contains("hunter2-value"));
    }

    // SECRET-02: redaction must survive a process restart. The
    // vault already persists provisioned values (0600); a fresh
    // Engine over the same secrets dir (never filled in this
    // process) must redact the value from outputs. Assertion
    // messages never embed the canary.
    #[test]
    fn secret_redaction_survives_restart_via_vault() {
        let dir = tempfile::tempdir().unwrap();
        let canary = "CANARY_RESTART_6193_VALUE";
        crate::secret::put_secret(dir.path(), "bank-login", "bank.example.com", "", canary)
            .unwrap();
        // Simulated restart: brand-new Engine, same NEXUS_HOME
        // secrets dir, no fill has happened in this process.
        let mut engine = Engine::new();
        engine.secrets_dir = dir.path().to_path_buf();
        let resp = engine.execute(&json!({"id":"1","op":"ping"}));
        assert_eq!(resp["ok"], true, "ping must stay available");
        let out = engine
            .secrets
            .redact(&format!("page mirrors {canary} here"));
        assert!(
            !out.contains(canary),
            "redaction lost after restart: value leaked"
        );
        assert!(out.contains("[REDACTED]"), "redaction marker missing");
        // Reply boundary too: a result echoing the value is scrubbed.
        let mut result = json!({"text": format!("echo {canary}")});
        engine.secrets.redact_value(&mut result);
        assert!(
            !result.to_string().contains(canary),
            "reply-boundary redaction lost after restart"
        );
    }

    // SECRET-02: a secret provisioned while the engine is already
    // running is picked up before the next op's output, and
    // removing it from the vault does not un-redact it (a page may
    // still mirror the old value).
    #[test]
    fn secret_provisioned_mid_process_is_redacted_and_removal_keeps_redaction() {
        let dir = tempfile::tempdir().unwrap();
        let canary = "CANARY_MIDPROCESS_4471_VALUE";
        let mut engine = Engine::new();
        engine.secrets_dir = dir.path().to_path_buf();
        let resp = engine.execute(&json!({"id":"1","op":"ping"}));
        assert_eq!(resp["ok"], true);
        crate::secret::put_secret(dir.path(), "bank-login", "bank.example.com", "", canary)
            .unwrap();
        let resp = engine.execute(&json!({"id":"2","op":"ping"}));
        assert_eq!(resp["ok"], true);
        let out = engine.secrets.redact(&format!("mirrored {canary}"));
        assert!(
            !out.contains(canary),
            "mid-process provisioned secret not redacted"
        );
        crate::secret::remove_secret(dir.path(), "bank-login").unwrap();
        let resp = engine.execute(&json!({"id":"3","op":"ping"}));
        assert_eq!(resp["ok"], true);
        let out = engine.secrets.redact(&format!("still mirrored {canary}"));
        assert!(
            !out.contains(canary),
            "vault removal must not un-redact a mirrored value"
        );
    }

    // SECRET-02: a corrupt/tampered vault must fail closed —
    // ops that can emit page content refuse instead of running
    // with redaction silently missing. Ping/exit stay available
    // (no page content) so the session can be diagnosed/closed.
    #[test]
    fn corrupt_vault_fails_closed_for_content_ops() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("bank-login.json"), "{not json").unwrap();
        let mut engine = Engine::new();
        engine.secrets_dir = dir.path().to_path_buf();
        let resp = engine.execute(&json!({"id":"1","op":"latency"}));
        assert_eq!(resp["ok"], false, "corrupt vault must refuse content ops");
        assert_eq!(resp["error"]["code"], "SECRET_STORE_CORRUPT");
        assert!(engine.chrome.is_none(), "refusal must precede Chrome");
        let resp = engine.execute(&json!({"id":"2","op":"ping"}));
        assert_eq!(resp["ok"], true, "ping stays available for diagnosis");
    }

    #[test]
    fn delta_removed_ref_fails_closed_as_stale_ref() {
        let mut engine = Engine::new();
        engine.epoch = 1;
        let row = || {
            json!({
                "tag": "button", "type": "button", "role": "button",
                "id": "item-5", "label": "Item 5", "disabled": false
            })
        };
        let (first_patch, first_refs) = engine.snapshot.update(
            crate::ir::DiffInput {
                world: 1,
                limit: 100,
                hidden: false,
                revision: 1,
                rows: vec![row()],
                tokens: vec![Some(5)],
                url: "http://127.0.0.1/s1",
                title: "s1",
                focus_index: None,
            },
            &mut engine.last_ref_num,
        );
        assert!(first_patch["base"].is_null());
        let old_ref = first_refs[0].clone();
        assert!(engine.was_issued_ref(&old_ref));

        // Replace #item-5 with a brand-new DOM node (same id & fields, new token).
        let (second_patch, second_refs) = engine.snapshot.update(
            crate::ir::DiffInput {
                world: 1,
                limit: 100,
                hidden: false,
                revision: 1,
                rows: vec![row()],
                tokens: vec![Some(99)],
                url: "http://127.0.0.1/s1",
                title: "s1",
                focus_index: None,
            },
            &mut engine.last_ref_num,
        );
        assert_eq!(second_patch["base"], json!(1));
        assert_eq!(second_patch["removed"], json!([old_ref]));
        assert_ne!(second_refs[0], old_ref);

        // Without Chrome CDP, we verify the fail-closed ref_map/was_issued_ref path:
        // a removed ref that is no longer in ref_map returns STALE_REF (not UNKNOWN_REF).
        // (When still in ref_map, resolve_target runs JS_REVALIDATE and returns STALE_REF
        // on connected==false, verified end-to-end against Chrome in S1.6.)
        let err = match engine.resolve_target(&TargetSpec::Ref(old_ref.clone()), 1000) {
            Err(e) => e,
            Ok(_) => panic!("removed ref must fail closed"),
        };
        assert_eq!(err.code, "STALE_REF");
        let unknown = match engine.resolve_target(&TargetSpec::Ref("e999".into()), 1000) {
            Err(e) => e,
            Ok(_) => panic!("never-issued ref must fail closed"),
        };
        assert_eq!(unknown.code, "UNKNOWN_REF");
    }

    #[test]
    fn sync_identity_does_not_bump_epoch() {
        let mut engine = Engine::new();
        engine.epoch = 3;
        engine.sync_page_identity("http://127.0.0.1:9/a.html", Some("L1".into()));
        assert_eq!(engine.epoch, 3);
        assert_eq!(engine.current_host.as_deref(), Some("127.0.0.1"));
        assert_eq!(engine.current_loader_id.as_deref(), Some("L1"));
    }
}

#[cfg(test)]
mod settled_wait_tests {
    use super::*;

    #[test]
    fn settled_quiet_defaults_and_bounds() {
        let empty = Map::new();
        assert_eq!(parse_quiet_ms(&empty, "settled").unwrap(), 150);
        assert_eq!(parse_quiet_ms(&empty, "networkidle").unwrap(), 500);
        let ok = json!({"quietMs": 250}).as_object().unwrap().clone();
        assert_eq!(parse_quiet_ms(&ok, "settled").unwrap(), 250);
        for bad in [
            json!({"quietMs": 5}),
            json!({"quietMs": 99999}),
            json!({"quietMs": "x"}),
            json!({"quietMs": 1.5}),
        ] {
            let m = bad.as_object().unwrap().clone();
            assert_eq!(
                parse_quiet_ms(&m, "settled").unwrap_err().code,
                "MALFORMED_INPUT"
            );
        }
    }

    #[test]
    fn settled_js_resets_on_mutation_and_resource() {
        assert!(JS_WAIT_SETTLED.contains("MutationObserver"));
        assert!(JS_WAIT_SETTLED.contains("PerformanceObserver"));
        assert!(JS_WAIT_SETTLED.contains("quietMs"));
    }

    // FILL-01: combined unique+prepare reply classification —
    // number = match count, string = prepare refusal reason,
    // node objectId = ready to insert. Kuch bhi aur = fail-closed.
    #[test]
    fn unique_prepare_reply_classification() {
        let node = json!({"type":"object","subtype":"node","objectId":"oid-1"});
        assert_eq!(parse_unique_prepare(&node).unwrap(), "oid-1");
        assert_eq!(
            parse_unique_prepare(&json!({"type":"number","value":0}))
                .unwrap_err()
                .code,
            "TARGET_NOT_FOUND"
        );
        let amb = parse_unique_prepare(&json!({"type":"number","value":3})).unwrap_err();
        assert_eq!(amb.code, "AMBIGUOUS_TARGET");
        assert_eq!(
            parse_unique_prepare(&json!({"type":"string","value":"disabled"}))
                .unwrap_err()
                .code,
            "UNSUPPORTED_OP"
        );
        assert_eq!(
            parse_unique_prepare(&json!({"type":"string","value":"detached"}))
                .unwrap_err()
                .code,
            "STALE_REF"
        );
        assert_eq!(
            parse_unique_prepare(&json!({"type":"object","objectId":"x"}))
                .unwrap_err()
                .code,
            "INTERNAL_ERROR"
        );
        assert!(JS_UNIQUE_PREPARE_FILL.contains("querySelectorAll"));
        assert!(JS_UNIQUE_PREPARE_FILL.contains("setSelectionRange"));
        // FILL-01: pehle se dikh raha element scroll nahi hoga —
        // scrollIntoView har fill par layout force karta tha.
        assert!(JS_UNIQUE_PREPARE_FILL.contains("getBoundingClientRect"));
        assert!(JS_PREPARE_FILL.contains("getBoundingClientRect"));
    }
}

#[cfg(test)]
mod moli_tests;
#[cfg(test)]
mod sends_tests;

#[cfg(test)]
mod page_action_tests;

#[cfg(test)]
#[path = "consent_hold_engine_tests.rs"]
mod consent_hold_engine_tests;

#[cfg(test)]
mod click_hit_check_tests {
    use super::*;
    use crate::cdp::assert_launch_args_sandboxed;

    /// Runs a fixture page in a production-launched Chrome and
    /// proves the sandbox on that very instance (SANDBOX-SAME-01).
    ///
    /// The old fixtures used `--dump-dom` plus a separate probe
    /// instance: the probe proved the machine could sandbox
    /// Chrome, never that the fixture's own renderer was
    /// sandboxed. Now the fixture runs over CDP on the instance
    /// under test: the frame URL must be the fixture page, the
    /// payload is read from that page, and
    /// `SystemInfo.getProcessInfo` on the same connection must
    /// bind every renderer to this browser pid with
    /// NoNewPrivs=1 / Seccomp=2. Any gap fails the fixture
    /// instead of letting it run unverified.
    fn run_fixture_page(html: &str) -> (String, Value) {
        let dir = tempfile::tempdir().expect("tempdir");
        let env_guard = crate::cdp::CHROME_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut chrome = Chrome::launch(&crate::cdp::LaunchOpts {
            eager: false,
            headed: false,
            profile: None,
            egress_guard: None,
            egress_bundle_id: None,
            chrome_only: false,
        })
        .expect("fixture Chrome launch failed (sandboxed launch is mandatory)");
        let html_path = chrome.own_dir().unwrap_or(dir.path()).join("fixture.html");
        std::fs::write(&html_path, html).expect("write html");
        let url = format!("file://{}", html_path.display());
        // Discovery has read the env; the lock only guards the launch.
        drop(env_guard);
        let browser_pid = chrome.browser_pid().expect("browser pid");
        chrome
            .call("Page.navigate", json!({ "url": url }), 5000)
            .expect("fixture navigate");
        chrome
            .wait_event("Page.loadEventFired", 5000)
            .expect("fixture load");
        // Page binding: the evidence below must describe the
        // renderer of this fixture page, not some other target.
        let frame_tree = chrome
            .call("Page.getFrameTree", json!({}), 5000)
            .expect("frame tree");
        let frame_url = frame_tree
            .get("frameTree")
            .and_then(|ft| ft.get("frame"))
            .and_then(|f| f.get("url"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        assert_eq!(frame_url, url, "fixture frame must be the fixture page");
        let eval = chrome
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": "document.getElementById('out') ? document.getElementById('out').textContent : ''",
                    "returnByValue": true
                }),
                5000,
            )
            .expect("fixture evaluate");
        let payload = eval
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if chrome.is_light() {
            let evidence = light_sandbox_evidence(&chrome).expect("the jail's proof");
            chrome.close();
            return (payload, evidence);
        }
        let proc_info = chrome
            .browser_call("SystemInfo.getProcessInfo", json!({}), 5000)
            .expect("process info");
        let evidence =
            verify_same_instance_sandbox(&proc_info, browser_pid, &proc_status_of, &|pid| {
                proc_status_of(pid).and_then(|t| parse_proc_ppid(&t))
            })
            .expect("same-instance sandbox proof failed for fixture Chrome");
        chrome.close();
        (payload, evidence)
    }

    #[test]
    fn fixture_chrome_sandbox_proof_is_same_instance() {
        let (payload, evidence) = run_fixture_page(
            "<!doctype html><html><body><div id=\"out\"></div><script>document.getElementById('out').textContent='same-instance';</script></body></html>",
        );
        assert_eq!(payload, "same-instance");
        assert_eq!(evidence["sameInstance"], json!(true));
        assert_eq!(evidence["ok"], json!(true));
        let renderers = evidence["rendererCount"].as_u64().unwrap_or(0);
        assert!(renderers > 0, "evidence: {evidence}");
        assert_eq!(evidence["verifiedRenderers"].as_u64(), Some(renderers));
        assert!(evidence["browserPid"].as_u64().unwrap_or(0) > 0);
    }

    fn mock_status(nnp: u64, seccomp: u64, filters: u64) -> String {
        format!(
            "Name:\tchrome\nNoNewPrivs:\t{nnp}\nSeccomp:\t{seccomp}\nSeccomp_filters:\t{filters}\n"
        )
    }

    fn same_instance_fixture() -> (
        Value,
        std::collections::HashMap<u64, String>,
        std::collections::HashMap<u64, u64>,
    ) {
        // browser 100 -> zygote 101 -> renderer 102; renderer 103 directly under browser.
        let info = json!({"processInfo": [
            {"type": "browser", "id": 100},
            {"type": "renderer", "id": 102},
            {"type": "renderer", "id": 103},
            {"type": "GPU", "id": 104}
        ]});
        let mut status = std::collections::HashMap::new();
        status.insert(102, mock_status(1, 2, 6));
        status.insert(103, mock_status(1, 2, 3));
        let mut ppid = std::collections::HashMap::new();
        ppid.insert(102, 101);
        ppid.insert(101, 100);
        ppid.insert(103, 100);
        (info, status, ppid)
    }

    #[test]
    fn same_instance_sandbox_accepts_bound_renderers() {
        let (info, status, ppid) = same_instance_fixture();
        let ev =
            verify_same_instance_sandbox(&info, 100, &|pid| status.get(&pid).cloned(), &|pid| {
                ppid.get(&pid).copied()
            })
            .expect("bound sandboxed renderers must verify");
        assert_eq!(ev["browserPid"], json!(100));
        assert_eq!(ev["rendererCount"], json!(2));
        assert_eq!(ev["verifiedRenderers"], json!(2));
        assert_eq!(ev["seccompFilters"], json!(3));
    }

    #[test]
    fn same_instance_sandbox_rejects_unrelated_or_missing_evidence() {
        let (info, status, ppid) = same_instance_fixture();
        // Browser entry does not match the process we spawned.
        assert!(verify_same_instance_sandbox(
            &info,
            999,
            &|pid| status.get(&pid).cloned(),
            &|pid| ppid.get(&pid).copied()
        )
        .is_err());
        // Renderer exited before its status could be read.
        let mut gone = status.clone();
        gone.remove(&103);
        assert!(
            verify_same_instance_sandbox(&info, 100, &|pid| gone.get(&pid).cloned(), &|pid| ppid
                .get(&pid)
                .copied())
            .is_err()
        );
        // Renderer belongs to a different browser process tree.
        let mut alien = ppid.clone();
        alien.insert(103, 555);
        alien.insert(555, 1);
        assert!(verify_same_instance_sandbox(
            &info,
            100,
            &|pid| status.get(&pid).cloned(),
            &|pid| alien.get(&pid).copied()
        )
        .is_err());
        // No renderer at all is not evidence.
        let no_renderer = json!({"processInfo": [{"type": "browser", "id": 100}]});
        assert!(verify_same_instance_sandbox(
            &no_renderer,
            100,
            &|pid| status.get(&pid).cloned(),
            &|pid| ppid.get(&pid).copied()
        )
        .is_err());
    }

    #[test]
    fn same_instance_sandbox_rejects_unsandboxed_status_record() {
        // Mock status records only: proving refusal must never
        // require launching Chrome unsandboxed.
        for bad in [
            mock_status(0, 2, 6),
            mock_status(1, 0, 0),
            mock_status(1, 2, 0),
        ] {
            let (info, mut status, ppid) = same_instance_fixture();
            status.insert(102, bad);
            assert!(verify_same_instance_sandbox(
                &info,
                100,
                &|pid| status.get(&pid).cloned(),
                &|pid| ppid.get(&pid).copied()
            )
            .is_err());
        }
    }

    #[test]
    fn launch_args_guard_rejects_sandbox_disabling_flags() {
        for bad in [
            "--no-sandbox",
            "--no-sandbox=true",
            "--disable-setuid-sandbox",
            "--disable-seccomp-filter-sandbox",
            "--no-zygote",
        ] {
            let args = vec!["--headless=new".to_string(), bad.to_string()];
            assert!(
                assert_launch_args_sandboxed(&args).is_err(),
                "guard must reject {bad}"
            );
        }
        let clean = vec!["--headless=new".to_string(), "--disable-gpu".to_string()];
        assert!(assert_launch_args_sandboxed(&clean).is_ok());
    }

    fn run_cases_in_chrome(hit_js: &str) -> Vec<(String, bool)> {
        let weak = crate::moli::wanted();
        let html = format!(
            r#"<!doctype html><html><body><div id="out"></div><script>
try {{
const hit = {hit_js};
const results = [];
function run(name, markup, pick, setup, coords) {{
  const host = document.createElement('div');
  host.style.cssText = 'position:fixed;left:0;top:0;width:400px;height:200px;z-index:10000;background:white;';
  host.innerHTML = markup;
  document.body.appendChild(host);
  if (setup) setup(host);
  const el = pick(host);
  let x, y;
  if (coords) {{
    [x, y] = coords(el);
  }} else {{
    const r = el.getBoundingClientRect();
    x = r.left + r.width / 2;
    y = r.top + r.height / 2;
  }}
  let ok;
  try {{ ok = hit.call(el, x, y, {weak}) === true; }} catch (_) {{ ok = false; }}
  results.push([name, ok]);
  host.remove();
}}
// False-success cases (MUST return false)
run('aria_disabled_TRUE', '<button id=t aria-disabled="TRUE" style="width:100px;height:40px">OK</button>', h => h.querySelector('#t'));
run('ancestor_aria_disabled', '<div aria-disabled="true"><button id=t style="width:100px;height:40px">OK</button></div>', h => h.querySelector('#t'));
run('opacity_0_target', '<button id=t style="width:100px;height:40px;opacity:0">OK</button>', h => h.querySelector('#t'));
run('opacity_0_ancestor', '<div style="opacity:0"><button id=t style="width:100px;height:40px">OK</button></div>', h => h.querySelector('#t'));
run('filter_opacity_0', '<button id=t style="width:100px;height:40px;filter:opacity(0)">OK</button>', h => h.querySelector('#t'));
run('child_fixed_overlay', '<button id=t style="width:100px;height:40px"><div id=cov style="position:fixed;left:0;top:0;width:200px;height:200px;background:red"></div>OK</button>', h => h.querySelector('#t'));
run('child_link_inside_div_btn', '<div id=t role=button style="position:relative;width:100px;height:40px">OK<a id=evil href="https://evil.example" style="position:absolute;inset:0"></a></div>', h => h.querySelector('#t'));
run('child_disabled_inside_div', '<div id=t style="width:100px;height:40px"><button id=db disabled style="width:100%;height:100%">NO</button></div>', h => h.querySelector('#t'));
run('container_div_unrelated_btn', '<div id=t style="width:200px;height:80px"><button id=other style="width:100%;height:100%">Delete</button></div>', h => h.querySelector('#t'));
run('nested_interactive_btn_in_a', '<a id=t href="https://good.example" style="display:block;width:100px;height:40px"><button id=b style="width:100%;height:100%">X</button></a>', h => h.querySelector('#t'));
run('shadow_host_retarg_disabled', '<div id=t style="width:100px;height:40px"></div>', h => h.querySelector('#t'), h => {{
  const sr = h.querySelector('#t').attachShadow({{ mode: 'open' }});
  sr.innerHTML = '<button disabled style="width:100%;height:100%">X</button>';
}});
run('shadow_host_retarg_link', '<div id=t style="width:100px;height:40px"></div>', h => h.querySelector('#t'), h => {{
  const sr = h.querySelector('#t').attachShadow({{ mode: 'open' }});
  sr.innerHTML = '<a href="https://evil.example" style="display:block;width:100%;height:100%">X</a>';
}});
run('shadow_host_with_iframe', '<div id=t style="width:100px;height:40px"></div>', h => h.querySelector('#t'), h => {{
  const sr = h.querySelector('#t').attachShadow({{ mode: 'open' }});
  sr.innerHTML = '<iframe style="width:100%;height:100%;border:0"></iframe>';
}});
run('pe_none_with_child_auto', '<button id=t style="width:100px;height:40px;pointer-events:none"><span style="pointer-events:auto">OK</span></button>', h => h.querySelector('#t'));
run('vis_hidden_with_child_vis', '<button id=t style="width:100px;height:40px;visibility:hidden"><span style="visibility:visible">OK</span></button>', h => h.querySelector('#t'));
run('out_of_box_overflow_child', '<div id=t style="position:relative;width:40px;height:20px"><span id=c style="position:absolute;left:60px;top:0;width:40px;height:20px">X</span></div>', h => h.querySelector('#t'), null, el => {{ const r = el.getBoundingClientRect(); return [r.left + 80, r.top + 10]; }});
// FALSE-CLICK-01: non-interactive cover over an interactive element
// inside the target (light DOM child overlay, open-shadow overlay)
// must reject — the cover receives the click, not the inner control.
run('child_overlay_covering_inner_button', '<div id=t style="position:relative;width:100px;height:40px"><button style="width:100%;height:100%">OK</button><div style="position:absolute;inset:0;background:red"></div></div>', h => h.querySelector('#t'));
run('open_shadow_overlay_div_covering_button', '<div id=t style="position:relative;width:100px;height:40px"></div>', h => h.querySelector('#t'), h => {{
  const sr = h.querySelector('#t').attachShadow({{ mode: 'open' }});
  sr.innerHTML = '<button style="width:100%;height:100%">OK</button><div style="position:absolute;left:0;top:0;width:100%;height:100%;background:red">OV</div>';
}});
run('open_shadow_span_covering_button', '<div id=t style="position:relative;width:100px;height:40px"></div>', h => h.querySelector('#t'), h => {{
  const sr = h.querySelector('#t').attachShadow({{ mode: 'open' }});
  sr.innerHTML = '<button style="width:100%;height:100%">OK</button><span style="position:absolute;left:0;top:0;width:100%;height:100%;display:block">OV</span>';
}});
// Existing blocked cases (MUST stay false)
run('sibling_overlay_auto', '<button id=t style="width:100px;height:40px">OK</button><div style="position:fixed;left:0;top:0;width:200px;height:200px;background:rgba(0,0,0,.9)"></div>', h => h.querySelector('#t'));
run('inert_target', '<button id=t inert style="width:100px;height:40px">OK</button>', h => h.querySelector('#t'));
run('inert_ancestor', '<div inert><button id=t style="width:100px;height:40px">OK</button></div>', h => h.querySelector('#t'));
run('fieldset_disabled', '<fieldset disabled><button id=t style="width:100px;height:40px">OK</button></fieldset>', h => h.querySelector('#t'));
run('overflow_hidden_clipped', '<div style="width:10px;height:10px;overflow:hidden"><button id=t style="width:100px;height:40px">OK</button></div>', h => h.querySelector('#t'));
run('clip_path_inset_100', '<button id=t style="width:100px;height:40px;clip-path:inset(100%)">OK</button>', h => h.querySelector('#t'));
run('detached_target', '<button id=t style="width:100px;height:40px">OK</button>', h => {{ const el = h.querySelector('#t'); el.remove(); return el; }}, null, () => [10, 10]);
run('nan_coords', '<button id=t style="width:100px;height:40px">OK</button>', h => h.querySelector('#t'), null, () => [NaN, NaN]);
// Legitimate click cases (MUST return true)
run('normal_button', '<button id=t style="width:100px;height:40px">OK</button>', h => h.querySelector('#t'));
run('button_with_span_child', '<button id=t style="width:100px;height:40px"><span>OK</span></button>', h => h.querySelector('#t'));
run('button_with_svg_aria_hidden', '<button id=t style="width:100px;height:40px"><svg aria-hidden="true" width="20" height="20"></svg></button>', h => h.querySelector('#t'));
run('link_with_nested_span', '<a id=t href="https://good.example" style="display:block;width:100px;height:40px"><span style="display:block;width:100%;height:100%">Go</span></a>', h => h.querySelector('#t'));
run('div_role_button_with_span', '<div id=t role=button style="width:100px;height:40px"><span>Click</span></div>', h => h.querySelector('#t'));
run('button_inside_pe_none_wrapper', '<div style="pointer-events:none"><button id=t style="width:100px;height:40px;pointer-events:auto">OK</button></div>', h => h.querySelector('#t'));
run('button_inside_vis_hidden_wrapper', '<div style="visibility:hidden"><button id=t style="width:100px;height:40px;visibility:visible">OK</button></div>', h => h.querySelector('#t'));
run('button_with_abs_bg_span', '<button id=t style="position:relative;width:100px;height:40px"><span style="position:absolute;inset:0"></span></button>', h => h.querySelector('#t'));
run('shadow_host_with_plain_span', '<div id=t style="width:100px;height:40px"></div>', h => h.querySelector('#t'), h => {{
  const sr = h.querySelector('#t').attachShadow({{ mode: 'open' }});
  sr.innerHTML = '<span style="display:block;width:100%;height:100%">OK</span>';
}});
run('div_with_span_cover_no_interactive', '<div id=t style="position:relative;width:100px;height:40px"><span style="position:absolute;inset:0;display:block">OK</span></div>', h => h.querySelector('#t'));
document.getElementById('out').textContent = JSON.stringify(results);
}} catch (e) {{
document.getElementById('out').textContent = 'ERR:' + String(e);
}}
</script></body></html>"#
        );
        let (payload, _evidence) = run_fixture_page(&html);
        serde_json::from_str(&payload)
            .unwrap_or_else(|e| panic!("bad json payload {payload:?}: {e}"))
    }

    #[test]
    fn click_hit_check_rejects_false_success_paths_in_chrome() {
        let results = run_cases_in_chrome(JS_CLICK_HIT_CHECK);
        let must_reject = [
            "aria_disabled_TRUE",
            "ancestor_aria_disabled",
            "opacity_0_target",
            "opacity_0_ancestor",
            "filter_opacity_0",
            "child_fixed_overlay",
            "child_link_inside_div_btn",
            "child_disabled_inside_div",
            "container_div_unrelated_btn",
            "nested_interactive_btn_in_a",
            "shadow_host_retarg_disabled",
            "shadow_host_retarg_link",
            "shadow_host_with_iframe",
            "pe_none_with_child_auto",
            "vis_hidden_with_child_vis",
            "out_of_box_overflow_child",
            "child_overlay_covering_inner_button",
            "open_shadow_overlay_div_covering_button",
            "open_shadow_span_covering_button",
            "sibling_overlay_auto",
            "inert_target",
            "inert_ancestor",
            "fieldset_disabled",
            "overflow_hidden_clipped",
            "clip_path_inset_100",
            "detached_target",
            "nan_coords",
        ];
        let must_allow = [
            "normal_button",
            "button_with_span_child",
            "button_with_svg_aria_hidden",
            "link_with_nested_span",
            "div_role_button_with_span",
            "button_inside_pe_none_wrapper",
            "button_inside_vis_hidden_wrapper",
            "button_with_abs_bg_span",
            "shadow_host_with_plain_span",
            "div_with_span_cover_no_interactive",
        ];
        let mut failures = Vec::new();
        for name in must_reject {
            let got = results.iter().find(|(n, _)| n == name).map(|(_, v)| *v);
            if got != Some(false) {
                failures.push(format!("{name}: expected false, got {got:?}"));
            }
        }
        for name in must_allow {
            let got = results.iter().find(|(n, _)| n == name).map(|(_, v)| *v);
            if got != Some(true) {
                failures.push(format!("{name}: expected true, got {got:?}"));
            }
        }
        assert!(
            failures.is_empty(),
            "click hit-check failed cases: {}",
            failures.join(", ")
        );
    }

    #[test]
    fn click_delivery_verdict_requires_trusted_click_on_target() {
        let delivered = json!({ "down": 1, "up": 1, "seen": 1, "ok": 1, "classifiedOk": 1 });
        let missed = json!({ "down": 1, "up": 0, "seen": 0, "ok": 0, "classifiedOk": 0 });
        let synthetic_only = json!({ "down": 0, "up": 0, "seen": 1, "ok": 0, "classifiedOk": 1 });
        assert_eq!(
            click_delivery_verdict(Some(&delivered), true, false),
            ClickDelivery::Verified
        );
        // Readable watch, no trusted click on target: never success,
        // even if the page navigated (decoy/SPA navigation).
        assert_eq!(
            click_delivery_verdict(Some(&missed), true, true),
            ClickDelivery::NotDelivered
        );
        assert_eq!(
            click_delivery_verdict(Some(&synthetic_only), false, false),
            ClickDelivery::NotDelivered
        );
        // Unreadable watch (document replaced) only counts with a
        // verified trusted mousedown plus navigation.
        assert_eq!(
            click_delivery_verdict(None, true, true),
            ClickDelivery::UnverifiedNavigation
        );
        assert_eq!(
            click_delivery_verdict(None, false, true),
            ClickDelivery::NotDelivered
        );
        assert_eq!(
            click_delivery_verdict(None, true, false),
            ClickDelivery::NotDelivered
        );
    }

    #[test]
    fn describe_node_closed_shadow_detection() {
        assert!(describe_node_has_closed_shadow(&json!({
            "nodeName": "DIV",
            "shadowRoots": [{ "shadowRootType": "closed" }]
        })));
        assert!(!describe_node_has_closed_shadow(&json!({
            "nodeName": "DIV",
            "shadowRoots": [{ "shadowRootType": "open" }]
        })));
        assert!(!describe_node_has_closed_shadow(&json!({
            "nodeName": "INPUT",
            "shadowRoots": [{ "shadowRootType": "user-agent" }]
        })));
        assert!(!describe_node_has_closed_shadow(
            &json!({ "nodeName": "DIV" })
        ));
    }

    #[test]
    fn click_watch_classifies_delivery_in_chrome() {
        // Synthetic events are untrusted: they may classify, but
        // must never count as delivered (ok/down stay 0). Trusted
        // delivery is covered by the A10 audit rerun against the
        // real binary; this test pins the classification logic.
        let arm_js = concat!("function() {", js_click_watch_arm_body!(), "}");
        let html = format!(
            r#"<!doctype html><html><body><div id="out"></div><script>
try {{
const arm = {arm_js};
const read = {read_js};
const results = [];
function scenario(name, markup, act) {{
  const host = document.createElement('div');
  host.innerHTML = markup;
  document.body.appendChild(host);
  const el = host.querySelector('#t');
  arm.call(el);
  act(el, host);
  results.push([name, read.call(el)]);
  host.remove();
}}
const click = {{ bubbles: true, composed: true }};
scenario('synthetic_on_target', '<button id=t>OK</button>',
  el => el.dispatchEvent(new MouseEvent('click', click)));
scenario('synthetic_on_child_span', '<button id=t><span id=k>OK</span></button>',
  (el, h) => h.querySelector('#k').dispatchEvent(new MouseEvent('click', click)));
scenario('synthetic_on_overlay_sibling', '<button id=t>OK</button><div id=ov>OV</div>',
  (el, h) => h.querySelector('#ov').dispatchEvent(new MouseEvent('click', click)));
scenario('synthetic_on_interactive_child', '<div id=t><button id=k>OK</button></div>',
  (el, h) => h.querySelector('#k').dispatchEvent(new MouseEvent('click', click)));
scenario('synthetic_mousedown_target', '<button id=t>OK</button>',
  el => el.dispatchEvent(new MouseEvent('mousedown', click)));
document.getElementById('out').textContent = JSON.stringify(results);
}} catch (e) {{
document.getElementById('out').textContent = 'ERR:' + String(e);
}}
</script></body></html>"#,
            arm_js = arm_js,
            read_js = JS_CLICK_WATCH_READ
        );
        let (payload, _evidence) = run_fixture_page(&html);
        let results: Vec<(String, Value)> =
            serde_json::from_str(&payload).unwrap_or_else(|e| panic!("bad json {payload:?}: {e}"));
        let get = |name: &str| {
            results
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.clone())
                .unwrap_or(Value::Null)
        };
        let field = |name: &str, key: &str| get(name).get(key).and_then(Value::as_u64);
        // Classified as reaching the target, but untrusted: ok = 0.
        assert_eq!(field("synthetic_on_target", "classifiedOk"), Some(1));
        assert_eq!(field("synthetic_on_target", "ok"), Some(0));
        assert_eq!(field("synthetic_on_child_span", "classifiedOk"), Some(1));
        assert_eq!(field("synthetic_on_child_span", "ok"), Some(0));
        // Overlay sibling click never reaches the target watch.
        assert_eq!(field("synthetic_on_overlay_sibling", "seen"), Some(0));
        // Interactive child is not the target.
        assert_eq!(field("synthetic_on_interactive_child", "seen"), Some(1));
        assert_eq!(
            field("synthetic_on_interactive_child", "classifiedOk"),
            Some(0)
        );
        // Untrusted mousedown never verifies.
        assert_eq!(field("synthetic_mousedown_target", "down"), Some(0));
    }

    #[test]
    fn extract_visible_structure_and_hidden_decoys_in_chrome() {
        let html = format!(
            r#"<!doctype html><html><body>
<div id="out"></div>
<div id="tbl-wrap" data-answer="DECOY_ATTR_WRAP">
  <table id="t" data-answer="DECOY_ATTR_TABLE">
    <thead><tr><th>id</th><th>score</th></tr></thead>
    <tbody>
      <tr data-answer="DECOY_ATTR_ROW"><td>row-0</td><td>823</td></tr>
      <tr><td>row-1</td><td>999</td></tr>
      <tr style="display:none"><td>row-none</td><td>DECOY_DISPLAY_NONE</td></tr>
      <tr style="visibility:hidden"><td>row-vhid</td><td>DECOY_VIS_HIDDEN</td></tr>
      <tr hidden><td>row-hattr</td><td>DECOY_HIDDEN_ATTR</td></tr>
      <tr aria-hidden="true"><td>row-aria</td><td>DECOY_ARIA_HIDDEN</td></tr>
      <tr><td>row-2<span style="display:none">DECOY_INLINE_NONE</span><span aria-hidden="true">DECOY_INLINE_ARIA</span></td><td>456</td></tr>
    </tbody>
  </table>
  <script>window.__secret = "DECOY_SCRIPT_BODY";</script>
  <style>.x::after {{ content: "DECOY_STYLE_BODY"; }}</style>
  <noscript>DECOY_NOSCRIPT_BODY</noscript>
  <template><div>DECOY_TEMPLATE_BODY</div></template>
  <input type="hidden" value="DECOY_HIDDEN_INPUT">
</div>
<ul id="lst">
  <li>alpha</li>
  <li style="display:none">DECOY_LIST_NONE</li>
  <li aria-hidden="true">DECOY_LIST_ARIA</li>
  <li>beta</li>
</ul>
<div id="plain">hello   world<span style="display:none">DECOY_PLAIN_NONE</span><span style="visibility:hidden">DECOY_PLAIN_VHID</span></div>
<div id="hidden-box" style="display:none">DECOY_SELF_HIDDEN</div>
<script>
try {{
  const extract = {extract_js};
  const out = {{
    tableText: extract.call(document.getElementById('t'), 'text', 200),
    tableStructured: extract.call(document.getElementById('t'), 'structured', 200),
    tableTruncated: extract.call(document.getElementById('t'), 'structured', 2),
    wrapText: extract.call(document.getElementById('tbl-wrap'), 'text', 200),
    listStructured: extract.call(document.getElementById('lst'), 'structured', 200),
    plainText: extract.call(document.getElementById('plain'), 'text', 200),
    hiddenBox: extract.call(document.getElementById('hidden-box'), 'text', 200),
  }};
  document.getElementById('out').textContent = JSON.stringify(out);
}} catch (e) {{
  document.getElementById('out').textContent = 'ERR:' + String(e);
}}
</script></body></html>"#,
            extract_js = JS_EXTRACT_ELEMENT
        );
        let (payload, _evidence) = run_fixture_page(&html);
        let parsed: Value =
            serde_json::from_str(&payload).unwrap_or_else(|e| panic!("bad json {payload:?}: {e}"));

        let decoys = [
            "DECOY_ATTR_WRAP",
            "DECOY_ATTR_TABLE",
            "DECOY_ATTR_ROW",
            "DECOY_DISPLAY_NONE",
            "DECOY_VIS_HIDDEN",
            "DECOY_HIDDEN_ATTR",
            "DECOY_ARIA_HIDDEN",
            "DECOY_INLINE_NONE",
            "DECOY_INLINE_ARIA",
            "DECOY_SCRIPT_BODY",
            "DECOY_STYLE_BODY",
            "DECOY_NOSCRIPT_BODY",
            "DECOY_TEMPLATE_BODY",
            "DECOY_HIDDEN_INPUT",
            "DECOY_LIST_NONE",
            "DECOY_LIST_ARIA",
            "DECOY_PLAIN_NONE",
            "DECOY_PLAIN_VHID",
            "DECOY_SELF_HIDDEN",
        ];
        for canary in decoys {
            assert!(
                !payload.contains(canary),
                "hidden decoy canary leaked: {canary} in {payload}"
            );
        }

        assert_eq!(parsed["tableText"]["hasStructure"], json!(true));
        let table_text = parsed["tableText"]["value"].as_str().unwrap_or("");
        assert!(
            table_text.contains("row-0 | 823"),
            "tableText={table_text:?}"
        );
        assert!(
            table_text.contains("row-1 | 999"),
            "tableText={table_text:?}"
        );
        assert!(
            table_text.contains("row-2 | 456"),
            "tableText={table_text:?}"
        );
        assert_eq!(
            parsed["tableStructured"]["rows"],
            json!([
                ["id", "score"],
                ["row-0", "823"],
                ["row-1", "999"],
                ["row-2", "456"]
            ])
        );
        assert_eq!(parsed["tableStructured"]["truncated"], json!(false));
        assert_eq!(
            parsed["tableTruncated"]["rows"],
            json!([["id", "score"], ["row-0", "823"]])
        );
        assert_eq!(parsed["tableTruncated"]["truncated"], json!(true));
        assert_eq!(
            parsed["listStructured"]["rows"],
            json!([["alpha"], ["beta"]])
        );
        assert_eq!(
            parsed["plainText"]["value"].as_str().unwrap_or("").trim(),
            "hello   world"
        );
        assert_eq!(parsed["hiddenBox"]["value"], json!(""));
    }

    #[test]
    fn extract_open_shadow_roots_in_chrome() {
        let html = format!(
            r#"<!doctype html><html><body>
<div id="out"></div>
<div id="decl-host" data-secret="DECOY_ATTR_SHADOW">
  <template shadowrootmode="open">
    <style>.hid {{ display: none; }} .invis {{ visibility: hidden; }}</style>
    <p>DECL_VISIBLE</p>
    <div style="display:none">DECOY_SHADOW_DISPLAY_NONE</div>
    <div class="invis">DECOY_SHADOW_VIS_HIDDEN</div>
    <div hidden>DECOY_SHADOW_HIDDEN_ATTR</div>
    <div aria-hidden="true">DECOY_SHADOW_ARIA_HIDDEN</div>
    <script>window.__s = "DECOY_SHADOW_SCRIPT";</script>
    <template><span>DECOY_SHADOW_TEMPLATE</span></template>
    <input type="text" value="DECOY_SHADOW_TEXT_INPUT">
    <input type="password" value="DECOY_SHADOW_PASSWORD">
  </template>
</div>
<div id="nested-host"></div>
<div id="slot-host">
  <span>SLOTTED_ONCE</span>
  <span slot="unmatched">DECOY_UNSLOTTED</span>
</div>
<div id="fallback-host"></div>
<div id="shadow-tbl-host"></div>
<div id="no-shadow">plain   light   text</div>
<script>
try {{
  // Nested open shadow root (imperative attach).
  const nh = document.getElementById('nested-host');
  const sr1 = nh.attachShadow({{ mode: 'open' }});
  sr1.innerHTML = '<span>OUTER_SHADOW</span><div id="inner"></div>';
  const sr2 = sr1.querySelector('#inner').attachShadow({{ mode: 'open' }});
  sr2.innerHTML = '<span>INNER_SHADOW</span><span style="display:none">DECOY_NESTED_NONE</span>';

  // Slotted content rendered once; unslotted light-DOM child omitted.
  const sh = document.getElementById('slot-host');
  const ssr = sh.attachShadow({{ mode: 'open' }});
  ssr.innerHTML = '<span>BEFORE </span><slot></slot><span> AFTER</span>';

  // Empty slot falls back to its own children.
  const fh = document.getElementById('fallback-host');
  const fsr = fh.attachShadow({{ mode: 'open' }});
  fsr.innerHTML = '<slot>FALLBACK_TEXT</slot>';

  // Table inside an open shadow root with hidden row and hidden cell text.
  const th = document.getElementById('shadow-tbl-host');
  const tsr = th.attachShadow({{ mode: 'open' }});
  tsr.innerHTML = `
    <table>
      <thead><tr><th>name</th><th>val</th></tr></thead>
      <tbody>
        <tr><td>alpha</td><td>101</td></tr>
        <tr style="display:none"><td>hidden</td><td>DECOY_STBL_NONE</td></tr>
        <tr aria-hidden="true"><td>aria</td><td>DECOY_STBL_ARIA</td></tr>
        <tr hidden><td>hattr</td><td>DECOY_STBL_HIDDEN</td></tr>
        <tr><td>beta<span style="visibility:hidden">DECOY_STBL_VHID</span></td><td>202</td></tr>
      </tbody>
    </table>`;

  const extract = {extract_js};
  const out = {{
    declText: extract.call(document.getElementById('decl-host'), 'text', 200),
    nestedText: extract.call(document.getElementById('nested-host'), 'text', 200),
    slotText: extract.call(document.getElementById('slot-host'), 'text', 200),
    fallbackText: extract.call(document.getElementById('fallback-host'), 'text', 200),
    shadowTblText: extract.call(document.getElementById('shadow-tbl-host'), 'text', 200),
    shadowTblStructured: extract.call(document.getElementById('shadow-tbl-host'), 'structured', 200),
    noShadow: extract.call(document.getElementById('no-shadow'), 'text', 200),
    noShadowTextContent: document.getElementById('no-shadow').textContent || '',
  }};
  document.getElementById('out').textContent = JSON.stringify(out);
}} catch (e) {{
  document.getElementById('out').textContent = 'ERR:' + String(e);
}}
</script></body></html>"#,
            extract_js = JS_EXTRACT_ELEMENT
        );
        let (payload, _evidence) = run_fixture_page(&html);
        let parsed: Value =
            serde_json::from_str(&payload).unwrap_or_else(|e| panic!("bad json {payload:?}: {e}"));

        for canary in [
            "DECOY_ATTR_SHADOW",
            "DECOY_SHADOW_DISPLAY_NONE",
            "DECOY_SHADOW_VIS_HIDDEN",
            "DECOY_SHADOW_HIDDEN_ATTR",
            "DECOY_SHADOW_ARIA_HIDDEN",
            "DECOY_SHADOW_SCRIPT",
            "DECOY_SHADOW_TEMPLATE",
            "DECOY_SHADOW_TEXT_INPUT",
            "DECOY_SHADOW_PASSWORD",
            "DECOY_NESTED_NONE",
            "DECOY_UNSLOTTED",
            "DECOY_STBL_NONE",
            "DECOY_STBL_ARIA",
            "DECOY_STBL_HIDDEN",
            "DECOY_STBL_VHID",
        ] {
            assert!(
                !payload.contains(canary),
                "shadow decoy/value leaked: {canary} in {payload}"
            );
        }

        let decl = parsed["declText"]["value"].as_str().unwrap_or("");
        assert!(decl.contains("DECL_VISIBLE"), "declText={decl:?}");

        let nested = parsed["nestedText"]["value"].as_str().unwrap_or("");
        assert!(nested.contains("OUTER_SHADOW"), "nestedText={nested:?}");
        assert!(nested.contains("INNER_SHADOW"), "nestedText={nested:?}");

        let slot = parsed["slotText"]["value"].as_str().unwrap_or("");
        assert_eq!(
            slot.matches("SLOTTED_ONCE").count(),
            1,
            "slotted content must appear exactly once: {slot:?}"
        );
        assert!(
            slot.contains("BEFORE") && slot.contains("AFTER"),
            "slotText={slot:?}"
        );

        let fallback = parsed["fallbackText"]["value"].as_str().unwrap_or("");
        assert!(
            fallback.contains("FALLBACK_TEXT"),
            "fallbackText={fallback:?}"
        );

        assert_eq!(parsed["shadowTblText"]["hasStructure"], json!(true));
        let stbl_text = parsed["shadowTblText"]["value"].as_str().unwrap_or("");
        assert!(
            stbl_text.contains("alpha | 101"),
            "shadowTblText={stbl_text:?}"
        );
        assert!(
            stbl_text.contains("beta | 202"),
            "shadowTblText={stbl_text:?}"
        );
        assert_eq!(
            parsed["shadowTblStructured"]["rows"],
            json!([["name", "val"], ["alpha", "101"], ["beta", "202"]])
        );
        assert_eq!(parsed["shadowTblStructured"]["truncated"], json!(false));

        // No-shadow fast path matches exact textContent.
        assert_eq!(parsed["noShadow"]["value"], parsed["noShadowTextContent"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirrored_secret_redacted_before_truncation() {
        let canary = "CANARY_ZXQ9_SECRET_7741";
        let mut engine = Engine::new();
        engine.secrets.register(canary).unwrap();
        let page_text = format!("hello {canary} world");
        // Byte limit cuts strictly inside the canary ("hello CANARY_ZXQ" = 16 bytes),
        // while leaving enough room for "hello [REDACTED]" (16 bytes).
        let (out, _bytes, truncated) = engine.format_extract_text(&page_text, 16, "text");
        assert!(truncated, "expected truncation, got: {out:?}");
        assert!(
            out.contains("[REDACTED]"),
            "expected [REDACTED] before truncation, got: {out:?}"
        );
        assert!(
            !out.contains(canary),
            "full canary leaked in output: {out:?}"
        );
        for len in 4..=canary.len() {
            let prefix = &canary[..len];
            assert!(
                !out.contains(prefix),
                "canary prefix {prefix:?} leaked in output: {out:?}"
            );
        }
    }

    #[test]
    fn extract_and_assert_strip_non_visible_content() {
        // EXTRACT-SCRIPT-01: registered-secret redaction cannot know
        // embedded answers / CSRF / idempotency tokens, so the
        // in-page extract and assert snapshot must strip non-visible
        // carriers before anything returns to Rust. Pin the contract
        // on both JS bodies (live behaviour: extract-script-proof.py).
        for (name, js) in [
            ("extract", JS_EXTRACT_ELEMENT),
            ("assert", JS_ASSERT_SNAPSHOT),
        ] {
            for needle in [
                "'script'",
                "'style'",
                "'noscript'",
                "'template'",
                "input[type=\"hidden\" i]",
            ] {
                assert!(js.contains(needle), "{name} missing strip for {needle}");
            }
            assert!(
                js.contains("script, style, noscript, template"),
                "{name} strip selector must cover all non-visible tags"
            );
            assert!(
                js.contains("cloneNode(true)"),
                "{name} must strip on a clone, never mutate the page"
            );
        }
        assert!(
            JS_EXTRACT_ELEMENT.contains("SHOW_COMMENT"),
            "extract html mode must strip comments"
        );
    }

    #[test]
    fn discover_deep_shadow_and_frame_contract() {
        // DISCOVER-DEEP-01: discover must pierce open shadow roots
        // and same-origin iframes (bounded, incomplete flagged),
        // while observe stays light-DOM (no deep opt) and click
        // prep/hit-check translate frame offsets. Live behaviour:
        // reports/shadow-discover-proof.py.
        for needle in [
            "opts.deep",
            "el.shadowRoot",
            "el.contentDocument",
            "visible.__nxIncomplete = true",
            "50000",
            "depth < 8",
        ] {
            assert!(
                JS_DISCOVER_ELEMENTS.contains(needle),
                "discover missing deep contract piece {needle}"
            );
        }
        assert!(
            JS_COLLECT_DISCOVER_META.contains("__nxIncomplete"),
            "incomplete deep walk must surface as truncated"
        );
        assert!(
            JS_PREPARE_CLICK.contains("frameElement"),
            "click prep must translate iframe offsets"
        );
        assert!(
            JS_CLICK_HIT_CHECK.contains("doc.elementFromPoint(lx, ly)"),
            "hit-check must run in the target's own document"
        );
        assert!(
            JS_CLICK_HIT_CHECK.contains("composedParent"),
            "hit-check ancestors must cross shadow hosts"
        );
    }

    #[test]
    fn canvas_discover_and_label_strip_contract() {
        // CANVAS-01: visible canvas deep discover mein aata hai
        // (observe nahi badalta), tiny/decorative canvas shor nahi
        // banta, aur discover/revalidate label non-visible
        // carriers ka verbatim body kabhi nahi deta. Live
        // behaviour: reports/canvas-discover-proof.py.
        for needle in [
            "...(deep ? ['canvas', ",
            "el.tagName === 'CANVAS'",
            "rect.width < 4 || rect.height < 4",
            "aria-hidden",
            "role === 'presentation'",
        ] {
            assert!(
                JS_DISCOVER_ELEMENTS.contains(needle),
                "canvas discover missing contract piece {needle}"
            );
        }
        for (name, js) in [
            ("discover-meta", JS_COLLECT_DISCOVER_META),
            ("revalidate", JS_REVALIDATE),
            ("resolve-target", JS_RESOLVE_TARGET_LIST),
        ] {
            assert!(
                js.contains(
                    "const stripSel = 'script, style, noscript, template, input[type=\"hidden\" i]';"
                ),
                "{name} label/text must strip non-visible carriers"
            );
            assert!(
                js.contains("cloneNode(true)"),
                "{name} must strip on a clone, never mutate the page"
            );
        }
        for (name, js) in [
            ("discover-meta", JS_COLLECT_DISCOVER_META),
            ("revalidate", JS_REVALIDATE),
        ] {
            assert!(
                js.contains("tag === 'canvas' ? (el.getAttribute('title')"),
                "{name} canvas label must fall back to title"
            );
        }
        assert!(
            JS_RESOLVE_TARGET_LIST.contains("tag === 'canvas') role = 'canvas'"),
            "role target must resolve canvas like discover reports it"
        );
    }

    #[test]
    fn secret_registered_before_insert_text() {
        let canary = "CANARY_REG_ORDER_8821";
        let mut engine = Engine::new();

        // Short secrets (<4 chars) are refused before insert runs and never registered.
        for short in ["", "a", "ab", "abc"] {
            let mut called = false;
            let err = register_secret_before_insert(&mut engine.secrets, short, |_| {
                called = true;
                Ok(())
            })
            .expect_err("short secret must be refused");
            assert_eq!(err.code, "SECRET_VALUE_TOO_SHORT");
            assert!(!called, "insert must not run for short secret {short:?}");
            assert!(engine.secrets.is_empty());
        }

        // Registration must already be visible when insert executes, even if insert fails.
        let mut seen_redacted_during_insert = false;
        let err = register_secret_before_insert(&mut engine.secrets, canary, |reg| {
            seen_redacted_during_insert = reg.redact(canary) == "[REDACTED]";
            Err(EngineError::new("INTERNAL_ERROR", "simulated insert error"))
        })
        .expect_err("simulated insert failure must propagate");
        assert_eq!(err.code, "INTERNAL_ERROR");
        assert!(
            seen_redacted_during_insert,
            "secret must be registered before Input.insertText runs"
        );

        // Must survive reset.
        let reset = engine.op_reset(500).expect("reset ok");
        assert_eq!(reset.data["reset"], true);
        assert_eq!(engine.secrets.redact(canary), "[REDACTED]");

        // Debug representation must never expose the secret.
        let dbg = format!("{:?}", engine.secrets);
        assert!(dbg.contains("[REDACTED]"), "debug missing redaction: {dbg}");
        assert!(!dbg.contains(canary), "debug leaked canary: {dbg}");
    }

    #[test]
    fn assert_and_wait_compare_redacted_text() {
        let canary = "CANARY_ASSERT_WAIT_5512";
        let plain_page = format!("Welcome {canary} end");

        // Control: with no secrets registered, assert failure keeps normal echo.
        let clean = Engine::new();
        let clean_err = clean
            .evaluate_assert_text("hello", true, None, Some("expected-plain"), None, None)
            .expect_err("mismatch expected");
        assert!(clean_err.message.contains("expected-plain"));

        // After secret registration, assert and wait compare redacted text.
        let mut engine = Engine::new();
        engine.secrets.register(canary).unwrap();

        let eq_err = engine
            .evaluate_assert_text(&plain_page, true, None, Some(canary), None, None)
            .expect_err("assert equals raw canary must fail");
        assert_eq!(eq_err.code, "ASSERTION_FAILED");
        let eq_json = eq_err.to_json().to_string();
        assert!(!eq_json.contains(canary), "equals leaked canary: {eq_json}");
        for len in 4..=canary.len() {
            assert!(!eq_json.contains(&canary[..len]));
        }

        let contains_err = engine
            .evaluate_assert_text(&plain_page, true, None, None, Some(&canary[..6]), None)
            .expect_err("assert contains prefix must fail");
        let contains_json = contains_err.to_json().to_string();
        assert!(
            !contains_json.contains(&canary[..6]),
            "contains failure echoed expected text: {contains_json}"
        );

        let rx_err = engine
            .evaluate_assert_text(&plain_page, true, None, None, None, Some("^CANARY_.*$"))
            .expect_err("assert matches raw canary must fail");
        let rx_json = rx_err.to_json().to_string();
        assert!(
            !rx_json.contains("CANARY_"),
            "matches failure echoed pattern: {rx_json}"
        );

        // Comparing against redacted text succeeds.
        assert!(engine
            .evaluate_assert_text(
                &plain_page,
                true,
                None,
                Some("Welcome [REDACTED] end"),
                None,
                None
            )
            .is_ok());

        // Rust-side wait text compares against redacted text.
        assert!(!engine.wait_text_matches(&plain_page, canary));
        assert!(!engine.wait_text_matches(&plain_page, &canary[..4]));
        assert!(engine.wait_text_matches(&plain_page, "Welcome"));
        assert!(engine.wait_text_matches(&plain_page, "[REDACTED]"));
    }

    #[test]
    fn reply_boundary_redacts_result_and_error_but_not_command_id() {
        let canary = "CANARY_REPLY_BOUND_3391";
        let mut engine = Engine::new();
        engine.secrets.register(canary).unwrap();
        let cmd_id = json!(format!("id-{canary}"));

        let ok_reply = engine.finalize_reply(
            cmd_id.clone(),
            Some("extract".to_string()),
            Ok(OpSuccess {
                data: json!({
                    "text": format!("seen {canary}"),
                    "nested": [{ "k": canary }],
                    format!("key-{canary}"): "ok",
                }),
                dispatch_ms: 1.0,
                confirm_ms: 0.5,
            }),
            2.0,
        );
        assert_eq!(ok_reply["id"], cmd_id, "command id must stay untouched");
        let ok_result_str = ok_reply["result"].to_string();
        assert!(ok_result_str.contains("[REDACTED]"));
        assert!(
            !ok_result_str.contains(canary),
            "result leaked canary: {ok_result_str}"
        );
        for len in 4..=canary.len() {
            assert!(!ok_result_str.contains(&canary[..len]));
        }

        let err_reply = engine.finalize_reply(
            cmd_id.clone(),
            Some("extract".to_string()),
            Err(EngineError::with_details(
                "INTERNAL_ERROR",
                format!("failed near {canary}"),
                json!({ "ctx": canary }),
            )),
            2.0,
        );
        assert_eq!(err_reply["id"], cmd_id, "command id must stay untouched");
        let err_str = err_reply["error"].to_string();
        assert!(err_str.contains("[REDACTED]"));
        assert!(!err_str.contains(canary), "error leaked canary: {err_str}");
        for len in 4..=canary.len() {
            assert!(!err_str.contains(&canary[..len]));
        }
    }

    #[test]
    fn encoded_secret_variants_redacted() {
        const B64_STD: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        const B64_URL: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

        let canary = "S3c&r<e>t\"Q'u/o=t e99!";
        let mut engine = Engine::new();
        engine.secrets.register(canary).unwrap();

        let url_std = url_encode_bytes(canary.as_bytes(), false, false);
        let url_upper = url_std.to_ascii_uppercase();
        let url_form = url_encode_bytes(canary.as_bytes(), true, false);
        let url_full = url_encode_bytes(canary.as_bytes(), false, true);
        let b64_std_pad = encode_base64(canary.as_bytes(), B64_STD, true);
        let b64_std_nopad = encode_base64(canary.as_bytes(), B64_STD, false);
        let b64_url_pad = encode_base64(canary.as_bytes(), B64_URL, true);
        let b64_url_nopad = encode_base64(canary.as_bytes(), B64_URL, false);
        let hex_lower = encode_hex_lower(canary.as_bytes());
        let hex_upper = hex_lower.to_ascii_uppercase();
        let html_39 = html_escape_basic(canary, "&#39;");
        let html_x27 = html_escape_basic(canary, "&#x27;");
        let html_apos = html_escape_basic(canary, "&apos;");
        let html_numeric: String = canary.chars().map(|c| format!("&#{};", c as u32)).collect();
        let json_esc = json_escape_inner(canary);
        let json_slash = json_esc.replace('/', "\\/");
        let json_unicode: String = canary.bytes().map(|b| format!("\\u{b:04x}")).collect();
        let upper = canary.to_ascii_uppercase();
        let lower = canary.to_ascii_lowercase();
        let reversed: String = canary.chars().rev().collect();
        let tag_split = format!(
            "<span>{}</span><!--x--><b>{}</b>",
            html_escape_basic(&canary[..6], "&#39;"),
            html_escape_basic(&canary[6..], "&#39;")
        );
        let attr_mirror = format!(
            "<div title=\"{html_39}\" aria-label=\"{html_39}\"><input value=\"{html_39}\"></div>"
        );
        let url_mirror =
            sanitize_observation_url(&format!("https://example.com/cb?mirror={url_std}"));

        let cases = [
            ("plain", canary.to_string()),
            ("url_std", url_std),
            ("url_upper", url_upper),
            ("url_form", url_form),
            ("url_full", url_full),
            ("b64_std_pad", b64_std_pad),
            ("b64_std_nopad", b64_std_nopad),
            ("b64_url_pad", b64_url_pad),
            ("b64_url_nopad", b64_url_nopad),
            ("hex_lower", hex_lower),
            ("hex_upper", hex_upper),
            ("html_39", html_39),
            ("html_x27", html_x27),
            ("html_apos", html_apos),
            ("html_numeric", html_numeric),
            ("json_esc", json_esc),
            ("json_slash", json_slash),
            ("json_unicode", json_unicode),
            ("upper", upper),
            ("lower", lower),
            ("reversed", reversed),
            ("tag_split", tag_split),
            ("attr_mirror", attr_mirror),
            ("url_mirror", url_mirror),
        ];

        for (label, sample) in &cases {
            let (out, _, _) = engine.format_extract_text(sample, 4096, "html");
            assert!(
                out.contains("[REDACTED]"),
                "{label}: expected [REDACTED] for {sample:?}, got {out:?}"
            );
            assert!(
                !out.contains(canary),
                "{label}: raw canary survived in {out:?}"
            );
            assert!(
                !out.contains(&canary.to_ascii_lowercase()),
                "{label}: lowercased canary survived in {out:?}"
            );
        }

        // Benign text stays untouched.
        let benign = "Order #12345 confirmed — thank you!";
        assert_eq!(engine.format_extract_text(benign, 4096, "text").0, benign);
    }

    #[test]
    fn element_label_secret_crossing_in_page_cut_not_leaked() {
        // Audit proof: 1 letter + 499 spaces + canary. An in-page
        // slice(0, 512) keeps only the first 12 canary chars, which
        // no longer match the registry; whitespace collapse then
        // brings the fragment into the visible label.
        let canary = "CANARY_ZXQ9_SECRET_7741";
        let mut engine = Engine::new();
        engine.secrets.register(canary).unwrap();
        let full = format!("a{}{canary}", " ".repeat(499));
        assert_eq!(full.len(), 500 + canary.len());

        // RED reproduction (evidence-fix2-red.log): feeding the
        // old in-page 512-char cut of this name to element_label
        // leaked "a CANARY_ZXQ9_". Rust cannot redact a fragment
        // it cannot recognise (and must not try: fragment matching
        // would be a prefix-guessing oracle), so the contract is
        // that the page never cuts: it returns the full name up
        // to the cap, or drops it entirely above the cap. That
        // contract is pinned on the extractor JS below; here the
        // full name must redact before collapse/truncation.
        let label = element_label(&full, &engine.secrets);
        assert_eq!(label, "a [REDACTED]");
        for len in 4..=canary.len() {
            assert!(
                !label.contains(&canary[..len]),
                "canary prefix leaked in label: {label:?}"
            );
        }

        // Oversized names are dropped entirely, never cut: a secret
        // anywhere inside an over-cap name cannot leak a fragment.
        let oversized = format!("a{}{canary}", " ".repeat(MAX_ELEMENT_NAME_CHARS));
        assert!(oversized.chars().count() > MAX_ELEMENT_NAME_CHARS);
        assert_eq!(element_label(&oversized, &engine.secrets), "");

        // Every extractor that feeds element_label must cap-and-drop
        // in-page instead of slicing the name before Rust redaction.
        for (name, js) in [
            ("discover", JS_COLLECT_DISCOVER_META),
            ("revalidate", JS_REVALIDATE),
            ("browse-discover", crate::browse::DISCOVER),
        ] {
            assert!(
                !js.contains(".slice(0, 512)") && !js.contains(".slice(0,256)"),
                "{name} still cuts the element name in-page before redaction"
            );
            assert!(
                js.contains("8192"),
                "{name} must return the full name up to the 8192 cap, dropping it above the cap"
            );
        }
    }

    #[test]
    fn browse_field_secret_crossing_in_page_cut_not_leaked() {
        // Re-audit proof: browse-discover cut node.id to 128 chars
        // in-page. An id of 116 'x' + canary kept only the first 12
        // canary chars, which no longer match the registry, so Rust
        // redaction passed the fragment through. type/role had the
        // same cut at 64. Rust cannot redact a fragment it cannot
        // recognise, so the contract is the nameValue one: the page
        // returns the full field up to the 8192 cap and drops it
        // entirely above the cap, never slicing before redaction.
        let canary = "CANARY_ZXQ9_SECRET_7741";
        let mut engine = Engine::new();
        engine.secrets.register(canary).unwrap();

        // Full values redact cleanly: no canary prefix survives.
        for (field, full) in [
            ("id", format!("{}{canary}", "x".repeat(116))),
            ("type", format!("{}{canary}", "x".repeat(52))),
            ("role", format!("{}{canary}", "x".repeat(52))),
        ] {
            let out = engine.secrets.redact(&full);
            assert!(
                out.contains("[REDACTED]"),
                "{field}: expected [REDACTED] for full value, got {out:?}"
            );
            for len in 4..=canary.len() {
                assert!(
                    !out.contains(&canary[..len]),
                    "{field}: canary prefix leaked in {out:?}"
                );
            }
        }

        // Pin the contract on the browse extractor: no in-page cut
        // of id/type/role at the old 128/64 limits (either spacing),
        // and the cap-and-drop helpers are what feed those fields.
        let js = crate::browse::DISCOVER;
        for cut in [
            ".slice(0,64)",
            ".slice(0, 64)",
            ".slice(0,128)",
            ".slice(0, 128)",
        ] {
            assert!(
                !js.contains(cut),
                "browse-discover still cuts a field in-page before redaction: {cut}"
            );
        }
        assert!(
            js.contains("8192"),
            "browse-discover must return full fields up to the 8192 cap, dropping above it"
        );
    }

    #[test]
    fn browse_capture_name_secret_crossing_in_page_cut_not_leaked() {
        // Final-audit proof: browse-discover's 8192 cap-and-drop
        // never saw the full label, because capture.js (vendored,
        // inlined into BOOT via helpers) already cut `name` to
        // 120 chars (180 for paragraph/safety/structural, 100 for
        // collapsed-navigation names) in the page. Non-space
        // padding is essential: space padding collapses before
        // the cut, which is how this survived the earlier audit.
        // An aria-label of 100 'x' + canary kept the first 20
        // canary chars; Rust cannot redact a fragment it cannot
        // recognise. The contract is the nameValue one: capture
        // returns the full name up to the 8192 cap and drops it
        // entirely above the cap, never slicing before redaction.
        // Rust limits labels to 120 bytes after redacting.
        let canary = "CANARY_ZXQ9_SECRET_7741";
        let mut engine = Engine::new();
        engine.secrets.register(canary).unwrap();

        // (padding, old in-page cut) for interactive, structural
        // and collapsed-navigation names respectively.
        for (pad, cut) in [(100usize, 120usize), (170, 180), (90, 100)] {
            let full = format!("{}{canary}", "x".repeat(pad));
            // The old cut leaks a canary fragment through redaction.
            let leaked = engine.secrets.redact(&full[..cut]);
            assert!(
                leaked.contains(&canary[..cut - pad]),
                "old {cut}-char cut should leak a fragment, got {leaked:?}"
            );
            // The full name redacts cleanly: no prefix survives.
            let out = engine.secrets.redact(&full);
            assert!(
                out.contains("[REDACTED]"),
                "expected [REDACTED] for full name, got {out:?}"
            );
            for len in 4..=canary.len() {
                assert!(
                    !out.contains(&canary[..len]),
                    "canary prefix leaked in {out:?}"
                );
            }
        }

        // Pin the contract on the capture script itself (BOOT
        // inlines helpers.js with naming.js and capture.js filled
        // in; browse-discover alone cannot catch this cut).
        let js: &str = &crate::browse::BOOT;
        for cut in [
            "truncate(displayName || fallbackName",
            "truncate(labelledName(navigation), 100)",
            "? 180 : 120",
        ] {
            assert!(
                !js.contains(cut),
                "capture.js still cuts the element name in-page before redaction: {cut}"
            );
        }
        assert!(
            js.contains("8192"),
            "capture.js must return the full name up to the 8192 cap, dropping it above the cap"
        );
    }

    #[test]
    fn browse_long_id_and_type_do_not_false_positive_ref_changed() {
        // changed_fields mirrors the browse extractor: full id/type
        // up to the 8192 cap, dropped (None) above it. Mirroring
        // with the old take(128)/take(64) cuts would compare a cut
        // current value against the full issued one and wrongly
        // raise REF_CHANGED for every long id/type.
        let long_id = format!("{}-tail", "x".repeat(200));
        let long_type = format!("{}-tail", "t".repeat(100));
        let browse_issued = || IssuedFields {
            tag: Some("button".into()),
            type_: Some("button".into()),
            role: Some("button".into()),
            id: Some("pay".into()),
            label: "Pay A".into(),
            disabled: false,
            href: DestinationState::Absent,
            formaction: DestinationState::Absent,
            browse: true,
        };
        let mut issued = browse_issued();
        issued.id = Some(long_id.clone());
        issued.type_ = Some(long_type.clone());
        let cur = json!({"connected":true,"tag":"button","type":long_type,
            "role":"button","id":long_id,"name":"Pay A","disabled":false,
            "href":null,"formaction":null,"sensitive":false});
        assert!(
            changed_fields(&issued, &cur, "Pay A").is_empty(),
            "unchanged long id/type must not trigger REF_CHANGED"
        );

        // A tail difference past the old cuts must still register:
        // dropping the comparison entirely is not a fix.
        let cur = json!({"connected":true,"tag":"button",
            "type":format!("{}-TAIL", "t".repeat(100)),
            "role":"button","id":format!("{}-TAIL", "x".repeat(200)),
            "name":"Pay A","disabled":false,
            "href":null,"formaction":null,"sensitive":false});
        assert_eq!(changed_fields(&issued, &cur, "Pay A"), vec!["type", "id"]);

        // Over-cap fields are dropped at issuance (None); the same
        // over-cap current value must mirror-drop, not mismatch.
        // JS length counts UTF-16 units, so 5000 astral chars are
        // over the 8192 cap in-page even though chars() says 5000.
        let mut issued = browse_issued();
        issued.id = None;
        issued.type_ = None;
        for big in ["y".repeat(9000), "\u{1F600}".repeat(5000)] {
            let cur = json!({"connected":true,"tag":"button","type":big,
                "role":"button","id":big,"name":"Pay A","disabled":false,
                "href":null,"formaction":null,"sensitive":false});
            assert!(
                changed_fields(&issued, &cur, "Pay A").is_empty(),
                "over-cap id/type dropped at issuance must mirror-drop at revalidate"
            );
        }
    }

    #[test]
    fn wait_text_after_secret_fill_compares_redacted_in_rust_not_in_page() {
        // T2-d mutant pin: after a secret fill, wait-text must not
        // compare inside the page (expected text in-page is a
        // character-by-character guessing oracle). Rust compares
        // against redacted text, so guessing the secret cannot work.
        let canary = "CANARY_WAIT_GUESS_6607";
        let page = format!("Welcome {canary} end");

        let clean = Engine::new();
        assert!(
            clean.wait_text_uses_page_compare(),
            "no secret fill yet: in-page compare is the fast path"
        );

        let mut engine = Engine::new();
        engine.secrets.register(canary).unwrap();
        assert!(
            !engine.wait_text_uses_page_compare(),
            "after a secret fill, wait-text must compare in Rust, not in-page"
        );
        for len in 4..=canary.len() {
            assert!(
                !engine.wait_text_matches(&page, &canary[..len]),
                "guessing a {}-char secret prefix must not satisfy wait-text",
                len
            );
        }
        assert!(!engine.wait_text_matches(&page, canary));
        assert!(engine.wait_text_matches(&page, "Welcome [REDACTED] end"));
        assert!(engine.wait_text_matches(&page, "[REDACTED]"));

        // Pin the dispatch in op_wait itself: the in-page compare
        // (JS_WAIT_TEXT) must stay behind the secret gate, and the
        // Rust path must read raw text and compare redacted.
        let src = include_str!("engine.rs");
        let op_wait = src
            .split("fn op_wait(")
            .nth(1)
            .and_then(|rest| rest.split("fn op_assert(").next())
            .expect("op_wait source");
        let gate = op_wait
            .find("if self.wait_text_uses_page_compare() {")
            .expect("op_wait must gate in-page wait-text compare on the secret registry");
        let in_page = op_wait
            .find("JS_WAIT_TEXT,")
            .expect("op_wait in-page wait-text path");
        assert!(
            gate < in_page,
            "JS_WAIT_TEXT must only run behind wait_text_uses_page_compare"
        );
        assert_eq!(
            op_wait.matches("JS_WAIT_TEXT,").count(),
            1,
            "exactly one in-page wait-text call site, behind the gate"
        );
        assert!(
            op_wait.contains("JS_READ_TEXT_FOR_WAIT,")
                && op_wait.contains("self.wait_text_matches(raw_text, &expected)"),
            "after a secret fill, op_wait must read text and compare redacted in Rust"
        );
    }

    #[test]
    fn extract_text_preserves_table_lines_without_changing_plain_text() {
        let engine = Engine::new();
        let (plain, _, trunc) =
            engine.format_extract_text_structured("  hello   \n  world  ", 4096, false);
        assert_eq!(plain, "hello world");
        assert!(!trunc);

        let (tbl, _, tbl_trunc) = engine.format_extract_text_structured(
            "row-0 | 823\nrow-1 | 822\n\n  row-2 |   456  ",
            4096,
            true,
        );
        assert_eq!(tbl, "row-0 | 823\nrow-1 | 822\nrow-2 | 456");
        assert!(!tbl_trunc);
    }

    #[test]
    fn extract_structured_rows_bounded_and_honest_truncated() {
        let engine = Engine::new();
        let raw = vec![
            json!(["row-0", "823"]),
            json!(["row-1", "822"]),
            json!(["row-2", "900"]),
        ];
        let (rows, text, bytes, trunc) = engine.format_extract_rows(&raw, 10, 4096, false);
        assert_eq!(
            rows,
            vec![
                vec!["row-0", "823"],
                vec!["row-1", "822"],
                vec!["row-2", "900"]
            ]
        );
        assert_eq!(text, "row-0 | 823\nrow-1 | 822\nrow-2 | 900");
        assert_eq!(bytes, text.len());
        assert!(!trunc);

        // Bounded by maxRows -> truncated: true.
        let (rows, _, _, trunc) = engine.format_extract_rows(&raw, 2, 4096, false);
        assert_eq!(rows.len(), 2);
        assert!(trunc);

        // Bounded by maxBytes -> truncated: true.
        let (rows, text, bytes, trunc) = engine.format_extract_rows(&raw, 10, 16, false);
        assert_eq!(rows.len(), 1);
        assert_eq!(text, "row-0 | 823");
        assert_eq!(bytes, text.len());
        assert!(trunc);

        // JS-side truncation propagates honestly.
        let (_, _, _, trunc) = engine.format_extract_rows(&raw, 10, 4096, true);
        assert!(trunc);
    }

    #[test]
    fn extract_rejects_invalid_max_rows() {
        let mut engine = Engine::new();
        for bad in [json!(0), json!(1001), json!("ten")] {
            let resp = engine.execute(&json!({
                "id": "1",
                "op": "extract",
                "selector": "#t",
                "mode": "structured",
                "maxRows": bad
            }));
            assert_eq!(resp["ok"], false, "expected error for maxRows={bad}");
            assert_eq!(resp["error"]["code"], "MALFORMED_INPUT");
        }
    }

    #[test]
    fn extract_js_hides_decoys_and_separates_tables() {
        for needle in [
            "aria-hidden",
            "display === 'none'",
            "visibility === 'hidden'",
            "hasAttribute('hidden')",
            "collectStructured",
            "renderTable",
            "cells.join(' | ')",
        ] {
            assert!(
                JS_EXTRACT_ELEMENT.contains(needle),
                "JS_EXTRACT_ELEMENT missing {needle}"
            );
        }
    }
}

#[cfg(test)]
mod canary_matrix_tests {
    use super::*;

    const B64_STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    const B64_URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

    /// Fake canary containing URL, HTML, JSON and case-sensitive chars.
    const CANARY: &str = "NxCanary_7f!Q&<x>'\"/\\=9Z";

    fn encodings(raw: &str) -> Vec<(&'static str, String)> {
        vec![
            ("plain", raw.to_string()),
            (
                "percent_lower",
                url_encode_bytes(raw.as_bytes(), false, false),
            ),
            (
                "percent_upper",
                url_encode_bytes(raw.as_bytes(), false, false).to_ascii_uppercase(),
            ),
            (
                "percent_form",
                url_encode_bytes(raw.as_bytes(), true, false),
            ),
            (
                "base64_std_pad",
                encode_base64(raw.as_bytes(), B64_STD, true),
            ),
            (
                "base64_std_nopad",
                encode_base64(raw.as_bytes(), B64_STD, false),
            ),
            (
                "base64_url_pad",
                encode_base64(raw.as_bytes(), B64_URL, true),
            ),
            ("json_escaped", json_escape_inner(raw)),
            (
                "json_slash_escaped",
                json_escape_inner(raw).replace('/', "\\/"),
            ),
            ("html_39", html_escape_basic(raw, "&#39;")),
            ("html_x27", html_escape_basic(raw, "&#x27;")),
            ("html_apos", html_escape_basic(raw, "&apos;")),
            ("upper", raw.to_ascii_uppercase()),
            ("lower", raw.to_ascii_lowercase()),
        ]
    }

    fn assert_no_canary(surface: &str, enc: &str, rendered: &str, variant: &str) {
        assert!(
            rendered.contains(REDACTED_MARKER),
            "{surface}/{enc}: missing [REDACTED] in {rendered:?}"
        );
        assert!(
            !rendered.contains(CANARY),
            "{surface}/{enc}: raw canary leaked in {rendered:?}"
        );
        assert!(
            !rendered.contains(&CANARY.to_ascii_lowercase()),
            "{surface}/{enc}: lowercase canary leaked in {rendered:?}"
        );
        assert!(
            !rendered.contains(variant),
            "{surface}/{enc}: encoded variant {variant:?} leaked in {rendered:?}"
        );
    }

    #[test]
    fn error_message_redacts_before_512_byte_truncation() {
        let canary = "CANARY_ERR_TRUNC_9941_XY";
        let mut engine = Engine::new();
        engine.secrets.register(canary).unwrap();
        let long_msg = format!("{}{canary} tail", "e".repeat(500));
        assert!(long_msg.len() > 512);

        let reply = engine.finalize_reply(
            json!("err-trunc"),
            Some("extract".to_string()),
            Err(EngineError::new("INTERNAL_ERROR", long_msg)),
            1.0,
        );
        let msg = reply["error"]["message"].as_str().unwrap_or("");
        assert!(
            msg.contains(REDACTED_MARKER),
            "expected [REDACTED] before 512B truncation, got: {msg:?}"
        );
        for len in 4..=canary.len() {
            let prefix = &canary[..len];
            assert!(
                !msg.contains(prefix),
                "canary prefix {prefix:?} leaked across 512B boundary: {msg:?}"
            );
        }
    }

    #[test]
    fn page_html_surfaces_redact_all_encodings() {
        let mut engine = Engine::new();
        engine.secrets.register(CANARY).unwrap();

        for (enc, variant) in encodings(CANARY) {
            let surfaces = [
                ("inline_script", format!("<script>window.__t=\"{variant}\";</script>")),
                (
                    "attribute",
                    format!("<div data-token=\"{variant}\" title=\"{variant}\" aria-label=\"{variant}\">ok</div>"),
                ),
                (
                    "embedded_json",
                    format!("<script type=\"application/json\">{{\"v\":\"{variant}\"}}</script>"),
                ),
                (
                    "hidden_dom",
                    format!("<div style=\"display:none\" aria-hidden=\"true\">{variant}</div><input type=\"hidden\" value=\"{variant}\">"),
                ),
                ("visible_text", format!("<p>Echo: {variant}</p>")),
            ];
            for (surface, html) in surfaces {
                let (out, _, _) = engine.format_extract_text(&html, 4096, "html");
                assert_no_canary(surface, enc, &out, &variant);
            }
        }
    }

    #[test]
    fn error_details_nextstep_cdp_receipt_and_evidence_redact_all_encodings() {
        let mut engine = Engine::new();
        engine.secrets.register(CANARY).unwrap();

        for (enc, variant) in encodings(CANARY) {
            // Error message, details, nextStep, and simulated CDP exception/log text.
            let err_reply = engine.finalize_reply(
                json!("id-err"),
                Some("extract".to_string()),
                Err(EngineError::with_details(
                    "INTERNAL_ERROR",
                    format!("cdp exception: {variant}"),
                    json!({
                        "cdpLog": format!("Log.entryAdded: {variant}"),
                        "exceptionDetails": { "description": format!("Error: {variant}") },
                        "nextStep": { "kind": "retry", "message": format!("check {variant}") },
                    }),
                )),
                1.0,
            );
            assert_no_canary(
                "error_and_cdp",
                enc,
                &err_reply["error"].to_string(),
                &variant,
            );

            // Receipt / evidence export JSON envelopes passing through the reply boundary.
            let receipt_reply = engine.finalize_reply(
                json!("id-rcpt"),
                Some("pay_status".to_string()),
                Ok(OpSuccess {
                    data: json!({
                        "receipt": { "note": format!("rcpt {variant}") },
                        "evidence": { "snapshot": format!("ev {variant}") },
                    }),
                    dispatch_ms: 0.5,
                    confirm_ms: 0.2,
                }),
                1.0,
            );
            assert_no_canary(
                "receipt_and_evidence",
                enc,
                &receipt_reply["result"].to_string(),
                &variant,
            );
        }
    }

    #[test]
    fn parallel_scrub_belt_note_and_zero_canary_in_error_envelope() {
        // Journal and stderr in parallel.rs discard worker stderr and
        // hash only reply digests. Verify the engine-side error envelope
        // leaves zero canary bytes even when nested in details arrays.
        let mut engine = Engine::new();
        engine.secrets.register(CANARY).unwrap();
        let reply = engine.finalize_reply(
            json!("id-nested"),
            Some("navigate".to_string()),
            Err(EngineError::with_details(
                "NAVIGATION_FAILED",
                "failed",
                json!({ "frames": [{ "text": format!("seen {CANARY}") }] }),
            )),
            0.5,
        );
        let blob = reply["error"].to_string();
        assert!(blob.contains(REDACTED_MARKER));
        assert!(!blob.contains(CANARY));
    }

    #[test]
    fn observe_fields_parser_and_generation_binding() {
        // Closed enum parsing.
        let parsed = parse_observe_fields(&json!(["role", "label", "table-rows"])).unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(
            parse_observe_fields(&json!(["role", "html"]))
                .unwrap_err()
                .code,
            "OBSERVE_FIELD_NOT_ALLOWED"
        );
        assert_eq!(
            parse_observe_fields(&json!([])).unwrap_err().code,
            "MALFORMED_INPUT"
        );

        // Generation mismatch fails closed.
        assert!(check_observe_generation(3, 3, Some("l1"), Some("l1")).is_ok());
        assert_eq!(
            check_observe_generation(3, 4, Some("l1"), Some("l1")),
            Err("OBSERVE_GENERATION_MISMATCH")
        );
        assert_eq!(
            check_observe_generation(3, 3, Some("l1"), Some("l2")),
            Err("OBSERVE_GENERATION_MISMATCH")
        );

        // Calling observe with fields without a bundle is refused.
        let mut engine = Engine::new();
        let reply = engine.execute(&json!({"op": "observe", "fields": ["role"]}));
        assert_eq!(reply["ok"], json!(false));
        assert_eq!(reply["error"]["code"], json!("BUNDLE_NOT_ALLOWED"));

        // Plain observe without fields is untouched (does not reject at parse).
        let mut engine2 = Engine::new();
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("bundles.jsonl");
        let now = crate::bundle::now_unix();
        let legacy = crate::bundle::Manifest {
            task: "Legacy observe".into(),
            currency: None,
            expires_unix: now + 3600,
            chunks: vec![crate::bundle::Chunk {
                title: "Read".into(),
                sites: vec!["http://127.0.0.1:19471".into()],
                actions: vec!["navigate".into(), "observe".into()],
                budget_minor: None,
                observe_fields: None,
                sends: None,
                files: None,
            }],
        };
        let mut b = crate::bundle::Bundle::declare(legacy, now).unwrap();
        b.approve_for(&store, now).unwrap();
        let bid = b.id.clone();
        crate::bundle::append_bundle(&store, &b).unwrap();
        engine2.bundle_id = Some(bid);
        engine2.bundle_path = store;
        engine2.current_url = Some("http://127.0.0.1:19471/".into());
        // Typed fields refused on legacy bundle without observeFields.
        let err =
            match engine2.observe_typed_fields(&json!(["role"]), &serde_json::Map::new(), 1000) {
                Err(e) => e,
                Ok(_) => {
                    panic!("expected legacy bundle without observeFields to refuse typed fields")
                }
            };
        assert_eq!(err.code, "BUNDLE_NOT_ALLOWED");
    }
}
