import { EventEmitter } from 'node:events';
import {
  documentReplacedDetails,
  lifecycleSatisfied,
  replacementDecision,
} from './document-identity.js';
import { ErrorCode, NexusError } from './errors.js';
import { cleanupSessionDir, createIsolatedSessionDir } from './isolation.js';
import { elapsedMs, nowNs } from './metrics.js';
import { isSensitiveField, sanitizePageText, validateNavigationUrl } from './security.js';

/**
 * Deterministic in-memory browser driver implementing the full Nexus driver contract.
 * Used for browser-independent end-to-end protocol/replay verification and JSONL pipeline benchmarks
 * when headless Chrome cannot start inside an unprivileged outer container sandbox.
 */
export class MockBrowserDriver {
  /**
   * @param {{ runtimeDir?: string, delayedUpdateMs?: number }} [options]
   */
  constructor(options = {}) {
    this.options = options;
    this.sessionDirs = null;
    this.coldStartMs = null;
    this.closed = false;
    this.epoch = 0;
    this.url = 'about:blank';
    this.title = '';
    this.refMap = new Map();
    this.lastRefNum = 0;
    this.elements = new Map();
    this.events = new EventEmitter();
    this.pendingTimers = new Set();
    // Document identity model (mirrors CDP frame/loader identity):
    // navigate and simulated replacements mint a fresh loaderId.
    this.frameId = 'main-frame';
    this.loaderSeq = 0;
    this.loaderId = null;
    this.readyState = 'complete';
  }

  /** Current document identity, shaped like a CDP frame-tree read. */
  getDocumentIdentity() {
    return {
      frameId: this.frameId,
      loaderId: this.loaderId,
      url: this.url,
      readyState: this.readyState,
    };
  }

  /** Test affordance: move the current document's readyState. */
  setReadyState(state) {
    this.readyState = state;
    this.events.emit('document_change');
  }

  /**
   * Test affordance: replace the current document (JS redirect / meta
   * refresh / foreign swap) without a navigate command. Reconciles
   * engine state the way a real replacement does: epoch bump, refs
   * cleared, fresh loader identity.
   */
  simulateDocumentReplacement(url, { readyState = 'loading' } = {}) {
    const safeUrl = validateNavigationUrl(url);
    this.refMap.clear();
    this.epoch += 1;
    this.url = safeUrl;
    this.loaderId = `loader-${++this.loaderSeq}`;
    this.readyState = readyState;
    this._seedFixtureDom(safeUrl);
    this.events.emit('document_change');
    this.events.emit('dom_change');
  }

  getInfo() {
    return {
      backend: 'in-memory-fixture-driver',
      mode: 'in-memory',
      isolatedRoot: this.sessionDirs?.root || null,
      coldStartMs: this.coldStartMs,
      warm: Boolean(this.sessionDirs && !this.closed),
      epoch: this.epoch,
    };
  }

  async ensureReady() {
    if (this.closed) {
      throw new NexusError(ErrorCode.SESSION_CLOSED, 'Session is already closed');
    }
    if (this.sessionDirs) {
      return { coldStarted: false, coldStartMs: this.coldStartMs };
    }
    const start = nowNs();
    this.sessionDirs = createIsolatedSessionDir(this.options.runtimeDir);
    this.coldStartMs = elapsedMs(start);
    return { coldStarted: true, coldStartMs: this.coldStartMs };
  }

