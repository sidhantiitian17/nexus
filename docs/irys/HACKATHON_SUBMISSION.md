# Hackathon Submission Draft (`d5bd78b`)

> **Status: DRAFT — NOT SUBMISSION-READY**
>
> - **Root license pending confirmation:** No root `LICENSE` exists.
>   [package.json](../../package.json) declares `"license": "Apache-2.0"`,
>   while [Cargo.toml](../../native/Cargo.toml) omits `license`. Align before
>   any external submission.
> - **Scripted synthetic evidence only:** Recorded demos and tests use local
>   fixtures, `.example` citations, and `SYNTHETIC_TEST_EVIDENCE` — **not** live
>   autonomous agents, swarms, or web research.
> - **No speedup claim:** No latency, throughput, or token/payload-savings
>   claims are made.

## Summary

At `d5bd78b`, Nexus adds an opt-in, fail-closed native Rust research
coordination stack (including all 23 `nexus_research_*` MCP tools and optional
read-only `nexus ledger visualize` exports) on top of its existing sandboxed
browser runtime, authenticated ledger, and `nexus ledger` research CLI, plus an
isolated CLI-only project memory store. All added runtime code is original Rust;
upstream repos were audited for design principles only (no code copied).

See [ARCHITECTURE.md](ARCHITECTURE.md) for module boundaries, tool inventory,
and invariants.

## Provenance & Credit

| Component | Source / Commit | License | Relationship |
| --- | --- | --- | --- |
| Existing Nexus baseline | `b7f1b6b` | Root license pending ([THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md) covers vendored Browse/Patchright notices) | Sandboxed Chrome runtime, CDP transport, `ledger.rs` (`STATE-AUTH-01` HMAC chain + `flock`), `research.rs`, `nexus ledger` research CLI, `secret.rs`, `errcontract.rs`. **No `research_mcp.rs` or research MCP tools.** |
| IRYS reference | `dl1683/irys-stateful-swarms` (`df4904836f9132288ecc110192798d59ab00f943`) | MIT — Copyright (c) 2026 Devansh | Design audit only (coverage, signals, convergence, iterations, synthesis, visualization). **No code copied.** |
| `stateful-codex` reference | `dl1683/stateful-codex` (`4622dd39fa450914b14e3c16ee7638858d33e95b`) | Apache-2.0 | Design audit only (project memory, revisions, idempotency). **No code copied.** |
| Original native additions | `d5bd78b` | Root license pending | **NEW** [research_mcp.rs](../../native/src/research_mcp.rs) (all 23 tools, including first 9), [coverage.rs](../../native/src/coverage.rs), [signals.rs](../../native/src/signals.rs), [convergence.rs](../../native/src/convergence.rs), [iterations.rs](../../native/src/iterations.rs), [synthesis.rs](../../native/src/synthesis.rs), [visualize.rs](../../native/src/visualize.rs), [memory.rs](../../native/src/memory.rs), [irys-demo.mjs](../../scripts/irys-demo.mjs) |

## What Was Implemented (New Since `b7f1b6b`)

- **Strict research MCP surface (`research_mcp.rs`):** All 23 opt-in
  `nexus_research_*` tools (9 read, 14 write) are new — including the first 9
  wrapping baseline `ledger.rs`/`research.rs` CLI operations — with
  `additionalProperties: false` and launcher-pinned `--research-agent`.
- **Document coverage (`coverage.rs`):** Deterministic IDs, hash-only
  persistence, unknown-section rejection, `expectedRevision` CAS with read and
  verification invalidation, and separate `readStatus` vs `evidenceVerified`
  ([DOCUMENT_COVERAGE.md](DOCUMENT_COVERAGE.md)).
- **Structured signals & dispute resolution (`signals.rs`):** Typed signals,
  dedup, no silent expiry, protected-blocker `EXPIRED` refusal, evidence-bound
  `RESOLVED`, and independent `RESOLVE_DISPUTE` preserving immutable `DISPUTE`
  history ([SIGNALS.md](../SIGNALS.md)).
- **Hard convergence gate (`convergence.rs`):** Single fail-closed evaluator
  shared across `nexus ledger digest`, `nexus_research_digest`,
  `nexus_research_status`, and `nexus_research_convergence` with no scoring
  override ([CONVERGENCE.md](../CONVERGENCE.md)).
- **Iterative research control (`iterations.rs`):** Explicit
  `open`/`complete`/`assign`/`cancel` controls, duplicate assignment rejection,
  live carry-forward, interruption recovery status, semantic `snapshot_hash`,
  and deterministic stop precedence ([ITERATIONS.md](../ITERATIONS.md)).
