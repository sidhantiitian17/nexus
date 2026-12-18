import { execFileSync, spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import zlib from 'node:zlib';

const UNIT_OPS = Object.freeze([
  'sandboxProbe',
  'fixtureReplay',
  'benchmark',
  'browserStages',
  'publicReplay',
]);

const FORBIDDEN_PATH_PATTERNS = [
  /(^|\/)\.git(\/|$)/,
  /(^|\/)\.nexus(\/|$)/,
  /(^|\/)\.env(\.|$)/,
  /(^|\/)logs?(\/|$)/i,
  /\.log$/i,
  /\.(pem|key|p12|pfx|crt)$/i,
  /\.test\.m?js$/i,
];

function ensurePrivateDir(dirPath) {
  fs.mkdirSync(dirPath, { recursive: true, mode: 0o700 });
  fs.chmodSync(dirPath, 0o700);
}

function assertSafeRelativePath(relPath) {
  if (!relPath || typeof relPath !== 'string') {
    throw new Error(`Invalid relative path: ${String(relPath)}`);
  }
  if (relPath.includes('\0') || relPath.includes('\\') || path.isAbsolute(relPath)) {
    throw new Error(`Unsafe path rejected: ${relPath}`);
  }
  const normalized = path.posix.normalize(relPath);
  if (
    normalized === '.' ||
    normalized === '..' ||
    normalized.startsWith('../') ||
    normalized.startsWith('/')
  ) {
    throw new Error(`Path traversal rejected: ${relPath}`);
  }
  for (const pattern of FORBIDDEN_PATH_PATTERNS) {
    if (pattern.test(normalized)) {
      throw new Error(`Forbidden file/path rejected: ${normalized}`);
    }
  }
  return normalized;
}

function assertRegularFileInsideRoot(rootReal, rootDir, relPath) {
  const safeRel = assertSafeRelativePath(relPath);
  const absPath = path.join(rootDir, safeRel);
  const lstat = fs.lstatSync(absPath);
  if (lstat.isSymbolicLink()) {
    throw new Error(`Symlink rejected: ${safeRel}`);
  }
  if (!lstat.isFile()) {
    throw new Error(`Non-regular file rejected: ${safeRel}`);
  }
  const realPath = fs.realpathSync(absPath);
  if (realPath !== rootReal && !realPath.startsWith(rootReal + path.sep)) {
    throw new Error(`Path escapes workspace root: ${safeRel}`);
  }
  return { relPath: safeRel, absPath, mode: lstat.mode };
}

function assertDirInsideRoot(rootReal, rootDir, relDir) {
  const safeRel = assertSafeRelativePath(relDir);
  const absDir = path.join(rootDir, safeRel);
  const lstat = fs.lstatSync(absDir);
  if (lstat.isSymbolicLink()) {
    throw new Error(`Symlink directory rejected: ${safeRel}`);
  }
  if (!lstat.isDirectory()) {
    throw new Error(`Expected directory: ${safeRel}`);
  }
  const realDir = fs.realpathSync(absDir);
  if (realDir !== rootReal && !realDir.startsWith(rootReal + path.sep)) {
    throw new Error(`Directory escapes workspace root: ${safeRel}`);
  }
  return absDir;
}

function collectDirFiles(rootReal, rootDir, relDir, { recursive = false, filter = null } = {}) {
  const absDir = assertDirInsideRoot(rootReal, rootDir, relDir);
  const entries = fs.readdirSync(absDir, { withFileTypes: true });
  entries.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));

  const results = [];
  for (const entry of entries) {
    const childRel = path.posix.join(relDir, entry.name);
    const childAbs = path.join(rootDir, childRel);
    const lstat = fs.lstatSync(childAbs);

    if (lstat.isSymbolicLink()) {
      throw new Error(`Symlink rejected: ${childRel}`);
    }
    if (lstat.isDirectory()) {
      if (recursive) {
        results.push(...collectDirFiles(rootReal, rootDir, childRel, { recursive, filter }));
      }
      continue;
    }
    if (!lstat.isFile()) {
      throw new Error(`Special file rejected: ${childRel}`);
    }
    if (filter && !filter(childRel, entry.name)) {
      continue;
    }
    results.push(assertRegularFileInsideRoot(rootReal, rootDir, childRel));
  }
  return results;
}

