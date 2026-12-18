import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import {
  HOST_CHROME_PATH,
  inspectLinuxRendererSandbox,
  resolveHostChrome,
  runBenchmarkOp,
  runBrowserStagesOp,
  runFixtureReplay,
  runPublicReplay,
  runSandboxProbe,
} from '../worker/ops.js';
import {
  assertSafeEnvironment,
  isNumericOrBooleanTree,
  MAX_REQUEST_BYTES,
  validateGrant,
  validateWorkerRequest,
  WorkerErrorCode,
} from '../worker/protocol.js';
import { runSupervisedWorker } from '../worker/supervisor.js';

const ROOT = process.cwd();

function createTempBase() {
  return fs.mkdtempSync(path.join(os.tmpdir(), 'nexus-worker-test-'));
}

test('protocol: accepts bounded {id, op} and rejects unknown fields, prototype keys, oversize, and multi-line', () => {
  const valid = validateWorkerRequest(JSON.stringify({ id: 'req-1_a.b', op: 'fixtureReplay' }));
  assert.deepEqual(valid, { id: 'req-1_a.b', op: 'fixtureReplay' });

  const badCases = [
    ['', WorkerErrorCode.MALFORMED_INPUT],
    ['{bad json', WorkerErrorCode.MALFORMED_INPUT],
    ['[]', WorkerErrorCode.MALFORMED_INPUT],
    ['{"id":"a","op":"fixtureReplay"}\n{"id":"b","op":"fixtureReplay"}', WorkerErrorCode.MALFORMED_INPUT],
    [JSON.stringify({ id: 'a', op: 'fixtureReplay', url: 'http://127.0.0.1' }), WorkerErrorCode.UNKNOWN_FIELD],
    [JSON.stringify({ id: 'a', op: 'fixtureReplay', params: {} }), WorkerErrorCode.UNKNOWN_FIELD],
    [JSON.stringify({ id: 'a', op: 'fixtureReplay', script: 'ls' }), WorkerErrorCode.UNKNOWN_FIELD],
    [JSON.stringify({ id: 'a', op: 'fixtureReplay', secret: 'tok' }), WorkerErrorCode.UNKNOWN_FIELD],
    ['{"id":"a","op":"fixtureReplay","__proto__":{}}', WorkerErrorCode.UNKNOWN_FIELD],
    [JSON.stringify({ id: 'bad/id', op: 'fixtureReplay' }), WorkerErrorCode.MALFORMED_INPUT],
    [JSON.stringify({ id: 'a', op: 'navigate' }), WorkerErrorCode.INVALID_OP],
    [JSON.stringify({ id: 'x'.repeat(MAX_REQUEST_BYTES + 10), op: 'fixtureReplay' }), WorkerErrorCode.RESOURCE_LIMIT],
  ];

  for (const [input, expectedCode] of badCases) {
    assert.throws(
      () => validateWorkerRequest(input),
      (err) => err && err.code === expectedCode,
      `Expected ${expectedCode} for input ${String(input).slice(0, 60)}`
    );
  }
});

test('environment & grants: rejects ambient browser/CDP overrides, credentials, and invalid grants', () => {
  assert.doesNotThrow(() => assertSafeEnvironment({ PATH: '/usr/bin', LANG: 'C.UTF-8' }));

  const forbiddenEnvKeys = [
    ['NEXUS_CDP_URL', 'http://127.0.0.1:9222', WorkerErrorCode.AMBIENT_OVERRIDE_REJECTED],
    ['NEXUS_CHROME_PATH', '/tmp/fake-chrome', WorkerErrorCode.AMBIENT_OVERRIDE_REJECTED],
    ['PLAYWRIGHT_BROWSERS_PATH', '/tmp/pw', WorkerErrorCode.AMBIENT_OVERRIDE_REJECTED],
    ['LD_PRELOAD', '/tmp/evil.so', WorkerErrorCode.AMBIENT_OVERRIDE_REJECTED],
    ['NODE_OPTIONS', '--inspect', WorkerErrorCode.AMBIENT_OVERRIDE_REJECTED],
    ['CHROME_PATH', '/tmp/other-chrome', WorkerErrorCode.AMBIENT_OVERRIDE_REJECTED],
    ['NEXUS_SECRET', 'sec-123', WorkerErrorCode.CREDENTIAL_FORBIDDEN],
    ['NEXUS_CREDENTIAL_HANDLE', 'handle-1', WorkerErrorCode.CREDENTIAL_FORBIDDEN],
    ['NEXUS_TOKEN', 'tok-1', WorkerErrorCode.CREDENTIAL_FORBIDDEN],
    ['NEXUS_AUTH_HEADER', 'Bearer x', WorkerErrorCode.CREDENTIAL_FORBIDDEN],
  ];

  for (const [key, val, code] of forbiddenEnvKeys) {
    assert.throws(
      () => assertSafeEnvironment({ [key]: val }),
      (err) => err && err.code === code,
      `Expected ${code} for env ${key}`
    );
  }

  assert.throws(() => validateGrant('all'), (err) => err.code === WorkerErrorCode.GRANT_DENIED);
  assert.throws(() => validateGrant(undefined), (err) => err.code === WorkerErrorCode.GRANT_DENIED);
});