- **Deterministic synthesis (`synthesis.rs`):** Read-only bounded output
  separating verified findings from disputes/missing info, citing only recorded
  extract bindings, and sanitizing text via `md_safe`
  ([SYNTHESIS.md](../SYNTHESIS.md)).
- **Optional read-only visualization (`visualize.rs`):**
  `nexus ledger visualize --format <json|markdown|mermaid|html>` stdout-only
  exporter with zero new dependencies, no scripts/active links/external requests,
  safe generated IDs, strict bounds, and reused projections
  ([VISUALIZATION.md](../VISUALIZATION.md)).
- **Project-scoped memory (`memory.rs`):** Isolated CLI-only SQLite v2 store
  stamped `"verification": "unverified_memory"`, with secret redaction, CAS,
  action-id idempotency, and hard `forget` scrubbing
  ([memory.md](memory.md), [MEMORY_INTEGRATION.md](MEMORY_INTEGRATION.md)).

## Evidence Inventory (Scripted Synthetic Only)

| Evidence | Source Doc | Scope / Revision Note |
| --- | --- | --- |
| Historical 12-step offline demo (3 host runs, `12/12`, `exit 0`) | [DEMO.md](DEMO.md) | **Historical `7a15939` run.** Sandboxed Chrome extraction on `127.0.0.1:0` with loopback refusal, `SYNTHETIC_TEST_EVIDENCE` `.example` citations, 9/23 MCP gating, coverage, signals, iterations, convergence, synthesis, restart persistence, and `nexus memory`. See [DEMO.md](DEMO.md) for the latest demo state and commands. |
| Optional read-only visualization CLI (`visualize_cli`, unit + regression checks) | [VISUALIZATION.md](../VISUALIZATION.md) | `json`, `markdown`, `mermaid`, `html` exports, CSP/escaping/bounds, tampered-ledger refusal, and `convergence_mcp`/`research_mcp` regressions. |
| Coverage, signals, convergence, iterations, synthesis MCP tests | [DOCUMENT_COVERAGE.md](DOCUMENT_COVERAGE.md), [SIGNALS.md](../SIGNALS.md), [CONVERGENCE.md](../CONVERGENCE.md), [ITERATIONS.md](../ITERATIONS.md), [SYNTHESIS.md](../SYNTHESIS.md) | Earlier slice logs and deterministic stdio JSON-RPC tests (`coverage_mcp`, `signals_mcp`, `convergence_mcp`, `iterations_mcp`, `synthesis_mcp`, `research_mcp`) with scripted synthetic extracts. |
| Memory CLI & isolation tests | [memory.md](memory.md), [MEMORY_INTEGRATION.md](MEMORY_INTEGRATION.md) | `memory_cli` and `memory_research_integration` verifying isolation, restart recovery, unchanged `ledger.jsonl` SHA-256, and hard forget scrubbing. |

### Not Claimed / Not Executed

- **No live autonomy or live web research:** `.example` URLs are never fetched;
  no autonomous LLM planner or multi-model swarm was run.
- **No speedup or savings claim:** Raw byte counts and elapsed timings in slice
  docs are observations only, not comparative benchmarks.
- **No full-repo gate claim for `d5bd78b`:** Supporting docs record only the
  checks run for each slice; raw gitignored logs under `reports/` are not
  linked here.
- **Not submission-ready:** Resolve the open items below before external use.

## Reproducing the Demo

Build the locked debug binary and run the demo harness on a host where
sandboxed Chrome can launch (do not disable the Chrome sandbox):

```sh
umask 022 && CARGO_BUILD_JOBS=1 cargo build --offline --locked --manifest-path native/Cargo.toml
node scripts/irys-demo.mjs native/target/debug/nexus --json
```

See [DEMO.md](DEMO.md) for the latest step list, environment notes, and
historical `7a15939` 12-step host run table.

## Open Items Before Any Submission

1. **Resolve root license:** Add/confirm a root `LICENSE` and align
   [package.json](../../package.json) and [Cargo.toml](../../native/Cargo.toml).
2. **Unified verification on final commit:** Run and archive the full intended
   build/test/gate matrix on the exact submission commit.
3. **Scope live claims accurately:** Run non-synthetic evaluations separately
   if live multi-agent/web claims are desired; otherwise keep claims offline and
   synthetic.
4. **Disclose limits:** Same-UID `state.key` boundary, single-machine `flock`,
   no semantic entailment verification, static visualization output, CLI-only
   memory, and single active iteration run per ledger.
5. **Preserve notices:** Keep [THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md)
   and upstream design-audit attributions intact.
