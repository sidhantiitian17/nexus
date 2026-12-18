import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';
import { MockBrowserDriver } from '../src/driver-mock.js';
import { PlaywrightBrowserDriver } from '../src/driver-playwright.js';
import { NexusExecutor } from '../src/executor.js';
import { ErrorCode } from '../src/errors.js';
import {
  buildIsolatedEnv,
  cleanupSessionDir,
  createIsolatedSessionDir,
} from '../src/isolation.js';
import { elapsedMs, nowNs } from '../src/metrics.js';
import { startFixtureServer } from '../test/fixtures/server.js';

export const FIXED_CHROME_PATH = '/opt/google/chrome/chrome';

export const StageErrorCode = Object.freeze({
  ...ErrorCode,
  STAGE_ERROR: 'STAGE_ERROR',
  STAGE_TIMEOUT: 'STAGE_TIMEOUT',
  IPC_PIPE_FAILED: 'IPC_PIPE_FAILED',
  WARM_PING_FAILED: 'WARM_PING_FAILED',
  COLD_NAVIGATE_FAILED: 'COLD_NAVIGATE_FAILED',
  BASELINE_TITLE_MISMATCH: 'BASELINE_TITLE_MISMATCH',
  WARM_INIT_FAILED: 'WARM_INIT_FAILED',
  E2E_CLI_CLOSED: 'E2E_CLI_CLOSED',
  E2E_ID_MISMATCH: 'E2E_ID_MISMATCH',
  E2E_NAVIGATE_FAILED: 'E2E_NAVIGATE_FAILED',
  E2E_DISCOVER_FAILED: 'E2E_DISCOVER_FAILED',
  E2E_FILL_FAILED: 'E2E_FILL_FAILED',
  E2E_CLICK_FAILED: 'E2E_CLICK_FAILED',
  E2E_WAIT_FAILED: 'E2E_WAIT_FAILED',
  E2E_EXTRACT_MISMATCH: 'E2E_EXTRACT_MISMATCH',
  E2E_EXIT_FAILED: 'E2E_EXIT_FAILED',
  E2E_NONZERO_EXIT: 'E2E_NONZERO_EXIT',
  INVALID_ARGS: 'INVALID_ARGS',
});

const ALLOWED_STAGE_CODES = new Set(Object.values(StageErrorCode));

const BIN_NEXUS_PATH = fileURLToPath(new URL('../bin/nexus.js', import.meta.url));
const TARGET_INPUT_SELECTOR = '#query-input';
const TARGET_SUBMIT_SELECTOR = '#submit-btn';
const TARGET_STATUS_SELECTOR = '#result-status';
const TARGET_VALUE_SELECTOR = '#result-value';
const EXPECTED_TITLE = 'Nexus Dynamic Fixture';
const EXPECTED_IDLE_TEXT = 'idle';
const EXPECTED_READY_TEXT = 'ready';
const DEFAULT_SAFE_PATH = '/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin';

/**
 * Parses CLI arguments for the stage benchmark.
 * @param {string[]} [argv]
 * @returns {{ protocolOnly: boolean }}
 */
export function parseStageArgs(argv = process.argv.slice(2)) {
  let protocolOnly = false;
  for (const arg of argv) {
    if (arg === '--protocol-only') {
      protocolOnly = true;
    } else {
      const err = new Error(`Unknown stage benchmark argument: ${arg}`);
      err.code = StageErrorCode.INVALID_ARGS;
      throw err;
    }
  }
  return { protocolOnly };
}

/**
 * Nearest-rank percentile on a sorted ascending numeric array.
 * @param {number[]} sorted
 * @param {number} percentile
 * @returns {number}
 */
function nearestRank(sorted, percentile) {
  const exact = (percentile * sorted.length) / 100;
  const rank = Math.ceil(exact - 1e-12);
  const idx = Math.min(sorted.length - 1, Math.max(0, rank - 1));
  return Number(sorted[idx].toFixed(4));
}

/**
 * Computes nearest-rank statistics with strict sample thresholds:
 * p50 >= 2, p95 >= 20, p99 >= 100, p99.9 >= 1000; null when insufficient.
 * @param {number[]} samples
 * @param {number} [errors]
 * @param {'Ms' | 'Bytes'} [unitSuffix]
 */
export function computeNearestRankStats(samples, errors = 0, unitSuffix = 'Ms') {
  const count = Array.isArray(samples) ? samples.length : 0;
  const p50Supported = count >= 2;
  const p95Supported = count >= 20;
  const p99Supported = count >= 100;
  const p99_9Supported = count >= 1000;

  if (count === 0) {
    return {
      samples: 0,
      errors,
      [`min${unitSuffix}`]: null,
      [`mean${unitSuffix}`]: null,
      [`p50${unitSuffix}`]: null,
      p50Supported: false,
      [`p95${unitSuffix}`]: null,
      p95Supported: false,
      [`p99${unitSuffix}`]: null,
      p99Supported: false,
      [`p99_9${unitSuffix}`]: null,
      p99_9Supported: false,
      [`max${unitSuffix}`]: null,
    };
  }

  const sorted = [...samples].sort((a, b) => a - b);
  let sum = 0;
  for (let i = 0; i < count; i++) sum += sorted[i];

  return {
    samples: count,
    errors,
    [`min${unitSuffix}`]: Number(sorted[0].toFixed(4)),
    [`mean${unitSuffix}`]: Number((sum / count).toFixed(4)),
    [`p50${unitSuffix}`]: p50Supported ? nearestRank(sorted, 50) : null,
    p50Supported,
    [`p95${unitSuffix}`]: p95Supported ? nearestRank(sorted, 95) : null,
    p95Supported,
    [`p99${unitSuffix}`]: p99Supported ? nearestRank(sorted, 99) : null,
    p99Supported,
    [`p99_9${unitSuffix}`]: p99_9Supported ? nearestRank(sorted, 99.9) : null,
    p99_9Supported,
    [`max${unitSuffix}`]: Number(sorted[count - 1].toFixed(4)),
  };
}

