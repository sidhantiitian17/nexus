import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';
import { MockBrowserDriver } from '../src/driver-mock.js';
import { PlaywrightBrowserDriver } from '../src/driver-playwright.js';
import { NexusExecutor } from '../src/executor.js';
import {
  buildIsolatedEnv,
  cleanupSessionDir,
  createIsolatedSessionDir,
  resolveChromeExecutable,
} from '../src/isolation.js';
import { computeByteStats, computeLatencyStats, elapsedMs, nowNs } from '../src/metrics.js';
import { validateCommand } from '../src/protocol.js';
import { substituteParams } from '../src/replay.js';
import { redactSensitiveText } from '../src/security.js';
import { startFixtureServer } from '../test/fixtures/server.js';

const ROOT = process.cwd();
const BENCH_RUNTIME_BASE = path.join(ROOT, '.nexus', 'runtime');
const TARGET_INPUT_SELECTOR = '#query-input';
const TARGET_STATUS_SELECTOR = '#result-status';
const EXPECTED_IDLE_TEXT = 'idle';

/**
 * Creates a private (0700), unique per-run work directory so concurrent
 * benchmark runs never collide or delete each other's files.
 * @param {string} [baseDir]
 * @returns {string}
 */
export function createPrivateBenchmarkDir(baseDir = BENCH_RUNTIME_BASE) {
  fs.mkdirSync(baseDir, { recursive: true, mode: 0o700 });
  const dir = fs.mkdtempSync(path.join(baseDir, `bench-tmp-${process.pid}-`));
  fs.chmodSync(dir, 0o700);
  return dir;
}

function getChromeVersion(executablePath) {
  try {
    return execFileSync(executablePath, ['--version'], {
      encoding: 'utf8',
      timeout: 5000,
      stdio: ['ignore', 'pipe', 'ignore'],
    }).trim();
  } catch (err) {
    return `unavailable (${err.message})`;
  }
}

export function parseBenchmarkArgs(argv = process.argv.slice(2)) {
  let protocolOnly = false;
  for (const arg of argv) {
    if (arg === '--protocol-only') {
      protocolOnly = true;
    } else {
      throw new Error(`Unknown benchmark argument: ${arg}`);
    }
  }
  return { protocolOnly };
}

/**
 * Evaluates target latency budgets. Never passes when samples < 2, errors > 0, or p50Ms is missing/non-finite.
 * @param {ReturnType<typeof computeLatencyStats> | null | undefined} stats
 * @param {number} maxMs
 */
function meetsP50Budget(stats, maxMs) {
  return Boolean(
    stats &&
      stats.samples >= 2 &&
      stats.errors === 0 &&
      typeof stats.p50Ms === 'number' &&
      Number.isFinite(stats.p50Ms) &&
      stats.p50Ms <= maxMs
  );
}

/**
 * Evaluates target latency budgets. Never passes when samples < 2, errors > 0, or p50Ms is missing.
 * @param {ReturnType<typeof computeLatencyStats> | null | undefined} extractTotal
 * @param {ReturnType<typeof computeLatencyStats> | null | undefined} fillTotal
 */
export function assessTargetBudgets(extractTotal, fillTotal) {
  return {
    smallExtractionP50Within1to10ms: meetsP50Budget(extractTotal, 10),
    simpleFormFillP50Within5to50ms: meetsP50Budget(fillTotal, 50),
  };
}

export function isProtocolBenchmarkPassed(protocolResult) {
  if (!protocolResult || protocolResult.errors !== 0) return false;
  const parseLatency = protocolResult.jsonlParseValidateSub?.latency;
  const execFill = protocolResult.inProcessExecutorMockDriver?.fillTotal;
  const execExtract = protocolResult.inProcessExecutorMockDriver?.extractTotal;
  const stdioFill = protocolResult.cliStdioJsonlPipeMockDriver?.fillRoundtrip;
  const stdioExtract = protocolResult.cliStdioJsonlPipeMockDriver?.extractRoundtrip;
  return [parseLatency, execFill, execExtract, stdioFill, stdioExtract].every(
    (s) => Boolean(s && s.samples > 0 && s.errors === 0)
  );
}

