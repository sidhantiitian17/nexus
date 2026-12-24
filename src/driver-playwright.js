import {
  documentReplacedDetails,
  lifecycleSatisfied,
  replacementDecision,
} from './document-identity.js';
import { ErrorCode, NexusError, toNexusError } from './errors.js';
import {
  buildIsolatedEnv,
  cleanupSessionDir,
  createIsolatedSessionDir,
  resolveChromeExecutable,
} from './isolation.js';
import { elapsedMs, nowNs } from './metrics.js';
import {
  isSensitiveField,
  redactCdpUrl,
  redactSensitiveText,
  sanitizePageText,
  stripUrlUserinfo,
  validateCdpUrl,
  validateNavigationUrl,
} from './security.js';

/**
 * Launch/connect budget for an operation with the given deadline.
 *
 * The executor enforces the operation deadline with its own timer. If the
 * browser launch/connect is given the full deadline, both timers expire
 * together and which error surfaces (BROWSER_LAUNCH_FAILED vs TIMEOUT)
 * depends on machine load. Reserving a margin strictly inside the deadline
 * makes launch failures classify deterministically, and leaves room for
 * cleanup and error propagation before the deadline fires.
 *
 * @param {number} timeoutMs operation deadline in milliseconds
 * @returns {number} launch/connect timeout, always < timeoutMs for finite input
 */
export function launchTimeoutFor(timeoutMs) {
  if (!Number.isFinite(timeoutMs) || timeoutMs <= 0) return timeoutMs;
  let reserveMs = Math.min(500, Math.max(50, Math.round(timeoutMs * 0.2)));
  if (reserveMs >= timeoutMs) reserveMs = timeoutMs / 2;
  return Math.max(1, Math.floor(timeoutMs - reserveMs));
}

/**
 * Browser driver backed by playwright-core using either:
 * 1) Isolated Chrome launch (chromiumSandbox: true, absolute executablePath, private pipe, isolated HOME/XDG)
 * 2) Optional authorized loopback CDP endpoint via an isolated browser.newContext()
 */
// INERT-01: fill/press guard ke liye inert/disabled hisaab --
// native JS_PREPARE_FILL / JS_FOCUS_ELEMENT wala hi niyam.
// Playwright evaluate mein function serialize hota hai, isliye
// self-contained hai (closure nahi).
export function isInertOrDisabled(el) {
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
  return Boolean(el.disabled ||
    (el.getAttribute && el.getAttribute('aria-disabled') === 'true') ||
    inertOf(el));
}

export class PlaywrightBrowserDriver {
  /**
   * @param {{
   *   executablePath?: string,
   *   cdpUrl?: string,
   *   runtimeDir?: string,
   *   allowFileUrls?: boolean,
   *   headless?: boolean
   * }} [options]
   */
  constructor(options = {}) {
    this.options = options;
    this.browser = null;
    this.context = null;
    this.page = null;
    this.sessionDirs = null;
    this.connectedOverCdp = false;
    this.executablePath = null;
    this.coldStartMs = null;
    this.closed = false;

    this.epoch = 0;
    // RESET-ISOLATION-01: origins committed this session, so
    // reset clears storage for all of them, not just current.
    this.visitedOrigins = new Set();
    this.refMap = new Map();
    this.lastRefNum = 0;
    this._launchPromise = null;
  }

  getInfo() {
    return {
      backend: 'playwright-core',
      mode: this.connectedOverCdp ? 'cdp-isolated-context' : 'launch-sandboxed-pipe',
      chromiumSandbox: this.connectedOverCdp ? undefined : true,
      executablePath: this.executablePath,
      cdpConfigured: Boolean(this.options.cdpUrl),
      cdpUrl: redactCdpUrl(this.options.cdpUrl),
      isolatedRoot: this.sessionDirs?.root || null,
      coldStartMs: this.coldStartMs,
      warm: Boolean(this.page && !this.page.isClosed()),
      epoch: this.epoch,
    };
  }

  async ensureReady(timeoutMs = 10000) {
    if (this.closed) {
      throw new NexusError(ErrorCode.SESSION_CLOSED, 'Browser session is already closed');
    }
    if (this.page && !this.page.isClosed()) {
      return { coldStarted: false, coldStartMs: this.coldStartMs };
    }
    if (!this._launchPromise) {
      // Bound the whole init (module import, connect/launch, context and
      // page creation), not just the Playwright call: under load the import
      // alone can outlast the operation deadline, and the executor would
      // mask the launch failure as a generic TIMEOUT. The launch budget
      // stays strictly inside the operation deadline (launchTimeoutFor),
      // so BROWSER_LAUNCH_FAILED always surfaces first.
      const launchMs = launchTimeoutFor(timeoutMs);
      const initPromise = this._initSession(launchMs);
      let timer;
      const deadlinePromise = new Promise((_, reject) => {
        timer = setTimeout(() => {
          reject(new NexusError(
            ErrorCode.BROWSER_LAUNCH_FAILED,
            `Failed to initialize Chrome: launch exceeded ${launchMs}ms`,
            {
              executablePath: this.executablePath,
              cdpConfigured: Boolean(this.options.cdpUrl),
              cdpOrigin: redactCdpUrl(this.options.cdpUrl),
              chromiumSandbox: this.options.cdpUrl ? undefined : true,
            }
          ));
        }, launchMs);
      });
      const bounded = Promise.race([initPromise, deadlinePromise])
        .finally(() => clearTimeout(timer));
      // If the deadline wins, a late init success must not leak a browser;
      // a late init failure was already reported as BROWSER_LAUNCH_FAILED.
      bounded.catch(() => {
        initPromise.then(() => this._cleanupResources(), () => {});
      });
      this._launchPromise = bounded;
      // Retain the launch slot until init actually settles so a second
      // launch cannot race the first one's resources.
      const clearLaunchSlot = () => {
        if (this._launchPromise === bounded) this._launchPromise = null;
      };
      initPromise.then(clearLaunchSlot, clearLaunchSlot);
    }
    return this._launchPromise;
  }

  async _initSession(timeoutMs) {
    const start = nowNs();
    let safeCdpUrl = null;
    try {
      if (this.options.cdpUrl) {
        safeCdpUrl = validateCdpUrl(this.options.cdpUrl);
        this.connectedOverCdp = true;
        const { chromium } = await import('playwright-core');
        this.browser = await chromium.connectOverCDP(safeCdpUrl, { timeout: timeoutMs });
        this.context = await this.browser.newContext({
          viewport: { width: 1280, height: 800 },
        });
        this.page = await this.context.newPage();
      } else {
        this.connectedOverCdp = false;
        this.executablePath = resolveChromeExecutable(this.options.executablePath);
        this.sessionDirs = createIsolatedSessionDir(this.options.runtimeDir);
        const env = buildIsolatedEnv(this.sessionDirs);
        const { chromium } = await import('playwright-core');

        this.browser = await chromium.launch({
          executablePath: this.executablePath,
          chromiumSandbox: true,
          headless: this.options.headless !== false,
          env,
          timeout: timeoutMs,
          args: [
            '--no-first-run',
            '--no-default-browser-check',
            '--disable-background-networking',
            '--disable-sync',
          ],
        });
        this.context = await this.browser.newContext({
          viewport: { width: 1280, height: 800 },
        });
        this.page = await this.context.newPage();
      }

      this.coldStartMs = elapsedMs(start);
      return { coldStarted: true, coldStartMs: this.coldStartMs };
    } catch (err) {
      await this._cleanupResources();
      const secrets = [this.options.cdpUrl, safeCdpUrl];
      if (err instanceof NexusError) {
        const safeMessage = redactSensitiveText(err.message, secrets, { redactCdpEndpoints: true });
        throw new NexusError(err.code, safeMessage, this._sanitizeErrorDetails(err.details, secrets, { redactCdpEndpoints: true }));
      }
      const rawMsg = err instanceof Error ? err.message : String(err);
      const safeMsg = redactSensitiveText(rawMsg, secrets, { redactCdpEndpoints: true });
      throw new NexusError(ErrorCode.BROWSER_LAUNCH_FAILED, `Failed to initialize Chrome: ${safeMsg}`, {
        executablePath: this.executablePath,
        cdpConfigured: Boolean(this.options.cdpUrl),
        cdpOrigin: redactCdpUrl(this.options.cdpUrl),
        chromiumSandbox: this.connectedOverCdp ? undefined : true,
      });
    }
  }