/**
 * Creates an Error carrying only a fixed allowlisted StageErrorCode.
 * @param {unknown} candidateCode
 * @param {string} [fallbackCode]
 * @returns {Error & { code: string }}
 */
function createStageError(candidateCode, fallbackCode = StageErrorCode.STAGE_ERROR) {
  const code =
    typeof candidateCode === 'string' && ALLOWED_STAGE_CODES.has(candidateCode)
      ? candidateCode
      : fallbackCode;
  const err = new Error(code);
  err.code = code;
  return /** @type {Error & { code: string }} */ (err);
}

/**
 * Sanitizes an error into a fixed-code summary with no arbitrary thrown messages,
 * arbitrary code strings, or raw stacks.
 * @param {unknown} err
 * @param {string} stage
 * @returns {{ stage: string, code: string }}
 */
export function sanitizeStageError(err, stage) {
  const rawCode =
    err && typeof err === 'object' && 'code' in err && typeof err.code === 'string'
      ? err.code
      : null;
  const code = rawCode && ALLOWED_STAGE_CODES.has(rawCode) ? rawCode : StageErrorCode.STAGE_ERROR;
  return {
    stage,
    code,
  };
}

/**
 * Creates a private (0700) temporary directory inside the given base directory.
 * @param {string} [baseDir]
 * @returns {string}
 */
export function createPrivateStageDir(baseDir = path.join(process.cwd(), '.nexus', 'runtime')) {
  fs.mkdirSync(baseDir, { recursive: true, mode: 0o700 });
  const dir = fs.mkdtempSync(path.join(baseDir, `stages-${process.pid}-`));
  fs.chmodSync(dir, 0o700);
  return dir;
}

/**
 * Builds a minimal, sanitized environment for child processes with no ambient secrets.
 * @param {string} workDir
 * @returns {Record<string, string>}
 */
export function createSanitizedChildEnv(workDir) {
  const homeDir = path.join(workDir, 'child-home');
  const tmpDir = path.join(workDir, 'child-tmp');
  fs.mkdirSync(homeDir, { recursive: true, mode: 0o700 });
  fs.mkdirSync(tmpDir, { recursive: true, mode: 0o700 });
  return {
    PATH: DEFAULT_SAFE_PATH,
    LANG: 'C.UTF-8',
    HOME: homeDir,
    TMPDIR: tmpDir,
  };
}

/**
 * Races a promise against a strict timeout, invoking optional cleanup on expiry.
 * @template T
 * @param {Promise<T>} promise
 * @param {number} timeoutMs
 * @param {string} label
 * @param {() => void} [onTimeout]
 * @returns {Promise<T>}
 */
export async function withStageTimeout(promise, timeoutMs, label, onTimeout) {
  let timer = null;
  const timeoutPromise = new Promise((_, reject) => {
    timer = setTimeout(() => {
      if (onTimeout) {
        try {
          onTimeout();
        } catch {
          // Ignore cleanup errors on timeout
        }
      }
      reject(createStageError(StageErrorCode.STAGE_TIMEOUT));
    }, timeoutMs);
    if (typeof timer.unref === 'function') timer.unref();
  });
  try {
    return await Promise.race([promise, timeoutPromise]);
  } finally {
    if (timer) clearTimeout(timer);
  }
}

/**
 * Runs a cleanup callback bounded by a strict timeout so hangs cannot block exit.
 * @param {() => Promise<unknown> | unknown} fn
 * @param {number} [timeoutMs]
 */
async function boundedCleanup(fn, timeoutMs = 3000) {
  let timer = null;
  try {
    await Promise.race([
      Promise.resolve().then(fn),
      new Promise((resolve) => {
        timer = setTimeout(resolve, timeoutMs);
        if (typeof timer.unref === 'function') timer.unref();
      }),
    ]);
  } catch {
    // Ignore cleanup errors
  } finally {
    if (timer) clearTimeout(timer);
  }
}

/**
 * Terminates a child process with bounded wait, escalating to SIGKILL if needed.
 * @param {import('node:child_process').ChildProcess} proc
 * @param {Promise<number | null>} closePromise
 * @param {number} [timeoutMs]
 */
async function terminateChildBounded(proc, closePromise, timeoutMs = 2000) {
  if (!proc || proc.exitCode !== null) return;
  try {
    proc.kill('SIGTERM');
  } catch {
    return;
  }
  let timer = null;
  await Promise.race([
    closePromise,
    new Promise((resolve) => {
      timer = setTimeout(() => {
        try {
          if (proc.exitCode === null) proc.kill('SIGKILL');
        } catch {
          // Ignore
        }
        resolve();
      }, timeoutMs);
      if (typeof timer.unref === 'function') timer.unref();
    }),
  ]);
  if (timer) clearTimeout(timer);
}

