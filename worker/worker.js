import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import {
  resolveHostChrome,
  runBenchmarkOp,
  runFixtureReplay,
  runPublicReplay,
  runSandboxProbe,
} from './ops.js';
import {
  assertSafeEnvironment,
  buildErrorResponse,
  isNumericOrBooleanTree,
  MAX_REQUEST_BYTES,
  MAX_RESPONSE_BYTES,
  STATIC_ERROR_MESSAGES,
  validateGrant,
  validateTimeoutMs,
  validateWorkerRequest,
  WorkerError,
  WorkerErrorCode,
} from './protocol.js';

function parseWorkerArgs(argv) {
  let grant = null;
  let runtimeDir = null;
  let timeoutMs = undefined;

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--grant') {
      grant = argv[++i];
    } else if (arg === '--runtime-dir') {
      runtimeDir = argv[++i];
    } else if (arg === '--timeout-ms') {
      timeoutMs = argv[++i];
    } else {
      throw new WorkerError(WorkerErrorCode.MALFORMED_INPUT, 'Unknown worker CLI argument');
    }
  }

  const validatedGrant = validateGrant(grant);
  if (typeof runtimeDir !== 'string' || !path.isAbsolute(runtimeDir)) {
    throw new WorkerError(WorkerErrorCode.MALFORMED_INPUT, 'Worker requires absolute --runtime-dir');
  }
  const validatedTimeout = validateTimeoutMs(timeoutMs);

  return {
    grant: validatedGrant,
    runtimeDir,
    timeoutMs: validatedTimeout,
  };
}

function readSingleBoundedPipe(fd, maxBytes, timeoutMs) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let totalBytes = 0;
    let settled = false;

    const stream = fs.createReadStream('', { fd, autoClose: true });
    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      stream.destroy();
      reject(new WorkerError(WorkerErrorCode.TIMEOUT, 'Timed out waiting for worker request'));
    }, Math.min(timeoutMs, 5000));

    const finish = (err, data) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (err) reject(err);
      else resolve(data);
    };

    stream.on('data', (chunk) => {
      const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
      totalBytes += buf.byteLength;
      if (totalBytes > maxBytes) {
        stream.destroy();
        finish(new WorkerError(WorkerErrorCode.RESOURCE_LIMIT, 'Request exceeds maximum byte limit'));
        return;
      }
      chunks.push(buf);
    });

    stream.on('end', () => {
      finish(null, Buffer.concat(chunks));
    });

    stream.on('error', () => {
      finish(new WorkerError(WorkerErrorCode.MALFORMED_INPUT, 'Failed to read private request pipe'));
    });
  });
}

function writePipeResponse(fd, payloadObj) {
  const json = JSON.stringify(payloadObj);
  if (Buffer.byteLength(json, 'utf8') > MAX_RESPONSE_BYTES) {
    const fallback = JSON.stringify(
      buildErrorResponse(payloadObj?.id ?? null, payloadObj?.op ?? null, WorkerErrorCode.RESOURCE_LIMIT, 'Response exceeds maximum byte limit')
    );
    fs.writeSync(fd, `${fallback}\n`);
    return;
  }
  fs.writeSync(fd, `${json}\n`);
}

async function runWithDeadline(promise, timeoutMs) {
  let timer;
  const timeoutPromise = new Promise((_, reject) => {
    timer = setTimeout(() => {
      reject(new WorkerError(WorkerErrorCode.TIMEOUT, 'Worker operation exceeded deadline'));
    }, timeoutMs);
  });
  try {
    return await Promise.race([promise, timeoutPromise]);
  } finally {
    clearTimeout(timer);
  }
}

export async function runWorkerMain(argv = process.argv.slice(2)) {
  const inputFd = 3;
  const outputFd = 4;
  let reqId = null;
  let reqOp = null;

  try {
    assertSafeEnvironment(process.env);
    const { grant, runtimeDir, timeoutMs } = parseWorkerArgs(argv);
    const deadline = Date.now() + timeoutMs;
    const remainingMs = () => Math.max(1, deadline - Date.now());
    const rawBuf = await readSingleBoundedPipe(inputFd, MAX_REQUEST_BYTES, timeoutMs);
    const req = validateWorkerRequest(rawBuf);
    reqId = req.id;
    reqOp = req.op;

    if (req.op !== grant) {
      throw new WorkerError(WorkerErrorCode.GRANT_DENIED, 'Operation is not granted for this worker');
    }

    const chromePath = resolveHostChrome();
    const opOptions = { runtimeDir, chromePath, timeoutMs };

    if (req.op !== 'sandboxProbe') {
      let probeResult;
      try {
        probeResult = await runWithDeadline(runSandboxProbe(opOptions), remainingMs());
      } catch (err) {
        if (err instanceof WorkerError) throw err;
        throw new WorkerError(WorkerErrorCode.SANDBOX_FAILED, 'Chrome sandbox verification failed');
      }
      if (!probeResult || probeResult.sandboxAdequate !== true) {
        throw new WorkerError(WorkerErrorCode.SANDBOX_FAILED, 'Chrome sandbox verification failed');
      }
    }

    let result;
    switch (req.op) {
      case 'fixtureReplay':
        result = await runWithDeadline(runFixtureReplay(opOptions), remainingMs());
        break;
      case 'benchmark':
        result = await runWithDeadline(runBenchmarkOp(opOptions), remainingMs());
        break;
      case 'publicReplay':
        result = await runWithDeadline(runPublicReplay(opOptions), remainingMs());
        break;
      case 'sandboxProbe':
        result = await runWithDeadline(runSandboxProbe(opOptions), remainingMs());
        break;
      case 'browserStages': {
        const { runBrowserStagesOp } = await import('./ops.js');
        result = await runWithDeadline(runBrowserStagesOp(opOptions), remainingMs());
        break;
      }
      default:
        throw new WorkerError(WorkerErrorCode.INVALID_OP, 'Unsupported operation');
    }

    if (!isNumericOrBooleanTree(result)) {
      throw new WorkerError(WorkerErrorCode.INTERNAL_ERROR, 'Worker output violated numeric/boolean contract');
    }

    writePipeResponse(outputFd, {
      ok: true,
      id: req.id,
      op: req.op,
      result,
    });
    return 0;
  } catch (err) {
    const code = err instanceof WorkerError ? err.code : WorkerErrorCode.EXECUTION_FAILED;
    const msg =
      err instanceof WorkerError
        ? STATIC_ERROR_MESSAGES[err.code] ?? err.message
        : STATIC_ERROR_MESSAGES[WorkerErrorCode.EXECUTION_FAILED];
    try {
      writePipeResponse(outputFd, buildErrorResponse(reqId, reqOp, code, msg));
    } catch {
      // Output pipe may already be closed
    }
    return 1;
  }
}

const isDirectEntry =
  process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href;

if (isDirectEntry) {
  runWorkerMain().then((code) => {
    process.exit(code);
  });
}
