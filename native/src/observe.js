// Top-document light DOM only. No handles, names, text, field values or URLs.
function(since, force) {
  if (!globalThis.__nxObserve) {
    const collect = (__COLLECT__);
    const nonce = Array.from(crypto.getRandomValues(new Uint32Array(4)), n=>n.toString(16).padStart(8,'0')).join('');
    let generation=0, candidates, previous, full=true, invalid=true;
    const dirty=new Set();
    const mark = records => {
      for (const r of records) {
        invalid=true;
        if (r.type==='childList' || ['role','tabindex','href','type','contenteditable'].includes(r.attributeName)) {
          if (dirty.size>=64 || r.target===document) full=true;
          else dirty.add(r.target);
        }
      }
    };
    const observer=new MutationObserver(mark);
    observer.observe(document,{subtree:true,childList:true,attributes:true,characterData:true});
    for (const ev of ['input','change','reset','load','pageshow','focusin','focusout','resize','scroll'])
      addEventListener(ev,()=>{invalid=true},true);
    globalThis.__nxObserve=(since,force)=>{
      mark(observer.takeRecords());
      if (force || full || (dirty.size && candidates.length>256)) {
        candidates=collect({showHidden:true,maxItems:256});
        full=false;
      } else if (dirty.size) {
        const roots=[...dirty].filter(r=>r.getRootNode()===document);
        const next=new Set(candidates.filter(el=>el.getRootNode()===document && !roots.some(r=>r.contains(el))));
        for (const root of roots) {
          for (const el of collect({root,showHidden:true,maxItems:256})) next.add(el);
          if(next.size>256) break;
        }
        candidates=next.size>256 ? collect({showHidden:true,maxItems:256}) :
          [...next].sort((a,b)=>a===b?0:a.compareDocumentPosition(b)&4?-1:1);
      }
      // Property writes and stylesheet edits need not generate mutation records.
      const rows=[];
      for (const el of candidates.slice(0,256)) {
        const css=getComputedStyle(el), r=el.getBoundingClientRect();
        const role=el.getAttribute('role');
        rows.push([
          ['A','INPUT','BUTTON','SELECT','TEXTAREA'].indexOf(el.tagName),
          ['button','link','textbox','checkbox','radio'].indexOf(role),
          Number(css.display!=='none' && css.visibility==='visible' && !!(r.width||r.height)),
          Number(el.matches(':disabled,[aria-disabled="true"]')),
          Number(el.matches(':checked,[aria-checked="true"]')),
          Number(el.matches('[readonly],[aria-readonly="true"]')),
          Number(!!el.closest('[aria-hidden="true"],[inert]')),
          Number(document.activeElement===el)
        ]);
      }
      const signature=JSON.stringify(rows);
      if (invalid || signature!==previous || dirty.size) generation++;
      dirty.clear(); invalid=false; previous=signature;
      const revision=nonce+'-'+generation;
      if (!force && since===revision) return {revision,unchanged:true};
      return {revision,unchanged:false,rows,truncated:candidates.length>256};
    };
  }
  return globalThis.__nxObserve(since,force);
}
