import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { collectAllowlistedFiles, packageWorker } from '../scripts/package-worker.mjs';
import { ALLOWED_OPS, validateWorkerRequest } from '../worker/protocol.js';

const ROOT = process.cwd();
const DEPLOY_DIR = path.join(ROOT, 'worker', 'deploy');

const LOCAL_DEFAULT_OPS = ['sandboxProbe', 'fixtureReplay', 'benchmark'];
const LOCAL_STAGED_OPS = ['browserStages'];
const ALL_LOCAL_OPS = [...LOCAL_DEFAULT_OPS, ...LOCAL_STAGED_OPS];
const ALL_UNIT_OPS = [...ALL_LOCAL_OPS, 'publicReplay'];

function unitPathForOp(op) {
  return path.join(DEPLOY_DIR, `nexus-host-${op}.service`);
}

function parseSystemdDirectives(content) {
  const directives = new Map();
  for (const rawLine of content.split('\n')) {
    const line = rawLine.trim();
    if (!line || line.startsWith('#') || line.startsWith('[')) continue;
    const eqIdx = line.indexOf('=');
    if (eqIdx === -1) continue;
    const key = line.slice(0, eqIdx).trim();
    const val = line.slice(eqIdx + 1).trim();
    if (!directives.has(key)) directives.set(key, []);
    directives.get(key).push(val);
  }
  return directives;
}

function getSingle(directives, key) {
  const vals = directives.get(key);
  assert.ok(vals && vals.length === 1, `Expected exactly one "${key}" directive, got ${vals ? vals.length : 0}`);
  return vals[0];
}

test('deploy units: fixed per-op units exist and legacy unparameterized template is absent', () => {
  assert.equal(
    fs.existsSync(path.join(DEPLOY_DIR, 'nexus-host-supervisor.service')),
    false,
    'Legacy unparameterized nexus-host-supervisor.service should be replaced by fixed per-op units'
  );

  for (const op of ALL_UNIT_OPS) {
    assert.equal(fs.existsSync(unitPathForOp(op)), true, `Missing unit file for ${op}`);
  }
});

