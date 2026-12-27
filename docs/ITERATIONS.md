# Native Iterative Research Control (`docs/ITERATIONS.md`)

Adds explicit, fail-closed iterative research control on the authenticated swarm
ledger (`ledger.jsonl`) through launch-scoped strict MCP tools (`--mcp
--research [--research-agent <id>]`). No autonomous loop, background thread, or
browser action is executed.

Implementation lives in
[iterations.rs](../native/src/iterations.rs), with minimal wiring in
[ledger.rs](../native/src/ledger.rs),
[research_mcp.rs](../native/src/research_mcp.rs),
[errcontract.rs](../native/src/errcontract.rs), and
[main.rs](../native/src/main.rs). One-line `iteration: None` fields were added
to `Note` literals in [research.rs](../native/src/research.rs),
[signals.rs](../native/src/signals.rs), and the test helper in
[convergence.rs](../native/src/convergence.rs).

## Design Provenance (IRYS Inspection, No Copying)

Inspected `dl1683/irys-stateful-swarms` (MIT License, Copyright (c) 2026
Devansh, commit `df4904836f9132288ecc110192798d59ab00f943`):
- `@iqidis/blackboard-mcp`: `packages/blackboard-mcp/src/index.ts`
  (`bb_iterate`).
- Python swarm loop: `src/loop/__init__.py` (`run_loop`),
  `src/loop/control.py`, and `src/loop/state.py`.

No code was copied. Adopted principles and hardened differences:
- **Adopted**: entry-admission gates before incrementing iteration, explicit
  iteration IDs and prior snapshots, diminishing-returns tracking, stop
  precedence checking convergence before exhaustion caps, and carried-forward
  unresolved work.
- **Rejected / Hardened**: no silent expiry of `LOW`/`MEDIUM` signals, no
  autonomous `while True` loop, no unlocked mutable JSON store, no
  caller-supplied `agent`/`worker_id`, no scoring override, and no auto-retry of
  interrupted steps (reusing the checkpoint/safety pattern from
  [workflow.rs](../native/src/workflow.rs)).

## Controls & Primitive Reuse

- **Authenticated lock & persistence**: appends `NoteKind::Iteration`
  (`IterationEvent::{Open, Assign, Complete, Cancel}`) via
  `ledger::with_locked_ledger` (exclusive POSIX `flock`, STATE-AUTH-01 HMAC
  hash chain, `0600`/`0700` permissions, fsync). `Note::iteration` uses
  `skip_serializing_if = "Option::is_none"` so legacy and existing chain MACs
  stay byte-identical.
- **Cancellation**: mutating entry points accept `&AtomicBool` (matching
  [worker.rs](../native/src/worker.rs) and
  [workflow.rs](../native/src/workflow.rs)) and abort with
  `ITERATION_CANCELLED` before mutating disk; explicit MCP cancellation appends
  a terminal `Cancel` record (`stopReason: "CANCELLED"`).
- **Strict MCP surface (4 new tools; 22 research tools total)**:
  - `nexus_research_iteration_step` (write): `action` (`open` | `complete`),
    CAS `expectedIteration`, `iterationId`, initial-only persisted caps
    (`maxIterations`, `budgetUnits`, `maxNoProgress`), `budgetSpend`,
    `questions`, `resolvedQuestions`, `rationale`.
  - `nexus_research_iteration_assign` (write): pins launcher
    `--research-agent`, canonicalizes `scope` + `question` via
    `ledger::scope_key`, rejects duplicate assignments in the active iteration
    and scopes leased by another agent (`ITERATION_DUPLICATE_ASSIGNMENT`), and
    enforces budget reservations (`ITERATION_BUDGET_EXHAUSTED`).
  - `nexus_research_iteration_cancel` (write): mandatory non-empty `reason`,
    optional CAS `expectedIteration`, terminal `CANCELLED` snapshot.
  - `nexus_research_iteration_status` (read-only): bounded (`limit`,
    `budgetBytes`) view of `runState`, `stopReason`, `activeIterationId`,
    `interrupted`, `recoveryAction`, `priorSnapshot`, `carriedForward` signals
    and questions, active assignments, persisted budget, and history.
- **Carry-forward & convergence**: unresolved signals (including `CRITICAL` and
  `ACKNOWLEDGED`) are projected live from
  [signals.rs](../native/src/signals.rs). Pending iteration questions are
  projected purely from `NoteKind::Iteration` via `iterations::project_state`
  inside `convergence::evaluate_from_facts` (emitted as
  `UNRESOLVED_ITERATION_QUESTIONS`, `category: "iteration"`,
  `severity: "MEDIUM"`), aligning CLI `nexus ledger digest`, MCP
  `nexus_research_digest`, `nexus_research_status`,
  `nexus_research_convergence`, and `nexus_research_iteration_status`.
  `iterations::compute_snapshot` calls
  `convergence::evaluate_from_facts_with_open_questions` with the prospective
  pending count (avoiding recursion and letting the `complete` step that closes
  the last pending question converge in the same step). Default ledgers
  without `NoteKind::Iteration` (or doc/signal events and corrupt registry)
  keep `hasExtendedEvents: false` and omit the optional `convergence` object.
