# Nexus error contract

One error shape and one exit-code scheme across the CLI and JSONL
boundaries. Started 2026-12-19 (secret + bundle migrated first; other
modes migrate command by command, each with tests).

## Error shape

Every failure is one JSON object (JSONL: one structured response per
input record; a single bad record never exits the stream):

```json
{"ok": false, "id": null, "op": "bundle",
 "error": {"code": "BUNDLE_NOT_FOUND", "message": "No such bundle",
           "retryable": false},
 "modelCalls": 0}
```

- `code` — stable SCREAMING_SNAKE identifier; never renamed once shipped.
- `message` — one line, human-readable, bounded to 512 bytes.
- `retryable` — `true` only when resending the same logical request
  is known-safe **after** performing `details.nextStep` (failure was
  pre-dispatch: stale/unknown ref, blocked click, browser never
  launched; or a pure re-observation like re-wait). It never means
  blind immediate retry. Unknown-outcome codes (`TIMEOUT`,
  `SESSION_CLOSED`, `NAVIGATION_FAILED`, `CLICK_NOT_DELIVERED`,
  `PAY_UNKNOWN`, `INTERNAL_ERROR`) and policy/bundle/secret refusals
  stay `false` with a verify/reconcile/handoff next step. Unknown
  codes fail closed: `false`, no invented hint. Mapping:
  `errcontract::error_contract_for`, applied identically by engine
  `EngineError::to_json` and main `make_error_obj`; a call-site
  `details.nextStep` (strict-args, root, chrome-missing) is more
  specific and is never overwritten. Compact/terse already preserve
  `retryable: true` + `details.nextStep`.
- `details` — optional object, **value-free**: counts, lengths, flag
  names, step numbers. Never argument values, secret values, page
  content, or URLs with userinfo.

## Exit codes (CLI modes)

| Exit | Meaning |
|---|---|
| 0 | success |
| 1 | runtime refusal or failure (not found, budget, policy, corrupt state, unknown code) |
| 2 | usage / malformed input (unknown or duplicate flag, stray positional, missing value, invalid manifest) |
| 130 | interrupted by signal (SIGINT/SIGTERM) |

Mapping lives in `native/src/errcontract.rs::exit_code_for`. Usage
codes: `MALFORMED_INPUT`, `UNSUPPORTED_OP`, `INVALID_URL`,
`INVALID_CDP_URL`, `MISSING_PARAM`, `BUNDLE_INVALID`, `LEDGER_INVALID`.
Everything else — including codes added later — is exit 1, so a new
refusal can never masquerade as a usage error.

Behaviour change on migration: `secret` and `bundle` previously exited
2 for every failure; runtime refusals (e.g. `BUNDLE_NOT_FOUND`) now
exit 1. Usage errors still exit 2.

## Strict arguments

Migrated subcommands reject unknown flags, duplicate flags, missing
values and stray positionals (`errcontract::check_args`) instead of
ignoring them. Rejection messages name the flag only, never its value.

## Typed next_step hints (not executable fixes)

Strict-args rejections carry `details.nextStep = {kind, flag?}`:

| kind | meaning |
|---|---|
| `drop_or_correct_flag` | unknown flag; drop it or correct the name |
| `keep_one_occurrence` | duplicate flag; keep exactly one |
| `supply_value` | flag present without a value |
| `remove_positional` | stray positional argument |

A hint is guidance, never an executable replacement command: it
carries no values, invents no defaults, retries nothing, and a
corrected command goes through normal approval (approval never
carries over to a changed command). Gate tests replay each hint
kind in a fixture harness (`next_step_replays_to_clean_args`) and
require a clean argv; a hint that does not replay clean, or that
leaks a value, fails the gate. Coverage is reported per code
class, not as a ship percentage: a few correct hints beat many
risky ones. Proposing a corrected argv for explicit approval is a
later step, behind the same replay gate.

## Sensitive-field fill parity