/**
 * Measures pure JSON.stringify + JSON.parse serialization without browser or IPC.
 * @param {number} samples
 */
async function measurePureSerialization(samples) {
  const serializeTimes = [];
  const deserializeTimes = [];
  const roundtripTimes = [];
  const payloadBytes = [];
  let errors = 0;

  for (let i = 0; i < samples; i++) {
    const cmd = {
      id: `ser-${i}`,
      op: 'fill',
      target: TARGET_INPUT_SELECTOR,
      value: `query-${i}`,
      timeoutMs: 3000,
    };
    const tRound0 = nowNs();
    try {
      const tSer0 = nowNs();
      const encoded = JSON.stringify(cmd);
      const serMs = elapsedMs(tSer0);

      const tDe0 = nowNs();
      const decoded = JSON.parse(encoded);
      const deMs = elapsedMs(tDe0);

      const rtMs = elapsedMs(tRound0);
      if (!decoded || decoded.id !== cmd.id || decoded.op !== cmd.op) {
        throw new Error('Serialization roundtrip mismatch');
      }
      serializeTimes.push(serMs);
      deserializeTimes.push(deMs);
      roundtripTimes.push(rtMs);
      payloadBytes.push(Buffer.byteLength(encoded, 'utf8'));
    } catch {
      errors += 1;
    }
  }

  return {
    label: 'pure-serialization',
    nonBrowserProtocolOnly: true,
    errors,
    serialize: computeNearestRankStats(serializeTimes, errors, 'Ms'),
    deserialize: computeNearestRankStats(deserializeTimes, errors, 'Ms'),
    roundtrip: computeNearestRankStats(roundtripTimes, errors, 'Ms'),
    payloadBytes: computeNearestRankStats(payloadBytes, errors, 'Bytes'),
  };
}

/**
 * Measures raw IPC overhead via a private local byte-echo pipe child process.
 * No JSON parsing or Nexus dispatch occurs inside the echo worker.
 * @param {number} samples
 * @param {string} workDir
 * @param {number} timeoutMs
 * @param {typeof spawn} spawnFn
 */
async function measureIpcByteEchoPipe(samples, workDir, timeoutMs, spawnFn) {
  const echoScript =
    'process.stdin.on("data", (chunk) => { if (!process.stdout.write(chunk)) process.stdin.pause(); });' +
    'process.stdout.on("drain", () => process.stdin.resume());';
  const env = createSanitizedChildEnv(workDir);
  const proc = spawnFn(process.execPath, ['-e', echoScript], {
    cwd: workDir,
    env,
    stdio: ['pipe', 'pipe', 'pipe'],
  });

  const closePromise = new Promise((resolve) => proc.once('close', resolve));
  const times = [];
  const frameBytes = [];
  let errors = 0;
  let failure = null;

  let pendingResolve = null;
  let pendingReject = null;
  let pendingExpected = null;
  let pendingChunks = [];
  let pendingLen = 0;

  const onData = (chunk) => {
    if (!pendingResolve) return;
    pendingChunks.push(chunk);
    pendingLen += chunk.length;
    if (pendingLen >= pendingExpected.length) {
      const buf = Buffer.concat(pendingChunks, pendingLen);
      const resolve = pendingResolve;
      const expected = pendingExpected;
      pendingResolve = null;
      pendingReject = null;
      pendingExpected = null;
      pendingChunks = [];
      pendingLen = 0;
      if (buf.length !== expected.length || !buf.equals(expected)) {
        resolve({ ok: false, bytes: buf.length });
      } else {
        resolve({ ok: true, bytes: buf.length });
      }
    }
  };

  const onClose = () => {
    if (pendingReject) {
      const rej = pendingReject;
      pendingResolve = null;
      pendingReject = null;
      rej(createStageError(StageErrorCode.IPC_PIPE_FAILED));
    }
  };

  proc.stdout.on('data', onData);
  proc.once('close', onClose);
  proc.once('error', (err) => {
    if (pendingReject) {
      const rej = pendingReject;
      pendingResolve = null;
      pendingReject = null;
      rej(err);
    }
  });

  const echoFrame = (buf) =>
    withStageTimeout(
      new Promise((resolve, reject) => {
        pendingResolve = resolve;
        pendingReject = reject;
        pendingExpected = buf;
        pendingChunks = [];
        pendingLen = 0;
        proc.stdin.write(buf);
      }),
      timeoutMs,
      'ipc-byte-echo'
    );

  try {
    // Warm the pipe with one echo handshake before collecting samples.
    const warmup = await echoFrame(Buffer.from('PING0001'));
    if (!warmup.ok) {
      throw createStageError(StageErrorCode.IPC_PIPE_FAILED);
    }

    const payload = Buffer.alloc(64, 0x61);
    for (let i = 0; i < samples; i++) {
      payload.writeUInt32BE(i >>> 0, 0);
      const t0 = nowNs();
      try {
        const res = await echoFrame(payload);
        const dt = elapsedMs(t0);
        if (res.ok) {
          times.push(dt);
          frameBytes.push(res.bytes);
        } else {
          errors += 1;
        }
      } catch (err) {
        errors += 1;
        failure = sanitizeStageError(err, 'ipcOverhead');
        break;
      }
    }
  } catch (err) {
    errors += 1;
    failure = sanitizeStageError(err, 'ipcOverhead');
  } finally {
    proc.stdout.off('data', onData);
    proc.off('close', onClose);
    try {
      proc.stdin.end();
    } catch {
      // Ignore
    }
    await terminateChildBounded(proc, closePromise, 2000);
  }

  return {
    label: 'ipc-byte-echo-pipe',
    nonBrowserProtocolOnly: true,
    errors,
    latency: computeNearestRankStats(times, errors, 'Ms'),
    frameBytes: computeNearestRankStats(frameBytes, errors, 'Bytes'),
    failure,
  };
}