  _sanitizeErrorDetails(details, secrets, options = {}) {
    if (!details || typeof details !== 'object') return details;
    const out = Array.isArray(details) ? [] : {};
    for (const [key, val] of Object.entries(details)) {
      if (key === 'cdpUrl') continue;
      if (typeof val === 'string') {
        out[key] = redactSensitiveText(val, secrets, options);
      } else if (val && typeof val === 'object') {
        out[key] = this._sanitizeErrorDetails(val, secrets, options);
      } else {
        out[key] = val;
      }
    }
    return out;
  }

  async _clearRefs() {
    for (const entry of this.refMap.values()) {
      try {
        await entry.handle.dispose();
      } catch {
        // Ignore disposed handles
      }
    }
    this.refMap.clear();
  }

  async navigate(cmd) {
    await this.ensureReady(cmd.timeoutMs);
    const safeUrl = validateNavigationUrl(cmd.url, { allowFile: Boolean(this.options.allowFileUrls) });
    await this._clearRefs();
    this.epoch += 1;

    const dispatchStart = nowNs();
    try {
      const response = await this.page.goto(safeUrl, {
        waitUntil: cmd.waitUntil || 'domcontentloaded',
        timeout: cmd.timeoutMs,
      });
      const dispatchMs = elapsedMs(dispatchStart);
      const confirmStart = nowNs();
      const finalUrl = stripUrlUserinfo(this.page.url());
      this._noteVisitedOrigin(finalUrl);
      const title = sanitizePageText(await this.page.title(), 256, { collapseWhitespace: true });
      const confirmMs = elapsedMs(confirmStart);

      return {
        data: {
          url: finalUrl,
          status: response ? response.status() : null,
          title,
          epoch: this.epoch,
        },
        dispatchMs,
        confirmMs,
      };
    } catch (err) {
      const nexusErr = toNexusError(err, ErrorCode.NAVIGATION_FAILED);
      const safeMsg = redactSensitiveText(nexusErr.message);
      if (safeMsg !== nexusErr.message) {
        throw new NexusError(nexusErr.code, safeMsg, nexusErr.details);
      }
      throw nexusErr;
    }
  }

  async discover(cmd) {
    await this.ensureReady(cmd.timeoutMs);
    await this._clearRefs();
    this.epoch += 1;
    const currentEpoch = this.epoch;

    const dispatchStart = nowNs();
    const limit = cmd.limit || 64;
    const includeHidden = Boolean(cmd.includeHidden);

    const handleArray = await this.page.evaluateHandle(
      ({ maxItems, showHidden }) => {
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
          // CANVAS-01 parity: visible canvas discover mein aata hai.
          'canvas',
        ].join(',');

        // DISCOVER-DEEP-01 parity with native JS_DISCOVER_ELEMENTS:
        // open shadow roots + same-origin iframes, bounded depth 8 /
        // 50000 visited; closed shadow and cross-origin frames never
        // appear. Cap hit sets __nxIncomplete -> truncated.
        const visibleNodes = [];
        let visited = 0;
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
        let incomplete = false;
        const consider = (el) => {
          if (visibleNodes.length >= maxItems + 1) return;
          if (el.tagName === 'CANVAS') {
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
              style.visibility === 'collapse' ||
              geoHidden(el) ||
              hardHidden(el) || inertOf(el) || textGhost(el, style)
            ) {
              return;
            }
            if (el.tagName === 'CANVAS' && (rect.width < 4 || rect.height < 4)) {
              return;
            }
          }
          visibleNodes.push(el);
        };
        const frameHidden = (el) => {
          if (showHidden) return false;
          const view = (el.ownerDocument && el.ownerDocument.defaultView) || window;
          const style = view.getComputedStyle(el);
          const rect = el.getBoundingClientRect();
          return style.display === 'none' || style.visibility === 'hidden' ||
            geoHidden(el) ||
            hardHidden(el) || inertOf(el) || textGhost(el, style);
        };
        const walk = (scope, depth) => {
          if (scope.nodeType === 1 && scope.matches(selector)) consider(scope);
          if (scope.nodeType === 1 && scope.shadowRoot) {
            if (depth < 8) walk(scope.shadowRoot, depth + 1);
            else incomplete = true;
          }
          const all = scope.querySelectorAll('*');
          for (let i = 0; i < all.length; i++) {
            if (visibleNodes.length >= maxItems + 1) return;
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
        walk(document, 0);
        if (incomplete) visibleNodes.__nxIncomplete = true;
        return visibleNodes;
      },
      { maxItems: limit, showHidden: includeHidden }
    );

    const dispatchMs = elapsedMs(dispatchStart);
    const confirmStart = nowNs();

    try {
      const truncated = await handleArray.evaluate((arr, maxItems) => arr.length > maxItems || Boolean(arr.__nxIncomplete), limit);
      const metadataList = await handleArray.evaluate((arr, maxItems) => {
        // CANVAS-01: label visible text hi, script/style body kabhi nahi.
        // LABEL-HIDDEN-01: nested hidden descendant ka text label
        // mein leak nahi (native walk mirror).
        const visibleText = (node, stripControls) => {
          if (!node) return '';
          const stripSel = stripControls
            ? 'script, style, noscript, template, input, select, textarea, button'
            : 'script, style, noscript, template, input[type="hidden" i]';
          const colorAlphaZero = function(color) {
            if (!color) return false;
            const s = String(color).trim().toLowerCase();
            if (s === 'transparent') return true;
            let m = s.match(/^(?:rgba|hsla)\((.*)\)$/);
            if (m) {
              const parts = m[1].split(',');
              return parts.length === 4 && parseFloat(parts[3]) === 0;
            }
            m = s.match(/\/\s*([0-9.]+)%?\s*\)$/);
            return Boolean(m) && parseFloat(m[1]) === 0;
          };
          const clipFullyInset = function(clipPath, rect) {
            if (!clipPath || clipPath === 'none') return false;
            const s = String(clipPath).trim().toLowerCase();
            if (/^circle\(\s*0(px|%)?(\s|\)|at)/.test(s)) return true;
            const m = s.match(/^inset\(([^)]*)\)/);
            if (!m || !rect) return false;
            const raw = m[1].trim().split(/\s+/).slice(0, 4);
            if (!raw.length || raw[0] === '') return false;
            const vals = raw.length === 1 ? [raw[0], raw[0], raw[0], raw[0]]
              : raw.length === 2 ? [raw[0], raw[1], raw[0], raw[1]]
              : raw.length === 3 ? [raw[0], raw[1], raw[2], raw[1]] : raw;
            const dim = [rect.height, rect.width, rect.height, rect.width];
            const px = vals.map(function(v, i) {
              const n = parseFloat(v);
              if (!isFinite(n)) return 0;
              return v.indexOf('%') !== -1 ? (n / 100) * dim[i] : n;
            });
            return px[0] + px[2] >= rect.height - 0.5 ||
              px[1] + px[3] >= rect.width - 0.5;
          };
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
          let out = '';
          const walk = function(n, isRoot) {
            if (!n) return;
            if (n.nodeType === 3) { out += n.nodeValue || ''; return; }
            if (n.nodeType !== 1) return;
            const tag = (n.tagName || '').toLowerCase();
            if (!isRoot && n.matches && n.matches(stripSel)) return;
            let cs = null;
            try {
              const view = (n.ownerDocument && n.ownerDocument.defaultView) || window;
              cs = view && view.getComputedStyle ? view.getComputedStyle(n) : null;
            } catch (_) { cs = null; }
            if (!isRoot) {
              const ariaHidden = n.getAttribute && n.getAttribute('aria-hidden');
              if (ariaHidden && ariaHidden.trim().toLowerCase() === 'true') return;
              if (cs) {
                if (cs.display === 'none') return;
                if (parseFloat(cs.opacity) === 0) return;
                const w = parseFloat(cs.width);
                const h = parseFloat(cs.height);
                if ((w === 0 && cs.overflowX === 'hidden') ||
                    (h === 0 && cs.overflowY === 'hidden')) return;
                let rect = null;
                try { rect = n.getBoundingClientRect(); } catch (_) { rect = null; }
                if (rect && clipFullyInset(cs.clipPath, rect)) return;
                if (geoTextHidden(n, rect)) return;
              }
            }
            const softHidden = cs && (cs.visibility === 'hidden' ||
              cs.visibility === 'collapse' || parseFloat(cs.fontSize) === 0 ||
              paintTextHidden(n, cs));
            const kids = n.childNodes || [];
            for (let i = 0; i < kids.length; i++) {
              const kid = kids[i];
              if (tag === 'details' && !n.open &&
                  !((kid.tagName || '').toLowerCase() === 'summary')) continue;
              if (softHidden && kid.nodeType === 3) continue;
              if (kid.nodeType === 3 && indentTextHidden(kid)) continue;
              walk(kid, false);
            }
          };
          walk(node, true);
          return out;
        };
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
        const capped = arr.slice(0, maxItems);
        return capped.map((el) => {
          const tag = el.tagName.toLowerCase();
          const role = el.getAttribute('role') || (tag === 'a' ? 'link' : tag === 'button' ? 'button' : tag);
          const type = el.getAttribute('type') || null;
          const id = el.id || null;
          const ariaLabel = el.getAttribute('aria-label') || '';
          const placeholder = el.getAttribute('placeholder') || '';
          let labelText = ariaLabel;
          if (!labelText && id) {
            const labelRoot = (el.getRootNode && el.getRootNode()) || document;
            const assoc = labelRoot.querySelector ? labelRoot.querySelector(`label[for="${CSS.escape(id)}"]`) : null;
            if (assoc && labelVisible(assoc)) labelText = visibleText(assoc, true);
          }
          if (!labelText && tag !== 'input' && tag !== 'textarea' && tag !== 'select' && !el.isContentEditable) {
            labelText = visibleText(el);
          }
          if (!labelText) {
            labelText = placeholder || (tag === 'canvas' ? (el.getAttribute('title') || '') : '') || el.getAttribute('name') || '';
          }
          return {
            tag,
            type,
            role,
            id,
            name: labelText,
            disabled: Boolean(el.disabled || el.getAttribute('aria-disabled') === 'true' || inertOf(el)),
          };
        });
      }, limit);

