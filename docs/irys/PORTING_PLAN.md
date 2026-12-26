# Porting & Implementation Plan (Section 4)

Single governing rule: **reuse Nexus's existing locked ledger, HMAC chain, extract binding, and MCP allowlist as the sole source of truth.** Never create a parallel store for facts, claims, or verification status, and never weaken an existing Nexus guard to match weaker upstream behavior.

---

## Summary of Reuse vs Drop Verdicts

| Verdict | Count | Items |
|---|---:|---|
| `REUSE_EXISTING_NEXUS` | 1 | `ledger.rs`, `research.rs`, `stateauth.rs`, `mcp.rs` foundation |
| `PORT_TO_RUST` | 2 | IRYS doc coverage model; IRYS Mermaid/HTML renderers (safe output paths) |
| `ADAPT_ALGORITHM` | 3 | IRYS typed signals/convergence/iteration; Stateful Codex project-memory semantics; Latent-Space-Reasoning `OutputMeter`/compaction |
| `BENCHMARK_ONLY` | 2 | IRYS `blackboard-mcp` reference server; Fractal Embeddings (`multi_model_pipeline.py` + `hierarchical_datasets.py`) |
| `DOCUMENT_ONLY` | 1 | `ai-moonshots` (zero code, zero license) |
| `SKIP` | 4 | IRYS Python swarm engine; Stateful Codex workspace + LGPL-2.0 `bubblewrap`; LSR neural/UI scripts; Fractal `cti_*.py` (300 files) |

---

## Ordered Branch Sequence

| Order | Branch | Upstream Source | Scope & Key Constraints |
|---:|---|---|---|
| 1 | `test/irys-reference-harness` | `irys-stateful-swarms` `df4904836f91` (`packages/blackboard-mcp/`) | Run pinned checkout in isolation (`npm ci --ignore-scripts`, `npm run build`, `npm test`), discover live `tools/list` (14 tools), capture normalized golden fixtures for `bb_*` ops without normalizing away real bugs (concurrent write loss, unknown sections, unbound source convergence). |
| 2 | `feat/research-mcp` (**Priority 1**) | Nexus existing `ledger.rs`, `research.rs`, `mcp.rs` | Expose 9 typed tools (`nexus_research_{claim,release,note,fact,corroborate,dispute,read,digest,status}`) in `mcp.rs::TOOLS` calling shared typed Rust ops (no CLI shelling, no caller-supplied state paths, no grant escalation). Also design append-only dispute resolution (explicitly missing today). Pass all 20 Section 6 tests over real compiled stdio MCP + browser & human-approval regressions. |
| 3 | `feat/blackboard-coverage` | IRYS `bb_add_document` / `bb_mark_read` | Add stable doc IDs, SHA-256 content fingerprints, section IDs, per-agent unread/partial/full tracking, required vs optional docs, invalidation on content change. Reject unknown/duplicate section IDs; never mark unread/empty docs verified. |
| 4 | `feat/blackboard-signals` | IRYS `logic.ts`, `index.ts` | Add typed signals (`knowledge_gap`, `contradiction`, `missing_citation`, `follow_up`, `missing_evidence`, `source_conflict`, `unresolved_question`, `stale_finding`) with `LOW`/`MEDIUM`/`HIGH`/`CRITICAL` and `OPEN`/`ACKNOWLEDGED`/`RESOLVED`/`EXPIRED`. Integrate with existing `NoteKind::Dispute`; never auto-expire `HIGH`/`CRITICAL`. |
| 5 | `feat/research-convergence` | IRYS `bb_convergence` + Nexus `research::digest` | Preserve existing hard gate (`facts > 0 && disputed == 0 && unverified == 0 && unconfirmed == 0 && active_claims == 0`). Extend opt-in requirements for doc coverage, critical signals, missing/stale evidence, unresolved tasks. Machine-readable blockers; advisory confidence cannot override blockers. |
| 6 | `feat/research-synthesis` | IRYS `bb_synthesis` + `render/fmt.ts` | Deterministic JSON + Markdown synthesis separating verified corroborated facts from disputed/unverified items. Zero invented citations. Bounded output. |
| 7 | `feat/research-iterations` | IRYS `bb_iterate` + Nexus `frontier.rs` | Iteration IDs, snapshots, signal carry-forward, budget/max-iteration/no-progress stop reasons reusing `frontier.rs` & `ledger.rs`. |
| 8 | `feat/research-visualization` | IRYS `render/{mermaid,html}.ts` | Optional native Rust exporter (JSON, Markdown, Mermaid, self-contained HTML, no external CDNs, strict escaping, safe output destination). |
| 9 | `feat/stateful-memory` | `stateful-codex` `4622dd39fa45` (`scodex.py`, `stateful-memory/src/native.rs`) | Project-scoped memory (separate from research evidence!) using Nexus's existing persistence (`rusqlite` or HMAC-chained JSONL). Support correction, explicit deletion, stale invalidation, secret redaction, project isolation. Zero Codex workspace crates, zero `bubblewrap`. |
| 10 | `feat/context-packing` | `Latent-Space-Reasoning` `a41fdc6320ff` (`context_pack.py`, `context_compact.py`) | Bounded context packs, reversible span-field factoring, omission receipts, and honest `OutputMeter` (cached tokenizer only or explicit `utf8_bytes_upper_bound`). |
| 11 | `experiment/fractal-retrieval` (optional) | `moonshot-fractal-embeddings` `bab258f98c3d` | Isolated benchmark only (Section 14) comparing Nexus, flat, hierarchical lexical, upstream fractal (if deps/hardware permit), and randomized-hierarchy control. Promote only on reproducible paired-CI gains. |

---

## Explicit Drops (Do Not Implement or Port)
- Do **not** copy `irys-stateful-swarms/packages/blackboard-mcp/src/store.ts` locking/storage design.
- Do **not** allow `bb_export`-style caller-supplied arbitrary filesystem paths in MCP.
- Do **not** port `irys-stateful-swarms` Python swarm runtime or LLM SDK dependencies into Nexus.
- Do **not** copy `stateful-codex/codex-rs/vendor/bubblewrap/` (LGPL-2.0) or import `codex-rs/*` (`tokio`/`sqlx`).
- Do **not** port PyTorch/HF backbones from `moonshot-fractal-embeddings` or treat `ai-moonshots` as reusable code.
- Do **not** represent conventional retrieval/packing from `Latent-Space-Reasoning` as neural latent-space reasoning.
- Do **not** weaken `ledger.rs::evidence_ok`, `Ledger::evidence_bound`, `stateauth.rs`, or `mcp.rs::HUMAN_ONLY`.