/**
 * Isolates Nexus command validation and executor dispatch via no-browser ping.
 * @param {number} samples
 * @param {string} workDir
 * @param {{ createMockDriver?: Function, createMockExecutor?: Function }} deps
 */
async function measureWarmDispatchPing(samples, workDir, deps = {}) {
  const createMockDriver = deps.createMockDriver || ((opts) => new MockBrowserDriver(opts));
  const createMockExecutor = deps.createMockExecutor || ((driver) => new NexusExecutor(driver));
  const driver = createMockDriver({ runtimeDir: workDir });
  const exec = createMockExecutor(driver);
  const times = [];
  const responseBytes = [];
  let errors = 0;
  let failure = null;

  try {
    // One warmup ping to initialize JIT paths.
    const warm = await exec.execute({ id: 'ping-warm', op: 'ping' });
    if (!warm?.ok || warm.result?.pong !== true) {
      throw createStageError(StageErrorCode.WARM_PING_FAILED);
    }

    for (let i = 0; i < samples; i++) {
      const id = `ping-${i}`;
      const t0 = nowNs();
      try {
        const res = await exec.execute({ id, op: 'ping' });
        const dt = elapsedMs(t0);
        if (res?.ok && res.id === id && res.result?.pong === true) {
          times.push(dt);
          responseBytes.push(Buffer.byteLength(JSON.stringify(res), 'utf8'));
        } else {
          errors += 1;
        }
      } catch (err) {
        errors += 1;
        failure = sanitizeStageError(err, 'warmDispatch');
      }
    }
  } catch (err) {
    errors += 1;
    failure = sanitizeStageError(err, 'warmDispatch');
  } finally {
    await boundedCleanup(() => exec.close(), 2000);
  }

  return {
    label: 'no-browser-ping-dispatch',
    nonBrowserProtocolOnly: true,
    errors,
    latency: computeNearestRankStats(times, errors, 'Ms'),
    responseBytes: computeNearestRankStats(responseBytes, errors, 'Bytes'),
    failure,
  };
}

/**
 * Runs all non-browser protocol stages (serialization, IPC byte echo, warm ping dispatch).
 * @param {{ samples?: number, timeoutMs?: number, runtimeDir?: string }} [options]
 * @param {{ spawnFn?: typeof spawn, createMockDriver?: Function, createMockExecutor?: Function }} [deps]
 */
export async function runProtocolStages(options = {}, deps = {}) {
  const samples = options.samples ?? 2000;
  const timeoutMs = options.timeoutMs ?? 10000;
  const ownedDir = options.runtimeDir ? null : createPrivateStageDir();
  const workDir = options.runtimeDir || ownedDir;
  const spawnFn = deps.spawnFn || spawn;

  try {
    const serialization = await measurePureSerialization(samples);
    const ipcOverhead = await measureIpcByteEchoPipe(samples, workDir, timeoutMs, spawnFn);
    const warmDispatch = await measureWarmDispatchPing(samples, workDir, deps);

    const errors = serialization.errors + ipcOverhead.errors + warmDispatch.errors;
    const allHaveSamples =
      serialization.roundtrip.samples > 0 &&
      ipcOverhead.latency.samples > 0 &&
      warmDispatch.latency.samples > 0;

    return {
      status: errors === 0 && allHaveSamples ? 'PASSED' : 'FAILED',
      nonBrowserProtocolOnly: true,
      errors,
      serialization,
      ipcOverhead,
      warmDispatch,
    };
  } finally {
    if (ownedDir) {
      fs.rmSync(ownedDir, { recursive: true, force: true });
    }
  }
}

/**
 * Runs a single real JSONL CLI child end-to-end workflow and returns wall-clock ms.
 * @param {{ url: string, chromePath: string, workDir: string, timeoutMs: number, runIndex: number, spawnFn: typeof spawn }} params
 */
