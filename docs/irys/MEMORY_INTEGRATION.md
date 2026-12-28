# Memory Integration Proof (`integration/irys-memory`)

Records two distinct integration states without modifying `README.md`:

- **Prior baseline (`37ebe32`):** Integration of the reviewed `96246af`
  project-scoped memory slice (`nexus memory`, Section 12) compared against
  baseline commit `b7f1b6b` into `integration/irys-memory` (HEAD `37ebe32`).
- **Fresh integration base retest (`a5f3669`):** Targeted retest results
  recorded below on base `a5f3669` (`fmt`, `clippy`, and 7 suites ×3,
  `123/123` passed). No broader verification claims are made for `a5f3669`.

## Fresh Integration Base Retest (`a5f3669`)

Distinct from the prior `37ebe32` baseline below, the fresh integration base
`a5f3669` retest reported:

- **Format (`fmt`):** passed
- **Clippy (`clippy`):** passed
- **Targeted test suites (each run 3× — `41` tests per run, `123/123` passed):**
  - `memory` unit tests: `2` passed (3×: `6/6`)
  - `memory_cli`: `9` passed (3×: `27/27`)
  - `memory_research_integration`: `2` passed (3×: `6/6`)
  - `signals_mcp`: `9` passed (3×: `27/27`)
  - `convergence_mcp`: `6` passed (3×: `18/18`)
  - `research_mcp`: `8` passed (3×: `24/24`)
  - `coverage_mcp`: `5` passed (3×: `15/15`)

Total: `(2 + 9 + 2 + 9 + 6 + 8 + 5) × 3 = 123/123` passed. No other suites,
builds, or checks are claimed for `a5f3669` beyond those listed above.

## Scope Integrated (Prior Baseline `37ebe32`)

Compared against `b7f1b6b`, only these reviewed files from `96246af` were
integrated:

- `native/src/memory.rs` (added, byte-identical to `96246af`)
- `native/tests/memory_cli.rs` (added, byte-identical to `96246af`)
- `docs/irys/memory.md` (added, byte-identical to `96246af`)
- `native/src/main.rs` (`+12/-0` lines: `mod memory;`, `Mode::Memory`,
  `memory_args`, `"memory"` arg dispatch, `subcommand_args`, and
  `memory::run_memory_mode`)

Additional integration test added (test-first):

- `native/tests/memory_research_integration.rs`

All existing research integration files (`research.rs`, `research_mcp.rs`,
`ledger.rs`, `coverage.rs`, `signals.rs`, `convergence.rs`, `mcp.rs`,
`errcontract.rs`, and existing `docs/irys/DOCUMENT_COVERAGE.md`) remained
unchanged.

## Integration Guarantees Verified (Prior Baseline `37ebe32`)

Real-binary tests in `native/tests/memory_research_integration.rs` execute the
compiled `nexus` binary over CLI and stdio JSON-RPC 2.0:

1. **Inactive by default:** Default `--mcp` hides research and memory tools;
   `--mcp --research --research-agent` exposes research tools only and refuses
   `nexus_memory_*` with `UNSUPPORTED_OP`. Uninitialized operator roots refuse
   `status`/`list`/`add` with `MEMORY_NOT_INITIALIZED` without creating memory
   directories or `ledger.jsonl`. Research writes create zero memory files.
2. **Coexistence & unverified separation:** Under a shared `NEXUS_HOME`, two
   isolated operator-root stores (`proj-alpha`, `proj-beta`) coexist with an
   HMAC-chained research ledger containing a bound `FACT`, a required document
   marked read, and a `FOLLOW_UP` signal. All memory responses carry
   `"verification": "unverified_memory"`. `ledger.jsonl` SHA-256 is unchanged
   after memory `init`/`add`/`correct`/`invalidate`/`forget`.
3. **No cross-project contamination:** `proj-beta` cannot read or search
   `proj-alpha` entries or research ledger facts. Wrong `--project` against a
   root fails closed (`MEMORY_PROJECT_MISMATCH`), symlinked roots fail closed
   (`MEMORY_UNSAFE_PATH`), and a distinct `NEXUS_HOME` sees zero research
   facts. Store directories remain `0700` and SQLite files `0600`.
4. **Restart recovery:** After terminating the MCP server and spawning fresh
   CLI and MCP processes, memory entries, revisions, stale filtering
   (`--include-stale`), and research ledger `read`/`digest`/`status`/`convergence`
   views all recover cleanly.
5. **Forgetting never changes facts:** Forgetting a memory entry referencing a
   verified ledger `FACT` marker scrubs raw `memory.sqlite` (and `-wal` if
   present), excludes it from default queries, and refuses resurrection on
   retried `add` with the same `--action-id` (`idempotent: true`,
   `resurrected: false`, `state: "forgotten"`, `content: "[FORGOTTEN]"`).
   Post-forget `ledger.jsonl` SHA-256 and MCP `read`/`digest`/`status`/
   `convergence` `result` payloads remain identical to pre-forget snapshots.
