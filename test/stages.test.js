import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { EventEmitter } from 'node:events';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { PassThrough } from 'node:stream';
import test from 'node:test';
import {
  FIXED_CHROME_PATH,
  StageErrorCode,
  computeNearestRankStats,
  parseStageArgs,
  runBrowserStages,
  runProtocolStages,
  sanitizeStageError,
} from '../bench/stages.js';

const ROOT = process.cwd();

test('computeNearestRankStats enforces p50>=2, p95>=20, p99>=100, p99.9>=1000 thresholds', () => {
  const s0 = computeNearestRankStats([], 2, 'Ms');
  assert.equal(s0.samples, 0);
  assert.equal(s0.errors, 2);
  assert.equal(s0.minMs, null);
  assert.equal(s0.p50Ms, null);
  assert.equal(s0.p95Ms, null);
  assert.equal(s0.p99Ms, null);
  assert.equal(s0.p99_9Ms, null);

  const s1 = computeNearestRankStats([5], 0, 'Ms');
  assert.equal(s1.minMs, 5);
  assert.equal(s1.meanMs, 5);
  assert.equal(s1.maxMs, 5);
  assert.equal(s1.p50Ms, null);
  assert.equal(s1.p50Supported, false);

  const s2 = computeNearestRankStats([10, 20], 0, 'Ms');
  assert.equal(s2.p50Ms, 10);
  assert.equal(s2.p50Supported, true);
  assert.equal(s2.p95Ms, null);
  assert.equal(s2.p95Supported, false);

  const arr20 = Array.from({ length: 20 }, (_, i) => i + 1);
  const s20 = computeNearestRankStats(arr20, 0, 'Ms');
  assert.equal(s20.p50Ms, 10);
  assert.equal(s20.p95Ms, 19);
  assert.equal(s20.p95Supported, true);
  assert.equal(s20.p99Ms, null);
  assert.equal(s20.p99Supported, false);

  const arr100 = Array.from({ length: 100 }, (_, i) => i + 1);
  const s100 = computeNearestRankStats(arr100, 0, 'Ms');
  assert.equal(s100.p99Ms, 99);
  assert.equal(s100.p99Supported, true);
  assert.equal(s100.p99_9Ms, null);
  assert.equal(s100.p99_9Supported, false);

  const arr1000 = Array.from({ length: 1000 }, (_, i) => i + 1);
  const s1000 = computeNearestRankStats(arr1000, 0, 'Bytes');
  assert.equal(s1000.p50Bytes, 500);
  assert.equal(s1000.p95Bytes, 950);
  assert.equal(s1000.p99Bytes, 990);
  assert.equal(s1000.p99_9Bytes, 999);
  assert.equal(s1000.p99_9Supported, true);
});

test('parseStageArgs and sanitizeStageError handle flags and allow only fixed codes', () => {
  assert.deepEqual(parseStageArgs([]), { protocolOnly: false });
  assert.deepEqual(parseStageArgs(['--protocol-only']), { protocolOnly: true });
  assert.throws(() => parseStageArgs(['--bad-flag']), /Unknown stage benchmark argument/);

  const err = new Error('Failed connecting to http://user:secret-tok@127.0.0.1:9222/devtools/browser/abc\x07\x1b[31m');
  err.code = 'ARBITRARY_SECRET_CODE_secret-tok';
  const safe = sanitizeStageError(err, 'coldStartup');
  assert.deepEqual(safe, { stage: 'coldStartup', code: StageErrorCode.STAGE_ERROR });
  assert.equal('message' in safe, false);
  assert.equal('stack' in safe, false);

  const knownErr = new Error('canary-message-should-not-leak');
  knownErr.code = StageErrorCode.BROWSER_LAUNCH_FAILED;
  const knownSafe = sanitizeStageError(knownErr, 'coldStartup.nexus');
  assert.deepEqual(knownSafe, {
    stage: 'coldStartup.nexus',
    code: StageErrorCode.BROWSER_LAUNCH_FAILED,
  });
  assert.equal(JSON.stringify(knownSafe).includes('canary-message-should-not-leak'), false);
});