test('supervisor: enforces separate grant, sanitized env, private 0700 ephemeral dirs, private pipes, and cleanup', async () => {
  const baseTmp = createTempBase();
  const synthWorker = path.join(baseTmp, 'synth-worker.mjs');

  fs.writeFileSync(
    synthWorker,
    `
import fs from 'node:fs';
const req = JSON.parse(fs.readFileSync(3, 'utf8').trim());
const cwdMode = fs.statSync(process.cwd()).mode & 0o777;
const leaked = Boolean(process.env.CANARY_SECRET || process.env.NEXUS_CDP_URL);
const res = {
  ok: true,
  id: req.id,
  op: req.op,
  result: {
    leaked,
    cwdPrivate: cwdMode === 0o700,
    hasHome: Boolean(process.env.HOME && process.env.HOME.includes('home')),
    hasTmp: Boolean(process.env.TMPDIR && process.env.TMPDIR.includes('tmp')),
    envCount: Object.keys(process.env).length
  }
};
fs.writeSync(4, JSON.stringify(res) + '\\n');
`
  );

  try {
    // 1. Grant mismatch denied before running
    const denied = await runSupervisedWorker({
      requestRaw: JSON.stringify({ id: 'g1', op: 'publicReplay' }),
      grant: 'fixtureReplay',
      workerPath: synthWorker,
      baseTmpDir: baseTmp,
    });
    assert.equal(denied.ok, false);
    assert.equal(denied.error.code, WorkerErrorCode.GRANT_DENIED);

    // 2. Ambient override in env rejected
    const ambientDenied = await runSupervisedWorker({
      requestRaw: JSON.stringify({ id: 'g2', op: 'fixtureReplay' }),
      grant: 'fixtureReplay',
      workerPath: synthWorker,
      baseTmpDir: baseTmp,
      env: { PATH: '/usr/bin', NEXUS_CDP_URL: 'http://127.0.0.1:9222' },
    });
    assert.equal(ambientDenied.ok, false);
    assert.equal(ambientDenied.error.code, WorkerErrorCode.AMBIENT_OVERRIDE_REJECTED);

    // 3. Valid run gets sanitized env, 0700 ephemeral dirs, private pipes, and cleans up
    const okRes = await runSupervisedWorker({
      requestRaw: JSON.stringify({ id: 'ok1', op: 'fixtureReplay' }),
      grant: 'fixtureReplay',
      workerPath: synthWorker,
      baseTmpDir: baseTmp,
      env: { PATH: '/usr/bin', CANARY_SECRET: 'do-not-leak' },
    });
    assert.equal(okRes.ok, true);
    assert.equal(okRes.result.leaked, false);
    assert.equal(okRes.result.cwdPrivate, true);
    assert.equal(okRes.result.hasHome, true);
    assert.equal(okRes.result.hasTmp, true);
    assert.equal(okRes.result.envCount, 9);

    const remaining = fs.readdirSync(baseTmp).filter((n) => n.startsWith('nexus-sup-'));
    assert.deepEqual(remaining, []);
  } finally {
    fs.rmSync(baseTmp, { recursive: true, force: true });
  }
});

