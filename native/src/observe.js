// OBSERVE-DEEP-01: rows deep hain -- open shadow roots, same-origin
// iframes aur canvas bhi, discover wali hi walk (opts.deep) se, taaki
// state-diff wahi dekhe jo discover dekhta hai. Closed shadow aur
// cross-origin iframe kabhi nahi. Phir bhi sirf numeric rows: no
// handles, names, text, field values or URLs.
// Har call par full deep collect: shadow/iframe ke andar ke mutation
// top-document MutationObserver ko dikhte hi nahi, isliye cached
// candidate list par incremental update "unchanged" jhooth bolta tha.
// Rows waise bhi har call recompute hote the; collect bounded hai
// (256 items, depth 8, 50000 visited, cap par truncated sach).
function(since, force) {
  if (!globalThis.__nxObserve) {
    const collect = (__COLLECT__);
    const nonce = Array.from(crypto.getRandomValues(new Uint32Array(4)), n=>n.toString(16).padStart(8,'0')).join('');
    let generation=0, previous, invalid=true;
    const observer=new MutationObserver(()=>{invalid=true});
    const opts={subtree:true,childList:true,attributes:true,characterData:true};
    observer.observe(document,opts);
    // Deep roots (shadow root / iframe document) pehli baar dikhte hi
    // observe karo, taaki rows mein na aane wala badlaav (text) bhi
    // generation bump kare. Row wala badlaav signature pakadta hai.
    const seenRoots=new WeakSet();
    for (const ev of ['input','change','reset','load','pageshow','focusin','focusout','resize','scroll'])
      addEventListener(ev,()=>{invalid=true},true);
    // Composed ancestor chain: parentElement, phir shadow host, phir
    // frameElement -- aria-hidden/inert/opacity boundary paar bhi
    // lagta hai, closest() wahan ruk jaata tha.
    const chainOf = el => {
      const chain=[];
      let node=el, isFrame=false;
      while (node) {
        chain.push([node,isFrame]);
        isFrame=false;
        if (node.parentElement) { node=node.parentElement; continue; }
        const root=node.getRootNode ? node.getRootNode() : null;
        if (root && root.host) { node=root.host; continue; }
        const view=node.ownerDocument && node.ownerDocument.defaultView;
        if (view && view.frameElement) { node=view.frameElement; isFrame=true; continue; }
        break;
      }
      return chain;
    };
    const styleOf = el => {
      const view=(el.ownerDocument && el.ownerDocument.defaultView) || window;
      return view.getComputedStyle(el);
    };
    globalThis.__nxObserve=(since,force)=>{
      observer.takeRecords();
      const candidates=collect({showHidden:true,deep:true,maxItems:256});
      for (const el of candidates) {
        const root=el.getRootNode ? el.getRootNode() : null;
        if (root && root!==document && !seenRoots.has(root)) {
          seenRoots.add(root);
          try { observer.observe(root,opts); } catch (_) {}
        }
      }
      // Property writes and stylesheet edits need not generate mutation records.
      const rows=[];
      for (const el of candidates.slice(0,256)) {
        const css=styleOf(el), r=el.getBoundingClientRect();
        // CANVAS-01 wala tiny-canvas shor observe mein bhi nahi
        // (1x1 tracking pixel); display:none canvas rect 0 hai, woh
        // row visible=0 ke saath bacha rahega.
        if (el.tagName==='CANVAS' &&
            ((r.width>0 && r.width<4) || (r.height>0 && r.height<4)))
          continue;
        const chain=chainOf(el);
        let visible=css.display!=='none' && css.visibility==='visible' &&
          !!(r.width||r.height);
        let ariaHidden=false;
        for (const [node,isFrame] of chain) {
          if (node.getAttribute &&
              (String(node.getAttribute('aria-hidden')||'').trim().toLowerCase()==='true' ||
               node.hasAttribute('inert')))
            ariaHidden=true;
          if (!visible) continue;
          const ncss=styleOf(node);
          // Group opacity koi descendant override nahi kar sakta;
          // visibility override kar sakta hai, isliye ancestor
          // visibility sirf frame boundary par lagti hai (andar ka
          // computed style frame element ko nahi dekhta).
          if (parseFloat(ncss.opacity)===0) visible=false;
          else if (isFrame) {
            const fr=node.getBoundingClientRect();
            if (ncss.display==='none' || ncss.visibility!=='visible' ||
                fr.width===0 || fr.height===0)
              visible=false;
          }
        }
        // INERT-01: modal dialog ke bahar ka hissa browser inert
        // karta hai bina attribute ke -- segment-start (el /
        // shadow host / frameElement) kisi dialog:modal ke andar
        // nahi toh inert flag. Ancestor par check nahi, warna
        // dialog ke andar ka control bhi flag ho jaata.
        {
          let seg=el, segStart=true;
          for (let depth=0; seg && depth<64; depth++) {
            if (segStart) {
              try {
                const root=seg.getRootNode ? seg.getRootNode() : null;
                if (root && root.nodeType===9) {
                  const modals=Array.from(root.querySelectorAll('dialog:modal'));
                  if (modals.length && !modals.some(m=>m.contains(seg)))
                    ariaHidden=true;
                }
              } catch (_) {}
              segStart=false;
            }
            if (seg.parentElement) { seg=seg.parentElement; continue; }
            const root=seg.getRootNode ? seg.getRootNode() : null;
            if (root && root.host) { seg=root.host; segStart=true; continue; }
            const view=seg.ownerDocument && seg.ownerDocument.defaultView;
            seg=view ? view.frameElement : null;
            segStart=true;
          }
        }
        const role=el.getAttribute('role');
        let focused=false;
        try { focused=el.matches(':focus'); } catch (_) {}
        rows.push([
          ['A','INPUT','BUTTON','SELECT','TEXTAREA','CANVAS'].indexOf(el.tagName),
          ['button','link','textbox','checkbox','radio'].indexOf(role),
          Number(visible),
          Number(el.matches(':disabled,[aria-disabled="true"]')),
          Number(el.matches(':checked,[aria-checked="true"]')),
          Number(el.matches('[readonly],[aria-readonly="true"]')),
          Number(ariaHidden),
          Number(focused)
        ]);
      }
      const signature=JSON.stringify(rows);
      if (invalid || signature!==previous) generation++;
      invalid=false; previous=signature;
      const revision=nonce+'-'+generation;
      if (!force && since===revision) return {revision,unchanged:true};
      return {revision,unchanged:false,rows,
        truncated:candidates.length>256 || Boolean(candidates.__nxIncomplete)};
    };
  }
  return globalThis.__nxObserve(since,force);
}
