# Dependency Graph & Execution Architecture

All graphs below reflect verified imports, module declarations, `Cargo.toml` / `package.json` / `pyproject.toml` manifests, and call sites at the audited commit SHAs.

---

## 1. Nexus Runtime & Research/Ledger Call Graph (`b7f1b6b9626c123dd88fbc8df9874ed68df435bb`)

```mermaid
flowchart TD
    CLI["native/src/main.rs::main (line 7299)"]
    LEDGER_VAL["validate_ledger_args (line 4259)"]
    LEDGER_MODE["run_ledger_mode (line 5879)"]
    MCP_RUN["mcp::run (line 7479)"]
    MCP_SRV["mcp::Server::{handle_line, call}"]
    EXEC_CMD["main.rs::execute_command (line 3312)"]
    ENGINE["engine::Engine (extract op line 21832)"]
    FRONTIER["frontier.rs (LOOP-01 lines 784-879)"]
    LEDGER["ledger.rs::{with_locked_ledger, Ledger}"]
    RESEARCH["research.rs::digest"]
    STATEAUTH["stateauth.rs (HMAC-SHA256 chain)"]
    SUPERVISOR["bin/nexus-supervisor.rs"]
    LIB["native/src/lib.rs"]

    CLI --> LEDGER_VAL --> LEDGER_MODE
    LEDGER_MODE --> LEDGER
    LEDGER_MODE --> RESEARCH
    RESEARCH --> LEDGER
    LEDGER --> STATEAUTH
    CLI -->|"Mode::Jsonl + --mcp"| MCP_RUN --> MCP_SRV --> EXEC_CMD --> ENGINE
    ENGINE -->|"record_extract"| LEDGER
    FRONTIER -->|"claim/result/fail/release"| LEDGER
    SUPERVISOR --> LIB
    LIB -->|"state_integrity, module, tatkal, trust"| ENGINE
```

**Verified gap:** `mcp::TOOLS` connects only to `execute_command` → `Engine::execute`. There is **no** edge from `mcp::Server` to `ledger.rs` or `research.rs`. Adding research MCP tools must share typed `ledger`/`research` functions directly rather than shelling out to `run_ledger_mode`.

---

## 2. Nexus Production Crate & Runtime Dependencies

From `native/Cargo.toml` (locked to 99 packages in `native/Cargo.lock`, toolchain `1.100.1`):
- `libc = "0.2"` (flock, poll, read, privdrop)
- `serde = { version = "1", features = ["derive"] }`
- `serde_json = "1"`
- `signal-hook = "0.3"`
- `tempfile = "3"`
- `url = "2"`
- `ring = "0.17.14"` (SHA-256, HMAC-SHA256, Ed25519, CSPRNG)
- `rusqlite = { version = "0.32", features = ["bundled"] }` (already present — avoids adding `sqlx`!)
- `rustls = { version = "0.23", default-features = false, features = ["ring", "std", "tls12"] }`
- `webpki-roots = "1"`

**Notable absences in production `native/Cargo.toml`:** NO `tokio`, NO `sqlx`, NO `clap`, NO `python`, NO `node`. Keep production native Rust dependency-lean.

**Auxiliary / non-production Nexus tooling:**
- `package.json` (`node >= 20.0.0`, `playwright-core ^1.52.0` / `1.66.0` locked) — wrapper/tests/e2e/worker scripts only.
- `bench/browse-driver/Cargo.toml` (`publish = false`) — depends on `tokio`, `async-trait`, and local `research/browse/rust/crates/*` (not part of `native/Cargo.toml`).

---

## 3. Upstream Reference Dependency Footprints

```mermaid
flowchart LR
    subgraph IRYS["irys-stateful-swarms (df4904836f91)"]
        BB["packages/blackboard-mcp/src/index.ts"]
        BB_DEPS["types.ts, store.ts, logic.ts, render/{fmt,mermaid,html}.ts"]
        BB_NPM["@modelcontextprotocol/sdk ^1.11.0, zod ^3.23.0"]
        PY_IRYS["src/mcp_server.py + src/swarm/*"]
        PY_DEPS["google-genai, anthropic, openai, pdfplumber, httpx, mcp, pytest..."]
        BB --> BB_DEPS
        BB --> BB_NPM
        PY_IRYS --> PY_DEPS
    end

    subgraph CODEX["stateful-codex (4622dd39fa45)"]
        SC["scripts/scodex.py"]
        SM["codex-rs/stateful-memory"]
        PI["codex-rs/project-intelligence"]
        PS["codex-rs/project-store"]
        SR["codex-rs/stateful-runtime"]
        BWRAP["codex-rs/vendor/bubblewrap (LGPL-2.0)"]
        SM --> PI & PS & SR
        SM -->|"tokio, sqlx, clap"| CODEX_WS["Full Codex workspace"]
        PI --> PS & CODEX_WS
        SR --> PS & CODEX_WS
    end

    subgraph LSR["Latent-Space-Reasoning (a41fdc6320ff)"]
        APP["experiments/latent_context_app.py"]
        CP["experiments/context_pack.py"]
        CC["experiments/context_compact.py"]
        LC["experiments/latent_context.py"]
        APP --> LC & CP & CC
        LC --> CP & CC
        CP -->|"optional cached tiktoken"| O200K["o200k_base (never downloaded)"]
    end

    subgraph FRAC["moonshot-fractal-embeddings (bab258f98c3d)"]
        MMP["src/multi_model_pipeline.py"]
        HD["src/hierarchical_datasets.py"]
        CTI["src/cti_*.py (300 unrelated scripts)"]
        MMP -->|"torch, transformers, HF"| HF["External HF weights"]
        HD -->|"datasets, torch"| AG["ag_news (external)"]
    end
```

### Dependency Rejection Rationale
- **`irys-stateful-swarms` Python (`pyproject.toml`):** Pulls 3 commercial LLM SDKs, document parsers, pandas, trafilatura — incompatible with zero-Node/zero-Python production Nexus.
- **`irys-stateful-swarms` TS (`blackboard-mcp`):** Keep strictly isolated as a Node reference harness / fixture generator. Do not mix into Nexus production.
- **`stateful-codex` (`codex-rs/*`):** Pulls `tokio`, `sqlx`, `codex-state`, `clap`, and full workspace graph — massive bloat compared to Nexus's synchronous `native/Cargo.toml` (which already bundles `rusqlite`).
- **`Latent-Space-Reasoning`:** No package manifest at all; only pure concepts/algorithms (`ContextBudget`, `OutputMeter`, reversible compaction) fit Rust.
- **`moonshot-fractal-embeddings`:** Pulls PyTorch, `transformers`, `datasets`, and external HF backbones (some with `trust_remote_code=True`). Excluded from production.
- **`ai-moonshots`:** Zero dependencies, zero code (`DOCUMENT_ONLY`).
