import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, writeFileSync, chmodSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');

function fakeChrome(body) {
  const dir = mkdtempSync(join(tmpdir(), 'nexus-fake-chrome-'));
  const path = join(dir, 'chrome');
  writeFileSync(path, `#!/bin/sh\n${body}\n`);
  chmodSync(path, 0o755);
  return path;
}

function runCheckChrome(chromePath, extraEnv = {}) {
  // The Dockerfile exports NEXUS_EXPECTED_CHROME_VERSION into the gate
  // environment; generic fake-Chrome cases must not inherit that pin.
  // Pin-specific cases pass it explicitly via extraEnv.
  const { NEXUS_EXPECTED_CHROME_VERSION: _gatePin, ...baseEnv } = process.env;
  try {
    const out = execFileSync('bash', [join(root, 'scripts/check-chrome.sh')], {
      env: { ...baseEnv, NEXUS_CHROME_PATH: chromePath, ...extraEnv },
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    return { code: 0, out };
  } catch (e) {
    return { code: e.status, out: `${e.stdout ?? ''}${e.stderr ?? ''}` };
  }
}

test('check-chrome fails closed when --version fails', () => {
  const bad = fakeChrome('echo "boom" >&2; exit 3');
  const r = runCheckChrome(bad);
  assert.notEqual(r.code, 0, `expected non-zero exit, got 0: ${r.out}`);
});

test('check-chrome passes when --version succeeds', () => {
  const good = fakeChrome('echo "Google Chrome 159.0.0.0"');
  const r = runCheckChrome(good);
  assert.equal(r.code, 0, r.out);
  assert.match(r.out, /159\.0\.0\.0/);
});

test('check-chrome fails when explicit path does not exist', () => {
  const r = runCheckChrome('/nonexistent/chrome-binary');
  assert.notEqual(r.code, 0);
});

test('Dockerfile provides C toolchain for ring and gate-accessible cargo', () => {
  const dockerfile = readFileSync(join(root, 'Dockerfile'), 'utf8');
  // ring (native/Cargo.toml) compiles C/assembly: slim image needs a cc.
  assert.match(dockerfile, /\b(gcc|build-essential|clang)\b/, 'no C compiler in image');
  // Cargo must not live under /root: the gate user cannot traverse it.
  assert.doesNotMatch(dockerfile, /\/root\/\.cargo/, 'cargo under /root is inaccessible to gate user');
  assert.match(dockerfile, /CARGO_HOME=/, 'CARGO_HOME must be set explicitly');
  assert.match(dockerfile, /RUSTUP_HOME=/, 'RUSTUP_HOME must be set explicitly');
});

test('gate.sh resolves cargo from CARGO_HOME, not only $HOME', () => {
  const gate = readFileSync(join(root, 'scripts/gate.sh'), 'utf8');
  assert.match(gate, /CARGO_HOME/, 'gate.sh must honour CARGO_HOME');
});

test('check-chrome fails when --version exits 0 with the wrong pinned version', () => {
  const wrong = fakeChrome('echo "Google Chrome 158.0.1.2"');
  const r = runCheckChrome(wrong, { NEXUS_EXPECTED_CHROME_VERSION: '159.0.8154.112' });
  assert.notEqual(r.code, 0, `expected non-zero exit, got 0: ${r.out}`);
  assert.match(r.out, /158\.0\.1\.2/);
  assert.match(r.out, /159\.0\.8154\.112/);
});

test('check-chrome passes only on exact pinned version, not a prefix match', () => {
  const exact = fakeChrome('echo "Google Chrome for Testing 159.0.8154.112"');
  const ok = runCheckChrome(exact, { NEXUS_EXPECTED_CHROME_VERSION: '159.0.8154.112' });
  assert.equal(ok.code, 0, ok.out);
  const longer = fakeChrome('echo "Google Chrome 159.0.8154.1120"');
  const bad = runCheckChrome(longer, { NEXUS_EXPECTED_CHROME_VERSION: '159.0.8154.112' });
  assert.notEqual(bad.code, 0, `prefix match must not pass: ${bad.out}`);
});

test('check-chrome fails when --version exits 0 with no numeric version', () => {
  const garbage = fakeChrome('echo "totally a browser, trust me"');
  const r = runCheckChrome(garbage);
  assert.notEqual(r.code, 0, `expected non-zero exit, got 0: ${r.out}`);
});

test('Dockerfile pins the expected Chrome version into the gate environment', () => {
  const dockerfile = readFileSync(join(root, 'Dockerfile'), 'utf8');
  assert.match(
    dockerfile,
    /NEXUS_EXPECTED_CHROME_VERSION=\$\{CHROME_VERSION\}/,
    'gate must know which Chrome version it pinned',
  );
});

// Dot review 2026-12-18 21:50 IST: cleanup PASS must require PIDs
// truly gone (a zombie is not cleanup), and the mid-op case must
// confirm the wait is actually pending instead of sleeping 500 ms.
test('sigterm verifier: zombie pid is not cleanup (allPidsGone)', async () => {
  const { allPidsGone } = await import('../scripts/sigterm-chrome-verify.mjs');
  assert.equal(allPidsGone(['gone', 'gone']), true);
  assert.equal(allPidsGone(['gone', 'zombie']), false, 'zombie must not pass');
  assert.equal(allPidsGone(['alive']), false);
  assert.equal(allPidsGone([]), false, 'empty set must not pass vacuously');
});

test('sigterm verifier: wait-pending confirmed only when ping stays blocked', async () => {
  const { confirmWaitPending } = await import('../scripts/sigterm-chrome-verify.mjs');
  // Engine busy in wait: neither wait nor the queued ping settles.
  const blocked = await confirmWaitPending({
    sendWait: () => new Promise(() => {}),
    sendPing: () => new Promise(() => {}),
    windowMs: 60,
    isAlive: () => true,
  });
  assert.equal(blocked.confirmed, true, JSON.stringify(blocked));
  // Engine answered ping: wait was not blocking (finished or never
  // started), so mid-op is unproven even if wait promise is pending.
  const answered = await confirmWaitPending({
    sendWait: () => new Promise(() => {}),
    sendPing: () => Promise.resolve({ ok: true }),
    windowMs: 60,
    isAlive: () => true,
  });
  assert.equal(answered.confirmed, false, JSON.stringify(answered));
  // Wait already settled (error/timeout): not mid-op.
  const settled = await confirmWaitPending({
    sendWait: () => Promise.reject(new Error('TIMEOUT')),
    sendPing: () => new Promise(() => {}),
    windowMs: 60,
    isAlive: () => true,
  });
  assert.equal(settled.confirmed, false, JSON.stringify(settled));
});

test('verifier fixtures are least-privilege (no world-writable/readable temp)', () => {
  const sig = readFileSync(join(root, 'scripts/sigterm-chrome-verify.mjs'), 'utf8');
  const gate = readFileSync(join(root, 'scripts/gate-replay-verify.mjs'), 'utf8');
  assert.doesNotMatch(sig, /0o777/, 'sigterm home must not be world-writable');
  assert.doesNotMatch(gate, /0o644/, 'replay copy must not be world-readable');
  assert.doesNotMatch(gate, /nexus-gate-replay-\$\{process\.pid\}/,
    'replay copy path must not be predictable');
});

// Dot review 2026-12-18 22:05 IST: a blocked ping can also mean an
// engine stall. Mid-op proof needs a request-id marker emitted when
// the actual wait path is entered; no marker = INCONCLUSIVE.
test('sigterm verifier: wait marker is request-id exact', async () => {
  const { waitMarkerSeen } = await import('../scripts/sigterm-chrome-verify.mjs');
  const line = JSON.stringify({ marker: 'wait_entered', id: 'r7', event: 'text' });
  assert.equal(waitMarkerSeen(`noise\n${line}\n`, 'r7'), true);
  assert.equal(waitMarkerSeen(`${line}\n`, 'r8'), false, 'wrong request id');
  assert.equal(waitMarkerSeen('', 'r7'), false, 'no marker, no proof');
  assert.equal(
    waitMarkerSeen(JSON.stringify({ marker: 'other', id: 'r7' }), 'r7'),
    false,
  );
});

// GATE-NONROOT-01: the gate must be one command even from a root shell
// (this VM's agent, root CI). Chrome/worker tests refuse root by design
// (ROOT_FORBIDDEN, sandbox never disabled), so a root gate.sh that runs
// every stage as root is always red and masks real failures. Root mode
// compiles as root, then executes the test binaries and Node suites as
// nobody from a staged copy outside the (nobody-inaccessible) home tree,
// and fails closed when privilege drop is unavailable.
test('gate.sh drops privileges for execution stages when run as root', () => {
  const gate = readFileSync(join(root, 'scripts/gate.sh'), 'utf8');
  assert.match(gate, /id -u/, 'gate.sh must detect a root invocation');
  assert.match(
    gate,
    /setpriv --reuid=65534 --regid=65534 --clear-groups/,
    'execution stages must run as nobody via setpriv',
  );
  assert.match(
    gate,
    /mktemp -d/,
    'root mode must stage a copy nobody can read (home tree is not traversable)',
  );
  assert.match(
    gate,
    /cargo test --locked --no-run/,
    'root mode compiles test binaries, then executes them as nobody',
  );
  assert.match(
    gate,
    /rustc --print sysroot/,
    'root mode must stage the toolchain nobody cannot reach under $HOME',
  );
  assert.match(
    gate,
    /NOBODY_PATH/,
    'nobody PATH must drop entries nobody cannot traverse (EACCES, not ENOENT)',
  );
  assert.match(
    gate,
    /cargo build --release --locked/,
    'gate must build the release binary replay spawns, not assume a stale one',
  );
  assert.doesNotMatch(
    gate,
    /--no-sandbox/,
    'privilege drop must never be replaced by disabling the Chrome sandbox',
  );
});
