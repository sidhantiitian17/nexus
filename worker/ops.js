import fs from 'node:fs';
import path from 'node:path';
import { runRealBrowserBenchmark } from '../bench/benchmark.js';
import { runBrowserStages } from '../bench/stages.js';
import { compactResponse } from '../src/compact.js';
import { PlaywrightBrowserDriver } from '../src/driver-playwright.js';
import { NexusExecutor } from '../src/executor.js';
import { elapsedMs, nowNs } from '../src/metrics.js';
import { startFixtureServer } from '../test/fixtures/server.js';
import {
  isNumericOrBooleanTree,
  WorkerError,
  WorkerErrorCode,
} from './protocol.js';

const PUBLIC_REPLAY_URL = 'https://example.com/';

export const HOST_CHROME_PATH = '/opt/google/chrome/chrome';

/**
 * Resolves ONLY the approved host Chrome binary (/opt/google/chrome/chrome).
 * Rejects user paths, ambient fallbacks, symlinks, non-regular files, and non-executables.
 * Supports optional fsModule override for synthetic unit tests only.
 * @param {string} [disallowedPath]
 * @param {{ fsModule?: typeof fs }} [testDeps]
 * @returns {string}
 */
export function resolveHostChrome(disallowedPath, testDeps) {
  if (disallowedPath !== undefined) {
    throw new WorkerError(WorkerErrorCode.AMBIENT_OVERRIDE_REJECTED, 'Custom Chrome path is not permitted');
  }
  const fsMod = testDeps?.fsModule || fs;
  const candidate = HOST_CHROME_PATH;
  try {
    const lstat = fsMod.lstatSync(candidate);
    if (lstat.isSymbolicLink() || !lstat.isFile()) {
      throw new WorkerError(WorkerErrorCode.SANDBOX_FAILED, 'Host Chrome binary must be a regular file');
    }
    const real = fsMod.realpathSync(candidate);
    if (real !== candidate) {
      throw new WorkerError(WorkerErrorCode.SANDBOX_FAILED, 'Host Chrome binary realpath mismatch');
    }
    fsMod.accessSync(real, fs.constants.X_OK);
    return real;
  } catch (err) {
    if (err instanceof WorkerError) throw err;
    throw new WorkerError(WorkerErrorCode.SANDBOX_FAILED, 'Approved host Chrome binary unavailable');
  }
}

/**
 * Installs context-level network, download, redirect, and service-worker restrictions.
 * @param {PlaywrightBrowserDriver} driver
 * @param {{ mode: 'loopback-origin', origin: string } | { mode: 'public-example-only' }} policy
 */
