# Native Research Convergence Gate (`docs/CONVERGENCE.md`)

Section 9 adds a single, deterministic, fail-closed convergence gate over the
authenticated swarm ledger (`ledger.jsonl`), unifying:
- Existing RESEARCH-01 fact/corroboration/dispute/claim gates
- Section 7 per-agent versioned document coverage and extract verification
- Section 8 structured signals and explicit evidence-bound dispute resolution

The single decision function lives in
[`native/src/convergence.rs`](../native/src/convergence.rs)
(`evaluate_from_facts`) and is reused directly by:
- CLI: `nexus ledger digest [--budget-bytes <n>]`
- MCP: `nexus_research_digest`
- MCP: `nexus_research_status`
- MCP: `nexus_research_convergence` (read-only, one of 23 research tools)

The gate evaluates active signals at their highest reported severity. Each explanation uses the same expiry rules as signal updates. Critical resolution requires a non-creator resolver, prior independent corroboration and undisputed supporting FACTs. [Signal contract](SIGNALS.md)

## Design Provenance & Credit (IRYS Inspection, No Copying)

Inspected `dl1683/irys-stateful-swarms` (MIT License, Copyright (c) 2026
Devansh, commit `df4904836f9132288ecc110192798d59ab00f943`):
- `@iqidis/blackboard-mcp`: `packages/blackboard-mcp/src/index.ts`
  (`bb_convergence`), `src/logic.ts`, `src/types.ts`, and `src/render/fmt.ts`
  (`convergenceScore`).
- Python coordinator: `src/swarm/convergence.py`.

No code was copied. Adopted principles and hardened differences:
- **Adopted**: deterministic hard blockers evaluated before synthesis and
  explicit machine-readable reasons why analysis is not complete.
- **Rejected / Hardened**:
  - No heuristic 0–100 `convergenceScore` or override/bypass flag.
  - Blocks on `partially_read` required documents as well as `unread`, and
    requires extract verification (`evidenceVerified`) separately from
    self-reported reading progress.
  - Blocks on `OPEN` **and** `ACKNOWLEDGED` signals (acknowledging never clears).
  - Blocks on active `MISSING_EVIDENCE` / `MISSING_CITATION`, `STALE_FINDING`,
    and unresolved task/gap/question/conflict signals, not just `critical` ones.
  - Re-validates all `FACT`, `CORROBORATE`, `DISPUTE`, `RESOLVE_DISPUTE`,
    coverage, and signal state from the HMAC hash-chained ledger.

## Hard Gates (No Scoring Override)

Convergence (`converged == true` and `ready == true`) holds **if and only if**
every gate passes and `blockers` is empty:

1. **Always enforced (unchanged RESEARCH-01 legacy semantics)**
   - `EVIDENCE_REGISTRY_CORRUPT` (`CRITICAL`): extract registry failed integrity verification.
   - `NO_FACTS` (`HIGH`): `facts == 0`.
   - `DISPUTED_FACTS` (`CRITICAL`): `disputed > 0`.
   - `UNVERIFIED_FACTS` (`HIGH`): `unverified > 0`.
   - `UNCONFIRMED_FACTS` (`MEDIUM`): `unconfirmed > 0`.
   - `ACTIVE_CLAIMS` (`MEDIUM`): `active_claims > 0`.
2. **Required documents (when registered via `nexus_research_doc_add`)**
   - `COVERAGE_REQUIRED_UNREAD` (`HIGH`): required doc has `readStatus == unread` on current revision.
   - `COVERAGE_REQUIRED_PARTIAL` (`HIGH`): required doc has `readStatus == partially_read` on current revision.
   - `COVERAGE_REQUIRED_UNVERIFIED` (`HIGH`): required doc is not verified against a complete recorded extract.
   - Optional documents (`required: false`) never block convergence.
3. **Structured signals (`OPEN` or `ACKNOWLEDGED`)**
   - `CRITICAL_SIGNAL` (`CRITICAL`): active signal with `severity == CRITICAL`.
   - `MISSING_REQUIRED_EVIDENCE` (`HIGH`): active `MISSING_EVIDENCE` or `MISSING_CITATION`.
   - `STALE_EVIDENCE` (`HIGH`): active `STALE_FINDING`.
   - `UNRESOLVED_TASK` (`MEDIUM`): active `FOLLOW_UP`, `UNRESOLVED_QUESTION`, `KNOWLEDGE_GAP`, `CONTRADICTION`, or `SOURCE_CONFLICT`.
   - **Protected expiry policy**: reading, listing, digesting, or advancing time never expires a signal. Explicit `EXPIRED` transitions are refused (`SIGNAL_TRANSITION_INVALID`) on write and ignored during history projection for `CRITICAL` signals, `MISSING_EVIDENCE`, `MISSING_CITATION`, and `HIGH` `CONTRADICTION` / `SOURCE_CONFLICT` signals—even after restart or with rationale/evidence attached—so all surfaces keep blocking until an evidence-backed `RESOLVED` transition. Non-critical `KNOWLEDGE_GAP`, `FOLLOW_UP`, `UNRESOLVED_QUESTION`, and `STALE_FINDING` signals, plus `LOW`/`MEDIUM` `CONTRADICTION`/`SOURCE_CONFLICT` signals, retain explicit reasoned `EXPIRED` support.