test('deploy units: all units enforce stdin, DynamicUser, env -i, /opt/nexus-host, cgroup bounds, and no weakening', () => {
  const forbiddenPatterns = [
    /\[Install\]/i,
    /WantedBy=/i,
    /\/bin\/sh\b/,
    /\/bin\/bash\b/,
    /--inspect/,
    /--remote-debugging-port/,
    /NEXUS_CDP_URL/,
    /LoadCredential/i,
    /SetCredential/i,
    /EnvironmentFile=/i,
    /PassEnvironment=/i,
    /RestrictNamespaces=no\b/,
    /MemoryDenyWriteExecute=no\b/,
    /PrivateNetwork=no\b/,
    /ProtectSystem=no\b/,
    /ProtectHome=no\b/,
    /PrivateTmp=no\b/,
    /NoNewPrivileges=no\b/,
    /IPAddressAllow=any\b/,
    /IPAddressAllow=0\.0\.0\.0\/0\b/,
  ];

  for (const op of ALL_UNIT_OPS) {
    const content = fs.readFileSync(unitPathForOp(op), 'utf8');
    const activeLines = content
      .split('\n')
      .filter((line) => !line.trim().startsWith('#'))
      .join('\n');
    const d = parseSystemdDirectives(content);

    for (const pattern of forbiddenPatterns) {
      assert.equal(pattern.test(activeLines), false, `${op} unit matched forbidden pattern ${pattern}`);
    }

    assert.equal(getSingle(d, 'Type'), 'oneshot');
    assert.equal(getSingle(d, 'RemainAfterExit'), 'no');
    assert.equal(getSingle(d, 'DynamicUser'), 'yes');
    assert.equal(getSingle(d, 'WorkingDirectory'), '/opt/nexus-host');
    assert.equal(getSingle(d, 'ReadOnlyPaths'), '/opt/nexus-host');

    const expectedExec =
      `/usr/bin/env -i PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin ` +
      `LANG=C.UTF-8 HOME=/tmp TMPDIR=/tmp /usr/bin/node /opt/nexus-host/worker/supervisor.js ` +
      `--grant ${op} --timeout-ms 30000 --max-old-space-mb 384`;
    assert.equal(getSingle(d, 'ExecStart'), expectedExec);

    assert.equal(getSingle(d, 'StandardInput'), 'data');
    const stdinText = getSingle(d, 'StandardInputText');
    assert.equal(stdinText, JSON.stringify({ id: 'host', op }));

    if (ALLOWED_OPS.includes(op)) {
      assert.deepEqual(validateWorkerRequest(stdinText), { id: 'host', op });
    }

    // Hardening & cgroup cleanup/resource/time bounds
    assert.equal(getSingle(d, 'NoNewPrivileges'), 'yes');
    assert.equal(getSingle(d, 'CapabilityBoundingSet'), '');
    assert.equal(getSingle(d, 'AmbientCapabilities'), '');
    assert.equal(getSingle(d, 'ProtectSystem'), 'strict');
    assert.equal(getSingle(d, 'ProtectHome'), 'yes');
    assert.equal(getSingle(d, 'PrivateTmp'), 'yes');
    assert.equal(getSingle(d, 'PrivateDevices'), 'yes');
    assert.equal(getSingle(d, 'ProtectKernelTunables'), 'yes');
    assert.equal(getSingle(d, 'ProtectKernelModules'), 'yes');
    assert.equal(getSingle(d, 'ProtectKernelLogs'), 'yes');
    assert.equal(getSingle(d, 'ProtectControlGroups'), 'yes');
    assert.equal(getSingle(d, 'ProtectHostname'), 'yes');
    assert.equal(getSingle(d, 'ProtectClock'), 'yes');
    assert.equal(getSingle(d, 'LockPersonality'), 'yes');
    assert.equal(getSingle(d, 'RestrictRealtime'), 'yes');
    assert.equal(getSingle(d, 'RestrictSUIDSGID'), 'yes');
    assert.equal(getSingle(d, 'RemoveIPC'), 'yes');
    assert.equal(getSingle(d, 'UMask'), '0077');
    assert.equal(getSingle(d, 'SystemCallArchitectures'), 'native');
    assert.deepEqual(d.get('SystemCallFilter'), [
      '@system-service',
      '~@privileged @resources @mount @obsolete @debug @raw-io @reboot @swap @module @cpu-emulation',
      'chroot seccomp prctl clone clone3 unshare',
    ]);
    assert.equal(d.get('SystemCallFilter').join(' ').includes('@sandbox'), false);
    assert.equal(getSingle(d, 'RestrictNamespaces'), 'user pid net');

    assert.equal(getSingle(d, 'KillMode'), 'control-group');
    assert.equal(getSingle(d, 'KillSignal'), 'SIGTERM');
    assert.equal(getSingle(d, 'SendSIGKILL'), 'yes');
    assert.equal(getSingle(d, 'TimeoutStartSec'), '45');
    assert.equal(getSingle(d, 'TimeoutStopSec'), '10');
    assert.equal(getSingle(d, 'MemoryMax'), '1G');
    assert.equal(getSingle(d, 'TasksMax'), '128');
    assert.equal(getSingle(d, 'CPUQuota'), '100%');
    assert.equal(getSingle(d, 'LimitNOFILE'), '1024');
  }
});

test('deploy units: local units enforce PrivateNetwork=yes loopback; publicReplay disabled unless reviewed policy', () => {
  for (const op of ALL_LOCAL_OPS) {
    const d = parseSystemdDirectives(fs.readFileSync(unitPathForOp(op), 'utf8'));
    assert.equal(getSingle(d, 'PrivateNetwork'), 'yes', `${op} must set PrivateNetwork=yes`);
    assert.equal(getSingle(d, 'RestrictAddressFamilies'), 'AF_UNIX AF_INET AF_INET6');
    assert.equal(getSingle(d, 'IPAddressDeny'), 'any');
    assert.equal(getSingle(d, 'IPAddressAllow'), 'localhost');
  }

  const pub = parseSystemdDirectives(fs.readFileSync(unitPathForOp('publicReplay'), 'utf8'));
  assert.equal(getSingle(pub, 'ConditionPathExists'), '/etc/nexus-host/public-replay-egress.policy');
  assert.equal(getSingle(pub, 'RestrictAddressFamilies'), 'AF_UNIX AF_INET AF_INET6');
  assert.equal(getSingle(pub, 'IPAddressDeny'), 'any');
  assert.equal(pub.has('IPAddressAllow'), false, 'publicReplay must not allow egress without an explicit reviewed drop-in');
});

