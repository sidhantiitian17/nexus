function(opts) {
  const snapshot = globalThis.__nxPage.capture({
    interactive:true, compact:true, maxCandidates:2000, maxItems:opts.maxItems, depth:12
  });
  const nodes = [], metadata = [];
  let skipped = false;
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
    metadata.push({
      tag:node.localName, type:node.getAttribute("type")?.slice(0,64)||null,
      id:sensitive?null:node.id.slice(0,128)||null,
      role:String(entry.role||"").slice(0,64),
      name:sensitive || node.readOnly || node.isContentEditable ? "" : String(entry.name||"").slice(0,256),
      disabled:!!node.disabled||node.getAttribute("aria-disabled")==="true"
    });
  }
  nodes.__nxMeta = JSON.stringify({metadata, truncated:!!snapshot.truncated||skipped,url:location.href});
  return nodes;
}
