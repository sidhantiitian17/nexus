import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import {
  ALLOWED_OPS,
  isNumericOrBooleanTree,
  STATIC_ERROR_MESSAGES,
  validateWorkerReply,
  validateWorkerRequest,
  WorkerErrorCode,
} from '../worker/protocol.js';
import { runSupervisedWorker } from '../worker/supervisor.js';

const ROOT = process.cwd();

function createTempBase() {
  return fs.mkdtempSync(path.join(os.tmpdir(), 'nexus-pipes-test-'));
}

function assertDeadOrZombie(pid) {
  try {
    process.kill(pid, 0);
    const status = fs.readFileSync(`/proc/${pid}/status`, 'utf8');
    assert.match(status, /^State:\s+Z\s+\(zombie\)/m);
  } catch (err) {
    assert.equal(err.code, 'ESRCH');
  }
}

test('protocol: allows browserStages, enforces strict safe id, rejects duplicate/escaped keys, never echoes unknown fields', () => {
  assert.equal(ALLOWED_OPS.includes('browserStages'), true);

  const valid = validateWorkerRequest(JSON.stringify({ id: 'stage-1_a.b', op: 'browserStages' }));
  assert.deepEqual(valid, { id: 'stage-1_a.b', op: 'browserStages' });

  // Duplicate keys (literal and unicode-escaped)
  const dupCases = [
    '{"id":"a","id":"b","op":"browserStages"}',
    '{"id":"a","\\u0069d":"b","op":"browserStages"}',
    '{"id":"a","op":"browserStages","\\u006fp":"sandboxProbe"}',
    '{"id":"a","op":"browserStages","x":1,"\\u0078":2}',
  ];
  for (const raw of dupCases) {
    assert.throws(
      () => validateWorkerRequest(raw),
      (err) => err && err.code === WorkerErrorCode.MALFORMED_INPUT,
      `Expected MALFORMED_INPUT for duplicate key in ${raw}`
    );
  }

  // Escaped __proto__ key
  assert.throws(
    () => validateWorkerRequest('{"id":"a","op":"browserStages","\\u005f\\u005fproto\\u005f\\u005f":{}}'),
    (err) => err && err.code === WorkerErrorCode.UNKNOWN_FIELD
  );

  // Unknown field canary is never echoed in error message
  const canaryField = 'CANARY_UNKNOWN_FIELD_98765';
  assert.throws(
    () => validateWorkerRequest(JSON.stringify({ id: 'a', op: 'browserStages', [canaryField]: 'x' })),
    (err) =>
      err &&
      err.code === WorkerErrorCode.UNKNOWN_FIELD &&
      !err.message.includes(canaryField)
  );

  // Strict safe id: reject '.', '..', 'a..b', '.hidden', '-flag', and never echo bad id
  const badIds = ['.', '..', 'a..b', '.hidden', '-flag', 'CANARY_BAD/ID', 'x'.repeat(65)];
  for (const badId of badIds) {
    assert.throws(
      () => validateWorkerRequest(JSON.stringify({ id: badId, op: 'browserStages' })),
      (err) =>
        err &&
        err.code === WorkerErrorCode.MALFORMED_INPUT &&
        !err.message.includes(badId)
    );
  }
});

