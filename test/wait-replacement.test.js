import assert from 'node:assert/strict';
import path from 'node:path';
import test from 'node:test';
import { MockBrowserDriver } from '../src/driver-mock.js';
import { ErrorCode } from '../src/errors.js';
import { NexusExecutor } from '../src/executor.js';

const ROOT = process.cwd();
const TEST_RUNTIME = path.join(ROOT, '.nexus', 'runtime', 'test-tmp');

async function withMock(fn) {
  const driver = new MockBrowserDriver({ runtimeDir: TEST_RUNTIME });
  const exec = new NexusExecutor(driver);
  try {
    await fn(driver, exec);
  } finally {
    await exec.close();
  }
}

test('wait lifecycle: foreign replacement mid-wait stops with value-free DOCUMENT_REPLACED', async () => {
  await withMock(async (driver, exec) => {
    const nav = await exec.execute({ id: 'n1', op: 'navigate', url: 'http://127.0.0.1:4321/' });
    assert.equal(nav.ok, true);
    const disc = await exec.execute({ id: 'd1', op: 'discover' });
    assert.equal(disc.ok, true);
    const oldRef = disc.result.elements[0].ref;

    // Origin document is still loading: the wait must not complete yet.
    driver.setReadyState('loading');
    const waitPromise = exec.execute({
      id: 'w1', op: 'wait', event: 'load', timeoutMs: 2000,
    });
    // Let the wait observe the origin document, then replace it with an
    // already-loaded foreign document (the follow-mode silent PASS case).
    await new Promise((r) => setTimeout(r, 30));
    driver.simulateDocumentReplacement('http://localhost:4321/secret?token=canary', { readyState: 'complete' });

    const wait = await waitPromise;
    assert.equal(wait.ok, false, 'wait must not PASS on the replacement document');
    assert.equal(wait.error.code, 'DOCUMENT_REPLACED');
    assert.equal(wait.error.details.documentReplaced, true);
    assert.equal(wait.error.details.origin_changed, true);
    const serialized = JSON.stringify(wait.error);
    assert.ok(!serialized.includes('localhost'), 'details must not leak replacement host');
    assert.ok(!serialized.includes('secret'), 'details must not leak replacement path');
    assert.ok(!serialized.includes('canary'), 'details must not leak replacement query');

    // Engine state reconciled: refs from the replaced document are stale.
    const stale = await exec.execute({ id: 'c1', op: 'click', target: oldRef });
    assert.equal(stale.ok, false);
    assert.ok(
      stale.error.code === ErrorCode.STALE_REF || stale.error.code === ErrorCode.UNKNOWN_REF,
      `expected stale/unknown ref, got ${stale.error.code}`
    );

    // Re-wait confirms readiness on the new document.
    const rewait = await exec.execute({ id: 'w2', op: 'wait', event: 'load', timeoutMs: 1000 });
    assert.equal(rewait.ok, true);
  });
});

test('wait lifecycle: same-document slow load passes without false failure', async () => {
  await withMock(async (driver, exec) => {
    await exec.execute({ id: 'n1', op: 'navigate', url: 'http://127.0.0.1:4321/' });
    driver.setReadyState('loading');
    const waitPromise = exec.execute({ id: 'w1', op: 'wait', event: 'load', timeoutMs: 2000 });
    await new Promise((r) => setTimeout(r, 30));
    driver.setReadyState('complete');
    const wait = await waitPromise;
    assert.equal(wait.ok, true);
    assert.equal(wait.result.satisfied, true);
  });
});

test('wait lifecycle: same-origin replacement reports origin_changed=false', async () => {
  await withMock(async (driver, exec) => {
    await exec.execute({ id: 'n1', op: 'navigate', url: 'http://127.0.0.1:4321/' });
    driver.setReadyState('loading');
    const waitPromise = exec.execute({
      id: 'w1', op: 'wait', event: 'domcontentloaded', timeoutMs: 2000,
    });
    await new Promise((r) => setTimeout(r, 30));
    driver.simulateDocumentReplacement('http://127.0.0.1:4321/final', { readyState: 'interactive' });
    const wait = await waitPromise;
    assert.equal(wait.ok, false);
    assert.equal(wait.error.code, 'DOCUMENT_REPLACED');
    assert.equal(wait.error.details.origin_changed, false);
  });
});

