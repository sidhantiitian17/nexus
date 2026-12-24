/**
 * Stable error codes and error class for the Nexus browser runtime.
 */

export const ErrorCode = Object.freeze({
  MALFORMED_INPUT: 'MALFORMED_INPUT',
  UNSUPPORTED_OP: 'UNSUPPORTED_OP',
  INVALID_URL: 'INVALID_URL',
  INVALID_CDP_URL: 'INVALID_CDP_URL',
  MISSING_PARAM: 'MISSING_PARAM',
  UNKNOWN_REF: 'UNKNOWN_REF',
  STALE_REF: 'STALE_REF',
  AMBIGUOUS_TARGET: 'AMBIGUOUS_TARGET',
  TARGET_NOT_FOUND: 'TARGET_NOT_FOUND',
  TIMEOUT: 'TIMEOUT',
  DOCUMENT_REPLACED: 'DOCUMENT_REPLACED',
  ASSERTION_FAILED: 'ASSERTION_FAILED',
  NAVIGATION_FAILED: 'NAVIGATION_FAILED',
  BROWSER_UNAVAILABLE: 'BROWSER_UNAVAILABLE',
  BROWSER_LAUNCH_FAILED: 'BROWSER_LAUNCH_FAILED',
  SESSION_CLOSED: 'SESSION_CLOSED',
  PLAIN_FILL_SENSITIVE_FIELD: 'PLAIN_FILL_SENSITIVE_FIELD',
  RESET_FAILED: 'RESET_FAILED',
  INTERNAL_ERROR: 'INTERNAL_ERROR',
});

export class NexusError extends Error {
  /**
   * @param {string} code
   * @param {string} message
   * @param {Record<string, unknown>} [details]
   */
  constructor(code, message, details = undefined) {
    super(message);
    this.name = 'NexusError';
    this.code = code || ErrorCode.INTERNAL_ERROR;
    this.details = details;
    this.retryable = false;
  }

  toJSON(maxMessageBytes = 512) {
    const msg = truncateUtf8(String(this.message || this.code), maxMessageBytes).text;
    const out = {
      code: this.code,
      message: msg,
      retryable: false,
    };
    if (this.details && typeof this.details === 'object') {
      out.details = this.details;
    }
    return out;
  }
}

/**
 * Truncates a string to at most maxBytes in UTF-8 without splitting surrogate pairs.
 * @param {string} input
 * @param {number} maxBytes
 */
export function truncateUtf8(input, maxBytes) {
  const str = typeof input === 'string' ? input : String(input ?? '');
  const limit = Number.isFinite(maxBytes) && maxBytes > 0 ? Math.floor(maxBytes) : 4096;
  const totalBytes = Buffer.byteLength(str, 'utf8');
  if (totalBytes <= limit) {
    return { text: str, bytes: totalBytes, truncated: false };
  }
  const buf = Buffer.from(str, 'utf8').subarray(0, limit);
  // Decode cleanly; strip trailing replacement char if multi-byte sequence was cut.
  let sliced = buf.toString('utf8');
  if (sliced.endsWith('\uFFFD')) {
    sliced = sliced.slice(0, -1);
  }
  return {
    text: sliced,
    bytes: Buffer.byteLength(sliced, 'utf8'),
    truncated: true,
  };
}

/**
 * Maps an arbitrary thrown error to a NexusError without leaking unbounded stack traces.
 * @param {unknown} err
 * @param {string} [fallbackCode]
 * @returns {NexusError}
 */
export function toNexusError(err, fallbackCode = ErrorCode.INTERNAL_ERROR) {
  if (err instanceof NexusError) {
    return err;
  }
  if (err && typeof err === 'object') {
    const name = String(err.name || '');
    const msg = String(err.message || 'Unknown error');
    if (name === 'TimeoutError' || /\btimeout\b/i.test(msg)) {
      return new NexusError(ErrorCode.TIMEOUT, msg);
    }
    return new NexusError(fallbackCode, msg);
  }
  return new NexusError(fallbackCode, String(err ?? 'Unknown error'));
}
