export const ALLOWED_OPS = Object.freeze([
  'fixtureReplay',
  'benchmark',
  'publicReplay',
  'sandboxProbe',
  'browserStages',
]);

const ALLOWED_OP_SET = new Set(ALLOWED_OPS);
const ALLOWED_REQUEST_KEYS = new Set(['id', 'op']);
const SAFE_ID_RE = /^[a-zA-Z0-9][a-zA-Z0-9._-]{0,63}$/;
const FORBIDDEN_PROP_KEYS = new Set(['__proto__', 'constructor', 'prototype']);

export const MAX_REQUEST_BYTES = 512;
export const MAX_RESPONSE_BYTES = 65536;
export const MIN_TIMEOUT_MS = 1000;
export const MAX_TIMEOUT_MS = 120000;
export const DEFAULT_TIMEOUT_MS = 30000;
export const DEFAULT_MAX_OLD_SPACE_MB = 384;

export const WorkerErrorCode = Object.freeze({
  MALFORMED_INPUT: 'MALFORMED_INPUT',
  UNKNOWN_FIELD: 'UNKNOWN_FIELD',
  INVALID_OP: 'INVALID_OP',
  GRANT_DENIED: 'GRANT_DENIED',
  ROOT_FORBIDDEN: 'ROOT_FORBIDDEN',
  AMBIENT_OVERRIDE_REJECTED: 'AMBIENT_OVERRIDE_REJECTED',
  CREDENTIAL_FORBIDDEN: 'CREDENTIAL_FORBIDDEN',
  TIMEOUT: 'TIMEOUT',
  RESOURCE_LIMIT: 'RESOURCE_LIMIT',
  SANDBOX_FAILED: 'SANDBOX_FAILED',
  NETWORK_BLOCKED: 'NETWORK_BLOCKED',
  EXECUTION_FAILED: 'EXECUTION_FAILED',
  INTERNAL_ERROR: 'INTERNAL_ERROR',
});

export const STATIC_ERROR_MESSAGES = Object.freeze({
  [WorkerErrorCode.MALFORMED_INPUT]: 'Malformed input',
  [WorkerErrorCode.UNKNOWN_FIELD]: 'Unknown request field',
  [WorkerErrorCode.INVALID_OP]: 'Unsupported or invalid operation',
  [WorkerErrorCode.GRANT_DENIED]: 'Operation grant denied',
  [WorkerErrorCode.ROOT_FORBIDDEN]: 'Refusing to run as root',
  [WorkerErrorCode.AMBIENT_OVERRIDE_REJECTED]: 'Ambient override is forbidden',
  [WorkerErrorCode.CREDENTIAL_FORBIDDEN]: 'Credentials and secret handles are forbidden',
  [WorkerErrorCode.TIMEOUT]: 'Operation exceeded timeout',
  [WorkerErrorCode.RESOURCE_LIMIT]: 'Resource limit exceeded',
  [WorkerErrorCode.SANDBOX_FAILED]: 'Chrome sandbox verification failed',
  [WorkerErrorCode.NETWORK_BLOCKED]: 'Network access blocked',
  [WorkerErrorCode.EXECUTION_FAILED]: 'Worker execution failed',
  [WorkerErrorCode.INTERNAL_ERROR]: 'Internal worker error',
});

export function isSafeId(id) {
  return typeof id === 'string' && SAFE_ID_RE.test(id) && !id.includes('..');
}

export class WorkerError extends Error {
  /**
   * @param {string} code
   * @param {string} safeMessage
   */
  constructor(code, safeMessage) {
    super(safeMessage);
    this.name = 'WorkerError';
    this.code = code;
  }
}

const AMBIENT_OVERRIDE_ENV_KEYS = Object.freeze([
  'NEXUS_CDP_URL',
  'CDP_URL',
  'NEXUS_CHROME_PATH',
  'CHROME_PATH',
  'PLAYWRIGHT_BROWSERS_PATH',
  'PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH',
  'LD_PRELOAD',
  'NODE_OPTIONS',
]);

const CREDENTIAL_ENV_RE = /^(?:NEXUS_(?:SECRET|CREDENTIAL|TOKEN|AUTH|COOKIE|STORAGE_STATE)|BROWSER_AUTH|CHROME_AUTH)/i;