test('runProtocolStages measures serialization, byte-echo IPC, and no-browser ping dispatch', async () => {
  const res = await runProtocolStages({ samples: 25, timeoutMs: 5000 });
  assert.equal(res.status, 'PASSED');
  assert.equal(res.nonBrowserProtocolOnly, true);
  assert.equal(res.errors, 0);

  assert.equal(res.serialization.label, 'pure-serialization');
  assert.equal(res.serialization.roundtrip.samples, 25);
  assert.equal(res.serialization.roundtrip.p95Supported, true);
  assert.equal(res.serialization.roundtrip.p99Supported, false);
  assert.equal(res.serialization.roundtrip.p99Ms, null);

  assert.equal(res.ipcOverhead.label, 'ipc-byte-echo-pipe');
  assert.equal(res.ipcOverhead.latency.samples, 25);
  assert.equal(res.ipcOverhead.frameBytes.minBytes, 64);

  assert.equal(res.warmDispatch.label, 'no-browser-ping-dispatch');
  assert.equal(res.warmDispatch.latency.samples, 25);

  // Verify error accounting when ping fails
  const failRes = await runProtocolStages(
    { samples: 5, timeoutMs: 5000 },
    {
      createMockExecutor: () => ({
        execute: async () => ({ ok: false, id: 'bad', error: { code: 'FAIL' } }),
        close: async () => {},
      }),
    }
  );
  assert.equal(failRes.status, 'FAILED');
  assert.ok(failRes.errors > 0);
});

function createSyntheticBrowserDeps(
  state,
  { failLaunch = false, executorTitle, jsonlTitle } = {}
) {
  const defaultTitle = {
    text: 'Nexus Dynamic Fixture',
    bytes: 21,
    truncated: false,
    untrusted: true,
  };
  const fakeServer = {
    url: 'http://127.0.0.1:45555/',
    port: 45555,
    close: async () => {
      state.serverClosed = true;
    },
  };

  const createDriver = (opts) => {
    state.driverOpts.push(opts);
    return {
      executablePath: opts.executablePath,
      close: async () => {},
    };
  };

  const createExecutor = () => {
    let lastFilled = '';
    return {
      execute: async (cmd) => {
        if (cmd.op === 'navigate') {
          if (failLaunch) {
            const err = new Error('credentials.cc:131 Function not implemented (38)');
            err.code = 'BROWSER_LAUNCH_FAILED';
            throw err;
          }
          state.nexusNavs += 1;
          return {
            ok: true,
            id: cmd.id,
            result: { title: executorTitle !== undefined ? executorTitle : defaultTitle },
          };
        }
        if (cmd.op === 'fill') {
          lastFilled = cmd.value;
          return { ok: true, id: cmd.id, result: { confirmed: true } };
        }
        if (cmd.op === 'extract') {
          return {
            ok: true,
            id: cmd.id,
            result: { text: cmd.target === '#result-status' ? 'idle' : `RESULT:${lastFilled}` },
          };
        }
        if (cmd.op === 'discover') {
          return {
            ok: true,
            id: cmd.id,
            result: {
              elements: [
                { ref: 'e1', id: 'query-input' },
                { ref: 'e2', id: 'submit-btn' },
                { ref: 'e3', id: 'ephemeral-btn' },
                { ref: 'e4', id: 'mutate-btn' },
              ],
            },
          };
        }
        return { ok: true, id: cmd.id, result: {} };
      },
      close: async () => {
        state.execCloses += 1;
      },
    };
  };

  const loadPlaywright = async () => ({
    chromium: {
      launch: async (launchOpts) => {
        state.launchOpts.push(launchOpts);
        if (failLaunch) {
          throw new Error('Failed to launch: credentials.cc:131 Function not implemented (38)');
        }
        let currentInput = '';
        return {
          newContext: async () => ({
            newPage: async () => ({
              goto: async () => {
                state.baseNavs += 1;
              },
              title: async () => 'Nexus Dynamic Fixture',
              fill: async (_sel, val) => {
                currentInput = val;
              },
              inputValue: async () => currentInput,
              textContent: async () => 'idle',
            }),
            close: async () => {},
          }),
          close: async () => {
            state.browserCloses += 1;
          },
        };
      },
    },
  });

  const spawnFn = (_cmd, args, opts) => {
    state.cliSpawns.push({ args, env: opts.env, cwd: opts.cwd });
    const proc = new EventEmitter();
    proc.stdin = new PassThrough();
    proc.stdout = new PassThrough();
    proc.stderr = new PassThrough();
    proc.exitCode = null;
    proc.kill = () => {
      proc.exitCode = 0;
      proc.emit('close', 0);
    };

    let buffer = '';
    let lastVal = '';
    proc.stdin.on('data', (chunk) => {
      buffer += chunk.toString('utf8');
      let nl;
      while ((nl = buffer.indexOf('\n')) !== -1) {
        const line = buffer.slice(0, nl);
        buffer = buffer.slice(nl + 1);
        if (!line.trim()) continue;
        const cmd = JSON.parse(line);
        if (failLaunch && cmd.op === 'navigate') {
          proc.stdout.write(
            `${JSON.stringify({ ok: false, id: cmd.id, error: { code: 'BROWSER_LAUNCH_FAILED', message: 'ENOSYS' } })}\n`
          );
          continue;
        }
        if (cmd.op === 'navigate') {
          const title = jsonlTitle !== undefined ? jsonlTitle : defaultTitle;
          proc.stdout.write(`${JSON.stringify({ ok: true, id: cmd.id, result: { title } })}\n`);
        } else if (cmd.op === 'discover') {
          proc.stdout.write(`${JSON.stringify({ ok: true, id: cmd.id, result: { elements: [1, 2, 3, 4] } })}\n`);
        } else if (cmd.op === 'fill') {
          lastVal = cmd.value;
          proc.stdout.write(`${JSON.stringify({ ok: true, id: cmd.id, result: { confirmed: true } })}\n`);
        } else if (cmd.op === 'click' || cmd.op === 'wait') {
          proc.stdout.write(`${JSON.stringify({ ok: true, id: cmd.id, result: {} })}\n`);
        } else if (cmd.op === 'extract') {
          proc.stdout.write(`${JSON.stringify({ ok: true, id: cmd.id, result: { text: `RESULT:${lastVal}` } })}\n`);
        } else if (cmd.op === 'exit') {
          proc.stdout.write(`${JSON.stringify({ ok: true, id: cmd.id, result: { exited: true } })}\n`);
          proc.exitCode = 0;
          setImmediate(() => proc.emit('close', 0));
        }
      }
    });

    return proc;
  };

  return {
    startFixtureServer: async () => fakeServer,
    loadPlaywright,
    createDriver,
    createExecutor,
    spawnFn,
  };
}