async function installNetworkPolicy(driver, policy) {
  const state = {
    blockedSubrequests: 0,
    redirectBlocked: false,
    downloadAttempted: false,
    serviceWorkerAttempted: false,
    publicFetchCount: 0,
  };

  if (!driver.context || !driver.page) {
    throw new WorkerError(WorkerErrorCode.EXECUTION_FAILED, 'Browser context unavailable for policy enforcement');
  }

  driver.page.on('download', async (download) => {
    state.downloadAttempted = true;
    await download.cancel().catch(() => {});
  });

  driver.context.on('serviceworker', () => {
    state.serviceWorkerAttempted = true;
  });

  if (policy.mode === 'public-example-only') {
    if (typeof driver.context.routeWebSocket !== 'function') {
      throw new WorkerError(WorkerErrorCode.EXECUTION_FAILED, 'WebSocket routing unavailable for public policy enforcement');
    }
    await driver.context.routeWebSocket('**/*', async (ws) => {
      state.blockedSubrequests += 1;
      await ws.close({ code: 1008, reason: 'Blocked by policy' }).catch(() => {});
    });
  }

  await driver.context.route('**/*', async (route) => {
    const req = route.request();
    const url = req.url();

    if (req.redirectedFrom() !== null) {
      state.redirectBlocked = true;
      await route.abort('blockedbyclient');
      return;
    }

    if (typeof req.serviceWorker === 'function' && req.serviceWorker()) {
      state.serviceWorkerAttempted = true;
      await route.abort('blockedbyclient');
      return;
    }

    if (policy.mode === 'loopback-origin') {
      if (url === 'about:blank' || url === policy.origin || url.startsWith(`${policy.origin}/`)) {
        await route.continue();
        return;
      }
      state.blockedSubrequests += 1;
      await route.abort('blockedbyclient');
      return;
    }

    if (policy.mode === 'public-example-only') {
      const isMainFrame = typeof driver.page.mainFrame === 'function'
        ? req.frame() === driver.page.mainFrame()
        : true;
      const isAllowedSinglePublic =
        url === PUBLIC_REPLAY_URL &&
        url.startsWith('https://') &&
        req.method() === 'GET' &&
        req.resourceType() === 'document' &&
        req.isNavigationRequest() &&
        isMainFrame &&
        state.publicFetchCount === 0;

      if (!isAllowedSinglePublic) {
        state.blockedSubrequests += 1;
        await route.abort('blockedbyclient');
        return;
      }

      state.publicFetchCount += 1;
      let fetched = null;
      try {
        fetched = await route.fetch({
          maxRedirects: 0,
          timeout: Math.min(policy.timeoutMs ?? 10000, 10000),
        });
        const status = typeof fetched?.status === 'function' ? fetched.status() : 0;
        const fetchedUrl = typeof fetched?.url === 'function' ? fetched.url() : PUBLIC_REPLAY_URL;
        const headers = typeof fetched?.headers === 'function' ? fetched.headers() : {};
        const contentType = String(headers['content-type'] || headers['Content-Type'] || '').toLowerCase();

        if ((status >= 300 && status < 400) || fetchedUrl !== PUBLIC_REPLAY_URL) {
          state.redirectBlocked = true;
          await route.abort('blockedbyclient');
          return;
        }

        if (status !== 200 || !/^text\/html(?:\s*;|$)/i.test(contentType)) {
          state.blockedSubrequests += 1;
          await route.abort('blockedbyclient');
          return;
        }

        const body = await fetched.body();
        await route.fulfill({
          status: 200,
          contentType: 'text/html; charset=utf-8',
          headers: {
            'Content-Security-Policy': "default-src 'none'; sandbox",
          },
          body,
        });
        return;
      } catch {
        state.blockedSubrequests += 1;
        await route.abort('failed').catch(() => {});
        return;
      } finally {
        if (fetched && typeof fetched.dispose === 'function') {
          await fetched.dispose().catch(() => {});
        }
      }
    }

    state.blockedSubrequests += 1;
    await route.abort('blockedbyclient');
  });

  return state;
}

function createSandboxedDriver(chromePath, runtimeDir, createDriver) {
  const factory = createDriver || ((opts) => new PlaywrightBrowserDriver(opts));
  return factory({
    executablePath: chromePath,
    cdpUrl: undefined,
    runtimeDir,
    headless: true,
  });
}

/**
 * Runs the local dynamic fixture using NexusExecutor replay + compactResponse.
 * Outputs only numeric sizes/counts and booleans.
 */