/**
 * Enforces non-root execution and rejects ambient browser/CDP overrides and credential env vars.
 * @param {NodeJS.ProcessEnv | Record<string, string | undefined>} [env]
 */
export function assertSafeEnvironment(env = process.env) {
  if (
    (typeof process.getuid === 'function' && process.getuid() === 0) ||
    (typeof process.geteuid === 'function' && process.geteuid() === 0)
  ) {
    throw new WorkerError(WorkerErrorCode.ROOT_FORBIDDEN, 'Refusing to run worker or supervisor as root');
  }

  if (!env || typeof env !== 'object') {
    return;
  }

  for (const key of AMBIENT_OVERRIDE_ENV_KEYS) {
    const val = env[key];
    if (typeof val === 'string' && val.length > 0) {
      throw new WorkerError(
        WorkerErrorCode.AMBIENT_OVERRIDE_REJECTED,
        'Ambient browser/runtime override is forbidden'
      );
    }
  }

  for (const [key, val] of Object.entries(env)) {
    if (typeof val === 'string' && val.length > 0 && CREDENTIAL_ENV_RE.test(key)) {
      throw new WorkerError(
        WorkerErrorCode.CREDENTIAL_FORBIDDEN,
        'Credentials and secret handles are forbidden; operations are anonymous only'
      );
    }
  }
}

/**
 * Validates a grant string against the fixed operation enum.
 * @param {unknown} grant
 * @returns {string}
 */
export function validateGrant(grant) {
  if (typeof grant !== 'string' || !ALLOWED_OP_SET.has(grant)) {
    throw new WorkerError(WorkerErrorCode.GRANT_DENIED, 'Invalid or missing supervisor grant');
  }
  return grant;
}

/**
 * Validates bounded timeoutMs.
 * @param {unknown} rawTimeout
 * @returns {number}
 */
export function validateTimeoutMs(rawTimeout) {
  if (rawTimeout === undefined || rawTimeout === null) {
    return DEFAULT_TIMEOUT_MS;
  }
  const num = Number(rawTimeout);
  if (!Number.isInteger(num) || num < MIN_TIMEOUT_MS || num > MAX_TIMEOUT_MS) {
    throw new WorkerError(
      WorkerErrorCode.MALFORMED_INPUT,
      `timeoutMs must be an integer between ${MIN_TIMEOUT_MS} and ${MAX_TIMEOUT_MS}`
    );
  }
  return num;
}

/**
 * Scans valid JSON text to reject duplicate object keys (including unicode-escaped keys).
 * @param {string} text
 */
function assertNoDuplicateJsonKeys(text) {
  let i = 0;
  const len = text.length;

  const skipWs = () => {
    while (i < len) {
      const c = text.charCodeAt(i);
      if (c === 32 || c === 9 || c === 10 || c === 13) i++;
      else break;
    }
  };

  const readString = () => {
    i++; // opening quote
    let out = '';
    while (i < len) {
      const ch = text[i++];
      if (ch === '"') return out;
      if (ch === '\\') {
        const esc = text[i++];
        if (esc === 'u') {
          const hex = text.slice(i, i + 4);
          out += String.fromCharCode(Number.parseInt(hex, 16));
          i += 4;
        } else if (esc === 'b') out += '\b';
        else if (esc === 'f') out += '\f';
        else if (esc === 'n') out += '\n';
        else if (esc === 'r') out += '\r';
        else if (esc === 't') out += '\t';
        else out += esc;
      } else {
        out += ch;
      }
    }
    throw new WorkerError(WorkerErrorCode.MALFORMED_INPUT, 'Malformed JSON request');
  };

  const scanValue = () => {
    skipWs();
    const ch = text[i];
    if (ch === '{') {
      i++;
      skipWs();
      const seen = new Set();
      if (text[i] === '}') {
        i++;
        return;
      }
      while (i < len) {
        skipWs();
        if (text[i] !== '"') break;
        const key = readString();
        if (seen.has(key)) {
          throw new WorkerError(WorkerErrorCode.MALFORMED_INPUT, 'Duplicate request key');
        }
        seen.add(key);
        skipWs();
        if (text[i] === ':') i++;
        scanValue();
        skipWs();
        if (text[i] === ',') {
          i++;
          continue;
        }
        if (text[i] === '}') {
          i++;
          return;
        }
        break;
      }
    } else if (ch === '[') {
      i++;
      skipWs();
      if (text[i] === ']') {
        i++;
        return;
      }
      while (i < len) {
        scanValue();
        skipWs();
        if (text[i] === ',') {
          i++;
          continue;
        }
        if (text[i] === ']') {
          i++;
          return;
        }
        break;
      }
    } else if (ch === '"') {
      readString();
    } else {
      while (i < len) {
        const c = text[i];
        if (c === ',' || c === '}' || c === ']' || c === ' ' || c === '\t' || c === '\n' || c === '\r') {
          break;
        }
        i++;
      }
    }
  };

  scanValue();
}

