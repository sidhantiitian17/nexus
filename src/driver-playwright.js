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
              (rect.width === 0 && rect.height === 0)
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
            rect.width === 0 || rect.height === 0;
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
        const visibleText = (node) => {
          if (!node) return '';
          const stripSel = 'script, style, noscript, template, input[type="hidden" i]';
          if (!node.querySelector || !node.querySelector(stripSel)) {
            return node.textContent || '';
          }
          const clone = node.cloneNode(true);
          clone.querySelectorAll(stripSel).forEach((n) => n.remove());
          return clone.textContent || '';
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
            if (assoc) labelText = visibleText(assoc);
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
            disabled: Boolean(el.disabled || el.getAttribute('aria-disabled') === 'true'),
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
        // EXTRACT-SCRIPT-01 / BLIND-READ-01 (native parity): visible content only —
        // script/style/noscript/template bodies, comments, hidden-input values,
        // display:none, visibility:hidden, [hidden], and aria-hidden="true" decoys
        // never return verbatim. Tables/lists separate rows/cells deterministically,
        // and mode === 'structured' returns bounded row arrays.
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
        const isSubtreeHidden = (node) => {
          if (!node || node.nodeType !== 1) return false;
          if (isCarrierTag(node) || isSensitive(node)) return true;
          const ariaHidden = node.getAttribute && node.getAttribute('aria-hidden');
          if (ariaHidden && ariaHidden.trim().toLowerCase() === 'true') return true;
          const cs = getStyle(node);
          if (cs && cs.display === 'none') return true;
          if (node.hasAttribute && node.hasAttribute('hidden') && (!cs || cs.display === 'none')) return true;
          return false;
        };
        const getVisHidden = (node, inherited) => {
          if (!node || node.nodeType !== 1) return inherited;
          const cs = getStyle(node);
          if (cs) {
            if (cs.visibility === 'hidden' || cs.visibility === 'collapse') return true;
            if (cs.visibility === 'visible') return false;
          }
          return inherited;
        };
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
          if (hiddenSubtree) return { hiddenSubtree: true, visHidden: true };
          let visHidden = false;
          for (let i = chain.length - 1; i >= 0; i--) {
            visHidden = getVisHidden(chain[i], visHidden);
          }
          return { hiddenSubtree: false, visHidden };
        };
        const BLOCK_TAGS = new Set([
          'address', 'article', 'aside', 'blockquote', 'dd', 'div', 'dl',
          'dt', 'fieldset', 'figcaption', 'figure', 'footer', 'form',
          'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'header', 'hgroup', 'hr',
          'li', 'main', 'nav', 'ol', 'p', 'pre', 'section', 'table',
          'tbody', 'tfoot', 'thead', 'tr', 'ul',
        ]);
        const readVisibleText = (root, initialVisHidden) => {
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
          const renderTable = (tableEl, visHidden) => {
            hasStructure = true;
            const trs = tableEl.querySelectorAll('tr');
            let rowCount = 0;
            for (const tr of trs) {
              if (tr.closest && tr.closest('table') !== tableEl) continue;
              let skip = false;
              let trVis = visHidden;
              const path = [];
              for (let cur = tr; cur && cur !== tableEl; cur = cur.parentElement) {
                path.push(cur);
                if (isSubtreeHidden(cur)) { skip = true; break; }
              }
              if (skip) continue;
              for (let p = path.length - 1; p >= 0; p--) trVis = getVisHidden(path[p], trVis);
              const cells = [];
              for (const c of tr.children || []) {
                const ctag = (c.tagName || '').toLowerCase();
                if (ctag !== 'td' && ctag !== 'th') continue;
                if (isSubtreeHidden(c)) continue;
                const cVis = getVisHidden(c, trVis);
                const cellTxt = readVisibleText(c, cVis).text.replace(/\s+/g, ' ').trim();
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
          const walk = (node, visHidden) => {
            if (!node) return;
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
            if (t === 'ul' || t === 'ol') hasStructure = true;
            const isBlock = BLOCK_TAGS.has(t) && node !== root;
            if (isBlock) ensureSep(t === 'li' || t === 'tr' ? '\n' : ' ');
            for (const kid of node.childNodes || []) walk(kid, nextVis);
            if (isBlock && t === 'li') ensureSep('\n');
            else if (isBlock) ensureSep(' ');
          };
          walk(root, initialVisHidden);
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
          const visWithin = (node, baseVis) => {
            const path = [];
            for (let cur = node; cur && cur.nodeType === 1; cur = cur.parentElement) {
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
          const tables = rtag === 'table'
            ? [root]
            : (root.querySelectorAll ? Array.from(root.querySelectorAll('table')) : []);
          if (tables.length > 0) {
            for (const table of tables) {
              if (hiddenWithin(table)) continue;
              for (const tr of table.querySelectorAll('tr')) {
                if (tr.closest && tr.closest('table') !== table) continue;
                if (hiddenWithin(tr)) continue;
                const trVis = visWithin(tr, rootState.visHidden);
                const cells = [];
                for (const c of tr.children || []) {
                  const ctag = (c.tagName || '').toLowerCase();
                  if (ctag !== 'td' && ctag !== 'th') continue;
                  if (isSubtreeHidden(c)) continue;
                  const cVis = getVisHidden(c, trVis);
                  const txt = readVisibleText(c, cVis).text.replace(/\s+/g, ' ').trim();
                  if (cVis && txt === '') continue;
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
              const itemVis = visWithin(item, rootState.visHidden);
              const txt = readVisibleText(item, itemVis).text.replace(/\s+/g, ' ').trim();
              if (itemVis && txt === '') continue;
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
          if (state.hiddenSubtree || isSubtreeHidden(el) || state.visHidden) {
            return { blocked: false, value: '', hasStructure: false };
          }
          return { blocked: false, value: String(el.value), hasStructure: false };
        }

        if (mode === 'html') {
          if (state.hiddenSubtree || isSubtreeHidden(el)) {
            return { blocked: false, value: '', hasStructure: false };
          }
          const stripSel = 'script, style, noscript, template, input[type="hidden" i]';
          const sensitiveSel =
            'input[type="password"], [type="password"], [autocomplete*="one-time-code"], [autocomplete*="current-password"], [autocomplete*="new-password"]';
          const hasStrip = typeof el.querySelector === 'function' &&
            Boolean(el.querySelector(`${stripSel}, ${sensitiveSel}`));
          let hasComment = false;
          if (el.ownerDocument) {
            const walker = el.ownerDocument.createTreeWalker(el, NodeFilter.SHOW_COMMENT);
            hasComment = Boolean(walker.nextNode());
          }
          if (!hasStrip && !hasComment) {
            return { blocked: false, value: el.innerHTML || '', hasStructure: false };
          }
          const clone = el.cloneNode(true);
          for (const doomed of clone.querySelectorAll(stripSel)) doomed.remove();
          if (hasComment && clone.ownerDocument) {
            const walker = clone.ownerDocument.createTreeWalker(clone, NodeFilter.SHOW_COMMENT);
            const comments = [];
            let node;
            while ((node = walker.nextNode())) comments.push(node);
            for (const comment of comments) comment.remove();
          }
          const candidates = clone.querySelectorAll('input, textarea, [contenteditable], [autocomplete]');
          for (const desc of candidates) {
            if (isSensitive(desc)) {
              desc.removeAttribute('value');
              if (desc.tagName.toLowerCase() === 'textarea' || desc.isContentEditable) {
                desc.textContent = '';
              }
            }
          }
          return { blocked: false, value: clone.innerHTML || '', hasStructure: false };
        }

        if (state.hiddenSubtree || isSubtreeHidden(el)) {
          return { blocked: false, value: '', hasStructure: false };
        }
        const stripSel = 'script, style, noscript, template, input[type="hidden" i]';
        const sensitiveSel =
          'input[type="password"], [type="password"], [autocomplete*="one-time-code"], [autocomplete*="current-password"], [autocomplete*="new-password"]';
        const vis = readVisibleText(el, state.visHidden);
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
          if (opts.mode === 'value' && 'value' in el && typeof el.value === 'string') {
            text = el.value;
          } else if (
            typeof el.querySelector === 'function' &&
            el.querySelector('script, style, noscript, template, input[type="hidden" i]')
          ) {
            // EXTRACT-SCRIPT-01: assert failure echoes actual text.
            const clone = el.cloneNode(true);
            for (const doomed of clone.querySelectorAll(
              'script, style, noscript, template, input[type="hidden" i]'
            )) doomed.remove();
            text = clone.textContent || '';
          } else {
            text = el.textContent || '';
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

  async reset() {
    await this._clearRefs();
    this.epoch += 1;
    if (this.page && !this.page.isClosed()) {
      await this.page.goto('about:blank', { waitUntil: 'domcontentloaded' });
    }
    return {
      data: { reset: true, epoch: this.epoch },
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
