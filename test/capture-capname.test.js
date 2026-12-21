// capName contract, executed — not string-checked.
//
// capture.js (vendored browse) must never cut an element name
// in-page before Rust redaction: slicing a mirrored secret splits
// it into a fragment the secret registry cannot recognise, and the
// fragment leaks. The contract is cap-and-drop: full name up to
// 8192 chars, dropped entirely above the cap. The Claude auditor
// mutant `capName = (v) => v.slice(0, 120)` survived every
// string-checking test; this test runs capture.js itself against a
// minimal fake DOM so that mutant turns it red.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import vm from 'node:vm';

const CAPTURE_SRC = fs.readFileSync(
  path.join(process.cwd(), 'native/vendor/browse/js/capture.js'),
  'utf8',
);

class Element {}
class ShadowRoot {}
const HTML_CLASSES = {};
for (const name of [
  'HTMLAnchorElement', 'HTMLButtonElement', 'HTMLDetailsElement',
  'HTMLDialogElement', 'HTMLFieldSetElement', 'HTMLImageElement',
  'HTMLInputElement', 'HTMLLIElement', 'HTMLOListElement',
  'HTMLSelectElement', 'HTMLSlotElement', 'HTMLTableElement',
  'HTMLTableRowElement', 'HTMLTextAreaElement', 'HTMLUListElement',
]) {
  HTML_CLASSES[name] = class extends Element {};
}

