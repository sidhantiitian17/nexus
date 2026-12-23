import { ErrorCode, NexusError } from './errors.js';

export const DEFAULT_TIMEOUT_MS = 5000;
export const MAX_TIMEOUT_MS = 60000;
export const MIN_TIMEOUT_MS = 10;

export const SUPPORTED_OPS = new Set([
  'ping',
  'navigate',
  'discover',
  'click',
  'fill',
  'press',
  'extract',
  'wait',
  'assert',
  'replay',
  'reset',
  'exit',
]);

/**
 * Normalizes and validates a timeout value in milliseconds.
 * @param {unknown} raw
 * @param {number} [fallback]
 * @returns {number}
 */
export function normalizeTimeoutMs(raw, fallback = DEFAULT_TIMEOUT_MS) {
  if (raw === undefined || raw === null) return fallback;
  const n = Number(raw);
  if (!Number.isFinite(n) || n < MIN_TIMEOUT_MS || n > MAX_TIMEOUT_MS) {
    throw new NexusError(
      ErrorCode.MALFORMED_INPUT,
      `timeoutMs must be between ${MIN_TIMEOUT_MS} and ${MAX_TIMEOUT_MS}`
    );
  }
  return Math.floor(n);
}

/**
 * Normalizes a target specifier from string or object form.
 * String starting with "e" followed by digits (e.g. "e1") is treated as a discovered ref;
 * otherwise treated as a CSS selector unless explicit object form is passed.
 * @param {unknown} rawTarget
 */
export function normalizeTarget(rawTarget) {
  if (typeof rawTarget === 'string') {
    const trimmed = rawTarget.trim();
    if (!trimmed) {
      throw new NexusError(ErrorCode.MALFORMED_INPUT, 'Target cannot be empty');
    }
    if (/^e\d+$/.test(trimmed)) {
      return { ref: trimmed };
    }
    return { selector: trimmed };
  }

  if (rawTarget && typeof rawTarget === 'object' && !Array.isArray(rawTarget)) {
    const { ref, selector, text, role, name } = rawTarget;
    if (typeof ref === 'string' && ref.trim()) {
      return { ref: ref.trim() };
    }
    if (typeof selector === 'string' && selector.trim()) {
      return { selector: selector.trim() };
    }
    if (typeof text === 'string' && text.length > 0) {
      return { text };
    }
    if (typeof role === 'string' && role.trim()) {
      return {
        role: role.trim(),
        name: typeof name === 'string' ? name : undefined,
      };
    }
  }

  throw new NexusError(
    ErrorCode.MALFORMED_INPUT,
    'Target must be a ref (e.g. "e1"), CSS selector, or { ref | selector | text | role } object'
  );
}

/**
 * Validates and normalizes a command object for deterministic execution.
 * @param {unknown} rawCmd
 */
