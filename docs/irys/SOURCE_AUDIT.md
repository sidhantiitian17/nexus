# IRYS / Nexus Source Code Audit

Audit scope: Sections 2, 3, 4, and 15 of the project brief. Documentation files (including `README.md`) were **not** used as proof of implementation; every verdict below is anchored to actual source code, build manifests, or direct tree enumeration.

> **Overall status:** Static source audit completed for targeted executable paths and full automated inventory across all six repositories. **Not** an exhaustive line-by-line manual review of all 12,109 tracked files. See [Audit Coverage & Limitations](#audit-coverage--limitations) below for exact boundaries.

---

## 1. Repository Summary

| Repository | URL | Default Branch | Commit SHA | License | Tracked | First-Party | Excluded | Submodules / LFS |
|---|---|---|---|---|---:|---:|---:|---|
| `nexus` | `https://github.com/sidhantiitian17/nexus` | `origin/main` | `b7f1b6b9626c123dd88fbc8df9874ed68df435bb` | `Apache-2.0` (`package.json`); no root `LICENSE`/`NOTICE` | 479 | 380 | 99 (85 `reports/`, 11 vendor/notices, 3 lockfiles) | None / None |
| `irys-stateful-swarms` | `https://github.com/dl1683/irys-stateful-swarms` | `origin/master` | `df4904836f9132288ecc110192798d59ab00f943` | `MIT` (root + `packages/blackboard-mcp/LICENSE`) | 391 | 142 | 249 (248 `examples/`/`demo/`/`assets/`/`benchmarks/`/docs data, 1 lockfile) | None / None |
| `stateful-codex` | `https://github.com/dl1683/stateful-codex` | `origin/main` | `4622dd39fa450914b14e3c16ee7638858d33e95b` | `Apache-2.0` + `NOTICE`; `bubblewrap` is `LGPL-2.0` | 10,216 | 8,471 | 1,745 (1,623 `.snap`, 113 vendor/`third_party/`, 9 lockfiles) | None / None |
| `moonshot-fractal-embeddings` | `https://github.com/dl1683/moonshot-fractal-embeddings` | `origin/main` | `bab258f98c3d8c62376c35edd6a7ce3514ad54af` | `MIT` | 908 | 338 | 570 (`results/`, `.json`/`.png`/`.pdf`) | None / None |
| `Latent-Space-Reasoning` | `https://github.com/dl1683/Latent-Space-Reasoning` | `origin/main` | `a41fdc6320ffbe1df2185ad86203373992d7a4a0` | `MIT` | 112 | 112 | 0 | None / None |
| `ai-moonshots` | `https://github.com/dl1683/ai-moonshots` | `origin/master` | `38526c1759558f9fb331f509c6753e1d3fff2dce` | **None found** | 3 | 3 | 0 | None / None |

**Total across 6 repositories:** 12,109 tracked files — 9,446 classified first-party, 2,663 excluded from first-party counts. All paths are retained losslessly in [SOURCE_INVENTORY.json](file:///home/ubuntu/repos/nexus-audit/docs/irys/SOURCE_INVENTORY.json) (compacted from 1,777,500 bytes to 432,685 bytes, −75.7%, directory-grouped).

> **Git verification note:** The five reference repositories in `/home/ubuntu/analysis` were live-verified with read-only `git rev-parse HEAD`, `git symbolic-ref`, `.gitmodules`, and `.gitattributes` checks (all clean, zero LFS filter rules, zero submodules). In `/home/ubuntu/repos/nexus-audit`, `.git` is a gitfile whose target lies outside the sandbox mount (`fatal: gitfile does not point to a valid repository`), so Nexus's commit SHA, branch, tracked list, and byte counts are carried forward from the pre-existing `SOURCE_INVENTORY.json` enumeration.

---

## 2. Nexus (`b7f1b6b9626c123dd88fbc8df9874ed68df435bb`)

- **Languages (first-party):** Rust (146 `.rs`), Markdown (69), JS (37), JSON (33), Shell (30), Python (18), MJS (12), systemd `.service` (9).
- **Build & runtime:** Native Rust (`native/Cargo.toml`, edition 2021, pinned toolchain `1.100.1` in `rust-toolchain.toml`, 99 packages in `native/Cargo.lock`); auxiliary Node.js wrapper/tests (`package.json`, `node >= 20`, `playwright-core ^1.52.0` / `1.66.0` in `package-lock.json`); separate benchmark crate `bench/browse-driver/Cargo.toml` (`publish = false`, depends on local `research/browse/rust/crates/*`).
- **Executable entrypoints:**
  - `native/src/main.rs::main` (line 7299) — 31 `Mode::*` variants (`Ledger`, `Jsonl`, `Loop`, `Parallel`, `Schedule`, `Decision`, `Secret`, `Bundle`, `Pay`, `Worker`, `Bridge`, `Trade`, etc.).
  - `native/src/main.rs:7479` — `Mode::Jsonl if opts.mcp => mcp::run(&mut engine, &term_flag)`.
  - `native/src/bin/nexus-supervisor.rs` — separate-UID supervisor binary targeting `WORKER_BIN = "/opt/nexus-host/nexus"` over private fd 3/4.
  - `native/src/lib.rs` — exports `module`, `state_integrity`, `tatkal`, `trust` so `nexus-supervisor` shares code without drift.
  - `bin/nexus`, `bin/nexus.js` — Node launcher.
- **CI & gate:** `.github/workflows/ci.yml` (single `gate` job building `Dockerfile` and running with Playwright's pinned seccomp profile verified by git blob hash `fddc05fb...`, sandbox ON); `scripts/gate.sh` (fail-closed stages: chrome check, fmt, clippy, cargo test, release build, node unit/e2e/worker, `scripts/gate-replay-verify.mjs`).
- **Vendored code verified:** `native/vendor/browse/` (`LICENSE`, `src/scripts.rs`, `js/{capture,helpers,injected-script,naming}.js`) — all 6 checksums in `native/vendor/browse/SHA256SUMS` pass `sha256sum -c`.

### Verified Execution Paths

1. **Swarm Ledger & Evidence Binding (`IMPLEMENTED_AND_WIRED`):**
   - `native/src/main.rs::main` → `run_ledger_mode` (line 5879) → `validate_ledger_args` (line 4259, strict flag allowlist via `require_exact` / `validate_flag_args`)
   - → `native/src/ledger.rs::scope_key` (canonical URL + SHA-256 prefix of normalized question, bounded 2048/512 bytes)
   - → `native/src/ledger.rs::with_locked_ledger` (exclusive `libc::flock` over `ledger.jsonl.lock`, 0600 file / 0700 dir, symlink refusal)
   - → `Ledger::{claim, release, note, corroborate, dispute}`:
     - `claim`: atomic CAS with lease `(1..=MAX_LEASE_SECS=86_400)`; competing active claim returns `ClaimError::Conflict` (structured `claimed: false` + holder/expiry, not a second lease).
     - `release`: holder-only (`same_agent`, case-insensitive).
     - `note`: rejects `Claim`/`Release`/`Corroborate`/`Dispute` (must use dedicated methods); `NoteKind::Fact` requires nonblank text (≤512 bytes), `evidence_ok` (http/https, no userinfo, no loopback/private/reserved hosts, 64-hex hash), and `require_bound` against `<NEXUS_HOME>/extracts.jsonl`.
     - `corroborate`: rejects self-corroboration (`RESEARCH_SELF_CORROBORATION`), same extract hash or same registrable host (`RESEARCH_NOT_INDEPENDENT`), duplicate votes (`RESEARCH_DUPLICATE`), and unbound evidence.
     - `dispute`: requires nonblank reason (≤512 bytes); optional counter-evidence must still pass `evidence_ok` + `require_bound`. Self-dispute counts as retraction.
   - → `native/src/ledger.rs::append_note` → `native/src/stateauth.rs::{load_or_create_state_key, next_prev, compute_mac}` (HMAC-SHA256 hash chain over `ledger.jsonl` and `extracts.jsonl`; `verify_chain` fails closed on edit/delete/reorder/un-chained append).
   - → Output: single JSONL line (`write_json_line`), `modelCalls: 0`.
   - → **Producer of evidence:** `native/src/engine.rs:21832` calls `crate::ledger::record_extract(&crate::ledger::extract_registry_path(), url, &text, truncated, ...)` inside the browser `extract` op. Truncated extracts are recorded but **never** satisfy `Ledger::evidence_bound`. There is deliberately no CLI command to register an extract.
   - → Tests: 22 `#[test]` in `native/src/ledger.rs`, 2 in `native/src/stateauth.rs`.

2. **Research Readiness & Frontier Digest (`IMPLEMENTED_AND_WIRED`):**
   - `native/src/main.rs::run_ledger_mode` (`"digest"`) → `ledger::load_ledger` → `native/src/research.rs::digest(ledger, now, budget_bytes)`
   - Re-validates independence (different agent case-insensitively, different registrable host via `citation_host`, different extract hash) and `ledger.evidence_bound(...)` at digest time — never trusts admission alone.
   - Computes `ready = facts > 0 && disputed == 0 && unverified == 0 && unconfirmed == 0 && active_claims == 0` **before** byte-budget trimming.
   - Sorts problems first (`DISPUTED` → `UNVERIFIED` → `UNCONFIRMED` → `CORROBORATED`), then drops items from the tail until serialized JSON `<= budget_bytes`.
   - Tests: 10 `#[test]` in `native/src/research.rs` (including legacy unbound facts, retroactive binding, non-independent hand-edited corroborations, and 256B/512B/1024B budget caps).
   - **Important gap:** `NoteKind` has **no** dispute resolution variant and `run_ledger_mode` has **no** `resolve` subcommand. Once disputed, a fact stays `DISPUTED` forever in the current ledger.

3. **MCP Server (`IMPLEMENTED_AND_WIRED` for browser/consent/pay/trade; `NOT_FOUND` for research/ledger):**
   - `native/src/main.rs:7479` → `native/src/mcp.rs::run` → `serve` (`PollStdin`, 100 ms poll for SIGINT/SIGTERM, `MAX_LINE_BYTES = 1 MiB`) → `Server::handle_line` → `Server::handle` → `tools/list` / `tools/call` → `Server::call`.
   - Enforces `initialize` handshake (`PROTOCOL_VERSION = "2025-06-18"`, `NOT_INITIALIZED = -32002`), `HUMAN_ONLY = &["consent_approve", "trade_approve"]`, static `TOOLS` allowlist (48 tools: browser, replay/compile/invoke, spend, api, pay_*, workflow, program, latency, deadline_*, consent_*, trade_*), strict per-tool property allowlist (`additionalProperties: false`), type checking (`type_ok`), required checks, and rejects `op`/`id`/`path` in schemas.
   - `tool_result` measures escaped wire length against `MAX_OUTPUT_LINE_BYTES` (512 KiB) and emits `OUTPUT_TOO_LARGE` instead of truncating.
   - `step` dispatches into `crate::execute_command` and optionally logs scrubbed metadata to `decision::Recorder`.
   - **Finding:** Zero `research_*` or `ledger_*` tools exist in `mcp.rs::TOOLS`.
   - Tests: 18 `#[test]` in `native/src/mcp.rs`.

4. **Other Core Modules Inspected (Headers/Metrics):**
   - `native/src/frontier.rs` (1,284 lines, 11 tests) — `LOOP-01` frontier/worker verification loop; **already calls** `ledger::with_locked_ledger` (lines 784–879) to claim, post `Result`/`Fail`, and release subtasks; detects `LOOP_NO_PROGRESS` by hash and enforces `max_worker_bytes`. (Note: 2 regex hits for `TODO` in grep were test fixture strings on lines 568/593/597, not `todo!()`.)
   - `native/src/parallel.rs` (4,773 lines, 33 tests) — multi-process `nexus --jsonl --prelaunch` pool with bounded concurrency, per-origin caps, hash-chained journal, opt-in `--warm-reuse`, bundle gate by default.
   - `native/src/worker.rs` (1,464 lines, 3 tests) — host-owned fd 3/4 worker; allows only `fixtureReplay`, `benchmark`, `sandboxProbe`, `browserStages`; refuses root (`ROOT_FORBIDDEN`) and ambient browser/loader overrides (`AMBIENT_OVERRIDE_REJECTED`).
   - `native/src/workflow.rs` (851 lines, 19 tests) — bounded forward-branch bytecode compiler (`#[serde(deny_unknown_fields)]`, max 128 instructions, max depth 6, no automatic input retries).
   - `native/src/program.rs` (233 lines, 4 tests) — in-memory timed observation bytecode (`ping`/`discover`/`wait`/`extract`/`assert`/`observe`, ≤128 steps, ≤5s offsets).
   - `native/src/artifact.rs` (1,105 lines, 26 tests) — portable recipe compiler with variable resolution bounds and `deny_unknown_fields`.
   - `native/src/consent.rs` (1,184 lines, 0 inline tests; tests live in `consent_tests.rs`, `consent_hold_tests.rs`, `consent_hold_engine_tests.rs`) — wire-bound canonical request digest, loopback HTTP/1.1 sender, `Idempotency-Key`, write-ahead token consumption. Doc comment explicitly notes CDP `Fetch.enable` browser hook design note in `consent.rs` header (separate from `consent_hold.rs`).
   - `native/src/human_approval.rs` (174 lines; tests in `human_approval/tests.rs`) — root-owned Ed25519 signing key (`sudo -k`), user-side public-key-only verification.
   - `native/src/replay_guard.rs` (1,460 lines, 40 tests) — effect classifier + preflight duplicate guard (`MemoryRegistry` reference double).
   - `native/src/replay_journal.rs` (199 lines, 0 inline tests) — durable `create_new` per-key SHA-256 idempotency claim files.
   - `native/src/state_integrity.rs` (7,064 lines, 78 tests) — MAC + monotonic counter + intent journal + receiver fence proofs; shared via `lib.rs`.
   - `native/src/secret.rs` (886 lines, 16 tests) — host-bound `secretRef` vault (0600 files under 0700 dir; honest doc comment: no co-located key encryption theatre).
   - `native/src/decision.rs` (1,220 lines, 5 tests) & `native/src/decision_sync.rs` (918 lines, 6 tests) — privacy-switch-gated (default OFF) hash-chained step logs & Ed25519 device-cert sync bundles; **no automatic upload**.
   - **Notable dead/disabled/stubbed items in inspected files:**
     - `native/src/bin/nexus-supervisor.rs` header explicitly notes state-integrity dispatch against the fake receiver has **no live grant or CLI path** yet.
     - `native/src/ledger.rs` `add_extract` (`#[allow(dead_code)]`, test/embedded helper).
     - `native/src/consent.rs` says `multipart/form-data` and `text/plain` are opaque, sender is plain HTTP loopback only (no TLS).

### Honest Boundary Notes in Nexus Source
- Agent IDs (`valid_agent_id`) are bounded ASCII labels, **not** authenticated identities. Distinct host + agent are necessary checks, not cryptographic proof of independent authorship.
- `stateauth.rs` keeps `state.key` (0600) beside `ledger.jsonl`; a same-uid writer can read it and recompute a chain. `nexus ledger anchor` detects recomputation after external pinning.
- `registrable_host` is a two/three-label heuristic, not the full Public Suffix List.

---

## 3. IRYS Stateful Swarms (`df4904836f9132288ecc110192798d59ab00f943`)

- **License:** MIT (`LICENSE` and `packages/blackboard-mcp/LICENSE`; `pyproject.toml` omits `license`).
- **Build systems & manifests:**
  - Node/TS MCP package: `packages/blackboard-mcp/package.json` (`@iqidis/blackboard-mcp` v0.2.4, deps: `@modelcontextprotocol/sdk ^1.11.0`, `zod ^3.23.0`; devDeps: `typescript ^5.5.0`, `@types/node ^22.0.0`, `package-lock.json`).
  - Python swarm engine: `pyproject.toml` (`requires-python = ">=3.12,<3.14"`, scripts: `irys = "src.cli:main"`, `irys-state = "src.mcp_server:main"`, LLM SDK deps: `google-genai`, `anthropic`, `openai`, ingestion deps: `pdfplumber`, `openpyxl`, `markitdown`, `python-docx`, `python-pptx`, `duckduckgo-search`, `httpx`, `trafilatura`, `pandas`, `pytest`, `mcp`).
- **No CI workflows** (`.github/workflows` absent).
- **Data excluded from first-party counts:** `examples/` (202 recorded run artifacts/JSONs), `demo/` (27 HTML exports), `assets/` (9 charts/script), `benchmarks/` (6 files).
- **Inspected `packages/blackboard-mcp/src/index.ts` (all 657 lines, 14 registered tools):**
  - `bb_create`, `bb_add_document`, `bb_add_entries`, `bb_add_signal`, `bb_get_state`, `bb_mark_read`, `bb_search`, `bb_convergence`, `bb_synthesis`, `bb_iterate`, `bb_snapshot`, `bb_list`, `bb_diagram`, `bb_export`.
- **Verified bugs/weaknesses in `blackboard-mcp` source:**
  1. `store.ts::{loadState, saveState}`: process-local `Map` cache + unlocked `writeFileSync(tmp)` + `renameSync(tmp, target)` → concurrent writers lose updates; module-level `entryCounter`/`signalCounter` collide across processes/boards.
  2. `index.ts` (`bb_mark_read`): accepts arbitrary `sections` strings with **no validation** against `doc.sections`; omitting `sections` marks the document `fully_read` even when `doc.sections` is empty.
  3. `index.ts` (`bb_convergence`): blocks only on `critical` open signals, `disputed` entries, and completely `unread` documents. Does **not** block on `partially_read` documents, zero entries, unregistered/unbound sources, or lack of independent corroboration.
  4. `index.ts` (`bb_export`): accepts arbitrary caller-supplied `path` and calls `writeFileSync(outPath, html)` with no path traversal restriction.
  5. `logic.ts::addEntriesToBb`: explicit ID links only (`contradicts_entries` sets `disputed` and `-0.15` confidence; `supports_entries` adds `+0.05` confidence with no independence check); invalid entry `type` silently coerces to `"observation"`.
  6. `index.ts` (`bb_synthesis`): selects `active` entries with `confidence >= 0.6` — confidence score, not verified evidence.
  7. `render/html.ts` (2,343 lines): self-contained (zero CDN `<script>`/`<link>` tags; only two GitHub attribution `<a>` links and a `data:` favicon), escapes text via `esc()` and replaces `<`/`>` in embedded JSON with `\u003c`/`\u003e`.
  8. `render/mermaid.ts` (164 lines): escapes `&`, `"`, `<`, `>` and strips non-alphanumeric chars from node IDs.
- **Python swarm (`src/mcp_server.py`, `src/swarm/`):** 14 `@mcp.tool()` registrations (`irys_*`), Python `convergence.py::check_convergence` has deterministic doc-read/structural-coverage/critical-signal gates followed by an LLM adversarial check (`call_model`). Not executable without LLM providers/keys; `src/swarm/blackboard.py` is an in-memory dataclass model.
- **Verdict:** **Reference/port concepts only.** Keep `packages/blackboard-mcp` as an isolated benchmark/fixture reference (`BENCHMARK_ONLY` for storage/runtime); `PORT_TO_RUST` / `ADAPT_ALGORITHM` for document coverage, signal lifecycle, synthesis inputs, and Mermaid/HTML export semantics — all backed by Nexus's stronger locked ledger and evidence binding.

---

## 4. Stateful Codex (`4622dd39fa450914b14e3c16ee7638858d33e95b`)

- **License:** Apache-2.0 (`LICENSE`, Copyright 2025 OpenAI) + `NOTICE` (Ratatui MIT). Vendored `codex-rs/vendor/bubblewrap/LICENSE` is **LGPL-2.0**; `third_party/wezterm/LICENSE` is MIT.
- **Scale & exclusions:** 10,216 tracked files (8,471 first-party, 1,623 `.snap` snapshots, 113 vendor/`third_party/`, 9 lockfiles). Full OpenAI Codex workspace fork; importing it is out of scope.
- **Build & CI:** Rust workspace (`codex-rs/Cargo.toml` + `Cargo.lock`), Bazel (`MODULE.bazel` + `MODULE.bazel.lock`), pnpm/uv lockfiles, 30+ `.github/workflows/*` files.
- **Targeted inspection:**
  - `scripts/scodex.py::selected_directory`, `project_directory`, `store_directory`: launches native Stateful Codex using a project-local store root (default `<project>/.stateful`, overridable via `STATEFUL_STORE_ROOT`, refuses `TEMPLATE_HOME`, project root, parent dirs, or `.git`).
  - `codex-rs/stateful-memory/Cargo.toml` & `src/main.rs` & `src/native.rs`: standalone read-only CLI (`stateful-memory`) exposing `native-root`, `native-read`, `capabilities`, `root`, `read`, `init`. Depends on `codex-project-intelligence`, `codex-project-store`, `codex-stateful-runtime`, `codex-utils-absolute-path`, `sqlx`, `tokio`.
  - `codex-rs/project-intelligence/Cargo.toml` & `src/lib.rs`: defines SQLite-backed `BlackboardEntry`, `BlackboardEvidenceLink`, `BlackboardPremiseLink`, `BlackboardRelation`, `ContextMapEntry`, `HierarchyNode`, `ChangeRecord`, `native_memory_projects`, `read_native_memory`. Notice `stateful-memory/src/native.rs` explicitly reports `omissions` when truncating structured fields and keeps `readOnly: true` (no migrations/creation).
- **Verdict:** **`ADAPT_ALGORITHM` / `SKIP` direct import.** Do not pull `codex-rs/*` (`sqlx`/`tokio`/`codex-state` workspace graph) into Nexus's minimal dependency footprint (`native/Cargo.toml` has no `tokio` or `sqlx`). Adapt project-scoped isolation, revision/retirement/forgetting semantics, and stale-premise invalidation onto Nexus's existing persistence model — keeping project memory strictly separate from verified research evidence.

---

## 5. Latent Space Reasoning (`a41fdc6320ffbe1df2185ad86203373992d7a4a0`)

- **License:** MIT (`LICENSE`, Copyright 2026 Devansh).
- **Manifests / CI:** **None** (no `pyproject.toml`, `requirements.txt`, or CI workflows). All 112 tracked files (102 `.py`, 6 `.md`, 1 `.html`, 3 dotfiles/no-ext) live mostly under `experiments/`.
- **Targeted inspection:**
  - `experiments/latent_context_app.py`: CLI / loopback HTTP server (`127.0.0.1` only, rejects proxies, rejects non-loopback endpoints) / UI / stdio MCP entrypoint; `client_receipt` (line 40) re-measures output via `OutputMeter` and refuses when serialized output exceeds `output_limits`.
  - `experiments/context_pack.py`: `ContextBudget` (`tokens` 512..6000, `bytes` 2048..48000, `max_spans` 1..16), `OutputMeter` (uses cached `o200k_base` tiktoken file verified by SHA-256 `446a9538...` if present locally; **never downloads**; falls back explicitly to `"utf8_bytes_upper_bound"` so byte counts are never misrepresented as real tokens), `Continuations` (expiring process-local capability tokens, max 32 entries).
  - `experiments/context_compact.py`: reversible field factoring (`span_defaults`, `span_aliases`, `spans` + `evidence_groups` referencing `span_ids`) keeping all non-diagnostic fields verbatim.
  - `experiments/latent_context.py`: header explicitly notes *"No reader, generation, training, or corpus encoding occurs here. Dense/BM25 routing and literal links are conventional components, not latent reasoning."*
- **Verdict:** **`ADAPT_ALGORITHM` for deterministic context packing & output metering** (`ContextBudget`, `OutputMeter` honest tokenizer label, reversible compaction, loopback-only guard). **`SKIP`** model-level/training experiments for production Nexus.

---

## 6. Fractal Embeddings (`bab258f98c3d8c62376c35edd6a7ce3514ad54af`)

- **License:** MIT (`LICENSE`, Copyright 2026 AI Moonshots).
- **Manifests / CI:** `requirements.txt` (PyTorch `>=2.0.0`, `transformers>=4.35.0`, `sentence-transformers>=2.2.0`, `datasets>=2.14.0`, `numpy`, `scipy`, `matplotlib`, `pillow`, `tqdm`, `scikit-learn`); no CI workflows.
- **File reality check:** 908 tracked files = 338 first-party + 570 `results/` / data artifacts. Within `src/`: **300 of 302 `.py` files are `src/cti_*.py`** (CTI universal law scripts unrelated to Nexus retrieval). Only **2 `.py` files** implement fractal embeddings:
  - `src/multi_model_pipeline.py`: defines `ModelConfig`, `MODELS` (HuggingFace backbone configs), `FractalHead(nn.Module)` (line 204), `UniversalEmbeddingModel(nn.Module)` (line 292).
    - **Source finding:** In `FractalHead.forward`, `x = x.unsqueeze(1)` passes a length-1 sequence `(B, 1, D)` into `nn.MultiheadAttention`, making attention degenerate over a single token rather than cross-token attention.
  - `src/hierarchical_datasets.py`: defines `HierarchicalSample`, `HierarchicalDataset` (line 38), `AGNewsHierarchical` (keyword-heuristic synthetic subcategories over HuggingFace `ag_news`, with mock fallback if `datasets` is unavailable).
  - **`src/fractal_v5.py` does NOT exist** (no `*fractal*` or `*embed*` filenames exist under `src/`).
- **Verdict:** **`BENCHMARK_ONLY` / `SKIP` for production.** No weights, no Rust port justified, requires PyTorch/HF downloads/GPU training. If evaluated later, run isolated comparison against flat and randomized-hierarchy controls (Section 14).

---

## 7. AI Moonshots (`38526c1759558f9fb331f509c6753e1d3fff2dce`) — Section 15

Complete inspection of **all 3 tracked files** (100% manual coverage):
1. `.gitignore` (49 lines) — excludes `moonshot-*/`, private notes, weights (`*.safetensors`, `*.pt`, `*.gguf`, etc.), LaTeX artifacts.
2. `README.md` (120 lines) — narrative overview linking to 4 external GitHub repositories (`moonshot-cti-universal-law`, `Latent-Space-Reasoning`, `moonshot-fractal-embeddings`, `moonshot-sutra`) plus a table of 6 conceptual projects.
3. `models/MODEL_DIRECTORY.md` (341 lines) — static catalog/notes of open-weight models, VRAM estimates for a 24GB RTX 5090 laptop, and external blog/HF links.

- **Executable entrypoints:** None.
- **Manifests / lockfiles / tests / CI:** None.
- **License file:** None.
- **Classification:** **`DOCUMENT_ONLY`**. Linked external repositories are **not** locally implemented code here. Do not redistribute; do not create placeholder features to inflate reuse metrics.

---

## 8. Audit Coverage & Limitations

| Repo | Automated Coverage | Manual Source Inspection | Major Uninspected Areas |
|---|---|---|---|
| `nexus` | 100% of pre-existing `SOURCE_INVENTORY.json` (479 paths) classified; `native/vendor/browse/SHA256SUMS` (6/6) verified; `main.rs` module list & `Mode::*` scanned; metrics computed across 18 core modules | Full reads: `Cargo.toml`, `rust-toolchain.toml`, `package.json`, `ci.yml`, `gate.sh`, `check-chrome.sh`, `THIRD_PARTY_NOTICES.md`, `ACKNOWLEDGMENTS.md`, `lib.rs`, `research.rs`, `stateauth.rs`. Partial/targeted: `ledger.rs` (lines 1–1300/1911), `mcp.rs` (lines 1–1200/1751), `main.rs` (`validate_ledger_args`, `run_ledger_mode`, `main` dispatch), `engine.rs` (around line 21832), headers of 13 other modules + `nexus-supervisor.rs` | Remaining ~30k lines of `engine.rs`, `trade*`/`tradecore/*`, `upstox_live/*`, `avatar.rs`, `apispec.rs`, `stacks.rs`, `gym*`, `reports/*`, `bench/*`, `test/*`, JS files in `src/`/`worker/` |
| `irys-stateful-swarms` | 100% inventory (391 paths) classified; tool registrations grepped in both TS & Python MCP servers | Full reads: `LICENSE`, `pyproject.toml`, `packages/blackboard-mcp/{LICENSE,package.json,src/{index,types,store,logic}.ts}`, `src/render/mermaid.ts` (1–120). Partial: `src/render/{fmt,html}.ts` (headers + external-URL grep), `src/swarm/{blackboard,convergence}.py` (lines 1–80) | Remaining Python `src/swarm/*`, `src/loop/*`, `src/ingestion/*`, `src/providers/*`, `tests/*`, `packages/blackboard-mcp/test/test_workflow.mjs`, `claude-plugin/*`, `examples/*` |
| `stateful-codex` | 100% inventory (10,216 paths) classified; key crates & vendor dirs enumerated | Full reads: `LICENSE`, `NOTICE`, `codex-rs/{stateful-memory,project-intelligence,project-store,stateful-runtime}/Cargo.toml`, `stateful-memory/src/native.rs`, `vendor/bubblewrap/LICENSE` (1–25), `third_party/wezterm/LICENSE`. Partial: `scripts/scodex.py` (1–120), `stateful-memory/src/main.rs` (1–160), `project-intelligence/src/lib.rs` (1–120) | ~8,450 remaining first-party files across `codex-rs/`, `clients/`, `sdk/`, `scripts/`, `tools/`, `patches/` |
| `Latent-Space-Reasoning` | 100% inventory (112 paths) classified | Full read: `LICENSE`. Partial: `experiments/{context_pack,latent_context_app}.py` (1–120), `experiments/{latent_context,context_compact}.py` (1–60) | ~98 remaining `.py` scripts under `experiments/`, `experiments/memory/*`, and tests |
| `moonshot-fractal-embeddings` | 100% inventory (908 paths) classified; `src/cti_*.py` count verified (300/302) | Full read: `LICENSE`, `requirements.txt`. Partial: `src/multi_model_pipeline.py` (1–120, 200–340), `src/hierarchical_datasets.py` (1–120) | 300 `src/cti_*.py` scripts, remainder of `multi_model_pipeline.py` & `hierarchical_datasets.py`, `paper/`, `research/`, `results/` |
| `ai-moonshots` | 100% inventory (3 paths) | **100% manual read** (`.gitignore`, `README.md`, `models/MODEL_DIRECTORY.md`) | None |

**Additional limitations:**
- `nexus` `.git` gitfile points outside the sandbox, so Nexus git metadata was not re-queried directly in this turn.
- No runtime tests, builds, benchmarks, or golden fixture captures were executed during this docs-only turn; see [BASELINE.md](file:///home/ubuntu/repos/nexus-audit/docs/irys/BASELINE.md) for the previously executed baseline results supplied for this worktree.