test('supervisor: rejects fake worker second line, id/op mismatch, malformed replies, and projects/strips synthetic canaries', async () => {
  const baseTmp = createTempBase();

  const makeFakeWorker = (name, body) => {
    const p = path.join(baseTmp, name);
    fs.writeFileSync(p, `import fs from 'node:fs';\nconst req = JSON.parse(fs.readFileSync(3, 'utf8').trim());\n${body}\n`);
    return p;
  };

  try {
    // 1. Fake worker emits a second line
    const twoLineWorker = makeFakeWorker(
      'two-line.mjs',
      `
      const r1 = JSON.stringify({ ok: true, id: req.id, op: req.op, result: { step: 1 } });
      const r2 = JSON.stringify({ ok: true, id: req.id, op: req.op, result: { step: 2 } });
      fs.writeSync(4, r1 + '\\n' + r2 + '\\n');
      `
    );
    const twoLineRes = await runSupervisedWorker({
      requestRaw: JSON.stringify({ id: 'dup-line-1', op: 'browserStages' }),
      grant: 'browserStages',
      workerPath: twoLineWorker,
      baseTmpDir: baseTmp,
    });
    assert.equal(twoLineRes.ok, false);
    assert.equal(twoLineRes.error.code, WorkerErrorCode.INTERNAL_ERROR);

    // 2. Fake worker returns mismatched id / op
    const mismatchWorker = makeFakeWorker(
      'mismatch.mjs',
      `fs.writeSync(4, JSON.stringify({ ok: true, id: 'wrong-id', op: req.op, result: { ok: 1 } }) + '\\n');`
    );
    const mismatchRes = await runSupervisedWorker({
      requestRaw: JSON.stringify({ id: 'match-1', op: 'browserStages' }),
      grant: 'browserStages',
      workerPath: mismatchWorker,
      baseTmpDir: baseTmp,
    });
    assert.equal(mismatchRes.ok, false);
    assert.equal(mismatchRes.error.code, WorkerErrorCode.INTERNAL_ERROR);

    // 3. Fake worker leaks raw string canary in result + raw stderr canary
    const rawResultCanary = 'CANARY_RAW_RESULT_LEAK_4411';
    const rawStderrCanary = 'CANARY_RAW_STDERR_LEAK_8822';
    const stringLeakWorker = makeFakeWorker(
      'string-leak.mjs',
      `
      process.stderr.write(${JSON.stringify(rawStderrCanary)} + '\\n');
      fs.writeSync(4, JSON.stringify({ ok: true, id: req.id, op: req.op, result: { text: ${JSON.stringify(rawResultCanary)} } }) + '\\n');
      `
    );
    const leakRes = await runSupervisedWorker({
      requestRaw: JSON.stringify({ id: 'leak-1', op: 'browserStages' }),
      grant: 'browserStages',
      workerPath: stringLeakWorker,
      baseTmpDir: baseTmp,
    });
    assert.equal(leakRes.ok, false);
    assert.equal(leakRes.error.code, WorkerErrorCode.INTERNAL_ERROR);
    assert.equal(JSON.stringify(leakRes).includes(rawResultCanary), false);
    assert.equal(JSON.stringify(leakRes).includes(rawStderrCanary), false);

    // 4. Fake worker returns error with raw canary message -> projected to static code/message
    const rawErrCanary = 'CANARY_RAW_ERROR_MSG_7733';
    const errProjectWorker = makeFakeWorker(
      'err-project.mjs',
      `
      process.stderr.write(${JSON.stringify(rawStderrCanary)} + '\\n');
      fs.writeSync(4, JSON.stringify({ ok: false, id: req.id, op: req.op, error: { code: 'SANDBOX_FAILED', message: ${JSON.stringify(rawErrCanary)} } }) + '\\n');
      `
    );
    const projRes = await runSupervisedWorker({
      requestRaw: JSON.stringify({ id: 'proj-1', op: 'browserStages' }),
      grant: 'browserStages',
      workerPath: errProjectWorker,
      baseTmpDir: baseTmp,
    });
    assert.equal(projRes.ok, false);
    assert.equal(projRes.id, 'proj-1');
    assert.equal(projRes.op, 'browserStages');
    assert.equal(projRes.error.code, WorkerErrorCode.SANDBOX_FAILED);
    assert.equal(projRes.error.message, STATIC_ERROR_MESSAGES[WorkerErrorCode.SANDBOX_FAILED]);
    assert.equal(JSON.stringify(projRes).includes(rawErrCanary), false);
    assert.equal(JSON.stringify(projRes).includes(rawStderrCanary), false);

    // 5. Direct validateWorkerReply rejects malformed JSON & extra fields
    assert.throws(
      () => validateWorkerReply('{"ok":true,"id":"a","op":"browserStages","result":{},"extra":1}', 'a', 'browserStages'),
      (err) => err && err.code === WorkerErrorCode.INTERNAL_ERROR
    );
    assert.throws(
      () => validateWorkerReply('not-json', 'a', 'browserStages'),
      (err) => err && err.code === WorkerErrorCode.INTERNAL_ERROR
    );
  } finally {
    fs.rmSync(baseTmp, { recursive: true, force: true });
  }
});

test('supervisor CLI: exits on bounded stdin deadline even if stdin pipe is never closed', async () => {
  const proc = spawn(
    process.execPath,
    [path.join(ROOT, 'worker', 'supervisor.js'), '--grant', 'sandboxProbe', '--timeout-ms', '1000'],
    { stdio: ['pipe', 'pipe', 'pipe'] }
  );

  // Deliberately do NOT write or close proc.stdin
  let stdout = '';
  let stderr = '';
  proc.stdout.on('data', (d) => { stdout += d.toString(); });
  proc.stderr.on('data', (d) => { stderr += d.toString(); });

  const start = Date.now();
  const exitCode = await new Promise((resolve) => proc.once('close', resolve));
  const elapsed = Date.now() - start;

  proc.stdin.destroy();

  assert.equal(exitCode, 1);
  assert.equal(stderr, '');
  assert.equal(elapsed < 4000, true, `Expected bounded exit < 4000ms, took ${elapsed}ms`);

  const res = JSON.parse(stdout.trim());
  assert.equal(res.ok, false);
  assert.equal(res.error.code, WorkerErrorCode.TIMEOUT);
});

