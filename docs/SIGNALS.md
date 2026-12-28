# Structured Signals & Explicit Dispute Resolution (`docs/SIGNALS.md`)

Structured research signals extend the opt-in native research MCP surface
(`nexus --mcp --research [--research-agent <id>]`) with typed follow-up
tracking and safe, evidence-bound explicit dispute resolution on the existing
authenticated swarm ledger (`ledger.jsonl`).

Open and acknowledged signals block readiness across CLI and MCP.
[Convergence gate](CONVERGENCE.md)

## Design Provenance (IRYS Inspection, No Copying)

We inspected IRYS stateful-swarms (MIT, Copyright (c) 2026 Devansh) at commit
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
- `native/src/research_mcp.rs` registers five signal and dispute tools (23 total) and
  emits `items` schema for array properties (`factRefs`, `sourceRefs`).
- `native/src/errcontract.rs` registers the error codes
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
- **Canonical dedup & monotonic escalation**: SHA-256 prefix over kind,
  canonical scope, sorted deduped `factRefs`, sorted deduped `sourceRefs`, and
  whitespace/case-normalized text. Active (`OPEN`/`ACKNOWLEDGED`) collisions
  return `created:false, deduped:true` without creating a duplicate signal.
  Equal or lower severity is idempotent (no append). Strictly higher severity
  appends, under the existing exclusive ledger lock, an explicit immutable
  authenticated `SIGNAL_UPDATE` note with internal payload status `ESCALATED`
  (never accepted by public `update`/`list` APIs), preserving the original
  `seq`, `scope`, `createdBy`, `status` (including `ACKNOWLEDGED`), and
  effective max severity while recording the pinned escalating reporter in
  `updatedBy` and incrementing `historyCount`. Replay rejects malformed,
  cross-scope, reduction/equal, and terminal (`RESOLVED`/`EXPIRED`) escalation
  notes. Re-creation is allowed after `RESOLVED`/`EXPIRED`.
- **Shared remediation guidance**: `signals::requires_evidence_resolution` and
  `signals::resolution_guidance` drive both `convergence.rs` blocker
  explanations and `synthesis.rs` `guidance` / Markdown output so protected
  blockers never suggest expiry while low-risk signals retain explicit reasoned
  expiry guidance.
- **No silent expiry & protected blockers**: reading, listing, digesting, or
  time passing never expires a signal. `EXPIRED` requires an explicit
  authenticated transition with a non-empty reason (≤512 bytes) and is
  permitted only for low-risk signals. `CRITICAL` signals (any kind),
  `MISSING_EVIDENCE` (any severity), `MISSING_CITATION` (any severity), and
  `HIGH` `CONTRADICTION` / `SOURCE_CONFLICT` signals require evidence-backed
  `RESOLVED` and reject `EXPIRED` (`SIGNAL_TRANSITION_INVALID`) on both update
  and authenticated history projection, so older invalid expiry records cannot
  silently clear a blocker and leave it resolvable with bound evidence.
- **Evidence-bound closure**. Every `RESOLVED` update needs a nonblank
  `text` rationale (up to 512 bytes), 1–8 prior `factRefs`, a public
  `citationUrl` (up to 2048 bytes) and a 64-hex `extractHash`.
  Every supporting FACT must have claim text and a complete registered extract.
  If creation specified FACTs, each selected FACT must come from that original
  set. Otherwise each must share the exact canonical scope including question.
  ACK-added refs and `sourceRefs` grant no additional eligibility.
- **Exact note match**. The URL and digest must match a selected FACT or
  one of its valid prior corroborations. URL comparison is literal and hash
  comparison ignores hex case. The underlying extract registry continues
  to bind by registrable host and digest, allowing redirects. An unrelated
  registered pair fails with `LEDGER_EVIDENCE_UNBOUND`.
- **Critical resolution**. A resolver distinct from the original signal creator
  (case-insensitive label) must provide independently corroborated FACTs.
  Each requires a different author label, registrable host and digest for
  corroboration. Clear each active dispute separately first.
- **Replay**. The validator uses only ledger notes preceding the update and
  the current authenticated extract registry. Later FACTs, corroborations and
  dispute clearances cannot justify an earlier update. Insufficient historical
  closures leave the previous active status intact. Submit a valid update to
  close the signal. The serialized ledger and MAC format are unchanged.
- **Attestation**. The derived `resolution` contains the target, selected
  FACT sequences, exact evidence pair, matched source and note sequence,
  rationale, resolver, and one confirmation reference per critical FACT.
  `registrationVerified` and `structuralLinkageVerified` attest to those checks.
  `semanticTruthEstablished` is false. A reviewer still evaluates whether
  the evidence answers the question. Launcher-pinned labels cannot prove
  independent human or model identities.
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
  - Resolver `agent` is independent of the `FACT` author, the disputer and the
    corroborator (`RESEARCH_NOT_INDEPENDENT`).
  - An author's own dispute is a retraction and cannot be resolved by anyone.
  - The resolution extract is not the corroborating extract.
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