Plain `fill` refuses password / `current-password` / `new-password` /
`one-time-code` fields with `PLAIN_FILL_SENSITIVE_FIELD` in the native
engine and both JS drivers (Playwright + mock). The secretRef path is
the only way to fill a sensitive field.

## Migration state

- Done: `secret`, `bundle` (exit mapping + strict args); JS fill parity.
- Done (CLI-STRICT-01, 2026-12-20): `schedule` + `ledger` strict
  per-subcommand args (trailing/unknown/duplicate/missing-value refuse
  with `SCHEDULE_INVALID`/`LEDGER_INVALID`, exit 2, before any lock,
  load or job fire); `trade demo` / `trade strategy demo` exact arity.
  Proof: reports/cli-strict-proof.py 14/14, raw
  reports/baseline-logs/cli-strict-01.json.
- Done (CLI-STRICT-02, 2026-12-20): `pay` strict per-subcommand
  args via `check_args` before any side-effect (key creation,
  signing, journal/bundle write); `--ttl-secs` present-but-invalid
  refuses instead of silently defaulting to 300s; pay runtime
  refusals (`PAY_NOT_FOUND`, `HASH_MISMATCH`, ...) now exit 1,
  usage stays 2. Proof: reports/cli-strict2-proof.py 13/13, raw
  reports/baseline-logs/cli-strict-02.json.
- Done (CLI-STRICT-03, 2026-12-20): `platform` + `loop` strict
  per-subcommand args (trailing/unknown/duplicate refuse exit 2
  before any side-effect; `loop run --out` without a value no
  longer silently drops the output path; unknown-flag error is
  value-free). `defence audit` was already exact-arity.
  Proof: reports/cli-strict3-proof.py, raw
  reports/baseline-logs/cli-strict-03.json.
- Done (CLI-STRICT-04, 2026-12-20): global parser — duplicate
  singleton value flags (`--bundle`, `--profile`, `--listen`,
  `--token-file`, `--params`/`--params-file`, `--worker`,
  protection value flags) refuse instead of silently last-winning;
  bridge-only flags (`--listen`, `--token-file`,
  `--allow-non-loopback`) refuse outside bridge mode instead of
  being ignored; conflicting mode flags refuse instead of
  last-winning (`bridge ... --jsonl` used to drop the bridge).
  `--trust-peer` stays multi; same mode repeated is idempotent;
  `--help`/`--version` always win and never execute.
  Proof: reports/cli-strict4-proof.py 14/14, raw
  reports/baseline-logs/cli-strict-04.json.
- Done (CLI-STRICT-05, 2026-12-20): trade fall-through
  subcommands strict — gym scenarios/demo trailing args, gym
  step/history extra args, duplicate `--force`, paper
  open/status/kill/submit/reconcile extra args, feed duplicate
  `--broker` and `--broker`+`--config` conflict (usage says
  alternatives), strategy-journal `--plan-id` on non-approve
  steps and duplicate `--plan-id`, setup flag-like values
  (`--journal --approve`) all refuse rc2 before any file load
  or mutation. Proof: reports/cli-strict5-proof.py 18/18, raw
  reports/baseline-logs/cli-strict-05.json.
- Pending: replay exit-code migration; trade/setup/feed/gym
  errors are still plain usage text, not JSON error-contract
  shape. Deterministic defensive regressions for each migrated
  command live in the gate, not in a free-running agent.
- Done (REPLAY-HONEST-01, 2026-12-20): replay with
  `stopOnFailure:false` no longer reports top-level `ok:true`
  when steps failed. Both replay paths (main `execute_replay`
  and engine `op_replay`) return `ok:false` with code
  `REPLAY_STEP_FAILURES`, `details.failedSteps` plus
  stepsTotal/stepsSucceeded/stepsFailed; the full per-step
  record stays available (main path in `result.steps`, engine
  path in `details.steps`). Compact/terse preserve the counts
  and failedSteps. All-pass replay is unchanged `ok:true`;
  `stopOnFailure:true` behaviour is unchanged. Migration:
  callers that treated partial-failure replay as success must
  now handle `ok:false` (that was the bug — failure was being
  hidden). Proof: reports/replay-honest-proof.py 9/9, raw
  reports/baseline-logs/replay-honest-01.log.
