import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { EventEmitter } from 'node:events';
import fs from 'node:fs';
import path from 'node:path';
import { PassThrough } from 'node:stream';
import test from 'node:test';
import { compactResponse } from '../src/compact.js';
import { MockBrowserDriver } from '../src/driver-mock.js';
import { ErrorCode } from '../src/errors.js';
import { NexusExecutor } from '../src/executor.js';
import {
  buildIsolatedEnv,
  cleanupSessionDir,
  createIsolatedSessionDir,
  resolveChromeExecutable,
} from '../src/isolation.js';
import { computeByteStats, computeLatencyStats } from '../src/metrics.js';
import {
  assessTargetBudgets,
  createPrivateBenchmarkDir,
  isProtocolBenchmarkPassed,
  parseBenchmarkArgs,
  runJsonlProtocolBenchmark,
  runRealBrowserBenchmark,
} from '../bench/benchmark.js';
import { isInertOrDisabled, PlaywrightBrowserDriver } from '../src/driver-playwright.js';
import { parseInteractiveInput, validateCommand } from '../src/protocol.js';
import { parseJsonlScript, substituteParams } from '../src/replay.js';
import { sanitizePageText, validateCdpUrl, validateNavigationUrl } from '../src/security.js';


// INERT-01: driver fill/press guard ka hisaab -- inert self/ancestor,
// inert="false" (boolean attribute), modal dialog ke bahar ka hissa
// (bina attribute), shadow host inert; dialog ke andar ka control aur
// normal control bachein. Fake DOM: asal Chrome proof native ka hai
// (reports/inert-proof.py), ye unit parity pin hai.
test('inert: isInertOrDisabled covers self/ancestor/modal/shadow', () => {
  const doc = (modals = []) => ({
    nodeType: 9,
    querySelectorAll: (sel) => (sel === 'dialog:modal' ? modals : []),
  });
  const el = ({ attrs = {}, parent = null, root = null, disabled = false } = {}) => ({
    disabled,
    parentElement: parent,
    hasAttribute: (n) => n in attrs,
    getAttribute: (n) => (n in attrs ? attrs[n] : null),
    getRootNode: () => root,
    ownerDocument: null,
  });
  const plainDoc = doc();
  const body = el({ root: plainDoc });
  const normal = el({ parent: body, root: plainDoc });
  assert.equal(isInertOrDisabled(normal), false);
  assert.equal(isInertOrDisabled(el({ attrs: { inert: '' }, parent: body, root: plainDoc })), true);
  assert.equal(isInertOrDisabled(el({ attrs: { inert: 'false' }, parent: body, root: plainDoc })), true);
  const wrap = el({ attrs: { inert: '' }, parent: body, root: plainDoc });
  assert.equal(isInertOrDisabled(el({ parent: wrap, root: plainDoc })), true);
  assert.equal(isInertOrDisabled(el({ disabled: true, parent: body, root: plainDoc })), true);
  // Modal: dialog ke andar bacha, bahar inert.
  const dialog = el({ root: null });
  const modalDoc = doc([dialog]);
  dialog.getRootNode = () => modalDoc;
  dialog.contains = (n) => n === dialog || n.parentElement === dialog;
  const inside = el({ parent: dialog, root: modalDoc });
  const outside = el({ parent: el({ root: modalDoc }), root: modalDoc });
  assert.equal(isInertOrDisabled(inside), false);
  assert.equal(isInertOrDisabled(outside), true);
  // Shadow: host inert toh andar ka control inert.
  const host = el({ attrs: { inert: '' }, parent: body, root: plainDoc });
  const shadowRoot = { nodeType: 11, host };
  const shadowBtn = el({ root: shadowRoot });
  assert.equal(isInertOrDisabled(shadowBtn), true);
});

const ROOT = process.cwd();
const TEST_RUNTIME = path.join(ROOT, '.nexus', 'runtime', 'test-tmp');

test('security: validates navigation and loopback-only CDP URLs', () => {
  assert.equal(validateNavigationUrl('https://example.com/a'), 'https://example.com/a');
  assert.equal(validateNavigationUrl('http://127.0.0.1:8080/'), 'http://127.0.0.1:8080/');
  assert.equal(validateNavigationUrl('about:blank'), 'about:blank');

  assert.throws(() => validateNavigationUrl('javascript:alert(1)'), /INVALID_URL|Disallowed/);
  assert.throws(() => validateNavigationUrl('file:///etc/passwd'), /Disallowed/);
  assert.throws(() => validateNavigationUrl('chrome://settings'), /Disallowed/);

  assert.equal(validateCdpUrl('http://127.0.0.1:9222'), 'http://127.0.0.1:9222/');
  assert.equal(validateCdpUrl('ws://localhost:9222/devtools/browser/1'), 'ws://localhost:9222/devtools/browser/1');
  assert.throws(() => validateCdpUrl('http://192.168.1.5:9222'), /loopback/);
  assert.throws(() => validateCdpUrl('http://0.0.0.0:9222'), /loopback/);
});

test('security: sanitizes and bounds untrusted page text', () => {
  const dirty = 'Hello\u0007\u001b world ' + 'x'.repeat(200);
  const out = sanitizePageText(dirty, 32, { collapseWhitespace: true });
  assert.equal(out.untrusted, true);
  assert.equal(out.truncated, true);
  assert.ok(out.bytes <= 32);
  assert.ok(!out.text.includes('\u0007'));
  assert.ok(!out.text.includes('\u001b'));
});

test('metrics: enforces sample thresholds for p50, p95, p99, and p99.9', () => {
  const one = computeLatencyStats([42], 0);
  assert.equal(one.samples, 1);
  assert.equal(one.minMs, 42);
  assert.equal(one.meanMs, 42);
  assert.equal(one.maxMs, 42);
  assert.equal(one.p50Ms, null);
  assert.equal(one.p95Ms, null);
  assert.equal(one.p99Ms, null);
  assert.equal(one.p99_9Ms, null);
  assert.equal(one.p99_9Supported, false);

  const two = computeLatencyStats([10, 20], 0);
  assert.equal(two.p50Ms, 10);
  assert.equal(two.p95Ms, null);
  assert.equal(two.p99Ms, null);
  assert.equal(two.p99_9Ms, null);

  const nineteen = computeLatencyStats(Array.from({ length: 19 }, (_, i) => i + 1), 0);
  assert.equal(nineteen.p50Ms, 10);
  assert.equal(nineteen.p95Ms, null);
  assert.equal(nineteen.p99Ms, null);

  const twenty = computeLatencyStats(Array.from({ length: 20 }, (_, i) => i + 1), 0);
  assert.equal(twenty.p50Ms, 10);
  assert.equal(twenty.p95Ms, 19);
  assert.equal(twenty.p99Ms, null);

  const ninetyNine = computeLatencyStats(Array.from({ length: 99 }, (_, i) => i + 1), 0);
  assert.equal(ninetyNine.p95Ms, 95);
  assert.equal(ninetyNine.p99Ms, null);

  const small = Array.from({ length: 100 }, (_, i) => i + 1);
  const s1 = computeLatencyStats(small, 1);
  assert.equal(s1.samples, 100);
  assert.equal(s1.errors, 1);
  assert.equal(s1.p50Ms, 50);
  assert.equal(s1.p95Ms, 95);
  assert.equal(s1.p99Ms, 99);
  assert.equal(s1.p99_9Supported, false);
  assert.equal(s1.p99_9Ms, null);

  const almostLarge = computeLatencyStats(Array.from({ length: 999 }, (_, i) => i + 1), 0);
  assert.equal(almostLarge.p99Ms, 990);
  assert.equal(almostLarge.p99_9Supported, false);
  assert.equal(almostLarge.p99_9Ms, null);

  const large = Array.from({ length: 1000 }, (_, i) => i + 1);
  const s2 = computeLatencyStats(large, 0);
  assert.equal(s2.p99_9Supported, true);
  assert.equal(s2.p99_9Ms, 999);

  const bSingle = computeByteStats([100], 0);
  assert.equal(bSingle.samples, 1);
  assert.equal(bSingle.p50Bytes, null);
  assert.equal(bSingle.p95Bytes, null);
  assert.equal(bSingle.p99Bytes, null);
  assert.equal(bSingle.p99_9Bytes, null);

  const b1 = computeByteStats([100, 200, 300], 0);
  assert.equal(b1.samples, 3);
  assert.equal(b1.minBytes, 100);
  assert.equal(b1.meanBytes, 200);
  assert.equal(b1.p50Bytes, 200);
  assert.equal(b1.p95Bytes, null);
  assert.equal(b1.p99Bytes, null);
  assert.equal(b1.p99_9Bytes, null);
  assert.equal(b1.p99_9Supported, false);
  assert.equal(b1.maxBytes, 300);
  assert.equal(b1.minMs, undefined);
});