export async function runRealBrowserBenchmark(sampleCount = 50, deps = {}) {
  const startServer = deps.startFixtureServer || startFixtureServer;
  const resolveChrome = deps.resolveChromeExecutable || resolveChromeExecutable;
  const createDriver = deps.createDriver || ((opts) => new PlaywrightBrowserDriver(opts));
  const createExecutor = deps.createExecutor || ((driver) => new NexusExecutor(driver));
  const loadPlaywright = deps.loadPlaywright || (() => import('playwright-core'));
  const createSessionDir = deps.createIsolatedSessionDir || createIsolatedSessionDir;
  const buildEnv = deps.buildIsolatedEnv || buildIsolatedEnv;
  const cleanupSession = deps.cleanupSessionDir || cleanupSessionDir;
  const ownedRuntimeDir = deps.runtimeDir ? null : createPrivateBenchmarkDir();
  const runtimeDir = deps.runtimeDir || ownedRuntimeDir;
  const cdpUrl = deps.cdpUrl !== undefined ? deps.cdpUrl : process.env.NEXUS_CDP_URL || undefined;
  const chromeOverride = deps.chromePath || process.env.NEXUS_CHROME_PATH || '/opt/google/chrome/chrome';

  const server = await startServer();

  const result = {
    status: 'PENDING',
    mode: cdpUrl ? 'cdp-isolated-context' : 'launch-sandboxed-pipe',
    executablePath: null,
    chromiumSandbox: cdpUrl ? undefined : true,
    targetBudgetsMs: {
      smallExtraction: '1-10 ms',
      simpleFormFill: '5-50 ms',
    },
    nexus: {
      coldStartMs: null,
      errors: 0,
      modelCalls: 0,
      extract: null,
      fill: null,
      extractResponseBytes: null,
      fillResponseBytes: null,
      targetAssessment: assessTargetBudgets(null, null),
    },
    baselinePlaywrightCore: {
      coldStartMs: null,
      errors: 0,
      extract: null,
      fill: null,
    },
    failureDetail: null,
  };

  let chromium = null;
  let chromePath = null;
  let nexusFillErrors = 0;
  let nexusExtractErrors = 0;

  let exec = null;
  try {
    try {
      // Load Playwright before measuring either Nexus or raw playwright-core cold start.
      const pw = await loadPlaywright();
      chromium = pw.chromium;

      if (!cdpUrl) {
        chromePath = resolveChrome(chromeOverride);
        result.executablePath = chromePath;
      }

      // 1. Measure Nexus PlaywrightBrowserDriver (launch-through-DOMContentLoaded + comparable ops)
      const driver = createDriver({
        executablePath: chromePath || undefined,
        cdpUrl,
        runtimeDir,
      });
      exec = createExecutor(driver);

      const startNexusCold = nowNs();
      const coldRes = await exec.execute({
        id: 'cold',
        op: 'navigate',
        url: `${server.url}?delay=5`,
        waitUntil: 'domcontentloaded',
        timeoutMs: 10000,
      });
      if (!coldRes.ok) {
        throw new Error(`${coldRes.error.code}: ${coldRes.error.message}`);
      }
      result.nexus.coldStartMs = elapsedMs(startNexusCold);

      const extTotal = [];
      const extDispatch = [];
      const extConfirm = [];
      const extBytes = [];
      const fillTotal = [];
      const fillDispatch = [];
      const fillConfirm = [];
      const fillBytes = [];

      for (let i = 0; i < sampleCount; i++) {
        const expectedValue = `bench-${i}`;
        const f = await exec.execute({
          id: `f-${i}`,
          op: 'fill',
          target: TARGET_INPUT_SELECTOR,
          value: expectedValue,
        });
        if (f.ok && f.result?.confirmed === true) {
          fillTotal.push(f.timing.totalMs);
          fillDispatch.push(f.timing.dispatchMs);
          fillConfirm.push(f.timing.confirmMs);
          fillBytes.push(Buffer.byteLength(JSON.stringify(f), 'utf8'));
        } else {
          nexusFillErrors += 1;
        }

        const e = await exec.execute({
          id: `e-${i}`,
          op: 'extract',
          target: TARGET_STATUS_SELECTOR,
          mode: 'text',
          maxBytes: 256,
        });
        if (e.ok && e.result?.text === EXPECTED_IDLE_TEXT) {
          extTotal.push(e.timing.totalMs);
          extDispatch.push(e.timing.dispatchMs);
          extConfirm.push(e.timing.confirmMs);
          extBytes.push(Buffer.byteLength(JSON.stringify(e), 'utf8'));
        } else {
          nexusExtractErrors += 1;
        }
      }

      result.nexus.errors = nexusFillErrors + nexusExtractErrors;
      result.nexus.extract = {
        total: computeLatencyStats(extTotal, nexusExtractErrors),
        dispatch: computeLatencyStats(extDispatch, nexusExtractErrors),
        confirm: computeLatencyStats(extConfirm, nexusExtractErrors),
      };
      result.nexus.fill = {
        total: computeLatencyStats(fillTotal, nexusFillErrors),
        dispatch: computeLatencyStats(fillDispatch, nexusFillErrors),
        confirm: computeLatencyStats(fillConfirm, nexusFillErrors),
      };
      result.nexus.extractResponseBytes = computeByteStats(extBytes, nexusExtractErrors);
      result.nexus.fillResponseBytes = computeByteStats(fillBytes, nexusFillErrors);
      result.nexus.targetAssessment = assessTargetBudgets(
        result.nexus.extract.total,
        result.nexus.fill.total
      );
    } catch (err) {
      result.status = 'FAILED';
      result.nexus.errors += 1;
      result.nexus.targetAssessment = assessTargetBudgets(null, null);
      const rawMsg = err instanceof Error ? err.message : String(err);
      result.failureDetail = {
        stage: 'nexus-chrome-launch-or-run',
        message: cdpUrl
          ? redactSensitiveText(rawMsg, [cdpUrl], { redactCdpEndpoints: true })
          : rawMsg,
      };
      return result;
    } finally {
      if (exec) await exec.close().catch(() => {});
    }

    // 2. Measure raw playwright-core baseline on identical fixture & boundaries
    let baseDirs = null;
    let baseBrowser = null;
    let baseFillErrors = 0;
    let baseExtractErrors = 0;

    try {
      const startCold = nowNs();
      if (cdpUrl) {
        baseBrowser = await chromium.connectOverCDP(cdpUrl, { timeout: 10000 });
      } else {
        baseDirs = createSessionDir(runtimeDir);
        baseBrowser = await chromium.launch({
          executablePath: chromePath,
          chromiumSandbox: true,
          headless: true,
          env: buildEnv(baseDirs),
          timeout: 10000,
          args: [
            '--no-first-run',
            '--no-default-browser-check',
            '--disable-background-networking',
            '--disable-sync',
          ],
        });
      }
      const ctx = await baseBrowser.newContext({
        viewport: { width: 1280, height: 800 },
      });
      const page = await ctx.newPage();
      await page.goto(`${server.url}?delay=5`, { waitUntil: 'domcontentloaded', timeout: 10000 });
      await page.title();
      result.baselinePlaywrightCore.coldStartMs = elapsedMs(startCold);

      const baseFill = [];
      const baseExtract = [];
      for (let i = 0; i < sampleCount; i++) {
        const expectedValue = `bench-${i}`;
        const fs0 = nowNs();
        try {
          await page.fill(TARGET_INPUT_SELECTOR, expectedValue);
          const actualValue = await page.inputValue(TARGET_INPUT_SELECTOR);
          if (actualValue !== expectedValue) {
            throw new Error(`Fill confirmation mismatch: expected "${expectedValue}", got "${actualValue}"`);
          }
          baseFill.push(elapsedMs(fs0));
        } catch {
          baseFillErrors += 1;
        }

        const es0 = nowNs();
        try {
          const rawText = await page.textContent(TARGET_STATUS_SELECTOR);
          const normalized = (rawText ?? '').replace(/\s+/g, ' ').trim();
          if (normalized !== EXPECTED_IDLE_TEXT) {
            throw new Error(`Extract mismatch: expected "${EXPECTED_IDLE_TEXT}", got "${normalized}"`);
          }
          baseExtract.push(elapsedMs(es0));
        } catch {
          baseExtractErrors += 1;
        }
      }

      result.baselinePlaywrightCore.errors = baseFillErrors + baseExtractErrors;
      result.baselinePlaywrightCore.fill = computeLatencyStats(baseFill, baseFillErrors);
      result.baselinePlaywrightCore.extract = computeLatencyStats(baseExtract, baseExtractErrors);
      await ctx.close();

      const nexusFailed =
        result.nexus.errors > 0 ||
        (result.nexus.fill?.total?.samples ?? 0) === 0 ||
        (result.nexus.extract?.total?.samples ?? 0) === 0;
      const baselineFailed =
        result.baselinePlaywrightCore.errors > 0 ||
        (result.baselinePlaywrightCore.fill?.samples ?? 0) === 0 ||
        (result.baselinePlaywrightCore.extract?.samples ?? 0) === 0;

      if (!nexusFailed && !baselineFailed) {
        result.status = 'PASSED';
      } else if (nexusFailed && baselineFailed) {
        result.status = 'FAILED';
        result.failureDetail = {
          stage: 'nexus-and-baseline-samples',
          message: `Nexus errors=${result.nexus.errors}, baseline errors=${result.baselinePlaywrightCore.errors}, sampleCount=${sampleCount}`,
        };
      } else if (nexusFailed) {
        result.status = 'PARTIAL_NEXUS_FAILED';
        result.failureDetail = {
          stage: 'nexus-samples',
          message: `Nexus failed with errors=${result.nexus.errors} (fill=${nexusFillErrors}, extract=${nexusExtractErrors}), fillSamples=${result.nexus.fill.total.samples}, extractSamples=${result.nexus.extract.total.samples}`,
        };
      } else {
        result.status = 'PARTIAL_BASELINE_FAILED';
        result.failureDetail = {
          stage: 'baseline-samples',
          message: `Baseline failed with errors=${result.baselinePlaywrightCore.errors} (fill=${baseFillErrors}, extract=${baseExtractErrors}), fillSamples=${result.baselinePlaywrightCore.fill.samples}, extractSamples=${result.baselinePlaywrightCore.extract.samples}`,
        };
      }
    } catch (err) {
      result.baselinePlaywrightCore.errors += 1;
      const nexusFailed =
        result.nexus.errors > 0 ||
        (result.nexus.fill?.total?.samples ?? 0) === 0 ||
        (result.nexus.extract?.total?.samples ?? 0) === 0;
      result.status = nexusFailed ? 'FAILED' : 'PARTIAL_BASELINE_FAILED';
      result.failureDetail = {
        stage: 'baseline-playwright-core',
        message: cdpUrl
          ? 'Baseline CDP connection or run failed'
          : err instanceof Error
            ? err.message
            : String(err),
      };
    } finally {
      if (baseBrowser) await baseBrowser.close().catch(() => {});
      if (baseDirs?.root) cleanupSession(baseDirs.root);
    }
  } finally {
    await server.close().catch(() => {});
    if (ownedRuntimeDir) {
      fs.rmSync(ownedRuntimeDir, { recursive: true, force: true });
    }
  }

  return result;
}