/**
 * Parses and validates strictly one bounded JSON request containing only { id, op }.
 * Rejects oversized payloads, multi-message streams, duplicate keys (including escaped keys),
 * unknown fields, and prototype pollution keys.
 * @param {string | Buffer} rawInput
 * @returns {{ id: string, op: string }}
 */
export function validateWorkerRequest(rawInput) {
  const buf = Buffer.isBuffer(rawInput) ? rawInput : Buffer.from(String(rawInput ?? ''), 'utf8');
  if (buf.byteLength === 0) {
    throw new WorkerError(WorkerErrorCode.MALFORMED_INPUT, 'Empty request');
  }
  if (buf.byteLength > MAX_REQUEST_BYTES) {
    throw new WorkerError(WorkerErrorCode.RESOURCE_LIMIT, 'Request exceeds maximum byte limit');
  }

  const text = buf.toString('utf8').trim();
  if (!text) {
    throw new WorkerError(WorkerErrorCode.MALFORMED_INPUT, 'Empty request');
  }
  if (text.includes('\n') || text.includes('\r')) {
    throw new WorkerError(WorkerErrorCode.MALFORMED_INPUT, 'Exactly one single-line JSON request is allowed');
  }

  let parsed;
  try {
    parsed = JSON.parse(text);
  } catch {
    throw new WorkerError(WorkerErrorCode.MALFORMED_INPUT, 'Malformed JSON request');
  }

  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    throw new WorkerError(WorkerErrorCode.MALFORMED_INPUT, 'Request must be a JSON object');
  }

  assertNoDuplicateJsonKeys(text);

  for (const key of Object.getOwnPropertyNames(parsed)) {
    if (FORBIDDEN_PROP_KEYS.has(key)) {
      throw new WorkerError(WorkerErrorCode.UNKNOWN_FIELD, 'Forbidden property name');
    }
    if (!ALLOWED_REQUEST_KEYS.has(key)) {
      throw new WorkerError(WorkerErrorCode.UNKNOWN_FIELD, 'Unknown request field');
    }
  }

  if (!isSafeId(parsed.id)) {
    throw new WorkerError(WorkerErrorCode.MALFORMED_INPUT, 'Invalid request id');
  }

  if (typeof parsed.op !== 'string' || !ALLOWED_OP_SET.has(parsed.op)) {
    throw new WorkerError(WorkerErrorCode.INVALID_OP, 'Unsupported or invalid operation');
  }

  return { id: parsed.id, op: parsed.op };
}

/**
 * Recursively verifies that an observations object contains only finite numbers, booleans, or null.
 * @param {unknown} value
 * @returns {boolean}
 */
export function isNumericOrBooleanTree(value) {
  if (value === null || typeof value === 'boolean') {
    return true;
  }
  if (typeof value === 'number') {
    return Number.isFinite(value);
  }
  if (Array.isArray(value)) {
    return value.every((item) => isNumericOrBooleanTree(item));
  }
  if (typeof value === 'object') {
    for (const key of Object.getOwnPropertyNames(value)) {
      if (FORBIDDEN_PROP_KEYS.has(key)) {
        return false;
      }
      if (!isNumericOrBooleanTree(value[key])) {
        return false;
      }
    }
    return true;
  }
  return false;
}

/**
 * Validates a single worker reply line, matching expected id/op, rejecting multiple lines,
 * malformed JSON, extra fields, and raw strings, and projecting errors to static codes/messages.
 * @param {string | Buffer} rawOutput
 * @param {string} expectedId
 * @param {string} expectedOp
 */
