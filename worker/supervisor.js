import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';
import {
  ALLOWED_OPS,
  assertSafeEnvironment,
  buildErrorResponse,
  DEFAULT_MAX_OLD_SPACE_MB,
  MAX_REQUEST_BYTES,
  MAX_RESPONSE_BYTES,
  STATIC_ERROR_MESSAGES,
  validateGrant,
  validateTimeoutMs,
  validateWorkerReply,
  validateWorkerRequest,
  WorkerError,
  WorkerErrorCode,
} from './protocol.js';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const DEFAULT_WORKER_PATH = path.join(__dirname, 'worker.js');
const DEFAULT_SAFE_PATH = '/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin';

function createEphemeralWorkerDirs(baseTmpDir = os.tmpdir()) {
  const root = fs.mkdtempSync(path.join(baseTmpDir, 'nexus-sup-'));
  fs.chmodSync(root, 0o700);
  const dirs = {
    root,
    cwd: path.join(root, 'cwd'),
    home: path.join(root, 'home'),
    tmp: path.join(root, 'tmp'),
    xdgConfig: path.join(root, 'xdg-config'),
    xdgCache: path.join(root, 'xdg-cache'),
    xdgData: path.join(root, 'xdg-data'),
    runtime: path.join(root, 'runtime'),
  };
  for (const dirPath of Object.values(dirs)) {
    fs.mkdirSync(dirPath, { recursive: true, mode: 0o700 });
    fs.chmodSync(dirPath, 0o700);
  }
  return dirs;
}

export function buildSanitizedWorkerEnv(dirs) {
  return {
    PATH: DEFAULT_SAFE_PATH,
    LANG: 'C.UTF-8',
    LC_ALL: 'C.UTF-8',
    TZ: 'UTC',
    HOME: dirs.home,
    TMPDIR: dirs.tmp,
    XDG_CONFIG_HOME: dirs.xdgConfig,
    XDG_CACHE_HOME: dirs.xdgCache,
    XDG_DATA_HOME: dirs.xdgData,
  };
}

function killProcessGroup(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return;
  try {
    process.kill(-pid, 'SIGKILL');
  } catch {
    try {
      process.kill(pid, 'SIGKILL');
    } catch {
      // Already exited
    }
  }
}

function validateMaxOldSpaceMb(raw) {
  if (raw === undefined || raw === null) return DEFAULT_MAX_OLD_SPACE_MB;
  const num = Number(raw);
  if (!Number.isInteger(num) || num < 128 || num > 1024) {
    throw new WorkerError(WorkerErrorCode.MALFORMED_INPUT, 'maxOldSpaceMb must be an integer between 128 and 1024');
  }
  return num;
}

/**
 * Runs a single bounded request in an isolated, non-root Linux worker process
 * over private inherited pipes (fd 3/4) with sanitized env, ephemeral cwd/home/tmp,
 * separate supervisor grant enforcement, hard timeout, and process-group cleanup.
 *
 * @param {{
 *   requestRaw: string | Buffer,
 *   grant: string,
 *   timeoutMs?: number,
 *   maxOldSpaceMb?: number,
 *   workerPath?: string,
 *   env?: NodeJS.ProcessEnv | Record<string, string | undefined>,
 *   baseTmpDir?: string
 * }} options
 */