test('isolation: creates private 0700 dirs, isolated env, and cleans up', () => {
  const dirs = createIsolatedSessionDir(TEST_RUNTIME);
  const stat = fs.statSync(dirs.root);
  assert.equal(stat.mode & 0o777, 0o700);
  const env = buildIsolatedEnv(dirs);
  assert.equal(env.HOME, dirs.home);
  assert.equal(env.XDG_CONFIG_HOME, dirs.xdgConfig);
  assert.equal(env.XDG_CACHE_HOME, dirs.xdgCache);
  assert.equal(env.XDG_DATA_HOME, dirs.xdgData);
  assert.equal(cleanupSessionDir(dirs.root), true);
  assert.equal(fs.existsSync(dirs.root), false);

  const chrome = resolveChromeExecutable();
  assert.equal(path.isAbsolute(chrome), true);

  const prevRuntimeEnv = process.env.NEXUS_RUNTIME_DIR;
  delete process.env.NEXUS_RUNTIME_DIR;
  try {
    const defaultDirs = createIsolatedSessionDir();
    assert.equal(path.dirname(defaultDirs.root), path.join(ROOT, '.nexus', 'runtime', 'browser'));
    assert.equal(cleanupSessionDir(defaultDirs.root), true);
  } finally {
    if (prevRuntimeEnv !== undefined) process.env.NEXUS_RUNTIME_DIR = prevRuntimeEnv;
  }
});

test('protocol & replay: interactive parsing, JSONL parsing, and parameter substitution', () => {
  const nav = parseInteractiveInput('open http://127.0.0.1:9000/');
  assert.deepEqual(validateCommand(nav).op, 'navigate');

  const fill = parseInteractiveInput('fill e1 "hello world"');
  assert.equal(fill.target, 'e1');
  assert.equal(fill.value, 'hello world');

  assert.throws(() => parseInteractiveInput('fill e1 "unterminated'), /MALFORMED_INPUT|Unterminated/);
  assert.throws(() => parseJsonlScript('{"op":"ping"}\nnot-json\n'), /Malformed JSON at line 2/);

  const substituted = substituteParams(
    { op: 'fill', target: 'e1', value: 'q={{query}}' },
    { query: 'second-run' }
  );
  assert.equal(substituted.value, 'q=second-run');

  assert.throws(
    () => substituteParams({ op: 'fill', target: 'e1', value: '{{missing}}' }, {}),
    (err) => err.code === ErrorCode.MISSING_PARAM
  );
});

