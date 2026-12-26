# Structured Signals & Explicit Dispute Resolution (`docs/SIGNALS.md`)

Structured research signals extend the opt-in native research MCP surface
(`nexus --mcp --research [--research-agent <id>]`) with typed follow-up
tracking and safe, evidence-bound explicit dispute resolution on the existing
authenticated swarm ledger (`ledger.jsonl`).

Convergence gating is intentionally deferred to a separate later change.

## Design Provenance (IRYS Inspection, No Copying)

We inspected the actual IRYS stateful-swarms source at MIT commit
`df4904836f9132288ecc110192798d59ab00f943`:
- TypeScript blackboard MCP: `packages/blackboard-mcp/src/types.ts`,
  `logic.ts`, `index.ts`, `store.ts`.
- Python coordinator: `src/loop/state.py`, `src/loop/resolution.py`,
  `src/loop/control.py`, `src/loop/triage.py`.

No code was copied. Adopted principles and rejected patterns:
- **Adopted**: single source of truth, append-only event history, code-derived
  status/provenance checks, canonical reference validation, defeasible closure
  (new disputes re-open readiness).
- **Rejected from IRYS blackboard**: in-memory mutable counters with unlocked
  tmp/rename JSON rewrites, silent expiry of `LOW`/`MEDIUM` signals on
  `bb_iterate`, unauthenticated state, caller-supplied `worker_id`, in-place
  confidence mutation, evidence-free `addresses_signals` closure, unbounded
  reads, and open-only lowercase-content dedup.

## Isolation & Minimal Wiring

All signal logic lives in [signals.rs](../native/src/signals.rs).
To keep parallel coverage work conflict-free:
- `native/src/mcp.rs` is **unchanged**.
- `native/src/main.rs` adds **one line**: `mod signals;`.
- `native/src/ledger.rs` stays self-contained (standalone examples
  `loop-bench`, `swarm-bench`, and `research-bench` compile unchanged) by
  holding the plain `SignalData` struct plus `NoteKind::{Signal, SignalUpdate,
  ResolveDispute}`, optional skipped-when-`None` `Note` fields (`dispute_seq`,
  `corroboration_seq`, `signal`), shared `corroboration_valid` /
  `dispute_resolution_valid`, and `Ledger::resolve_dispute`.
- `native/src/research.rs` re-validates `ResolveDispute` notes independently
  on every `digest` call and tracks `resolved_disputes` with
  `skip_serializing_if = "is_zero"` so zero-resolution digests stay
  byte-identical.
- `native/src/research_mcp.rs` registers the 5 new strict tools (14 total) and
  emits `items` schema for array properties (`factRefs`, `sourceRefs`).
- `native/src/errcontract.rs` registers the 5 new error codes
  (`SIGNAL_INVALID`, `SIGNAL_NOT_FOUND`, `SIGNAL_TRANSITION_INVALID`,
  `RESEARCH_CORROBORATION_REQUIRED`, `RESEARCH_DISPUTE_INVALID`).

## Signal Model

- **8 kinds**: `KNOWLEDGE_GAP`, `CONTRADICTION`, `MISSING_CITATION`,
  `FOLLOW_UP`, `MISSING_EVIDENCE`, `SOURCE_CONFLICT`, `UNRESOLVED_QUESTION`,
  `STALE_FINDING`.
- **4 severities**: `LOW`, `MEDIUM`, `HIGH`, `CRITICAL`.
- **4 statuses**: `OPEN`, `ACKNOWLEDGED`, `RESOLVED`, `EXPIRED`.
- **Transitions**:
  - `OPEN` → `ACKNOWLEDGED` | `RESOLVED` | `EXPIRED`
  - `ACKNOWLEDGED` → `RESOLVED` | `EXPIRED`
  - `RESOLVED` and `EXPIRED` are terminal (`SIGNAL_TRANSITION_INVALID`).
- **Storage & auth**: append-only `SIGNAL` / `SIGNAL_UPDATE` records in
  `<NEXUS_HOME>/ledger.jsonl` under the existing STATE-AUTH-01 HMAC hash chain,
  `0600`/`0700` permissions, symlink refusal, and exclusive `flock`.
- **Strict pinned writer**: no tool schema accepts `agent`, `path`,
  `ledgerPath`, `grant`, `bundle`, `op`, or `id`; `additionalProperties: false`.
- **Refs & no parallel fact state**: `factRefs` (max 8, must reference existing
  `FACT` seqs) and `sourceRefs` (max 8, canonicalized public `http(s)` URLs
  without userinfo/loopback/private hosts). Fact text/status are never copied.
- **Canonical dedup**: SHA-256 prefix over kind, canonical scope, sorted
  deduped `factRefs`, sorted deduped `sourceRefs`, and whitespace/case-normalized
  text. Active (`OPEN`/`ACKNOWLEDGED`) collisions return `created:false,
  deduped:true` without appending or mutating severity. Re-creation is allowed
  after `RESOLVED`/`EXPIRED`.
- **No silent expiry & protected blockers**: reading, listing, digesting, or
  time passing never expires a signal. `EXPIRED` requires an explicit
  authenticated transition with a non-empty reason (≤512 bytes) and is
  permitted only for low-risk signals. `CRITICAL` signals (any kind),
  `MISSING_EVIDENCE` (any severity), `MISSING_CITATION` (any severity), and
  `HIGH` `CONTRADICTION` / `SOURCE_CONFLICT` signals require evidence-backed
  `RESOLVED` and reject `EXPIRED` (`SIGNAL_TRANSITION_INVALID`) on both update
  and authenticated history projection, so older invalid expiry records cannot
  silently clear a blocker and leave it resolvable with bound evidence.