test('supervisor: enforces timeout, kills entire process group, and cleans ephemeral dirs', async () => {
  const baseTmp = createTempBase();
  const hangWorker = path.join(baseTmp, 'hang-worker.mjs');
  const pidFile = path.join(baseTmp, 'pids.json');

  fs.writeFileSync(
    hangWorker,
    `
import fs from 'node:fs';
import { spawn } from 'node:child_process';
const child = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], { stdio: 'ignore' });
fs.writeFileSync(${JSON.stringify(pidFile)}, JSON.stringify({ workerPid: process.pid, childPid: child.pid }));
setInterval(() => {}, 1000);
`
  );

  try {
    const res = await runSupervisedWorker({
      requestRaw: JSON.stringify({ id: 'to-1', op: 'fixtureReplay' }),
      grant: 'fixtureReplay',
      timeoutMs: 1000,
      workerPath: hangWorker,
      baseTmpDir: baseTmp,
    });
    assert.equal(res.ok, false);
    assert.equal(res.error.code, WorkerErrorCode.TIMEOUT);

    // Wait briefly for OS reaping; in containers reparented grandchildren may briefly be Z (zombie)
    await new Promise((r) => setTimeout(r, 100));
    const pids = JSON.parse(fs.readFileSync(pidFile, 'utf8'));
    const assertDeadOrZombie = (pid) => {
      try {
        process.kill(pid, 0);
        const status = fs.readFileSync(`/proc/${pid}/status`, 'utf8');
        assert.match(status, /^State:\s+Z\s+\(zombie\)/m);
      } catch (err) {
        assert.equal(err.code, 'ESRCH');
      }
    };
    assertDeadOrZombie(pids.workerPid);
    assertDeadOrZombie(pids.childPid);

    const remaining = fs.readdirSync(baseTmp).filter((n) => n.startsWith('nexus-sup-'));
    assert.deepEqual(remaining, []);
  } finally {
    fs.rmSync(baseTmp, { recursive: true, force: true });
  }
});

