/**
 * Document-identity fence for standalone lifecycle waits.
 *
 * JS parity for the native contract in docs/SETTLED.md
 * (WAIT-FOLLOW-STOP-01): `wait load` / `wait domcontentloaded`
 * complete only on the document first observed. A mid-wait
 * replacement stops the wait with value-free DOCUMENT_REPLACED
 * details instead of silently PASSing on the new document.
 * Semantics mirror native `wait_replacement_decision` and
 * `document_replaced_details` in native/src/engine.rs exactly.
 */

const DEFAULT_PORTS = { http: 80, https: 443, ws: 80, wss: 443, ftp: 21 };

/**
 * Decide what a fresh identity observation means against the
 * baseline identity captured at wait start.
 *
 * @param {{ frameId?: string|null, loaderId?: string|null }} baseline
 * @param {{ frameId?: string|null, loaderId?: string|null }} current
 * @returns {'same'|'adopt'|'replaced'}
 *   same     — same document (or identity still unidentified on both sides)
 *   adopt    — baseline had no loader identity; adopt the first
 *              identified document as the baseline (documented
 *              residual: a replacement inside the unidentified
 *              window is not detectable by this fence)
 *   replaced — frame changed, loader changed, or loader identity
 *              was lost after being established
 */
export function replacementDecision(baseline, current) {
  const bf = baseline?.frameId ?? null;
  const bl = baseline?.loaderId ?? null;
  const cf = current?.frameId ?? null;
  const cl = current?.loaderId ?? null;
  if (bf !== null && cf !== null && bf !== cf) {
    return 'replaced';
  }
  if (bl !== null && cl !== null && bl !== cl) return 'replaced';
  if (bl !== null && cl === null) return 'replaced';
  if (bl === null && cl !== null) return 'adopt';
  return 'same';
}

function originOf(raw) {
  try {
    const u = new URL(raw);
    const port = u.port ? Number(u.port) : (DEFAULT_PORTS[u.protocol.replace(/:$/, '')] ?? null);
    return [u.protocol, u.hostname || null, port];
  } catch {
    return null;
  }
}

/**
 * Value-free DOCUMENT_REPLACED details (Dot boundary, 2026-12-19):
 * never echo the replacement destination, only whether its origin
 * differs from the baseline document's. An unparseable side cannot
 * prove same origin, so it reports changed (fail closed). A re-wait
 * confirms readiness only; it is not permission to read the
 * replacement — read/extract check their own current scope.
 *
 * @param {string} baselineUrl internal only; never returned
 * @param {string} newUrl internal only; never returned
 * @returns {{ documentReplaced: true, origin_changed: boolean }}
 */
export function documentReplacedDetails(baselineUrl, newUrl) {
  const a = originOf(baselineUrl);
  const b = originOf(newUrl);
  const originChanged = a && b ? a.some((v, i) => v !== b[i]) : true;
  return { documentReplaced: true, origin_changed: originChanged };
}

/**
 * Whether a readyState satisfies a lifecycle wait event.
 * Mirrors native: load needs 'complete'; domcontentloaded needs
 * any state past 'loading'.
 *
 * @param {string} event 'load' | 'domcontentloaded'
 * @param {string} readyState document.readyState value
 */
export function lifecycleSatisfied(event, readyState) {
  if (event === 'load') return readyState === 'complete';
  return typeof readyState === 'string' && readyState !== '' && readyState !== 'loading';
}