// Minimal selector support for the shapes capture.js asks about:
// comma lists of `tag`, `[attr]`, `[attr='v']`, `[attr^='v']`,
// `tag[attr='v']`, and `:scope > tag`. Anything else matches
// nothing, which is the safe direction for this fixture.
function matchesOne(el, selector) {
  const sel = selector.trim();
  if (!sel || sel.includes(':modal') || sel.includes(':not(')) return false;
  const scopeChild = sel.match(/^:scope\s*>\s*([a-z0-9-]+)$/i);
  if (scopeChild) return el.localName === scopeChild[1].toLowerCase();
  const m = sel.match(/^([a-z][a-z0-9-]*)?(\[([a-z-]+)(?:(\^?=)'([^']*)')?\])?$/i);
  if (!m) return false;
  const [, tag, , attr, op, value] = m;
  if (tag && el.localName !== tag.toLowerCase()) return false;
  if (attr) {
    const actual = el.getAttribute(attr);
    if (actual === null) return false;
    if (op === '=' && actual !== value) return false;
    if (op === '^=' && !actual.startsWith(value)) return false;
  }
  return Boolean(tag || attr);
}

function makeEl(localName, attrs = {}, text = '') {
  const cls = {
    button: HTML_CLASSES.HTMLButtonElement,
    a: HTML_CLASSES.HTMLAnchorElement,
    input: HTML_CLASSES.HTMLInputElement,
  }[localName] ?? Element;
  const el = new cls();
  el.localName = localName;
  el.tagName = localName.toUpperCase();
  el.children = [];
  el.childNodes = [];
  el.parentElement = null;
  el.shadowRoot = null;
  el.textContent = text;
  el.innerText = text;
  el.classList = [];
  el.labels = [];
  el.disabled = false;
  el.type = attrs.type ?? '';
  el.value = attrs.value ?? '';
  el.getAttribute = (n) => (n in attrs ? attrs[n] : null);
  el.hasAttribute = (n) => n in attrs;
  el.getBoundingClientRect = () => ({
    width: 120, height: 24, x: 0, y: 0, top: 0, left: 0, right: 120, bottom: 24,
  });
  el.getRootNode = () => documentStub;
  el.matches = (sel) => sel.split(',').some((s) => matchesOne(el, s));
  el.closest = (sel) => {
    let cur = el;
    while (cur) {
      if (cur.matches?.(sel)) return cur;
      cur = cur.parentElement;
    }
    return null;
  };
  el.contains = (other) => {
    let cur = other;
    while (cur) {
      if (cur === el) return true;
      cur = cur.parentElement;
    }
    return false;
  };
  el.querySelectorAll = (sel) => {
    const out = [];
    const visit = (node) => {
      for (const child of node.children) {
        if (child.matches(sel)) out.push(child);
        visit(child);
      }
    };
    visit(el);
    return out;
  };
  el.querySelector = (sel) => el.querySelectorAll(sel)[0] ?? null;
  Object.defineProperty(el, 'firstElementChild', {
    get: () => el.children[0] ?? null,
  });
  Object.defineProperty(el, 'nextElementSibling', {
    get: () => {
      if (!el.parentElement) return null;
      const sibs = el.parentElement.children;
      return sibs[sibs.indexOf(el) + 1] ?? null;
    },
  });
  return el;
}

function append(parent, child) {
  child.parentElement = parent;
  parent.children.push(child);
  return child;
}

let documentStub;

function runCapture(build) {
  const body = makeEl('body');
  const html = makeEl('html');
  append(html, body);
  documentStub = {
    body,
    documentElement: html,
    baseURI: 'http://127.0.0.1/',
    querySelectorAll: (sel) => html.querySelectorAll(sel),
    querySelector: (sel) => html.querySelector(sel),
    getElementById: (id) =>
      html.querySelectorAll('[id]').find((e) => e.getAttribute('id') === id) ?? null,
    createTreeWalker: () => ({ nextNode: () => null }),
    elementFromPoint: () => null,
  };
  build(body);
  const sandbox = {
    console,
    Element,
    ShadowRoot,
    ...HTML_CLASSES,
    document: documentStub,
    window: {
      getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1' }),
    },
    CSS: { escape: (v) => String(v).replace(/[^a-zA-Z0-9_-]/g, '\\$&') },
    NodeFilter: { FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3, SHOW_TEXT: 4 },
    performance: { now: () => 99999 },
    MutationObserver: class {},
    URL,
  };
  sandbox.globalThis = sandbox;
  vm.createContext(sandbox);
  vm.runInContext(CAPTURE_SRC, sandbox);
  return sandbox.capture({
    maxCandidates: 200,
    maxItems: 100,
    depth: 20,
    compact: true,
    interactive: false,
  });
}

const CANARY = 'CANARY_ZXQ9_SECRET_7741';

test('capture returns the full name crossing the old 120 cut, never a fragment', () => {
  // 100 chars padding + canary: the old in-page 120 cut kept the
  // first 20 canary chars, which Rust redaction cannot recognise.
  const label = `${'x'.repeat(100)}${CANARY}`;
  const out = runCapture((body) => {
    append(body, makeEl('button', { 'aria-label': label, id: 'b1' }, 'Go'));
  });
  const entry = out.entries.find((e) => e.role === 'button');
  assert.ok(entry, `button entry missing: ${JSON.stringify(out.entries)}`);
  assert.equal(
    entry.name,
    label,
    'capture must return the full name so Rust can redact the whole secret',
  );
});

test('capture drops names above the 8192 cap instead of slicing them', () => {
  const label = `${'y'.repeat(8200)}${CANARY}`;
  const out = runCapture((body) => {
    append(body, makeEl('button', { 'aria-label': label, id: 'b2' }, 'Go'));
  });
  for (const entry of out.entries) {
    assert.ok(
      !String(entry.name ?? '').includes(CANARY.slice(0, 8)),
      `over-cap name leaked a fragment: ${String(entry.name).slice(0, 80)}`,
    );
    assert.ok(
      String(entry.name ?? '').length <= 8192,
      'over-cap name must be dropped, not returned sliced',
    );
    // Dropped means the fallback (role) is used; a sliced prefix of
    // the padding would mean capName cut instead of dropping.
    assert.ok(
      !String(entry.name ?? '').includes('yyyy'),
      `over-cap name was sliced, not dropped: ${String(entry.name).slice(0, 80)}`,
    );
  }
});

test('collapsed navigation name is not cut in-page either', () => {
  // labelledName(navigation) went through a 100-char cut before the
  // fix; 110 padding + canary crosses both the old 100 cut and a
  // 120 slice mutant, keeping only a fragment either way.
  const label = `${'z'.repeat(110)}${CANARY}`;
  const out = runCapture((body) => {
    const nav = append(body, makeEl('nav', { 'aria-label': label }));
    append(nav, makeEl('a', { href: '/a' }, 'Alpha'));
    append(nav, makeEl('a', { href: '/b' }, 'Beta'));
  });
  const navEntry = out.entries.find((e) => e.role === 'navigation');
  assert.ok(navEntry, `navigation entry missing: ${JSON.stringify(out.entries)}`);
  assert.equal(
    navEntry.name,
    label,
    'collapsed navigation must return the full labelled name',
  );
});