  _seedFixtureDom(url) {
    this.elements.clear();
    this.elements.set('#query-input', {
      selector: '#query-input',
      tag: 'input',
      type: 'text',
      role: 'textbox',
      id: 'query-input',
      label: 'Search Query',
      value: '',
      text: '',
      visible: true,
      disabled: false,
      interactive: true,
      connected: true,
    });
    this.elements.set('#submit-btn', {
      selector: '#submit-btn',
      tag: 'button',
      type: 'submit',
      role: 'button',
      id: 'submit-btn',
      label: 'Submit',
      value: '',
      text: 'Submit',
      visible: true,
      disabled: false,
      interactive: true,
      connected: true,
    });
    this.elements.set('#ephemeral-btn', {
      selector: '#ephemeral-btn',
      tag: 'button',
      type: 'button',
      role: 'button',
      id: 'ephemeral-btn',
      label: 'Ephemeral',
      value: '',
      text: 'Ephemeral',
      visible: true,
      disabled: false,
      interactive: true,
      connected: true,
    });
    this.elements.set('#mutate-btn', {
      selector: '#mutate-btn',
      tag: 'button',
      type: 'button',
      role: 'button',
      id: 'mutate-btn',
      label: 'Mutate DOM',
      value: '',
      text: 'Mutate DOM',
      visible: true,
      disabled: false,
      interactive: true,
      connected: true,
    });
    this.elements.set('.dup-btn#dup-1', {
      selector: '.dup-btn',
      tag: 'button',
      type: 'button',
      role: 'button',
      id: 'dup-1',
      label: 'Duplicate',
      value: '',
      text: 'Duplicate A',
      visible: true,
      disabled: false,
      interactive: true,
      connected: true,
    });
    this.elements.set('.dup-btn#dup-2', {
      selector: '.dup-btn',
      tag: 'button',
      type: 'button',
      role: 'button',
      id: 'dup-2',
      label: 'Duplicate',
      value: '',
      text: 'Duplicate B',
      visible: true,
      disabled: false,
      interactive: true,
      connected: true,
    });
    this.elements.set('#result-status', {
      selector: '#result-status',
      tag: 'div',
      type: null,
      role: 'status',
      id: 'result-status',
      label: 'Status',
      value: '',
      text: 'idle',
      visible: true,
      disabled: false,
      interactive: false,
      connected: true,
    });
    this.elements.set('#result-value', {
      selector: '#result-value',
      tag: 'div',
      type: null,
      role: 'region',
      id: 'result-value',
      label: 'Result Value',
      value: '',
      text: '',
      visible: true,
      disabled: false,
      interactive: false,
      connected: true,
    });
    this.elements.set('#submit-count', {
      selector: '#submit-count',
      tag: 'div',
      type: null,
      role: 'status',
      id: 'submit-count',
      label: 'Submit Count',
      value: '',
      text: '0',
      visible: true,
      disabled: false,
      interactive: false,
      connected: true,
    });
    this.title = `Mock Fixture (${url})`;
  }

  async navigate(cmd) {
    await this.ensureReady();
    const safeUrl = validateNavigationUrl(cmd.url);
    const dispatchStart = nowNs();
    this.refMap.clear();
    this.epoch += 1;
    this.url = safeUrl;
    this.loaderId = `loader-${++this.loaderSeq}`;
    this.readyState = 'complete';
    this._seedFixtureDom(safeUrl);
    this.events.emit('document_change');
    const dispatchMs = elapsedMs(dispatchStart);
    return {
      data: {
        url: this.url,
        status: 200,
        title: sanitizePageText(this.title, 256, { collapseWhitespace: true }),
        epoch: this.epoch,
      },
      dispatchMs,
      confirmMs: 0,
    };
  }

  async discover(cmd) {
    await this.ensureReady();
    const dispatchStart = nowNs();
    this.refMap.clear();
    this.epoch += 1;
    const limit = cmd.limit || 64;

    const candidates = Array.from(this.elements.values()).filter(
      (el) => el.connected && el.interactive && (cmd.includeHidden || el.visible)
    );
    const truncated = candidates.length > limit;
    const sliced = candidates.slice(0, limit);
    const elements = sliced.map((el) => {
      const ref = `e${++this.lastRefNum}`;
      this.refMap.set(ref, { element: el, epoch: this.epoch });
      return {
        ref,
        tag: el.tag,
        type: el.type,
        role: el.role,
        id: el.id,
        label: sanitizePageText(el.label, 120, { collapseWhitespace: true }),
        valuePreview: el.value ? sanitizePageText(el.value, 80, { collapseWhitespace: true }) : null,
        disabled: el.disabled,
      };
    });

    const dispatchMs = elapsedMs(dispatchStart);
    return {
      data: {
        epoch: this.epoch,
        url: this.url,
        count: elements.length,
        truncated,
        elements,
      },
      dispatchMs,
      confirmMs: 0,
    };
  }