## Backward Compatibility & Bounded Output

- **Legacy workflows unchanged**: when no extended events (`DOC_REGISTER`,
  `DOC_READ`, `SIGNAL`, `SIGNAL_UPDATE`) exist and the extract registry is
  intact, `hasExtendedEvents` is `false` and `digest` / `status` omit the
  optional `convergence` object so legacy JSON remains byte-identical.
- **Strict bounds**: `nexus_research_convergence` accepts only `limit`
  (`1..=200`, default `50`) and `budgetBytes` (`256..=65536`, default `8192`)
  with `additionalProperties: false`. Blockers are deterministically ordered
  by priority rank (`CRITICAL` before `HIGH` before `MEDIUM`) with UTF-8-safe
  truncated explanations, and serialized output never exceeds `budgetBytes`
  when the minimal envelope fits.
- **Layered HMAC compatibility**: both Section 7 (`Note::coverage`) and
  Section 8 (`Note::signal`, `dispute_seq`, `corroboration_seq`) fields use
  `skip_serializing_if = "Option::is_none"`, preserving STATE-AUTH-01 chain
  MACs across legacy, coverage, signal, and combined notes.

## Measurable Value & Verification

- **Tool surface**: 18 opt-in research MCP tools (`9` base + `5` signals/dispute
  resolution + `3` coverage + `1` read-only `nexus_research_convergence`).
- **Test-first proof**: baseline run of `native/tests/convergence_mcp.rs`
  before implementing `convergence.rs` failed `0 passed; 5 failed` (all 5
  blocked on missing `nexus_research_convergence`).
- **Post-implementation verification** (`umask 022 CARGO_BUILD_JOBS=2`):
  - `cargo fmt --check`: pass (exit 0)
  - `cargo check --offline --locked --all-targets`: pass (exit 0)
  - `cargo clippy --offline --locked --all-targets -- -D warnings`: pass (exit 0)
  - Unit regression (`convergence::`, `signals::`, `coverage::`, `ledger::`,
    `research::`, `research_mcp::`, `errcontract::`): **61 passed; 0 failed** (0.09s)
  - Real-binary stdio MCP tests **3x consecutive runs**:
    - Run 1: `convergence_mcp` 5/5 (0.47s), `coverage_mcp` 5/5 (0.12s), `research_mcp` 8/8 (1.23s), `signals_mcp` 7/7 (0.19s)
    - Run 2: `convergence_mcp` 5/5 (0.47s), `coverage_mcp` 5/5 (0.12s), `research_mcp` 8/8 (1.24s), `signals_mcp` 7/7 (0.18s)
    - Run 3: `convergence_mcp` 5/5 (0.51s), `coverage_mcp` 5/5 (0.14s), `research_mcp` 8/8 (1.24s), `signals_mcp` 7/7 (0.20s)
- **Single-source guarantee**: all 4 surfaces (`nexus ledger digest`,
  `nexus_research_digest`, `nexus_research_status`,
  `nexus_research_convergence`) are asserted equal at every gate transition in
  `convergence_mcp.rs`.
- **Bounded payload guarantee**: verified `<= budgetBytes` across `256`, `600`,
  and `1200` bytes under simultaneous multi-category blockers.

## Exact Commands

```sh
umask 022 && cargo fmt --manifest-path native/Cargo.toml --check
umask 022 && CARGO_BUILD_JOBS=2 cargo check --offline --locked --manifest-path native/Cargo.toml --all-targets
umask 022 && CARGO_BUILD_JOBS=2 cargo clippy --offline --locked --manifest-path native/Cargo.toml --all-targets -- -D warnings
umask 022 && CARGO_BUILD_JOBS=2 cargo test --offline --locked --manifest-path native/Cargo.toml --bin nexus -- convergence:: signals:: coverage:: ledger:: research:: research_mcp:: errcontract::
umask 022 && CARGO_BUILD_JOBS=2 cargo test --offline --locked --manifest-path native/Cargo.toml --test convergence_mcp --test signals_mcp --test coverage_mcp --test research_mcp
```

## Limitations

- **Same-UID state key boundary**: inherited from STATE-AUTH-01 (`state.key`
  beside `ledger.jsonl` at `0600`).
- **No semantic verification**: extract binding proves hash + host provenance,
  not that text semantically answers a research question or resolves a signal.
- **No automatic scoring or override**: callers cannot request a soft/partial
  convergence pass.
- **Single-machine coordination**: relies on POSIX `flock`.
- **Pre-existing benchmark example**: `native/examples/research-bench.rs`
  still lacks extract seeding for post-binding `NoteKind::Fact` admission; it
  was updated only with module `#[path]` wiring so `--all-targets` compiles.