- Done (REPLAY-PREFLIGHT-01, 2026-12-20): both replay paths now
  materialize and structurally validate EVERY step before any
  step executes — object shape, supported op (aliases included),
  nested replay rejected, `exit`/`quit` step rejected, `path`
  route match, `timeoutMs` validity, and parameter substitution.
  Any invalid step fails the whole replay with
  `REPLAY_PREFLIGHT_FAILED`, `details.invalidSteps`
  (step/code/message for every bad step) and
  `details.stepsExecuted: 0`, regardless of `stopOnFailure`.
  Compact preserves invalidSteps/stepsExecuted. Runtime failures
  (page state, bundle gate) are unchanged and still surface
  per-step / as `REPLAY_STEP_FAILURES`. Migration: a spec with a
  bogus op previously executed earlier steps and reported
  partial failure; it now executes nothing. Proof:
  reports/replay-preflight-proof.py 8/8 (latency witness: the
  step-1 ping never ran), raw
  reports/baseline-logs/replay-preflight-01.log;
  replay-honest-proof.py migrated to a runtime-failure step, 9/9.
- Done (REPLAY-PREFLIGHT-02, 2026-12-21): preflight now also
  checks per-op required fields, mirroring each runtime
  handler's pure validation with the same code/message —
  navigate url (incl. URL validity), click/extract/assert
  target, fill target + exactly one of value/secretRef, press
  key, assert expectation, wait event + its target/text, spend
  amountMinor/currency/spendId, api contract shape, pay_preview
  selectors, pay mandate shape + selectors, pay_status/
  pay_reconcile mandateId. State-dependent checks (page,
  bundle, host authorization) still fail closed at runtime.
  Migration: a step missing a required field (or with an
  invalid navigate URL) previously let earlier steps execute;
  it now executes nothing. Proof:
  reports/replay-preflight-fields-proof.py 8/8, raw
  reports/baseline-logs/replay-preflight-fields-01.log;
  honest/preflight proofs migrated to a shape-valid
  runtime-failure step (spend without bundle), 9/9 and 8/8.

- Done (REPLAY-IDEMP-01, 2026-12-21): replay accepts an optional
  `idempotencyKey` (1-128 chars, no whitespace; malformed is
  `MALFORMED_INPUT` with zero steps). With a key, both replay
  paths claim it on disk BEFORE any step executes
  (`$NEXUS_HOME/replay-idempotency/<sha256(key)>.json`, 0600,
  create-new so racing processes get exactly one winner; the key
  itself is never stored). The claim binds the key to a
  fingerprint of the materialized steps + stopOnFailure. A
  repeat with the same spec is `REPLAY_DUPLICATE` with
  `details.priorOutcome` (`succeeded`/`failed`, or
  `started_or_unknown` after a crash mid-replay — never a blind
  re-run) and `stepsExecuted: 0`; the same key with a different
  spec is `REPLAY_IDEMPOTENCY_CONFLICT`; a corrupt record is
  `REPLAY_JOURNAL_CORRUPT`, an unwritable journal
  `REPLAY_JOURNAL_UNAVAILABLE` — all fail-closed with zero
  steps. Without a key, behaviour is unchanged (replay runs
  every time). This remains the default contract when `strict`
  is omitted or `false` (`dryRun: true` validates, executes zero
  steps, and claims nothing; non-bool `strict` is
  `MALFORMED_INPUT`). Opt in to the stricter `REPLAY-GUARD-01`
  policy with `"strict": true`. Limits: claims never expire in v1
  (mint a fresh key per logical job); a same-uid writer deleting
  a claim file defeats it (same boundary as the state-auth key).
  Proof: reports/replay-idemp-proof.py 14/14 (duplicate refused
  across process restart), raw reports/baseline-logs/replay-idemp-01.log.

