import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { ErrorCode, NexusError } from './errors.js';

const DEFAULT_CHROME_CANDIDATES = [
  '/opt/google/chrome/chrome',
  '/usr/bin/google-chrome-stable',
  '/usr/bin/google-chrome',
  '/usr/bin/chromium',
  '/usr/bin/chromium-browser',
];

const SAFE_HEADLESS_ENV_ALLOWLIST = Object.freeze([
  'PATH',
  'LANG',
  'LC_ALL',
  'LC_CTYPE',
  'TZ',
]);

const DEFAULT_SAFE_PATH = '/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin';
const MAX_TMPDIR_LENGTH = 40;
const sessionShortTmpDirs = new Map();

/**
 * Resolves an installed Chromium/Chrome binary to a real absolute path.
 * Never downloads or installs browsers.
 * @param {string} [preferredPath]
 * @returns {string}
 */
export function resolveChromeExecutable(preferredPath) {
  const candidates = [];
  if (preferredPath) candidates.push(preferredPath);
  if (process.env.NEXUS_CHROME_PATH) candidates.push(process.env.NEXUS_CHROME_PATH);
  candidates.push(...DEFAULT_CHROME_CANDIDATES);

  for (const candidate of candidates) {
    if (!candidate || !path.isAbsolute(candidate)) continue;
    try {
      const resolved = fs.realpathSync(candidate);
      fs.accessSync(resolved, fs.constants.X_OK);
      return resolved;
    } catch {
      // Try next candidate
    }
  }

  throw new NexusError(
    ErrorCode.BROWSER_UNAVAILABLE,
    'No executable Chrome/Chromium binary found in approved system paths',
    { checked: candidates }
  );
}

/**
 * Creates a strictly isolated temporary directory tree for a single browser session.
 * Uses mode 0700 to keep session state private.
 * @param {string} [baseRuntimeDir]
 */
export function createIsolatedSessionDir(baseRuntimeDir) {
  const resolvedBase = baseRuntimeDir || process.env.NEXUS_RUNTIME_DIR;
  const rootBase = resolvedBase
    ? path.resolve(resolvedBase)
    : path.resolve(process.cwd(), '.nexus', 'runtime', 'browser');

  fs.mkdirSync(rootBase, { recursive: true, mode: 0o700 });
  const suffix = `${process.pid}-${crypto.randomBytes(6).toString('hex')}`;
  const sessionRoot = path.join(rootBase, `session-${suffix}`);
  const candidateTmp = path.join(sessionRoot, 'tmp');
  const dirs = {
    root: sessionRoot,
    home: path.join(sessionRoot, 'home'),
    xdgConfig: path.join(sessionRoot, 'xdg-config'),
    xdgCache: path.join(sessionRoot, 'xdg-cache'),
    xdgData: path.join(sessionRoot, 'xdg-data'),
    userData: path.join(sessionRoot, 'user-data'),
    tmp: candidateTmp,
  };

  try {
    for (const [key, dirPath] of Object.entries(dirs)) {
      if (key === 'tmp' && candidateTmp.length > MAX_TMPDIR_LENGTH) {
        // Keep Chrome's SingletonSocket under the Linux sun_path limit without symlinks.
        const shortTmp = fs.mkdtempSync('/tmp/nx-');
        sessionShortTmpDirs.set(sessionRoot, shortTmp);
        fs.chmodSync(shortTmp, 0o700);
        dirs.tmp = shortTmp;
      } else {
        fs.mkdirSync(dirPath, { recursive: true, mode: 0o700 });
        fs.chmodSync(dirPath, 0o700);
      }
    }
  } catch (err) {
    cleanupSessionDir(sessionRoot);
    throw err;
  }
  return dirs;
}

/**
 * Builds a minimal, allowlisted headless process environment for Chrome so it
 * never inherits parent credentials/tokens or touches personal profiles.
 * @param {ReturnType<typeof createIsolatedSessionDir>} sessionDirs
 * @param {NodeJS.ProcessEnv | Record<string, string | undefined>} [sourceEnv]
 * @returns {Record<string, string>}
 */
export function buildIsolatedEnv(sessionDirs, sourceEnv = process.env) {
  const env = {};
  if (sourceEnv && typeof sourceEnv === 'object') {
    for (const key of SAFE_HEADLESS_ENV_ALLOWLIST) {
      const value = sourceEnv[key];
      if (typeof value === 'string' && value.length > 0) {
        env[key] = value;
      }
    }
  }
  if (!env.PATH) {
    env.PATH = DEFAULT_SAFE_PATH;
  }
  if (!env.LANG) {
    env.LANG = 'C.UTF-8';
  }
  env.HOME = sessionDirs.home;
  env.XDG_CONFIG_HOME = sessionDirs.xdgConfig;
  env.XDG_CACHE_HOME = sessionDirs.xdgCache;
  env.XDG_DATA_HOME = sessionDirs.xdgData;
  if (sessionDirs.tmp) {
    env.TMPDIR = sessionDirs.tmp;
  }
  return env;
}

/**
 * Removes an isolated session directory safely, including any mapped short TMPDIR.
 * @param {string | null | undefined} sessionRoot
 * @returns {boolean}
 */
export function cleanupSessionDir(sessionRoot) {
  if (!sessionRoot) return false;
  const shortTmpDir = sessionShortTmpDirs.get(sessionRoot);
  let ok = true;
  try {
    fs.rmSync(sessionRoot, { recursive: true, force: true });
  } catch {
    ok = false;
  }
  if (shortTmpDir) {
    try {
      fs.rmSync(shortTmpDir, { recursive: true, force: true });
      sessionShortTmpDirs.delete(sessionRoot);
    } catch {
      ok = false;
    }
  }
  return ok;
}