      const props = await handleArray.getProperties();
      const elements = [];
      for (let i = 0; i < metadataList.length; i++) {
        const prop = props.get(String(i));
        const elHandle = prop ? prop.asElement() : null;
        if (!elHandle) continue;

        const ref = `e${++this.lastRefNum}`;
        const meta = metadataList[i];
        this.refMap.set(ref, {
          handle: elHandle,
          epoch: currentEpoch,
          tag: meta.tag,
          role: meta.role,
        });

        elements.push({
          ref,
          tag: meta.tag,
          type: meta.type,
          role: meta.role,
          id: meta.id,
          label: sanitizePageText(meta.name, 120, { collapseWhitespace: true }),
          disabled: meta.disabled,
        });
      }

      const confirmMs = elapsedMs(confirmStart);
      return {
        data: {
          epoch: currentEpoch,
          url: stripUrlUserinfo(this.page.url()),
          count: elements.length,
          truncated,
          elements,
        },
        dispatchMs,
        confirmMs,
      };
    } finally {
      await handleArray.dispose();
    }
  }

  _wasIssuedRef(ref) {
    const match = /^e([1-9]\d*)$/.exec(ref);
    return Boolean(match && Number(match[1]) <= this.lastRefNum);
  }

  async _resolveTarget(target, timeoutMs) {
    if (target.ref) {
      const entry = this.refMap.get(target.ref);
      if (!entry) {
        if (this._wasIssuedRef(target.ref)) {
          throw new NexusError(ErrorCode.STALE_REF, `Reference "${target.ref}" is stale`, {
            ref: target.ref,
            epoch: this.epoch,
          });
        }
        throw new NexusError(ErrorCode.UNKNOWN_REF, `Unknown reference "${target.ref}"`, {
          ref: target.ref,
        });
      }
      if (entry.epoch !== this.epoch) {
        throw new NexusError(ErrorCode.STALE_REF, `Reference "${target.ref}" belongs to old epoch`, {
          ref: target.ref,
          refEpoch: entry.epoch,
          currentEpoch: this.epoch,
        });
      }
      let connected = false;
      try {
        connected = await entry.handle.evaluate((el) => Boolean(el && el.isConnected));
      } catch {
        connected = false;
      }
      if (!connected) {
        this.refMap.delete(target.ref);
        try {
          await entry.handle.dispose();
        } catch {
          // ignore
        }
        throw new NexusError(ErrorCode.STALE_REF, `Reference "${target.ref}" is detached from DOM`, {
          ref: target.ref,
        });
      }
      return { handle: entry.handle, owned: false };
    }

    let locator;
    if (target.selector) {
      locator = this.page.locator(target.selector);
    } else if (target.text) {
      locator = this.page.getByText(target.text, { exact: false });
    } else if (target.role) {
      locator = this.page.getByRole(target.role, target.name ? { name: target.name } : undefined);
    } else {
      throw new NexusError(ErrorCode.MALFORMED_INPUT, 'Unsupported target specification');
    }

    const count = await locator.count();
    if (count === 0) {
      throw new NexusError(ErrorCode.TARGET_NOT_FOUND, 'Target element not found', { target });
    }
    if (count > 1) {
      throw new NexusError(
        ErrorCode.AMBIGUOUS_TARGET,
        `Ambiguous target matched ${count} elements; refine target or use discover ref`,
        { count, target }
      );
    }

    const handle = await locator.elementHandle({ timeout: timeoutMs });
    if (!handle) {
      throw new NexusError(ErrorCode.TARGET_NOT_FOUND, 'Target element vanished before acquisition');
    }
    return { handle, owned: true };
  }

  async click(cmd) {
    await this.ensureReady(cmd.timeoutMs);
    const resolved = await this._resolveTarget(cmd.target, cmd.timeoutMs);
    try {
      const dispatchStart = nowNs();
      await resolved.handle.click({ timeout: cmd.timeoutMs });
      const dispatchMs = elapsedMs(dispatchStart);

      const confirmStart = nowNs();
      const connected = await resolved.handle.evaluate((el) => el.isConnected).catch(() => false);
      const confirmMs = elapsedMs(confirmStart);

      return {
        data: {
          clicked: true,
          stillConnected: connected,
          url: stripUrlUserinfo(this.page.url()),
        },
        dispatchMs,
        confirmMs,
      };
    } catch (err) {
      throw toNexusError(err);
    } finally {
      if (resolved.owned) {
        await resolved.handle.dispose().catch(() => {});
      }
    }
  }

  async fill(cmd) {
    await this.ensureReady(cmd.timeoutMs);
    const resolved = await this._resolveTarget(cmd.target, cmd.timeoutMs);
    try {
      const attrs = await resolved.handle.evaluate((el) => ({
        type: typeof el.type === 'string' ? el.type : el.getAttribute?.('type') || '',
        autocomplete: el.getAttribute?.('autocomplete') || '',
      }));
      if (isSensitiveField(attrs)) {
        throw new NexusError(
          ErrorCode.PLAIN_FILL_SENSITIVE_FIELD,
          'Plain fill refused for a sensitive field; use the secretRef path'
        );
      }
      // INERT-01: inert/disabled input par fill chup-chaap kahin
      // aur jaata tha; native wala hi refusal.
      if (await resolved.handle.evaluate(isInertOrDisabled)) {
        throw new NexusError(
          ErrorCode.UNSUPPORTED_OP,
          'Target cannot be filled (disabled)'
        );
      }
      const dispatchStart = nowNs();
      await resolved.handle.fill(cmd.value, { timeout: cmd.timeoutMs });
      const dispatchMs = elapsedMs(dispatchStart);

      const confirmStart = nowNs();
      const confirmation = await resolved.handle.evaluate((el, expected) => {
        const actual = 'value' in el && typeof el.value === 'string' ? el.value : el.textContent || '';
        return {
          confirmed: actual === expected,
          actualLength: actual.length,
        };
      }, cmd.value);
      const confirmMs = elapsedMs(confirmStart);

      if (!confirmation.confirmed) {
        throw new NexusError(ErrorCode.ASSERTION_FAILED, 'Fill confirmation mismatch', {
          expectedLength: cmd.value.length,
          actualLength: confirmation.actualLength,
        });
      }

      return {
        data: {
          filled: true,
          confirmed: true,
          length: cmd.value.length,
        },
        dispatchMs,
        confirmMs,
      };
    } catch (err) {
      const nexusErr = toNexusError(err);
      const secrets = [cmd.value];
      const safeMsg = redactSensitiveText(nexusErr.message, secrets, { redactFillCall: true });
      const safeDetails = this._sanitizeErrorDetails(nexusErr.details, secrets, { redactFillCall: true });
      throw new NexusError(nexusErr.code, safeMsg, safeDetails);
    } finally {
      if (resolved.owned) {
        await resolved.handle.dispose().catch(() => {});
      }
    }
  }

  async press(cmd) {
    await this.ensureReady(cmd.timeoutMs);
    let resolved = null;
    try {
      if (cmd.target) {
        resolved = await this._resolveTarget(cmd.target, cmd.timeoutMs);
        // INERT-01: inert/disabled target par press key body ko
        // jaata tha aur ok milta tha; native wala hi refusal.
        if (await resolved.handle.evaluate(isInertOrDisabled)) {
          throw new NexusError(
            ErrorCode.UNSUPPORTED_OP,
            'Target cannot be pressed (disabled)'
          );
        }
        await resolved.handle.focus();
      }
      const dispatchStart = nowNs();
      await this.page.keyboard.press(cmd.key);
      const dispatchMs = elapsedMs(dispatchStart);

      const confirmStart = nowNs();
      const title = await this.page.title();
      const confirmMs = elapsedMs(confirmStart);

      return {
        data: {
          pressed: cmd.key,
          url: stripUrlUserinfo(this.page.url()),
          title: sanitizePageText(title, 128, { collapseWhitespace: true }),
        },
        dispatchMs,
        confirmMs,
      };
    } catch (err) {
      throw toNexusError(err);
    } finally {
      if (resolved?.owned) {
        await resolved.handle.dispose().catch(() => {});
      }
    }
  }

  async extract(cmd) {
    await this.ensureReady(cmd.timeoutMs);
    const resolved = await this._resolveTarget(cmd.target, cmd.timeoutMs);
    const maxRows = Number.isFinite(cmd.maxRows) && cmd.maxRows > 0 ? Math.floor(cmd.maxRows) : 200;
    try {
      const dispatchStart = nowNs();
      const extracted = await resolved.handle.evaluate((el, { mode, maxRows: rowCap }) => {
        // EXTRACT-SCRIPT-01 / BLIND-READ-01 / CANARY-MATRIX-01 (native
        // parity): visible content only — script/style/noscript/template
        // bodies, comments, hidden-input values, display:none,
        // visibility:hidden, [hidden], aria-hidden="true", opacity:0,
        // far-offscreen (rect.right < -100), fully-inset clip-path,
        // zero-size overflow-hidden, closed <details> non-summary,
        // font-size:0 and transparent color decoys never return
        // verbatim; html descendant attributes are allowlisted with
        // URL query/fragment stripped. Tables/lists separate rows/cells
        // deterministically, and mode === 'structured' returns bounded
        // row arrays.
        const isSensitive = (node) => {
          if (!node || typeof node.getAttribute !== 'function') return false;
          const attrType = (node.getAttribute('type') || '').trim().toLowerCase();
          const propType = typeof node.type === 'string' ? node.type.trim().toLowerCase() : '';
          if (attrType === 'password' || propType === 'password') return true;
          const ac = (node.getAttribute('autocomplete') || '').trim().toLowerCase();
          if (!ac) return false;
          const tokens = ac.split(/\s+/);
          return (
            tokens.includes('current-password') ||
            tokens.includes('new-password') ||
            tokens.includes('one-time-code')
          );
        };
        const isCarrierTag = (node) => {
          if (!node || node.nodeType !== 1) return false;
          const t = (node.tagName || '').toLowerCase();
          const tp = ((node.getAttribute && node.getAttribute('type')) || '').trim().toLowerCase();
          return t === 'script' || t === 'style' || t === 'noscript' || t === 'template' ||
            (t === 'input' && tp === 'hidden');
        };
        const getStyle = (node) => {
          try {
            const view = (node.ownerDocument && node.ownerDocument.defaultView) || window;
            return view && view.getComputedStyle ? view.getComputedStyle(node) : null;
          } catch {
            return null;
          }
        };
        const colorAlphaZero = (color) => {
          if (!color) return false;
          const str = String(color).trim().toLowerCase();
          if (str === 'transparent') return true;
          let m = str.match(/^(?:rgba|hsla)\((.*)\)$/);
          if (m) {
            const parts = m[1].split(',');
            return parts.length === 4 && parseFloat(parts[3]) === 0;
          }
          m = str.match(/\/\s*([0-9.]+)%?\s*\)$/);
          return Boolean(m) && parseFloat(m[1]) === 0;
        };
        const clipFullyInset = (clipPath, rect) => {
          if (!clipPath || clipPath === 'none') return false;
          const str = String(clipPath).trim().toLowerCase();
          if (/^circle\(\s*0(px|%)?(\s|\)|at)/.test(str)) return true;
          const m = str.match(/^inset\(([^)]*)\)/);
          if (!m || !rect) return false;
          const raw = m[1].trim().split(/\s+/).slice(0, 4);
          if (!raw.length || raw[0] === '') return false;
          const vals = raw.length === 1 ? [raw[0], raw[0], raw[0], raw[0]]
            : raw.length === 2 ? [raw[0], raw[1], raw[0], raw[1]]
            : raw.length === 3 ? [raw[0], raw[1], raw[2], raw[1]] : raw;
          const dim = [rect.height, rect.width, rect.height, rect.width];
          const px = vals.map((v, i) => {
            const n = parseFloat(v);
            if (!Number.isFinite(n)) return 0;
            return v.includes('%') ? (n / 100) * dim[i] : n;
          });
          return px[0] + px[2] >= rect.height - 0.5 ||
            px[1] + px[3] >= rect.width - 0.5;
        };
        const inClosedDetails = (node) => {
          let cur = node;
          for (let parent = cur.parentElement; parent; parent = parent.parentElement) {
            if ((parent.tagName || '').toLowerCase() === 'details' && !parent.open &&
                (cur.tagName || '').toLowerCase() !== 'summary') return true;
            cur = parent;
          }
          return false;
        };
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
        const isSubtreeHidden = (node) => {
          if (!node || node.nodeType !== 1) return false;
          if (isCarrierTag(node) || isSensitive(node)) return true;
          const ariaHidden = node.getAttribute && node.getAttribute('aria-hidden');
          if (ariaHidden && ariaHidden.trim().toLowerCase() === 'true') return true;
          if (inClosedDetails(node)) return true;
          const cs = getStyle(node);
          if (cs && cs.display === 'none') return true;
          if (node.hasAttribute && node.hasAttribute('hidden') && (!cs || cs.display === 'none')) return true;
          if (!cs) return false;
          if (parseFloat(cs.opacity) === 0) return true;
          const w = parseFloat(cs.width);
          const h = parseFloat(cs.height);
          if ((w === 0 && cs.overflowX === 'hidden') ||
              (h === 0 && cs.overflowY === 'hidden')) return true;
          let rect = null;
          try { rect = node.getBoundingClientRect(); } catch { rect = null; }
          if (rect && clipFullyInset(cs.clipPath, rect)) return true;
          if (geoTextHidden(node, rect)) return true;
          return false;
        };
        const getTextState = (node, inherited) => {
          if (!node || node.nodeType !== 1) return inherited;
          const cs = getStyle(node);
          if (!cs) return inherited;
          return {
            vis: cs.visibility === 'hidden' || cs.visibility === 'collapse',
            font0: parseFloat(cs.fontSize) === 0,
            color0: paintTextHidden(node, cs),
            paint: paintTextHidden(node, cs),
          };
        };
        const textHidden = (state) =>
          Boolean(state && (state.vis || state.font0 ||
            state.color0 || state.paint));
        const ancestorState = (node) => {
          let hiddenSubtree = false;
          const chain = [];
          for (let cur = node; cur && cur.nodeType === 1; cur = cur.parentElement) {
            chain.push(cur);
            if (cur !== node && isSubtreeHidden(cur)) {
              hiddenSubtree = true;
              break;
            }
          }
          if (hiddenSubtree) {
            return { hiddenSubtree: true, textState: { vis: true, font0: false, color0: false } };
          }
          let textState = { vis: false, font0: false, color0: false };
          for (let i = chain.length - 1; i >= 0; i--) {
            textState = getTextState(chain[i], textState);
          }
          return { hiddenSubtree: false, textState };
        };
        const BLOCK_TAGS = new Set([
          'address', 'article', 'aside', 'blockquote', 'dd', 'div', 'dl',
          'dt', 'fieldset', 'figcaption', 'figure', 'footer', 'form',
          'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'header', 'hgroup', 'hr',
          'li', 'main', 'nav', 'ol', 'p', 'pre', 'section', 'table',
          'tbody', 'tfoot', 'thead', 'tr', 'ul',
        ]);
        const readVisibleText = (root, initialState) => {
          let out = '';
          let hasStructure = false;
          const ensureSep = (sep) => {
            if (out.length === 0) return;
            if (sep === '\n') {
              if (!out.endsWith('\n')) out += '\n';
            } else if (!/\s$/.test(out)) {
              out += sep;
            }
          };
          const renderTable = (tableEl, tableState) => {
            hasStructure = true;
            const trs = tableEl.querySelectorAll('tr');
            let rowCount = 0;
            for (const tr of trs) {
              if (tr.closest && tr.closest('table') !== tableEl) continue;
              let skip = false;
              let trState = tableState;
              const path = [];
              for (let cur = tr; cur && cur !== tableEl; cur = cur.parentElement) {
                path.push(cur);
                if (isSubtreeHidden(cur)) { skip = true; break; }
              }
              if (skip) continue;
              for (let p = path.length - 1; p >= 0; p--) trState = getTextState(path[p], trState);
              const cells = [];
              for (const c of tr.children || []) {
                const ctag = (c.tagName || '').toLowerCase();
                if (ctag !== 'td' && ctag !== 'th') continue;
                if (isSubtreeHidden(c)) continue;
                const cState = getTextState(c, trState);
                const cellTxt = readVisibleText(c, cState).text.replace(/\s+/g, ' ').trim();
                if (textHidden(cState) && cellTxt === '') continue;
                cells.push(cellTxt);
              }
              if (cells.length > 0) {
                if (rowCount > 0 || (out.length > 0 && !out.endsWith('\n'))) out += '\n';
                out += cells.join(' | ');
                rowCount++;
              }
            }
          };
          const walk = (node, state) => {
            if (!node) return;
            if (node.nodeType === 3) {
              if (!textHidden(state) && !inClosedDetails(node) &&
                  !indentTextHidden(node)) out += node.nodeValue || '';
              return;
            }
            if (node.nodeType !== 1) return;
            if (node !== root && isSubtreeHidden(node)) return;
            const nextVis = node === root ? state : getTextState(node, state);
            const t = (node.tagName || '').toLowerCase();
            if (t === 'br') {
              if (!textHidden(nextVis)) out += '\n';
              return;
            }
            if (t === 'table') {
              renderTable(node, nextVis);
              return;
            }
            if (t === 'ul' || t === 'ol') hasStructure = true;
            const isBlock = BLOCK_TAGS.has(t) && node !== root;
            if (isBlock) ensureSep(t === 'li' || t === 'tr' ? '\n' : ' ');
            for (const kid of node.childNodes || []) walk(kid, nextVis);
            if (isBlock && t === 'li') ensureSep('\n');
            else if (isBlock) ensureSep(' ');
          };
          walk(root, initialState);
          return { text: out, hasStructure };
        };
        const collectStructured = (root, cap) => {
          const rows = [];
          let truncated = false;
          const pushRow = (cells) => {
            if (rows.length >= cap) {
              truncated = true;
              return false;
            }
            rows.push(cells);
            return true;
          };
          const hiddenWithin = (node) => {
            for (let cur = node; cur && cur.nodeType === 1; cur = cur.parentElement) {
              if (isSubtreeHidden(cur)) return true;
              if (cur === root) break;
            }
            return false;
          };
          const stateWithin = (node, baseState) => {
            const path = [];
            for (let cur = node; cur && cur.nodeType === 1; cur = cur.parentElement) {
              path.push(cur);
              if (cur === root) break;
            }
            let v = baseState;
            for (let i = path.length - 1; i >= 0; i--) v = getTextState(path[i], v);
            return v;
          };
          const rootState = ancestorState(root);
          if (rootState.hiddenSubtree) return { rows: [], truncated: false };
          const rtag = (root.tagName || '').toLowerCase();
          const tables = rtag === 'table'
            ? [root]
            : (root.querySelectorAll ? Array.from(root.querySelectorAll('table')) : []);
          if (tables.length > 0) {
            for (const table of tables) {
              if (hiddenWithin(table)) continue;
              for (const tr of table.querySelectorAll('tr')) {
                if (tr.closest && tr.closest('table') !== table) continue;
                if (hiddenWithin(tr)) continue;
                const trState = stateWithin(tr, rootState.textState);
                const cells = [];
                for (const c of tr.children || []) {
                  const ctag = (c.tagName || '').toLowerCase();
                  if (ctag !== 'td' && ctag !== 'th') continue;
                  if (isSubtreeHidden(c)) continue;
                  const cState = getTextState(c, trState);
                  const txt = readVisibleText(c, cState).text.replace(/\s+/g, ' ').trim();
                  if (textHidden(cState) && txt === '') continue;
                  cells.push(txt);
                }
                if (cells.length > 0 && !pushRow(cells)) return { rows, truncated };
              }
            }
            return { rows, truncated };
          }
          const lists = (rtag === 'ul' || rtag === 'ol')
            ? [root]
            : (root.querySelectorAll ? Array.from(root.querySelectorAll('ul, ol')) : []);
          for (const list of lists) {
            if (hiddenWithin(list)) continue;
            for (const item of list.children || []) {
              if ((item.tagName || '').toLowerCase() !== 'li') continue;
              if (isSubtreeHidden(item)) continue;
              const itemState = stateWithin(item, rootState.textState);
              const txt = readVisibleText(item, itemState).text.replace(/\s+/g, ' ').trim();
              if (textHidden(itemState) && txt === '') continue;
              if (!pushRow([txt])) return { rows, truncated };
            }
          }
          return { rows, truncated };
        };

        const tag = (el.tagName || '').toLowerCase();
        const selfType = ((el.getAttribute && el.getAttribute('type')) || '').trim().toLowerCase();
        if (
          isSensitive(el) || tag === 'script' || tag === 'style' ||
          tag === 'noscript' || tag === 'template' ||
          (tag === 'input' && selfType === 'hidden')
        ) {
          return { blocked: true, value: '' };
        }

        const state = ancestorState(el);
        if (mode === 'structured') {
          if (state.hiddenSubtree || isSubtreeHidden(el)) {
            return { blocked: false, value: '', rows: [], truncated: false, hasStructure: true };
          }
          const res = collectStructured(el, rowCap);
          return {
            blocked: false,
            value: '',
            rows: res.rows,
            truncated: res.truncated,
            hasStructure: true,
          };
        }

        if (mode === 'value' && 'value' in el && typeof el.value === 'string') {
          if (state.hiddenSubtree || isSubtreeHidden(el) || textHidden(state.textState)) {
            return { blocked: false, value: '', hasStructure: false };
          }
          return { blocked: false, value: String(el.value), hasStructure: false };
        }

        if (mode === 'html') {
          if (state.hiddenSubtree || isSubtreeHidden(el)) {
            return { blocked: false, value: '', hasStructure: false };
          }
          // CANARY-MATRIX-01 (native parity): clone pair-walk --
          // hidden subtrees removed, descendant attributes
          // allowlisted, URL query/fragment stripped, value only
          // on non-sensitive input/button.
          const clone = el.cloneNode(true);
          const sanitizeUrl = (v) => {
            const str = String(v || '').trim();
            const scheme = str.match(/^([a-z][a-z0-9+.-]*):/i);
            if (scheme && !['http', 'https', 'mailto', 'tel']
                .includes(scheme[1].toLowerCase())) return null;
            return str.split(/[?#]/)[0];
          };
          const KEEP = new Set([
            'id', 'class', 'name', 'type', 'role', 'for', 'alt',
            'placeholder', 'checked', 'selected', 'disabled',
            'readonly', 'required', 'multiple', 'colspan', 'rowspan',
            'scope', 'headers', 'lang', 'dir', 'tabindex',
            'autocomplete', 'method', 'enctype', 'rel', 'target',
            'width', 'height', 'min', 'max', 'step', 'pattern',
            'maxlength', 'rows', 'cols', 'wrap',
          ]);
          const URL_ATTRS = new Set(['href', 'src', 'action', 'formaction', 'cite']);
          const cleanAttrs = (orig, node) => {
            const t = (orig.tagName || '').toLowerCase();
            for (const attr of Array.from(node.attributes || [])) {
              const name = attr.name.toLowerCase();
              if (URL_ATTRS.has(name)) {
                const v = sanitizeUrl(attr.value);
                if (v === null || v === '') node.removeAttribute(attr.name);
                else node.setAttribute(attr.name, v);
                continue;
              }
              if (name === 'value' && (t === 'input' || t === 'button') &&
                  !isSensitive(orig)) continue;
              if (KEEP.has(name) || name.startsWith('aria-')) continue;
              node.removeAttribute(attr.name);
            }
          };
          const cleanKids = (orig, node, inherited) => {
            const okids = Array.from(orig.childNodes || []);
            const ckids = Array.from(node.childNodes || []);
            for (let i = 0; i < okids.length; i++) {
              const o = okids[i];
              const c = ckids[i];
              if (!c) continue;
              if (o.nodeType === 8) { c.remove(); continue; }
              if (o.nodeType === 3) {
                if (textHidden(inherited) || inClosedDetails(o) ||
                    indentTextHidden(o)) c.remove();
                continue;
              }
              if (o.nodeType !== 1) { c.remove(); continue; }
              if (isSubtreeHidden(o)) { c.remove(); continue; }
              const next = getTextState(o, inherited);
              cleanAttrs(o, c);
              cleanKids(o, c, next);
            }
          };
          cleanKids(el, clone, state.textState);
          return { blocked: false, value: clone.innerHTML || '', hasStructure: false };
        }

        if (state.hiddenSubtree || isSubtreeHidden(el)) {
          return { blocked: false, value: '', hasStructure: false };
        }
        const stripSel = 'script, style, noscript, template, input[type="hidden" i]';
        const sensitiveSel =
          'input[type="password"], [type="password"], [autocomplete*="one-time-code"], [autocomplete*="current-password"], [autocomplete*="new-password"]';
        const vis = readVisibleText(el, state.textState);
        if (!vis.hasStructure) {
          const hasStrip = typeof el.querySelector === 'function' &&
            Boolean(el.querySelector(`${stripSel}, ${sensitiveSel}, [hidden], [aria-hidden="true"]`));
          if (!hasStrip && vis.text === (el.textContent || '')) {
            return { blocked: false, value: el.textContent || '', hasStructure: false };
          }
        }
        return { blocked: false, value: vis.text, hasStructure: vis.hasStructure };
      }, { mode: cmd.mode, maxRows });
      const dispatchMs = elapsedMs(dispatchStart);

      if (extracted.blocked) {
        throw new NexusError(
          ErrorCode.UNSUPPORTED_OP,
          'Extraction is blocked for password, one-time-code, hidden, and non-visible (script/style/noscript/template) elements'
        );
      }

      const confirmStart = nowNs();
      if (cmd.mode === 'structured') {
        const rawRows = Array.isArray(extracted.rows) ? extracted.rows : [];
        let truncated = Boolean(extracted.truncated);
        const rows = [];
        let usedBytes = 0;
        for (let ri = 0; ri < rawRows.length; ri++) {
          if (ri >= maxRows) {
            truncated = true;
            break;
          }
          const arr = Array.isArray(rawRows[ri]) ? rawRows[ri] : [];
          const cells = arr.map((c) => sanitizePageText(c, cmd.maxBytes, { collapseWhitespace: true }).text);
          const rowText = cells.join(' | ');
          const rowBytes = Buffer.byteLength(rowText, 'utf8');
          const sep = rows.length === 0 ? 0 : 1;
          if (usedBytes + sep + rowBytes > cmd.maxBytes) {
            truncated = true;
            if (rows.length === 0) {
              let budget = cmd.maxBytes;
              const fitted = [];
              for (const c of cells) {
                if (budget <= 0) break;
                const need = fitted.length === 0 ? 0 : 3;
                if (need >= budget) break;
                budget -= need;
                const part = sanitizePageText(c, budget, { collapseWhitespace: true });
                budget = Math.max(0, budget - part.bytes);
                fitted.push(part.text);
              }
              rows.push(fitted);
            }
            break;
          }
          usedBytes += sep + rowBytes;
          rows.push(cells);
        }
        const joined = rows.map((r) => r.join(' | ')).join('\n');
        const bytes = Buffer.byteLength(joined, 'utf8');
        const confirmMs = elapsedMs(confirmStart);
        return {
          data: {
            mode: cmd.mode,
            rowCount: rows.length,
            rows,
            text: joined,
            bytes,
            truncated,
            untrusted: true,
          },
          dispatchMs,
          confirmMs,
        };
      }

      const sanitized = sanitizePageText(extracted.value, cmd.maxBytes, {
        collapseWhitespace: cmd.mode === 'text',
        preserveLines: cmd.mode === 'text' && Boolean(extracted.hasStructure),
      });
      const confirmMs = elapsedMs(confirmStart);

      return {
        data: {
          mode: cmd.mode,
          ...sanitized,
        },
        dispatchMs,
        confirmMs,
      };
    } catch (err) {
      throw toNexusError(err);
    } finally {
      if (resolved.owned) {
        await resolved.handle.dispose().catch(() => {});
      }
    }
  }

  /** Lazily-created CDP session for frame-tree identity reads. */
  async _cdp() {
    if (!this._cdpSession) {
      this._cdpSession = await this.page.context().newCDPSession(this.page);
    }
    return this._cdpSession;
  }

  /** Main-frame identity from Page.getFrameTree: {frameId, loaderId, url}. */
  async _documentIdentity() {
    const cdp = await this._cdp();
    const { frameTree } = await cdp.send('Page.getFrameTree');
    const frame = frameTree?.frame || {};
    return {
      frameId: frame.id ?? null,
      loaderId: frame.loaderId ?? null,
      url: frame.url ?? '',
    };
  }

  /**
   * Standalone lifecycle wait, document-fenced (WAIT-FOLLOW-STOP-01
   * parity with the native engine): completes only on the document
   * first observed. Identity (Page.getFrameTree) and readyState are
   * separate observations, read as a sandwich — identity, readyState,
   * identity — and discarded if the loader changed in between, so a
   * replaced document can never combine with the old document's
   * readyState into a PASS. A mid-wait replacement reconciles state
   * (epoch bump, refs cleared) and fails with value-free
   * DOCUMENT_REPLACED; the caller re-waits on the new document.
   * Playwright's waitForLoadState follows replacements silently,
   * which is exactly the failure this fence exists to stop.
   */
  async _waitDocumentLifecycle(event, timeoutMs) {
    const deadline = Date.now() + timeoutMs;
    let baseline = null;
    let baselineUrl = '';
    for (;;) {
      const remaining = deadline - Date.now();
      if (remaining <= 0) {
        throw new NexusError(ErrorCode.TIMEOUT, `Timed out waiting for ${event} after ${timeoutMs}ms`);
      }
      let before;
      let readyState;
      let after;
      try {
        before = await this._documentIdentity();
        readyState = await this.page.evaluate(() => document.readyState);
        after = await this._documentIdentity();
      } catch (err) {
        if (err instanceof NexusError) throw err;
        // Execution context destroyed / frame detached mid-navigation:
        // the observation is unstable, discard it and re-observe
        // rather than combining partial reads into a PASS.
        await new Promise((r) => setTimeout(r, Math.min(25, remaining)));
        continue;
      }
      if (before.frameId !== after.frameId || before.loaderId !== after.loaderId) {
        continue;
      }
      const current = { frameId: after.frameId, loaderId: after.loaderId };
      if (baseline === null) {
        baseline = current;
        baselineUrl = after.url;
      } else {
        const decision = replacementDecision(baseline, current);
        if (decision === 'adopt') {
          baseline = current;
          baselineUrl = after.url;
        } else if (decision === 'replaced') {
          const details = documentReplacedDetails(baselineUrl, after.url);
          this.epoch += 1;
          this.refMap.clear();
          throw new NexusError(
            ErrorCode.DOCUMENT_REPLACED,
            `Document was replaced while waiting for ${event}; wait again on the new document`,
            details
          );
        }
      }
      if (lifecycleSatisfied(event, readyState)) {
        return;
      }
      await new Promise((r) => setTimeout(r, Math.min(25, remaining)));
    }
  }

  async wait(cmd) {
    await this.ensureReady(cmd.timeoutMs);
    const dispatchStart = nowNs();
    let settle = null;
    try {
      if (cmd.event === 'load' || cmd.event === 'domcontentloaded') {
        await this._waitDocumentLifecycle(cmd.event, cmd.timeoutMs);
      } else if (cmd.event === 'networkidle') {
        await this.page.waitForLoadState(cmd.event, { timeout: cmd.timeoutMs });
      } else if (cmd.event === 'selector') {
        const selector = cmd.target.selector;
        if (!selector) {
          throw new NexusError(ErrorCode.MALFORMED_INPUT, 'wait event "selector" requires a CSS selector');
        }
        await this.page.waitForSelector(selector, {
          state: cmd.state || 'visible',
          timeout: cmd.timeoutMs,
        });
      } else if (cmd.event === 'text') {
        const selector = cmd.target?.selector || null;
        const expected = cmd.text;
        await this.page.evaluate(
          ({ sel, text, timeout }) =>
            new Promise((resolve, reject) => {
              const readText = () => {
                const root = sel ? document.querySelector(sel) : document.body;
                return root ? root.textContent || '' : '';
              };
              if (readText().includes(text)) {
                resolve(true);
                return;
              }
              let done = false;
              const finish = (ok, err) => {
                if (done) return;
                done = true;
                observer.disconnect();
                clearTimeout(timer);
                if (ok) resolve(true);
                else reject(err);
              };
              const observer = new MutationObserver(() => {
                if (readText().includes(text)) {
                  finish(true);
                }
              });
              observer.observe(document.documentElement || document, {
                childList: true,
                subtree: true,
                characterData: true,
              });
              const timer = setTimeout(() => {
                finish(false, new Error(`Timed out waiting for text "${text}" after ${timeout}ms`));
              }, timeout);
            }),
          { sel: selector, text: expected, timeout: cmd.timeoutMs }
        );
      } else if (cmd.event === 'dom_change') {
        const selector = cmd.target?.selector || null;
        await this.page.evaluate(
          ({ sel, timeout }) =>
            new Promise((resolve, reject) => {
              const root = sel ? document.querySelector(sel) : document.body;
              if (!root) {
                reject(new Error('Wait root element not found'));
                return;
              }
              let done = false;
              const observer = new MutationObserver(() => {
                if (done) return;
                done = true;
                observer.disconnect();
                clearTimeout(timer);
                resolve(true);
              });
              observer.observe(root, { childList: true, subtree: true, characterData: true, attributes: true });
              const timer = setTimeout(() => {
                if (done) return;
                done = true;
                observer.disconnect();
                reject(new Error(`Timed out waiting for DOM change after ${timeout}ms`));
              }, timeout);
            }),
          { sel: selector, timeout: cmd.timeoutMs }
        );
      } else if (cmd.event === 'settled') {
        // Ringer trigger-inference lineage (idea only): quiet-window
        // settle, bound to the observed document (Dot 2026-12-19).
        // The in-page observer dies with its document, so the fence
        // lives outside: identity before the quiet window, identity
        // after; a replacement mid-window stops with value-free
        // DOCUMENT_REPLACED instead of letting the new document's
        // silence satisfy the old document's wait.
        const baseline = await this._documentIdentity();
        const baselineId = { frameId: baseline.frameId, loaderId: baseline.loaderId };
        const checkReplaced = async () => {
          let current;
          try {
            current = await this._documentIdentity();
          } catch {
            return false;
          }
          const decision = replacementDecision(baselineId, {
            frameId: current.frameId,
            loaderId: current.loaderId,
          });
          if (decision !== 'replaced') return false;
          const details = documentReplacedDetails(baseline.url, current.url);
          this.epoch += 1;
          this.refMap.clear();
          throw new NexusError(
            ErrorCode.DOCUMENT_REPLACED,
            'Document was replaced while waiting for settled; wait again on the new document',
            details
          );
        };
        try {
          settle = await this.page.evaluate(
          ({ quietMs, timeout }) =>
            new Promise((resolve, reject) => {
              const started = Date.now();
              let mutations = 0;
              let resources = 0;
              let done = false;
              let quietTimer = null;
              let mo = null;
              let po = null;
              const finish = (ok, err) => {
                if (done) return;
                done = true;
                if (mo) mo.disconnect();
                if (po) { try { po.disconnect(); } catch {} }
                clearTimeout(quietTimer);
                clearTimeout(hardTimer);
                if (ok) resolve({ mutations, resources, quietMs, waitedMs: Date.now() - started });
                else reject(err);
              };
              const arm = () => {
                clearTimeout(quietTimer);
                quietTimer = setTimeout(() => finish(true), quietMs);
              };
              mo = new MutationObserver((records) => { mutations += records.length; arm(); });
              mo.observe(document.documentElement || document, {
                childList: true, subtree: true, characterData: true, attributes: true,
              });
              try {
                po = new PerformanceObserver((list) => { resources += list.getEntries().length; arm(); });
                po.observe({ entryTypes: ['resource'] });
              } catch { po = null; }
              const hardTimer = setTimeout(
                () => finish(false, new Error(`Timed out waiting for settled after ${timeout}ms`)),
                timeout
              );
              arm();
            }),
          { quietMs: cmd.quietMs ?? 150, timeout: cmd.timeoutMs }
          );
        } catch (err) {
          // Context destroyed by a replacement rejects the evaluate;
          // the identity check decides DOCUMENT_REPLACED vs TIMEOUT.
          await checkReplaced();
          throw err;
        }
        await checkReplaced();
      }
      const dispatchMs = elapsedMs(dispatchStart);
      return {
        data: {
          waited: cmd.event,
          satisfied: true,
          ...(settle ? { settle } : {}),
        },
        dispatchMs,
        confirmMs: 0,
      };
    } catch (err) {
      throw toNexusError(err, ErrorCode.TIMEOUT);
    }
  }

  async assert(cmd) {
    await this.ensureReady(cmd.timeoutMs);
    const resolved = await this._resolveTarget(cmd.target, cmd.timeoutMs);
    try {
      const needsText = cmd.equals !== undefined || cmd.contains !== undefined || cmd.matches !== undefined;
      const dispatchStart = nowNs();
      const snapshot = await resolved.handle.evaluate((el, opts) => {
        const attrType = (el.getAttribute('type') || '').trim().toLowerCase();
        const propType = typeof el.type === 'string' ? el.type.trim().toLowerCase() : '';
        const ac = (el.getAttribute('autocomplete') || '').trim().toLowerCase();
        const acTokens = ac ? ac.split(/\s+/) : [];
        const isSensitive =
          attrType === 'password' ||
          propType === 'password' ||
          acTokens.includes('current-password') ||
          acTokens.includes('new-password') ||
          acTokens.includes('one-time-code');
        const tag = (el.tagName || '').toLowerCase();
        const nonVisible =
          tag === 'script' || tag === 'style' || tag === 'noscript' ||
          tag === 'template' || (tag === 'input' && attrType === 'hidden');

        if ((isSensitive || nonVisible) && (opts.mode === 'value' || opts.needsText)) {
          return { blocked: true, visible: false, text: '' };
        }

        const style = window.getComputedStyle(el);
        const rect = el.getBoundingClientRect();
        const visible = style.display !== 'none' && style.visibility !== 'hidden' && (rect.width > 0 || rect.height > 0);
        let text = '';
        if (opts.needsText) {
          // EXTRACT-SCRIPT-01 / CANARY-MATRIX-01 (native parity):
          // assert failure echoes actual text, so extract visible
          // rules apply (opacity/offscreen/clip/zero-overflow/
          // closed details/font-size:0/transparent included).
          const getStyle = (node) => {
            try {
              const view = (node.ownerDocument && node.ownerDocument.defaultView) || window;
              return view && view.getComputedStyle ? view.getComputedStyle(node) : null;
            } catch { return null; }
          };
          const colorAlphaZero = (color) => {
            if (!color) return false;
            const str = String(color).trim().toLowerCase();
            if (str === 'transparent') return true;
            let m = str.match(/^(?:rgba|hsla)\((.*)\)$/);
            if (m) {
              const parts = m[1].split(',');
              return parts.length === 4 && parseFloat(parts[3]) === 0;
            }
            m = str.match(/\/\s*([0-9.]+)%?\s*\)$/);
            return Boolean(m) && parseFloat(m[1]) === 0;
          };
          const clipFullyInset = (clipPath, r) => {
            if (!clipPath || clipPath === 'none') return false;
            const str = String(clipPath).trim().toLowerCase();
            if (/^circle\(\s*0(px|%)?(\s|\)|at)/.test(str)) return true;
            const m = str.match(/^inset\(([^)]*)\)/);
            if (!m || !r) return false;
            const raw = m[1].trim().split(/\s+/).slice(0, 4);
            if (!raw.length || raw[0] === '') return false;
            const vals = raw.length === 1 ? [raw[0], raw[0], raw[0], raw[0]]
              : raw.length === 2 ? [raw[0], raw[1], raw[0], raw[1]]
              : raw.length === 3 ? [raw[0], raw[1], raw[2], raw[1]] : raw;
            const dim = [r.height, r.width, r.height, r.width];
            const px = vals.map((v, i) => {
              const n = parseFloat(v);
              if (!Number.isFinite(n)) return 0;
              return v.includes('%') ? (n / 100) * dim[i] : n;
            });
            return px[0] + px[2] >= r.height - 0.5 || px[1] + px[3] >= r.width - 0.5;
          };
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
        const isHiddenEl = (node) => {
            if (!node || node.nodeType !== 1) return false;
            const t = (node.tagName || '').toLowerCase();
            const tp = ((node.getAttribute && node.getAttribute('type')) || '').trim().toLowerCase();
            if (t === 'script' || t === 'style' || t === 'noscript' ||
                t === 'template' || (t === 'input' && tp === 'hidden')) return true;
            const nac = ((node.getAttribute && node.getAttribute('autocomplete')) || '').trim().toLowerCase();
            const ntok = nac ? nac.split(/\s+/) : [];
            if (tp === 'password' || ntok.includes('current-password') ||
                ntok.includes('new-password') ||
                ntok.includes('one-time-code')) return true;
            const ariaHidden = node.getAttribute && node.getAttribute('aria-hidden');
            if (ariaHidden && ariaHidden.trim().toLowerCase() === 'true') return true;
            let cur = node;
            for (let parent = cur.parentElement; parent; parent = parent.parentElement) {
              if ((parent.tagName || '').toLowerCase() === 'details' && !parent.open &&
                  (cur.tagName || '').toLowerCase() !== 'summary') return true;
              cur = parent;
            }
            const cs = getStyle(node);
            if (cs && cs.display === 'none') return true;
            if (node.hasAttribute && node.hasAttribute('hidden') &&
                (!cs || cs.display === 'none')) return true;
            if (!cs) return false;
            if (parseFloat(cs.opacity) === 0) return true;
            const w = parseFloat(cs.width);
            const h = parseFloat(cs.height);
            if ((w === 0 && cs.overflowX === 'hidden') ||
                (h === 0 && cs.overflowY === 'hidden')) return true;
            let r = null;
            try { r = node.getBoundingClientRect(); } catch { r = null; }
            if (r && clipFullyInset(cs.clipPath, r)) return true;
            if (geoTextHidden(node, r)) return true;
            return false;
          };
          const getTextState = (node, inherited) => {
            if (!node || node.nodeType !== 1) return inherited;
            const cs = getStyle(node);
            if (!cs) return inherited;
            return {
              vis: cs.visibility === 'hidden' || cs.visibility === 'collapse',
              font0: parseFloat(cs.fontSize) === 0,
              color0: paintTextHidden(node, cs),
              paint: paintTextHidden(node, cs),
            };
          };
          const textHidden = (state) =>
            Boolean(state && (state.vis || state.font0 ||
              state.color0 || state.paint));
          const chain = [];
          let ancestorHidden = false;
          for (let cur = el; cur && cur.nodeType === 1; cur = cur.parentElement) {
            chain.push(cur);
            if (cur !== el && isHiddenEl(cur)) ancestorHidden = true;
          }
          let baseState = { vis: false, font0: false, color0: false };
          for (let i = chain.length - 1; i >= 0; i--) {
            baseState = getTextState(chain[i], baseState);
          }
          if (opts.mode === 'value' && 'value' in el && typeof el.value === 'string') {
            text = (ancestorHidden || isHiddenEl(el) || textHidden(baseState))
              ? '' : el.value;
          } else if (ancestorHidden || isHiddenEl(el)) {
            text = '';
          } else {
            const walkText = (node, state, isRoot) => {
              if (node.nodeType === 3) {
                let cur = node;
                for (let parent = cur.parentElement; parent; parent = parent.parentElement) {
                  if ((parent.tagName || '').toLowerCase() === 'details' && !parent.open &&
                      (cur.tagName || '').toLowerCase() !== 'summary') return '';
                  cur = parent;
                }
                return (textHidden(state) || indentTextHidden(node)) ?
                  '' : (node.nodeValue || '');
              }
              if (node.nodeType !== 1) return '';
              if (!isRoot && isHiddenEl(node)) return '';
              const next = isRoot ? state : getTextState(node, state);
              let out = '';
              for (const kid of node.childNodes || []) out += walkText(kid, next, false);
              return out;
            };
            text = walkText(el, baseState, true);
          }
        }
        return { blocked: false, visible, text };
      }, { mode: cmd.mode, needsText });
      const dispatchMs = elapsedMs(dispatchStart);

      if (snapshot.blocked) {
        throw new NexusError(
          ErrorCode.UNSUPPORTED_OP,
          'Value assertion is blocked for password and one-time-code fields'
        );
      }

      const confirmStart = nowNs();
      const actual = sanitizePageText(snapshot.text, 1024, { collapseWhitespace: true });

      if (cmd.visible !== undefined && snapshot.visible !== cmd.visible) {
        throw new NexusError(
          ErrorCode.ASSERTION_FAILED,
          `Expected visible=${cmd.visible} but got ${snapshot.visible}`,
          { expectedVisible: cmd.visible, actualVisible: snapshot.visible }
        );
      }
      if (cmd.equals !== undefined && actual.text !== cmd.equals) {
        throw new NexusError(
          ErrorCode.ASSERTION_FAILED,
          `Expected equals "${cmd.equals}" but got "${actual.text}"`,
          { expected: cmd.equals, actual }
        );
      }
      if (cmd.contains !== undefined && !actual.text.includes(cmd.contains)) {
        throw new NexusError(
          ErrorCode.ASSERTION_FAILED,
          `Expected text to contain "${cmd.contains}"`,
          { expectedContains: cmd.contains, actual }
        );
      }
      if (cmd.matches !== undefined) {
        const re = new RegExp(cmd.matches);
        if (!re.test(actual.text)) {
          throw new NexusError(
            ErrorCode.ASSERTION_FAILED,
            `Expected text to match /${cmd.matches}/`,
            { pattern: cmd.matches, actual }
          );
        }
      }
      const confirmMs = elapsedMs(confirmStart);

      return {
        data: {
          passed: true,
          visible: snapshot.visible,
          actual,
        },
        dispatchMs,
        confirmMs,
      };
    } catch (err) {
      throw toNexusError(err);
    } finally {
      if (resolved.owned) {
        await resolved.handle.dispose().catch(() => {});
      }
    }
  }

  _noteVisitedOrigin(rawUrl) {
    try {
      const u = new URL(rawUrl);
      if ((u.protocol === 'http:' || u.protocol === 'https:') && u.host) {
        this.visitedOrigins.add(u.origin);
      }
    } catch { /* non-web URL: nothing to clear */ }
  }

  async reset() {
    await this._clearRefs();
    this.epoch += 1;
    if (!this.page || this.page.isClosed()) {
      // Nothing live to clear; say so, keep the origin set.
      return {
        data: { reset: true, epoch: this.epoch, browserRunning: false,
          clearedOrigins: 0, cookiesCleared: false, cacheCleared: false },
        dispatchMs: 0,
        confirmMs: 0,
      };
    }
    this._noteVisitedOrigin(this.page.url());
    const origins = [...this.visitedOrigins].sort();
    const fail = (step) => new NexusError(
      ErrorCode.RESET_FAILED,
      `Reset isolation step failed: ${step}; state may survive, do not reuse`);
    try {
      await this.page.goto('about:blank', { waitUntil: 'domcontentloaded' });
    } catch { throw fail('navigate_blank'); }
    try {
      await this.context.clearCookies();
      const cdp = await this._cdp();
      await cdp.send('Network.enable');
      await cdp.send('Network.clearBrowserCache');
      for (const origin of origins) {
        await cdp.send('Storage.clearDataForOrigin',
          { origin, storageTypes: 'all' });
      }
      await cdp.send('Browser.resetPermissions');
      const remaining = await this.context.cookies();
      if (remaining.length !== 0) throw fail('cookies_remaining');
    } catch (err) {
      if (err instanceof NexusError) throw err;
      throw fail('clear_state');
    }
    this.visitedOrigins.clear();
    return {
      data: { reset: true, epoch: this.epoch, browserRunning: true,
        clearedOrigins: origins.length, cookiesCleared: true,
        cacheCleared: true },
      dispatchMs: 0,
      confirmMs: 0,
    };
  }

  async _cleanupResources() {
    if (this._cdpSession) {
      await this._cdpSession.detach().catch(() => {});
      this._cdpSession = null;
    }
    await this._clearRefs();
    if (this.page) {
      await this.page.close().catch(() => {});
      this.page = null;
    }
    if (this.context) {
      await this.context.close().catch(() => {});
      this.context = null;
    }
    if (this.browser) {
      await this.browser.close().catch(() => {});
      this.browser = null;
    }
    if (this.sessionDirs?.root) {
      cleanupSessionDir(this.sessionDirs.root);
      this.sessionDirs = null;
    }
  }

  async close() {
    if (this.closed) return;
    this.closed = true;
    await this._cleanupResources();
  }
}