export async function runJsonlProtocolBenchmark(samples = 2000, stdioSamples = 1000, deps = {}) {
  const ownedRuntimeDir = deps.runtimeDir ? null : createPrivateBenchmarkDir();
  const runtimeDir = deps.runtimeDir || ownedRuntimeDir;
  const createMockDriver = deps.createMockDriver || ((opts) => new MockBrowserDriver(opts));
  const createMockExecutor = deps.createMockExecutor || ((driver) => new NexusExecutor(driver));
  const spawnCli = deps.spawnCli || ((cmd, args, opts) => spawn(cmd, args, opts));

  try {
    // 1. Pure JSONL parse + validateCommand + substituteParams (N=2000 => p99.9 supported)
    const rawTemplateLine = JSON.stringify({
      id: 'step-1',
      op: 'fill',
      target: 'e1',
      value: 'query={{q}}',
      timeoutMs: 3000,
    });
    const parseTimes = [];
    const parseBytes = [];
    let parseErrors = 0;

    for (let i = 0; i < samples; i++) {
      const t0 = nowNs();
      try {
        const parsed = JSON.parse(rawTemplateLine);
        const sub = substituteParams(parsed, { q: `val-${i}` });
        const validated = validateCommand(sub);
        parseTimes.push(elapsedMs(t0));
        parseBytes.push(Buffer.byteLength(JSON.stringify(validated), 'utf8'));
      } catch {
        parseErrors += 1;
      }
    }

    // 2. Warm in-process NexusExecutor + MockBrowserDriver (N=2000 => p99.9 supported)
    const mockDriver = createMockDriver({ runtimeDir });
    const mockExec = createMockExecutor(mockDriver);
    let executorColdStartMs = null;

    const execFillTotal = [];
    const execFillDispatch = [];
    const execFillConfirm = [];
    const execExtractTotal = [];
    const execFillBytes = [];
    const execExtractBytes = [];
    let execFillErrors = 0;
    let execExtractErrors = 0;

    try {
      const coldStart0 = nowNs();
      const initRes = await mockExec.execute({
        id: 'init',
        op: 'navigate',
        url: 'http://127.0.0.1:1234/',
      });
      if (!initRes?.ok || initRes.id !== 'init') {
        throw new Error(`In-process mock navigate setup failed: ${JSON.stringify(initRes)}`);
      }
      executorColdStartMs = elapsedMs(coldStart0);

      for (let i = 0; i < samples; i++) {
        const fillId = `f-${i}`;
        const f = await mockExec.execute({
          id: fillId,
          op: 'fill',
          target: TARGET_INPUT_SELECTOR,
          value: `v-${i}`,
        });
        if (f.ok && f.id === fillId && f.result?.confirmed === true) {
          execFillTotal.push(f.timing.totalMs);
          execFillDispatch.push(f.timing.dispatchMs);
          execFillConfirm.push(f.timing.confirmMs);
          execFillBytes.push(Buffer.byteLength(JSON.stringify(f), 'utf8'));
        } else {
          execFillErrors += 1;
        }

        const extractId = `e-${i}`;
        const e = await mockExec.execute({
          id: extractId,
          op: 'extract',
          target: TARGET_STATUS_SELECTOR,
          mode: 'text',
        });
        if (e.ok && e.id === extractId && e.result?.text === EXPECTED_IDLE_TEXT) {
          execExtractTotal.push(e.timing.totalMs);
          execExtractBytes.push(Buffer.byteLength(JSON.stringify(e), 'utf8'));
        } else {
          execExtractErrors += 1;
        }
      }
    } finally {
      await mockExec.close().catch(() => {});
    }

    // 3. Real spawned CLI stdio pipe JSONL roundtrip (`bin/nexus.js --jsonl --mock`)
    const cliColdStart0 = nowNs();
    const proc = spawnCli(
      process.execPath,
      [path.join(ROOT, 'bin', 'nexus.js'), '--jsonl', '--mock', '--runtime-dir', runtimeDir],
      { stdio: ['pipe', 'pipe', 'pipe'] }
    );
    const rl = readline.createInterface({ input: proc.stdout, crlfDelay: Infinity });
    const lineIter = rl[Symbol.asyncIterator]();

    const sendLine = async (obj) => {
      const t0 = nowNs();
      proc.stdin.write(`${JSON.stringify(obj)}\n`);
      const next = await lineIter.next();
      if (next.done) {
        throw new Error('CLI stdio closed unexpectedly');
      }
      const dt = elapsedMs(t0);
      const parsed = JSON.parse(next.value);
      return { parsed, dt, bytes: Buffer.byteLength(next.value, 'utf8') };
    };

    const stdioFillTimes = [];
    const stdioExtractTimes = [];
    const stdioFillBytes = [];
    const stdioExtractBytes = [];
    let stdioFillErrors = 0;
    let stdioExtractErrors = 0;
    let cliColdStartMs = null;

    const closePromise = new Promise((resolve) => proc.once('close', resolve));
    try {
      const bootRes = await sendLine({ id: 'boot', op: 'ping' });
      if (!bootRes.parsed?.ok || bootRes.parsed.id !== 'boot' || bootRes.parsed.result?.pong !== true) {
        throw new Error(`CLI mock ping setup failed: ${JSON.stringify(bootRes.parsed)}`);
      }
      cliColdStartMs = elapsedMs(cliColdStart0);

      const navRes = await sendLine({ id: 'nav', op: 'navigate', url: 'http://127.0.0.1:1234/' });
      if (!navRes.parsed?.ok || navRes.parsed.id !== 'nav') {
        throw new Error(`CLI mock navigate setup failed: ${JSON.stringify(navRes.parsed)}`);
      }

      for (let i = 0; i < stdioSamples; i++) {
        const fillId = `sf-${i}`;
        const f = await sendLine({
          id: fillId,
          op: 'fill',
          target: TARGET_INPUT_SELECTOR,
          value: `pipe-${i}`,
        });
        if (f.parsed.ok && f.parsed.id === fillId && f.parsed.result?.confirmed === true) {
          stdioFillTimes.push(f.dt);
          stdioFillBytes.push(f.bytes);
        } else {
          stdioFillErrors += 1;
        }

        const extractId = `se-${i}`;
        const e = await sendLine({
          id: extractId,
          op: 'extract',
          target: TARGET_STATUS_SELECTOR,
          mode: 'text',
        });
        if (e.parsed.ok && e.parsed.id === extractId && e.parsed.result?.text === EXPECTED_IDLE_TEXT) {
          stdioExtractTimes.push(e.dt);
          stdioExtractBytes.push(e.bytes);
        } else {
          stdioExtractErrors += 1;
        }
      }

      const exitRes = await sendLine({ id: 'exit', op: 'exit' });
      if (!exitRes.parsed?.ok || exitRes.parsed.id !== 'exit') {
        stdioFillErrors += 1;
        stdioExtractErrors += 1;
      }
      const exitCode = proc.exitCode !== null ? proc.exitCode : await closePromise;
      if (exitCode !== 0) {
        stdioFillErrors += 1;
        stdioExtractErrors += 1;
      }
    } finally {
      rl.close();
      if (proc.exitCode === null) {
        proc.kill();
        await closePromise;
      }
    }

    const totalErrors =
      parseErrors + execFillErrors + execExtractErrors + stdioFillErrors + stdioExtractErrors;
    const execFillResponseBytes = computeByteStats(execFillBytes, execFillErrors);
    const execExtractResponseBytes = computeByteStats(execExtractBytes, execExtractErrors);
    const stdioFillResponseBytes = computeByteStats(stdioFillBytes, stdioFillErrors);
    const stdioExtractResponseBytes = computeByteStats(stdioExtractBytes, stdioExtractErrors);

    const out = {
      status: 'PENDING',
      errors: totalErrors,
      nonBrowserProtocolOnly: true,
      note: 'Measures actual Node JSONL parsing, validation, parameter substitution, executor dispatch, and stdio IPC overhead only. NOT Chrome rendering metrics.',
      modelCalls: 0,
      jsonlParseValidateSub: {
        latency: computeLatencyStats(parseTimes, parseErrors),
        outputBytes: computeByteStats(parseBytes, parseErrors),
      },
      inProcessExecutorMockDriver: {
        coldStartMs: executorColdStartMs,
        fillTotal: computeLatencyStats(execFillTotal, execFillErrors),
        fillDispatch: computeLatencyStats(execFillDispatch, execFillErrors),
        fillConfirm: computeLatencyStats(execFillConfirm, execFillErrors),
        extractTotal: computeLatencyStats(execExtractTotal, execExtractErrors),
        fillResponseBytes: execFillResponseBytes,
        extractResponseBytes: execExtractResponseBytes,
        // Documented alias retained for backward compatibility; equals fillResponseBytes.
        responseBytes: execFillResponseBytes,
      },
      cliStdioJsonlPipeMockDriver: {
        coldStartMs: cliColdStartMs,
        fillRoundtrip: computeLatencyStats(stdioFillTimes, stdioFillErrors),
        extractRoundtrip: computeLatencyStats(stdioExtractTimes, stdioExtractErrors),
        fillResponseBytes: stdioFillResponseBytes,
        extractResponseBytes: stdioExtractResponseBytes,
        // Documented alias retained for backward compatibility; equals fillResponseBytes.
        responseBytes: stdioFillResponseBytes,
      },
    };
    out.status = isProtocolBenchmarkPassed(out) ? 'PASSED' : 'FAILED';
    return out;
  } finally {
    if (ownedRuntimeDir) {
      fs.rmSync(ownedRuntimeDir, { recursive: true, force: true });
    }
  }
}