test('runBrowserStages runs in private cwd with fixed sandboxed Chrome, no ambient config, and synthetic pass', async () => {
  const privateCwd = fs.mkdtempSync(path.join(os.tmpdir(), 'nexus-priv-cwd-'));
  const prevCwd = process.cwd();
  const prevChromeEnv = process.env.NEXUS_CHROME_PATH;
  const prevCdpEnv = process.env.NEXUS_CDP_URL;
  const prevSecret = process.env.NEXUS_TEST_CANARY_SECRET;

  process.env.NEXUS_CHROME_PATH = '/tmp/evil-chrome';
  process.env.NEXUS_CDP_URL = 'http://127.0.0.1:9999';
  process.env.NEXUS_TEST_CANARY_SECRET = 'canary-secret-999';

  const state = {
    driverOpts: [],
    launchOpts: [],
    cliSpawns: [],
    nexusNavs: 0,
    baseNavs: 0,
    execCloses: 0,
    browserCloses: 0,
    serverClosed: false,
  };

  try {
    process.chdir(privateCwd);
    const res = await runBrowserStages(
      { coldLaunches: 3, warmSamples: 20, discoverSamples: 20, e2eRuns: 3, timeoutMs: 3000 },
      createSyntheticBrowserDeps(state)
    );

    assert.equal(res.status, 'PASSED');
    assert.equal(res.executablePath, FIXED_CHROME_PATH);
    assert.equal(res.chromiumSandbox, true);
    assert.equal(res.cdpAttached, false);
    assert.equal(res.errors, 0);

    // Verify >= 3 independent cold launches each
    assert.equal(res.coldStartup.nexus.samples, 3);
    assert.equal(res.coldStartup.baselinePlaywrightCore.samples, 3);
    assert.equal(state.nexusNavs, 4);
    assert.equal(state.baseNavs, 4);

    // Verify fixed Chrome & sandboxed launch options, no debug ports or ambient env
    for (const dOpt of state.driverOpts) {
      assert.equal(dOpt.executablePath, FIXED_CHROME_PATH);
      assert.equal(dOpt.cdpUrl, undefined);
    }
    for (const lOpt of state.launchOpts) {
      assert.equal(lOpt.executablePath, FIXED_CHROME_PATH);
      assert.equal(lOpt.chromiumSandbox, true);
      assert.equal('NEXUS_TEST_CANARY_SECRET' in lOpt.env, false);
      assert.equal('NEXUS_CDP_URL' in lOpt.env, false);
      assert.equal(lOpt.args.some((a) => a.includes('remote-debugging')), false);
    }

    // Verify sanitized CLI child env and args
    assert.equal(state.cliSpawns.length, 3);
    for (const c of state.cliSpawns) {
      assert.ok(c.args.includes(FIXED_CHROME_PATH));
      assert.equal('NEXUS_TEST_CANARY_SECRET' in c.env, false);
      assert.equal('NEXUS_CHROME_PATH' in c.env, false);
      assert.equal('NEXUS_CDP_URL' in c.env, false);
    }

    // Verify warm execution, separate semantic discovery, and wall E2E
    assert.equal(res.browserExecution.nexus.fill.samples, 20);
    assert.equal(res.browserExecution.nexus.fill.p95Supported, true);
    assert.equal(res.browserExecution.baselinePlaywrightCore.extract.samples, 20);
    assert.equal(res.semanticExtraction.discover.samples, 20);
    assert.equal(res.endToEnd.wallLatency.samples, 3);
    assert.equal(res.endToEnd.wallLatency.p50Supported, true);
    assert.equal(state.serverClosed, true);

    // Verify no page output or canary secret leaked into JSON
    const serialized = JSON.stringify(res);
    assert.equal(serialized.includes('canary-secret-999'), false);
    assert.equal(serialized.includes('Nexus Dynamic Fixture'), false);
    assert.equal(serialized.includes('RESULT:'), false);
  } finally {
    process.chdir(prevCwd);
    if (prevChromeEnv === undefined) delete process.env.NEXUS_CHROME_PATH;
    else process.env.NEXUS_CHROME_PATH = prevChromeEnv;
    if (prevCdpEnv === undefined) delete process.env.NEXUS_CDP_URL;
    else process.env.NEXUS_CDP_URL = prevCdpEnv;
    if (prevSecret === undefined) delete process.env.NEXUS_TEST_CANARY_SECRET;
    else process.env.NEXUS_TEST_CANARY_SECRET = prevSecret;
    fs.rmSync(privateCwd, { recursive: true, force: true });
  }
});