test('executor (mock driver): full workflow, replay, stale refs, duplicates, timeouts, aborted batch', async () => {
  const driver = new MockBrowserDriver({ runtimeDir: TEST_RUNTIME, delayedUpdateMs: 15 });
  const exec = new NexusExecutor(driver);

  try {
    const nav = await exec.execute({ id: '1', op: 'navigate', url: 'http://127.0.0.1:4321/' });
    assert.equal(nav.ok, true);
    assert.equal(nav.modelCalls, 0);

    const disc = await exec.execute({ id: '2', op: 'discover' });
    assert.equal(disc.ok, true);
    const inputEl = disc.result.elements.find((e) => e.id === 'query-input');
    const submitEl = disc.result.elements.find((e) => e.id === 'submit-btn');
    const ephEl = disc.result.elements.find((e) => e.id === 'ephemeral-btn');
    const mutateEl = disc.result.elements.find((e) => e.id === 'mutate-btn');
    assert.ok(inputEl && submitEl && ephEl && mutateEl);

    const fill = await exec.execute({ id: '3', op: 'fill', target: inputEl.ref, value: 'first-val' });
    assert.equal(fill.ok, true);
    assert.equal(fill.result.confirmed, true);
    assert.equal(typeof fill.timing.dispatchMs, 'number');
    assert.equal(typeof fill.timing.confirmMs, 'number');

    const click = await exec.execute({ id: '4', op: 'click', target: submitEl.ref });
    assert.equal(click.ok, true);

    const wait = await exec.execute({
      id: '5',
      op: 'wait',
      event: 'text',
      target: '#result-status',
      text: 'ready',
      timeoutMs: 1000,
    });
    assert.equal(wait.ok, true);

    const ext = await exec.execute({ id: '6', op: 'extract', target: '#result-value', mode: 'text' });
    assert.equal(ext.ok, true);
    assert.equal(ext.result.text, 'RESULT:first-val');

    const ass = await exec.execute({ id: '7', op: 'assert', target: '#result-value', equals: 'RESULT:first-val' });
    assert.equal(ass.ok, true);

    // Deterministic replay with second value and zero model calls
    const replay = await exec.execute({
      id: '8',
      op: 'replay',
      params: { q: 'second-val' },
      steps: [
        { op: 'navigate', url: 'http://127.0.0.1:4321/' },
        { op: 'discover' },
        { op: 'fill', target: '#query-input', value: '{{q}}' },
        { op: 'click', target: '#submit-btn' },
        { op: 'wait', event: 'text', target: '#result-status', text: 'ready', timeoutMs: 1000 },
        { op: 'assert', target: '#result-value', equals: 'RESULT:{{q}}' },
      ],
    });
    assert.equal(replay.ok, true);
    assert.equal(replay.result.modelCalls, 0);
    assert.equal(replay.result.stepsCompleted, 6);

    // Stale ref after DOM removal
    const discBeforeMut = await exec.execute({ id: '9', op: 'discover' });
    const ephBeforeMut = discBeforeMut.result.elements.find((e) => e.id === 'ephemeral-btn');
    assert.ok(ephBeforeMut);
    await exec.execute({ id: '10', op: 'click', target: '#mutate-btn' });
    const stale = await exec.execute({ id: '11', op: 'click', target: ephBeforeMut.ref });
    assert.equal(stale.ok, false);
    assert.equal(stale.error.code, ErrorCode.STALE_REF);

    // Regression: monotonic refs across rediscovery, navigation, and reset (old refs must be STALE_REF)
    const discA = await exec.execute({ id: '9b', op: 'discover' });
    const inputA = discA.result.elements.find((e) => e.id === 'query-input');
    const submitA = discA.result.elements.find((e) => e.id === 'submit-btn');
    assert.ok(inputA && submitA);
    assert.notEqual(inputA.ref, inputEl.ref);

    const discB = await exec.execute({ id: '9c', op: 'discover' });
    const inputB = discB.result.elements.find((e) => e.id === 'query-input');
    assert.ok(inputB);
    assert.ok(Number(inputB.ref.slice(1)) > Number(submitA.ref.slice(1)));

    const oldFill = await exec.execute({ id: '9d', op: 'fill', target: inputA.ref, value: 'should-fail' });
    assert.equal(oldFill.ok, false);
    assert.equal(oldFill.error.code, ErrorCode.STALE_REF);
    const oldClick = await exec.execute({ id: '9e', op: 'click', target: submitA.ref });
    assert.equal(oldClick.ok, false);
    assert.equal(oldClick.error.code, ErrorCode.STALE_REF);

    const afterNav = await exec.execute({ id: '9f', op: 'navigate', url: 'http://127.0.0.1:4321/' });
    assert.equal(afterNav.ok, true);
    const staleAfterNav = await exec.execute({ id: '9g', op: 'fill', target: inputB.ref, value: 'stale' });
    assert.equal(staleAfterNav.ok, false);
    assert.equal(staleAfterNav.error.code, ErrorCode.STALE_REF);

    const discC = await exec.execute({ id: '9h', op: 'discover' });
    const inputC = discC.result.elements.find((e) => e.id === 'query-input');
    assert.ok(Number(inputC.ref.slice(1)) > Number(inputB.ref.slice(1)));

    await exec.execute({ id: '9i', op: 'reset' });
    const staleAfterReset = await exec.execute({ id: '9j', op: 'fill', target: inputC.ref, value: 'stale' });
    assert.equal(staleAfterReset.ok, false);
    assert.equal(staleAfterReset.error.code, ErrorCode.STALE_REF);
    await exec.execute({ id: '9k', op: 'navigate', url: 'http://127.0.0.1:4321/' });
    const discD = await exec.execute({ id: '9l', op: 'discover' });
    const inputD = discD.result.elements.find((e) => e.id === 'query-input');
    assert.ok(Number(inputD.ref.slice(1)) > Number(inputC.ref.slice(1)));

    const unknownRef = await exec.execute({ id: '9m', op: 'click', target: 'e999999' });
    assert.equal(unknownRef.ok, false);
    assert.equal(unknownRef.error.code, ErrorCode.UNKNOWN_REF);
    const zeroRef = await exec.execute({ id: '9n', op: 'click', target: 'e0' });
    assert.equal(zeroRef.ok, false);
    assert.equal(zeroRef.error.code, ErrorCode.UNKNOWN_REF);

    // Ambiguous duplicate selector
    const dup = await exec.execute({ id: '12', op: 'click', target: '.dup-btn' });
    assert.equal(dup.ok, false);
    assert.equal(dup.error.code, ErrorCode.AMBIGUOUS_TARGET);

    // Event-driven wait timeout
    const to = await exec.execute({
      id: '13',
      op: 'wait',
      event: 'text',
      target: '#result-status',
      text: 'never-happens',
      timeoutMs: 30,
    });
    assert.equal(to.ok, false);
    assert.equal(to.error.code, ErrorCode.TIMEOUT);

    // Aborted batch replay on failure (must stop before later step)
    const aborted = await exec.execute({
      id: '14',
      op: 'replay',
      params: {},
      stopOnFailure: true,
      steps: [
        { op: 'navigate', url: 'http://127.0.0.1:4321/' },
        { op: 'assert', target: '#result-status', equals: 'wrong-status' },
        { op: 'fill', target: '#query-input', value: 'should-not-run' },
      ],
    });
    assert.equal(aborted.ok, false);
    assert.equal(aborted.error.code, ErrorCode.ASSERTION_FAILED);
    assert.equal(aborted.error.details.failedStep, 2);
    assert.equal(aborted.error.details.completedSteps, 1);
  } finally {
    const isolatedRoot = driver.sessionDirs?.root;
    await exec.close();
    if (isolatedRoot) {
      assert.equal(fs.existsSync(isolatedRoot), false);
    }
  }
});

test('CLI (mock mode): JSONL stream, malformed input, and EOF temp-dir cleanup', async () => {
  const cliRuntime = path.join(TEST_RUNTIME, 'cli-eof');
  fs.mkdirSync(cliRuntime, { recursive: true });

  const proc = spawn(process.execPath, [path.join(ROOT, 'bin', 'nexus.js'), '--jsonl', '--mock', '--runtime-dir', cliRuntime], {
    stdio: ['pipe', 'pipe', 'pipe'],
  });

  const input = [
    JSON.stringify({ id: 'a1', op: 'ping' }),
    '{bad json line',
    JSON.stringify({ id: 'a2', op: 'navigate', url: 'http://127.0.0.1:9999/' }),
  ].join('\n') + '\n';

  proc.stdin.end(input);

  let stdout = '';
  let stderr = '';
  proc.stdout.on('data', (d) => { stdout += d.toString(); });
  proc.stderr.on('data', (d) => { stderr += d.toString(); });

  const exitCode = await new Promise((resolve) => proc.once('close', resolve));
  assert.equal(exitCode, 0, `stderr was: ${stderr}`);

  const lines = stdout.trim().split('\n').map((l) => JSON.parse(l));
  assert.equal(lines.length, 3);
  assert.equal(lines[0].ok, true);
  assert.equal(lines[1].ok, false);
  assert.equal(lines[1].error.code, ErrorCode.MALFORMED_INPUT);
  assert.equal(lines[2].ok, true);

  // Verify isolated session dir created during navigate was cleaned up on stdin EOF
  const remaining = fs.readdirSync(cliRuntime);
  assert.deepEqual(remaining, []);
  fs.rmSync(cliRuntime, { recursive: true, force: true });
});

test('CLI (mock mode): interactive REPL commands and SIGINT cleanup', async () => {
  const replRuntime = path.join(TEST_RUNTIME, 'cli-repl');
  fs.mkdirSync(replRuntime, { recursive: true });

  const proc = spawn(
    process.execPath,
    [path.join(ROOT, 'bin', 'nexus.js'), '--interactive', '--mock', '--runtime-dir', replRuntime],
    { stdio: ['pipe', 'pipe', 'pipe'] }
  );

  let stdout = '';
  proc.stdout.on('data', (d) => { stdout += d.toString(); });

  proc.stdin.write('open http://127.0.0.1:7777/\n');
  proc.stdin.write('discover\n');
  proc.stdin.write('fill e1 "repl-val"\n');
  proc.stdin.write('exit\n');
  proc.stdin.end();

  const exitCode = await new Promise((resolve) => proc.once('close', resolve));
  assert.equal(exitCode, 0);
  const jsonLines = stdout
    .split('\n')
    .map((l) => l.replace(/^nexus>\s*/g, '').trim())
    .filter((l) => l.startsWith('{'))
    .map((l) => JSON.parse(l));
  assert.equal(jsonLines.length, 4);
  assert.equal(jsonLines[0].op, 'navigate');
  assert.equal(jsonLines[2].result.confirmed, true);
  assert.equal(jsonLines[3].op, 'exit');
  assert.deepEqual(fs.readdirSync(replRuntime), []);

  // Test SIGINT cleanup on an active session
  const sigProc = spawn(
    process.execPath,
    [path.join(ROOT, 'bin', 'nexus.js'), '--jsonl', '--mock', '--runtime-dir', replRuntime],
    { stdio: ['pipe', 'pipe', 'pipe'] }
  );
  await new Promise((resolve) => {
    const onData = (d) => {
      if (d.toString().includes('"navigate"')) {
        sigProc.stdout.off('data', onData);
        resolve();
      }
    };
    sigProc.stdout.on('data', onData);
    sigProc.stdin.write(`${JSON.stringify({ id: 's1', op: 'navigate', url: 'http://127.0.0.1:7777/' })}\n`);
  });
  assert.equal(fs.readdirSync(replRuntime).length, 1);
  sigProc.kill('SIGINT');
  await new Promise((resolve) => sigProc.once('close', resolve));
  assert.deepEqual(fs.readdirSync(replRuntime), []);
  fs.rmSync(replRuntime, { recursive: true, force: true });
});

