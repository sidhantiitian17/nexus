async function() {
  const h=globalThis.__nxPage, node=this;
  const denied={ok:false,reason:"unavailable"};
  if (!node.isConnected) return {ok:false,reason:"detached"};
  if (!node.matches('textarea,input:is([type=text i],[type=search i],[type=url i],[type=tel i],[type=email i],:not([type]))')
      || h.isSecret(node) || node.matches('[autocomplete*="password" i],[autocomplete*="one-time-code" i]')) return denied;
  if (await h.checkStates(node,["visible","enabled","editable"])!=="ok") return denied;
  // Only accept a single box strictly inside an unclipped top-level viewport.
  // Anything complex goes through Browse's asynchronous viewportRatio.
  const simpleViewport = () => {
    if (window !== top || document.visibilityState !== "visible" ||
        node.getRootNode() !== document || node.getClientRects().length !== 1 ||
        !window.visualViewport || visualViewport.scale !== 1 ||
        visualViewport.offsetLeft || visualViewport.offsetTop) return false;
    const r=node.getBoundingClientRect();
    if (!(r.width>0 && r.height>0 && r.left>=1 && r.top>=1 &&
          r.right<Math.min(document.documentElement.clientWidth,visualViewport.width)-1 &&
          r.bottom<Math.min(document.documentElement.clientHeight,visualViewport.height)-1)) return false;
    for(let el=node;el;el=el.parentElement) {
      const s=getComputedStyle(el);
      if (el.shadowRoot || el.getAnimations().length || s.transform!=="none" ||
          s.translate!=="none" || s.rotate!=="none" || s.scale!=="none" ||
          s.clipPath!=="none" || s.clip!=="auto" || s.maskImage!=="none" ||
          s.contain!=="none" || s.contentVisibility!=="visible" ||
          (el!==node && (s.overflowX!=="visible" || s.overflowY!=="visible"))) return false;
    }
    return true;
  };
  if (!simpleViewport()) await h.scrollIntoView(node);
  const point=h.clickPoint(node);
  if (!point?.inViewport || h.hitTest(node,point.x,point.y)!=="done") return denied;
  if (await h.checkStates(node,["visible","enabled","editable"])!=="ok" || h.isSecret(node)) return denied;
  const hadText=node.value.length>0;
  // Only select ordinary text. Nexus sends the actual value via Input.insertText.
  if (h.fill(node,"")!=="needsinput" || !h.isFocused(node) || !node.isConnected ||
      h.isSecret(node) || node.disabled || node.readOnly) return denied;
  return {ok:true,hadText};
}
