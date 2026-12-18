import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { PlaywrightBrowserDriver } from '../src/driver-playwright.js';
import { ErrorCode } from '../src/errors.js';
import { NexusExecutor } from '../src/executor.js';
import { startFixtureServer } from './fixtures/server.js';

const ROOT = process.cwd();
const E2E_RUNTIME = path.join(ROOT, '.nexus', 'runtime', 'e2e-tmp');

function createRealDriver() {
  return new PlaywrightBrowserDriver({
    executablePath: process.env.NEXUS_CHROME_PATH || '/opt/google/chrome/chrome',
    cdpUrl: process.env.NEXUS_CDP_URL || undefined,
    runtimeDir: E2E_RUNTIME,
  });
}

test('real Chrome E2E: discover, fill, submit, wait delayed update, assert, replay, errors, cleanup', async () => {
  const server = await startFixtureServer();
  const driver = createRealDriver();
  const exec = new NexusExecutor(driver);
  let isolatedRoot = null;

  try {
    // 1. Navigate to dynamic local fixture
    const nav = await exec.execute({ id: 'nav-1', op: 'navigate', url: `${server.url}?delay=25`, timeoutMs: 10000 });
    isolatedRoot = driver.sessionDirs?.root || null;
    assert.equal(nav.ok, true, `Chrome navigate failed: ${JSON.stringify(nav.error)}`);

    // 2. Discover interactive elements
    const disc = await exec.execute({ id: 'disc-1', op: 'discover' });
    assert.equal(disc.ok, true);
    const inputEl = disc.result.elements.find((e) => e.id === 'query-input');
    const submitEl = disc.result.elements.find((e) => e.id === 'submit-btn');
    const ephEl = disc.result.elements.find((e) => e.id === 'ephemeral-btn');
    const mutateEl = disc.result.elements.find((e) => e.id === 'mutate-btn');
    assert.ok(inputEl && submitEl && ephEl && mutateEl);

    // 3. Fill + submit + event-driven wait + extract + assert
    const fill = await exec.execute({ id: 'fill-1', op: 'fill', target: inputEl.ref, value: 'nexus-alpha' });
    assert.equal(fill.ok, true);
    assert.equal(fill.result.confirmed, true);

    const click = await exec.execute({ id: 'click-1', op: 'click', target: submitEl.ref });
    assert.equal(click.ok, true);

    const wait = await exec.execute({
      id: 'wait-1',
      op: 'wait',
      event: 'text',
      target: '#result-status',
      text: 'ready',
      timeoutMs: 3000,
    });
    assert.equal(wait.ok, true);

    const ext = await exec.execute({ id: 'ext-1', op: 'extract', target: '#result-value', mode: 'text', maxBytes: 256 });
    assert.equal(ext.ok, true);
    assert.equal(ext.result.text, 'RESULT:nexus-alpha');

    const ass = await exec.execute({ id: 'ass-1', op: 'assert', target: '#result-value', equals: 'RESULT:nexus-alpha' });
    assert.equal(ass.ok, true);

    // 4. Deterministic parameterized replay with second value and 0 model calls
    const replay = await exec.execute({
      id: 'replay-1',
      op: 'replay',
      params: { url: `${server.url}?delay=20`, q: 'nexus-beta' },
      steps: [
        { op: 'navigate', url: '{{url}}' },
        { op: 'discover' },
        { op: 'fill', target: '#query-input', value: '{{q}}' },
        { op: 'click', target: '#submit-btn' },
        { op: 'wait', event: 'text', target: '#result-status', text: 'ready', timeoutMs: 3000 },
        { op: 'assert', target: '#result-value', equals: 'RESULT:{{q}}' },
      ],
    });
    assert.equal(replay.ok, true);
    assert.equal(replay.result.modelCalls, 0);

    // 5. Stale ref detection after rediscovery and DOM mutation
    const disc2 = await exec.execute({ id: 'disc-2', op: 'discover' });
    const input2 = disc2.result.elements.find((e) => e.id === 'query-input');
    const eph2 = disc2.result.elements.find((e) => e.id === 'ephemeral-btn');
    const mut2 = disc2.result.elements.find((e) => e.id === 'mutate-btn');
    assert.notEqual(input2.ref, inputEl.ref);
    const staleRediscover = await exec.execute({ id: 'stale-rediscover', op: 'fill', target: inputEl.ref, value: 'stale' });
    assert.equal(staleRediscover.ok, false);
    assert.equal(staleRediscover.error.code, ErrorCode.STALE_REF);

    await exec.execute({ id: 'mut-1', op: 'click', target: mut2.ref });
    const stale = await exec.execute({ id: 'stale-1', op: 'click', target: eph2.ref });
    assert.equal(stale.ok, false);
    assert.equal(stale.error.code, ErrorCode.STALE_REF);

    // 6. Ambiguous duplicate selector rejection
    const dup = await exec.execute({ id: 'dup-1', op: 'click', target: '.dup-btn' });
    assert.equal(dup.ok, false);
    assert.equal(dup.error.code, ErrorCode.AMBIGUOUS_TARGET);

    // 7. Timeout enforcement
    const to = await exec.execute({
      id: 'to-1',
      op: 'wait',
      event: 'text',
      target: '#result-status',
      text: 'never-appears',
      timeoutMs: 50,
    });
    assert.equal(to.ok, false);
    assert.equal(to.error.code, ErrorCode.TIMEOUT);

    // 8. Aborted batch on failure
    const aborted = await exec.execute({
      id: 'abort-1',
      op: 'replay',
      stopOnFailure: true,
      steps: [
        { op: 'navigate', url: server.url },
        { op: 'assert', target: '#result-status', equals: 'not-idle' },
        { op: 'fill', target: '#query-input', value: 'skipped' },
      ],
    });
    assert.equal(aborted.ok, false);
    assert.equal(aborted.error.details.failedStep, 2);
  } finally {
    await exec.close();
    await server.close();
    if (isolatedRoot) {
      assert.equal(fs.existsSync(isolatedRoot), false);
    }
  }
});

test('real Chrome CLI: malformed JSONL and cleanup on EOF', async () => {
  const cliTmp = path.join(E2E_RUNTIME, 'cli-real');
  fs.mkdirSync(cliTmp, { recursive: true });
  const server = await startFixtureServer();

  try {
    const proc = spawn(
      process.execPath,
      [
        path.join(ROOT, 'bin', 'nexus.js'),
        '--jsonl',
        '--chrome',
        process.env.NEXUS_CHROME_PATH || '/opt/google/chrome/chrome',
        '--runtime-dir',
        cliTmp,
      ],
      { stdio: ['pipe', 'pipe', 'pipe'] }
    );

    proc.stdin.end(
      [
        '{malformed',
        JSON.stringify({ id: 'c1', op: 'navigate', url: server.url, timeoutMs: 8000 }),
      ].join('\n') + '\n'
    );

    let stdout = '';
    proc.stdout.on('data', (d) => { stdout += d.toString(); });
    await new Promise((resolve) => proc.once('close', resolve));

    const responses = stdout.trim().split('\n').filter(Boolean).map((l) => JSON.parse(l));
    assert.equal(responses[0].ok, false);
    assert.equal(responses[0].error.code, ErrorCode.MALFORMED_INPUT);
    assert.equal(responses[1].ok, true, `CLI Chrome navigate failed: ${JSON.stringify(responses[1].error)}`);

    // Regardless of pass/fail, isolated runtime dir must be empty after EOF
    assert.deepEqual(fs.readdirSync(cliTmp), []);
  } finally {
    await server.close();
    fs.rmSync(cliTmp, { recursive: true, force: true });
  }
});