export function collectAllowlistedFiles(rootDir) {
  const rootReal = fs.realpathSync(rootDir);
  const files = new Map();

  const addFile = (relPath) => {
    const info = assertRegularFileInsideRoot(rootReal, rootDir, relPath);
    files.set(info.relPath, info);
  };

  // Package manifests
  addFile('package.json');
  addFile('package-lock.json');

  // CLI & benchmarks & test fixture
  addFile('bin/nexus.js');
  addFile('bench/benchmark.js');
  addFile('bench/stages.js');
  addFile('test/fixtures/server.js');

  // src/*.js
  for (const info of collectDirFiles(rootReal, rootDir, 'src', {
    recursive: false,
    filter: (_rel, name) => name.endsWith('.js'),
  })) {
    files.set(info.relPath, info);
  }

  // worker/*.js
  for (const info of collectDirFiles(rootReal, rootDir, 'worker', {
    recursive: false,
    filter: (_rel, name) => name.endsWith('.js'),
  })) {
    files.set(info.relPath, info);
  }

  // worker/deploy units & README
  addFile('worker/deploy/README.md');
  for (const op of UNIT_OPS) {
    addFile(`worker/deploy/nexus-host-${op}.service`);
  }

  // Installed node_modules/playwright-core (including LICENSE)
  addFile('node_modules/playwright-core/package.json');
  addFile('node_modules/playwright-core/LICENSE');
  for (const info of collectDirFiles(rootReal, rootDir, 'node_modules/playwright-core', {
    recursive: true,
  })) {
    files.set(info.relPath, info);
  }

  return Array.from(files.values()).sort((a, b) =>
    a.relPath < b.relPath ? -1 : a.relPath > b.relPath ? 1 : 0
  );
}

function validateArchiveEntries(tarballPath, expectedRelPaths) {
  const listing = execFileSync('tar', ['-tvzf', tarballPath], {
    encoding: 'utf8',
    maxBuffer: 32 * 1024 * 1024,
  });

  const expectedSet = new Set(expectedRelPaths);
  const actualFiles = new Set();

  for (const rawLine of listing.split('\n')) {
    const line = rawLine.trim();
    if (!line) continue;

    const typeChar = line[0];
    if (typeChar !== '-' && typeChar !== 'd') {
      throw new Error(`Archive contains non-file/non-dir entry: ${line}`);
    }

    // Parse tar -tvzf line: perms owner/group size date time name
    const match = line.match(/^\S+\s+\S+\s+\d+\s+\d{4}-\d{2}-\d{2}\s+\d{2}:\d{2}\s+(.+)$/);
    if (!match) {
      throw new Error(`Unable to parse tar listing line: ${line}`);
    }
    let entryPath = match[1];
    if (entryPath.startsWith('./')) {
      entryPath = entryPath.slice(2);
    }
    if (!entryPath || entryPath === '.') continue;
    if (entryPath.endsWith('/')) {
      entryPath = entryPath.slice(0, -1);
    }

    assertSafeRelativePath(entryPath);
    if (typeChar === '-') {
      if (!expectedSet.has(entryPath)) {
        throw new Error(`Unexpected file in archive: ${entryPath}`);
      }
      actualFiles.add(entryPath);
    }
  }

  if (actualFiles.size !== expectedSet.size) {
    const missing = expectedRelPaths.filter((p) => !actualFiles.has(p));
    throw new Error(`Archive missing expected files: ${missing.join(', ')}`);
  }
}

function validateUnpackedRoot(unpackedDir, expectedRelPaths, { runSmokeCheck = true } = {}) {
  for (const relPath of expectedRelPaths) {
    const target = path.join(unpackedDir, relPath);
    const lstat = fs.lstatSync(target);
    if (lstat.isSymbolicLink() || !lstat.isFile()) {
      throw new Error(`Unpacked entry is not a regular file: ${relPath}`);
    }
  }

  // Ensure no non-fixture test files exist under unpackedDir/test
  const testDir = path.join(unpackedDir, 'test');
  if (fs.existsSync(testDir)) {
    const entries = fs.readdirSync(testDir);
    if (entries.length !== 1 || entries[0] !== 'fixtures') {
      throw new Error(`Unexpected entries under unpacked test/: ${entries.join(', ')}`);
    }
  }

  if (runSmokeCheck && fs.existsSync(path.join(unpackedDir, 'worker', 'supervisor.js'))) {
    const res = spawnSync(
      process.execPath,
      [
        path.join(unpackedDir, 'worker', 'supervisor.js'),
        '--grant',
        'benchmark',
        '--timeout-ms',
        '5000',
        '--max-old-space-mb',
        '256',
      ],
      {
        input: JSON.stringify({ id: 'host', op: 'fixtureReplay' }),
        encoding: 'utf8',
        cwd: unpackedDir,
        env: {
          PATH: '/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin',
          LANG: 'C.UTF-8',
          HOME: unpackedDir,
          TMPDIR: unpackedDir,
        },
      }
    );
    if (res.status !== 1) {
      throw new Error(`Unpacked supervisor smoke check failed with status ${res.status}: ${res.stderr}`);
    }
    const parsed = JSON.parse(res.stdout.trim());
    if (parsed.ok !== false || parsed.error?.code !== 'GRANT_DENIED') {
      throw new Error(`Unexpected unpacked supervisor output: ${res.stdout}`);
    }
  }
}

