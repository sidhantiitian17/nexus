# Nexus research coordination — submission draft

## Submission description

How can researchers tell whether a shared answer is ready after a handoff?
Nexus gives external agents 23 opt-in MCP tools over a local Rust ledger.
A worker can claim a question, attach a browser extract to a fact and ask
another worker to check it. A dispute immediately blocks readiness. When two
workers flag the same issue at different severities, an authenticated update
preserves the highest active severity, including across process restarts.

Resolution requires a rationale and the exact citation pair from a linked
fact or its independent corroboration. Critical cases require a resolver
other than the creator, prior independent corroboration of each supporting
fact and clearance of active disputes. Reviewers can inspect the links in the signal list and the remaining
blockers in the convergence report. The convergence
gate also checks document coverage and open iteration questions. Agents can
resume unfinished work and export the research graph for review.

## Two demonstrations

- **Scripted CI scenario.** The release wrapper repeats 13 stages three
  times with real sandboxed Chrome, Rust, CLI and MCP processes. It serves
  local fixtures, checks loopback refusal and explicitly seeds synthetic
  evidence under `.example` URLs. The script controls decisions.
- **Separate external AI exercise, reported by the operators.** The parent
  chose HTTP 204 as the topic. The child selected the sources and relayed
  the parent's review. The ledger reached ready status with two facts and
  four citations after restart. The launcher labels do not authenticate the
  reviewers and the sandbox probe was unverified for this exercise. This
  single observation gives no estimate of accuracy or autonomous performance.

See [ARCHITECTURE.md](ARCHITECTURE.md) for the tool inventory and invariants.

## Provenance & Credit

| Component | Source / Commit | License | Relationship |
| --- | --- | --- | --- |
| Existing Nexus baseline | `b7f1b6b` | Root license pending ([THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md) covers vendored Browse/Patchright notices) | Sandboxed Chrome runtime, CDP transport, `ledger.rs` (`STATE-AUTH-01` HMAC chain + `flock`), `research.rs`, `nexus ledger` research CLI, `secret.rs`, `errcontract.rs`. **No `research_mcp.rs` or research MCP tools.** |
| IRYS reference | `dl1683/irys-stateful-swarms` (`df4904836f9132288ecc110192798d59ab00f943`) | [MIT](https://github.com/dl1683/irys-stateful-swarms/blob/df4904836f9132288ecc110192798d59ab00f943/LICENSE) — Copyright (c) 2026 Devansh | Design audit only (coverage, signals, convergence, iterations, synthesis, visualization). **No code copied.** |
| `stateful-codex` reference | `dl1683/stateful-codex` (`4622dd39fa450914b14e3c16ee7638858d33e95b`) | [Apache-2.0](https://github.com/dl1683/stateful-codex/blob/4622dd39fa450914b14e3c16ee7638858d33e95b/LICENSE) | Design audit only (project memory, revisions, idempotency). **No code copied.** |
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
  monotonic escalation, protected-blocker `EXPIRED` refusal, fact-linked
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

## Reproduction

Run from the repository root with Node 24, stable Rust, locked dependencies
and a sandbox-capable non-root Chrome installation. Set `NEXUS_CHROME_PATH`
to the Chrome for Testing binary when needed.

```sh
umask 022
npm ci
bash scripts/gate.sh
cargo build --release --locked --manifest-path native/Cargo.toml
node --test test/irys-demo-ci.test.js
node scripts/irys-demo-ci.mjs native/target/release/nexus
```

The [demo guide](DEMO.md) describes the assertions. The release wrapper also
checks process cleanup. Earlier benchmark observations apply to their recorded
revisions. Speed, savings and comparative intelligence remain unassessed here.

## Limitations and submission status

- Structural linkage cannot prove a source entails a claim. A human reviewer
  must evaluate relevance and truth. Registration binds a digest and
  registrable host. Resolution additionally matches a ledger note's exact URL.
- Ledger locking is local to one machine. A process with full same-UID
  access can read the integrity key. Agent labels provide attribution within
  the launcher trust boundary.
- Each ledger has one active iteration run. Visualization exports are static.
  Project memory is an isolated CLI feature.
- **License confirmation pending.** The root has no `LICENSE`.
  [package.json](../../package.json) declares Apache-2.0 and
  [Cargo.toml](../../native/Cargo.toml) omits the license field. The
  maintainer needs to confirm the distribution terms before submission.
  Preserve [third-party notices](../../THIRD_PARTY_NOTICES.md).