function createSyntheticDriver(behavior = {}) {
  const handlers = { route: null, routeWebSocket: null, download: null, serviceworker: null };
  let currentUrl = 'about:blank';
  let lastStatus = 200;
  let queryVal = '';
  let statusText = 'idle';
  let resultText = '';
  let closed = false;
  const telemetry = {
    contextOptions: [],
    cdpDetached: false,
    routeFetchCalls: [],
    fulfilledResponses: [],
    continueCalls: 0,
    wsClosed: 0,
  };

  function makeContext(opts = {}) {
    telemetry.contextOptions.push(opts);
    const ctx = {
      route: async (_pattern, fn) => { handlers.route = fn; },
      routeWebSocket: async (_pattern, fn) => { handlers.routeWebSocket = fn; },
      on: (ev, fn) => { handlers[ev] = fn; },
      newPage: async () => page,
      close: async () => {},
    };
    return ctx;
  }

  const mainFrame = { id: 'main' };
  const page = {
    mainFrame: () => mainFrame,
    on: (ev, fn) => { handlers[ev] = fn; },
    goto: async (url) => {
      if (handlers.route) {
        let aborted = false;
        let fulfilled = null;
        await handlers.route({
          request: () => ({
            url: () => behavior.redirectUrl || url,
            method: () => 'GET',
            resourceType: () => 'document',
            isNavigationRequest: () => true,
            redirectedFrom: () => (behavior.redirectUrl ? { url: () => url } : null),
            serviceWorker: () => null,
            frame: () => page.mainFrame(),
          }),
          fetch: async (fetchOpts) => {
            telemetry.routeFetchCalls.push(fetchOpts);
            const status = behavior.publicStatus ?? 200;
            const ctype = behavior.publicContentType ?? 'text/html; charset=utf-8';
            return {
              status: () => status,
              url: () => behavior.fetchedUrl || url,
              headers: () => ({
                'content-type': ctype,
                'set-cookie': 'should-not-inherit=1',
              }),
              body: async () => Buffer.from(behavior.publicBody ?? '<h1>Example Domain</h1>', 'utf8'),
              dispose: async () => {},
            };
          },
          fulfill: async (res) => {
            fulfilled = res;
            telemetry.fulfilledResponses.push(res);
          },
          continue: async () => {
            telemetry.continueCalls += 1;
          },
          abort: async () => { aborted = true; },
        });
        if (aborted) throw new Error('Blocked by policy');
        lastStatus = fulfilled ? fulfilled.status : 200;
      } else {
        lastStatus = 200;
      }
      currentUrl = behavior.finalUrl ?? url;
    },
    textContent: async (sel) => {
      if (sel === 'body') return behavior.sandboxText ?? 'You are adequately sandboxed. Seccomp-BPF Sandbox: Yes';
      return '';
    },
    isClosed: () => closed,
  };

  const initialContext = makeContext({ viewport: { width: 1280, height: 800 } });

  return {
    telemetry,
    context: initialContext,
    page,
    browser: {
      newContext: async (opts) => makeContext(opts),
      newBrowserCDPSession: async () => {
        if (behavior.cdpSessionCreateFails) {
          throw new Error('CDP session failed');
        }
        return {
          send: async (method) => {
            if (behavior.cdpSendFails) throw new Error(`Failed ${method}`);
            if (method === 'SystemInfo.getProcessInfo') {
              return {
                processInfo: behavior.noBrowserPid
                  ? [{ id: 999998, type: 'renderer', cpuTime: 0.1 }]
                  : [
                      { id: behavior.browserPid ?? 999999, type: 'browser', cpuTime: 0.1 },
                      { id: 999998, type: 'renderer', cpuTime: 0.2 },
                    ],
              };
            }
            return {};
          },
          detach: async () => {
            telemetry.cdpDetached = true;
          },
        };
      },
    },
    getInfo: () => ({
      backend: 'playwright-core',
      mode: behavior.mode ?? 'launch-sandboxed-pipe',
      chromiumSandbox: behavior.chromiumSandbox ?? true,
    }),
    ensureReady: async () => {
      if (behavior.launchFails) throw new Error('ENOSYS clone failed');
      return { coldStarted: true, coldStartMs: 12 };
    },
    navigate: async ({ url }) => {
      await page.goto(url);
      if (behavior.simulateSubrequest && handlers.route) {
        await handlers.route({
          request: () => ({
            url: () => 'https://evil.example/tracker.js',
            method: () => 'GET',
            resourceType: () => 'script',
            isNavigationRequest: () => false,
            redirectedFrom: () => null,
            serviceWorker: () => null,
            frame: () => page.mainFrame(),
          }),
          continue: async () => { telemetry.continueCalls += 1; },
          abort: async () => {},
        });
      }
      if (behavior.simulateSecondPublicRequest && handlers.route) {
        await handlers.route({
          request: () => ({
            url: () => 'https://example.com/',
            method: () => 'GET',
            resourceType: () => 'document',
            isNavigationRequest: () => true,
            redirectedFrom: () => null,
            serviceWorker: () => null,
            frame: () => page.mainFrame(),
          }),
          continue: async () => { telemetry.continueCalls += 1; },
          abort: async () => {},
        });
      }
      if (behavior.simulateWebSocket && handlers.routeWebSocket) {
        await handlers.routeWebSocket({
          close: async () => { telemetry.wsClosed += 1; },
        });
      }
      return {
        data: { url: currentUrl, status: behavior.navStatus ?? lastStatus, title: 'Fixture' },
        dispatchMs: 1,
        confirmMs: 1,
      };
    },
    discover: async () => ({
      data: { elements: [{ ref: '@e1', tag: 'input', id: 'query-input' }] },
      dispatchMs: 1,
      confirmMs: 0,
    }),
    fill: async ({ value }) => {
      queryVal = value;
      return { data: { confirmed: true }, dispatchMs: 1, confirmMs: 1 };
    },
    click: async () => {
      statusText = 'ready';
      resultText = `RESULT:${queryVal}`;
      return { data: { clicked: true }, dispatchMs: 1, confirmMs: 0 };
    },
    wait: async () => ({ data: { satisfied: true, observed: statusText }, dispatchMs: 1, confirmMs: 1 }),
    extract: async ({ target }) => {
      const targetStr = typeof target === 'string' ? target : (target?.value ?? target?.selector ?? '');
      return {
        data: {
          mode: 'text',
          text: behavior.extractText ?? (targetStr === 'h1' ? 'Example Domain' : resultText),
          bytes: 18,
          untrusted: behavior.untrusted ?? true,
        },
        dispatchMs: 1,
        confirmMs: 0,
      };
    },
    assert: async ({ equals }) => ({
      data: { passed: equals ? resultText === equals : true, visible: true },
      dispatchMs: 1,
      confirmMs: 0,
    }),
    close: async () => { closed = true; },
  };
}