test('PlaywrightBrowserDriver: monotonic refs across rediscovery/navigation/reset and sandbox metadata', async () => {
  const driver = new PlaywrightBrowserDriver({ runtimeDir: TEST_RUNTIME });
  assert.equal(driver.getInfo().chromiumSandbox, true);

  let clickCount = 0;
  let currentUrl = 'http://127.0.0.1:4321/';
  const makeFakeHandle = (id) => ({
    asElement() { return this; },
    async evaluate(fn) {
      if (fn.toString().includes('isConnected')) return true;
      return true;
    },
    async click() { clickCount += 1; },
    async dispose() {},
  });

  driver.page = {
    isClosed: () => false,
    url: () => currentUrl,
    title: async () => 'Stub Page',
    goto: async (url) => {
      currentUrl = url;
      return { status: () => 200 };
    },
    evaluateHandle: async () => ({
      evaluate: async (fn) => {
        if (fn.toString().includes('arr.length > maxItems')) return false;
        return [
          { tag: 'input', type: 'text', role: 'textbox', id: 'query-input', name: 'Query', valuePreview: '', disabled: false },
          { tag: 'button', type: 'submit', role: 'button', id: 'submit-btn', name: 'Submit', valuePreview: '', disabled: false },
        ];
      },
      getProperties: async () => new Map([
        ['0', makeFakeHandle('query-input')],
        ['1', makeFakeHandle('submit-btn')],
      ]),
      dispose: async () => {},
    }),
  };

  const exec = new NexusExecutor(driver);
  const d1 = await exec.execute({ id: 'pw-d1', op: 'discover' });
  assert.equal(d1.ok, true);
  assert.deepEqual(d1.result.elements.map((e) => e.ref), ['e1', 'e2']);

  const d2 = await exec.execute({ id: 'pw-d2', op: 'discover' });
  assert.equal(d2.ok, true);
  assert.deepEqual(d2.result.elements.map((e) => e.ref), ['e3', 'e4']);

  const staleOld = await exec.execute({ id: 'pw-stale-1', op: 'click', target: 'e1' });
  assert.equal(staleOld.ok, false);
  assert.equal(staleOld.error.code, ErrorCode.STALE_REF);
  assert.equal(clickCount, 0);

  const validClick = await exec.execute({ id: 'pw-ok', op: 'click', target: 'e4' });
  assert.equal(validClick.ok, true);
  assert.equal(clickCount, 1);

  await exec.execute({ id: 'pw-nav', op: 'navigate', url: 'http://127.0.0.1:4321/next' });
  const staleAfterNav = await exec.execute({ id: 'pw-stale-2', op: 'click', target: 'e4' });
  assert.equal(staleAfterNav.ok, false);
  assert.equal(staleAfterNav.error.code, ErrorCode.STALE_REF);

  const d3 = await exec.execute({ id: 'pw-d3', op: 'discover' });
  assert.deepEqual(d3.result.elements.map((e) => e.ref), ['e5', 'e6']);

  await exec.execute({ id: 'pw-reset', op: 'reset' });
  const staleAfterReset = await exec.execute({ id: 'pw-stale-3', op: 'click', target: 'e5' });
  assert.equal(staleAfterReset.ok, false);
  assert.equal(staleAfterReset.error.code, ErrorCode.STALE_REF);

  const d4 = await exec.execute({ id: 'pw-d4', op: 'discover' });
  assert.deepEqual(d4.result.elements.map((e) => e.ref), ['e7', 'e8']);

  const unknown = await exec.execute({ id: 'pw-unk', op: 'click', target: 'e999' });
  assert.equal(unknown.ok, false);
  assert.equal(unknown.error.code, ErrorCode.UNKNOWN_REF);
});

