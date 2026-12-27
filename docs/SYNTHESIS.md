# Native Deterministic Research Synthesis (`docs/SYNTHESIS.md`)

Adds a single, deterministic, strictly bounded, read-only MCP tool —
`nexus_research_synthesis` (19th research tool, opt-in under `--mcp --research`)
— implemented in [`synthesis.rs`](../native/src/synthesis.rs) with minimal wiring
in [`main.rs`](../native/src/main.rs) and
[`research_mcp.rs`](../native/src/research_mcp.rs).

Active signal entries include remediation guidance in JSON and Markdown. Protected signals require explicit resolution with a rationale and linked FACT evidence. Only eligible signals offer reasoned expiry. [Signal contract](SIGNALS.md)

## Provenance (IRYS Inspection, No Copying)

Inspected `dl1683/irys-stateful-swarms` (MIT License, Copyright (c) 2026 Devansh,
commit `df4904836f9132288ecc110192798d59ab00f943`):
- `packages/blackboard-mcp/src/index.ts` (`bb_synthesis`)
- `packages/blackboard-mcp/src/render/fmt.ts` (`renderSynthesis`, box helpers)
- `src/swarm/synthesis_packet.py` (evidence vs open-issue packet separation)

Hardened differences:
- Reuses [`convergence.rs`](../native/src/convergence.rs)
  (`evaluate_from_facts`) and [`research.rs`](../native/src/research.rs)
  (`evaluate_facts`) directly — no heuristic `confidence >= 0.6`, no
  `convergenceScore`, no override/bypass flag, no `blackboard_id`/`path`/`agent`.
- `verifiedFindings` admits only `FACT` notes that are evidence-bound,
  undisputed, and independently corroborated (`ledger::corroboration_valid`).
  Disputed, unconfirmed, and unverified facts are strictly segregated into
  `disputes` and `missingInfo`.
- `citations` contains only real recorded `citation_url` + `extract_hash`
  pairs from ledger notes, marked with live `evidence_bound` verification.
- Includes `OPEN` **and** `ACKNOWLEDGED` signals (acknowledging never hides
  missing info, follow-ups, or readiness blockers).
- Escapes all untrusted Markdown text via `md_safe`: strips ANSI CSI/OSC
  escapes, C0/C1 controls, Unicode bidi/zero-width chars; collapses whitespace;
  truncates on UTF-8 char boundaries; escapes HTML/Markdown metacharacters.

## Output Sections & Bounds

Schema: optional `limit` (`1..=200`, default `50`) and `budgetBytes`
(`256..=262144`, default `16384`), `additionalProperties: false`.

Both JSON and safe Markdown cover:
1. Readiness (`ready`, `converged`, `status`, `gateSummary`)
2. Verified findings with bound evidence and independent corroboration sources
3. Deduplicated real citations (`cit:N`, URL, host, hash, `verified`)
4. Active disputes (with counter-evidence flag and citation refs)
5. Missing info (unverified/unconfirmed facts, incomplete required docs,
   active gap/evidence/citation/stale/contradiction/source-conflict signals)
6. Document coverage (required first, separate `readStatus` and `evidenceVerified`)
7. Remaining blockers (from `convergence::evaluate_from_facts`, priority-ordered)
8. Follow-ups (active `FOLLOW_UP`/`UNRESOLVED_QUESTION` signals and active claims)
9. Explicit truncation (`truncation.truncated`, per-section `total`/`returned`/`omitted`,
   `minimalEnvelopeOnly`, Markdown `## Truncation` section)

See also [CONVERGENCE.md](CONVERGENCE.md), [RESEARCH.md](RESEARCH.md), and
[SIGNALS.md](SIGNALS.md).

## Test-First & Verification

Baseline run of [`synthesis_mcp.rs`](../native/tests/synthesis_mcp.rs) before
implementing `synthesis.rs`: **0 passed; 5 failed** (0.51s; all 5 failed on
missing `nexus_research_synthesis`).