## Resolution regression tests

The five targeted regressions initially failed (three unit and two stdio MCP).
They exercise wrong questions, ACK-added refs, unrelated registered extracts,
same-host URL substitutions, missing corroboration, self-resolution, disputes,
lookahead and authenticated legacy replay. Run them with the signal suites.

```sh
umask 022
cargo test --offline --locked --manifest-path native/Cargo.toml --bin nexus -- signals::
cargo test --offline --locked --manifest-path native/Cargo.toml --test signals_mcp
```

## Historical escalation and guidance checks before the resolution changes

Red capture (independent failing tests added before production edits, under
`umask 022 CARGO_BUILD_JOBS=1 --offline --locked`):
- Unit (`signals:: convergence:: synthesis::`): **22 passed; 4 failed** (0.45s)
  - `convergence::tests::signal_guidance_matches_shared_expiry_policy_for_all_categories`
    (protected `KNOWLEDGE_GAP`/`CRITICAL` suggested expiry)
  - `signals::tests::dedup_escalates_severity_appends_authenticated_event_and_blocks_expiry`
    (`updatedBy` remained `agent-a` instead of `agent-b`)
  - `signals::tests::dedup_escalation_preserves_acknowledged_state`
    (severity remained `LOW` instead of `CRITICAL`)
  - `synthesis::tests::synthesis_signal_guidance_matches_shared_expiry_policy`
    (missing policy-derived `guidance` field)
- `signals_mcp`: **9 passed; 2 failed** (0.49s)
  - `concurrent_dedup_escalation_race_reaches_max_severity` (`unexpected escalation count: 0`)
  - `contradiction_dedup_escalation_blocks_expiry_preserves_ack_and_survives_restart`
    (`updatedBy` remained `alice` instead of `bob`)
- `convergence_mcp`: **6 passed; 1 failed** (1.23s)
  - `escalated_contradiction_and_guidance_match_policy_across_surfaces`
    (severity remained `LOW` instead of `CRITICAL`)

Note: after the red capture, the single obsolete assertion in
`native/tests/signals_mcp.rs` (`invalid_evidence_refs_and_dedup_rules`) that
expected `MEDIUM` → `CRITICAL` dedup to stay `MEDIUM` was updated to assert
`CRITICAL` with `historyCount == 2`; all other existing invariants and
assertions were preserved. Evidence resolution semantics were not changed.

Post-implementation verification (`umask 022 CARGO_BUILD_JOBS=1 --offline --locked`):
- `cargo fmt --manifest-path native/Cargo.toml --check`: **pass** (exit 0)
- `cargo check --offline --locked --manifest-path native/Cargo.toml --all-targets`: **pass** (23.25s)
- `cargo clippy --offline --locked --manifest-path native/Cargo.toml --all-targets -- -D warnings`: **pass** (42.97s)
- Bin unit tests (`signals::`, `convergence::`, `synthesis::`, `coverage::`,
  `ledger::`, `research::`, `research_mcp::`, `iterations::`, `errcontract::`):
  **85 passed; 0 failed** (0.66s)
- Real-binary stdio MCP suites **3x consecutive runs**:
  - Run 1: `convergence_mcp` **7/7** (0.96s), `iterations_mcp` **10/10** (0.31s), `signals_mcp` **11/11** (0.53s), `synthesis_mcp` **6/6** (0.45s)
  - Run 2: `convergence_mcp` **7/7** (1.15s), `iterations_mcp` **10/10** (0.29s), `signals_mcp` **11/11** (0.48s), `synthesis_mcp` **6/6** (0.40s)
  - Run 3: `convergence_mcp` **7/7** (0.97s), `iterations_mcp` **10/10** (0.25s), `signals_mcp` **11/11** (0.47s), `synthesis_mcp` **6/6** (0.40s)

```sh
umask 022 && cargo fmt --manifest-path native/Cargo.toml --check
umask 022 && CARGO_BUILD_JOBS=1 cargo check --offline --locked --manifest-path native/Cargo.toml --all-targets
umask 022 && CARGO_BUILD_JOBS=1 cargo clippy --offline --locked --manifest-path native/Cargo.toml --all-targets -- -D warnings
umask 022 && CARGO_BUILD_JOBS=1 cargo test --offline --locked --manifest-path native/Cargo.toml --bin nexus -- signals:: convergence:: synthesis:: coverage:: ledger:: research:: research_mcp:: iterations:: errcontract::
umask 022 && for run in 1 2 3; do CARGO_BUILD_JOBS=1 cargo test --offline --locked --manifest-path native/Cargo.toml --test signals_mcp --test convergence_mcp --test synthesis_mcp --test iterations_mcp || exit 1; done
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
- Signal updates and dispute resolution use the opt-in MCP writer.
