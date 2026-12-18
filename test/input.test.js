import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { compactResponse } from '../src/compact.js';
import { MockBrowserDriver } from '../src/driver-mock.js';
import { ErrorCode } from '../src/errors.js';
import { NexusExecutor } from '../src/executor.js';
import { parseInteractiveInput } from '../src/protocol.js';
import { parseJsonlScript, substituteParams } from '../src/replay.js';

const ROOT = process.cwd();
const BIN_PATH = path.join(ROOT, 'bin', 'nexus.js');
const TMP_DIR = path.join(ROOT, '.nexus', 'runtime', 'input-test-tmp');

test('malformed interactive JSON does not echo secret canaries and keeps MALFORMED_INPUT', () => {
  const canary = 'NEXUS_CANARY_INTERACTIVE_SECRET_9911';
  const badJson = `{"op":"fill","value":"${canary}"`;

  assert.throws(
    () => parseInteractiveInput(badJson),
    (err) => {
      assert.equal(err.code, ErrorCode.MALFORMED_INPUT);
      assert.equal(err.message.includes(canary), false);
      return true;
    }
  );
});

test('malformed replay JSONL does not echo secret canaries and preserves lineNumber', () => {
  const canary = 'NEXUS_CANARY_REPLAY_SECRET_4422';
  const script = `{"op":"ping"}\n{"op":"fill","value":"${canary}"\n`;

  assert.throws(
    () => parseJsonlScript(script),
    (err) => {
      assert.equal(err.code, ErrorCode.MALFORMED_INPUT);
      assert.equal(err.details?.lineNumber, 2);
      assert.match(err.message, /line 2/);
      assert.equal(err.message.includes(canary), false);
      return true;
    }
  );
});

test('CLI JSONL mode does not echo secret canaries on malformed JSON', () => {
  const canary = 'NEXUS_CANARY_JSONL_SECRET_7733';
  const input = `{"op":"fill","value":"${canary}"\n{"id":"ok","op":"ping"}\n`;

  const proc = spawnSync(process.execPath, [BIN_PATH, '--jsonl', '--mock'], {
    input,
    encoding: 'utf8',
    timeout: 5000,
  });

  assert.equal(proc.status, 0);
  assert.equal(proc.stdout.includes(canary), false);
  assert.equal(proc.stderr.includes(canary), false);

  const lines = proc.stdout.trim().split('\n').map((line) => JSON.parse(line));
  assert.equal(lines.length, 2);
  assert.equal(lines[0].ok, false);
  assert.equal(lines[0].error.code, ErrorCode.MALFORMED_INPUT);
  assert.equal(lines[1].ok, true);
  assert.equal(lines[1].id, 'ok');
});

test('CLI --params and --params-file do not echo secret canaries on malformed JSON', () => {
  fs.mkdirSync(TMP_DIR, { recursive: true });
  const scriptPath = path.join(TMP_DIR, 'replay.jsonl');
  const paramsPath = path.join(TMP_DIR, 'bad-params.json');
  fs.writeFileSync(scriptPath, '{"op":"ping"}\n', 'utf8');

  try {
    const canaryCli = 'NEXUS_CANARY_CLI_PARAM_SECRET_5511';
    const cliProc = spawnSync(
      process.execPath,
      [BIN_PATH, 'replay', scriptPath, '--mock', '--params', `{"token":"${canaryCli}"`],
      { encoding: 'utf8', timeout: 5000 }
    );

    assert.notEqual(cliProc.status, 0);
    assert.equal(cliProc.stdout.includes(canaryCli), false);
    assert.equal(cliProc.stderr.includes(canaryCli), false);
    const cliErr = JSON.parse(cliProc.stderr.trim());
    assert.equal(cliErr.ok, false);
    assert.equal(cliErr.error.code, ErrorCode.MALFORMED_INPUT);

    const canaryFile = 'NEXUS_CANARY_FILE_PARAM_SECRET_6622';
    fs.writeFileSync(paramsPath, `{"token":"${canaryFile}"`, 'utf8');
    const fileProc = spawnSync(
      process.execPath,
      [BIN_PATH, 'replay', scriptPath, '--mock', '--params-file', paramsPath],
      { encoding: 'utf8', timeout: 5000 }
    );

    assert.notEqual(fileProc.status, 0);
    assert.equal(fileProc.stdout.includes(canaryFile), false);
    assert.equal(fileProc.stderr.includes(canaryFile), false);
    const fileErr = JSON.parse(fileProc.stderr.trim());
    assert.equal(fileErr.ok, false);
    assert.equal(fileErr.error.code, ErrorCode.MALFORMED_INPUT);
  } finally {
    fs.rmSync(TMP_DIR, { recursive: true, force: true });
  }
});

test('substituteParams copies __proto__ as own property without mutating prototype', () => {
  const input = JSON.parse('{"op":"fill","extra":{"__proto__":{"polluted":"${val}"}}}');
  const out = substituteParams(input, { val: 'yes' });

  assert.equal(Object.getPrototypeOf(out.extra), Object.prototype);
  assert.equal(Object.prototype.hasOwnProperty.call(out.extra, '__proto__'), true);
  assert.deepEqual(Object.getOwnPropertyDescriptor(out.extra, '__proto__').value, { polluted: 'yes' });
  assert.equal(({}).polluted, undefined);
});

test('executor rejects nested replay steps after substitution with MALFORMED_INPUT and failedStep', async () => {
  const executor = new NexusExecutor(new MockBrowserDriver());
  try {
    const directRes = await executor.execute({
      id: 'nested-direct',
      op: 'replay',
      steps: [
        { id: 's1', op: 'ping' },
        { id: 's2', op: 'replay', steps: [{ op: 'ping' }] },
      ],
      stopOnFailure: true,
    });

    assert.equal(directRes.ok, false);
    assert.equal(directRes.error.code, ErrorCode.MALFORMED_INPUT);
    assert.equal(directRes.error.details.failedStep, 2);
    assert.equal(directRes.error.details.completedSteps, 1);

    const substRes = await executor.execute({
      id: 'nested-subst',
      op: 'replay',
      params: { dynamicOp: ' REPLAY ' },
      steps: [
        { id: 's1', op: '{{dynamicOp}}', steps: [{ op: 'ping' }] },
      ],
      stopOnFailure: true,
    });

    assert.equal(substRes.ok, false);
    assert.equal(substRes.error.code, ErrorCode.MALFORMED_INPUT);
    assert.equal(substRes.error.details.failedStep, 1);
    assert.equal(substRes.error.details.completedSteps, 0);

    const nonStopRes = await executor.execute({
      id: 'nested-nonstop',
      op: 'replay',
      params: {
        nestedStep: { op: 'replay', steps: [{ op: 'ping' }], stopOnFailure: false },
      },
      steps: [
        { id: 's1', op: 'ping' },
        '${nestedStep}',
      ],
      stopOnFailure: false,
    });

    assert.equal(nonStopRes.ok, true);
    const compact = compactResponse(nonStopRes);
    assert.equal(compact.result.failures.length, 1);
    assert.equal(compact.result.failures[0].step, 2);
    assert.equal(compact.result.failures[0].error.code, ErrorCode.MALFORMED_INPUT);
  } finally {
    await executor.close();
  }
});