export function validateCommand(rawCmd) {
  if (!rawCmd || typeof rawCmd !== 'object' || Array.isArray(rawCmd)) {
    throw new NexusError(ErrorCode.MALFORMED_INPUT, 'Command must be a JSON object');
  }

  const rawOp = typeof rawCmd.op === 'string' ? rawCmd.op.trim().toLowerCase() : '';
  const opAlias = rawOp === 'open' || rawOp === 'goto' ? 'navigate'
    : rawOp === 'scan' ? 'discover'
      : rawOp === 'quit' ? 'exit'
        : rawOp;

  if (!opAlias || !SUPPORTED_OPS.has(opAlias)) {
    throw new NexusError(
      ErrorCode.UNSUPPORTED_OP,
      `Unsupported operation "${String(rawCmd.op ?? '')}"`
    );
  }

  const id = rawCmd.id !== undefined ? String(rawCmd.id) : null;
  const timeoutMs = normalizeTimeoutMs(rawCmd.timeoutMs);

  switch (opAlias) {
    case 'ping':
    case 'reset':
    case 'exit':
      return { id, op: opAlias, timeoutMs };

    case 'navigate': {
      if (typeof rawCmd.url !== 'string' || !rawCmd.url.trim()) {
        throw new NexusError(ErrorCode.MALFORMED_INPUT, 'navigate requires a non-empty "url"');
      }
      return {
        id,
        op: 'navigate',
        url: rawCmd.url.trim(),
        waitUntil: typeof rawCmd.waitUntil === 'string' ? rawCmd.waitUntil : 'domcontentloaded',
        timeoutMs,
      };
    }

    case 'discover': {
      const limit = rawCmd.limit !== undefined ? Number(rawCmd.limit) : 64;
      if (!Number.isFinite(limit) || limit < 1 || limit > 250) {
        throw new NexusError(ErrorCode.MALFORMED_INPUT, 'discover limit must be between 1 and 250');
      }
      return {
        id,
        op: 'discover',
        limit: Math.floor(limit),
        includeHidden: Boolean(rawCmd.includeHidden),
        timeoutMs,
      };
    }

    case 'click': {
      return {
        id,
        op: 'click',
        target: normalizeTarget(rawCmd.target ?? rawCmd.ref ?? rawCmd.selector),
        timeoutMs,
      };
    }

    case 'fill': {
      if (rawCmd.value === undefined || rawCmd.value === null) {
        throw new NexusError(ErrorCode.MALFORMED_INPUT, 'fill requires "value"');
      }
      return {
        id,
        op: 'fill',
        target: normalizeTarget(rawCmd.target ?? rawCmd.ref ?? rawCmd.selector),
        value: String(rawCmd.value),
        timeoutMs,
      };
    }

    case 'press': {
      if (typeof rawCmd.key !== 'string' || !rawCmd.key.trim()) {
        throw new NexusError(ErrorCode.MALFORMED_INPUT, 'press requires non-empty "key"');
      }
      const hasTarget = rawCmd.target !== undefined || rawCmd.ref !== undefined || rawCmd.selector !== undefined;
      return {
        id,
        op: 'press',
        target: hasTarget ? normalizeTarget(rawCmd.target ?? rawCmd.ref ?? rawCmd.selector) : null,
        key: rawCmd.key.trim(),
        timeoutMs,
      };
    }

    case 'extract': {
      const mode = typeof rawCmd.mode === 'string'
        ? rawCmd.mode
        : typeof rawCmd.attr === 'string'
          ? rawCmd.attr
          : 'text';
      if (!['text', 'value', 'html', 'structured'].includes(mode)) {
        throw new NexusError(ErrorCode.MALFORMED_INPUT, 'extract mode must be text, value, html, or structured');
      }
      const maxBytes = rawCmd.maxBytes !== undefined ? Number(rawCmd.maxBytes) : 4096;
      if (!Number.isFinite(maxBytes) || maxBytes < 16 || maxBytes > 65536) {
        throw new NexusError(ErrorCode.MALFORMED_INPUT, 'extract maxBytes must be between 16 and 65536');
      }
      const maxRows = rawCmd.maxRows !== undefined ? Number(rawCmd.maxRows) : 200;
      if (!Number.isFinite(maxRows) || maxRows < 1 || maxRows > 1000) {
        throw new NexusError(ErrorCode.MALFORMED_INPUT, 'extract maxRows must be between 1 and 1000');
      }
      return {
        id,
        op: 'extract',
        target: normalizeTarget(rawCmd.target ?? rawCmd.ref ?? rawCmd.selector),
        mode,
        maxBytes: Math.floor(maxBytes),
        maxRows: Math.floor(maxRows),
        timeoutMs,
      };
    }

    case 'wait': {
      const event = typeof rawCmd.event === 'string' ? rawCmd.event.trim() : 'selector';
      if (!['selector', 'text', 'load', 'domcontentloaded', 'networkidle', 'dom_change', 'settled'].includes(event)) {
        throw new NexusError(ErrorCode.MALFORMED_INPUT, `Unsupported wait event "${event}"`);
      }
      const hasTarget = rawCmd.target !== undefined || rawCmd.ref !== undefined || rawCmd.selector !== undefined;
      const target = hasTarget ? normalizeTarget(rawCmd.target ?? rawCmd.ref ?? rawCmd.selector) : null;
      const text = typeof rawCmd.text === 'string' ? rawCmd.text : undefined;
      const state = typeof rawCmd.state === 'string' ? rawCmd.state : 'visible';
      if (event === 'selector' && !target) {
        throw new NexusError(ErrorCode.MALFORMED_INPUT, 'wait event "selector" requires a target');
      }
      if (event === 'text' && !text) {
        throw new NexusError(ErrorCode.MALFORMED_INPUT, 'wait event "text" requires "text"');
      }
      let quietMs;
      if (rawCmd.quietMs !== undefined) {
        if (!Number.isInteger(rawCmd.quietMs) || rawCmd.quietMs < 10 || rawCmd.quietMs > 5000) {
          throw new NexusError(ErrorCode.MALFORMED_INPUT, 'quietMs must be an integer between 10 and 5000');
        }
        quietMs = rawCmd.quietMs;
      }
      return {
        id,
        op: 'wait',
        event,
        target,
        text,
        state,
        quietMs,
        timeoutMs,
      };
    }

    case 'assert': {
      const target = normalizeTarget(rawCmd.target ?? rawCmd.ref ?? rawCmd.selector);
      const hasCheck = rawCmd.equals !== undefined
        || rawCmd.contains !== undefined
        || rawCmd.matches !== undefined
        || rawCmd.visible !== undefined;
      if (!hasCheck) {
        throw new NexusError(
          ErrorCode.MALFORMED_INPUT,
          'assert requires at least one of equals, contains, matches, or visible'
        );
      }
      const mode = typeof rawCmd.mode === 'string' ? rawCmd.mode : 'text';
      return {
        id,
        op: 'assert',
        target,
        mode,
        equals: rawCmd.equals !== undefined ? String(rawCmd.equals) : undefined,
        contains: rawCmd.contains !== undefined ? String(rawCmd.contains) : undefined,
        matches: rawCmd.matches !== undefined ? String(rawCmd.matches) : undefined,
        visible: rawCmd.visible !== undefined ? Boolean(rawCmd.visible) : undefined,
        timeoutMs,
      };
    }

    case 'replay': {
      if (!Array.isArray(rawCmd.steps)) {
        throw new NexusError(ErrorCode.MALFORMED_INPUT, 'replay requires a "steps" array');
      }
      const params = rawCmd.params && typeof rawCmd.params === 'object' && !Array.isArray(rawCmd.params)
        ? rawCmd.params
        : {};
      return {
        id,
        op: 'replay',
        steps: rawCmd.steps,
        params,
        stopOnFailure: rawCmd.stopOnFailure !== false,
        timeoutMs,
      };
    }

    default:
      throw new NexusError(ErrorCode.UNSUPPORTED_OP, `Unsupported operation "${opAlias}"`);
  }
}