- **Progress & deterministic stops**: `snapshot_hash` hashes semantic research
  state (excluding `ledger_head_seq` so control notes do not shift state
  hashes). Progress ignores noise notes (`OBSERVED`, `FAIL`, `RESULT`, `CLAIM`,
  `ITERATION`), signal expiry (`signals_expired`), question dismissal, and
  claim release/expiry (`blocker_count` drops are no longer treated as progress
  on their own). Stop precedence: `CANCELLED` > `CONVERGED` >
  `MAX_ITERATIONS_EXHAUSTED` > `BUDGET_EXHAUSTED` > `STAGNATION`.
- **Interruption recovery**: restarting with an `OPEN` iteration reports
  `interrupted: true` and `recoveryAction: "COMPLETE_OR_CANCEL"`; blind `open`
  refuses with `ITERATION_INTERRUPTED`.

## Measured Verification Values

- **Initial test-first baseline** ([iterations_mcp.rs](../native/tests/iterations_mcp.rs)
  before implementation): **0 passed; 8 failed** (0.23s).
- **Gate-alignment & expiry-only-progress test-first baseline** (before fix):
  - Unit tests (`convergence::tests::pending_iteration_questions_block_convergence_and_clear_when_resolved`,
    `iterations::tests::pending_questions_block_converged_stop_and_status`,
    `iterations::tests::expiry_only_does_not_count_as_progress`):
    **0 passed; 3 failed** (0.04s)
  - MCP tests (`pending_questions_align_all_convergence_surfaces`,
    `expiry_only_does_not_defeat_stagnation`):
    **0 passed; 2 failed** (0.08s)
- **Post-fix verification** (`umask 022 CARGO_BUILD_JOBS=1`):
  - `cargo fmt --manifest-path native/Cargo.toml --check`: pass (exit 0)
  - `cargo clippy --offline --locked --manifest-path native/Cargo.toml --all-targets -- -D warnings`: pass (exit 0, 45.56s)
  - Unit tests (`iterations::`, `convergence::`, `signals::`, `coverage::`,
    `ledger::`, `research::`, `research_mcp::`, `errcontract::`):
    **72 passed; 0 failed** (1.18s; 1321 filtered out)
  - Real-binary stdio MCP suites **3x consecutive runs**
    (`convergence_mcp`, `coverage_mcp`, `iterations_mcp`, `research_mcp`,
    `signals_mcp`):
    - Run 1: `convergence_mcp` **6/6** (1.69s), `coverage_mcp` **5/5** (0.23s), `iterations_mcp` **10/10** (0.37s), `research_mcp` **8/8** (1.27s), `signals_mcp` **9/9** (0.45s)
    - Run 2: `convergence_mcp` **6/6** (1.42s), `coverage_mcp` **5/5** (0.25s), `iterations_mcp` **10/10** (0.38s), `research_mcp` **8/8** (1.27s), `signals_mcp` **9/9** (0.51s)
    - Run 3: `convergence_mcp` **6/6** (1.71s), `coverage_mcp` **5/5** (0.24s), `iterations_mcp` **10/10** (0.46s), `research_mcp` **8/8** (1.28s), `signals_mcp` **9/9** (0.56s)
- **Bug caught by test-first**: initial `snapshot_hash` included
  `ledger_head_seq`, causing `open2.priorSnapshot` to mismatch
  `done1.postSnapshot` after appending the `Complete` control note; fixed by
  hashing only semantic research state.

## Exact Commands

```sh
umask 022 && cargo fmt --manifest-path native/Cargo.toml --check
umask 022 && CARGO_BUILD_JOBS=1 cargo clippy --offline --locked --manifest-path native/Cargo.toml --all-targets -- -D warnings
umask 022 && CARGO_BUILD_JOBS=1 cargo test --offline --locked --manifest-path native/Cargo.toml --bin nexus -- iterations:: convergence:: signals:: coverage:: ledger:: research:: research_mcp:: errcontract::
umask 022 && CARGO_BUILD_JOBS=1 cargo test --offline --locked --manifest-path native/Cargo.toml --test iterations_mcp --test convergence_mcp --test signals_mcp --test research_mcp --test coverage_mcp
```

## Limits

- **Same-UID state key boundary**: inherited from STATE-AUTH-01 (`state.key` at
  `0600` beside `ledger.jsonl`).
- **Single-machine locking**: relies on POSIX `flock`.
- **Single active run per ledger**: starting a fresh run after a terminal stop
  or cancellation requires a new `NEXUS_HOME`.
- **MCP cooperative flag**: stdio dispatch currently passes an inactive
  per-call `AtomicBool`; in-process callers/tests exercise live `AtomicBool`
  cancellation directly, while MCP clients use persistent
  `nexus_research_iteration_cancel`.
- **No semantic question verification**: resolving a carried-forward question
  checks rationale and exact canonical match, not semantic adequacy of the
  answer.
- **Benchmark example wiring**: `IterationEvent` lives in
  [ledger.rs](../native/src/ledger.rs);
  [research-bench.rs](../native/examples/research-bench.rs) declares
  `mod iterations;` alongside `convergence`/`coverage`/`signals` so
  `--all-targets` compiles.
