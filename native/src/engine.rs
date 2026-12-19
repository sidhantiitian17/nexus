use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use url::Url;

use crate::cdp::Chrome;

const DEFAULT_TIMEOUT_MS: u64 = 5000;
const MIN_TIMEOUT_MS: u64 = 10;
const MAX_TIMEOUT_MS: u64 = 60000;

const DEFAULT_DISCOVER_LIMIT: usize = 64;
const MAX_DISCOVER_LIMIT: usize = 250;

const DEFAULT_EXTRACT_MAX_BYTES: usize = 4096;
const MIN_EXTRACT_MAX_BYTES: usize = 16;
const MAX_EXTRACT_MAX_BYTES: usize = 65536;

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
    '[tabindex]'
  ].join(',');
  const root = opts?.root || document;
  const nodes = Array.from(root.querySelectorAll(selector));
  if (root.nodeType===1 && root.matches(selector)) nodes.unshift(root);
  const visible = [];
  for (let i = 0; i < nodes.length; i++) {
    if (visible.length >= maxItems + 1) break;
    const el = nodes[i];
    if (!showHidden) {
      const style = window.getComputedStyle(el);
      const rect = el.getBoundingClientRect();
      if (
        style.display === 'none' ||
        style.visibility === 'hidden' ||
        (rect.width === 0 && rect.height === 0)
      ) {
        continue;
      }
    }
    visible.push(el);
  }
  return visible;
}"#;

const JS_COLLECT_DISCOVER_META: &str = r#"function(maxItems) {
  const arr = Array.isArray(this) ? this : [];
  const truncated = arr.length > maxItems;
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
        const assoc = document.querySelector('label[for="' + escaped + '"]');
        if (assoc) labelText = assoc.textContent || '';
      } catch (_) {}
    }
    if (!labelText && tag !== 'input' && tag !== 'textarea' && tag !== 'select' && !el.isContentEditable) {
      labelText = el.textContent || '';
    }
    if (!labelText) {
      labelText = placeholder || el.getAttribute('name') || '';
    }
    const hrefEl = el.closest ? el.closest('a[href]') : null;
    return {
      tag: tag,
      type: typeAttr,
      role: role,
      id: id,
      name: String(labelText || '').slice(0, 512),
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
    focusIndex: capped.indexOf(document.activeElement)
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
      const assoc = document.querySelector('label[for="' + escaped + '"]');
      if (assoc) labelText = assoc.textContent || '';
    } catch (_) {}
  }
  if (!labelText && tag !== 'input' && tag !== 'textarea' && tag !== 'select' && !el.isContentEditable) {
    labelText = el.textContent || '';
  }
  if (!labelText) {
    labelText = placeholder || el.getAttribute('name') || '';
  }
  const hrefEl = el.closest ? el.closest('a[href]') : null;
  return {
    connected: true,
    tag: tag,
    type: typeAttr,
    role: role,
    id: id,
    name: String(labelText || '').slice(0, 512),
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

  if (spec.kind === 'text') {
    const needle = String(spec.text || '');
    if (!needle) return [];
    const all = Array.from(document.querySelectorAll('*'));
    const candidates = [];
    for (let i = 0; i < all.length; i++) {
      const el = all[i];
      const tag = el.tagName ? el.tagName.toLowerCase() : '';
      if (tag === 'script' || tag === 'style' || tag === 'noscript') continue;
      const txt = el.textContent || '';
      if (txt.indexOf(needle) === -1) continue;
      let childMatches = false;
      for (let j = 0; j < el.children.length; j++) {
        const c = el.children[j];
        const ctag = c.tagName ? c.tagName.toLowerCase() : '';
        if (ctag === 'script' || ctag === 'style' || ctag === 'noscript') continue;
        if ((c.textContent || '').indexOf(needle) !== -1) {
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
            if (assoc) name = assoc.textContent || '';
          } catch (_) {}
        }
        if (!name && tag !== 'input' && tag !== 'textarea' && tag !== 'select') {
          name = el.textContent || '';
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
const JS_PAY_CONFIRM: &str = r#"function(sel, needle) {
  const el = document.querySelector(sel);
  if (!el) return false;
  const t = String((el.innerText !== undefined && el.innerText !== null && el.innerText !== '')
    ? el.innerText : (el.textContent || '')).replace(/\s+/g, ' ');
  return t.indexOf(needle) !== -1;
}"#;

const JS_PREPARE_CLICK: &str = r#"function() {
  if (!this || !this.isConnected) return { ok: false, reason: 'detached' };
  let rect = this.getBoundingClientRect();
  const visible = rect.bottom > 0 && rect.right > 0 &&
    rect.top < window.innerHeight && rect.left < window.innerWidth;
  if (!visible && typeof this.scrollIntoView === 'function') {
    this.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
    rect = this.getBoundingClientRect();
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
  return {
    ok: true,
    x: rect.left + rect.width / 2,
    y: rect.top + rect.height / 2,
    navLikely: navLikely
  };
}"#;

const JS_PREPARE_FILL: &str = r#"function() {
  if (!this || !this.isConnected) return { ok: false, reason: 'detached' };
  if (this.disabled || this.getAttribute('aria-disabled') === 'true') {
    return { ok: false, reason: 'disabled' };
  }
  if (this.readOnly) {
    return { ok: false, reason: 'readonly' };
  }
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
}"#;

// FILL-01: selector fill ka combined resolve+prepare — ek hi CDP
// turn mein unique element dhoondo aur JS_PREPARE_FILL wali taiyaari
// (focus + poora select) kar do. Jawab: node = taiyaar, number =
// match count (0 ya >1), string = prepare refusal reason. Sirf
// non-empty value par istemal hota hai: insertText selection ko
// badal deta hai, isliye hadText jaanna zaroori nahi (khaali value
// wala raasta purana sequential hi hai, jahan hadText par
// Backspace ka faisla hota hai).
const JS_UNIQUE_PREPARE_FILL: &str = r#"function(selector) {
  const nodes = document.querySelectorAll(selector);
  if (nodes.length !== 1) return nodes.length;
  const el = nodes[0];
  if (!el.isConnected) return 'detached';
  if (el.disabled || el.getAttribute('aria-disabled') === 'true') return 'disabled';
  if (el.readOnly) return 'readonly';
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
}"#;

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
  const el = document.activeElement;
  if (!el || el === document.body) return { inForm: false, textarea: false, buttonLike: false };
  const tag = (el.tagName || '').toLowerCase();
  const t = ((el.getAttribute && el.getAttribute('type')) || '').toLowerCase();
  const role = ((el.getAttribute && el.getAttribute('role')) || '').toLowerCase();
  return {
    inForm: !!(el.closest && el.closest('form')),
    textarea: tag === 'textarea',
    buttonLike: tag === 'button' || role === 'button' ||
      (tag === 'input' && (t === 'submit' || t === 'button' || t === 'image'))
  };
}"#;