export async function runSupervisedWorker(options) {
  let reqId = null;
  let reqOp = null;
  let dirs = null;
  let child = null;
  let onSignal = null;

  try {
    assertSafeEnvironment(options?.env ?? process.env);
    const grant = validateGrant(options?.grant);
    const timeoutMs = validateTimeoutMs(options?.timeoutMs);
    const maxOldSpaceMb = validateMaxOldSpaceMb(options?.maxOldSpaceMb);

    const req = validateWorkerRequest(options?.requestRaw);
    reqId = req.id;
    reqOp = req.op;

    if (req.op !== grant) {
      throw new WorkerError(WorkerErrorCode.GRANT_DENIED, 'Requested operation does not match supervisor grant');
    }

    const workerPath = path.resolve(options?.workerPath || DEFAULT_WORKER_PATH);
    dirs = createEphemeralWorkerDirs(options?.baseTmpDir);
    const sanitizedEnv = buildSanitizedWorkerEnv(dirs);

    const args = [
      `--max-old-space-size=${maxOldSpaceMb}`,
      workerPath,
      '--grant',
      grant,
      '--runtime-dir',
      dirs.runtime,
      '--timeout-ms',
      String(timeoutMs),
    ];

    child = spawn(process.execPath, args, {
      cwd: dirs.cwd,
      env: sanitizedEnv,
      detached: true,
      stdio: ['ignore', 'ignore', 'pipe', 'pipe', 'pipe'],
    });

    const responsePromise = new Promise((resolve, reject) => {
      const outChunks = [];
      let outBytes = 0;
      let errBytes = 0;
      let timedOut = false;
      let settled = false;

      const destroyChildStdio = () => {
        try { child.stdio[3]?.destroy(); } catch {}
        try { child.stdio[4]?.destroy(); } catch {}
        try { child.stderr?.destroy(); } catch {}
      };

      const timer = setTimeout(() => {
        timedOut = true;
        killProcessGroup(child.pid);
        destroyChildStdio();
        if (!settled) {
          settled = true;
          reject(new WorkerError(WorkerErrorCode.TIMEOUT, 'Supervised worker exceeded hard timeout'));
        }
      }, timeoutMs + 1500);

      const finish = (err, data) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        if (err) reject(err);
        else resolve(data);
      };

      onSignal = () => {
        killProcessGroup(child.pid);
        destroyChildStdio();
        finish(new WorkerError(WorkerErrorCode.EXECUTION_FAILED, 'Supervisor interrupted by signal'));
      };
      process.once('SIGTERM', onSignal);
      process.once('SIGINT', onSignal);

      // Bound stderr without ever logging raw contents
      child.stderr.on('data', (chunk) => {
        errBytes += chunk.byteLength;
        if (errBytes > 4096) {
          child.stderr.destroy();
        }
      });

      child.stdio[4].on('data', (chunk) => {
        const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
        outBytes += buf.byteLength;
        if (outBytes > MAX_RESPONSE_BYTES) {
          killProcessGroup(child.pid);
          destroyChildStdio();
          finish(new WorkerError(WorkerErrorCode.RESOURCE_LIMIT, 'Worker response exceeded byte limit'));
          return;
        }
        outChunks.push(buf);
      });

      child.on('error', () => {
        finish(new WorkerError(WorkerErrorCode.EXECUTION_FAILED, 'Failed to spawn worker process'));
      });

      child.on('close', (code, signal) => {
        if (timedOut) return;
        try {
          const validated = validateWorkerReply(Buffer.concat(outChunks), req.id, req.op);
          if (validated.ok && (code !== 0 || signal !== null)) {
            finish(
              new WorkerError(
                WorkerErrorCode.EXECUTION_FAILED,
                STATIC_ERROR_MESSAGES[WorkerErrorCode.EXECUTION_FAILED]
              )
            );
            return;
          }
          finish(null, validated);
        } catch (err) {
          finish(
            err instanceof WorkerError
              ? err
              : new WorkerError(WorkerErrorCode.INTERNAL_ERROR, STATIC_ERROR_MESSAGES[WorkerErrorCode.INTERNAL_ERROR])
          );
        }
      });

      // Deliver exactly one bounded request on private fd 3, then close
      child.stdio[3].on('error', () => {});
      child.stdio[3].end(`${JSON.stringify(req)}\n`);
    });

    const response = await responsePromise;
    return response;
  } catch (err) {
    const code = err instanceof WorkerError ? err.code : WorkerErrorCode.INTERNAL_ERROR;
    const msg = err instanceof WorkerError ? err.message : 'Supervisor execution failed';
    return buildErrorResponse(reqId, reqOp, code, msg);
  } finally {
    if (onSignal) {
      process.removeListener('SIGTERM', onSignal);
      process.removeListener('SIGINT', onSignal);
    }
    if (child?.pid) {
      killProcessGroup(child.pid);
      if (child.exitCode === null && child.signalCode === null) {
        await new Promise((resolve) => {
          const t = setTimeout(resolve, 500);
          child.once('close', () => {
            clearTimeout(t);
            resolve();
          });
        });
      }
    }
    if (dirs?.root) {
      try {
        fs.rmSync(dirs.root, { recursive: true, force: true });
      } catch {
        // Best-effort cleanup
      }
    }
  }
}