async function runSingleCliEndToEnd({ url, chromePath, workDir, timeoutMs, runIndex, spawnFn }) {
  const cliRuntimeDir = path.join(workDir, `cli-e2e-${runIndex}`);
  fs.mkdirSync(cliRuntimeDir, { recursive: true, mode: 0o700 });
  const env = createSanitizedChildEnv(cliRuntimeDir);

  const wallStart = nowNs();
  const proc = spawnFn(
    process.execPath,
    [BIN_NEXUS_PATH, '--jsonl', '--chrome', chromePath, '--runtime-dir', cliRuntimeDir],
    {
      cwd: workDir,
      env,
      stdio: ['pipe', 'pipe', 'pipe'],
    }
  );

  const rl = readline.createInterface({ input: proc.stdout, crlfDelay: Infinity });
  const lineIter = rl[Symbol.asyncIterator]();
  const closePromise = new Promise((resolve) => proc.once('close', resolve));

  const sendCmd = async (cmd) => {
    proc.stdin.write(`${JSON.stringify(cmd)}\n`);
    const next = await withStageTimeout(
      lineIter.next(),
      timeoutMs,
      `cli-e2e-${cmd.op}`,
      () => {
        try {
          proc.kill('SIGKILL');
        } catch {
          // Ignore
        }
      }
    );
    if (next.done) {
      throw createStageError(StageErrorCode.E2E_CLI_CLOSED);
    }
    const parsed = JSON.parse(next.value);
    if (!parsed || parsed.id !== cmd.id) {
      throw createStageError(StageErrorCode.E2E_ID_MISMATCH);
    }
    return parsed;
  };

  try {
    const nav = await sendCmd({
      id: `e2e-nav-${runIndex}`,
      op: 'navigate',
      url: `${url}?delay=5`,
      timeoutMs,
    });
    if (!nav.ok || nav.result?.title?.text !== EXPECTED_TITLE || nav.result?.title?.untrusted !== true) {
      throw createStageError(nav.error?.code, StageErrorCode.E2E_NAVIGATE_FAILED);
    }

    const disc = await sendCmd({
      id: `e2e-disc-${runIndex}`,
      op: 'discover',
      timeoutMs,
    });
    if (!disc.ok || !Array.isArray(disc.result?.elements) || disc.result.elements.length < 4) {
      throw createStageError(disc.error?.code, StageErrorCode.E2E_DISCOVER_FAILED);
    }

    const queryValue = `e2e-${runIndex}`;
    const fill = await sendCmd({
      id: `e2e-fill-${runIndex}`,
      op: 'fill',
      target: TARGET_INPUT_SELECTOR,
      value: queryValue,
      timeoutMs,
    });
    if (!fill.ok || fill.result?.confirmed !== true) {
      throw createStageError(fill.error?.code, StageErrorCode.E2E_FILL_FAILED);
    }

    const click = await sendCmd({
      id: `e2e-click-${runIndex}`,
      op: 'click',
      target: TARGET_SUBMIT_SELECTOR,
      timeoutMs,
    });
    if (!click.ok) {
      throw createStageError(click.error?.code, StageErrorCode.E2E_CLICK_FAILED);
    }

    const wait = await sendCmd({
      id: `e2e-wait-${runIndex}`,
      op: 'wait',
      event: 'text',
      target: TARGET_STATUS_SELECTOR,
      text: EXPECTED_READY_TEXT,
      timeoutMs,
    });
    if (!wait.ok) {
      throw createStageError(wait.error?.code, StageErrorCode.E2E_WAIT_FAILED);
    }

    const ext = await sendCmd({
      id: `e2e-ext-${runIndex}`,
      op: 'extract',
      target: TARGET_VALUE_SELECTOR,
      mode: 'text',
      maxBytes: 256,
      timeoutMs,
    });
    if (!ext.ok || ext.result?.text !== `RESULT:${queryValue}`) {
      throw createStageError(ext.error?.code, StageErrorCode.E2E_EXTRACT_MISMATCH);
    }

    const exitRes = await sendCmd({ id: `e2e-exit-${runIndex}`, op: 'exit' });
    if (!exitRes.ok) {
      throw createStageError(exitRes.error?.code, StageErrorCode.E2E_EXIT_FAILED);
    }

    const exitCode =
      proc.exitCode !== null
        ? proc.exitCode
        : await withStageTimeout(closePromise, 3000, 'cli-e2e-close');
    if (exitCode !== 0) {
      throw createStageError(StageErrorCode.E2E_NONZERO_EXIT);
    }

    return elapsedMs(wallStart);
  } finally {
    rl.close();
    try {
      proc.stdin.end();
    } catch {
      // Ignore
    }
    await terminateChildBounded(proc, closePromise, 2000);
    fs.rmSync(cliRuntimeDir, { recursive: true, force: true });
  }
}

/**
 * Runs all real-browser benchmark stages in isolation.
 * Callable with no arguments by a worker in a private cwd.
 * Fixed sandboxed /opt/google/chrome/chrome, chromiumSandbox: true, no debug ports or CDP,
 * local existing fixture only, no ambient config, no credentials or page output.
 *
 * @param {{
 *   coldLaunches?: number,
 *   warmSamples?: number,
 *   discoverSamples?: number,
 *   e2eRuns?: number,
 *   timeoutMs?: number,
 *   runtimeDir?: string
 * }} [options]
 * @param {{
 *   startFixtureServer?: typeof startFixtureServer,
 *   loadPlaywright?: () => Promise<any>,
 *   createDriver?: (opts: any) => any,
 *   createExecutor?: (driver: any) => any,
 *   createSessionDir?: typeof createIsolatedSessionDir,
 *   buildEnv?: typeof buildIsolatedEnv,
 *   cleanupSession?: typeof cleanupSessionDir,
 *   spawnFn?: typeof spawn,
 *   chromePath?: string
 * }} [deps]
 */
