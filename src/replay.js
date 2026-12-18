import { ErrorCode, NexusError } from './errors.js';

const PLACEHOLDER_RE = /(?:\{\{([a-zA-Z0-9_.-]+)\}\}|\$\{([a-zA-Z0-9_.-]+)\})/g;

/**
 * Recursively substitutes {{param}} or ${param} placeholders in a command value.
 * Throws MISSING_PARAM if a referenced key is absent from params.
 * @param {unknown} value
 * @param {Record<string, unknown>} params
 * @returns {unknown}
 */
export function substituteParams(value, params = {}) {
  if (typeof value === 'string') {
    const exactBrace = /^\{\{([a-zA-Z0-9_.-]+)\}\}$/.exec(value);
    const exactDollar = /^\$\{([a-zA-Z0-9_.-]+)\}$/.exec(value);
    const exactKey = exactBrace?.[1] ?? exactDollar?.[1];
    if (exactKey) {
      if (!Object.prototype.hasOwnProperty.call(params, exactKey) || params[exactKey] === undefined) {
        throw new NexusError(ErrorCode.MISSING_PARAM, `Missing replay parameter "${exactKey}"`, {
          param: exactKey,
        });
      }
      return params[exactKey];
    }

    return value.replace(PLACEHOLDER_RE, (_, k1, k2) => {
      const key = k1 || k2;
      if (!Object.prototype.hasOwnProperty.call(params, key) || params[key] === undefined) {
        throw new NexusError(ErrorCode.MISSING_PARAM, `Missing replay parameter "${key}"`, {
          param: key,
        });
      }
      const replacement = params[key];
      if (replacement !== null && typeof replacement === 'object') {
        throw new NexusError(
          ErrorCode.MALFORMED_INPUT,
          `Replay parameter "${key}" cannot be interpolated as object into string`
        );
      }
      return String(replacement);
    });
  }

  if (Array.isArray(value)) {
    return value.map((item) => substituteParams(item, params));
  }

  if (value && typeof value === 'object') {
    return Object.fromEntries(
      Object.entries(value).map(([k, v]) => [k, substituteParams(v, params)])
    );
  }

  return value;
}

/**
 * Parses a strict JSONL script string into an array of raw command objects.
 * Blank lines are ignored; any non-JSON or non-object line fails with MALFORMED_INPUT.
 * @param {string} content
 * @returns {Array<{ lineNumber: number, command: Record<string, unknown> }>}
 */
export function parseJsonlScript(content) {
  if (typeof content !== 'string') {
    throw new NexusError(ErrorCode.MALFORMED_INPUT, 'JSONL script content must be a string');
  }
  const lines = content.split(/\r?\n/);
  const steps = [];
  for (let i = 0; i < lines.length; i++) {
    const raw = lines[i].trim();
    if (!raw) continue;
    let parsed;
    try {
      parsed = JSON.parse(raw);
    } catch {
      throw new NexusError(
        ErrorCode.MALFORMED_INPUT,
        `Malformed JSON at line ${i + 1}`,
        { lineNumber: i + 1 }
      );
    }
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
      throw new NexusError(
        ErrorCode.MALFORMED_INPUT,
        `Line ${i + 1} must be a JSON object`,
        { lineNumber: i + 1 }
      );
    }
    steps.push({ lineNumber: i + 1, command: parsed });
  }
  return steps;
}