export async function runFixtureReplay(options = {}) {
  const start = nowNs();
  const timeoutMs = options.timeoutMs ?? 15000;
  const startServer = options.startFixtureServer || startFixtureServer;
  const createExecutor = options.createExecutor || ((d) => new NexusExecutor(d));
  const chromePath = options.createDriver && options.chromePath ? options.chromePath : resolveHostChrome();

  const server = await startServer();
  const origin = new URL(server.url).origin;
  const driver = createSandboxedDriver(chromePath, options.runtimeDir, options.createDriver);
  const exec = createExecutor(driver);

  try {
    await driver.ensureReady(timeoutMs);
    const policyState = await installNetworkPolicy(driver, { mode: 'loopback-origin', origin });

    const rawRes = await exec.execute({
      id: 'fixture-replay',
      op: 'replay',
      stopOnFailure: true,
      params: { url: `${server.url}?delay=15`, q: 'nexus-worker' },
      steps: [
        { op: 'navigate', url: '{{url}}', timeoutMs: Math.min(timeoutMs, 10000) },
        { op: 'discover' },
        { op: 'fill', target: '#query-input', value: '{{q}}' },
        { op: 'click', target: '#submit-btn' },
        { op: 'wait', event: 'text', target: '#result-status', text: 'ready', timeoutMs: 3000 },
        { op: 'extract', target: '#result-value', mode: 'text', maxBytes: 128 },
        { op: 'assert', target: '#result-value', equals: 'RESULT:{{q}}' },
      ],
    });

    const compacted = compactResponse(rawRes);
    const rawSteps = Array.isArray(rawRes.result?.steps) ? rawRes.result.steps : [];
    const allStepsOk = rawSteps.length === 7 && rawSteps.every((s) => s && s.ok === true);
    const navStep = rawSteps[0];
    const extractStep = rawSteps[5];
    const assertStep = rawSteps[6];
    const assertPassed = Boolean(assertStep?.ok && assertStep?.result?.passed === true);
    const rawNavUrl = navStep?.result?.url;
    const rawNavStatus = navStep?.result?.status;
    const rawExtractText = extractStep?.result?.text;
    const rawExtractUntrusted = extractStep?.result?.untrusted === true;
    const compactExtract = compacted.result?.extractions?.[0]?.result;
    const extractionMatches =
      rawNavStatus === 200 &&
      typeof rawNavUrl === 'string' &&
      rawNavUrl.startsWith(server.url) &&
      rawExtractText === 'RESULT:nexus-worker' &&
      rawExtractUntrusted &&
      compactExtract?.text === rawExtractText &&
      compactExtract?.text === 'RESULT:nexus-worker' &&
      compactExtract?.untrusted === true;
    const compactValid =
      Boolean(compacted.ok) &&
      compacted.modelCalls === 0 &&
      compacted.result?.stepsTotal === 7 &&
      compacted.result?.stepsCompleted === 7 &&
      !compacted.result?.failures &&
      Array.isArray(compacted.result?.extractions) &&
      compacted.result.extractions.length === 1;

    if (
      !compactValid ||
      !allStepsOk ||
      !assertPassed ||
      !extractionMatches ||
      policyState.redirectBlocked ||
      policyState.downloadAttempted ||
      policyState.serviceWorkerAttempted
    ) {
      throw new WorkerError(WorkerErrorCode.EXECUTION_FAILED, 'Fixture replay verification failed');
    }

    return {
      verified: true,
      replayOk: Boolean(compacted.ok),
      allStepsOk,
      assertPassed,
      stepsTotal: Number(compacted.result.stepsTotal),
      stepsCompleted: Number(compacted.result.stepsCompleted),
      modelCalls: Number(compacted.modelCalls),
      blockedSubrequests: policyState.blockedSubrequests,
      redirectBlocked: policyState.redirectBlocked,
      downloadAttempted: policyState.downloadAttempted,
      serviceWorkerAttempted: policyState.serviceWorkerAttempted,
      rawBytes: Buffer.byteLength(JSON.stringify(rawRes), 'utf8'),
      compactBytes: Buffer.byteLength(JSON.stringify(compacted), 'utf8'),
      durationMs: elapsedMs(start),
    };
  } finally {
    await exec.close().catch(() => {});
    await server.close().catch(() => {});
  }
}

/**
 * Runs the existing corrected runRealBrowserBenchmark and returns numeric-only observations.
 */
export async function runBenchmarkOp(options = {}) {
  const start = nowNs();
  const runBench = options.runRealBrowserBenchmark || runRealBrowserBenchmark;
  const chromePath = options.runRealBrowserBenchmark && options.chromePath ? options.chromePath : resolveHostChrome();
  const sampleCount = options.sampleCount ?? 50;

  const res = await runBench(sampleCount, {
    runtimeDir: options.runtimeDir,
    cdpUrl: undefined,
    chromePath,
  });

  if (!res || res.status !== 'PASSED') {
    throw new WorkerError(WorkerErrorCode.EXECUTION_FAILED, 'Real browser benchmark did not pass');
  }

  const smallExtractionP50Within1to10ms = Boolean(
    res.nexus?.targetAssessment?.smallExtractionP50Within1to10ms
  );
  const simpleFormFillP50Within5to50ms = Boolean(
    res.nexus?.targetAssessment?.simpleFormFillP50Within5to50ms
  );

  const observations = {
    passed: true,
    nexus: {
      coldStartMs: res.nexus?.coldStartMs ?? null,
      errors: res.nexus?.errors ?? null,
      modelCalls: res.nexus?.modelCalls ?? null,
      extract: res.nexus?.extract ?? null,
      fill: res.nexus?.fill ?? null,
      extractResponseBytes: res.nexus?.extractResponseBytes ?? null,
      fillResponseBytes: res.nexus?.fillResponseBytes ?? null,
      smallExtractionP50Within1to10ms,
      simpleFormFillP50Within5to50ms,
      targetBudgetsPassed: smallExtractionP50Within1to10ms && simpleFormFillP50Within5to50ms,
    },
    baselinePlaywrightCore: {
      coldStartMs: res.baselinePlaywrightCore?.coldStartMs ?? null,
      errors: res.baselinePlaywrightCore?.errors ?? null,
      extract: res.baselinePlaywrightCore?.extract ?? null,
      fill: res.baselinePlaywrightCore?.fill ?? null,
    },
    durationMs: elapsedMs(start),
  };

  if (!isNumericOrBooleanTree(observations)) {
    throw new WorkerError(WorkerErrorCode.INTERNAL_ERROR, 'Benchmark observations contained non-numeric data');
  }

  return observations;
}

