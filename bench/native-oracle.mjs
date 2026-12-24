import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';
import { ErrorCode } from '../src/errors.js';
import {
  buildIsolatedEnv,
  cleanupSessionDir,
  createIsolatedSessionDir,
  resolveChromeExecutable,
} from '../src/isolation.js';
import { computeByteStats, computeLatencyStats, elapsedMs, nowNs } from '../src/metrics.js';
import { startFixtureServer } from '../test/fixtures/server.js';

const __filename = fileURLToPath(import.meta.url);
const ROOT = path.resolve(path.dirname(__filename), '..');
const NATIVE_BIN = path.join(ROOT, '.nexus', 'runtime', 'target', 'release', 'nexus');
const CHROME_PATH = '/opt/google/chrome/chrome';
const ORACLE_RUNTIME_BASE = path.join(ROOT, '.nexus', 'runtime', 'oracle-tmp');

const COLD_RUNS = 3;
const WARM_PAIRS = 100;
const DISCOVER_RUNS = 30;
const E2E_RUNS = 20;
const DEFAULT_IPC_TIMEOUT_MS = 15000;
const EXIT_WAIT_TIMEOUT_MS = 5000;

/**
 * Creates a private (0700) temporary directory for an oracle run or replay file.
 * @returns {string}
 */
function createPrivateWorkDir() {
  fs.mkdirSync(ORACLE_RUNTIME_BASE, { recursive: true, mode: 0o700 });
  const dir = fs.mkdtempSync(path.join(ORACLE_RUNTIME_BASE, `run-${process.pid}-`));
  fs.chmodSync(dir, 0o700);
  return dir;
}

/**
 * Builds a sanitized child environment using src/isolation.js so no parent
 * credentials or personal profile paths leak to either child process.
 * @param {string} baseRuntimeDir
 * @returns {{ sessionDirs: ReturnType<typeof createIsolatedSessionDir>, env: Record<string, string> }}
 */
function createSanitizedChildEnv(baseRuntimeDir) {
  const sessionDirs = createIsolatedSessionDir(baseRuntimeDir);
  const env = buildIsolatedEnv(sessionDirs, process.env);
  return { sessionDirs, env };
}

/**
 * Sends a single JSONL line to a child process over stdin/stdout with bounded timeout.
 */
class JsonlChildClient {
  /**
   * @param {import('node:child_process').ChildProcessWithoutNullStreams} proc
   * @param {string} sessionRoot
   */
  constructor(proc, sessionRoot) {
    this.proc = proc;
    this.sessionRoot = sessionRoot;
    this.closed = false;
    this.exitCode = null;
    this.exitSignal = null;
    this.pending = [];
    this.rl = readline.createInterface({ input: proc.stdout, crlfDelay: Infinity });

    this.exitPromise = new Promise((resolve) => {
      proc.once('exit', (code, signal) => {
        this.exitCode = code;
        this.exitSignal = signal;
        this.closed = true;
        this._rejectAll('CHILD_EXITED_EARLY');
        resolve({ code, signal });
      });
    });

    this.rl.on('line', (line) => {
      const trimmed = line.trim();
      if (!trimmed) return;
      const waiter = this.pending.shift();
      if (!waiter) return;
      clearTimeout(waiter.timer);
      const bytes = Buffer.byteLength(trimmed, 'utf8');
      try {
        const parsed = JSON.parse(trimmed);
        waiter.resolve({ response: parsed, bytes });
      } catch {
        waiter.reject(new Error('INVALID_JSON_RESPONSE'));
      }
    });

    proc.stdin.on('error', () => {
      // Handled via pending request rejection or exitPromise.
    });
  }

  _rejectAll(code) {
    while (this.pending.length > 0) {
      const waiter = this.pending.shift();
      clearTimeout(waiter.timer);
      waiter.reject(new Error(code));
    }
  }