export function packageWorker({
  rootDir = process.cwd(),
  outDir = path.join(rootDir, '.nexus', 'runtime', 'release'),
  tmpBaseDir = path.join(rootDir, '.nexus', 'runtime', 'tmp'),
  runSmokeCheck = true,
} = {}) {
  const resolvedRoot = path.resolve(rootDir);
  const resolvedOutDir = path.resolve(outDir);
  const resolvedTmpBase = path.resolve(tmpBaseDir);

  // Ensure private tmp is inside workspace root unless explicitly overridden within a safe dir
  const rootReal = fs.realpathSync(resolvedRoot);
  ensurePrivateDir(resolvedTmpBase);
  const tmpBaseReal = fs.realpathSync(resolvedTmpBase);
  if (tmpBaseReal !== rootReal && !tmpBaseReal.startsWith(rootReal + path.sep)) {
    throw new Error(`tmpBaseDir must reside inside workspace root: ${resolvedTmpBase}`);
  }

  // Ensure .nexus/runtime (if parent of outDir/tmpBaseDir) is private
  const runtimeDir = path.join(resolvedRoot, '.nexus', 'runtime');
  if (resolvedOutDir.startsWith(runtimeDir) || resolvedTmpBase.startsWith(runtimeDir)) {
    ensurePrivateDir(path.join(resolvedRoot, '.nexus'));
    ensurePrivateDir(runtimeDir);
  }
  ensurePrivateDir(resolvedOutDir);

  const files = collectAllowlistedFiles(resolvedRoot);
  const expectedRelPaths = files.map((f) => f.relPath);
  const runTmp = fs.mkdtempSync(path.join(resolvedTmpBase, 'pkg-'));
  fs.chmodSync(runTmp, 0o700);

  const stageDir = path.join(runTmp, 'stage');
  const unpackDir = path.join(runTmp, 'unpacked');
  fs.mkdirSync(stageDir, { mode: 0o755 });
  fs.mkdirSync(unpackDir, { mode: 0o700 });

  const archiveName = 'nexus-host.tar.gz';
  const shaName = 'nexus-host.tar.gz.sha256';
  const archivePath = path.join(resolvedOutDir, archiveName);
  const shaPath = path.join(resolvedOutDir, shaName);
  const tmpArchivePath = path.join(runTmp, archiveName);
  const tmpShaPath = path.join(runTmp, shaName);

  try {
    for (const file of files) {
      const dest = path.join(stageDir, file.relPath);
      fs.mkdirSync(path.dirname(dest), { recursive: true, mode: 0o755 });
      fs.copyFileSync(file.absPath, dest);
      const isExec = (file.mode & 0o111) !== 0;
      fs.chmodSync(dest, isExec ? 0o755 : 0o644);
    }

    // Create deterministic tar stream and gzip deterministically (mtime=0)
    const tarBuffer = execFileSync(
      'tar',
      ['--sort=name', '--mtime=@0', '--owner=0', '--group=0', '--numeric-owner', '-cf', '-', '-C', stageDir, '.'],
      { maxBuffer: 128 * 1024 * 1024 }
    );
    const gzBuffer = zlib.gzipSync(tarBuffer, { level: 9 });
    fs.writeFileSync(tmpArchivePath, gzBuffer, { mode: 0o600 });

    const sha256 = crypto.createHash('sha256').update(gzBuffer).digest('hex');
    fs.writeFileSync(tmpShaPath, `${sha256}  ${archiveName}\n`, { mode: 0o600 });

    // Validate archive entries and unpack into fresh temp root
    validateArchiveEntries(tmpArchivePath, expectedRelPaths);
    execFileSync('tar', ['--no-same-owner', '-xzf', tmpArchivePath, '-C', unpackDir]);
    validateUnpackedRoot(unpackDir, expectedRelPaths, { runSmokeCheck });

    // Move validated artifacts into private outDir
    fs.copyFileSync(tmpArchivePath, archivePath);
    fs.chmodSync(archivePath, 0o600);
    fs.copyFileSync(tmpShaPath, shaPath);
    fs.chmodSync(shaPath, 0o600);

    return {
      archivePath,
      shaPath,
      sha256,
      fileCount: expectedRelPaths.length,
      bytes: gzBuffer.length,
    };
  } finally {
    fs.rmSync(runTmp, { recursive: true, force: true });
  }
}

function parseCliArgs(argv) {
  const opts = {};
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--out-dir' && argv[i + 1]) {
      opts.outDir = argv[++i];
    } else if (arg === '--root-dir' && argv[i + 1]) {
      opts.rootDir = argv[++i];
    } else if (arg === '--tmp-dir' && argv[i + 1]) {
      opts.tmpBaseDir = argv[++i];
    } else if (arg === '--no-smoke') {
      opts.runSmokeCheck = false;
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  return opts;
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  const result = packageWorker(parseCliArgs(process.argv.slice(2)));
  process.stdout.write(`${JSON.stringify(result)}\n`);
}
