# IRYS / Nexus Integration Architecture

The Rust research layer builds on the Nexus browser and ledger. Upstream
design references and historical integration revisions appear below.

> **Status & Boundaries**
>
> - **Root license pending confirmation:** No root `LICENSE` exists.
>   [package.json](../../package.json) declares `"license": "Apache-2.0"`,
>   while [Cargo.toml](../../native/Cargo.toml) omits `license`.
> - **Evidence scope:** Recorded demos and MCP/CLI tests use **scripted
>   synthetic evidence** (`SYNTHETIC_TEST_EVIDENCE`, offline `.example`
>   citations, deterministic stdio calls) — not live autonomous agents or live
>   web research.
> - **No speedup or submission-ready claim:** No latency, throughput, or
>   savings claims are made, and this document does not claim submission
>   readiness.

## Provenance & Component Distinction

| Layer | Revision | License | Role in `d5bd78b` |
| --- | --- | --- | --- |
| Existing Nexus baseline | `b7f1b6b` | Root license pending ([THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md) covers vendored Browse/Patchright notices) | Sandboxed browser runtime, CDP transport, `STATE-AUTH-01` HMAC hash-chained `ledger.rs`, POSIX `flock`, extract binding, `research.rs`, `nexus ledger` research CLI, `secret.rs`, `errcontract.rs`. **No `research_mcp.rs` and no research MCP tools.** |
| IRYS reference (audited only) | `dl1683/irys-stateful-swarms` (`df4904836f9132288ecc110192798d59ab00f943`) | MIT — Copyright (c) 2026 Devansh | Design audit for coverage, signals, convergence, iterations, synthesis, and visualization. **No code copied.** |
| `stateful-codex` reference (audited only) | `dl1683/stateful-codex` (`4622dd39fa450914b14e3c16ee7638858d33e95b`) | Apache-2.0 | Design audit for explicit project memory, revisions, and idempotency. **No code copied.** |
| Original native additions | `d5bd78b` | Root license pending | **NEW** [research_mcp.rs](../../native/src/research_mcp.rs) (all 23 `nexus_research_*` tools, including the first 9), `coverage.rs`, `signals.rs`, `convergence.rs`, `iterations.rs`, `synthesis.rs`, `visualize.rs` (optional `nexus ledger visualize`), `memory.rs`, and [irys-demo.mjs](../../scripts/irys-demo.mjs) |

Per-slice provenance: [DOCUMENT_COVERAGE.md](DOCUMENT_COVERAGE.md),
[memory.md](memory.md), [SIGNALS.md](../SIGNALS.md),
[CONVERGENCE.md](../CONVERGENCE.md), [ITERATIONS.md](../ITERATIONS.md),
[SYNTHESIS.md](../SYNTHESIS.md), and [VISUALIZATION.md](../VISUALIZATION.md).

## Two Isolated Persistence Planes

```mermaid
flowchart TD
  DCLI["CLI: nexus ledger digest"] --> LEDGER
  VCLI["CLI: nexus ledger visualize (optional read-only)"] --> VIZ["visualize.rs (json / markdown / mermaid / html)"]
  VIZ --> LEDGER
  VIZ --> COV
  VIZ --> SIG
  VIZ --> ITER
  VIZ --> CONV
  MCP["stdio MCP: --mcp --research [--research-agent id]"] --> RMCP["research_mcp.rs (23 new strict tools)"]
  RMCP --> LEDGER["ledger.rs (STATE-AUTH-01 HMAC chain + flock)"]
  RMCP --> COV["coverage.rs (DOC_REGISTER / DOC_READ)"]
  RMCP --> SIG["signals.rs (SIGNAL / SIGNAL_UPDATE / RESOLVE_DISPUTE)"]
  RMCP --> ITER["iterations.rs (ITERATION)"]
  RMCP --> CONV["convergence.rs (single hard-gate evaluator)"]
  RMCP --> SYN["synthesis.rs (bounded output + md_safe)"]
  COV --> LEDGER
  SIG --> LEDGER
  ITER --> LEDGER
  CONV --> LEDGER
  CONV --> COV
  CONV --> SIG
  CONV --> ITER
  SYN --> CONV
  SYN --> LEDGER
  LEDGER --> DISK1["<NEXUS_HOME>/ledger.jsonl + extracts.jsonl + state.key"]

  MCLI["CLI: nexus memory ... --root dir --project id"] --> MEM["memory.rs (SQLite v2, unverified_memory)"]
  MEM --> SEC["secret.rs (read-only redaction values)"]
  MEM --> DISK2["<root>/memory.sqlite (0700 dir, 0600 db)"]
```

- `memory.rs` never reads or writes `ledger.jsonl`, `extracts.jsonl`, or
  `research.rs`; `research_mcp.rs` exposes zero `nexus_memory_*` tools.
- Default `nexus --mcp` hides all 23 `nexus_research_*` tools (`UNSUPPORTED_OP`).

## Module Map (`d5bd78b`)