test('ops: fixtureReplay, benchmark, browserStages, publicReplay, and sandboxProbe enforce contracts and numeric/boolean outputs', async () => {
  // 1. fixtureReplay
  const fixOut = await runFixtureReplay({
    chromePath: '/opt/google/chrome/chrome',
    createDriver: () => createSyntheticDriver(),
  });
  assert.equal(fixOut.verified, true);
  assert.equal(fixOut.modelCalls, 0);
  assert.equal(isNumericOrBooleanTree(fixOut), true);

  await assert.rejects(
    () =>
      runFixtureReplay({
        chromePath: '/opt/google/chrome/chrome',
        createDriver: () => createSyntheticDriver({ untrusted: false }),
      }),
    (err) => err.code === WorkerErrorCode.EXECUTION_FAILED
  );

  // 2. benchmark (real bench/benchmark.js targetAssessment keys + fail closed)
  const benchOut = await runBenchmarkOp({
    chromePath: '/opt/google/chrome/chrome',
    runRealBrowserBenchmark: async () => ({
      status: 'PASSED',
      nexus: {
        coldStartMs: 100,
        errors: 0,
        modelCalls: 0,
        extract: { total: { samples: 50, p50Ms: 1.1 } },
        fill: { total: { samples: 50, p50Ms: 2.2 } },
        extractResponseBytes: { samples: 50, meanBytes: 120 },
        fillResponseBytes: { samples: 50, meanBytes: 110 },
        targetAssessment: {
          smallExtractionP50Within1to10ms: true,
          simpleFormFillP50Within5to50ms: true,
        },
      },
      baselinePlaywrightCore: {
        coldStartMs: 95,
        errors: 0,
        extract: { samples: 50, p50Ms: 1.0 },
        fill: { samples: 50, p50Ms: 2.0 },
      },
    }),
  });
  assert.equal(benchOut.passed, true);
  assert.equal(benchOut.nexus.smallExtractionP50Within1to10ms, true);
  assert.equal(benchOut.nexus.simpleFormFillP50Within5to50ms, true);
  assert.equal(benchOut.nexus.targetBudgetsPassed, true);
  assert.equal(isNumericOrBooleanTree(benchOut), true);

  const benchPartialBudget = await runBenchmarkOp({
    chromePath: '/opt/google/chrome/chrome',
    runRealBrowserBenchmark: async () => ({
      status: 'PASSED',
      nexus: {
        coldStartMs: 100,
        errors: 0,
        modelCalls: 0,
        extract: { total: { samples: 50, p50Ms: 1.1 } },
        fill: { total: { samples: 50, p50Ms: 65.0 } },
        extractResponseBytes: { samples: 50, meanBytes: 120 },
        fillResponseBytes: { samples: 50, meanBytes: 110 },
        targetAssessment: {
          smallExtractionP50Within1to10ms: true,
          simpleFormFillP50Within5to50ms: false,
        },
      },
      baselinePlaywrightCore: {
        coldStartMs: 95,
        errors: 0,
        extract: { samples: 50, p50Ms: 1.0 },
        fill: { samples: 50, p50Ms: 2.0 },
      },
    }),
  });
  assert.equal(benchPartialBudget.nexus.targetBudgetsPassed, false);

  await assert.rejects(
    () =>
      runBenchmarkOp({
        chromePath: '/opt/google/chrome/chrome',
        runRealBrowserBenchmark: async () => ({
          status: 'FAILED',
          failureDetail: { message: 'secret-raw-chrome-error' },
        }),
      }),
    (err) => err.code === WorkerErrorCode.EXECUTION_FAILED && !err.message.includes('secret-raw-chrome-error')
  );

  // 2b. browserStages
  let receivedStagesOpts = null;
  const makeStats = (unit, val) => ({
    samples: 30,
    errors: 0,
    [`min${unit}`]: val,
    [`mean${unit}`]: val,
    [`p50${unit}`]: val,
    p50Supported: true,
    [`p95${unit}`]: val,
    p95Supported: true,
    [`p99${unit}`]: null,
    p99Supported: false,
    [`p99_9${unit}`]: null,
    p99_9Supported: false,
    [`max${unit}`]: val,
  });
  const stagesOut = await runBrowserStagesOp({
    runtimeDir: '/tmp/nexus-stages-test',
    runBrowserStages: async (opts) => {
      receivedStagesOpts = opts;
      return {
        status: 'PASSED',
        executablePath: '/opt/google/chrome/chrome',
        chromiumSandbox: true,
        cdpAttached: false,
        errors: 0,
        coldStartup: {
          label: 'cold-startup-launch-through-domcontentloaded-title',
          requestedLaunches: 3,
          errors: 0,
          nexus: makeStats('Ms', 200),
          baselinePlaywrightCore: makeStats('Ms', 190),
        },
        browserExecution: {
          label: 'warm-paired-browser-execution',
          errors: 0,
          nexus: {
            errors: 0,
            fill: makeStats('Ms', 5.1),
            extract: makeStats('Ms', 1.2),
            fillResponseBytes: makeStats('Bytes', 120),
            extractResponseBytes: makeStats('Bytes', 110),
          },
          baselinePlaywrightCore: {
            errors: 0,
            fill: makeStats('Ms', 4.9),
            extract: makeStats('Ms', 1.1),
          },
        },
        semanticExtraction: {
          label: 'semantic-discovery',
          errors: 0,
          discover: makeStats('Ms', 3.4),
          responseBytes: makeStats('Bytes', 420),
        },
        endToEnd: {
          label: 'cli-jsonl-wall-end-to-end',
          requestedRuns: 3,
          errors: 0,
          wallLatency: makeStats('Ms', 310),
        },
        failureDetail: null,
      };
    },
  });
  assert.deepEqual(receivedStagesOpts, { runtimeDir: '/tmp/nexus-stages-test' });
  assert.equal(stagesOut.passed, true);
  assert.equal(stagesOut.chromiumSandbox, true);
  assert.equal(stagesOut.cdpAttached, false);
  assert.equal(stagesOut.coldStartup.nexus.p50Ms, 200);
  assert.equal(stagesOut.browserExecution.nexus.extract.p50Ms, 1.2);
  assert.equal(stagesOut.semanticExtraction.discover.p50Ms, 3.4);
  assert.equal(stagesOut.endToEnd.wallLatency.p50Ms, 310);
  assert.equal(isNumericOrBooleanTree(stagesOut), true);

  await assert.rejects(
    () =>
      runBrowserStagesOp({
        runtimeDir: '/tmp/nexus-stages-test',
        runBrowserStages: async () => ({
          status: 'FAILED',
          failureDetail: [{ stage: 'endToEnd', code: 'E2E_EXIT_FAILED' }],
        }),
      }),
    (err) => err.code === WorkerErrorCode.EXECUTION_FAILED
  );

  // 3. publicReplay: dedicated hardened context, route.fetch(maxRedirects:0), strict CSP fulfill, blocks subrequests/ws/redirects
  const pubDriver = createSyntheticDriver({
    simulateSubrequest: true,
    simulateSecondPublicRequest: true,
    simulateWebSocket: true,
  });
  const pubOut = await runPublicReplay({
    chromePath: '/opt/google/chrome/chrome',
    createDriver: () => pubDriver,
  });
  assert.equal(pubOut.verified, true);
  assert.equal(pubOut.blockedSubrequests, 3);
  assert.equal(isNumericOrBooleanTree(pubOut), true);
  assert.equal(pubDriver.telemetry.continueCalls, 0);
  assert.equal(pubDriver.telemetry.wsClosed, 1);
  assert.equal(pubDriver.telemetry.routeFetchCalls.length, 1);
  assert.equal(pubDriver.telemetry.routeFetchCalls[0].maxRedirects, 0);
  assert.equal(pubDriver.telemetry.fulfilledResponses.length, 1);
  assert.deepEqual(pubDriver.telemetry.fulfilledResponses[0].headers, {
    'Content-Security-Policy': "default-src 'none'; sandbox",
  });
  const dedicatedCtxOpts = pubDriver.telemetry.contextOptions[1];
  assert.equal(dedicatedCtxOpts.javaScriptEnabled, false);
  assert.equal(dedicatedCtxOpts.serviceWorkers, 'block');
  assert.equal(dedicatedCtxOpts.acceptDownloads, false);

  await assert.rejects(
    () =>
      runPublicReplay({
        chromePath: '/opt/google/chrome/chrome',
        createDriver: () => createSyntheticDriver({ redirectUrl: 'https://other.example/' }),
      }),
    (err) => err.code === WorkerErrorCode.EXECUTION_FAILED
  );

  await assert.rejects(
    () =>
      runPublicReplay({
        chromePath: '/opt/google/chrome/chrome',
        createDriver: () => createSyntheticDriver({ publicStatus: 302 }),
      }),
    (err) => err.code === WorkerErrorCode.EXECUTION_FAILED
  );

  await assert.rejects(
    () =>
      runPublicReplay({
        chromePath: '/opt/google/chrome/chrome',
        createDriver: () => createSyntheticDriver({ publicContentType: 'application/json' }),
      }),
    (err) => err.code === WorkerErrorCode.EXECUTION_FAILED
  );

  await assert.rejects(
    () =>
      runPublicReplay({
        chromePath: '/opt/google/chrome/chrome',
        createDriver: () => createSyntheticDriver({ extractText: 'Wrong Domain' }),
      }),
    (err) => err.code === WorkerErrorCode.EXECUTION_FAILED
  );

  // 4. sandboxProbe: CDP SystemInfo.getProcessInfo + detach, negative sandbox text, /proc renderer seccomp/filters/nnp
  const okProbeDriver = createSyntheticDriver();
  const probeOk = await runSandboxProbe({
    chromePath: '/opt/google/chrome/chrome',
    createDriver: () => okProbeDriver,
    inspectLinuxRendererSandbox: () => ({
      rendererCount: 1,
      sandboxedRenderers: 1,
      minSeccompMode: 2,
      minNoNewPrivs: 1,
      minSeccompFilters: 2,
    }),
  });
  assert.equal(probeOk.sandboxAdequate, true);
  assert.equal(okProbeDriver.telemetry.cdpDetached, true);
  assert.equal(isNumericOrBooleanTree(probeOk), true);

  // Negative Chrome sandbox text must never match positive
  await assert.rejects(
    () =>
      runSandboxProbe({
        chromePath: '/opt/google/chrome/chrome',
        createDriver: () => createSyntheticDriver({ sandboxText: 'You are not adequately sandboxed.' }),
        inspectLinuxRendererSandbox: (pid) =>
          pid > 0
            ? {
                rendererCount: 1,
                sandboxedRenderers: 1,
                minSeccompMode: 2,
                minNoNewPrivs: 1,
                minSeccompFilters: 2,
              }
            : {
                rendererCount: 0,
                sandboxedRenderers: 0,
                minSeccompMode: 0,
                minNoNewPrivs: 0,
                minSeccompFilters: 0,
              },
      }),
    (err) => err.code === WorkerErrorCode.SANDBOX_FAILED
  );

  // Missing seccomp filters (>= 1 required) must fail closed
  await assert.rejects(
    () =>
      runSandboxProbe({
        chromePath: '/opt/google/chrome/chrome',
        createDriver: () => createSyntheticDriver(),
        inspectLinuxRendererSandbox: () => ({
          rendererCount: 1,
          sandboxedRenderers: 1,
          minSeccompMode: 2,
          minNoNewPrivs: 1,
          minSeccompFilters: 0,
        }),
      }),
    (err) => err.code === WorkerErrorCode.SANDBOX_FAILED
  );

  // CDP send failure still detaches session and fails closed
  const failCdpDriver = createSyntheticDriver({ cdpSendFails: true });
  await assert.rejects(
    () =>
      runSandboxProbe({
        chromePath: '/opt/google/chrome/chrome',
        createDriver: () => failCdpDriver,
        inspectLinuxRendererSandbox: (pid) =>
          pid > 0
            ? {
                rendererCount: 1,
                sandboxedRenderers: 1,
                minSeccompMode: 2,
                minNoNewPrivs: 1,
                minSeccompFilters: 2,
              }
            : {
                rendererCount: 0,
                sandboxedRenderers: 0,
                minSeccompMode: 0,
                minNoNewPrivs: 0,
                minSeccompFilters: 0,
              },
      }),
    (err) => err.code === WorkerErrorCode.SANDBOX_FAILED
  );
  assert.equal(failCdpDriver.telemetry.cdpDetached, true);

  // inspectLinuxRendererSandbox unit test on synthetic /proc tree
  const procTmp = createTempBase();
  try {
    fs.mkdirSync(path.join(procTmp, '100'), { recursive: true });
    fs.writeFileSync(path.join(procTmp, '100', 'stat'), '100 (chrome) S 1 100 100\n');
    fs.mkdirSync(path.join(procTmp, '101'), { recursive: true });
    fs.writeFileSync(path.join(procTmp, '101', 'stat'), '101 (chrome) S 100 100 100\n');
    fs.writeFileSync(path.join(procTmp, '101', 'cmdline'), '/opt/google/chrome/chrome\0--type=renderer\0');
    fs.writeFileSync(path.join(procTmp, '101', 'status'), 'NoNewPrivs:\t1\nSeccomp:\t2\nSeccomp_filters:\t2\n');
    const okProc = inspectLinuxRendererSandbox(100, procTmp);
    assert.deepEqual(okProc, {
      rendererCount: 1,
      sandboxedRenderers: 1,
      minSeccompMode: 2,
      minNoNewPrivs: 1,
      minSeccompFilters: 2,
    });

    fs.writeFileSync(path.join(procTmp, '101', 'status'), 'NoNewPrivs:\t1\nSeccomp:\t2\nSeccomp_filters:\t0\n');
    const noFiltersProc = inspectLinuxRendererSandbox(100, procTmp);
    assert.equal(noFiltersProc.sandboxedRenderers, 0);
    assert.equal(noFiltersProc.minSeccompFilters, 0);
  } finally {
    fs.rmSync(procTmp, { recursive: true, force: true });
  }
});