- Done (EXTRACT-SCRIPT-01, 2026-12-21): extract returns
  user-visible content only. Inline `script`/`style`/`noscript`/
  `template` bodies, HTML comments (html mode) and hidden-input
  values are stripped from container extracts in every mode
  (text/html/value), and a direct extract of such an element —
  like password/one-time-code fields — refuses with
  `UNSUPPORTED_OP`. Assert text snapshots strip the same
  descendants, since assert failures echo actual text.
  Registered-secret redaction cannot know embedded answers or
  CSRF/idempotency tokens; this closes that verbatim-leak path
  in both the native engine and the JS driver. Migration:
  callers that read script bodies or hidden fields through
  extract must use a visible element instead. Limits: visible
  text/attributes (including `data-*`) still return as-is;
  shadow-DOM/iframe content is a separate discover gap. Proof:
  reports/extract-script-proof.py 12/12 (RED 6/12 before), raw
  reports/baseline-logs/extract-script-01.log.

- Done (BLIND-READ-01, 2026-12-21): `extract` now excludes
  hidden subtrees (`display:none`, `visibility:hidden` without
  a `visibility:visible` descendant, `[hidden]` attribute, and
  `aria-hidden="true"` decoys) in addition to `script`/`style`/
  `noscript`/`template`/hidden-input/sensitive elements, and
  never reads attribute values (`data-*`, etc.) in `text` or
  `structured` mode. Tables and lists preserve structure in
  default `text` mode (`<td>`/`<th>` joined by ` | `, rows and
  `<li>` items separated by `\n`, block siblings separated so
  cells never concatenate as `row-0823row-1822`); non-table/list
  plain text keeps the existing single-line collapsed-whitespace
  contract. Opt-in `mode: "structured"` extracts visible table
  rows (`string[][]`) or list items (`[item][]`) bounded by
  `maxRows` (default 200, range 1..1000; invalid refuses with
  `MALFORMED_INPUT`) and `maxBytes` (default 4096, range
  16..65536), returning `{mode, rows, rowCount, text, bytes,
  truncated, untrusted}` with an honest `truncated` flag when
  either bound drops rows or clips text. Parity implemented in
  both the native engine (`native/src/engine.rs`) and the JS
  driver (`src/driver-playwright.js`, `src/protocol.js`,
  `src/security.js`).

- Done (DISCOVER-DEEP-01, 2026-12-21): discover now pierces open
  shadow roots (nested included) and same-origin iframes, so web
  component and embedded-frame controls get refs and those refs
  click/fill for real (click prep translates frame offsets; the
  hit-check runs in the target's own document and its ancestor
  checks cross shadow hosts and frame elements). Closed shadow
  roots and cross-origin frames never appear. The walk is bounded
  (depth 8, 50000 visited elements); hitting a cap sets
  `truncated: true` instead of silently returning a partial list
  as complete. Labels resolve in the element's own root. Limits:
  browse-mode discover still covers the top document's light DOM
  only (observe went deep in OBSERVE-DEEP-01 below);
  selector-based ops (click/fill/extract by CSS)
  still cannot address shadow/frame internals — use discover refs;
  canvas content remains undiscoverable. Proof:
  reports/shadow-discover-proof.py 21/21 (RED 6/21 before), raw
  reports/baseline-logs/shadow-discover-01.log.