test('runBrowserStages reports nonzero errors and sanitized failures on synthetic Chrome ENOSYS', async () => {
  const state = {
    driverOpts: [],
    launchOpts: [],
    cliSpawns: [],
    nexusNavs: 0,
    baseNavs: 0,
    execCloses: 0,
    browserCloses: 0,
    serverClosed: false,
  };

  const res = await runBrowserStages(
    { coldLaunches: 3, warmSamples: 5, discoverSamples: 5, e2eRuns: 2, timeoutMs: 2000 },
    createSyntheticBrowserDeps(state, { failLaunch: true })
  );

  assert.equal(res.status, 'FAILED');
  assert.ok(res.errors > 0);
  assert.ok(Array.isArray(res.failureDetail) && res.failureDetail.length > 0);
  for (const detail of res.failureDetail) {
    assert.equal(typeof detail.stage, 'string');
    assert.ok(Object.values(StageErrorCode).includes(detail.code));
    assert.equal('message' in detail, false);
    assert.equal('stack' in detail, false);
  }
  const serialized = JSON.stringify(res);
  assert.equal(serialized.includes('credentials.cc'), false);
  assert.equal(serialized.includes('Function not implemented'), false);
  assert.equal(state.serverClosed, true);
});

test('regression: navigate title must be {text, untrusted: true} for both executor and JSONL', async () => {
  for (const badTitle of [
    'Nexus Dynamic Fixture',
    { text: 'Nexus Dynamic Fixture', untrusted: false },
  ]) {
    const execState = {
      driverOpts: [],
      launchOpts: [],
      cliSpawns: [],
      nexusNavs: 0,
      baseNavs: 0,
      execCloses: 0,
      browserCloses: 0,
      serverClosed: false,
    };
    const execRes = await runBrowserStages(
      { coldLaunches: 3, warmSamples: 2, discoverSamples: 2, e2eRuns: 1, timeoutMs: 2000 },
      createSyntheticBrowserDeps(execState, { executorTitle: badTitle })
    );
    assert.equal(execRes.status, 'FAILED');
    assert.ok(
      execRes.failureDetail.some(
        (d) => d.stage === 'coldStartup.nexus' && d.code === StageErrorCode.COLD_NAVIGATE_FAILED
      )
    );

    const jsonlState = {
      driverOpts: [],
      launchOpts: [],
      cliSpawns: [],
      nexusNavs: 0,
      baseNavs: 0,
      execCloses: 0,
      browserCloses: 0,
      serverClosed: false,
    };
    const jsonlRes = await runBrowserStages(
      { coldLaunches: 3, warmSamples: 2, discoverSamples: 2, e2eRuns: 1, timeoutMs: 2000 },
      createSyntheticBrowserDeps(jsonlState, { jsonlTitle: badTitle })
    );
    assert.equal(jsonlRes.status, 'FAILED');
    assert.ok(
      jsonlRes.failureDetail.some(
        (d) => d.stage === 'endToEnd' && d.code === StageErrorCode.E2E_NAVIGATE_FAILED
      )
    );
  }
});