function pickStageStats(stats, unitSuffix = 'Ms') {
  return {
    samples: stats?.samples ?? null,
    errors: stats?.errors ?? null,
    [`min${unitSuffix}`]: stats?.[`min${unitSuffix}`] ?? null,
    [`mean${unitSuffix}`]: stats?.[`mean${unitSuffix}`] ?? null,
    [`p50${unitSuffix}`]: stats?.[`p50${unitSuffix}`] ?? null,
    p50Supported: Boolean(stats?.p50Supported),
    [`p95${unitSuffix}`]: stats?.[`p95${unitSuffix}`] ?? null,
    p95Supported: Boolean(stats?.p95Supported),
    [`p99${unitSuffix}`]: stats?.[`p99${unitSuffix}`] ?? null,
    p99Supported: Boolean(stats?.p99Supported),
    [`p99_9${unitSuffix}`]: stats?.[`p99_9${unitSuffix}`] ?? null,
    p99_9Supported: Boolean(stats?.p99_9Supported),
    [`max${unitSuffix}`]: stats?.[`max${unitSuffix}`] ?? null,
  };
}

/**
 * Runs existing bench/stages.js runBrowserStages() with runtimeDir and default options.
 * Fails closed unless PASSED and returns fixed-key numeric/boolean/null observations only.
 */
export async function runBrowserStagesOp(options = {}) {
  const start = nowNs();
  const runStages = options.runBrowserStages || runBrowserStages;

  const stagesOpts = { runtimeDir: options.runtimeDir };
  if (!options.runBrowserStages) {
    stagesOpts.chromePath = resolveHostChrome();
  } else if (options.chromePath) {
    stagesOpts.chromePath = options.chromePath;
  }
  const res = await runStages(stagesOpts);

  if (!res || res.status !== 'PASSED') {
    throw new WorkerError(WorkerErrorCode.EXECUTION_FAILED, 'Browser stages benchmark did not pass');
  }

  const observations = {
    passed: true,
    chromiumSandbox: Boolean(res.chromiumSandbox),
    cdpAttached: Boolean(res.cdpAttached),
    errors: res.errors ?? null,
    coldStartup: {
      requestedLaunches: res.coldStartup?.requestedLaunches ?? null,
      errors: res.coldStartup?.errors ?? null,
      nexus: pickStageStats(res.coldStartup?.nexus, 'Ms'),
      baselinePlaywrightCore: pickStageStats(res.coldStartup?.baselinePlaywrightCore, 'Ms'),
    },
    browserExecution: {
      errors: res.browserExecution?.errors ?? null,
      nexus: {
        errors: res.browserExecution?.nexus?.errors ?? null,
        fill: pickStageStats(res.browserExecution?.nexus?.fill, 'Ms'),
        extract: pickStageStats(res.browserExecution?.nexus?.extract, 'Ms'),
        fillResponseBytes: pickStageStats(res.browserExecution?.nexus?.fillResponseBytes, 'Bytes'),
        extractResponseBytes: pickStageStats(res.browserExecution?.nexus?.extractResponseBytes, 'Bytes'),
      },
      baselinePlaywrightCore: {
        errors: res.browserExecution?.baselinePlaywrightCore?.errors ?? null,
        fill: pickStageStats(res.browserExecution?.baselinePlaywrightCore?.fill, 'Ms'),
        extract: pickStageStats(res.browserExecution?.baselinePlaywrightCore?.extract, 'Ms'),
      },
    },
    semanticExtraction: {
      errors: res.semanticExtraction?.errors ?? null,
      discover: pickStageStats(res.semanticExtraction?.discover, 'Ms'),
      responseBytes: pickStageStats(res.semanticExtraction?.responseBytes, 'Bytes'),
    },
    endToEnd: {
      requestedRuns: res.endToEnd?.requestedRuns ?? null,
      errors: res.endToEnd?.errors ?? null,
      wallLatency: pickStageStats(res.endToEnd?.wallLatency, 'Ms'),
    },
    durationMs: elapsedMs(start),
  };

  if (!isNumericOrBooleanTree(observations)) {
    throw new WorkerError(WorkerErrorCode.INTERNAL_ERROR, 'Browser stages observations contained non-numeric data');
  }

  return observations;
}