const JS_EXTRACT_ELEMENT: &str = r#"function(mode) {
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
  if (isSensitive(this)) {
    return { blocked: true, value: '' };
  }
  if (mode === 'value') {
    const val = ('value' in this && typeof this.value === 'string') ? this.value : (this.textContent || '');
    return { blocked: false, value: String(val) };
  }
  const hasSensitiveDesc = typeof this.querySelector === 'function' && Boolean(
    this.querySelector('input[type="password"], [type="password"], [autocomplete*="one-time-code"], [autocomplete*="current-password"], [autocomplete*="new-password"]')
  );
  if (hasSensitiveDesc) {
    const clone = this.cloneNode(true);
    const candidates = clone.querySelectorAll('input, textarea, [contenteditable], [autocomplete]');
    for (let i = 0; i < candidates.length; i++) {
      const desc = candidates[i];
      if (isSensitive(desc)) {
        desc.removeAttribute('value');
        const tag = desc.tagName ? desc.tagName.toLowerCase() : '';
        if (tag === 'textarea' || desc.isContentEditable) {
          desc.textContent = '';
        }
      }
    }
    return {
      blocked: false,
      value: mode === 'html' ? (clone.innerHTML || '') : (clone.textContent || '')
    };
  }
  if (mode === 'html') {
    return { blocked: false, value: this.innerHTML || '' };
  }
  return { blocked: false, value: this.textContent || '' };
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
  if (isSensitive && (opts.mode === 'value' || opts.needsText)) {
    return { blocked: true, visible: false, text: '' };
  }
  const style = window.getComputedStyle(this);
  const rect = this.getBoundingClientRect();
  const visible = style.display !== 'none' && style.visibility !== 'hidden' && (rect.width > 0 || rect.height > 0);
  const text = opts.needsText
    ? ((opts.mode === 'value' && 'value' in this && typeof this.value === 'string') ? this.value : (this.textContent || ''))
    : '';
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

    fn to_json(&self) -> Value {
        let truncated = truncate_utf8(&self.message, 512).0;
        let mut obj = Map::new();
        obj.insert("code".to_string(), Value::String(self.code.to_string()));
        obj.insert("message".to_string(), Value::String(truncated));
        obj.insert("retryable".to_string(), Value::Bool(false));
        if let Some(ref details) = self.details {
            obj.insert("details".to_string(), details.clone());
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
    // Browse capture caps type at 64 chars; mirror that before compare.
    let cur_type = opt("type").map(|t| {
        if issued.browse {
            t.chars().take(64).collect()
        } else {
            t
        }
    });
    if cur_type != issued.type_ {
        changed.push("type");
    }
    // Browse capture blanks id/label for sensitive inputs and blanks
    // the label for read-only/content-editable nodes; mirror that so
    // a blanked issuance does not false-positive at act time.
    let blanked = issued.browse && flag("sensitive");
    let cur_id = if blanked {
        None
    } else {
        opt("id").map(|i| {
            if issued.browse {
                i.chars().take(128).collect()
            } else {
                i
            }
        })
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
    /// PAY-01: payment journal path (SQLite dispatch record).
    pub(crate) pay_journal_path: std::path::PathBuf,
    pub(crate) pay_key_path: std::path::PathBuf,
    /// SECRET-01: host-bound secret vault directory.
    pub(crate) secrets_dir: std::path::PathBuf,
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
    /// LATENCY-01: session per-op latency profile (wall/dispatch/confirm).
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

impl Engine {
    /// Creates a lazy Engine instance; Chrome is launched on the first browser operation.
    /// Latency profiling is opt-in (LATENCY-03): it follows
    /// `NEXUS_LATENCY_PROFILE` (explicit on/1/true only).
    pub fn new() -> Self {
        Self::with_latency_enabled(crate::latency::enabled_from_env())
    }

    pub fn with_latency_enabled(latency_enabled: bool) -> Self {
        Self {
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
            pay_journal_path: crate::paybridge::journal_path(),
            pay_key_path: crate::paybridge::pay_key_path(),
            secrets_dir: crate::secret::secrets_dir(),
            doc_gen: 0,
            fetch_guard_installed: false,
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
        }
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
    pub(crate) fn start_prelaunch(&mut self) {
        if self.closed || self.chrome.is_some() || self.prelaunch_rx.is_some() {
            return;
        }
        let opts = crate::cdp::LaunchOpts {
            eager: self.eager,
            headed: self.headed,
            profile: self.profile.clone(),
        };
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

    fn adopt_prelaunch_result(&mut self, result: Result<(Chrome, f64), String>) {
        match result {
            Ok((chrome, cold_ms)) => {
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
                out.insert("error".to_string(), err.to_json());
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
        }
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
        let mut chrome = match Chrome::launch(&crate::cdp::LaunchOpts {
            eager: self.eager,
            headed: self.headed,
            profile: self.profile.clone(),
        }) {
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
                if self.latency.enabled() && self.launch_marks.chrome_ready_ns.is_none() {
                    self.launch_marks.chrome_ready_ns = crate::latency::monotonic_ns();
                }
                self.cold_start_ms = Some(elapsed_ms(start));
                self.chrome = Some(chrome);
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

        let proc_info = probe.browser_call("SystemInfo.getProcessInfo", json!({}), 5000)?;
        let processes = proc_info
            .get("processInfo")
            .and_then(Value::as_array)
            .ok_or_else(|| "INTERNAL_ERROR".to_string())?;

        let mut renderer_count: u64 = 0;
        let mut verified_renderers: u64 = 0;
        let mut all_nnp = true;
        let mut all_seccomp = true;
        let mut min_filters: Option<u64> = None;

        for proc_entry in processes {
            let ptype = proc_entry.get("type").and_then(Value::as_str).unwrap_or("");
            if ptype != "renderer" {
                continue;
            }
            let pid = match proc_entry.get("id").and_then(Value::as_u64) {
                Some(p) if p > 0 => p,
                _ => continue,
            };
            renderer_count += 1;

            let status_path = format!("/proc/{}/status", pid);
            if let Ok(status_text) = std::fs::read_to_string(&status_path) {
                let (nnp, seccomp, filters) = parse_proc_sandbox_status(&status_text);
                let nnp_ok = nnp == Some(1);
                let seccomp_ok = seccomp == Some(2);
                let filters_ok = filters.unwrap_or(0) >= 1;
                if !nnp_ok {
                    all_nnp = false;
                }
                if !seccomp_ok || !filters_ok {
                    all_seccomp = false;
                }
                if let Some(f) = filters {
                    min_filters = Some(match min_filters {
                        Some(prev) => prev.min(f),
                        None => f,
                    });
                } else {
                    min_filters = Some(0);
                }
                if nnp_ok && seccomp_ok && filters_ok {
                    verified_renderers += 1;
                }
            } else {
                all_nnp = false;
                all_seccomp = false;
            }
        }

        let proc_ok =
            renderer_count > 0 && verified_renderers == renderer_count && all_nnp && all_seccomp;
        let overall_ok = chrome_sandbox_ok && proc_ok;
        if !overall_ok {
            return Err("SANDBOX_FAILED".to_string());
        }

        Ok(json!({
            "ok": overall_ok,
            "sandboxed": overall_ok,
            "chromeSandboxOk": chrome_sandbox_ok,
            "procVerified": proc_ok,
            "rendererCount": renderer_count,
            "verifiedRenderers": verified_renderers,
            "noNewPrivs": if renderer_count > 0 && all_nnp { 1 } else { 0 },
            "seccomp": if renderer_count > 0 && all_seccomp { 2 } else { 0 },
            "seccompFilters": min_filters.unwrap_or(0),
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

        let canonical_op = match raw_op.as_str() {
            "open" | "goto" => "navigate",
            "scan" => "discover",
            "quit" => "exit",
            other => other,
        };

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

        let route = match canonical_op {
            "api" => "api",
            "discover" | "observe" | "extract" | "assert" | "wait" => "semantic",
            "click" | "press" | "fill" | "navigate" | "spend" | "pay_preview" | "pay"
            | "pay_reconcile" => "browser",
            _ => "control",
        };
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
        let fetch_blocked_before = if matches!(canonical_op, "navigate" | "click" | "press") {
            Some(self.fetch_blocked_main())
        } else {
            None
        };
        let outcome = (|| match canonical_op {
            "ping" => {
                self.poll_prelaunch();
                Ok(OpSuccess {
                    data: json!({
                        "pong": true,
                        "backend": "cdp-native",
                        "mode": "launch-sandboxed-pipe",
                        "chromiumSandbox": true,
                        "chromeFound": crate::cdp::chrome_found(),
                        "coldStartMs": self.cold_start_ms,
                        "warm": self.chrome.is_some() && !self.closed,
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
            "reset" => self.op_reset(timeout_ms),
            "navigate" => self.op_navigate(obj, timeout_ms),
            "discover" => self.op_discover(obj, timeout_ms),
            "click" => self.op_click(obj, timeout_ms),
            "fill" => self.op_fill(obj, timeout_ms),
            "press" => self.op_press(obj, timeout_ms),
            "extract" => self.op_extract(obj, timeout_ms),
            "wait" => self.op_wait(obj, timeout_ms),
            "assert" => self.op_assert(obj, timeout_ms),
            "replay" => self.op_replay(obj),
            "spend" => self.op_spend(obj),
            "pay_preview" => self.op_pay_preview(obj, timeout_ms),
            "pay" => self.op_pay(obj, timeout_ms),
            "pay_status" => self.op_pay_status(obj),
            "pay_reconcile" => self.op_pay_reconcile(obj, timeout_ms),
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

    fn load_gate_bundle(&self) -> Result<crate::bundle::Bundle, EngineError> {
        let id = self.bundle_id.as_deref().unwrap_or_default();
        let bundles = crate::bundle::load_bundles(&self.bundle_path).map_err(|code| {
            EngineError::new(static_error_code(&code), "Bundle store unreadable")
        })?;
        bundles
            .into_iter()
            .find(|b| b.id == id)
            .ok_or_else(|| EngineError::new("BUNDLE_NOT_FOUND", "Bundle id not found"))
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
                    json!({
                        "id": id,
                        "approvals": b.approvals,
                        "spentMinor": b.spent_minor,
                        "remainingMinor": b.remaining_minor(),
                        "fetchBlocked": {
                            "main": blocked.main,
                            "sub": blocked.sub,
                            "popup": blocked.popup,
                            "lastHost": blocked.last_host,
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
        let host = if op == "navigate" {
            obj.get("url")
                .and_then(Value::as_str)
                .and_then(host_from_url)
        } else {
            self.current_host.clone()
        };
        let Some(host) = host else {
            return Err(EngineError::new(
                "BUNDLE_NOT_ALLOWED",
                "No authorized page host for this op",
            ));
        };
        let bundle = self.load_gate_bundle()?;
        bundle
            .authorize(op, &host, crate::bundle::now_unix())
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
        let Some(host) = self.current_host.clone() else {
            return Err(EngineError::new(
                "BUNDLE_NOT_ALLOWED",
                "Landed page has no authorized host",
            ));
        };
        let bundle = self.load_gate_bundle()?;
        bundle
            .host_declared(&host, crate::bundle::now_unix())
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
        let host = self.current_host.clone().ok_or_else(|| {
            EngineError::new("BUNDLE_NOT_ALLOWED", "No authorized page host for spend")
        })?;
        let id = self.bundle_id.clone().unwrap_or_default();
        let now = crate::bundle::now_unix();
        let remaining = crate::bundle::with_locked_bundles(&self.bundle_path, |bundles| {
            let idx = bundles
                .iter()
                .position(|b| b.id == id)
                .ok_or_else(|| "BUNDLE_NOT_FOUND".to_string())?;
            let remaining = bundles[idx].spend(&spend_id, &host, amount, &currency, now)?;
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
        Ok(OpSuccess {
            data: json!({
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

    fn pay_parse_mandate(
        obj: &Map<String, Value>,
    ) -> Result<crate::mandate::SignedMandate, EngineError> {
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
        Ok(crate::mandate::SignedMandate {
            mandate: crate::mandate::ActionMandate {
                id: get_str("id")?,
                action_hash: get_str("actionHash")?,
                revision: get_u64("revision")?,
                expires_unix: get_u64("expiresUnix")?,
                audience: get_str("audience")?,
            },
            signature_hex: get_str("signature")?,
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
        let key = crate::paybridge::load_pay_key_from(&self.pay_key_path).map_err(|code| {
            EngineError::new(static_error_code(code), "Payment signing key unavailable")
        })?;
        // Signature + caller first, then the journal: a mandate
        // the journal already knows must report its recorded
        // outcome (receipt / UNKNOWN / consumed) even after a
        // restart, when the live page and document revision no
        // longer match the crashed session. Reporting
        // REVISION_MISMATCH for an UNKNOWN payment would invite
        // a fresh approval and a double charge.
        crate::mandate::verify_mandate_signature(&key, &signed).map_err(|e| {
            EngineError::new(
                static_error_code(e.code()),
                "Payment mandate verification failed",
            )
        })?;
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
        crate::paybridge::verify_pay_mandate(&key, &signed, &bundle_id, &action, self.doc_gen, now)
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

        // Point of no return: journal DISPATCHED (fsync) before
        // the mouse press. A crash after this line reads as
        // UNKNOWN, never as safe-to-retry.
        journal.mark_dispatched(&mandate_id).map_err(|code| {
            EngineError::new(static_error_code(code), "Payment journal update failed")
        })?;
        let fetch_blocked_before = self.fetch_blocked_main();
        if let Some(ref mut chrome) = self.chrome {
            chrome.clear_events();
        }
        let d_start = Instant::now();
        let mut dispatch_err: Option<EngineError> = None;
        for (evt_type, button, click_count) in [
            ("mouseMoved", "none", 0),
            ("mousePressed", "left", 1),
            ("mouseReleased", "left", 1),
        ] {
            if self.policy.is_some() && evt_type == "mousePressed" {
                let hit = self.call_on_object(
                    &resolved.object_id,
                    "function(x,y){return this.isConnected&&!this.matches(':disabled,[aria-disabled=true]')&&this.contains(document.elementFromPoint(x,y))}",
                    vec![json!(x), json!(y)],
                    true,
                    timeout_ms,
                );
                let hit_ok = hit.as_ref().is_ok_and(|h| h["result"]["value"] == true)
                    && self.safe_page(timeout_ms);
                if !hit_ok {
                    dispatch_err = Some(EngineError::new(
                        "HANDOFF_REQUIRED",
                        "Pay target changed before press",
                    ));
                    break;
                }
            }
            let chrome = match self.chrome.as_mut() {
                Some(c) => c,
                None => {
                    dispatch_err = Some(EngineError::new(
                        "BROWSER_UNAVAILABLE",
                        "Chrome is not running",
                    ));
                    break;
                }
            };
            let mut params = json!({
                "type": evt_type,
                "x": x,
                "y": y,
                "button": button,
            });
            if click_count > 0 {
                if let Some(m) = params.as_object_mut() {
                    m.insert("clickCount".to_string(), json!(click_count));
                }
            }
            if let Err(code) = chrome.call("Input.dispatchMouseEvent", params, timeout_ms) {
                dispatch_err = Some(map_cdp_error(
                    &code,
                    "INTERNAL_ERROR",
                    "Failed to dispatch mouse event",
                ));
                break;
            }
        }
        let dispatch_ms = elapsed_ms(d_start);
        if let Some(e) = dispatch_err {
            let _ = journal.mark_unknown(&mandate_id, &format!("dispatch interrupted: {}", e.code));
            return Err(EngineError::new(
                "PAY_UNKNOWN",
                "Payment dispatch interrupted; outcome unknown, reconcile before retry",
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
            return self.ensure_fetch_guard(timeout_ms);
        }
        if self.await_prelaunch(timeout_ms)? {
            return self.ensure_fetch_guard(timeout_ms);
        }
        let start = Instant::now();
        if self.latency.enabled() && self.launch_marks.chrome_launch_start_ns.is_none() {
            self.launch_marks.chrome_launch_start_ns = crate::latency::monotonic_ns();
        }
        let mut chrome = Chrome::launch(&crate::cdp::LaunchOpts {
            eager: self.eager,
            headed: self.headed,
            profile: self.profile.clone(),
        })
        .map_err(|code| {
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

        if self.latency.enabled() && self.launch_marks.chrome_ready_ns.is_none() {
            // Ready = Chrome launch + CDP domains enabled; fetch
            // guard (bundle mode) iske baad hai, ismein nahi.
            self.launch_marks.chrome_ready_ns = crate::latency::monotonic_ns();
        }
        self.cold_start_ms = Some(elapsed_ms(start));
        self.chrome = Some(chrome);
        self.ensure_fetch_guard(timeout_ms)
    }

    /// FETCH-01: in bundle mode, pause every Document request
    /// (main frame, subframes, every redirect hop) at the Fetch
    /// domain and authorize its host against the bundle before it
    /// loads. Foreign documents never fetch, never run scripts.
    /// Installed once Chrome exists and before any op dispatches a
    /// navigation; install failure is fail-closed — bundle mode
    /// never browses unguarded. Non-bundle mode pays nothing.
    fn ensure_fetch_guard(&mut self, timeout_ms: u64) -> Result<(), EngineError> {
        if self.bundle_id.is_none() || self.fetch_guard_installed {
            return Ok(());
        }
        let guard = bundle_document_guard(self.bundle_path.clone(), self.bundle_id.clone());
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
        chrome
            .call(
                "Fetch.enable",
                json!({
                    "patterns": [{
                        "urlPattern": "*",
                        "resourceType": "Document",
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
        let safe_url = sanitize_observation_url(raw_url);
        let safe_title = sanitize_page_text(raw_title, 256, true);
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
        (sanitize_observation_url(url), navigated)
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
        if !detected && !sig.started && (nav_likely || target_disconnected) {
            let waited = self.chrome.as_mut().and_then(|c| {
                c.wait_any_event(
                    &[
                        "Page.frameNavigated",
                        "Page.frameStartedLoading",
                        "Page.frameScheduledNavigation",
                        "Page.domContentEventFired",
                    ],
                    250,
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
        let wait_until = obj
            .get("waitUntil")
            .and_then(Value::as_str)
            .unwrap_or("domcontentloaded");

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
                "op" | "id" | "path" | "since" | "force" | "timeoutMs"
            )
        }) || obj.get("force").is_some_and(|v| !v.is_boolean())
            || obj
                .get("since")
                .is_some_and(|v| !v.as_str().is_some_and(|s| s.len() <= 64))
        {
            return Err(EngineError::new("MALFORMED_INPUT", "Invalid observation"));
        }
        static SCRIPT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let script = SCRIPT.get_or_init(|| {
            include_str!("observe.js").replace("__COLLECT__", JS_DISCOVER_ELEMENTS)
        });
        self.ensure_ready(timeout)?;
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
            vec![json!({ "maxItems": limit, "showHidden": include_hidden })],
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
            let (label_text, _, _) = sanitize_page_text(raw_name, 120, true);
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
                "id": meta.get("id").cloned().unwrap_or(Value::Null),
                "label": label_text,
                "disabled": meta.get("disabled").and_then(Value::as_bool).unwrap_or(false),
            }));
        }
        let title = sanitize_page_text(
            meta_payload
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or(""),
            120,
            true,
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
        let current_url = sanitize_observation_url(raw_url);
        // Keep tracked page identity in step with the document just
        // read (discover already bumped epoch/cleared refs itself).
        match self.main_frame_info(timeout_ms) {
            Ok((frame_url, loader)) => self.sync_page_identity(&frame_url, loader),
            Err(_) => {
                self.current_host = host_from_url(&current_url);
                self.current_url = Some(current_url.clone());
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
                    let (cur_label, _, _) = sanitize_page_text(raw_name, 120, true);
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
        if self.policy.is_none() {
            // TRADE-02: bina policy ke teeno mouse events pipeline —
            // sequential roundtrips dispatch ka bottleneck the.
            // Policy path neeche sequential rehta hai kyunki press
            // se pehle hit-check lazmi hai.
            let mouse = |evt_type: &str, button: &str, click_count: u64| {
                let mut params = json!({
                    "type": evt_type,
                    "x": x,
                    "y": y,
                    "button": button,
                });
                if click_count > 0 {
                    if let Some(m) = params.as_object_mut() {
                        m.insert("clickCount".to_string(), json!(click_count));
                    }
                }
                ("Input.dispatchMouseEvent", params)
            };
            let chrome = self
                .chrome
                .as_mut()
                .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
            chrome
                .call_batch(
                    &[
                        mouse("mouseMoved", "none", 0),
                        mouse("mousePressed", "left", 1),
                        mouse("mouseReleased", "left", 1),
                    ],
                    timeout_ms,
                )
                .map_err(|c| {
                    map_cdp_error(&c, "INTERNAL_ERROR", "Failed to dispatch mouse event")
                })?;
        } else {
            for (evt_type, button, click_count) in [
                ("mouseMoved", "none", 0),
                ("mousePressed", "left", 1),
                ("mouseReleased", "left", 1),
            ] {
                if self.policy.is_some() && evt_type == "mousePressed" {
                    let hit=self.call_on_object(object_id,
                        "function(x,y){return this.isConnected&&!this.matches(':disabled,[aria-disabled=true]')&&this.contains(document.elementFromPoint(x,y))}",
                        vec![json!(x),json!(y)],true,timeout_ms)?;
                    if hit["result"]["value"] != true || !self.safe_page(timeout_ms) {
                        return Err(EngineError::new(
                            "HANDOFF_REQUIRED",
                            "Target changed before press",
                        ));
                    }
                }
                let chrome = self.chrome.as_mut().ok_or_else(|| {
                    EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running")
                })?;
                let mut params = json!({
                    "type": evt_type,
                    "x": x,
                    "y": y,
                    "button": button,
                });
                if click_count > 0 {
                    if let Some(m) = params.as_object_mut() {
                        m.insert("clickCount".to_string(), json!(click_count));
                    }
                }
                chrome
                    .call("Input.dispatchMouseEvent", params, timeout_ms)
                    .map_err(|c| {
                        map_cdp_error(&c, "INTERNAL_ERROR", "Failed to dispatch mouse event")
                    })?;
            }
        }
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

        Ok(OpSuccess {
            data: json!({
                "clicked": true,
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
                Ok(v) => v,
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
            return Err(EngineError::new(
                if reason == "detached" {
                    "STALE_REF"
                } else {
                    "UNSUPPORTED_OP"
                },
                format!("Target cannot be filled ({})", reason),
            ));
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
            chrome
                .call("Input.insertText", json!({ "text": value }), timeout_ms)
                .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Failed to insert text"))?;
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
        let nav_likely = {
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
                    (key == "Enter" && in_form && !textarea)
                        || ((key == "Space" || key == " ") && button_like)
                }
                None => key == "Enter",
            }
        };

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
        let (safe_title, _, _) = sanitize_page_text(&title_text, 128, true);
        let confirm_ms = elapsed_ms(c_start);

        Ok(OpSuccess {
            data: json!({
                "pressed": key,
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
        if !matches!(mode, "text" | "value" | "html") {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "extract mode must be text, value, or html",
            ));
        }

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
                format!("function(sel,mode) {{ const nodes=document.querySelectorAll(sel); if(nodes.length!==1) return {{matches:nodes.length}}; return ({}).call(nodes[0],mode); }}",JS_EXTRACT_ELEMENT)
            });
            self.call_in_world(
                &READ,
                vec![json!(selector), json!(mode)],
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
                vec![json!(mode)],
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
                "Extraction is blocked for password and one-time-code fields",
            ));
        }

        let raw_text = payload.get("value").and_then(Value::as_str).unwrap_or("");
        let c_start = Instant::now();
        let (text, bytes, truncated) = sanitize_page_text(raw_text, max_bytes, mode == "text");
        let confirm_ms = elapsed_ms(c_start);

        Ok(OpSuccess {
            data: json!({
                "mode": mode,
                "text": text,
                "bytes": bytes,
                "truncated": truncated,
                "untrusted": true,
            }),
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
                self.call_in_world(
                    JS_WAIT_TEXT,
                    vec![json!({ "sel": sel, "text": expected, "timeout": timeout_ms })],
                    true,
                    true,
                    None,
                    timeout_ms.saturating_add(500),
                )?;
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
        let (actual_text, actual_bytes, actual_truncated) =
            sanitize_page_text(raw_text, 1024, true);
        let actual_obj = json!({
            "text": actual_text,
            "bytes": actual_bytes,
            "truncated": actual_truncated,
            "untrusted": true,
        });

        if let Some(exp_vis) = visible {
            if actual_visible != exp_vis {
                return Err(EngineError::with_details(
                    "ASSERTION_FAILED",
                    format!("Expected visible={} but got {}", exp_vis, actual_visible),
                    json!({ "expectedVisible": exp_vis, "actualVisible": actual_visible }),
                ));
            }
        }
        if let Some(ref exp_eq) = equals {
            if &actual_text != exp_eq {
                return Err(EngineError::with_details(
                    "ASSERTION_FAILED",
                    format!("Expected equals \"{}\" but got \"{}\"", exp_eq, actual_text),
                    json!({ "expected": exp_eq, "actual": actual_obj }),
                ));
            }
        }
        if let Some(ref exp_sub) = contains {
            if !actual_text.contains(exp_sub.as_str()) {
                return Err(EngineError::with_details(
                    "ASSERTION_FAILED",
                    format!("Expected text to contain \"{}\"", exp_sub),
                    json!({ "expectedContains": exp_sub, "actual": actual_obj }),
                ));
            }
        }
        if let Some(ref pattern) = matches {
            if !regex_matches(pattern, &actual_text)? {
                return Err(EngineError::with_details(
                    "ASSERTION_FAILED",
                    format!("Expected text to match /{}/", pattern),
                    json!({ "pattern": pattern, "actual": actual_obj }),
                ));
            }
        }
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

        let mut step_results = Vec::with_capacity(steps.len());

        for (i, raw_step) in steps.iter().enumerate() {
            let step_num = i + 1;
            let materialized = match substitute_params(raw_step, params) {
                Ok(m) => {
                    let is_nested_replay = m
                        .as_object()
                        .and_then(|o| o.get("op"))
                        .and_then(Value::as_str)
                        .map(|s| s.trim().eq_ignore_ascii_case("replay"))
                        .unwrap_or(false);
                    if is_nested_replay {
                        Err(EngineError::new(
                            "MALFORMED_INPUT",
                            "Nested replay steps are not allowed",
                        ))
                    } else {
                        Ok(m)
                    }
                }
                Err(e) => Err(e),
            };

            let materialized = match materialized {
                Ok(m) => m,
                Err(e) => {
                    let err_json = e.to_json();
                    if stop_on_failure {
                        return Err(EngineError::with_details(
                            e.code,
                            format!("Replay stopped at step {}: {}", step_num, e.message),
                            json!({
                                "failedStep": step_num,
                                "cause": err_json,
                                "completedSteps": i,
                            }),
                        ));
                    }
                    step_results.push(json!({
                        "step": step_num,
                        "ok": false,
                        "error": err_json,
                    }));
                    continue;
                }
            };

            let res = self.execute(&materialized);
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

        Ok(OpSuccess {
            data: json!({
                "stepsTotal": steps.len(),
                "stepsCompleted": step_results.len(),
                "modelCalls": 0,
                "steps": step_results,
            }),
            dispatch_ms: 0.0,
            confirm_ms: 0.0,
        })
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
            | "extract"
            | "wait"
            | "assert"
            | "replay"
            | "spend"
            | "pay_preview"
            | "pay"
            | "pay_status"
            | "pay_reconcile"
            | "reset"
            | "latency"
            | "exit"
    )
}

fn static_error_code(code: &str) -> &'static str {
    match code {
        "MALFORMED_INPUT" => "MALFORMED_INPUT",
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
        "SECRET_NOT_FOUND" => "SECRET_NOT_FOUND",
        "SECRET_HOST_MISMATCH" => "SECRET_HOST_MISMATCH",
        "SECRET_ID_INVALID" => "SECRET_ID_INVALID",
        "SECRET_HOST_INVALID" => "SECRET_HOST_INVALID",
        "SECRET_VALUE_EMPTY" => "SECRET_VALUE_EMPTY",
        "SECRET_STORE_CORRUPT" => "SECRET_STORE_CORRUPT",
        "SECRET_TARGET_NOT_SENSITIVE" => "SECRET_TARGET_NOT_SENSITIVE",
        "BAD_SIGNATURE" => "BAD_SIGNATURE",
        "CALLER_MISMATCH" => "CALLER_MISMATCH",
        "HASH_MISMATCH" => "HASH_MISMATCH",
        "REVISION_MISMATCH" => "REVISION_MISMATCH",
        "EXPIRED" => "EXPIRED",
        "UNKNOWN_MANDATE" => "UNKNOWN_MANDATE",
        "PAY_AMOUNT_UNREADABLE" => "PAY_AMOUNT_UNREADABLE",
        "PAY_AMOUNT_INVALID" => "PAY_AMOUNT_INVALID",
        "PAY_CURRENCY_MISMATCH" => "PAY_CURRENCY_MISMATCH",
        "PAY_KEY_MISSING" => "PAY_KEY_MISSING",
        "PAY_KEY_PERMS" => "PAY_KEY_PERMS",
        "PAY_KEY_INVALID" => "PAY_KEY_INVALID",
        "PAY_KEY_EXISTS" => "PAY_KEY_EXISTS",
        "PAY_KEY_IO" => "PAY_KEY_IO",
        "PAY_JOURNAL_UNAVAILABLE" => "PAY_JOURNAL_UNAVAILABLE",
        "PAY_NOT_FOUND" => "PAY_NOT_FOUND",
        "PAY_UNKNOWN" => "PAY_UNKNOWN",
        "PAY_STILL_UNKNOWN" => "PAY_STILL_UNKNOWN",
        "PAY_MANDATE_CONSUMED" => "PAY_MANDATE_CONSUMED",
        "PAY_INVALID_TRANSITION" => "PAY_INVALID_TRANSITION",
        "PAY_EVIDENCE_REQUIRED" => "PAY_EVIDENCE_REQUIRED",
        "PAY_TARGET_UNREADABLE" => "PAY_TARGET_UNREADABLE",
        "PAY_MARKER_PREEXISTING" => "PAY_MARKER_PREEXISTING",
        _ => "INTERNAL_ERROR",
    }
}

fn map_cdp_error(cdp_code: &str, fallback: &'static str, message: &str) -> EngineError {
    let trimmed = cdp_code.trim();
    let code = match trimmed {
        "TIMEOUT" | "CDP_TIMEOUT" => "TIMEOUT",
        "BROWSER_LAUNCH_FAILED" => "BROWSER_LAUNCH_FAILED",
        "BROWSER_UNAVAILABLE" | "CDP_EOF" | "CDP_NO_SESSION" => "BROWSER_UNAVAILABLE",
        "SESSION_CLOSED" | "CDP_CLOSED" | "CDP_INTERRUPTED" => "SESSION_CLOSED",
        "NAVIGATION_FAILED" => "NAVIGATION_FAILED",
        _ => fallback,
    };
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

/// FETCH-01 document guard: may this Document URL load under the
/// bundle? The bundle store is re-read per document (expiry and
/// tampering stay fresh; documents are rare next to assets, which
/// are not paused). Fail-closed on every doubt: unparseable,
/// hostless (data:/file:/chrome-error:), missing/corrupt bundle,
/// unapproved or expired bundle, undeclared host. Only
/// about:blank (reset/initial) and blob: URLs whose inner origin
/// host is declared pass without a direct host.
fn bundle_document_guard(
    bundle_path: std::path::PathBuf,
    bundle_id: Option<String>,
) -> crate::cdp::FetchGuard {
    std::sync::Arc::new(move |url: &str| {
        let url = url.trim();
        if url == "about:blank" || url.starts_with("about:blank#") {
            return true;
        }
        let host = if let Some(inner) = url.strip_prefix("blob:") {
            host_from_url(inner)
        } else {
            host_from_url(url)
        };
        let Some(host) = host.filter(|h| !h.is_empty()) else {
            return false;
        };
        let Some(id) = bundle_id.as_deref() else {
            return false;
        };
        let Ok(bundles) = crate::bundle::load_bundles(&bundle_path) else {
            return false;
        };
        bundles
            .iter()
            .find(|b| b.id == id)
            .is_some_and(|b| b.host_declared(&host, crate::bundle::now_unix()).is_ok())
    })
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
        return Err(EngineError::new(
            if reason == "detached" {
                "STALE_REF"
            } else {
                "UNSUPPORTED_OP"
            },
            format!("Target cannot be filled ({})", reason),
        ));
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

fn sanitize_page_text(raw: &str, max_bytes: usize, collapse_ws: bool) -> (String, usize, bool) {
    let mut cleaned = String::with_capacity(raw.len().min(max_bytes + 64));
    for ch in raw.chars() {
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

    truncate_utf8(&normalized, max_bytes)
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
        assert_eq!(err.code, "BROWSER_LAUNCH_FAILED");
        assert!(err.message.contains("CHROME_NOT_FOUND"), "{}", err.message);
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
        assert_eq!(err.code, "BROWSER_LAUNCH_FAILED");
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
        assert_eq!(err.code, "BROWSER_LAUNCH_FAILED");
        assert!(err.message.contains("CHROME_NOT_FOUND"), "{}", err.message);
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
            }],
        };
        let mut bundle = Bundle::declare(manifest, now).unwrap();
        if approved {
            bundle.approve(now).unwrap();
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
        let guard = bundle_document_guard(engine.bundle_path.clone(), Some(id.clone()));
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
        let guard = bundle_document_guard(engine.bundle_path.clone(), Some("nope".into()));
        assert!(!guard("http://127.0.0.1/start"));
        let guard = bundle_document_guard(_dir.path().join("absent.jsonl"), Some(id));
        assert!(!guard("http://127.0.0.1/start"));
        // Unapproved bundle declares nothing yet.
        let (engine, _dir2, id) = gated_engine(false);
        let guard = bundle_document_guard(engine.bundle_path.clone(), Some(id));
        assert!(!guard("http://127.0.0.1/start"));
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
        // observe/api are not bundle-grantable actions. (replay is
        // exempt at the container level; its steps gate individually.)
        for op in ["observe", "api"] {
            let resp = engine.execute(&json!({"id":"1","op":op,"steps":[]}));
            assert_eq!(
                resp["error"]["code"], "BUNDLE_ACTION_NOT_ALLOWED",
                "op {op}"
            );
        }
    }

    #[test]
    fn spend_op_debits_envelope_and_rejects_over_cap() {
        let (mut engine, _dir, _id) = gated_engine(true);
        engine.current_host = Some("127.0.0.1".into());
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
            }],
        };
        let mut bundle = Bundle::declare(manifest, now).unwrap();
        bundle.approve(now).unwrap();
        let bundle_id = bundle.id.clone();
        let bundle_path = dir.path().join("bundles.jsonl");
        append_bundle(&bundle_path, &bundle).unwrap();
        // Signing key file (0600 hex).
        let key_path = dir.path().join("pay.key");
        let key_bytes: Vec<u8> = (0..32).map(|i| i as u8 + 1).collect();
        let hex: String = key_bytes.iter().map(|b| format!("{b:02x}")).collect();
        std::fs::write(&key_path, hex).unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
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
            crate::mandate::sign_mandate(
                &key_bytes,
                &crate::mandate::ActionMandate {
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
        engine.pay_key_path = key_path;
        engine.current_host = Some("127.0.0.1".into());
        let mandate_json = |s: &crate::mandate::SignedMandate| {
            json!({
                "id": s.mandate.id,
                "actionHash": s.mandate.action_hash,
                "revision": s.mandate.revision,
                "expiresUnix": s.mandate.expires_unix,
                "audience": s.mandate.audience,
                "signature": s.signature_hex,
            })
        };
        let pay_op = |s: &crate::mandate::SignedMandate| {
            json!({
                "id": "1", "op": "pay",
                "amountSelector": "#p", "currency": "INR",
                "targetSelector": "#pay", "confirmSelector": "#s",
                "confirmText": "OK", "mandate": mandate_json(s),
            })
        };
        // Confirmed replays its receipt with no Chrome, no page.
        let resp = engine.execute(&pay_op(&confirmed));
        assert_eq!(resp["ok"], true, "{resp}");
        assert_eq!(resp["result"]["replayed"], true);
        assert_eq!(resp["result"]["receipt"]["effectId"], "pay-pay-m-confirmed");
        assert!(engine.chrome.is_none());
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
                },
                Chunk {
                    title: "B".into(),
                    sites: vec!["b.example.com".into()],
                    actions: vec!["extract".into()],
                    budget_minor: None,
                },
            ],
        };
        let mut bundle = Bundle::declare(manifest, now).unwrap();
        bundle.approve(now).unwrap();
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
        let resp = engine.execute(&json!({
            "id":"3","op":"fill","selector":"#pw","secretRef":"bank-login"
        }));
        assert_eq!(resp["error"]["code"], "SECRET_HOST_MISMATCH", "{resp}");
        assert!(engine.chrome.is_none());
        // The value never appears in any response.
        assert!(!resp.to_string().contains("hunter2-value"));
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