test('regression: credential canary in thrown error message and code never enters stage reports', async () => {
  const canary = 'CANARY_CREDENTIAL_SECRET_999';
  const canaryErr = () => {
    const err = new Error(`Leaked ${canary} in thrown message`);
    err.code = `ERR_${canary}`;
    return err;
  };

  const protoRes = await runProtocolStages(
    { samples: 5, timeoutMs: 2000 },
    {
      createMockExecutor: () => ({
        execute: async () => {
          throw canaryErr();
        },
        close: async () => {},
      }),
    }
  );
  assert.equal(protoRes.status, 'FAILED');
  assert.deepEqual(protoRes.warmDispatch.failure, {
    stage: 'warmDispatch',
    code: StageErrorCode.STAGE_ERROR,
  });
  assert.equal(JSON.stringify(protoRes).includes(canary), false);

  const browserState = {
    driverOpts: [],
    launchOpts: [],
    cliSpawns: [],
    nexusNavs: 0,
    baseNavs: 0,
    execCloses: 0,
    browserCloses: 0,
    serverClosed: false,
  };
  const baseDeps = createSyntheticBrowserDeps(browserState);
  const browserRes = await runBrowserStages(
    { coldLaunches: 3, warmSamples: 2, discoverSamples: 2, e2eRuns: 1, timeoutMs: 2000 },
    {
      ...baseDeps,
      createExecutor: () => ({
        execute: async () => {
          throw canaryErr();
        },
        close: async () => {},
      }),
    }
  );
  assert.equal(browserRes.status, 'FAILED');
  assert.ok(browserRes.failureDetail.length > 0);
  for (const detail of browserRes.failureDetail) {
    assert.ok(Object.values(StageErrorCode).includes(detail.code));
    assert.equal('message' in detail, false);
  }
  assert.equal(JSON.stringify(browserRes).includes(canary), false);
});

test('stages CLI --protocol-only runs 2000+ samples and outputs valid JSON', async () => {
  const proc = spawn(process.execPath, [path.join(ROOT, 'bench', 'stages.js'), '--protocol-only'], {
    cwd: ROOT,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let stdout = '';
  let stderr = '';
  proc.stdout.on('data', (d) => {
    stdout += d.toString('utf8');
  });
  proc.stderr.on('data', (d) => {
    stderr += d.toString('utf8');
  });
  const code = await new Promise((resolve) => proc.once('close', resolve));
  assert.equal(code, 0, `stages --protocol-only failed: ${stderr}`);
  const report = JSON.parse(stdout);
  assert.equal(report.environment.protocolOnly, true);
  assert.equal(report.browserStages.status, 'SKIPPED');
  assert.equal(report.protocolStages.status, 'PASSED');
  assert.equal(report.protocolStages.errors, 0);
  assert.equal(report.protocolStages.serialization.roundtrip.samples, 2000);
  assert.equal(report.protocolStages.serialization.roundtrip.p99_9Supported, true);
  assert.equal(report.protocolStages.ipcOverhead.latency.samples, 2000);
  assert.equal(report.protocolStages.warmDispatch.latency.samples, 2000);
});