/**
 * Separately granted read-only replay against fixed https://example.com/.
 * Blocks redirects, subrequests, downloads, and service workers. Returns numeric/boolean counts only.
 */
export async function runPublicReplay(options = {}) {
  const start = nowNs();
  const timeoutMs = options.timeoutMs ?? 15000;
  const createExecutor = options.createExecutor || ((d) => new NexusExecutor(d));
  const chromePath = options.createDriver && options.chromePath ? options.chromePath : resolveHostChrome();

  const driver = createSandboxedDriver(chromePath, options.runtimeDir, options.createDriver);
  const exec = createExecutor(driver);

  try {
    await driver.ensureReady(timeoutMs);
    if (typeof driver.browser?.newContext !== 'function') {
      throw new WorkerError(WorkerErrorCode.EXECUTION_FAILED, 'Dedicated public context creation unavailable');
    }
    const oldContext = driver.context;
    const publicContext = await driver.browser.newContext({
      viewport: { width: 1280, height: 800 },
      javaScriptEnabled: false,
      serviceWorkers: 'block',
      acceptDownloads: false,
    });
    const publicPage = await publicContext.newPage();
    driver.context = publicContext;
    driver.page = publicPage;
    if (oldContext && typeof oldContext.close === 'function') {
      await oldContext.close().catch(() => {});
    }

    const policyState = await installNetworkPolicy(driver, { mode: 'public-example-only', timeoutMs });

    const rawRes = await exec.execute({
      id: 'public-replay',
      op: 'replay',
      stopOnFailure: true,
      steps: [
        { op: 'navigate', url: PUBLIC_REPLAY_URL, timeoutMs: Math.min(timeoutMs, 10000) },
        { op: 'discover' },
        { op: 'extract', target: 'h1', mode: 'text', maxBytes: 128 },
        { op: 'assert', target: 'h1', visible: true },
      ],
    });

    const compacted = compactResponse(rawRes);
    const rawSteps = Array.isArray(rawRes.result?.steps) ? rawRes.result.steps : [];
    const allStepsOk = rawSteps.length === 4 && rawSteps.every((s) => s && s.ok === true);
    const navStep = rawSteps[0];
    const extractStep = rawSteps[2];
    const assertStep = rawSteps[3];
    const assertPassed = Boolean(assertStep?.ok && assertStep?.result?.passed === true);
    const rawNavUrl = navStep?.result?.url;
    const rawNavStatus = navStep?.result?.status;
    const rawExtractText = extractStep?.result?.text;
    const rawExtractUntrusted = extractStep?.result?.untrusted === true;
    const compactExtract = compacted.result?.extractions?.[0]?.result;
    const extractionMatches =
      rawNavUrl === PUBLIC_REPLAY_URL &&
      rawNavStatus === 200 &&
      rawExtractText === 'Example Domain' &&
      rawExtractUntrusted &&
      compactExtract?.text === rawExtractText &&
      compactExtract?.text === 'Example Domain' &&
      compactExtract?.untrusted === true;
    const compactValid =
      Boolean(compacted.ok) &&
      compacted.modelCalls === 0 &&
      compacted.result?.stepsTotal === 4 &&
      compacted.result?.stepsCompleted === 4 &&
      !compacted.result?.failures &&
      Array.isArray(compacted.result?.extractions) &&
      compacted.result.extractions.length === 1;

    if (
      !compactValid ||
      !allStepsOk ||
      !assertPassed ||
      !extractionMatches ||
      policyState.publicFetchCount !== 1 ||
      policyState.redirectBlocked ||
      policyState.downloadAttempted ||
      policyState.serviceWorkerAttempted
    ) {
      throw new WorkerError(WorkerErrorCode.EXECUTION_FAILED, 'Public replay verification failed');
    }

    return {
      verified: true,
      replayOk: Boolean(compacted.ok),
      allStepsOk,
      assertPassed,
      stepsTotal: Number(compacted.result.stepsTotal),
      stepsCompleted: Number(compacted.result.stepsCompleted),
      modelCalls: Number(compacted.modelCalls),
      blockedSubrequests: policyState.blockedSubrequests,
      redirectBlocked: policyState.redirectBlocked,
      downloadAttempted: policyState.downloadAttempted,
      serviceWorkerAttempted: policyState.serviceWorkerAttempted,
      rawBytes: Buffer.byteLength(JSON.stringify(rawRes), 'utf8'),
      compactBytes: Buffer.byteLength(JSON.stringify(compacted), 'utf8'),
      durationMs: elapsedMs(start),
    };
  } finally {
    await exec.close().catch(() => {});
  }
}

