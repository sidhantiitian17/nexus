# Project-Scoped Memory (`nexus memory`)

Experimental isolated slice for Section 12 (Stateful Codex Memory). No code
was copied or imported from `stateful-codex`.

## Upstream Audit (commit `4622dd39fa450914b14e3c16ee7638858d33e95b`, Apache-2.0)

Upstream repository: [dl1683/stateful-codex](https://github.com/dl1683/stateful-codex)
at commit [`4622dd39fa450914b14e3c16ee7638858d33e95b`](https://github.com/dl1683/stateful-codex/tree/4622dd39fa450914b14e3c16ee7638858d33e95b)
(`Apache-2.0`, Apache License Version 2.0, January 2004). Local clone remote
and commit SHA were checked read-only; no upstream code was copied or imported.

- `scripts/scodex.py`: routes `CODEX_HOME`/`CODEX_SQLITE_HOME`/`sqlite_home`
  into `<project>/.stateful` (or `STATEFUL_STORE_ROOT`) with `*\n` ignore
  markers and a `memory` passthrough.
- `codex-rs/project-store/src/location.rs`: canonicalized project root with
  symlink checks; canonical single-DB kernel is inactive for native conversion.
- `codex-rs/stateful-memory/src/main.rs` and
  `codex-rs/project-intelligence/src/blackboard_storage/native_read.rs`:
  read-only bounded projection; heavily coupled to `sqlx`/`tokio`/`clap`.
- `codex-rs/project-intelligence/src/blackboard.rs`, `knowledge.rs`,
  `migrations/0004_blackboard.sql`, `migrations/0017_knowledge_context.sql`:
  revisioned entries, knowledge context, change journal.
- `codex-rs/ext/stateful/src/memory_add.rs` and `memory_controls.rs`:
  explicit add/correct/forget controls with optimistic revision checks and
  action-id idempotency. Upstream `forget_entry` only tombstones active
  eligibility, leaving historical text in SQLite, and does not redact secret
  patterns on write.

## Nexus Overlap Audit

Inspected in `native/src/`:

- `ledger.rs` + `stateauth.rs`: global `<NEXUS_HOME>/ledger.jsonl` HMAC-chained
  board for swarm claim dedup and evidence-bound `FACT`s. Not project-scoped
  and deliberately kept separate from project memory.
- `research.rs`: frontier digest/readiness gate over `ledger.rs`. Untouched.
- `decision.rs` / `decision_sync.rs`: allowlisted op-sequence log (default off,
  no free text) for decision-model training. Different purpose; untouched.
- `secret.rs`: host-bound 0600 credential vault. Reused read-only via
  `secret::values_for_redaction()` so provisioned secrets are redacted before
  storage.

Verified gaps implemented in `native/src/memory.rs`:

1. Operator-root project isolation (`--root <dir> --project <id>`, no ambient
   CWD/HOME or `.git` discovery, symlink refusal, `0700` dir / `0600` DB,
   `*\n` `.gitignore`/`.ignore` markers if missing).
2. Explicit opt-in (`init`) and zero auto-capture.
3. Cross-session persistence & bounded retrieval (`get`, `list`, `search`,
   `history`, `status`) with explicit `omitted`/`truncated` disclosure.
4. Typed kinds (`decision`, `failure`, `note`, `rule`) with provenance
   (`sourceKind`, `sourceRef`, `sessionId`); always stamped
   `"verification": "unverified_memory"`.
5. Revisioned `correct` with optimistic `--expected-revision` locking and
   `--action-id` idempotency.
6. Explicit `invalidate` marking entries `state="stale"` / `validity="stale"`,
   excluded from default `get`/`list`/`search` unless `--include-stale`.
7. Hard `forget`: scrubs content, reason, provenance ref, stale metadata,
   revision history, and change previews to `[FORGOTTEN]` with
   `PRAGMA secure_delete = ON` + `PRAGMA wal_checkpoint(TRUNCATE)`, and keeps
   an action tombstone so retried adds cannot resurrect forgotten entries.
8. Explicit atomic v1 -> v2 schema migration (`migrate`); reads open
   `SQLITE_OPEN_READ_ONLY` and never migrate.
9. Secret redaction (vault values + PEM keys, URL userinfo, Bearer/Basic auth,
   common API key prefixes, JWTs, credential key-value assignments).
10. Strict project/scope/kind/input validation and parameterized SQLite queries.

## CLI Surface

All subcommands emit one JSON line and require `--root <dir> --project <id>`.
`init` accepts only a new or empty directory (`MEMORY_ROOT_NOT_EMPTY`), because
the store hides its folder from git and closes it to other users:

`init | status | migrate | add | correct | invalidate | forget | get | list | search | history`

## Verification Results (`reports/baseline-logs/memory*`)

All counts below are taken directly from `reports/baseline-logs/memory-*.log`.
Commands recorded verbatim in logs are shown as-is; Cargo-only logs do not echo
their exact invoking command lines or environment variables, so those are noted
from the test targets and `scripts/gate.sh`.

### Verified Passing Runs

- **Final full gate** (`reports/baseline-logs/memory-full-gate.log`,
  `scripts/gate.sh` in non-root mode, Chrome found at
  `/opt/.devin/chrome/chrome/linux-156.0.8078.47/chrome-linux64/chrome`,
  `Google Chrome for Testing 156.0.8078.47`):
  - `chrome check`: pass
  - `rust fmt` (`cd native && cargo fmt --check`): pass
  - `rust clippy` (`cd native && cargo clippy --all-targets --locked -- -D warnings`): pass (`0.19s`)
  - `rust tests` (`cd native && cargo test --locked`): **1556 passed, 0 failed, 8 ignored**
    - `src/lib.rs`: `128 passed; 0 failed; 0 ignored` (`3.77s`)
    - `src/main.rs`: `1358 passed; 0 failed; 8 ignored` (`139.61s`; includes both `memory::tests`)
    - `src/bin/nexus-supervisor.rs`: `40 passed; 0 failed; 0 ignored` (`3.00s`)
    - `tests/bridge_adversarial.rs`: `14 passed; 0 failed; 0 ignored` (`45.87s`)
    - `tests/human_approval_pty.rs`: `4 passed; 0 failed; 0 ignored` (`0.02s`)
    - `tests/memory_cli.rs`: `9 passed; 0 failed; 0 ignored` (`1.14s`)
    - `tests/schedule_replay.rs`: `1 passed; 0 failed; 0 ignored` (`0.06s`)
    - `tests/trade_run_mcp.rs`: `1 passed; 0 failed; 0 ignored` (`0.53s`)
    - `tests/warm_parallel_e2e.rs`: `1 passed; 0 failed; 0 ignored` (`0.00s`)
    - `Doc-tests nexus`: `0 passed; 0 failed; 0 ignored` (`0.00s`)
  - `rust release build` (`cd native && cargo build --release --locked`): pass (`0.14s`)
  - `node unit` (`npm run test:unit`): `57` tests, `57` pass, `0` fail (`8181.535367ms`)
  - `node e2e` (`npm run test:e2e`): `2` tests, `2` pass, `0` fail (`4340.205309ms`)
  - `node worker` (`env -u NEXUS_CHROME_PATH npm run test:worker`): `30` tests, `30` pass, `0` fail (`8594.979029ms`)
  - `replay negative controls` (`node scripts/gate-replay-verify.mjs`): `RESULT: ALL CONTROLS PASS`
    - Positive control: `exit=0 ms=1468 steps=11/11 ledger 0->1`
    - Negative A (pre-filled, submit no-op): `exit=1 ms=1064 code=ASSERTION_FAILED failedStep=3`
    - Negative B (idle/empty, submit no-op): `exit=1 ms=4317 code=TIMEOUT failedStep=8 completed=7`
    - Negative C (auto-fill cheat, submit no-op): `exit=1 ms=602 code=ASSERTION_FAILED failedStep=11`
    - Negative D (wrong-query cheat): `exit=0 ms=1215 steps=11/11 ledger=1 queries=["beta-wrong"]` (rejected by ledger exact query)
    - Negative E (unsigned replay, no local exception): `exit=1 ms=4 code=APISPEC_INVALID`
  - Overall: `=== GATE: ALL STAGES PASSED ===`
- **Focused memory runs**:
  - `memory-green.log` (target `src/main.rs` `memory::tests` + `tests/memory_cli.rs`):
    `2 passed; 0 failed; 1364 filtered out` (`0.00s`) and `9 passed; 0 failed` (`2.15s`).
  - `memory-unit.log` (target `src/main.rs` `memory::tests`):
    `2 passed; 0 failed; 1364 filtered out` (`0.00s`).
  - `memory-clippy.log` (clippy dev check): `Finished dev profile [unoptimized + debuginfo] target(s) in 2m 13s` (no warnings/errors).
  - `memory-repeats.log` (3 consecutive runs of `tests/memory_cli.rs`):
    - Repeat 1: `9 passed; 0 failed` (`1.78s`)
    - Repeat 2: `9 passed; 0 failed` (`2.29s`)
    - Repeat 3: `9 passed; 0 failed` (`2.29s`)
  - `memory-release.log` (release build): `Finished release profile [optimized] target(s) in 9m 12s`.

### Prior Failures

- `memory-red.log` (TDD red run of `tests/memory_cli.rs`, before wiring `memory` CLI):
  `FAILED. 0 passed; 9 failed; 0 ignored; 0 measured; 0 filtered out` (`0.12s`).
  All 9 tests failed with `MALFORMED_INPUT` / `"Unknown CLI argument: memory"` on stderr
  and empty stdout (`error: test failed, to rerun pass '--test memory_cli'`).
- `memory-node-unit.log` (`npm run test:unit` ->
  `node --test test/unit.test.js test/isolation.test.js test/input.test.js test/gate-scripts.test.js test/wait-replacement.test.js test/error-contract.test.js test/capture-capname.test.js`):
  `57` tests, `55` pass, `2` fail (`20960.40339ms`). Both failures were due to no Chrome
  binary in approved paths in that environment:
  - `test/isolation.test.js:720:1`: expected `'BROWSER_LAUNCH_FAILED'`, got `'BROWSER_UNAVAILABLE'`.
  - `test/unit.test.js:176:1`: `BROWSER_UNAVAILABLE: No executable Chrome/Chromium binary found in approved system paths`.
- `memory-cargo-test-all.log` (earlier non-gate `cargo test` run):
  - `src/lib.rs`: `128 passed; 0 failed; 0 ignored` (`5.39s`).
  - `src/main.rs`: `FAILED. 1275 passed; 83 failed; 8 ignored` (`109.71s`; both `memory::tests` passed).
    - **44 failures** from `CHROME_NOT_FOUND` (`fixture Chrome launch failed (sandboxed launch is mandatory): "CHROME_NOT_FOUND"`):
      `src/engine.rs` (25), `src/engine/page_action_tests.rs` (10),
      `src/consent_hold_engine_tests.rs` (5), `src/engine/sends_tests.rs` (2),
      `src/engine/warm_reset.rs` (2).
    - **39 failures** from `HUMAN_KEY_NOT_TRUSTED` (`src/human_approval/tests.rs:63:22`,
      `/tmp/.tmp* can be changed by other users`).
  - Stopped after `--bin nexus` failed (`error: test failed, to rerun pass '--bin nexus'`),
    so subsequent integration test binaries did not run in that invocation.

## Honest Limits

- Hard forgetting scrubs this SQLite database and truncates its WAL, not
  external transcripts, OS swap, backups, or previously emitted stdout.
- Secret redaction is best-effort for free text plus exact matches from the
  local Nexus vault; it cannot recognize arbitrary unlabeled secrets.
- No compaction pipeline, MCP exposure, or semantic/embedding retrieval is
  included; keyword search uses escaped case-insensitive `LIKE`.
- No live model/agent integration or cross-session benchmark exists yet.
- The 8 ignored tests in `src/main.rs` are benchmarks/measurements or a child
  helper (`bench_matcher`, `trigger_latency_bench_ws_sse_ndjson`,
  `engine::timeline::profile`, `engine::timeline::scheduler`,
  `warm_reset_bench_in_chrome`, `trade_run::tests::child_engine`,
  `trade_run::tests::latency_from_tick_to_paper_order`,
  `tradecore::exec::tests::bench_tick_to_bytes`) and were not run in the gate.
- Most Cargo-only baseline logs do not echo exact CLI flags or env vars, and
  `memory-full-gate.log` passed using the specific Chrome for Testing binary
  above (prior non-gate runs lacked Chrome and hit writable `/tmp` permissions).
- Upstream `dl1683/stateful-codex` metadata (URL, commit SHA, Apache-2.0) was
  verified read-only against the local clone rather than fetched over the network;
  no upstream code was imported.

## Recommendation

Keep as an isolated experimental CLI slice only if downstream workflows
actually adopt operator-root project memory; otherwise **drop** rather than
expanding maintenance surface without measurable cross-session task gains.