  _wasIssuedRef(ref) {
    const match = /^e([1-9]\d*)$/.exec(ref);
    return Boolean(match && Number(match[1]) <= this.lastRefNum);
  }

  _resolveTarget(target) {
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
      if (entry.epoch !== this.epoch || !entry.element.connected) {
        this.refMap.delete(target.ref);
        throw new NexusError(ErrorCode.STALE_REF, `Reference "${target.ref}" is stale`, {
          ref: target.ref,
        });
      }
      return entry.element;
    }

    const matches = Array.from(this.elements.values()).filter((el) => {
      if (!el.connected) return false;
      if (target.selector) {
        if (target.selector.startsWith('#')) return el.id === target.selector.slice(1);
        return el.selector === target.selector;
      }
      if (target.text) return el.text.includes(target.text) || el.label.includes(target.text);
      if (target.role) return el.role === target.role && (!target.name || el.label.includes(target.name));
      return false;
    });

    if (matches.length === 0) {
      throw new NexusError(ErrorCode.TARGET_NOT_FOUND, 'Target element not found', { target });
    }
    if (matches.length > 1) {
      throw new NexusError(
        ErrorCode.AMBIGUOUS_TARGET,
        `Ambiguous target matched ${matches.length} elements`,
        { count: matches.length, target }
      );
    }
    return matches[0];
  }

  async click(cmd) {
    await this.ensureReady();
    const el = this._resolveTarget(cmd.target);
    const dispatchStart = nowNs();

    if (el.id === 'submit-btn') {
      const input = this.elements.get('#query-input');
      const status = this.elements.get('#result-status');
      const result = this.elements.get('#result-value');
      const count = this.elements.get('#submit-count');
      if (count) count.text = String(Number(count.text || '0') + 1);
      status.text = 'pending';
      const delay = this.options.delayedUpdateMs ?? 15;
      const submittedValue = input?.value ?? '';
      const timer = setTimeout(() => {
        this.pendingTimers.delete(timer);
        if (this.closed) return;
        status.text = 'ready';
        result.text = `RESULT:${submittedValue}`;
        this.events.emit('dom_change');
      }, delay);
      this.pendingTimers.add(timer);
    } else if (el.id === 'mutate-btn') {
      const eph = this.elements.get('#ephemeral-btn');
      if (eph) eph.connected = false;
      this.events.emit('dom_change');
    }

    const dispatchMs = elapsedMs(dispatchStart);
    return {
      data: { clicked: true, stillConnected: el.connected, url: this.url },
      dispatchMs,
      confirmMs: 0,
    };
  }

  async fill(cmd) {
    await this.ensureReady();
    const el = this._resolveTarget(cmd.target);
    if (isSensitiveField(el)) {
      throw new NexusError(
        ErrorCode.PLAIN_FILL_SENSITIVE_FIELD,
        'Plain fill refused for a sensitive field; use the secretRef path'
      );
    }
    const dispatchStart = nowNs();
    el.value = cmd.value;
    const dispatchMs = elapsedMs(dispatchStart);
    const confirmStart = nowNs();
    const confirmed = el.value === cmd.value;
    const confirmMs = elapsedMs(confirmStart);
    return {
      data: { filled: true, confirmed, length: cmd.value.length },
      dispatchMs,
      confirmMs,
    };
  }

  async press(cmd) {
    await this.ensureReady();
    if (cmd.target) {
      this._resolveTarget(cmd.target);
    }
    const dispatchStart = nowNs();
    if (cmd.key === 'Enter') {
      await this.click({ target: { selector: '#submit-btn' } });
    }
    const dispatchMs = elapsedMs(dispatchStart);
    return {
      data: { pressed: cmd.key, url: this.url },
      dispatchMs,
      confirmMs: 0,
    };
  }

  async extract(cmd) {
    await this.ensureReady();
    const el = this._resolveTarget(cmd.target);
    const dispatchStart = nowNs();
    const raw = cmd.mode === 'value' ? el.value : cmd.mode === 'html' ? `<${el.tag}>${el.text}</${el.tag}>` : el.text;
    const dispatchMs = elapsedMs(dispatchStart);
    const confirmStart = nowNs();
    const sanitized = sanitizePageText(raw, cmd.maxBytes, { collapseWhitespace: cmd.mode === 'text' });
    const confirmMs = elapsedMs(confirmStart);
    return {
      data: { mode: cmd.mode, ...sanitized },
      dispatchMs,
      confirmMs,
    };
  }

  /**
   * Standalone lifecycle wait, document-fenced (WAIT-FOLLOW-STOP-01
   * parity): completes only on the document first observed. A
   * mid-wait replacement reconciles state and fails explicitly with
   * value-free DOCUMENT_REPLACED; the caller re-waits on the new
   * document. Identity and readyState are read as a sandwich
   * (identity, readyState, identity) and discarded if the loader
   * changed in between, mirroring the native engine.
   */
  async _waitDocumentLifecycle(event, timeoutMs) {
    const deadline = Date.now() + timeoutMs;
    let baseline = null;
    let baselineUrl = '';
    for (;;) {
      const before = this.getDocumentIdentity();
      const readyState = this.readyState;
      const after = this.getDocumentIdentity();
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
      const remaining = deadline - Date.now();
      if (remaining <= 0) {
        throw new NexusError(ErrorCode.TIMEOUT, `Timed out waiting for ${event} after ${timeoutMs}ms`);
      }
      await new Promise((resolve) => {
        const timer = setTimeout(() => {
          this.events.off('document_change', onChange);
          resolve();
        }, Math.min(remaining, 250));
        const onChange = () => {
          clearTimeout(timer);
          resolve();
        };
        this.events.once('document_change', onChange);
      });
    }
  }

  /**
   * Settled wait bound to the observed document (Dot 2026-12-19):
   * resolves after quietMs with no DOM mutations on the document
   * first observed. A mid-window replacement stops with value-free
   * DOCUMENT_REPLACED instead of letting the new document's quiet
   * (or silence) satisfy the old document's wait. Observed quiet
   * is not proof that all requests finished.
   */
  async _waitSettled(quietMs, timeoutMs) {
    const started = Date.now();
    const deadline = started + timeoutMs;
    const baseline = this.getDocumentIdentity();
    const baselineId = { frameId: baseline.frameId, loaderId: baseline.loaderId };
    let mutations = 0;
    let lastActivity = started;
    for (;;) {
      const now = Date.now();
      if (now - lastActivity >= quietMs) {
        return { mutations, resources: 0, quietMs, waitedMs: now - started };
      }
      const remaining = deadline - now;
      if (remaining <= 0) {
        throw new NexusError(ErrorCode.TIMEOUT, `Timed out waiting for settled after ${timeoutMs}ms`);
      }
      const slice = Math.min(remaining, quietMs - (now - lastActivity), 25);
      await new Promise((resolve) => {
        const timer = setTimeout(() => {
          this.events.off('dom_change', onMutation);
          this.events.off('document_change', onDocument);
          resolve();
        }, slice);
        const onMutation = () => {
          mutations += 1;
          lastActivity = Date.now();
          clearTimeout(timer);
          this.events.off('document_change', onDocument);
          resolve();
        };
        const onDocument = () => {
          clearTimeout(timer);
          this.events.off('dom_change', onMutation);
          resolve();
        };
        this.events.once('dom_change', onMutation);
        this.events.once('document_change', onDocument);
      });
      const current = this.getDocumentIdentity();
      const decision = replacementDecision(baselineId, {
        frameId: current.frameId,
        loaderId: current.loaderId,
      });
      if (decision === 'replaced') {
        const details = documentReplacedDetails(baseline.url, current.url);
        this.refMap.clear();
        throw new NexusError(
          ErrorCode.DOCUMENT_REPLACED,
          'Document was replaced while waiting for settled; wait again on the new document',
          details
        );
      }
      if (decision === 'adopt') {
        baselineId.loaderId = current.loaderId;
        baseline.url = current.url;
      }
    }
  }

  async wait(cmd) {
    await this.ensureReady();
    const dispatchStart = nowNs();
    if (cmd.event === 'settled') {
      const settle = await this._waitSettled(cmd.quietMs ?? 150, cmd.timeoutMs);
      return {
        data: { waited: cmd.event, satisfied: true, settle },
        dispatchMs: elapsedMs(dispatchStart),
        confirmMs: 0,
      };
    }
    if (cmd.event === 'load' || cmd.event === 'domcontentloaded') {
      await this._waitDocumentLifecycle(cmd.event, cmd.timeoutMs);
      return {
        data: { waited: cmd.event, satisfied: true },
        dispatchMs: elapsedMs(dispatchStart),
        confirmMs: 0,
      };
    }
    const checkSatisfied = () => {
      if (cmd.event === 'networkidle') {
        return true;
      }
      if (cmd.event === 'selector') {
        try {
          const el = this._resolveTarget(cmd.target);
          return cmd.state === 'hidden' ? !el.visible : el.visible;
        } catch {
          return false;
        }
      }
      if (cmd.event === 'text') {
        if (cmd.target) {
          try {
            const el = this._resolveTarget(cmd.target);
            return el.text.includes(cmd.text);
          } catch {
            return false;
          }
        }
        return Array.from(this.elements.values()).some((el) => el.connected && el.text.includes(cmd.text));
      }
      return false;
    };

    if (cmd.event !== 'dom_change' && checkSatisfied()) {
      return {
        data: { waited: cmd.event, satisfied: true },
        dispatchMs: elapsedMs(dispatchStart),
        confirmMs: 0,
      };
    }

    await new Promise((resolve, reject) => {
      const onChange = () => {
        if (cmd.event === 'dom_change' || checkSatisfied()) {
          cleanup();
          resolve(true);
        }
      };
      const timer = setTimeout(() => {
        cleanup();
        reject(new NexusError(ErrorCode.TIMEOUT, `Timed out waiting for ${cmd.event} after ${cmd.timeoutMs}ms`));
      }, cmd.timeoutMs);
      const cleanup = () => {
        this.events.off('dom_change', onChange);
        clearTimeout(timer);
      };
      this.events.on('dom_change', onChange);
    });

    return {
      data: { waited: cmd.event, satisfied: true },
      dispatchMs: elapsedMs(dispatchStart),
      confirmMs: 0,
    };
  }

  async assert(cmd) {
    await this.ensureReady();
    const el = this._resolveTarget(cmd.target);
    const dispatchStart = nowNs();
    const raw = cmd.mode === 'value' ? el.value : el.text;
    const actual = sanitizePageText(raw, 1024, { collapseWhitespace: true });
    if (cmd.visible !== undefined && el.visible !== cmd.visible) {
      throw new NexusError(ErrorCode.ASSERTION_FAILED, `Expected visible=${cmd.visible} but got ${el.visible}`);
    }
    if (cmd.equals !== undefined && actual.text !== cmd.equals) {
      throw new NexusError(ErrorCode.ASSERTION_FAILED, `Expected equals "${cmd.equals}" but got "${actual.text}"`);
    }
    if (cmd.contains !== undefined && !actual.text.includes(cmd.contains)) {
      throw new NexusError(ErrorCode.ASSERTION_FAILED, `Expected text to contain "${cmd.contains}"`);
    }
    if (cmd.matches !== undefined && !new RegExp(cmd.matches).test(actual.text)) {
      throw new NexusError(ErrorCode.ASSERTION_FAILED, `Expected text to match /${cmd.matches}/`);
    }
    return {
      data: { passed: true, visible: el.visible, actual },
      dispatchMs: elapsedMs(dispatchStart),
      confirmMs: 0,
    };
  }

  async reset() {
    await this.ensureReady();
    this.refMap.clear();
    this.epoch += 1;
    this.url = 'about:blank';
    this.elements.clear();
    return { data: { reset: true, epoch: this.epoch, browserRunning: false,
      clearedOrigins: 0, cookiesCleared: false, cacheCleared: false },
      dispatchMs: 0, confirmMs: 0 };
  }

  async close() {
    if (this.closed) return;
    this.closed = true;
    for (const timer of this.pendingTimers) {
      clearTimeout(timer);
    }
    this.pendingTimers.clear();
    this.refMap.clear();
    if (this.sessionDirs?.root) {
      cleanupSessionDir(this.sessionDirs.root);
      this.sessionDirs = null;
    }
  }
}