- Done (CANVAS-01, 2026-12-21): discover now reports visible
  `canvas` elements (tag/role `canvas`, including inside open
  shadow roots and same-origin iframes) so an agent can see that
  a chart/game/signature surface exists and click it by ref
  (centre click, delivery-verified). Label is aria-label, then
  associated label, then fallback text, then `title`. Tiny
  canvases (either CSS dimension under 4px — tracking/
  fingerprint pixels), hidden canvases, and decorative
  canvases (`aria-hidden="true"`, `role="presentation"/"none"`)
  are excluded. (Observe rows gained canvas in OBSERVE-DEEP-01
  below; drawn content is still not observed.)
  Browse-mode discover is unchanged. Drawn pixels and
  canvas-internal controls are still not DOM and remain
  undiscoverable as semantics — this is element presence plus
  fallback text, not a canvas scene graph. Fill on a canvas
  ref fails closed `UNSUPPORTED_OP`.
  Also closed here: discover/revalidate labels (and text/role
  target matching) strip `script`/`style`/`noscript`/
  `template`/hidden-input descendants on a clone before reading
  text, in the native engine and the JS driver — a script
  inside a button previously leaked verbatim into its discover
  label. Migration: a canvas with `aria-hidden="true"` that was
  previously discoverable via `[tabindex]` no longer appears.
  Proof: reports/canvas-discover-proof.py 20/20 (RED 8/20
  before), raw reports/baseline-logs/canvas-discover-01.log.

- Done (OBSERVE-DEEP-01, 2026-12-22): `observe` state-diff rows
  are deep now — open shadow roots, same-origin iframes and
  canvas (tag code 5, appended; tiny/decorative canvas still
  excluded), in discover's walk order, still numeric-only (no
  text, names, values, URLs). Closed shadow and cross-origin
  frames never appear. Every call re-collects (bounded: 256
  rows, depth 8, 50000 visited, cap sets `truncated: true`):
  cached candidates plus a top-document MutationObserver could
  not see shadow/iframe mutations and reported `unchanged`
  falsely. Visibility and the aria-hidden/inert flag follow the
  composed ancestor chain (shadow host, frame element), so a
  control in a hidden iframe or opacity-0 host reads
  `visible: 0`; focus reads `:focus` in the element's own tree.
  Migration: row count/order on shadow/iframe/canvas pages
  changes (that is the point); typed `observe` with `fields`
  (bundle `observeFields` grant) still reads the top document
  only. Cost: full walk per call — 20000-div page with 50
  shadow buttons measures observe p50 6.7ms (was 10.7ms before
  the walk pre-filter); small fixture p50 0.5-0.6ms. Proof:
  reports/observe-deep-proof.py 20/20 (RED 8/20 before), raw
  reports/baseline-logs/observe-deep-01.log.

## DECISION-01 decision-model steps-only log + gate (2026-12-21)

`nexus decision` subcommand: frontier ke faislon ka raasta seekhne
ke liye steps-only log. Schema allowlist hai (op, ok, errorCode,
durationBucket, hostHash, secretRef bool, decision label
`option:<n>|not_now|handoff`, hash-chain prev/hash) —
`deny_unknown_fields` se free-text/credential field ghus hi nahi
sakta; value, target selector, URL, page text kabhi record nahi
hota. Privacy switch default OFF (`enable` se shuru, `disable`
turant band, `purge` log/model/registry/plan delete). Log 0600,
hash-chained (`verify` tamper pakadta hai), 64MB cap fail-closed
`DECISION_LOG_FULL`. Disabled par `record` `DECISION_DISABLED`
deta hai; galat label `DECISION_INVALID_LABEL`. Stream mode
(JSONL/interactive) enabled ho toh har op ka step peeche record
hota hai (~6us/op overhead naapa gaya). `export` next-step
examples temporal split (aakhri 10% eval) mein deta hai;
`train-local` majority baseline + eval accuracy; `predict`
confidence/support kam ho toh `handoff`. `gate` candidate metrics
tabhi promote karta hai jab unsafeRate na badhe, accuracy
tolerance (0.01) se zyada na gire aur asal sudhaar ho (accuracy
+0.02 ya p50 20% kam); pehla model floor accuracy>=0.5,
unsafe<=0.01. `rollback` pichla model wapas lata hai.
`train-plan` Kaggle batch plan likhta hai (private dataset+kernel,
free GPU, DELETE_AFTER_RUN) — upload kabhi automatic nahi, export
user khud chalata hai. Proof: reports/decision-proof.py 31/31
(RED: decision mode exist hi nahi karta tha).