test('smoke: real supervisor CLI + real worker fail-closed sandboxProbe leaves no raw errors or temp state', async () => {
  const proc = spawn(
    process.execPath,
    [path.join(ROOT, 'worker', 'supervisor.js'), '--grant', 'sandboxProbe', '--timeout-ms', '10000'],
    { stdio: ['pipe', 'pipe', 'pipe'] }
  );

  proc.stdin.end(`${JSON.stringify({ id: 'smoke-1', op: 'sandboxProbe' })}\n`);

  let stdout = '';
  let stderr = '';
  proc.stdout.on('data', (d) => { stdout += d.toString(); });
  proc.stderr.on('data', (d) => { stderr += d.toString(); });
  await new Promise((resolve) => proc.once('close', resolve));

  assert.equal(stderr, '');
  const res = JSON.parse(stdout.trim());
  assert.equal(res.id, 'smoke-1');
  assert.equal(res.op, 'sandboxProbe');

  if (res.ok) {
    assert.equal(res.result.sandboxAdequate, true);
    assert.equal(isNumericOrBooleanTree(res.result), true);
  } else {
    assert.equal(res.error.code, WorkerErrorCode.SANDBOX_FAILED);
    assert.equal(res.error.message.includes('ENOSYS'), false);
    assert.equal(res.error.message.includes('/opt/google/chrome'), false);
  }
});

