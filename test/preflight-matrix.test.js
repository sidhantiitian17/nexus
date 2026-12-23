// Six-control preflight matrix (RED spec, written 2026-12-20 offline).
// Contract under test: scripts/preflight.sh — does not exist yet, so every
// case below must fail until it is implemented. Do not weaken these asserts
// to make a partial preflight pass; the matrix exists to catch env faults
// being misreported as product results (and vice versa).
//
// Faults are injected one at a time from a healthy baseline, because faults
// mask each other (UID 0 can write an unwritable HOME; a rustup shim can mask
// a missing cargo; TMPDIR redirects can mask an unwritable HOME).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, writeFileSync, chmodSync, readFileSync, mkdirSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createHash } from 'node:crypto';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const cases = JSON.parse(
  readFileSync(join(root, 'test/fixtures/preflight/cases.json'), 'utf8'),
).cases;

function fakeExe(dir, name, body) {
  const path = join(dir, name);
  writeFileSync(path, `#!/bin/sh\n${body}\n`);
  chmodSync(path, 0o755);
  return path;
}

// Build a healthy fake environment, then apply exactly one fault.
function buildEnv(c) {
  const dir = mkdtempSync(join(tmpdir(), 'nexus-preflight-'));
  const home = join(dir, 'home');
  mkdirSync(home);
  const cargo = fakeExe(dir, 'cargo', 'echo "cargo 1.100.1"');
  const chrome = fakeExe(dir, 'chrome', 'echo "Google Chrome 159.0.0.0"');
  const chromeSha = createHash('sha256').update(readFileSync(chrome)).digest('hex');
  // Suite stub: records one start marker per runner, then passes or fails.
  const startLog = join(dir, 'starts.log');
  const suite = fakeExe(
    dir,
    'suite',
    `for r in rust node e2e worker; do echo "$r" >> "${startLog}"; done; ` +
      (c.suite === 'fail' ? 'exit 1' : 'exit 0'),
  );
  const env = {
    ...process.env,
    HOME: home,
    NEXUS_PREFLIGHT_UID: '1000',
    NEXUS_PREFLIGHT_CARGO_PATH: cargo,
    NEXUS_PREFLIGHT_CHROME_PATH: chrome,
    NEXUS_EXPECTED_CHROME_SHA256: chromeSha,
    NEXUS_PREFLIGHT_SUITE_CMD: suite,
    NEXUS_PREFLIGHT_START_LOG: startLog,
  };
  if (c.fault === 'uid') env.NEXUS_PREFLIGHT_UID = '0';
  if (c.fault === 'cargo') env.NEXUS_PREFLIGHT_CARGO_PATH = join(dir, 'no-such-cargo');
  if (c.fault === 'home') chmodSync(home, 0o500);
  if (c.fault === 'chrome') env.NEXUS_EXPECTED_CHROME_SHA256 = '0'.repeat(64);
  return env;
}

function runPreflight(env) {
  try {
    const out = execFileSync('bash', [join(root, 'scripts/preflight.sh')], {
      env,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    return { code: 0, out };
  } catch (e) {
    return { code: e.status, out: `${e.stdout ?? ''}${e.stderr ?? ''}` };
  }
}

const exitCodes = {};

for (const c of cases) {
  test(`preflight matrix: ${c.id} -> ${c.expected.verdict}/${c.expected.reason}`, () => {
    const r = runPreflight(buildEnv(c));
    const line = r.out.trim().split('\n').filter(Boolean).pop();
    const got = JSON.parse(line);
    assert.equal(got.verdict, c.expected.verdict, r.out);
    assert.equal(got.reason, c.expected.reason, r.out);
    if (c.expected.starts) assert.deepEqual(got.starts, c.expected.starts, r.out);
    if (c.expected.startsMin) {
      for (const [runner, min] of Object.entries(c.expected.startsMin)) {
        assert.ok(got.starts[runner] >= min, `${runner} starts ${got.starts[runner]} < ${min}`);
      }
    }
    exitCodes[c.expected.exitClass] = r.code;
    if (c.expected.exitClass === 'pass') assert.equal(r.code, 0, r.out);
    else assert.notEqual(r.code, 0, r.out);
  });
}

test('preflight matrix: env and product exit codes are distinct', () => {
  assert.ok('env' in exitCodes && 'product' in exitCodes, 'matrix cases must run first');
  assert.notEqual(exitCodes.env, exitCodes.product);
});
