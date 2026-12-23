import { ErrorCode, NexusError, truncateUtf8 } from './errors.js';

const ALLOWED_NAV_PROTOCOLS = new Set(['http:', 'https:', 'data:', 'about:']);
const ALLOWED_CDP_PROTOCOLS = new Set(['http:', 'https:', 'ws:', 'wss:']);
const LOOPBACK_HOSTS = new Set(['127.0.0.1', 'localhost', '::1', '[::1]']);
const AUTHORITY_USERINFO_RE = /^[a-zA-Z][a-zA-Z0-9+.-]*:\/\/[^/?#]*@/;

function hasUrlUserinfo(rawUrl, parsed) {
  return Boolean(
    parsed.username ||
    parsed.password ||
    AUTHORITY_USERINFO_RE.test(rawUrl)
  );
}

/**
 * Sensitive-field predicate, shared by plain-fill refusal in both JS
 * drivers. Mirrors the native engine: password type, or an autocomplete
 * token of current-password / new-password / one-time-code. Plain fill
 * must refuse these; the secretRef path is the only way in.
 * @param {{ type?: unknown, autocomplete?: unknown } | null | undefined} attrs
 * @returns {boolean}
 */
export function isSensitiveField(attrs) {
  if (!attrs || typeof attrs !== 'object') return false;
  const type = typeof attrs.type === 'string' ? attrs.type.trim().toLowerCase() : '';
  if (type === 'password') return true;
  const ac = typeof attrs.autocomplete === 'string' ? attrs.autocomplete.trim().toLowerCase() : '';
  if (!ac) return false;
  const tokens = ac.split(/\s+/);
  return (
    tokens.includes('current-password') ||
    tokens.includes('new-password') ||
    tokens.includes('one-time-code')
  );
}

function escapeRegExp(str) {
  return str.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

/**
 * Validates navigation URL against allowed safe schemes and rejects URL userinfo.
 * Blocks javascript:, file:, chrome:, userinfo credentials, and malformed URLs by default.
 * @param {string} rawUrl
 * @param {{ allowFile?: boolean }} [options]
 * @returns {string}
 */
export function validateNavigationUrl(rawUrl, options = {}) {
  if (typeof rawUrl !== 'string' || rawUrl.trim().length === 0) {
    throw new NexusError(ErrorCode.INVALID_URL, 'Navigation URL must be a non-empty string');
  }
  const trimmed = rawUrl.trim();
  let parsed;
  try {
    parsed = new URL(trimmed);
  } catch {
    const safeSample = trimmed.replace(/([a-zA-Z][a-zA-Z0-9+.-]*:\/\/)[^/?#\s]*@/g, '$1[REDACTED]@');
    throw new NexusError(ErrorCode.INVALID_URL, `Malformed navigation URL: ${truncateUtf8(safeSample, 128).text}`);
  }
  if (hasUrlUserinfo(trimmed, parsed)) {
    throw new NexusError(ErrorCode.INVALID_URL, 'Navigation URL must not include userinfo credentials');
  }
  const allowed = new Set(ALLOWED_NAV_PROTOCOLS);
  if (options.allowFile) {
    allowed.add('file:');
  }
  if (!allowed.has(parsed.protocol)) {
    throw new NexusError(
      ErrorCode.INVALID_URL,
      `Disallowed URL scheme "${parsed.protocol}"`,
      { protocol: parsed.protocol }
    );
  }
  if (parsed.protocol === 'about:' && trimmed !== 'about:blank') {
    throw new NexusError(ErrorCode.INVALID_URL, 'Only about:blank is permitted for about: URLs');
  }
  return parsed.href;
}

/**
 * Validates an optional CDP endpoint URL, enforcing loopback-only control and rejecting URL userinfo.
 * @param {string} rawUrl
 * @returns {string}
 */
export function validateCdpUrl(rawUrl) {
  if (typeof rawUrl !== 'string' || rawUrl.trim().length === 0) {
    throw new NexusError(ErrorCode.INVALID_CDP_URL, 'CDP URL must be a non-empty string');
  }
  const trimmed = rawUrl.trim();
  let parsed;
  try {
    parsed = new URL(trimmed);
  } catch {
    throw new NexusError(ErrorCode.INVALID_CDP_URL, 'Malformed CDP URL');
  }
  if (hasUrlUserinfo(trimmed, parsed)) {
    throw new NexusError(ErrorCode.INVALID_CDP_URL, 'CDP URL must not include userinfo credentials');
  }
  if (!ALLOWED_CDP_PROTOCOLS.has(parsed.protocol)) {
    throw new NexusError(
      ErrorCode.INVALID_CDP_URL,
      `Disallowed CDP scheme "${parsed.protocol}"`
    );
  }
  const host = parsed.hostname.toLowerCase();
  if (!LOOPBACK_HOSTS.has(host)) {
    throw new NexusError(
      ErrorCode.INVALID_CDP_URL,
      `CDP connection restricted to loopback addresses; rejected host "${host}"`
    );
  }
  return parsed.href;
}

/**
 * Returns a secret-free origin representation of a CDP endpoint URL for info/error metadata.
 * Strips userinfo, path tokens, query strings, and fragments.
 * @param {string | null | undefined} rawUrl
 * @returns {string | null}
 */
export function redactCdpUrl(rawUrl) {
  if (typeof rawUrl !== 'string' || rawUrl.trim().length === 0) {
    return null;
  }
  const trimmed = rawUrl.trim();
  try {
    const parsed = new URL(trimmed);
    if (hasUrlUserinfo(trimmed, parsed) || !ALLOWED_CDP_PROTOCOLS.has(parsed.protocol)) {
      return '[redacted]';
    }
    const host = parsed.hostname.toLowerCase();
    if (!LOOPBACK_HOSTS.has(host)) {
      return '[redacted]';
    }
    return `${parsed.protocol}//${parsed.host}`;
  } catch {
    return '[redacted]';
  }
}

/**
 * Strips any embedded URL userinfo before returning a URL in responses.
 * @param {string} rawUrl
 * @returns {string}
 */
export function stripUrlUserinfo(rawUrl) {
  if (typeof rawUrl !== 'string' || rawUrl.length === 0) {
    return rawUrl;
  }
  try {
    const parsed = new URL(rawUrl);
    if (parsed.username || parsed.password) {
      parsed.username = '';
      parsed.password = '';
      return parsed.href;
    }
    return rawUrl;
  } catch {
    return rawUrl.replace(/([a-zA-Z][a-zA-Z0-9+.-]*:\/\/)[^/?#\s]*@/g, '$1');
  }
}

/**
 * Redacts CDP endpoint secrets, URL userinfo, and sensitive literal secrets from error/log text.
 * @param {unknown} rawText
 * @param {Array<string | null | undefined>} [secrets]
 * @param {{ redactCdpEndpoints?: boolean, redactFillCall?: boolean }} [options]
 * @returns {string}
 */
export function redactSensitiveText(rawText, secrets = [], options = {}) {
  let text = typeof rawText === 'string' ? rawText : String(rawText ?? '');
  if (!text) return text;

  // Strip URL userinfo everywhere
  text = text.replace(/([a-zA-Z][a-zA-Z0-9+.-]*:\/\/)[^/?#\s"'`]+@/g, '$1[REDACTED]@');

  const literalTokens = new Set();
  for (const item of secrets) {
    if (typeof item !== 'string' || item.length === 0) continue;
    if (options.redactCdpEndpoints) {
      try {
        const parsed = new URL(item.trim());
        const origin = `${parsed.protocol}//${parsed.host}`;
        if (text.includes(item)) {
          text = text.split(item).join(redactCdpUrl(item) || '[REDACTED]');
        }
        if (text.includes(parsed.href)) {
          text = text.split(parsed.href).join(origin);
        }
        if (parsed.username && parsed.username.length >= 2) {
          literalTokens.add(parsed.username);
          literalTokens.add(decodeURIComponent(parsed.username));
        }
        if (parsed.password && parsed.password.length >= 2) {
          literalTokens.add(parsed.password);
          literalTokens.add(decodeURIComponent(parsed.password));
        }
        if (parsed.search && parsed.search.length > 1) {
          literalTokens.add(parsed.search);
        }
        if (parsed.hash && parsed.hash.length > 1) {
          literalTokens.add(parsed.hash);
        }
        if (parsed.pathname && parsed.pathname !== '/') {
          literalTokens.add(parsed.pathname);
        }
      } catch {
        if (item.length >= 4) {
          literalTokens.add(item);
        }
      }
    } else if (item.length >= 4) {
      literalTokens.add(item);
    } else {
      // For short fill values (<4 chars), redact quoted occurrences without corrupting normal words
      for (const quote of ['"', "'", '`']) {
        const quoted = `${quote}${item}${quote}`;
        if (text.includes(quoted)) {
          text = text.split(quoted).join(`${quote}[REDACTED]${quote}`);
        }
      }
    }
  }

  for (const token of literalTokens) {
    if (token && text.includes(token)) {
      text = text.split(token).join('[REDACTED]');
    }
  }

  if (options.redactCdpEndpoints) {
    text = text.replace(
      /(wss?:\/\/[^/\s?#"'`)]+)(?:\/[^\s"'`)]*|\?[^\s"'`)]*|#[^\s"'`)]*)/gi,
      '$1/[REDACTED]'
    );
  }

  if (options.redactFillCall) {
    text = text.replace(
      /(fill\s*\(\s*)(["'`])(?:\\.|(?!\2)[\s\S])*\2(\s*\))/gi,
      '$1"[REDACTED]"$3'
    );
    const callLogIdx = text.indexOf('\nCall log:');
    if (callLogIdx !== -1) {
      text = text.slice(0, callLogIdx);
    }
    for (const item of secrets) {
      if (typeof item === 'string' && item.length > 0 && item.length < 4) {
        const re = new RegExp(`(["'\`])${escapeRegExp(item)}\\1`, 'g');
        text = text.replace(re, '$1[REDACTED]$1');
      }
    }
  }

  return text;
}

/**
 * Sanitizes untrusted page text: strips ASCII control chars (keeping \n and \t),
 * optionally collapses whitespace, and bounds output to maxBytes.
 * @param {unknown} raw
 * @param {number} [maxBytes]
 * @param {{ collapseWhitespace?: boolean, preserveLines?: boolean }} [options]
 */
export function sanitizePageText(raw, maxBytes = 4096, options = {}) {
  const str = typeof raw === 'string' ? raw : String(raw ?? '');
  // Strip C0/C1 control characters except \t (0x09) and \n (0x0A)
  let cleaned = str.replace(/[\u0000-\u0008\u000B-\u001F\u007F-\u009F]/g, '');
  if (options.collapseWhitespace) {
    if (options.preserveLines) {
      cleaned = cleaned
        .split('\n')
        .map((line) => line.replace(/\s+/g, ' ').trim())
        .filter((line) => line.length > 0)
        .join('\n');
    } else {
      cleaned = cleaned.replace(/\s+/g, ' ').trim();
    }
  }
  const bounded = truncateUtf8(cleaned, maxBytes);
  return {
    text: bounded.text,
    bytes: bounded.bytes,
    truncated: bounded.truncated,
    untrusted: true,
  };
}