test('ops: resolveHostChrome resolves ONLY /opt/google/chrome/chrome regular executable with matching realpath', () => {
  assert.throws(
    () => resolveHostChrome('/usr/bin/chromium'),
    (err) => err && err.code === WorkerErrorCode.AMBIENT_OVERRIDE_REJECTED
  );

  // Regular executable with matching realpath succeeds
  const okFs = {
    lstatSync: (p) => {
      assert.equal(p, HOST_CHROME_PATH);
      return { isSymbolicLink: () => false, isFile: () => true };
    },
    realpathSync: (p) => p,
    accessSync: () => {},
  };
  assert.equal(resolveHostChrome(undefined, { fsModule: okFs }), HOST_CHROME_PATH);

  // Symlink rejected
  assert.throws(
    () =>
      resolveHostChrome(undefined, {
        fsModule: {
          lstatSync: () => ({ isSymbolicLink: () => true, isFile: () => false }),
          realpathSync: () => '/tmp/other',
          accessSync: () => {},
        },
      }),
    (err) => err && err.code === WorkerErrorCode.SANDBOX_FAILED
  );

  // Realpath mismatch rejected
  assert.throws(
    () =>
      resolveHostChrome(undefined, {
        fsModule: {
          lstatSync: () => ({ isSymbolicLink: () => false, isFile: () => true }),
          realpathSync: () => '/tmp/other-chrome',
          accessSync: () => {},
        },
      }),
    (err) => err && err.code === WorkerErrorCode.SANDBOX_FAILED
  );

  // Non-executable rejected
  assert.throws(
    () =>
      resolveHostChrome(undefined, {
        fsModule: {
          lstatSync: () => ({ isSymbolicLink: () => false, isFile: () => true }),
          realpathSync: (p) => p,
          accessSync: () => {
            throw new Error('EACCES');
          },
        },
      }),
    (err) => err && err.code === WorkerErrorCode.SANDBOX_FAILED
  );
});

test('supervisor: rejects worker success if child exits nonzero', async () => {
  const baseTmp = createTempBase();
  const nonzeroWorker = path.join(baseTmp, 'nonzero-worker.mjs');

  fs.writeFileSync(
    nonzeroWorker,
    `
import fs from 'node:fs';
const req = JSON.parse(fs.readFileSync(3, 'utf8').trim());
fs.writeSync(4, JSON.stringify({ ok: true, id: req.id, op: req.op, result: { ok: true } }) + '\\n');
process.exit(1);
`
  );

  try {
    const res = await runSupervisedWorker({
      requestRaw: JSON.stringify({ id: 'nz-1', op: 'fixtureReplay' }),
      grant: 'fixtureReplay',
      workerPath: nonzeroWorker,
      baseTmpDir: baseTmp,
    });
    assert.equal(res.ok, false);
    assert.equal(res.error.code, WorkerErrorCode.EXECUTION_FAILED);
  } finally {
    fs.rmSync(baseTmp, { recursive: true, force: true });
  }
});