  /**
   * @param {string | Record<string, unknown>} payload
   * @param {number} [timeoutMs]
   * @returns {Promise<{ response: any, bytes: number }>}
   */
  request(payload, timeoutMs = DEFAULT_IPC_TIMEOUT_MS) {
    if (this.closed) {
      return Promise.reject(new Error('CHILD_ALREADY_CLOSED'));
    }
    const line = typeof payload === 'string' ? payload : JSON.stringify(payload);
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        const idx = this.pending.findIndex((p) => p.timer === timer);
        if (idx >= 0) this.pending.splice(idx, 1);
        reject(new Error('IPC_TIMEOUT'));
      }, timeoutMs);
      this.pending.push({ resolve, reject, timer });
      try {
        this.proc.stdin.write(`${line}\n`);
      } catch {
        clearTimeout(timer);
        const idx = this.pending.findIndex((p) => p.timer === timer);
        if (idx >= 0) this.pending.splice(idx, 1);
        reject(new Error('STDIN_WRITE_FAILED'));
      }
    });
  }

  /**
   * Gracefully shuts down the child via exit op + EOF, with bounded SIGTERM/SIGKILL fallback.
   * @returns {Promise<{ exitOk: boolean, code: number | null, signal: string | null, exitOpOk: boolean }>}
   */
  async shutdown() {
    let exitOpOk = false;
    if (!this.closed) {
      try {
        const { response } = await this.request({ id: 'shutdown-exit', op: 'exit' }, EXIT_WAIT_TIMEOUT_MS);
        exitOpOk = Boolean(response?.ok && response?.result?.exited);
      } catch {
        exitOpOk = false;
      }
    }

    try {
      if (!this.proc.stdin.destroyed) {
        this.proc.stdin.end();
      }
    } catch {
      // Ignore stdin close errors
    }

    let killTimer = null;
    try {
      const exited = await Promise.race([
        this.exitPromise.then(() => true),
        new Promise((resolve) => {
          killTimer = setTimeout(() => resolve(false), EXIT_WAIT_TIMEOUT_MS);
        }),
      ]);
      if (!exited && !this.closed) {
        try {
          this.proc.kill('SIGTERM');
        } catch {
          // Ignore
        }
        const killed = await Promise.race([
          this.exitPromise.then(() => true),
          new Promise((resolve) => setTimeout(() => resolve(false), 1500)),
        ]);
        if (!killed && !this.closed) {
          try {
            this.proc.kill('SIGKILL');
          } catch {
            // Ignore
          }
          await this.exitPromise;
        }
      }
    } finally {
      if (killTimer) clearTimeout(killTimer);
      this.rl.close();
      cleanupSessionDir(this.sessionRoot);
    }

    const exitOk = this.exitCode === 0 && this.exitSignal === null;
    return {
      exitOk,
      code: this.exitCode,
      signal: this.exitSignal,
      exitOpOk,
    };
  }
}

/**
 * Spawns either the native Rust CLI (--jsonl) or the raw Playwright --oracle-child.
 * @param {'native' | 'playwright'} kind
 * @param {string} baseRuntimeDir
 * @returns {JsonlChildClient}
 */