### Reused / Minimally Wired Baseline Modules (`b7f1b6b`)

- [ledger.rs](../../native/src/ledger.rs): append-only authenticated log under
  exclusive POSIX `flock`, `STATE-AUTH-01` HMAC-SHA256 hash chain, `0600`/`0700`
  permissions, symlink refusal, `evidence_ok`/`evidence_bound`, `scope_key`,
  and `valid_agent_id`. Extended with
  `NoteKind::{ResolveDispute, Signal, SignalUpdate, DocRegister, DocRead,
  Iteration}`, skipped-when-`None` `Note` fields (preserving legacy chain bytes
  and MACs), `corroboration_valid`, and `dispute_resolution_valid`.
- [research.rs](../../native/src/research.rs): fact evaluation and `nexus ledger`
  digest projection; re-validates explicit dispute resolutions and omits the
  optional `convergence` wrapper when no extended events exist.
- [errcontract.rs](../../native/src/errcontract.rs): adds `SIGNAL_*`,
  `COVERAGE_*`, `ITERATION_*`, `RESEARCH_CORROBORATION_REQUIRED`, and
  `RESEARCH_DISPUTE_INVALID` codes alongside baseline `LEDGER_*` and
  `RESEARCH_*` codes.
- [secret.rs](../../native/src/secret.rs): read-only vault-value redaction
  reused by `memory.rs`.
- [main.rs](../../native/src/main.rs): wires `--research`, `--research-agent`,
  new modules, `nexus ledger visualize`, and `nexus memory` CLI dispatch.

### Original Native Modules (New Since `b7f1b6b`, State at `d5bd78b`)

- [research_mcp.rs](../../native/src/research_mcp.rs): **all 23** opt-in
  `nexus_research_*` stdio MCP tools (`9` read, `14` write) are new — including
  the first 9 wrapping baseline `ledger.rs`/`research.rs` CLI operations.
  Enforces `additionalProperties: false` and launcher-pinned writer identity.
- [coverage.rs](../../native/src/coverage.rs): deterministic `doc_<16-hex>` /
  Unicode-safe `sec_<12-hex>` IDs, hash-only persistence (no raw doc text in
  `ledger.jsonl`), `expectedRevision` CAS with read/verification invalidation,
  separate `readStatus` and `evidenceVerified`, and bounded snapshots.
- [signals.rs](../../native/src/signals.rs): 8 signal kinds, 4 severities, 4
  statuses and append-only escalation under the ledger lock. The same
  validator checks linked FACTs, exact cited pairs and critical independence
  at admission and replay. Resolution records derive from authenticated
  notes. A separate dispute transition preserves immutable dispute history.
  [Signal contract](../SIGNALS.md)
- [convergence.rs](../../native/src/convergence.rs): single fail-closed gate
  (`evaluate`, `evaluate_from_facts`, `evaluate_from_facts_with_open_questions`,
  `digest_summary`, `bounded_report`) combining fact/claim gates, required
  coverage, active signals (including `ACKNOWLEDGED`), and pending iteration
  questions — no heuristic score or override.
- [iterations.rs](../../native/src/iterations.rs): CAS-guarded
  `open`/`complete`/`assign`/`cancel` controls, duplicate assignment rejection,
  persisted caps (`maxIterations`, `budgetUnits`, `maxNoProgress`), semantic
  `snapshot_hash`, carry-forward of open signals/questions, interruption
  recovery status, and stop precedence (`CANCELLED` > `CONVERGED` >
  `MAX_ITERATIONS_EXHAUSTED` > `BUDGET_EXHAUSTED` > `STAGNATION`).
- [synthesis.rs](../../native/src/synthesis.rs): read-only bounded synthesis
  (`project`, `bounded_report`, `md_safe`) segregating verified findings from
  disputes/unverified facts, listing only recorded real citations, escaping
  ANSI/control/bidi/Markdown/HTML, and degrading cleanly under tight budgets.
- [visualize.rs](../../native/src/visualize.rs): optional read-only CLI
  exporter (`nexus ledger visualize`) producing bounded `json`, `markdown`,
  `mermaid`, or static `html` directly to stdout with zero new Cargo
  dependencies, no scripts/active links/external requests, safe generated IDs,
  strict untrusted-label escaping, and zero file or lockfile writes. Reuses
  existing ledger/research/coverage/signals/iterations/convergence projections
  ([VISUALIZATION.md](../VISUALIZATION.md)).
- [memory.rs](../../native/src/memory.rs): isolated CLI-only SQLite v2 store
  with `--root <dir> --project <id>`, symlink refusal, read-only queries,
  `--expected-revision` CAS, `--action-id` idempotency, secret redaction,
  explicit v1→v2 `migrate`, and hard `forget` scrubbing (`[FORGOTTEN]`,
  `PRAGMA secure_delete = ON`, `PRAGMA wal_checkpoint(TRUNCATE)`).