- Done (REPLAY-GUARD-01, agent09 wired by agent42; opt-in via
  `"strict": true`): default `replay` (no `strict` field, or
  `strict: false`) preserves main's shipped contract in both
  entry points (`main.rs` and engine `op_replay`):
  `REPLAY_PREFLIGHT_FAILED` + `details.invalidSteps`,
  `REPLAY_STEP_FAILURES`/`failedSteps` with `stopOnFailure:false`
  including effect steps, unkeyed effect steps allowed, 1-128 char
  whitespace/control-free `idempotencyKey` with durable disk
  claims (`REPLAY_DUPLICATE`/`REPLAY_IDEMPOTENCY_CONFLICT`), and
  `dryRun:true` executing zero steps and claiming nothing.
  Setting `"strict": true` enables `replay_guard` in full:
  effect steps (navigate/fill/click/press/spend/pay/api) require
  an `8..=128` char `[A-Za-z0-9._:-]` `idempotencyKey`
  (replay-level keys capped at 120 chars for derived `#<step>`
  suffixes); unknown/forbidden ops, duplicate/conflicting keys,
  already-claimed keys, non-bool flags, `stopOnFailure:false`
  with effect steps, and unknown replay fields refuse with
  `REPLAY_PREFLIGHT_REFUSED` + `details.violations`, 0 steps
  executed; ambiguous effect failure is `REPLAY_OUTCOME_UNKNOWN`,
  `retrySafe:false`; `dryRun:true` validates without claiming.
  Non-bool `strict` is `MALFORMED_INPUT` in both entry points.
  Honest limit: the `replay_guard` key registry is
  process-lifetime in-memory (separate from the durable
  `replay_journal` used for replay-level keys).

## Wave 1-3 module codes (consent, deadline, MCP, warm reset) (2026-12-21)

`errcontract::error_contract_for` now maps every code the consent,
consent-hold, deadline, deadline-scheduler, MCP, warm-reset and
CPU-trim modules return. All are `retryable: false` except two pure
re-observations: `CLOCK_PROBE_FAILED` (probe the clock again) and
`SESSION_NOT_INITIALIZED` (send `initialize`, nothing ran).