export function validateWorkerReply(rawOutput, expectedId, expectedOp) {
  const buf = Buffer.isBuffer(rawOutput) ? rawOutput : Buffer.from(String(rawOutput ?? ''), 'utf8');
  if (buf.byteLength > MAX_RESPONSE_BYTES) {
    throw new WorkerError(WorkerErrorCode.RESOURCE_LIMIT, 'Worker response exceeded byte limit');
  }

  const text = buf.toString('utf8').trim();
  if (!text) {
    throw new WorkerError(WorkerErrorCode.EXECUTION_FAILED, 'Worker exited without response');
  }
  if (text.includes('\n') || text.includes('\r')) {
    throw new WorkerError(WorkerErrorCode.INTERNAL_ERROR, 'Worker returned multiple responses');
  }

  let parsed;
  try {
    parsed = JSON.parse(text);
  } catch {
    throw new WorkerError(WorkerErrorCode.INTERNAL_ERROR, 'Worker returned malformed response');
  }

  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    throw new WorkerError(WorkerErrorCode.INTERNAL_ERROR, 'Worker returned malformed response');
  }

  const keys = Object.getOwnPropertyNames(parsed);
  for (const key of keys) {
    if (FORBIDDEN_PROP_KEYS.has(key)) {
      throw new WorkerError(WorkerErrorCode.INTERNAL_ERROR, 'Worker returned forbidden property');
    }
  }

  if (typeof parsed.ok !== 'boolean' || parsed.id !== expectedId || parsed.op !== expectedOp) {
    throw new WorkerError(WorkerErrorCode.INTERNAL_ERROR, 'Worker response mismatched request id or op');
  }

  if (parsed.ok === true) {
    const allowedSuccess = new Set(['ok', 'id', 'op', 'result']);
    if (!keys.every((k) => allowedSuccess.has(k)) || !('result' in parsed)) {
      throw new WorkerError(WorkerErrorCode.INTERNAL_ERROR, 'Worker returned invalid response shape');
    }
    if (parsed.result === undefined || !isNumericOrBooleanTree(parsed.result)) {
      throw new WorkerError(WorkerErrorCode.INTERNAL_ERROR, 'Worker output violated numeric/boolean contract');
    }
    return {
      ok: true,
      id: expectedId,
      op: expectedOp,
      result: parsed.result,
    };
  }

  const allowedError = new Set(['ok', 'id', 'op', 'error']);
  if (
    !keys.every((k) => allowedError.has(k)) ||
    !parsed.error ||
    typeof parsed.error !== 'object' ||
    Array.isArray(parsed.error)
  ) {
    throw new WorkerError(WorkerErrorCode.INTERNAL_ERROR, 'Worker returned invalid error shape');
  }

  const errKeys = Object.getOwnPropertyNames(parsed.error);
  const allowedErrFields = new Set(['code', 'message']);
  if (
    errKeys.some((k) => FORBIDDEN_PROP_KEYS.has(k) || !allowedErrFields.has(k)) ||
    typeof parsed.error.code !== 'string'
  ) {
    throw new WorkerError(WorkerErrorCode.INTERNAL_ERROR, 'Worker returned invalid error shape');
  }

  const projectedCode = Object.values(WorkerErrorCode).includes(parsed.error.code)
    ? parsed.error.code
    : WorkerErrorCode.EXECUTION_FAILED;
  const projectedMessage =
    STATIC_ERROR_MESSAGES[projectedCode] ?? STATIC_ERROR_MESSAGES[WorkerErrorCode.EXECUTION_FAILED];

  return buildErrorResponse(expectedId, expectedOp, projectedCode, projectedMessage);
}

/**
 * Builds a safe, bounded error response without raw error strings or page data.
 * @param {string | null} id
 * @param {string | null} op
 * @param {string} code
 * @param {string} safeMessage
 */
export function buildErrorResponse(id, op, code, safeMessage) {
  const safeCode = Object.values(WorkerErrorCode).includes(code) ? code : WorkerErrorCode.INTERNAL_ERROR;
  const fallbackMsg = STATIC_ERROR_MESSAGES[safeCode] ?? STATIC_ERROR_MESSAGES[WorkerErrorCode.INTERNAL_ERROR];
  return {
    ok: false,
    id: isSafeId(id) ? id : null,
    op: op && ALLOWED_OP_SET.has(op) ? op : null,
    error: {
      code: safeCode,
      message: typeof safeMessage === 'string' && safeMessage.length > 0 && safeMessage.length <= 256 ? safeMessage : fallbackMsg,
    },
  };
}