Post-implementation verification (`umask 022 CARGO_BUILD_JOBS=2`):
- `cargo fmt --check`: pass
- `cargo check --offline --locked --all-targets`: pass (1m 00s)
- `cargo clippy --offline --locked --all-targets -- -D warnings`: pass (1m 30s)
- Unit tests (`synthesis::`, `convergence::`, `signals::`, `coverage::`,
  `ledger::`, `research::`, `research_mcp::`, `errcontract::`):
  **66 passed; 0 failed** (0.16s)
- Real-binary stdio MCP suites (**3x consecutive runs**, all passed):
  - Run 1: `convergence_mcp` 5/5 (1.72s), `coverage_mcp` 5/5 (0.44s), `research_mcp` 8/8 (1.29s), `signals_mcp` 7/7 (0.55s), `synthesis_mcp` 5/5 (0.72s)
  - Run 2: `convergence_mcp` 5/5 (1.61s), `coverage_mcp` 5/5, `research_mcp` 8/8, `signals_mcp` 7/7, `synthesis_mcp` 5/5 (0.84s)
  - Run 3: `convergence_mcp` 5/5 (1.70s), `coverage_mcp` 5/5 (0.49s), `research_mcp` 8/8 (1.35s), `signals_mcp` 7/7 (0.98s), `synthesis_mcp` 5/5 (1.12s)

## Measured Improvement (Debug Binary, Real Stdio)

On 25 independently corroborated facts (50 HMAC-chained notes):
- `ledger.jsonl`: **20,936 B**
- Raw `nexus_research_read` (`limit: 200`): **21,075 B**
- `nexus_research_synthesis` (`budgetBytes: 16384`): **16,123 B** (-23.5%, `truncated: true`, 336.96 ms)
- `nexus_research_synthesis` (`budgetBytes: 4096`): **3,833 B** (-81.8%, `truncated: true`, 360.32 ms)
- `nexus_research_synthesis` (`budgetBytes: 1200` / `256`, **historical** — measured before minimal envelope markdown was shortened): **209 B** minimal envelope (-99.0%, `truncated: true`, 404.09 ms / 369.61 ms); current minimal envelope is bounded at **255 B worst case** (not constant — varies with `status`, `ready`/`converged`, optional `evidenceRegistryCorrupt`, and `omitted` digits; max at `NOT_READY`, `evidenceRegistryCorrupt: true`, `omitted: usize::MAX`).

## Exact Commands

```sh
umask 022 && cargo fmt --manifest-path native/Cargo.toml --check
umask 022 && CARGO_BUILD_JOBS=2 cargo check --offline --locked --manifest-path native/Cargo.toml --all-targets
umask 022 && CARGO_BUILD_JOBS=2 cargo clippy --offline --locked --manifest-path native/Cargo.toml --all-targets -- -D warnings
umask 022 && CARGO_BUILD_JOBS=2 cargo test --offline --locked --manifest-path native/Cargo.toml --bin nexus -- synthesis:: convergence:: signals:: coverage:: ledger:: research:: research_mcp:: errcontract::
umask 022 && CARGO_BUILD_JOBS=2 cargo test --offline --locked --manifest-path native/Cargo.toml --test synthesis_mcp --test convergence_mcp --test signals_mcp --test coverage_mcp --test research_mcp
```

## Limits

- **No semantic synthesis**: deterministically projects authenticated ledger
  evidence, statuses, citations, and blockers; does not paraphrase, deduplicate
  similar prose claims, or verify that an extract semantically entails a claim.
- **Metadata floor near ~1.2 KiB**: when the full `readiness` + `counts` +
  `truncation.sections` + `coverage.summary` header exceeds a tight budget
  (e.g., `budgetBytes: 256` or `1200`), output degrades safely to the minimal
  envelope (**<= 255 B worst case**, not constant — varies with `status`,
  `ready`/`converged`, optional `evidenceRegistryCorrupt`, and `omitted`
  digits; prior 209 B measurement was historical, before minimal markdown was
  shortened) with `truncated: true` and `minimalEnvelopeOnly: true`.
- **Same-UID trust boundary**: inherited from `state.key` beside `ledger.jsonl`.
- **Git status check**: `.git` gitfile was inaccessible in this sandbox; no git
  writes were performed.