/**
 * Inspects Linux /proc for Chrome renderer processes belonging to browserPid.
 * @param {number} browserPid
 * @param {string} [procRoot]
 */
export function inspectLinuxRendererSandbox(browserPid, procRoot = '/proc') {
  if (!Number.isInteger(browserPid) || browserPid <= 0) {
    return { rendererCount: 0, sandboxedRenderers: 0, minSeccompMode: 0, minNoNewPrivs: 0, minSeccompFilters: 0 };
  }

  let entries;
  try {
    entries = fs.readdirSync(procRoot);
  } catch {
    return { rendererCount: 0, sandboxedRenderers: 0, minSeccompMode: 0, minNoNewPrivs: 0, minSeccompFilters: 0 };
  }

  // Build parent -> children map from /proc/<pid>/stat
  const childrenMap = new Map();
  for (const name of entries) {
    if (!/^\d+$/.test(name)) continue;
    const pid = Number(name);
    try {
      const stat = fs.readFileSync(path.join(procRoot, name, 'stat'), 'utf8');
      const rparen = stat.lastIndexOf(')');
      if (rparen === -1) continue;
      const rest = stat.slice(rparen + 2).split(' ');
      const ppid = Number(rest[1]);
      if (Number.isInteger(ppid)) {
        if (!childrenMap.has(ppid)) childrenMap.set(ppid, []);
        childrenMap.get(ppid).push(pid);
      }
    } catch {
      // Process may have exited
    }
  }

  // BFS descendants of browserPid
  const queue = [browserPid];
  const visited = new Set([browserPid]);
  const descendants = [];
  while (queue.length > 0) {
    const curr = queue.shift();
    const kids = childrenMap.get(curr) || [];
    for (const k of kids) {
      if (!visited.has(k)) {
        visited.add(k);
        descendants.push(k);
        queue.push(k);
      }
    }
  }

  let rendererCount = 0;
  let sandboxedRenderers = 0;
  let minSeccompMode = Infinity;
  let minNoNewPrivs = Infinity;
  let minSeccompFilters = Infinity;

  for (const pid of descendants) {
    try {
      const cmdline = fs.readFileSync(path.join(procRoot, String(pid), 'cmdline'), 'utf8');
      if (!cmdline.includes('--type=renderer')) continue;
      rendererCount += 1;

      const status = fs.readFileSync(path.join(procRoot, String(pid), 'status'), 'utf8');
      const nnpMatch = /^NoNewPrivs:\s*(\d+)/m.exec(status);
      const seccompMatch = /^Seccomp:\s*(\d+)/m.exec(status);
      const filtersMatch = /^Seccomp_filters:\s*(\d+)/m.exec(status);

      const nnp = nnpMatch ? Number(nnpMatch[1]) : 0;
      const seccomp = seccompMatch ? Number(seccompMatch[1]) : 0;
      const filters = filtersMatch ? Number(filtersMatch[1]) : 0;

      if (nnp < minNoNewPrivs) minNoNewPrivs = nnp;
      if (seccomp < minSeccompMode) minSeccompMode = seccomp;
      if (filters < minSeccompFilters) minSeccompFilters = filters;

      if (nnp === 1 && seccomp === 2 && filters >= 1) {
        sandboxedRenderers += 1;
      }
    } catch {
      // Process may have exited
    }
  }

  return {
    rendererCount,
    sandboxedRenderers,
    minSeccompMode: rendererCount > 0 ? minSeccompMode : 0,
    minNoNewPrivs: rendererCount > 0 ? minNoNewPrivs : 0,
    minSeccompFilters: rendererCount > 0 ? minSeccompFilters : 0,
  };
}