function spawnJsonlChild(kind, baseRuntimeDir) {
  const { sessionDirs, env } = createSanitizedChildEnv(baseRuntimeDir);
  const cmd = kind === 'native' ? NATIVE_BIN : process.execPath;
  const args = kind === 'native' ? ['--jsonl'] : [__filename, '--oracle-child'];
  const proc = spawn(cmd, args, {
    env,
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  // Drain stderr to prevent pipe backpressure without surfacing raw errors.
  proc.stderr.resume();
  return new JsonlChildClient(proc, sessionDirs.root);
}

/**
 * Runs a bounded one-shot CLI invocation (used for replay vs --compact replay).
 * @param {string[]} args
 * @param {string} baseRuntimeDir
 * @param {number} [timeoutMs]
 * @returns {Promise<{ code: number | null, signal: string | null, stdout: string, bytes: number }>}
 */
async function runBoundedCli(args, baseRuntimeDir, timeoutMs = DEFAULT_IPC_TIMEOUT_MS) {
  const { sessionDirs, env } = createSanitizedChildEnv(baseRuntimeDir);
  const proc = spawn(NATIVE_BIN, args, {
    env,
    stdio: ['ignore', 'pipe', 'pipe'],
  });

  let stdout = '';
  proc.stdout.on('data', (chunk) => {
    if (Buffer.byteLength(stdout, 'utf8') < 512 * 1024) {
      stdout += chunk.toString('utf8');
    }
  });
  proc.stderr.resume();

  let timer = null;
  try {
    const result = await Promise.race([
      new Promise((resolve) => {
        proc.once('exit', (code, signal) => resolve({ code, signal, timedOut: false }));
      }),
      new Promise((resolve) => {
        timer = setTimeout(() => {
          try {
            proc.kill('SIGKILL');
          } catch {
            // Ignore
          }
          resolve({ code: null, signal: 'SIGKILL', timedOut: true });
        }, timeoutMs);
      }),
    ]);
    const trimmed = stdout.trim();
    return {
      code: result.code,
      signal: result.signal,
      stdout: trimmed,
      bytes: Buffer.byteLength(trimmed, 'utf8'),
    };
  } finally {
    if (timer) clearTimeout(timer);
    cleanupSessionDir(sessionDirs.root);
  }
}

/* -------------------------------------------------------------------------- */
/* --oracle-child: Direct raw playwright-core JSONL worker                    */
/* -------------------------------------------------------------------------- */

function childError(id, op, code, message) {
  return {
    ok: false,
    id: id ?? null,
    op: op ?? null,
    error: { code, message, retryable: false },
    modelCalls: 0,
  };
}

function childOk(id, op, result) {
  return {
    ok: true,
    id: id ?? null,
    op,
    result,
    modelCalls: 0,
  };
}

function normalizeTargetSpec(raw) {
  if (typeof raw === 'string') {
    const t = raw.trim();
    if (!t) return null;
    if (/^e\d+$/.test(t)) return { ref: t };
    return { selector: t };
  }
  if (raw && typeof raw === 'object' && !Array.isArray(raw)) {
    if (typeof raw.ref === 'string' && raw.ref.trim()) return { ref: raw.ref.trim() };
    if (typeof raw.selector === 'string' && raw.selector.trim()) return { selector: raw.selector.trim() };
  }
  return null;
}

async function runOracleChild() {
  let browser = null;
  let context = null;
  let page = null;
  let sessionDirs = null;
  let closed = false;
  let epoch = 0;
  let lastRefNum = 0;
  const refMap = new Map();

  async function clearRefs() {
    for (const entry of refMap.values()) {
      try {
        await entry.handle.dispose();
      } catch {
        // Ignore
      }
    }
    refMap.clear();
  }

  async function ensureBrowser(timeoutMs = 10000) {
    if (page && !page.isClosed()) return;
    const executablePath = resolveChromeExecutable(CHROME_PATH);
    sessionDirs = createIsolatedSessionDir(ORACLE_RUNTIME_BASE);
    const env = buildIsolatedEnv(sessionDirs, process.env);
    const { chromium } = await import('playwright-core');
    browser = await chromium.launch({
      executablePath,
      chromiumSandbox: true,
      headless: true,
      env,
      timeout: timeoutMs,
      args: [
        '--no-first-run',
        '--no-default-browser-check',
        '--disable-background-networking',
        '--disable-sync',
      ],
    });
    context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
    page = await context.newPage();
  }

  async function cleanup() {
    if (closed) return;
    closed = true;
    await clearRefs();
    try {
      if (context) await context.close();
    } catch {
      // Ignore
    }
    try {
      if (browser) await browser.close();
    } catch {
      // Ignore
    }
    context = null;
    browser = null;
    page = null;
    if (sessionDirs?.root) {
      cleanupSessionDir(sessionDirs.root);
      sessionDirs = null;
    }
  }

  async function resolveHandle(targetSpec) {
    if (!targetSpec) {
      throw { code: ErrorCode.MALFORMED_INPUT, message: 'Invalid target' };
    }
    if (targetSpec.ref) {
      const entry = refMap.get(targetSpec.ref);
      if (!entry) {
        throw { code: ErrorCode.STALE_REF, message: 'Unknown or stale ref' };
      }
      const connected = await entry.handle.evaluate((el) => Boolean(el && el.isConnected)).catch(() => false);
      if (!connected || entry.epoch !== epoch) {
        throw { code: ErrorCode.STALE_REF, message: 'Stale element ref' };
      }
      return entry.handle;
    }
    const locator = page.locator(targetSpec.selector);
    const count = await locator.count();
    if (count === 0) {
      throw { code: ErrorCode.TARGET_NOT_FOUND, message: 'Target not found' };
    }
    if (count > 1) {
      throw { code: ErrorCode.AMBIGUOUS_TARGET, message: 'Ambiguous target' };
    }
    const handle = await locator.first().elementHandle();
    if (!handle) {
      throw { code: ErrorCode.TARGET_NOT_FOUND, message: 'Target handle unavailable' };
    }
    return handle;
  }

  async function handleCommand(cmd) {
    const id = cmd.id !== undefined ? String(cmd.id) : null;
    const op = typeof cmd.op === 'string' ? cmd.op.trim().toLowerCase() : '';
    const timeoutMs = Number.isFinite(Number(cmd.timeoutMs)) ? Math.max(10, Math.floor(Number(cmd.timeoutMs))) : 5000;

    try {
      if (op === 'ping') {
        return childOk(id, 'ping', { pong: true });
      }
      if (op === 'exit') {
        await cleanup();
        return childOk(id, 'exit', { exited: true });
      }
      if (op === 'navigate') {
        await ensureBrowser(Math.max(timeoutMs, 10000));
        await clearRefs();
        epoch += 1;
        const waitUntil = typeof cmd.waitUntil === 'string' ? cmd.waitUntil : 'domcontentloaded';
        const resp = await page.goto(String(cmd.url || ''), { waitUntil, timeout: timeoutMs });
        const title = await page.title();
        return childOk(id, 'navigate', {
          url: page.url(),
          status: resp ? resp.status() : null,
          title: { text: title, untrusted: true },
        });
      }

      if (!page || page.isClosed()) {
        return childError(id, op, ErrorCode.SESSION_CLOSED, 'No active page');
      }

      if (op === 'discover') {
        const limit = Number.isFinite(Number(cmd.limit)) ? Math.min(250, Math.max(1, Math.floor(Number(cmd.limit)))) : 64;
        await clearRefs();
        epoch += 1;
        const selector = 'a, button, input, select, textarea, [role="button"], [role="link"], [role="textbox"]';
        const handles = await page.locator(selector).elementHandles();
        const elements = [];
        for (const handle of handles) {
          if (elements.length >= limit) {
            await handle.dispose();
            continue;
          }
          const meta = await handle.evaluate((el) => {
            const rect = el.getBoundingClientRect();
            const style = window.getComputedStyle(el);
            const visible = style.display !== 'none' && style.visibility !== 'hidden' && (rect.width > 0 || rect.height > 0);
            return {
              visible,
              tag: el.tagName.toLowerCase(),
              type: el.getAttribute('type') || undefined,
              role: el.getAttribute('role') || undefined,
              id: el.id || undefined,
              disabled: Boolean(el.disabled),
              text: (el.innerText || el.textContent || el.getAttribute('aria-label') || '').trim().slice(0, 80),
            };
          }).catch(() => null);

          if (!meta || (!cmd.includeHidden && !meta.visible)) {
            await handle.dispose();
            continue;
          }
          lastRefNum += 1;
          const ref = `e${lastRefNum}`;
          refMap.set(ref, { handle, epoch });
          elements.push({
            ref,
            tag: meta.tag,
            ...(meta.type ? { type: meta.type } : {}),
            ...(meta.role ? { role: meta.role } : {}),
            ...(meta.id ? { id: meta.id } : {}),
            label: { text: meta.text, untrusted: true },
            ...(meta.disabled ? { disabled: true } : {}),
          });
        }
        return childOk(id, 'discover', { count: elements.length, elements });
      }

      if (op === 'fill') {
        const target = normalizeTargetSpec(cmd.target ?? cmd.ref ?? cmd.selector);
        const value = cmd.value !== undefined && cmd.value !== null ? String(cmd.value) : null;
        if (value === null) return childError(id, 'fill', ErrorCode.MALFORMED_INPUT, 'fill requires value');
        const handle = await resolveHandle(target);
        const shouldDispose = !target?.ref;
        try {
          await handle.fill(value, { timeout: timeoutMs });
          const actual = await handle.inputValue({ timeout: timeoutMs });
          return childOk(id, 'fill', { filled: true, confirmed: actual === value });
        } finally {
          if (shouldDispose) await handle.dispose().catch(() => {});
        }
      }

      if (op === 'click') {
        const target = normalizeTargetSpec(cmd.target ?? cmd.ref ?? cmd.selector);
        const handle = await resolveHandle(target);
        const shouldDispose = !target?.ref;
        try {
          await handle.click({ timeout: timeoutMs });
          return childOk(id, 'click', { clicked: true });
        } finally {
          if (shouldDispose) await handle.dispose().catch(() => {});
        }
      }

      if (op === 'wait') {
        const event = typeof cmd.event === 'string' ? cmd.event : 'selector';
        if (event === 'text') {
          const selector = typeof cmd.target === 'string' ? cmd.target : cmd.target?.selector;
          const expected = String(cmd.text ?? '');
          await page.waitForFunction(
            ({ sel, text }) => {
              const el = document.querySelector(sel);
              return Boolean(el && (el.textContent || '').includes(text));
            },
            { sel: selector, text: expected },
            { timeout: timeoutMs }
          );
          return childOk(id, 'wait', { waited: 'text', satisfied: true });
        }
        if (event === 'load') {
          await page.waitForLoadState('load', { timeout: timeoutMs });
          return childOk(id, 'wait', { waited: 'load', satisfied: true });
        }
        const selector = typeof cmd.target === 'string' ? cmd.target : cmd.target?.selector;
        await page.waitForSelector(selector, { timeout: timeoutMs });
        return childOk(id, 'wait', { waited: 'selector', satisfied: true });
      }

      if (op === 'extract') {
        const target = normalizeTargetSpec(cmd.target ?? cmd.ref ?? cmd.selector);
        const mode = typeof cmd.mode === 'string' ? cmd.mode : 'text';
        const maxBytes = Number.isFinite(Number(cmd.maxBytes)) ? Math.floor(Number(cmd.maxBytes)) : 4096;
        const handle = await resolveHandle(target);
        const shouldDispose = !target?.ref;
        try {
          let raw = '';
          if (mode === 'value') {
            raw = await handle.inputValue({ timeout: timeoutMs });
          } else if (mode === 'html') {
            raw = await handle.innerHTML();
          } else {
            raw = (await handle.textContent()) ?? '';
          }
          const buf = Buffer.from(String(raw), 'utf8');
          const truncated = buf.length > maxBytes;
          const text = truncated ? buf.subarray(0, maxBytes).toString('utf8').replace(/\uFFFD$/, '') : String(raw);
          return childOk(id, 'extract', { text, mode, untrusted: true, truncated });
        } finally {
          if (shouldDispose) await handle.dispose().catch(() => {});
        }
      }

      if (op === 'assert') {
        const target = normalizeTargetSpec(cmd.target ?? cmd.ref ?? cmd.selector);
        const handle = await resolveHandle(target);
        const shouldDispose = !target?.ref;
        try {
          const actual = ((await handle.textContent()) ?? '').trim();
          const passed = cmd.equals !== undefined ? actual === String(cmd.equals) : Boolean(actual);
          if (!passed) {
            return childError(id, 'assert', ErrorCode.ASSERTION_FAILED, 'Assertion failed');
          }
          return childOk(id, 'assert', { passed: true });
        } finally {
          if (shouldDispose) await handle.dispose().catch(() => {});
        }
      }

      return childError(id, op, ErrorCode.UNSUPPORTED_OP, 'Unsupported op');
    } catch (err) {
      if (err && typeof err === 'object' && typeof err.code === 'string') {
        return childError(id, op, err.code, String(err.message || err.code));
      }
      const isTimeout = err?.name === 'TimeoutError' || /\btimeout\b/i.test(String(err?.message || ''));
      return childError(id, op, isTimeout ? ErrorCode.TIMEOUT : ErrorCode.INTERNAL_ERROR, isTimeout ? 'Timed out' : 'Execution error');
    }
  }

  process.on('SIGINT', async () => {
    await cleanup();
    process.exit(130);
  });
  process.on('SIGTERM', async () => {
    await cleanup();
    process.exit(143);
  });

  const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
  for await (const line of rl) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    let cmd = null;
    try {
      cmd = JSON.parse(trimmed);
    } catch {
      process.stdout.write(`${JSON.stringify(childError(null, null, ErrorCode.MALFORMED_INPUT, 'Invalid JSON'))}\n`);
      continue;
    }
    if (!cmd || typeof cmd !== 'object' || Array.isArray(cmd)) {
      process.stdout.write(`${JSON.stringify(childError(null, null, ErrorCode.MALFORMED_INPUT, 'Command must be object'))}\n`);
      continue;
    }
    const resp = await handleCommand(cmd);
    process.stdout.write(`${JSON.stringify(resp)}\n`);
    if (cmd.op === 'exit' && resp.ok) {
      break;
    }
  }
  await cleanup();
}

/* -------------------------------------------------------------------------- */
/* Parent Oracle Orchestrator                                                 */
/* -------------------------------------------------------------------------- */

function makeSideBucket() {
  return {
    samplesMs: [],
    samplesBytes: [],
    errors: 0,
  };
}

function summarizeBucket(bucket) {
  return {
    latency: computeLatencyStats(bucket.samplesMs, bucket.errors),
    bytes: computeByteStats(bucket.samplesBytes, bucket.errors),
    errors: bucket.errors,
  };
}

async function runColdOracle(serverUrl, workDir, exitFailures) {
  const nativeMs = [];
  const nativeBytes = [];
  const playwrightMs = [];
  const playwrightBytes = [];
  let nativeErrors = 0;
  let playwrightErrors = 0;

  for (let i = 0; i < COLD_RUNS; i++) {
    const pairOrder = i % 2 === 0 ? ['native', 'playwright'] : ['playwright', 'native'];
    for (const side of pairOrder) {
      const start = nowNs();
      const client = spawnJsonlChild(side, workDir);
      let ok = false;
      let bytes = 0;
      try {
        const res = await client.request(
          {
            id: `cold-${side}-${i}`,
            op: 'navigate',
            url: serverUrl,
            waitUntil: 'domcontentloaded',
            timeoutMs: 12000,
          },
          15000
        );
        const ms = elapsedMs(start);
        bytes = res.bytes;
        ok = Boolean(res.response?.ok && res.response?.result?.title?.text === 'Nexus Dynamic Fixture');
        if (side === 'native') {
          if (ok) {
            nativeMs.push(ms);
            nativeBytes.push(bytes);
          } else {
            nativeErrors += 1;
          }
        } else {
          if (ok) {
            playwrightMs.push(ms);
            playwrightBytes.push(bytes);
          } else {
            playwrightErrors += 1;
          }
        }
      } catch {
        if (side === 'native') nativeErrors += 1;
        else playwrightErrors += 1;
      } finally {
        const exitInfo = await client.shutdown();
        if (!exitInfo.exitOk) {
          exitFailures.push({ phase: 'cold', side, run: i, code: exitInfo.code, signal: exitInfo.signal });
        }
      }
    }
  }

  return {
    pairedRuns: COLD_RUNS,
    native: {
      latency: computeLatencyStats(nativeMs, nativeErrors),
      bytes: computeByteStats(nativeBytes, nativeErrors),
      errors: nativeErrors,
    },
    playwright: {
      latency: computeLatencyStats(playwrightMs, playwrightErrors),
      bytes: computeByteStats(playwrightBytes, playwrightErrors),
      errors: playwrightErrors,
    },
  };
}

async function runWarmAndTaskOracle(serverUrl, workDir, exitFailures) {
  const nativeClient = spawnJsonlChild('native', workDir);
  const pwClient = spawnJsonlChild('playwright', workDir);

  const metrics = {
    warmFill: { native: makeSideBucket(), playwright: makeSideBucket() },
    warmExtractIdle: { native: makeSideBucket(), playwright: makeSideBucket() },
    discover: { native: makeSideBucket(), playwright: makeSideBucket() },
    e2eDynamicForm: { native: makeSideBucket(), playwright: makeSideBucket() },
  };

  try {
    const navCmd = { id: 'warm-init', op: 'navigate', url: serverUrl, waitUntil: 'domcontentloaded', timeoutMs: 12000 };
    const [nInit, pInit] = await Promise.all([
      nativeClient.request(navCmd, 15000),
      pwClient.request(navCmd, 15000),
    ]);
    if (!nInit.response?.ok) metrics.warmFill.native.errors += 1;
    if (!pInit.response?.ok) metrics.warmFill.playwright.errors += 1;

    // 1. Warm >= 100 alternating pairs: fill confirmed input + extract idle
    for (let i = 0; i < WARM_PAIRS; i++) {
      const order = i % 2 === 0 ? ['native', 'playwright'] : ['playwright', 'native'];
      for (const side of order) {
        const client = side === 'native' ? nativeClient : pwClient;
        const fillStart = nowNs();
        try {
          const fillRes = await client.request({
            id: `wf-${side}-${i}`,
            op: 'fill',
            target: '#query-input',
            value: `warm-${i}`,
            timeoutMs: 5000,
          });
          const fillMs = elapsedMs(fillStart);
          if (fillRes.response?.ok && fillRes.response?.result?.confirmed === true) {
            metrics.warmFill[side].samplesMs.push(fillMs);
            metrics.warmFill[side].samplesBytes.push(fillRes.bytes);
          } else {
            metrics.warmFill[side].errors += 1;
          }
        } catch {
          metrics.warmFill[side].errors += 1;
        }

        const extStart = nowNs();
        try {
          const extRes = await client.request({
            id: `we-${side}-${i}`,
            op: 'extract',
            target: '#result-status',
            mode: 'text',
            maxBytes: 256,
            timeoutMs: 5000,
          });
          const extMs = elapsedMs(extStart);
          if (extRes.response?.ok && extRes.response?.result?.text === 'idle') {
            metrics.warmExtractIdle[side].samplesMs.push(extMs);
            metrics.warmExtractIdle[side].samplesBytes.push(extRes.bytes);
          } else {
            metrics.warmExtractIdle[side].errors += 1;
          }
        } catch {
          metrics.warmExtractIdle[side].errors += 1;
        }
      }
    }

    // 2. Separately measure 30 discover calls
    for (let i = 0; i < DISCOVER_RUNS; i++) {
      const order = i % 2 === 0 ? ['native', 'playwright'] : ['playwright', 'native'];
      for (const side of order) {
        const client = side === 'native' ? nativeClient : pwClient;
        const start = nowNs();
        try {
          const res = await client.request({ id: `disc-${side}-${i}`, op: 'discover', timeoutMs: 5000 });
          const ms = elapsedMs(start);
          const elements = res.response?.result?.elements;
          const hasInputs =
            Array.isArray(elements) &&
            elements.some((e) => e.id === 'query-input') &&
            elements.some((e) => e.id === 'submit-btn');
          if (res.response?.ok && hasInputs) {
            metrics.discover[side].samplesMs.push(ms);
            metrics.discover[side].samplesBytes.push(res.bytes);
          } else {
            metrics.discover[side].errors += 1;
          }
        } catch {
          metrics.discover[side].errors += 1;
        }
      }
    }

    // 3. Separately measure >= 20 end-to-end verified dynamic form cycles
    const delayedNavCmd = {
      id: 'e2e-nav',
      op: 'navigate',
      url: `${serverUrl}?delay=20`,
      waitUntil: 'domcontentloaded',
      timeoutMs: 12000,
    };
    await Promise.all([nativeClient.request(delayedNavCmd, 15000), pwClient.request(delayedNavCmd, 15000)]);

    for (let i = 0; i < E2E_RUNS; i++) {
      const order = i % 2 === 0 ? ['native', 'playwright'] : ['playwright', 'native'];
      for (const side of order) {
        const client = side === 'native' ? nativeClient : pwClient;
        const value = `e2e-${side}-${i}`;
        const start = nowNs();
        let totalBytes = 0;
        try {
          const rFill = await client.request({
            id: `e2e-fill-${i}`,
            op: 'fill',
            target: '#query-input',
            value,
            timeoutMs: 5000,
          });
          totalBytes += rFill.bytes;
          if (!rFill.response?.ok || rFill.response?.result?.confirmed !== true) {
            metrics.e2eDynamicForm[side].errors += 1;
            continue;
          }

          const rClick = await client.request({
            id: `e2e-click-${i}`,
            op: 'click',
            target: '#submit-btn',
            timeoutMs: 5000,
          });
          totalBytes += rClick.bytes;
          if (!rClick.response?.ok) {
            metrics.e2eDynamicForm[side].errors += 1;
            continue;
          }

          const rWait = await client.request({
            id: `e2e-wait-${i}`,
            op: 'wait',
            event: 'text',
            target: '#result-status',
            text: 'ready',
            timeoutMs: 3000,
          });
          totalBytes += rWait.bytes;
          if (!rWait.response?.ok) {
            metrics.e2eDynamicForm[side].errors += 1;
            continue;
          }

          const rExt = await client.request({
            id: `e2e-ext-${i}`,
            op: 'extract',
            target: '#result-value',
            mode: 'text',
            maxBytes: 256,
            timeoutMs: 5000,
          });
          totalBytes += rExt.bytes;
          const ms = elapsedMs(start);
          if (rExt.response?.ok && rExt.response?.result?.text === `RESULT:${value}`) {
            metrics.e2eDynamicForm[side].samplesMs.push(ms);
            metrics.e2eDynamicForm[side].samplesBytes.push(totalBytes);
          } else {
            metrics.e2eDynamicForm[side].errors += 1;
          }
        } catch {
          metrics.e2eDynamicForm[side].errors += 1;
        }
      }
    }
  } finally {
    const [nExit, pExit] = await Promise.all([nativeClient.shutdown(), pwClient.shutdown()]);
    if (!nExit.exitOk) {
      exitFailures.push({ phase: 'warm', side: 'native', code: nExit.code, signal: nExit.signal });
    }
    if (!pExit.exitOk) {
      exitFailures.push({ phase: 'warm', side: 'playwright', code: pExit.code, signal: pExit.signal });
    }
  }

  return {
    warmFillConfirmed: {
      pairs: WARM_PAIRS,
      native: summarizeBucket(metrics.warmFill.native),
      playwright: summarizeBucket(metrics.warmFill.playwright),
    },
    warmExtractIdle: {
      pairs: WARM_PAIRS,
      native: summarizeBucket(metrics.warmExtractIdle.native),
      playwright: summarizeBucket(metrics.warmExtractIdle.playwright),
    },
    discover: {
      runs: DISCOVER_RUNS,
      native: summarizeBucket(metrics.discover.native),
      playwright: summarizeBucket(metrics.discover.playwright),
    },
    e2eDynamicForm: {
      runs: E2E_RUNS,
      native: summarizeBucket(metrics.e2eDynamicForm.native),
      playwright: summarizeBucket(metrics.e2eDynamicForm.playwright),
    },
  };
}

async function runNativeRegressionChecks(serverUrl, workDir, exitFailures) {
  const replayFile = path.join(workDir, 'fixture-replay.jsonl');
  const replaySteps = [
    { op: 'navigate', url: '{{url}}' },
    { op: 'discover' },
    { op: 'fill', target: '#query-input', value: '{{q}}' },
    { op: 'click', target: '#submit-btn' },
    { op: 'wait', event: 'text', target: '#result-status', text: 'ready', timeoutMs: 3000 },
    { op: 'extract', target: '#result-value', mode: 'text', maxBytes: 256 },
    { op: 'assert', target: '#result-value', equals: 'RESULT:{{q}}' },
  ];
  fs.writeFileSync(replayFile, `${replaySteps.map((s) => JSON.stringify(s)).join('\n')}\n`, { mode: 0o600 });

  const paramsJson = JSON.stringify({ url: `${serverUrl}?delay=20`, q: 'nexus-oracle' });
  const normalRun = await runBoundedCli(['replay', replayFile, '--allow-unsigned', '--params', paramsJson], workDir, 20000);
  const compactRun = await runBoundedCli(['replay', replayFile, '--allow-unsigned', '--params', paramsJson, '--compact'], workDir, 20000);

  if (normalRun.code !== 0 || normalRun.signal !== null) {
    exitFailures.push({ phase: 'replay-normal', side: 'native', code: normalRun.code, signal: normalRun.signal });
  }
  if (compactRun.code !== 0 || compactRun.signal !== null) {
    exitFailures.push({ phase: 'replay-compact', side: 'native', code: compactRun.code, signal: compactRun.signal });
  }

  let normalParsed = null;
  let compactParsed = null;
  try {
    normalParsed = JSON.parse(normalRun.stdout);
  } catch {
    normalParsed = null;
  }
  try {
    compactParsed = JSON.parse(compactRun.stdout);
  } catch {
    compactParsed = null;
  }

  const normalExtracted = normalParsed?.result?.steps?.find((s) => s.op === 'extract')?.result?.text ?? null;
  const compactExtracted = compactParsed?.result?.extractions?.[0]?.result?.text ?? null;
  const replayExactMatch =
    Boolean(normalParsed?.ok) &&
    Boolean(compactParsed?.ok) &&
    normalParsed?.modelCalls === 0 &&
    compactParsed?.modelCalls === 0 &&
    normalExtracted === 'RESULT:nexus-oracle' &&
    compactExtracted === 'RESULT:nexus-oracle';

  const replayComparison = {
    passed: replayExactMatch && compactRun.bytes > 0 && compactRun.bytes < normalRun.bytes,
    exactMatch: replayExactMatch,
    normalBytes: normalRun.bytes,
    compactBytes: compactRun.bytes,
    byteSavings: normalRun.bytes - compactRun.bytes,
  };

  // Error & edge-case checks over --jsonl
  const client = spawnJsonlChild('native', workDir);
  const checks = {
    malformed: { passed: false, code: null },
    malformedRecovery: { passed: false },
    staleRefRediscover: { passed: false, code: null },
    staleRefDomMutate: { passed: false, code: null },
    ambiguousTarget: { passed: false, code: null },
    timeout: { passed: false, code: null },
    exit: { passed: false, exitCode: null },
  };

  try {
    const mal = await client.request('{malformed');
    checks.malformed = {
      passed: mal.response?.ok === false && mal.response?.error?.code === ErrorCode.MALFORMED_INPUT,
      code: mal.response?.error?.code ?? null,
    };

    const nav = await client.request({ id: 'reg-nav', op: 'navigate', url: serverUrl, timeoutMs: 12000 }, 15000);
    checks.malformedRecovery = { passed: Boolean(nav.response?.ok) };

    const disc1 = await client.request({ id: 'reg-disc-1', op: 'discover' });
    const els1 = disc1.response?.result?.elements || [];
    const input1 = els1.find((e) => e.id === 'query-input');

    const disc2 = await client.request({ id: 'reg-disc-2', op: 'discover' });
    const els2 = disc2.response?.result?.elements || [];
    const eph2 = els2.find((e) => e.id === 'ephemeral-btn');
    const mut2 = els2.find((e) => e.id === 'mutate-btn');

    if (input1?.ref) {
      const stale1 = await client.request({
        id: 'reg-stale-1',
        op: 'fill',
        target: input1.ref,
        value: 'stale',
      });
      checks.staleRefRediscover = {
        passed: stale1.response?.ok === false && stale1.response?.error?.code === ErrorCode.STALE_REF,
        code: stale1.response?.error?.code ?? null,
      };
    }

    if (mut2?.ref && eph2?.ref) {
      await client.request({ id: 'reg-mut', op: 'click', target: mut2.ref });
      const stale2 = await client.request({ id: 'reg-stale-2', op: 'click', target: eph2.ref });
      checks.staleRefDomMutate = {
        passed: stale2.response?.ok === false && stale2.response?.error?.code === ErrorCode.STALE_REF,
        code: stale2.response?.error?.code ?? null,
      };
    }

    const dup = await client.request({ id: 'reg-dup', op: 'click', target: '.dup-btn' });
    checks.ambiguousTarget = {
      passed: dup.response?.ok === false && dup.response?.error?.code === ErrorCode.AMBIGUOUS_TARGET,
      code: dup.response?.error?.code ?? null,
    };

    const to = await client.request({
      id: 'reg-to',
      op: 'wait',
      event: 'text',
      target: '#result-status',
      text: 'never-appears',
      timeoutMs: 50,
    });
    checks.timeout = {
      passed: to.response?.ok === false && to.response?.error?.code === ErrorCode.TIMEOUT,
      code: to.response?.error?.code ?? null,
    };
  } finally {
    const exitInfo = await client.shutdown();
    checks.exit = {
      passed: exitInfo.exitOk && exitInfo.exitOpOk,
      exitCode: exitInfo.code,
    };
    if (!exitInfo.exitOk) {
      exitFailures.push({ phase: 'regression', side: 'native', code: exitInfo.code, signal: exitInfo.signal });
    }
  }

  return {
    replayComparison,
    ...checks,
  };
}

async function main() {
  const args = process.argv.slice(2);
  if (args.includes('--oracle-child')) {
    await runOracleChild();
    return;
  }

  const workDir = createPrivateWorkDir();
  const server = await startFixtureServer();
  const exitFailures = [];

  try {
    const cold = await runColdOracle(server.url, workDir, exitFailures);
    const warmAndTasks = await runWarmAndTaskOracle(server.url, workDir, exitFailures);
    const regression = await runNativeRegressionChecks(server.url, workDir, exitFailures);

    const hasOpErrors =
      cold.native.errors > 0 ||
      cold.playwright.errors > 0 ||
      warmAndTasks.warmFillConfirmed.native.errors > 0 ||
      warmAndTasks.warmFillConfirmed.playwright.errors > 0 ||
      warmAndTasks.warmExtractIdle.native.errors > 0 ||
      warmAndTasks.warmExtractIdle.playwright.errors > 0 ||
      warmAndTasks.discover.native.errors > 0 ||
      warmAndTasks.discover.playwright.errors > 0 ||
      warmAndTasks.e2eDynamicForm.native.errors > 0 ||
      warmAndTasks.e2eDynamicForm.playwright.errors > 0;

    const regressionPassed =
      regression.replayComparison.passed &&
      regression.malformed.passed &&
      regression.malformedRecovery.passed &&
      regression.staleRefRediscover.passed &&
      regression.staleRefDomMutate.passed &&
      regression.ambiguousTarget.passed &&
      regression.timeout.passed &&
      regression.exit.passed;

    const ok = !hasOpErrors && regressionPassed && exitFailures.length === 0;
    const output = {
      ok,
      chromiumSandbox: true,
      executablePath: CHROME_PATH,
      nativeBinary: '.nexus/runtime/target/release/nexus',
      cold,
      ...warmAndTasks,
      regression,
      exitFailures,
    };

    process.stdout.write(`${JSON.stringify(output, null, 2)}\n`);
    process.exitCode = ok ? 0 : 1;
  } finally {
    await server.close();
    fs.rmSync(workDir, { recursive: true, force: true });
  }
}

main().catch(() => {
  process.stdout.write(`${JSON.stringify({ ok: false, errorCode: 'ORACLE_FATAL' })}\n`);
  process.exitCode = 1;
});