/**
 * Tokenizes an interactive shell-like line respecting single/double quotes.
 * @param {string} line
 * @returns {string[]}
 */
export function tokenizeInteractiveLine(line) {
  const tokens = [];
  let current = '';
  let quote = null;
  let escaped = false;

  for (let i = 0; i < line.length; i++) {
    const ch = line[i];
    if (escaped) {
      current += ch;
      escaped = false;
      continue;
    }
    if (ch === '\\' && quote !== "'") {
      escaped = true;
      continue;
    }
    if (quote) {
      if (ch === quote) {
        quote = null;
      } else {
        current += ch;
      }
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
      continue;
    }
    if (/\s/.test(ch)) {
      if (current.length > 0) {
        tokens.push(current);
        current = '';
      }
      continue;
    }
    current += ch;
  }

  if (escaped || quote) {
    throw new NexusError(ErrorCode.MALFORMED_INPUT, 'Unterminated escape or quote in command');
  }
  if (current.length > 0) {
    tokens.push(current);
  }
  return tokens;
}

/**
 * Parses an interactive command line (or JSON line if starting with '{') into a raw command object.
 * @param {string} line
 */
export function parseInteractiveInput(line) {
  const trimmed = line.trim();
  if (!trimmed) return null;
  if (trimmed.startsWith('{')) {
    try {
      return JSON.parse(trimmed);
    } catch {
      throw new NexusError(ErrorCode.MALFORMED_INPUT, 'Invalid JSON command');
    }
  }

  const tokens = tokenizeInteractiveLine(trimmed);
  const cmd = tokens[0].toLowerCase();
  const args = tokens.slice(1);

  switch (cmd) {
    case 'help':
    case '?':
      return { op: 'help' };
    case 'ping':
      return { op: 'ping' };
    case 'reset':
      return { op: 'reset' };
    case 'exit':
    case 'quit':
      return { op: 'exit' };
    case 'open':
    case 'goto':
    case 'navigate':
      return { op: 'navigate', url: args[0] };
    case 'discover':
    case 'scan':
      return { op: 'discover' };
    case 'click':
      return { op: 'click', target: args[0] };
    case 'fill':
      if (args.length < 2) {
        throw new NexusError(ErrorCode.MALFORMED_INPUT, 'Usage: fill <target> <value>');
      }
      return { op: 'fill', target: args[0], value: args.slice(1).join(' ') };
    case 'press':
      if (args.length === 1) {
        return { op: 'press', key: args[0] };
      }
      if (args.length >= 2) {
        return { op: 'press', target: args[0], key: args[1] };
      }
      throw new NexusError(ErrorCode.MALFORMED_INPUT, 'Usage: press [target] <key>');
    case 'extract':
      if (args.length < 1) {
        throw new NexusError(ErrorCode.MALFORMED_INPUT, 'Usage: extract <target> [text|value|html|structured]');
      }
      return { op: 'extract', target: args[0], mode: args[1] || 'text' };
    case 'wait': {
      if (args.length < 1) {
        throw new NexusError(ErrorCode.MALFORMED_INPUT, 'Usage: wait <selector|text|load|networkidle> [arg] [timeoutMs]');
      }
      const event = args[0];
      if (event === 'text') {
        return {
          op: 'wait',
          event: 'text',
          text: args[1],
          timeoutMs: args[2] ? Number(args[2]) : undefined,
        };
      }
      if (event === 'load' || event === 'domcontentloaded' || event === 'networkidle' || event === 'dom_change') {
        return {
          op: 'wait',
          event,
          timeoutMs: args[1] ? Number(args[1]) : undefined,
        };
      }
      if (event === 'selector') {
        return {
          op: 'wait',
          event: 'selector',
          target: args[1],
          timeoutMs: args[2] ? Number(args[2]) : undefined,
        };
      }
      return {
        op: 'wait',
        event: 'selector',
        target: args[0],
        timeoutMs: args[1] ? Number(args[1]) : undefined,
      };
    }
    case 'assert': {
      if (args.length < 2) {
        throw new NexusError(ErrorCode.MALFORMED_INPUT, 'Usage: assert <target> <equals|contains|matches|visible> [expected]');
      }
      const target = args[0];
      const matcher = args[1];
      if (matcher === 'visible') {
        return { op: 'assert', target, visible: args[2] ? args[2] !== 'false' : true };
      }
      if (matcher === 'equals' || matcher === 'contains' || matcher === 'matches') {
        return { op: 'assert', target, [matcher]: args.slice(2).join(' ') };
      }
      return { op: 'assert', target, equals: args.slice(1).join(' ') };
    }
    default:
      throw new NexusError(ErrorCode.UNSUPPORTED_OP, `Unsupported interactive command "${cmd}"`);
  }
}
