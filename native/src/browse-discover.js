function(opts) {
  const snapshot = globalThis.__nxPage.capture({
    interactive:true, compact:true, maxCandidates:2000, maxItems:opts.maxItems, depth:12
  });
  const nodes = [], metadata = [];
  let skipped = false;
  // DIFF-03 node identity (see JS_COLLECT_DISCOVER_META): stable
  // per-DOM-node token from an isolated-world WeakMap.
  const tokStore = globalThis.__nxNodeTokens ||
    (globalThis.__nxNodeTokens = { map: new WeakMap(), next: 1 });
  const tokOf = function(el) {
    let t = tokStore.map.get(el);
    if (t === undefined) { t = tokStore.next++; tokStore.map.set(el, t); }
    return t;
  };
  // REF-EFFECTIVE-DEST-01: effective destination, full length (see
  // JS_COLLECT_DISCOVER_META in engine.rs). Must stay identical to
  // the revalidate extraction or browse-issued refs false-positive.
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
  // T2 (audit 2026-12-19): never cut the element name (or title)
  // in-page; slicing before Rust redaction can split a mirrored
  // secret into a leaking fragment. Full up to the cap, dropped
  // entirely above it. Identical to discover/revalidate in
  // engine.rs. Re-audit: id/type/role are the same -- the old
  // 128/64-char cuts leaked a canary fragment the
  // same way, so they cap-and-drop too (null for id/type, ''
  // for role, matching their empty values). changed_fields in
  // engine.rs mirrors this cap for browse-issued refs.
  const nameValue = function(s) {
    return s.length > 8192 ? '' : s;
  };
  const fieldValue = function(s) {
    return s.length > 8192 ? null : s || null;
  };
  for (const entry of snapshot.entries) {
    // A semantic entry alone cannot confer action authority. Require an
    // unambiguous live CSS target in this document. Never return selectors.
    if (!entry.selector) continue;
    if (entry.iframe) { skipped = true; continue; }
    let list;
    try { list = document.querySelectorAll(entry.selector); }
    catch { skipped = true; continue; }
    if (list.length !== 1) { skipped = true; continue; }
    const node = list[0];
    const sensitive = node.matches('input[type=password i],[autocomplete*="password" i],[autocomplete*="one-time-code" i]');
    nodes.push(node);
    const hrefEl = node.closest ? node.closest('a[href]') : null;
    metadata.push({
      tag:node.localName, type:fieldValue(node.getAttribute("type")||""),
      id:sensitive?null:fieldValue(node.id),
      role:nameValue(String(entry.role||"")),
      name:sensitive || node.readOnly || node.isContentEditable ? "" : nameValue(String(entry.name||"")),
      disabled:!!node.disabled||node.getAttribute("aria-disabled")==="true",
      href:destValue(effectiveHref(hrefEl)),
      formaction:destValue(effectiveFormDest(node, node.localName)),
      tok:tokOf(node)
    });
  }
  nodes.__nxMeta = JSON.stringify({metadata, truncated:!!snapshot.truncated||skipped,url:location.href,title:nameValue(String(document.title||"")),focusIndex:nodes.indexOf(document.activeElement)});
  return nodes;
}