export async function runBrowserStages(options = {}, deps = {}) {
  const coldLaunches = Math.max(3, options.coldLaunches ?? 3);
  const warmSamples = options.warmSamples ?? 30;
  const discoverSamples = options.discoverSamples ?? 30;
  const e2eRuns = options.e2eRuns ?? 3;
  const timeoutMs = options.timeoutMs ?? 10000;

  const chromePath = deps.chromePath || FIXED_CHROME_PATH;
  const startServer = deps.startFixtureServer || startFixtureServer;
  const loadPlaywright = deps.loadPlaywright || (() => import('playwright-core'));
  const createDriver = deps.createDriver || ((opts) => new PlaywrightBrowserDriver(opts));
  const createExecutor = deps.createExecutor || ((driver) => new NexusExecutor(driver));
  const createSessionDir = deps.createSessionDir || createIsolatedSessionDir;
  const buildEnv = deps.buildEnv || buildIsolatedEnv;
  const cleanupSession = deps.cleanupSession || cleanupSessionDir;
  const spawnFn = deps.spawnFn || spawn;

  const ownedDir = options.runtimeDir ? null : createPrivateStageDir();
  const workDir = options.runtimeDir || ownedDir;
  const stageErrors = [];

  const server = await startServer();

  try {
    // Pre-import playwright-core before timing either Nexus or raw Playwright cold starts.
    const pw = await loadPlaywright();
    const chromium = pw.chromium;

    // 1. Cold startup: launch through DOMContentLoaded including title read (at least 3 launches each when supported)
    const nexusColdTimes = [];
    const baselineColdTimes = [];
    let nexusColdErrors = 0;
    let baselineColdErrors = 0;

    for (let i = 0; i < coldLaunches; i++) {
      const iterDir = path.join(workDir, `cold-nexus-${i}`);
      fs.mkdirSync(iterDir, { recursive: true, mode: 0o700 });
      const driver = createDriver({
        executablePath: chromePath,
        runtimeDir: iterDir,
      });
      const exec = createExecutor(driver);
      try {
        const t0 = nowNs();
        const res = await withStageTimeout(
          exec.execute({
            id: `cold-nav-${i}`,
            op: 'navigate',
            url: `${server.url}?delay=5`,
            timeoutMs,
          }),
          timeoutMs + 2000,
          `nexus-cold-${i}`
        );
        const dt = elapsedMs(t0);
        if (!res?.ok || res.result?.title?.text !== EXPECTED_TITLE || res.result?.title?.untrusted !== true) {
          throw createStageError(res?.error?.code, StageErrorCode.COLD_NAVIGATE_FAILED);
        }
        nexusColdTimes.push(dt);
      } catch (err) {
        nexusColdErrors += 1;
        stageErrors.push(sanitizeStageError(err, 'coldStartup.nexus'));
        if (i === 0) break;
      } finally {
        await boundedCleanup(() => exec.close(), 3000);
        fs.rmSync(iterDir, { recursive: true, force: true });
      }
    }

    for (let i = 0; i < coldLaunches; i++) {
      const iterDir = path.join(workDir, `cold-base-${i}`);
      fs.mkdirSync(iterDir, { recursive: true, mode: 0o700 });
      let baseDirs = null;
      let baseBrowser = null;
      try {
        const t0 = nowNs();
        baseDirs = createSessionDir(iterDir);
        const env = buildEnv(baseDirs, {});
        baseBrowser = await withStageTimeout(
          chromium.launch({
            executablePath: chromePath,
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
          }),
          timeoutMs + 2000,
          `baseline-cold-launch-${i}`
        );
        const ctx = await baseBrowser.newContext({ viewport: { width: 1280, height: 800 } });
        const page = await ctx.newPage();
        await page.goto(`${server.url}?delay=5`, {
          waitUntil: 'domcontentloaded',
          timeout: timeoutMs,
        });
        const title = await page.title();
        const dt = elapsedMs(t0);
        if (title !== EXPECTED_TITLE) {
          throw createStageError(StageErrorCode.BASELINE_TITLE_MISMATCH);
        }
        baselineColdTimes.push(dt);
      } catch (err) {
        baselineColdErrors += 1;
        stageErrors.push(sanitizeStageError(err, 'coldStartup.baselinePlaywright'));
        if (i === 0) break;
      } finally {
        await boundedCleanup(() => baseBrowser?.close(), 3000);
        if (baseDirs?.root) cleanupSession(baseDirs.root);
        fs.rmSync(iterDir, { recursive: true, force: true });
      }
    }

    const coldStartup = {
      label: 'cold-startup-launch-through-domcontentloaded-title',
      requestedLaunches: coldLaunches,
      errors: nexusColdErrors + baselineColdErrors,
      nexus: computeNearestRankStats(nexusColdTimes, nexusColdErrors, 'Ms'),
      baselinePlaywrightCore: computeNearestRankStats(baselineColdTimes, baselineColdErrors, 'Ms'),
    };

    // 2. Warm paired browser execution + 3. Semantic discovery (separate stage)
    const nexusFillTimes = [];
    const nexusExtractTimes = [];
    const nexusFillBytes = [];
    const nexusExtractBytes = [];
    let nexusWarmErrors = 0;

    const discoverTimes = [];
    const discoverBytes = [];
    let discoverErrors = 0;

    const warmNexusDir = path.join(workDir, 'warm-nexus');
    fs.mkdirSync(warmNexusDir, { recursive: true, mode: 0o700 });
    const warmDriver = createDriver({
      executablePath: chromePath,
      runtimeDir: warmNexusDir,
    });
    const warmExec = createExecutor(warmDriver);

    try {
      const initNav = await withStageTimeout(
        warmExec.execute({
          id: 'warm-init',
          op: 'navigate',
          url: `${server.url}?delay=5`,
          timeoutMs,
        }),
        timeoutMs + 2000,
        'warm-nexus-init'
      );
      if (!initNav?.ok || initNav.result?.title?.text !== EXPECTED_TITLE || initNav.result?.title?.untrusted !== true) {
        throw createStageError(initNav?.error?.code, StageErrorCode.WARM_INIT_FAILED);
      }

      for (let i = 0; i < warmSamples; i++) {
        const expectedValue = `stage-${i}`;
        const f0 = nowNs();
        try {
          const f = await warmExec.execute({
            id: `wf-${i}`,
            op: 'fill',
            target: TARGET_INPUT_SELECTOR,
            value: expectedValue,
            timeoutMs,
          });
          const dt = elapsedMs(f0);
          if (f?.ok && f.result?.confirmed === true) {
            nexusFillTimes.push(dt);
            nexusFillBytes.push(Buffer.byteLength(JSON.stringify(f), 'utf8'));
          } else {
            nexusWarmErrors += 1;
          }
        } catch {
          nexusWarmErrors += 1;
        }

        const e0 = nowNs();
        try {
          const e = await warmExec.execute({
            id: `we-${i}`,
            op: 'extract',
            target: TARGET_STATUS_SELECTOR,
            mode: 'text',
            maxBytes: 256,
            timeoutMs,
          });
          const dt = elapsedMs(e0);
          if (e?.ok && e.result?.text === EXPECTED_IDLE_TEXT) {
            nexusExtractTimes.push(dt);
            nexusExtractBytes.push(Buffer.byteLength(JSON.stringify(e), 'utf8'));
          } else {
            nexusWarmErrors += 1;
          }
        } catch {
          nexusWarmErrors += 1;
        }
      }

      // 3. Semantic discovery measured separately on the warm page
      for (let i = 0; i < discoverSamples; i++) {
        const d0 = nowNs();
        try {
          const d = await warmExec.execute({
            id: `disc-${i}`,
            op: 'discover',
            timeoutMs,
          });
          const dt = elapsedMs(d0);
          if (d?.ok && Array.isArray(d.result?.elements) && d.result.elements.length >= 4) {
            discoverTimes.push(dt);
            discoverBytes.push(Buffer.byteLength(JSON.stringify(d), 'utf8'));
          } else {
            discoverErrors += 1;
          }
        } catch {
          discoverErrors += 1;
        }
      }
    } catch (err) {
      nexusWarmErrors += 1;
      discoverErrors += 1;
      stageErrors.push(sanitizeStageError(err, 'browserExecution.nexus'));
    } finally {
      await boundedCleanup(() => warmExec.close(), 3000);
      fs.rmSync(warmNexusDir, { recursive: true, force: true });
    }

    const baseFillTimes = [];
    const baseExtractTimes = [];
    let baseWarmErrors = 0;
    const warmBaseDir = path.join(workDir, 'warm-base');
    fs.mkdirSync(warmBaseDir, { recursive: true, mode: 0o700 });
    let baseDirs = null;
    let baseBrowser = null;

    try {
      baseDirs = createSessionDir(warmBaseDir);
      const env = buildEnv(baseDirs, {});
      baseBrowser = await withStageTimeout(
        chromium.launch({
          executablePath: chromePath,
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
        }),
        timeoutMs + 2000,
        'warm-baseline-launch'
      );
      const ctx = await baseBrowser.newContext({ viewport: { width: 1280, height: 800 } });
      const page = await ctx.newPage();
      await page.goto(`${server.url}?delay=5`, {
        waitUntil: 'domcontentloaded',
        timeout: timeoutMs,
      });

      for (let i = 0; i < warmSamples; i++) {
        const expectedValue = `stage-${i}`;
        const f0 = nowNs();
        try {
          await page.fill(TARGET_INPUT_SELECTOR, expectedValue);
          const actual = await page.inputValue(TARGET_INPUT_SELECTOR);
          const dt = elapsedMs(f0);
          if (actual === expectedValue) {
            baseFillTimes.push(dt);
          } else {
            baseWarmErrors += 1;
          }
        } catch {
          baseWarmErrors += 1;
        }

        const e0 = nowNs();
        try {
          const raw = await page.textContent(TARGET_STATUS_SELECTOR);
          const normalized = (raw ?? '').replace(/\s+/g, ' ').trim();
          const dt = elapsedMs(e0);
          if (normalized === EXPECTED_IDLE_TEXT) {
            baseExtractTimes.push(dt);
          } else {
            baseWarmErrors += 1;
          }
        } catch {
          baseWarmErrors += 1;
        }
      }
      await boundedCleanup(() => ctx.close(), 2000);
    } catch (err) {
      baseWarmErrors += 1;
      stageErrors.push(sanitizeStageError(err, 'browserExecution.baselinePlaywright'));
    } finally {
      await boundedCleanup(() => baseBrowser?.close(), 3000);
      if (baseDirs?.root) cleanupSession(baseDirs.root);
      fs.rmSync(warmBaseDir, { recursive: true, force: true });
    }

    const browserExecution = {
      label: 'warm-paired-browser-execution',
      errors: nexusWarmErrors + baseWarmErrors,
      nexus: {
        errors: nexusWarmErrors,
        fill: computeNearestRankStats(nexusFillTimes, nexusWarmErrors, 'Ms'),
        extract: computeNearestRankStats(nexusExtractTimes, nexusWarmErrors, 'Ms'),
        fillResponseBytes: computeNearestRankStats(nexusFillBytes, nexusWarmErrors, 'Bytes'),
        extractResponseBytes: computeNearestRankStats(nexusExtractBytes, nexusWarmErrors, 'Bytes'),
      },
      baselinePlaywrightCore: {
        errors: baseWarmErrors,
        fill: computeNearestRankStats(baseFillTimes, baseWarmErrors, 'Ms'),
        extract: computeNearestRankStats(baseExtractTimes, baseWarmErrors, 'Ms'),
      },
    };

    const semanticExtraction = {
      label: 'semantic-discovery',
      errors: discoverErrors,
      discover: computeNearestRankStats(discoverTimes, discoverErrors, 'Ms'),
      responseBytes: computeNearestRankStats(discoverBytes, discoverErrors, 'Bytes'),
    };

    // 4. Wall end-to-end via real JSONL CLI child (sanitized env, fixed chrome)
    const e2eTimes = [];
    let e2eErrors = 0;
    for (let i = 0; i < e2eRuns; i++) {
      try {
        const dt = await runSingleCliEndToEnd({
          url: server.url,
          chromePath,
          workDir,
          timeoutMs,
          runIndex: i,
          spawnFn,
        });
        e2eTimes.push(dt);
      } catch (err) {
        e2eErrors += 1;
        stageErrors.push(sanitizeStageError(err, 'endToEnd'));
        if (i === 0) break;
      }
    }

    const endToEnd = {
      label: 'cli-jsonl-wall-end-to-end',
      requestedRuns: e2eRuns,
      errors: e2eErrors,
      wallLatency: computeNearestRankStats(e2eTimes, e2eErrors, 'Ms'),
    };

    const totalErrors =
      coldStartup.errors +
      browserExecution.errors +
      semanticExtraction.errors +
      endToEnd.errors;

    const allStagesSampled =
      coldStartup.nexus.samples > 0 &&
      coldStartup.baselinePlaywrightCore.samples > 0 &&
      browserExecution.nexus.fill.samples > 0 &&
      browserExecution.nexus.extract.samples > 0 &&
      browserExecution.baselinePlaywrightCore.fill.samples > 0 &&
      browserExecution.baselinePlaywrightCore.extract.samples > 0 &&
      semanticExtraction.discover.samples > 0 &&
      endToEnd.wallLatency.samples > 0;

    return {
      status: totalErrors === 0 && allStagesSampled ? 'PASSED' : 'FAILED',
      executablePath: chromePath,
      chromiumSandbox: true,
      cdpAttached: false,
      errors: totalErrors,
      coldStartup,
      browserExecution,
      semanticExtraction,
      endToEnd,
      failureDetail: stageErrors.length > 0 ? stageErrors : null,
    };
  } finally {
    await boundedCleanup(() => server.close(), 3000);
    if (ownedDir) {
      fs.rmSync(ownedDir, { recursive: true, force: true });
    }
  }
}