- **Evidence-bound closure**: `RESOLVED` requires a non-empty rationale plus a
  `citationUrl` + 64-hex `extractHash` bound to a complete (non-truncated)
  recorded extract in `extracts.jsonl`. Projection re-checks transition
  legality and evidence binding on read.
- **Bounded output**: `nexus_research_signal_list` and
  `nexus_research_dispute_audit` enforce `limit` (`1..=200`, default `50`) and
  `budgetBytes` (`256..=65536`, default `8192`), ordering active/critical rows
  first and never exceeding `budgetBytes`.

## Safe Explicit Dispute Resolution

- **MCP tools**:
  - `nexus_research_signal_create` (write)
  - `nexus_research_signal_update` (write)
  - `nexus_research_signal_list` (read)
  - `nexus_research_resolve_dispute` (write)
  - `nexus_research_dispute_audit` (read)
- **Mere signal closure never clears a dispute**: resolving a `CONTRADICTION`,
  `SOURCE_CONFLICT`, or any other signal referencing a disputed `FACT` leaves
  `digest.disputed > 0` and `digest.ready == false`.
- **Resolution requirements** (enforced at both write and `digest`/audit read):
  - Target `FACT` exists and is evidence-bound.
  - Specific `disputeSeq` exists, targets that `FACT`, and is not already
    resolved (`RESEARCH_DUPLICATE` on double-resolution).
  - Specific `corroborationSeq` exists, targets that `FACT`, is bound and
    independent of the `FACT` (different agent, registrable host, extract
    hash), and is not authored by the disputer (`RESEARCH_CORROBORATION_REQUIRED`).
  - Resolver `agent` is independent of both the `FACT` author and the disputer
    (`RESEARCH_NOT_INDEPENDENT`).
  - Non-empty rationale (≤512 bytes).
  - Bound resolution `citationUrl` + `extractHash` independent of the `FACT`
    (different host and hash) and not reusing the dispute's counter-evidence
    hash (`RESEARCH_NOT_INDEPENDENT` / `LEDGER_EVIDENCE_UNBOUND`).
  - `resolve.seq > dispute.seq` and `resolve.seq > corroboration.seq`.
- **Immutable audit history**: original `DISPUTE` notes remain forever; each
  dispute must be resolved individually; a new `DISPUTE` posted after resolution
  flips `digest.ready` back to `false`.

## Proof vs Baseline

Test-first run against unmodified baseline (`native/tests/signals_mcp.rs`):
- **Baseline**: `1 passed; 6 failed` (only
  `approval_and_browser_refusal_regressions_preserved` passed; all 6 signal /
  dispute-resolution stdio tests failed with `UNSUPPORTED_OP` / missing tools).

Post-implementation verification (all under `umask 022`):
- `signals_mcp` run 1: **7 passed; 0 failed** (0.57s)
- `signals_mcp` run 2: **7 passed; 0 failed** (0.68s)
- `signals_mcp` run 3: **7 passed; 0 failed** (0.75s)
- `research_mcp`: **8 passed; 0 failed** (1.36s)
- Bin unit tests (`signals::`, `ledger::`, `research::`, `research_mcp::`,
  `errcontract::`): **51 passed; 0 failed** (0.09s)
- `cargo fmt --check`: **pass** (exit 0)
- `cargo check --offline --locked --all-targets`: **pass** (exit 0)
- `cargo clippy --offline --locked --all-targets -- -D warnings`: **pass** (exit 0)

## Exact Commands

```sh
umask 022 && cargo test --offline --locked --manifest-path native/Cargo.toml --test signals_mcp -- --nocapture
umask 022 && cargo fmt --manifest-path native/Cargo.toml --check
umask 022 && cargo check --offline --locked --manifest-path native/Cargo.toml --all-targets
umask 022 && cargo clippy --offline --locked --manifest-path native/Cargo.toml --all-targets -- -D warnings
umask 022 && cargo test --offline --locked --manifest-path native/Cargo.toml --test signals_mcp
umask 022 && cargo test --offline --locked --manifest-path native/Cargo.toml --test research_mcp
umask 022 && cargo test --offline --locked --manifest-path native/Cargo.toml --bin nexus -- signals:: ledger:: research:: research_mcp:: errcontract::
```

## Limitations

- **Same-UID state key boundary**: inherited from STATE-AUTH-01 (`state.key`
  lives beside `ledger.jsonl` at `0600`); a writer with full same-UID access
  can read the key and recompute the chain. Operator head pinning (`ledger
  anchor`) or supervisor-UID key separation mitigates that boundary.
- **Single-machine coordination**: uses POSIX `flock`, not distributed locking.
- **No semantic verification**: hash binding proves an extract was recorded and
  matches the cited host, not that the extract text semantically supports the
  signal rationale or dispute resolution.
- **No semantic dedup**: paraphrased signals with different normalized text do
  not merge.
- **No CLI subcommands added for signals/resolve-dispute**: intentionally kept
  minimal on `main.rs` (`mod signals;` only) to avoid conflicts with the
  parallel coverage branch.
- **Convergence deferred**: `digest.ready` does not yet gate on open signals.