test('deploy units: supervisor.js accepts unit StandardInputText format and rejects mismatched grant', () => {
  const supervisorPath = path.join(ROOT, 'worker', 'supervisor.js');
  const fixtureUnit = parseSystemdDirectives(fs.readFileSync(unitPathForOp('fixtureReplay'), 'utf8'));
  const fixtureStdin = getSingle(fixtureUnit, 'StandardInputText');

  const res = spawnSync(
    process.execPath,
    [supervisorPath, '--grant', 'benchmark', '--timeout-ms', '5000', '--max-old-space-mb', '256'],
    {
      input: fixtureStdin,
      encoding: 'utf8',
      env: {
        PATH: '/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin',
        LANG: 'C.UTF-8',
        HOME: '/tmp',
        TMPDIR: '/tmp',
      },
    }
  );

  assert.equal(res.status, 1);
  const parsed = JSON.parse(res.stdout.trim());
  assert.equal(parsed.ok, false);
  assert.equal(parsed.id, 'host');
  assert.equal(parsed.op, 'fixtureReplay');
  assert.equal(parsed.error?.code, 'GRANT_DENIED');
});

test('deploy units: systemd-analyze verify passes on all unit templates when available', (t) => {
  const which = spawnSync('which', ['systemd-analyze'], { encoding: 'utf8' });
  if (which.status !== 0) {
    t.skip('systemd-analyze not installed on host');
    return;
  }
  const unitFiles = ALL_UNIT_OPS.map((op) => unitPathForOp(op));
  const out = execFileSync('systemd-analyze', ['verify', ...unitFiles], { encoding: 'utf8' });
  assert.equal(out.trim(), '');

  const recognizedGroups = new Set(
    execFileSync('systemd-analyze', ['syscall-filter'], { encoding: 'utf8' })
      .split('\n')
      .map((line) => line.trim())
      .filter((line) => line.startsWith('@'))
  );
  for (const op of ALL_UNIT_OPS) {
    const d = parseSystemdDirectives(fs.readFileSync(unitPathForOp(op), 'utf8'));
    const tokens = d.get('SystemCallFilter').join(' ').split(/\s+/);
    for (const tok of tokens) {
      const group = tok.startsWith('~') ? tok.slice(1) : tok;
      if (group.startsWith('@')) {
        assert.equal(recognizedGroups.has(group), true, `${op} uses unrecognized syscall-filter group ${group}`);
      }
    }
  }
});

test('deploy README: documents reviewed bundle install, fixed systemctl commands, and host boundaries', () => {
  const readme = fs.readFileSync(path.join(DEPLOY_DIR, 'README.md'), 'utf8');
  for (const op of ALL_UNIT_OPS) {
    assert.match(readme, new RegExp(`nexus-host-${op}\\.service`));
  }
  assert.doesNotMatch(readme, /support coming/i);
  assert.match(readme, /browserStages/);
  assert.match(readme, /set -eu/);
  assert.match(readme, /test ! -e \/srv\/nexus-staging/);
  assert.match(readme, /TRUSTED_RELEASE_SHA256/);
  assert.match(readme, /sha256sum -c nexus-host\.tar\.gz\.sha256/);
  assert.match(readme, /tar -tvzf nexus-host\.tar\.gz/);
  assert.match(readme, /fresh immutable/i);
  assert.match(readme, /journalctl -u nexus-host-sandboxProbe\.service/);
  assert.match(readme, /marker file alone/i);
  assert.match(readme, /independently enforced/i);
  assert.match(readme, /no arbitrary egress/i);
  assert.match(readme, /disabled until confirmed/i);
  assert.match(readme, /\/opt\/nexus-host/);
  assert.match(readme, /systemctl daemon-reload/);
  assert.match(readme, /systemctl start nexus-host-sandboxProbe\.service/);
  assert.match(readme, /Never transfer executables directly from a live AI\/agent workspace/i);
  assert.match(readme, /Never grant an AI\/agent a host shell/i);
});