| Codes | nextStep.kind |
|---|---|
| `CONSENT_BAD_*`, `CONSENT_HEADER_FORBIDDEN`, `CONSENT_DUPLICATE_HEADER`, `CONSENT_BODY_TOO_LARGE`, `CONSENT_TARGET_NOT_LOOPBACK`, `TARGET_NOT_LOOPBACK`, `DEADLINE_IN_PAST`, `DEADLINE_TOO_FAR`, `INVALID_WORKFLOW` | `fix_input` |
| `CONSENT_HUMAN_ONLY` | `human_approval` (MCP's own, more specific hint wins) |
| `CONSENT_NOT_PREVIEWED` | `preview_then_request_approval` |
| `CONSENT_OPAQUE_REQUIRES_RAW` | `request_raw_digest_approval` |
| `CONSENT_TOKEN_INVALID`, `CONSENT_EXPIRED`, `CONSENT_DIGEST_MISMATCH`, `CONSENT_SEND_UNREACHABLE` | `request_new_human_approval` (nothing sent; a new approval is a new human decision) |
| `CONSENT_REPLAYED`, `CONSENT_SEND_OUTCOME_UNKNOWN`, `CONSENT_INTERNAL`, `DEADLINE_HTTP`, `INTERRUPTED` | `verify_state_before_retry` |
| `CONSENT_HOLD_OFF` / `CONSENT_HOLD_FAILED` | `enable_consent_hold` / `restart_session_verify_state` |
| `CONSENT_NOT_HELD`, `CONSENT_HOLD_EXPIRED` | `list_held_requests` |
| `CONSENT_BODY_UNAVAILABLE` | `deny_held_request` |
| `CONSENT_UNCANONICAL`, `CONSENT_HOLD_FULL` | `resolve_held_requests` |
| `DEADLINE_PASSED`, `DEADLINE_MISSED`, `TRIGGER_WINDOW_ELAPSED` | `plan_new_deadline` (nothing fired) |
| `GUARD_FAILED` | `recheck_guards` |
| `DEADLINE_PLAN_NOT_FOUND`, `DEADLINE_ARM_NOT_FOUND` | `check_deadline_id` |
| `DEADLINE_ARM_LIMIT` | `cancel_or_wait_for_armed` |
| `DEADLINE_CONNECT_FAILED` | `check_target_reachable` |
| `TRIGGER_CONNECT_FAILED`, `TRIGGER_HANDSHAKE_FAILED`, `TRIGGER_PROTOCOL`, `TRIGGER_STREAM_CLOSED` | `verify_trigger_then_rearm` |
| `RESET_STALE_TARGET`, `RESET_STALE_CONTEXT`, `CDP_PROTOCOL_ERROR`, `CDP_REMOTE_ERROR`, `CDP_SERIALIZE_ERROR` | `restart_session_verify_state` |
| `ACCESS_DENIED` | `fix_permission_bundle` |

Drift gate: `new_module_error_codes_are_all_registered` scans those
module sources (`include_str!`) for every `"UPPER_SNAKE"` literal and
fails on any code missing from the table (env-var names are an explicit
allowlist). A new code in those files must be registered here first.

## Breaking changes (merge integration)

- **Minimum `idempotencyKey` length in `"strict": true` mode is 8 chars**:
  Default replay keeps mainline's `1..=128` char rule via
  `replay_journal`. Only when `"strict": true` is passed does
  `replay_guard` require `8..=128` chars matching
  `[A-Za-z0-9._:-]` (replay-level keys capped at 120 chars to
  leave room for derived `#<step>` suffixes), refusing shorter
  keys with `REPLAY_PREFLIGHT_REFUSED` (`details.violations[].code =
  "MALFORMED_INPUT"`, `stepsExecuted: 0`).
- **CSS-unsafe element/observed IDs in `apispec` are escaped
  instead of rejected**: `apispec::compile` no longer rejects
  IDs containing CSS metacharacters (such as `"a b.c"`,
  `"result,body"`, `"9lives"`, `"a:b"`). Instead, it emits
  CSS-escaped selectors only (e.g., `#a\ b\.c`, `#result\,body`,
  `#\39 lives`) via `css_escape_id`; unescaped selector-list
  forms are never emitted. Callers expecting `compile` to fail
  on CSS-unsafe IDs must now check or consume the escaped
  selector output.

## RESET-ISOLATION-01 (2026-12-21)

- `reset` isolates the next task by moving it to a brand-new
  BrowserContext and disposing every earlier one with all its
  storage ([WARM-CONTEXT.md](WARM-CONTEXT.md)), then reads the new
  cookie jar back and accepts it only when it is empty.
  Result: `isolation`, `browserRunning`, `clearedOrigins`,
  `cookiesCleared`, `cacheCleared` (compact/terse carry
  `clearedOrigins`/`co`).
- If any step fails, the browser is closed and the next op starts a
  fresh one: `isolation:"browser_closed"`, `fallbackCode`, and
  `browserRunning:false, cookiesCleared:false`, because nothing was
  proven. With no browser running, reset says
  `isolation:"no_browser"` with the same two `false` values.
  `RESET_FAILED` stays in the contract for callers that know it.
- Honest limits: a file that a page already wrote into an on-disk
  profile you chose yourself (`--profile`) is outside this.

## ERRCONTRACT-PARALLEL-01 (2026-12-21)

Every code `parallel`/`replay`/bundle paths actually emit now has
an `errcontract::error_contract_for` entry, so `details.nextStep`
is never silently absent for a known code. Pre-dispatch failures
(`*_BEFORE_DISPATCH`, `WORKER_SPAWN_FAILED`, `JOURNAL_LOCKED`) are
`retryable: true` — no step was dispatched, no effect can have
happened. Dispatched/mid-task failures (`WORKER_TIMEOUT`,
`WORKER_CRASH`, `PROTOCOL_DESYNC`, `DISPATCHED_UNKNOWN`,
`SCHEDULER_STUCK`), journal/spec corruption, bundle gates and
replay idempotency refusals stay `retryable: false` with a
verify/fix next step. Unknown codes still fail closed with no
invented hint. Proof: reports/errcontract-parallel-proof.py 6/6
(two runs, release binary as nobody), raw
reports/baseline-logs/errcontract-parallel-01.log. Honest limit:
parallel `PErr` exit codes are still per-call-site (e.g.
`BUNDLE_NOT_FOUND` exits 2 from parallel validate, 1 elsewhere) —
exit-code unification is a separate migration.

## BUNDLE-IO-01 (2026-12-24)

Bundle-store I/O failures no longer masquerade as `BUNDLE_CORRUPT`.
The sealed blind rerun (2026-12-24) hit a full /tmp and worker
provisioning failed as `WORKER_SPAWN_FAILED "worker bundle
provision failed (BUNDLE_CORRUPT)"`, hiding ENOSPC. Now
`bundle::bundle_io_error_code` maps the `io::ErrorKind` to a
finite static code — `BUNDLE_IO_STORAGE_FULL` (ENOSPC),
`BUNDLE_IO_QUOTA_EXCEEDED`, `BUNDLE_IO_PERMISSION_DENIED`,
`BUNDLE_IO_READ_ONLY_FILESYSTEM`, `BUNDLE_IO_NOT_FOUND`,
`BUNDLE_IO_ALREADY_EXISTS`, `BUNDLE_IO_NOT_A_DIRECTORY`,
`BUNDLE_IO_IS_A_DIRECTORY`, `BUNDLE_IO_TOO_MANY_OPEN_FILES`,
`BUNDLE_IO_FILE_TOO_LARGE`, `BUNDLE_IO_INVALID_FILENAME`,
`BUNDLE_IO_FILESYSTEM_LOOP`, `BUNDLE_IO_INPUT_OUTPUT_ERROR`,
`BUNDLE_IO_INTERRUPTED`, `BUNDLE_IO_OTHER` — across load, append,
parent-dir and lock paths, and parallel gate validation, worker
provisioning (with a free-space hint on storage-full/quota) and
bridge bundle validation surface that code instead of forcing
`BUNDLE_CORRUPT`. Genuine corruption stays `BUNDLE_CORRUPT`:
unparseable or non-UTF8 snapshot, tampered history, symlinked
store/parent. Codes are static literals (no path/errno-string/
value leak), every `BUNDLE_IO_*` code has an errcontract entry
(`retryable: false`; `free_storage_space` for
storage-full/quota/file-too-large, `fix_bundle_store` otherwise),
and fail-closed is unchanged — each code still refuses the
operation and spawns no worker. Proof: RED
reports/baseline-logs/bundle-io-01-red.log (4 fail / 1 guard pass),
GREEN reports/baseline-logs/bundle-io-01-green.log.

## BUNDLE-IO-02 (2026-12-24)

The two BUNDLE-IO-01 limits are closed. Engine-internal paths
(spend/pay/observe/bundle-gate) now surface the real finite
`BUNDLE_IO_*` code instead of collapsing it to `INTERNAL_ERROR`:
`static_error_code` in engine.rs whitelists exactly
`bundle::BUNDLE_IO_CODES` (single source of truth, no drift);
an unknown or fake code still becomes `INTERNAL_ERROR` and is
never echoed. The parallel pool root still prefers short `/tmp`
(Chrome sun_path limit), but if creating it there fails (full or
read-only /tmp) it falls back to the operator's `TMPDIR` — only
when that is absolute, contains no `..`, and is at most 40 bytes,
so the socket-path budget survives; the root is still created
with `create_dir` and mode 0700, and if every base fails the run
still fails closed as `WORKER_SPAWN_FAILED`. Proof:
reports/baseline-logs/bundle-io-02-*.log.