/**
 * Verifies actual sandboxed Chrome via private pipe chrome://sandbox and Linux renderer Seccomp/NoNewPrivs.
 * Fails closed if Chrome cannot launch or sandbox checks do not pass.
 */
export async function runSandboxProbe(options = {}) {
  const start = nowNs();
  const timeoutMs = options.timeoutMs ?? 15000;
  const chromePath = options.createDriver && options.chromePath ? options.chromePath : resolveHostChrome();
  const driver = createSandboxedDriver(chromePath, options.runtimeDir, options.createDriver);
  const inspectProc = options.inspectLinuxRendererSandbox || inspectLinuxRendererSandbox;

  try {
    try {
      await driver.ensureReady(timeoutMs);
    } catch {
      throw new WorkerError(WorkerErrorCode.SANDBOX_FAILED, 'Sandboxed Chrome failed to launch');
    }

    const info = driver.getInfo();
    if (info.chromiumSandbox !== true || info.mode !== 'launch-sandboxed-pipe') {
      throw new WorkerError(WorkerErrorCode.SANDBOX_FAILED, 'Driver did not launch in sandboxed pipe mode');
    }

    let chromeSandboxAdequate = false;
    try {
      await driver.page.goto('chrome://sandbox', { waitUntil: 'domcontentloaded', timeout: 5000 });
      const text = await driver.page.textContent('body');
      const normalized = typeof text === 'string' ? text.replace(/\s+/g, ' ').trim().toLowerCase() : '';
      chromeSandboxAdequate =
        !normalized.includes('not adequately sandboxed') &&
        normalized.includes('you are adequately sandboxed');
    } catch {
      chromeSandboxAdequate = false;
    }

    let browserPid = 0;
    let cdpSession = null;
    try {
      if (typeof driver.browser?.newBrowserCDPSession === 'function') {
        cdpSession = await driver.browser.newBrowserCDPSession();
        const infoRes = await cdpSession.send('SystemInfo.getProcessInfo');
        const procInfo = Array.isArray(infoRes?.processInfo)
          ? infoRes.processInfo.find((p) => p && p.type === 'browser' && Number.isInteger(p.id) && p.id > 0)
          : null;
        browserPid = procInfo ? procInfo.id : 0;
      }
    } catch {
      browserPid = 0;
    } finally {
      if (cdpSession && typeof cdpSession.detach === 'function') {
        await cdpSession.detach().catch(() => {});
      }
    }
    const rendererStats = inspectProc(browserPid);

    const procSandboxAdequate =
      rendererStats.rendererCount > 0 &&
      rendererStats.sandboxedRenderers === rendererStats.rendererCount &&
      rendererStats.minSeccompMode === 2 &&
      rendererStats.minNoNewPrivs === 1 &&
      rendererStats.minSeccompFilters >= 1;

    if (!chromeSandboxAdequate && !procSandboxAdequate) {
      throw new WorkerError(WorkerErrorCode.SANDBOX_FAILED, 'Chrome sandbox verification failed');
    }

    if (!chromeSandboxAdequate || !procSandboxAdequate) {
      throw new WorkerError(WorkerErrorCode.SANDBOX_FAILED, 'Incomplete Chrome sandbox verification');
    }

    return {
      sandboxAdequate: true,
      chromeSandboxAdequate,
      procSandboxAdequate,
      rendererCount: rendererStats.rendererCount,
      sandboxedRenderers: rendererStats.sandboxedRenderers,
      minSeccompMode: rendererStats.minSeccompMode,
      minNoNewPrivs: rendererStats.minNoNewPrivs,
      minSeccompFilters: rendererStats.minSeccompFilters,
      durationMs: elapsedMs(start),
    };
  } finally {
    await driver.close().catch(() => {});
  }
}