test('package-worker: allowlist includes required runtime files and excludes tests/logs/secrets', () => {
  const files = collectAllowlistedFiles(ROOT).map((f) => f.relPath);
  const fileSet = new Set(files);

  assert.equal(fileSet.has('package.json'), true);
  assert.equal(fileSet.has('package-lock.json'), true);
  assert.equal(fileSet.has('bin/nexus.js'), true);
  assert.equal(fileSet.has('bench/benchmark.js'), true);
  assert.equal(fileSet.has('bench/stages.js'), true);
  assert.equal(fileSet.has('test/fixtures/server.js'), true);
  assert.equal(fileSet.has('worker/supervisor.js'), true);
  assert.equal(fileSet.has('worker/worker.js'), true);
  assert.equal(fileSet.has('worker/deploy/README.md'), true);
  assert.equal(fileSet.has('node_modules/playwright-core/package.json'), true);
  assert.equal(fileSet.has('node_modules/playwright-core/LICENSE'), true);

  for (const rel of files) {
    assert.equal(rel.startsWith('.nexus/'), false, `Forbidden .nexus file: ${rel}`);
    assert.equal(rel.startsWith('.git/'), false, `Forbidden .git file: ${rel}`);
    assert.equal(/\.test\.m?js$/i.test(rel), false, `Forbidden test file: ${rel}`);
    assert.equal(/\.log$/i.test(rel), false, `Forbidden log file: ${rel}`);
  }
});

test('package-worker: produces deterministic private archive and validates unpacked fresh root', () => {
  const tmpBase = path.join(ROOT, '.nexus', 'runtime', 'tmp');
  fs.mkdirSync(tmpBase, { recursive: true, mode: 0o700 });
  const testRunDir = fs.mkdtempSync(path.join(tmpBase, 'test-pkg-'));
  const outDir1 = path.join(testRunDir, 'out1');
  const outDir2 = path.join(testRunDir, 'out2');

  try {
    const res1 = packageWorker({ rootDir: ROOT, outDir: outDir1, tmpBaseDir: tmpBase });
    const res2 = packageWorker({ rootDir: ROOT, outDir: outDir2, tmpBaseDir: tmpBase });

    assert.equal(res1.sha256, res2.sha256, 'Archive SHA256 must be deterministic');
    assert.equal(res1.bytes, res2.bytes);

    const outStat = fs.statSync(outDir1);
    assert.equal(outStat.mode & 0o777, 0o700);
    const tarStat = fs.statSync(res1.archivePath);
    assert.equal(tarStat.mode & 0o777, 0o600);
    const shaStat = fs.statSync(res1.shaPath);
    assert.equal(shaStat.mode & 0o777, 0o600);

    const shaContent = fs.readFileSync(res1.shaPath, 'utf8').trim();
    assert.equal(shaContent, `${res1.sha256}  nexus-host.tar.gz`);
    const actualHash = crypto.createHash('sha256').update(fs.readFileSync(res1.archivePath)).digest('hex');
    assert.equal(actualHash, res1.sha256);
  } finally {
    fs.rmSync(testRunDir, { recursive: true, force: true });
  }
});

test('package-worker: rejects symlinks in allowlisted paths', () => {
  const tmpBase = path.join(ROOT, '.nexus', 'runtime', 'tmp');
  fs.mkdirSync(tmpBase, { recursive: true, mode: 0o700 });
  const fakeRoot = fs.mkdtempSync(path.join(tmpBase, 'fake-ws-'));

  try {
    for (const rel of [
      'package.json',
      'package-lock.json',
      'bin/nexus.js',
      'bench/benchmark.js',
      'bench/stages.js',
      'test/fixtures/server.js',
      'src/ok.js',
      'worker/supervisor.js',
      'worker/deploy/README.md',
      ...ALL_UNIT_OPS.map((op) => `worker/deploy/nexus-host-${op}.service`),
      'node_modules/playwright-core/package.json',
      'node_modules/playwright-core/LICENSE',
    ]) {
      const target = path.join(fakeRoot, rel);
      fs.mkdirSync(path.dirname(target), { recursive: true });
      fs.writeFileSync(target, '{}');
    }

    fs.symlinkSync('/etc/passwd', path.join(fakeRoot, 'src', 'leak.js'));

    assert.throws(
      () =>
        packageWorker({
          rootDir: fakeRoot,
          outDir: path.join(fakeRoot, 'out'),
          tmpBaseDir: path.join(fakeRoot, 'tmp'),
          runSmokeCheck: false,
        }),
      /Symlink rejected/
    );
  } finally {
    fs.rmSync(fakeRoot, { recursive: true, force: true });
  }
});