async function runCli(args, stdinText = null) {
  const proc = spawn(process.execPath, [path.join(ROOT, 'bin', 'nexus.js'), ...args], {
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  let stdout = '';
  let stderr = '';
  proc.stdout.on('data', (d) => { stdout += d.toString(); });
  proc.stderr.on('data', (d) => { stderr += d.toString(); });
  if (stdinText !== null) {
    proc.stdin.end(stdinText);
  } else {
    proc.stdin.end();
  }
  const exitCode = await new Promise((resolve) => proc.once('close', resolve));
  return { exitCode, stdout, stderr };
}

test('compactResponse: preserves actionable fields, untrusted flags, and replay stopOnFailure=false failures', async () => {
  const driver = new MockBrowserDriver({ runtimeDir: TEST_RUNTIME, delayedUpdateMs: 10 });
  const exec = new NexusExecutor(driver);

  try {
    const ping = compactResponse(await exec.execute({ id: 'p1', op: 'ping' }));
    assert.deepEqual(ping, { ok: true, id: 'p1', op: 'ping', modelCalls: 0, result: { pong: true } });

    const replay = await exec.execute({
      id: 'r-partial',
      op: 'replay',
      stopOnFailure: false,
      params: { q: 'compact-val' },
      steps: [
        { id: 's1', op: 'navigate', url: 'http://127.0.0.1:4321/' },
        { id: 's2', op: 'discover' },
        { id: 's3', op: 'fill', target: '#query-input', value: '{{q}}' },
        { id: 's4', op: 'click', target: '#submit-btn' },
        { id: 's5', op: 'wait', event: 'text', target: '#result-status', text: 'ready', timeoutMs: 1000 },
        { id: 's6', op: 'extract', target: '#result-value', mode: 'text' },
        { id: 's7', op: 'assert', target: '#result-value', equals: 'WRONG-VALUE' },
        { id: 's8', op: 'fill', target: '#query-input', value: '{{missing_param}}' },
      ],
    });

    // Normal output remains unchanged with timing and full step state.
    assert.equal(replay.ok, true);
    assert.equal(typeof replay.timing.totalMs, 'number');
    assert.equal(replay.result.steps.length, 8);

    const compact = compactResponse(replay);
    assert.equal(compact.ok, true);
    assert.equal(compact.id, 'r-partial');
    assert.equal(compact.op, 'replay');
    assert.equal(compact.modelCalls, 0);
    assert.equal(compact.timing, undefined);
    assert.equal(compact.result.steps, undefined);
    assert.equal(compact.result.stepsTotal, 8);
    assert.equal(compact.result.stepsCompleted, 8);
    assert.deepEqual(compact.result.extractions, [
      {
        step: 6,
        id: 's6',
        result: {
          mode: 'text',
          text: 'RESULT:compact-val',
          untrusted: true,
        },
      },
    ]);
    assert.equal(compact.result.failures.length, 2);
    assert.equal(compact.result.failures[0].step, 7);
    assert.equal(compact.result.failures[0].id, 's7');
    assert.equal(compact.result.failures[0].op, 'assert');
    assert.equal(compact.result.failures[0].ok, false);
    assert.equal(compact.result.failures[0].error.code, ErrorCode.ASSERTION_FAILED);
    assert.equal(compact.result.failures[1].step, 8);
    assert.equal(compact.result.failures[1].ok, false);
    assert.equal(compact.result.failures[1].error.code, ErrorCode.MISSING_PARAM);
  } finally {
    await exec.close();
  }
});

test('CLI (mock mode): JSONL normal vs --compact including malformed JSON', async () => {
  const cliRuntimeNormal = path.join(TEST_RUNTIME, 'cli-compact-normal');
  const cliRuntimeCompact = path.join(TEST_RUNTIME, 'cli-compact-on');
  fs.mkdirSync(cliRuntimeNormal, { recursive: true });
  fs.mkdirSync(cliRuntimeCompact, { recursive: true });

  const script = [
    JSON.stringify({ id: 'j1', op: 'ping' }),
    '{malformed-json',
    JSON.stringify({ id: 'j2', op: 'navigate', url: 'http://127.0.0.1:4321/' }),
    JSON.stringify({ id: 'j3', op: 'discover' }),
    JSON.stringify({ id: 'j4', op: 'fill', target: 'e1', value: 'beta-7' }),
    JSON.stringify({ id: 'j5', op: 'click', target: 'e2' }),
    JSON.stringify({ id: 'j6', op: 'wait', event: 'text', target: '#result-status', text: 'ready', timeoutMs: 1000 }),
    JSON.stringify({ id: 'j7', op: 'extract', target: '#result-value', mode: 'text' }),
    JSON.stringify({ id: 'j8', op: 'assert', target: '#result-value', equals: 'RESULT:beta-7' }),
    JSON.stringify({ id: 'j9', op: 'click', target: 'e9999' }),
  ].join('\n') + '\n';

  try {
    const normalRun = await runCli(['--jsonl', '--mock', '--runtime-dir', cliRuntimeNormal], script);
    const compactRun = await runCli(['--jsonl', '--mock', '--compact', '--runtime-dir', cliRuntimeCompact], script);

    assert.equal(normalRun.exitCode, 0, normalRun.stderr);
    assert.equal(compactRun.exitCode, 0, compactRun.stderr);

    const normalLines = normalRun.stdout.trim().split('\n').map((l) => JSON.parse(l));
    const compactLines = compactRun.stdout.trim().split('\n').map((l) => JSON.parse(l));
    assert.equal(normalLines.length, 10);
    assert.equal(compactLines.length, 10);

    // Normal output preserves timing and verbose metadata.
    assert.equal(typeof normalLines[0].timing.totalMs, 'number');
    assert.equal(typeof normalLines[3].result.epoch, 'number');
    assert.equal(typeof normalLines[7].result.bytes, 'number');

    // Compact output removes timing and verbose metadata, preserves IDs/flags/errors.
    for (const line of compactLines) {
      assert.equal(line.timing, undefined);
      assert.equal(line.modelCalls, 0);
    }

    assert.deepEqual(compactLines[0], { ok: true, id: 'j1', op: 'ping', modelCalls: 0, result: { pong: true } });

    assert.equal(compactLines[1].ok, false);
    assert.equal(compactLines[1].id, null);
    assert.equal(compactLines[1].op, null);
    assert.equal(compactLines[1].error.code, ErrorCode.MALFORMED_INPUT);

    assert.equal(compactLines[2].id, 'j2');
    assert.equal(compactLines[2].result.epoch, undefined);
    assert.equal(compactLines[2].result.title.untrusted, true);
    assert.equal(compactLines[2].result.title.bytes, undefined);

    assert.equal(compactLines[3].id, 'j3');
    assert.equal(compactLines[3].result.epoch, undefined);
    assert.equal(compactLines[3].result.elements[0].ref, 'e1');
    assert.equal(compactLines[3].result.elements[0].label.untrusted, true);
    assert.equal(compactLines[3].result.elements[0].label.bytes, undefined);
    assert.equal(compactLines[3].result.elements[0].valuePreview, undefined);

    assert.deepEqual(compactLines[4], {
      ok: true,
      id: 'j4',
      op: 'fill',
      modelCalls: 0,
      result: { filled: true, confirmed: true },
    });
    assert.deepEqual(compactLines[5], {
      ok: true,
      id: 'j5',
      op: 'click',
      modelCalls: 0,
      result: { clicked: true, stillConnected: true },
    });
    assert.deepEqual(compactLines[6], {
      ok: true,
      id: 'j6',
      op: 'wait',
      modelCalls: 0,
      result: { waited: 'text', satisfied: true },
    });
    assert.deepEqual(compactLines[7], {
      ok: true,
      id: 'j7',
      op: 'extract',
      modelCalls: 0,
      result: { mode: 'text', text: 'RESULT:beta-7', untrusted: true },
    });
    assert.deepEqual(compactLines[8], {
      ok: true,
      id: 'j8',
      op: 'assert',
      modelCalls: 0,
      result: { passed: true, visible: true },
    });

    assert.equal(compactLines[9].ok, false);
    assert.equal(compactLines[9].id, 'j9');
    assert.equal(compactLines[9].error.code, ErrorCode.UNKNOWN_REF);
    assert.equal(compactLines[9].error.details.ref, 'e9999');

    assert.ok(Buffer.byteLength(compactRun.stdout, 'utf8') < Buffer.byteLength(normalRun.stdout, 'utf8'));
    assert.deepEqual(fs.readdirSync(cliRuntimeNormal), []);
    assert.deepEqual(fs.readdirSync(cliRuntimeCompact), []);
  } finally {
    fs.rmSync(cliRuntimeNormal, { recursive: true, force: true });
    fs.rmSync(cliRuntimeCompact, { recursive: true, force: true });
  }
});

test('CLI (mock mode): replay success and failure normal vs --compact', async () => {
  const replayRuntime = path.join(TEST_RUNTIME, 'cli-replay-compact');
  fs.mkdirSync(replayRuntime, { recursive: true });
  const failScriptPath = path.join(replayRuntime, 'fail-replay.jsonl');

  try {
    const normalReplay = await runCli([
      'replay',
      path.join(ROOT, 'examples', 'search-replay.jsonl'),
      '--params-file',
      path.join(ROOT, 'examples', 'params.json'),
      '--mock',
      '--runtime-dir',
      replayRuntime,
    ]);
    const compactReplay = await runCli([
      'replay',
      path.join(ROOT, 'examples', 'search-replay.jsonl'),
      '--params-file',
      path.join(ROOT, 'examples', 'params.json'),
      '--mock',
      '--compact',
      '--runtime-dir',
      replayRuntime,
    ]);

    assert.equal(normalReplay.exitCode, 0, normalReplay.stderr);
    assert.equal(compactReplay.exitCode, 0, compactReplay.stderr);

    const normalObj = JSON.parse(normalReplay.stdout);
    const compactObj = JSON.parse(compactReplay.stdout);

    assert.equal(normalObj.ok, true);
    assert.equal(typeof normalObj.timing.totalMs, 'number');
    assert.equal(normalObj.result.steps.length, 11);

    assert.deepEqual(compactObj, {
      ok: true,
      id: 'replay',
      op: 'replay',
      modelCalls: 0,
      result: {
        stepsTotal: 11,
        stepsCompleted: 11,
        extractions: [
          {
            step: 9,
            id: 'r6',
            result: {
              mode: 'text',
              text: 'RESULT:alpha-42',
              untrusted: true,
            },
          },
        ],
      },
    });
    assert.ok(Buffer.byteLength(compactReplay.stdout, 'utf8') < Buffer.byteLength(normalReplay.stdout, 'utf8'));

    fs.writeFileSync(
      failScriptPath,
      [
        JSON.stringify({ id: 'f1', op: 'navigate', url: 'http://127.0.0.1:4321/' }),
        JSON.stringify({ id: 'f2', op: 'assert', target: '#result-status', equals: 'not-idle' }),
        JSON.stringify({ id: 'f3', op: 'extract', target: '#result-value', mode: 'text' }),
      ].join('\n') + '\n',
      'utf8'
    );

    const failedCompact = await runCli([
      'replay',
      failScriptPath,
      '--mock',
      '--compact',
      '--runtime-dir',
      replayRuntime,
    ]);
    assert.equal(failedCompact.exitCode, 1);
    const failedObj = JSON.parse(failedCompact.stdout);
    assert.equal(failedObj.ok, false);
    assert.equal(failedObj.id, 'replay');
    assert.equal(failedObj.op, 'replay');
    assert.equal(failedObj.modelCalls, 0);
    assert.equal(failedObj.timing, undefined);
    assert.equal(failedObj.error.code, ErrorCode.ASSERTION_FAILED);
    assert.equal(failedObj.error.details.failedStep, 2);
    assert.equal(failedObj.error.details.completedSteps, 1);
    assert.equal(failedObj.error.details.op, 'assert');
    assert.equal(failedObj.error.details.cause, undefined);
  } finally {
    fs.rmSync(replayRuntime, { recursive: true, force: true });
  }
});

test('benchmark: assessTargetBudgets never passes with errors or zero samples', () => {
  const zeroSamples = computeLatencyStats([], 0);
  const lowLatencyWithError = computeLatencyStats([1, 2, 3], 1);
  const slowSamples = computeLatencyStats([60, 70, 80], 0);
  const goodExtract = computeLatencyStats([2, 3, 4], 0);
  const goodFill = computeLatencyStats([10, 15, 20], 0);

  assert.deepEqual(assessTargetBudgets(zeroSamples, zeroSamples), {
    smallExtractionP50Within1to10ms: false,
    simpleFormFillP50Within5to50ms: false,
  });

  assert.deepEqual(assessTargetBudgets(lowLatencyWithError, lowLatencyWithError), {
    smallExtractionP50Within1to10ms: false,
    simpleFormFillP50Within5to50ms: false,
  });

  assert.deepEqual(assessTargetBudgets(slowSamples, slowSamples), {
    smallExtractionP50Within1to10ms: false,
    simpleFormFillP50Within5to50ms: false,
  });

  assert.deepEqual(assessTargetBudgets(goodExtract, lowLatencyWithError), {
    smallExtractionP50Within1to10ms: true,
    simpleFormFillP50Within5to50ms: false,
  });

  assert.deepEqual(assessTargetBudgets(goodExtract, goodFill), {
    smallExtractionP50Within1to10ms: true,
    simpleFormFillP50Within5to50ms: true,
  });

  const singleExtract = computeLatencyStats([2], 0);
  const singleFill = computeLatencyStats([10], 0);
  assert.deepEqual(assessTargetBudgets(singleExtract, singleFill), {
    smallExtractionP50Within1to10ms: false,
    simpleFormFillP50Within5to50ms: false,
  });

  assert.deepEqual(
    assessTargetBudgets({ samples: 3, errors: 0 }, { samples: 3, errors: 0, p50Ms: NaN }),
    {
      smallExtractionP50Within1to10ms: false,
      simpleFormFillP50Within5to50ms: false,
    }
  );
});

test('benchmark: synthetic real-browser error accounting, comparable ops, and partial failure status', async () => {
  const makeSyntheticDeps = (opts = {}) => {
    const events = [];
    let fillCount = 0;
    let extractCount = 0;
    let baseFillCount = 0;
    let baseExtractCount = 0;

    const fakeServer = async () => ({
      url: 'http://127.0.0.1:43210/',
      port: 43210,
      close: async () => {},
    });

    const loadPlaywright = async () => {
      events.push('loadPlaywright');
      return {
        chromium: {
          launch: async () => {
            events.push('baseline:launch');
            let lastInput = '';
            return {
              newContext: async () => ({
                newPage: async () => ({
                  goto: async (url, gotoOpts) => {
                    events.push(`baseline:goto:${gotoOpts?.waitUntil}`);
                  },
                  title: async () => {
                    events.push('baseline:title');
                    return 'Fixture';
                  },
                  fill: async (selector, value) => {
                    baseFillCount += 1;
                    events.push(`baseline:fill:${selector}`);
                    if (opts.failBaselineFillAt === baseFillCount) {
                      throw new Error('synthetic baseline fill failure');
                    }
                    lastInput = opts.mismatchBaselineFillAt === baseFillCount ? 'wrong' : value;
                  },
                  inputValue: async (selector) => {
                    events.push(`baseline:inputValue:${selector}`);
                    return lastInput;
                  },
                  textContent: async (selector) => {
                    baseExtractCount += 1;
                    events.push(`baseline:textContent:${selector}`);
                    if (opts.failBaselineExtractAt === baseExtractCount) {
                      return 'busy';
                    }
                    return 'idle';
                  },
                }),
                close: async () => {},
              }),
              close: async () => {},
            };
          },
        },
      };
    };

    const createDriver = () => ({
      close: async () => {},
    });

    const createExecutor = () => ({
      execute: async (cmd) => {
        events.push(`nexus:${cmd.op}:${typeof cmd.target === 'string' ? cmd.target : ''}`);
        if (cmd.op === 'navigate') {
          events.push(`nexus:domcontentloaded:${cmd.waitUntil || 'unset'}`);
          return { ok: true, id: cmd.id, op: 'navigate', result: { url: cmd.url, title: 'Fixture' }, modelCalls: 0, timing: { totalMs: 5, dispatchMs: 4, confirmMs: 1 } };
        }
        if (cmd.op === 'fill') {
          fillCount += 1;
          if (opts.failNexusFillAt === fillCount) {
            return { ok: false, id: cmd.id, op: 'fill', error: { code: 'ASSERTION_FAILED', message: 'synthetic fill fail' }, modelCalls: 0, timing: { totalMs: 2, dispatchMs: null, confirmMs: null } };
          }
          const confirmed = opts.unconfirmedNexusFillAt !== fillCount;
          return { ok: true, id: cmd.id, op: 'fill', result: { filled: true, confirmed, length: cmd.value.length }, modelCalls: 0, timing: { totalMs: 3, dispatchMs: 2, confirmMs: 1 } };
        }
        if (cmd.op === 'extract') {
          extractCount += 1;
          if (opts.failNexusExtractAt === extractCount) {
            return { ok: false, id: cmd.id, op: 'extract', error: { code: 'TARGET_NOT_FOUND', message: 'synthetic extract fail' }, modelCalls: 0, timing: { totalMs: 1, dispatchMs: null, confirmMs: null } };
          }
          const text = opts.wrongNexusExtractAt === extractCount ? 'pending' : 'idle';
          return { ok: true, id: cmd.id, op: 'extract', result: { mode: 'text', text, untrusted: true }, modelCalls: 0, timing: { totalMs: 1.5, dispatchMs: 1, confirmMs: 0.5 } };
        }
        throw new Error(`Unexpected op in benchmark: ${cmd.op}`);
      },
      close: async () => {},
    });

    const runtimeDir = path.join(TEST_RUNTIME, 'bench-synth');
    return {
      events,
      deps: {
        startFixtureServer: fakeServer,
        resolveChromeExecutable: () => '/usr/bin/synthetic-chrome',
        loadPlaywright,
        createDriver,
        createExecutor,
        runtimeDir,
      },
    };
  };

  try {
    // 1. Passing synthetic run: verifies load order, same selectors, confirmed fills, idle extraction
    {
      const { events, deps } = makeSyntheticDeps();
      const res = await runRealBrowserBenchmark(3, deps);
      assert.equal(res.status, 'PASSED');
      assert.equal(res.nexus.errors, 0);
      assert.equal(res.baselinePlaywrightCore.errors, 0);
      assert.equal(res.nexus.fill.total.samples, 3);
      assert.equal(res.nexus.fill.total.errors, 0);
      assert.equal(res.nexus.extract.total.samples, 3);
      assert.equal(res.nexus.extract.total.errors, 0);
      assert.deepEqual(res.nexus.targetAssessment, {
        smallExtractionP50Within1to10ms: true,
        simpleFormFillP50Within5to50ms: true,
      });
      assert.equal(events[0], 'loadPlaywright');
      assert.ok(events.includes('nexus:domcontentloaded:domcontentloaded'));
      assert.ok(events.includes('nexus:fill:#query-input'));
      assert.ok(!events.some((e) => e.startsWith('nexus:discover')));
      const baseGotoIdx = events.indexOf('baseline:goto:domcontentloaded');
      const baseTitleIdx = events.indexOf('baseline:title');
      const baseFillIdx = events.indexOf('baseline:fill:#query-input');
      assert.ok(baseGotoIdx !== -1);
      assert.ok(baseTitleIdx > baseGotoIdx);
      assert.ok(baseFillIdx > baseTitleIdx);
      assert.ok(events.includes('baseline:inputValue:#query-input'));
      assert.ok(events.includes('baseline:textContent:#result-status'));
    }

    // 2. Nexus fill error must NOT leak into extract errors, must fail fill budget, and must NOT be PASSED
    {
      const { deps } = makeSyntheticDeps({ failNexusFillAt: 2 });
      const res = await runRealBrowserBenchmark(3, deps);
      assert.equal(res.status, 'PARTIAL_NEXUS_FAILED');
      assert.equal(res.nexus.errors, 1);
      assert.equal(res.nexus.fill.total.samples, 2);
      assert.equal(res.nexus.fill.total.errors, 1);
      assert.equal(res.nexus.extract.total.samples, 3);
      assert.equal(res.nexus.extract.total.errors, 0);
      assert.deepEqual(res.nexus.targetAssessment, {
        smallExtractionP50Within1to10ms: true,
        simpleFormFillP50Within5to50ms: false,
      });
    }

    // 3. Nexus extract returning non-idle text counts as extract error only and fails extract budget
    {
      const { deps } = makeSyntheticDeps({ wrongNexusExtractAt: 1 });
      const res = await runRealBrowserBenchmark(3, deps);
      assert.equal(res.status, 'PARTIAL_NEXUS_FAILED');
      assert.equal(res.nexus.errors, 1);
      assert.equal(res.nexus.fill.total.samples, 3);
      assert.equal(res.nexus.fill.total.errors, 0);
      assert.equal(res.nexus.extract.total.samples, 2);
      assert.equal(res.nexus.extract.total.errors, 1);
      assert.deepEqual(res.nexus.targetAssessment, {
        smallExtractionP50Within1to10ms: false,
        simpleFormFillP50Within5to50ms: true,
      });
    }

    // 4. Baseline fill confirmation mismatch counts as baseline fill error only and fails overall status
    {
      const { deps } = makeSyntheticDeps({ mismatchBaselineFillAt: 1 });
      const res = await runRealBrowserBenchmark(3, deps);
      assert.equal(res.status, 'PARTIAL_BASELINE_FAILED');
      assert.equal(res.baselinePlaywrightCore.errors, 1);
      assert.equal(res.baselinePlaywrightCore.fill.samples, 2);
      assert.equal(res.baselinePlaywrightCore.fill.errors, 1);
      assert.equal(res.baselinePlaywrightCore.extract.samples, 3);
      assert.equal(res.baselinePlaywrightCore.extract.errors, 0);
    }

    // 5. Zero samples must never pass budgets or overall status
    {
      const { deps } = makeSyntheticDeps();
      const res = await runRealBrowserBenchmark(0, deps);
      assert.equal(res.status, 'FAILED');
      assert.deepEqual(res.nexus.targetAssessment, {
        smallExtractionP50Within1to10ms: false,
        simpleFormFillP50Within5to50ms: false,
      });
    }

    // 6. Baseline CDP failureDetail must use generic message and never echo raw CDP credentials
    {
      const { deps } = makeSyntheticDeps();
      const secretCdp = 'ws://canary-user:canary-pass@127.0.0.1:59997/devtools/browser/canary-uuid?token=canary-tok';
      const res = await runRealBrowserBenchmark(2, {
        ...deps,
        cdpUrl: secretCdp,
        loadPlaywright: async () => ({
          chromium: {
            connectOverCDP: async (url) => {
              throw new Error(`connectOverCDP failed for ${url}`);
            },
          },
        }),
      });
      assert.equal(res.status, 'PARTIAL_BASELINE_FAILED');
      assert.equal(res.failureDetail?.stage, 'baseline-playwright-core');
      assert.equal(res.failureDetail?.message, 'Baseline CDP connection or run failed');
      const serialized = JSON.stringify(res.failureDetail);
      for (const secret of ['canary-user', 'canary-pass', 'canary-uuid', 'canary-tok']) {
        assert.ok(!serialized.includes(secret), `failureDetail leaked ${secret}`);
      }
    }
  } finally {
    fs.rmSync(path.join(TEST_RUNTIME, 'bench-synth'), { recursive: true, force: true });
  }
});

test('benchmark CLI: --protocol-only succeeds without Chrome and failed real run exits nonzero with JSON', async () => {
  assert.deepEqual(parseBenchmarkArgs([]), { protocolOnly: false });
  assert.deepEqual(parseBenchmarkArgs(['--protocol-only']), { protocolOnly: true });
  assert.throws(() => parseBenchmarkArgs(['--unknown-flag']), /Unknown benchmark argument/);

  const runBenchCli = (args, envOverrides = {}) =>
    new Promise((resolve) => {
      const proc = spawn(process.execPath, [path.join(ROOT, 'bench', 'benchmark.js'), ...args], {
        stdio: ['ignore', 'pipe', 'pipe'],
        env: { ...process.env, ...envOverrides },
      });
      let stdout = '';
      let stderr = '';
      proc.stdout.on('data', (d) => { stdout += d.toString(); });
      proc.stderr.on('data', (d) => { stderr += d.toString(); });
      proc.once('close', (exitCode) => resolve({ exitCode, stdout, stderr }));
    });

  const protoRun = await runBenchCli(['--protocol-only'], {
    NEXUS_CHROME_PATH: '/nonexistent/chrome-missing',
  });
  assert.equal(protoRun.exitCode, 0, protoRun.stderr);
  const protoJson = JSON.parse(protoRun.stdout);
  assert.equal(protoJson.environment.protocolOnly, true);
  assert.equal(protoJson.environment.chromeExecutable, null);
  assert.equal(protoJson.realBrowserBenchmark.status, 'SKIPPED');
  assert.equal(protoJson.jsonlProtocolBenchmark.status, 'PASSED');
  assert.equal(protoJson.jsonlProtocolBenchmark.errors, 0);
  assert.equal(isProtocolBenchmarkPassed(protoJson.jsonlProtocolBenchmark), true);

  const failRealRun = await runBenchCli([], {
    NEXUS_CDP_URL: 'http://127.0.0.1:1',
  });
  assert.notEqual(failRealRun.exitCode, 0);
  const failJson = JSON.parse(failRealRun.stdout);
  assert.equal(failJson.realBrowserBenchmark.status, 'FAILED');
  assert.equal(failJson.jsonlProtocolBenchmark.status, 'PASSED');
  assert.equal(failJson.jsonlProtocolBenchmark.errors, 0);
});

test('benchmark protocol: validates setup replies, stdio response IDs, separate fill/extract bytes, and private per-run dirs', async () => {
  const baseDir = path.join(TEST_RUNTIME, 'bench-private-dirs');
  fs.mkdirSync(baseDir, { recursive: true });
  try {
    // 1. Private unique per-run directories (0700) that do not collide concurrently
    const dirA = createPrivateBenchmarkDir(baseDir);
    const dirB = createPrivateBenchmarkDir(baseDir);
    assert.notEqual(dirA, dirB);
    assert.equal(fs.statSync(dirA).mode & 0o777, 0o700);
    assert.equal(fs.statSync(dirB).mode & 0o777, 0o700);
    const markerB = path.join(dirB, 'keep.txt');
    fs.writeFileSync(markerB, 'intact');
    fs.rmSync(dirA, { recursive: true, force: true });
    assert.equal(fs.readFileSync(markerB, 'utf8'), 'intact');

    // Helper to build a lightweight in-memory fake CLI child process for spawnCli
    const makeFakeCli = (respond) => () => {
      const proc = new EventEmitter();
      proc.stdin = new PassThrough();
      proc.stdout = new PassThrough();
      proc.stderr = new PassThrough();
      proc.exitCode = null;
      proc.kill = () => {
        if (proc.exitCode === null) {
          proc.exitCode = 0;
          proc.emit('close', 0);
        }
      };

      let buf = '';
      proc.stdin.on('data', (chunk) => {
        buf += chunk.toString();
        let idx;
        while ((idx = buf.indexOf('\n')) !== -1) {
          const line = buf.slice(0, idx);
          buf = buf.slice(idx + 1);
          if (!line.trim()) continue;
          const cmd = JSON.parse(line);
          const reply = respond(cmd);
          proc.stdout.write(`${JSON.stringify(reply)}\n`);
          if (cmd.op === 'exit') {
            proc.exitCode = 0;
            proc.stdout.end();
            proc.emit('close', 0);
          }
        }
      });
      return proc;
    };

    // 2. Separate fillResponseBytes & extractResponseBytes + retained responseBytes fill alias
    const okRes = await runJsonlProtocolBenchmark(3, 3, { runtimeDir: dirB });
    assert.equal(okRes.status, 'PASSED');
    assert.equal(okRes.errors, 0);
    for (const section of [okRes.inProcessExecutorMockDriver, okRes.cliStdioJsonlPipeMockDriver]) {
      assert.equal(section.fillResponseBytes.samples, 3);
      assert.equal(section.extractResponseBytes.samples, 3);
      assert.equal(section.fillResponseBytes.errors, 0);
      assert.equal(section.extractResponseBytes.errors, 0);
      assert.deepEqual(section.responseBytes, section.fillResponseBytes);
      assert.notEqual(section.fillResponseBytes.p50Bytes, section.extractResponseBytes.p50Bytes);
    }

    // 3. CLI mock ping setup failure must reject
    await assert.rejects(
      () =>
        runJsonlProtocolBenchmark(2, 2, {
          runtimeDir: dirB,
          spawnCli: makeFakeCli((cmd) =>
            cmd.op === 'ping'
              ? { ok: false, id: cmd.id, op: 'ping', error: { code: 'ERR', message: 'ping failed' } }
              : { ok: true, id: cmd.id, op: cmd.op }
          ),
        }),
      /CLI mock ping setup failed/
    );

    // 4. CLI mock navigate setup failure must reject
    await assert.rejects(
      () =>
        runJsonlProtocolBenchmark(2, 2, {
          runtimeDir: dirB,
          spawnCli: makeFakeCli((cmd) => {
            if (cmd.op === 'ping') return { ok: true, id: cmd.id, op: 'ping', result: { pong: true } };
            if (cmd.op === 'navigate') return { ok: false, id: cmd.id, op: 'navigate' };
            return { ok: true, id: cmd.id, op: cmd.op };
          }),
        }),
      /CLI mock navigate setup failed/
    );

    // 5. Mismatched response IDs in stdio fill and extract samples must fail accounting
    const badIdRes = await runJsonlProtocolBenchmark(2, 2, {
      runtimeDir: dirB,
      spawnCli: makeFakeCli((cmd) => {
        if (cmd.op === 'ping') return { ok: true, id: cmd.id, op: 'ping', result: { pong: true } };
        if (cmd.op === 'navigate') return { ok: true, id: cmd.id, op: 'navigate', result: { url: cmd.url } };
        if (cmd.op === 'fill') {
          return {
            ok: true,
            id: cmd.id === 'sf-1' ? 'wrong-fill-id' : cmd.id,
            op: 'fill',
            result: { filled: true, confirmed: true },
          };
        }
        if (cmd.op === 'extract') {
          return {
            ok: true,
            id: cmd.id === 'se-0' ? 'wrong-extract-id' : cmd.id,
            op: 'extract',
            result: { mode: 'text', text: 'idle' },
          };
        }
        return { ok: true, id: cmd.id, op: cmd.op, result: { exited: true } };
      }),
    });
    assert.equal(badIdRes.status, 'FAILED');
    assert.equal(isProtocolBenchmarkPassed(badIdRes), false);
    assert.equal(badIdRes.errors, 2);
    assert.equal(badIdRes.cliStdioJsonlPipeMockDriver.fillRoundtrip.samples, 1);
    assert.equal(badIdRes.cliStdioJsonlPipeMockDriver.fillRoundtrip.errors, 1);
    assert.equal(badIdRes.cliStdioJsonlPipeMockDriver.extractRoundtrip.samples, 1);
    assert.equal(badIdRes.cliStdioJsonlPipeMockDriver.extractRoundtrip.errors, 1);
    assert.equal(badIdRes.cliStdioJsonlPipeMockDriver.fillResponseBytes.errors, 1);
    assert.equal(badIdRes.cliStdioJsonlPipeMockDriver.extractResponseBytes.errors, 1);
    assert.deepEqual(
      badIdRes.cliStdioJsonlPipeMockDriver.responseBytes,
      badIdRes.cliStdioJsonlPipeMockDriver.fillResponseBytes
    );
  } finally {
    fs.rmSync(baseDir, { recursive: true, force: true });
  }
});
