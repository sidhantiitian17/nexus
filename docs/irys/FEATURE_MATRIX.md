# Feature Matrix (Sections 2 & 3)

Classification enum (Section 2): `IMPLEMENTED_AND_WIRED`, `IMPLEMENTED_BUT_UNWIRED`, `PARTIALLY_IMPLEMENTED`, `PROTOTYPE`, `SIMULATION_ONLY`, `TEST_ONLY`, `DOCUMENTATION_ONLY`, `NOT_FOUND`, `BLOCKED`, `UNVERIFIED`.

All verdicts derive from actual source inspection, not README claims. See [SOURCE_AUDIT.md](file:///home/ubuntu/repos/nexus-audit/docs/irys/SOURCE_AUDIT.md) for full execution-path traces and coverage limits.

---

## 1. Nexus Required Capability Checklist (Section 3, SHA `b7f1b6b9626c123dd88fbc8df9874ed68df435bb`)

| Capability | Status | Source File & Symbol | Notes / Verified Gaps |
|---|---|---|---|
| Persistent memory (swarm board) | `IMPLEMENTED_AND_WIRED` | `native/src/ledger.rs::{load_ledger, append_note, with_locked_ledger}` | JSONL at `<NEXUS_HOME>/ledger.jsonl` (0600 file, 0700 dir, symlinks refused, flock CAS). No general project-scoped cross-session note store separate from swarm ledger. |
| Swarm ledger | `IMPLEMENTED_AND_WIRED` | `native/src/main.rs::run_ledger_mode`, `native/src/ledger.rs::Ledger` | `claim`, `release`, `note`, `corroborate`, `dispute`, `delta`/`list`, `search`, `digest`, `anchor`. |
| Agent identity | `PARTIALLY_IMPLEMENTED` | `native/src/ledger.rs::{valid_agent_id, same_agent}` | Bounded ASCII ID (≤64 chars), case-insensitive comparison. **Not** authenticated; labels do not prove distinct authors. |
| Work ownership | `IMPLEMENTED_AND_WIRED` | `native/src/ledger.rs::Ledger::{claim, release, holder}` | Case-insensitive holder check; non-holder release refused with `LEDGER_NOT_HOLDER`. |
| Lease expiration | `IMPLEMENTED_AND_WIRED` | `native/src/ledger.rs::Ledger::{claim, holder, active_claims}` | `1..=86_400` secs (no silent clamp); expired lease reclaimable by any agent. |
| Duplicate work prevention | `IMPLEMENTED_AND_WIRED` | `native/src/ledger.rs::{scope_key, Ledger::claim}`, `native/src/frontier.rs` | Canonical URL (scheme/host/port/unreserved `%XX`/slashes/sorted query) + SHA-256 question prefix. Competing claim returns `ClaimError::Conflict`. |
| Fact recording | `IMPLEMENTED_AND_WIRED` | `native/src/ledger.rs::Ledger::note` (`NoteKind::Fact`) | Requires nonblank text (≤512B), valid public http(s) URL + 64-hex hash, and `require_bound`. |
| Citation verification | `PARTIALLY_IMPLEMENTED` | `native/src/ledger.rs::{evidence_ok, citation_host, registrable_host}` | Blocks userinfo, localhost/loopback/private/reserved hosts; binds hash + registrable host. Heuristic PSL approximation; verifies **capture**, not truth of paraphrase. |
| Extract registry | `IMPLEMENTED_AND_WIRED` | `native/src/ledger.rs::record_extract`, `native/src/engine.rs:21832` | Written exclusively inside browser `extract` op (no CLI register). Truncated extracts cannot bind FACTs. HMAC-chained via `stateauth.rs`. |
| Evidence provenance | `IMPLEMENTED_AND_WIRED` | `native/src/ledger.rs::{Note, ExtractRecord}`, `native/src/stateauth.rs::verify_chain` | Append-only HMAC-SHA256 hash chain + external `ledger anchor` head pinning. Residual: same-uid writer can read 0600 `state.key`. |
| Independent corroboration | `IMPLEMENTED_AND_WIRED` | `native/src/ledger.rs::Ledger::corroborate`, `native/src/research.rs::digest` | Enforces different agent (case-insensitive), different registrable host, different extract hash, non-duplicate, and bound extract — both at admission and re-checked in `digest`. |
| Contradiction management | `PARTIALLY_IMPLEMENTED` | `native/src/ledger.rs::Ledger::dispute`, `native/src/research.rs::digest` | Disputes mark FACTs `DISPUTED` and block `ready`. **Missing:** append-only dispute resolution subcommand/variant. |
| Research readiness | `IMPLEMENTED_AND_WIRED` | `native/src/research.rs::digest` | `facts > 0 && disputed == 0 && unverified == 0 && unconfirmed == 0 && active_claims == 0`, computed before truncation. Does **not** yet check doc coverage or critical signals. |
| Digest generation | `IMPLEMENTED_AND_WIRED` | `native/src/research.rs::digest` | Byte-budgeted JSON (`<= budget_bytes`), problems first (`DISPUTED` → `UNVERIFIED` → `UNCONFIRMED` → `CORROBORATED`), honest `omitted`/`truncated` flags. |
| Agent coordination | `IMPLEMENTED_AND_WIRED` | `native/src/frontier.rs`, `native/src/parallel.rs` | `frontier.rs` claims/releases/records via `ledger::with_locked_ledger` with deterministic acceptance checks & `LOOP_NO_PROGRESS`. `parallel.rs` runs isolated subprocess pool with journaled idempotency. |
| Research MCP tools | `NOT_FOUND` | `native/src/mcp.rs::TOOLS` | 48 MCP tools registered (browser, replay, spend, api, pay, workflow, program, deadline, consent, trade). Zero research/ledger tools exposed. |
| Cross-session persistence | `IMPLEMENTED_AND_WIRED` | `native/src/ledger.rs`, `native/src/replay_journal.rs`, `native/src/decision.rs` | Ledger/extracts, replay idempotency claims, and opt-in decision logs persist across processes. No dedicated project-scoped memory store with forget/correct semantics. |
| Context budgeting | `PARTIALLY_IMPLEMENTED` | `native/src/research.rs::digest`, `native/src/mcp.rs::tool_result` | Strict JSON byte caps (`budget_bytes`, `MAX_OUTPUT_LINE_BYTES = 512 KiB`). No tokenizer-aware counting or reversible context-pack compaction. |
| Document coverage | `NOT_FOUND` | — | No doc IDs, section IDs, unread/partial/full tracking, or content-change invalidation in `ledger.rs` or `research.rs`. |
| Workflow compilation | `IMPLEMENTED_AND_WIRED` | `native/src/workflow.rs`, `native/src/artifact.rs`, `native/src/program.rs` | Bounded forward-branch bytecode, recipe compiler with `deny_unknown_fields`, timed observation programs. |
| Deterministic replay | `IMPLEMENTED_AND_WIRED` | `native/src/replay_guard.rs`, `native/src/replay_journal.rs`, `scripts/gate-replay-verify.mjs` | Effect classifier, preflight checks, durable `create_new` idempotency claims. |
| Human approval enforcement | `IMPLEMENTED_AND_WIRED` | `native/src/mcp.rs::HUMAN_ONLY`, `native/src/human_approval.rs`, `native/src/consent.rs` | `consent_approve`/`trade_approve` blocked on MCP; root-owned Ed25519 key verifies outside agent reach. |
| Separate-UID state integrity dispatch | `IMPLEMENTED_BUT_UNWIRED` | `native/src/state_integrity.rs`, `native/src/bin/nexus-supervisor.rs` | Compiled into supervisor against fake receiver with explicit comment: no live grant or CLI path reaches it yet. |
| Research visualization (Mermaid/HTML) | `NOT_FOUND` | — | No Mermaid or self-contained HTML graph exporter for research ledger state. |
| Structured signals (gap/stale/follow-up) | `NOT_FOUND` | — | Only `NoteKind::{Fail, Observed, Result, Dispute}` exist; no typed severity/lifecycle signal table. |
| Research iterations (`bb_iterate`-style) | `PARTIALLY_IMPLEMENTED` | `native/src/frontier.rs` | Subtask round limits & `LOOP_NO_PROGRESS` exist for worker generation; no ledger-level research iteration snapshots/signal carry-forward. |

---

## 2. Reference Repository Feature Classifications

| Repo & SHA | Feature | Status | Source File & Symbol | Verified Behavior / Caveats |
|---|---|---|---|---|
| `irys-stateful-swarms` `df4904836f91` | Blackboard MCP server (14 tools) | `IMPLEMENTED_AND_WIRED` | `packages/blackboard-mcp/src/index.ts` (`server.tool(...)`) | `bb_create`, `bb_add_document`, `bb_add_entries`, `bb_add_signal`, `bb_get_state`, `bb_mark_read`, `bb_search`, `bb_convergence`, `bb_synthesis`, `bb_iterate`, `bb_snapshot`, `bb_list`, `bb_diagram`, `bb_export`. |
| `irys-stateful-swarms` `df4904836f91` | Concurrent persistence safety | `PARTIALLY_IMPLEMENTED` | `packages/blackboard-mcp/src/store.ts::{loadState, saveState}` | Process-local `Map` cache + unlocked rename → two writers can lose entries. |
| `irys-stateful-swarms` `df4904836f91` | Section-validated doc coverage | `PARTIALLY_IMPLEMENTED` | `packages/blackboard-mcp/src/index.ts` (`bb_mark_read`) | Accepts unknown section names; omitting `sections` marks empty doc `fully_read`. |
| `irys-stateful-swarms` `df4904836f91` | Convergence gate | `PARTIALLY_IMPLEMENTED` | `packages/blackboard-mcp/src/index.ts` (`bb_convergence`) | Ignores `partially_read`, empty board, unbound sources, and corroboration. |
| `irys-stateful-swarms` `df4904836f91` | Safe HTML export path | `PARTIALLY_IMPLEMENTED` | `packages/blackboard-mcp/src/index.ts` (`bb_export`), `src/render/html.ts` | HTML itself is self-contained & escapes JSON `<`/`>`, but `path` param writes anywhere without restriction. |
| `irys-stateful-swarms` `df4904836f91` | Mermaid graph export | `IMPLEMENTED_AND_WIRED` | `packages/blackboard-mcp/src/render/mermaid.ts::renderMermaidDiagram` | Escapes `&`, `"`, `<`, `>`, sanitizes node IDs. |
| `irys-stateful-swarms` `df4904836f91` | Python swarm engine & MCP | `UNVERIFIED` | `src/mcp_server.py`, `src/swarm/convergence.py::check_convergence` | 14 `irys_*` tools; LLM-provider-dependent; not executed against live keys here. |
| `stateful-codex` `4622dd39fa45` | Project-local store selection | `IMPLEMENTED_AND_WIRED` | `scripts/scodex.py::store_directory` | Defaults `<project>/.stateful`; refuses template home, project root, parents, `.git`. |
| `stateful-codex` `4622dd39fa45` | Read-only native memory CLI | `IMPLEMENTED_AND_WIRED` | `codex-rs/stateful-memory/src/{main,native}.rs` | Bounded replies (4K/8K), `readOnly: true`, reports `omissions`, no migration. |
| `stateful-codex` `4622dd39fa45` | Write/forget/migration semantics | `UNVERIFIED` | `codex-rs/project-intelligence/src/lib.rs` | Exported types exist; full write/forget/isolation/migration implementation not manually audited or executed. |
| `Latent-Space-Reasoning` `a41fdc6320ff` | Context budget & output meter | `IMPLEMENTED_AND_WIRED` | `experiments/context_pack.py::{ContextBudget, OutputMeter}` | Uses SHA-256-verified cached `o200k_base` or honest `"utf8_bytes_upper_bound"`; never downloads. |
| `Latent-Space-Reasoning` `a41fdc6320ff` | Reversible context compaction | `IMPLEMENTED_AND_WIRED` | `experiments/context_compact.py::compact` | Factors `span_defaults`/`span_aliases` preserving non-diagnostic fields verbatim. |
| `Latent-Space-Reasoning` `a41fdc6320ff` | Loopback context service & receipt | `IMPLEMENTED_AND_WIRED` | `experiments/latent_context_app.py::{call, client_receipt}` | Loopback-only (`127.0.0.1`), disables proxies, re-checks output limits on client receipt. |
| `Latent-Space-Reasoning` `a41fdc6320ff` | True neural latent-space reasoning | `NOT_FOUND` | `experiments/latent_context.py` (docstring) | Explicitly conventional dense/BM25/literal links — no training or latent reasoning in context app. |
| `moonshot-fractal-embeddings` `bab258f98c3d` | `FractalHead` / `UniversalEmbeddingModel` | `PROTOTYPE` | `src/multi_model_pipeline.py:204,292` | Requires PyTorch/HF download; `FractalHead.forward` passes `(B,1,D)` to `MultiheadAttention` (degenerate length-1 attention). |
| `moonshot-fractal-embeddings` `bab258f98c3d` | `HierarchicalDataset` / `AGNewsHierarchical` | `PROTOTYPE` | `src/hierarchical_datasets.py:38` | Keyword-heuristic synthetic subcategories over `ag_news` with mock fallback. |
| `moonshot-fractal-embeddings` `bab258f98c3d` | `src/fractal_v5.py` | `NOT_FOUND` | `src/` listing | Absent from repo tree; 300/302 `.py` files in `src/` are `cti_*.py`. |
| `ai-moonshots` `38526c175955` | Entire repository | `DOCUMENTATION_ONLY` | `.gitignore`, `README.md`, `models/MODEL_DIRECTORY.md` | Zero executable code, zero manifests, zero tests, zero license. External links only. |