test('supervisor: cleans up process group and ephemeral dirs on SIGTERM', async () => {
  const baseTmp = createTempBase();
  const hangWorker = path.join(baseTmp, 'hang-sigterm.mjs');
  const runnerScript = path.join(baseTmp, 'run-sup.mjs');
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

  fs.writeFileSync(
    runnerScript,
    `
import { runSupervisedWorker } from ${JSON.stringify(path.join(ROOT, 'worker', 'supervisor.js'))};
const res = await runSupervisedWorker({
  requestRaw: JSON.stringify({ id: 'sig-1', op: 'browserStages' }),
  grant: 'browserStages',
  timeoutMs: 15000,
  workerPath: ${JSON.stringify(hangWorker)},
  baseTmpDir: ${JSON.stringify(baseTmp)},
});
process.stdout.write(JSON.stringify(res) + '\\n');
`
  );

  try {
    const supProc = spawn(process.execPath, [runnerScript], { stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    supProc.stdout.on('data', (d) => { stdout += d.toString(); });

    // Wait for worker + grandchild to spawn
    const deadline = Date.now() + 5000;
    while (!fs.existsSync(pidFile) && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 25));
    }
    assert.equal(fs.existsSync(pidFile), true, 'Expected hang worker to write pidFile');

    supProc.kill('SIGTERM');
    await new Promise((resolve) => supProc.once('close', resolve));
    await new Promise((r) => setTimeout(r, 100));

    const pids = JSON.parse(fs.readFileSync(pidFile, 'utf8'));
    assertDeadOrZombie(pids.workerPid);
    assertDeadOrZombie(pids.childPid);

    const remaining = fs.readdirSync(baseTmp).filter((n) => n.startsWith('nexus-sup-'));
    assert.deepEqual(remaining, []);

    if (stdout.trim()) {
      const res = JSON.parse(stdout.trim());
      assert.equal(res.ok, false);
    }
  } finally {
    fs.rmSync(baseTmp, { recursive: true, force: true });
  }
});

test('supervisor CLI & worker: immutable CLI flags only and browserStages requires sandboxProbe', async () => {
  // 1. CLI rejects --worker-path / --chrome-path flags
  for (const flag of ['--worker-path', '--chrome-path']) {
    const proc = spawn(
      process.execPath,
      [path.join(ROOT, 'worker', 'supervisor.js'), '--grant', 'browserStages', flag, '/tmp/evil'],
      { stdio: ['pipe', 'pipe', 'pipe'] }
    );
    proc.stdin.end();
    let stdout = '';
    let stderr = '';
    proc.stdout.on('data', (d) => { stdout += d.toString(); });
    proc.stderr.on('data', (d) => { stderr += d.toString(); });
    const code = await new Promise((resolve) => proc.once('close', resolve));
    assert.equal(code, 1);
    assert.equal(stderr, '');
    const res = JSON.parse(stdout.trim());
    assert.equal(res.ok, false);
    assert.equal(res.error.code, WorkerErrorCode.MALFORMED_INPUT);
  }

  // 2. Real supervisor CLI + real worker with browserStages:
  //    Must run runSandboxProbe first; if sandbox fails, fails closed with SANDBOX_FAILED without running browserStages
  const proc = spawn(
    process.execPath,
    // browserStages runs the sandbox probe plus a multi-launch benchmark;
    // on constrained hardware that legitimately exceeds the 30s default.
    // This test verifies grant/probe gating, not speed, so give it a
    // budget that cannot mask the outcome as TIMEOUT.
    [path.join(ROOT, 'worker', 'supervisor.js'), '--grant', 'browserStages', '--timeout-ms', '120000'],
    { stdio: ['pipe', 'pipe', 'pipe'] }
  );
  proc.stdin.end(`${JSON.stringify({ id: 'stages-1', op: 'browserStages' })}\n`);
  let stdout = '';
  let stderr = '';
  proc.stdout.on('data', (d) => { stdout += d.toString(); });
  proc.stderr.on('data', (d) => { stderr += d.toString(); });
  await new Promise((resolve) => proc.once('close', resolve));

  assert.equal(stderr, '');
  const res = JSON.parse(stdout.trim());
  assert.equal(res.id, 'stages-1');
  assert.equal(res.op, 'browserStages');

  if (res.ok) {
    assert.equal(isNumericOrBooleanTree(res.result), true);
  } else {
    assert.equal(res.error.code, WorkerErrorCode.SANDBOX_FAILED);
    assert.equal(res.error.message, STATIC_ERROR_MESSAGES[WorkerErrorCode.SANDBOX_FAILED]);
  }
});