- [irys-demo.mjs](../../scripts/irys-demo.mjs): offline scripted demo harness
  using sandboxed Chrome extraction and labeled `SYNTHETIC_TEST_EVIDENCE`. The
  earlier 12-step demo run is **historical (`7a15939`)**; see
  [DEMO.md](DEMO.md) for the latest demo state and results.

## Opt-In Surfaces

### MCP Research Surface (`--mcp --research [--research-agent <id>]`)

All 23 tools (including the first 9) are new in `research_mcp.rs`: read-only
mode exposes 9 tools; pinned write mode (`--research-agent <id>`) exposes all
23. No schema accepts `agent`, `path`, `ledgerPath`, `grant`, `bundle`, `op`,
or `id`.

| Group | Read Tools (9) | Write Tools (14) |
| --- | --- | --- |
| Core (`RESEARCH-01` MCP wrapper — **new**) | `nexus_research_read`, `nexus_research_digest`, `nexus_research_status` | `nexus_research_claim`, `nexus_research_release`, `nexus_research_note`, `nexus_research_fact`, `nexus_research_corroborate`, `nexus_research_dispute` |
| Signals & disputes (new) | `nexus_research_signal_list`, `nexus_research_dispute_audit` | `nexus_research_signal_create`, `nexus_research_signal_update`, `nexus_research_resolve_dispute` |
| Document coverage (new) | `nexus_research_coverage` | `nexus_research_doc_add`, `nexus_research_doc_mark_read` |
| Convergence (new) | `nexus_research_convergence` | — |
| Synthesis (new) | `nexus_research_synthesis` | — |
| Iterations (new) | `nexus_research_iteration_status` | `nexus_research_iteration_step`, `nexus_research_iteration_assign`, `nexus_research_iteration_cancel` |

### CLI Surfaces

- `nexus ledger digest [--budget-bytes <n>]`: parity with
  `nexus_research_digest`, `nexus_research_status`, and
  `nexus_research_convergence` via shared `convergence.rs`.
- `nexus ledger visualize --format <json|markdown|mermaid|html> [...]`
  (optional, read-only, new in `d5bd78b`): aliases `md`/`mmd`; bounds
  `--budget-bytes` (`256..=262144`, default `32768`), `--max-nodes`
  (`1..=500`, default `80`), `--max-edges` (`0..=1000`, default `160`),
  `--max-items` (`1..=200`, default `50`), `--max-label-bytes` (`12..=256`,
  default `64`), and `--direction <TD|LR>` (default `TD`). Fails closed with
  `LEDGER_CORRUPT` or `LEDGER_INVALID`. Not exposed over MCP.
- `nexus memory <subcommand> --root <dir> --project <id>`: `init`, `status`,
  `migrate`, `add`, `correct`, `invalidate`, `forget`, `get`, `list`, `search`,
  `history`. Every response carries `"verification": "unverified_memory"`.

## Key Invariants & Known Limits

**Invariants**

1. **Fail-closed activation & identity pinning:** Unrequested modes expose zero
   extra tools; writes require `--research-agent`; spoofed `agent` and unknown
   fields fail with JSON-RPC `-32602`.
2. **Evidence binding & loopback refusal:** `FACT`, signal resolution, dispute
   resolution, and doc verification bind to non-truncated `extracts.jsonl`
   entries; loopback, private, and reserved URLs are refused.
3. **Defeasible closure & independence:** Self-corroboration and
   same-registrable-host echoes fail; resolving a signal never clears a
   `FACT` dispute; `RESOLVE_DISPUTE` requires independent resolver, evidence,
   and corroboration; a later `DISPUTE` re-opens readiness.
4. **No silent expiry or score bypass:** Protected blockers reject `EXPIRED` on
   write and projection; convergence emits machine-readable hard blockers only.
5. **Strict bounding & backward compatibility:** Read, coverage, signal,
   dispute, convergence, iteration, synthesis, visualize, and memory outputs
   bound sizes with explicit `truncated`/`omitted` disclosure. Ledgers without
   extended events report `hasExtendedEvents: false` and omit `convergence` on
   `digest`/`status`.

**Known Limits**

- **Same-UID key boundary & single-machine lock:** `state.key` (`0600`) sits
  beside `ledger.jsonl`, and coordination relies on local POSIX `flock`.
- **No semantic verification:** Extract hashes prove recorded provenance and
  host match, not semantic entailment.
- **Static visualization & tiny-budget refusal:** HTML has no JS/links; raw
  URLs are reduced to sanitized hostnames; budgets too small for a format's
  minimal envelope fail with `LEDGER_INVALID`.
- **Memory & iterations:** `memory.rs` is CLI-only and keyword-matched
  (`omitted` is a lower bound when truncated; `forget` scrubs only
  `memory.sqlite`/WAL). `iterations.rs` has no autonomous loop and allows one
  active run per `NEXUS_HOME`.
- **Revision note:** `.git` was not queried during this edit; commit labels
  (`b7f1b6b`, historical `7a15939`, current `d5bd78b`) reflect repository
  documentation and review records.