/**
 * CLI entrypoint for standalone protocol-only and full stage benchmarks.
 * @param {string[]} [argv]
 */
export async function main(argv = process.argv.slice(2)) {
  const { protocolOnly } = parseStageArgs(argv);
  const runDir = createPrivateStageDir();

  try {
    const protocolStages = await runProtocolStages({ samples: 2000, runtimeDir: runDir });
    const browserStages = protocolOnly
      ? {
          status: 'SKIPPED',
          skipped: true,
          reason: '--protocol-only',
        }
      : await runBrowserStages({ runtimeDir: runDir });

    const report = {
      environment: {
        timestamp: new Date().toISOString(),
        nodeVersion: process.version,
        platform: os.platform(),
        arch: os.arch(),
        osRelease: os.release(),
        cpuCount: os.cpus()?.length || 0,
        chromeExecutable: FIXED_CHROME_PATH,
        chromiumSandbox: true,
        cdpUrlConfigured: false,
        protocolOnly,
      },
      protocolStages,
      browserStages,
    };

    process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);

    const protocolPassed = protocolStages.status === 'PASSED';
    const browserPassed = protocolOnly || browserStages.status === 'PASSED';
    if (!protocolPassed || !browserPassed) {
      process.exitCode = 1;
    }
  } finally {
    fs.rmSync(runDir, { recursive: true, force: true });
  }
}

function isExecutedDirectly() {
  if (!process.argv[1]) return false;
  try {
    return fs.realpathSync(process.argv[1]) === fs.realpathSync(fileURLToPath(import.meta.url));
  } catch {
    return path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
  }
}

if (isExecutedDirectly()) {
  main().catch((err) => {
    const safe = sanitizeStageError(err, 'main');
    process.stderr.write(`${JSON.stringify(safe)}\n`);
    process.exitCode = 1;
  });
}