test('wait lifecycle: unreplaced loading document times out as TIMEOUT', async () => {
  await withMock(async (driver, exec) => {
    await exec.execute({ id: 'n1', op: 'navigate', url: 'http://127.0.0.1:4321/' });
    driver.setReadyState('loading');
    const wait = await exec.execute({ id: 'w1', op: 'wait', event: 'load', timeoutMs: 60 });
    assert.equal(wait.ok, false);
    assert.equal(wait.error.code, ErrorCode.TIMEOUT);
  });
});

test('wait settled: replacement mid-quiet-window stops with DOCUMENT_REPLACED', async () => {
  await withMock(async (driver, exec) => {
    await exec.execute({ id: 'n1', op: 'navigate', url: 'http://127.0.0.1:4321/' });
    const waitPromise = exec.execute({
      id: 'w1', op: 'wait', event: 'settled', quietMs: 200, timeoutMs: 3000,
    });
    await new Promise((r) => setTimeout(r, 40));
    driver.simulateDocumentReplacement('http://localhost:4321/foreign?token=canary', { readyState: 'complete' });
    const wait = await waitPromise;
    assert.equal(wait.ok, false, 'settled must not PASS on the replacement document');
    assert.equal(wait.error.code, 'DOCUMENT_REPLACED');
    assert.equal(wait.error.details.origin_changed, true);
    const serialized = JSON.stringify(wait.error);
    assert.ok(!serialized.includes('localhost'));
    assert.ok(!serialized.includes('canary'));
    // Re-wait settles on the new document.
    const rewait = await exec.execute({
      id: 'w2', op: 'wait', event: 'settled', quietMs: 50, timeoutMs: 2000,
    });
    assert.equal(rewait.ok, true);
    assert.equal(rewait.result.settle.quietMs, 50);
  });
});

test('wait settled: same-document mutation resets the quiet window', async () => {
  await withMock(async (driver, exec) => {
    await exec.execute({ id: 'n1', op: 'navigate', url: 'http://127.0.0.1:4321/' });
    const t0 = Date.now();
    const waitPromise = exec.execute({
      id: 'w1', op: 'wait', event: 'settled', quietMs: 120, timeoutMs: 3000,
    });
    await new Promise((r) => setTimeout(r, 60));
    driver.events.emit('dom_change');
    const wait = await waitPromise;
    const elapsed = Date.now() - t0;
    assert.equal(wait.ok, true);
    assert.ok(elapsed >= 170, `quiet window must reset on mutation, elapsed=${elapsed}ms`);
    assert.ok(wait.result.settle.mutations >= 1);
    assert.equal(wait.result.settle.quietMs, 120);
  });
});

test('document identity helper: replacement decision mirrors native contract', async () => {
  const { replacementDecision, documentReplacedDetails } = await import('../src/document-identity.js');
  const id = (frameId, loaderId) => ({ frameId, loaderId });
  assert.equal(replacementDecision(id('f1', 'l1'), id('f1', 'l1')), 'same');
  assert.equal(replacementDecision(id('f1', 'l1'), id('f1', 'l2')), 'replaced');
  assert.equal(replacementDecision(id('f1', 'l1'), id('f2', 'l1')), 'replaced');
  assert.equal(replacementDecision(id('f1', null), id('f1', 'l1')), 'adopt');
  assert.equal(replacementDecision(id('f1', 'l1'), id('f1', null)), 'replaced');
  assert.equal(replacementDecision(id(null, null), id(null, null)), 'same');

  assert.deepEqual(
    documentReplacedDetails('http://127.0.0.1:4321/a', 'http://localhost:4321/b'),
    { documentReplaced: true, origin_changed: true }
  );
  assert.deepEqual(
    documentReplacedDetails('http://127.0.0.1:4321/a', 'http://127.0.0.1:4321/b'),
    { documentReplaced: true, origin_changed: false }
  );
  // Default-port equivalence: explicit :80 is the same origin as implicit.
  assert.equal(
    documentReplacedDetails('http://127.0.0.1/a', 'http://127.0.0.1:80/b').origin_changed,
    false
  );
  // Unparseable side cannot prove same origin: fail closed.
  assert.equal(documentReplacedDetails('not a url', 'http://127.0.0.1/').origin_changed, true);
});
