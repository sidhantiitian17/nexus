# Document Coverage (IRYS Section 7)

Native Rust port and hardening of document coverage tracking from
`@iqidis/blackboard-mcp` (`bb_add_document`, `bb_mark_read`, `bb_get_state`,
and the document-readiness portion of `bb_convergence`).

## Upstream Attribution & License

- **Upstream repository:** `https://github.com/dl1683/irys-stateful-swarms.git`
- **Source path:** `packages/blackboard-mcp` (`src/types.ts`, `src/store.ts`,
  `src/logic.ts`, `src/index.ts`, `src/render/fmt.ts`)
- **Pinned commit SHA:** `df4904836f9132288ecc110192798d59ab00f943`
- **Reference fixtures:** `benchmarks/reference/irys-blackboard/fixtures/workflow.json`
  and `provenance.json` on the `nexus-reference` branch (separate reference
  branch; not included in this branch).
- **Upstream license:** MIT License — Copyright (c) 2026 Devansh

```text
MIT License

Copyright (c) 2026 Devansh

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Architecture & Hardening vs Upstream

No upstream JavaScript is included in the Nexus production binary. Coverage
state is derived purely from strongly-typed append-only events stored in the
existing HMAC hash-chained `ledger.jsonl` under its exclusive `flock`
(`native/src/ledger.rs` + `native/src/coverage.rs`).

| Capability | Upstream `@iqidis/blackboard-mcp` | Nexus Section 7 (`coverage.rs`) |
| --- | --- | --- |
| Document IDs | Sequential `doc_1`, `doc_2`; duplicates allowed | Deterministic `doc_<16-hex>` from canonical URL or normalized name; identical re-registers dedup idempotently |
| Persisted raw text | Full `doc.text` written to `state.json` | **Zero raw content persisted**; transient `text` is SHA-256 hashed, measured, scanned for Markdown headings, and discarded |
| Section IDs | Freeform strings; duplicates allowed | Deterministic Unicode-safe `sec_<12-hex>`; explicit duplicates rejected (`COVERAGE_DUPLICATE_SECTION`); auto-detected duplicate headings disambiguated (`_2`, `_3`, ...) |
| Unknown sections | Silently appended to `sections_read` | Strictly rejected (`COVERAGE_UNKNOWN_SECTION`) |
| Empty documents | Marking read without sections sets `fully_read` | Starts `unread` (0%, `empty: true`); requires explicit `markAll: true` for self-reported acknowledgement; `evidenceVerified` stays `false` |
| Concurrency & CAS | Whole-file rename without lock or revision check | Existing `ledger.jsonl.lock` exclusive `flock`; explicit `expectedRevision` CAS required on mutations and every `mark_read` |
| Content changes | No revision tracking or invalidation | Content/section updates bump `revision` and invalidate prior read marks |
| Reading progress | Single global list | Per-agent progress (case-insensitive canonical agent) plus union coverage |
| Verification | Self-reported reading treated as complete | Separates `readStatus`/`coveragePct` from `evidenceVerified` (derived solely from `Ledger::evidence_bound` and `FACT` notes) |
| Required vs optional | All docs treated identically; only `unread` blocks | `required: bool` (default `true`); tracks `requiredUnread`, `requiredPartial`, `requiredDocsComplete`, `requiredUnverified` |
| Read bounds | Unbounded `bb_get_state` / `bb_convergence` | Bounded `limit`, `sectionLimit`, and strict `budgetBytes` |
| Tamper resistance | Plain JSON | Existing STATE-AUTH-01 HMAC chain + `ledger::validate_coverage_note` structural checks; freeform `ledger note --kind` refuses `DOC_REGISTER`/`DOC_READ` |

## Opt-in MCP Surface

Exposed only when `--mcp --research` is passed. Write tools require
`--research-agent <id>`; no schema exposes `agent`, `path`, `ledgerPath`,
`grant`, `bundle`, `op`, or `id`. CLI `nexus ledger` subcommands are
unchanged.

- `nexus_research_doc_add` (write): register or revise a document from either
  transient `text` or `(contentHash, textBytes)`.
- `nexus_research_doc_mark_read` (write): record self-reported reading progress
  against an explicit `expectedRevision` (CAS) using `sectionIds` or
  `markAll: true`.
- `nexus_research_coverage` (read): bounded coverage snapshot with summary,
  machine-readable blockers, per-document/per-agent progress, and separate
  `evidenceVerified` + `boundFactSeqs`.

## Reusable Interfaces for Signals (Section 8) & Convergence (Section 9)

Exported from `native/src/coverage.rs`:

- `compute_coverage(ledger: &Ledger) -> CoverageState`
- `coverage_summary(state: &CoverageState) -> CoverageSummary`
- `coverage_blockers(state: &CoverageState) -> Vec<CoverageBlocker>`
- `bounded_snapshot(...) -> serde_json::Value`
- `ReadStatus`, `SectionDef`, `CoverageEvent`, `AgentReadProgress`,
  `DocumentState`, `CoverageBlocker`, `CoverageSummary`, `CoverageState`

## Observed Byte Counts & Behavior (Single Synthetic Sample)

Single synthetic stdio sample on Linux (release binary vs compiled upstream
`dist/index.js` under Node `v24.22.3`). **Not a performance benchmark:** no
timing ratios, latency comparisons, or speedup claims are made here, and the
two stores are **not equivalent** — upstream `@iqidis/blackboard-mcp`
intentionally persists full document text in `state.json` for retrieval,
whereas Nexus stores only SHA-256 hashes, byte counts, section metadata, and
HMAC-chained ledger events (no document body). Disk-size figures below are
reported as absolute byte counts only, not apples-to-apples savings.

| Workload | Metric | Upstream IRYS TS | Nexus Rust Release |
| --- | --- | ---: | ---: |
| Reference fixture (2 docs, 569 B text) | Persisted state on disk | 1,361 B (includes document text) | 1,441 B (metadata + HMAC chain) |
| Reference fixture (2 docs, 569 B text) | Default read response | 892 B (`bb_get_state`) / 998 B (`bb_convergence`) | 2,284 B (`nexus_research_coverage`) |
| Reference fixture (2 docs, 569 B text) | Tight read (`budgetBytes: 512`) | N/A (no `budgetBytes` parameter) | 444 B (within 512 B cap) |
| Reference fixture (2 docs, 569 B text) | Unknown section ID | Accepted in `sections_read` | Rejected (`COVERAGE_UNKNOWN_SECTION`) |
| Large (5 × 100 KiB, 499,770 B text) | Persisted state on disk | 501,149 B (includes document text) | 3,195 B (metadata + HMAC chain) |
| Large (5 × 100 KiB, 499,770 B text) | Default read response | 1,499 B (`bb_get_state`) / 1,607 B (`bb_convergence`) | 4,638 B (`nexus_research_coverage`) |
| Large (5 × 100 KiB, 499,770 B text) | Tight read (`budgetBytes: 512`) | N/A (no `budgetBytes` parameter) | 444 B (within 512 B cap) |
| Large (5 × 100 KiB, 499,770 B text) | Unknown section ID | Accepted in `sections_read` | Rejected (`COVERAGE_UNKNOWN_SECTION`) |

**Scope note:** This branch implements Section 7 document coverage tracking
only (hash/metadata-only persistence, unknown-section rejection, revision CAS,
bounded reads, and separation of self-reported reading from extract-verified
evidence) on the existing ledger lock. Extended signals and convergence beyond
document readiness are not in this branch.

## Verification Summary

- Test-first red baseline: `0 passed; 4 failed` (`UNSUPPORTED_OP` / missing
  tools before wiring).
- Prior `errcontract` test failure fixed before the full gate run; all
  `errcontract::tests::*` tests pass in the recorded gate run.
- Targeted coverage verification: 3 consecutive runs passed across
  `coverage::tests` (4/4), `tests/coverage_mcp.rs` (5/5), and
  `tests/research_mcp.rs` (8/8).
- Full gate run (`ALL STAGES PASSED`):
  - **Chrome check:** Google Chrome for Testing `156.0.8078.47`
  - **rust fmt:** passed
  - **rust clippy:** passed (`dev` profile)
  - **rust tests:** `1,566 passed; 0 failed; 8 ignored` total
    - `src/lib.rs`: `128 passed; 0 failed; 0 ignored` (6.85s)
    - `src/main.rs`: `1,364 passed; 0 failed; 8 ignored` (204.23s)
    - `src/bin/nexus-supervisor.rs`: `40 passed; 0 failed; 0 ignored` (2.95s)
    - `tests/bridge_adversarial.rs`: `14 passed; 0 failed; 0 ignored` (46.10s)
    - `tests/coverage_mcp.rs`: `5 passed; 0 failed; 0 ignored` (0.36s)
    - `tests/human_approval_pty.rs`: `4 passed; 0 failed; 0 ignored` (0.01s)
    - `tests/research_mcp.rs`: `8 passed; 0 failed; 0 ignored` (1.28s)
    - `tests/schedule_replay.rs`: `1 passed; 0 failed; 0 ignored` (0.12s)
    - `tests/trade_run_mcp.rs`: `1 passed; 0 failed; 0 ignored` (0.95s)
    - `tests/warm_parallel_e2e.rs`: `1 passed; 0 failed; 0 ignored` (0.00s)
    - Doc-tests `nexus`: `0 passed; 0 failed; 0 ignored`
  - **rust release build:** passed (`release` profile, 2m 47s)
  - **node unit:** `57 passed; 0 failed` (8.01s)
  - **node e2e:** `2 passed; 0 failed` (4.45s)
  - **node worker:** `30 passed; 0 failed` (8.65s)
  - **replay negative controls:** `ALL CONTROLS PASS` (positive control + negative A–E)