export async function main(argv = process.argv.slice(2)) {
  const { protocolOnly } = parseBenchmarkArgs(argv);
  const runRuntimeDir = createPrivateBenchmarkDir();

  let chromePath = null;
  let chromeVersion = null;
  if (!protocolOnly) {
    try {
      chromePath = resolveChromeExecutable(process.env.NEXUS_CHROME_PATH || '/opt/google/chrome/chrome');
      chromeVersion = getChromeVersion(chromePath);
    } catch (err) {
      chromePath = null;
      chromeVersion = `unavailable (${err instanceof Error ? err.message : String(err)})`;
    }
  }

  let report;
  try {
    const realBrowserBenchmark = protocolOnly
      ? {
          status: 'SKIPPED',
          skipped: true,
          reason: '--protocol-only',
        }
      : await runRealBrowserBenchmark(50, { runtimeDir: runRuntimeDir });

    const jsonlProtocolBenchmark = await runJsonlProtocolBenchmark(2000, 1000, {
      runtimeDir: runRuntimeDir,
    });

    report = {
      environment: {
        timestamp: new Date().toISOString(),
        nodeVersion: process.version,
        platform: os.platform(),
        arch: os.arch(),
        osRelease: os.release(),
        cpuModel: os.cpus()?.[0]?.model || 'unknown',
        cpuCount: os.cpus()?.length || 0,
        chromeExecutable: chromePath,
        chromeVersion,
        cdpUrlConfigured: Boolean(process.env.NEXUS_CDP_URL),
        protocolOnly,
      },
      realBrowserBenchmark,
      jsonlProtocolBenchmark,
    };
  } finally {
    fs.rmSync(runRuntimeDir, { recursive: true, force: true });
  }

  process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);

  const protocolPassed = isProtocolBenchmarkPassed(report.jsonlProtocolBenchmark);
  const realPassed = protocolOnly || report.realBrowserBenchmark?.status === 'PASSED';
  if (!protocolPassed || !realPassed) {
    process.exitCode = 1;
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
    process.stderr.write(`${err.stack || err.message}\n`);
    process.exitCode = 1;
  });
}
