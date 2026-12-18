import { ErrorCode, NexusError, toNexusError } from './errors.js';
import {
  buildIsolatedEnv,
  cleanupSessionDir,
  createIsolatedSessionDir,
  resolveChromeExecutable,
} from './isolation.js';
import { elapsedMs, nowNs } from './metrics.js';
import {
  redactCdpUrl,
  redactSensitiveText,
  sanitizePageText,
  stripUrlUserinfo,
  validateCdpUrl,
  validateNavigationUrl,
} from './security.js';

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
      this._launchPromise = this._initSession(timeoutMs).finally(() => {
        this._launchPromise = null;
      });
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
        ].join(',');

        const nodes = Array.from(document.querySelectorAll(selector));
        const visibleNodes = [];
        for (const el of nodes) {
          if (visibleNodes.length >= maxItems + 1) break;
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
          visibleNodes.push(el);
        }
        return visibleNodes;
      },
      { maxItems: limit, showHidden: includeHidden }
    );

    const dispatchMs = elapsedMs(dispatchStart);
    const confirmStart = nowNs();

    try {
      const truncated = await handleArray.evaluate((arr, maxItems) => arr.length > maxItems, limit);
      const metadataList = await handleArray.evaluate((arr, maxItems) => {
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
            const assoc = document.querySelector(`label[for="${CSS.escape(id)}"]`);
            if (assoc) labelText = assoc.textContent || '';
          }
          if (!labelText && tag !== 'input' && tag !== 'textarea' && tag !== 'select' && !el.isContentEditable) {
            labelText = el.textContent || '';
          }
          if (!labelText) {
            labelText = placeholder || el.getAttribute('name') || '';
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
    try {
      const dispatchStart = nowNs();
      const extracted = await resolved.handle.evaluate((el, mode) => {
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

        if (isSensitive(el)) {
          return { blocked: true, value: '' };
        }

        if (mode === 'value') {
          const value = 'value' in el && typeof el.value === 'string' ? el.value : el.textContent || '';
          return { blocked: false, value };
        }

        const hasSensitiveDescendant = typeof el.querySelector === 'function' && Boolean(
          el.querySelector(
            'input[type="password"], [type="password"], [autocomplete*="one-time-code"], [autocomplete*="current-password"], [autocomplete*="new-password"]'
          )
        );
        if (hasSensitiveDescendant) {
          const clone = el.cloneNode(true);
          const candidates = clone.querySelectorAll('input, textarea, [contenteditable], [autocomplete]');
          for (const desc of candidates) {
            if (isSensitive(desc)) {
              desc.removeAttribute('value');
              if (desc.tagName.toLowerCase() === 'textarea' || desc.isContentEditable) {
                desc.textContent = '';
              }
            }
          }
          return {
            blocked: false,
            value: mode === 'html' ? clone.innerHTML || '' : clone.textContent || '',
          };
        }

        if (mode === 'html') {
          return { blocked: false, value: el.innerHTML || '' };
        }
        return { blocked: false, value: el.textContent || '' };
      }, cmd.mode);
      const dispatchMs = elapsedMs(dispatchStart);

      if (extracted.blocked) {
        throw new NexusError(
          ErrorCode.UNSUPPORTED_OP,
          'Extraction is blocked for password and one-time-code fields'
        );
      }

      const confirmStart = nowNs();
      const sanitized = sanitizePageText(extracted.value, cmd.maxBytes, {
        collapseWhitespace: cmd.mode === 'text',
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

  async wait(cmd) {
    await this.ensureReady(cmd.timeoutMs);
    const dispatchStart = nowNs();
    try {
      if (cmd.event === 'load' || cmd.event === 'domcontentloaded' || cmd.event === 'networkidle') {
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
      }
      const dispatchMs = elapsedMs(dispatchStart);
      return {
        data: {
          waited: cmd.event,
          satisfied: true,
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

        if (isSensitive && (opts.mode === 'value' || opts.needsText)) {
          return { blocked: true, visible: false, text: '' };
        }

        const style = window.getComputedStyle(el);
        const rect = el.getBoundingClientRect();
        const visible = style.display !== 'none' && style.visibility !== 'hidden' && (rect.width > 0 || rect.height > 0);
        const text = opts.needsText
          ? (opts.mode === 'value' && 'value' in el && typeof el.value === 'string' ? el.value : el.textContent || '')
          : '';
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