6. **Bounded retrieval:** `nexus memory list` and `search` enforce `--limit`
   and `--max-bytes` with `truncated: true` and `omitted >= 1`, while
   `nexus_research_read`, `nexus_research_coverage`, and
   `nexus_research_convergence` enforce `budgetBytes: 512`.

## Proof vs Baseline (Prior Baseline `37ebe32`)

### Baseline Red Run (before integrating `96246af`)

Command:

```sh
umask 022 && CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0 \
  cargo test --manifest-path native/Cargo.toml --locked --test memory_research_integration
```

Result: **exit 101** — `0 passed; 2 failed; 0 ignored` (`0.17s`). Both tests
failed with empty stdout and stderr:

```json
{"error":{"code":"MALFORMED_INPUT","details":{"nextStep":{"kind":"fix_input","message":"Correct the malformed input, then send the corrected request."}},"message":"Unknown CLI argument: memory","retryable":false},"ok":false}
```

### Post-Integration Green Runs

All commands below ran with `umask 022 CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0`
(and `CARGO_INCREMENTAL=0` where noted):

- **Integration test, 3x consecutive (initial green):**
  - `cargo test --manifest-path native/Cargo.toml --locked --test memory_research_integration`
  - Run 1: `2 passed; 0 failed` (`0.92s`)
  - Run 2: `2 passed; 0 failed` (`0.58s`)
  - Run 3: `2 passed; 0 failed` (`0.60s`)
- **Integration test, 3x consecutive (after formatting only `native/tests/memory_research_integration.rs`):**
  - Run 1: `2 passed; 0 failed` (`0.83s`)
  - Run 2: `2 passed; 0 failed` (`0.81s`)
  - Run 3: `2 passed; 0 failed` (`0.77s`)
- **All MCP and memory integration suites:**
  - `cargo test --manifest-path native/Cargo.toml --locked --test memory_cli --test research_mcp --test coverage_mcp --test signals_mcp --test convergence_mcp --test trade_run_mcp`
  - `convergence_mcp`: `5 passed; 0 failed; 0 ignored` (`1.67s`)
  - `coverage_mcp`: `5 passed; 0 failed; 0 ignored` (`0.33s`)
  - `memory_cli`: `9 passed; 0 failed; 0 ignored` (`1.28s`)
  - `research_mcp`: `8 passed; 0 failed; 0 ignored` (`1.38s`)
  - `signals_mcp`: `7 passed; 0 failed; 0 ignored` (`0.49s`)
  - `trade_run_mcp`: `1 passed; 0 failed; 0 ignored` (`0.59s`)
- **Memory unit tests (`CARGO_INCREMENTAL=0`):**
  - `cargo test --manifest-path native/Cargo.toml --locked --bin nexus memory::tests`
  - `2 passed; 0 failed; 0 ignored; 1382 filtered out` (`0.01s`)
- **Format, locked check, and strict clippy:**
  - `cargo fmt --manifest-path native/Cargo.toml --check`: **pass** (after running `rustfmt --edition 2021 native/tests/memory_research_integration.rs` on formatting-only diffs)
  - `CARGO_INCREMENTAL=0 ... cargo check --manifest-path native/Cargo.toml --locked`: **pass** (`1m 28s`)
  - `CARGO_INCREMENTAL=0 ... cargo clippy --manifest-path native/Cargo.toml --all-targets --locked -- -D warnings`: **pass** (`2m 05s`)

### Intermediate Test-Run Issues Resolved

- Initial green attempt used `--source-kind session` in the new test; updated
  to valid `--source-kind operator`.
- Initial green attempt compared the full MCP response envelope including
  per-connection request `"id": "mcp-1"` vs `"mcp-5"`; updated to compare
  `["result"]` using identical `--research-agent` launcher flags across
  restart.
- First `--bin nexus memory::tests` compile with default incremental caching
  was killed by `SIGKILL` (~2.4 GiB available RAM, 0 swap); retried with
  `CARGO_INCREMENTAL=0` and passed cleanly.

## Limitations

- Memory remains CLI-only (`nexus memory ...`) with no MCP exposure, no
  compaction pipeline, and no semantic/embedding retrieval (escaped `LIKE`).
- In `cmd_query`, SQL fetches `limit + 1` rows, so `omitted` is a lower bound
  (`>= 1` when truncated) rather than the exact count of remaining matches.
- Hard forgetting scrubs the store SQLite database and truncates its WAL, not
  external transcripts, backups, OS swap, or prior stdout logs.
- Secret redaction is best-effort patterns plus exact Nexus vault values.
- On prior baseline `37ebe32`, only targeted suites
  (`memory_research_integration`, `memory_cli`, `*_mcp`, `memory::tests`),
  `fmt`, `check --locked`, and `clippy --all-targets` ran; on fresh
  integration base `a5f3669`, only `fmt`, `clippy`, and the 7 targeted suites
  listed above (`123/123` across 3 runs) are reported. Full `--bin nexus` unit
  tests, release builds, Chrome/Node tests, and replay gates are not claimed
  for either run (nor is `trade_run_mcp` claimed for `a5f3669`).
- Offline test helper seeds signed `extracts.jsonl` entries to exercise bound
  `FACT` flows without network access; no live model or cross-session
  benchmark was executed.