function parseSupervisorCliArgs(argv) {
  let grant = null;
  let timeoutMs = undefined;
  let maxOldSpaceMb = undefined;

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--grant') {
      grant = argv[++i];
    } else if (arg === '--timeout-ms') {
      timeoutMs = argv[++i];
    } else if (arg === '--max-old-space-mb') {
      maxOldSpaceMb = argv[++i];
    } else {
      throw new WorkerError(WorkerErrorCode.MALFORMED_INPUT, `Unknown supervisor CLI flag; allowed --grant (${ALLOWED_OPS.join('|')})`);
    }
  }

  return {
    grant: validateGrant(grant),
    timeoutMs: validateTimeoutMs(timeoutMs),
    maxOldSpaceMb: validateMaxOldSpaceMb(maxOldSpaceMb),
  };
}

function readBoundedStdin(maxBytes, deadlineMs = 5000, abortSignal = null) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let total = 0;
    let settled = false;

    const cleanup = () => {
      clearTimeout(timer);
      process.stdin.removeListener('data', onData);
      process.stdin.removeListener('end', onEnd);
      process.stdin.removeListener('error', onError);
      if (abortSignal) {
        abortSignal.removeEventListener('abort', onAbort);
      }
      process.stdin.pause();
      if (typeof process.stdin.unref === 'function') {
        process.stdin.unref();
      }
    };

    const fail = (err) => {
      if (settled) return;
      settled = true;
      cleanup();
      process.stdin.destroy();
      reject(err);
    };

    const timer = setTimeout(() => {
      fail(new WorkerError(WorkerErrorCode.TIMEOUT, 'Timed out waiting for stdin request'));
    }, deadlineMs);

    const onAbort = () => {
      fail(new WorkerError(WorkerErrorCode.EXECUTION_FAILED, 'Supervisor interrupted by signal'));
    };

    if (abortSignal) {
      if (abortSignal.aborted) {
        onAbort();
        return;
      }
      abortSignal.addEventListener('abort', onAbort, { once: true });
    }

    const onData = (chunk) => {
      const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
      total += buf.byteLength;
      if (total > maxBytes) {
        fail(new WorkerError(WorkerErrorCode.RESOURCE_LIMIT, 'Stdin request exceeds maximum byte limit'));
        return;
      }
      chunks.push(buf);
    };

    const onEnd = () => {
      if (!settled) {
        settled = true;
        cleanup();
        resolve(Buffer.concat(chunks));
      }
    };

    const onError = () => {
      fail(new WorkerError(WorkerErrorCode.MALFORMED_INPUT, 'Failed to read stdin'));
    };

    process.stdin.on('data', onData);
    process.stdin.on('end', onEnd);
    process.stdin.on('error', onError);
  });
}

function writeStdoutAndFlush(line) {
  return new Promise((resolve) => {
    let settled = false;
    const done = () => {
      if (settled) return;
      settled = true;
      process.stdout.removeListener('error', done);
      resolve();
    };
    process.stdout.once('error', done);
    if (process.stdout.destroyed || !process.stdout.writable) {
      done();
      return;
    }
    process.stdout.write(line, done);
  });
}

const isDirectEntry =
  process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href;

if (isDirectEntry) {
  const abortController = new AbortController();
  const handleTerm = () => {
    abortController.abort();
  };
  process.once('SIGTERM', handleTerm);
  process.once('SIGINT', handleTerm);

  (async () => {
    try {
      assertSafeEnvironment(process.env);
      const cliOpts = parseSupervisorCliArgs(process.argv.slice(2));
      const stdinDeadlineMs = Math.min(cliOpts.timeoutMs, 5000);
      const requestRaw = await readBoundedStdin(MAX_REQUEST_BYTES, stdinDeadlineMs, abortController.signal);
      const res = await runSupervisedWorker({
        requestRaw,
        grant: cliOpts.grant,
        timeoutMs: cliOpts.timeoutMs,
        maxOldSpaceMb: cliOpts.maxOldSpaceMb,
      });
      await writeStdoutAndFlush(`${JSON.stringify(res)}\n`);
      process.exit(res.ok ? 0 : 1);
    } catch (err) {
      try { process.stdin.destroy(); } catch {}
      const code = err instanceof WorkerError ? err.code : WorkerErrorCode.INTERNAL_ERROR;
      const msg = err instanceof WorkerError ? err.message : STATIC_ERROR_MESSAGES[WorkerErrorCode.INTERNAL_ERROR];
      await writeStdoutAndFlush(`${JSON.stringify(buildErrorResponse(null, null, code, msg))}\n`);
      process.exit(1);
    }
  })();
}
