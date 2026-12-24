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
  // CANARY-MATRIX-01: vendored capture ka name display:none /
  // visibility:hidden <label> se aa sakta hai -- woh visible label
  // nahi hai. Agar saare associated label hidden hain aur entry name
  // unhi ka text hai, toh revalidate wala fallback (placeholder /
  // canvas title / name) lagao, warna REF_CHANGED false-positive.
  // aria-label/aria-labelledby (sr-only a11y) kabhi nahi chhedo.
  // GEO-TEXT-01: geometry-ghost text -- far-above/far-left
  // document (top:-10000, translateY(-10000), fixed wahi)
  // ya transform scale se rect dim <1px jabki layout size
  // >=1px (scaleX(0)/scaleY(0)/scale(tiny), ancestor par
  // bhi; child rect wahi dikhata hai). Document coord =
  // rect + scroll, scroll ke baad asal text bacha rahe;
  // self/ancestor fixed ho toh viewport rect hi hisaab.
  // width:0/height:0 overflow-visible paint (layout 0)
  // ghost nahi. Must stay identical across discover /
  // meta / revalidate / browse / extract / assert / JS.
  const geoTextHidden = function(el, rect) {
    try {
      if (!rect) return false;
      if ((rect.width < 1 && (el.offsetWidth || 0) >= 1) ||
          (rect.height < 1 && (el.offsetHeight || 0) >= 1)) {
        let scaled = false;
        let sn = el;
        for (let d = 0; sn && d < 64; d++) {
          const sv = (sn.ownerDocument && sn.ownerDocument.defaultView) || window;
          const scs = sv && sv.getComputedStyle ? sv.getComputedStyle(sn) : null;
          if (scs && ((scs.transform && scs.transform !== 'none') ||
              (scs.scale && scs.scale !== 'none') ||
              (scs.zoom && parseFloat(scs.zoom) < 0.05))) { scaled = true; break; }
          if (sn.parentElement) { sn = sn.parentElement; continue; }
          const srn = sn.getRootNode ? sn.getRootNode() : null;
          if (srn && srn.host) { sn = srn.host; continue; }
          const sv2 = sn.ownerDocument && sn.ownerDocument.defaultView;
          sn = sv2 ? sv2.frameElement : null;
        }
        if (scaled) return true;
      }
      if (rect.right >= -100 && rect.bottom >= -100) return false;
      let node = el;
      for (let depth = 0; node && depth < 64; depth++) {
        const view = (node.ownerDocument && node.ownerDocument.defaultView) || window;
        const cs = view && view.getComputedStyle ? view.getComputedStyle(node) : null;
        if (cs && cs.position === 'fixed') {
          return rect.right < -100 || rect.bottom < -100;
        }
        if (node.parentElement) { node = node.parentElement; continue; }
        const rootNode = node.getRootNode ? node.getRootNode() : null;
        if (rootNode && rootNode.host) { node = rootNode.host; continue; }
        const v2 = node.ownerDocument && node.ownerDocument.defaultView;
        node = v2 ? v2.frameElement : null;
      }
      const view = (el.ownerDocument && el.ownerDocument.defaultView) || window;
      return rect.right + (view ? (view.scrollX || 0) : 0) < -100 ||
        rect.bottom + (view ? (view.scrollY || 0) : 0) < -100;
    } catch (_) { return false; }
  };
  // PAINT-TEXT-01: text-paint ghost -- same/near-colour camouflage,
  // semi-transparent fill, partial opacity (self/ancestor/filter),
  // -webkit-text-fill-color transparent/camo. Candidate wala hisaab
  // (TEXT-HIDDEN-01..04): alpha-blended fill (opacity product samet)
  // ka WCAG contrast effective background se < 1.25 aur max channel
  // delta <= 40 toh text padha hi nahi ja sakta. Unknown background
  // (gradient/image unknown/dark canvas) fail-open;
  // semi layer ancestor par composite (SEMI-GRADIENT-01).
  // background-clip:text, visible text-shadow/text-stroke rescue.
  // Descendant colour override apne computed style mein dikhta hai;
  // ancestor opacity cancel nahi ho sakta. Shape/border rescue yahan
  // nahi: woh candidate ko dikhata hai, text ko nahi. Must stay
  // identical across discover / meta / revalidate / browse /
  // extract / assert / JS.
  const paintCache = new WeakMap();
  const paintProdCache = new WeakMap();
  const paintBgCache = new WeakMap();
  const paintParentOf = function(node) {
    if (!node) return null;
    if (node.parentElement) return node.parentElement;
    try {
      const rn = node.getRootNode ? node.getRootNode() : null;
      if (rn && rn.host) return rn.host;
    } catch (_) {}
    try {
      const v = node.ownerDocument && node.ownerDocument.defaultView;
      return v ? v.frameElement : null;
    } catch (_) { return null; }
  };
  const paintStyleOf = function(node) {
    try {
      const view = (node.ownerDocument &&
        node.ownerDocument.defaultView) || window;
      return view && view.getComputedStyle ?
        view.getComputedStyle(node) : null;
    } catch (_) { return null; }
  };
  // COLORSPACE-01: modern colour functions (oklch/oklab/lab/lch/
  // color(display-p3|srgb|srgb-linear|rec2020)/hsl/hwb) ko sRGB
  // [r,g,b,a] mein badlo -- warna parse null hota tha aur camo
  // ghost fail-open leak hota tha (candidate + extract/label/
  // assert sab). Conversion CSS Color 4 matrices se, gamut ke
  // bahar clamp. Must stay identical across all copies.
  const paintParseColor = function(s) {
    if (!s) return null;
    const v = String(s).trim().toLowerCase();
    if (v === 'transparent') return [0, 0, 0, 0];
    const clamp255 = function(x) {
      return Math.round(Math.min(255, Math.max(0, x)));
    };
    const gamma = function(c) {
      return c <= 0.0031308 ? 12.92 * c :
        1.055 * Math.pow(c, 1 / 2.4) - 0.055;
    };
    const fromLinear = function(r, g, b, a) {
      return [clamp255(gamma(r) * 255), clamp255(gamma(g) * 255),
        clamp255(gamma(b) * 255), a];
    };
    const xyzToSrgb = function(x, y, z, a) {
      return fromLinear(
        3.2404542 * x - 1.5371385 * y - 0.4985314 * z,
        -0.9692660 * x + 1.8760108 * y + 0.0415560 * z,
        0.0556434 * x - 0.2040259 * y + 1.0572252 * z, a);
    };
    const num = function(tok, pctScale) {
      if (tok === 'none') return 0;
      let n = parseFloat(tok);
      if (!isFinite(n)) return null;
      if (tok.indexOf('%') !== -1) n = n / 100 * pctScale;
      return n;
    };
    const hue = function(tok) {
      if (tok === 'none') return 0;
      let n = parseFloat(tok);
      if (!isFinite(n)) return null;
      if (tok.indexOf('turn') !== -1) n = n * 360;
      else if (tok.indexOf('rad') !== -1) n = n * 180 / Math.PI;
      else if (tok.indexOf('grad') !== -1) n = n * 0.9;
      return n * Math.PI / 180;
    };
    const m = v.match(/^([a-z-]+)\(([^)]*)\)$/);
    if (!m) return null;
    const fn = m[1];
    const slash = m[2].split('/');
    const parts = slash[0].replace(/,/g, ' ').split(/\s+/)
      .filter(function(x) { return x.length > 0; });
    let alpha = 1;
    const alphaTok = slash.length > 1 ? slash[1].trim() :
      (parts.length > 3 && (fn === 'rgba' || fn === 'hsla') ?
        parts[3] : null);
    if (alphaTok !== null && alphaTok !== '') {
      alpha = num(alphaTok, 1);
      if (alpha === null) return null;
    }
    if (fn === 'rgb' || fn === 'rgba') {
      if (parts.length < 3) return null;
      const out = [];
      for (let i = 0; i < 3; i++) {
        const n = num(parts[i], 255);
        if (n === null) return null;
        out.push(clamp255(n));
      }
      out.push(alpha);
      return out;
    }
    if (fn === 'hsl' || fn === 'hsla' || fn === 'hwb') {
      if (parts.length < 3) return null;
      const h = hue(parts[0]);
      const s1 = num(parts[1], 1);
      const s2 = num(parts[2], 1);
      if (h === null || s1 === null || s2 === null) return null;
      let r, g, b;
      if (fn === 'hwb') {
        const pure = [0, 1, 2].map(function(i) {
          const k = (i * 4 + ((h * 180 / Math.PI) % 360 + 360) % 360 / 30) % 12;
          return 0.5 - 0.5 * Math.max(-1, Math.min(k - 3, 9 - k, 1));
        });
        const w = Math.min(1, Math.max(0, s1));
        const bl = Math.min(1, Math.max(0, s2));
        if (w + bl >= 1) {
          const grey = w / (w + bl);
          r = g = b = grey;
        } else {
          r = pure[0] * (1 - w - bl) + w;
          g = pure[1] * (1 - w - bl) + w;
          b = pure[2] * (1 - w - bl) + w;
        }
      } else {
        const sat = Math.min(1, Math.max(0, s1));
        const li = Math.min(1, Math.max(0, s2));
        const a2 = sat * Math.min(li, 1 - li);
        const f = function(n) {
          const k = (n + ((h * 180 / Math.PI) % 360 + 360) % 360 / 30) % 12;
          return li - a2 * Math.max(-1, Math.min(k - 3, 9 - k, 1));
        };
        r = f(0); g = f(8); b = f(4);
      }
      return [clamp255(r * 255), clamp255(g * 255),
        clamp255(b * 255), alpha];
    }
    if (fn === 'oklch' || fn === 'oklab') {
      if (parts.length < 3) return null;
      const L = num(parts[0], 1);
      let oa, ob;
      if (fn === 'oklch') {
        const C = num(parts[1], 0.4);
        const H = hue(parts[2]);
        if (C === null || H === null) return null;
        oa = C * Math.cos(H); ob = C * Math.sin(H);
      } else {
        oa = num(parts[1], 0.4); ob = num(parts[2], 0.4);
      }
      if (L === null || oa === null || ob === null) return null;
      const l = Math.pow(L + 0.3963377774 * oa + 0.2158037573 * ob, 3);
      const mm = Math.pow(L - 0.1055613458 * oa - 0.0638541728 * ob, 3);
      const ss = Math.pow(L - 0.0894841775 * oa - 1.2914855480 * ob, 3);
      return fromLinear(
        4.0767416621 * l - 3.3077115913 * mm + 0.2309699292 * ss,
        -1.2684380046 * l + 2.6097574011 * mm - 0.3413193965 * ss,
        -0.0041960863 * l - 0.7034186147 * mm + 1.7076147010 * ss,
        alpha);
    }
    if (fn === 'lab' || fn === 'lch') {
      if (parts.length < 3) return null;
      const L = num(parts[0], 100);
      let la, lb;
      if (fn === 'lch') {
        const C = num(parts[1], 150);
        const H = hue(parts[2]);
        if (C === null || H === null) return null;
        la = C * Math.cos(H); lb = C * Math.sin(H);
      } else {
        la = num(parts[1], 125); lb = num(parts[2], 125);
      }
      if (L === null || la === null || lb === null) return null;
      const fy = (L + 16) / 116;
      const fx = fy + la / 500;
      const fz = fy - lb / 200;
      const finv = function(t) {
        return t > 6 / 29 ? t * t * t :
          3 * (6 / 29) * (6 / 29) * (t - 16 / 116);
      };
      const x50 = 0.96422 * finv(fx);
      const y50 = finv(fy);
      const z50 = 0.82521 * finv(fz);
      return xyzToSrgb(
        0.9555766 * x50 - 0.0230393 * y50 + 0.0631636 * z50,
        -0.0282895 * x50 + 1.0099416 * y50 + 0.0210077 * z50,
        0.0122982 * x50 - 0.0204830 * y50 + 1.3299098 * z50,
        alpha);
    }
    if (fn === 'color') {
      if (parts.length < 4) return null;
      const space = parts[0];
      const c = [num(parts[1], 1), num(parts[2], 1), num(parts[3], 1)];
      if (c[0] === null || c[1] === null || c[2] === null) return null;
      if (space === 'srgb') {
        return [clamp255(c[0] * 255), clamp255(c[1] * 255),
          clamp255(c[2] * 255), alpha];
      }
      if (space === 'srgb-linear') {
        return fromLinear(c[0], c[1], c[2], alpha);
      }
      const degamma = function(x) {
        return x <= 0.04045 ? x / 12.92 :
          Math.pow((x + 0.055) / 1.055, 2.4);
      };
      if (space === 'display-p3') {
        const r = degamma(c[0]), g = degamma(c[1]), b = degamma(c[2]);
        return xyzToSrgb(
          0.4865709486 * r + 0.2656676932 * g + 0.1982172852 * b,
          0.2289745641 * r + 0.6917385218 * g + 0.0792869141 * b,
          0.0451133819 * g + 1.0439443689 * b, alpha);
      }
      if (space === 'rec2020') {
        const dg = function(x) {
          const ax = Math.abs(x);
          const lin = ax < 0.081 ? ax / 4.5 :
            Math.pow((ax + 0.099) / 1.099, 1 / 0.45);
          return x < 0 ? -lin : lin;
        };
        const r = dg(c[0]), g = dg(c[1]), b = dg(c[2]);
        return xyzToSrgb(
          0.6369580483 * r + 0.1446169036 * g + 0.1688809752 * b,
          0.2627002120 * r + 0.6779980715 * g + 0.0593017165 * b,
          0.0280726930 * g + 1.0609850577 * b, alpha);
      }
      // COLORSPACE-02: color(a98-rgb|prophoto-rgb|xyz|xyz-d50|
      // xyz-d65) bhi CSS Color 4 se -- Chrome computed style
      // mein inhe waisa hi rakhta hai (xyz -> xyz-d65), parse
      // null par camo ghost fail-open leak hota tha.
      if (space === 'xyz' || space === 'xyz-d65') {
        return xyzToSrgb(c[0], c[1], c[2], alpha);
      }
      if (space === 'xyz-d50') {
        return xyzToSrgb(
          0.9555766 * c[0] - 0.0230393 * c[1] + 0.0631636 * c[2],
          -0.0282895 * c[0] + 1.0099416 * c[1] + 0.0210077 * c[2],
          0.0122982 * c[0] - 0.0204830 * c[1] + 1.3299098 * c[2],
          alpha);
      }
      if (space === 'a98-rgb') {
        const dg98 = function(x) {
          return (x < 0 ? -1 : 1) * Math.pow(Math.abs(x), 563 / 256);
        };
        const r = dg98(c[0]), g = dg98(c[1]), b = dg98(c[2]);
        return xyzToSrgb(
          0.5766690429 * r + 0.1855582379 * g + 0.1882286462 * b,
          0.2973449753 * r + 0.6273635663 * g + 0.0752914585 * b,
          0.0270313614 * r + 0.0706888525 * g + 0.9913375368 * b,
          alpha);
      }
      if (space === 'prophoto-rgb') {
        const dgpp = function(x) {
          return Math.abs(x) <= 0.03125 ? x / 16 :
            (x < 0 ? -1 : 1) * Math.pow(Math.abs(x), 1.8);
        };
        const r = dgpp(c[0]), g = dgpp(c[1]), b = dgpp(c[2]);
        const x50 = 0.7977667167 * r + 0.1351816932 * g +
          0.0313473496 * b;
        const y50 = 0.2880748285 * r + 0.7118352343 * g +
          0.0000856539 * b;
        const z50 = 0.8251651007 * b;
        return xyzToSrgb(
          0.9555766 * x50 - 0.0230393 * y50 + 0.0631636 * z50,
          -0.0282895 * x50 + 1.0099416 * y50 + 0.0210077 * z50,
          0.0122982 * x50 - 0.0204830 * y50 + 1.3299098 * z50,
          alpha);
      }
      return null;
    }
    return null;
  };
  const paintGhostColor = function(fg, bg) {
    if (!fg || !bg) return false;
    if (fg.lo || bg.lo) {
      const corners = function(c, alpha) {
        if (!c.lo) return [c];
        const out = [];
        for (let i = 0; i < 8; i++) out.push([
          (i & 1) ? c.hi[0] : c.lo[0],
          (i & 2) ? c.hi[1] : c.lo[1],
          (i & 4) ? c.hi[2] : c.lo[2], alpha]);
        return out;
      };
      const fgs = corners(fg, fg.lo ? fg.hi[3] : fg[3]);
      const bgs = corners(bg, bg[3]);
      for (let i = 0; i < fgs.length; i++) {
        for (let j = 0; j < bgs.length; j++) {
          if (!paintGhostColor(fgs[i], bgs[j])) return false;
        }
      }
      return true;
    }
    const a = Math.min(1, Math.max(0, fg[3]));
    const eff = [0, 1, 2].map(function(i) {
      return fg[i] * a + bg[i] * (1 - a);
    });
    for (let i = 0; i < 3; i++) {
      if (Math.abs(eff[i] - bg[i]) > 40) return false;
    }
    const lum = function(c) {
      const f = function(v) {
        v = v / 255;
        return v <= 0.03928 ? v / 12.92 :
          Math.pow((v + 0.055) / 1.055, 2.4);
      };
      return 0.2126 * f(c[0]) + 0.7152 * f(c[1]) +
        0.0722 * f(c[2]);
    };
    const le = lum(eff);
    const lb = lum(bg);
    const hi = Math.max(le, lb);
    const lo = Math.min(le, lb);
    return (hi + 0.05) / (lo + 0.05) < 1.25;
  };
  const paintOpacityProduct = function(el) {
    const chain = [];
    let node = el;
    let prod = 1;
    for (let depth = 0; depth < 64 && node; depth++) {
      const hit = paintProdCache.get(node);
      if (hit !== undefined) { prod = hit; break; }
      chain.push(node);
      node = paintParentOf(node);
      if (!node) prod = 1;
    }
    for (let i = chain.length - 1; i >= 0; i--) {
      const cs = paintStyleOf(chain[i]);
      let own = 1;
      if (cs) {
        const o = parseFloat(cs.opacity);
        if (isFinite(o)) own *= Math.min(1, Math.max(0, o));
        const f = String(cs.filter || 'none').trim().toLowerCase();
        if (f && f !== 'none' && f.indexOf('url(') === -1) {
          const re = /opacity\(\s*([0-9]*\.?[0-9]+)(%?)\s*\)/g;
          let m;
          while ((m = re.exec(f)) !== null) {
            let v = parseFloat(m[1]);
            if (isFinite(v)) {
              if (m[2] === '%') v = v / 100;
              own *= Math.min(1, Math.max(0, v));
            }
          }
        }
      }
      prod = own * prod;
      paintProdCache.set(chain[i], prod);
    }
    return paintProdCache.get(el);
  };
  // GRADIENT-BG-01: solid/near-solid gradient asal mein ek hi
  // rang hai -- har layer gradient ho aur saare stops ek dusre
  // se <=8 channel / <=0.02 alpha ke andar hon toh effective
  // background wahi rang hai (backgroundColor par composite
  // samet, upar wali opaque layer neeche wali ko dhak deti
  // hai). Transparent gradient ignore (false); asal multi-
  // colour gradient, url()/image-set, chhota background-size
  // ya unparseable stop unknown (null) -- fail-open.
  const paintSolidGradientBg = function(cs, el) {
      // GHOST-GRADIENT-IMAGE-01: background ek rang nahi, rang-
      // range hai. Multi-colour gradient / solid data-SVG /
      // image-set / cross-fade ke saare sambhav rang lo/hi mein;
      // ghost tabhi jab text range ke har kone par camo ho
      // (ghostColor range-aware hai). Partial patch (chhota
      // no-repeat size) alpha-lo 0 ke saath aata hai, taaki
      // patch ke bahar wala ancestor rang bhi range mein rahe --
      // readable surround par text bacha rahega. Unknown image/
      // unparseable stop ab bhi null fail-open.
      try {
        const img = String((cs && cs.backgroundImage) || 'none').trim();
        if (!img || img === 'none') return false;
        const splitTop = function(s) {
          const out = [];
          let depth = 0, start = 0, quote = '';
          for (let p = 0; p < s.length; p++) {
            const ch = s[p];
            if (quote) {
              if (ch === quote && s[p - 1] !== '\\') quote = '';
            } else if (ch === '"' || ch === "'") quote = ch;
            else if (ch === '(') depth++;
            else if (ch === ')') depth--;
            else if (ch === ',' && depth === 0) {
              out.push(s.slice(start, p));
              start = p + 1;
            }
          }
          out.push(s.slice(start));
          return out;
        };
        const mkRange = function(lo, hi) {
          const r = [(lo[0] + hi[0]) / 2, (lo[1] + hi[1]) / 2,
            (lo[2] + hi[2]) / 2, (lo[3] + hi[3]) / 2];
          r.lo = lo.slice();
          r.hi = hi.slice();
          return r;
        };
        const solidRange = function(c) { return mkRange(c, c); };
        const unionRange = function(a, b) {
          if (!a) return b;
          if (!b) return a;
          const lo = [], hi = [];
          for (let i = 0; i < 4; i++) {
            lo.push(Math.min(a.lo[i], b.lo[i]));
            hi.push(Math.max(a.hi[i], b.hi[i]));
          }
          return mkRange(lo, hi);
        };
        const overRange = function(top, under) {
          if (!under) return top;
          if (top.lo[3] >= 1) return top;
          const lo = [255, 255, 255, 1];
          const hi = [0, 0, 0, 0];
          for (let ch = 0; ch < 3; ch++) {
            const tv = [top.lo[ch], top.hi[ch]];
            const ta = [top.lo[3], top.hi[3]];
            const uv = [under.lo[ch], under.hi[ch]];
            const ua = [under.lo[3], under.hi[3]];
            for (let i = 0; i < 2; i++) for (let j = 0; j < 2; j++)
            for (let k = 0; k < 2; k++) for (let l = 0; l < 2; l++) {
              const a = ta[j] + (1 - ta[j]) * ua[l];
              const v = a > 0 ?
                (tv[i] * ta[j] + uv[k] * ua[l] * (1 - ta[j])) / a : 0;
              if (v < lo[ch]) lo[ch] = v;
              if (v > hi[ch]) hi[ch] = v;
            }
          }
          lo[3] = top.lo[3] + (1 - top.lo[3]) * under.lo[3];
          hi[3] = top.hi[3] + (1 - top.hi[3]) * under.hi[3];
          return mkRange(lo, hi);
        };
        const named = {white:[255,255,255,1],black:[0,0,0,1],
          red:[255,0,0,1],green:[0,128,0,1],blue:[0,0,255,1],
          yellow:[255,255,0,1],gray:[128,128,128,1],
          grey:[128,128,128,1],silver:[192,192,192,1],
          maroon:[128,0,0,1],purple:[128,0,128,1],
          fuchsia:[255,0,255,1],lime:[0,255,0,1],
          olive:[128,128,0,1],navy:[0,0,128,1],
          teal:[0,128,128,1],aqua:[0,255,255,1],
          orange:[255,165,0,1],transparent:[0,0,0,0]};
        const anyColor = function(tok) {
          const t = String(tok).trim().toLowerCase();
          if (named[t]) return named[t].slice();
          if (t[0] === '#') {
            let h = t.slice(1);
            if (h.length === 3 || h.length === 4) {
              h = h.split('').map(function(x) { return x + x; }).join('');
            }
            if (h.length !== 6 && h.length !== 8) return null;
            return [parseInt(h.slice(0, 2), 16),
              parseInt(h.slice(2, 4), 16),
              parseInt(h.slice(4, 6), 16),
              h.length === 8 ? parseInt(h.slice(6, 8), 16) / 255 : 1];
          }
          return paintParseColor(t);
        };
        const svgRange = function(url) {
          // GHOST-SVG-MULTI-01: deterministic data-SVG ke saare shape
          // paints (multi rect/circle/path..., gradient-fill stops,
          // default kala fill, stroke) ka union rang-range; rect
          // coverage (halves/viewBox-full samet) se alpha-lo, warna
          // alpha-lo 0 taaki partial patch ke bahar ancestor rang
          // range mein rahe. Script/image/use/pattern/filter/mask/
          // style/class/g-inheritance/currentColor/var unknown
          // (null) -- fail-open, readable mix bacha rahega.
          try {
            const m = url.match(/^data:image\/svg\+xml(?:;charset=[^;,]+)?(?:;base64)?,([\s\S]*)$/i);
            if (!m) return null;
            let svg = m[1];
            if (/^[\s\S]{0,56};base64,/i.test(url)) {
              svg = atob(svg.replace(/\s/g, ''));
            } else {
              svg = decodeURIComponent(svg);
            }
            if (/<\s*(script|image|use|foreignObject|pattern|filter|mask|animate|style|a)\b/i.test(svg)) return null;
            const svgTag = (svg.match(/<svg\b[^>]*>/i) || [''])[0];
            if (/\b(style|class)\s*=/i.test(svgTag)) return null;
            if (/<g\b[^>]*\b(fill|stroke|style|class|opacity)\s*=/i.test(svg)) return null;
            const attr = function(tag, name) {
              const am = tag.match(new RegExp(name + '\\s*=\\s*["\']([^"\']*)["\']', 'i'));
              return am ? am[1].trim() : null;
            };
            const styleVal = function(tag, name) {
              const style = attr(tag, 'style') || '';
              const sm = style.match(new RegExp('(?:^|;)\\s*' + name + '\\s*:\\s*([^;]+)', 'i'));
              return sm ? sm[1].trim() : null;
            };
            const pick = function(tag, name) {
              const v = styleVal(tag, name);
              return v !== null ? v : attr(tag, name);
            };
            const opOf = function(tag, name) {
              const v = pick(tag, name);
              if (v === null) return 1;
              const n = parseFloat(v);
              if (!isFinite(n)) return -1;
              return Math.min(1, Math.max(0, /%$/.test(v) ? n / 100 : n));
            };
            const paint = function(value, mul) {
              // Rangon ki list, [] = paint nahi, null = unknown.
              if (value === null) value = 'black';
              const v = String(value).trim();
              if (/^none$/i.test(v)) return [];
              if (/var\(|currentColor/i.test(v)) return null;
              const um = v.match(/^url\(\s*['"]?#([A-Za-z0-9_.:-]+)['"]?\s*\)$/i);
              if (um) {
                const gre = new RegExp(
                  '<(?:linear|radial)Gradient\\b[^>]*\\bid\\s*=\\s*["\']' +
                  um[1] + '["\'][^>]*>([\\s\\S]*?)</(?:linear|radial)Gradient>', 'i');
                const gm = svg.match(gre);
                if (!gm || /\bhref\s*=/i.test(gm[0].slice(0, gm[0].indexOf('>')))) return null;
                const stops = gm[1].match(/<stop\b[^>]*>/gi) || [];
                if (!stops.length) return null;
                const out = [];
                for (let i = 0; i < stops.length; i++) {
                  if (/\bclass\s*=/i.test(stops[i])) return null;
                  const so = opOf(stops[i], 'stop-opacity');
                  if (so < 0) return null;
                  const sc = paint(pick(stops[i], 'stop-color'), mul * so);
                  if (!sc || sc.length !== 1) return null;
                  out.push(sc[0]);
                }
                return out;
              }
              if (/^url\(/i.test(v)) return null;
              const c = anyColor(v);
              if (!c) return null;
              c[3] *= mul;
              return [c];
            };
            const vb = (attr(svgTag, 'viewBox') || '').split(/[\s,]+/)
              .map(parseFloat);
            const hasVb = vb.length === 4 && vb.every(isFinite) &&
              vb[2] > 0 && vb[3] > 0;
            const shapes = svg.match(
              /<(rect|circle|ellipse|path|polygon|polyline|line|text)\b[^>]*>/gi) || [];
            if (!shapes.length) return false;
            if (shapes.length > 256) return null;
            let acc = null;
            const covRects = [];
            for (let i = 0; i < shapes.length; i++) {
              const tag = shapes[i];
              const kind = (tag.match(/^<([a-z]+)/i) || [])[1].toLowerCase();
              if (/\bclass\s*=/i.test(tag)) return null;
              const style = attr(tag, 'style') || '';
              if (/var\(/i.test(style)) return null;
              if (/display\s*:\s*none/i.test(style) ||
                  /visibility\s*:\s*(hidden|collapse)/i.test(style) ||
                  /^(hidden|collapse)$/i.test(pick(tag, 'visibility') || '')) {
                continue;
              }
              const op = opOf(tag, 'opacity');
              const fo = opOf(tag, 'fill-opacity');
              const so = opOf(tag, 'stroke-opacity');
              if (op < 0 || fo < 0 || so < 0) return null;
              const fills = paint(pick(tag, 'fill'), op * fo);
              if (fills === null) return null;
              let colors = fills.slice();
              const stroke = pick(tag, 'stroke');
              if (stroke !== null) {
                const sc = paint(stroke, op * so);
                if (sc === null) return null;
                colors = colors.concat(sc);
              }
              for (let j = 0; j < colors.length; j++) {
                acc = unionRange(acc, solidRange(colors[j]));
              }
              // Rect coverage: geometry % ya viewBox units mein ho,
              // transform/clip/rounded na ho, tabhi alpha-lo ka daava.
              if (kind === 'rect' && fills.length &&
                  !/\b(transform|clip-path|mask)\s*=/i.test(tag) &&
                  !(parseFloat(attr(tag, 'rx')) > 0) &&
                  !(parseFloat(attr(tag, 'ry')) > 0)) {
                const axis = function(v, origin, span) {
                  if (v === null) return null;
                  const t = String(v).trim();
                  const n = parseFloat(t);
                  if (!isFinite(n)) return null;
                  if (n === 0) return 0;
                  if (/%$/.test(t)) return n;
                  if (/^-?[0-9.]+(px)?$/i.test(t) && hasVb) {
                    return (n - origin) / span * 100;
                  }
                  return null;
                };
                const x = axis(attr(tag, 'x') || '0', vb[0], vb[2]);
                const y = axis(attr(tag, 'y') || '0', vb[1], vb[3]);
                const w = axis(attr(tag, 'width'), 0, vb[2]);
                const h = axis(attr(tag, 'height'), 0, vb[3]);
                // width/height % wahi hai; units mein span se % banta
                // hai lekin origin ghataana galat hoga -- axis() width
                // par origin 0 deta hai, isliye w/h seedha % hai.
                if (x !== null && y !== null && w !== null && h !== null &&
                    w > 0 && h > 0) {
                  let minA = 1;
                  for (let j = 0; j < fills.length; j++) {
                    if (fills[j][3] < minA) minA = fills[j][3];
                  }
                  covRects.push([x, y, x + w, y + h, minA]);
                }
              }
            }
            if (!acc) return false;
            let coverAlpha = 0;
            if (covRects.length) {
              const xs = [0, 100], ys = [0, 100];
              for (let i = 0; i < covRects.length; i++) {
                xs.push(Math.max(0, Math.min(100, covRects[i][0])));
                xs.push(Math.max(0, Math.min(100, covRects[i][2])));
                ys.push(Math.max(0, Math.min(100, covRects[i][1])));
                ys.push(Math.max(0, Math.min(100, covRects[i][3])));
              }
              const uniq = function(a) {
                return a.sort(function(p, q) { return p - q; })
                  .filter(function(v, i, arr) { return i === 0 || v !== arr[i - 1]; });
              };
              const ux = uniq(xs), uy = uniq(ys);
              if ((ux.length - 1) * (uy.length - 1) <= 4096) {
                coverAlpha = 1;
                for (let xi = 0; xi + 1 < ux.length && coverAlpha > 0; xi++) {
                  for (let yi = 0; yi + 1 < uy.length; yi++) {
                    const cx = (ux[xi] + ux[xi + 1]) / 2;
                    const cy = (uy[yi] + uy[yi + 1]) / 2;
                    let best = 0;
                    for (let i = 0; i < covRects.length; i++) {
                      const r = covRects[i];
                      if (cx >= r[0] && cx <= r[2] && cy >= r[1] &&
                          cy <= r[3] && r[4] > best) best = r[4];
                    }
                    if (best < coverAlpha) coverAlpha = best;
                    if (coverAlpha === 0) break;
                  }
                }
              }
            }
            if (coverAlpha > 0 && hasVb) {
              // viewBox letterbox (preserveAspectRatio meet) par
              // viewport ke bahar transparent band rehta hai; aspect
              // match ya background-size cover ho tabhi daava rakho.
              const par = (attr(svgTag, 'preserveAspectRatio') || '')
                .trim().toLowerCase();
              const bgSize = String((cs && cs.backgroundSize) || '');
              if (par !== 'none' && !/\bcover\b/.test(bgSize)) {
                let okAspect = false;
                try {
                  if (el && el.getBoundingClientRect) {
                    const r = el.getBoundingClientRect();
                    if (r.width > 0 && r.height > 0) {
                      okAspect = Math.abs(
                        (r.width / r.height) / (vb[2] / vb[3]) - 1) < 0.02;
                    }
                  }
                } catch (_) {}
                if (!okAspect) coverAlpha = 0;
              }
            }
            acc.svgFill = !/<svg\b[^>]*\b(width|height)\s*=/i.test(svg);
            acc.lo[3] = coverAlpha;
            if (coverAlpha > acc.hi[3]) acc.hi[3] = coverAlpha;
            return acc;
          } catch (_) { return null; }
        };
        const layerRange = function(t) {
          t = t.trim();
          if (!t || t === 'none') return false;
          let m = t.match(/^(?:-webkit-)?image-set\(([\s\S]*)\)$/i);
          if (m) {
            const cands = splitTop(m[1]);
            let acc = null;
            for (let i = 0; i < cands.length; i++) {
              let cand = cands[i].trim()
                .replace(/\s+(?:[0-9.]+(?:x|dppx|dpi|dpcm)|type\([^)]*\))\s*$/i, '')
                .replace(/\s+type\([^)]*\)\s*$/i, '')
                .replace(/\s+[0-9.]+(?:x|dppx|dpi|dpcm)\s*$/i, '')
                .trim();
              if (/^["']/.test(cand)) cand = 'url(' + cand + ')';
              const r = layerRange(cand);
              if (r === null) return null;
              if (r) acc = unionRange(acc, r);
            }
            return acc || null;
          }
          m = t.match(/^-webkit-cross-fade\(([\s\S]*)\)$/i);
          if (m) {
            const parts = splitTop(m[1]);
            if (parts.length < 2) return null;
            const a = layerRange(parts[0]);
            const b = layerRange(parts[1]);
            if (!a || !b) return null;
            return unionRange(a, b);
          }
          m = t.match(/^url\(\s*(?:"([^"]*)"|'([^']*)'|([^)]*))\s*\)$/i);
          if (m) return svgRange((m[1] || m[2] || m[3] || '').trim());
          m = t.match(/^(?:repeating-)?(?:linear|radial|conic)-gradient\(([\s\S]*)\)$/i);
          if (!m) return null;
          if (/color-mix\(|var\(|env\(/i.test(m[1])) return null;
          const toks = m[1].match(/(?:rgba?|hsla?|hwb|oklch|oklab|lab|lch|color)\([^()]*\)|#[0-9a-f]{3,8}\b|\btransparent\b/gi) || [];
          if (!toks.length) return null;
          const lo = [255, 255, 255, 1];
          const hi = [0, 0, 0, 0];
          for (let ti = 0; ti < toks.length; ti++) {
            const c = anyColor(toks[ti]);
            if (!c) return null;
            for (let ch = 0; ch < 4; ch++) {
              if (c[ch] < lo[ch]) lo[ch] = c[ch];
              if (c[ch] > hi[ch]) hi[ch] = c[ch];
            }
          }
          const r = mkRange(lo, hi);
          r.isGradient = true;
          return r;
        };
        const listAt = function(s, i) {
          const parts = splitTop(String(s || ''));
          return (parts[i % parts.length] || '').trim().toLowerCase();
        };
        const covers = function(li, range) {
          const size = listAt(cs.backgroundSize || 'auto', li);
          const repeat = listAt(cs.backgroundRepeat || 'repeat', li);
          const pos = listAt(cs.backgroundPosition || '0% 0%', li);
          const rt = repeat.split(/\s+/);
          let repX = false, repY = false;
          if (repeat === 'repeat' || repeat === 'space' ||
              repeat === 'round') { repX = repY = true; }
          else if (repeat === 'repeat-x') repX = true;
          else if (repeat === 'repeat-y') repY = true;
          else if (rt.length === 2) {
            repX = rt[0] !== 'no-repeat';
            repY = rt[1] !== 'no-repeat';
          } else if (repeat !== 'no-repeat') return null;
          if (size === 'cover') return true;
          if (size === 'contain' && range.isGradient) return true;
          let areaW = 0, areaH = 0;
          if (el && el.getBoundingClientRect) {
            const rect = el.getBoundingClientRect();
            areaW = rect.width;
            areaH = rect.height;
            const origin = listAt(cs.backgroundOrigin || 'padding-box', li);
            if (origin === 'padding-box') {
              areaW -= (parseFloat(cs.borderLeftWidth) || 0) +
                (parseFloat(cs.borderRightWidth) || 0);
              areaH -= (parseFloat(cs.borderTopWidth) || 0) +
                (parseFloat(cs.borderBottomWidth) || 0);
            } else if (origin === 'content-box') {
              areaW -= (parseFloat(cs.borderLeftWidth) || 0) +
                (parseFloat(cs.borderRightWidth) || 0) +
                (parseFloat(cs.paddingLeft) || 0) +
                (parseFloat(cs.paddingRight) || 0);
              areaH -= (parseFloat(cs.borderTopWidth) || 0) +
                (parseFloat(cs.borderBottomWidth) || 0) +
                (parseFloat(cs.paddingTop) || 0) +
                (parseFloat(cs.paddingBottom) || 0);
            }
          }
          const st = size.split(/\s+/);
          const posT = pos.split(/\s+/);
          const axis = function(tok, area, rep, posTok) {
            if (!tok || tok === 'auto') {
              return !!(range.isGradient || range.svgFill || rep);
            }
            if (tok === 'cover') return true;
            if (tok === 'contain') return !!range.isGradient;
            let sizePx = null;
            if (/%$/.test(tok)) {
              if (!(area > 0)) {
                return parseFloat(tok) >= 100 && rep === false ?
                  true : (rep || parseFloat(tok) >= 100);
              }
              sizePx = parseFloat(tok) / 100 * area;
            } else if (/px$/.test(tok)) sizePx = parseFloat(tok);
            else return null;
            if (!(sizePx > 0)) return false;
            if (rep) return true;
            if (!(area > 0)) return false;
            let off = 0;
            if (posTok && /%$/.test(posTok)) {
              off = (area - sizePx) * parseFloat(posTok) / 100;
            } else if (posTok && /px$/.test(posTok)) {
              off = parseFloat(posTok);
            }
            return off <= 0.5 && off + sizePx >= area - 0.5;
          };
          const cx = axis(st[0], areaW, repX, posT[0]);
          const cy = axis(st.length > 1 ? st[1] : 'auto',
            areaH, repY, posT.length > 1 ? posT[1] : posT[0]);
          if (cx === null || cy === null) return null;
          return cx && cy;
        };
        const layers = splitTop(img);
        let acc = null;
        for (let li = 0; li < layers.length; li++) {
          const range = layerRange(layers[li]);
          if (range === false) continue;
          if (!range) return null;
          const cov = covers(li, range);
          if (cov === null) return null;
          if (!cov) range.lo[3] = 0;
          acc = acc ? overRange(acc, range) : range;
          if (acc.lo[3] >= 0.999) {
            acc.lo[3] = 1;
            acc.hi[3] = 1;
            acc[3] = 1;
            return acc;
          }
        }
        if (!acc || acc.hi[3] === 0) return false;
        const bgc = paintParseColor(cs.backgroundColor);
        if (!bgc) return null;
        if (bgc[3] === 0) return acc;
        return overRange(acc, solidRange(bgc));
      } catch (_) { return null; }
    }
  const paintEffectiveBg = function(el, skipOverlap) {
    // SEMI-GRADIENT-01: semi layer (semi-solid gradient
    // transparent backgroundColor par, ya semi bgColor)
    // ancestor chain par composite -- pehle semi par null
    // (fail-open) tha aur composite-rang camo leak hota
    // tha. Unknown layer semi ke neeche ho toh ab bhi
    // null fail-open. Har chain node ka composite cache
    // hota hai (descendant wahi reuse karta hai).
    const chain = [];
    const layers = [];
    const over = function(top, under) {
          const tlo = top.lo || top, thi = top.hi || top;
          if (tlo[3] >= 1) return top;
          if (!under) return null;
          const ulo = under.lo || under, uhi = under.hi || under;
          const lo = [255, 255, 255, 1], hi = [0, 0, 0, 0];
          for (let ch = 0; ch < 3; ch++) {
            const tv = [tlo[ch], thi[ch]], ta = [tlo[3], thi[3]];
            const uv = [ulo[ch], uhi[ch]], ua = [ulo[3], uhi[3]];
            for (let i = 0; i < 2; i++) for (let j = 0; j < 2; j++)
            for (let k = 0; k < 2; k++) for (let l = 0; l < 2; l++) {
              const a = ta[j] + (1 - ta[j]) * ua[l];
              const v = a > 0 ?
                (tv[i] * ta[j] + uv[k] * ua[l] * (1 - ta[j])) / a : 0;
              if (v < lo[ch]) lo[ch] = v;
              if (v > hi[ch]) hi[ch] = v;
            }
          }
          lo[3] = tlo[3] + (1 - tlo[3]) * ulo[3];
          hi[3] = thi[3] + (1 - thi[3]) * uhi[3];
          const out = [(lo[0] + hi[0]) / 2, (lo[1] + hi[1]) / 2,
            (lo[2] + hi[2]) / 2, (lo[3] + hi[3]) / 2];
          out.lo = lo;
          out.hi = hi;
          return out;
        };
    const ovParse = paintParseColor;
    const ovSolid = paintSolidGradientBg;
    const ovOpacity = paintOpacityProduct;
    const ovParent = paintParentOf;
    const ovStyle = paintStyleOf;
    // GHOST-OVERLAP-01: effective background sirf ancestor
    // chain nahi hai -- candidate ke peeche paint hone wala
    // non-ancestor element (absolute sibling overlay, negative
    // z-index, pointer-events:none samet) asal background hai.
    // Bounded scan (6000 element, 2000 painted, 16 layer/target,
    // 8 text rect): peeche wale painted layer cell-coverage se
    // composite hote hain (halves/partial samet; partial par
    // ancestor rang union mein rehta hai isliye readable hissa
    // bacha rehta hai), paint order elementsFromPoint stack se,
    // pointer-events:none / viewport-bahar par sibling z-index/
    // DOM fallback se. Unknown peeche paint (raster/external
    // image, transform, clip-path, filter) cell mein dikhe toh
    // null fail-open; order unknown (non-sibling pe-none,
    // shadow/frame paar) layer ignore = purana fail-open.
    // GHOST-OCCLUSION-01: upar wala (front) overlay bhi
    // naapa jaata hai -- har text-rect cell mein front
    // composite alpha lo >= 0.98 ho toh text occluded
    // (result par occluded flag), partial/semi readable/
    // unknown-alpha (raster/external) front fail-open keep.
    const overlapAdjust = function(el, anc) {
      try {
        if (!el || el.nodeType !== 1) return anc;
        const doc = el.ownerDocument;
        if (!doc) return anc;
        const view = doc.defaultView || window;
        const er = el.getBoundingClientRect();
        if (!(er.width > 0) || !(er.height > 0)) return anc;
        let targets = [];
        let targetsTruncated = false;
        try {
          const range = doc.createRange();
          range.selectNodeContents(el);
          const rects = range.getClientRects();
          for (let i = 0; i < rects.length && targets.length < 8; i++) {
            const r = rects[i];
            if (r.width > 0 && r.height > 0) targets.push(r);
          }
        if (rects.length > 8) targetsTruncated = true;
        } catch (_) {}
        if (!targets.length) targets = [er];
        const root = el.getRootNode ? el.getRootNode() : doc;
        const cache = paintEffectiveBg.__ovCache || (paintEffectiveBg.__ovCache = new WeakMap());
        let list = cache.get(root);
        if (list === undefined) {
          list = null;
          const all = root.querySelectorAll ?
            root.querySelectorAll('*') : [];
          if (all.length <= 6000) {
            list = [];
            for (let i = 0; i < all.length; i++) {
              const o = all[i];
              try {
                const r = o.getBoundingClientRect();
                if (!(r.width > 0) || !(r.height > 0)) continue;
                const cs = ovStyle(o);
                if (!cs || cs.display === 'none' ||
                    cs.visibility === 'hidden' ||
                    cs.visibility === 'collapse') continue;
                const hasImg = cs.backgroundImage &&
                  cs.backgroundImage !== 'none';
                const bgc = ovParse(cs.backgroundColor);
                if (!hasImg && !(bgc && bgc[3] > 0)) continue;
                let unknown = false;
                if (cs.transform && cs.transform !== 'none') {
                  unknown = true;
                }
                if (cs.clipPath && cs.clipPath !== 'none') {
                  unknown = true;
                }
                const filt = String(cs.filter || 'none')
                  .trim().toLowerCase();
                if (filt && filt !== 'none' &&
                    filt.replace(/opacity\([^)]*\)/g, '').trim()) {
                  unknown = true;
                }
                let radius = 0;
                const rads = [cs.borderTopLeftRadius,
                  cs.borderTopRightRadius, cs.borderBottomRightRadius,
                  cs.borderBottomLeftRadius];
                for (let k = 0; k < 4; k++) {
                  const v = parseFloat(rads[k]);
                  if (isFinite(v) && v > radius) radius = v;
                }
                list.push({ o: o, r: r, cs: cs,
                  unknown: unknown, radius: radius });
              } catch (_) {}
            }
          }
          cache.set(root, list);
        }
        if (!list || list.length > 2000) return anc;
        const ancSet = new Set();
        let p = ovParent(el);
        for (let d = 0; d < 64 && p; d++) {
          ancSet.add(p);
          p = ovParent(p);
        }
        const layerOf = function(en) {
          if (en.unknown) return null;
          let c = null;
          try {
            c = ovParse(en.cs.backgroundColor);
            if (en.cs.backgroundImage &&
                en.cs.backgroundImage !== 'none') {
              const g = ovSolid(en.cs, en.o);
              if (g === null) return null;
              if (g) c = g;
            }
          } catch (_) { return null; }
          if (!c) return null;
          const prod = ovOpacity(en.o, en.cs);
          if (!(prod > 0)) return false;
          if (prod >= 1) return c;
          const out = [c[0], c[1], c[2], c[3] * prod];
          if (c.lo) {
            out.lo = [c.lo[0], c.lo[1], c.lo[2], c.lo[3] * prod];
            out.hi = [c.hi[0], c.hi[1], c.hi[2], c.hi[3] * prod];
          }
          return out;
        };
        const layerKey = function(cs) {
          const zn = (!cs || cs.zIndex === 'auto' ||
            cs.zIndex === undefined || cs.zIndex === null) ?
            null : parseInt(cs.zIndex, 10);
          const pos = cs ? cs.position : 'static';
          if (pos !== 'static' && zn !== null && isFinite(zn) &&
              zn < 0) return [-1, zn];
          if (pos === 'static') return [0, 0];
          if (zn !== null && isFinite(zn) && zn > 0) return [2, zn];
          return [1, 0];
        };
        const elKey = layerKey(ovStyle(el));
        const stackIdx = function(t) {
          const cx = (t.left + t.right) / 2;
          const cy = (t.top + t.bottom) / 2;
          if (!(cx >= 0 && cy >= 0 &&
              cx <= (view.innerWidth || 0) &&
              cy <= (view.innerHeight || 0))) return null;
          try {
            return (root.elementsFromPoint ? root : doc)
              .elementsFromPoint(cx, cy);
          } catch (_) { return null; }
        };
        const orderOf = function(en, stack) {
          if (stack) {
            let ei = -1;
            let oi = -1;
            for (let i = 0; i < stack.length; i++) {
              if (oi < 0 && stack[i] === en.o) oi = i;
              if (ei < 0 && (stack[i] === el ||
                  (el.contains && el.contains(stack[i])))) ei = i;
            }
            if (ei >= 0 && oi >= 0) {
              return oi > ei ? 'behind' : 'front';
            }
          }
          if (!en.o.parentNode ||
              en.o.parentNode !== el.parentNode) return 'unknown';
          const ok = layerKey(en.cs);
          if (ok[0] !== elKey[0]) {
            return ok[0] < elKey[0] ? 'behind' : 'front';
          }
          if (ok[0] === 0) return 'behind';
          if (ok[1] !== elKey[1]) {
            return ok[1] < elKey[1] ? 'behind' : 'front';
          }
          return (en.o.compareDocumentPosition(el) & 4) ?
            'behind' : 'front';
        };
        let union = null;
        let anyBehind = false;
        let occludedAll = !targetsTruncated;
        let behindUnknown = false;
        const unionInto = function(c) {
          const lo = c.lo || c;
          const hi = c.hi || c;
          if (!union) {
            union = [c[0], c[1], c[2], c[3]];
            union.lo = [lo[0], lo[1], lo[2], lo[3]];
            union.hi = [hi[0], hi[1], hi[2], hi[3]];
            return;
          }
          for (let ch = 0; ch < 4; ch++) {
            if (lo[ch] < union.lo[ch]) union.lo[ch] = lo[ch];
            if (hi[ch] > union.hi[ch]) union.hi[ch] = hi[ch];
            union[ch] = (union.lo[ch] + union.hi[ch]) / 2;
          }
        };
        for (let ti = 0; ti < targets.length; ti++) {
          const t = targets[ti];
          const stack = stackIdx(t);
          const layers = [];
          const frontLayers = [];
          for (let i = 0; i < list.length; i++) {
            const en = list[i];
            if (en.o === el || ancSet.has(en.o)) continue;
            if (el.contains && el.contains(en.o)) continue;
            const rr = {
              left: en.r.left + en.radius,
              right: en.r.right - en.radius,
              top: en.r.top + en.radius,
              bottom: en.r.bottom - en.radius
            };
            if (rr.right <= rr.left || rr.bottom <= rr.top) continue;
            if (rr.right <= t.left || rr.left >= t.right ||
                rr.bottom <= t.top || rr.top >= t.bottom) continue;
            const ord = orderOf(en, stack);
            if (ord !== 'behind' && ord !== 'front') continue;
            const c = layerOf(en);
            if (c === false) continue;
            if (ord === 'front' && c === null) continue;
            let si = -1;
            if (stack) {
              for (let s = 0; s < stack.length; s++) {
                if (stack[s] === en.o) { si = s; break; }
              }
            }
            if (ord === 'front') {
              frontLayers.push({ en: en, rr: rr, c: c, si: si });
            } else {
              layers.push({ en: en, rr: rr, c: c, si: si });
            }
            if (layers.length + frontLayers.length > 16) return anc;
          }
          if (!layers.length && !frontLayers.length) {
            occludedAll = false;
            if (anc) unionInto(anc);
            continue;
          }
          if (layers.length) anyBehind = true;
          layers.sort(function(a, b) {
            if (a.si >= 0 && b.si >= 0) return a.si - b.si;
            const ka = layerKey(a.en.cs);
            const kb = layerKey(b.en.cs);
            if (ka[0] !== kb[0]) return kb[0] - ka[0];
            if (ka[1] !== kb[1]) return kb[1] - ka[1];
            return (a.en.o.compareDocumentPosition(b.en.o) & 4) ?
              1 : -1;
          });
          const xs = [t.left, t.right];
          const ys = [t.top, t.bottom];
          const allLayers = layers.concat(frontLayers);
          for (let i = 0; i < allLayers.length; i++) {
            const rr = allLayers[i].rr;
            xs.push(Math.max(t.left, Math.min(t.right, rr.left)));
            xs.push(Math.max(t.left, Math.min(t.right, rr.right)));
            ys.push(Math.max(t.top, Math.min(t.bottom, rr.top)));
            ys.push(Math.max(t.top, Math.min(t.bottom, rr.bottom)));
          }
          const uniq = function(a) {
            a.sort(function(x, y) { return x - y; });
            return a.filter(function(v, i) {
              return i === 0 || v - a[i - 1] > 0.01;
            });
          };
          const ux = uniq(xs);
          const uy = uniq(ys);
          if (ux.length > 18 || uy.length > 18) return anc;
          for (let xi = 0; xi + 1 < ux.length; xi++) {
            for (let yi = 0; yi + 1 < uy.length; yi++) {
              const cx = (ux[xi] + ux[xi + 1]) / 2;
              const cy = (uy[yi] + uy[yi + 1]) / 2;
              let acc = anc;
              for (let i = layers.length - 1; i >= 0; i--) {
                const rr = layers[i].rr;
                if (cx < rr.left || cx > rr.right ||
                    cy < rr.top || cy > rr.bottom) continue;
                const c = layers[i].c;
                if (c === null) {
                  acc = null;
                } else if (!acc) {
                  if ((c.lo ? c.lo[3] : c[3]) >= 1) acc = c;
                } else {
                  acc = over(c, acc);
                }
              }
              if (!acc) behindUnknown = true;
              else unionInto(acc);
              let remain = 1;
              for (let i = 0; i < frontLayers.length; i++) {
                const rr = frontLayers[i].rr;
                if (cx < rr.left || cx > rr.right ||
                    cy < rr.top || cy > rr.bottom) continue;
                const fc = frontLayers[i].c;
                remain *= 1 - (fc.lo ? fc.lo[3] : fc[3]);
              }
              if (1 - remain < 0.98) occludedAll = false;
            }
          }
        }
        if (occludedAll) {
          const base = (anyBehind && union) ? union :
            (anc || [0, 0, 0, 1]);
          const out = [base[0], base[1], base[2], base[3]];
          if (base.lo) {
            out.lo = base.lo.slice();
            out.hi = base.hi.slice();
          }
          out.occluded = true;
          return out;
        }
        if (behindUnknown) return null;
        return anyBehind ? union : anc;
      } catch (_) { return anc; }
    };
    let node = el;
    let behind = null;
    let resolved = false;
    for (let depth = 0; depth < 64 && node; depth++) {
      if (paintBgCache.has(node)) {
        behind = paintBgCache.get(node);
        resolved = true;
        break;
      }
      chain.push(node);
      const cs = paintStyleOf(node);
      if (!cs) {
        layers.push(null);
        resolved = true;
        break;
      }
      let c = paintParseColor(cs.backgroundColor);
      let unknown = false;
      if (cs.backgroundImage &&
          cs.backgroundImage !== 'none') {
        const gradBg = paintSolidGradientBg(cs, node);
        if (gradBg === null) unknown = true;
        else if (gradBg) c = gradBg;
      }
      if (unknown || !c) {
        layers.push(null);
        resolved = true;
        break;
      }
      layers.push(c);
      if ((c.lo ? c.lo[3] : c[3]) >= 1) {
        resolved = true;
        break;
      }
      node = paintParentOf(node);
    }
    if (!resolved) {
      let scheme = '';
      try {
        const view = (el.ownerDocument &&
          el.ownerDocument.defaultView) || window;
        scheme = String(view.getComputedStyle(
          view.document.documentElement).colorScheme || '');
      } catch (_) {}
      const darkOnly = scheme.indexOf('dark') !== -1 &&
        scheme.indexOf('light') === -1;
      behind = darkOnly ? null : [255, 255, 255, 1];
    }
    let acc = behind;
    for (let i = chain.length - 1; i >= 0; i--) {
      const layer = layers[i];
      if (!layer) {

        acc = null;

      } else if ((layer.lo ? layer.lo[3] : layer[3]) >= 1) {

        acc = layer;

      } else if ((layer.hi ? layer.hi[3] : layer[3]) > 0) {

        acc = acc ? over(layer, acc) : null;

      }
      paintBgCache.set(chain[i], acc);
    }
        if (skipOverlap) return acc;
        const cs0 = paintStyleOf(el);
        if (!cs0) return acc;
        let own = paintParseColor(cs0.backgroundColor);
        if (cs0.backgroundImage &&
            cs0.backgroundImage !== 'none') {
          const g = paintSolidGradientBg(cs0, el);
          if (g === null) return acc;
          if (g) own = g;
        }
        if (!own) return acc;
        const parent = paintParentOf(el);
        if (!parent) return acc;
        const anc = paintEffectiveBg(parent, true);
        const adj = overlapAdjust(el, anc);
        if (adj && adj.occluded) return adj;
        if (!acc) return acc;
        if ((own.lo ? own.lo[3] : own[3]) >= 1) return acc;
        if (!anc) return acc;
        if (adj === anc) return acc;
        if (!adj) return null;
        if ((own.hi ? own.hi[3] : own[3]) === 0) return adj;
        return over(own, adj);
  };
  const paintTextHidden = function(el, csOpt) {
    try {
      if (!el || el.nodeType !== 1) return false;
      const hit = paintCache.get(el);
      if (hit !== undefined) return hit;
      const cs = csOpt || paintStyleOf(el);
      let verdict = false;
      const occBg = cs ? paintEffectiveBg(el) : null;
      if (occBg && occBg.occluded) verdict = true;
      else if (cs) {
        const clipText = String(cs.webkitBackgroundClip ||
          cs.backgroundClip || '').toLowerCase() === 'text';
        const clipGrad = (clipText && cs.backgroundImage &&
            cs.backgroundImage !== 'none') ?
          paintSolidGradientBg(cs, el) : false;
        let clipGhost = false;
        if (clipGrad && (clipGrad.hi ? clipGrad.hi[3] : clipGrad[3]) > 0) {
          const clipParent = paintParentOf(el);
          const behind = clipParent ?
            paintEffectiveBg(clipParent) : null;
          const clipScaled = [clipGrad[0], clipGrad[1],
            clipGrad[2], clipGrad[3] * paintOpacityProduct(el)];
          if (clipGrad.lo) {
            const cp = paintOpacityProduct(el);
            clipScaled.lo = [clipGrad.lo[0], clipGrad.lo[1],
              clipGrad.lo[2], clipGrad.lo[3] * cp];
            clipScaled.hi = [clipGrad.hi[0], clipGrad.hi[1],
              clipGrad.hi[2], clipGrad.hi[3] * cp];
          }
          clipGhost = !!(behind &&
            paintGhostColor(clipScaled, behind));
        }
        if (!(clipText && cs.backgroundImage &&
            cs.backgroundImage !== 'none') || clipGhost) {
          const fill = paintParseColor(
            cs.webkitTextFillColor || cs.color);
          if (fill) {
            const prod = paintOpacityProduct(el);
            const scaled = [fill[0], fill[1], fill[2],
              fill[3] * prod];
            if (scaled[3] === 0) verdict = true;
            else {
              const bg = occBg;
              if (bg && paintGhostColor(scaled, bg)) verdict = true;
            }
            if (verdict) {
              const bg = occBg;
              if (cs.textShadow && cs.textShadow !== 'none') {
                const sm = String(cs.textShadow)
                  .match(/(?:rgba?|hsla?|hwb|oklch|oklab|lab|lch|color)\([^)]*\)/);
                const shc = sm ? paintParseColor(sm[0]) : null;
                if (shc ? (shc[3] * prod > 0 &&
                      (!bg || !paintGhostColor(
                        [shc[0], shc[1], shc[2], shc[3] * prod],
                        bg))) :
                    (!bg || !paintGhostColor([0, 0, 0, prod], bg) ||
                      !paintGhostColor([255, 255, 255, prod], bg))) {
                  verdict = false;
                }
              }
              if (verdict &&
                  parseFloat(cs.webkitTextStrokeWidth) > 0) {
                const stc = paintParseColor(cs.webkitTextStrokeColor);
                if (stc && stc[3] * prod > 0 &&
                    (!bg || !paintGhostColor(
                      [stc[0], stc[1], stc[2], stc[3] * prod], bg))) {
                  verdict = false;
                }
              }
            }
          }
        }
      }
      paintCache.set(el, verdict);
      return verdict;
    } catch (_) { return false; }
  };
  // PAINT-TEXT-01 indent: bada negative text-indent text ko
  // box/clip/document se bahar bhejta hai. Text node ke Range
  // rects asal paint jagah hain: koi rect clip ke andar ho
  // (dusri line, chhota indent) toh text bacha rahega.
  const indentTextHidden = function(textNode) {
    try {
      const el = textNode && textNode.parentElement;
      if (!el || !String(textNode.nodeValue || '').trim()) return false;
      const view = (el.ownerDocument &&
        el.ownerDocument.defaultView) || window;
      const cs = paintStyleOf(el);
      if (!cs) return false;
      const indent = parseFloat(cs.textIndent);
      if (!isFinite(indent) || indent >= 0) return false;
      const doc = el.ownerDocument;
      const de = doc && doc.documentElement;
      const sx = view.scrollX || 0;
      const sy = view.scrollY || 0;
      const docW = Math.max((de && de.scrollWidth) || 0,
        view.innerWidth || 0);
      const docH = Math.max((de && de.scrollHeight) || 0,
        view.innerHeight || 0);
      const clip = {
        left: -sx, top: -sy,
        right: docW > 0 ? docW - sx : Infinity,
        bottom: docH > 0 ? docH - sy : Infinity
      };
      let node = el;
      for (let depth = 0; depth < 64 && node; depth++) {
        const ncs = node === el ? cs : paintStyleOf(node);
        if (ncs) {
          const clipX = ncs.overflowX === 'hidden' ||
            ncs.overflowX === 'clip' || ncs.overflowX === 'auto' ||
            ncs.overflowX === 'scroll';
          const clipY = ncs.overflowY === 'hidden' ||
            ncs.overflowY === 'clip' || ncs.overflowY === 'auto' ||
            ncs.overflowY === 'scroll';
          if (clipX || clipY) {
            const nr = node.getBoundingClientRect();
            if (clipX) {
              clip.left = Math.max(clip.left, nr.left);
              clip.right = Math.min(clip.right, nr.right);
            }
            if (clipY) {
              clip.top = Math.max(clip.top, nr.top);
              clip.bottom = Math.min(clip.bottom, nr.bottom);
            }
          }
        }
        node = paintParentOf(node);
      }
      const range = doc.createRange();
      range.selectNode(textNode);
      const rects = range.getClientRects();
      let any = false;
      for (let i = 0; i < rects.length; i++) {
        const r = rects[i];
        if (r.width === 0 && r.height === 0) continue;
        any = true;
        if (r.right > clip.left && r.left < clip.right &&
            r.bottom > clip.top && r.top < clip.bottom) return false;
      }
      return any;
    } catch (_) { return false; }
  };
  const labelVisible = function(node) {
    try {
      const ariaHidden = node.getAttribute && node.getAttribute('aria-hidden');
      if (ariaHidden && ariaHidden.trim().toLowerCase() === 'true') return false;
      const view = (node.ownerDocument && node.ownerDocument.defaultView) || window;
      const cs = view && view.getComputedStyle ? view.getComputedStyle(node) : null;
      if (!cs) return true;
      if (cs.display === 'none' || cs.visibility === 'hidden' ||
          cs.visibility === 'collapse') return false;
      // LABEL-ROOT-01: label element khud hard-hidden ho (opacity:0,
      // clip-path fully-inset, far-offscreen, zero-size
      // overflow-hidden) toh poora text naam mein leak hota tha --
      // visibleText root ka hard-hidden jaan-boojh kar nahi lagata
      // (sr-only aria-labelledby bacha rahe), isliye gate yahan hai.
      if (parseFloat(cs.opacity) === 0) return false;
      const w = parseFloat(cs.width);
      const h = parseFloat(cs.height);
      if ((w === 0 && cs.overflowX === 'hidden') ||
          (h === 0 && cs.overflowY === 'hidden')) return false;
      let rect = null;
      try { rect = node.getBoundingClientRect(); } catch (_) { rect = null; }
      if (geoTextHidden(node, rect)) return false;
      if (paintTextHidden(node, cs)) return false;
      const lkids = node.childNodes || [];
      let hasText = false;
      let indentGhost = true;
      for (let i = 0; i < lkids.length; i++) {
        if (lkids[i].nodeType === 3 &&
            String(lkids[i].nodeValue || '').trim()) {
          hasText = true;
          if (!indentTextHidden(lkids[i])) indentGhost = false;
        }
      }
      if (hasText && indentGhost) return false;
      if (rect && cs.clipPath && cs.clipPath !== 'none') {
        const s = String(cs.clipPath).trim().toLowerCase();
        if (/^circle\(\s*0(px|%)?(\s|\)|at)/.test(s)) return false;
        const m = s.match(/^inset\(([^)]*)\)/);
        if (m) {
          const raw = m[1].trim().split(/\s+/).slice(0, 4);
          if (raw.length && raw[0] !== '') {
            const vals = raw.length === 1 ? [raw[0], raw[0], raw[0], raw[0]]
              : raw.length === 2 ? [raw[0], raw[1], raw[0], raw[1]]
              : raw.length === 3 ? [raw[0], raw[1], raw[2], raw[1]] : raw;
            const dim = [rect.height, rect.width, rect.height, rect.width];
            const px = vals.map(function(v, i) {
              const n = parseFloat(v);
              if (!isFinite(n)) return 0;
              return v.indexOf('%') !== -1 ? (n / 100) * dim[i] : n;
            });
            if (px[0] + px[2] >= rect.height - 0.5 ||
                px[1] + px[3] >= rect.width - 0.5) return false;
          }
        }
      }
      return true;
    } catch (_) { return true; }
  };
  // GEO-TEXT-01 + PAINT-TEXT-01: vendored capture ka naam visible button/link ke
  // andar nested geometry-ghost span ka text bhi la sakta hai --
  // woh hissa naam se hatao (aria-label/labelledby author ka naam
  // hai, use nahi chhedo). Descendant scan bounded 500.
  const stripGeoGhostText = function(node, entryName) {
    try {
      if (!entryName || node.getAttribute('aria-label') ||
          node.getAttribute('aria-labelledby')) return entryName;
      const texts = [];
      const all = node.querySelectorAll ? node.querySelectorAll('*') : [];
      const limit = all.length < 500 ? all.length : 500;
      for (let i = 0; i < limit; i++) {
        const el = all[i];
        let rect = null;
        try { rect = el.getBoundingClientRect(); } catch (_) { rect = null; }
        let paintGhost = paintTextHidden(el);
        if (!paintGhost) {
          const ekids = el.childNodes || [];
          let eText = false;
          let eIndent = true;
          for (let j = 0; j < ekids.length; j++) {
            if (ekids[j].nodeType === 3 &&
                String(ekids[j].nodeValue || '').trim()) {
              eText = true;
              if (!indentTextHidden(ekids[j])) eIndent = false;
            }
          }
          paintGhost = eText && eIndent;
        }
        if (!geoTextHidden(el, rect) && !paintGhost) continue;
        const t = String(el.textContent || '').replace(/\s+/g, ' ').trim();
        if (t && texts.indexOf(t) === -1) texts.push(t);
      }
      if (!texts.length) return entryName;
      texts.sort(function(a, b) { return b.length - a.length; });
      let out = entryName.replace(/\s+/g, ' ').trim();
      for (let i = 0; i < texts.length; i++) {
        out = out.split(texts[i]).join(' ').replace(/\s+/g, ' ').trim();
      }
      return out;
    } catch (_) { return entryName; }
  };
  const hiddenLabelTexts = function(node) {
    if (node.getAttribute('aria-label') || node.getAttribute('aria-labelledby')) return null;
    const labels = [];
    if (node.labels) for (let i = 0; i < node.labels.length; i++) labels.push(node.labels[i]);
    const wrap = node.closest ? node.closest('label') : null;
    if (wrap && labels.indexOf(wrap) === -1) labels.push(wrap);
    if (!labels.length) return null;
    if (labels.some(labelVisible)) return null;
    return labels.map(function(l) {
      return String(l.textContent || '').replace(/\s+/g, ' ').trim();
    }).filter(Boolean);
  };
  // CANDIDATE-HIDDEN-01: candidate khud ya uska composed ancestor
  // (shadow host / frameElement samet) hard-hidden ho -- opacity:0,
  // clip-path fully-inset, zero-size overflow-hidden, aria-hidden --
  // toh default discover use list nahi karega: invisible honeypot
  // control naam ke saath agent ko dikhta tha. includeHidden:true
  // explicit opt-in hai (sr-only custom checkbox jaisi pattern).
  // Ancestor visibility nahi dekhta: descendant override visible ho
  // sakta hai, woh el ke apne computed style mein dikhta hai.
  // Ancestor verdict memoize: shared wrapper baar-baar na naapo.
  const hardHiddenMemo = new Map();
  const hardHiddenSelf = function(node) {
    let v = hardHiddenMemo.get(node);
    if (v !== undefined) return v;
    v = false;
    try {
      const ariaHidden = node.getAttribute && node.getAttribute('aria-hidden');
      if (ariaHidden && ariaHidden.trim().toLowerCase() === 'true') v = true;
      else {
        const view = (node.ownerDocument && node.ownerDocument.defaultView) || window;
        const cs = view && view.getComputedStyle ? view.getComputedStyle(node) : null;
        if (cs) {
          if (cs.display === 'none' || parseFloat(cs.opacity) === 0) v = true;
          else {
            const w = parseFloat(cs.width);
            const h = parseFloat(cs.height);
            if ((w === 0 && cs.overflowX === 'hidden') ||
                (h === 0 && cs.overflowY === 'hidden')) v = true;
            else if (cs.clipPath && cs.clipPath !== 'none') {
              const rect = node.getBoundingClientRect();
              const s = String(cs.clipPath).trim().toLowerCase();
              if (/^circle\(\s*0(px|%)?(\s|\)|at)/.test(s)) v = true;
              else {
                const m = s.match(/^inset\(([^)]*)\)/);
                if (m) {
                  const raw = m[1].trim().split(/\s+/).slice(0, 4);
                  if (raw.length && raw[0] !== '') {
                    const vals = raw.length === 1 ? [raw[0], raw[0], raw[0], raw[0]]
                      : raw.length === 2 ? [raw[0], raw[1], raw[0], raw[1]]
                      : raw.length === 3 ? [raw[0], raw[1], raw[2], raw[1]] : raw;
                    const dim = [rect.height, rect.width, rect.height, rect.width];
                    const px = vals.map(function(val, i) {
                      const n = parseFloat(val);
                      if (!isFinite(n)) return 0;
                      return val.indexOf('%') !== -1 ? (n / 100) * dim[i] : n;
                    });
                    if (px[0] + px[2] >= rect.height - 0.5 ||
                        px[1] + px[3] >= rect.width - 0.5) v = true;
                  }
                }
              }
            }
          }
        }
      }
    } catch (_) { v = false; }
    hardHiddenMemo.set(node, v);
    return v;
  };
  const hardHidden = function(el) {
    let node = el;
    for (let depth = 0; node && depth < 64; depth++) {
      if (hardHiddenSelf(node)) return true;
      if (node.parentElement) { node = node.parentElement; continue; }
      const rootNode = node.getRootNode ? node.getRootNode() : null;
      if (rootNode && rootNode.host) { node = rootNode.host; continue; }
      const view = node.ownerDocument && node.ownerDocument.defaultView;
      node = view ? view.frameElement : null;
    }
    return false;
  };
  // INERT-01: element khud ya composed ancestor (shadow host /
  // frameElement samet) inert ho toh woh control agent ke liye
  // maujood hi nahi hai -- modal ke peeche ka background enabled
  // control ki tarah list hota tha, aur inert input par fill/press
  // chup-chaap kahin aur jaata tha. inert boolean attribute hai:
  // inert="false" bhi inert hai (hasAttribute hi sahi hisaab).
  // Modal dialog ke bahar ka hissa browser khud inert karta hai
  // bina attribute ke; woh dialog:modal se pakda jaata hai --
  // segment-start node (el / shadow host / frameElement) kisi
  // modal dialog ke andar nahi toh inert. Ancestor chain par
  // modal check nahi lagta, warna dialog ke andar ka control bhi
  // body ancestor se inert ho jaata. Must stay identical across
  // discover, discover meta, revalidate and browse-discover.
  const modalCache = new Map();
  const inertOf = function(el) {
    let node = el;
    let segmentStart = true;
    for (let depth = 0; node && depth < 64; depth++) {
      try {
        if (node.hasAttribute && node.hasAttribute('inert')) return true;
        if (segmentStart) {
          const rootNode = node.getRootNode ? node.getRootNode() : null;
          if (rootNode && rootNode.nodeType === 9) {
            let modals = modalCache.get(rootNode);
            if (modals === undefined) {
              modals = Array.from(rootNode.querySelectorAll('dialog:modal'));
              modalCache.set(rootNode, modals);
            }
            if (modals.length &&
                !modals.some(function(m) { return m.contains(node); })) {
              return true;
            }
          }
          segmentStart = false;
        }
      } catch (_) {}
      if (node.parentElement) { node = node.parentElement; continue; }
      const rootNode = node.getRootNode ? node.getRootNode() : null;
      if (rootNode && rootNode.host) {
        node = rootNode.host; segmentStart = true; continue;
      }
      const view = node.ownerDocument && node.ownerDocument.defaultView;
      node = view ? view.frameElement : null;
      segmentStart = true;
    }
    return false;
  };

  // REVALIDATE-HIDDEN-01: candidateHidden discover ke consider
  // filter ka hi hisaab hai (own display/visibility, zero box,
  // far-offscreen, composed-ancestor hardHidden). Issued state
  // meta mein, act-time state JS_REVALIDATE mein; visible->hidden
  // transition REF_CHANGED. Must stay identical across discover
  // meta, revalidate and browse-discover.
  // GEO-HIDDEN-01: geometry se gayab candidate -- transform
  // scaleX(0)/scaleY(0)/scale(tiny) se rect ek dim <1px, ya
  // far-above/far-left document (top:-10000, translateY(-10000);
  // pehle sirf rect.right<-100 horizontal check tha, dono-dim-zero
  // hi rukta tha). Document coord = rect + scroll, taaki scroll
  // ke baad upar/left wala asal control bacha rahe; self/ancestor
  // position:fixed ho toh viewport rect hi hisaab hai (scroll
  // fixed ko document mein wapas nahi laata). Must stay identical
  // across discover, discover meta, revalidate, browse-discover
  // and the JS driver.
  const geoHidden = function(el) {
    try {
      const rect = el.getBoundingClientRect();
      if (rect.width < 1 || rect.height < 1) return true;
      if (rect.right >= -100 && rect.bottom >= -100) return false;
      let node = el;
      for (let depth = 0; node && depth < 64; depth++) {
        const view = (node.ownerDocument && node.ownerDocument.defaultView) || window;
        const cs = view && view.getComputedStyle ? view.getComputedStyle(node) : null;
        if (cs && cs.position === 'fixed') {
          return rect.right < -100 || rect.bottom < -100;
        }
        if (node.parentElement) { node = node.parentElement; continue; }
        const rootNode = node.getRootNode ? node.getRootNode() : null;
        if (rootNode && rootNode.host) { node = rootNode.host; continue; }
        const v2 = node.ownerDocument && node.ownerDocument.defaultView;
        node = v2 ? v2.frameElement : null;
      }
      const view = (el.ownerDocument && el.ownerDocument.defaultView) || window;
      const sx = view ? (view.scrollX || 0) : 0;
      const sy = view ? (view.scrollY || 0) : 0;
      return rect.right + sx < -100 || rect.bottom + sy < -100;
    } catch (_) { return false; }
  };

  // TEXT-HIDDEN-01 + TEXT-HIDDEN-02 + TEXT-HIDDEN-03 +
  // TEXT-HIDDEN-04: text paint gayab wala
  // candidate bada box rakh kar bhi kuch paint nahi karta tha --
  // naam ke saath invisible honeypot list hota tha. Channel:
  // font-size:0, effective text fill alpha-0 (color /
  // -webkit-text-fill-color transparent), same/near-colour camouflage
  // (TEXT-HIDDEN-03: alpha-blended effective text rang ka
  // WCAG contrast ratio background se < 1.25 aur max channel
  // delta <= 40; 1.25 isliye ki grey-230/white 1.248 padhna
  // namumkin hai par grey-225 1.308, black alpha .10 1.254
  // aur asal halki UI #aaa 2.32 bachi rehti hai; delta guard
  // hue-different equal-luminance text ko ghost nahi banata; effective background apna ya ancestor
  // chain ka pehla opaque, bounded walk; gradient/image/
  // semi-transparent background ancestor par composite
  // (SEMI-GRADIENT-01), unknown layer fail-open, candidate
  // visible rahega), aur bada negative text-indent jisse text
  // box/clip/document se bahar chala jaye (Range rects se asal
  // paint jagah, input par indent magnitude se), aur
  // element/ancestor partial opacity (TEXT-HIDDEN-04:
  // effective alpha = fill alpha * opacity product,
  // filter:opacity() samet, composed ancestor chain; wahi
  // ghostColor faisla, rescue paint bhi utna hi fade hota
  // hai). Par sirf text
  // gayab hona kaafi nahi: visible background-shape/border/
  // outline/shadow, underline, text-shadow, ::before/::after
  // content, placeholder, native widget paint, ya descendant
  // icon/override text ho toh control asal mein dikhta hai, woh
  // bacha rahega. Ancestor font/color inherit hokar el ke
  // computed style mein hi dikhta hai. Must stay identical
  // across discover, discover meta, revalidate, browse-discover
  // and the JS driver.
  const alphaZero = function(s) {
    if (!s) return false;
    const v = String(s).trim().toLowerCase();
    if (v === 'transparent') return true;
    let m = v.match(/^(?:rgba|hsla)\(([^)]*)\)$/);
    if (m) {
      const parts = m[1].split(',');
      const a = parseFloat(parts[parts.length - 1]);
      return isFinite(a) && a === 0;
    }
    m = v.match(/\/\s*([0-9.]+)%?\s*\)$/);
    if (m) return parseFloat(m[1]) === 0;
    return false;
  };
  // COLORSPACE-01: modern colour functions (oklch/oklab/lab/lch/
  // color(display-p3|srgb|srgb-linear|rec2020)/hsl/hwb) ko sRGB
  // [r,g,b,a] mein badlo -- warna parse null hota tha aur camo
  // ghost fail-open leak hota tha (candidate + extract/label/
  // assert sab). Conversion CSS Color 4 matrices se, gamut ke
  // bahar clamp. Must stay identical across all copies.
  const parseColor = function(s) {
    if (!s) return null;
    const v = String(s).trim().toLowerCase();
    if (v === 'transparent') return [0, 0, 0, 0];
    const clamp255 = function(x) {
      return Math.round(Math.min(255, Math.max(0, x)));
    };
    const gamma = function(c) {
      return c <= 0.0031308 ? 12.92 * c :
        1.055 * Math.pow(c, 1 / 2.4) - 0.055;
    };
    const fromLinear = function(r, g, b, a) {
      return [clamp255(gamma(r) * 255), clamp255(gamma(g) * 255),
        clamp255(gamma(b) * 255), a];
    };
    const xyzToSrgb = function(x, y, z, a) {
      return fromLinear(
        3.2404542 * x - 1.5371385 * y - 0.4985314 * z,
        -0.9692660 * x + 1.8760108 * y + 0.0415560 * z,
        0.0556434 * x - 0.2040259 * y + 1.0572252 * z, a);
    };
    const num = function(tok, pctScale) {
      if (tok === 'none') return 0;
      let n = parseFloat(tok);
      if (!isFinite(n)) return null;
      if (tok.indexOf('%') !== -1) n = n / 100 * pctScale;
      return n;
    };
    const hue = function(tok) {
      if (tok === 'none') return 0;
      let n = parseFloat(tok);
      if (!isFinite(n)) return null;
      if (tok.indexOf('turn') !== -1) n = n * 360;
      else if (tok.indexOf('rad') !== -1) n = n * 180 / Math.PI;
      else if (tok.indexOf('grad') !== -1) n = n * 0.9;
      return n * Math.PI / 180;
    };
    const m = v.match(/^([a-z-]+)\(([^)]*)\)$/);
    if (!m) return null;
    const fn = m[1];
    const slash = m[2].split('/');
    const parts = slash[0].replace(/,/g, ' ').split(/\s+/)
      .filter(function(x) { return x.length > 0; });
    let alpha = 1;
    const alphaTok = slash.length > 1 ? slash[1].trim() :
      (parts.length > 3 && (fn === 'rgba' || fn === 'hsla') ?
        parts[3] : null);
    if (alphaTok !== null && alphaTok !== '') {
      alpha = num(alphaTok, 1);
      if (alpha === null) return null;
    }
    if (fn === 'rgb' || fn === 'rgba') {
      if (parts.length < 3) return null;
      const out = [];
      for (let i = 0; i < 3; i++) {
        const n = num(parts[i], 255);
        if (n === null) return null;
        out.push(clamp255(n));
      }
      out.push(alpha);
      return out;
    }
    if (fn === 'hsl' || fn === 'hsla' || fn === 'hwb') {
      if (parts.length < 3) return null;
      const h = hue(parts[0]);
      const s1 = num(parts[1], 1);
      const s2 = num(parts[2], 1);
      if (h === null || s1 === null || s2 === null) return null;
      let r, g, b;
      if (fn === 'hwb') {
        const pure = [0, 1, 2].map(function(i) {
          const k = (i * 4 + ((h * 180 / Math.PI) % 360 + 360) % 360 / 30) % 12;
          return 0.5 - 0.5 * Math.max(-1, Math.min(k - 3, 9 - k, 1));
        });
        const w = Math.min(1, Math.max(0, s1));
        const bl = Math.min(1, Math.max(0, s2));
        if (w + bl >= 1) {
          const grey = w / (w + bl);
          r = g = b = grey;
        } else {
          r = pure[0] * (1 - w - bl) + w;
          g = pure[1] * (1 - w - bl) + w;
          b = pure[2] * (1 - w - bl) + w;
        }
      } else {
        const sat = Math.min(1, Math.max(0, s1));
        const li = Math.min(1, Math.max(0, s2));
        const a2 = sat * Math.min(li, 1 - li);
        const f = function(n) {
          const k = (n + ((h * 180 / Math.PI) % 360 + 360) % 360 / 30) % 12;
          return li - a2 * Math.max(-1, Math.min(k - 3, 9 - k, 1));
        };
        r = f(0); g = f(8); b = f(4);
      }
      return [clamp255(r * 255), clamp255(g * 255),
        clamp255(b * 255), alpha];
    }
    if (fn === 'oklch' || fn === 'oklab') {
      if (parts.length < 3) return null;
      const L = num(parts[0], 1);
      let oa, ob;
      if (fn === 'oklch') {
        const C = num(parts[1], 0.4);
        const H = hue(parts[2]);
        if (C === null || H === null) return null;
        oa = C * Math.cos(H); ob = C * Math.sin(H);
      } else {
        oa = num(parts[1], 0.4); ob = num(parts[2], 0.4);
      }
      if (L === null || oa === null || ob === null) return null;
      const l = Math.pow(L + 0.3963377774 * oa + 0.2158037573 * ob, 3);
      const mm = Math.pow(L - 0.1055613458 * oa - 0.0638541728 * ob, 3);
      const ss = Math.pow(L - 0.0894841775 * oa - 1.2914855480 * ob, 3);
      return fromLinear(
        4.0767416621 * l - 3.3077115913 * mm + 0.2309699292 * ss,
        -1.2684380046 * l + 2.6097574011 * mm - 0.3413193965 * ss,
        -0.0041960863 * l - 0.7034186147 * mm + 1.7076147010 * ss,
        alpha);
    }
    if (fn === 'lab' || fn === 'lch') {
      if (parts.length < 3) return null;
      const L = num(parts[0], 100);
      let la, lb;
      if (fn === 'lch') {
        const C = num(parts[1], 150);
        const H = hue(parts[2]);
        if (C === null || H === null) return null;
        la = C * Math.cos(H); lb = C * Math.sin(H);
      } else {
        la = num(parts[1], 125); lb = num(parts[2], 125);
      }
      if (L === null || la === null || lb === null) return null;
      const fy = (L + 16) / 116;
      const fx = fy + la / 500;
      const fz = fy - lb / 200;
      const finv = function(t) {
        return t > 6 / 29 ? t * t * t :
          3 * (6 / 29) * (6 / 29) * (t - 16 / 116);
      };
      const x50 = 0.96422 * finv(fx);
      const y50 = finv(fy);
      const z50 = 0.82521 * finv(fz);
      return xyzToSrgb(
        0.9555766 * x50 - 0.0230393 * y50 + 0.0631636 * z50,
        -0.0282895 * x50 + 1.0099416 * y50 + 0.0210077 * z50,
        0.0122982 * x50 - 0.0204830 * y50 + 1.3299098 * z50,
        alpha);
    }
    if (fn === 'color') {
      if (parts.length < 4) return null;
      const space = parts[0];
      const c = [num(parts[1], 1), num(parts[2], 1), num(parts[3], 1)];
      if (c[0] === null || c[1] === null || c[2] === null) return null;
      if (space === 'srgb') {
        return [clamp255(c[0] * 255), clamp255(c[1] * 255),
          clamp255(c[2] * 255), alpha];
      }
      if (space === 'srgb-linear') {
        return fromLinear(c[0], c[1], c[2], alpha);
      }
      const degamma = function(x) {
        return x <= 0.04045 ? x / 12.92 :
          Math.pow((x + 0.055) / 1.055, 2.4);
      };
      if (space === 'display-p3') {
        const r = degamma(c[0]), g = degamma(c[1]), b = degamma(c[2]);
        return xyzToSrgb(
          0.4865709486 * r + 0.2656676932 * g + 0.1982172852 * b,
          0.2289745641 * r + 0.6917385218 * g + 0.0792869141 * b,
          0.0451133819 * g + 1.0439443689 * b, alpha);
      }
      if (space === 'rec2020') {
        const dg = function(x) {
          const ax = Math.abs(x);
          const lin = ax < 0.081 ? ax / 4.5 :
            Math.pow((ax + 0.099) / 1.099, 1 / 0.45);
          return x < 0 ? -lin : lin;
        };
        const r = dg(c[0]), g = dg(c[1]), b = dg(c[2]);
        return xyzToSrgb(
          0.6369580483 * r + 0.1446169036 * g + 0.1688809752 * b,
          0.2627002120 * r + 0.6779980715 * g + 0.0593017165 * b,
          0.0280726930 * g + 1.0609850577 * b, alpha);
      }
      // COLORSPACE-02: color(a98-rgb|prophoto-rgb|xyz|xyz-d50|
      // xyz-d65) bhi CSS Color 4 se -- Chrome computed style
      // mein inhe waisa hi rakhta hai (xyz -> xyz-d65), parse
      // null par camo ghost fail-open leak hota tha.
      if (space === 'xyz' || space === 'xyz-d65') {
        return xyzToSrgb(c[0], c[1], c[2], alpha);
      }
      if (space === 'xyz-d50') {
        return xyzToSrgb(
          0.9555766 * c[0] - 0.0230393 * c[1] + 0.0631636 * c[2],
          -0.0282895 * c[0] + 1.0099416 * c[1] + 0.0210077 * c[2],
          0.0122982 * c[0] - 0.0204830 * c[1] + 1.3299098 * c[2],
          alpha);
      }
      if (space === 'a98-rgb') {
        const dg98 = function(x) {
          return (x < 0 ? -1 : 1) * Math.pow(Math.abs(x), 563 / 256);
        };
        const r = dg98(c[0]), g = dg98(c[1]), b = dg98(c[2]);
        return xyzToSrgb(
          0.5766690429 * r + 0.1855582379 * g + 0.1882286462 * b,
          0.2973449753 * r + 0.6273635663 * g + 0.0752914585 * b,
          0.0270313614 * r + 0.0706888525 * g + 0.9913375368 * b,
          alpha);
      }
      if (space === 'prophoto-rgb') {
        const dgpp = function(x) {
          return Math.abs(x) <= 0.03125 ? x / 16 :
            (x < 0 ? -1 : 1) * Math.pow(Math.abs(x), 1.8);
        };
        const r = dgpp(c[0]), g = dgpp(c[1]), b = dgpp(c[2]);
        const x50 = 0.7977667167 * r + 0.1351816932 * g +
          0.0313473496 * b;
        const y50 = 0.2880748285 * r + 0.7118352343 * g +
          0.0000856539 * b;
        const z50 = 0.8251651007 * b;
        return xyzToSrgb(
          0.9555766 * x50 - 0.0230393 * y50 + 0.0631636 * z50,
          -0.0282895 * x50 + 1.0099416 * y50 + 0.0210077 * z50,
          0.0122982 * x50 - 0.0204830 * y50 + 1.3299098 * z50,
          alpha);
      }
      return null;
    }
    return null;
  };
  // TEXT-HIDDEN-03 ghost rang: fg ko bg par alpha-blend karke
  // (effective = fg*alpha + bg*(1-alpha)) WCAG relative
  // luminance contrast ratio < 1.25 aur blended max channel
  // delta <= 40 toh paint background se alag padha hi nahi ja
  // sakta. Threshold conservative hai: WCAG AA 4.5/3 se bahut
  // neeche, asal low-contrast UI (#aaa/white 2.32, grey-200
  // 1.67, black alpha .20 1.61) bachi rehti hai; boundary
  // grey-230/white 1.248 ghost, grey-225 1.308 keep, black
  // alpha .08 1.196 ghost, alpha .10 1.254 keep. Delta guard
  // hue-different equal-luminance (red/green148 ratio ~1.0)
  // ko bachaata hai. Same-rgb semi-transparent ka blended
  // rang har alpha par bg hi hai, woh bhi yahin pakda jaata hai.
  const ghostColor = function(fg, bg) {
    if (!fg || !bg) return false;
    if (fg.lo || bg.lo) {
      const corners = function(c, alpha) {
        if (!c.lo) return [c];
        const out = [];
        for (let i = 0; i < 8; i++) out.push([
          (i & 1) ? c.hi[0] : c.lo[0],
          (i & 2) ? c.hi[1] : c.lo[1],
          (i & 4) ? c.hi[2] : c.lo[2], alpha]);
        return out;
      };
      const fgs = corners(fg, fg.lo ? fg.hi[3] : fg[3]);
      const bgs = corners(bg, bg[3]);
      for (let i = 0; i < fgs.length; i++) {
        for (let j = 0; j < bgs.length; j++) {
          if (!ghostColor(fgs[i], bgs[j])) return false;
        }
      }
      return true;
    }
    const a = Math.min(1, Math.max(0, fg[3]));
    const eff = [0, 1, 2].map(function(i) {
      return fg[i] * a + bg[i] * (1 - a);
    });
    for (let i = 0; i < 3; i++) {
      if (Math.abs(eff[i] - bg[i]) > 40) return false;
    }
    const lum = function(c) {
      const f = function(v) {
        v = v / 255;
        return v <= 0.03928 ? v / 12.92 :
          Math.pow((v + 0.055) / 1.055, 2.4);
      };
      return 0.2126 * f(c[0]) + 0.7152 * f(c[1]) +
        0.0722 * f(c[2]);
    };
    const le = lum(eff);
    const lb = lum(bg);
    const hi = Math.max(le, lb);
    const lo = Math.min(le, lb);
    return (hi + 0.05) / (lo + 0.05) < 1.25;
  };
  const parentOf = function(node) {
    let next = node.parentElement || null;
    if (!next && node.getRootNode) {
      try {
        const root = node.getRootNode();
        next = root && root.host ? root.host : null;
      } catch (_) {}
    }
    if (!next) {
      try {
        const v = node.ownerDocument &&
          node.ownerDocument.defaultView;
        next = v ? v.frameElement : null;
      } catch (_) {}
    }
    return next;
  };
  // TEXT-HIDDEN-04 effective opacity: element + composed
  // ancestor chain (shadow host / frameElement samet, bounded
  // 64) ke opacity aur filter:opacity() ka product. Descendant
  // ancestor opacity cancel nahi kar sakta -- product hi asal
  // paint alpha hai (opacity .05 ratio 1.117 ghost, .08 1.196
  // ghost, product .3*.3=.09 1.225 ghost, .10 1.254 keep,
  // .20 1.606 keep, .50 3.977 keep, black-on-white).
  // Unknown/unparseable = fail-open (product 1, candidate
  // visible), TEXT-HIDDEN-01 wala sabak: unknown !=
  // transparent. Depth bound par partial product upper bound
  // hai: ghost faisla tab bhi sahi, keep fail-open.
  const scaledColor = function(c, scale) {
  if (!c) return null;
  const out = [c[0], c[1], c[2], c[3] * scale];
  if (c.lo) {
    out.lo = [c.lo[0], c.lo[1], c.lo[2], c.lo[3] * scale];
    out.hi = [c.hi[0], c.hi[1], c.hi[2], c.hi[3] * scale];
  }
  return out;
};
  const filterOpacity = function(cs) {
    try {
      const f = String((cs && cs.filter) || 'none')
        .trim().toLowerCase();
      if (!f || f === 'none') return 1;
      if (f.indexOf('url(') !== -1) return null;
      let prod = 1;
      const re = /opacity\(\s*([0-9]*\.?[0-9]+)(%?)\s*\)/g;
      let m;
      while ((m = re.exec(f)) !== null) {
        let v = parseFloat(m[1]);
        if (!isFinite(v)) return null;
        if (m[2] === '%') v = v / 100;
        prod *= Math.min(1, Math.max(0, v));
      }
      return prod;
    } catch (_) { return null; }
  };
  const opacityProduct = function(el, csOpt) {
    let prod = 1;
    let node = el;
    for (let depth = 0; depth < 64 && node; depth++) {
      try {
        const view = (node.ownerDocument &&
          node.ownerDocument.defaultView) || window;
        const cs = (node === el && csOpt) ? csOpt :
          view.getComputedStyle(node);
        const o = parseFloat(cs.opacity);
        if (!isFinite(o)) return 1;
        prod *= Math.min(1, Math.max(0, o));
        const fo = filterOpacity(cs);
        if (fo === null) return 1;
        prod *= fo;
        if (prod === 0) return 0;
      } catch (_) { return 1; }
      node = parentOf(node);
    }
    return prod;
  };
  // Unknown paint (image/native widget/unparseable rang) tabhi
  // rescue hai jab scale par sabse zyada contrast wala paint
  // (kala ya safed) background se ghost na ho; bg unknown ho
  // toh fail-open visible.
  const unknownPaintVisible = function(scale, bg) {
    if (!bg) return true;
    return !(ghostColor([0, 0, 0, scale], bg) &&
      ghostColor([255, 255, 255, scale], bg));
  };
  // GRADIENT-BG-01: solid/near-solid gradient asal mein ek hi
  // rang hai -- har layer gradient ho aur saare stops ek dusre
  // se <=8 channel / <=0.02 alpha ke andar hon toh effective
  // background wahi rang hai (backgroundColor par composite
  // samet, upar wali opaque layer neeche wali ko dhak deti
  // hai). Transparent gradient ignore (false); asal multi-
  // colour gradient, url()/image-set, chhota background-size
  // ya unparseable stop unknown (null) -- fail-open.
  const solidGradientBg = function(cs, el) {
      // GHOST-GRADIENT-IMAGE-01: background ek rang nahi, rang-
      // range hai. Multi-colour gradient / solid data-SVG /
      // image-set / cross-fade ke saare sambhav rang lo/hi mein;
      // ghost tabhi jab text range ke har kone par camo ho
      // (ghostColor range-aware hai). Partial patch (chhota
      // no-repeat size) alpha-lo 0 ke saath aata hai, taaki
      // patch ke bahar wala ancestor rang bhi range mein rahe --
      // readable surround par text bacha rahega. Unknown image/
      // unparseable stop ab bhi null fail-open.
      try {
        const img = String((cs && cs.backgroundImage) || 'none').trim();
        if (!img || img === 'none') return false;
        const splitTop = function(s) {
          const out = [];
          let depth = 0, start = 0, quote = '';
          for (let p = 0; p < s.length; p++) {
            const ch = s[p];
            if (quote) {
              if (ch === quote && s[p - 1] !== '\\') quote = '';
            } else if (ch === '"' || ch === "'") quote = ch;
            else if (ch === '(') depth++;
            else if (ch === ')') depth--;
            else if (ch === ',' && depth === 0) {
              out.push(s.slice(start, p));
              start = p + 1;
            }
          }
          out.push(s.slice(start));
          return out;
        };
        const mkRange = function(lo, hi) {
          const r = [(lo[0] + hi[0]) / 2, (lo[1] + hi[1]) / 2,
            (lo[2] + hi[2]) / 2, (lo[3] + hi[3]) / 2];
          r.lo = lo.slice();
          r.hi = hi.slice();
          return r;
        };
        const solidRange = function(c) { return mkRange(c, c); };
        const unionRange = function(a, b) {
          if (!a) return b;
          if (!b) return a;
          const lo = [], hi = [];
          for (let i = 0; i < 4; i++) {
            lo.push(Math.min(a.lo[i], b.lo[i]));
            hi.push(Math.max(a.hi[i], b.hi[i]));
          }
          return mkRange(lo, hi);
        };
        const overRange = function(top, under) {
          if (!under) return top;
          if (top.lo[3] >= 1) return top;
          const lo = [255, 255, 255, 1];
          const hi = [0, 0, 0, 0];
          for (let ch = 0; ch < 3; ch++) {
            const tv = [top.lo[ch], top.hi[ch]];
            const ta = [top.lo[3], top.hi[3]];
            const uv = [under.lo[ch], under.hi[ch]];
            const ua = [under.lo[3], under.hi[3]];
            for (let i = 0; i < 2; i++) for (let j = 0; j < 2; j++)
            for (let k = 0; k < 2; k++) for (let l = 0; l < 2; l++) {
              const a = ta[j] + (1 - ta[j]) * ua[l];
              const v = a > 0 ?
                (tv[i] * ta[j] + uv[k] * ua[l] * (1 - ta[j])) / a : 0;
              if (v < lo[ch]) lo[ch] = v;
              if (v > hi[ch]) hi[ch] = v;
            }
          }
          lo[3] = top.lo[3] + (1 - top.lo[3]) * under.lo[3];
          hi[3] = top.hi[3] + (1 - top.hi[3]) * under.hi[3];
          return mkRange(lo, hi);
        };
        const named = {white:[255,255,255,1],black:[0,0,0,1],
          red:[255,0,0,1],green:[0,128,0,1],blue:[0,0,255,1],
          yellow:[255,255,0,1],gray:[128,128,128,1],
          grey:[128,128,128,1],silver:[192,192,192,1],
          maroon:[128,0,0,1],purple:[128,0,128,1],
          fuchsia:[255,0,255,1],lime:[0,255,0,1],
          olive:[128,128,0,1],navy:[0,0,128,1],
          teal:[0,128,128,1],aqua:[0,255,255,1],
          orange:[255,165,0,1],transparent:[0,0,0,0]};
        const anyColor = function(tok) {
          const t = String(tok).trim().toLowerCase();
          if (named[t]) return named[t].slice();
          if (t[0] === '#') {
            let h = t.slice(1);
            if (h.length === 3 || h.length === 4) {
              h = h.split('').map(function(x) { return x + x; }).join('');
            }
            if (h.length !== 6 && h.length !== 8) return null;
            return [parseInt(h.slice(0, 2), 16),
              parseInt(h.slice(2, 4), 16),
              parseInt(h.slice(4, 6), 16),
              h.length === 8 ? parseInt(h.slice(6, 8), 16) / 255 : 1];
          }
          return parseColor(t);
        };
        const svgRange = function(url) {
          // GHOST-SVG-MULTI-01: deterministic data-SVG ke saare shape
          // paints (multi rect/circle/path..., gradient-fill stops,
          // default kala fill, stroke) ka union rang-range; rect
          // coverage (halves/viewBox-full samet) se alpha-lo, warna
          // alpha-lo 0 taaki partial patch ke bahar ancestor rang
          // range mein rahe. Script/image/use/pattern/filter/mask/
          // style/class/g-inheritance/currentColor/var unknown
          // (null) -- fail-open, readable mix bacha rahega.
          try {
            const m = url.match(/^data:image\/svg\+xml(?:;charset=[^;,]+)?(?:;base64)?,([\s\S]*)$/i);
            if (!m) return null;
            let svg = m[1];
            if (/^[\s\S]{0,56};base64,/i.test(url)) {
              svg = atob(svg.replace(/\s/g, ''));
            } else {
              svg = decodeURIComponent(svg);
            }
            if (/<\s*(script|image|use|foreignObject|pattern|filter|mask|animate|style|a)\b/i.test(svg)) return null;
            const svgTag = (svg.match(/<svg\b[^>]*>/i) || [''])[0];
            if (/\b(style|class)\s*=/i.test(svgTag)) return null;
            if (/<g\b[^>]*\b(fill|stroke|style|class|opacity)\s*=/i.test(svg)) return null;
            const attr = function(tag, name) {
              const am = tag.match(new RegExp(name + '\\s*=\\s*["\']([^"\']*)["\']', 'i'));
              return am ? am[1].trim() : null;
            };
            const styleVal = function(tag, name) {
              const style = attr(tag, 'style') || '';
              const sm = style.match(new RegExp('(?:^|;)\\s*' + name + '\\s*:\\s*([^;]+)', 'i'));
              return sm ? sm[1].trim() : null;
            };
            const pick = function(tag, name) {
              const v = styleVal(tag, name);
              return v !== null ? v : attr(tag, name);
            };
            const opOf = function(tag, name) {
              const v = pick(tag, name);
              if (v === null) return 1;
              const n = parseFloat(v);
              if (!isFinite(n)) return -1;
              return Math.min(1, Math.max(0, /%$/.test(v) ? n / 100 : n));
            };
            const paint = function(value, mul) {
              // Rangon ki list, [] = paint nahi, null = unknown.
              if (value === null) value = 'black';
              const v = String(value).trim();
              if (/^none$/i.test(v)) return [];
              if (/var\(|currentColor/i.test(v)) return null;
              const um = v.match(/^url\(\s*['"]?#([A-Za-z0-9_.:-]+)['"]?\s*\)$/i);
              if (um) {
                const gre = new RegExp(
                  '<(?:linear|radial)Gradient\\b[^>]*\\bid\\s*=\\s*["\']' +
                  um[1] + '["\'][^>]*>([\\s\\S]*?)</(?:linear|radial)Gradient>', 'i');
                const gm = svg.match(gre);
                if (!gm || /\bhref\s*=/i.test(gm[0].slice(0, gm[0].indexOf('>')))) return null;
                const stops = gm[1].match(/<stop\b[^>]*>/gi) || [];
                if (!stops.length) return null;
                const out = [];
                for (let i = 0; i < stops.length; i++) {
                  if (/\bclass\s*=/i.test(stops[i])) return null;
                  const so = opOf(stops[i], 'stop-opacity');
                  if (so < 0) return null;
                  const sc = paint(pick(stops[i], 'stop-color'), mul * so);
                  if (!sc || sc.length !== 1) return null;
                  out.push(sc[0]);
                }
                return out;
              }
              if (/^url\(/i.test(v)) return null;
              const c = anyColor(v);
              if (!c) return null;
              c[3] *= mul;
              return [c];
            };
            const vb = (attr(svgTag, 'viewBox') || '').split(/[\s,]+/)
              .map(parseFloat);
            const hasVb = vb.length === 4 && vb.every(isFinite) &&
              vb[2] > 0 && vb[3] > 0;
            const shapes = svg.match(
              /<(rect|circle|ellipse|path|polygon|polyline|line|text)\b[^>]*>/gi) || [];
            if (!shapes.length) return false;
            if (shapes.length > 256) return null;
            let acc = null;
            const covRects = [];
            for (let i = 0; i < shapes.length; i++) {
              const tag = shapes[i];
              const kind = (tag.match(/^<([a-z]+)/i) || [])[1].toLowerCase();
              if (/\bclass\s*=/i.test(tag)) return null;
              const style = attr(tag, 'style') || '';
              if (/var\(/i.test(style)) return null;
              if (/display\s*:\s*none/i.test(style) ||
                  /visibility\s*:\s*(hidden|collapse)/i.test(style) ||
                  /^(hidden|collapse)$/i.test(pick(tag, 'visibility') || '')) {
                continue;
              }
              const op = opOf(tag, 'opacity');
              const fo = opOf(tag, 'fill-opacity');
              const so = opOf(tag, 'stroke-opacity');
              if (op < 0 || fo < 0 || so < 0) return null;
              const fills = paint(pick(tag, 'fill'), op * fo);
              if (fills === null) return null;
              let colors = fills.slice();
              const stroke = pick(tag, 'stroke');
              if (stroke !== null) {
                const sc = paint(stroke, op * so);
                if (sc === null) return null;
                colors = colors.concat(sc);
              }
              for (let j = 0; j < colors.length; j++) {
                acc = unionRange(acc, solidRange(colors[j]));
              }
              // Rect coverage: geometry % ya viewBox units mein ho,
              // transform/clip/rounded na ho, tabhi alpha-lo ka daava.
              if (kind === 'rect' && fills.length &&
                  !/\b(transform|clip-path|mask)\s*=/i.test(tag) &&
                  !(parseFloat(attr(tag, 'rx')) > 0) &&
                  !(parseFloat(attr(tag, 'ry')) > 0)) {
                const axis = function(v, origin, span) {
                  if (v === null) return null;
                  const t = String(v).trim();
                  const n = parseFloat(t);
                  if (!isFinite(n)) return null;
                  if (n === 0) return 0;
                  if (/%$/.test(t)) return n;
                  if (/^-?[0-9.]+(px)?$/i.test(t) && hasVb) {
                    return (n - origin) / span * 100;
                  }
                  return null;
                };
                const x = axis(attr(tag, 'x') || '0', vb[0], vb[2]);
                const y = axis(attr(tag, 'y') || '0', vb[1], vb[3]);
                const w = axis(attr(tag, 'width'), 0, vb[2]);
                const h = axis(attr(tag, 'height'), 0, vb[3]);
                // width/height % wahi hai; units mein span se % banta
                // hai lekin origin ghataana galat hoga -- axis() width
                // par origin 0 deta hai, isliye w/h seedha % hai.
                if (x !== null && y !== null && w !== null && h !== null &&
                    w > 0 && h > 0) {
                  let minA = 1;
                  for (let j = 0; j < fills.length; j++) {
                    if (fills[j][3] < minA) minA = fills[j][3];
                  }
                  covRects.push([x, y, x + w, y + h, minA]);
                }
              }
            }
            if (!acc) return false;
            let coverAlpha = 0;
            if (covRects.length) {
              const xs = [0, 100], ys = [0, 100];
              for (let i = 0; i < covRects.length; i++) {
                xs.push(Math.max(0, Math.min(100, covRects[i][0])));
                xs.push(Math.max(0, Math.min(100, covRects[i][2])));
                ys.push(Math.max(0, Math.min(100, covRects[i][1])));
                ys.push(Math.max(0, Math.min(100, covRects[i][3])));
              }
              const uniq = function(a) {
                return a.sort(function(p, q) { return p - q; })
                  .filter(function(v, i, arr) { return i === 0 || v !== arr[i - 1]; });
              };
              const ux = uniq(xs), uy = uniq(ys);
              if ((ux.length - 1) * (uy.length - 1) <= 4096) {
                coverAlpha = 1;
                for (let xi = 0; xi + 1 < ux.length && coverAlpha > 0; xi++) {
                  for (let yi = 0; yi + 1 < uy.length; yi++) {
                    const cx = (ux[xi] + ux[xi + 1]) / 2;
                    const cy = (uy[yi] + uy[yi + 1]) / 2;
                    let best = 0;
                    for (let i = 0; i < covRects.length; i++) {
                      const r = covRects[i];
                      if (cx >= r[0] && cx <= r[2] && cy >= r[1] &&
                          cy <= r[3] && r[4] > best) best = r[4];
                    }
                    if (best < coverAlpha) coverAlpha = best;
                    if (coverAlpha === 0) break;
                  }
                }
              }
            }
            if (coverAlpha > 0 && hasVb) {
              // viewBox letterbox (preserveAspectRatio meet) par
              // viewport ke bahar transparent band rehta hai; aspect
              // match ya background-size cover ho tabhi daava rakho.
              const par = (attr(svgTag, 'preserveAspectRatio') || '')
                .trim().toLowerCase();
              const bgSize = String((cs && cs.backgroundSize) || '');
              if (par !== 'none' && !/\bcover\b/.test(bgSize)) {
                let okAspect = false;
                try {
                  if (el && el.getBoundingClientRect) {
                    const r = el.getBoundingClientRect();
                    if (r.width > 0 && r.height > 0) {
                      okAspect = Math.abs(
                        (r.width / r.height) / (vb[2] / vb[3]) - 1) < 0.02;
                    }
                  }
                } catch (_) {}
                if (!okAspect) coverAlpha = 0;
              }
            }
            acc.svgFill = !/<svg\b[^>]*\b(width|height)\s*=/i.test(svg);
            acc.lo[3] = coverAlpha;
            if (coverAlpha > acc.hi[3]) acc.hi[3] = coverAlpha;
            return acc;
          } catch (_) { return null; }
        };
        const layerRange = function(t) {
          t = t.trim();
          if (!t || t === 'none') return false;
          let m = t.match(/^(?:-webkit-)?image-set\(([\s\S]*)\)$/i);
          if (m) {
            const cands = splitTop(m[1]);
            let acc = null;
            for (let i = 0; i < cands.length; i++) {
              let cand = cands[i].trim()
                .replace(/\s+(?:[0-9.]+(?:x|dppx|dpi|dpcm)|type\([^)]*\))\s*$/i, '')
                .replace(/\s+type\([^)]*\)\s*$/i, '')
                .replace(/\s+[0-9.]+(?:x|dppx|dpi|dpcm)\s*$/i, '')
                .trim();
              if (/^["']/.test(cand)) cand = 'url(' + cand + ')';
              const r = layerRange(cand);
              if (r === null) return null;
              if (r) acc = unionRange(acc, r);
            }
            return acc || null;
          }
          m = t.match(/^-webkit-cross-fade\(([\s\S]*)\)$/i);
          if (m) {
            const parts = splitTop(m[1]);
            if (parts.length < 2) return null;
            const a = layerRange(parts[0]);
            const b = layerRange(parts[1]);
            if (!a || !b) return null;
            return unionRange(a, b);
          }
          m = t.match(/^url\(\s*(?:"([^"]*)"|'([^']*)'|([^)]*))\s*\)$/i);
          if (m) return svgRange((m[1] || m[2] || m[3] || '').trim());
          m = t.match(/^(?:repeating-)?(?:linear|radial|conic)-gradient\(([\s\S]*)\)$/i);
          if (!m) return null;
          if (/color-mix\(|var\(|env\(/i.test(m[1])) return null;
          const toks = m[1].match(/(?:rgba?|hsla?|hwb|oklch|oklab|lab|lch|color)\([^()]*\)|#[0-9a-f]{3,8}\b|\btransparent\b/gi) || [];
          if (!toks.length) return null;
          const lo = [255, 255, 255, 1];
          const hi = [0, 0, 0, 0];
          for (let ti = 0; ti < toks.length; ti++) {
            const c = anyColor(toks[ti]);
            if (!c) return null;
            for (let ch = 0; ch < 4; ch++) {
              if (c[ch] < lo[ch]) lo[ch] = c[ch];
              if (c[ch] > hi[ch]) hi[ch] = c[ch];
            }
          }
          const r = mkRange(lo, hi);
          r.isGradient = true;
          return r;
        };
        const listAt = function(s, i) {
          const parts = splitTop(String(s || ''));
          return (parts[i % parts.length] || '').trim().toLowerCase();
        };
        const covers = function(li, range) {
          const size = listAt(cs.backgroundSize || 'auto', li);
          const repeat = listAt(cs.backgroundRepeat || 'repeat', li);
          const pos = listAt(cs.backgroundPosition || '0% 0%', li);
          const rt = repeat.split(/\s+/);
          let repX = false, repY = false;
          if (repeat === 'repeat' || repeat === 'space' ||
              repeat === 'round') { repX = repY = true; }
          else if (repeat === 'repeat-x') repX = true;
          else if (repeat === 'repeat-y') repY = true;
          else if (rt.length === 2) {
            repX = rt[0] !== 'no-repeat';
            repY = rt[1] !== 'no-repeat';
          } else if (repeat !== 'no-repeat') return null;
          if (size === 'cover') return true;
          if (size === 'contain' && range.isGradient) return true;
          let areaW = 0, areaH = 0;
          if (el && el.getBoundingClientRect) {
            const rect = el.getBoundingClientRect();
            areaW = rect.width;
            areaH = rect.height;
            const origin = listAt(cs.backgroundOrigin || 'padding-box', li);
            if (origin === 'padding-box') {
              areaW -= (parseFloat(cs.borderLeftWidth) || 0) +
                (parseFloat(cs.borderRightWidth) || 0);
              areaH -= (parseFloat(cs.borderTopWidth) || 0) +
                (parseFloat(cs.borderBottomWidth) || 0);
            } else if (origin === 'content-box') {
              areaW -= (parseFloat(cs.borderLeftWidth) || 0) +
                (parseFloat(cs.borderRightWidth) || 0) +
                (parseFloat(cs.paddingLeft) || 0) +
                (parseFloat(cs.paddingRight) || 0);
              areaH -= (parseFloat(cs.borderTopWidth) || 0) +
                (parseFloat(cs.borderBottomWidth) || 0) +
                (parseFloat(cs.paddingTop) || 0) +
                (parseFloat(cs.paddingBottom) || 0);
            }
          }
          const st = size.split(/\s+/);
          const posT = pos.split(/\s+/);
          const axis = function(tok, area, rep, posTok) {
            if (!tok || tok === 'auto') {
              return !!(range.isGradient || range.svgFill || rep);
            }
            if (tok === 'cover') return true;
            if (tok === 'contain') return !!range.isGradient;
            let sizePx = null;
            if (/%$/.test(tok)) {
              if (!(area > 0)) {
                return parseFloat(tok) >= 100 && rep === false ?
                  true : (rep || parseFloat(tok) >= 100);
              }
              sizePx = parseFloat(tok) / 100 * area;
            } else if (/px$/.test(tok)) sizePx = parseFloat(tok);
            else return null;
            if (!(sizePx > 0)) return false;
            if (rep) return true;
            if (!(area > 0)) return false;
            let off = 0;
            if (posTok && /%$/.test(posTok)) {
              off = (area - sizePx) * parseFloat(posTok) / 100;
            } else if (posTok && /px$/.test(posTok)) {
              off = parseFloat(posTok);
            }
            return off <= 0.5 && off + sizePx >= area - 0.5;
          };
          const cx = axis(st[0], areaW, repX, posT[0]);
          const cy = axis(st.length > 1 ? st[1] : 'auto',
            areaH, repY, posT.length > 1 ? posT[1] : posT[0]);
          if (cx === null || cy === null) return null;
          return cx && cy;
        };
        const layers = splitTop(img);
        let acc = null;
        for (let li = 0; li < layers.length; li++) {
          const range = layerRange(layers[li]);
          if (range === false) continue;
          if (!range) return null;
          const cov = covers(li, range);
          if (cov === null) return null;
          if (!cov) range.lo[3] = 0;
          acc = acc ? overRange(acc, range) : range;
          if (acc.lo[3] >= 0.999) {
            acc.lo[3] = 1;
            acc.hi[3] = 1;
            acc[3] = 1;
            return acc;
          }
        }
        if (!acc || acc.hi[3] === 0) return false;
        const bgc = parseColor(cs.backgroundColor);
        if (!bgc) return null;
        if (bgc[3] === 0) return acc;
        return overRange(acc, solidRange(bgc));
      } catch (_) { return null; }
    }
  const paintVisible = function(cs, scale, eff, anc, el) {
    // TEXT-HIDDEN-04: faded paint ka rescue rang-aware hai;
    // scale 1 par purana hisaab bilkul waisa hi.
    if (scale !== undefined && scale < 1) {
      return camoPaintVisible(cs, eff, anc, scale, el);
    }
    try {
      const gradBg = (cs.backgroundImage &&
          cs.backgroundImage !== 'none') ?
        solidGradientBg(cs, el) : false;
      if (gradBg === null) return true;
      if (gradBg && (gradBg.hi ? gradBg.hi[3] : gradBg[3]) > 0) {
        const clipBg = String(cs.webkitBackgroundClip ||
          cs.backgroundClip || '').toLowerCase() === 'text';
        if (!clipBg || !anc ||
            !ghostColor(scaledColor(gradBg,
              scale === undefined ? 1 : scale), anc)) return true;
      } else if (!alphaZero(cs.backgroundColor)) return true;
      const sides = ['Top', 'Right', 'Bottom', 'Left'];
      for (let i = 0; i < 4; i++) {
        const w = parseFloat(cs['border' + sides[i] + 'Width']);
        const st = cs['border' + sides[i] + 'Style'];
        if (w > 0 && st !== 'none' && st !== 'hidden' &&
            !alphaZero(cs['border' + sides[i] + 'Color'])) return true;
      }
      if (parseFloat(cs.outlineWidth) > 0 && cs.outlineStyle !== 'none' &&
          cs.outlineStyle !== 'hidden' && !alphaZero(cs.outlineColor)) {
        return true;
      }
      if (cs.boxShadow && cs.boxShadow !== 'none') return true;
    } catch (_) {}
    return false;
  };
  // Camouflage mein shape tabhi visible hai jab woh effective /
  // peeche wale background se alag rang ka ho; anc null (unknown
  // peeche) par fail-open visible maano.
  const camoPaintVisible = function(cs, eff, anc, scale, el) {
    const sc = scale === undefined ? 1 : scale;
    try {
      let gradBg = false;
      if (cs.backgroundImage && cs.backgroundImage !== 'none') {
        gradBg = solidGradientBg(cs, el);
        if (gradBg === null) {
          return unknownPaintVisible(sc, anc || eff);
        }
        if (gradBg && (gradBg.hi ? gradBg.hi[3] : gradBg[3]) > 0 &&
            (!anc || !ghostColor(scaledColor(gradBg, sc), anc))) {
          return true;
        }
      }
      if (!gradBg) {
        const bg = parseColor(cs.backgroundColor);
        if (bg && bg[3] > 0 &&
            (!anc || !ghostColor(scaledColor(bg, sc), anc))) {
          return true;
        }
        if (!bg && cs.backgroundColor &&
            !alphaZero(cs.backgroundColor)) {
          return unknownPaintVisible(sc, anc || eff);
        }
      }
      const sides = ['Top', 'Right', 'Bottom', 'Left'];
      for (let i = 0; i < 4; i++) {
        const w = parseFloat(cs['border' + sides[i] + 'Width']);
        const st = cs['border' + sides[i] + 'Style'];
        if (!(w > 0 && st !== 'none' && st !== 'hidden')) continue;
        const bc = parseColor(cs['border' + sides[i] + 'Color']);
        if (bc && bc[3] > 0 &&
            !(ghostColor(scaledColor(bc, sc), eff) && anc &&
              ghostColor(scaledColor(bc, sc), anc))) {
          return true;
        }
        if (!bc && !alphaZero(cs['border' + sides[i] + 'Color'])) {
          return unknownPaintVisible(sc, anc || eff);
        }
      }
      if (parseFloat(cs.outlineWidth) > 0 && cs.outlineStyle !== 'none' &&
          cs.outlineStyle !== 'hidden') {
        const oc = parseColor(cs.outlineColor);
        if (oc && oc[3] > 0 &&
            (!anc || !ghostColor(scaledColor(oc, sc), anc))) {
          return true;
        }
        if (!oc && !alphaZero(cs.outlineColor)) {
          return unknownPaintVisible(sc, anc || eff);
        }
      }
      if (cs.boxShadow && cs.boxShadow !== 'none') {
        if (sc >= 1) return true;
        const sm = String(cs.boxShadow).match(/(?:rgba?|hsla?|hwb|oklch|oklab|lab|lch|color)\([^)]*\)/);
        const shc = sm ? parseColor(sm[0]) : null;
        if (shc ? (shc[3] > 0 &&
              !ghostColor(scaledColor(shc, sc), anc || eff)) :
            unknownPaintVisible(sc, anc || eff)) return true;
      }
    } catch (_) {}
    return false;
  };
  // Effective background: apna layer peeche wale ancestor
  // composite par (SEMI-GRADIENT-01, bounded 64). Unknown
  // layer (multi-colour/url/unparseable) semi ke neeche ho
  // toh unknown (null) -- fail-open.
  const effectiveBg = function(el, cs, view) {
    // SEMI-GRADIENT-01: semi layer (semi-solid gradient
    // transparent backgroundColor par, ya semi bgColor)
    // ancestor chain par composite hota hai -- pehle semi
    // par null (fail-open) tha aur composite-rang camo text
    // leak hota tha. Unknown layer (multi-colour/url/
    // unparseable) semi ke neeche ho toh ab bhi null
    // fail-open; opaque apna ho toh anc unknown null.
    // eff = apna layer anc (peeche wala composite) par;
    // apna transparent ho toh eff = anc. Koi opaque na
    // mile toh default canvas: light mein safed, dark
    // mein unknown. Bounded walk 64.
        const over = function(top, under) {
          const tlo = top.lo || top, thi = top.hi || top;
          if (tlo[3] >= 1) return top;
          if (!under) return null;
          const ulo = under.lo || under, uhi = under.hi || under;
          const lo = [255, 255, 255, 1], hi = [0, 0, 0, 0];
          for (let ch = 0; ch < 3; ch++) {
            const tv = [tlo[ch], thi[ch]], ta = [tlo[3], thi[3]];
            const uv = [ulo[ch], uhi[ch]], ua = [ulo[3], uhi[3]];
            for (let i = 0; i < 2; i++) for (let j = 0; j < 2; j++)
            for (let k = 0; k < 2; k++) for (let l = 0; l < 2; l++) {
              const a = ta[j] + (1 - ta[j]) * ua[l];
              const v = a > 0 ?
                (tv[i] * ta[j] + uv[k] * ua[l] * (1 - ta[j])) / a : 0;
              if (v < lo[ch]) lo[ch] = v;
              if (v > hi[ch]) hi[ch] = v;
            }
          }
          lo[3] = tlo[3] + (1 - tlo[3]) * ulo[3];
          hi[3] = thi[3] + (1 - thi[3]) * uhi[3];
          const out = [(lo[0] + hi[0]) / 2, (lo[1] + hi[1]) / 2,
            (lo[2] + hi[2]) / 2, (lo[3] + hi[3]) / 2];
          out.lo = lo;
          out.hi = hi;
          return out;
        };
    const ovParse = parseColor;
    const ovSolid = solidGradientBg;
    const ovOpacity = opacityProduct;
    const ovParent = parentOf;
    const ovStyle = function(node) {
      try {
        const v = (node.ownerDocument &&
          node.ownerDocument.defaultView) || window;
        return v.getComputedStyle(node);
      } catch (_) { return null; }
    };
    // GHOST-OVERLAP-01: effective background sirf ancestor
    // chain nahi hai -- candidate ke peeche paint hone wala
    // non-ancestor element (absolute sibling overlay, negative
    // z-index, pointer-events:none samet) asal background hai.
    // Bounded scan (6000 element, 2000 painted, 16 layer/target,
    // 8 text rect): peeche wale painted layer cell-coverage se
    // composite hote hain (halves/partial samet; partial par
    // ancestor rang union mein rehta hai isliye readable hissa
    // bacha rehta hai), paint order elementsFromPoint stack se,
    // pointer-events:none / viewport-bahar par sibling z-index/
    // DOM fallback se. Unknown peeche paint (raster/external
    // image, transform, clip-path, filter) cell mein dikhe toh
    // null fail-open; order unknown (non-sibling pe-none,
    // shadow/frame paar) layer ignore = purana fail-open.
    // GHOST-OCCLUSION-01: upar wala (front) overlay bhi
    // naapa jaata hai -- har text-rect cell mein front
    // composite alpha lo >= 0.98 ho toh text occluded
    // (result par occluded flag), partial/semi readable/
    // unknown-alpha (raster/external) front fail-open keep.
    const overlapAdjust = function(el, anc) {
      try {
        if (!el || el.nodeType !== 1) return anc;
        const doc = el.ownerDocument;
        if (!doc) return anc;
        const view = doc.defaultView || window;
        const er = el.getBoundingClientRect();
        if (!(er.width > 0) || !(er.height > 0)) return anc;
        let targets = [];
        let targetsTruncated = false;
        try {
          const range = doc.createRange();
          range.selectNodeContents(el);
          const rects = range.getClientRects();
          for (let i = 0; i < rects.length && targets.length < 8; i++) {
            const r = rects[i];
            if (r.width > 0 && r.height > 0) targets.push(r);
          }
        if (rects.length > 8) targetsTruncated = true;
        } catch (_) {}
        if (!targets.length) targets = [er];
        const root = el.getRootNode ? el.getRootNode() : doc;
        const cache = effectiveBg.__ovCache || (effectiveBg.__ovCache = new WeakMap());
        let list = cache.get(root);
        if (list === undefined) {
          list = null;
          const all = root.querySelectorAll ?
            root.querySelectorAll('*') : [];
          if (all.length <= 6000) {
            list = [];
            for (let i = 0; i < all.length; i++) {
              const o = all[i];
              try {
                const r = o.getBoundingClientRect();
                if (!(r.width > 0) || !(r.height > 0)) continue;
                const cs = ovStyle(o);
                if (!cs || cs.display === 'none' ||
                    cs.visibility === 'hidden' ||
                    cs.visibility === 'collapse') continue;
                const hasImg = cs.backgroundImage &&
                  cs.backgroundImage !== 'none';
                const bgc = ovParse(cs.backgroundColor);
                if (!hasImg && !(bgc && bgc[3] > 0)) continue;
                let unknown = false;
                if (cs.transform && cs.transform !== 'none') {
                  unknown = true;
                }
                if (cs.clipPath && cs.clipPath !== 'none') {
                  unknown = true;
                }
                const filt = String(cs.filter || 'none')
                  .trim().toLowerCase();
                if (filt && filt !== 'none' &&
                    filt.replace(/opacity\([^)]*\)/g, '').trim()) {
                  unknown = true;
                }
                let radius = 0;
                const rads = [cs.borderTopLeftRadius,
                  cs.borderTopRightRadius, cs.borderBottomRightRadius,
                  cs.borderBottomLeftRadius];
                for (let k = 0; k < 4; k++) {
                  const v = parseFloat(rads[k]);
                  if (isFinite(v) && v > radius) radius = v;
                }
                list.push({ o: o, r: r, cs: cs,
                  unknown: unknown, radius: radius });
              } catch (_) {}
            }
          }
          cache.set(root, list);
        }
        if (!list || list.length > 2000) return anc;
        const ancSet = new Set();
        let p = ovParent(el);
        for (let d = 0; d < 64 && p; d++) {
          ancSet.add(p);
          p = ovParent(p);
        }
        const layerOf = function(en) {
          if (en.unknown) return null;
          let c = null;
          try {
            c = ovParse(en.cs.backgroundColor);
            if (en.cs.backgroundImage &&
                en.cs.backgroundImage !== 'none') {
              const g = ovSolid(en.cs, en.o);
              if (g === null) return null;
              if (g) c = g;
            }
          } catch (_) { return null; }
          if (!c) return null;
          const prod = ovOpacity(en.o, en.cs);
          if (!(prod > 0)) return false;
          if (prod >= 1) return c;
          const out = [c[0], c[1], c[2], c[3] * prod];
          if (c.lo) {
            out.lo = [c.lo[0], c.lo[1], c.lo[2], c.lo[3] * prod];
            out.hi = [c.hi[0], c.hi[1], c.hi[2], c.hi[3] * prod];
          }
          return out;
        };
        const layerKey = function(cs) {
          const zn = (!cs || cs.zIndex === 'auto' ||
            cs.zIndex === undefined || cs.zIndex === null) ?
            null : parseInt(cs.zIndex, 10);
          const pos = cs ? cs.position : 'static';
          if (pos !== 'static' && zn !== null && isFinite(zn) &&
              zn < 0) return [-1, zn];
          if (pos === 'static') return [0, 0];
          if (zn !== null && isFinite(zn) && zn > 0) return [2, zn];
          return [1, 0];
        };
        const elKey = layerKey(ovStyle(el));
        const stackIdx = function(t) {
          const cx = (t.left + t.right) / 2;
          const cy = (t.top + t.bottom) / 2;
          if (!(cx >= 0 && cy >= 0 &&
              cx <= (view.innerWidth || 0) &&
              cy <= (view.innerHeight || 0))) return null;
          try {
            return (root.elementsFromPoint ? root : doc)
              .elementsFromPoint(cx, cy);
          } catch (_) { return null; }
        };
        const orderOf = function(en, stack) {
          if (stack) {
            let ei = -1;
            let oi = -1;
            for (let i = 0; i < stack.length; i++) {
              if (oi < 0 && stack[i] === en.o) oi = i;
              if (ei < 0 && (stack[i] === el ||
                  (el.contains && el.contains(stack[i])))) ei = i;
            }
            if (ei >= 0 && oi >= 0) {
              return oi > ei ? 'behind' : 'front';
            }
          }
          if (!en.o.parentNode ||
              en.o.parentNode !== el.parentNode) return 'unknown';
          const ok = layerKey(en.cs);
          if (ok[0] !== elKey[0]) {
            return ok[0] < elKey[0] ? 'behind' : 'front';
          }
          if (ok[0] === 0) return 'behind';
          if (ok[1] !== elKey[1]) {
            return ok[1] < elKey[1] ? 'behind' : 'front';
          }
          return (en.o.compareDocumentPosition(el) & 4) ?
            'behind' : 'front';
        };
        let union = null;
        let anyBehind = false;
        let occludedAll = !targetsTruncated;
        let behindUnknown = false;
        const unionInto = function(c) {
          const lo = c.lo || c;
          const hi = c.hi || c;
          if (!union) {
            union = [c[0], c[1], c[2], c[3]];
            union.lo = [lo[0], lo[1], lo[2], lo[3]];
            union.hi = [hi[0], hi[1], hi[2], hi[3]];
            return;
          }
          for (let ch = 0; ch < 4; ch++) {
            if (lo[ch] < union.lo[ch]) union.lo[ch] = lo[ch];
            if (hi[ch] > union.hi[ch]) union.hi[ch] = hi[ch];
            union[ch] = (union.lo[ch] + union.hi[ch]) / 2;
          }
        };
        for (let ti = 0; ti < targets.length; ti++) {
          const t = targets[ti];
          const stack = stackIdx(t);
          const layers = [];
          const frontLayers = [];
          for (let i = 0; i < list.length; i++) {
            const en = list[i];
            if (en.o === el || ancSet.has(en.o)) continue;
            if (el.contains && el.contains(en.o)) continue;
            const rr = {
              left: en.r.left + en.radius,
              right: en.r.right - en.radius,
              top: en.r.top + en.radius,
              bottom: en.r.bottom - en.radius
            };
            if (rr.right <= rr.left || rr.bottom <= rr.top) continue;
            if (rr.right <= t.left || rr.left >= t.right ||
                rr.bottom <= t.top || rr.top >= t.bottom) continue;
            const ord = orderOf(en, stack);
            if (ord !== 'behind' && ord !== 'front') continue;
            const c = layerOf(en);
            if (c === false) continue;
            if (ord === 'front' && c === null) continue;
            let si = -1;
            if (stack) {
              for (let s = 0; s < stack.length; s++) {
                if (stack[s] === en.o) { si = s; break; }
              }
            }
            if (ord === 'front') {
              frontLayers.push({ en: en, rr: rr, c: c, si: si });
            } else {
              layers.push({ en: en, rr: rr, c: c, si: si });
            }
            if (layers.length + frontLayers.length > 16) return anc;
          }
          if (!layers.length && !frontLayers.length) {
            occludedAll = false;
            if (anc) unionInto(anc);
            continue;
          }
          if (layers.length) anyBehind = true;
          layers.sort(function(a, b) {
            if (a.si >= 0 && b.si >= 0) return a.si - b.si;
            const ka = layerKey(a.en.cs);
            const kb = layerKey(b.en.cs);
            if (ka[0] !== kb[0]) return kb[0] - ka[0];
            if (ka[1] !== kb[1]) return kb[1] - ka[1];
            return (a.en.o.compareDocumentPosition(b.en.o) & 4) ?
              1 : -1;
          });
          const xs = [t.left, t.right];
          const ys = [t.top, t.bottom];
          const allLayers = layers.concat(frontLayers);
          for (let i = 0; i < allLayers.length; i++) {
            const rr = allLayers[i].rr;
            xs.push(Math.max(t.left, Math.min(t.right, rr.left)));
            xs.push(Math.max(t.left, Math.min(t.right, rr.right)));
            ys.push(Math.max(t.top, Math.min(t.bottom, rr.top)));
            ys.push(Math.max(t.top, Math.min(t.bottom, rr.bottom)));
          }
          const uniq = function(a) {
            a.sort(function(x, y) { return x - y; });
            return a.filter(function(v, i) {
              return i === 0 || v - a[i - 1] > 0.01;
            });
          };
          const ux = uniq(xs);
          const uy = uniq(ys);
          if (ux.length > 18 || uy.length > 18) return anc;
          for (let xi = 0; xi + 1 < ux.length; xi++) {
            for (let yi = 0; yi + 1 < uy.length; yi++) {
              const cx = (ux[xi] + ux[xi + 1]) / 2;
              const cy = (uy[yi] + uy[yi + 1]) / 2;
              let acc = anc;
              for (let i = layers.length - 1; i >= 0; i--) {
                const rr = layers[i].rr;
                if (cx < rr.left || cx > rr.right ||
                    cy < rr.top || cy > rr.bottom) continue;
                const c = layers[i].c;
                if (c === null) {
                  acc = null;
                } else if (!acc) {
                  if ((c.lo ? c.lo[3] : c[3]) >= 1) acc = c;
                } else {
                  acc = over(c, acc);
                }
              }
              if (!acc) behindUnknown = true;
              else unionInto(acc);
              let remain = 1;
              for (let i = 0; i < frontLayers.length; i++) {
                const rr = frontLayers[i].rr;
                if (cx < rr.left || cx > rr.right ||
                    cy < rr.top || cy > rr.bottom) continue;
                const fc = frontLayers[i].c;
                remain *= 1 - (fc.lo ? fc.lo[3] : fc[3]);
              }
              if (1 - remain < 0.98) occludedAll = false;
            }
          }
        }
        if (occludedAll) {
          const base = (anyBehind && union) ? union :
            (anc || [0, 0, 0, 1]);
          const out = [base[0], base[1], base[2], base[3]];
          if (base.lo) {
            out.lo = base.lo.slice();
            out.hi = base.hi.slice();
          }
          out.occluded = true;
          return out;
        }
        if (behindUnknown) return null;
        return anyBehind ? union : anc;
      } catch (_) { return anc; }
    };
    const layers = [];
    let node = el;
    let ncs = cs;
    let behind = null;
    let exhausted = false;
    let stoppedUnknown = false;
    for (let depth = 0; depth < 64 && node; depth++) {
      let c = null;
      let unknown = false;
      try {
        c = parseColor(ncs.backgroundColor);
        if (ncs.backgroundImage &&
            ncs.backgroundImage !== 'none') {
          const gradBg = solidGradientBg(ncs, node);
          if (gradBg === null) unknown = true;
          else if (gradBg) c = gradBg;
        }
      } catch (_) { unknown = true; }
      if (unknown || !c) { stoppedUnknown = true; break; }
      layers.push(c);
      if (layers.length > 1 && (c.lo ? c.lo[3] : c[3]) >= 1) {
        exhausted = true;
        break;
      }
      node = parentOf(node);
      if (node) {
        try { ncs = view.getComputedStyle(node); } catch (_) {
          stoppedUnknown = true;
          break;
        }
      }
    }
    if (!layers.length) return null;
    if (!exhausted && !stoppedUnknown && !node) {
      let scheme = '';
      try {
        scheme = String(view.getComputedStyle(
          view.document.documentElement).colorScheme || '');
      } catch (_) {}
      const darkOnly = scheme.indexOf('dark') !== -1 &&
        scheme.indexOf('light') === -1;
      behind = darkOnly ? null : [255, 255, 255, 1];
    }
    let anc = behind;
    for (let i = layers.length - 1; i >= 1; i--) {
      anc = over(layers[i], anc);
    }
    anc = overlapAdjust(el, anc);
    if (anc && anc.occluded) {
      return { eff: anc, anc: anc, occluded: true };
    }
    if ((layers[0].hi ? layers[0].hi[3] : layers[0][3]) === 0) {
      return anc ? { eff: anc, anc: anc } : null;
    }
    const eff = over(layers[0], anc);
    return eff ? { eff: eff, anc: anc } : null;
  };
  const indentGhost = function(el, cs, view) {
    try {
      if (el.tagName === 'TEXTAREA') return false;
      const indent = parseFloat(cs.textIndent);
      if (!isFinite(indent) || indent >= 0) return false;
      const rect = el.getBoundingClientRect();
      if (!(rect.width > 0) || !(rect.height > 0)) return false;
      if (el.tagName === 'INPUT') {
        const txt = String(el.value || '') +
          String(el.getAttribute && el.getAttribute('placeholder') || '');
        const est = txt.length * (parseFloat(cs.fontSize) || 0);
        return indent <= -(rect.width + est);
      }
      const doc = el.ownerDocument;
      const de = doc && doc.documentElement;
      const sx = view.scrollX || 0;
      const sy = view.scrollY || 0;
      const docW = Math.max((de && de.scrollWidth) || 0,
        view.innerWidth || 0);
      const docH = Math.max((de && de.scrollHeight) || 0,
        view.innerHeight || 0);
      let clip = {
        left: -sx, top: -sy,
        right: docW > 0 ? docW - sx : Infinity,
        bottom: docH > 0 ? docH - sy : Infinity
      };
      let node = el;
      for (let depth = 0; depth < 64 && node; depth++) {
        let ncs = node === el ? cs : null;
        try { ncs = ncs || view.getComputedStyle(node); } catch (_) {
          break;
        }
        const clipX = ncs.overflowX === 'hidden' ||
          ncs.overflowX === 'clip' || ncs.overflowX === 'auto' ||
          ncs.overflowX === 'scroll';
        const clipY = ncs.overflowY === 'hidden' ||
          ncs.overflowY === 'clip' || ncs.overflowY === 'auto' ||
          ncs.overflowY === 'scroll';
        if (clipX || clipY) {
          const nr = node.getBoundingClientRect();
          if (clipX) {
            clip.left = Math.max(clip.left, nr.left);
            clip.right = Math.min(clip.right, nr.right);
          }
          if (clipY) {
            clip.top = Math.max(clip.top, nr.top);
            clip.bottom = Math.min(clip.bottom, nr.bottom);
          }
        }
        node = parentOf(node);
      }
      const range = doc.createRange();
      range.selectNodeContents(el);
      const rects = range.getClientRects();
      let any = false;
      for (let i = 0; i < rects.length; i++) {
        const r = rects[i];
        if (r.width === 0 && r.height === 0) continue;
        any = true;
        if (r.right > clip.left && r.left < clip.right &&
            r.bottom > clip.top && r.top < clip.bottom) return false;
      }
      return any;
    } catch (_) { return false; }
  };
  const textGhost = function(el, csOpt) {
    try {
      const tag = el.tagName;
      const view = (el.ownerDocument && el.ownerDocument.defaultView) || window;
      const cs = csOpt || view.getComputedStyle(el);
      const opProd = opacityProduct(el, cs);
      const faded = opProd < 1;
      const font0 = parseFloat(cs.fontSize) === 0;
      const fillStr = cs.webkitTextFillColor || cs.color;
      const fill0 = alphaZero(fillStr);
      const fill = parseColor(fillStr);
      const bgInfo = effectiveBg(el, cs, view);
      if (bgInfo && bgInfo.occluded) return true;
      const camo = !!(!font0 && !fill0 && fill && fill[3] > 0 &&
        bgInfo && ghostColor(scaledColor(fill, opProd), bgInfo.eff));
      const indent = indentGhost(el, cs, view);
      // Native paint (canvas/img/select/checkbox...) ka rang
      // unknown hai: faded tabhi ghost jab sabse zyada
      // contrast wala paint bhi eff aur anc dono par ghost ho.
      const nativeFade = !!(faded && bgInfo &&
        !unknownPaintVisible(opProd, bgInfo.eff) &&
        !unknownPaintVisible(opProd, bgInfo.anc || bgInfo.eff));
      if (!font0 && !fill0 && !camo && !indent && !nativeFade) {
        return false;
      }
      const nativeTag = ['CANVAS', 'IMG', 'VIDEO', 'IFRAME',
        'EMBED', 'OBJECT', 'svg', 'SELECT'].indexOf(tag) !== -1;
      let nativeInput = false;
      if (tag === 'INPUT') {
        const t = String(el.getAttribute('type') || 'text').toLowerCase();
        nativeInput = ['checkbox', 'radio', 'range', 'color',
          'file', 'date', 'time', 'month', 'week',
          'datetime-local'].indexOf(t) !== -1;
      }
      if ((nativeTag || nativeInput) && !nativeFade) return false;
      const eff = bgInfo ? bgInfo.eff : null;
      const anc = bgInfo ? bgInfo.anc : null;
      const docVisible = function(r) {
        try {
          const de = el.ownerDocument &&
            el.ownerDocument.documentElement;
          const docW = Math.max((de && de.scrollWidth) || 0,
            view.innerWidth || 0);
          const docH = Math.max((de && de.scrollHeight) || 0,
            view.innerHeight || 0);
          if (!(docW > 0) || !(docH > 0)) return true;
          return r.right > -(view.scrollX || 0) &&
            r.bottom > -(view.scrollY || 0) &&
            r.left < docW - (view.scrollX || 0) &&
            r.top < docH - (view.scrollY || 0);
        } catch (_) { return true; }
      };
      const visiblePaint = function(mode) {
        if (mode === 'camo' ?
            camoPaintVisible(cs, eff, anc, opProd, el) :
            paintVisible(cs, opProd, eff, anc, el)) return true;
        if (mode === 'base' && !font0 && !faded) {
          if (cs.textShadow && cs.textShadow !== 'none') return true;
          if (cs.textDecorationLine && cs.textDecorationLine !== 'none' &&
              !alphaZero(cs.textDecorationColor)) return true;
        }
        if (mode === 'camo' || (faded && mode === 'base')) {
          if (cs.textShadow && cs.textShadow !== 'none') {
            const sm = String(cs.textShadow)
              .match(/(?:rgba?|hsla?|hwb|oklch|oklab|lab|lch|color)\([^)]*\)/);
            const sc = sm ? parseColor(sm[0]) : null;
            if (sc ? (sc[3] > 0 &&
                  !ghostColor(scaledColor(sc, opProd), eff)) :
                unknownPaintVisible(opProd, eff)) return true;
          }
          if (cs.textDecorationLine && cs.textDecorationLine !== 'none') {
            const dc = parseColor(cs.textDecorationColor);
            if (dc ? (dc[3] > 0 &&
                  !ghostColor(scaledColor(dc, opProd), eff)) :
                (!alphaZero(cs.textDecorationColor) &&
                  unknownPaintVisible(opProd, eff))) return true;
          }
        }
        if (mode === 'indent' && cs.textShadow &&
            cs.textShadow !== 'none') {
          const sm = String(cs.textShadow).match(/(?:rgba?|hsla?|hwb|oklch|oklab|lab|lch|color)\([^)]*\)/);
          const shc = sm ? parseColor(sm[0]) : null;
          const shadowVisible = shc ? (shc[3] > 0 &&
              !ghostColor(scaledColor(shc, opProd), eff)) :
            unknownPaintVisible(opProd, eff);
          const nums = String(cs.textShadow).match(/-?[0-9.]+px/g) || [];
          for (let i = 0; i < nums.length; i++) {
            if (Math.abs(parseFloat(nums[i])) > 200 &&
                shadowVisible) return true;
          }
        }
        const pseudos = ['::before', '::after'];
        for (let i = 0; i < pseudos.length; i++) {
          try {
            const ps = view.getComputedStyle(el, pseudos[i]);
            if (!ps) continue;
            if (mode === 'indent' && ps.position !== 'absolute' &&
                ps.position !== 'fixed') continue;
            const psOpacity = parseFloat(ps.opacity);
            const psFilter = filterOpacity(ps);
            const psProd = opProd *
              (isFinite(psOpacity) ?
                Math.min(1, Math.max(0, psOpacity)) : 1) *
              (psFilter === null ? 1 : psFilter);
            if (mode === 'camo' ?
                camoPaintVisible(ps, eff, eff, psProd, el) :
                paintVisible(ps, psProd, eff, eff, el)) return true;
            if (ps.content && ps.content !== 'none' &&
                ps.content !== 'normal' && ps.content !== '""' &&
                ps.content !== "''" && parseFloat(ps.fontSize) > 0) {
              const pf = parseColor(ps.webkitTextFillColor || ps.color);
              if (pf ? (pf[3] > 0 &&
                    (!eff ||
                      !ghostColor(scaledColor(pf, psProd), eff))) :
                  (!alphaZero(ps.webkitTextFillColor || ps.color) &&
                    unknownPaintVisible(psProd, eff))) {
                return true;
              }
            }
          } catch (_) {}
        }
        if (mode !== 'indent' &&
            (tag === 'INPUT' || tag === 'TEXTAREA') &&
            el.getAttribute && el.getAttribute('placeholder')) {
          try {
            const ph = view.getComputedStyle(el, '::placeholder');
            if (ph && parseFloat(ph.fontSize) > 0 &&
                parseFloat(ph.opacity || '1') > 0) {
              const phOpacity = parseFloat(ph.opacity || '1');
              const phFilter = filterOpacity(ph);
              const phProd = opProd *
                Math.min(1, Math.max(0, phOpacity)) *
                (phFilter === null ? 1 : phFilter);
              const pf = parseColor(ph.webkitTextFillColor || ph.color);
              if (pf ? (pf[3] > 0 &&
                    (!eff ||
                      !ghostColor(scaledColor(pf, phProd), eff))) :
                  (!alphaZero(ph.webkitTextFillColor || ph.color) &&
                    unknownPaintVisible(phProd, eff))) {
                return true;
              }
            }
          } catch (_) {}
        }
        const scopes = [el];
        if (el.shadowRoot) scopes.push(el.shadowRoot);
        for (let s = 0; s < scopes.length; s++) {
          const desc = scopes[s].querySelectorAll ?
            scopes[s].querySelectorAll('*') : [];
          const cap = Math.min(desc.length, 200);
          for (let i = 0; i < cap; i++) {
            const d = desc[i];
            try {
              const dr = d.getBoundingClientRect();
              if (dr.width === 0 && dr.height === 0) continue;
              if (!docVisible(dr)) continue;
              const dcs = view.getComputedStyle(d);
              if (dcs.display === 'none' || dcs.visibility === 'hidden' ||
                  parseFloat(dcs.opacity) === 0) continue;
              const dProd = opacityProduct(d, dcs);
              if (mode === 'camo' ?
                  camoPaintVisible(dcs, eff, eff, dProd, d) :
                  paintVisible(dcs, dProd, eff, eff, d)) return true;
              const dt = d.tagName;
              if ((dt === 'svg' || dt === 'IMG' || dt === 'CANVAS' ||
                   dt === 'VIDEO' || dt === 'INPUT' || dt === 'SELECT' ||
                   dt === 'TEXTAREA') && dr.width > 0 && dr.height > 0 &&
                  unknownPaintVisible(dProd, eff)) {
                return true;
              }
              let hasText = false;
              for (let j = 0; j < d.childNodes.length; j++) {
                if (d.childNodes[j].nodeType === 3 &&
                    d.childNodes[j].textContent.trim()) {
                  hasText = true;
                  break;
                }
              }
              if (hasText && parseFloat(dcs.fontSize) > 0) {
                const df = parseColor(
                  dcs.webkitTextFillColor || dcs.color);
                if (df ? (df[3] > 0 &&
                      (!eff ||
                        !ghostColor(scaledColor(df, dProd), eff))) :
                    (!alphaZero(dcs.webkitTextFillColor || dcs.color) &&
                      unknownPaintVisible(dProd, eff))) {
                  return true;
                }
              }
            } catch (_) {}
          }
        }
        return false;
      };
      if (nativeTag || nativeInput) {
        return nativeFade && !visiblePaint('camo');
      }
      if ((font0 || fill0) && !visiblePaint('base')) return true;
      if (camo && !visiblePaint('camo')) return true;
      if (indent && !visiblePaint('indent')) return true;
      if (nativeFade && !visiblePaint('camo')) return true;
      return false;
    } catch (_) { return false; }
  };
  const candidateHidden = function(el) {
    try {
      const view = (el.ownerDocument && el.ownerDocument.defaultView) || window;
      const style = view.getComputedStyle(el);
      const rect = el.getBoundingClientRect();
      return style.display === 'none' || style.visibility === 'hidden' ||
        style.visibility === 'collapse' ||
        geoHidden(el) ||
        hardHidden(el) || inertOf(el) || textGhost(el, style);
    } catch (_) { return false; }
  };

  let incomplete = false;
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
    // CANDIDATE-HIDDEN-01: vendored capture self-opacity rokta hai
    // par ancestor-hidden (opacity/clip/aria wrapper) candidate
    // naam ke saath de deta tha -- browse discover visible-only hai
    // (includeHidden browse mein mana hai), isliye yahan filter.
    // Intentional filter hai, truncated/skipped nahi.
    try {
      const rect = node.getBoundingClientRect();
      if (geoHidden(node) || hardHidden(node) || inertOf(node) ||
          textGhost(node)) continue;
    } catch (_) {}
    const sensitive = node.matches('input[type=password i],[autocomplete*="password" i],[autocomplete*="one-time-code" i]');
    nodes.push(node);
    let entryName = stripGeoGhostText(node, String(entry.name || ''));
    const hiddenTexts = hiddenLabelTexts(node);
    if (hiddenTexts &&
        hiddenTexts.indexOf(entryName.replace(/\s+/g, ' ').trim()) !== -1) {
      entryName = node.getAttribute('placeholder') ||
        (node.localName === 'canvas' ? (node.getAttribute('title') || '') : '') ||
        node.getAttribute('name') || '';
    }
    const hrefEl = node.closest ? node.closest('a[href]') : null;
    metadata.push({
      tag:node.localName, type:fieldValue(node.getAttribute("type")||""),
      id:sensitive?null:fieldValue(node.id),
      role:nameValue(String(entry.role||"")),
      name:sensitive || node.readOnly || node.isContentEditable ? "" : nameValue(entryName),
      disabled:!!node.disabled||node.getAttribute("aria-disabled")==="true"||inertOf(node),
      sensitive:sensitive, hidden:candidateHidden(node),
      href:destValue(effectiveHref(hrefEl)),
      formaction:destValue(effectiveFormDest(node, node.localName)),
      tok:tokOf(node)
    });
  }
  nodes.__nxMeta = JSON.stringify({metadata, truncated:!!snapshot.truncated||skipped,url:location.href,title:nameValue(String(document.title||"")),focusIndex:nodes.indexOf(document.activeElement)});
  return nodes;
}
