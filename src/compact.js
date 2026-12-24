/**
 * Token-saving compact response formatter for Nexus JSONL and replay modes.
 * Preserves IDs, success status, modelCalls, actionable results (refs,
 * confirmation flags, untrusted markers), and stable error metadata while
 * stripping timing and verbose intermediate state.
 */

const PRESERVED_ERROR_DETAIL_KEYS = [
  'failedStep',
  'completedSteps',
  'op',
  'ref',
  'param',
  'count',
  'lineNumber',
];

function compactTextPayload(payload) {
  if (!payload || typeof payload !== 'object') {
    return payload;
  }
  const out = {
    text: payload.text,
    untrusted: Boolean(payload.untrusted),
  };
  if (payload.truncated) {
    out.truncated = true;
  }
  return out;
}

function compactError(err) {
  if (!err || typeof err !== 'object') {
    return err;
  }
  const out = {
    code: err.code,
    message: err.message,
  };
  if (err.retryable === true) {
    out.retryable = true;
  }
  if (err.details && typeof err.details === 'object' && !Array.isArray(err.details)) {
    const details = {};
    for (const key of PRESERVED_ERROR_DETAIL_KEYS) {
      if (err.details[key] !== undefined) {
        details[key] = err.details[key];
      }
    }
    if (Object.keys(details).length > 0) {
      out.details = details;
    }
  }
  return out;
}

function compactDiscoverElement(el) {
  const item = {
    ref: el.ref,
    tag: el.tag,
  };
  if (el.type) {
    item.type = el.type;
  }
  if (el.role) {
    item.role = el.role;
  }
  if (el.id) {
    item.id = el.id;
  }
  if (el.label && typeof el.label === 'object') {
    item.label = compactTextPayload(el.label);
  }
  if (el.valuePreview && typeof el.valuePreview === 'object') {
    item.valuePreview = compactTextPayload(el.valuePreview);
  }
  if (el.disabled) {
    item.disabled = true;
  }
  return item;
}

function compactReplayResult(result) {
  const steps = Array.isArray(result.steps) ? result.steps : [];
  const extractions = [];
  const failures = [];

  for (const step of steps) {
    if (step.ok && step.op === 'extract' && step.result) {
      extractions.push({
        step: step.step,
        ...(step.id !== undefined ? { id: step.id } : {}),
        result: compactResult('extract', step.result),
      });
    } else if (!step.ok) {
      failures.push({
        step: step.step,
        ...(step.id !== undefined ? { id: step.id } : {}),
        ...(step.op !== undefined ? { op: step.op } : {}),
        ok: false,
        error: compactError(step.error),
      });
    }
  }

  const out = {
    stepsTotal: result.stepsTotal ?? steps.length,
    stepsCompleted: result.stepsCompleted ?? steps.length,
    extractions,
  };
  if (failures.length > 0) {
    out.failures = failures;
  }
  return out;
}

function compactResult(op, result) {
  if (!result || typeof result !== 'object') {
    return result;
  }

  switch (op) {
    case 'ping':
      return { pong: Boolean(result.pong) };

    case 'exit':
      return { exited: Boolean(result.exited) };

    case 'reset':
      return {
        reset: Boolean(result.reset),
        clearedOrigins: Number(result.clearedOrigins) || 0,
        cookiesCleared: Boolean(result.cookiesCleared),
      };

    case 'navigate': {
      const out = {
        url: result.url,
        status: result.status,
      };
      if (result.title && typeof result.title === 'object') {
        out.title = compactTextPayload(result.title);
      }
      return out;
    }

    case 'discover': {
      const elements = Array.isArray(result.elements)
        ? result.elements.map(compactDiscoverElement)
        : [];
      const out = {
        count: result.count ?? elements.length,
        elements,
      };
      if (result.truncated) {
        out.truncated = true;
      }
      return out;
    }

    case 'click': {
      const out = { clicked: Boolean(result.clicked) };
      if (result.stillConnected !== undefined) {
        out.stillConnected = Boolean(result.stillConnected);
      }
      return out;
    }

    case 'fill': {
      const out = { filled: Boolean(result.filled) };
      if (result.confirmed !== undefined) {
        out.confirmed = Boolean(result.confirmed);
      }
      return out;
    }

    case 'press':
      return { pressed: result.pressed };

    case 'extract':
      return {
        mode: result.mode,
        ...compactTextPayload(result),
      };

    case 'wait':
      return {
        waited: result.waited,
        satisfied: Boolean(result.satisfied),
      };

    case 'assert': {
      const out = { passed: Boolean(result.passed) };
      if (result.visible !== undefined) {
        out.visible = Boolean(result.visible);
      }
      return out;
    }

    case 'replay':
      return compactReplayResult(result);

    default:
      return result;
  }
}

/**
 * Compacts a Nexus execution response for token-efficient machine consumption.
 * @param {Record<string, unknown>} response
 * @returns {Record<string, unknown>}
 */
export function compactResponse(response) {
  if (!response || typeof response !== 'object') {
    return response;
  }
  const out = {
    ok: Boolean(response.ok),
  };
  if (response.id !== undefined) {
    out.id = response.id;
  }
  if (response.op !== undefined) {
    out.op = response.op;
  }
  if (response.modelCalls !== undefined) {
    out.modelCalls = response.modelCalls;
  }
  if (response.ok) {
    if (response.result !== undefined) {
      out.result = compactResult(response.op, response.result);
    }
  } else if (response.error !== undefined) {
    out.error = compactError(response.error);
  }
  return out;
}
