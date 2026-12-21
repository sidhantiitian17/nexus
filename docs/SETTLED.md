# SETTLED — quiet-window wait (trigger inference lineage)

Credit: Ringer (Barman, Chasins, Bodik, Gulwani — OOPSLA 2016,
https://schasins.com/assets/papers/ringer.pdf) showed deterministic replay
needs inferred wait conditions ("triggers"), not fixed sleeps: replay
74% (25/34) vs CoScripter 18%. Idea only; no Ringer code used (license
unverified in our survey). MutationObserver quiet-gap debouncing is the
standard DOM-stability pattern; Playwright `networkidle` = no network
connections for 500ms, which says nothing about client-side rendering.

## Problem found in Nexus
`wait networkidle` was an alias for `load` — it returned as soon as the
load event fired, while async SPA hydration was still mutating the DOM.
An agent acting on that signal reads stale state (measured: 0/5 runs saw
final content on a 10-tick hydration fixture).

## What shipped (SETTLED-01, 2026-12-18)
- `{"op":"wait","event":"settled","quietMs":150,"timeoutMs":10000}` —
  resolves only after `quietMs` with **no DOM mutations and no completed
  resource loads** (MutationObserver + PerformanceObserver in-page; each
  mutation/resource resets the quiet timer). Reply carries auditable
  stats: `settle: {mutations, resources, quietMs, waitedMs}`.
- `networkidle` now means the same quiet window with default
  `quietMs=500` (Playwright semantics), not load.
- `quietMs` validated 10..=5000, fail-closed `MALFORMED_INPUT`.
  Never-settling page -> `TIMEOUT`, never false-pass.
- Native engine + JS protocol/oracle/mock parity; REPL `wait settled`.

## Measured (live Chrome 159, VM, fixture: 10 mutations @100ms then FINAL, n=5)
- `load`: median 2.7ms, final content 0/5 (premature)
- `settled` quietMs=150: median 1142ms, final 5/5, mutations counted 10/10
- fixed 2000ms sleep: median 2002ms, final 5/5
- settled is 43% faster than the safe fixed sleep and never premature;
  `networkidle` (500ms quiet): 1496ms, FINAL. Raw:
  reports/baseline-logs/settled-01.json, script reports/settled-proof.py.

## Standalone lifecycle wait contract (WAIT-FOLLOW-STOP-01, 2026-12-19)
`wait load` / `wait domcontentloaded` complete only on the document
first observed. If the document is replaced mid-wait (JS redirect,
meta refresh, foreign-host swap), the wait stops with explicit
`DOCUMENT_REPLACED` (details are value-free: `documentReplaced` +
`origin_changed` only, never the replacement URL — Dot boundary
2026-12-19; a re-wait confirms readiness, not permission to read
the replacement, and an unidentified baseline is not
document-fenced), engine
state is reconciled (epoch bump, refs cleared, host updated), and the
caller re-waits on the new document. Decided on live evidence: follow
silently PASSed on a foreign-host replacement in 756ms and the next
extract returned the foreign document; stop costs one re-wait (~1ms
once loaded) and never false-fails an unreplaced slow document.
Report: reports/WAIT-FOLLOW-STOP-01.md, proof
reports/wait-follow-stop-proof.py (`WAIT_ASSERT=stop`).

JS oracle parity (JS-PARITY-WAIT-01, 2026-12-19): the same contract
now holds in the JS drivers. `src/document-identity.js` mirrors the
native decision/details semantics exactly (frame/loader change or
loader loss = replaced; unidentified baseline adopts the first
identified document; unparseable origin reports changed). The
Playwright driver reads identity via CDP `Page.getFrameTree` and
readyState as a sandwich (identity, readyState, identity; unstable
observations discarded), reconciles epoch/refs on replacement, and
throws value-free `DOCUMENT_REPLACED`; the mock driver models
frame/loader identity so the contract is unit-testable without a
browser. `waitForLoadState` follows replacements silently, which is
why the lifecycle path no longer uses it. Live composition with
bundle scope (BUNDLE-WAIT-EXTRACT-E2E-01): single-chunk bundles stop
foreign navigations at the Fetch layer pre-load; chunk-split
bundles that allow the landing still stop the wait, and extract's
own scope check refuses the replacement after a re-wait — readiness
never becomes read permission. JS `networkidle` still delegates to
Playwright's load-state wait and is not document-fenced; use
`settled` or lifecycle waits where replacement matters.

Settled fence (SETTLED-FENCE-01, 2026-12-19): `settled` is bound to
the observed document in both engines. The in-page quiet observer
dies with its document, so identity is read before and after the
quiet window (native: `Page.getFrameTree` around the settled call,
error path included; JS: CDP identity around the evaluate, mock
driver models mutation/identity events). A mid-window replacement
stops with value-free `DOCUMENT_REPLACED` and reconciles state;
the caller re-waits on the new document. Native `networkidle`
shares the settled implementation, so it is fenced with it; JS
`networkidle` keeps Playwright load-state semantics and stays
separate until its semantics are pinned (Dot 2026-12-19) — observed
quiet is not proof that all requests finished. Live proof:
reports/settled-fence-proof.py (native, 13/13) and
reports/settled-fence-js-proof.mjs (JS, 10/10), real Chrome 159.

## Honest limits
- In-flight requests that produce no mutation/resource entry during the
  quiet window are invisible in-page; CDP Network-domain tracking would
  close that (events are currently sanitized to Document responses only).
- Long-polling/websocket pages may never settle -> TIMEOUT by design;
  use selector/text waits there.
- Navigate `waitUntil:"networkidle"` still waits for load event only;
  follow with `wait settled` for hydration.
- Naming (Dot review 2026-12-18): until in-flight requests are tracked
  via the CDP Network domain, `settled`/`networkidle` here mean
  **observed quiet** (no mutations, no completed resources), not true
  network idle. The 43% figure is against a fixed 2s sleep on one
  fixture, not a general replay speedup; the next comparator is
  wait-for-expected-content/actionability, with delayed-update misses
  and unrelated-churn timeouts counted separately.
